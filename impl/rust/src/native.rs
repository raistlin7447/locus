//! The native tier: compiles a proto's register bytecode to machine code with Cranelift, for
//! `locus run --release` (DESIGN.md "Native tier").
//!
//! Each register becomes two 64-bit Cranelift variables, the two words of its 16-byte `Value`, so a
//! value lives in machine registers and moves without touching memory. Instructions whose operands are
//! the common case (Ints, Bools, Floats, short Texts, packed records, Lists, Grids) run inline; anything
//! else, and every error, goes to a slow path that stores the instruction's registers to a spill area
//! on the stack and runs the VM's own handler for that one instruction (`Vm::step`), so semantics,
//! messages and codes are the VM's by construction. Records with objects, Maps and Sets go through
//! small runtime helpers that do the common case and run that handler for the rest. A forward analysis
//! of each register's kind (Int, Bool, Float, no reference count, or anything) drops type checks and
//! reference-count traffic it proves unneeded.
//!
//! Native code owns the values in its variables as the VM's registers own theirs: a copy increments a
//! reference count, an overwrite releases the old value, and `Ret` releases every register. Frames
//! are native ones: a compiled function calls another directly, calls the VM through `Vm::step`, and
//! on an error adds its line to the trace and returns, as the VM's unwinding would.

use std::mem::{ManuallyDrop, MaybeUninit};
use std::rc::Rc;
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};

use cranelift_codegen::RelocTarget;
use cranelift_codegen::binemit::Reloc;
use cranelift_codegen::control::ControlPlane;
use cranelift_codegen::cursor::{Cursor, FuncCursor};
use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::immediates::Imm64;
use cranelift_codegen::ir::types::{F64, I8, I32, I64};
use cranelift_codegen::ir::{
    AbiParam, AliasRegionData, Block, BlockArg, ExtFuncData, ExternalName, FuncRef, Function, GlobalValue,
    GlobalValueData, InstBuilder, MemFlagsData, SigRef, Signature, StackSlotData, StackSlotKind, TrapCode,
    UserExternalName, UserExternalNameRef, UserFuncName,
};
use cranelift_codegen::isa::{CallConv, OwnedTargetIsa};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_codegen::{Context, ir};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Switch, Variable};

use crate::ast::BinOp;
use crate::bytecode::*;
use crate::compiler::{POS_ID, SOME_ID};
use crate::value::*;
use crate::vm::Vm;

#[path = "native_cache.rs"]
mod cache;
use cache::{Code, Rel, Target};

type V = ir::Value;

// Tags of the repr(u8) Value layout, in declaration order (checked by `probe`).
const T_BOOL: i64 = 1;
const T_INT: i64 = 2;
const T_FLOAT: i64 = 3;
const T_STEXT: i64 = 4;
/// A constructor without fields (`None`, a union's bare case); its id is in the first word's high half.
const T_TAG: i64 = 5;
const T_SOMEI: i64 = 7;
const T_SOMES: i64 = 8;
const T_REC2: i64 = 9;
const T_REC1: i64 = 10;
/// The first tag whose value holds an `Rc`.
const T_RC: i64 = 11;
const T_LIST: i64 = 12;
const T_HEAP: i64 = 15;
const T_GRID: i64 = 16;
const T_RANGE: i64 = 17;
const T_DATA: i64 = 18;
const T_FUNC: i64 = 19;
/// The low byte of a native function's first result word when it failed (the error is in Vm::nerr).
const ERR: u64 = 0xFF;
/// The tag byte and constructor word of a Rec2, without the padding between them.
const REC_MASK: i64 = 0xFFFF_FFFF_0000_00FF_u64 as i64;
const POS_LO: i64 = T_REC2 | (POS_ID as i64) << 32;

/// A Value's two words, as native code holds them; returned in two registers by the SysV convention.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct W {
    pub lo: u64,
    pub hi: u64,
}

fn tag_byte(v: &Value) -> u8 {
    // SAFETY: byte 0 of a repr(u8) enum is its initialized tag.
    unsafe { *(v as *const Value as *const u8) }
}

/// The words of v, with padding bytes zero (so a word is a plain function of the value).
fn bits_ref(v: &Value) -> W {
    let w = |lo: i64, hi: i64| W {
        lo: lo as u64,
        hi: hi as u64,
    };
    match *v {
        Value::Unit => w(0, 0),
        Value::Bool(b) => w(T_BOOL | (b as i64) << 8, 0),
        Value::Int(n) => w(T_INT, n),
        Value::Float(f) => w(T_FLOAT, f.to_bits() as i64),
        Value::SText(_) | Value::SomeS(_) => {
            // SAFETY: a short Text has no padding: tag, length and 14 bytes fill its 16 bytes.
            let [lo, hi] = unsafe { std::ptr::read(v as *const Value as *const [u64; 2]) };
            W { lo, hi }
        }
        Value::Tag(t) | Value::Builtin(t) => w(tag_byte(v) as i64 | (t as i64) << 32, 0),
        Value::SomeI(n) => w(T_SOMEI, n),
        Value::Rec2(c, a, b) => w(T_REC2 | (c as i64) << 32, (a as u32 as i64) | (b as i64) << 32),
        Value::Rec1(c, n) => w(T_REC1 | (c as i64) << 32, n),
        _ => {
            // SAFETY: an Rc variant keeps its pointer in the second word.
            let hi = unsafe { *(v as *const Value as *const u64).add(1) };
            W {
                lo: tag_byte(v) as u64,
                hi,
            }
        }
    }
}

/// The value with words w, owning what they own.
///
/// # Safety
/// w must be a value's words (from bits, or written by native code).
unsafe fn val(w: W) -> Value {
    let mut v = MaybeUninit::<Value>::uninit();
    // SAFETY: the caller's contract; the two words fill the 16 bytes.
    unsafe {
        std::ptr::write(v.as_mut_ptr() as *mut [u64; 2], [w.lo, w.hi]);
        v.assume_init()
    }
}

/// Offsets that inline code reads, found by looking at real values (Rust does not fix Vec's layout).
#[derive(Debug)]
struct Layout {
    /// From an Rc's pointer to its value, for Vec<Value>, GridObj, DataObj and Closure.
    list_val: i32,
    grid_val: i32,
    data_val: i32,
    /// A DataObj's Fields, from the Rc's pointer: the variant byte, its value for Inline, the inline
    /// array and a Heap's Vec.
    data_kind: i32,
    data_inline: i64,
    data_vals: i32,
    data_vec: i32,
    func_val: i32,
    vec_ptr: i32,
    vec_len: i32,
    vec_cap: i32,
    /// A long Text's bytes: TextObj's offset in its Rc, and String's pointer and length.
    text_val: i32,
    str_ptr: i32,
    str_len: i32,
    /// A Range's Rc: offsets of its two bounds.
    range_lo: i32,
    range_hi: i32,
    /// A Heap's Rc: the offset of its length.
    heap_len: i32,
}

fn probe() -> Option<Layout> {
    let tags = [
        (Value::Bool(true), T_BOOL),
        (Value::Int(1), T_INT),
        (Value::Float(1.0), T_FLOAT),
        (Value::ascii(b'a'), T_STEXT),
        (Value::none(), T_TAG),
        (Value::SomeI(1), T_SOMEI),
        (Value::some(Value::ascii(b'a')), T_SOMES),
        (Value::Rec2(3, 1, 2), T_REC2),
        (Value::Rec1(3, 1), T_REC1),
        (Value::text("a text longer than fourteen bytes"), T_RC),
        (Value::list(vec![]), T_LIST),
        (Value::Heap(Rc::new(HeapObj::default())), T_HEAP),
        (Value::Grid(Rc::new(GridObj::default())), T_GRID),
        (Value::range(1, 2), T_RANGE),
        (Value::data(77, vec![Value::list(vec![]); 3]), T_DATA),
        (Value::Func(Rc::new(Closure { proto: 0, caps: vec![] })), T_FUNC),
    ];
    for (v, t) in &tags {
        if tag_byte(v) as i64 != *t || v.holds_rc() != (*t >= T_RC) {
            return None;
        }
        // Round trip through the words.
        // SAFETY: bits_ref gives a value's words; the copy is forgotten, not dropped.
        let back = ManuallyDrop::new(unsafe { val(bits_ref(v)) });
        if !equal(&back, v) {
            return None;
        }
    }
    let mut items = Vec::with_capacity(7);
    items.extend([Value::Int(1), Value::Int(2), Value::Int(3)]);
    let rc = Rc::new(items);
    let v = Value::List(rc.clone());
    let raw = bits_ref(&v).hi as usize;
    // SAFETY: raw is a live RcInner: strong and weak counts, then the Vec, three words.
    let words = unsafe { std::slice::from_raw_parts(raw as *const usize, 5) };
    if words[0] != 2 || words[1] != 1 {
        return None;
    }
    let list_val = (Rc::as_ptr(&rc) as usize - raw) as i32;
    let vw = &words[list_val as usize / 8..];
    let vec_len = vw.iter().position(|&w| w == 3)? as i32 * 8;
    let vec_ptr = vw.iter().position(|&w| w == rc.as_ptr() as usize)? as i32 * 8;
    let vec_cap = vw[..3].iter().position(|&w| w == rc.capacity())? as i32 * 8;
    if rc.capacity() == 3 || [vec_len, vec_ptr, vec_cap].iter().any(|&o| o >= 24) {
        return None;
    }
    let c = Rc::new(Closure {
        proto: 9,
        caps: vec![Value::Int(5)],
    });
    // SAFETY: Closure is repr(C): proto, then caps at 8.
    let caps = unsafe { &*((Rc::as_ptr(&c) as *const u8).add(8) as *const Vec<Value>) };
    if caps.len() != 1 {
        return None;
    }
    let fv = Value::Func(c.clone());
    let func_val = (Rc::as_ptr(&c) as usize - bits_ref(&fv).hi as usize) as i32;
    let g = Rc::new(GridObj::default());
    let gv = Value::Grid(g.clone());
    let grid_val = (Rc::as_ptr(&g) as usize - bits_ref(&gv).hi as usize) as i32;
    let d = Value::data(77, vec![Value::list(vec![]); 3]);
    let Value::Data(dr) = &d else { return None };
    let data_val = (Rc::as_ptr(dr) as usize - bits_ref(&d).hi as usize) as i32;
    // SAFETY: data_val is the DataObj's offset in its RcInner, and DataObj is repr(C) with ctor first.
    if unsafe { *((bits_ref(&d).hi as usize + data_val as usize) as *const u32) } != 77 {
        return None;
    }
    let (dp, df) = (bits_ref(&d).hi as usize, &dr.f);
    let two = Value::Data(Rc::new(DataObj::two(78, Value::list(vec![]), Value::range(1, 2))));
    let Value::Data(tr2) = &two else { return None };
    let (ip, Fields::Inline(2, vals)) = (bits_ref(&two).hi as usize, &tr2.f) else {
        return None;
    };
    let Fields::Heap(hv) = df else { return None };
    let data_kind = data_val + std::mem::offset_of!(DataObj, f) as i32;
    // SAFETY: Fields is repr(u8), so its first byte is the variant, and both objects are live.
    let variant = |p: usize| unsafe { *((p + data_kind as usize) as *const u8) };
    let (kh, ki) = (variant(dp), variant(ip));
    let data_vals = (vals.as_ptr() as usize - ip) as i32;
    let data_vec = (hv as *const Vec<Value> as usize - dp) as i32;
    // The Vec where the inline array is, so reading its words from an Inline object stays inside it.
    if kh == ki || data_vals != data_vec || data_vec <= data_kind {
        return None;
    }
    // Vm::gstate is a Vec<u8>: its data pointer must sit where Vec<Value>'s does.
    let bytes: Vec<u8> = Vec::with_capacity(5);
    // SAFETY: a Vec is three words.
    let bw = unsafe { std::slice::from_raw_parts(&bytes as *const Vec<u8> as *const usize, 3) };
    if bw[vec_ptr as usize / 8] != bytes.as_ptr() as usize {
        return None;
    }
    let t = Value::text("a text of exactly thirty-three bytes");
    let Value::Text(tr) = &t else { return None };
    let traw = bits_ref(&t).hi as usize;
    let text_val = (Rc::as_ptr(tr) as usize - traw) as i32;
    // SAFETY: TextObj is repr(C): n, then the String, three words.
    let sw = unsafe { std::slice::from_raw_parts((traw + text_val as usize + 8) as *const usize, 3) };
    let str_len = 8 + sw.iter().position(|&w| w == tr.s.len())? as i32 * 8;
    let str_ptr = 8 + sw.iter().position(|&w| w == tr.s.as_ptr() as usize)? as i32 * 8;
    let rg = Value::range(-7, 9);
    let rraw = bits_ref(&rg).hi as usize;
    // SAFETY: a Range's Rc holds two i64s after the counts.
    let rw = unsafe { std::slice::from_raw_parts((rraw + 16) as *const i64, 2) };
    let (range_lo, range_hi) = match rw {
        [-7, 9] => (16, 24),
        [9, -7] => (24, 16),
        _ => return None,
    };
    let mut h = HeapObj::default();
    for k in [5, 1, 3] {
        h.push(Value::Int(k), Value::Unit).ok()?;
    }
    let hv = Value::Heap(Rc::new(h));
    let hraw = bits_ref(&hv).hi as usize;
    // SAFETY: a Heap's Rc holds the counts and then HeapObj, which is repr(C) with its Vec first.
    let hw = unsafe { std::slice::from_raw_parts((hraw + 16) as *const usize, 3) };
    if hw.iter().filter(|&&w| w == 3).count() != 1 {
        return None;
    }
    let heap_len = 16 + hw.iter().position(|&w| w == 3)? as i32 * 8;
    Some(Layout {
        heap_len,
        list_val,
        grid_val,
        data_val,
        data_kind,
        data_inline: ki as i64,
        data_vals,
        data_vec,
        func_val,
        vec_ptr,
        vec_len,
        vec_cap,
        text_val,
        str_ptr,
        str_len,
        range_lo,
        range_hi,
    })
}

// Runtime functions that native code calls.

/// Slow paths taken, by proto and instruction, when LOCUS_NATIVE_STATS is set (see `slow_paths`).
static SLOW: std::sync::Mutex<Option<std::collections::HashMap<(u64, u64), u64>>> = std::sync::Mutex::new(None);

/// The instructions whose slow paths ran most, for LOCUS_NATIVE_STATS.
pub fn slow_paths(prog: &Program) -> Vec<String> {
    let g = SLOW.lock().unwrap();
    let Some(m) = g.as_ref() else { return vec![] };
    let mut v: Vec<_> = m.iter().collect();
    v.sort_by(|a, b| b.1.cmp(a.1));
    v.iter()
        .take(8)
        .map(|((p, i), n)| {
            let pr = &prog.protos[*p as usize];
            format!("{n} x {} {i} {:?}", pr.name, pr.code[*i as usize])
        })
        .collect()
}

static COUNT_SLOW: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn count_slow_paths() {
    *SLOW.lock().unwrap() = Some(Default::default());
    COUNT_SLOW.store(true, Ordering::Relaxed);
}

extern "sysv64" fn h_step(vm: *mut Vm<'static>, pid: u64, ip: u64, regs: *mut Value, caps: *const Closure) -> u64 {
    if COUNT_SLOW.load(Ordering::Relaxed)
        && let Some(m) = SLOW.lock().unwrap().as_mut()
    {
        *m.entry((pid, ip)).or_default() += 1;
    }
    // SAFETY: native code passes the running Vm and its spill area, which holds the instruction's registers.
    let vm = unsafe { &mut *vm };
    match unsafe { vm.step(pid as u32, ip as usize, regs, caps) } {
        Ok(j) => j as u64,
        Err(e) => {
            vm.nerr = Some(e);
            h_unwind(vm, pid, ip);
            2
        }
    }
}

/// Calls builtin b on the n values at args, which it moves out (`Op::CallB`).
extern "sysv64" fn h_callb(vm: *mut Vm<'static>, b: u64, n: u64, args: *mut Value) -> W {
    // SAFETY: native code passes the running Vm and n values it gave up.
    let vm = unsafe { &mut *vm };
    let mut a = [Value::Unit, Value::Unit, Value::Unit];
    for (i, x) in a.iter_mut().enumerate().take(n as usize) {
        *x = unsafe { std::ptr::read(args.add(i)) };
    }
    let n = n as usize;
    let r = match crate::builtins::BUILTINS[b as usize].f {
        crate::builtins::BFn::Pure(f) => f(vm, &mut a[..n]),
        crate::builtins::BFn::Mut(f) => {
            let (t, rest) = a[..n].split_first_mut().unwrap();
            f(vm.prog, t, rest)
        }
        crate::builtins::BFn::MutVm(f) => {
            let (t, rest) = a[..n].split_first_mut().unwrap();
            f(vm, t, rest)
        }
    };
    match r {
        Ok(v) => {
            let w = bits_ref(&v);
            std::mem::forget(v);
            w
        }
        Err(e) => {
            vm.nerr = Some(e);
            W { lo: ERR, hi: 0 }
        }
    }
}

/// Adds the frame of proto pid at instruction ip to the pending error's trace.
extern "sysv64" fn h_unwind(vm: *mut Vm<'static>, pid: u64, ip: u64) {
    // SAFETY: native code passes the running Vm.
    let vm = unsafe { &mut *vm };
    let p = &vm.prog.protos[pid as usize];
    let line = p.lines.get(ip as usize).copied().unwrap_or(0);
    let s = format!("{} ({}:{})", p.name, vm.prog.file, line);
    if let Some(e) = vm.nerr.as_mut() {
        e.stack.push(s);
    }
}

/// Releases a value that holds an Rc (native code calls this only for the last reference). A List's
/// elements without an object need nothing, so its buffer is freed after dropping only the others, in a
/// loop that does not dispatch on each element's kind (AoC 2026 day 4 frees 1.5M short-lived elements).
extern "sysv64" fn h_drop(lo: u64, hi: u64) {
    // SAFETY: native code passes words it owns.
    let v = unsafe { val(W { lo, hi }) };
    let Value::List(rc) = v else {
        drop(v);
        return;
    };
    match Rc::try_unwrap(rc) {
        Ok(mut items) => {
            for x in items.iter_mut() {
                if tag_byte(x) as i64 >= T_RC {
                    // SAFETY: each element is dropped once; set_len(0) below keeps the Vec from dropping
                    // any again.
                    unsafe { std::ptr::drop_in_place(x) };
                }
            }
            // SAFETY: every element that needed dropping was dropped above.
            unsafe { items.set_len(0) };
        }
        Err(rc) => drop(rc),
    }
}

// Helpers for instructions on objects whose layout native code does not read (records with objects,
// Maps, Sets). Each does what the VM's handler does in the common case, and otherwise runs that handler
// (h_step), which also reports every error. Each is one call where native code had one call to h_step:
// a second call site in a loop body costs Cranelift's register allocation in the hot path (day 4's loop
// over packed values, whose object cases never run, was 3% slower with one).

/// A helper's first word when the VM's handler ran the instruction instead.
const MISS: u64 = ERR;

/// The words of v, which the caller now owns.
fn give(v: Value) -> W {
    let w = bits_ref(&v);
    std::mem::forget(v);
    w
}

/// Runs the instruction through the VM's handler: MISS, and h_step's answer.
fn by_vm(vm: *mut Vm<'static>, pid: u64, ip: u64, regs: *mut Value, caps: *const Closure) -> W {
    W {
        lo: MISS,
        hi: h_step(vm, pid, ip, regs, caps),
    }
}

/// The instruction at ip of proto pid, and register access to its frame.
///
/// # Safety
/// As h_step's: vm is the running Vm and regs its frame's spill area.
unsafe fn frame<'a>(vm: *mut Vm<'static>, pid: u64, ip: u64, regs: *mut Value) -> (Op, &'a Program, Regs) {
    // SAFETY: the caller's contract.
    let prog: &'a Program = unsafe { (*vm).prog };
    (prog.protos[pid as usize].code[ip as usize], prog, Regs(regs))
}

/// A frame's registers in the spill area.
struct Regs(*mut Value);

impl Regs {
    #[allow(clippy::mut_from_ref)]
    fn r(&self, x: Reg) -> &mut Value {
        // SAFETY: frame's contract; x is a register of the frame.
        unsafe { &mut *self.0.add((x & !TAKE) as usize) }
    }

    /// The value of x, moved out with TAKE (the VM's get!).
    fn get(&self, x: Reg) -> Value {
        if x & TAKE != 0 {
            std::mem::take(self.r(x))
        } else {
            self.r(x).clone()
        }
    }
}

/// `Op::FieldAt` of a record with an object: the field, cloned, for native code to write.
extern "sysv64" fn h_field_at(vm: *mut Vm<'static>, pid: u64, ip: u64, regs: *mut Value, caps: *const Closure) -> W {
    // SAFETY: native code passes h_step's arguments.
    let (op, _, rs) = unsafe { frame(vm, pid, ip, regs) };
    if let Op::FieldAt { x, i, .. } = op
        && let Value::Data(d) = rs.r(x)
        && let Some(v) = d.fields().get(i as usize)
    {
        return give(v.clone());
    }
    by_vm(vm, pid, ip, regs, caps)
}

/// `Op::FieldAt` that the checker typed Int, of what native code does not read inline: writes the Int
/// to the frame, with h_step's protocol, so native code's slow path is the one it had (a different one,
/// even with one call, made day 3's loop of packed Pos reads 2% slower).
extern "sysv64" fn h_int_field_at(
    vm: *mut Vm<'static>,
    pid: u64,
    ip: u64,
    regs: *mut Value,
    caps: *const Closure,
) -> u64 {
    // SAFETY: native code passes h_step's arguments.
    let (op, _, rs) = unsafe { frame(vm, pid, ip, regs) };
    if let Op::FieldAt { dst, x, i } = op
        && let Value::Data(d) = rs.r(x)
        && let Some(&Value::Int(n)) = d.fields().get(i as usize)
    {
        rs.r(dst).set_int(n);
        return 0;
    }
    h_step(vm, pid, ip, regs, caps)
}

/// `Op::Index` of a Map (the value at the key, or the map's default) or a List (the element at an Int
/// inside it), cloned, for native code to write.
extern "sysv64" fn h_index_at(vm: *mut Vm<'static>, pid: u64, ip: u64, regs: *mut Value, caps: *const Closure) -> W {
    // SAFETY: native code passes h_step's arguments.
    let (op, _, rs) = unsafe { frame(vm, pid, ip, regs) };
    if let Op::Index { x, i, .. } = op {
        let v = match (&*rs.r(x), &*rs.r(i)) {
            (Value::Map(m), k) => m.get(k).or(m.dflt.as_ref()),
            (Value::List(l), Value::Int(n)) if *n >= 0 => l.get(*n as usize),
            _ => None,
        };
        if let Some(v) = v {
            return give(v.clone());
        }
    }
    by_vm(vm, pid, ip, regs, caps)
}

/// `Op::Mut` of `__set_index` without a path on a Map (`m[k] = v`, `m[k] op= x`): the VM's order (the
/// key, then the value, taken or cloned), then Rc::make_mut, so copy-on-write is the VM's. Its result is
/// Unit, for native code to write.
extern "sysv64" fn h_map_set_at(vm: *mut Vm<'static>, pid: u64, ip: u64, regs: *mut Value, caps: *const Closure) -> W {
    // SAFETY: native code passes h_step's arguments, for a Mut that is_map_set accepted.
    let (op, prog, rs) = unsafe { frame(vm, pid, ip, regs) };
    if let Op::Mut { spec, .. } = op {
        let s = &prog.protos[pid as usize].muts[spec as usize];
        if matches!(rs.r(s.root), Value::Map(_)) {
            let k = rs.get(s.args[0]);
            let v = rs.get(s.args[1]);
            // The VM's own write (m_set_index's), which cannot fail on a Map.
            let _ = crate::vm::set_index(prog, rs.r(s.root), k, v);
            return W { lo: 0, hi: 0 };
        }
    }
    by_vm(vm, pid, ip, regs, caps)
}

/// `Op::Mut` of `add` or `remove` without a path on a Set (mut_on's MutOn::Set): the builtin itself,
/// which cannot fail on a Set, for native code to write its Bool; anything else through h_step.
extern "sysv64" fn h_set_at(vm: *mut Vm<'static>, pid: u64, ip: u64, regs: *mut Value, caps: *const Closure) -> W {
    // SAFETY: native code passes h_step's arguments, for a Mut that mut_on accepted.
    let (op, prog, rs) = unsafe { frame(vm, pid, ip, regs) };
    if let Op::Mut { spec, .. } = op {
        let s = &prog.protos[pid as usize].muts[spec as usize];
        if matches!(rs.r(s.root), Value::Set(_))
            && let crate::builtins::BFn::Mut(f) = crate::builtins::BUILTINS[s.b as usize].f
        {
            let mut a = [rs.get(s.args[0])];
            if let Ok(v) = f(prog, rs.r(s.root), &mut a) {
                return give(v);
            }
            unreachable!("add or remove failed on a Set");
        }
    }
    by_vm(vm, pid, ip, regs, caps)
}

/// `Op::Mut` of `push` or `pop` without a path (mut_on's MutOn::HeapPush, and a List pop's slow path):
/// on a Heap, the VM's handler without its dispatch (the arguments taken or cloned, then the builtin),
/// its result written to dst, with h_step's protocol; anything else through h_step.
extern "sysv64" fn h_heap_at(vm: *mut Vm<'static>, pid: u64, ip: u64, regs: *mut Value, caps: *const Closure) -> u64 {
    // SAFETY: native code passes h_step's arguments.
    let (op, prog, rs) = unsafe { frame(vm, pid, ip, regs) };
    if let Op::Mut { dst, spec } = op {
        let s = &prog.protos[pid as usize].muts[spec as usize];
        if s.path.is_empty()
            && matches!(rs.r(s.root), Value::Heap(_))
            && let crate::builtins::BFn::Mut(f) = crate::builtins::BUILTINS[s.b as usize].f
        {
            let mut a = [Value::Unit, Value::Unit, Value::Unit];
            let n = s.args.len();
            for (x, &r) in a.iter_mut().zip(&s.args) {
                *x = rs.get(r);
            }
            return match f(prog, rs.r(s.root), &mut a[..n]) {
                Ok(v) => {
                    rs.r(dst).set(v);
                    0
                }
                Err(e) => {
                    // SAFETY: native code passes the running Vm.
                    unsafe { (*vm).nerr = Some(e) };
                    h_unwind(vm, pid, ip);
                    2
                }
            };
        }
    }
    h_step(vm, pid, ip, regs, caps)
}

/// `h.push(p, x)` (mut_on's MutOn::HeapPush) on register h, with the words of p and x, which it takes:
/// `push` itself, so its errors are the VM's; an error goes to vm.nerr with ERR.
extern "sysv64" fn h_heap_push(vm: *mut Vm<'static>, h: *mut Value, plo: u64, phi: u64, xlo: u64, xhi: u64) -> W {
    // SAFETY: native code passes the running Vm, a register of its spill area and words it gave up.
    let (vm, h) = unsafe { (&mut *vm, &mut *h) };
    let (p, x) = unsafe { (val(W { lo: plo, hi: phi }), val(W { lo: xlo, hi: xhi })) };
    match crate::builtins::heap_push(vm.prog, h, p, x) {
        Ok(_) => W { lo: 0, hi: 0 },
        Err(e) => {
            vm.nerr = Some(e);
            W { lo: ERR, hi: 0 }
        }
    }
}

/// `Op::HeapPop` on register h, writing registers p and v; an error goes to vm.nerr with ERR.
extern "sysv64" fn h_heap_pop(vm: *mut Vm<'static>, h: *mut Value, p: *mut Value, v: *mut Value) -> W {
    // SAFETY: native code passes the running Vm and three registers of its spill area.
    let vm = unsafe { &mut *vm };
    match crate::builtins::heap_pop(vm.prog, unsafe { &mut *h }) {
        Ok((pv, vv)) => {
            unsafe { (*p).set(pv) };
            unsafe { (*v).set(vv) };
            W { lo: 0, hi: 0 }
        }
        Err(e) => {
            vm.nerr = Some(e);
            W { lo: ERR, hi: 0 }
        }
    }
}

/// The slow path of `Op::SetIndex`, `Op::IterStep` and `Op::ListPairStep`, whose inline code reads
/// Lists, Ranges and packed records: their Map, Set and object cases here, on the frame's registers,
/// with h_step's answer (1 when the loop goes on); anything else through h_step.
extern "sysv64" fn h_quick(vm: *mut Vm<'static>, pid: u64, ip: u64, regs: *mut Value, caps: *const Closure) -> u64 {
    // SAFETY: native code passes h_step's arguments.
    let (op, prog, rs) = unsafe { frame(vm, pid, ip, regs) };
    match op {
        Op::SetIndex { root, i, v } if matches!(rs.r(root), Value::Map(_)) => {
            // The VM's order: the value, then the key.
            let val = rs.get(v);
            let k = rs.r(i).clone();
            let _ = crate::vm::set_index(prog, rs.r(root), k, val);
            0
        }
        Op::IterStep { src, idx, a, b, .. } if matches!(rs.r(src), Value::Map(_) | Value::Set(_)) => {
            let Value::Int(i) = *rs.r(idx) else {
                return h_step(vm, pid, ip, regs, caps);
            };
            let i = i as usize;
            let two = b != NO_REG;
            if i == 0 {
                // The loop's own copy drops removed keys' holes first, as in the VM.
                let compact = match &*rs.r(src) {
                    Value::Set(s) if s.has_holes() => Some(Value::Set(Rc::new(s.compacted()))),
                    Value::Map(m) if m.has_holes() => Some(Value::Map(Rc::new(m.compacted()))),
                    _ => None,
                };
                if let Some(c) = compact {
                    rs.r(src).set(c);
                }
            }
            let next = match &*rs.r(src) {
                Value::Map(m) if i < m.slots() => Some(if two {
                    (m.key_at(i).clone(), m.val_at(i).clone())
                } else {
                    (Value::Unit, m.key_at(i).clone())
                }),
                Value::Set(s) if i < s.slots() => Some((Value::Int(i as i64), s.item_at(i).clone())),
                _ => None,
            };
            let Some((k, x)) = next else { return 0 };
            if two {
                rs.r(a).set(k);
                rs.r(b).set(x);
            } else {
                rs.r(a).set(x);
            }
            rs.r(idx).set_int(i as i64 + 1);
            1
        }
        Op::ListPairStep { src, idx, a, .. } => {
            let (Value::List(l), Value::Int(i)) = (&*rs.r(src), &*rs.r(idx)) else {
                return h_step(vm, pid, ip, regs, caps);
            };
            let i = *i;
            match l.get(i as usize) {
                Some(Value::Data(d)) if i >= 0 && d.fields().len() >= 2 => {
                    let (p, q) = (d.fields()[0].clone(), d.fields()[1].clone());
                    rs.r(a).set(p);
                    rs.r(a + 1).set(q);
                    rs.r(idx).set_int(i + 1);
                    1
                }
                _ => h_step(vm, pid, ip, regs, caps),
            }
        }
        _ => h_step(vm, pid, ip, regs, caps),
    }
}

/// The indexes of `push`, `pop`, `add` and `remove` in BUILTINS.
static MUTS: std::sync::LazyLock<[usize; 4]> = std::sync::LazyLock::new(|| {
    ["push", "pop", "add", "remove"].map(|n| crate::builtins::lookup(n).expect("a builtin"))
});

/// The `Op::Mut`s native code does inline or through a helper (see `Lower::mut_on`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum MutOn {
    /// `xs.push(x)`
    Push,
    /// `xs.pop()`
    Pop,
    /// `s.add(x)` and `s.remove(x)`
    Set,
    /// `h.push(priority, x)`, which only a Heap takes
    HeapPush,
}

/// The indexes of `contains` and `index_of` in BUILTINS, which native code answers inline for a List.
static CONTAINS: std::sync::LazyLock<usize> =
    std::sync::LazyLock::new(|| crate::builtins::lookup("contains").expect("contains is a builtin"));
static INDEX_OF: std::sync::LazyLock<usize> =
    std::sync::LazyLock::new(|| crate::builtins::lookup("index_of").expect("index_of is a builtin"));

/// The indexes of `is_empty` and `length` in BUILTINS, which native code answers inline for a List.
static IS_EMPTY: std::sync::LazyLock<usize> =
    std::sync::LazyLock::new(|| crate::builtins::lookup("is_empty").expect("is_empty is a builtin"));
static LENGTH: std::sync::LazyLock<usize> =
    std::sync::LazyLock::new(|| crate::builtins::lookup("length").expect("length is a builtin"));

/// The indexes of `length` and `is_empty` of what the checker proved a Heap (codegen calls these
/// instead), which native code answers inline.
static HEAP_LENGTH: std::sync::LazyLock<usize> =
    std::sync::LazyLock::new(|| crate::builtins::lookup("__heap_length").expect("a builtin"));
static HEAP_IS_EMPTY: std::sync::LazyLock<usize> =
    std::sync::LazyLock::new(|| crate::builtins::lookup("__heap_is_empty").expect("a builtin"));

/// The indexes of `first` and `last` in BUILTINS, which native code answers inline for a non-empty List.
static FIRST: std::sync::LazyLock<usize> =
    std::sync::LazyLock::new(|| crate::builtins::lookup("first").expect("first is a builtin"));
static LAST: std::sync::LazyLock<usize> =
    std::sync::LazyLock::new(|| crate::builtins::lookup("last").expect("last is a builtin"));

/// The indexes of `min` and `max` in BUILTINS, which native code answers inline for two Ints.
static MIN: std::sync::LazyLock<usize> =
    std::sync::LazyLock::new(|| crate::builtins::lookup("min").expect("min is a builtin"));
static MAX: std::sync::LazyLock<usize> =
    std::sync::LazyLock::new(|| crate::builtins::lookup("max").expect("max is a builtin"));

/// The index of `to_int` in BUILTINS.
static TO_INT: std::sync::LazyLock<usize> =
    std::sync::LazyLock::new(|| crate::builtins::lookup("to_int").expect("to_int is a builtin"));

/// `to_int` of a short Text of decimal digits, with an optional leading `-`, as an Int's words (14
/// digits cannot overflow); MISS for anything else, which the builtin handles.
extern "sysv64" fn h_to_int(lo: u64, hi: u64) -> W {
    let miss = W { lo: MISS, hi: 0 };
    if lo & 0xFF != T_STEXT as u64 {
        return miss;
    }
    let mut buf = [0u8; 16];
    buf[..8].copy_from_slice(&lo.to_le_bytes());
    buf[8..].copy_from_slice(&hi.to_le_bytes());
    let s = &buf[2..2 + buf[1] as usize];
    let (neg, digits) = match s {
        [b'-', rest @ ..] => (true, rest),
        _ => (false, s),
    };
    if digits.is_empty() {
        return miss;
    }
    let mut n: i64 = 0;
    for &c in digits {
        if !c.is_ascii_digit() {
            return miss;
        }
        n = n * 10 + (c - b'0') as i64;
    }
    W {
        lo: T_INT as u64,
        hi: (if neg { -n } else { n }) as u64,
    }
}

/// `Op::TextPat` past its inline case: the VM's match without its dispatch; 1 when the pattern misses.
extern "sysv64" fn h_text_pat(vm: *mut Vm<'static>, pid: u64, ip: u64, regs: *mut Value, caps: *const Closure) -> u64 {
    // SAFETY: native code passes h_step's arguments.
    let (op, prog, rs) = unsafe { frame(vm, pid, ip, regs) };
    let Op::TextPat { r, pat, .. } = op else {
        return h_step(vm, pid, ip, regs, caps);
    };
    let x = rs.r(r).clone();
    let tp = &prog.protos[pid as usize].text_pats[pat as usize];
    u64::from(!tp.bind(x.str(), |s, c| rs.r(s).set(Value::text(c))))
}

/// The index of `slice` in BUILTINS.
static BIT_COUNT: std::sync::LazyLock<usize> =
    std::sync::LazyLock::new(|| crate::builtins::lookup("bit_count").expect("bit_count is a builtin"));
static TRAILING_ZEROS: std::sync::LazyLock<usize> =
    std::sync::LazyLock::new(|| crate::builtins::lookup("trailing_zeros").expect("trailing_zeros is a builtin"));

/// Whether builtin b is `bit_count` or `trailing_zeros`, which compile to one instruction on an Int.
fn bit_builtin(b: u16) -> bool {
    b as usize == *BIT_COUNT || b as usize == *TRAILING_ZEROS
}

static SLICE: std::sync::LazyLock<usize> =
    std::sync::LazyLock::new(|| crate::builtins::lookup("slice").expect("slice is a builtin"));

/// `slice(t, i, j)` of the ASCII Text at t (its bytes are its characters), which it drops when take is
/// 1; MISS, with t untouched, for anything else, which the builtin handles.
extern "sysv64" fn h_slice_t(t: *mut Value, i: i64, j: i64, take: u64) -> W {
    // SAFETY: native code passes a register of its spill area.
    let v = unsafe { &*t };
    let s = match v {
        Value::SText(_) => v.str(),
        Value::Text(o) if o.n == o.s.len() => o.s.as_str(),
        _ => return W { lo: MISS, hi: 0 },
    };
    if !s.is_ascii() {
        return W { lo: MISS, hi: 0 };
    }
    let (a, b) = crate::builtins::clamp_slice(s.len() as i64, i, j);
    if take != 0 && b - a > SMALL {
        // SAFETY: the register gave up its value (TAKE); native code empties it.
        let mut v = unsafe { std::ptr::read(t) };
        if let Value::Text(o) = &mut v
            && let Some(o) = Rc::get_mut(o)
        {
            // The only holder: the result is its buffer cut down, with no new allocation.
            o.s.truncate(b);
            o.s.drain(..a);
            o.n = b - a;
            return give(v);
        }
        let r = give(Value::text(&v.str()[a..b]));
        drop(v);
        return r;
    }
    let r = give(Value::text(&s[a..b]));
    if take != 0 {
        // SAFETY: the register gave up its value (TAKE); native code empties it.
        drop(unsafe { std::ptr::read(t) });
    }
    r
}

/// `Op::ConcatT` past its inline case: the VM's concatenation of registers a and b, which it reads.
extern "sysv64" fn h_concat_t(a: *const Value, b: *const Value) -> W {
    // SAFETY: native code passes two registers of its spill area.
    give(crate::vm::concat_text(unsafe { &*a }, unsafe { &*b }))
}

/// An empty List with room for one more element than the List or Text in like has, or none when like
/// is null (`Op::ListNew`).
extern "sysv64" fn h_list_new(like: *const Value) -> W {
    // SAFETY: native code passes a register of its spill area, or null.
    let cap = match unsafe { like.as_ref() } {
        None => 0,
        Some(Value::List(l)) => l.len() + 1,
        Some(v) => v.text_len() + 1,
    };
    give(Value::list(Vec::with_capacity(cap)))
}

/// Makes room for one more value in the List of its own in register l (`xs.push(x)`); its result is
/// unused.
extern "sysv64" fn h_grow(l: *mut Value) -> W {
    // SAFETY: native code passes the register of a List whose Rc it checked is unique.
    if let Value::List(l) = unsafe { &mut *l } {
        Rc::get_mut(l).expect("a unique List").reserve(1);
    }
    W { lo: 0, hi: 0 }
}

/// The Range lo..hi (`Op::Range`, whose bounds native code checked and made exclusive).
extern "sysv64" fn h_range(lo: i64, hi: i64) -> W {
    give(Value::range(lo, hi))
}

/// A List of the n values from start, which it moves out (`Op::List`).
extern "sysv64" fn h_list(start: *mut Value, n: u64) -> W {
    // SAFETY: native code passes n registers of its spill area.
    let items = (0..n as usize)
        .map(|j| unsafe { std::mem::take(&mut *start.add(j)) })
        .collect();
    give(Value::list(items))
}

/// A closure of proto over the n values from start, which it moves out (`Op::Closure`).
extern "sysv64" fn h_closure(proto: u64, start: *mut Value, n: u64) -> W {
    // SAFETY: native code passes n registers of its spill area.
    let take = |j: usize| unsafe { std::mem::take(&mut *start.add(j)) };
    let caps = (0..n as usize).map(take).collect();
    give(Value::Func(Rc::new(Closure {
        proto: proto as u32,
        caps,
    })))
}

/// Constructor ctor of more than two fields, the n values from start, which it moves out (`Op::Data`;
/// those of two or fewer pack inline or go to h_data_obj: calling Value::rec2 from here too changed how
/// it inlines into the VM, which made day 1's VM 5% slower).
extern "sysv64" fn h_data(ctor: u64, start: *mut Value, n: u64) -> W {
    // SAFETY: native code passes n registers of its spill area.
    let take = |j: usize| unsafe { std::mem::take(&mut *start.add(j)) };
    give(Value::data(ctor as u32, (0..n as usize).map(take).collect()))
}

/// Constructor ctor of one or two fields that do not pack (Op::Data's path after the packed one), the
/// values from start, which it moves out: a DataObj without the VM's step.
extern "sysv64" fn h_data_obj(ctor: u64, start: *mut Value, n: u64) -> W {
    // SAFETY: native code passes n registers of its spill area.
    let take = |j: usize| unsafe { std::mem::take(&mut *start.add(j)) };
    let a = take(0);
    let d = if n == 1 {
        DataObj::one(ctor as u32, a)
    } else {
        DataObj::two(ctor as u32, a, take(1))
    };
    give(Value::Data(Rc::new(d)))
}

/// Enters native code f, which `Jit::compile` made, with the frame's registers at regs (moved out).
/// None when it failed: the error is in vm.nerr.
///
/// # Safety
/// f must be compiled for a proto of vm.prog, regs must hold its parameters (or, for entry > 0, all of
/// its registers), and caps must be the running closure or null.
pub unsafe fn enter(f: usize, vm: &mut Vm, regs: *mut Value, caps: *const Closure, entry: i64) -> Option<Value> {
    type F = extern "sysv64" fn(*mut Vm<'static>, *mut Value, *const Closure, i64) -> W;
    // SAFETY: the caller's contract.
    let f: F = unsafe { std::mem::transmute::<usize, F>(f) };
    let w = f((vm as *mut Vm).cast(), regs, caps, entry);
    if w.lo & 0xFF == ERR {
        None
    } else {
        // SAFETY: native code returns a value's words.
        Some(unsafe { val(w) })
    }
}

/// What a register is known to hold at a point of a proto.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum K {
    Int,
    Bool,
    Float,
    /// Some value without an Rc.
    Scal,
    Any,
}

impl K {
    fn join(self, o: K) -> K {
        if self == o {
            self
        } else if self != K::Any && o != K::Any {
            K::Scal
        } else {
            K::Any
        }
    }
    fn of(v: &Value) -> K {
        match v {
            Value::Int(_) => K::Int,
            Value::Bool(_) => K::Bool,
            Value::Float(_) => K::Float,
            v if v.holds_rc() => K::Any,
            _ => K::Scal,
        }
    }
}

/// Whether instruction i, op, is a loop's back edge, where the VM moves a hot frame into native code.
pub fn is_back_edge(op: &Op, i: usize) -> bool {
    match *op {
        Op::Jmp { t } => t as usize <= i,
        Op::RangeNext { .. }
        | Op::IterStep { .. }
        | Op::ListStep { .. }
        | Op::CharsStep { .. }
        | Op::ListPairStep { .. } => true,
        _ => false,
    }
}

/// The instructions control may go to after op at i; None when it only falls through to i + 1.
fn succs(op: &Op, i: usize, release: bool) -> Option<Vec<usize>> {
    let n = i + 1;
    Some(match *op {
        Op::Jmp { t } => vec![t as usize],
        Op::JmpF { t, .. }
        | Op::JmpT { t, .. }
        | Op::JmpCmp { t, .. }
        | Op::JmpCmpI { t, .. }
        | Op::JmpCmpIK { t, .. }
        | Op::JmpCmpF { t, .. }
        | Op::JmpEqT { t, .. }
        | Op::JmpNotTag { t, .. }
        | Op::TextPat { t, .. }
        | Op::Try { t, .. }
        | Op::ForRange { t, .. } => vec![t as usize, n],
        Op::JmpRelease { t } => vec![if release { t as usize } else { n }],
        Op::RangeNext { top, exit, .. }
        | Op::IterStep { top, exit, .. }
        | Op::ListStep { top, exit, .. }
        | Op::CharsStep { top, exit, .. }
        | Op::ListPairStep { top, exit, .. } => vec![top as usize, exit as usize],
        Op::Ret { .. } | Op::Fail { .. } => vec![],
        Op::SwitchTag { .. } => return Some(vec![]), // filled in by the caller, which has the table
        _ => return None,
    })
}

fn switch_targets(p: &Proto, table: u32) -> Vec<usize> {
    let sw = &p.switches[table as usize];
    let mut v: Vec<usize> = sw
        .pcs
        .iter()
        .filter(|&&pc| pc != u32::MAX)
        .map(|&pc| pc as usize)
        .collect();
    v.push(sw.def as usize);
    v
}

/// The registers a slow path of op touches, without the TAKE bit: those the VM's handler reads (spilled
/// first), those it may write (reloaded after) and those it leaves empty (Unit after).
#[derive(Default)]
struct Rw {
    reads: Vec<Reg>,
    outs: Vec<Reg>,
    moved: Vec<Reg>,
}

fn rw(op: &Op, p: &Proto, prog: &Program) -> Rw {
    let mut w = Rw::default();
    let r = |w: &mut Rw, rs: &[Reg]| w.reads.extend(rs.iter().copied());
    let o = |w: &mut Rw, rs: &[Reg]| w.outs.extend(rs.iter().copied());
    // A range of registers the handler moves out.
    let mv = |w: &mut Rw, s: Reg, n: u32| {
        w.reads.extend(s..s + n);
        w.moved.extend(s..s + n);
    };
    // A get! operand: moved when it has TAKE.
    let get = |w: &mut Rw, x: Reg| {
        w.reads.push(x);
        if x & TAKE != 0 && x != NO_REG {
            w.moved.push(x);
        }
    };
    match *op {
        Op::Const { dst, .. }
        | Op::IntK { dst, .. }
        | Op::Unit { dst }
        | Op::Bool { dst, .. }
        | Op::Global { dst, .. }
        | Op::Cap { dst, .. }
        | Op::Func { dst, .. }
        | Op::BuiltinV { dst, .. }
        | Op::Clear { r: dst } => o(&mut w, &[dst]),
        Op::Move { dst, src } => {
            get(&mut w, src);
            o(&mut w, &[dst]);
        }
        Op::ListNew { dst, like } => {
            r(&mut w, &[like]);
            o(&mut w, &[dst]);
        }
        Op::Append { list, x } => {
            get(&mut w, x);
            r(&mut w, &[list]);
            o(&mut w, &[list]);
        }
        Op::Some { dst, x } => {
            // A short Text is not taken, so x is an output rather than moved.
            r(&mut w, &[x]);
            o(&mut w, &[dst, x]);
        }
        Op::Closure { dst, start, n, .. } | Op::List { dst, start, n } | Op::Data { dst, start, n, .. } => {
            mv(&mut w, start, n);
            o(&mut w, &[dst]);
        }
        Op::Bin { dst, a, b, .. }
        | Op::AddI { dst, a, b }
        | Op::SubI { dst, a, b }
        | Op::MulI { dst, a, b }
        | Op::DivI { dst, a, b }
        | Op::ModI { dst, a, b }
        | Op::BitI { dst, a, b, .. }
        | Op::ArithF { dst, a, b, .. }
        | Op::CmpI { dst, a, b, .. }
        | Op::CmpF { dst, a, b, .. }
        | Op::EqT { dst, a, b, .. }
        | Op::ConcatT { dst, a, b }
        | Op::TestEq { dst, a, b }
        | Op::Index { dst, x: a, i: b }
        | Op::IndexL { dst, x: a, i: b } => {
            r(&mut w, &[a, b]);
            o(&mut w, &[dst]);
        }
        Op::IndexK { dst, i, .. } => {
            r(&mut w, &[i]);
            o(&mut w, &[dst]);
        }
        Op::Neg { dst, a }
        | Op::Not { dst, a }
        | Op::AddIK { dst, a, .. }
        | Op::SubIK { dst, a, .. }
        | Op::MulIK { dst, a, .. }
        | Op::DivIK { dst, a, .. }
        | Op::ModIK { dst, a, .. }
        | Op::BitIK { dst, a, .. }
        | Op::BitNot { dst, a }
        | Op::TestTag { dst, r: a, .. }
        | Op::Field { dst, x: a, .. }
        | Op::FieldAt { dst, x: a, .. } => {
            r(&mut w, &[a]);
            o(&mut w, &[dst]);
        }
        Op::Jmp { .. } | Op::JmpRelease { .. } | Op::Fail { .. } | Op::Ret { .. } => {}
        Op::JmpF { c: a, .. }
        | Op::JmpT { c: a, .. }
        | Op::JmpCmpIK { a, .. }
        | Op::JmpNotTag { r: a, .. }
        | Op::CheckTag { r: a, .. }
        | Op::SwitchTag { r: a, .. } => r(&mut w, &[a]),
        Op::JmpCmp { a, b, .. }
        | Op::JmpCmpI { a, b, .. }
        | Op::JmpCmpF { a, b, .. }
        | Op::JmpEqT { a, b, .. }
        | Op::CheckInts { a, b }
        | Op::ForRange { c: a, end: b, .. } => r(&mut w, &[a, b]),
        Op::TextPat { r: x, pat, .. } => {
            r(&mut w, &[x]);
            o(&mut w, &p.text_pats[pat as usize].slots);
        }
        Op::Range { dst, lo, hi, .. } => {
            r(&mut w, &[lo, hi]);
            o(&mut w, &[dst]);
        }
        Op::Grid { f, dst, a, b, c, d } => {
            r(&mut w, &[a, b, c, d]);
            o(&mut w, &[dst]);
            if matches!(f, GridFn::Near | GridFn::Near8) {
                o(&mut w, &[c]);
            }
        }
        Op::With { dst, x, spec } => {
            r(&mut w, &[x]);
            let ws = &p.withs[spec as usize];
            mv(&mut w, ws.start, ws.fields.len() as u32);
            o(&mut w, &[dst]);
        }
        Op::Try { dst, x, ret, .. } => {
            r(&mut w, &[x]);
            o(&mut w, &[dst, ret]);
        }
        Op::Call { dst, f, start, n } => {
            r(&mut w, &[f]);
            mv(&mut w, start, n);
            o(&mut w, &[dst]);
        }
        Op::CallDef { dst, proto, start } => {
            mv(&mut w, start, prog.protos[proto as usize].nparams);
            o(&mut w, &[dst]);
        }
        Op::CallB { dst, n, a, .. } => {
            for &x in &a[..n as usize] {
                get(&mut w, x);
            }
            o(&mut w, &[dst]);
        }
        Op::Mut { dst, spec } => {
            let s = &p.muts[spec as usize];
            for &x in &s.args {
                get(&mut w, x);
            }
            r(&mut w, &[s.root]);
            r(&mut w, &s.path);
            o(&mut w, &[s.root, dst]);
        }
        Op::HeapPop { p: a, v, h } => {
            r(&mut w, &[h]);
            o(&mut w, &[h, a, v]);
        }
        Op::SetIndex { root, i, v } => {
            get(&mut w, v);
            r(&mut w, &[root, i]);
            o(&mut w, &[root]);
        }
        Op::Require { c, .. } => {
            r(&mut w, &[c]);
            w.reads.extend(0..p.nparams);
        }
        Op::Ensure { c, result, .. } => {
            r(&mut w, &[c, result]);
            w.reads.extend(0..p.nparams);
        }
        Op::RangeNext { c, end, .. } => {
            r(&mut w, &[c, end]);
            o(&mut w, &[c]);
        }
        Op::ListStep { src, idx, x, .. } => {
            r(&mut w, &[src, idx]);
            o(&mut w, &[x, idx]);
        }
        Op::CharsStep { src, idx, x, .. } => {
            r(&mut w, &[src, idx, idx + 1]);
            o(&mut w, &[x, idx, idx + 1]);
        }
        Op::ListPairStep { src, idx, a, .. } => {
            r(&mut w, &[src, idx]);
            o(&mut w, &[a, a + 1, idx]);
        }
        Op::IterStep { src, idx, a, b, .. } => {
            r(&mut w, &[src, idx]);
            o(&mut w, &[src, idx, a, b]);
        }
    }
    for v in [&mut w.reads, &mut w.outs, &mut w.moved] {
        v.retain(|&r| r != NO_REG);
        for r in v.iter_mut() {
            *r &= !TAKE;
        }
        v.sort_unstable();
        v.dedup();
    }
    // An output is reloaded, not assumed empty.
    let outs = w.outs.clone();
    w.moved.retain(|r| !outs.contains(r));
    w
}

/// The kinds of registers after op, from the kinds before it (k). Models the VM's semantics, so it holds
/// on the inline paths and on the slow ones alike: a typed instruction's operands are of its type
/// afterwards, because otherwise it would have failed.
fn effect(op: &Op, p: &Proto, prog: &Program, k: &mut [K]) {
    use K::*;
    fn set(k: &mut [K], r: Reg, v: K) {
        if r != NO_REG {
            k[(r & !TAKE) as usize] = v;
        }
    }
    fn took(k: &mut [K], r: Reg) {
        if r != NO_REG && r & TAKE != 0 {
            k[(r & !TAKE) as usize] = Scal;
        }
    }
    fn range(k: &mut [K], s: Reg, n: u32) {
        for r in s..s + n {
            k[r as usize] = Scal;
        }
    }
    match *op {
        Op::Const { dst, k: c } => set(k, dst, K::of(&p.consts[c as usize])),
        Op::IntK { dst, .. } => set(k, dst, Int),
        Op::Unit { dst } | Op::BuiltinV { dst, .. } => set(k, dst, Scal),
        Op::Bool { dst, .. } => set(k, dst, Bool),
        Op::Move { dst, src } => {
            let v = k[(src & !TAKE) as usize];
            took(k, src);
            set(k, dst, v);
        }
        Op::Clear { r } => set(k, r, Scal),
        Op::Global { dst, .. } | Op::Cap { dst, .. } | Op::Func { dst, .. } | Op::ListNew { dst, .. } => {
            set(k, dst, Any)
        }
        Op::Closure { dst, start, n, .. } | Op::List { dst, start, n } => {
            range(k, start, n);
            set(k, dst, Any);
        }
        Op::Data { dst, start, n, .. } => {
            range(k, start, n);
            set(k, dst, if n == 0 { Scal } else { Any });
        }
        Op::Append { list, x } => {
            took(k, x);
            set(k, list, Any);
        }
        Op::Some { dst, x } => {
            let int = k[(x & !TAKE) as usize] == Int;
            took(k, x);
            set(k, dst, if int { Scal } else { Any });
        }
        Op::Bin { dst, .. } | Op::ConcatT { dst, .. } | Op::Range { dst, .. } => set(k, dst, Any),
        Op::Neg { dst, a } => {
            let v = match k[(a & !TAKE) as usize] {
                Int => Int,
                Float => Float,
                _ => Any,
            };
            set(k, dst, v);
        }
        Op::Not { dst, a } => {
            set(k, a, Bool);
            set(k, dst, Bool);
        }
        Op::AddI { dst, a, b }
        | Op::SubI { dst, a, b }
        | Op::MulI { dst, a, b }
        | Op::DivI { dst, a, b }
        | Op::ModI { dst, a, b }
        | Op::BitI { dst, a, b, .. } => {
            set(k, a, Int);
            set(k, b, Int);
            set(k, dst, Int);
        }
        Op::AddIK { dst, a, .. }
        | Op::SubIK { dst, a, .. }
        | Op::MulIK { dst, a, .. }
        | Op::DivIK { dst, a, .. }
        | Op::ModIK { dst, a, .. }
        | Op::BitIK { dst, a, .. }
        | Op::BitNot { dst, a } => {
            set(k, a, Int);
            set(k, dst, Int);
        }
        Op::ArithF { dst, a, b, .. } => {
            set(k, a, Float);
            set(k, b, Float);
            set(k, dst, Float);
        }
        Op::CmpI { dst, a, b, .. } => {
            set(k, a, Int);
            set(k, b, Int);
            set(k, dst, Bool);
        }
        Op::CmpF { dst, a, b, .. } => {
            set(k, a, Float);
            set(k, b, Float);
            set(k, dst, Bool);
        }
        Op::EqT { dst, .. } | Op::TestTag { dst, .. } | Op::TestEq { dst, .. } => set(k, dst, Bool),
        Op::JmpF { c, .. } | Op::JmpT { c, .. } => set(k, c, Bool),
        Op::JmpCmpI { a, b, .. } | Op::CheckInts { a, b } => {
            set(k, a, Int);
            set(k, b, Int);
        }
        Op::JmpCmpF { a, b, .. } => {
            set(k, a, Float);
            set(k, b, Float);
        }
        Op::TextPat { pat, .. } => {
            for &s in &p.text_pats[pat as usize].slots {
                set(k, s, Any);
            }
        }
        Op::Field { dst, .. }
        | Op::FieldAt { dst, .. }
        | Op::Index { dst, .. }
        | Op::IndexL { dst, .. }
        | Op::IndexK { dst, .. } => set(k, dst, Any),
        Op::Grid {
            f: GridFn::Near | GridFn::Near8,
            dst,
            c,
            ..
        } => {
            // A position inside a grid (always a packed Pos), or Unit.
            set(k, c, Int);
            set(k, dst, Scal);
        }
        Op::Grid { f, dst, .. } => set(k, dst, if f == GridFn::Has { Bool } else { Any }),
        Op::With { dst, spec, .. } => {
            let w = &p.withs[spec as usize];
            range(k, w.start, w.fields.len() as u32);
            set(k, dst, Any);
        }
        Op::Try { dst, ret, .. } => {
            set(k, dst, Any);
            set(k, ret, Any);
        }
        Op::Call { dst, start, n, .. } => {
            range(k, start, n);
            set(k, dst, Any);
        }
        Op::CallDef { dst, proto, start } => {
            range(k, start, prog.protos[proto as usize].nparams);
            set(k, dst, Any);
        }
        Op::CallB { dst, b, n: 1, a } if bit_builtin(b) || b as usize == *LENGTH || b as usize == *HEAP_LENGTH => {
            took(k, a[0]);
            set(k, dst, Int);
        }
        Op::CallB { dst, b, n: 1, a } if b as usize == *IS_EMPTY || b as usize == *HEAP_IS_EMPTY => {
            took(k, a[0]);
            set(k, dst, Bool);
        }
        Op::CallB { dst, b, n: 2, a } if b as usize == *MIN || b as usize == *MAX => {
            // Inline for two Ints, which always gives an Int.
            let ints = a[..2].iter().all(|&r| k[(r & !TAKE) as usize] == Int);
            took(k, a[0]);
            took(k, a[1]);
            set(k, dst, if ints { Int } else { Any });
        }
        Op::CallB { dst, n, a, .. } => {
            for &r in &a[..n as usize] {
                took(k, r);
            }
            set(k, dst, Any);
        }
        Op::Mut { dst, spec } => {
            let s = &p.muts[spec as usize];
            for &r in &s.args {
                took(k, r);
            }
            set(k, s.root, Any);
            set(k, dst, Any);
        }
        Op::HeapPop { p: a, v, h } => {
            set(k, h, Any);
            set(k, a, Any);
            set(k, v, Any);
        }
        Op::SetIndex { root, v, .. } => {
            took(k, v);
            set(k, root, Any);
        }
        Op::ForRange { c, end, .. } | Op::RangeNext { c, end, .. } => {
            set(k, c, Int);
            set(k, end, Int);
        }
        Op::ListStep { idx, x, .. } => {
            set(k, idx, Int);
            set(k, x, Any);
        }
        Op::CharsStep { idx, x, .. } => {
            set(k, idx, Int);
            // Checked only when the loop goes on.
            k[(idx + 1) as usize] = k[(idx + 1) as usize].join(Int);
            set(k, x, Any);
        }
        Op::ListPairStep { idx, a, .. } => {
            set(k, idx, Int);
            set(k, a, Any);
            set(k, a + 1, Any);
        }
        Op::IterStep { src, idx, a, b, .. } => {
            set(k, src, Any);
            set(k, idx, Int);
            set(k, a, Any);
            set(k, b, Any);
        }
        Op::Jmp { .. }
        | Op::JmpRelease { .. }
        | Op::JmpCmp { .. }
        | Op::JmpCmpIK { .. }
        | Op::JmpEqT { .. }
        | Op::JmpNotTag { .. }
        | Op::CheckTag { .. }
        | Op::SwitchTag { .. }
        | Op::Ret { .. }
        | Op::Require { .. }
        | Op::Ensure { .. }
        | Op::Fail { .. } => {}
    }
}

/// Per register of p: whether it never holds a value with an object (its kind is never Any).
fn scalar_regs(fl: &Flow, p: &Proto, prog: &Program) -> Vec<bool> {
    let n = p.code.len();
    let mut ok: Vec<bool> = fl.init.iter().map(|&k| k != K::Any).collect();
    let mut note = |k: &[K]| {
        for (r, &x) in k.iter().enumerate() {
            if x == K::Any {
                ok[r] = false;
            }
        }
    };
    for l in 0..n {
        let Some(ks) = &fl.kinds[l] else { continue };
        let mut k = ks.clone();
        let mut i = l;
        loop {
            note(&k);
            effect_at(&fl.hints, i, p, prog, &mut k);
            note(&k);
            if i + 1 >= n || fl.leader[i + 1] {
                break;
            }
            i += 1;
        }
    }
    ok
}

/// The exit of a loop step that writes its variables only when the loop goes on.
fn step_exit(op: &Op) -> Option<usize> {
    match *op {
        Op::ListStep { exit, top, .. } | Op::IterStep { exit, top, .. } if exit != top => Some(exit as usize),
        _ => None,
    }
}

/// The proto's blocks: which instructions start one, and the register kinds on entry to each.
struct Flow {
    leader: Vec<bool>,
    kinds: Vec<Option<Vec<K>>>,
    osr: Vec<usize>,
    /// Per instruction: the registers it leaves with a kind the checker proved (Proto::dst_kinds).
    hints: Vec<Vec<(Reg, K)>>,
    /// The kinds on entry: parameters of a def have their declared kinds.
    init: Vec<K>,
    /// Per instruction that ends a block (other than a return): the registers it does not use that no
    /// successor reads before writing. One that may hold an object is released there (`body`), so a
    /// loop whose body reuses a register for Ints does not inherit the object kind from before it.
    kills: Vec<Vec<Reg>>,
    /// Per instruction: the registers read before being written from there on (bit r of word r / 64).
    live: Vec<Vec<u64>>,
}

/// Whether register r is in the bit set s.
fn has(s: &[u64], r: Reg) -> bool {
    s[(r / 64) as usize] >> (r % 64) & 1 != 0
}

/// Backward liveness of the proto's registers: per instruction, those read before written from it on.
fn liveness(p: &Proto, prog: &Program, succ: &dyn Fn(usize) -> Option<Vec<usize>>) -> Vec<Vec<u64>> {
    let n = p.code.len();
    let words = (p.nregs as usize).div_ceil(64).max(1);
    let mut uses: Vec<Vec<Reg>> = vec![];
    let mut defs: Vec<Vec<Reg>> = vec![];
    for op in &p.code {
        let w = rw(op, p, prog);
        let mut u = w.reads.clone();
        if let Op::Ret { r, .. } = *op {
            u.push(r & !TAKE);
        }
        uses.push(u);
        defs.push(w.outs.iter().copied().filter(|r| !w.reads.contains(r)).collect());
    }
    let nexts: Vec<Vec<usize>> = (0..n)
        .map(|i| match succ(i) {
            Some(ss) => ss.into_iter().filter(|&s| s < n).collect(),
            None if i + 1 < n => vec![i + 1],
            None => vec![],
        })
        .collect();
    let mut live = vec![vec![0u64; words]; n];
    let mut changed = true;
    while changed {
        changed = false;
        for i in (0..n).rev() {
            let mut s = vec![0u64; words];
            for &j in &nexts[i] {
                for (a, b) in s.iter_mut().zip(&live[j]) {
                    *a |= b;
                }
            }
            for &r in &defs[i] {
                s[(r / 64) as usize] &= !(1 << (r % 64));
            }
            for &r in &uses[i] {
                s[(r / 64) as usize] |= 1 << (r % 64);
            }
            if s != live[i] {
                live[i] = s;
                changed = true;
            }
        }
    }
    live
}

/// effect, then the checker's kind for the instruction's result.
fn effect_at(fl_hints: &[Vec<(Reg, K)>], i: usize, p: &Proto, prog: &Program, k: &mut [K]) {
    effect(&p.code[i], p, prog, k);
    for &(r, h) in &fl_hints[i] {
        k[r as usize] = h;
    }
}

fn kind_of(k: Kind) -> Option<K> {
    match k {
        Kind::Int => Some(K::Int),
        Kind::Float => Some(K::Float),
        Kind::Bool => Some(K::Bool),
        _ => None,
    }
}

fn flow(p: &Proto, prog: &Program, release: bool) -> Flow {
    let n = p.code.len();
    let mut leader = vec![false; n + 1];
    leader[0] = true;
    let mut osr = vec![];
    let succ = |i: usize| -> Option<Vec<usize>> {
        match p.code[i] {
            Op::SwitchTag { table, .. } => Some(switch_targets(p, table)),
            ref op => succs(op, i, release),
        }
    };
    for i in 0..n {
        if let Some(ss) = succ(i) {
            for s in ss {
                leader[s] = true;
            }
            leader[i + 1] = true;
        }
        if is_back_edge(&p.code[i], i) {
            leader[i] = true;
            osr.push(i);
        }
    }
    let nregs = p.nregs as usize;
    let live = liveness(p, prog, &succ);
    // Loop heads: the targets of back edges.
    let mut head = vec![false; n + 1];
    for (i, op) in p.code.iter().enumerate() {
        if is_back_edge(op, i)
            && let Some(ss) = succ(i)
        {
            for s in ss.into_iter().filter(|&s| s <= i) {
                head[s] = true;
            }
        }
    }
    let mut kills = vec![vec![]; n];
    for i in 0..n {
        let ss = succ(i);
        let last = ss.is_some() || i + 1 >= n || leader[i + 1];
        let ss = match ss {
            Some(ss) if ss.is_empty() => continue,
            Some(ss) => ss,
            None if i + 1 < n => vec![i + 1],
            None => continue,
        };
        // Only where control enters a loop: there the release runs once, not once per iteration.
        if !last || !ss.iter().any(|&s| s > i && head[s]) {
            continue;
        }
        let w = rw(&p.code[i], p, prog);
        for r in 0..p.nregs {
            if !ss.iter().any(|&s| s < n && has(&live[s], r))
                && !w.reads.contains(&r)
                && !w.outs.contains(&r)
                && !w.moved.contains(&r)
            {
                kills[i].push(r);
            }
        }
    }
    let mut hints = vec![vec![]; n];
    for &(i, r, k) in &p.dst_kinds {
        if let Some(k) = kind_of(k) {
            hints[i as usize].push((r, k));
        }
    }
    let mut kinds: Vec<Option<Vec<K>>> = vec![None; n + 1];
    let mut init = vec![K::Scal; nregs];
    for (r, k) in init.iter_mut().enumerate().take(p.nparams as usize) {
        // The checker proves a def's arguments; the CLI checks those of part1, part2 and main.
        *k = p
            .param_kinds
            .get(r)
            .copied()
            .flatten()
            .and_then(kind_of)
            .unwrap_or(K::Any);
    }
    kinds[0] = Some(init.clone());
    let mut work = vec![0usize];
    while let Some(l) = work.pop() {
        let mut k = kinds[l].clone().unwrap();
        let mut i = l;
        loop {
            for &r in &kills[i] {
                if k[r as usize] == K::Any {
                    k[r as usize] = K::Scal;
                }
            }
            // A loop step's hints hold where the loop goes on, not at its exit (`step_exit`).
            let exit_kinds = step_exit(&p.code[i]).filter(|_| !hints[i].is_empty()).map(|e| {
                let mut k0 = k.clone();
                effect(&p.code[i], p, prog, &mut k0);
                (e, k0)
            });
            effect_at(&hints, i, p, prog, &mut k);
            let ss = succ(i);
            let ss = match ss {
                None if i + 1 < n && !leader[i + 1] => {
                    i += 1;
                    continue;
                }
                None => vec![i + 1],
                Some(ss) => ss,
            };
            for s in ss {
                if s >= n {
                    continue;
                }
                let k = match &exit_kinds {
                    Some((e, k0)) if *e == s => k0,
                    _ => &k,
                };
                let changed = match &mut kinds[s] {
                    None => {
                        kinds[s] = Some(k.clone());
                        true
                    }
                    Some(old) => {
                        let mut ch = false;
                        for (o, &x) in old.iter_mut().zip(k) {
                            let j = o.join(x);
                            if j != *o {
                                *o = j;
                                ch = true;
                            }
                        }
                        ch
                    }
                };
                if changed && !work.contains(&s) {
                    work.push(s);
                }
            }
            break;
        }
    }
    Flow {
        leader,
        kinds,
        osr,
        hints,
        init,
        kills,
        live,
    }
}

/// Executable memory, a whole number of pages per function, never freed (a run compiles few).
fn exec_copy(code: &[u8]) -> Option<usize> {
    let size = code.len().div_ceil(4096) * 4096;
    #[cfg(windows)]
    {
        use std::ffi::c_void;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn VirtualAlloc(addr: *mut c_void, size: usize, ty: u32, protect: u32) -> *mut c_void;
            fn VirtualProtect(addr: *mut c_void, size: usize, new: u32, old: *mut u32) -> i32;
            fn FlushInstructionCache(process: *mut c_void, addr: *const c_void, size: usize) -> i32;
            fn GetCurrentProcess() -> *mut c_void;
        }
        const MEM_COMMIT_RESERVE: u32 = 0x1000 | 0x2000;
        const PAGE_READWRITE: u32 = 0x04;
        const PAGE_EXECUTE_READ: u32 = 0x20;
        // SAFETY: a fresh allocation of size bytes, written before it is made executable.
        unsafe {
            let p = VirtualAlloc(std::ptr::null_mut(), size, MEM_COMMIT_RESERVE, PAGE_READWRITE);
            if p.is_null() {
                return None;
            }
            std::ptr::copy_nonoverlapping(code.as_ptr(), p as *mut u8, code.len());
            let mut old = 0;
            if VirtualProtect(p, size, PAGE_EXECUTE_READ, &mut old) == 0 {
                return None;
            }
            FlushInstructionCache(GetCurrentProcess(), p, size);
            Some(p as usize)
        }
    }
    #[cfg(unix)]
    {
        use std::ffi::c_void;
        unsafe extern "C" {
            fn mmap(addr: *mut c_void, len: usize, prot: i32, flags: i32, fd: i32, off: i64) -> *mut c_void;
            fn mprotect(addr: *mut c_void, len: usize, prot: i32) -> i32;
        }
        #[cfg(target_os = "macos")]
        const MAP_ANON: i32 = 0x1000;
        #[cfg(not(target_os = "macos"))]
        const MAP_ANON: i32 = 0x20;
        // SAFETY: a fresh private mapping of size bytes, written before it is made executable.
        unsafe {
            let p = mmap(std::ptr::null_mut(), size, 3, 0x02 | MAP_ANON, -1, 0);
            if p as isize == -1 {
                return None;
            }
            std::ptr::copy_nonoverlapping(code.as_ptr(), p as *mut u8, code.len());
            if mprotect(p, size, 5) != 0 {
                return None;
            }
            Some(p as usize)
        }
    }
}

/// The function relocations to this binary count from: the binary moves as a whole, so an address in
/// it is anchor() plus the same offset in every run of the same binary.
fn anchor() -> usize {
    h_step as *const () as usize
}

/// Copies functions' code into executable memory, filling in their relocations; their addresses, or
/// None when a relocation does not fit this program or there is no executable memory.
fn link(prog: &Program, funcs: &[&Code], table: usize) -> Option<Vec<usize>> {
    if funcs.is_empty() {
        return Some(vec![]);
    }
    let mut buf: Vec<u8> = vec![];
    let mut at = vec![];
    for f in funcs {
        buf.resize(buf.len().next_multiple_of(64), 0);
        at.push(buf.len());
        buf.extend(&f.bytes);
    }
    for (f, &base) in funcs.iter().zip(&at) {
        for r in &f.relocs {
            let v = match r.target {
                Target::Image => (anchor() as i64).wrapping_add(r.addend),
                Target::Table if r.addend >= 0 && (r.addend as usize) < prog.protos.len() * 8 => {
                    table as i64 + r.addend
                }
                Target::Table => return None,
                Target::Const => {
                    let c = prog.protos.get(r.pid as usize)?.consts.get(r.idx as usize)?;
                    if !c.holds_rc() {
                        return None;
                    }
                    (bits_ref(c).hi as i64).wrapping_add(r.addend)
                }
            };
            let o = base + r.off as usize;
            buf.get_mut(o..o + 8)?.copy_from_slice(&v.to_le_bytes());
        }
    }
    let p = exec_copy(&buf)?;
    Some(at.iter().map(|&o| p + o).collect())
}

/// The target Cranelift compiles for: this machine, with the native tier's settings.
fn isa() -> Option<OwnedTargetIsa> {
    let mut fb = settings::builder();
    for (k, v) in [
        ("opt_level", "speed"),
        ("enable_verifier", if cfg!(debug_assertions) { "true" } else { "false" }),
        ("enable_probestack", "true"),
        ("probestack_strategy", "inline"),
        ("unwind_info", "false"),
        ("regalloc_algorithm", "backtracking"),
    ] {
        fb.set(k, v).ok()?;
    }
    cranelift_native::builder().ok()?.finish(settings::Flags::new(fb)).ok()
}

/// What compiled code depends on besides the program and this binary: the target's features and the
/// layout of values (part of the cache's key).
fn machine() -> Option<String> {
    let lay = probe()?;
    let isa = isa()?;
    let mut m = format!("{} {} {lay:?}", isa.triple(), isa.flags());
    for f in isa.isa_flags() {
        m.push_str(&format!(" {}={}", f.name, f.value_string()));
    }
    Some(m)
}

/// Cranelift's state for compiling functions, on the thread that compiles.
struct Compiler {
    isa: OwnedTargetIsa,
    layout: Layout,
    ctx: Context,
    fctx: FunctionBuilderContext,
    /// The Rcs of the program's constants, which `ic` must not embed (`Lower::addr`).
    rc_consts: std::collections::HashSet<u64>,
}

/// The cache file of this run's program (native_cache.rs): what it held, and what this run added.
struct Cached {
    dir: std::path::PathBuf,
    name: u64,
    /// The program's fingerprint, once computed (`cache::fingerprint`).
    fp: Option<u64>,
    entry: cache::Entry,
    /// Whether this run added to entry, so it is to be saved.
    dirty: bool,
    /// Seconds spent compiling what entry has and the file does not.
    pending: f64,
    /// Whether there was no file at the start (so saving makes one).
    fresh: bool,
    /// Whether to save whatever compiled (LOCUS_NATIVE=all, which tests the cache), not only what is
    /// worth a file write (`SAVE_MIN`).
    always: bool,
}

/// Compile time that is worth writing the cache file for: a write costs about 0.6 ms here (Windows),
/// and a run that compiles less loses more on the write than the next run gains.
const SAVE_MIN: f64 = 0.001;

/// How long the compiling thread waits for more work before it saves (`Cached::save`).
const SAVE_IDLE: std::time::Duration = std::time::Duration::from_millis(20);

impl Cached {
    /// The program's fingerprint, computing it the first time.
    fn fingerprint(&mut self, prog: &Program) -> Option<u64> {
        if self.fp.is_none() {
            self.fp = machine().and_then(|m| cache::fingerprint(prog, &m));
        }
        self.fp
    }

    /// Writes the cache file if this run added to it since the last write, and enough to be worth it.
    fn save(&mut self, prog: &Program) {
        if !self.dirty || !self.always && self.pending < SAVE_MIN {
            return;
        }
        self.dirty = false;
        self.pending = 0.0;
        if let Some(fp) = self.fingerprint(prog) {
            let t0 = std::time::Instant::now();
            cache::save(&self.dir, self.name, fp, &self.entry, std::mem::take(&mut self.fresh));
            if std::env::var_os("LOCUS_NATIVE_DEBUG").is_some() {
                eprintln!(
                    "native: saved {} functions to the cache in {:.3} ms ({})",
                    self.entry.funcs.len(),
                    t0.elapsed().as_secs_f64() * 1000.0,
                    std::thread::current().name().unwrap_or("main")
                );
            }
        }
    }
}

/// What was compiled, for `LOCUS_NATIVE_STATS`.
#[derive(Default)]
pub struct Stats {
    pub compiled: Vec<String>,
    pub refused: Vec<String>,
    /// Functions whose code came from the cache.
    pub cached: Vec<String>,
    /// Time spent compiling, in seconds.
    pub secs: f64,
}

/// The program, for the compiling thread, which only reads its code and constants (never a reference
/// count). It must outlive the thread (`Jit::new` takes it as 'static).
struct ProgRef(*const Program);
// SAFETY: see ProgRef; the main thread never changes a Program while it runs.
unsafe impl Send for ProgRef {}

const NONE: u8 = 0;
const ASKED: u8 = 1;
const DONE: u8 = 2;
const REFUSED: u8 = 3;

/// The native tier of one run: a table of each proto's code, filled by a compiling thread (or, with
/// LOCUS_NATIVE=all, by the caller) as functions get hot.
pub struct Jit {
    /// Per proto: the address of its native code, or 0; then, per proto, its number of parameters
    /// (which a call of a closure checks). Native code reads it to call other functions.
    pub table: Arc<[AtomicUsize]>,
    state: Arc<[AtomicU8]>,
    pub stats: Arc<Mutex<Stats>>,
    prog: *const Program,
    release: bool,
    /// Compiling on the caller's thread (LOCUS_NATIVE=all), made at the first request.
    sync: Option<Option<Compiler>>,
    /// Requests to the compiling thread, started at the first request.
    tx: Option<Sender<u32>>,
    /// The cache file this run loaded from and saves to, unless LOCUS_CACHE=off.
    cache: Option<Arc<Mutex<Cached>>>,
}

impl Compiler {
    /// The compiler for this machine, or None where Cranelift has no back end or values are laid out
    /// differently than the inline code assumes.
    fn new(prog: &Program) -> Option<Compiler> {
        let layout = probe()?;
        let isa = isa()?;
        let rc_consts = (prog.protos.iter().flat_map(|p| &p.consts))
            .filter(|c| c.holds_rc())
            .map(|c| bits_ref(c).hi)
            .collect();
        Some(Compiler {
            isa,
            layout,
            ctx: Context::new(),
            fctx: FunctionBuilderContext::new(),
            rc_consts,
        })
    }

    /// Compiles proto p, publishing its address in table (or REFUSED in state), and adds it to the
    /// cache file's entry.
    #[allow(clippy::too_many_arguments)]
    fn compile(
        &mut self,
        prog: &Program,
        p: u32,
        release: bool,
        table: &[AtomicUsize],
        state: &[AtomicU8],
        stats: &Mutex<Stats>,
        cache: Option<&Mutex<Cached>>,
    ) {
        let t0 = std::time::Instant::now();
        let mut deterministic = true;
        let r = self
            .build(prog, p, release, table.as_ptr() as i64)
            .and_then(|(code, keep)| {
                let f = link(prog, &[&code], table.as_ptr() as usize).ok_or_else(|| {
                    deterministic = false;
                    "no executable memory".to_string()
                })?[0];
                match cache {
                    Some(c) if keep => {
                        let mut c = c.lock().unwrap();
                        c.entry.funcs.push(code);
                        c.dirty = true;
                        c.pending += t0.elapsed().as_secs_f64();
                    }
                    _ if std::env::var_os("LOCUS_NATIVE_DEBUG").is_some() && !keep => {
                        eprintln!(
                            "native: {} not cached: an address went in as a constant",
                            prog.protos[p as usize].name
                        )
                    }
                    _ => {}
                }
                Ok(f)
            });
        let secs = t0.elapsed().as_secs_f64();
        let name = prog.protos[p as usize].name.clone();
        if std::env::var_os("LOCUS_NATIVE_DEBUG").is_some() {
            let pr = &prog.protos[p as usize];
            eprintln!(
                "native: {} ({} instructions, {} registers): {:.3} ms, {} bytes",
                pr.name,
                pr.code.len(),
                pr.nregs,
                secs * 1000.0,
                self.ctx.compiled_code().map_or(0, |c| c.code_buffer().len())
            );
        }
        let mut st = stats.lock().unwrap();
        st.secs += secs;
        match r {
            Ok(f) => {
                table[p as usize].store(f, Ordering::Release);
                state[p as usize].store(DONE, Ordering::Release);
                st.compiled.push(name);
            }
            Err(e) => {
                if std::env::var_os("LOCUS_NATIVE_DEBUG").is_some() {
                    eprintln!("native: {name} not compiled: {e}");
                }
                state[p as usize].store(REFUSED, Ordering::Release);
                st.refused.push(name);
                if let (Some(c), true) = (cache, deterministic) {
                    let mut c = c.lock().unwrap();
                    c.entry.refused.push(p);
                    c.dirty = true;
                }
            }
        }
    }

    /// Compiles proto pid; its code, and whether it may be cached (no address went in through `ic`).
    fn build(&mut self, prog: &Program, pid: u32, release: bool, table: i64) -> Result<(Code, bool), String> {
        let p = &prog.protos[pid as usize];
        if p.code.is_empty() {
            return Err("no code".into());
        }
        if !release && (p.prov_ret || !p.prov_sites.is_empty()) {
            // Where a None or Err came from is noted by the VM (prov.rs), outside --release only.
            return Err("notes where a None or Err came from".into());
        }
        let cc = CallConv::SystemV;
        let sig = |params: &[ir::Type], rets: &[ir::Type]| {
            let mut s = Signature::new(cc);
            s.params.extend(params.iter().map(|&t| AbiParam::new(t)));
            s.returns.extend(rets.iter().map(|&t| AbiParam::new(t)));
            s
        };
        let native_sig = sig(&[I64; 4], &[I64, I64]);
        self.ctx.clear();
        self.ctx.func = Function::with_name_signature(UserFuncName::default(), native_sig.clone());
        let fl = flow(p, prog, release);
        let fcfg = self.isa.frontend_config();
        let (syms, pinned) = {
            let mut b = FunctionBuilder::new(&mut self.ctx.func, &mut self.fctx);
            let sigs = Sigs {
                native: b.import_signature(native_sig),
                step: b.import_signature(sig(&[I64; 5], &[I64])),
                unwind: b.import_signature(sig(&[I64; 3], &[])),
                drop: b.import_signature(sig(&[I64; 2], &[])),
                callb: b.import_signature(sig(&[I64; 4], &[I64, I64])),
                w1: b.import_signature(sig(&[I64; 1], &[I64, I64])),
                w2: b.import_signature(sig(&[I64; 2], &[I64, I64])),
                w3: b.import_signature(sig(&[I64; 3], &[I64, I64])),
                w4: b.import_signature(sig(&[I64; 4], &[I64, I64])),
                w6: b.import_signature(sig(&[I64; 6], &[I64, I64])),
                quick: b.import_signature(sig(&[I64; 5], &[I64, I64])),
            };
            let nregs = p.nregs as usize;
            let var: Vec<Variable> = (0..nregs).map(|_| b.declare_var(I64)).collect();
            let region = |b: &mut FunctionBuilder, id: u32, d: &'static str| {
                let r = b.func.dfg.alias_regions.insert(AliasRegionData {
                    user_id: id,
                    description: d.into(),
                });
                MemFlagsData::trusted().with_alias_region(Some(r))
            };
            let m_slot = region(&mut b, 1, "registers");
            let m_heap = region(&mut b, 2, "values");
            let m_vm = region(&mut b, 3, "vm");
            let m_args = region(&mut b, 4, "arguments");
            let m_reg: Vec<MemFlagsData> = (0..nregs as u32).map(|r| region(&mut b, 16 + r, "register")).collect();
            let slot = b.create_sized_stack_slot(StackSlotData::new(
                StackSlotKind::ExplicitSlot,
                ((nregs + 3) * 16) as u32,
                4,
            ));
            let entry = b.create_block();
            b.append_block_params_for_function_params(entry);
            b.switch_to_block(entry);
            let ps = b.block_params(entry).to_vec();
            let (vm, regs, caps, ent) = (ps[0], ps[1], ps[2], ps[3]);
            let sp = b.ins().stack_addr(I64, slot, 0);
            let n = p.code.len();
            let blk: Vec<Option<Block>> = (0..n).map(|i| fl.leader[i].then(|| b.create_block())).collect();
            let err = b.create_block();
            b.append_block_param(err, I64);
            let fail = b.create_block();
            let ret = b.create_block();
            b.append_block_param(ret, I64);
            b.append_block_param(ret, I64);
            let mut l = Lower {
                b,
                lay: &self.layout,
                prog,
                p,
                pid,
                release,
                table,
                var,
                sp,
                m_slot,
                m_reg,
                m_heap,
                m_vm,
                m_args,
                k: fl.init.clone(),
                after: fl.init.clone(),
                vm,
                caps,
                blk,
                err,
                fail,
                ret,
                rel: vec![false; nregs],
                sigs,
                entry,
                consts: Default::default(),
                rc_consts: &self.rc_consts,
                syms: vec![],
                funcs: Default::default(),
                gvs: Default::default(),
                pinned: false,
                inlined: 0,
                cleared: vec![],
            };
            l.entry(regs, ent, &fl);
            l.body(&fl);
            l.err_exit();
            l.b.seal_all_blocks();
            l.b.finalize(fcfg);
            (l.syms, l.pinned)
        };
        if let Some(d) = std::env::var_os("LOCUS_NATIVE_IR") {
            let _ = std::fs::write(
                std::path::Path::new(&d).join(format!("{}.clif", p.name.replace(['/', ':', '@', ' '], "_"))),
                self.ctx.func.display().to_string(),
            );
        }
        let asm = std::env::var_os("LOCUS_NATIVE_ASM");
        self.ctx.set_disasm(asm.is_some());
        let code = self
            .ctx
            .compile(&*self.isa, &mut ControlPlane::default())
            .map_err(|e| format!("{:?}", e.inner))?;
        if let (Some(d), Some(v)) = (asm, code.vcode.as_ref()) {
            let _ = std::fs::write(
                std::path::Path::new(&d).join(format!("{}.s", p.name.replace(['/', ':', '@', ' '], "_"))),
                v,
            );
        }
        let bytes = code.code_buffer().to_vec();
        let raw = code.buffer.relocs().to_vec();
        let mut relocs = vec![];
        for r in raw {
            let s = match (&r.target, r.kind) {
                (RelocTarget::ExternalName(ExternalName::User(n)), Reloc::Abs8) => {
                    syms[self.ctx.func.params.user_named_funcs()[*n].index as usize]
                }
                _ => return Err(format!("code needs a relocation {:?} to {:?}", r.kind, r.target)),
            };
            let (target, pid, idx, addend) = match s {
                Sym::Image(a) => (Target::Image, 0, 0, (a as i64).wrapping_sub(anchor() as i64)),
                Sym::Table => (Target::Table, 0, 0, 0),
                Sym::Const(p, k) => (Target::Const, p, k, 0),
            };
            relocs.push(Rel {
                off: r.offset,
                target,
                pid,
                idx,
                addend: addend.wrapping_add(r.addend),
            });
        }
        Ok((Code { pid, bytes, relocs }, !pinned))
    }
}

impl Jit {
    /// The native tier for prog; with sync, functions compile on the caller's thread when asked.
    /// The code the cache holds for prog is ready before the first call (native_cache.rs).
    pub fn new(prog: &'static Program, release: bool, sync: bool) -> Jit {
        let n = prog.protos.len();
        let mut j = Jit {
            table: (0..n)
                .map(|_| AtomicUsize::new(0))
                .chain(prog.protos.iter().map(|p| AtomicUsize::new(p.nparams as usize)))
                .collect(),
            state: (0..n).map(|_| AtomicU8::new(NONE)).collect(),
            stats: Default::default(),
            prog,
            release,
            sync: sync.then_some(None),
            tx: None,
            cache: None,
        };
        if let Some(dir) = cache::dir() {
            j.load(dir);
        }
        j
    }

    /// Links the functions of the program's cache file, if it has one.
    fn load(&mut self, dir: std::path::PathBuf) {
        let t0 = std::time::Instant::now();
        let prog = self.prog();
        let name = cache::name(prog, self.release);
        let mut fp = None;
        let mut entry = cache::Entry::default();
        let file = cache::read(&dir, name);
        let fresh = file.is_none();
        if let Some(b) = file {
            let Some(m) = machine() else { return };
            let Some(f) = cache::fingerprint(prog, &m) else { return };
            fp = Some(f);
            entry = cache::load(&dir, name, &b, f).unwrap_or_default();
        }
        let n = prog.protos.len();
        let mut seen = vec![false; n];
        entry
            .funcs
            .retain(|f| (f.pid as usize) < n && !std::mem::replace(&mut seen[f.pid as usize], true));
        entry.refused.retain(|&p| (p as usize) < n && !seen[p as usize]);
        let funcs: Vec<&Code> = entry.funcs.iter().collect();
        match link(prog, &funcs, self.table.as_ptr() as usize) {
            Some(addrs) => {
                let mut st = self.stats.lock().unwrap();
                for (f, a) in entry.funcs.iter().zip(addrs) {
                    self.table[f.pid as usize].store(a, Ordering::Release);
                    self.state[f.pid as usize].store(DONE, Ordering::Release);
                    st.cached.push(prog.protos[f.pid as usize].name.clone());
                }
                for &p in &entry.refused {
                    self.state[p as usize].store(REFUSED, Ordering::Release);
                }
            }
            None => entry = cache::Entry::default(),
        }
        if std::env::var_os("LOCUS_NATIVE_DEBUG").is_some() {
            eprintln!(
                "native: {} functions from the cache in {:.3} ms",
                entry.funcs.len(),
                t0.elapsed().as_secs_f64() * 1000.0
            );
        }
        self.cache = Some(Arc::new(Mutex::new(Cached {
            dir,
            name,
            fp,
            entry,
            dirty: false,
            pending: 0.0,
            fresh,
            always: self.sync.is_some(),
        })));
    }

    /// Saves what this run compiled to the program's cache file, for the next run. Code that is still
    /// compiling is left for a later run.
    pub fn save(&self) {
        if let Some(c) = &self.cache {
            c.lock().unwrap().save(self.prog());
        }
    }

    fn prog(&self) -> &'static Program {
        // SAFETY: Jit::new's program outlives the run.
        unsafe { &*self.prog }
    }

    /// Proto p's code, or 0 if it has none yet.
    #[inline(always)]
    pub fn code(&self, p: u32) -> usize {
        self.table[p as usize].load(Ordering::Acquire)
    }

    /// Whether p will never have code.
    pub fn refused(&self, p: u32) -> bool {
        self.state[p as usize].load(Ordering::Acquire) == REFUSED
    }

    /// Asks for proto p to be compiled; returns its code if it is ready now (always, when sync).
    pub fn request(&mut self, p: u32) -> usize {
        if self.state[p as usize].load(Ordering::Acquire) != NONE {
            return self.code(p);
        }
        self.state[p as usize].store(ASKED, Ordering::Release);
        let prog = self.prog();
        if let Some(c) = &mut self.sync {
            if c.is_none() {
                *c = Compiler::new(prog);
            }
            match c {
                Some(c) => {
                    let cache = self.cache.as_deref();
                    c.compile(prog, p, self.release, &self.table, &self.state, &self.stats, cache)
                }
                None => self.state[p as usize].store(REFUSED, Ordering::Release),
            }
            return self.code(p);
        }
        if !self.start() {
            self.state[p as usize].store(REFUSED, Ordering::Release);
            return 0;
        }
        let _ = self.tx.as_ref().unwrap().send(p);
        0
    }

    /// Starts the compiling thread, at the first request: starting it with every run (to get Cranelift
    /// ready early) made the runs that compile nothing 0.1 to 0.3 ms slower. False if it cannot start.
    fn start(&mut self) -> bool {
        if self.sync.is_none() && self.tx.is_none() {
            let t0 = std::time::Instant::now();
            let (tx, rx) = channel::<u32>();
            let (table, state, stats) = (self.table.clone(), self.state.clone(), self.stats.clone());
            let cache = self.cache.clone();
            let (pr, release) = (ProgRef(self.prog), self.release);
            let spawned = std::thread::Builder::new().name("locus-jit".into()).spawn(move || {
                let pr = pr;
                // SAFETY: ProgRef's contract.
                let prog = unsafe { &*pr.0 };
                let mut c = Compiler::new(prog);
                // Newest request first: the function hot now matters more than one that was.
                let mut queue: Vec<u32> = vec![];
                let mut compiled = false;
                loop {
                    if queue.is_empty() {
                        // Out of work: get the cache file's fingerprint ready, and after a pause with no
                        // requests save what compiled, beside the run rather than at its end.
                        if let (Some(c), true) = (&cache, compiled) {
                            c.lock().unwrap().fingerprint(prog);
                        }
                        let p = match rx.recv_timeout(SAVE_IDLE) {
                            Err(RecvTimeoutError::Timeout) => {
                                if let Some(c) = &cache {
                                    c.lock().unwrap().save(prog);
                                }
                                rx.recv()
                            }
                            r => r.map_err(|_| std::sync::mpsc::RecvError),
                        };
                        match p {
                            Ok(p) => queue.push(p),
                            Err(_) => return,
                        }
                    }
                    compiled = true;
                    queue.extend(rx.try_iter());
                    let p = queue.pop().unwrap();
                    match &mut c {
                        Some(c) => c.compile(prog, p, release, &table, &state, &stats, cache.as_deref()),
                        None => state[p as usize].store(REFUSED, Ordering::Release),
                    }
                }
            });
            if spawned.is_err() {
                return false;
            }
            if std::env::var_os("LOCUS_NATIVE_DEBUG").is_some() {
                eprintln!(
                    "native: thread started in {:.3} ms",
                    t0.elapsed().as_secs_f64() * 1000.0
                );
            }
            self.tx = Some(tx);
        }
        true
    }
}

struct Sigs {
    native: SigRef,
    step: SigRef,
    unwind: SigRef,
    drop: SigRef,
    callb: SigRef,
    /// Helpers: one argument and a value (h_list_new), two (h_list), three (h_data), four (h_heap_pop),
    /// six (h_heap_push).
    w1: SigRef,
    w2: SigRef,
    w3: SigRef,
    w4: SigRef,
    w6: SigRef,
    /// h_step's arguments, and a value or MISS (h_field_at, h_index_at, h_map_set_at).
    quick: SigRef,
}

struct Lower<'a> {
    b: FunctionBuilder<'a>,
    lay: &'a Layout,
    prog: &'a Program,
    p: &'a Proto,
    pid: u32,
    release: bool,
    table: i64,
    /// Per register: a variable that caches its payload (the Int, the Float's bits, or 0 or 1) where its
    /// kind is Int, Float or Bool. The spill area at sp always holds every register's current value.
    var: Vec<Variable>,
    sp: V,
    /// The spill area's scratch values (builtin arguments).
    m_slot: MemFlagsData,
    /// Each register's place in the spill area is an alias region of its own, so a store to one does
    /// not hide an earlier store to another from Cranelift's store-to-load forwarding.
    m_reg: Vec<MemFlagsData>,
    m_heap: MemFlagsData,
    m_vm: MemFlagsData,
    m_args: MemFlagsData,
    /// The register kinds before and after the instruction being lowered: reads go by k, writes by
    /// after (which decides whether a variable caches the value).
    k: Vec<K>,
    after: Vec<K>,
    vm: V,
    caps: V,
    blk: Vec<Option<Block>>,
    /// The error exit; its parameter is the failing instruction.
    err: Block,
    /// The exit for an error whose trace already has this frame.
    fail: Block,
    /// The shared return: its parameters are the result's words; it releases the registers in `rel`.
    ret: Block,
    rel: Vec<bool>,
    sigs: Sigs,
    entry: Block,
    consts: std::collections::HashMap<i64, V>,
    /// The Rcs of the program's constants (see `ic`).
    rc_consts: &'a std::collections::HashSet<u64>,
    /// What each relocation's name refers to (`addr`, `call_h`), by index.
    syms: Vec<Sym>,
    funcs: std::collections::HashMap<(usize, SigRef), FuncRef>,
    gvs: std::collections::HashMap<(UserExternalNameRef, i64), GlobalValue>,
    /// Whether an address went in through `ic`, so the code is right in this run only (not cached).
    pinned: bool,
    /// Instructions of callees lowered in place so far (`inline_def`).
    inlined: usize,
    /// Registers the instruction being lowered has emptied so far (`def_unit`): their spill places no
    /// longer hold what their kind says.
    cleared: Vec<Reg>,
}

/// What an address in compiled code refers to. Every address goes in through a relocation (`addr`,
/// `call_h`), never as a constant, so that the code can be saved and linked again by a later run.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Sym {
    /// A function or static of this binary.
    Image(usize),
    /// The run's table of native code (`Jit::table`).
    Table,
    /// Constant k of proto p, an Rc.
    Const(u32, u32),
}

/// A proto's own part of `Lower` (with `p`), swapped out while a callee's body is lowered in place.
struct Frame {
    pid: u32,
    var: Vec<Variable>,
    sp: V,
    m_reg: Vec<MemFlagsData>,
    k: Vec<K>,
    after: Vec<K>,
    caps: V,
    blk: Vec<Option<Block>>,
    err: Block,
    fail: Block,
    ret: Block,
    rel: Vec<bool>,
}

/// The most instructions a def may have to be lowered in place at its calls, and the most a function
/// takes in from all its calls.
const INLINE_MAX: usize = 64;
const INLINE_BUDGET: usize = 640;

impl Lower<'_> {
    /// The constant v, made once in the entry block (which dominates every use). Never an address:
    /// those go through `addr` or `call_h` (or `helper`), so the code can be cached. One that looks
    /// like an address keeps this function's code out of the cache.
    fn ic(&mut self, v: i64) -> V {
        if let Some(&c) = self.consts.get(&v) {
            return c;
        }
        let near = |a: i64| v.wrapping_sub(a).unsigned_abs() < 1 << 28;
        if near(anchor() as i64) || near(self.table) || self.rc_consts.contains(&(v as u64)) {
            self.pinned = true;
        }
        let mut cur = FuncCursor::new(self.b.func).at_first_insertion_point(self.entry);
        let c = cur.ins().iconst(I64, v);
        self.consts.insert(v, c);
        c
    }

    /// The relocation name of s.
    fn sym(&mut self, s: Sym) -> UserExternalNameRef {
        let i = self.syms.iter().position(|&x| x == s).unwrap_or_else(|| {
            self.syms.push(s);
            self.syms.len() - 1
        });
        self.b
            .func
            .declare_imported_user_function(UserExternalName::new(0, i as u32))
    }

    /// The address of s, plus off.
    fn addr(&mut self, s: Sym, off: i64) -> V {
        let name = self.sym(s);
        let gv = match self.gvs.get(&(name, off)) {
            Some(&gv) => gv,
            None => {
                let gv = self.b.create_global_value(GlobalValueData::Symbol {
                    name: ExternalName::user(name),
                    offset: Imm64::new(off),
                    colocated: false,
                    tls: false,
                });
                self.gvs.insert((name, off), gv);
                gv
            }
        };
        self.b.ins().symbol_value(I64, gv)
    }

    /// Calls h, a function of this binary, whose signature is sig.
    fn call_h(&mut self, h: *const (), sig: SigRef, args: &[V]) -> ir::Inst {
        let f = match self.funcs.get(&(h as usize, sig)) {
            Some(&f) => f,
            None => {
                let name = self.sym(Sym::Image(h as usize));
                let f = self.b.import_function(ExtFuncData {
                    name: ExternalName::user(name),
                    signature: sig,
                    colocated: false,
                    patchable: false,
                });
                self.funcs.insert((h as usize, sig), f);
                f
            }
        };
        self.b.ins().call(f, args)
    }

    fn blk(&self, i: usize) -> Block {
        self.blk[i].expect("a jump target starts a block")
    }

    /// Continues in block b, whose predecessors are all emitted (an inline path's own block).
    fn goto(&mut self, b: Block) {
        self.b.switch_to_block(b);
        self.b.seal_block(b);
    }

    fn jump(&mut self, to: Block) {
        self.b.ins().jump(to, &[]);
    }

    fn brif(&mut self, c: V, t: Block, f: Block) {
        self.b.ins().brif(c, t, &[], f, &[]);
    }

    /// Continues in a new block when c holds; otherwise goes to slow.
    fn guard(&mut self, c: V, slow: Block) {
        let ok = self.b.create_block();
        self.brif(c, ok, slow);
        self.goto(ok);
    }

    fn kind(&self, r: Reg) -> K {
        self.k[(r & !TAKE) as usize]
    }

    fn var(&self, r: Reg) -> Variable {
        self.var[(r & !TAKE) as usize]
    }

    /// A word of register r's place in the spill area (each register is an alias region of its own).
    fn load_reg(&mut self, r: Reg, off: i32) -> V {
        let m = self.m_reg[(r & !TAKE) as usize];
        self.b.ins().load(I64, m, self.sp, off)
    }

    fn store_reg(&mut self, r: Reg, x: V, off: i32) {
        let m = self.m_reg[(r & !TAKE) as usize];
        self.b.ins().store(m, x, self.sp, off);
    }

    fn off(r: Reg) -> i32 {
        (r & !TAKE) as i32 * 16
    }

    /// Register r's first word (tag and small fields).
    fn lo(&mut self, r: Reg) -> V {
        match self.kind(r) {
            K::Int => self.ic(T_INT),
            K::Float => self.ic(T_FLOAT),
            K::Bool => {
                let x = self.b.use_var(self.var(r));
                let x = self.b.ins().ishl_imm_s(x, 8);
                self.b.ins().bor_imm_s(x, T_BOOL)
            }
            _ => self.load_reg(r, Self::off(r)),
        }
    }

    /// Register r's second word (an Int, a Float's bits, a pointer).
    fn hi(&mut self, r: Reg) -> V {
        match self.kind(r) {
            K::Int | K::Float => self.b.use_var(self.var(r)),
            K::Bool => self.ic(0),
            _ => self.load_reg(r, Self::off(r) + 8),
        }
    }

    fn rd(&mut self, r: Reg) -> (V, V) {
        (self.lo(r), self.hi(r))
    }

    /// Writes register r's words to the spill area, and caches the payload when its kind after this
    /// instruction is Int, Float or Bool.
    fn def(&mut self, r: Reg, lo: V, hi: V) {
        self.store_reg(r, lo, Self::off(r));
        self.store_reg(r, hi, Self::off(r) + 8);
        self.cache(r, lo, hi);
    }

    fn cache(&mut self, r: Reg, lo: V, hi: V) {
        match self.after[(r & !TAKE) as usize] {
            K::Int | K::Float => self.b.def_var(self.var(r), hi),
            K::Bool => {
                let x = self.b.ins().ushr_imm_s(lo, 8);
                let x = self.b.ins().band_imm_s(x, 1);
                self.b.def_var(self.var(r), x);
            }
            _ => {}
        }
    }

    /// Caches register r from the spill area if its kind after this instruction asks for it.
    fn recache(&mut self, r: Reg) {
        if matches!(self.after[(r & !TAKE) as usize], K::Int | K::Float | K::Bool) {
            let lo = self.load_reg(r, Self::off(r));
            let hi = self.load_reg(r, Self::off(r) + 8);
            self.cache(r, lo, hi);
        }
    }

    /// Empties register r (its value was moved out).
    fn def_unit(&mut self, r: Reg) {
        let z = self.ic(0);
        self.def(r, z, z);
        self.cleared.push(r & !TAKE);
    }

    fn tag(&mut self, lo: V) -> V {
        self.b.ins().band_imm_s(lo, 0xFF)
    }

    fn is_tag(&mut self, lo: V, t: i64) -> V {
        let x = self.tag(lo);
        self.b.ins().icmp_imm_s(IntCC::Equal, x, t)
    }

    /// A word of a value's object (reference counts, Lists, Grids).
    fn load(&mut self, addr: V, off: i32) -> V {
        self.b.ins().load(I64, self.m_heap, addr, off)
    }

    fn store(&mut self, x: V, addr: V, off: i32) {
        self.b.ins().store(self.m_heap, x, addr, off);
    }

    /// Increments the reference count of the value (lo, hi) if it has one.
    fn incref(&mut self, lo: V, hi: V) {
        let t = self.tag(lo);
        let rc = self.b.ins().icmp_imm_s(IntCC::UnsignedGreaterThanOrEqual, t, T_RC);
        let inc = self.b.create_block();
        let done = self.b.create_block();
        self.brif(rc, inc, done);
        self.goto(inc);
        let n = self.load(hi, 0);
        let n1 = self.b.ins().iadd_imm_s(n, 1);
        self.store(n1, hi, 0);
        self.jump(done);
        self.goto(done);
    }

    /// Releases the value (lo, hi) if it holds an Rc: a shared one loses a reference inline (as Rc::drop
    /// does when others remain); the last reference goes to h_drop, which frees the object.
    fn release_bits(&mut self, lo: V, hi: V) {
        let t = self.tag(lo);
        let rc = self.b.ins().icmp_imm_s(IntCC::UnsignedGreaterThanOrEqual, t, T_RC);
        let (rel, dec, last) = (self.b.create_block(), self.b.create_block(), self.b.create_block());
        let done = self.b.create_block();
        self.brif(rc, rel, done);
        self.goto(rel);
        let n = self.load(hi, 0);
        let shared = self.b.ins().icmp_imm_s(IntCC::UnsignedGreaterThan, n, 1);
        self.brif(shared, dec, last);
        self.goto(dec);
        let n1 = self.b.ins().iadd_imm_s(n, -1);
        self.store(n1, hi, 0);
        self.jump(done);
        self.goto(last);
        self.call_h(h_drop as *const (), self.sigs.drop, &[lo, hi]);
        self.jump(done);
        self.goto(done);
    }

    /// Writes register r, releasing what it held (`Value::set`). An Int or Float written over one
    /// leaves the first word (the tag) in the spill area as it is.
    fn set(&mut self, r: Reg, lo: V, hi: V) {
        let (before, after) = (self.kind(r), self.after[(r & !TAKE) as usize]);
        if before == K::Any {
            let (olo, ohi) = self.rd(r);
            self.release_bits(olo, ohi);
        }
        if before == after && matches!(after, K::Int | K::Float) && !self.cleared.contains(&(r & !TAKE)) {
            self.store_reg(r, hi, Self::off(r) + 8);
            self.cache(r, lo, hi);
            return;
        }
        self.def(r, lo, hi);
    }

    /// Takes a reference for an element (lo, hi) copied into dst, unless the checker proved dst's kind
    /// a scalar's.
    fn incref_into(&mut self, dst: Reg, lo: V, hi: V) {
        if !matches!(self.after[(dst & !TAKE) as usize], K::Int | K::Float | K::Bool) {
            self.incref(lo, hi);
        }
    }

    fn set_int(&mut self, r: Reg, n: V) {
        let t = self.ic(T_INT);
        self.set(r, t, n);
    }

    fn set_bool(&mut self, r: Reg, c: V) {
        let lo = self.bool_lo(c);
        let z = self.ic(0);
        self.set(r, lo, z);
    }

    /// The first word of a Bool from an i8 condition.
    fn bool_lo(&mut self, c: V) -> V {
        let x = self.b.ins().uextend(I64, c);
        let x = self.b.ins().ishl_imm_s(x, 8);
        self.b.ins().bor_imm_s(x, T_BOOL)
    }

    /// The value of register r, cloned, or moved out with TAKE (`get!`).
    fn get(&mut self, r: Reg) -> (V, V) {
        let (lo, hi) = self.rd(r);
        if r & TAKE != 0 {
            self.def_unit(r);
        } else if self.kind(r) == K::Any {
            self.incref(lo, hi);
        }
        (lo, hi)
    }

    /// The Int in register r; goes to slow if it holds something else.
    fn int(&mut self, r: Reg, slow: Block) -> V {
        if self.kind(r) == K::Int {
            return self.b.use_var(self.var(r));
        }
        let lo = self.lo(r);
        let c = self.is_tag(lo, T_INT);
        self.guard(c, slow);
        let hi = self.hi(r);
        self.cache(r, lo, hi);
        hi
    }

    fn float(&mut self, r: Reg, slow: Block) -> V {
        let hi = if self.kind(r) == K::Float {
            self.b.use_var(self.var(r))
        } else {
            let lo = self.lo(r);
            let c = self.is_tag(lo, T_FLOAT);
            self.guard(c, slow);
            let hi = self.hi(r);
            self.cache(r, lo, hi);
            hi
        };
        self.b.ins().bitcast(F64, MemFlagsData::new(), hi)
    }

    /// The Bool in register r as an i8 (0 or 1).
    fn boolean(&mut self, r: Reg, slow: Block) -> V {
        if self.kind(r) == K::Bool {
            let x = self.b.use_var(self.var(r));
            return self.b.ins().ireduce(I8, x);
        }
        let lo = self.lo(r);
        let c = self.is_tag(lo, T_BOOL);
        self.guard(c, slow);
        let z = self.ic(0);
        self.cache(r, lo, z);
        let x = self.b.ins().ushr_imm_s(lo, 8);
        let x = self.b.ins().band_imm_s(x, 1);
        self.b.ins().ireduce(I8, x)
    }

    /// The address of register r in the spill area.
    fn slot_addr(&mut self, r: Reg) -> V {
        self.b.ins().iadd_imm_s(self.sp, Self::off(r) as i64)
    }

    fn goto_err(&mut self, i: usize) {
        let ip = self.ic(i as i64);
        self.b.ins().jump(self.err, &[BlockArg::Value(ip)]);
    }

    /// Runs instruction i through the VM (`Vm::step`) on the spill area; the result is 0, or 1 when it
    /// jumps. An error goes to the error exit.
    fn step(&mut self, i: usize) -> V {
        self.step_via(i, h_step as *const ())
    }

    /// `step` through h, h_step or a function with its arguments and result (h_quick).
    fn step_via(&mut self, i: usize, h: *const ()) -> V {
        let w = rw(&self.p.code[i], self.p, self.prog);
        let pid = self.ic(self.pid as i64);
        let ip = self.ic(i as i64);
        let a = self.slot_addr(0);
        let call = self.call_h(h, self.sigs.step, &[self.vm, pid, ip, a, self.caps]);
        let st = self.b.inst_results(call)[0];
        let bad = self.b.ins().icmp_imm_s(IntCC::Equal, st, 2);
        let ok = self.b.create_block();
        self.brif(bad, self.fail, ok);
        self.goto(ok);
        // The handler worked on the spill area; cache what is now known to be an Int, Float or Bool.
        for &r in &w.outs {
            self.recache(r);
        }
        for &r in &w.reads {
            if !matches!(self.k[r as usize], K::Int | K::Float | K::Bool) && !w.outs.contains(&r) {
                self.recache(r);
            }
        }
        st
    }

    /// Calls h, a helper with h_step's arguments, for instruction i: continues with the value it
    /// returns, or, when the VM's handler ran the instruction instead, finishes as `step` does and
    /// jumps to done.
    fn value_or_vm(&mut self, i: usize, h: *const (), done: Block) -> (V, V) {
        let w = rw(&self.p.code[i], self.p, self.prog);
        let pid = self.ic(self.pid as i64);
        let ip = self.ic(i as i64);
        let a = self.slot_addr(0);
        let r = self.helper(h, self.sigs.quick, &[self.vm, pid, ip, a, self.caps]);
        let t = self.tag(r[0]);
        let by_vm = self.b.ins().icmp_imm_s(IntCC::Equal, t, MISS as i64);
        let vm_b = self.b.create_block();
        let ok = self.b.create_block();
        self.brif(by_vm, vm_b, ok);
        self.goto(vm_b);
        let bad = self.b.ins().icmp_imm_s(IntCC::Equal, r[1], 2);
        let vm_ok = self.b.create_block();
        self.brif(bad, self.fail, vm_ok);
        self.goto(vm_ok);
        for &q in &w.outs {
            self.recache(q);
        }
        for &q in &w.reads {
            if !matches!(self.k[q as usize], K::Int | K::Float | K::Bool) && !w.outs.contains(&q) {
                self.recache(q);
            }
        }
        self.jump(done);
        self.goto(ok);
        (r[0], r[1])
    }

    /// Ends an inline path that falls through: slow, if used, runs the instruction through the VM.
    fn join(&mut self, i: usize, slow: Block) {
        self.join_via(i, h_step as *const (), slow);
    }

    fn join_via(&mut self, i: usize, h: *const (), slow: Block) {
        let done = self.b.create_block();
        self.jump(done);
        self.goto(slow);
        self.step_via(i, h);
        self.jump(done);
        self.goto(done);
    }

    /// The slow path of a branch: jumps to t when the VM's step jumps, else to f.
    fn slow_branch(&mut self, i: usize, slow: Block, t: Block, f: Block) {
        self.slow_branch_via(i, h_step as *const (), slow, t, f);
    }

    fn slow_branch_via(&mut self, i: usize, h: *const (), slow: Block, t: Block, f: Block) {
        self.goto(slow);
        let st = self.step_via(i, h);
        self.brif(st, t, f);
    }

    fn entry(&mut self, regs: V, ent: V, fl: &Flow) {
        let call = self.b.create_block();
        let mid = self.b.create_block();
        let c = self.b.ins().icmp_imm_s(IntCC::Equal, ent, 0);
        self.brif(c, call, mid);
        let np = self.p.nparams;
        self.goto(call);
        for r in 0..self.p.nregs {
            if r < np {
                let lo = self.b.ins().load(I64, self.m_args, regs, Self::off(r));
                let hi = self.b.ins().load(I64, self.m_args, regs, Self::off(r) + 8);
                self.def(r, lo, hi);
            } else {
                self.def_unit(r);
            }
        }
        let b0 = self.blk(0);
        self.jump(b0);
        self.goto(mid);
        let trap = self.b.create_block();
        if !fl.osr.is_empty() {
            // The VM's frame moves into the spill area; each entry point caches what its kinds allow.
            for r in 0..self.p.nregs {
                let lo = self.b.ins().load(I64, self.m_args, regs, Self::off(r));
                let hi = self.b.ins().load(I64, self.m_args, regs, Self::off(r) + 8);
                self.store_reg(r, lo, Self::off(r));
                self.store_reg(r, hi, Self::off(r) + 8);
            }
            let mut sw = Switch::new();
            let mut ents = vec![];
            for &k in &fl.osr {
                let e = self.b.create_block();
                sw.set_entry(k as u128 + 1, e);
                ents.push((k, e));
            }
            sw.emit(&mut self.b, ent, trap);
            for (k, e) in ents {
                self.goto(e);
                if let Some(kk) = &fl.kinds[k] {
                    // A dead register may hold an object the kinds no longer say it has (a release at a
                    // block's end that the VM did not make): release it now.
                    for r in 0..self.p.nregs {
                        if kk[r as usize] == K::Scal && !has(&fl.live[k], r) {
                            let lo = self.load_reg(r, Self::off(r));
                            let hi = self.load_reg(r, Self::off(r) + 8);
                            self.release_bits(lo, hi);
                            let z = self.ic(0);
                            self.store_reg(r, z, Self::off(r));
                            self.store_reg(r, z, Self::off(r) + 8);
                        }
                    }
                    self.after = kk.clone();
                    for r in 0..self.p.nregs {
                        self.recache(r);
                    }
                }
                let bk = self.blk(k);
                self.jump(bk);
            }
        } else {
            self.jump(trap);
        }
        self.goto(trap);
        self.b.ins().trap(TrapCode::unwrap_user(1));
    }

    fn err_exit(&mut self) {
        self.b.switch_to_block(self.err);
        let ip = self.b.block_params(self.err)[0];
        let pid = self.ic(self.pid as i64);
        self.call_h(h_unwind as *const (), self.sigs.unwind, &[self.vm, pid, ip]);
        self.jump(self.fail);
        self.b.switch_to_block(self.fail);
        let e = self.ic(ERR as i64);
        let z = self.ic(0);
        self.b.ins().return_(&[e, z]);
        // The shared return releases what any return could have held (`Ret` empties its result).
        self.b.switch_to_block(self.ret);
        let (lo, hi) = (self.b.block_params(self.ret)[0], self.b.block_params(self.ret)[1]);
        for q in 0..self.p.nregs {
            if self.rel[q as usize] {
                let a = self.load_reg(q, Self::off(q));
                let b = self.load_reg(q, Self::off(q) + 8);
                self.release_bits(a, b);
            }
        }
        self.b.ins().return_(&[lo, hi]);
    }

    fn body(&mut self, fl: &Flow) {
        let n = self.p.code.len();
        let mut open = false;
        for i in 0..n {
            if fl.leader[i] {
                let bk = self.blk(i);
                if open {
                    self.jump(bk);
                }
                self.b.switch_to_block(bk);
                self.k = fl.kinds[i]
                    .clone()
                    .unwrap_or_else(|| vec![K::Any; self.p.nregs as usize]);
                open = true;
            }
            if !open {
                continue;
            }
            let op = self.p.code[i];
            self.cleared.clear();
            for &r in &fl.kills[i] {
                if self.k[r as usize] == K::Any {
                    // Dead from here on: released now, so the register enters what follows empty.
                    let (lo, hi) = self.rd(r);
                    self.release_bits(lo, hi);
                    let z = self.ic(0);
                    self.store_reg(r, z, Self::off(r));
                    self.store_reg(r, z, Self::off(r) + 8);
                    self.k[r as usize] = K::Scal;
                }
            }
            self.after = self.k.clone();
            effect_at(&fl.hints, i, self.p, self.prog, &mut self.after);
            let ends = self.op(i, &op);
            std::mem::swap(&mut self.k, &mut self.after);
            if ends {
                open = false;
            }
        }
        if open {
            self.b.ins().trap(TrapCode::unwrap_user(2));
        }
    }

    /// The jump target of falling through instruction i.
    fn next(&self, i: usize) -> Block {
        self.blk(i + 1)
    }

    /// Lowers instruction i; true when it ended its block (a jump, branch or return).
    fn op(&mut self, i: usize, op: &Op) -> bool {
        match *op {
            Op::Const { dst, k } => {
                let v = &self.p.consts[k as usize];
                let w = bits_ref(v);
                let lo = self.ic(w.lo as i64);
                let hi = if v.holds_rc() {
                    self.addr(Sym::Const(self.pid, k), 0)
                } else {
                    self.ic(w.hi as i64)
                };
                if v.holds_rc() {
                    let n = self.load(hi, 0);
                    let n1 = self.b.ins().iadd_imm_s(n, 1);
                    self.store(n1, hi, 0);
                }
                self.set(dst, lo, hi);
            }
            Op::IntK { dst, v } => {
                let n = self.ic(v as i64);
                self.set_int(dst, n);
            }
            Op::Unit { dst } | Op::Clear { r: dst } => {
                let z = self.ic(0);
                self.set(dst, z, z);
            }
            Op::Bool { dst, v } => {
                let lo = self.ic(T_BOOL | (v as i64) << 8);
                let z = self.ic(0);
                self.set(dst, lo, z);
            }
            Op::BuiltinV { dst, b } => {
                let w = bits_ref(&Value::Builtin(b));
                let lo = self.ic(w.lo as i64);
                let z = self.ic(0);
                self.set(dst, lo, z);
            }
            Op::Move { dst, src } => {
                let (lo, hi) = self.get(src);
                self.set(dst, lo, hi);
            }
            Op::Some { dst, x } => self.some(i, dst, x, false),
            Op::AddI { dst, a, b } | Op::SubI { dst, a, b } | Op::MulI { dst, a, b } => {
                let slow = self.b.create_block();
                let x = self.int(a, slow);
                let y = self.int(b, slow);
                self.arith_ov(op, dst, x, y, slow);
                self.join(i, slow);
            }
            Op::AddIK { dst, a, k } | Op::SubIK { dst, a, k } | Op::MulIK { dst, a, k } => {
                let slow = self.b.create_block();
                let x = self.int(a, slow);
                let y = self.ic(k as i64);
                self.arith_ov(op, dst, x, y, slow);
                self.join(i, slow);
            }
            Op::BitI { op: bop, dst, a, b } => {
                let slow = self.b.create_block();
                let x = self.int(a, slow);
                let y = self.int(b, slow);
                self.bit_op(bop, dst, x, y, slow);
                self.join(i, slow);
            }
            Op::BitIK { op: bop, dst, a, k } => {
                let slow = self.b.create_block();
                let x = self.int(a, slow);
                let y = self.ic(k as i64);
                self.bit_op(bop, dst, x, y, slow);
                self.join(i, slow);
            }
            Op::BitNot { dst, a } => {
                let slow = self.b.create_block();
                let x = self.int(a, slow);
                let r = self.b.ins().bnot(x);
                self.set_int(dst, r);
                self.join(i, slow);
            }
            Op::DivI { dst, a, b } | Op::ModI { dst, a, b } => {
                let slow = self.b.create_block();
                let x = self.int(a, slow);
                let y = self.int(b, slow);
                self.divmod(matches!(op, Op::ModI { .. }), dst, x, y, slow);
                self.join(i, slow);
            }
            Op::DivIK { dst, a, k } | Op::ModIK { dst, a, k } => {
                let slow = self.b.create_block();
                let x = self.int(a, slow);
                let y = self.ic(k as i64);
                self.divmod(matches!(op, Op::ModIK { .. }), dst, x, y, slow);
                self.join(i, slow);
            }
            Op::ArithF { op: bop, dst, a, b } if bop != BinOp::Mod => {
                let slow = self.b.create_block();
                let x = self.float(a, slow);
                let y = self.float(b, slow);
                let r = match bop {
                    BinOp::Add => self.b.ins().fadd(x, y),
                    BinOp::Sub => self.b.ins().fsub(x, y),
                    BinOp::Mul => self.b.ins().fmul(x, y),
                    _ => self.b.ins().fdiv(x, y),
                };
                let r = self.b.ins().bitcast(I64, MemFlagsData::new(), r);
                let t = self.ic(T_FLOAT);
                self.set(dst, t, r);
                self.join(i, slow);
            }
            Op::CmpI { op: bop, dst, a, b } => {
                let slow = self.b.create_block();
                let x = self.int(a, slow);
                let y = self.int(b, slow);
                let c = self.b.ins().icmp(int_cc(bop), x, y);
                self.set_bool(dst, c);
                self.join(i, slow);
            }
            Op::CmpF { op: bop, dst, a, b } => {
                let slow = self.b.create_block();
                let x = self.float(a, slow);
                let y = self.float(b, slow);
                let c = self.b.ins().fcmp(float_cc(bop), x, y);
                self.set_bool(dst, c);
                self.join(i, slow);
            }
            Op::EqT { neg, dst, a, b } => {
                let slow = self.b.create_block();
                let c = self.text_eq(a, b, slow);
                let c = if neg { self.b.ins().bxor_imm_s(c, 1) } else { c };
                self.set_bool(dst, c);
                self.join(i, slow);
            }
            Op::Neg { dst, a } if matches!(self.kind(a), K::Int | K::Float) => {
                let slow = self.b.create_block();
                let (_, x) = self.rd(a);
                if self.kind(a) == K::Int {
                    let ok = self.b.ins().icmp_imm_s(IntCC::NotEqual, x, i64::MIN);
                    self.guard(ok, slow);
                    let r = self.b.ins().ineg(x);
                    self.set_int(dst, r);
                } else {
                    let r = self.b.ins().bxor_imm_s(x, i64::MIN);
                    let t = self.ic(T_FLOAT);
                    self.set(dst, t, r);
                }
                self.join(i, slow);
            }
            Op::Neg { dst, a } => {
                // -p of a packed Pos; anything else (and a field of -2^31) goes to the VM.
                let slow = self.b.create_block();
                let (r, c) = self.pos_of(a, NO_REG, slow);
                let (r, c) = (self.b.ins().ineg(r), self.b.ins().ineg(c));
                self.put_pos(dst, r, c, slow);
                self.join(i, slow);
            }
            Op::Bin {
                op: BinOp::Mul,
                dst,
                a,
                b,
            } => {
                // k * p and p * k of an Int and a packed Pos (a Bin Mul is never two Ints or Floats);
                // an overflow, a field outside an i32, a Frac or a Data Pos goes to the VM.
                let slow = self.b.create_block();
                let (k, p) = if self.kind(b) == K::Int && self.kind(a) != K::Int {
                    (b, a)
                } else {
                    (a, b)
                };
                let x = self.int(k, slow);
                let (r, c) = self.pos_of(p, NO_REG, slow);
                let (r, o1) = self.b.ins().smul_overflow(r, x);
                let (c, o2) = self.b.ins().smul_overflow(c, x);
                let of = self.b.ins().bor(o1, o2);
                let ok = self.b.create_block();
                self.b.ins().brif(of, slow, &[], ok, &[]);
                self.goto(ok);
                self.put_pos(dst, r, c, slow);
                self.join(i, slow);
            }
            Op::Not { dst, a } => {
                let slow = self.b.create_block();
                let c = self.boolean(a, slow);
                let c = self.b.ins().bxor_imm_s(c, 1);
                self.set_bool(dst, c);
                self.join(i, slow);
            }
            Op::Jmp { t } => {
                let bt = self.blk(t as usize);
                self.jump(bt);
                return true;
            }
            Op::JmpRelease { t } => {
                let bt = if self.release {
                    self.blk(t as usize)
                } else {
                    self.next(i)
                };
                self.jump(bt);
                return true;
            }
            Op::JmpF { c, t } | Op::JmpT { c, t } => {
                let slow = self.b.create_block();
                let x = self.boolean(c, slow);
                let (bt, bn) = (self.blk(t as usize), self.next(i));
                if matches!(op, Op::JmpT { .. }) {
                    self.brif(x, bt, bn);
                } else {
                    self.brif(x, bn, bt);
                }
                self.slow_branch(i, slow, bt, bn);
                return true;
            }
            Op::JmpCmpI { op: bop, a, b, t } => {
                let slow = self.b.create_block();
                let x = self.int(a, slow);
                let y = self.int(b, slow);
                let c = self.b.ins().icmp(int_cc(bop), x, y);
                self.branch_unless(i, c, t, slow);
                return true;
            }
            Op::JmpCmpIK { op: bop, a, k, t } => {
                let slow = self.b.create_block();
                let x = self.int(a, slow);
                let c = self.b.ins().icmp_imm_s(int_cc(bop), x, k as i64);
                self.branch_unless(i, c, t, slow);
                return true;
            }
            Op::JmpCmpF { op: bop, a, b, t } => {
                let slow = self.b.create_block();
                let x = self.float(a, slow);
                let y = self.float(b, slow);
                let c = self.b.ins().fcmp(float_cc(bop), x, y);
                self.branch_unless(i, c, t, slow);
                return true;
            }
            Op::JmpEqT { neg, a, b, t } => {
                // Jumps when text_eq == neg: falls through when the texts are equal != neg.
                let slow = self.b.create_block();
                let c = self.text_eq(a, b, slow);
                let c = if neg { self.b.ins().bxor_imm_s(c, 1) } else { c };
                self.branch_unless(i, c, t, slow);
                return true;
            }
            Op::JmpNotTag { r, tag, t } => {
                let (lo, hi) = self.rd(r);
                let tg = self.tag_of(lo, hi);
                let c = self.b.ins().icmp_imm_s(IntCC::Equal, tg, tag as i64);
                let (bt, bn) = (self.blk(t as usize), self.next(i));
                self.brif(c, bn, bt);
                return true;
            }
            Op::CheckTag { r, tag, .. } => {
                let slow = self.b.create_block();
                let (lo, hi) = self.rd(r);
                let tg = self.tag_of(lo, hi);
                let c = self.b.ins().icmp_imm_s(IntCC::Equal, tg, tag as i64);
                self.guard(c, slow);
                self.join(i, slow);
            }
            Op::TestTag { dst, r, tag } => {
                let (lo, hi) = self.rd(r);
                let tg = self.tag_of(lo, hi);
                let c = self.b.ins().icmp_imm_s(IntCC::Equal, tg, tag as i64);
                self.set_bool(dst, c);
            }
            Op::SwitchTag { r, table } => {
                let (lo, hi) = self.rd(r);
                let tg = self.tag_of(lo, hi);
                let sw = &self.p.switches[table as usize];
                let mut s = Switch::new();
                for (j, &pc) in sw.pcs.iter().enumerate() {
                    if pc != u32::MAX {
                        s.set_entry((sw.lo as usize + j) as u128, self.blk(pc as usize));
                    }
                }
                let def = self.blk(sw.def as usize);
                // Switch compares unsigned: no tag (-1) is past every entry.
                s.emit(&mut self.b, tg, def);
                return true;
            }
            Op::Data { dst, ctor, start, n } if n <= 2 => self.data(i, dst, ctor, start, n),
            Op::FieldAt { dst, x, i: f } => self.field_at(i, dst, x, f as i64),
            Op::IndexL { dst, x, i: ix } => {
                let slow = self.b.create_block();
                let (lo, hi) = self.rd(x);
                let c = self.is_tag(lo, T_LIST);
                self.guard(c, slow);
                let n = self.int(ix, slow);
                let (elo, ehi) = self.list_elem(hi, n, slow);
                self.incref_into(dst, elo, ehi);
                self.set(dst, elo, ehi);
                self.join(i, slow);
            }
            Op::IndexK { dst, k, i: ix } if matches!(self.p.consts[k as usize], Value::List(_)) => {
                // The constant List's pointer is fixed: no tag check and no reference to take for it.
                let slow = self.b.create_block();
                let hi = self.addr(Sym::Const(self.pid, k), 0);
                let n = self.int(ix, slow);
                let (elo, ehi) = self.list_elem(hi, n, slow);
                self.incref_into(dst, elo, ehi);
                self.set(dst, elo, ehi);
                self.join(i, slow);
            }
            Op::Index { dst, .. } => {
                // A Map's value or its default, a List's element; Grids and every error through the VM.
                let done = self.b.create_block();
                let (lo, hi) = self.value_or_vm(i, h_index_at as *const (), done);
                self.set(dst, lo, hi);
                self.jump(done);
                self.goto(done);
            }
            Op::Grid { f, dst, a, b, c, d } => self.grid(i, f, dst, a, b, c, d),
            Op::SetIndex { root, i: ix, v } => {
                let slow = self.b.create_block();
                let (lo, hi) = self.rd(root);
                let t = self.tag(lo);
                let is_list = self.b.ins().icmp_imm_s(IntCC::Equal, t, T_LIST);
                let (list, grid, put) = (self.b.create_block(), self.b.create_block(), self.b.create_block());
                self.b.append_block_param(put, I64);
                self.brif(is_list, list, grid);
                // A List of its own and an Int inside it.
                self.goto(list);
                let n = self.int(ix, slow);
                let (addr, _) = self.list_slot(hi, n, slow);
                let uniq = self.unique(hi);
                self.guard(uniq, slow);
                self.b.ins().jump(put, &[BlockArg::Value(addr)]);
                // A Grid of its own and a packed Pos inside it.
                self.goto(grid);
                let is_grid = self.b.ins().icmp_imm_s(IntCC::Equal, t, T_GRID);
                self.guard(is_grid, slow);
                let (row, col) = self.pos_of(ix, NO_REG, slow);
                let g = self.b.ins().iadd_imm_s(hi, self.lay.grid_val as i64);
                let rows = self.load(g, 0);
                let cols = self.load(g, 8);
                let r_in = self.b.ins().icmp(IntCC::UnsignedLessThan, row, rows);
                let c_in = self.b.ins().icmp(IntCC::UnsignedLessThan, col, cols);
                let inb = self.b.ins().band(r_in, c_in);
                self.guard(inb, slow);
                let uniq = self.unique(hi);
                self.guard(uniq, slow);
                let rc = self.b.ins().imul(row, cols);
                let idx = self.b.ins().iadd(rc, col);
                let cells = self.b.ins().iadd_imm_s(g, 16);
                let data = self.load(cells, self.lay.vec_ptr);
                let off = self.b.ins().ishl_imm_s(idx, 4);
                let addr = self.b.ins().iadd(data, off);
                self.b.ins().jump(put, &[BlockArg::Value(addr)]);
                self.goto(put);
                let addr = self.b.block_params(put)[0];
                let (vlo, vhi) = self.get(v);
                let olo = self.load(addr, 0);
                let ohi = self.load(addr, 8);
                self.store(vlo, addr, 0);
                self.store(vhi, addr, 8);
                self.release_bits(olo, ohi);
                self.join_via(i, h_quick as *const (), slow);
            }
            Op::Mut { dst, spec } if self.is_map_set(spec) => {
                // `m[k] = v` and `m[k] op= x` on a Map (the builtin __set_index without a path).
                let done = self.b.create_block();
                let (lo, hi) = self.value_or_vm(i, h_map_set_at as *const (), done);
                self.set(dst, lo, hi);
                self.jump(done);
                self.goto(done);
            }
            Op::Mut { dst, spec } if self.mut_on(spec).is_some() => {
                let s = &self.p.muts[spec as usize];
                let (root, args) = (s.root, s.args.clone());
                match self.mut_on(spec).unwrap() {
                    MutOn::Push => self.push(i, dst, root, args[0]),
                    MutOn::Pop => self.pop(i, dst, root),
                    MutOn::Set => {
                        let done = self.b.create_block();
                        let (lo, hi) = self.value_or_vm(i, h_set_at as *const (), done);
                        self.set(dst, lo, hi);
                        self.jump(done);
                        self.goto(done);
                    }
                    MutOn::HeapPush => {
                        let (plo, phi) = self.get(args[0]);
                        let (xlo, xhi) = self.get(args[1]);
                        let h = self.slot_addr(root);
                        let r = self.helper(
                            h_heap_push as *const (),
                            self.sigs.w6,
                            &[self.vm, h, plo, phi, xlo, xhi],
                        );
                        self.check_err(i, r[0]);
                        let z = self.ic(0);
                        self.set(dst, z, z);
                    }
                }
            }
            Op::HeapPop { p: a, v, h } => {
                let (ha, pa, va) = (self.slot_addr(h), self.slot_addr(a), self.slot_addr(v));
                let r = self.helper(h_heap_pop as *const (), self.sigs.w4, &[self.vm, ha, pa, va]);
                self.check_err(i, r[0]);
                self.recache(a);
                self.recache(v);
            }
            Op::ConcatT { dst, a, b } => self.concat_t(dst, a, b),
            Op::ListNew { dst, like } => {
                let lp = if like == NO_REG {
                    self.ic(0)
                } else {
                    self.slot_addr(like)
                };
                let r = self.helper(h_list_new as *const (), self.sigs.w1, &[lp]);
                self.set(dst, r[0], r[1]);
            }
            Op::List { dst, start, n } => {
                let sa = self.slot_addr(start);
                let nn = self.ic(n as i64);
                let r = self.helper(h_list as *const (), self.sigs.w2, &[sa, nn]);
                self.set(dst, r[0], r[1]);
            }
            Op::Closure { dst, proto, start, n } => {
                let pv = self.ic(proto as i64);
                let sa = self.slot_addr(start);
                let nn = self.ic(n as i64);
                let r = self.helper(h_closure as *const (), self.sigs.w3, &[pv, sa, nn]);
                self.set(dst, r[0], r[1]);
            }
            Op::Data { dst, ctor, start, n } if n > 2 => {
                let r = self.make_data(ctor, start, n);
                self.set(dst, r.0, r.1);
            }
            Op::JmpCmp { op: bop, a, b, t }
                if matches!((self.kind(a), self.kind(b)), (K::Int, K::Int) | (K::Bool, K::Bool))
                    && (self.kind(a) == K::Int || matches!(bop, BinOp::Eq | BinOp::Ne)) =>
            {
                // Two Ints, or two Bools compared for equality, known from the kinds: no slow path.
                let x = self.b.use_var(self.var(a));
                let y = self.b.use_var(self.var(b));
                let c = self.b.ins().icmp(int_cc(bop), x, y);
                let (bt, bn) = (self.blk(t as usize), self.next(i));
                self.brif(c, bn, bt);
                return true;
            }
            Op::JmpCmp {
                op: bop @ (BinOp::Eq | BinOp::Ne),
                a,
                b,
                t,
            } => {
                // Two packed Pos are equal when their fields are, two Lists of Ints when their elements
                // are; anything else goes to the VM.
                let (slow, lists) = (self.b.create_block(), self.b.create_block());
                let (alo, ahi) = self.rd(a);
                let (blo, bhi) = self.rd(b);
                let ma = self.b.ins().band_imm_s(alo, REC_MASK);
                let mb = self.b.ins().band_imm_s(blo, REC_MASK);
                let pa = self.b.ins().icmp_imm_s(IntCC::Equal, ma, POS_LO);
                let pb = self.b.ins().icmp_imm_s(IntCC::Equal, mb, POS_LO);
                let both = self.b.ins().band(pa, pb);
                let pos = self.b.create_block();
                self.brif(both, pos, lists);
                self.goto(pos);
                let c = self.b.ins().icmp(int_cc(bop), ahi, bhi);
                let (bt, bn) = (self.blk(t as usize), self.next(i));
                self.brif(c, bn, bt);
                self.goto(lists);
                // The instruction falls through when the operands' equality is the comparison's.
                let (eq, ne) = if bop == BinOp::Eq { (bn, bt) } else { (bt, bn) };
                self.int_lists_eq(alo, ahi, blo, bhi, eq, ne, slow);
                self.slow_branch(i, slow, bt, bn);
                return true;
            }
            Op::CallDef { dst, proto, start } if self.can_inline(proto) => self.inline_def(i, dst, proto, start),
            Op::CallDef { dst, proto, start } => self.call_def(i, dst, proto, start),
            Op::Call { dst, f, start, n } => self.call_fn(i, dst, f, start, n),
            Op::CallB { dst, b, n: 1, a } if b as usize == *TO_INT => {
                // to_int of a short Text of digits parses in h_to_int; anything else is the call below.
                let x = a[0];
                let (lo, hi) = self.rd(x);
                let r = self.helper(h_to_int as *const (), self.sigs.w2, &[lo, hi]);
                let t = self.tag(r[0]);
                let miss = self.b.ins().icmp_imm_s(IntCC::Equal, t, MISS as i64);
                let (slow, done) = (self.b.create_block(), self.b.create_block());
                let ok = self.b.create_block();
                self.brif(miss, slow, ok);
                self.goto(ok);
                if x & TAKE != 0 {
                    self.def_unit(x);
                }
                self.set_int(dst, r[1]);
                self.jump(done);
                self.goto(slow);
                self.call_b(i, dst, b, 1, a);
                self.jump(done);
                self.goto(done);
            }
            Op::CallB { dst, b, n: 1, a } if bit_builtin(b) => {
                // bit_count or trailing_zeros of an Int: one instruction; anything else is the call below.
                let (slow, done) = (self.b.create_block(), self.b.create_block());
                let x = self.int(a[0], slow);
                if a[0] & TAKE != 0 {
                    self.def_unit(a[0]);
                }
                let r = if b as usize == *BIT_COUNT {
                    self.b.ins().popcnt(x)
                } else {
                    self.b.ins().ctz(x)
                };
                self.set_int(dst, r);
                self.jump(done);
                self.goto(slow);
                self.call_b(i, dst, b, 1, a);
                self.jump(done);
                self.goto(done);
            }
            Op::CallB { dst, b, n: 1, a } if b as usize == *IS_EMPTY || b as usize == *LENGTH => {
                // A List's length from its Vec; anything else is the call below.
                let (slow, done) = (self.b.create_block(), self.b.create_block());
                let (lo, hi) = self.rd(a[0]);
                let c = self.is_tag(lo, T_LIST);
                self.guard(c, slow);
                let vec = self.b.ins().iadd_imm_s(hi, self.lay.list_val as i64);
                let len = self.load(vec, self.lay.vec_len);
                if a[0] & TAKE != 0 {
                    self.def_unit(a[0]);
                    self.release_bits(lo, hi);
                }
                if b as usize == *IS_EMPTY {
                    let e = self.b.ins().icmp_imm_s(IntCC::Equal, len, 0);
                    self.set_bool(dst, e);
                } else {
                    self.set_int(dst, len);
                }
                self.jump(done);
                self.goto(slow);
                self.call_b(i, dst, b, 1, a);
                self.jump(done);
                self.goto(done);
            }
            Op::CallB { dst, b, n: 1, a } if b as usize == *HEAP_IS_EMPTY || b as usize == *HEAP_LENGTH => {
                // A Heap's length from its Vec; anything else is the call below.
                let (slow, done) = (self.b.create_block(), self.b.create_block());
                let (lo, hi) = self.rd(a[0]);
                let c = self.is_tag(lo, T_HEAP);
                self.guard(c, slow);
                let len = self.load(hi, self.lay.heap_len);
                if a[0] & TAKE != 0 {
                    self.def_unit(a[0]);
                    self.release_bits(lo, hi);
                }
                if b as usize == *HEAP_IS_EMPTY {
                    let e = self.b.ins().icmp_imm_s(IntCC::Equal, len, 0);
                    self.set_bool(dst, e);
                } else {
                    self.set_int(dst, len);
                }
                self.jump(done);
                self.goto(slow);
                self.call_b(i, dst, b, 1, a);
                self.jump(done);
                self.goto(done);
            }
            Op::CallB { dst, b, n: 1, a } if b as usize == *FIRST || b as usize == *LAST => self.list_end(i, dst, b, a),
            Op::CallB { dst, b, n: 2, a } if b as usize == *MIN || b as usize == *MAX => {
                // Two Ints: one instruction; anything else is the call below.
                let (slow, done) = (self.b.create_block(), self.b.create_block());
                let x = self.int(a[0], slow);
                let y = self.int(a[1], slow);
                for &r in &a[..2] {
                    if r & TAKE != 0 {
                        self.def_unit(r);
                    }
                }
                let m = if b as usize == *MIN {
                    self.b.ins().smin(x, y)
                } else {
                    self.b.ins().smax(x, y)
                };
                self.set_int(dst, m);
                self.jump(done);
                self.goto(slow);
                self.call_b(i, dst, b, 2, a);
                self.jump(done);
                self.goto(done);
            }
            Op::CallB { dst, b, n: 3, a } if b as usize == *SLICE => self.slice_t(i, dst, b, a),
            Op::CallB { dst, b, n: 2, a } if b as usize == *CONTAINS || b as usize == *INDEX_OF => {
                self.list_find(i, dst, b, a)
            }
            Op::CallB { dst, b, n, a } => self.call_b(i, dst, b, n, a),
            Op::Global { dst, g } => {
                // A constant already computed is read in place; the first read computes it in the VM.
                let slow = self.b.create_block();
                let gs = self.b.ins().iadd_imm_s(self.vm, OFF_GSTATE as i64);
                let gs = self.b.ins().load(I64, self.m_vm, gs, self.lay.vec_ptr);
                let st = self.b.ins().uload8(I64, self.m_vm, gs, g as i32);
                let done = self.b.ins().icmp_imm_s(IntCC::Equal, st, 2);
                self.guard(done, slow);
                let gv = self.b.ins().iadd_imm_s(self.vm, OFF_GLOBALS as i64);
                let gv = self.b.ins().load(I64, self.m_vm, gv, self.lay.vec_ptr);
                let lo = self.b.ins().load(I64, self.m_vm, gv, g as i32 * 16);
                let hi = self.b.ins().load(I64, self.m_vm, gv, g as i32 * 16 + 8);
                self.incref(lo, hi);
                self.set(dst, lo, hi);
                self.join(i, slow);
            }
            Op::Cap { dst, i: c } => {
                let vec = self.b.ins().iadd_imm_s(self.caps, 8);
                let data = self.load(vec, self.lay.vec_ptr);
                let lo = self.load(data, c as i32 * 16);
                let hi = self.load(data, c as i32 * 16 + 8);
                self.incref(lo, hi);
                self.set(dst, lo, hi);
            }
            Op::Append { list, x } => {
                let slow = self.b.create_block();
                let (lo, hi) = self.rd(list);
                let c = self.is_tag(lo, T_LIST);
                self.guard(c, slow);
                let uniq = self.unique(hi);
                self.guard(uniq, slow);
                let vec = self.b.ins().iadd_imm_s(hi, self.lay.list_val as i64);
                let len = self.load(vec, self.lay.vec_len);
                let cap = self.load(vec, self.lay.vec_cap);
                let room = self.b.ins().icmp(IntCC::UnsignedLessThan, len, cap);
                let (grow, put) = (self.b.create_block(), self.b.create_block());
                self.brif(room, put, grow);
                self.goto(grow);
                let la = self.slot_addr(list);
                self.helper(h_grow as *const (), self.sigs.w1, &[la]);
                self.jump(put);
                self.goto(put);
                let (xlo, xhi) = self.get(x);
                let data = self.load(vec, self.lay.vec_ptr);
                let off = self.b.ins().ishl_imm_s(len, 4);
                let addr = self.b.ins().iadd(data, off);
                self.store(xlo, addr, 0);
                self.store(xhi, addr, 8);
                let len1 = self.b.ins().iadd_imm_s(len, 1);
                self.store(len1, vec, self.lay.vec_len);
                self.join(i, slow);
            }
            Op::Ret { r, .. } => {
                let (lo, hi) = self.rd(r);
                self.def_unit(r);
                for q in 0..self.p.nregs as usize {
                    if q != (r & !TAKE) as usize && self.k[q] == K::Any {
                        self.rel[q] = true;
                    }
                }
                self.b.ins().jump(self.ret, &[BlockArg::Value(lo), BlockArg::Value(hi)]);
                return true;
            }
            Op::Require { .. } | Op::Ensure { .. } if self.release => {}
            Op::Fail { .. } => {
                self.step(i);
                self.jump(self.fail);
                return true;
            }
            Op::ForRange { c, end, t } => {
                let slow = self.b.create_block();
                let x = self.int(c, slow);
                let y = self.int(end, slow);
                let lt = self.b.ins().icmp(IntCC::SignedLessThan, x, y);
                self.branch_unless(i, lt, t, slow);
                return true;
            }
            Op::Range { dst, lo, hi, incl } => {
                let slow = self.b.create_block();
                let l = self.int(lo, slow);
                let mut h = self.int(hi, slow);
                if incl {
                    // `..=` ends one past hi, saturating as the VM's does.
                    let h1 = self.b.ins().iadd_imm_s(h, 1);
                    let top = self.b.ins().icmp_imm_s(IntCC::Equal, h, i64::MAX);
                    h = self.b.ins().select(top, h, h1);
                }
                let r = self.helper(h_range as *const (), self.sigs.w2, &[l, h]);
                self.set(dst, r[0], r[1]);
                self.join(i, slow);
            }
            Op::RangeNext { c, end, top, exit } => {
                let slow = self.b.create_block();
                let x = self.int(c, slow);
                let y = self.int(end, slow);
                let x1 = self.b.ins().iadd_imm_s(x, 1);
                self.set_int(c, x1);
                let lt = self.b.ins().icmp(IntCC::SignedLessThan, x1, y);
                let (bt, be) = (self.blk(top as usize), self.blk(exit as usize));
                self.brif(lt, bt, be);
                self.slow_branch(i, slow, bt, be);
                return true;
            }
            Op::ListStep { src, idx, x, top, exit } => {
                let slow = self.b.create_block();
                let (bt, be) = (self.blk(top as usize), self.blk(exit as usize));
                let (lo, hi) = self.rd(src);
                let c = self.is_tag(lo, T_LIST);
                self.guard(c, slow);
                let n = self.int(idx, slow);
                let (addr, inb) = self.list_slot_or(hi, n);
                self.guard(inb, be);
                let elo = self.load(addr, 0);
                let ehi = self.load(addr, 8);
                self.incref_into(x, elo, ehi);
                self.set(x, elo, ehi);
                let n1 = self.b.ins().iadd_imm_s(n, 1);
                self.set_int(idx, n1);
                self.jump(bt);
                self.slow_branch(i, slow, bt, be);
                return true;
            }
            Op::ListPairStep { src, idx, a, top, exit } => {
                let slow = self.b.create_block();
                let (bt, be) = (self.blk(top as usize), self.blk(exit as usize));
                let (lo, hi) = self.rd(src);
                let c = self.is_tag(lo, T_LIST);
                self.guard(c, slow);
                let n = self.int(idx, slow);
                let (addr, inb) = self.list_slot_or(hi, n);
                self.guard(inb, be);
                let elo = self.load(addr, 0);
                let ehi = self.load(addr, 8);
                let c = self.is_tag(elo, T_REC2);
                self.guard(c, slow);
                let cl = self.b.ins().ushr_imm_s(elo, 32);
                for f in 0..2 {
                    let (flo, fhi) = self.rec2_field(cl, ehi, f);
                    self.set(a + f as u32, flo, fhi);
                }
                let n1 = self.b.ins().iadd_imm_s(n, 1);
                self.set_int(idx, n1);
                self.jump(bt);
                self.slow_branch_via(i, h_quick as *const (), slow, bt, be);
                return true;
            }
            Op::CharsStep { src, idx, x, top, exit } => {
                self.chars_step(i, src, idx, x, top, exit);
                return true;
            }
            Op::IterStep {
                src,
                idx,
                a,
                b,
                top,
                exit,
            } => {
                self.iter_step(i, src, idx, a, b, top, exit);
                return true;
            }
            Op::TextPat { r: x, pat, t } => {
                self.text_pat(i, x, pat, t);
                return true;
            }
            Op::JmpCmp { t, .. } | Op::Try { t, .. } => {
                let st = self.step(i);
                let (bt, bn) = (self.blk(t as usize), self.next(i));
                self.brif(st, bt, bn);
                return true;
            }
            _ => {
                self.step(i);
            }
        }
        false
    }

    /// `xs.contains(x)` or `xs.index_of(x)` on a List, for an x without an object: equal values of those
    /// kinds have the same variant and the same words (`equal`), less padding, so the elements are
    /// compared word by word under a mask for x's kind. An element with an object (which could be a Frac
    /// equal to an Int) before a match, or anything else, goes to the builtin, as does any other call.
    fn list_find(&mut self, i: usize, dst: Reg, b: u16, a: [Reg; 3]) {
        let (slow, done) = (self.b.create_block(), self.b.create_block());
        let (llo, lhi) = self.rd(a[0]);
        let is_list = self.is_tag(llo, T_LIST);
        self.guard(is_list, slow);
        let (xlo, xhi) = self.rd(a[1]);
        let t = self.tag(xlo);
        // Per kind of x: the bits of the first word and of the second that make the value.
        let eq = |l: &mut Self, k: i64| l.b.ins().icmp_imm_s(IntCC::Equal, t, k);
        let (is_bool, is_int, is_somei) = (eq(self, T_BOOL), eq(self, T_INT), eq(self, T_SOMEI));
        let (is_st, is_somes, is_tag) = (eq(self, T_STEXT), eq(self, T_SOMES), eq(self, T_TAG));
        let (is_rec2, is_rec1) = (eq(self, T_REC2), eq(self, T_REC1));
        let int_like = self.b.ins().bor(is_int, is_somei);
        let text = self.b.ins().bor(is_st, is_somes);
        let rec = self.b.ins().bor(is_rec2, is_rec1);
        let recs = self.b.ins().bor(rec, is_tag);
        let ok = self.b.ins().bor(int_like, text);
        let ok = self.b.ins().bor(ok, recs);
        let ok = self.b.ins().bor(ok, is_bool);
        self.guard(ok, slow);
        let all = self.ic(-1);
        let (m_ff, m_ffff, m_rec) = (self.ic(0xFF), self.ic(0xFFFF), self.ic(REC_MASK));
        let z = self.ic(0);
        let mlo = self.b.ins().select(int_like, m_ff, all);
        let mlo = self.b.ins().select(is_bool, m_ffff, mlo);
        let mlo = self.b.ins().select(recs, m_rec, mlo);
        let no_hi = self.b.ins().bor(is_bool, is_tag);
        let mhi = self.b.ins().select(no_hi, z, all);
        let xl = self.b.ins().band(xlo, mlo);
        let xh = self.b.ins().band(xhi, mhi);
        let vec = self.b.ins().iadd_imm_s(lhi, self.lay.list_val as i64);
        let len = self.load(vec, self.lay.vec_len);
        let data = self.load(vec, self.lay.vec_ptr);
        let end = self.b.ins().ishl_imm_s(len, 4);
        let end = self.b.ins().iadd(data, end);
        let (head, body, next) = (self.b.create_block(), self.b.create_block(), self.b.create_block());
        let fin = self.b.create_block();
        // fin takes the matching element's address, or end when none matches.
        self.b.append_block_param(head, I64);
        self.b.append_block_param(fin, I64);
        self.b.ins().jump(head, &[BlockArg::Value(data)]);
        self.b.switch_to_block(head);
        let at = self.b.block_params(head)[0];
        let past = self.b.ins().icmp(IntCC::Equal, at, end);
        self.b.ins().brif(past, fin, &[BlockArg::Value(end)], body, &[]);
        self.goto(body);
        let elo = self.load(at, 0);
        let ehi = self.load(at, 8);
        let el = self.b.ins().band(elo, mlo);
        let eh = self.b.ins().band(ehi, mhi);
        let same_lo = self.b.ins().icmp(IntCC::Equal, el, xl);
        let same_hi = self.b.ins().icmp(IntCC::Equal, eh, xh);
        let same = self.b.ins().band(same_lo, same_hi);
        self.b.ins().brif(same, fin, &[BlockArg::Value(at)], next, &[]);
        self.goto(next);
        let et = self.tag(elo);
        let obj = self.b.ins().icmp_imm_s(IntCC::UnsignedGreaterThanOrEqual, et, T_RC);
        let at1 = self.b.ins().iadd_imm_s(at, 16);
        self.b.ins().brif(obj, slow, &[], head, &[BlockArg::Value(at1)]);
        self.b.seal_block(head);
        self.goto(fin);
        let hit = self.b.block_params(fin)[0];
        let found = self.b.ins().icmp(IntCC::NotEqual, hit, end);
        for &r in &a[..2] {
            if r & TAKE != 0 {
                self.set(r & !TAKE, z, z);
            }
        }
        if b as usize == *INDEX_OF {
            // Some(k) is a SomeI; None a Tag.
            let k = self.b.ins().isub(hit, data);
            let k = self.b.ins().sshr_imm_s(k, 4);
            let some = self.ic(T_SOMEI);
            let none = self.ic(T_TAG | (crate::compiler::NONE_ID as i64) << 32);
            let lo = self.b.ins().select(found, some, none);
            let hi = self.b.ins().select(found, k, z);
            self.set(dst, lo, hi);
        } else {
            self.set_bool(dst, found);
        }
        self.jump(done);
        self.goto(slow);
        self.call_b(i, dst, b, 2, a);
        self.jump(done);
        self.goto(done);
    }

    /// `first` or `last` of a non-empty List: its element, cloned; anything else (an empty List, whose
    /// error the builtin raises) is the call below.
    fn list_end(&mut self, i: usize, dst: Reg, b: u16, a: [Reg; 3]) {
        let (slow, done) = (self.b.create_block(), self.b.create_block());
        let (lo, hi) = self.rd(a[0]);
        let c = self.is_tag(lo, T_LIST);
        self.guard(c, slow);
        let vec = self.b.ins().iadd_imm_s(hi, self.lay.list_val as i64);
        let len = self.load(vec, self.lay.vec_len);
        let some = self.b.ins().icmp_imm_s(IntCC::NotEqual, len, 0);
        self.guard(some, slow);
        let data = self.load(vec, self.lay.vec_ptr);
        let addr = if b as usize == *LAST {
            let off = self.b.ins().ishl_imm_s(len, 4);
            let end = self.b.ins().iadd(data, off);
            self.b.ins().iadd_imm_s(end, -16)
        } else {
            data
        };
        let (elo, ehi) = (self.load(addr, 0), self.load(addr, 8));
        // The element's reference comes before the List's release, which may free it.
        self.incref_into(dst, elo, ehi);
        if a[0] & TAKE != 0 {
            self.def_unit(a[0]);
            self.release_bits(lo, hi);
        }
        self.set(dst, elo, ehi);
        self.jump(done);
        self.goto(slow);
        self.call_b(i, dst, b, 1, a);
        self.jump(done);
        self.goto(done);
    }

    /// `Op::CallB` through h_callb.
    fn call_b(&mut self, i: usize, dst: Reg, b: u16, n: u8, a: [Reg; 3]) {
        // The arguments go to the scratch values past the registers.
        let base = self.p.nregs as i32 * 16;
        for (j, &x) in a[..n as usize].iter().enumerate() {
            let (lo, hi) = self.get(x);
            self.b.ins().store(self.m_slot, lo, self.sp, base + j as i32 * 16);
            self.b.ins().store(self.m_slot, hi, self.sp, base + j as i32 * 16 + 8);
        }
        let bi = self.ic(b as i64);
        let ni = self.ic(n as i64);
        let at = self.b.ins().iadd_imm_s(self.sp, base as i64);
        let call = self.call_h(h_callb as *const (), self.sigs.callb, &[self.vm, bi, ni, at]);
        let (rlo, rhi) = {
            let rs = self.b.inst_results(call);
            (rs[0], rs[1])
        };
        self.check_err(i, rlo);
        self.set(dst, rlo, rhi);
    }

    /// `Op::TextPat`. A literal of 1 to 7 bytes and then one name, on a short Text, matches inline: the
    /// capture is the text's bytes shifted down by the literal's length (an SText's bytes past its
    /// length are zero, so the shifted words are the capture's). Anything else goes to h_text_pat.
    fn text_pat(&mut self, i: usize, x: Reg, pat: u32, t: u32) {
        let tp = &self.p.text_pats[pat as usize];
        let (bt, bn) = (self.blk(t as usize), self.next(i));
        let lit = tp.lits[0].as_bytes();
        if tp.slots.len() != 1 || !tp.lits[1].is_empty() || !(1..=7).contains(&lit.len()) {
            let st = self.step_via(i, h_text_pat as *const ());
            self.brif(st, bt, bn);
            return;
        }
        let (n, slot) = (lit.len() as i64, tp.slots[0]);
        let want = lit.iter().rev().fold(0i64, |w, &c| (w << 8) | c as i64);
        let slow = self.b.create_block();
        let (lo, hi) = self.rd(x);
        let c = self.is_tag(lo, T_STEXT);
        self.guard(c, slow);
        // The text's first 8 bytes: lo holds bytes 0-5 after its tag and length bytes, hi the rest.
        let a = self.b.ins().ushr_imm_s(lo, 16);
        let b = self.b.ins().ishl_imm_s(hi, 48);
        let head = self.b.ins().bor(a, b);
        let head = self.b.ins().band_imm_s(head, (1i64 << (8 * n)) - 1);
        let same = self.b.ins().icmp_imm_s(IntCC::Equal, head, want);
        let len = self.b.ins().ushr_imm_s(lo, 8);
        let len = self.b.ins().band_imm_s(len, 0xFF);
        let long = self.b.ins().icmp_imm_s(IntCC::UnsignedGreaterThanOrEqual, len, n);
        let ok = self.b.ins().band(same, long);
        let bind = self.b.create_block();
        self.brif(ok, bind, bt);
        self.goto(bind);
        if slot != NO_REG {
            let a = self.b.ins().ushr_imm_s(lo, 8 * n);
            let b = self.b.ins().ishl_imm_s(hi, 64 - 8 * n);
            let wlo = self.b.ins().bor(a, b);
            let whi = self.b.ins().ushr_imm_s(hi, 8 * n);
            let wlo = self.b.ins().band_imm_s(wlo, !0xFFFF);
            let nlen = self.b.ins().iadd_imm_s(len, -n);
            let nlen = self.b.ins().ishl_imm_s(nlen, 8);
            let nlo = self.b.ins().bor_imm_s(nlen, T_STEXT);
            let nlo = self.b.ins().bor(wlo, nlo);
            self.set(slot, nlo, whi);
        }
        self.jump(bn);
        self.slow_branch_via(i, h_text_pat as *const (), slow, bt, bn);
    }

    /// `Op::ConcatT`. Two short Texts whose bytes fit one join inline: b's bytes shifted up past a's
    /// (an SText's bytes past its length are zero). Anything else calls h_concat_t, which cannot fail.
    fn concat_t(&mut self, dst: Reg, a: Reg, b: Reg) {
        let (alo, ahi) = self.rd(a);
        let (blo, bhi) = self.rd(b);
        let short = self.b.create_block();
        let long = self.b.create_block();
        let done = self.b.create_block();
        self.b.append_block_param(done, I64);
        self.b.append_block_param(done, I64);
        let sa = self.is_tag(alo, T_STEXT);
        let sb = self.is_tag(blo, T_STEXT);
        let both = self.b.ins().band(sa, sb);
        let la = self.b.ins().ushr_imm_s(alo, 8);
        let la = self.b.ins().band_imm_s(la, 0xFF);
        let lb = self.b.ins().ushr_imm_s(blo, 8);
        let lb = self.b.ins().band_imm_s(lb, 0xFF);
        let n = self.b.ins().iadd(la, lb);
        let fits = self.b.ins().icmp_imm_s(IntCC::UnsignedLessThanOrEqual, n, SMALL as i64);
        let ok = self.b.ins().band(both, fits);
        self.brif(ok, short, long);
        self.goto(short);
        let alo = self.b.ins().band_imm_s(alo, !0xFFFF);
        let blo = self.b.ins().band_imm_s(blo, !0xFFFF);
        let wa = self.b.ins().iconcat(alo, ahi);
        let wb = self.b.ins().iconcat(blo, bhi);
        let sh = self.b.ins().ishl_imm_s(la, 3);
        let wb = self.b.ins().ishl(wb, sh);
        let w = self.b.ins().bor(wa, wb);
        let (lo, hi) = self.b.ins().isplit(w);
        let len = self.b.ins().ishl_imm_s(n, 8);
        let lo = self.b.ins().bor(lo, len);
        let lo = self.b.ins().bor_imm_s(lo, T_STEXT);
        self.b.ins().jump(done, &[BlockArg::Value(lo), BlockArg::Value(hi)]);
        self.goto(long);
        let pa = self.slot_addr(a);
        let pb = self.slot_addr(b);
        let r = self.helper(h_concat_t as *const (), self.sigs.w2, &[pa, pb]);
        self.b.ins().jump(done, &[BlockArg::Value(r[0]), BlockArg::Value(r[1])]);
        self.goto(done);
        let (lo, hi) = (self.b.block_params(done)[0], self.b.block_params(done)[1]);
        self.set(dst, lo, hi);
    }

    /// `slice(t, i, j)` with Int bounds: a short ASCII Text is cut inline, another ASCII Text by
    /// h_slice_t (no h_callb argument moves or checks); anything else is the call below.
    fn slice_t(&mut self, i: usize, dst: Reg, b: u16, a: [Reg; 3]) {
        let (slow, done) = (self.b.create_block(), self.b.create_block());
        let lo = self.int(a[1], slow);
        let hi = self.int(a[2], slow);
        let (short, long, fin) = (self.b.create_block(), self.b.create_block(), self.b.create_block());
        self.b.append_block_param(fin, I64);
        self.b.append_block_param(fin, I64);
        let (tlo, thi) = self.rd(a[0]);
        let st = self.is_tag(tlo, T_STEXT);
        let wlo = self.b.ins().band_imm_s(tlo, !0xFFFF);
        let any = self.b.ins().bor(wlo, thi);
        let high = self.b.ins().band_imm_s(any, 0x8080_8080_8080_8080u64 as i64);
        let ascii = self.b.ins().icmp_imm_s(IntCC::Equal, high, 0);
        let ok = self.b.ins().band(st, ascii);
        self.brif(ok, short, long);
        // A short ASCII Text: its bytes shifted down past the start, those past the end cleared.
        self.goto(short);
        let n = self.b.ins().ushr_imm_s(tlo, 8);
        let n = self.b.ins().band_imm_s(n, 0xFF);
        let z = self.ic(0);
        let (x, y) = (self.clamp_bound(lo, n, z), self.clamp_bound(hi, n, z));
        let y = self.b.ins().smax(x, y);
        let m = self.b.ins().isub(y, x);
        let w = self.b.ins().iconcat(wlo, thi);
        let sh = self.b.ins().ishl_imm_s(x, 3);
        let w = self.b.ins().ushr(w, sh);
        let small = self.ic(SMALL as i64);
        let k = self.b.ins().isub(small, m);
        let k = self.b.ins().ishl_imm_s(k, 3);
        let w = self.b.ins().ishl(w, k);
        let w = self.b.ins().ushr(w, k);
        let (rl, rh) = self.b.ins().isplit(w);
        let rl = self.b.ins().band_imm_s(rl, !0xFFFF);
        let ml = self.b.ins().ishl_imm_s(m, 8);
        let rl = self.b.ins().bor(rl, ml);
        let rl = self.b.ins().bor_imm_s(rl, T_STEXT);
        self.b.ins().jump(fin, &[BlockArg::Value(rl), BlockArg::Value(rh)]);
        self.goto(long);
        let pt = self.slot_addr(a[0]);
        let take = self.ic(i64::from(a[0] & TAKE != 0));
        let call = self.call_h(h_slice_t as *const (), self.sigs.callb, &[pt, lo, hi, take]);
        let (rlo, rhi) = {
            let rs = self.b.inst_results(call);
            (rs[0], rs[1])
        };
        let t = self.tag(rlo);
        let hit = self.b.ins().icmp_imm_s(IntCC::NotEqual, t, MISS as i64);
        self.guard(hit, slow);
        self.b.ins().jump(fin, &[BlockArg::Value(rlo), BlockArg::Value(rhi)]);
        self.goto(fin);
        let (rlo, rhi) = (self.b.block_params(fin)[0], self.b.block_params(fin)[1]);
        for &x in &a {
            if x & TAKE != 0 {
                self.def_unit(x);
            }
        }
        self.set(dst, rlo, rhi);
        self.jump(done);
        self.goto(slow);
        self.call_b(i, dst, b, 3, a);
        self.jump(done);
        self.goto(done);
    }

    /// Bound x of a slice of n characters as an offset (clamp_slice): from the end when negative, then
    /// clamped to 0..=n.
    fn clamp_bound(&mut self, x: V, n: V, z: V) -> V {
        let neg = self.b.ins().icmp_imm_s(IntCC::SignedLessThan, x, 0);
        let off = self.b.ins().select(neg, n, z);
        let x = self.b.ins().iadd(x, off);
        let x = self.b.ins().smax(x, z);
        self.b.ins().smin(x, n)
    }

    /// Whether the Rc at p is neither shared nor weakly referenced, so Rc::make_mut changes it in place.
    fn unique(&mut self, p: V) -> V {
        let strong = self.load(p, 0);
        let weak = self.load(p, 8);
        let both = self.b.ins().band(strong, weak);
        let either = self.b.ins().bor(strong, weak);
        let one = self.b.ins().icmp_imm_s(IntCC::Equal, both, 1);
        let one2 = self.b.ins().icmp_imm_s(IntCC::Equal, either, 1);
        self.b.ins().band(one, one2)
    }

    /// Goes to the error exit for instruction i when a helper's first result word says it failed.
    fn check_err(&mut self, i: usize, lo: V) {
        let t = self.tag(lo);
        let bad = self.b.ins().icmp_imm_s(IntCC::Equal, t, ERR as i64);
        let fail = self.b.create_block();
        let ok = self.b.create_block();
        self.brif(bad, fail, ok);
        self.goto(fail);
        self.goto_err(i);
        self.goto(ok);
    }

    /// `for c in chars(t)`: the next character when it is ASCII, inline; others through the VM.
    fn chars_step(&mut self, i: usize, src: Reg, idx: Reg, x: Reg, top: u32, exit: u32) {
        let slow = self.b.create_block();
        let (bt, be) = (self.blk(top as usize), self.blk(exit as usize));
        let off = self.int(idx, slow);
        let (lo, hi) = self.rd(src);
        let t = self.tag(lo);
        let short = self.b.create_block();
        let other = self.b.create_block();
        let long = self.b.create_block();
        let got = self.b.create_block();
        self.b.append_block_param(got, I64);
        let is_short = self.b.ins().icmp_imm_s(IntCC::Equal, t, T_STEXT);
        self.brif(is_short, short, other);
        // A short Text's bytes are in its value: byte 2 on of its place in the spill area.
        self.goto(short);
        let len = self.b.ins().ushr_imm_s(lo, 8);
        let len = self.b.ins().band_imm_s(len, 0xFF);
        let more = self.b.ins().icmp(IntCC::UnsignedLessThan, off, len);
        self.guard(more, be);
        let at = self.b.ins().iadd(self.sp, off);
        let m = self.m_reg[(src & !TAKE) as usize];
        let byte = self.b.ins().uload8(I64, m, at, Self::off(src) + 2);
        self.b.ins().jump(got, &[BlockArg::Value(byte)]);
        self.goto(other);
        let is_long = self.b.ins().icmp_imm_s(IntCC::Equal, t, T_RC);
        self.brif(is_long, long, slow);
        self.goto(long);
        let tobj = self.b.ins().iadd_imm_s(hi, self.lay.text_val as i64);
        let len = self.load(tobj, self.lay.str_len);
        let more = self.b.ins().icmp(IntCC::UnsignedLessThan, off, len);
        self.guard(more, be);
        let ptr = self.load(tobj, self.lay.str_ptr);
        let at = self.b.ins().iadd(ptr, off);
        let byte = self.b.ins().uload8(I64, self.m_heap, at, 0);
        self.b.ins().jump(got, &[BlockArg::Value(byte)]);
        self.goto(got);
        let byte = self.b.block_params(got)[0];
        let ascii = self.b.ins().icmp_imm_s(IntCC::UnsignedLessThan, byte, 0x80);
        self.guard(ascii, slow);
        let count = self.int(idx + 1, slow);
        let c = self.b.ins().ishl_imm_s(byte, 16);
        let clo = self.b.ins().bor_imm_s(c, T_STEXT | 1 << 8);
        let z = self.ic(0);
        self.set(x, clo, z);
        let off1 = self.b.ins().iadd_imm_s(off, 1);
        self.set_int(idx, off1);
        let count1 = self.b.ins().iadd_imm_s(count, 1);
        self.set_int(idx + 1, count1);
        self.jump(bt);
        self.slow_branch(i, slow, bt, be);
    }

    /// `for x in xs` over a List or Range, inline; Sets, Maps and Grids through the VM (Sets and Maps
    /// in h_quick).
    #[allow(clippy::too_many_arguments)]
    fn iter_step(&mut self, i: usize, src: Reg, idx: Reg, a: Reg, b: Reg, top: u32, exit: u32) {
        let slow = self.b.create_block();
        let (bt, be) = (self.blk(top as usize), self.blk(exit as usize));
        let n = self.int(idx, slow);
        let (lo, hi) = self.rd(src);
        let t = self.tag(lo);
        let is_list = self.b.ins().icmp_imm_s(IntCC::Equal, t, T_LIST);
        let n1 = self.b.ins().iadd_imm_s(n, 1);
        let list = self.b.create_block();
        let other = self.b.create_block();
        self.brif(is_list, list, other);
        // A List: the element, with its index first for `for i, x in xs`.
        self.goto(list);
        let (addr, inb) = self.list_slot_or(hi, n);
        self.guard(inb, be);
        let elo = self.load(addr, 0);
        let ehi = self.load(addr, 8);
        self.incref_into(if b != NO_REG { b } else { a }, elo, ehi);
        if b != NO_REG {
            self.set_int(a, n);
            self.set(b, elo, ehi);
        } else {
            self.set(a, elo, ehi);
        }
        self.set_int(idx, n1);
        self.jump(bt);
        // A Range: lo + n while below hi.
        self.goto(other);
        let is_range = self.b.ins().icmp_imm_s(IntCC::Equal, t, T_RANGE);
        let (range, grid) = (self.b.create_block(), self.b.create_block());
        self.brif(is_range, range, grid);
        // A Grid: cell n's Pos (row-major), with the cell second for `for p, x in g`. Its rows and
        // columns, being in memory, fit the packed Pos's i32 fields.
        self.goto(grid);
        let is_grid = self.b.ins().icmp_imm_s(IntCC::Equal, t, T_GRID);
        self.guard(is_grid, slow);
        let g = self.b.ins().iadd_imm_s(hi, self.lay.grid_val as i64);
        let cells = self.b.ins().iadd_imm_s(g, 16);
        let len = self.load(cells, self.lay.vec_len);
        let inb = self.b.ins().icmp(IntCC::UnsignedLessThan, n, len);
        self.guard(inb, be);
        let cols = self.load(g, 8);
        let row = self.b.ins().udiv(n, cols);
        let rc = self.b.ins().imul(row, cols);
        let col = self.b.ins().isub(n, rc);
        let ch = self.b.ins().ishl_imm_s(col, 32);
        let phi = self.b.ins().bor(row, ch);
        let plo = self.ic(POS_LO);
        if b != NO_REG {
            let data = self.load(cells, self.lay.vec_ptr);
            let off = self.b.ins().ishl_imm_s(n, 4);
            let addr = self.b.ins().iadd(data, off);
            let elo = self.load(addr, 0);
            let ehi = self.load(addr, 8);
            self.incref_into(b, elo, ehi);
            self.set(a, plo, phi);
            self.set(b, elo, ehi);
        } else {
            self.set(a, plo, phi);
        }
        self.set_int(idx, n1);
        self.jump(bt);
        self.goto(range);
        let rlo = self.load(hi, self.lay.range_lo);
        let rhi = self.load(hi, self.lay.range_hi);
        let v = self.b.ins().iadd(rlo, n);
        let more = self.b.ins().icmp(IntCC::SignedLessThan, v, rhi);
        self.guard(more, be);
        if b != NO_REG {
            self.set_int(a, n);
            self.set_int(b, v);
        } else {
            self.set_int(a, v);
        }
        self.set_int(idx, n1);
        self.jump(bt);
        self.slow_branch_via(i, h_quick as *const (), slow, bt, be);
    }

    /// A neighbour step (`GridFn::Near`) on a Grid and a packed Pos: the offsets from idx on are tried in a
    /// small loop (each offset's row and column steps, plus one, are two bits of a constant), and the
    /// first position inside the grid goes in x. Anything else goes to the VM.
    fn near(&mut self, i: usize, all8: bool, [x, g, p, idx]: [Reg; 4]) {
        let (slow, done) = (self.b.create_block(), self.b.create_block());
        let n = self.int(idx, slow);
        let (glo, ghi) = self.rd(g);
        let ok = self.is_tag(glo, T_GRID);
        self.guard(ok, slow);
        let (r, c) = self.pos_of(p, NO_REG, slow);
        let gv = self.b.ins().iadd_imm_s(ghi, self.lay.grid_val as i64);
        let rows = self.load(gv, 0);
        let cols = self.load(gv, 8);
        let offs: &[(i64, i64)] = if all8 {
            &[(-1, -1), (-1, 0), (-1, 1), (0, -1), (0, 1), (1, -1), (1, 0), (1, 1)]
        } else {
            &[(-1, 0), (0, -1), (0, 1), (1, 0)]
        };
        let pack = |f: fn(&(i64, i64)) -> i64| offs.iter().enumerate().fold(0, |m, (k, o)| m | (f(o) + 1) << (2 * k));
        let (drs, dcs) = (pack(|o| o.0), pack(|o| o.1));
        let head = self.b.create_block();
        self.b.append_block_param(head, I64);
        self.b.ins().jump(head, &[BlockArg::Value(n)]);
        self.b.switch_to_block(head);
        let k = self.b.block_params(head)[0];
        let more = self.b.ins().icmp_imm_s(IntCC::UnsignedLessThan, k, offs.len() as i64);
        let (try_b, none) = (self.b.create_block(), self.b.create_block());
        self.brif(more, try_b, none);
        self.goto(try_b);
        let sh = self.b.ins().ishl_imm_s(k, 1);
        let step = |l: &mut Self, m: i64, base: V| {
            let mv = l.ic(m);
            let v = l.b.ins().ushr(mv, sh);
            let v = l.b.ins().band_imm_s(v, 3);
            let v = l.b.ins().iadd(base, v);
            l.b.ins().iadd_imm_s(v, -1)
        };
        let rr = step(self, drs, r);
        let cc = step(self, dcs, c);
        let r_in = self.b.ins().icmp(IntCC::UnsignedLessThan, rr, rows);
        let c_in = self.b.ins().icmp(IntCC::UnsignedLessThan, cc, cols);
        let inb = self.b.ins().band(r_in, c_in);
        let k1 = self.b.ins().iadd_imm_s(k, 1);
        let found = self.b.create_block();
        self.b.ins().brif(inb, found, &[], head, &[BlockArg::Value(k1)]);
        self.b.seal_block(head);
        self.goto(found);
        // Inside the grid, both fields fit the packed Pos's i32s.
        let rl = self.b.ins().band_imm_s(rr, 0xFFFF_FFFF);
        let ch = self.b.ins().ishl_imm_s(cc, 32);
        let hi = self.b.ins().bor(rl, ch);
        let lo = self.ic(POS_LO);
        self.set(x, lo, hi);
        self.set_int(idx, k1);
        self.jump(done);
        // None left: x is Unit and idx one past the last offset.
        self.goto(none);
        let z = self.ic(0);
        self.set(x, z, z);
        let end = self.ic(offs.len() as i64 + 1);
        self.set_int(idx, end);
        self.jump(done);
        self.goto(slow);
        self.step(i);
        self.jump(done);
        self.goto(done);
    }

    /// Falls through when c holds, else jumps to t; the slow path asks the VM.
    /// Goes to eq when the values (alo, ahi) and (blo, bhi) are equal Lists, to ne when they are
    /// Lists that differ, comparing elements while both are Ints (the same List, or Lists of different
    /// lengths, need none); anything else goes to slow, which may follow some compared elements.
    #[allow(clippy::too_many_arguments)]
    fn int_lists_eq(&mut self, alo: V, ahi: V, blo: V, bhi: V, eq: Block, ne: Block, slow: Block) {
        let la = self.is_tag(alo, T_LIST);
        let lb = self.is_tag(blo, T_LIST);
        let both = self.b.ins().band(la, lb);
        self.guard(both, slow);
        let same = self.b.ins().icmp(IntCC::Equal, ahi, bhi);
        let differ = self.b.create_block();
        self.brif(same, eq, differ);
        self.goto(differ);
        let va = self.b.ins().iadd_imm_s(ahi, self.lay.list_val as i64);
        let vb = self.b.ins().iadd_imm_s(bhi, self.lay.list_val as i64);
        let na = self.load(va, self.lay.vec_len);
        let nb = self.load(vb, self.lay.vec_len);
        let same_len = self.b.ins().icmp(IntCC::Equal, na, nb);
        self.guard(same_len, ne);
        let pa = self.load(va, self.lay.vec_ptr);
        let pb = self.load(vb, self.lay.vec_ptr);
        let bytes = self.b.ins().ishl_imm_s(na, 4);
        let end = self.b.ins().iadd(pa, bytes);
        // One element of each per turn: (x, y) are the addresses of the next ones.
        let (head, body) = (self.b.create_block(), self.b.create_block());
        let x = self.b.append_block_param(head, I64);
        let y = self.b.append_block_param(head, I64);
        self.b.ins().jump(head, &[BlockArg::Value(pa), BlockArg::Value(pb)]);
        self.b.switch_to_block(head);
        let at_end = self.b.ins().icmp(IntCC::Equal, x, end);
        self.brif(at_end, eq, body);
        self.goto(body);
        let xlo = self.load(x, 0);
        let ylo = self.load(y, 0);
        let xi = self.is_tag(xlo, T_INT);
        let yi = self.is_tag(ylo, T_INT);
        let ints = self.b.ins().band(xi, yi);
        self.guard(ints, slow);
        let xn = self.load(x, 8);
        let yn = self.load(y, 8);
        let e = self.b.ins().icmp(IntCC::Equal, xn, yn);
        let x1 = self.b.ins().iadd_imm_s(x, 16);
        let y1 = self.b.ins().iadd_imm_s(y, 16);
        self.b
            .ins()
            .brif(e, head, &[BlockArg::Value(x1), BlockArg::Value(y1)], ne, &[]);
        self.b.seal_block(head);
    }

    fn branch_unless(&mut self, i: usize, c: V, t: u32, slow: Block) {
        let (bt, bn) = (self.blk(t as usize), self.next(i));
        self.brif(c, bn, bt);
        self.slow_branch(i, slow, bt, bn);
    }

    fn arith_ov(&mut self, op: &Op, dst: Reg, x: V, y: V, slow: Block) {
        let (r, of) = match op {
            Op::AddI { .. } | Op::AddIK { .. } => self.b.ins().sadd_overflow(x, y),
            Op::SubI { .. } | Op::SubIK { .. } => self.b.ins().ssub_overflow(x, y),
            _ => self.b.ins().smul_overflow(x, y),
        };
        let ok = self.b.create_block();
        self.b.ins().brif(of, slow, &[], ok, &[]);
        self.goto(ok);
        self.set_int(dst, r);
    }

    /// `x op y` for a bit operator. A shift count outside 0..64, and a `<<` that loses bits (overflow),
    /// go to slow, where the VM gives the error or the result.
    fn bit_op(&mut self, op: BinOp, dst: Reg, x: V, y: V, slow: Block) {
        let r = match op {
            BinOp::BitAnd => self.b.ins().band(x, y),
            BinOp::BitOr => self.b.ins().bor(x, y),
            BinOp::BitXor => self.b.ins().bxor(x, y),
            _ => {
                let fits = self.b.ins().icmp_imm_s(IntCC::UnsignedLessThan, y, 64);
                self.guard(fits, slow);
                if op == BinOp::Shl {
                    let r = self.b.ins().ishl(x, y);
                    let back = self.b.ins().sshr(r, y);
                    let same = self.b.ins().icmp(IntCC::Equal, back, x);
                    self.guard(same, slow);
                    r
                } else {
                    self.b.ins().sshr(x, y)
                }
            }
        };
        self.set_int(dst, r);
    }

    /// Floor division or remainder for x >= 0 and y >= 1 (where it is the machine's); other operands
    /// go to slow.
    fn divmod(&mut self, rem: bool, dst: Reg, x: V, y: V, slow: Block) {
        // A divisor of 0 or below goes to the VM (division by zero, -1's overflow, the other sign).
        let yp = self.b.ins().icmp_imm_s(IntCC::SignedGreaterThan, y, 0);
        self.guard(yp, slow);
        let done = self.b.create_block();
        self.b.append_block_param(done, I64);
        let s64 = self.b.create_block();
        if rem {
            let s32 = self.b.create_block();
            // Both in 0..2^32: a 32-bit divide is quicker (as the VM's mod_int).
            let y1 = self.b.ins().iadd_imm_s(y, -1);
            let o = self.b.ins().bor(x, y1);
            let small = self.b.ins().icmp_imm_s(IntCC::UnsignedLessThan, o, 1 << 32);
            self.brif(small, s32, s64);
            self.goto(s32);
            let x32 = self.b.ins().ireduce(I32, x);
            let y32 = self.b.ins().ireduce(I32, y);
            let r32 = self.b.ins().urem(x32, y32);
            let r = self.b.ins().uextend(I64, r32);
            self.b.ins().jump(done, &[BlockArg::Value(r)]);
        } else {
            self.jump(s64);
        }
        // Floor division: the remainder takes the divisor's sign (positive here).
        self.goto(s64);
        let q = self.b.ins().sdiv(x, y);
        let r = self.b.ins().srem(x, y);
        let neg = self.b.ins().icmp_imm_s(IntCC::SignedLessThan, r, 0);
        let v = if rem {
            let ry = self.b.ins().iadd(r, y);
            self.b.ins().select(neg, ry, r)
        } else {
            let q1 = self.b.ins().iadd_imm_s(q, -1);
            self.b.ins().select(neg, q1, q)
        };
        self.b.ins().jump(done, &[BlockArg::Value(v)]);
        self.goto(done);
        let r = self.b.block_params(done)[0];
        self.set_int(dst, r);
    }

    /// Whether the Texts in a and b are equal, as an i8, for two short Texts or two words equal;
    /// anything else goes to slow.
    fn text_eq(&mut self, a: Reg, b: Reg, slow: Block) -> V {
        let (alo, ahi) = self.rd(a);
        let (blo, bhi) = self.rd(b);
        let same_lo = self.b.ins().icmp(IntCC::Equal, alo, blo);
        let same_hi = self.b.ins().icmp(IntCC::Equal, ahi, bhi);
        let same = self.b.ins().band(same_lo, same_hi);
        let at = self.tag(alo);
        let bt = self.tag(blo);
        let ta = self.b.ins().icmp_imm_s(IntCC::Equal, at, T_STEXT);
        let tb = self.b.ins().icmp_imm_s(IntCC::Equal, bt, T_STEXT);
        let both = self.b.ins().band(ta, tb);
        // Equal words are equal texts; two short Texts are equal exactly when their words are.
        let known = self.b.ins().bor(both, same);
        self.guard(known, slow);
        same
    }

    /// The constructor id of the value (lo, hi), or -1 (`Value::tag`).
    fn tag_of(&mut self, lo: V, hi: V) -> V {
        let t = self.tag(lo);
        let w = self.b.ins().ushr_imm_s(lo, 32);
        let is_data = self.b.ins().icmp_imm_s(IntCC::Equal, t, T_DATA);
        let daddr = self.b.ins().iadd_imm_s(hi, self.lay.data_val as i64);
        // Something else reads the Vm instead, which is readable and needs no relocation.
        let addr = self.b.ins().select(is_data, daddr, self.vm);
        let dctor = self.b.ins().uload32(self.m_heap, addr, 0);
        let none = self.ic(-1);
        let mut r = self.b.ins().select(is_data, dctor, none);
        let s7 = self.b.ins().icmp_imm_s(IntCC::Equal, t, T_SOMEI);
        let s8 = self.b.ins().icmp_imm_s(IntCC::Equal, t, T_SOMES);
        let s = self.b.ins().bor(s7, s8);
        let some = self.ic(SOME_ID as i64);
        r = self.b.ins().select(s, some, r);
        let r9 = self.b.ins().icmp_imm_s(IntCC::Equal, t, T_REC2);
        let wc = self.b.ins().band_imm_s(w, REC_CTOR as i64);
        r = self.b.ins().select(r9, wc, r);
        let t5 = self.b.ins().icmp_imm_s(IntCC::Equal, t, 5);
        let t10 = self.b.ins().icmp_imm_s(IntCC::Equal, t, T_REC1);
        let tw = self.b.ins().bor(t5, t10);
        self.b.ins().select(tw, w, r)
    }

    /// Field f (0 or 1) of a Rec2 whose constructor word is cl and fields word fw.
    fn rec2_field(&mut self, cl: V, fw: V, f: usize) -> (V, V) {
        let x = if f == 0 {
            let x = self.b.ins().ireduce(I32, fw);
            self.b.ins().sextend(I64, x)
        } else {
            self.b.ins().sshr_imm_s(fw, 32)
        };
        let flag = self.b.ins().band_imm_s(cl, (REC_CHAR0 >> f) as i64);
        let is_char = self.b.ins().icmp_imm_s(IntCC::NotEqual, flag, 0);
        // A one-character Text: tag, length 1, then the byte.
        let byte = self.b.ins().band_imm_s(x, 0xFF);
        let byte = self.b.ins().ishl_imm_s(byte, 16);
        let clo = self.b.ins().bor_imm_s(byte, T_STEXT | 1 << 8);
        let tint = self.ic(T_INT);
        let z = self.ic(0);
        let lo = self.b.ins().select(is_char, clo, tint);
        let hi = self.b.ins().select(is_char, z, x);
        (lo, hi)
    }

    /// The address of element n of the List whose Rc pointer is p, and whether n is inside it.
    fn list_slot_or(&mut self, p: V, n: V) -> (V, V) {
        let vec = self.b.ins().iadd_imm_s(p, self.lay.list_val as i64);
        self.vec_slot(vec, n)
    }

    fn vec_slot(&mut self, vec: V, n: V) -> (V, V) {
        let len = self.load(vec, self.lay.vec_len);
        let inb = self.b.ins().icmp(IntCC::UnsignedLessThan, n, len);
        let data = self.load(vec, self.lay.vec_ptr);
        let off = self.b.ins().ishl_imm_s(n, 4);
        let addr = self.b.ins().iadd(data, off);
        (addr, inb)
    }

    fn list_slot(&mut self, p: V, n: V, slow: Block) -> (V, V) {
        let (addr, inb) = self.list_slot_or(p, n);
        self.guard(inb, slow);
        (addr, inb)
    }

    /// Element n of the List whose Rc pointer is p (not yet cloned); outside it goes to slow.
    fn list_elem(&mut self, p: V, n: V, slow: Block) -> (V, V) {
        let (addr, _) = self.list_slot(p, n, slow);
        (self.load(addr, 0), self.load(addr, 8))
    }

    /// `Some(x)` (Op::Some), or with take, `Data` of Some, which always moves x.
    fn some(&mut self, i: usize, dst: Reg, x: Reg, take: bool) {
        let slow = self.b.create_block();
        let done = self.b.create_block();
        let (lo, hi) = self.rd(x);
        let t = self.tag(lo);
        let st = self.b.ins().icmp_imm_s(IntCC::Equal, t, T_STEXT);
        let stext = self.b.create_block();
        let other = self.b.create_block();
        self.brif(st, stext, other);
        self.goto(stext);
        let mlo = self.b.ins().band_imm_s(lo, !0xFF);
        let slo = self.b.ins().bor_imm_s(mlo, T_SOMES);
        if take {
            self.def_unit(x);
        }
        self.set(dst, slo, hi);
        self.jump(done);
        self.goto(other);
        let it = self.b.ins().icmp_imm_s(IntCC::Equal, t, T_INT);
        self.guard(it, slow);
        if take || x & TAKE != 0 {
            self.def_unit(x);
        }
        let tl = self.ic(T_SOMEI);
        self.set(dst, tl, hi);
        self.jump(done);
        self.goto(slow);
        self.step(i);
        self.jump(done);
        self.goto(done);
    }

    /// `Data` of at most two fields: packed when the fields allow (as Value::rec1 and rec2 do), else a
    /// DataObj (h_data_obj).
    fn data(&mut self, i: usize, dst: Reg, ctor: u32, start: Reg, n: u32) {
        if n == 0 {
            let w = bits_ref(&Value::Tag(ctor));
            let lo = self.ic(w.lo as i64);
            let z = self.ic(0);
            self.set(dst, lo, z);
            return;
        }
        if n == 1 && ctor == SOME_ID {
            self.some(i, dst, start, true);
            return;
        }
        let slow = self.b.create_block();
        let (lo, hi) = if n == 1 {
            let x = self.int(start, slow);
            (self.ic(T_REC1 | (ctor as i64) << 32), x)
        } else {
            let (x, cx) = self.rec_field(start, slow);
            let (y, cy) = self.rec_field(start + 1, slow);
            let xl = self.b.ins().band_imm_s(x, 0xFFFF_FFFF);
            let yh = self.b.ins().ishl_imm_s(y, 32);
            let hi = self.b.ins().bor(xl, yh);
            // The constructor word, with a flag for each field that is a character.
            let f0 = self.b.ins().ishl_imm_s(cx, 31 + 32);
            let f1 = self.b.ins().ishl_imm_s(cy, 30 + 32);
            let fl = self.b.ins().bor(f0, f1);
            let lo = self.b.ins().bor_imm_s(fl, T_REC2 | (ctor as i64) << 32);
            (lo, hi)
        };
        for r in start..start + n {
            self.def_unit(r);
        }
        self.set(dst, lo, hi);
        let done = self.b.create_block();
        self.jump(done);
        self.b.set_cold_block(slow);
        self.goto(slow);
        // Constants of the block's own, not ic's: one in the entry block lives across the function.
        let c = self.b.ins().iconst(I64, ctor as i64);
        let sa = self.slot_addr(start);
        let nn = self.b.ins().iconst(I64, n as i64);
        let r = self.helper(h_data_obj as *const (), self.sigs.w3, &[c, sa, nn]);
        self.set(dst, r[0], r[1]);
        self.jump(done);
        self.goto(done);
    }

    /// The address of field f of the DataObj whose Rc pointer is p: in the object (Fields::Inline) or in
    /// its Vec (Fields::Heap); a field past a Heap's end goes to slow.
    fn data_field(&mut self, p: V, f: i64, slow: Block) -> V {
        let kind = self.b.ins().uload8(I64, self.m_heap, p, self.lay.data_kind);
        let inl = self.b.ins().icmp_imm_s(IntCC::Equal, kind, self.lay.data_inline);
        // An Inline object's array is where a Heap's Vec is, so these loads stay inside it.
        let vec = self.b.ins().iadd_imm_s(p, self.lay.data_vec as i64);
        let n = self.b.ins().iconst(I64, f);
        let (haddr, inb) = self.vec_slot(vec, n);
        if f >= 2 {
            let heap = self.b.ins().icmp_imm_s(IntCC::NotEqual, kind, self.lay.data_inline);
            let ok = self.b.ins().band(heap, inb);
            self.guard(ok, slow);
            return haddr;
        }
        let ok = self.b.ins().bor(inl, inb);
        self.guard(ok, slow);
        let iaddr = self.b.ins().iadd_imm_s(p, self.lay.data_vals as i64 + 16 * f);
        self.b.ins().select(inl, iaddr, haddr)
    }

    /// Constructor ctor of registers start..start + n, which it moves out (h_data).
    fn make_data(&mut self, ctor: u32, start: Reg, n: u32) -> (V, V) {
        let c = self.ic(ctor as i64);
        let sa = self.slot_addr(start);
        let nn = self.ic(n as i64);
        let r = self.helper(h_data as *const (), self.sigs.w3, &[c, sa, nn]);
        (r[0], r[1])
    }

    /// Which of the Muts native code knows spec is: one without a path, of push with one value, pop, or
    /// add or remove (on a List, List and Set; anything else goes to the VM at run time).
    fn mut_on(&self, spec: u32) -> Option<MutOn> {
        let s = &self.p.muts[spec as usize];
        let b = s.b as usize;
        let m = &*MUTS;
        if !s.path.is_empty() {
            return None;
        }
        match s.args.len() {
            1 if b == m[0] => Some(MutOn::Push),
            0 if b == m[1] => Some(MutOn::Pop),
            1 if b == m[2] || b == m[3] => Some(MutOn::Set),
            2 if b == m[0] => Some(MutOn::HeapPush),
            _ => None,
        }
    }

    /// `xs.push(x)` on a List of its own: x goes at the end in place (h_grow makes room); anything else
    /// (a shared List, a Heap) goes to the VM.
    fn push(&mut self, i: usize, dst: Reg, root: Reg, x: Reg) {
        let slow = self.b.create_block();
        let (lo, hi) = self.rd(root);
        let c = self.is_tag(lo, T_LIST);
        self.guard(c, slow);
        let uniq = self.unique(hi);
        self.guard(uniq, slow);
        let vec = self.b.ins().iadd_imm_s(hi, self.lay.list_val as i64);
        let len = self.load(vec, self.lay.vec_len);
        let cap = self.load(vec, self.lay.vec_cap);
        let room = self.b.ins().icmp(IntCC::UnsignedLessThan, len, cap);
        let (grow, put) = (self.b.create_block(), self.b.create_block());
        self.brif(room, put, grow);
        self.goto(grow);
        let la = self.slot_addr(root);
        self.helper(h_grow as *const (), self.sigs.w1, &[la]);
        self.jump(put);
        self.goto(put);
        let (xlo, xhi) = self.get(x);
        let data = self.load(vec, self.lay.vec_ptr);
        let off = self.b.ins().ishl_imm_s(len, 4);
        let addr = self.b.ins().iadd(data, off);
        self.store(xlo, addr, 0);
        self.store(xhi, addr, 8);
        let len1 = self.b.ins().iadd_imm_s(len, 1);
        self.store(len1, vec, self.lay.vec_len);
        let z = self.ic(0);
        self.set(dst, z, z);
        self.join(i, slow);
    }

    /// `xs.pop()` on a List of its own that is not empty: its last value moves out; a Heap's pop goes to
    /// h_heap_at, and anything else (a shared List, an empty one) to the VM.
    fn pop(&mut self, i: usize, dst: Reg, root: Reg) {
        let slow = self.b.create_block();
        let (lo, hi) = self.rd(root);
        let c = self.is_tag(lo, T_LIST);
        self.guard(c, slow);
        let uniq = self.unique(hi);
        self.guard(uniq, slow);
        let vec = self.b.ins().iadd_imm_s(hi, self.lay.list_val as i64);
        let len = self.load(vec, self.lay.vec_len);
        let some = self.b.ins().icmp_imm_s(IntCC::NotEqual, len, 0);
        self.guard(some, slow);
        let len1 = self.b.ins().iadd_imm_s(len, -1);
        self.store(len1, vec, self.lay.vec_len);
        let data = self.load(vec, self.lay.vec_ptr);
        let off = self.b.ins().ishl_imm_s(len1, 4);
        let addr = self.b.ins().iadd(data, off);
        let elo = self.load(addr, 0);
        let ehi = self.load(addr, 8);
        self.set(dst, elo, ehi);
        self.join_via(i, h_heap_at as *const (), slow);
    }

    /// Whether spec is `m[k] = v` without a path (the builtin __set_index).
    fn is_map_set(&self, spec: u32) -> bool {
        let s = &self.p.muts[spec as usize];
        s.path.is_empty() && s.args.len() == 2 && Some(s.b as usize) == crate::builtins::lookup("__set_index")
    }

    /// A field of a packed Rec2 from register r (Value::rec2): an Int that fits an i32 (flag 0), or a
    /// one-character ASCII Text as its code (flag 1); anything else goes to slow.
    fn rec_field(&mut self, r: Reg, slow: Block) -> (V, V) {
        let fit = |l: &mut Self, v: V| {
            let n = l.b.ins().ireduce(I32, v);
            let s = l.b.ins().sextend(I64, n);
            l.b.ins().icmp(IntCC::Equal, s, v)
        };
        let z = self.ic(0);
        if self.kind(r) == K::Int {
            let x = self.b.use_var(self.var(r));
            let ok = fit(self, x);
            self.guard(ok, slow);
            return (x, z);
        }
        let (lo, hi) = self.rd(r);
        let t = self.tag(lo);
        let is_int = self.b.ins().icmp_imm_s(IntCC::Equal, t, T_INT);
        let fits = fit(self, hi);
        let int_ok = self.b.ins().band(is_int, fits);
        // A one-character ASCII Text: tag, length 1, then a byte below 0x80 (SText's layout).
        let head = self.b.ins().band_imm_s(lo, 0x80_FF_FF);
        let is_char = self.b.ins().icmp_imm_s(IntCC::Equal, head, T_STEXT | 1 << 8);
        let ok = self.b.ins().bor(int_ok, is_char);
        self.guard(ok, slow);
        let code = self.b.ins().ushr_imm_s(lo, 16);
        let code = self.b.ins().band_imm_s(code, 0x7F);
        let v = self.b.ins().select(is_int, hi, code);
        let one = self.ic(1);
        let flag = self.b.ins().select(is_int, z, one);
        (v, flag)
    }

    fn field_at(&mut self, i: usize, dst: Reg, x: Reg, f: i64) {
        if self.after[(dst & !TAKE) as usize] == K::Int {
            return self.int_field_at(i, dst, x, f);
        }
        let done = self.b.create_block();
        // Every kind of record goes to got with the field's words, which one write puts in dst.
        let got = self.b.create_block();
        self.b.append_block_param(got, I64);
        self.b.append_block_param(got, I64);
        let to_got = |l: &mut Self, flo: V, fhi: V| {
            l.b.ins().jump(got, &[BlockArg::Value(flo), BlockArg::Value(fhi)]);
        };
        let (lo, hi) = self.rd(x);
        let t = self.tag(lo);
        let is_rec2 = self.b.ins().icmp_imm_s(IntCC::Equal, t, T_REC2);
        let rec2 = self.b.create_block();
        let other = self.b.create_block();
        self.brif(is_rec2, rec2, other);
        self.goto(rec2);
        let cl = self.b.ins().ushr_imm_s(lo, 32);
        let (flo, fhi) = self.rec2_field(cl, hi, f as usize);
        to_got(self, flo, fhi);
        self.goto(other);
        // SomeI and Rec1 hold an Int; SomeS a short Text.
        let s7 = self.b.ins().icmp_imm_s(IntCC::Equal, t, T_SOMEI);
        let s10 = self.b.ins().icmp_imm_s(IntCC::Equal, t, T_REC1);
        let int = self.b.ins().bor(s7, s10);
        let int_b = self.b.create_block();
        let other2 = self.b.create_block();
        self.brif(int, int_b, other2);
        self.goto(int_b);
        let ti = self.ic(T_INT);
        to_got(self, ti, hi);
        self.goto(other2);
        let s8 = self.b.ins().icmp_imm_s(IntCC::Equal, t, T_SOMES);
        let somes = self.b.create_block();
        let other3 = self.b.create_block();
        self.brif(s8, somes, other3);
        self.goto(somes);
        let mlo = self.b.ins().band_imm_s(lo, !0xFF);
        let slo = self.b.ins().bor_imm_s(mlo, T_STEXT);
        to_got(self, slo, hi);
        // A record with an object: its field, whatever it holds, cloned; anything else through the VM,
        // in h_field_at's call.
        self.goto(other3);
        let by_h = self.b.create_block();
        let is_data = self.b.ins().icmp_imm_s(IntCC::Equal, t, T_DATA);
        self.guard(is_data, by_h);
        let addr = self.data_field(hi, f, by_h);
        let (flo, fhi) = (self.load(addr, 0), self.load(addr, 8));
        self.incref_into(dst, flo, fhi);
        to_got(self, flo, fhi);
        self.goto(by_h);
        let (flo, fhi) = self.value_or_vm(i, h_field_at as *const (), done);
        to_got(self, flo, fhi);
        self.goto(got);
        let (flo, fhi) = (self.b.block_params(got)[0], self.b.block_params(got)[1]);
        self.set(dst, flo, fhi);
        self.jump(done);
        self.goto(done);
    }

    /// A field the checker proved an Int: of a Rec2 (whose Int fields have no character flag), a Rec1
    /// or a SomeI, inline; of a record with an object, inline in cold code at the function's end, with a
    /// slow path of its own (h_int_field_at) for anything else. Day 3's loop of Pos reads keeps the code it
    /// had: the slow path in line with it, a slow path shared with the object read (whose critical edges
    /// are split in line), or a constant the object read needs in a register cost it 1-2%.
    fn int_field_at(&mut self, i: usize, dst: Reg, x: Reg, f: i64) {
        let obj = self.b.create_block();
        let (lo, hi) = self.rd(x);
        let t = self.tag(lo);
        let is_rec2 = self.b.ins().icmp_imm_s(IntCC::Equal, t, T_REC2);
        let s7 = self.b.ins().icmp_imm_s(IntCC::Equal, t, T_SOMEI);
        let s10 = self.b.ins().icmp_imm_s(IntCC::Equal, t, T_REC1);
        let one = self.b.ins().bor(s7, s10);
        let ok = self.b.ins().bor(one, is_rec2);
        self.guard(ok, obj);
        let fv = if f == 0 {
            let x = self.b.ins().ireduce(I32, hi);
            self.b.ins().sextend(I64, x)
        } else {
            self.b.ins().sshr_imm_s(hi, 32)
        };
        let v = self.b.ins().select(is_rec2, fv, hi);
        self.set_int(dst, v);
        let done = self.b.create_block();
        self.jump(done);
        let first = self.b.func.dfg.num_blocks();
        self.goto(obj);
        let slow = self.b.create_block();
        let is_data = self.b.ins().icmp_imm_s(IntCC::Equal, t, T_DATA);
        self.guard(is_data, slow);
        let addr = self.data_field(hi, f, slow);
        // The tag as a byte load: `and` of a loaded word with 0xFF holds 0xFF in a register for the whole
        // function, one more callee-saved register in day 3's loop.
        let ft = self.b.ins().uload8(I64, self.m_heap, addr, 0);
        let int = self.b.ins().icmp_imm_s(IntCC::Equal, ft, T_INT);
        self.guard(int, slow);
        let v = self.load(addr, 8);
        self.set_int(dst, v);
        self.jump(done);
        self.goto(slow);
        self.step_via(i, h_int_field_at as *const ());
        self.jump(done);
        self.b.set_cold_block(obj);
        for b in first..self.b.func.dfg.num_blocks() {
            self.b.set_cold_block(Block::from_u32(b as u32));
        }
        self.goto(done);
    }

    /// Calls helper f with sig on args; its results.
    fn helper(&mut self, f: *const (), sig: SigRef, args: &[V]) -> Vec<V> {
        let call = self.call_h(f, sig, args);
        self.b.inst_results(call).to_vec()
    }

    /// Row and column of a Pos in register b, or of the Ints in b and c; anything else goes to slow.
    fn pos_of(&mut self, b: Reg, c: Reg, slow: Block) -> (V, V) {
        if c != NO_REG {
            let r = self.int(b, slow);
            let c = self.int(c, slow);
            return (r, c);
        }
        let (lo, hi) = self.rd(b);
        let m = self.b.ins().band_imm_s(lo, REC_MASK);
        let ok = self.b.ins().icmp_imm_s(IntCC::Equal, m, POS_LO);
        self.guard(ok, slow);
        let r = self.b.ins().ireduce(I32, hi);
        let r = self.b.ins().sextend(I64, r);
        let c = self.b.ins().sshr_imm_s(hi, 32);
        (r, c)
    }

    /// Sets dst to the packed Pos(r, c); a field outside an i32 (a Data Pos, made by the VM) goes to slow.
    fn put_pos(&mut self, dst: Reg, r: V, c: V, slow: Block) {
        for v in [r, c] {
            let n = self.b.ins().ireduce(I32, v);
            let s = self.b.ins().sextend(I64, n);
            let fits = self.b.ins().icmp(IntCC::Equal, s, v);
            self.guard(fits, slow);
        }
        let rl = self.b.ins().band_imm_s(r, 0xFFFF_FFFF);
        let ch = self.b.ins().ishl_imm_s(c, 32);
        let hi = self.b.ins().bor(rl, ch);
        let lo = self.ic(POS_LO);
        self.set(dst, lo, hi);
    }

    #[allow(clippy::too_many_arguments)]
    fn grid(&mut self, i: usize, f: GridFn, dst: Reg, a: Reg, b: Reg, c: Reg, d: Reg) {
        if matches!(f, GridFn::Near | GridFn::Near8) {
            self.near(i, f == GridFn::Near8, [dst, a, b, c]);
            return;
        }
        let slow = self.b.create_block();
        if matches!(f, GridFn::Add | GridFn::Sub) {
            let (ar, ac) = self.pos_of(a, NO_REG, slow);
            let (br, bc) = self.pos_of(b, NO_REG, slow);
            let (r, c) = if f == GridFn::Add {
                (self.b.ins().iadd(ar, br), self.b.ins().iadd(ac, bc))
            } else {
                (self.b.ins().isub(ar, br), self.b.ins().isub(ac, bc))
            };
            self.put_pos(dst, r, c, slow);
            self.join(i, slow);
            return;
        }
        let (glo, ghi) = self.rd(a);
        let ok = self.is_tag(glo, T_GRID);
        self.guard(ok, slow);
        let (row, col) = self.pos_of(b, c, slow);
        let g = self.b.ins().iadd_imm_s(ghi, self.lay.grid_val as i64);
        let rows = self.load(g, 0);
        let cols = self.load(g, 8);
        let r_in = self.b.ins().icmp(IntCC::UnsignedLessThan, row, rows);
        let c_in = self.b.ins().icmp(IntCC::UnsignedLessThan, col, cols);
        let inb = self.b.ins().band(r_in, c_in);
        if f == GridFn::Has {
            self.set_bool(dst, inb);
            self.join(i, slow);
            return;
        }
        let inside = self.b.create_block();
        let outside = if f == GridFn::At { slow } else { self.b.create_block() };
        let done = self.b.create_block();
        self.brif(inb, inside, outside);
        self.goto(inside);
        let rc = self.b.ins().imul(row, cols);
        let idx = self.b.ins().iadd(rc, col);
        let cells = self.b.ins().iadd_imm_s(g, 16);
        let data = self.load(cells, self.lay.vec_ptr);
        let off = self.b.ins().ishl_imm_s(idx, 4);
        let addr = self.b.ins().iadd(data, off);
        let elo = self.load(addr, 0);
        let ehi = self.load(addr, 8);
        self.incref_into(dst, elo, ehi);
        self.set(dst, elo, ehi);
        self.jump(done);
        if f == GridFn::GetOr {
            self.goto(outside);
            let (dlo, dhi) = self.rd(d);
            if self.kind(d) == K::Any {
                self.incref(dlo, dhi);
            }
            self.set(dst, dlo, dhi);
            self.jump(done);
        }
        self.goto(slow);
        self.step(i);
        self.jump(done);
        self.goto(done);
    }

    /// Whether a call of proto is lowered in place: a small def that calls nothing (so it cannot recurse,
    /// and the call is a real part of its cost: a def that calls a builtin spends its time there, and
    /// lowering it again costs compile time a short part waits for) and has no loop, within the
    /// function's budget.
    fn can_inline(&self, proto: u32) -> bool {
        let c = &self.prog.protos[proto as usize];
        let n = c.code.len();
        n > 0
            && n <= INLINE_MAX
            && self.inlined + n <= INLINE_BUDGET
            && proto != self.pid
            && (self.release || !(c.prov_ret || !c.prov_sites.is_empty()))
            && c.code.iter().enumerate().all(|(j, op)| {
                !matches!(op, Op::CallDef { .. } | Op::CallB { .. } | Op::Call { .. }) && !is_back_edge(op, j)
            })
    }

    fn swap_frame(&mut self, fp: &mut Frame) {
        std::mem::swap(&mut self.pid, &mut fp.pid);
        std::mem::swap(&mut self.var, &mut fp.var);
        std::mem::swap(&mut self.sp, &mut fp.sp);
        std::mem::swap(&mut self.m_reg, &mut fp.m_reg);
        std::mem::swap(&mut self.k, &mut fp.k);
        std::mem::swap(&mut self.after, &mut fp.after);
        std::mem::swap(&mut self.caps, &mut fp.caps);
        std::mem::swap(&mut self.blk, &mut fp.blk);
        std::mem::swap(&mut self.err, &mut fp.err);
        std::mem::swap(&mut self.fail, &mut fp.fail);
        std::mem::swap(&mut self.ret, &mut fp.ret);
        std::mem::swap(&mut self.rel, &mut fp.rel);
    }

    /// A call of a small def (`can_inline`) lowered in place: the callee's instructions run on a spill
    /// area of their own in this function, so its slow paths are the VM's handlers on its own registers,
    /// and an error adds its frame and then this one to the trace, as a native call does. The checks of
    /// a call's depth stay; when they fail, the VM makes the call (and reports the error).
    fn inline_def(&mut self, i: usize, dst: Reg, proto: u32, start: Reg) {
        let prog = self.prog;
        let c = &prog.protos[proto as usize];
        self.inlined += c.code.len();
        let fl = flow(c, prog, self.release);
        let (slow, done, cont) = (self.b.create_block(), self.b.create_block(), self.b.create_block());
        self.b.append_block_param(cont, I64);
        self.b.append_block_param(cont, I64);
        // The VM's check of a call's depth (E-RT-DEPTH). The callee calls nothing and uses no native
        // stack of its own, so the depth it would count is never read, and the stack limit cannot be
        // reached here.
        let nd = self.b.ins().load(I64, self.m_vm, self.vm, OFF_NDEPTH as i32);
        let nm = self.b.ins().load(I64, self.m_vm, self.vm, OFF_NMAX as i32);
        let room = self.b.ins().icmp(IntCC::SignedLessThan, nd, nm);
        self.guard(room, slow);
        // The arguments move into the callee's parameters (a scalar needs no emptying).
        let np = c.nparams;
        let args: Vec<(V, V)> = (start..start + np).map(|r| self.rd(r)).collect();
        for r in start..start + np {
            if self.kind(r) == K::Any {
                self.def_unit(r);
            }
        }
        let nregs = c.nregs as usize;
        let scalar = scalar_regs(&fl, c, prog);
        let slot = self.b.create_sized_stack_slot(StackSlotData::new(
            StackSlotKind::ExplicitSlot,
            ((nregs + 3) * 16) as u32,
            4,
        ));
        let csp = self.b.ins().stack_addr(I64, slot, 0);
        let var: Vec<Variable> = (0..nregs).map(|_| self.b.declare_var(I64)).collect();
        let base = self.b.func.dfg.alias_regions.len() as u32;
        let m_reg: Vec<MemFlagsData> = (0..nregs as u32)
            .map(|r| {
                let id = self.b.func.dfg.alias_regions.insert(AliasRegionData {
                    user_id: 16 + base + r,
                    description: "register".into(),
                });
                MemFlagsData::trusted().with_alias_region(Some(id))
            })
            .collect();
        let blk: Vec<Option<Block>> = (0..c.code.len())
            .map(|j| fl.leader[j].then(|| self.b.create_block()))
            .collect();
        let (err, fail, ret) = (self.b.create_block(), self.b.create_block(), self.b.create_block());
        self.b.append_block_param(err, I64);
        self.b.append_block_param(ret, I64);
        self.b.append_block_param(ret, I64);
        let caps = self.ic(0);
        let mut fr = Frame {
            pid: proto,
            var,
            sp: csp,
            m_reg,
            k: fl.init.clone(),
            after: fl.init.clone(),
            caps,
            blk,
            err,
            fail,
            ret,
            rel: vec![false; nregs],
        };
        // A register that never holds an object starts empty once, at the function's entry: what an
        // earlier call left in it has no reference to release.
        let once: Vec<Reg> = (np..c.nregs).filter(|&r| scalar[r as usize]).collect();
        if !once.is_empty() {
            let mut cur = FuncCursor::new(self.b.func).at_first_insertion_point(self.entry);
            let a = cur.ins().stack_addr(I64, slot, 0);
            let z = cur.ins().iconst(I64, 0);
            for &r in &once {
                let m = fr.m_reg[r as usize];
                cur.ins().store(m, z, a, Self::off(r));
                cur.ins().store(m, z, a, Self::off(r) + 8);
            }
        }
        let caller_p = std::mem::replace(&mut self.p, c);
        self.swap_frame(&mut fr);
        let saved = std::mem::take(&mut self.cleared);
        for r in 0..c.nregs {
            if r < np {
                let (lo, hi) = args[r as usize];
                self.def(r, lo, hi);
            } else if !scalar[r as usize] {
                self.def_unit(r);
            }
        }
        let b0 = self.blk(0);
        self.jump(b0);
        self.body(&fl);
        // The callee's exits: an error adds its frame, then this call's; a return releases its registers.
        self.b.switch_to_block(self.err);
        let ip = self.b.block_params(self.err)[0];
        let pid = self.ic(proto as i64);
        self.call_h(h_unwind as *const (), self.sigs.unwind, &[self.vm, pid, ip]);
        self.jump(self.fail);
        self.b.switch_to_block(self.fail);
        let at = self.ic(i as i64);
        self.b.ins().jump(fr.err, &[BlockArg::Value(at)]);
        self.b.switch_to_block(self.ret);
        let (lo, hi) = (self.b.block_params(self.ret)[0], self.b.block_params(self.ret)[1]);
        for q in 0..c.nregs {
            if self.rel[q as usize] {
                let a = self.load_reg(q, Self::off(q));
                let b = self.load_reg(q, Self::off(q) + 8);
                self.release_bits(a, b);
            }
        }
        self.b.ins().jump(cont, &[BlockArg::Value(lo), BlockArg::Value(hi)]);
        self.swap_frame(&mut fr);
        self.p = caller_p;
        self.cleared = saved;
        self.goto(cont);
        let (rlo, rhi) = (self.b.block_params(cont)[0], self.b.block_params(cont)[1]);
        self.set(dst, rlo, rhi);
        self.jump(done);
        self.goto(slow);
        self.step(i);
        self.jump(done);
        self.goto(done);
    }

    /// A call of a def: straight into its native code when it has some, else through the VM.
    fn call_def(&mut self, i: usize, dst: Reg, proto: u32, start: Reg) {
        let np = self.prog.protos[proto as usize].nparams;
        let slow = self.b.create_block();
        let faddr = self.addr(Sym::Table, proto as i64 * 8);
        let f = self.b.ins().load(I64, self.m_vm, faddr, 0);
        let has = self.b.ins().icmp_imm_s(IntCC::NotEqual, f, 0);
        let caps = self.ic(0);
        self.enter_native(i, dst, f, has, caps, start, np, slow);
    }

    /// A call of the function value in f (`Op::Call`): a closure whose proto has native code and takes
    /// n parameters runs that code directly, with the closure as its captures; anything else (a
    /// builtin, a closure not compiled yet, a wrong number of arguments) goes through the VM, which
    /// also counts the call toward compiling the closure.
    fn call_fn(&mut self, i: usize, dst: Reg, f: Reg, start: Reg, n: u32) {
        let slow = self.b.create_block();
        let (lo, hi) = self.rd(f);
        let is_fn = self.is_tag(lo, T_FUNC);
        self.guard(is_fn, slow);
        let c = self.b.ins().iadd_imm_s(hi, self.lay.func_val as i64);
        let proto = self.b.ins().uload32(self.m_heap, c, 0);
        let off = self.b.ins().ishl_imm_s(proto, 3);
        let table = self.addr(Sym::Table, 0);
        let at = self.b.ins().iadd(table, off);
        let code = self.b.ins().load(I64, self.m_vm, at, 0);
        // The proto's number of parameters, in the table's second half.
        let np = self
            .b
            .ins()
            .load(I64, self.m_vm, at, (self.prog.protos.len() * 8) as i32);
        let has = self.b.ins().icmp_imm_s(IntCC::NotEqual, code, 0);
        let arity = self.b.ins().icmp_imm_s(IntCC::Equal, np, n as i64);
        let ok = self.b.ins().band(has, arity);
        self.enter_native(i, dst, code, ok, c, start, n, slow);
    }

    /// Calls native code f, with captures caps and the n arguments from start, which it moves out,
    /// when ok holds and the native stack and the call depth have room; otherwise slow runs
    /// instruction i through the VM.
    #[allow(clippy::too_many_arguments)]
    fn enter_native(&mut self, i: usize, dst: Reg, f: V, ok: V, caps: V, start: Reg, n: u32, slow: Block) {
        let done = self.b.create_block();
        let sp = self.b.ins().get_stack_pointer(I64);
        let lim = self.b.ins().load(I64, self.m_vm, self.vm, OFF_STACK_LIMIT as i32);
        let deep_ok = self.b.ins().icmp(IntCC::UnsignedGreaterThanOrEqual, sp, lim);
        let nd = self.b.ins().load(I64, self.m_vm, self.vm, OFF_NDEPTH as i32);
        let nm = self.b.ins().load(I64, self.m_vm, self.vm, OFF_NMAX as i32);
        let room = self.b.ins().icmp(IntCC::SignedLessThan, nd, nm);
        let ok = self.b.ins().band(ok, deep_ok);
        let ok = self.b.ins().band(ok, room);
        self.guard(ok, slow);
        let nd1 = self.b.ins().iadd_imm_s(nd, 1);
        self.b.ins().store(self.m_vm, nd1, self.vm, OFF_NDEPTH as i32);
        let a = self.slot_addr(start);
        let z = self.ic(0);
        let call = self.b.ins().call_indirect(self.sigs.native, f, &[self.vm, a, caps, z]);
        let (rlo, rhi) = {
            let rs = self.b.inst_results(call);
            (rs[0], rs[1])
        };
        self.b.ins().store(self.m_vm, nd, self.vm, OFF_NDEPTH as i32);
        let t = self.tag(rlo);
        let bad = self.b.ins().icmp_imm_s(IntCC::Equal, t, ERR as i64);
        let fail = self.b.create_block();
        let ok = self.b.create_block();
        self.brif(bad, fail, ok);
        self.goto(fail);
        self.goto_err(i);
        self.goto(ok);
        for r in start..start + n {
            self.def_unit(r);
        }
        self.set(dst, rlo, rhi);
        self.jump(done);
        self.goto(slow);
        self.step(i);
        self.jump(done);
        self.goto(done);
    }
}

const OFF_STACK_LIMIT: usize = std::mem::offset_of!(Vm<'static>, stack_limit);
const OFF_NDEPTH: usize = std::mem::offset_of!(Vm<'static>, ndepth);
const OFF_NMAX: usize = std::mem::offset_of!(Vm<'static>, nmax);
const OFF_GLOBALS: usize = std::mem::offset_of!(Vm<'static>, globals);
const OFF_GSTATE: usize = std::mem::offset_of!(Vm<'static>, gstate);

fn int_cc(op: BinOp) -> IntCC {
    match op {
        BinOp::Lt => IntCC::SignedLessThan,
        BinOp::Le => IntCC::SignedLessThanOrEqual,
        BinOp::Gt => IntCC::SignedGreaterThan,
        BinOp::Ge => IntCC::SignedGreaterThanOrEqual,
        BinOp::Eq => IntCC::Equal,
        _ => IntCC::NotEqual,
    }
}

/// The VM's Float comparisons: ordering through compare, where NaN is neither below nor above
/// anything (so `<=` and `>=` hold for it), and equality through ==.
fn float_cc(op: BinOp) -> FloatCC {
    match op {
        BinOp::Lt => FloatCC::LessThan,
        BinOp::Le => FloatCC::UnorderedOrLessThanOrEqual,
        BinOp::Gt => FloatCC::GreaterThan,
        BinOp::Ge => FloatCC::UnorderedOrGreaterThanOrEqual,
        BinOp::Eq => FloatCC::Equal,
        _ => FloatCC::NotEqual,
    }
}
