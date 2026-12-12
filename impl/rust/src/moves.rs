//! Moves a local at its last read (DESIGN.md, "Moving a local at its last read").
//!
//! Codegen sets `TAKE` only on temporaries, so a local passed to a call is cloned into it: a List or Map
//! held that way reaches the callee shared, and the callee's copy-on-write (or a builtin taking the Vec
//! of a unique List) copies it. Codegen records where it read a local holding a collection (a `Move`
//! into another register, as for `var b = a` or a call's argument, a `CallB` operand, or a mutating
//! builtin's argument after the first), and once a proto's code is final this pass sets `TAKE` on each
//! of those reads after which the register is dead on every path: no later read before a write, in this
//! iteration of a loop or the next. A read that only feeds a return is left alone. Captures are copied
//! into a closure's registers when it is built, so a closure built later is a later read and one built
//! earlier holds its own reference. `requires` and `ensures` failures show the parameters, so those
//! instructions read every parameter register.

use crate::bytecode::{NO_REG, Op, Proto, Reg, TAKE, dst_of, target_mut};

/// A read codegen made of a local's register that may move it: operand `slot` of the instruction at pc
/// (0 for `Move`'s src, i for `CallB`'s a[i] and for a `Mut`'s args[i]).
pub struct Cand {
    pub pc: u32,
    pub slot: u8,
    pub reg: Reg,
}

/// Sets TAKE on each candidate read after which its register is dead.
pub fn apply(p: &mut Proto, cands: &[Cand]) {
    if cands.is_empty() || p.code.is_empty() {
        return;
    }
    let n = p.code.len();
    let w = (p.nregs as usize).div_ceil(64).max(1);
    // live_in[i]: registers whose value instruction i or a later one may read.
    let mut live_in = vec![0u64; n * w];
    let mut out = vec![0u64; w];
    let mut changed = true;
    while changed {
        changed = false;
        for i in (0..n).rev() {
            live_out(p, i, &live_in, w, &mut out);
            kill_defs(p, i, &mut out);
            uses(p, i, |r| set(&mut out, r));
            let row = &mut live_in[i * w..(i + 1) * w];
            if row != out.as_slice() {
                row.copy_from_slice(&out);
                changed = true;
            }
        }
    }
    for c in cands {
        let i = c.pc as usize;
        if i >= n || c.reg & TAKE != 0 || c.reg >= p.nregs {
            continue;
        }
        live_out(p, i, &live_in, w, &mut out);
        kill_defs(p, i, &mut out);
        if out[c.reg as usize / 64] >> (c.reg % 64) & 1 != 0 {
            continue;
        }
        // The frame drops the register at the return anyway, so moving it there saves no copy.
        if returns_next(p, i) {
            continue;
        }
        match &mut p.code[i] {
            Op::Move { src, .. } if c.slot == 0 && *src == c.reg => *src |= TAKE,
            Op::CallB { n, a, .. } if (c.slot as usize) < *n as usize && a[c.slot as usize] == c.reg => {
                // A register read twice by one call is moved by neither read.
                if a[..*n as usize].iter().filter(|&&x| x & !TAKE == c.reg).count() == 1 {
                    a[c.slot as usize] |= TAKE;
                }
            }
            Op::Mut { spec, .. } => {
                let s = &mut p.muts[*spec as usize];
                let reads = std::iter::once(&s.root).chain(&s.path).chain(&s.args);
                if s.args.get(c.slot as usize) == Some(&c.reg) && reads.filter(|&&x| x & !TAKE == c.reg).count() == 1 {
                    s.args[c.slot as usize] |= TAKE;
                }
            }
            _ => {}
        }
    }
}

/// Whether every instruction after pc up to a `Ret` only builds or moves values (a returned local, or
/// `Some(State(a, b))`): no call or mutation that could find a value shared.
fn returns_next(p: &Proto, pc: usize) -> bool {
    let mut j = pc + 1;
    for _ in 0..32 {
        match p.code.get(j) {
            Some(Op::Ret { .. }) => return true,
            Some(Op::Jmp { t }) => j = *t as usize,
            Some(
                Op::Move { .. }
                | Op::Data { .. }
                | Op::List { .. }
                | Op::Some { .. }
                | Op::Clear { .. }
                | Op::Unit { .. }
                | Op::IntK { .. }
                | Op::Const { .. }
                | Op::Bool { .. },
            ) => j += 1,
            _ => return false,
        }
    }
    false
}

fn set(bits: &mut [u64], r: Reg) {
    if r != NO_REG {
        let r = (r & !TAKE) as usize;
        if r / 64 < bits.len() {
            bits[r / 64] |= 1 << (r % 64);
        }
    }
}

/// The union of live_in over instruction i's successors. A loop step writes the loop's variables only
/// when it jumps back to the top, so their values before the step are dead on that edge.
fn live_out(p: &Proto, i: usize, live_in: &[u64], w: usize, out: &mut [u64]) {
    out.fill(0);
    let (top, vars) = match p.code[i] {
        Op::ListStep { top, x, .. } | Op::CharsStep { top, x, .. } => (top, [x, NO_REG]),
        Op::ListPairStep { top, a, .. } => (top, [a, a + 1]),
        Op::IterStep { top, a, b, .. } => (top, [a, b]),
        _ => (u32::MAX, [NO_REG; 2]),
    };
    let mut edge = vec![0u64; w];
    succs(p, i, |s| {
        if s < p.code.len() {
            edge.copy_from_slice(&live_in[s * w..(s + 1) * w]);
            if s == top as usize && !(s == i + 1 || s == exit_of(&p.code[i])) {
                for r in vars {
                    clear(&mut edge, r);
                }
            }
            for (o, x) in out.iter_mut().zip(&edge) {
                *o |= x;
            }
        }
    });
}

fn exit_of(op: &Op) -> usize {
    match *op {
        Op::ListStep { exit, .. }
        | Op::CharsStep { exit, .. }
        | Op::ListPairStep { exit, .. }
        | Op::IterStep { exit, .. } => exit as usize,
        _ => usize::MAX,
    }
}

fn clear(bits: &mut [u64], r: Reg) {
    if r != NO_REG {
        let r = (r & !TAKE) as usize;
        if r / 64 < bits.len() {
            bits[r / 64] &= !(1 << (r % 64));
        }
    }
}

/// Clears the registers instruction i always writes (on every path that stays in this frame).
fn kill_defs(p: &Proto, i: usize, bits: &mut [u64]) {
    let r = match p.code[i] {
        Op::Clear { r } => Some(r),
        Op::HeapPop { p: a, v, .. } => {
            clear(bits, v);
            Some(a)
        }
        ref op => dst_of(op),
    };
    if let Some(r) = r {
        clear(bits, r);
    }
}

fn succs(p: &Proto, i: usize, mut f: impl FnMut(usize)) {
    let op = p.code[i];
    match op {
        Op::Jmp { t } => f(t as usize),
        Op::Ret { .. } | Op::Fail { .. } => {}
        Op::SwitchTag { table, .. } => {
            let sw = &p.switches[table as usize];
            for &pc in &sw.pcs {
                if pc != u32::MAX {
                    f(pc as usize);
                }
            }
            f(sw.def as usize);
        }
        Op::RangeNext { top, exit, .. }
        | Op::IterStep { top, exit, .. }
        | Op::ListStep { top, exit, .. }
        | Op::CharsStep { top, exit, .. }
        | Op::ListPairStep { top, exit, .. } => {
            f(top as usize);
            f(exit as usize);
            f(i + 1);
        }
        mut op => {
            if let Some(t) = target_mut(&mut op) {
                f(*t as usize);
            }
            f(i + 1);
        }
    }
}

/// Every register instruction i may read. Over-approximating only keeps more values alive.
fn uses(p: &Proto, i: usize, mut f: impl FnMut(Reg)) {
    let range = |f: &mut dyn FnMut(Reg), s: Reg, n: u32| (s..s + n).for_each(f);
    match p.code[i] {
        Op::Const { .. }
        | Op::IntK { .. }
        | Op::Unit { .. }
        | Op::Bool { .. }
        | Op::Global { .. }
        | Op::Cap { .. }
        | Op::Func { .. }
        | Op::BuiltinV { .. }
        | Op::Clear { .. }
        | Op::Jmp { .. }
        | Op::JmpRelease { .. }
        | Op::Fail { .. } => {}
        Op::Move { src: a, .. }
        | Op::ListNew { like: a, .. }
        | Op::Some { x: a, .. }
        | Op::Neg { a, .. }
        | Op::Not { a, .. }
        | Op::AddIK { a, .. }
        | Op::SubIK { a, .. }
        | Op::MulIK { a, .. }
        | Op::DivIK { a, .. }
        | Op::ModIK { a, .. }
        | Op::BitIK { a, .. }
        | Op::BitNot { a, .. }
        | Op::JmpF { c: a, .. }
        | Op::JmpT { c: a, .. }
        | Op::JmpCmpIK { a, .. }
        | Op::JmpNotTag { r: a, .. }
        | Op::CheckTag { r: a, .. }
        | Op::SwitchTag { r: a, .. }
        | Op::TestTag { r: a, .. }
        | Op::TextPat { r: a, .. }
        | Op::Field { x: a, .. }
        | Op::FieldAt { x: a, .. }
        | Op::IndexK { i: a, .. }
        | Op::Try { x: a, .. }
        | Op::HeapPop { h: a, .. }
        | Op::Ret { r: a, .. } => f(a),
        Op::Append { list: a, x: b }
        | Op::Bin { a, b, .. }
        | Op::AddI { a, b, .. }
        | Op::SubI { a, b, .. }
        | Op::MulI { a, b, .. }
        | Op::DivI { a, b, .. }
        | Op::ModI { a, b, .. }
        | Op::ArithF { a, b, .. }
        | Op::CmpI { a, b, .. }
        | Op::CmpF { a, b, .. }
        | Op::EqT { a, b, .. }
        | Op::ConcatT { a, b, .. }
        | Op::BitI { a, b, .. }
        | Op::JmpCmp { a, b, .. }
        | Op::JmpCmpI { a, b, .. }
        | Op::JmpCmpF { a, b, .. }
        | Op::JmpEqT { a, b, .. }
        | Op::Range { lo: a, hi: b, .. }
        | Op::Index { x: a, i: b, .. }
        | Op::IndexL { x: a, i: b, .. }
        | Op::TestEq { a, b, .. }
        | Op::CheckInts { a, b }
        | Op::ForRange { c: a, end: b, .. }
        | Op::RangeNext { c: a, end: b, .. }
        | Op::ListStep { src: a, idx: b, .. }
        | Op::ListPairStep { src: a, idx: b, .. }
        | Op::IterStep { src: a, idx: b, .. } => {
            f(a);
            f(b);
        }
        Op::CharsStep { src, idx, .. } => {
            f(src);
            f(idx);
            f(idx + 1);
        }
        Op::Closure { start, n, .. } | Op::List { start, n, .. } | Op::Data { start, n, .. } => range(&mut f, start, n),
        Op::Grid { a, b, c, d, .. } => [a, b, c, d].into_iter().for_each(&mut f),
        Op::With { x, spec, .. } => {
            f(x);
            let ws = &p.withs[spec as usize];
            range(&mut f, ws.start, ws.fields.len() as u32);
        }
        // A call's frame starts at its first argument, above every live register: all of them.
        Op::Call { f: g, start, .. } => {
            f(g);
            range(&mut f, start, p.nregs.saturating_sub(start));
        }
        Op::CallDef { start, .. } => range(&mut f, start, p.nregs.saturating_sub(start)),
        Op::CallB { n, a, .. } => a[..n as usize].iter().copied().for_each(&mut f),
        Op::Mut { spec, .. } => {
            let s = &p.muts[spec as usize];
            f(s.root);
            s.path.iter().chain(&s.args).copied().for_each(&mut f);
        }
        Op::SetIndex { root, i, v } => {
            f(root);
            f(i);
            f(v);
        }
        // A failure shows the arguments.
        Op::Require { c, .. } => {
            f(c);
            range(&mut f, 0, p.nparams);
        }
        Op::Ensure { c, result, .. } => {
            f(c);
            f(result);
            range(&mut f, 0, p.nparams);
        }
    }
}
