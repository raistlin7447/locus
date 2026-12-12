//! The compiled program: register-based bytecode, one `Proto` per def, constant, test and lambda.
//!
//! Each frame has `nregs` registers; locals and temporaries are registers, so an instruction names its
//! operands and destination directly (`AddI dst a b`) instead of moving them through a stack. Operands
//! are register numbers; one with the `TAKE` bit set is a temporary that dies with this use, so the
//! instruction moves the value out instead of cloning it (which would leave an extra reference behind
//! and make a later mutation copy the collection). The checker's types choose typed instructions
//! (`AddI`, `JmpCmpIK`, `IndexL`) that skip kind dispatch.
//!
//! This is also the IR a native tier will translate: registers map to Cranelift variables, typed
//! instructions to machine operations, and everything else to calls into the same runtime functions the
//! VM uses (see DESIGN.md, "Rust implementation").

use std::collections::{HashMap, HashSet};

use crate::ast::BinOp;
use crate::compiler::CtorInfo;
use crate::value::Value;

pub type Reg = u32;

/// Marks an operand register whose value is moved out rather than cloned.
pub const TAKE: Reg = 1 << 31;

#[derive(Clone, Copy, Debug)]
pub enum Op {
    Const {
        dst: Reg,
        k: u32,
    },
    IntK {
        dst: Reg,
        v: i32,
    },
    Unit {
        dst: Reg,
    },
    Bool {
        dst: Reg,
        v: bool,
    },
    Move {
        dst: Reg,
        src: Reg,
    },
    /// Drops a register's value (a loop's source, a match's scrutinee) so it holds no reference.
    Clear {
        r: Reg,
    },
    Global {
        dst: Reg,
        g: u32,
    },
    Cap {
        dst: Reg,
        i: u32,
    },
    Func {
        dst: Reg,
        proto: u32,
    },
    BuiltinV {
        dst: Reg,
        b: u32,
    },
    /// An empty List with room for one more element than the List or Text in `like` has (NO_REG: none),
    /// which fits a `scan` (its initial state, then one per element).
    ListNew {
        dst: Reg,
        like: Reg,
    },
    /// Appends x to the List in list, which only this frame holds.
    Append {
        list: Reg,
        x: Reg,
    },
    /// `Some(x)`.
    Some {
        dst: Reg,
        x: Reg,
    },
    /// A closure capturing the values in registers start..start+n.
    Closure {
        dst: Reg,
        proto: u32,
        start: Reg,
        n: u32,
    },

    /// `+ - * / % ++ == != < <= > >=` on operands of any kind.
    Bin {
        op: BinOp,
        dst: Reg,
        a: Reg,
        b: Reg,
    },
    Neg {
        dst: Reg,
        a: Reg,
    },
    Not {
        dst: Reg,
        a: Reg,
    },
    AddI {
        dst: Reg,
        a: Reg,
        b: Reg,
    },
    SubI {
        dst: Reg,
        a: Reg,
        b: Reg,
    },
    MulI {
        dst: Reg,
        a: Reg,
        b: Reg,
    },
    DivI {
        dst: Reg,
        a: Reg,
        b: Reg,
    },
    ModI {
        dst: Reg,
        a: Reg,
        b: Reg,
    },
    AddIK {
        dst: Reg,
        a: Reg,
        k: i32,
    },
    SubIK {
        dst: Reg,
        a: Reg,
        k: i32,
    },
    MulIK {
        dst: Reg,
        a: Reg,
        k: i32,
    },
    DivIK {
        dst: Reg,
        a: Reg,
        k: i32,
    },
    ModIK {
        dst: Reg,
        a: Reg,
        k: i32,
    },
    ArithF {
        op: BinOp,
        dst: Reg,
        a: Reg,
        b: Reg,
    },
    CmpI {
        op: BinOp,
        dst: Reg,
        a: Reg,
        b: Reg,
    },
    CmpF {
        op: BinOp,
        dst: Reg,
        a: Reg,
        b: Reg,
    },
    EqT {
        neg: bool,
        dst: Reg,
        a: Reg,
        b: Reg,
    },
    ConcatT {
        dst: Reg,
        a: Reg,
        b: Reg,
    },
    /// `& | ^ << >>` (op) on two Ints the checker proved.
    BitI {
        op: BinOp,
        dst: Reg,
        a: Reg,
        b: Reg,
    },
    /// `a op k` for a bit operator and an immediate k.
    BitIK {
        op: BinOp,
        dst: Reg,
        a: Reg,
        k: i32,
    },
    /// `~a` on an Int.
    BitNot {
        dst: Reg,
        a: Reg,
    },

    Jmp {
        t: u32,
    },
    JmpF {
        c: Reg,
        t: u32,
    },
    JmpT {
        c: Reg,
        t: u32,
    },
    /// Jumps unless `a op b` holds (any kinds).
    JmpCmp {
        op: BinOp,
        a: Reg,
        b: Reg,
        t: u32,
    },
    JmpCmpI {
        op: BinOp,
        a: Reg,
        b: Reg,
        t: u32,
    },
    JmpCmpIK {
        op: BinOp,
        a: Reg,
        k: i32,
        t: u32,
    },
    JmpCmpF {
        op: BinOp,
        a: Reg,
        b: Reg,
        t: u32,
    },
    JmpEqT {
        neg: bool,
        a: Reg,
        b: Reg,
        t: u32,
    },
    JmpNotTag {
        r: Reg,
        tag: u32,
        t: u32,
    },
    /// Aborts with proto.fails[fail] unless r has the tag.
    CheckTag {
        r: Reg,
        tag: u32,
        fail: u32,
    },
    SwitchTag {
        r: Reg,
        table: u32,
    },
    TestTag {
        dst: Reg,
        r: Reg,
        tag: u32,
    },
    /// Matches proto.text_pats[pat] against the text in r, binding its names; jumps to t if it fails.
    TextPat {
        r: Reg,
        pat: u32,
        t: u32,
    },
    JmpRelease {
        t: u32,
    },

    List {
        dst: Reg,
        start: Reg,
        n: u32,
    },
    Data {
        dst: Reg,
        ctor: u32,
        start: Reg,
        n: u32,
    },
    Range {
        dst: Reg,
        lo: Reg,
        hi: Reg,
        incl: bool,
    },
    /// Field by name (field id), for a value whose type the checker did not pin down.
    Field {
        dst: Reg,
        x: Reg,
        field: u32,
    },
    FieldAt {
        dst: Reg,
        x: Reg,
        i: u32,
    },
    Index {
        dst: Reg,
        x: Reg,
        i: Reg,
    },
    IndexL {
        dst: Reg,
        x: Reg,
        i: Reg,
    },
    /// `xs[i]` of a constant whose value is a literal List, constant k: read in place, with IndexL's
    /// checks and errors.
    IndexK {
        dst: Reg,
        k: u32,
        i: Reg,
    },
    /// A Grid or Pos operation on operands the checker proved (see GridFn); one instruction, so the
    /// dispatch loop grows by one small case.
    Grid {
        f: GridFn,
        dst: Reg,
        a: Reg,
        b: Reg,
        c: Reg,
        d: Reg,
    },
    With {
        dst: Reg,
        x: Reg,
        spec: u32,
    },
    /// Some/Ok: dst gets the inside. None/Err: ret gets x and control jumps to t.
    Try {
        dst: Reg,
        x: Reg,
        ret: Reg,
        t: u32,
    },

    /// Calls the function value in f with the arguments in start..start+n (the callee's frame begins at
    /// start).
    Call {
        dst: Reg,
        f: Reg,
        start: Reg,
        n: u32,
    },
    CallDef {
        dst: Reg,
        proto: u32,
        start: Reg,
    },
    CallB {
        dst: Reg,
        b: u16,
        n: u8,
        a: [Reg; 3],
    },
    /// A mutating builtin on a var or an element path inside it (proto.muts[spec]).
    Mut {
        dst: Reg,
        spec: u32,
    },
    /// `let Pair(p, v) = h.pop()` on a Heap in var h: the least entry's priority goes in p and its value
    /// in v, without building the Pair.
    HeapPop {
        p: Reg,
        v: Reg,
        h: Reg,
    },
    /// `x[i] = v` on a var.
    SetIndex {
        root: Reg,
        i: Reg,
        v: Reg,
    },
    /// Returns register r. A def returning an Option or Result gives the line it returns at (else 0),
    /// for a None's or Err's note (prov.rs).
    Ret {
        r: Reg,
        line: u32,
    },

    Require {
        c: Reg,
        i: u32,
    },
    Ensure {
        c: Reg,
        i: u32,
        result: Reg,
    },
    Fail {
        fail: u32,
    },
    TestEq {
        dst: Reg,
        a: Reg,
        b: Reg,
    },
    CheckInts {
        a: Reg,
        b: Reg,
    },

    /// Jumps to t unless c < end (both Ints).
    ForRange {
        c: Reg,
        end: Reg,
        t: u32,
    },
    /// c += 1; jumps to top while c < end.
    RangeNext {
        c: Reg,
        end: Reg,
        top: u32,
        exit: u32,
    },
    /// A loop's step, at the bottom: when the List, Set, Map or Range in src has an element at position
    /// idx, puts it in a (with b: the index or key, then the element or value), adds 1 to idx and
    /// jumps to top; otherwise falls through.
    IterStep {
        src: Reg,
        idx: Reg,
        a: Reg,
        b: Reg,
        top: u32,
        exit: u32,
    },
    /// IterStep for a List and one register.
    ListStep {
        src: Reg,
        idx: Reg,
        x: Reg,
        top: u32,
        exit: u32,
    },
    /// IterStep over the characters of the Text in src: idx is the byte offset and idx + 1 the count.
    CharsStep {
        src: Reg,
        idx: Reg,
        x: Reg,
        top: u32,
        exit: u32,
    },
    /// `for Pair(x, y) in xs`: binds the element's two fields to a and a + 1.
    ListPairStep {
        src: Reg,
        idx: Reg,
        a: Reg,
        top: u32,
        exit: u32,
    },
}

const _: () = assert!(std::mem::size_of::<Op>() == 28);

/// The jump target of an instruction, if it has one.
pub fn target_mut(op: &mut Op) -> Option<&mut u32> {
    match op {
        Op::Jmp { t }
        | Op::JmpF { t, .. }
        | Op::JmpT { t, .. }
        | Op::JmpCmp { t, .. }
        | Op::JmpCmpI { t, .. }
        | Op::JmpCmpIK { t, .. }
        | Op::JmpCmpF { t, .. }
        | Op::JmpEqT { t, .. }
        | Op::JmpNotTag { t, .. }
        | Op::TextPat { t, .. }
        | Op::JmpRelease { t }
        | Op::Try { t, .. }
        | Op::ForRange { t, .. } => Some(t),
        Op::RangeNext { top, .. }
        | Op::IterStep { top, .. }
        | Op::ListStep { top, .. }
        | Op::CharsStep { top, .. }
        | Op::ListPairStep { top, .. } => Some(top),
        _ => None,
    }
}

fn step_exit(op: &mut Op) -> Option<&mut u32> {
    match op {
        Op::RangeNext { exit, .. }
        | Op::IterStep { exit, .. }
        | Op::ListStep { exit, .. }
        | Op::CharsStep { exit, .. }
        | Op::ListPairStep { exit, .. } => Some(exit),
        _ => None,
    }
}

/// Points each jump that lands on an unconditional `Jmp` at that jump's target, and turns a `Jmp` to a
/// `Ret` into the `Ret`.
pub fn thread_jumps(code: &mut [Op]) {
    // A loop step falls through to its exit when done; a copy of it elsewhere jumps there.
    for (i, op) in code.iter_mut().enumerate() {
        if let Some(e) = step_exit(op) {
            *e = i as u32 + 1;
        }
    }
    for i in 0..code.len() {
        let mut op = code[i];
        let Some(t) = target_mut(&mut op) else { continue };
        for _ in 0..8 {
            match code.get(*t as usize) {
                Some(Op::Jmp { t: t2 }) if *t2 != *t => *t = *t2,
                _ => break,
            }
        }
        if let Some(e) = step_exit(&mut op) {
            for _ in 0..8 {
                match code.get(*e as usize) {
                    Some(Op::Jmp { t: t2 }) if *t2 != *e => *e = *t2,
                    _ => break,
                }
            }
        }
        // A jump to a return is the return, and a jump to a loop step is the step.
        if let Op::Jmp { t } = op
            && let Some(r) = code.get(t as usize)
            && (matches!(r, Op::Ret { .. }) || step_exit(&mut r.clone()).is_some())
        {
            op = *r;
        }
        code[i] = op;
    }
}

pub const NO_REG: Reg = !TAKE;

/// The one register op writes as its result, if it writes exactly one.
pub fn dst_of(op: &Op) -> Option<Reg> {
    match *op {
        Op::Const { dst, .. }
        | Op::IntK { dst, .. }
        | Op::Unit { dst }
        | Op::Bool { dst, .. }
        | Op::Move { dst, .. }
        | Op::Global { dst, .. }
        | Op::Cap { dst, .. }
        | Op::Func { dst, .. }
        | Op::BuiltinV { dst, .. }
        | Op::ListNew { dst, .. }
        | Op::Some { dst, .. }
        | Op::Closure { dst, .. }
        | Op::Bin { dst, .. }
        | Op::Neg { dst, .. }
        | Op::Not { dst, .. }
        | Op::AddI { dst, .. }
        | Op::SubI { dst, .. }
        | Op::MulI { dst, .. }
        | Op::DivI { dst, .. }
        | Op::ModI { dst, .. }
        | Op::AddIK { dst, .. }
        | Op::SubIK { dst, .. }
        | Op::MulIK { dst, .. }
        | Op::DivIK { dst, .. }
        | Op::ModIK { dst, .. }
        | Op::ArithF { dst, .. }
        | Op::CmpI { dst, .. }
        | Op::CmpF { dst, .. }
        | Op::EqT { dst, .. }
        | Op::ConcatT { dst, .. }
        | Op::BitI { dst, .. }
        | Op::BitIK { dst, .. }
        | Op::BitNot { dst, .. }
        | Op::TestTag { dst, .. }
        | Op::List { dst, .. }
        | Op::Data { dst, .. }
        | Op::Range { dst, .. }
        | Op::Field { dst, .. }
        | Op::FieldAt { dst, .. }
        | Op::Index { dst, .. }
        | Op::IndexL { dst, .. }
        | Op::IndexK { dst, .. }
        | Op::Grid { dst, .. }
        | Op::With { dst, .. }
        | Op::Call { dst, .. }
        | Op::CallDef { dst, .. }
        | Op::CallB { dst, .. }
        | Op::Mut { dst, .. }
        | Op::TestEq { dst, .. } => Some(dst & !TAKE),
        _ => None,
    }
}

/// The operation of an `Op::Grid`. For At, GetOr and Has, a holds the Grid and b the Pos, or with
/// c != NO_REG, b and c hold its two Ints (for `g[Pos(r, c)]`, which then builds no Pos); d holds
/// get_or's default. Add and Sub are `a + b` and `a - b` on two Pos values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GridFn {
    /// `g[p]`, aborting outside the grid.
    At,
    /// `get_or(g, p, d)`.
    GetOr,
    /// `contains(g, p)`.
    Has,
    Add,
    Sub,
    /// A step of `for x in neighbors(g, p)` (`neighbors8` for Near8), so the List is never built: from
    /// offset c (an Int register) on, the first position around the Pos in b that is inside the Grid in
    /// a goes in dst and c moves past its offset; when none is left, c becomes one past the last offset
    /// and dst Unit. A `JmpCmpIK` on c follows.
    Near,
    Near8,
}

#[derive(Clone, Debug)]
pub struct TextPat {
    pub lits: Vec<String>,
    /// The register each name binds, or NO_REG for `_`.
    pub slots: Vec<Reg>,
}

impl TextPat {
    /// Matches t: a name ends at the first occurrence of the literal after it; the last literal must
    /// end t. On a match, calls bind with each name's register and capture (not for `_`) and returns
    /// true; on a miss, binds nothing.
    pub fn bind<'t>(&self, t: &'t str, mut bind: impl FnMut(Reg, &'t str)) -> bool {
        let k = self.slots.len();
        if k == 0 {
            return t == self.lits[0];
        }
        let (first, last) = (self.lits[0].as_str(), self.lits[k].as_str());
        if t.len() < first.len() + last.len() || !t.starts_with(first) || !t.ends_with(last) {
            return false;
        }
        let end = t.len() - last.len();
        let mut pos = first.len();
        // The captures before the last, without allocating for the usual few names.
        let mut small = [""; 8];
        let mut big = Vec::new();
        let caps: &mut [&str] = if k <= 9 {
            &mut small[..k - 1]
        } else {
            big.resize(k - 1, "");
            &mut big
        };
        for (c, lit) in caps.iter_mut().zip(&self.lits[1..k]) {
            let Some(j) = t[pos..end].find(lit.as_str()) else {
                return false;
            };
            *c = &t[pos..pos + j];
            pos += j + lit.len();
        }
        for (&c, &s) in caps.iter().zip(&self.slots) {
            if s != NO_REG {
                bind(s, c);
            }
        }
        if self.slots[k - 1] != NO_REG {
            bind(self.slots[k - 1], &t[pos..end]);
        }
        true
    }
}

/// A match's constructor jump table: pcs[tag - lo] is the arm's code index, or `def`.
#[derive(Clone, Debug)]
pub struct TagSwitch {
    pub lo: u32,
    pub pcs: Vec<u32>,
    pub def: u32,
}

#[derive(Clone, Debug)]
pub struct MutSpec {
    pub b: u32,
    pub root: Reg,
    /// Registers of the index path below the root (`grid[r][c].push(x)`: r and c).
    pub path: Vec<Reg>,
    pub args: Vec<Reg>,
}

#[derive(Clone, Debug)]
pub struct WithSpec {
    pub fields: Vec<String>,
    /// The new values, in registers start..start+fields.len().
    pub start: Reg,
}

#[derive(Default)]
pub struct Proto {
    pub name: String,
    pub code: Vec<Op>,
    pub lines: Vec<u32>,
    pub consts: Vec<Value>,
    pub nregs: u32,
    pub nparams: u32,
    /// A def's parameter names, for contract failures.
    pub params: Vec<String>,
    /// Parameter kinds the CLI checks when it calls part1/part2/main (Int, Float, Bool, Text or none).
    pub param_kinds: Vec<Option<crate::value::Kind>>,
    pub is_def: bool,
    pub text_pats: Vec<TextPat>,
    pub switches: Vec<TagSwitch>,
    pub muts: Vec<MutSpec>,
    pub withs: Vec<WithSpec>,
    /// (message, code) of failures: a pattern that does not match, a match with no arm.
    pub fails: Vec<(String, String)>,
    /// Registers that an instruction leaves holding what the checker proved an Int, Float or Bool (its
    /// result, or a loop step's variables when the loop goes on), for the native tier; the VM does not
    /// read them.
    pub dst_kinds: Vec<(u32, Reg, crate::value::Kind)>,
    /// A def that returns an Option or Result (prov.rs).
    pub prov_ret: bool,
    /// The calls whose result such a def returns as its own, by pc.
    pub prov_pass: HashSet<u32>,
    /// The pc of a failure (unwrap, `let Some(..)`, fail in a None arm) -> the pc of the call it reads.
    pub prov_sites: HashMap<u32, u32>,
}

#[derive(Clone, Debug)]
pub struct TestInfo {
    pub name: String,
    pub proto: u32,
}

#[derive(Default)]
pub struct Program {
    pub file: String,
    pub protos: Vec<Proto>,
    /// Defs by name: their proto.
    pub defs: HashMap<String, u32>,
    pub ctors: Vec<CtorInfo>,
    /// Constants: name and proto, by global index.
    pub globals: Vec<(String, u32)>,
    pub tests: Vec<TestInfo>,
    /// [field id][constructor id]: the field's index in that constructor, or -1.
    pub field_pos: Vec<Vec<i16>>,
    pub field_names: Vec<String>,
}

impl Program {
    pub fn field_index(&self, ctor: u32, name: &str) -> Option<usize> {
        self.ctors[ctor as usize].fields.iter().position(|f| f == name)
    }
}
