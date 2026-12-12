//! The bytecode interpreter. Calls between Locus functions use an explicit frame stack, so recursion
//! depth is limited only by `max_depth`; builtins that call back into Locus (map, sort_by, bfs...) run
//! a nested dispatch loop for that call. A callee's registers begin at its arguments, which the caller
//! placed at the top of its own registers, so a call copies nothing.

use std::rc::Rc;

use crate::ast::BinOp;
use crate::builtins::{self, BFn};
use crate::bytecode::*;
use crate::compiler::{ERR_ID, NONE_ID, OK_ID, POS_ID, SOME_ID};
use crate::native::Jit;
use crate::value::*;

/// An RT-1 failure: it aborts the program and cannot be caught.
#[derive(Debug)]
pub struct RtErr {
    pub code: String,
    pub msg: String,
    /// Innermost first: "def_name (file:line)".
    pub stack: Vec<String>,
    /// Argument values, test operands.
    pub extra: String,
}

impl std::fmt::Display for RtErr {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "runtime error[{}]: {}", self.code, self.msg)?;
        if !self.extra.is_empty() {
            write!(f, "\n  {}", self.extra.replace('\n', "\n  "))?;
        }
        for s in &self.stack {
            write!(f, "\n    at {s}")?;
        }
        Ok(())
    }
}

pub type R<T> = Result<T, Box<RtErr>>;

/// What a loop's move into native code did (`Vm::osr`).
enum Osr {
    /// Nothing: the loop goes on in the VM.
    No,
    /// The frame `run` was asked to run returned this.
    Done(Value),
    /// The frame returned this for the register dst of the frame below.
    Ret(usize, Value),
    Err(Box<RtErr>),
}

pub fn rt(code: &str, msg: String) -> Box<RtErr> {
    Box::new(RtErr {
        code: code.into(),
        msg,
        stack: vec![],
        extra: String::new(),
    })
}

struct Frame {
    proto: u32,
    ip: u32,
    base: u32,
    /// Absolute register for the result in the caller, or u32::MAX for a call from Rust.
    dst: u32,
    caps: Option<Rc<Closure>>,
}

pub struct Vm<'p> {
    pub prog: &'p Program,
    regs: Vec<Value>,
    frames: Vec<Frame>,
    /// Constants' values once computed (gstate 2); native code reads them in place.
    pub globals: Vec<Value>,
    pub gstate: Vec<u8>,
    /// Skip contracts and trace.
    pub release: bool,
    pub max_depth: usize,
    pub last_test_eq: String,
    /// What `print` wrote, for the CLI to flush.
    pub out: Vec<u8>,
    /// The native tier (DESIGN.md "Native tier"), when this run uses it.
    pub jit: Option<Box<Jit>>,
    /// Per proto: how many more calls and loop iterations it may run in the VM before it is compiled.
    hot: Vec<i32>,
    /// Native frames running now, and how many they may reach before E-RT-DEPTH (see `call_native`).
    pub ndepth: i64,
    pub nmax: i64,
    /// Below this stack address, calls go through the VM instead of native code (deep recursion).
    pub stack_limit: usize,
    /// A runtime error raised in native code, on its way out.
    pub nerr: Option<Box<RtErr>>,
    /// Where the last None or Err a def returned came from (prov.rs).
    prov: Prov,
}

/// The note on the last None or Err a def returned (prov.rs).
#[derive(Default)]
struct Prov {
    ok: bool,
    val: Value,
    /// The def that returned it first, and the line it returned it at.
    func: u32,
    line: u32,
    /// The defs that passed it up since, without repeats in a row.
    via: Vec<u32>,
    /// The depth (`Vm::depth`) of the frame it was returned to.
    depth: usize,
    /// That frame's proto, None when the frame was Rust code (a builtin calling back, native code).
    proto: Option<u32>,
    /// The pc of the call in proto that returned it.
    call: u32,
}

/// A call or loop iteration in the VM costs this much of a proto's budget (`Vm::hot`); compiling a
/// function costs about as much time as the VM spends on this many loop iterations.
const CALL_COST: i32 = 4;

/// While a proto compiles on the compiling thread, the VM looks for its code after this much more.
const RECHECK: i32 = 200;

#[inline]
fn add_int(x: i64, y: i64) -> R<i64> {
    x.checked_add(y).ok_or_else(|| overflow("+", x, y))
}

#[inline]
fn sub_int(x: i64, y: i64) -> R<i64> {
    x.checked_sub(y).ok_or_else(|| overflow("-", x, y))
}

#[inline]
pub fn mul_int(x: i64, y: i64) -> R<i64> {
    x.checked_mul(y).ok_or_else(|| overflow("*", x, y))
}

/// Bit operator op on two Ints. `x << n` is x * 2^n and `x >> n` floors x / 2^n, so a shift that loses
/// bits off the top overflows, and a count of 64 or more is no error for `>>`.
#[inline]
pub(crate) fn bit_op(op: BinOp, x: i64, y: i64) -> R<i64> {
    match op {
        BinOp::BitAnd => Ok(x & y),
        BinOp::BitOr => Ok(x | y),
        BinOp::BitXor => Ok(x ^ y),
        BinOp::Shl if (0..64).contains(&y) && (x << y) >> y == x => Ok(x << y),
        BinOp::Shr if (0..64).contains(&y) => Ok(x >> y),
        _ => shift_slow(op, x, y),
    }
}

#[cold]
pub(crate) fn shift_slow(op: BinOp, x: i64, n: i64) -> R<i64> {
    let sym = op.as_str();
    if n < 0 {
        return Err(rt("E-RT-SHIFT", format!("shift by a negative count: {x} {sym} {n}")));
    }
    if op == BinOp::Shr {
        return Ok(x >> 63);
    }
    if x != 0 {
        return Err(overflow(sym, x, n));
    }
    Ok(0)
}

#[cold]
pub(crate) fn overflow(op: &str, x: i64, y: i64) -> Box<RtErr> {
    rt("E-RT-OVERFLOW", format!("integer overflow: {x} {op} {y}"))
}

/// Floor division, as in Python.
#[inline]
fn div_int(x: i64, y: i64) -> R<i64> {
    if y > 0 && x >= 0 {
        return Ok(x / y);
    }
    div_slow(x, y)
}

#[cold]
fn div_slow(x: i64, y: i64) -> R<i64> {
    if y == 0 {
        return Err(rt("E-RT-DIV-ZERO", format!("division by zero: {x} / 0")));
    }
    if x == i64::MIN && y == -1 {
        return Err(overflow("/", x, y));
    }
    let mut q = x / y;
    if x % y != 0 && ((x < 0) != (y < 0)) {
        q -= 1;
    }
    Ok(q)
}

/// The remainder of floor division: it has the sign of y.
#[inline]
fn mod_int(x: i64, y: i64) -> R<i64> {
    if (x as u64 | (y as u64).wrapping_sub(1)) < 1 << 32 {
        // 0 <= x and 1 <= y, both below 2^32: a 32-bit divide is quicker.
        return Ok((x as u32 % y as u32) as i64);
    }
    if y > 0 && x >= 0 {
        return Ok(x % y);
    }
    mod_slow(x, y)
}

#[cold]
fn mod_slow(x: i64, y: i64) -> R<i64> {
    if y == 0 {
        return Err(rt("E-RT-DIV-ZERO", format!("modulo by zero: {x} % 0")));
    }
    if y == -1 {
        return Ok(0);
    }
    let mut m = x % y;
    if m != 0 && ((m < 0) != (y < 0)) {
        m += y;
    }
    Ok(m)
}

fn arith_f(op: BinOp, x: f64, y: f64) -> f64 {
    match op {
        BinOp::Add => x + y,
        BinOp::Sub => x - y,
        BinOp::Mul => x * y,
        BinOp::Div => x / y,
        _ => x - y * (x / y).floor(),
    }
}

#[inline]
fn holds_i(op: BinOp, x: i64, y: i64) -> bool {
    match op {
        BinOp::Lt => x < y,
        BinOp::Le => x <= y,
        BinOp::Gt => x > y,
        BinOp::Ge => x >= y,
        BinOp::Eq => x == y,
        _ => x != y,
    }
}

/// A comparison on two Floats as the generic instructions do it: ordering through compare (where NaN
/// is neither below nor above anything) and equality through ==.
fn holds_f(op: BinOp, x: f64, y: f64) -> bool {
    match op {
        BinOp::Eq => x == y,
        BinOp::Ne => x != y,
        _ => {
            let k = if x < y {
                -1
            } else if x > y {
                1
            } else {
                0
            };
            holds_i(op, k, 0)
        }
    }
}

pub fn index_error(i: i64, n: usize) -> Box<RtErr> {
    if i < 0 {
        return rt(
            "E-RT-INDEX",
            format!(
                "index {i} is out of range for a list of length {n} (a negative index does not count from the \
                 end: use last(xs) or xs[length(xs) - 1])"
            ),
        );
    }
    rt(
        "E-RT-INDEX",
        format!("index {i} is out of range for a list of length {n}"),
    )
}

impl<'p> Vm<'p> {
    pub fn new(prog: &'p Program) -> Vm<'p> {
        Vm {
            prog,
            regs: vec![Value::Unit; 1024],
            frames: vec![],
            globals: vec![Value::Unit; prog.globals.len()],
            gstate: vec![0; prog.globals.len()],
            release: false,
            max_depth: 1_000_000,
            last_test_eq: String::new(),
            out: vec![],
            jit: None,
            hot: vec![],
            ndepth: 0,
            nmax: 0,
            stack_limit: 0,
            nerr: None,
            prov: Prov::default(),
        }
    }

    /// Turns the native tier on: a proto is compiled once its calls and loop iterations in the VM use up
    /// `budget` (0: at its first call or iteration).
    pub fn use_native(&mut self, jit: Box<Jit>, budget: i32) {
        self.hot = vec![budget; self.prog.protos.len()];
        let here = 0u8;
        // main runs on a thread with a 1 GB stack: keep the last 64 MB for the VM and builtins.
        self.stack_limit = (&here as *const u8 as usize).saturating_sub((1 << 30) - (64 << 20));
        self.jit = Some(jit);
    }

    /// The native code of proto p, compiling it when its budget is spent; 0 when it has none.
    #[inline]
    fn native_for(&mut self, p: u32, cost: i32) -> usize {
        let Some(jit) = &self.jit else { return 0 };
        let f = jit.code(p);
        if f != 0 {
            return f;
        }
        let h = &mut self.hot[p as usize];
        *h = h.saturating_sub(cost);
        if *h >= 0 {
            return 0;
        }
        self.tier_up(p)
    }

    #[cold]
    #[inline(never)]
    fn tier_up(&mut self, p: u32) -> usize {
        let jit = self.jit.as_mut().unwrap();
        let f = jit.request(p);
        // While it compiles, look again now and then; one that cannot be compiled stays in the VM.
        self.hot[p as usize] = if jit.refused(p) { i32::MAX } else { RECHECK };
        f
    }

    /// Whether native code may be entered here: enough native stack left.
    #[inline]
    fn stack_ok(&self) -> bool {
        let here = 0u8;
        &here as *const u8 as usize >= self.stack_limit
    }

    /// Runs native code f for a frame whose registers are in regs (moved out: the caller forgets
    /// them), entering at instruction entry - 1 (0: a call, which reads only the parameters).
    pub fn call_native(&mut self, f: usize, regs: *mut Value, caps: Option<&Rc<Closure>>, entry: i64) -> R<Value> {
        let saved = self.nmax;
        self.nmax = self.max_depth as i64 - self.frames.len() as i64;
        self.ndepth += 1;
        let c = caps.map_or(std::ptr::null(), Rc::as_ptr);
        // SAFETY: f is code the Jit compiled with this signature, for a proto of self.prog.
        let w = unsafe { crate::native::enter(f, self, regs, c, entry) };
        self.ndepth -= 1;
        self.nmax = saved;
        match w {
            Some(v) => Ok(v),
            None => Err(self.nerr.take().expect("native code failed without an error")),
        }
    }

    /// The E-RT-DEPTH check of push_frame, for a call into native code.
    #[inline]
    fn depth_ok(&self) -> R<()> {
        if self.frames.len() + self.ndepth as usize >= self.max_depth {
            return Err(rt(
                "E-RT-DEPTH",
                format!("recursion deeper than {} calls", self.max_depth),
            ));
        }
        Ok(())
    }

    /// Calls proto p's native code, if it has some, with the arguments in args.
    fn call_native_args(&mut self, p: u32, caps: Option<&Rc<Closure>>, args: &mut Vec<Value>) -> Option<R<Value>> {
        let f = self.native_for(p, CALL_COST);
        if f == 0 || !self.stack_ok() {
            return None;
        }
        if let Err(e) = self.depth_ok() {
            return Some(Err(e));
        }
        let r = self.call_native(f, args.as_mut_ptr(), caps, 0);
        // SAFETY: the native code moved the arguments out.
        unsafe { args.set_len(0) };
        Some(r)
    }

    pub fn show(&self, v: &Value) -> String {
        show(self.prog, v)
    }

    /// Calls a top-level def by name with the CLI's arguments, checking their kinds first.
    pub fn call_name(&mut self, name: &str, args: Vec<Value>) -> R<Value> {
        let Some(&p) = self.prog.defs.get(name) else {
            return Err(rt("E-RT", format!("no definition named {name}")));
        };
        let proto = &self.prog.protos[p as usize];
        if args.len() != proto.nparams as usize {
            return Err(rt(
                "E-RT-ARITY",
                format!("{} takes {} arguments, got {}", proto.name, proto.nparams, args.len()),
            ));
        }
        for (i, a) in args.iter().enumerate() {
            if let Some(k) = proto.param_kinds.get(i).copied().flatten()
                && a.kind() != k
            {
                return Err(rt(
                    "E-RT-TYPE",
                    format!(
                        "argument `{}` of {} should be {}, got {}",
                        proto.params[i],
                        proto.name,
                        k.name(),
                        self.show(a)
                    ),
                ));
            }
        }
        self.call_proto(p, None, args)
    }

    /// Runs a test; returns its Bool.
    pub fn run_test(&mut self, t: &TestInfo) -> R<bool> {
        self.last_test_eq.clear();
        let v = self.call_proto(t.proto, None, vec![])?;
        match v {
            Value::Bool(b) => Ok(b),
            v => Err(rt(
                "E-RT",
                format!("test {} must end in a Bool, got {}", t.name, self.show(&v)),
            )),
        }
    }

    /// The first register above the running frame.
    fn top(&self) -> usize {
        match self.frames.last() {
            Some(f) => f.base as usize + self.prog.protos[f.proto as usize].nregs as usize,
            None => 0,
        }
    }

    fn ensure_regs(&mut self, n: usize) {
        if n > self.regs.len() {
            let mut sz = self.regs.len() * 2;
            while sz < n {
                sz *= 2;
            }
            self.regs.resize(sz, Value::Unit);
        }
    }

    pub fn call_proto(&mut self, p: u32, caps: Option<Rc<Closure>>, args: Vec<Value>) -> R<Value> {
        let proto = &self.prog.protos[p as usize];
        if args.len() != proto.nparams as usize {
            return Err(rt(
                "E-RT-ARITY",
                format!("{} takes {} arguments, got {}", proto.name, proto.nparams, args.len()),
            ));
        }
        let mut args = args;
        if self.jit.is_some()
            && let Some(r) = self.call_native_args(p, caps.as_ref(), &mut args)
        {
            return r;
        }
        let base = self.top();
        self.ensure_regs(base + proto.nregs as usize + 1);
        for (i, a) in args.into_iter().enumerate() {
            self.regs[base + i] = a;
        }
        let stop = self.frames.len();
        self.push_frame(p, base, u32::MAX, caps)?;
        self.run(stop)
    }

    /// Calls a function value with one argument.
    pub fn call1(&mut self, f: &Value, x: Value) -> R<Value> {
        match f {
            Value::Func(c) if self.prog.protos[c.proto as usize].nparams == 1 => {
                if self.jit.is_some() {
                    let f = self.native_for(c.proto, CALL_COST);
                    if f != 0 && self.stack_ok() {
                        self.depth_ok()?;
                        let mut a = [x];
                        let r = self.call_native(f, a.as_mut_ptr(), Some(c), 0);
                        std::mem::forget(a); // the native code moved the arguments out
                        return r;
                    }
                }
                let base = self.top();
                let nregs = self.prog.protos[c.proto as usize].nregs as usize;
                self.ensure_regs(base + nregs + 1);
                self.regs[base] = x;
                let stop = self.frames.len();
                self.push_frame(c.proto, base, u32::MAX, Some(c.clone()))?;
                self.run(stop)
            }
            _ => self.call_value(f, vec![x]),
        }
    }

    pub fn call2(&mut self, f: &Value, x: Value, y: Value) -> R<Value> {
        match f {
            Value::Func(c) if self.prog.protos[c.proto as usize].nparams == 2 => {
                if self.jit.is_some() {
                    let f = self.native_for(c.proto, CALL_COST);
                    if f != 0 && self.stack_ok() {
                        self.depth_ok()?;
                        let mut a = [x, y];
                        let r = self.call_native(f, a.as_mut_ptr(), Some(c), 0);
                        std::mem::forget(a); // the native code moved the arguments out
                        return r;
                    }
                }
                let base = self.top();
                let nregs = self.prog.protos[c.proto as usize].nregs as usize;
                self.ensure_regs(base + nregs + 2);
                self.regs[base] = x;
                self.regs[base + 1] = y;
                let stop = self.frames.len();
                self.push_frame(c.proto, base, u32::MAX, Some(c.clone()))?;
                self.run(stop)
            }
            _ => self.call_value(f, vec![x, y]),
        }
    }

    pub fn call_value(&mut self, f: &Value, mut args: Vec<Value>) -> R<Value> {
        match f {
            Value::Func(c) => self.call_proto(c.proto, Some(c.clone()), args),
            Value::Builtin(b) => self.call_builtin(*b as usize, &mut args),
            _ => Err(rt("E-RT-TYPE", format!("{} is not a function", self.show(f)))),
        }
    }

    fn call_builtin(&mut self, b: usize, args: &mut [Value]) -> R<Value> {
        let bi = &builtins::BUILTINS[b];
        if args.len() < bi.min as usize || args.len() > bi.max as usize {
            return Err(rt(
                "E-RT-ARITY",
                format!(
                    "{} takes {} to {} arguments, got {}",
                    bi.name,
                    bi.min,
                    bi.max,
                    args.len()
                ),
            ));
        }
        match bi.f {
            BFn::Pure(f) => f(self, args),
            BFn::Mut(f) => {
                let (t, rest) = args.split_first_mut().unwrap();
                f(self.prog, t, rest)
            }
            BFn::MutVm(f) => {
                let (t, rest) = args.split_first_mut().unwrap();
                f(self, t, rest)
            }
        }
    }

    /// Runs a mutating builtin that calls back into the VM (retain) on the place root[path]. The target is
    /// moved out for the call and put back after, also when f fails; meanwhile the place holds Unit, which
    /// no function can see (captures are by value). The call may move the registers, so `root` finds the
    /// root register again each time.
    fn mutate_vm(
        &mut self,
        f: builtins::MutVmFn,
        root: impl Fn(&mut Self) -> *mut Value,
        path: &[Value],
        args: &mut [Value],
    ) -> R<Value> {
        let prog = self.prog;
        // SAFETY: root gives a live register, and nothing else touches it until navigate is done.
        let mut t = std::mem::take(navigate(prog, unsafe { &mut *root(self) }, path)?);
        let res = f(self, &mut t, args);
        // The path was made unique on the way in and nothing could reach it since, so this finds the
        // same place without copying.
        if let Ok(place) = navigate(prog, unsafe { &mut *root(self) }, path) {
            *place = t;
        }
        res
    }

    fn push_frame(&mut self, p: u32, base: usize, dst: u32, caps: Option<Rc<Closure>>) -> R<()> {
        if self.frames.len() + self.ndepth as usize >= self.max_depth {
            return Err(rt(
                "E-RT-DEPTH",
                format!("recursion deeper than {} calls", self.max_depth),
            ));
        }
        let nregs = self.prog.protos[p as usize].nregs as usize;
        self.ensure_regs(base + nregs + 4);
        self.frames.push(Frame {
            proto: p,
            ip: 0,
            base: base as u32,
            dst,
            caps,
        });
        Ok(())
    }

    /// Locus frames running now, the VM's and native ones.
    fn depth(&self) -> usize {
        self.frames.len() + self.ndepth as usize
    }

    /// Notes that the top frame returns v, a None or Err, at line (prov.rs).
    #[inline(never)]
    fn note_return(&mut self, v: &Value, line: u32) {
        let n = self.depth();
        let top = &self.frames[self.frames.len() - 1];
        let (pid, to_rust) = (top.proto, top.dst == u32::MAX);
        let protos = &self.prog.protos;
        let p = &mut self.prov;
        if p.ok && p.depth == n && p.proto == Some(pid) && protos[pid as usize].prov_pass.contains(&p.call) {
            let last = *p.via.last().unwrap_or(&p.func);
            if protos[last as usize].name != protos[pid as usize].name {
                p.via.push(pid);
            }
        } else {
            p.ok = true;
            p.func = pid;
            p.line = line;
            p.via.clear();
        }
        p.val = v.clone();
        p.depth = n - 1;
        p.proto = None;
        if !to_rust && self.frames.len() >= 2 {
            let c = &self.frames[self.frames.len() - 2];
            p.proto = Some(c.proto);
            p.call = c.ip - 1;
        }
    }

    /// Where the None or Err that a failure at instruction pc of the top frame reads came from, as
    /// "returned by f at line 7, then by g", or "" when that is not known (prov.rs). A program is one file.
    pub fn prov_note(&self, pc: u32) -> String {
        let p = &self.prov;
        let Some(top) = self.frames.last() else {
            return String::new();
        };
        if !p.ok || p.depth != self.depth() || p.proto != Some(top.proto) {
            return String::new();
        }
        if self.prog.protos[top.proto as usize].prov_sites.get(&pc) != Some(&p.call) {
            return String::new();
        }
        let name = |i: &u32| self.prog.protos[*i as usize].name.as_str();
        let mut s = format!("returned by {} at line {}", name(&p.func), p.line);
        if !p.via.is_empty() {
            let shown: Vec<&str> = p.via.iter().take(4).map(name).collect();
            s.push_str(", then by ");
            s.push_str(&shown.join(", "));
            if p.via.len() > 4 {
                s.push_str(&format!(" and {} more", p.via.len() - 4));
            }
        }
        s
    }

    /// prov_note for the top frame's current instruction (a builtin's call).
    pub fn prov_note_here(&self) -> String {
        match self.frames.last() {
            Some(f) if f.ip > 0 => self.prov_note(f.ip - 1),
            _ => String::new(),
        }
    }

    /// prov_value_note for the top frame's current instruction (a builtin's call).
    pub fn prov_value_note_here(&self) -> String {
        match self.frames.last() {
            Some(f) if f.ip > 0 => self.prov_value_note(f.ip - 1),
            _ => String::new(),
        }
    }

    /// prov_note for a failure whose message does not show the value: " (None returned by ...)".
    pub fn prov_value_note(&self, pc: u32) -> String {
        let s = self.prov_note(pc);
        if s.is_empty() {
            return s;
        }
        format!(" ({} {})", self.show(&self.prov.val), s)
    }

    /// Adds the frames above `stop` to the error's stack and drops them.
    #[cold]
    fn unwind(&mut self, mut e: Box<RtErr>, stop: usize) -> Box<RtErr> {
        while self.frames.len() > stop {
            let f = self.frames.pop().unwrap();
            let p = &self.prog.protos[f.proto as usize];
            let line = if f.ip > 0 && (f.ip as usize) <= p.lines.len() {
                p.lines[f.ip as usize - 1]
            } else {
                0
            };
            e.stack.push(format!("{} ({}:{})", p.name, self.prog.file, line));
            let b = f.base as usize;
            let end = (b + p.nregs as usize).min(self.regs.len());
            for r in &mut self.regs[b..end] {
                *r = Value::Unit;
            }
        }
        e
    }

    fn args_string(&self, f: &Frame) -> String {
        let p = &self.prog.protos[f.proto as usize];
        let parts: Vec<String> = p
            .params
            .iter()
            .enumerate()
            .map(|(i, n)| format!("{n} = {}", self.show(&self.regs[f.base as usize + i])))
            .collect();
        format!("arguments: {}", parts.join(", "))
    }

    fn global(&mut self, g: usize) -> R<Value> {
        match self.gstate[g] {
            2 => return Ok(self.globals[g].clone()),
            1 => {
                return Err(rt(
                    "E-RT-CONST-CYCLE",
                    format!("constant {} depends on itself", self.prog.globals[g].0),
                ));
            }
            _ => {}
        }
        self.gstate[g] = 1;
        let v = self.call_proto(self.prog.globals[g].1, None, vec![])?;
        self.globals[g] = v.clone();
        self.gstate[g] = 2;
        Ok(v)
    }

    /// Executes until the frame at index `stop` returns, and yields its result.
    ///
    /// Registers are reached through a raw pointer to the running frame's first register. The register
    /// file only reallocates when a frame is pushed (a call here, or a builtin calling back into Locus),
    /// so the pointer is reloaded after every instruction that can do that. Codegen guarantees every
    /// register index is below the proto's `nregs`, which push_frame made room for.
    fn run(&mut self, stop: usize) -> R<Value> {
        if self.jit.is_some() {
            self.run_g::<true>(stop)
        } else {
            self.run_g::<false>(stop)
        }
    }

    /// `run`, with the native tier's hooks when N: calls into compiled code, and budgets counted at
    /// calls and loop back edges, where a loop that gets hot moves into native code mid-run (OSR).
    fn run_g<const N: bool>(&mut self, stop: usize) -> R<Value> {
        let prog: &'p Program = self.prog;
        let mut fi = self.frames.len() - 1;
        let mut proto: &'p Proto = &prog.protos[self.frames[fi].proto as usize];
        let mut code: &'p [Op] = &proto.code;
        let mut ip = self.frames[fi].ip as usize;
        let mut base = self.frames[fi].base as usize;
        let mut regs: *mut Value = unsafe { self.regs.as_mut_ptr().add(base) };

        // SAFETY (for every use below): `regs` points at this frame's registers, all below nregs.
        macro_rules! r {
            ($x:expr) => {
                unsafe { &mut *regs.add(($x & !TAKE) as usize) }
            };
        }
        macro_rules! get {
            ($x:expr) => {{
                let x = $x;
                if x & TAKE != 0 {
                    std::mem::take(r!(x))
                } else {
                    r!(x).clone()
                }
            }};
        }
        macro_rules! reload {
            () => {
                regs = unsafe { self.regs.as_mut_ptr().add(base) };
            };
        }
        macro_rules! err {
            ($e:expr) => {{
                self.frames[fi].ip = ip as u32;
                return Err(self.unwind($e, stop));
            }};
        }
        macro_rules! tri {
            ($e:expr) => {
                match $e {
                    Ok(v) => v,
                    Err(e) => err!(e),
                }
            };
        }
        macro_rules! fail {
            ($code:expr, $($arg:tt)*) => {
                err!(rt($code, format!($($arg)*)))
            };
        }
        macro_rules! int {
            ($x:expr) => {
                match *r!($x) {
                    Value::Int(n) => n,
                    ref v => {
                        let s = self.show(v);
                        fail!("E-RT-TYPE", "expected an Int, got {}", s)
                    }
                }
            };
        }
        macro_rules! float {
            ($x:expr) => {
                match *r!($x) {
                    Value::Float(n) => n,
                    ref v => {
                        let s = self.show(v);
                        fail!("E-RT-TYPE", "expected a Float, got {}", s)
                    }
                }
            };
        }
        macro_rules! switch_to_top {
            () => {
                fi = self.frames.len() - 1;
                let f = &self.frames[fi];
                proto = &prog.protos[f.proto as usize];
                code = &proto.code;
                ip = f.ip as usize;
                base = f.base as usize;
                reload!();
            };
        }
        macro_rules! save_ip {
            () => {
                self.frames[fi].ip = ip as u32;
            };
        }
        // At a loop's back edge (the instruction at ip - 1): spends the proto's budget, and once it is
        // spent and the proto compiles, runs the rest of this frame as native code.
        macro_rules! back_edge {
            () => {
                if N {
                    let p = self.frames[fi].proto;
                    let h = unsafe { self.hot.get_unchecked_mut(p as usize) };
                    *h -= 1;
                    if *h < 0 {
                        match self.osr(p, ip - 1, stop) {
                            Osr::No => {}
                            Osr::Done(v) => return Ok(v),
                            Osr::Ret(dst, v) => {
                                self.regs[dst] = v;
                                switch_to_top!();
                                continue;
                            }
                            Osr::Err(e) => return Err(e),
                        }
                    }
                }
            };
        }

        loop {
            // SAFETY: every proto ends in Ret, Jmp or Fail, so ip stays inside code.
            let op = unsafe { *code.get_unchecked(ip) };
            ip += 1;
            match op {
                Op::Const { dst, k } => r!(dst).set(unsafe { proto.consts.get_unchecked(k as usize) }.clone()),
                Op::IntK { dst, v } => r!(dst).set_int(v as i64),
                Op::Unit { dst } => r!(dst).set(Value::Unit),
                Op::Bool { dst, v } => r!(dst).set_bool(v),
                Op::Move { dst, src } => {
                    let v = get!(src);
                    r!(dst).set(v);
                }
                Op::Clear { r } => r!(r).set(Value::Unit),
                Op::Global { dst, g } => {
                    save_ip!();
                    let v = self.global(g as usize);
                    reload!();
                    let v = tri!(v);
                    r!(dst).set(v);
                }
                Op::Cap { dst, i } => {
                    let v = self.frames[fi].caps.as_ref().unwrap().caps[i as usize].clone();
                    r!(dst).set(v);
                }
                Op::Func { dst, proto: p } => {
                    r!(dst).set(Value::Func(Rc::new(Closure { proto: p, caps: vec![] })));
                }
                Op::BuiltinV { dst, b } => r!(dst).set(Value::Builtin(b)),
                Op::Closure {
                    dst,
                    proto: p,
                    start,
                    n,
                } => {
                    let caps: Vec<Value> = (start..start + n).map(|i| std::mem::take(r!(i))).collect();
                    r!(dst).set(Value::Func(Rc::new(Closure { proto: p, caps })));
                }
                Op::Some { dst, x } => {
                    let src: *const Value = r!(x);
                    // SAFETY: src points at a register, which set_some_stext only reads.
                    if r!(dst).set_some_stext(unsafe { &*src }) {
                        continue; // a short Text holds no Rc, so a TAKE source needs no clearing
                    }
                    let v = get!(x);
                    r!(dst).set(Value::some(v));
                }

                Op::AddI { dst, a, b } => {
                    let v = tri!(add_int(int!(a), int!(b)));
                    r!(dst).set_int(v);
                }
                Op::SubI { dst, a, b } => {
                    let v = tri!(sub_int(int!(a), int!(b)));
                    r!(dst).set_int(v);
                }
                Op::MulI { dst, a, b } => {
                    let v = tri!(mul_int(int!(a), int!(b)));
                    r!(dst).set_int(v);
                }
                Op::DivI { dst, a, b } => {
                    let v = tri!(div_int(int!(a), int!(b)));
                    r!(dst).set_int(v);
                }
                Op::ModI { dst, a, b } => {
                    let v = tri!(mod_int(int!(a), int!(b)));
                    r!(dst).set_int(v);
                }
                Op::AddIK { dst, a, k } => {
                    let v = tri!(add_int(int!(a), k as i64));
                    r!(dst).set_int(v);
                }
                Op::SubIK { dst, a, k } => {
                    let v = tri!(sub_int(int!(a), k as i64));
                    r!(dst).set_int(v);
                }
                Op::MulIK { dst, a, k } => {
                    let v = tri!(mul_int(int!(a), k as i64));
                    r!(dst).set_int(v);
                }
                Op::DivIK { dst, a, k } => {
                    let v = tri!(div_int(int!(a), k as i64));
                    r!(dst).set_int(v);
                }
                Op::ModIK { dst, a, k } => {
                    let v = tri!(mod_int(int!(a), k as i64));
                    r!(dst).set_int(v);
                }
                Op::BitI { op, dst, a, b } => {
                    let v = tri!(bit_op(op, int!(a), int!(b)));
                    r!(dst).set_int(v);
                }
                Op::BitIK { op, dst, a, k } => {
                    let v = tri!(bit_op(op, int!(a), k as i64));
                    r!(dst).set_int(v);
                }
                Op::BitNot { dst, a } => {
                    let v = !int!(a);
                    r!(dst).set_int(v);
                }
                Op::ArithF { op, dst, a, b } => {
                    let v = arith_f(op, float!(a), float!(b));
                    r!(dst).set_float(v);
                }
                Op::CmpI { op, dst, a, b } => {
                    let v = holds_i(op, int!(a), int!(b));
                    r!(dst).set_bool(v);
                }
                Op::CmpF { op, dst, a, b } => {
                    let v = holds_f(op, float!(a), float!(b));
                    r!(dst).set_bool(v);
                }
                Op::EqT { neg, dst, a, b } => {
                    let v = text_eq(r!(a), r!(b)) != neg;
                    r!(dst).set_bool(v);
                }
                Op::ConcatT { dst, a, b } => {
                    let v = concat_text(r!(a), r!(b));
                    r!(dst).set(v);
                }
                Op::Bin { op, dst, a, b } => {
                    let v = tri!(self.binop(op, r!(a), r!(b)));
                    r!(dst).set(v);
                }
                Op::Neg { dst, a } => {
                    let v = match *r!(a) {
                        Value::Int(n) => {
                            if n == i64::MIN {
                                fail!("E-RT-OVERFLOW", "integer overflow negating {}", n);
                            }
                            Value::Int(-n)
                        }
                        Value::Float(f) => Value::Float(-f),
                        Value::Frac(ref f) => tri!(crate::frac::neg(f.0, f.1)),
                        ref v if v.as_pos().is_some() => tri!(pos_scale(BinOp::Mul, v.as_pos().unwrap(), -1)),
                        ref v => {
                            let s = self.show(v);
                            fail!("E-RT-TYPE", "cannot negate {}", s)
                        }
                    };
                    r!(dst).set(v);
                }
                Op::Not { dst, a } => {
                    let v = match *r!(a) {
                        Value::Bool(b) => !b,
                        ref v => {
                            let s = self.show(v);
                            fail!("E-RT-TYPE", "`not` needs a Bool, got {}", s)
                        }
                    };
                    r!(dst).set_bool(v);
                }

                Op::Jmp { t } => {
                    if N && (t as usize) < ip {
                        back_edge!();
                    }
                    ip = t as usize
                }
                Op::JmpF { c, t } => match *r!(c) {
                    Value::Bool(false) => ip = t as usize,
                    Value::Bool(true) => {}
                    ref v => {
                        let s = self.show(v);
                        fail!("E-RT-TYPE", "condition must be a Bool, got {}", s)
                    }
                },
                Op::JmpT { c, t } => match *r!(c) {
                    Value::Bool(true) => ip = t as usize,
                    Value::Bool(false) => {}
                    ref v => {
                        let s = self.show(v);
                        fail!("E-RT-TYPE", "condition must be a Bool, got {}", s)
                    }
                },
                Op::JmpCmpI { op, a, b, t } => {
                    if !holds_i(op, int!(a), int!(b)) {
                        ip = t as usize;
                    }
                }
                Op::JmpCmpIK { op, a, k, t } => {
                    let hold = match *r!(a) {
                        Value::Int(n) => holds_i(op, n, k as i64),
                        ref v => tri!(self.holds(op, v, &Value::Int(k as i64))),
                    };
                    if !hold {
                        ip = t as usize;
                    }
                }
                Op::JmpCmpF { op, a, b, t } => {
                    if !holds_f(op, float!(a), float!(b)) {
                        ip = t as usize;
                    }
                }
                Op::JmpEqT { neg, a, b, t } => {
                    if text_eq(r!(a), r!(b)) == neg {
                        ip = t as usize;
                    }
                }
                Op::JmpCmp { op, a, b, t } => {
                    if !tri!(self.holds(op, r!(a), r!(b))) {
                        ip = t as usize;
                    }
                }
                Op::JmpNotTag { r, tag, t } => {
                    if r!(r).tag() != Some(tag) {
                        ip = t as usize;
                    }
                }
                Op::CheckTag { r, tag, fail } => {
                    if r!(r).tag() != Some(tag) {
                        let (m, c) = &proto.fails[fail as usize];
                        let note = self.prov_value_note(ip as u32 - 1);
                        fail!(c, "{}{}", m, note);
                    }
                }
                Op::SwitchTag { r, table } => {
                    let sw = &proto.switches[table as usize];
                    ip = sw.def as usize;
                    if let Some(t) = r!(r).tag()
                        && t >= sw.lo
                        && ((t - sw.lo) as usize) < sw.pcs.len()
                    {
                        let pc = sw.pcs[(t - sw.lo) as usize];
                        if pc != u32::MAX {
                            ip = pc as usize;
                        }
                    }
                }
                Op::TestTag { dst, r, tag } => {
                    let v = r!(r).tag() == Some(tag);
                    r!(dst).set_bool(v);
                }
                Op::TextPat { r, pat, t } => {
                    let x = r!(r).clone();
                    if !proto.text_pats[pat as usize].bind(x.str(), |s, c| r!(s).set(Value::text(c))) {
                        ip = t as usize;
                    }
                }
                Op::JmpRelease { t } => {
                    if self.release {
                        ip = t as usize;
                    }
                }

                Op::List { dst, start, n } => {
                    let items: Vec<Value> = (start..start + n).map(|i| std::mem::take(r!(i))).collect();
                    r!(dst).set(Value::list(items));
                }
                Op::Data { dst, ctor, start, n } => {
                    let v = match n {
                        0 => Value::Tag(ctor),
                        1 if ctor == SOME_ID => Value::some(std::mem::take(r!(start))),
                        1 => Value::rec1(ctor, std::mem::take(r!(start))),
                        2 => {
                            let a = std::mem::take(r!(start));
                            let b = std::mem::take(r!(start + 1));
                            Value::rec2(ctor, a, b)
                        }
                        _ => {
                            let fs = (start..start + n).map(|i| std::mem::take(r!(i))).collect();
                            Value::data(ctor, fs)
                        }
                    };
                    r!(dst).set(v);
                }
                Op::Range { dst, lo, hi, incl } => {
                    let (Value::Int(l), Value::Int(h)) = (&*r!(lo), &*r!(hi)) else {
                        fail!("E-RT-TYPE", "range bounds must be Int")
                    };
                    let (l, mut h) = (*l, *h);
                    if incl {
                        h = h.saturating_add(1);
                    }
                    r!(dst).set(Value::range(l, h));
                }
                Op::FieldAt { dst, x, i } => {
                    // Its own write: merged with the arms below, the Int is built in a stack temporary
                    // by two narrow stores and reloaded whole, which stalls store forwarding.
                    match *r!(x) {
                        Value::Rec2(c, a, b) => {
                            let x = if i == 0 { a } else { b };
                            if c <= REC_CTOR {
                                r!(dst).set_int(x as i64); // two Ints, the common case
                            } else {
                                r!(dst).set_rec2_field(c, x, i as usize);
                            }
                            continue;
                        }
                        Value::SomeI(n) | Value::Rec1(_, n) => {
                            r!(dst).set_int(n);
                            continue;
                        }
                        Value::SomeS(t) => {
                            r!(dst).set(Value::SText(t));
                            continue;
                        }
                        _ => {}
                    }
                    let v = match &*r!(x) {
                        Value::Data(d) => d.fields()[i as usize].clone(),
                        v => {
                            let s = self.show(v);
                            fail!("E-RT-FIELD", "{} has no field {}", s, i)
                        }
                    };
                    r!(dst).set(v);
                }
                Op::Field { dst, x, field } => {
                    let v = tri!(self.get_field(r!(x), field));
                    r!(dst).set(v);
                }
                Op::IndexL { dst, x, i } => {
                    let v = match (&*r!(x), &*r!(i)) {
                        (Value::List(l), Value::Int(i)) => match l.get(*i as usize) {
                            Some(v) if *i >= 0 => v.clone(),
                            _ => err!(index_error(*i, l.len())),
                        },
                        (c, i) => tri!(self.index(c, i)),
                    };
                    r!(dst).set(v);
                }
                Op::Index { dst, x, i } => {
                    let v = tri!(self.index(r!(x), r!(i)));
                    r!(dst).set(v);
                }
                Op::With { dst, x, spec } => {
                    let v = tri!(self.with_op(regs, &proto.withs[spec as usize], x));
                    r!(dst).set(v);
                }
                Op::Try { dst, x, ret, t } => {
                    let xv = &*r!(x);
                    match xv.tag() {
                        Some(SOME_ID) | Some(OK_ID) => {
                            let v = xv.field(0);
                            r!(dst).set(v);
                        }
                        Some(NONE_ID) | Some(ERR_ID) => {
                            let v = xv.clone();
                            r!(ret).set(v);
                            ip = t as usize;
                        }
                        _ => {
                            let s = self.show(xv);
                            fail!("E-RT-TYPE", "`?` needs an Option or Result, got {}", s)
                        }
                    }
                }

                Op::CallDef { dst, proto: p, start } => {
                    save_ip!();
                    if N {
                        let f = self.native_for(p, CALL_COST);
                        if f != 0 && self.stack_ok() {
                            tri!(self.depth_ok());
                            let v =
                                self.call_native_regs(f, base + start as usize, prog.protos[p as usize].nparams, None);
                            reload!();
                            let v = tri!(v);
                            r!(dst).set(v);
                            continue;
                        }
                    }
                    tri!(self.push_frame(p, base + start as usize, (base + dst as usize) as u32, None));
                    switch_to_top!();
                }
                Op::Call { dst, f, start, n } => {
                    save_ip!();
                    match &*r!(f) {
                        Value::Func(c) => {
                            let c = c.clone();
                            let np = prog.protos[c.proto as usize].nparams;
                            if np != n {
                                let name = prog.protos[c.proto as usize].name.clone();
                                fail!("E-RT-ARITY", "{} takes {} arguments, got {}", name, np, n);
                            }
                            if N {
                                let f = self.native_for(c.proto, CALL_COST);
                                if f != 0 && self.stack_ok() {
                                    tri!(self.depth_ok());
                                    let v = self.call_native_regs(f, base + start as usize, n, Some(&c));
                                    reload!();
                                    let v = tri!(v);
                                    r!(dst).set(v);
                                    continue;
                                }
                            }
                            let pushed =
                                self.push_frame(c.proto, base + start as usize, (base + dst as usize) as u32, Some(c));
                            tri!(pushed);
                            switch_to_top!();
                        }
                        Value::Builtin(b) => {
                            let b = *b as usize;
                            let mut args: Vec<Value> = (start..start + n).map(|i| std::mem::take(r!(i))).collect();
                            let v = self.call_builtin(b, &mut args);
                            reload!();
                            let v = tri!(v);
                            r!(dst).set(v);
                        }
                        v => {
                            let s = self.show(v);
                            fail!("E-RT-TYPE", "{} is not a function", s)
                        }
                    }
                }
                Op::CallB { dst, b, n, a } => {
                    save_ip!();
                    let mut args = [Value::Unit, Value::Unit, Value::Unit];
                    for i in 0..n as usize {
                        args[i] = get!(a[i]);
                    }
                    let v = match builtins::BUILTINS[b as usize].f {
                        BFn::Pure(f) => f(self, &mut args[..n as usize]),
                        BFn::Mut(f) => {
                            let (t, rest) = args[..n as usize].split_first_mut().unwrap();
                            f(prog, t, rest)
                        }
                        BFn::MutVm(f) => {
                            let (t, rest) = args[..n as usize].split_first_mut().unwrap();
                            f(self, t, rest)
                        }
                    };
                    reload!();
                    let v = tri!(v);
                    r!(dst).set(v);
                }
                Op::Mut { dst, spec } => {
                    let s = &proto.muts[spec as usize];
                    let mut args = [Value::Unit, Value::Unit, Value::Unit];
                    let n = s.args.len();
                    for (i, &a) in s.args.iter().enumerate() {
                        args[i] = get!(a);
                    }
                    let path: Vec<Value> = if s.path.is_empty() {
                        Vec::new()
                    } else {
                        s.path.iter().map(|&p| r!(p).clone()).collect()
                    };
                    let res = match builtins::BUILTINS[s.b as usize].f {
                        BFn::Mut(f) => navigate(prog, r!(s.root), &path).and_then(|t| f(prog, t, &mut args[..n])),
                        BFn::MutVm(f) => {
                            save_ip!();
                            let at = base + (s.root & !TAKE) as usize;
                            let res =
                                self.mutate_vm(f, |vm| unsafe { vm.regs.as_mut_ptr().add(at) }, &path, &mut args[..n]);
                            reload!();
                            res
                        }
                        BFn::Pure(_) => unreachable!(),
                    };
                    let v = tri!(res);
                    r!(dst).set(v);
                }
                Op::HeapPop { p, v, h } => {
                    let (pv, vv) = tri!(builtins::heap_pop(prog, r!(h)));
                    r!(p).set(pv);
                    r!(v).set(vv);
                }
                Op::SetIndex { root, i, v } => {
                    let val = get!(v);
                    let res = match (r!(root), &*r!(i)) {
                        (Value::List(l), Value::Int(k)) if *k >= 0 && (*k as usize) < l.len() => {
                            Rc::make_mut(l)[*k as usize] = val;
                            Ok(Value::Unit)
                        }
                        (slot, idx) => {
                            let idx = idx.clone();
                            set_index(prog, slot, idx, val)
                        }
                    };
                    tri!(res);
                }
                Op::Ret { r, line } => {
                    let v = std::mem::take(r!(r));
                    // line is 0 but in a def that returns an Option or Result.
                    if line != 0 && !self.release && matches!(v.tag(), Some(NONE_ID) | Some(ERR_ID)) {
                        self.note_return(&v, line);
                    }
                    for i in 0..proto.nregs {
                        r!(i).set(Value::Unit);
                    }
                    let f = self.frames.pop().unwrap();
                    if self.frames.len() == stop {
                        return Ok(v);
                    }
                    self.regs[f.dst as usize] = v;
                    switch_to_top!();
                }

                Op::Require { c, i } => {
                    if !self.release && !matches!(*r!(c), Value::Bool(true)) {
                        let mut e = rt(
                            "E-RT-REQUIRES",
                            format!("requires clause {} of {} failed", i + 1, proto.name),
                        );
                        e.extra = self.args_string(&self.frames[fi]);
                        err!(e);
                    }
                }
                Op::Ensure { c, i, result } => {
                    if !self.release && !matches!(*r!(c), Value::Bool(true)) {
                        let mut e = rt(
                            "E-RT-ENSURES",
                            format!("ensures clause {} of {} failed", i + 1, proto.name),
                        );
                        e.extra = self.args_string(&self.frames[fi]);
                        e.extra.push_str(&format!("\nresult = {}", self.show(r!(result))));
                        err!(e);
                    }
                }
                Op::Fail { fail } => {
                    let (m, c) = &proto.fails[fail as usize];
                    fail!(c, "{}", m);
                }
                Op::TestEq { dst, a, b } => {
                    let ok = equal(r!(a), r!(b));
                    if !ok {
                        self.last_test_eq = format!("left:  {}\nright: {}", self.show(r!(a)), self.show(r!(b)));
                    }
                    r!(dst).set_bool(ok);
                }
                Op::CheckInts { a, b } => {
                    if !matches!(*r!(a), Value::Int(_)) || !matches!(*r!(b), Value::Int(_)) {
                        fail!("E-RT-TYPE", "range bounds must be Int");
                    }
                }

                Op::ForRange { c, end, t } => {
                    if int!(c) >= int!(end) {
                        ip = t as usize;
                    }
                }
                Op::RangeNext { c, end, top, exit } => {
                    back_edge!();
                    let n = int!(c) + 1;
                    r!(c).set_int(n);
                    ip = if n < int!(end) { top } else { exit } as usize;
                }
                Op::ListStep { src, idx, x, top, exit } => {
                    back_edge!();
                    let i = int!(idx);
                    if let Value::List(l) = &*r!(src) {
                        if let Some(v) = l.get(i as usize) {
                            let v = v.clone();
                            r!(x).set(v);
                            r!(idx).set_int(i + 1);
                            ip = top as usize;
                        } else {
                            ip = exit as usize;
                        }
                    } else {
                        let s = self.show(r!(src));
                        fail!("E-RT-TYPE", "cannot iterate over {} as a List", s);
                    }
                }
                Op::CharsStep { src, idx, x, top, exit } => {
                    back_edge!();
                    let off = int!(idx) as usize;
                    let s = r!(src).str();
                    if off < s.len() {
                        let b = s.as_bytes()[off];
                        let (v, w) = if b < 128 {
                            (Value::ascii(b), 1)
                        } else {
                            let c = s[off..].chars().next().unwrap();
                            let mut buf = [0u8; 4];
                            (Value::text(c.encode_utf8(&mut buf)), c.len_utf8())
                        };
                        r!(x).set(v);
                        r!(idx).set_int((off + w) as i64);
                        let n = int!(idx + 1);
                        r!(idx + 1).set_int(n + 1);
                        ip = top as usize;
                    } else {
                        ip = exit as usize;
                    }
                }
                Op::ListNew { dst, like } => {
                    let cap = if like == NO_REG {
                        0
                    } else {
                        match &*r!(like) {
                            Value::List(l) => l.len() + 1,
                            v => v.text_len() + 1,
                        }
                    };
                    r!(dst).set(Value::list(Vec::with_capacity(cap)));
                }
                Op::Append { list, x } => {
                    let v = get!(x);
                    if let Value::List(l) = r!(list) {
                        Rc::make_mut(l).push(v);
                    }
                }
                Op::ListPairStep { src, idx, a, top, exit } => {
                    back_edge!();
                    let i = int!(idx);
                    let Value::List(l) = &*r!(src) else {
                        let s = self.show(r!(src));
                        fail!("E-RT-TYPE", "cannot iterate over {} as a List", s)
                    };
                    if let Some(v) = l.get(i as usize) {
                        let (p, q) = match v {
                            Value::Data(d) => (d.fields()[0].clone(), d.fields()[1].clone()),
                            &Value::Rec2(c, x, y) => {
                                // Each field in one store (see Value::set_words).
                                r!(a).set_rec2_field(c, x, 0);
                                r!(a + 1).set_rec2_field(c, y, 1);
                                r!(idx).set_int(i + 1);
                                ip = top as usize;
                                continue;
                            }
                            v => {
                                let s = self.show(v);
                                fail!("E-RT-FOR-PATTERN", "element {} does not match the `for` pattern", s)
                            }
                        };
                        r!(a).set(p);
                        r!(a + 1).set(q);
                        r!(idx).set_int(i + 1);
                        ip = top as usize;
                    } else {
                        ip = exit as usize;
                    }
                }
                Op::IterStep {
                    src,
                    idx,
                    a,
                    b,
                    top,
                    exit,
                } => {
                    back_edge!();
                    let i = int!(idx) as usize;
                    let two = b != NO_REG;
                    if i == 0 {
                        // The loop walks its own copy by position, so it drops removed keys' holes first:
                        // positions then count the live elements, which `for i, x in s` exposes.
                        let compact = match &*r!(src) {
                            Value::Set(s) if s.has_holes() => Some(Value::Set(Rc::new(s.compacted()))),
                            Value::Map(m) if m.has_holes() => Some(Value::Map(Rc::new(m.compacted()))),
                            _ => None,
                        };
                        if let Some(c) = compact {
                            r!(src).set(c);
                        }
                    }
                    let next: Option<(Value, Value)> = match &*r!(src) {
                        Value::List(l) => l.get(i).map(|x| (Value::Int(i as i64), x.clone())),
                        Value::Set(s) => (i < s.slots()).then(|| (Value::Int(i as i64), s.item_at(i).clone())),
                        Value::Map(m) => {
                            if i >= m.slots() {
                                None
                            } else if two {
                                Some((m.key_at(i).clone(), m.val_at(i).clone()))
                            } else {
                                Some((Value::Unit, m.key_at(i).clone()))
                            }
                        }
                        Value::Range(rg) => {
                            let x = rg.0 + i as i64;
                            if x < rg.1 {
                                Some((Value::Int(i as i64), Value::Int(x)))
                            } else {
                                None
                            }
                        }
                        Value::Grid(g) => (i < g.cells.len()).then(|| {
                            let p = Value::pos((i / g.cols) as i64, (i % g.cols) as i64);
                            if two { (p, g.cells[i].clone()) } else { (Value::Unit, p) }
                        }),
                        v => {
                            let s = self.show(v);
                            fail!(
                                "E-RT-TYPE",
                                "cannot iterate over {} (lists, sets, maps, ranges and grids are iterable)",
                                s
                            )
                        }
                    };
                    if let Some((k, x)) = next {
                        if two {
                            r!(a).set(k);
                            r!(b).set(x);
                        } else {
                            r!(a).set(x);
                        }
                        r!(idx).set_int(i as i64 + 1);
                        ip = top as usize;
                    } else {
                        ip = exit as usize;
                    }
                }
                Op::Grid { f, dst, a, b, c, d } => {
                    // SAFETY: the operands are registers of this frame, as r! reads them.
                    let v = tri!(unsafe { grid_op(prog, f, regs, a, b, c, d) });
                    r!(dst).set(v);
                }
                Op::IndexK { dst, k, i } => {
                    let v = tri!(self.index_k(&proto.consts[k as usize], r!(i)));
                    r!(dst).set(v);
                }
            }
        }
    }

    /// Calls native code f with the n arguments in registers at..at+n, which it moves out.
    fn call_native_regs(&mut self, f: usize, at: usize, n: u32, caps: Option<&Rc<Closure>>) -> R<Value> {
        let mut args: Vec<Value> = self.regs[at..at + n as usize].iter_mut().map(std::mem::take).collect();
        let r = self.call_native(f, args.as_mut_ptr(), caps, 0);
        // SAFETY: the native code moved the arguments out.
        unsafe { args.set_len(0) };
        r
    }

    /// Moves the running frame (proto p, at the back edge k) into p's native code, compiling it first,
    /// and runs it to its return.
    #[cold]
    #[inline(never)]
    fn osr(&mut self, p: u32, k: usize, stop: usize) -> Osr {
        let f = self.native_for(p, 0);
        if f == 0 || !self.stack_ok() {
            return Osr::No;
        }
        let fr = self.frames.pop().unwrap();
        let nregs = self.prog.protos[p as usize].nregs as usize;
        let b = fr.base as usize;
        let mut regs: Vec<Value> = self.regs[b..b + nregs].iter_mut().map(std::mem::take).collect();
        // The frame now counts as a native one: the depth stays the same.
        let r = self.call_native(f, regs.as_mut_ptr(), fr.caps.as_ref(), k as i64 + 1);
        // SAFETY: the native code moved every register out.
        unsafe { regs.set_len(0) };
        match r {
            Ok(v) if self.frames.len() == stop => Osr::Done(v),
            Ok(v) => Osr::Ret(fr.dst as usize, v),
            Err(e) => Osr::Err(self.unwind(e, stop)),
        }
    }

    /// Runs instruction ip of proto pid for native code, on registers at regs (the native frame's spill
    /// area, holding every register the instruction names). Ok(true) when it jumps. The same semantics
    /// as `run`'s handlers, which this follows case by case; an error carries no frame of pid's (the
    /// native code adds it).
    ///
    /// # Safety
    /// regs must hold the instruction's registers, and caps must be the running closure or null.
    #[cfg_attr(not(feature = "native"), allow(dead_code))]
    pub unsafe fn step(&mut self, pid: u32, ip: usize, regs: *mut Value, caps: *const Closure) -> R<bool> {
        let prog: &'p Program = self.prog;
        let proto = &prog.protos[pid as usize];
        // SAFETY (for every use below): the caller's contract.
        macro_rules! r {
            ($x:expr) => {
                unsafe { &mut *regs.add(($x & !TAKE) as usize) }
            };
        }
        macro_rules! get {
            ($x:expr) => {{
                let x = $x;
                if x & TAKE != 0 {
                    std::mem::take(r!(x))
                } else {
                    r!(x).clone()
                }
            }};
        }
        macro_rules! fail {
            ($code:expr, $($arg:tt)*) => {
                return Err(rt($code, format!($($arg)*)))
            };
        }
        macro_rules! int {
            ($x:expr) => {
                match *r!($x) {
                    Value::Int(n) => n,
                    ref v => {
                        let s = self.show(v);
                        fail!("E-RT-TYPE", "expected an Int, got {}", s)
                    }
                }
            };
        }
        macro_rules! float {
            ($x:expr) => {
                match *r!($x) {
                    Value::Float(n) => n,
                    ref v => {
                        let s = self.show(v);
                        fail!("E-RT-TYPE", "expected a Float, got {}", s)
                    }
                }
            };
        }
        macro_rules! cond {
            ($c:expr) => {
                match *r!($c) {
                    Value::Bool(b) => b,
                    ref v => {
                        let s = self.show(v);
                        fail!("E-RT-TYPE", "condition must be a Bool, got {}", s)
                    }
                }
            };
        }
        let take_n = |start: Reg, n: u32| -> Vec<Value> { (start..start + n).map(|i| std::mem::take(r!(i))).collect() };
        match proto.code[ip] {
            Op::Const { dst, k } => r!(dst).set(proto.consts[k as usize].clone()),
            Op::IntK { dst, v } => r!(dst).set_int(v as i64),
            Op::Unit { dst } => r!(dst).set(Value::Unit),
            Op::Bool { dst, v } => r!(dst).set_bool(v),
            Op::Move { dst, src } => {
                let v = get!(src);
                r!(dst).set(v);
            }
            Op::Clear { r } => r!(r).set(Value::Unit),
            Op::Global { dst, g } => {
                let v = self.global(g as usize)?;
                r!(dst).set(v);
            }
            Op::Cap { dst, i } => {
                // SAFETY: caps is the running closure (the caller's contract).
                let v = unsafe { (&(*caps).caps)[i as usize].clone() };
                r!(dst).set(v);
            }
            Op::Func { dst, proto: p } => r!(dst).set(Value::Func(Rc::new(Closure { proto: p, caps: vec![] }))),
            Op::BuiltinV { dst, b } => r!(dst).set(Value::Builtin(b)),
            Op::Closure {
                dst,
                proto: p,
                start,
                n,
            } => {
                let caps = take_n(start, n);
                r!(dst).set(Value::Func(Rc::new(Closure { proto: p, caps })));
            }
            Op::Some { dst, x } => {
                let src: *const Value = r!(x);
                // SAFETY: src points at a register, which set_some_stext only reads.
                if !r!(dst).set_some_stext(unsafe { &*src }) {
                    let v = get!(x);
                    r!(dst).set(Value::some(v));
                }
            }
            Op::AddI { dst, a, b } => r!(dst).set_int(add_int(int!(a), int!(b))?),
            Op::SubI { dst, a, b } => r!(dst).set_int(sub_int(int!(a), int!(b))?),
            Op::MulI { dst, a, b } => r!(dst).set_int(mul_int(int!(a), int!(b))?),
            Op::DivI { dst, a, b } => r!(dst).set_int(div_int(int!(a), int!(b))?),
            Op::ModI { dst, a, b } => r!(dst).set_int(mod_int(int!(a), int!(b))?),
            Op::AddIK { dst, a, k } => r!(dst).set_int(add_int(int!(a), k as i64)?),
            Op::SubIK { dst, a, k } => r!(dst).set_int(sub_int(int!(a), k as i64)?),
            Op::MulIK { dst, a, k } => r!(dst).set_int(mul_int(int!(a), k as i64)?),
            Op::DivIK { dst, a, k } => r!(dst).set_int(div_int(int!(a), k as i64)?),
            Op::ModIK { dst, a, k } => r!(dst).set_int(mod_int(int!(a), k as i64)?),
            Op::BitI { op, dst, a, b } => r!(dst).set_int(bit_op(op, int!(a), int!(b))?),
            Op::BitIK { op, dst, a, k } => r!(dst).set_int(bit_op(op, int!(a), k as i64)?),
            Op::BitNot { dst, a } => r!(dst).set_int(!int!(a)),
            Op::ArithF { op, dst, a, b } => r!(dst).set_float(arith_f(op, float!(a), float!(b))),
            Op::CmpI { op, dst, a, b } => r!(dst).set_bool(holds_i(op, int!(a), int!(b))),
            Op::CmpF { op, dst, a, b } => r!(dst).set_bool(holds_f(op, float!(a), float!(b))),
            Op::EqT { neg, dst, a, b } => {
                let v = text_eq(r!(a), r!(b)) != neg;
                r!(dst).set_bool(v);
            }
            Op::ConcatT { dst, a, b } => {
                let v = concat_text(r!(a), r!(b));
                r!(dst).set(v);
            }
            Op::Bin { op, dst, a, b } => {
                let v = self.binop(op, r!(a), r!(b))?;
                r!(dst).set(v);
            }
            Op::Neg { dst, a } => {
                let v = match *r!(a) {
                    Value::Int(n) => {
                        if n == i64::MIN {
                            fail!("E-RT-OVERFLOW", "integer overflow negating {}", n);
                        }
                        Value::Int(-n)
                    }
                    Value::Float(f) => Value::Float(-f),
                    Value::Frac(ref f) => crate::frac::neg(f.0, f.1)?,
                    ref v if v.as_pos().is_some() => pos_scale(BinOp::Mul, v.as_pos().unwrap(), -1)?,
                    ref v => {
                        let s = self.show(v);
                        fail!("E-RT-TYPE", "cannot negate {}", s)
                    }
                };
                r!(dst).set(v);
            }
            Op::Not { dst, a } => {
                let v = match *r!(a) {
                    Value::Bool(b) => !b,
                    ref v => {
                        let s = self.show(v);
                        fail!("E-RT-TYPE", "`not` needs a Bool, got {}", s)
                    }
                };
                r!(dst).set_bool(v);
            }
            Op::JmpF { c, .. } => return Ok(!cond!(c)),
            Op::JmpT { c, .. } => return Ok(cond!(c)),
            Op::JmpCmpI { op, a, b, .. } => return Ok(!holds_i(op, int!(a), int!(b))),
            Op::JmpCmpIK { op, a, k, .. } => {
                let hold = match *r!(a) {
                    Value::Int(n) => holds_i(op, n, k as i64),
                    ref v => self.holds(op, v, &Value::Int(k as i64))?,
                };
                return Ok(!hold);
            }
            Op::JmpCmpF { op, a, b, .. } => return Ok(!holds_f(op, float!(a), float!(b))),
            Op::JmpEqT { neg, a, b, .. } => return Ok(text_eq(r!(a), r!(b)) == neg),
            Op::JmpCmp { op, a, b, .. } => return Ok(!self.holds(op, r!(a), r!(b))?),
            Op::JmpNotTag { r, tag, .. } => return Ok(r!(r).tag() != Some(tag)),
            Op::CheckTag { r, tag, fail } => {
                if r!(r).tag() != Some(tag) {
                    let (m, c) = &proto.fails[fail as usize];
                    fail!(c, "{}", m);
                }
            }
            Op::TestTag { dst, r, tag } => {
                let v = r!(r).tag() == Some(tag);
                r!(dst).set_bool(v);
            }
            Op::TextPat { r, pat, .. } => {
                let x = r!(r).clone();
                if !proto.text_pats[pat as usize].bind(x.str(), |s, c| r!(s).set(Value::text(c))) {
                    return Ok(true);
                }
            }
            Op::List { dst, start, n } => {
                let items = take_n(start, n);
                r!(dst).set(Value::list(items));
            }
            Op::Data { dst, ctor, start, n } => {
                let v = match n {
                    0 => Value::Tag(ctor),
                    1 if ctor == SOME_ID => Value::some(std::mem::take(r!(start))),
                    1 => Value::rec1(ctor, std::mem::take(r!(start))),
                    2 => {
                        let a = std::mem::take(r!(start));
                        let b = std::mem::take(r!(start + 1));
                        Value::rec2(ctor, a, b)
                    }
                    _ => Value::data(ctor, take_n(start, n)),
                };
                r!(dst).set(v);
            }
            Op::Range { dst, lo, hi, incl } => {
                let (Value::Int(l), Value::Int(h)) = (&*r!(lo), &*r!(hi)) else {
                    fail!("E-RT-TYPE", "range bounds must be Int")
                };
                let (l, mut h) = (*l, *h);
                if incl {
                    h = h.saturating_add(1);
                }
                r!(dst).set(Value::range(l, h));
            }
            Op::FieldAt { dst, x, i } => {
                let v = match &*r!(x) {
                    Value::Data(d) => d.fields()[i as usize].clone(),
                    v @ (Value::Rec2(..) | Value::Rec1(..) | Value::SomeI(_) | Value::SomeS(_)) => v.field(i as usize),
                    v => {
                        let s = self.show(v);
                        fail!("E-RT-FIELD", "{} has no field {}", s, i)
                    }
                };
                r!(dst).set(v);
            }
            Op::Field { dst, x, field } => {
                let v = self.get_field(r!(x), field)?;
                r!(dst).set(v);
            }
            Op::IndexL { dst, x, i } => {
                let v = match (&*r!(x), &*r!(i)) {
                    (Value::List(l), Value::Int(i)) => match l.get(*i as usize) {
                        Some(v) if *i >= 0 => v.clone(),
                        _ => return Err(index_error(*i, l.len())),
                    },
                    (c, i) => self.index(c, i)?,
                };
                r!(dst).set(v);
            }
            Op::IndexK { dst, k, i } => {
                let v = match (&proto.consts[k as usize], &*r!(i)) {
                    (Value::List(l), Value::Int(i)) => match l.get(*i as usize) {
                        Some(v) if *i >= 0 => v.clone(),
                        _ => return Err(index_error(*i, l.len())),
                    },
                    (c, i) => self.index(c, i)?,
                };
                r!(dst).set(v);
            }
            Op::Index { dst, x, i } => {
                let v = self.index(r!(x), r!(i))?;
                r!(dst).set(v);
            }
            Op::With { dst, x, spec } => {
                let v = self.with_op(regs, &proto.withs[spec as usize], x)?;
                r!(dst).set(v);
            }
            Op::Try { dst, x, ret, .. } => {
                let xv = &*r!(x);
                match xv.tag() {
                    Some(SOME_ID) | Some(OK_ID) => {
                        let v = xv.field(0);
                        r!(dst).set(v);
                    }
                    Some(NONE_ID) | Some(ERR_ID) => {
                        let v = xv.clone();
                        r!(ret).set(v);
                        return Ok(true);
                    }
                    _ => {
                        let s = self.show(xv);
                        fail!("E-RT-TYPE", "`?` needs an Option or Result, got {}", s)
                    }
                }
            }
            Op::CallDef { dst, proto: p, start } => {
                let args = take_n(start, prog.protos[p as usize].nparams);
                let v = self.call_proto(p, None, args)?;
                r!(dst).set(v);
            }
            Op::Call { dst, f, start, n } => {
                let v = match &*r!(f) {
                    Value::Func(c) => {
                        let c = c.clone();
                        let np = prog.protos[c.proto as usize].nparams;
                        if np != n {
                            let name = prog.protos[c.proto as usize].name.clone();
                            fail!("E-RT-ARITY", "{} takes {} arguments, got {}", name, np, n);
                        }
                        let args = take_n(start, n);
                        self.call_proto(c.proto, Some(c), args)?
                    }
                    Value::Builtin(b) => {
                        let b = *b as usize;
                        let mut args = take_n(start, n);
                        self.call_builtin(b, &mut args)?
                    }
                    v => {
                        let s = self.show(v);
                        fail!("E-RT-TYPE", "{} is not a function", s)
                    }
                };
                r!(dst).set(v);
            }
            Op::CallB { dst, b, n, a } => {
                let mut args = [Value::Unit, Value::Unit, Value::Unit];
                for i in 0..n as usize {
                    args[i] = get!(a[i]);
                }
                let v = match builtins::BUILTINS[b as usize].f {
                    BFn::Pure(f) => f(self, &mut args[..n as usize]),
                    BFn::Mut(f) => {
                        let (t, rest) = args[..n as usize].split_first_mut().unwrap();
                        f(prog, t, rest)
                    }
                    BFn::MutVm(f) => {
                        let (t, rest) = args[..n as usize].split_first_mut().unwrap();
                        f(self, t, rest)
                    }
                }?;
                r!(dst).set(v);
            }
            Op::Mut { dst, spec } => {
                let s = &proto.muts[spec as usize];
                let mut args = [Value::Unit, Value::Unit, Value::Unit];
                let n = s.args.len();
                for (i, &a) in s.args.iter().enumerate() {
                    args[i] = get!(a);
                }
                let path: Vec<Value> = s.path.iter().map(|&p| r!(p).clone()).collect();
                let v = match builtins::BUILTINS[s.b as usize].f {
                    BFn::Mut(f) => navigate(prog, r!(s.root), &path).and_then(|t| f(prog, t, &mut args[..n]))?,
                    BFn::MutVm(f) => {
                        let at = (s.root & !TAKE) as usize;
                        self.mutate_vm(f, |_| unsafe { regs.add(at) }, &path, &mut args[..n])?
                    }
                    BFn::Pure(_) => unreachable!(),
                };
                r!(dst).set(v);
            }
            Op::HeapPop { p, v, h } => {
                let (pv, vv) = builtins::heap_pop(prog, r!(h))?;
                r!(p).set(pv);
                r!(v).set(vv);
            }
            Op::SetIndex { root, i, v } => {
                let val = get!(v);
                let idx = r!(i).clone();
                set_index(prog, r!(root), idx, val)?;
            }
            Op::Require { c, i } => {
                if !self.release && !matches!(*r!(c), Value::Bool(true)) {
                    let mut e = rt(
                        "E-RT-REQUIRES",
                        format!("requires clause {} of {} failed", i + 1, proto.name),
                    );
                    e.extra = self.args_string_at(proto, regs);
                    return Err(e);
                }
            }
            Op::Ensure { c, i, result } => {
                if !self.release && !matches!(*r!(c), Value::Bool(true)) {
                    let mut e = rt(
                        "E-RT-ENSURES",
                        format!("ensures clause {} of {} failed", i + 1, proto.name),
                    );
                    e.extra = self.args_string_at(proto, regs);
                    e.extra.push_str(&format!("\nresult = {}", self.show(r!(result))));
                    return Err(e);
                }
            }
            Op::Fail { fail } => {
                let (m, c) = &proto.fails[fail as usize];
                fail!(c, "{}", m);
            }
            Op::TestEq { dst, a, b } => {
                let ok = equal(r!(a), r!(b));
                if !ok {
                    self.last_test_eq = format!("left:  {}\nright: {}", self.show(r!(a)), self.show(r!(b)));
                }
                r!(dst).set_bool(ok);
            }
            Op::CheckInts { a, b } => {
                if !matches!(*r!(a), Value::Int(_)) || !matches!(*r!(b), Value::Int(_)) {
                    fail!("E-RT-TYPE", "range bounds must be Int");
                }
            }
            Op::ForRange { c, end, .. } => return Ok(int!(c) >= int!(end)),
            Op::RangeNext { c, end, .. } => {
                let n = int!(c) + 1;
                r!(c).set_int(n);
                return Ok(n < int!(end));
            }
            Op::ListStep { src, idx, x, .. } => {
                let i = int!(idx);
                let Value::List(l) = &*r!(src) else {
                    let s = self.show(r!(src));
                    fail!("E-RT-TYPE", "cannot iterate over {} as a List", s)
                };
                let Some(v) = l.get(i as usize) else { return Ok(false) };
                let v = v.clone();
                r!(x).set(v);
                r!(idx).set_int(i + 1);
                return Ok(true);
            }
            Op::CharsStep { src, idx, x, .. } => {
                let off = int!(idx) as usize;
                let s = r!(src).str();
                if off >= s.len() {
                    return Ok(false);
                }
                let b = s.as_bytes()[off];
                let (v, w) = if b < 128 {
                    (Value::ascii(b), 1)
                } else {
                    let c = s[off..].chars().next().unwrap();
                    let mut buf = [0u8; 4];
                    (Value::text(c.encode_utf8(&mut buf)), c.len_utf8())
                };
                r!(x).set(v);
                r!(idx).set_int((off + w) as i64);
                let n = int!(idx + 1);
                r!(idx + 1).set_int(n + 1);
                return Ok(true);
            }
            Op::ListNew { dst, like } => {
                let cap = if like == NO_REG {
                    0
                } else {
                    match &*r!(like) {
                        Value::List(l) => l.len() + 1,
                        v => v.text_len() + 1,
                    }
                };
                r!(dst).set(Value::list(Vec::with_capacity(cap)));
            }
            Op::Append { list, x } => {
                let v = get!(x);
                if let Value::List(l) = r!(list) {
                    Rc::make_mut(l).push(v);
                }
            }
            Op::ListPairStep { src, idx, a, .. } => {
                let i = int!(idx);
                let Value::List(l) = &*r!(src) else {
                    let s = self.show(r!(src));
                    fail!("E-RT-TYPE", "cannot iterate over {} as a List", s)
                };
                let Some(v) = l.get(i as usize) else { return Ok(false) };
                let (p, q) = match v {
                    Value::Data(d) => (d.fields()[0].clone(), d.fields()[1].clone()),
                    &Value::Rec2(c, x, y) => (Value::rec2_field(c, x, 0), Value::rec2_field(c, y, 1)),
                    v => {
                        let s = self.show(v);
                        fail!("E-RT-FOR-PATTERN", "element {} does not match the `for` pattern", s)
                    }
                };
                r!(a).set(p);
                r!(a + 1).set(q);
                r!(idx).set_int(i + 1);
                return Ok(true);
            }
            Op::IterStep { src, idx, a, b, .. } => {
                let i = int!(idx) as usize;
                let two = b != NO_REG;
                if i == 0 {
                    let compact = match &*r!(src) {
                        Value::Set(s) if s.has_holes() => Some(Value::Set(Rc::new(s.compacted()))),
                        Value::Map(m) if m.has_holes() => Some(Value::Map(Rc::new(m.compacted()))),
                        _ => None,
                    };
                    if let Some(c) = compact {
                        r!(src).set(c);
                    }
                }
                let next: Option<(Value, Value)> = match &*r!(src) {
                    Value::List(l) => l.get(i).map(|x| (Value::Int(i as i64), x.clone())),
                    Value::Set(s) => (i < s.slots()).then(|| (Value::Int(i as i64), s.item_at(i).clone())),
                    Value::Map(m) => {
                        if i >= m.slots() {
                            None
                        } else if two {
                            Some((m.key_at(i).clone(), m.val_at(i).clone()))
                        } else {
                            Some((Value::Unit, m.key_at(i).clone()))
                        }
                    }
                    Value::Range(rg) => {
                        let x = rg.0 + i as i64;
                        if x < rg.1 {
                            Some((Value::Int(i as i64), Value::Int(x)))
                        } else {
                            None
                        }
                    }
                    Value::Grid(g) => (i < g.cells.len()).then(|| {
                        let p = Value::pos((i / g.cols) as i64, (i % g.cols) as i64);
                        if two { (p, g.cells[i].clone()) } else { (Value::Unit, p) }
                    }),
                    v => {
                        let s = self.show(v);
                        fail!(
                            "E-RT-TYPE",
                            "cannot iterate over {} (lists, sets, maps, ranges and grids are iterable)",
                            s
                        )
                    }
                };
                let Some((k, x)) = next else { return Ok(false) };
                if two {
                    r!(a).set(k);
                    r!(b).set(x);
                } else {
                    r!(a).set(x);
                }
                r!(idx).set_int(i as i64 + 1);
                return Ok(true);
            }
            Op::Grid { f, dst, a, b, c, d } => {
                // SAFETY: the operands are registers at regs.
                let v = unsafe { grid_op(prog, f, regs, a, b, c, d) }?;
                r!(dst).set(v);
            }
            op @ (Op::Jmp { .. } | Op::JmpRelease { .. } | Op::SwitchTag { .. } | Op::Ret { .. }) => {
                unreachable!("native code runs {op:?} itself")
            }
        }
        Ok(false)
    }

    #[cfg_attr(not(feature = "native"), allow(dead_code))]
    fn args_string_at(&self, p: &Proto, regs: *const Value) -> String {
        let parts: Vec<String> = p
            .params
            .iter()
            .enumerate()
            // SAFETY: the parameters are registers at regs (Vm::step's contract).
            .map(|(i, n)| format!("{n} = {}", self.show(unsafe { &*regs.add(i) })))
            .collect();
        format!("arguments: {}", parts.join(", "))
    }

    fn holds(&self, op: BinOp, a: &Value, b: &Value) -> R<bool> {
        Ok(match op {
            BinOp::Eq => equal(a, b),
            BinOp::Ne => !equal(a, b),
            _ => {
                let c = compare(a, b).map_err(|m| rt("E-RT-TYPE", m))?;
                match op {
                    BinOp::Lt => c.is_lt(),
                    BinOp::Le => c.is_le(),
                    BinOp::Gt => c.is_gt(),
                    _ => c.is_ge(),
                }
            }
        })
    }

    fn binop(&self, op: BinOp, a: &Value, b: &Value) -> R<Value> {
        if op.is_cmp() {
            return Ok(Value::Bool(self.holds(op, a, b)?));
        }
        if op == BinOp::Concat {
            return self.concat(a, b);
        }
        if op.is_bit()
            && let (Value::Int(x), Value::Int(y)) = (a, b)
        {
            return Ok(Value::Int(bit_op(op, *x, *y)?));
        }
        arith(self.prog, op, a, b)
    }

    fn concat(&self, a: &Value, b: &Value) -> R<Value> {
        if a.is_text() && b.is_text() {
            return Ok(concat_text(a, b));
        }
        if let (Value::List(x), Value::List(y)) = (a, b) {
            let mut items = Vec::with_capacity(x.len() + y.len());
            items.extend(x.iter().cloned());
            items.extend(y.iter().cloned());
            return Ok(Value::list(items));
        }
        let hint = if a.is_text() || b.is_text() {
            " (convert with str(x))"
        } else {
            ""
        };
        Err(rt(
            "E-RT-TYPE",
            format!(
                "++ joins two Texts or two Lists, got {} and {}{hint}",
                self.show(a),
                self.show(b)
            ),
        ))
    }

    /// `x with { ... }`, out of line: the dispatch loop keeps more of its state in registers.
    #[inline(never)]
    fn with_op(&self, regs: *mut Value, w: &WithSpec, x: Reg) -> R<Value> {
        // SAFETY: regs points at the frame's registers, and x and the WithSpec's are below nregs.
        let r = |i: Reg| unsafe { &mut *regs.add((i & !TAKE) as usize) };
        let prog = self.prog;
        let x = &*r(x);
        let ctor = match x.tag() {
            Some(c)
                if matches!(x, Value::Data(_) | Value::Rec2(..) | Value::Rec1(..))
                    && prog.ctors[c as usize].is_record =>
            {
                c
            }
            _ => return Err(rt("E-RT-TYPE", format!("`with` needs a record, got {}", self.show(x)))),
        };
        let mut fields = x.with_fields(|fs| fs.to_vec());
        for (k, name) in w.fields.iter().enumerate() {
            let Some(fi) = prog.field_index(ctor, name) else {
                let cn = &prog.ctors[ctor as usize].name;
                return Err(rt("E-RT-FIELD", format!("{cn} has no field {name}")));
            };
            fields[fi] = std::mem::take(r(w.start + k as u32));
        }
        Ok(Value::data(ctor, fields))
    }

    fn get_field(&self, x: &Value, field: u32) -> R<Value> {
        let name = &self.prog.field_names[field as usize];
        match x {
            Value::Data(d) => {
                let i = self.prog.field_pos[field as usize][d.ctor as usize];
                if i >= 0 {
                    return Ok(d.fields()[i as usize].clone());
                }
                Err(rt(
                    "E-RT-FIELD",
                    format!("{} has no field {name}", self.prog.ctors[d.ctor as usize].name),
                ))
            }
            Value::Rec2(..) | Value::Rec1(..) => {
                let c = x.tag().unwrap();
                let i = self.prog.field_pos[field as usize][c as usize];
                if i >= 0 {
                    return Ok(x.field(i as usize));
                }
                Err(rt(
                    "E-RT-FIELD",
                    format!("{} has no field {name}", self.prog.ctors[c as usize].name),
                ))
            }
            Value::SomeI(_) | Value::SomeS(_) => {
                if self.prog.field_pos[field as usize][SOME_ID as usize] == 0 {
                    return Ok(x.field(0));
                }
                Err(rt("E-RT-FIELD", format!("Some has no field {name}")))
            }
            Value::Tag(t) => Err(rt(
                "E-RT-FIELD",
                format!("{} has no field {name}", self.prog.ctors[*t as usize].name),
            )),
            v => Err(rt("E-RT-FIELD", format!("{} has no field {name}", self.show(v)))),
        }
    }

    /// `Op::IndexK`: element i of constant c (a List), out of the dispatch loop.
    #[inline(never)]
    fn index_k(&self, c: &Value, i: &Value) -> R<Value> {
        match (c, i) {
            (Value::List(l), Value::Int(i)) => match l.get(*i as usize) {
                Some(v) if *i >= 0 => Ok(v.clone()),
                _ => Err(index_error(*i, l.len())),
            },
            (c, i) => self.index(c, i),
        }
    }

    fn index(&self, c: &Value, idx: &Value) -> R<Value> {
        match c {
            Value::Grid(g) => Ok(g.cells[grid_index(self.prog, g, idx)?].clone()),
            Value::List(l) => {
                let i = list_index(self.prog, l.len(), idx)?;
                Ok(l[i].clone())
            }
            Value::Map(m) => match m.get(idx) {
                Some(v) => Ok(v.clone()),
                None => match &m.dflt {
                    Some(d) => Ok(d.clone()),
                    None => Err(rt(
                        "E-RT-KEY",
                        format!(
                            "key {} is not in the map (use get or get_or, or empty_map(default))",
                            self.show(idx)
                        ),
                    )),
                },
            },
            Value::SText(_) | Value::Text(_) => Err(rt(
                "E-RT-TYPE",
                "text cannot be indexed; use chars(t)[i] or slice(t, a, b)".into(),
            )),
            v => Err(rt("E-RT-TYPE", format!("cannot index into {}", self.show(v)))),
        }
    }
}

pub fn list_index(p: &Program, n: usize, idx: &Value) -> R<usize> {
    let Value::Int(i) = idx else {
        return Err(rt("E-RT-TYPE", format!("list index must be Int, got {}", show(p, idx))));
    };
    if *i < 0 || *i as usize >= n {
        return Err(index_error(*i, n));
    }
    Ok(*i as usize)
}

/// a + b, or a - b when sub, for two Pos values.
#[inline(never)]
pub fn pos_arith(sub: bool, a: &Value, b: &Value) -> R<Value> {
    if let (Value::Rec2(POS_ID, ar, ac), Value::Rec2(POS_ID, br, bc)) = (a, b) {
        // Each field fits an i32, so the i64 sums cannot overflow.
        let (ar, ac, br, bc) = (*ar as i64, *ac as i64, *br as i64, *bc as i64);
        return Ok(if sub {
            Value::pos(ar - br, ac - bc)
        } else {
            Value::pos(ar + br, ac + bc)
        });
    }
    let ((ar, ac), (br, bc)) = (a.as_pos().unwrap(), b.as_pos().unwrap());
    Ok(if sub {
        Value::pos(sub_int(ar, br)?, sub_int(ac, bc)?)
    } else {
        Value::pos(add_int(ar, br)?, add_int(ac, bc)?)
    })
}

/// p * k, p / k or p % k: the Int operation on each field.
pub fn pos_scale(op: BinOp, (r, c): (i64, i64), k: i64) -> R<Value> {
    let f = match op {
        BinOp::Mul => mul_int,
        BinOp::Div => div_int,
        _ => mod_int,
    };
    Ok(Value::pos(f(r, k)?, f(c, k)?))
}

/// The index in g's cells of the Pos idx, which must be inside the grid.
pub fn grid_index(p: &Program, g: &GridObj, idx: &Value) -> R<usize> {
    let Some((r, c)) = idx.as_pos() else {
        return Err(rt(
            "E-RT-TYPE",
            format!("grid index expects a Pos, got {}", show(p, idx)),
        ));
    };
    g.at(r, c).ok_or_else(|| grid_outside(g, r, c))
}

/// Runs an `Op::Grid` (see GridFn) on the frame's registers. Out of line, so the dispatch loop's code
/// stays as it was for programs without grids.
///
/// # Safety
/// regs must point at the frame's registers, and a, b, c (unless NO_REG) and d (unless NO_REG) must be
/// registers of it.
#[inline(never)]
unsafe fn grid_op(p: &Program, f: GridFn, regs: *mut Value, a: Reg, b: Reg, c: Reg, d: Reg) -> R<Value> {
    // SAFETY: the caller's contract.
    let reg = |x: Reg| unsafe { &*regs.add((x & !TAKE) as usize) };
    if matches!(f, GridFn::Add | GridFn::Sub) {
        return pos_arith(f == GridFn::Sub, reg(a), reg(b));
    }
    if matches!(f, GridFn::Near | GridFn::Near8) {
        let all8 = f == GridFn::Near8;
        let Value::Int(i) = *reg(c) else {
            unreachable!("a neighbour step's offset is an Int")
        };
        let (next, v) = match near_from(p, reg(a), reg(b), i as usize, all8)? {
            Some((j, q)) => (j, q),
            None => (if all8 { 9 } else { 5 }, Value::Unit),
        };
        // SAFETY: the caller's contract (c is a register of the frame).
        unsafe { (*regs.add((c & !TAKE) as usize)).set_int(next as i64) };
        return Ok(v);
    }
    let Value::Grid(g) = reg(a) else {
        unreachable!("a Grid instruction on a value that is not a Grid")
    };
    let what = match f {
        GridFn::At => "grid index",
        GridFn::GetOr => "get_or",
        _ => "contains",
    };
    let (row, col) = match (reg(b), c) {
        (Value::Int(r), c) if c != NO_REG => match reg(c) {
            Value::Int(c) => (*r, *c),
            v => return Err(rt("E-RT-TYPE", format!("expected an Int, got {}", show(p, v)))),
        },
        (v, c) if c != NO_REG => return Err(rt("E-RT-TYPE", format!("expected an Int, got {}", show(p, v)))),
        (v, _) => match v.as_pos() {
            Some(rc) => rc,
            None => return Err(rt("E-RT-TYPE", format!("{what} expects a Pos, got {}", show(p, v)))),
        },
    };
    let at = g.at(row, col);
    Ok(match f {
        GridFn::Has => Value::Bool(at.is_some()),
        GridFn::GetOr => match at {
            Some(k) => g.cells[k].clone(),
            None => reg(d).clone(),
        },
        _ => match at {
            Some(k) => g.cells[k].clone(),
            None => return Err(grid_outside(g, row, col)),
        },
    })
}

#[cold]
pub fn grid_outside(g: &GridObj, r: i64, c: i64) -> Box<RtErr> {
    rt(
        "E-RT-INDEX",
        format!(
            "Pos({r}, {c}) is outside the grid of {} rows and {} columns (use get_or(g, p, default) or contains(g, p))",
            g.rows, g.cols
        ),
    )
}

pub fn arith(p: &Program, op: BinOp, a: &Value, b: &Value) -> R<Value> {
    match (a, b) {
        (Value::Int(x), Value::Int(y)) => Ok(Value::Int(match op {
            BinOp::Add => add_int(*x, *y)?,
            BinOp::Sub => sub_int(*x, *y)?,
            BinOp::Mul => mul_int(*x, *y)?,
            BinOp::Div => div_int(*x, *y)?,
            _ => mod_int(*x, *y)?,
        })),
        (Value::Float(x), Value::Float(y)) => Ok(Value::Float(arith_f(op, *x, *y))),
        _ if matches!(op, BinOp::Add | BinOp::Sub) && a.as_pos().is_some() && b.as_pos().is_some() => {
            pos_arith(op == BinOp::Sub, a, b)
        }
        _ if crate::frac::mixed(a, b) => crate::frac::arith(op, a, b),
        (Value::Int(k), p) if op == BinOp::Mul && p.as_pos().is_some() => pos_scale(op, p.as_pos().unwrap(), *k),
        (p, Value::Int(k)) if matches!(op, BinOp::Mul | BinOp::Div | BinOp::Mod) && p.as_pos().is_some() => {
            pos_scale(op, p.as_pos().unwrap(), *k)
        }
        _ => {
            let hint = if a.is_text() || b.is_text() {
                " (join text with ++)"
            } else if matches!(
                (a, b),
                (Value::Int(_), Value::Float(_)) | (Value::Float(_), Value::Int(_))
            ) {
                " (no implicit conversion: use to_float or floor)"
            } else {
                ""
            };
            Err(rt(
                "E-RT-TYPE",
                format!(
                    "cannot apply {} to {} and {}{hint}",
                    op.as_str(),
                    show(p, a),
                    show(p, b)
                ),
            ))
        }
    }
}

pub fn concat_text(a: &Value, b: &Value) -> Value {
    let (x, y) = (a.str(), b.str());
    if y.is_empty() {
        return a.clone();
    }
    if x.is_empty() {
        return b.clone();
    }
    let mut s = String::with_capacity(x.len() + y.len());
    s.push_str(x);
    s.push_str(y);
    Value::string_n(s, a.text_len() + b.text_len())
}

/// The element at idx inside c, made unique (copied if shared) so it can be changed in place. A missing
/// key of a map with a default is inserted first.
fn unique_child<'v>(p: &Program, c: &'v mut Value, idx: &Value) -> R<&'v mut Value> {
    match c {
        Value::List(l) => {
            let i = list_index(p, l.len(), idx)?;
            Ok(&mut Rc::make_mut(l)[i])
        }
        Value::Map(m) => {
            let m = Rc::make_mut(m);
            let i = match m.pos(idx) {
                Some(i) => i,
                None => {
                    let Some(d) = m.dflt.clone() else {
                        return Err(rt("E-RT-KEY", format!("key {} is not in the map", show(p, idx))));
                    };
                    m.entry(idx, || d)
                }
            };
            Ok(m.val_at_mut(i))
        }
        Value::Grid(g) => {
            let i = grid_index(p, g, idx)?;
            Ok(&mut Rc::make_mut(g).cells[i])
        }
        v => Err(rt("E-RT-TYPE", format!("cannot index into {}", show(p, v)))),
    }
}

fn navigate<'v>(p: &Program, mut root: &'v mut Value, path: &[Value]) -> R<&'v mut Value> {
    for idx in path {
        root = unique_child(p, root, idx)?;
    }
    Ok(root)
}

/// `slot[idx] = v` on a var holding a List or Map, copying it first if it is shared.
pub fn set_index(p: &Program, slot: &mut Value, idx: Value, v: Value) -> R<Value> {
    match slot {
        Value::List(l) => {
            let i = list_index(p, l.len(), &idx)?;
            Rc::make_mut(l)[i] = v;
        }
        Value::Map(m) => Rc::make_mut(m).set(idx, v),
        Value::Grid(g) => {
            let i = grid_index(p, g, &idx)?;
            Rc::make_mut(g).cells[i] = v;
        }
        s => return Err(rt("E-RT-TYPE", format!("cannot assign into {} by index", show(p, s)))),
    }
    Ok(Value::Unit)
}

/// For `GridFn::Near`: from offset i of `neighbors` (or `neighbors8` with all8) on, the first position
/// around p inside g, and the offset after it; None when none is left. Errors are the builtin's.
fn near_from(prog: &Program, g: &Value, p: &Value, i: usize, all8: bool) -> R<Option<(usize, Value)>> {
    let (f, offs): (&str, &[(i64, i64)]) = if all8 {
        ("neighbors8", &crate::builtins::AROUND8)
    } else {
        ("neighbors", &crate::builtins::SIDES)
    };
    let err = |want: &str, v: &Value| rt("E-RT-TYPE", format!("{f} expects {want}, got {}", show(prog, v)));
    let Value::Grid(g) = g else {
        return Err(err("a Grid", g));
    };
    let Some((r, c)) = p.as_pos() else {
        return Err(err("a Pos", p));
    };
    for (k, (dr, dc)) in offs.iter().enumerate().skip(i) {
        if g.at(r + dr, c + dc).is_some() {
            return Ok(Some((k + 1, Value::pos(r + dr, c + dc))));
        }
    }
    Ok(None)
}
