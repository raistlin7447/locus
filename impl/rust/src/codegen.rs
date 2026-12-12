//! Code generation: the checked AST to register bytecode (bytecode.rs). This pass also reports the
//! diagnostics that depend on name resolution: undefined names, naming, mutation rules, effects, arity,
//! record literals, exhaustiveness and loops.

use std::collections::{HashMap, HashSet};

use crate::ast::*;
use crate::builtins;
use crate::bytecode::*;
use crate::compiler::{Compiler, PAIR_ID, closest};
use crate::diag::Pos;
use crate::hints::foreign_hint;
use crate::types::Scalar;
use crate::value::{Kind, Value};

#[derive(Clone, Copy)]
struct Local {
    reg: Reg,
    mutable: bool,
    /// An inlined `enumerate` loop's Pair parameter, never built unless used whole: reg holds its
    /// second field and this register its first plus one.
    enum_of: Option<Reg>,
}

struct Capture {
    from_local: bool,
    idx: u32,
}

#[derive(Default)]
struct LoopCtx {
    breaks: Vec<usize>,
    continues: Vec<usize>,
}

struct FuncState {
    proto: Proto,
    scopes: Vec<HashMap<String, Local>>,
    caps: Vec<Capture>,
    cap_idx: HashMap<String, u32>,
    loops: Vec<LoopCtx>,
    /// Declared effects of the enclosing def (None: consts and tests, which must be pure).
    effects: Option<HashSet<String>>,
    owner: String,
    /// `?` and `return` jumps to the epilogue.
    exits: Vec<usize>,
    /// Where the body's value, `return` and a failing `?` leave the result.
    ret: Reg,
    next: Reg,
    /// A failed constructor test aborts with this failure (let and for patterns).
    pat_fail: Option<u32>,
    /// The next constructor pattern needs no tag test.
    trust_tag: bool,
    /// Calls that tell where a None or Err came from (prov.rs), and their pcs once compiled.
    prov: Option<crate::prov::ProvMarks>,
    prov_pc: HashMap<ExprId, u32>,
    /// Reads of locals passed to calls, which moves.rs turns into moves where they are the last.
    moves: Vec<crate::moves::Cand>,
}

struct Gen<'a, 'm> {
    c: &'a mut Compiler<'m>,
    protos: Vec<Proto>,
    fs: Vec<FuncState>,
    field_ids: HashMap<String, u32>,
    def_protos: HashMap<String, u32>,
    /// A def with `T: Num` parameters compiles once per numeric instantiation: its own proto is the one
    /// where every such parameter is Int; others ("name[Float]") are added as uses need them.
    insts: HashMap<String, u32>,
    inst_queue: std::collections::VecDeque<(&'m Def, u32, Vec<crate::types::Ty>)>,
    /// Constants whose value is a literal List (`const dirs = [Pos(-1, 0), ...]`), which `dirs[i]`
    /// reads in place (Op::IndexK).
    const_lists: HashMap<String, Value>,
}

/// Generates the program; diagnostics go to c.diags.
pub fn generate(c: &mut Compiler) -> Program {
    let m = c.m;
    let mut g = Gen {
        c,
        protos: vec![],
        fs: vec![],
        field_ids: HashMap::new(),
        def_protos: HashMap::new(),
        insts: HashMap::new(),
        inst_queue: Default::default(),
        const_lists: HashMap::new(),
    };
    let mut prog = Program {
        file: m.file.clone(),
        ..Default::default()
    };
    // Field ids and positions.
    for ci in &g.c.ctors {
        for f in &ci.fields {
            if !f.is_empty() && !g.field_ids.contains_key(f) {
                g.field_ids.insert(f.clone(), prog.field_names.len() as u32);
                prog.field_names.push(f.clone());
            }
        }
    }
    prog.field_pos = vec![vec![-1i16; g.c.ctors.len()]; prog.field_names.len()];
    for ci in &g.c.ctors {
        for (i, f) in ci.fields.iter().enumerate() {
            if !f.is_empty() {
                prog.field_pos[g.field_ids[f] as usize][ci.id as usize] = i as i16;
            }
        }
    }
    // Protos: registered defs, then constants, then tests and lambdas as they are compiled.
    let mut def_order: Vec<usize> = g.c.defs.values().copied().collect();
    def_order.sort();
    for &di in &def_order {
        let d = &m.defs[di];
        prog.defs.insert(d.name.clone(), g.protos.len() as u32);
        g.def_protos.insert(d.name.clone(), g.protos.len() as u32);
        g.protos.push(Proto::default());
    }
    let const_base = g.protos.len();
    for name in g.c.global_names.clone() {
        prog.globals.push((name, g.protos.len() as u32));
        g.protos.push(Proto::default());
    }
    for k in &m.consts {
        if g.c.globals.contains_key(&k.name) && !g.const_lists.contains_key(&k.name) {
            g.new_func(String::new(), None, &k.name);
            let v = g.const_value(&k.x);
            g.fs.pop();
            if let Some(v @ Value::List(_)) = v {
                g.const_lists.insert(k.name.clone(), v);
            }
        }
    }
    for (i, &di) in def_order.iter().enumerate() {
        let d = &m.defs[di];
        let ints = vec![crate::types::INT; g.c.num_params.get(&d.name).map_or(0, |v| v.len())];
        let p = g.compile_def(d, &ints, true);
        g.protos[i] = p;
    }
    for k in &m.consts {
        if let Some(&gi) = g.c.globals.get(&k.name)
            && g.protos[const_base + gi].code.is_empty()
        {
            let p = g.compile_const(k);
            g.protos[const_base + gi] = p;
        }
    }
    for t in &m.tests {
        let idx = g.protos.len();
        g.protos.push(Proto::default());
        prog.tests.push(TestInfo {
            name: t.name.clone(),
            proto: idx as u32,
        });
        let p = g.compile_test(t);
        g.protos[idx] = p;
    }
    while let Some((d, idx, types)) = g.inst_queue.pop_front() {
        let p = g.compile_def(d, &types, false);
        g.protos[idx as usize] = p;
    }
    prog.protos = std::mem::take(&mut g.protos);
    prog.ctors = g.c.ctors.clone();
    prog
}

fn may_mutate(e: &Expr) -> bool {
    fn block(b: &Block) -> bool {
        b.stmts.iter().any(|s| match s {
            Stmt::Assign { .. } => true,
            Stmt::Let { x, .. } => may_mutate(x),
            Stmt::Expr { x, .. } => may_mutate(x),
        })
    }
    match &e.kind {
        ExprKind::Call { func, args, .. } => {
            func.ident()
                .is_some_and(|n| builtins::public(n).is_some_and(|b| b.mutates))
                || may_mutate(func)
                || args.iter().any(may_mutate)
        }
        ExprKind::Block(b) => block(b),
        ExprKind::If { conds, thens, els } => {
            conds.iter().any(may_mutate) || thens.iter().any(block) || els.as_ref().is_some_and(block)
        }
        ExprKind::Match { scrut, arms } => {
            may_mutate(scrut)
                || arms
                    .iter()
                    .any(|a| may_mutate(&a.body) || a.guard.as_ref().is_some_and(may_mutate))
        }
        ExprKind::For { iter, body, .. } => may_mutate(iter) || block(body),
        ExprKind::While { cond, body } => may_mutate(cond) || block(body),
        ExprKind::List(xs) => xs.iter().any(may_mutate),
        ExprKind::Record { fields, .. } | ExprKind::With { fields, .. } => fields.iter().any(|f| may_mutate(&f.x)),
        ExprKind::Field { x, .. } | ExprKind::Unary { x, .. } | ExprKind::Try(x) | ExprKind::Return(x) => may_mutate(x),
        ExprKind::Index { x, idx } => may_mutate(x) || may_mutate(idx),
        ExprKind::Binary { l, r, .. } => may_mutate(l) || may_mutate(r),
        ExprKind::Range { lo, hi, .. } => may_mutate(lo) || may_mutate(hi),
        _ => false,
    }
}

/// Whether compiling e straight into a var's register is safe: e reads all its operands before its one
/// final write.
fn writes_last(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Binary { op, .. } => !matches!(op, BinOp::And | BinOp::Or),
        ExprKind::Int(_)
        | ExprKind::Float(_)
        | ExprKind::Text(_)
        | ExprKind::Bool(_)
        | ExprKind::Ident(_)
        | ExprKind::Unary { .. }
        | ExprKind::Field { .. }
        | ExprKind::Index { .. }
        | ExprKind::Range { .. }
        | ExprKind::List(_)
        | ExprKind::Record { .. }
        | ExprKind::Call { .. }
        | ExprKind::With { .. } => true,
        _ => false,
    }
}

fn irrefutable(p: &Pattern) -> bool {
    p.irrefutable()
}

impl<'a, 'm> Gen<'a, 'm> {
    // ---- function state ----

    fn f(&mut self) -> &mut FuncState {
        self.fs.last_mut().unwrap()
    }

    fn new_func(&mut self, name: String, effects: Option<HashSet<String>>, owner: &str) {
        self.fs.push(FuncState {
            proto: Proto {
                name,
                ..Default::default()
            },
            scopes: vec![HashMap::new()],
            caps: vec![],
            cap_idx: HashMap::new(),
            loops: vec![],
            effects,
            owner: owner.to_string(),
            exits: vec![],
            ret: 0,
            next: 0,
            pat_fail: None,
            trust_tag: false,
            prov: None,
            prov_pc: HashMap::new(),
            moves: vec![],
        });
    }

    fn end_func(&mut self) -> Proto {
        let fs = self.fs.pop().unwrap();
        let mut p = fs.proto;
        thread_jumps(&mut p.code);
        crate::moves::apply(&mut p, &fs.moves);
        // A loop's first step is a copy of its last (the jump into the loop, threaded): the copy leaves
        // the loop variables with the same kinds.
        let mut copies = vec![];
        for &(i, r, k) in &p.dst_kinds {
            let op = p.code[i as usize];
            if crate::bytecode::target_mut(&mut op.clone()).is_some() {
                let s = format!("{op:?}");
                for (j, o) in p.code.iter().enumerate() {
                    if j != i as usize
                        && std::mem::discriminant(o) == std::mem::discriminant(&op)
                        && format!("{o:?}") == s
                    {
                        copies.push((j as u32, r, k));
                    }
                }
            }
        }
        p.dst_kinds.extend(copies);
        p
    }

    fn emit(&mut self, pos: Pos, op: Op) -> usize {
        let p = &mut self.f().proto;
        p.code.push(op);
        p.lines.push(pos.line);
        p.code.len() - 1
    }

    fn here(&mut self) -> u32 {
        self.f().proto.code.len() as u32
    }

    /// Points the jump at `at` to the current position.
    fn patch(&mut self, at: usize) {
        let h = self.here();
        self.patch_to(at, h);
    }

    fn patch_to(&mut self, at: usize, to: u32) {
        let op = &mut self.f().proto.code[at];
        match target_mut(op) {
            Some(t) => *t = to,
            None => panic!("patch of {op:?}"),
        }
    }

    /// The index of constant List v (one of `const_lists`) in this proto's constants, added once.
    fn const_list_idx(&mut self, v: Value) -> u32 {
        let p = &mut self.f().proto;
        let Value::List(l) = &v else {
            unreachable!("a constant List")
        };
        for (i, k) in p.consts.iter().enumerate() {
            if let Value::List(m) = k
                && std::rc::Rc::ptr_eq(l, m)
            {
                return i as u32;
            }
        }
        p.consts.push(v);
        (p.consts.len() - 1) as u32
    }

    fn const_idx(&mut self, v: Value) -> u32 {
        let p = &mut self.f().proto;
        for (i, k) in p.consts.iter().enumerate() {
            let same = match (k, &v) {
                (Value::Int(a), Value::Int(b)) => a == b,
                (Value::Float(a), Value::Float(b)) => a.to_bits() == b.to_bits(),
                (a, b) if a.is_text() && b.is_text() => a.str() == b.str(),
                _ => false,
            };
            if same {
                return i as u32;
            }
        }
        p.consts.push(v);
        (p.consts.len() - 1) as u32
    }

    /// The value literal e always evaluates to, when it is one: a List, record or constructor of
    /// literals is then built once, when its def is compiled (DESIGN.md, "Constant literals are built
    /// once"). Option and Result constructors are left to `Data`, and an empty List is not folded, so
    /// `var xs = []` still starts a List of its own. Mirrors Go's constValue.
    fn const_value(&self, e: &Expr) -> Option<Value> {
        match &e.kind {
            ExprKind::Int(v) if self.lit_retyped(e) => Some(if self.is_frac(e) {
                crate::frac::mk(*v, 1)
            } else {
                Value::Float(*v as f64)
            }),
            ExprKind::Int(v) => Some(Value::Int(*v)),
            ExprKind::Float(v) => Some(Value::Float(*v)),
            ExprKind::Text(s) => Some(Value::text(s)),
            ExprKind::Bool(v) => Some(Value::Bool(*v)),
            ExprKind::List(elems) if !elems.is_empty() => {
                let items = elems.iter().map(|x| self.const_value(x)).collect::<Option<Vec<_>>>()?;
                Some(Value::list(items))
            }
            ExprKind::Call {
                func,
                args,
                method: false,
            } => {
                let name = func.ident()?;
                if self.lookup_local(name).is_some() || self.is_capturable(name) || self.c.def(name).is_some() {
                    return None;
                }
                let ci = self.c.ctor(name)?;
                if args.len() != ci.fields.len() {
                    return None;
                }
                let args: Vec<&Expr> = args.iter().collect();
                self.const_data(ci.id, &ci.ty, &args)
            }
            ExprKind::Record { ty, fields } => {
                let &ci = self.c.records.get(ty)?;
                let info = &self.c.ctors[ci as usize];
                if fields.len() != info.fields.len() {
                    return None;
                }
                let mut args: Vec<Option<&Expr>> = vec![None; info.fields.len()];
                for f in fields {
                    for (i, n) in info.fields.iter().enumerate() {
                        if *n == f.name && args[i].is_none() {
                            args[i] = Some(&f.x);
                        }
                    }
                }
                let args = args.into_iter().collect::<Option<Vec<_>>>()?;
                self.const_data(info.id, &info.ty, &args)
            }
            _ => None,
        }
    }

    /// Constructor ctor of the literal args, as `Data` builds it.
    fn const_data(&self, ctor: u32, ty: &str, args: &[&Expr]) -> Option<Value> {
        if ty == "Option" || ty == "Result" || args.is_empty() {
            return None;
        }
        let fields = args.iter().map(|x| self.const_value(x)).collect::<Option<Vec<_>>>()?;
        Some(Value::data(ctor, fields))
    }

    /// Emits e as a constant when it is one of the literals const_value folds.
    fn const_lit(&mut self, e: &Expr, dst: Reg) -> bool {
        if !matches!(
            e.kind,
            ExprKind::List(_) | ExprKind::Call { .. } | ExprKind::Record { .. }
        ) {
            return false;
        }
        let Some(v) = self.const_value(e) else {
            return false;
        };
        let k = self.const_idx(v);
        self.emit(e.pos, Op::Const { dst, k });
        true
    }

    fn fail_idx(&mut self, msg: &str, code: &str) -> u32 {
        let p = &mut self.f().proto;
        p.fails.push((msg.to_string(), code.to_string()));
        (p.fails.len() - 1) as u32
    }

    fn alloc(&mut self) -> Reg {
        let f = self.f();
        let r = f.next;
        f.next += 1;
        if f.next > f.proto.nregs {
            f.proto.nregs = f.next;
        }
        r
    }

    fn alloc_n(&mut self, n: u32) -> Reg {
        let f = self.f();
        let r = f.next;
        f.next += n;
        if f.next > f.proto.nregs {
            f.proto.nregs = f.next;
        }
        r
    }

    fn mark(&mut self) -> Reg {
        self.f().next
    }

    fn reset(&mut self, m: Reg) {
        self.f().next = m;
    }

    fn owner(&self) -> String {
        self.fs.last().unwrap().owner.clone()
    }

    fn err(&mut self, pos: Pos, code: &str, fix: &str, msg: String) {
        let o = self.owner();
        self.c.err_at(pos, &o, code, fix, msg);
    }

    fn declare(&mut self, pos: Pos, name: &str, mutable: bool) -> Reg {
        if name != "_" && name != "result" && !crate::compiler::is_snake(name) {
            let o = self.owner();
            self.c.err_at(
                pos,
                &o,
                "E-NAME-CASE",
                &format!("rename to `{}`", crate::compiler::to_snake(name)),
                format!("variable `{name}` must be snake_case"),
            );
        }
        let r = self.alloc();
        self.bind(name, r, mutable);
        r
    }

    fn bind(&mut self, name: &str, reg: Reg, mutable: bool) {
        self.f().scopes.last_mut().unwrap().insert(
            name.to_string(),
            Local {
                reg,
                mutable,
                enum_of: None,
            },
        );
    }

    fn push(&mut self) -> Reg {
        let m = self.mark();
        self.f().scopes.push(HashMap::new());
        m
    }

    fn pop(&mut self, m: Reg) {
        self.f().scopes.pop();
        self.reset(m);
    }

    fn lookup_local_at(&self, level: usize, name: &str) -> Option<Local> {
        self.fs[level].scopes.iter().rev().find_map(|s| s.get(name).copied())
    }

    fn lookup_local(&self, name: &str) -> Option<Local> {
        self.lookup_local_at(self.fs.len() - 1, name)
    }

    /// Finds name in an enclosing function and threads a capture through every lambda between.
    fn lookup_capture_at(&mut self, level: usize, name: &str) -> Option<u32> {
        if let Some(&i) = self.fs[level].cap_idx.get(name) {
            return Some(i);
        }
        if level == 0 {
            return None;
        }
        let cap = if let Some(l) = self.lookup_local_at(level - 1, name) {
            Capture {
                from_local: true,
                idx: l.reg,
            }
        } else {
            let pi = self.lookup_capture_at(level - 1, name)?;
            Capture {
                from_local: false,
                idx: pi,
            }
        };
        let f = &mut self.fs[level];
        f.caps.push(cap);
        let i = (f.caps.len() - 1) as u32;
        f.cap_idx.insert(name.to_string(), i);
        Some(i)
    }

    fn lookup_capture(&mut self, name: &str) -> Option<u32> {
        let l = self.fs.len() - 1;
        self.lookup_capture_at(l, name)
    }

    fn is_capturable(&self, name: &str) -> bool {
        (0..self.fs.len() - 1).any(|l| self.lookup_local_at(l, name).is_some())
    }

    fn scalar(&self, e: &Expr) -> Scalar {
        match self.c.ty_at(e) {
            Some(t) => self.c.ty.scalar(t),
            None => Scalar::Any,
        }
    }

    /// Whether e has static type Frac (`sum` and `product` then start from frac(0), frac(1)).
    fn is_frac(&self, e: &Expr) -> bool {
        self.ty_name(e).as_deref() == Some("Frac")
    }

    /// The static type's constructor name, when known and not rigid.
    fn ty_name(&self, e: &Expr) -> Option<String> {
        let t = self.c.ty_at(e)?;
        if self.c.ty.is_var(t) || self.c.ty.is_rigid(t) {
            return None;
        }
        Some(self.c.ty.name(t).to_string())
    }

    /// The register of e when it is a plain local of this function.
    fn local_reg(&self, e: &Expr) -> Option<Reg> {
        let n = e.ident()?;
        self.lookup_local(n).map(|l| l.reg)
    }

    // ---- definitions ----

    /// Compiles d with its `T: Num` parameters bound to types. Another instantiation than the def's own
    /// (base false) reports no diagnostics: the base compiled the same body.
    fn compile_def(&mut self, d: &'m Def, types: &[crate::types::Ty], base: bool) -> Proto {
        let params = self.c.num_params.get(&d.name).cloned().unwrap_or_default();
        for (&t, &to) in params.iter().zip(types) {
            self.c.ty.bind_param(t, Some(to));
        }
        let ndiags = self.c.diags.len();
        let p = self.compile_def_body(d);
        if !base {
            self.c.diags.truncate(ndiags);
        }
        for &t in &params {
            self.c.ty.bind_param(t, None);
        }
        p
    }

    fn compile_def_body(&mut self, d: &'m Def) -> Proto {
        let effects: HashSet<String> = d.effects.iter().cloned().collect();
        self.new_func(d.name.clone(), Some(effects), &d.name);
        for tp in &d.tparams {
            if !crate::compiler::is_pascal(tp) {
                self.err(
                    d.pos,
                    "E-NAME-CASE",
                    "",
                    format!("type parameter `{tp}` must be PascalCase"),
                );
            }
        }
        for prm in &d.params {
            self.declare(prm.pos, &prm.name, false);
            let kind = match prm.ty.as_ref() {
                Some(t) if t.args.is_empty() && !d.tparams.contains(&t.name) => match t.name.as_str() {
                    "Int" => Some(Kind::Int),
                    "Float" => Some(Kind::Float),
                    "Bool" => Some(Kind::Bool),
                    "Text" => Some(Kind::Text),
                    _ => None,
                },
                _ => None,
            };
            let f = self.f();
            f.proto.param_kinds.push(kind);
            f.proto.params.push(prm.name.clone());
        }
        let f = self.f();
        f.proto.nparams = d.params.len() as u32;
        f.proto.is_def = true;
        let ret = self.alloc();
        self.f().ret = ret;
        let prov_ret = d.ret.name == "Option" || d.ret.name == "Result";
        self.f().proto.prov_ret = prov_ret;
        self.start_prov(&d.body, prov_ret);
        if !d.requires.is_empty() {
            let skip = self.emit(d.pos, Op::JmpRelease { t: 0 });
            for (i, r) in d.requires.iter().enumerate() {
                let m = self.mark();
                let c = self.expr_any(r);
                self.emit(
                    r.pos,
                    Op::Require {
                        c: c & !TAKE,
                        i: i as u32,
                    },
                );
                self.reset(m);
            }
            self.patch(skip);
        }
        let m = self.push();
        self.block(&d.body, Some(ret));
        self.pop(m);
        let tail = match d.body.stmts.last() {
            Some(s) if prov_ret => s.pos(),
            _ => d.pos,
        };
        self.epilogue(tail, &d.ensures);
        self.end_func()
    }

    /// The body's value is in ret; `?` and `return` jump here with theirs there. In a def that returns an
    /// Option or Result each of them gets a copy of its own, whose `Ret` carries its line for a None's or
    /// Err's note (prov.rs); the body's value returns at pos.
    fn epilogue(&mut self, pos: Pos, ensures: &[Expr]) {
        let exits = std::mem::take(&mut self.f().exits);
        if !self.f().proto.prov_ret {
            for j in exits {
                self.patch(j);
            }
            self.epilogue_copy(pos, ensures, 0);
            return;
        }
        self.epilogue_copy(pos, ensures, pos.line);
        for j in exits {
            self.patch(j);
            let line = self.f().proto.lines[j];
            self.epilogue_copy(Pos { line, col: 0 }, ensures, line);
        }
    }

    fn epilogue_copy(&mut self, pos: Pos, ensures: &[Expr], line: u32) {
        let ret = self.f().ret;
        if !ensures.is_empty() {
            let m = self.push();
            self.bind("result", ret, false);
            let skip = self.emit(pos, Op::JmpRelease { t: 0 });
            for (i, e) in ensures.iter().enumerate() {
                let mk = self.mark();
                let c = self.expr_any(e);
                self.emit(
                    e.pos,
                    Op::Ensure {
                        c: c & !TAKE,
                        i: i as u32,
                        result: ret,
                    },
                );
                self.reset(mk);
            }
            self.patch(skip);
            self.pop(m);
        }
        self.emit(pos, Op::Ret { r: ret, line });
    }

    /// Finds the calls of a body that take part in a None's or Err's note.
    fn start_prov(&mut self, b: &Block, pass: bool) {
        self.f().prov = Some(crate::prov::scan(b, pass));
    }

    /// Records the pcs of a call just compiled that takes part.
    fn prov_call(&mut self, e: &Expr) {
        let f = self.f();
        let Some(m) = &f.prov else { return };
        let Some(pc) = f.proto.code.len().checked_sub(1) else {
            return;
        };
        let pc = pc as u32;
        match f.proto.code[pc as usize] {
            Op::CallDef { .. } | Op::Call { .. } if m.pass.contains(&e.id) || m.read.contains(&e.id) => {
                if m.pass.contains(&e.id) {
                    f.proto.prov_pass.insert(pc);
                }
                f.prov_pc.insert(e.id, pc);
            }
            Op::CallB { .. } => {
                if let Some(&c) = m.sites.get(&e.id) {
                    self.prov_site(c, pc);
                }
            }
            _ => {}
        }
    }

    /// Records that the failure at pc reads call c, if c was recorded.
    fn prov_site(&mut self, c: ExprId, pc: u32) {
        let f = self.f();
        if let Some(&at) = f.prov_pc.get(&c) {
            f.proto.prov_sites.insert(pc, at);
        }
    }

    fn compile_const(&mut self, k: &'m ConstDecl) -> Proto {
        self.new_func(format!("const {}", k.name), None, &k.name);
        let ret = self.alloc();
        self.f().ret = ret;
        self.expr_to(&k.x, ret);
        self.finish(k.pos);
        self.end_func()
    }

    fn compile_test(&mut self, t: &'m TestDecl) -> Proto {
        self.new_func(format!("test {}", t.name), None, &t.name);
        self.start_prov(&t.body, false);
        let ret = self.alloc();
        self.f().ret = ret;
        let m = self.push();
        let n = t.body.stmts.len();
        if let Some(Stmt::Expr { x, .. }) = t.body.stmts.last()
            && let ExprKind::Binary { op: BinOp::Eq, l, r } = &x.kind
        {
            for s in &t.body.stmts[..n - 1] {
                self.stmt(s, None);
            }
            let a = self.expr_any(l);
            let b = self.expr_any(r);
            if may_mutate(r) && self.local_reg(l).is_some() {
                // Not reached in practice: an assignment inside the right side of a test's `==`.
            }
            self.emit(
                x.pos,
                Op::TestEq {
                    dst: ret,
                    a: a & !TAKE,
                    b: b & !TAKE,
                },
            );
        } else {
            self.block(&t.body, Some(ret));
        }
        self.pop(m);
        self.finish(t.pos);
        self.end_func()
    }

    /// Ends a const or test body: `?` failures and `return` leave with their value directly.
    fn finish(&mut self, pos: Pos) {
        let exits = std::mem::take(&mut self.f().exits);
        for j in exits {
            self.patch(j);
        }
        let ret = self.f().ret;
        self.emit(pos, Op::Ret { r: ret, line: 0 });
    }

    // ---- statements ----

    /// Compiles statements; with dst, the block's value (or unit) goes there.
    fn block(&mut self, b: &Block, dst: Option<Reg>) {
        let n = b.stmts.len();
        for (i, s) in b.stmts.iter().enumerate() {
            let last = i + 1 == n;
            self.stmt(s, if last { dst } else { None });
        }
        if let Some(d) = dst
            && !matches!(b.stmts.last(), Some(Stmt::Expr { .. }))
        {
            self.emit(b.pos, Op::Unit { dst: d });
        }
    }

    fn stmt(&mut self, s: &Stmt, keep: Option<Reg>) {
        match s {
            Stmt::Let {
                pos, pat, x, mutable, ..
            } => {
                if let PatKind::Bind(name) = &pat.kind {
                    // The new name is not in scope in its own value.
                    let r = self.alloc();
                    let m = self.mark();
                    self.expr_to(x, r);
                    self.reset(m);
                    if name != "_" && name != "result" && !crate::compiler::is_snake(name) {
                        let o = self.owner();
                        self.c.err_at(
                            pat.pos,
                            &o,
                            "E-NAME-CASE",
                            &format!("rename to `{}`", crate::compiler::to_snake(name)),
                            format!("variable `{name}` must be snake_case"),
                        );
                    }
                    self.bind(name, r, *mutable);
                    return;
                }
                if self.heap_pop_let(pat, x) {
                    return;
                }
                let tmp = self.alloc();
                let m = self.mark();
                self.expr_to(x, tmp);
                self.reset(m);
                let at = self.here() as usize;
                self.pattern_or_fail(
                    *pos,
                    tmp,
                    pat,
                    "value does not match the `let` pattern",
                    "E-RT-LET-PATTERN",
                );
                if matches!(self.f().proto.code.get(at), Some(Op::CheckTag { .. }))
                    && let Some(c) = self.f().prov.as_ref().and_then(|p| p.lets.get(&x.id).copied())
                {
                    self.prov_site(c, at as u32);
                }
            }
            Stmt::Assign { pos, target, x, op } => {
                let m = self.mark();
                self.assign(*pos, target, x, *op);
                self.reset(m);
            }
            Stmt::Expr { x, .. } => {
                let m = self.mark();
                match keep {
                    Some(d) => self.expr_to(x, d),
                    None => self.discard(x),
                }
                self.reset(m);
            }
        }
    }

    /// `let Pair(p, v) = h.pop()` with names or `_` for p and v, where h is a var holding a Heap and pop
    /// is the builtin: one `HeapPop` writes both names, so the Pair is never built.
    fn heap_pop_let(&mut self, pat: &Pattern, x: &Expr) -> bool {
        let PatKind::Ctor { name, args: parts } = &pat.kind else {
            return false;
        };
        let ExprKind::Call { func, args, method } = &x.kind else {
            return false;
        };
        let builtin = *method || (self.lookup_local("pop").is_none() && !self.is_capturable("pop"));
        if name != "Pair"
            || self.c.ctor(name).map(|c| c.id) != Some(crate::compiler::PAIR_ID)
            || parts.len() != 2
            || !parts.iter().all(|a| matches!(a.kind, PatKind::Wild | PatKind::Bind(_)))
            || func.ident() != Some("pop")
            || !builtin
            || self.c.def("pop").is_some()
            || args.len() != 1
            || self.ty_name(&args[0]).as_deref() != Some("Heap")
            || !args[0]
                .ident()
                .and_then(|n| self.lookup_local(n))
                .is_some_and(|l| l.mutable && l.enum_of.is_none())
        {
            return false;
        }
        let h = self.local_reg(&args[0]).unwrap();
        let regs: Vec<Reg> = parts
            .iter()
            .map(|a| match &a.kind {
                PatKind::Bind(n) => self.declare(a.pos, n, false),
                _ => self.alloc(),
            })
            .collect();
        let at = self.emit(
            x.pos,
            Op::HeapPop {
                p: regs[0],
                v: regs[1],
                h,
            },
        );
        if let Some(t) = self.c.ty_at(x)
            && !self.c.ty.is_var(t)
            && self.c.ty.nargs(t) == 2
        {
            for (k, &r) in regs.iter().enumerate() {
                let s = self.c.ty.scalar(self.c.ty.arg(t, k));
                self.note_reg_kind(at, r, s);
            }
        }
        true
    }

    /// Compiles e for its effects only.
    fn discard(&mut self, e: &Expr) {
        match &e.kind {
            ExprKind::If { conds, thens, els } => self.if_expr(e.pos, conds, thens, els.as_ref(), None),
            ExprKind::Match { scrut, arms } => self.match_expr(e, scrut, arms, None),
            ExprKind::Block(b) => {
                let m = self.push();
                self.block(b, None);
                self.pop(m);
            }
            ExprKind::For { pats, iter, body } => self.for_expr(e.pos, pats, iter, body),
            ExprKind::While { cond, body } => self.while_expr(e.pos, cond, body),
            ExprKind::Break | ExprKind::Continue => self.jump_out(e),
            _ => {
                let t = self.alloc();
                self.expr_to(e, t);
            }
        }
    }

    /// The var behind an assignable place (x, x[i], x[i][j]) and its index expressions.
    fn place_root<'e>(&mut self, mut e: &'e Expr, what: &str) -> Option<(Local, Vec<&'e Expr>)> {
        let mut idxs = vec![];
        loop {
            match &e.kind {
                ExprKind::Index { x, idx } => {
                    idxs.insert(0, &**idx);
                    e = x;
                }
                ExprKind::Ident(name) => {
                    let Some(l) = self.lookup_local(name) else {
                        if self.lookup_capture(name).is_some() {
                            self.err(
                                e.pos,
                                "E-MUT-CAPTURED",
                                "",
                                format!("`{name}` is captured by this fn and cannot be {what}"),
                            );
                        } else {
                            self.err(
                                e.pos,
                                "E-MUT-NOT-VAR",
                                "",
                                format!("`{name}` is not a local variable and cannot be {what}"),
                            );
                        }
                        return None;
                    };
                    if !l.mutable {
                        self.err(
                            e.pos,
                            "E-MUT-NOT-VAR",
                            &format!("declare it with `var {name} = ...`"),
                            format!("`{name}` is bound with `let` and cannot be {what}"),
                        );
                        return None;
                    }
                    return Some((l, idxs));
                }
                ExprKind::Field { name, .. } => {
                    self.err(
                        e.pos,
                        "E-MUT-FIELD",
                        &format!("use `x = x with {{ {name}: ... }}`"),
                        format!("records are immutable; field `{name}` cannot be {what}"),
                    );
                    return None;
                }
                _ => {
                    self.err(
                        e.pos,
                        "E-MUT-NOT-VAR",
                        "",
                        format!("only a `var` (or an element of one) can be {what}"),
                    );
                    return None;
                }
            }
        }
    }

    fn assign(&mut self, pos: Pos, target: &Expr, x: &Expr, op: Option<BinOp>) {
        let Some((l, idxs)) = self.place_root(target, "assigned") else {
            return;
        };
        if idxs.is_empty() {
            match op {
                None => {
                    if writes_last(x) {
                        self.expr_to(x, l.reg);
                    } else {
                        let t = self.alloc();
                        self.expr_to(x, t);
                        self.emit(
                            pos,
                            Op::Move {
                                dst: l.reg,
                                src: t | TAKE,
                            },
                        );
                    }
                }
                Some(op) => self.binary_to(pos, op, target, x, l.reg),
            }
            return;
        }
        if op.is_none() && idxs.len() == 1 {
            let i = self.expr_any(idxs[0]);
            let i = if may_mutate(x) && i & TAKE == 0 {
                self.copy_to_temp(pos, i)
            } else {
                i
            };
            let v = self.expr_any(x);
            self.emit(
                pos,
                Op::SetIndex {
                    root: l.reg,
                    i: i & !TAKE,
                    v,
                },
            );
            return;
        }
        if let (Some(op), [ix], ExprKind::Index { x: root, .. }) = (op, idxs.as_slice(), &target.kind) {
            // `g[p] op= v` on a Grid and `xs[i] op= v` on a List: the index once, the element read as
            // `g[p]` reads it, then set as `g[p] = w` sets it (so as fast as writing that out).
            let ty = self.ty_name(root);
            let grid = ty.as_deref() == Some("Grid");
            if grid || (ty.as_deref() == Some("List") && self.scalar(ix) == Scalar::Int) {
                let i = self.alloc();
                self.expr_to(ix, i);
                let old = self.alloc();
                if grid {
                    let f = GridFn::At;
                    let (a, b, c, d) = (l.reg, i, NO_REG, NO_REG);
                    self.emit(
                        pos,
                        Op::Grid {
                            f,
                            dst: old,
                            a,
                            b,
                            c,
                            d,
                        },
                    );
                } else {
                    self.emit(pos, Op::IndexL { dst: old, x: l.reg, i });
                }
                self.note_kind(self.scalar(target), old);
                let r = self.expr_any(x);
                let dst = self.alloc();
                if !self.pos_arith(pos, op, target, old, r, dst) {
                    self.binop_regs(pos, op, self.scalar(target), self.scalar(x), old, r, dst);
                }
                self.note_kind(self.scalar(target), dst);
                self.emit(
                    pos,
                    Op::SetIndex {
                        root: l.reg,
                        i,
                        v: dst | TAKE,
                    },
                );
                return;
            }
        }
        let n = idxs.len();
        let mut path = vec![];
        for ix in &idxs {
            let r = self.alloc();
            self.expr_to(ix, r);
            path.push(r);
        }
        let v = match op {
            None => self.expr_any(x),
            Some(op) => {
                // The old element, read through the same evaluated indexes.
                let mut cur = l.reg;
                for &p in &path {
                    let t = self.alloc();
                    self.emit(pos, Op::Index { dst: t, x: cur, i: p });
                    cur = t;
                }
                let r = self.expr_any(x);
                let dst = self.alloc();
                if !self.pos_arith(pos, op, target, cur, r, dst) {
                    self.binop_regs(pos, op, self.scalar(target), self.scalar(x), cur, r, dst);
                }
                dst | TAKE
            }
        };
        let b = builtins::lookup("__set_index").unwrap() as u32;
        let spec = MutSpec {
            b,
            root: l.reg,
            path: path[..n - 1].to_vec(),
            args: vec![path[n - 1], v],
        };
        let f = &mut self.f().proto;
        f.muts.push(spec);
        let si = (f.muts.len() - 1) as u32;
        let d = self.alloc();
        self.emit(pos, Op::Mut { dst: d, spec: si });
    }

    fn copy_to_temp(&mut self, pos: Pos, r: Reg) -> Reg {
        let t = self.alloc();
        self.emit(pos, Op::Move { dst: t, src: r });
        t | TAKE
    }

    // ---- patterns ----

    fn pattern_or_fail(&mut self, pos: Pos, slot: Reg, pat: &Pattern, msg: &str, code: &str) {
        let fi = self.fail_idx(msg, code);
        let mut fails = vec![];
        self.f().pat_fail = Some(fi);
        self.pattern(slot, pat, &mut fails);
        self.f().pat_fail = None;
        if !fails.is_empty() {
            let skip = self.emit(pos, Op::Jmp { t: 0 });
            for j in fails {
                self.patch(j);
            }
            self.emit(pos, Op::Fail { fail: fi });
            self.patch(skip);
        }
    }

    /// Tests the value in slot against pat, binding names; failed tests append jumps to fails.
    fn pattern(&mut self, slot: Reg, pat: &Pattern, fails: &mut Vec<usize>) {
        match &pat.kind {
            PatKind::Wild => {}
            PatKind::Bind(name) => {
                let r = self.declare(pat.pos, name, false);
                self.emit(pat.pos, Op::Move { dst: r, src: slot });
            }
            PatKind::Lit(x) => {
                let j = match &x.kind {
                    ExprKind::Int(v) if *v == *v as i32 as i64 && !self.lit_retyped(x) => self.emit(
                        pat.pos,
                        Op::JmpCmpIK {
                            op: BinOp::Eq,
                            a: slot,
                            k: *v as i32,
                            t: 0,
                        },
                    ),
                    ExprKind::Text(_) => {
                        let r = self.expr_any(x) & !TAKE;
                        self.emit(
                            pat.pos,
                            Op::JmpEqT {
                                neg: false,
                                a: slot,
                                b: r,
                                t: 0,
                            },
                        )
                    }
                    _ => {
                        let r = self.expr_any(x) & !TAKE;
                        self.emit(
                            pat.pos,
                            Op::JmpCmp {
                                op: BinOp::Eq,
                                a: slot,
                                b: r,
                                t: 0,
                            },
                        )
                    }
                };
                fails.push(j);
            }
            PatKind::Text(parts) => {
                let mut tp = TextPat {
                    lits: vec![String::new()],
                    slots: vec![],
                };
                for part in parts {
                    match &part.kind {
                        PatKind::Lit(x) => {
                            if let ExprKind::Text(s) = &x.kind {
                                tp.lits.last_mut().unwrap().push_str(s);
                            }
                        }
                        PatKind::Bind(n) => {
                            let r = self.declare(part.pos, n, false);
                            tp.slots.push(r);
                            tp.lits.push(String::new());
                        }
                        _ => {
                            tp.slots.push(NO_REG);
                            tp.lits.push(String::new());
                        }
                    }
                }
                let f = &mut self.f().proto;
                f.text_pats.push(tp);
                let pi = (f.text_pats.len() - 1) as u32;
                fails.push(self.emit(pat.pos, Op::TextPat { r: slot, pat: pi, t: 0 }));
            }
            PatKind::Ctor { name, args } => {
                let trusted = self.f().trust_tag;
                self.f().trust_tag = false;
                let Some(ci) = self.c.ctor(name).cloned() else {
                    self.err(pat.pos, "E-NAME-UNDEFINED", "", format!("unknown constructor `{name}`"));
                    return;
                };
                if args.len() != ci.fields.len() && !(args.is_empty() && ci.is_record) {
                    self.err(
                        pat.pos,
                        "E-ARITY",
                        "",
                        format!(
                            "constructor `{name}` has {} fields, pattern gives {}",
                            ci.fields.len(),
                            args.len()
                        ),
                    );
                    return;
                }
                if !(ci.is_record || trusted) {
                    match self.f().pat_fail {
                        Some(fi) => {
                            self.emit(
                                pat.pos,
                                Op::CheckTag {
                                    r: slot,
                                    tag: ci.id,
                                    fail: fi,
                                },
                            );
                        }
                        None => fails.push(self.emit(
                            pat.pos,
                            Op::JmpNotTag {
                                r: slot,
                                tag: ci.id,
                                t: 0,
                            },
                        )),
                    }
                }
                for (i, a) in args.iter().enumerate() {
                    match &a.kind {
                        PatKind::Wild => {}
                        PatKind::Bind(n) => {
                            let r = self.declare(a.pos, n, false);
                            self.emit(
                                a.pos,
                                Op::FieldAt {
                                    dst: r,
                                    x: slot,
                                    i: i as u32,
                                },
                            );
                        }
                        _ => {
                            let t = self.alloc();
                            self.emit(
                                a.pos,
                                Op::FieldAt {
                                    dst: t,
                                    x: slot,
                                    i: i as u32,
                                },
                            );
                            self.pattern(t, a, fails);
                        }
                    }
                }
            }
        }
    }

    // ---- expressions ----

    /// A register holding e's value: a local's own register, or a temporary (with the TAKE bit).
    fn expr_any(&mut self, e: &Expr) -> Reg {
        if let ExprKind::Ident(name) = &e.kind
            && let Some(l) = self.lookup_local(name)
            && l.enum_of.is_none()
        {
            return l.reg;
        }
        let t = self.alloc();
        self.expr_to(e, t);
        t | TAKE
    }

    /// Operands for an instruction that reads several expressions, evaluated left to right. A local
    /// read by an earlier operand is copied first when a later one may assign it.
    fn operands(&mut self, es: &[&Expr]) -> Vec<Reg> {
        let mut out = Vec::with_capacity(es.len());
        for (i, e) in es.iter().enumerate() {
            let mut r = self.expr_any(e);
            if r & TAKE == 0 && es[i + 1..].iter().any(|x| may_mutate(x)) {
                r = self.copy_to_temp(e.pos, r);
            }
            out.push(r);
        }
        out
    }

    fn expr_to(&mut self, e: &Expr, dst: Reg) {
        self.expr_to_raw(e, dst);
        self.note_kind(self.scalar(e), dst);
    }

    /// For the native tier: the instruction just emitted, if it wrote dst, has the static kind s.
    fn note_kind(&mut self, s: Scalar, dst: Reg) {
        let p = &self.f().proto;
        if let Some(i) = p.code.len().checked_sub(1)
            && crate::bytecode::dst_of(&p.code[i]) == Some(dst & !TAKE)
        {
            self.note_reg_kind(i, dst, s);
        }
    }

    /// For the native tier: instruction i leaves register r holding a value of static kind s.
    fn note_reg_kind(&mut self, i: usize, r: Reg, s: Scalar) {
        let kind = match s {
            Scalar::Int => Kind::Int,
            Scalar::Float => Kind::Float,
            Scalar::Bool => Kind::Bool,
            _ => return,
        };
        self.f().proto.dst_kinds.push((i as u32, r & !TAKE, kind));
    }

    /// The static kinds of a `for` loop's variables over iter, one or two of them (`for i, x in xs`).
    fn loop_kinds(&self, iter: &Expr, two: bool) -> (Scalar, Scalar) {
        let Some(t) = self.c.ty_at(iter) else {
            return (Scalar::Any, Scalar::Any);
        };
        if self.c.ty.is_var(t) || self.c.ty.is_rigid(t) {
            return (Scalar::Any, Scalar::Any);
        }
        let elem = || {
            if self.c.ty.nargs(t) > 0 {
                self.c.ty.scalar(self.c.ty.arg(t, 0))
            } else {
                Scalar::Any
            }
        };
        match (self.c.ty.name(t), two) {
            ("List", false) => (elem(), Scalar::Any),
            ("List", true) => (Scalar::Int, elem()),
            ("Range", false) => (Scalar::Int, Scalar::Any),
            ("Range", true) => (Scalar::Int, Scalar::Int),
            ("Grid", true) => (Scalar::Any, elem()),
            _ => (Scalar::Any, Scalar::Any),
        }
    }

    fn expr_to_raw(&mut self, e: &Expr, dst: Reg) {
        match &e.kind {
            ExprKind::Int(v) if self.lit_retyped(e) => {
                // An Int literal of type `T: Num`, in T's Float or Frac instantiation.
                let x = if self.is_frac(e) {
                    crate::frac::mk(*v, 1)
                } else {
                    Value::Float(*v as f64)
                };
                let k = self.const_idx(x);
                self.emit(e.pos, Op::Const { dst, k });
            }
            ExprKind::Int(v) => {
                if *v == *v as i32 as i64 {
                    self.emit(e.pos, Op::IntK { dst, v: *v as i32 });
                } else {
                    let k = self.const_idx(Value::Int(*v));
                    self.emit(e.pos, Op::Const { dst, k });
                }
            }
            ExprKind::Float(v) => {
                let k = self.const_idx(Value::Float(*v));
                self.emit(e.pos, Op::Const { dst, k });
            }
            ExprKind::Text(s) => {
                let k = self.const_idx(Value::text(s));
                self.emit(e.pos, Op::Const { dst, k });
            }
            ExprKind::Bool(v) => {
                self.emit(e.pos, Op::Bool { dst, v: *v });
            }
            ExprKind::Ident(name) => self.ident_to(e, name, dst),
            ExprKind::List(_) | ExprKind::Call { .. } | ExprKind::Record { .. } if self.const_lit(e, dst) => {}
            ExprKind::List(elems) => {
                let start = self.alloc_n(elems.len() as u32);
                for (i, x) in elems.iter().enumerate() {
                    let m = self.mark();
                    self.expr_to(x, start + i as u32);
                    self.reset(m);
                }
                self.emit(
                    e.pos,
                    Op::List {
                        dst,
                        start,
                        n: elems.len() as u32,
                    },
                );
            }
            ExprKind::Record { ty, fields } => self.record_lit(e.pos, ty, fields, dst),
            ExprKind::Call { func, args, method } => {
                self.call(e, func, args, *method, dst);
                self.prov_call(e);
            }
            ExprKind::Field { x, name } => {
                // An inlined `enumerate` loop's Pair is never built for its fields.
                if let Some(id) = x.ident()
                    && let Some(l) = self.lookup_local(id)
                    && let Some(count) = l.enum_of
                    && (name == "first" || name == "second")
                {
                    if name == "first" {
                        self.emit(e.pos, Op::SubIK { dst, a: count, k: 1 });
                    } else {
                        self.emit(e.pos, Op::Move { dst, src: l.reg });
                    }
                    return;
                }
                if let Some(tn) = self.ty_name(x)
                    && let Some(&ci) = self.c.records.get(&tn)
                    && self.c.ctors[ci as usize].ty == tn
                    && let Some(i) = self.c.ctors[ci as usize].fields.iter().position(|f| f == name)
                {
                    let xr = self.expr_any(x) & !TAKE;
                    self.emit(
                        e.pos,
                        Op::FieldAt {
                            dst,
                            x: xr,
                            i: i as u32,
                        },
                    );
                    return;
                }
                let xr = self.expr_any(x) & !TAKE;
                let field = self.field_ids.get(name).copied().unwrap_or(u32::MAX);
                if field == u32::MAX {
                    // A field no constructor has: the checker reported it.
                    self.emit(e.pos, Op::Unit { dst });
                    return;
                }
                self.emit(e.pos, Op::Field { dst, x: xr, field });
            }
            ExprKind::Index { x, idx } => {
                if self.ty_name(x).as_deref() == Some("Grid") {
                    let (g, r, c, _) = self.grid_operands(x, idx, None);
                    self.emit(
                        e.pos,
                        Op::Grid {
                            f: GridFn::At,
                            dst,
                            a: g,
                            b: r,
                            c,
                            d: NO_REG,
                        },
                    );
                    return;
                }
                let typed = self.ty_name(x).as_deref() == Some("List") && self.scalar(idx) == Scalar::Int;
                if typed
                    && let Some(name) = x.ident()
                    && self.lookup_local(name).is_none()
                    && !self.is_capturable(name)
                    && let Some(v) = self.const_lists.get(name).cloned()
                {
                    let k = self.const_list_idx(v);
                    let i = self.expr_any(idx) & !TAKE;
                    self.emit(e.pos, Op::IndexK { dst, k, i });
                    return;
                }
                let ops = self.operands(&[x, idx]);
                let (xr, ir) = (ops[0] & !TAKE, ops[1] & !TAKE);
                if typed {
                    self.emit(e.pos, Op::IndexL { dst, x: xr, i: ir });
                } else {
                    self.emit(e.pos, Op::Index { dst, x: xr, i: ir });
                }
            }
            ExprKind::Unary { op, x } => {
                let a = self.expr_any(x) & !TAKE;
                match op {
                    UnOp::Not => self.emit(e.pos, Op::Not { dst, a }),
                    UnOp::Neg => self.emit(e.pos, Op::Neg { dst, a }),
                    UnOp::BitNot => self.emit(e.pos, Op::BitNot { dst, a }),
                };
            }
            ExprKind::Binary { op, l, r } => self.binary_to(e.pos, *op, l, r, dst),
            ExprKind::Range { lo, hi, inclusive } => {
                let ops = self.operands(&[lo, hi]);
                self.emit(
                    e.pos,
                    Op::Range {
                        dst,
                        lo: ops[0] & !TAKE,
                        hi: ops[1] & !TAKE,
                        incl: *inclusive,
                    },
                );
            }
            ExprKind::If { conds, thens, els } => self.if_expr(e.pos, conds, thens, els.as_ref(), Some(dst)),
            ExprKind::Match { scrut, arms } => self.match_expr(e, scrut, arms, Some(dst)),
            ExprKind::Block(b) => {
                let m = self.push();
                self.block(b, Some(dst));
                self.pop(m);
            }
            ExprKind::For { pats, iter, body } => {
                self.for_expr(e.pos, pats, iter, body);
                self.emit(e.pos, Op::Unit { dst });
            }
            ExprKind::While { cond, body } => {
                self.while_expr(e.pos, cond, body);
                self.emit(e.pos, Op::Unit { dst });
            }
            ExprKind::Break | ExprKind::Continue => self.jump_out(e),
            ExprKind::Lambda { params, body } => self.lambda(e.pos, params, body, dst),
            ExprKind::With { x, fields } => {
                let xr = self.expr_any(x);
                let xr = if xr & TAKE == 0 && fields.iter().any(|f| may_mutate(&f.x)) {
                    self.copy_to_temp(e.pos, xr)
                } else {
                    xr
                };
                let start = self.alloc_n(fields.len() as u32);
                for (i, f) in fields.iter().enumerate() {
                    let m = self.mark();
                    self.expr_to(&f.x, start + i as u32);
                    self.reset(m);
                }
                let spec = WithSpec {
                    fields: fields.iter().map(|f| f.name.clone()).collect(),
                    start,
                };
                let p = &mut self.f().proto;
                p.withs.push(spec);
                let si = (p.withs.len() - 1) as u32;
                self.emit(
                    e.pos,
                    Op::With {
                        dst,
                        x: xr & !TAKE,
                        spec: si,
                    },
                );
            }
            ExprKind::Try(x) => {
                let xr = self.expr_any(x) & !TAKE;
                let ret = self.f().ret;
                let j = self.emit(e.pos, Op::Try { dst, x: xr, ret, t: 0 });
                self.f().exits.push(j);
            }
            ExprKind::Return(x) => {
                let ret = self.f().ret;
                self.expr_to(x, ret);
                let j = self.emit(e.pos, Op::Jmp { t: 0 });
                self.f().exits.push(j);
            }
        }
    }

    fn ident_to(&mut self, e: &Expr, name: &str, dst: Reg) {
        if let Some(l) = self.lookup_local(name) {
            if let Some(count) = l.enum_of {
                let s = self.alloc_n(2);
                self.emit(e.pos, Op::SubIK { dst: s, a: count, k: 1 });
                self.emit(e.pos, Op::Move { dst: s + 1, src: l.reg });
                self.emit(
                    e.pos,
                    Op::Data {
                        dst,
                        ctor: PAIR_ID,
                        start: s,
                        n: 2,
                    },
                );
                return;
            }
            if l.reg != dst {
                self.emit(e.pos, Op::Move { dst, src: l.reg });
                let pc = self.here() - 1;
                self.may_move(e, pc, 0);
            }
            return;
        }
        if let Some(ci) = self.lookup_capture(name) {
            self.emit(e.pos, Op::Cap { dst, i: ci });
            return;
        }
        if let Some(&gi) = self.c.globals.get(name) {
            self.emit(e.pos, Op::Global { dst, g: gi as u32 });
            return;
        }
        if let Some(d) = self.c.def(name) {
            let effs = d.effects.clone();
            self.check_effects(e.pos, name, &effs);
            let di = self.def_proto(name, e.id);
            self.emit(e.pos, Op::Func { dst, proto: di });
            return;
        }
        if let Some(ci) = self.c.ctor(name).cloned() {
            if ci.fields.is_empty() {
                let k = self.const_tag(ci.id);
                self.emit(e.pos, Op::Const { dst, k });
            } else {
                self.err(
                    e.pos,
                    "E-CTOR-VALUE",
                    &format!("wrap it: `fn(x) => {name}(x)`"),
                    format!(
                        "constructor `{name}` takes {} fields and cannot be used as a value",
                        ci.fields.len()
                    ),
                );
            }
            return;
        }
        if let Some(b) = builtins::public(name) {
            if b.mutates {
                self.err(
                    e.pos,
                    "E-MUT-VALUE",
                    "",
                    format!("`{name}` mutates a var and cannot be used as a value"),
                );
            }
            if !b.effect.is_empty() {
                self.check_effects(e.pos, name, &[b.effect.to_string()]);
            }
            let mut bi = builtins::lookup(name).unwrap();
            if (name == "sum" || name == "product")
                && let Some(t) = self.c.ty_at(e)
                && self.c.ty.name(t) == "Fn"
            {
                let n = self.c.ty.nargs(t);
                let r = self.c.ty.arg(t, n - 1);
                if name == "sum" && self.c.ty.scalar(r) == Scalar::Float {
                    bi = builtins::lookup("__fsum").unwrap();
                } else if !self.c.ty.is_rigid(r) && self.c.ty.name(r) == "Frac" {
                    bi = builtins::lookup(&format!("__q{name}")).unwrap();
                }
            }
            self.emit(e.pos, Op::BuiltinV { dst, b: bi as u32 });
            return;
        }
        self.undefined(e.pos, name);
    }

    fn const_tag(&mut self, id: u32) -> u32 {
        let p = &mut self.f().proto;
        for (i, k) in p.consts.iter().enumerate() {
            if let Value::Tag(t) = k
                && *t == id
            {
                return i as u32;
            }
        }
        p.consts.push(Value::Tag(id));
        (p.consts.len() - 1) as u32
    }

    /// The proto a call or use (expression id) of def name runs: for a def with `T: Num` parameters,
    /// the instantiation for the types the use gives them (Int when they stay unknown), compiled after
    /// the rest.
    fn def_proto(&mut self, name: &str, id: u32) -> u32 {
        let di = self.def_protos[name];
        let Some(nums) = self.c.inst.get(&id).cloned() else {
            return di;
        };
        let ty = &self.c.ty;
        let types: Vec<crate::types::Ty> = nums
            .iter()
            .map(|&t| {
                if ty.is(t, "Float") || ty.is(t, "Frac") {
                    ty.prune(t)
                } else {
                    crate::types::INT
                }
            })
            .collect();
        if types.iter().all(|&t| t == crate::types::INT) {
            return di;
        }
        let names: Vec<&str> = types.iter().map(|&t| ty.name(t)).collect();
        let key = format!("{name}[{}]", names.join(", "));
        if let Some(&p) = self.insts.get(&key) {
            return p;
        }
        let idx = self.protos.len() as u32;
        self.protos.push(Proto::default());
        self.insts.insert(key, idx);
        let d = self.c.def(name).expect("a def");
        self.inst_queue.push_back((d, idx, types));
        idx
    }

    /// Whether e, an Int literal, has type Float or Frac: a `T: Num` in that instantiation.
    fn lit_retyped(&self, e: &Expr) -> bool {
        matches!(self.ty_name(e).as_deref(), Some("Float" | "Frac"))
    }

    fn undefined(&mut self, pos: Pos, name: &str) {
        let mut cands: Vec<String> = vec![];
        for f in &self.fs {
            for s in &f.scopes {
                cands.extend(s.keys().cloned());
            }
        }
        cands.extend(self.c.defs.keys().cloned());
        cands.extend(self.c.globals.keys().cloned());
        cands.extend(self.c.ctor_idx.keys().cloned());
        cands.extend(builtins::public_names().map(|s| s.to_string()));
        let best = closest(name, &mut cands);
        let mut fix = foreign_hint(name).to_string();
        if fix.is_empty() && !best.is_empty() {
            fix = format!("did you mean `{best}`?");
        }
        self.err(pos, "E-NAME-UNDEFINED", &fix, format!("`{name}` is not defined"));
    }

    fn check_effects(&mut self, pos: Pos, callee: &str, needed: &[String]) {
        for e in needed {
            let f = self.fs.last().unwrap();
            match &f.effects {
                Some(es) if es.contains(e) => continue,
                None => {
                    self.err(
                        pos,
                        "E-EFFECT-UNDECLARED",
                        "",
                        format!("`{callee}` needs effect {e}, but constants and tests must be pure"),
                    );
                }
                Some(_) => {
                    let o = self.owner();
                    self.err(
                        pos,
                        "E-EFFECT-UNDECLARED",
                        &format!("add `effects [{e}]` to `{o}`"),
                        format!("call to `{callee}` needs effect {e}, which `{o}` does not declare"),
                    );
                }
            }
        }
    }

    fn record_lit(&mut self, pos: Pos, ty: &str, fields: &[FieldInit], dst: Reg) {
        let Some(&ci) = self.c.records.get(ty) else {
            if self.c.ctor(ty).is_some() {
                self.err(
                    pos,
                    "E-RECORD-SYNTAX",
                    &format!("use `{ty}(...)`"),
                    format!("`{ty}` is a union constructor; braces are for records"),
                );
            } else {
                self.err(pos, "E-NAME-UNDEFINED", "", format!("unknown record type `{ty}`"));
            }
            return;
        };
        let names = self.c.ctors[ci as usize].fields.clone();
        let mut given: HashMap<&str, &Expr> = HashMap::new();
        for f in fields {
            if given.contains_key(f.name.as_str()) {
                self.err(
                    f.pos,
                    "E-RECORD-FIELD",
                    "",
                    format!("field `{}` is given twice", f.name),
                );
            }
            given.insert(&f.name, &f.x);
        }
        for f in fields {
            if !names.contains(&f.name) {
                self.err(
                    f.pos,
                    "E-RECORD-FIELD",
                    "",
                    format!("`{ty}` has no field `{}` (fields: {})", f.name, names.join(", ")),
                );
            }
        }
        let start = self.alloc_n(names.len() as u32);
        for (i, n) in names.iter().enumerate() {
            match given.get(n.as_str()) {
                Some(x) => {
                    let m = self.mark();
                    self.expr_to(x, start + i as u32);
                    self.reset(m);
                }
                None => {
                    self.err(pos, "E-RECORD-FIELD", "", format!("`{ty}` is missing field `{n}`"));
                    self.emit(pos, Op::Unit { dst: start + i as u32 });
                }
            }
        }
        self.emit(
            pos,
            Op::Data {
                dst,
                ctor: ci,
                start,
                n: names.len() as u32,
            },
        );
    }

    /// Evaluates the arguments into consecutive registers at the top of the frame.
    fn args_consecutive(&mut self, args: &[Expr]) -> Reg {
        let start = self.alloc_n(args.len() as u32);
        for (i, a) in args.iter().enumerate() {
            let m = self.mark();
            self.expr_to(a, start + i as u32);
            self.reset(m);
        }
        start
    }

    /// Evaluates a loop's source into dst. A loop only reads it, so moving a local there saves no copy.
    fn loop_source_to(&mut self, e: &Expr, dst: Reg) {
        let n = self.f().moves.len();
        self.expr_to(e, dst);
        if matches!(e.kind, ExprKind::Ident(_)) {
            self.f().moves.truncate(n);
        }
    }

    /// Records that operand slot of the instruction at pc reads e, for moves.rs to move if e is a local
    /// holding a collection and this is its last read: a copy into another local, an argument or an operand.
    fn may_move(&mut self, e: &Expr, pc: u32, slot: u8) {
        let ExprKind::Ident(name) = &e.kind else { return };
        let Some(l) = self.lookup_local(name) else { return };
        if l.enum_of.is_some() {
            return;
        }
        // Only a collection can be copied on write; moving anything else saves nothing and costs a store.
        let copyable = match self.ty_name(e).as_deref() {
            Some(n) => matches!(n, "List" | "Map" | "Set" | "Heap" | "Grid"),
            None => self.c.ty_at(e).is_some(),
        };
        if !copyable {
            return;
        }
        let reg = l.reg;
        self.f().moves.push(crate::moves::Cand { pc, slot, reg });
    }

    fn call(&mut self, e: &Expr, func: &Expr, args: &[Expr], method: bool, dst: Reg) {
        let Some(name) = func.ident() else {
            let f = self.expr_any(func);
            let f = if f & TAKE == 0 && args.iter().any(may_mutate) {
                self.copy_to_temp(e.pos, f)
            } else {
                f
            };
            let start = self.args_consecutive(args);
            self.emit(
                e.pos,
                Op::Call {
                    dst,
                    f: f & !TAKE,
                    start,
                    n: args.len() as u32,
                },
            );
            return;
        };
        // A local holding a function value shadows global names (not for method syntax).
        if !method {
            if let Some(l) = self.lookup_local(name) {
                let f = if args.iter().any(may_mutate) {
                    self.copy_to_temp(e.pos, l.reg)
                } else {
                    l.reg
                };
                let start = self.args_consecutive(args);
                self.emit(
                    e.pos,
                    Op::Call {
                        dst,
                        f: f & !TAKE,
                        start,
                        n: args.len() as u32,
                    },
                );
                return;
            }
            if self.fs.last().unwrap().cap_idx.contains_key(name) || self.is_capturable(name) {
                let ci = self.lookup_capture(name).unwrap();
                let f = self.alloc();
                self.emit(func.pos, Op::Cap { dst: f, i: ci });
                let start = self.args_consecutive(args);
                self.emit(
                    e.pos,
                    Op::Call {
                        dst,
                        f,
                        start,
                        n: args.len() as u32,
                    },
                );
                return;
            }
        }
        if let Some(d) = self.c.def(name) {
            if args.len() != d.params.len() {
                self.err(
                    e.pos,
                    "E-ARITY",
                    &crate::hints::hidden_builtin_fix(name),
                    format!("`{name}` takes {} arguments, got {}", d.params.len(), args.len()),
                );
            }
            let effs = d.effects.clone();
            self.check_effects(e.pos, name, &effs);
            let proto = self.def_proto(name, e.id);
            let start = self.args_consecutive(args);
            self.emit(e.pos, Op::CallDef { dst, proto, start });
            return;
        }
        if let Some(ci) = self.c.ctor(name).cloned() {
            if ci.id == crate::compiler::SOME_ID && args.len() == 1 {
                let x = self.expr_any(&args[0]);
                self.emit(e.pos, Op::Some { dst, x });
                return;
            }
            if args.len() != ci.fields.len() {
                self.err(
                    e.pos,
                    "E-ARITY",
                    "",
                    format!(
                        "constructor `{name}` takes {} fields, got {}",
                        ci.fields.len(),
                        args.len()
                    ),
                );
            }
            let start = self.args_consecutive(args);
            self.emit(
                e.pos,
                Op::Data {
                    dst,
                    ctor: ci.id,
                    start,
                    n: args.len() as u32,
                },
            );
            return;
        }
        if let Some(b) = builtins::public(name) {
            let (min, max) = (b.min as usize, b.max as usize);
            if args.len() < min || args.len() > max {
                let want = if min == max {
                    format!("{min}")
                } else {
                    format!("{min} to {max}")
                };
                let fix = if name == "range" && args.len() == 1 {
                    "for 0 up to n write `0..n` (or `range(0, n)` for a List)"
                } else {
                    ""
                };
                self.err(
                    e.pos,
                    "E-ARITY",
                    fix,
                    format!("`{name}` takes {want} arguments, got {}", args.len()),
                );
                return;
            }
            if !b.effect.is_empty() {
                self.check_effects(e.pos, name, &[b.effect.to_string()]);
            }
            let mut bi = builtins::lookup(name).unwrap();
            if b.mutates {
                let Some((l, idxs)) = self.place_root(&args[0], &format!("changed by `{name}`")) else {
                    return;
                };
                let mut path = vec![];
                for ix in &idxs {
                    let r = self.alloc();
                    self.expr_to(ix, r);
                    path.push(r);
                }
                let mut av = vec![];
                for a in &args[1..] {
                    let r = self.expr_any(a);
                    let r = if r & TAKE == 0 && (r == l.reg) {
                        self.copy_to_temp(a.pos, r)
                    } else {
                        r
                    };
                    av.push(r);
                }
                let p = &mut self.f().proto;
                p.muts.push(MutSpec {
                    b: bi as u32,
                    root: l.reg,
                    path,
                    args: av,
                });
                let spec = (p.muts.len() - 1) as u32;
                let pc = self.emit(e.pos, Op::Mut { dst, spec }) as u32;
                for (i, a) in args[1..].iter().enumerate() {
                    self.may_move(a, pc, i as u8);
                }
                return;
            }
            if self.inline_ho(e, name, args, dst) || self.grid_call(e.pos, name, args, dst) {
                return;
            }
            if name == "pair" {
                // The Pair constructor, which the native tier builds in place (dijkstra's steps are Pairs).
                let start = self.args_consecutive(args);
                self.emit(
                    e.pos,
                    Op::Data {
                        dst,
                        ctor: PAIR_ID,
                        start,
                        n: 2,
                    },
                );
                return;
            }
            if name == "sum" && self.scalar(e) == Scalar::Float {
                bi = builtins::lookup("__fsum").unwrap();
            }
            if (name == "length" || name == "is_empty") && self.ty_name(&args[0]).as_deref() == Some("Heap") {
                bi = builtins::lookup(&format!("__heap_{name}")).unwrap();
            }
            if (name == "sum" || name == "product") && self.is_frac(e) {
                bi = builtins::lookup(&format!("__q{name}")).unwrap();
            }
            if name == "bfs" && self.bfs_many(e, &args[0]) {
                bi = builtins::lookup("__bfs_many").unwrap();
            }
            if (name == "shortest" || name == "dijkstra") && self.shortest_many(&args[0], &args[1]) {
                bi = builtins::lookup(&format!("__{name}_many")).unwrap();
            }
            if args.len() > 3 {
                // CallB holds three operands; more go through a call of the builtin as a value.
                let f = self.alloc();
                self.emit(e.pos, Op::BuiltinV { dst: f, b: bi as u32 });
                let start = self.args_consecutive(args);
                self.emit(
                    e.pos,
                    Op::Call {
                        dst,
                        f,
                        start,
                        n: args.len() as u32,
                    },
                );
                return;
            }
            if name == "solve" && self.solve_maps(e) {
                bi = builtins::lookup("__solve_map").unwrap();
            }
            let refs: Vec<&Expr> = args.iter().collect();
            let ops = self.operands(&refs);
            let mut a = [NO_REG; 3];
            a[..ops.len()].copy_from_slice(&ops);
            let pc = self.emit(
                e.pos,
                Op::CallB {
                    dst,
                    b: bi as u16,
                    n: ops.len() as u8,
                    a,
                },
            ) as u32;
            for (i, x) in args.iter().enumerate() {
                self.may_move(x, pc, i as u8);
            }
            return;
        }
        if method {
            self.err(
                func.pos,
                "E-NAME-UNDEFINED",
                foreign_hint(name),
                format!("no function `{name}` for method call `.{name}(...)`"),
            );
            return;
        }
        self.undefined(func.pos, name);
    }

    /// Whether a `bfs` call starts from a List or Set of states rather than one state: the checker gave
    /// its first argument a type other than the states'.
    fn bfs_many(&self, e: &Expr, a0: &Expr) -> bool {
        let (Some(r), Some(a)) = (self.c.ty_at(e), self.c.ty_at(a0)) else {
            return false;
        };
        if self.c.ty.name(r) != "Map" || self.c.ty.nargs(r) != 2 {
            return false;
        }
        !self.c.ty.same(a, self.c.ty.arg(r, 0))
    }

    /// Whether a `shortest` or `dijkstra` call starts from a List or Set of states: the checker gave its
    /// first argument a type other than the one `next` takes.
    fn shortest_many(&self, a0: &Expr, a1: &Expr) -> bool {
        let (Some(a), Some(f)) = (self.c.ty_at(a0), self.c.ty_at(a1)) else {
            return false;
        };
        let t = &self.c.ty;
        if t.name(f) != "Fn" || t.nargs(f) != 2 {
            return false;
        }
        !t.same(a, t.arg(f, 0))
    }

    /// Whether a `solve` call's rows are Maps: its result is an Option of a Map.
    fn solve_maps(&self, e: &Expr) -> bool {
        let Some(r) = self.c.ty_at(e) else {
            return false;
        };
        let ty = &self.c.ty;
        ty.name(r) == "Option" && ty.nargs(r) == 1 && ty.name(ty.arg(r, 0)) == "Map"
    }

    /// `x == None` (either way round): equality with a constructor without fields is a tag test.
    fn tag_comparison<'e>(&self, l: &'e Expr, r: &'e Expr) -> Option<(&'e Expr, u32)> {
        if let Some(ci) = self.nullary_ctor(r) {
            return Some((l, ci));
        }
        if let Some(ci) = self.nullary_ctor(l) {
            return Some((r, ci));
        }
        None
    }

    fn nullary_ctor(&self, e: &Expr) -> Option<u32> {
        let name = e.ident()?;
        if self.lookup_local(name).is_some()
            || self.is_capturable(name)
            || self.fs.last().unwrap().cap_idx.contains_key(name)
            || self.c.globals.contains_key(name)
            || self.c.defs.contains_key(name)
        {
            return None;
        }
        let ci = self.c.ctor(name)?;
        if ci.fields.is_empty() { Some(ci.id) } else { None }
    }

    fn binary_to(&mut self, pos: Pos, op: BinOp, l: &Expr, r: &Expr, dst: Reg) {
        match op {
            BinOp::And | BinOp::Or => {
                self.expr_to(l, dst);
                let j = if op == BinOp::And {
                    self.emit(pos, Op::JmpF { c: dst, t: 0 })
                } else {
                    self.emit(pos, Op::JmpT { c: dst, t: 0 })
                };
                self.expr_to(r, dst);
                self.patch(j);
                return;
            }
            BinOp::Eq | BinOp::Ne => {
                if let Some((x, tag)) = self.tag_comparison(l, r) {
                    let xr = self.expr_any(x) & !TAKE;
                    self.emit(pos, Op::TestTag { dst, r: xr, tag });
                    if op == BinOp::Ne {
                        self.emit(pos, Op::Not { dst, a: dst });
                    }
                    return;
                }
            }
            _ => {}
        }
        if op.is_bit()
            && let ExprKind::Int(k) = r.kind
            && k == k as i32 as i64
        {
            let a = self.expr_any(l) & !TAKE;
            self.emit(
                pos,
                Op::BitIK {
                    op,
                    dst,
                    a,
                    k: k as i32,
                },
            );
            return;
        }
        let (ls, rs) = (self.scalar(l), self.scalar(r));
        if ls == Scalar::Int && rs == Scalar::Int && op.is_arith() {
            if let ExprKind::Int(k) = r.kind
                && k == k as i32 as i64
            {
                let a = self.expr_any(l) & !TAKE;
                self.emit(pos, int_k(op, dst, a, k as i32));
                return;
            }
            if let ExprKind::Int(k) = l.kind
                && k == k as i32 as i64
                && matches!(op, BinOp::Add | BinOp::Mul)
            {
                let a = self.expr_any(r) & !TAKE;
                self.emit(pos, int_k(op, dst, a, k as i32));
                return;
            }
        }
        let ops = self.operands(&[l, r]);
        if self.pos_arith(pos, op, l, ops[0], ops[1], dst) {
            return;
        }
        self.binop_regs(pos, op, ls, rs, ops[0] & !TAKE, ops[1] & !TAKE, dst);
    }

    /// Emits `+` or `-` of two Pos values in registers a and b, when the checker proved l a Pos.
    fn pos_arith(&mut self, pos: Pos, op: BinOp, l: &Expr, a: Reg, b: Reg, dst: Reg) -> bool {
        if self.ty_name(l).as_deref() != Some("Pos") || !matches!(op, BinOp::Add | BinOp::Sub) {
            return false;
        }
        let (a, b, sub) = (a & !TAKE, b & !TAKE, op == BinOp::Sub);
        let f = if sub { GridFn::Sub } else { GridFn::Add };
        self.emit(
            pos,
            Op::Grid {
                f,
                dst,
                a,
                b,
                c: NO_REG,
                d: NO_REG,
            },
        );
        true
    }

    /// Compiles a call of get_or or contains on a value the checker proved a Grid to a Grid
    /// instruction, and reports whether it did.
    fn grid_call(&mut self, pos: Pos, name: &str, args: &[Expr], dst: Reg) -> bool {
        if !matches!((name, args.len()), ("get_or", 3) | ("contains", 2))
            || self.ty_name(&args[0]).as_deref() != Some("Grid")
        {
            return false;
        }
        let (g, r, c, d) = self.grid_operands(&args[0], &args[1], args.get(2));
        let f = if name == "contains" { GridFn::Has } else { GridFn::GetOr };
        self.emit(
            pos,
            Op::Grid {
                f,
                dst,
                a: g,
                b: r,
                c,
                d,
            },
        );
        true
    }

    /// The grid, position and default registers of a Grid instruction, evaluating g, the position and
    /// then d (NO_REG without one). A position written `Pos(r, c)` or `Pos { r: .., c: .. }` with Int
    /// fields gives its two registers, and builds no Pos; any other gives its register and NO_REG.
    fn grid_operands(&mut self, g: &Expr, p: &Expr, d: Option<&Expr>) -> (Reg, Reg, Reg, Reg) {
        let parts: Option<(&Expr, &Expr)> = match &p.kind {
            ExprKind::Call { func, args, .. } if func.ident() == Some("Pos") && args.len() == 2 => {
                Some((&args[0], &args[1]))
            }
            ExprKind::Record { ty, fields }
                if ty == "Pos" && fields.len() == 2 && fields[0].name == "r" && fields[1].name == "c" =>
            {
                Some((&fields[0].x, &fields[1].x))
            }
            _ => None,
        };
        let parts = parts.filter(|(r, c)| {
            self.scalar(r) == Scalar::Int && self.scalar(c) == Scalar::Int && self.lookup_local("Pos").is_none()
        });
        let mut es: Vec<&Expr> = vec![g];
        match parts {
            Some((r, c)) => es.extend([r, c]),
            None => es.push(p),
        }
        es.extend(d);
        let ops = self.operands(&es);
        let d = if d.is_some() {
            ops[ops.len() - 1] & !TAKE
        } else {
            NO_REG
        };
        let c = if parts.is_some() { ops[2] & !TAKE } else { NO_REG };
        (ops[0] & !TAKE, ops[1] & !TAKE, c, d)
    }

    /// Operator op on two registers, typed when both sides have the same known type.
    #[allow(clippy::too_many_arguments)]
    fn binop_regs(&mut self, pos: Pos, op: BinOp, ls: Scalar, rs: Scalar, a: Reg, b: Reg, dst: Reg) {
        let (a, b) = (a & !TAKE, b & !TAKE);
        if op.is_bit() {
            // The checker proved both sides Ints.
            self.emit(pos, Op::BitI { op, dst, a, b });
            return;
        }
        if ls == rs {
            let o = match (ls, op) {
                (Scalar::Int, BinOp::Add) => Some(Op::AddI { dst, a, b }),
                (Scalar::Int, BinOp::Sub) => Some(Op::SubI { dst, a, b }),
                (Scalar::Int, BinOp::Mul) => Some(Op::MulI { dst, a, b }),
                (Scalar::Int, BinOp::Div) => Some(Op::DivI { dst, a, b }),
                (Scalar::Int, BinOp::Mod) => Some(Op::ModI { dst, a, b }),
                (Scalar::Float, o) if o.is_arith() => Some(Op::ArithF { op, dst, a, b }),
                (Scalar::Int, o) if o.is_cmp() => Some(Op::CmpI { op, dst, a, b }),
                (Scalar::Float, o) if o.is_cmp() => Some(Op::CmpF { op, dst, a, b }),
                (Scalar::Text, BinOp::Eq) => Some(Op::EqT { neg: false, dst, a, b }),
                (Scalar::Text, BinOp::Ne) => Some(Op::EqT { neg: true, dst, a, b }),
                (Scalar::Text, BinOp::Concat) => Some(Op::ConcatT { dst, a, b }),
                _ => None,
            };
            if let Some(o) = o {
                self.emit(pos, o);
                return;
            }
        }
        self.emit(pos, Op::Bin { op, dst, a, b });
    }

    /// Compiles a condition as branches: the returned jumps are taken when the condition's value is
    /// `sense`; otherwise control falls through. Comparisons fuse with their jump.
    fn jump_if(&mut self, cond: &Expr, sense: bool) -> Vec<usize> {
        match &cond.kind {
            ExprKind::Unary { op: UnOp::Not, x } => return self.jump_if(x, !sense),
            ExprKind::Binary { op, l, r } => {
                let op = *op;
                if op == BinOp::And && !sense || op == BinOp::Or && sense {
                    let mut js = self.jump_if(l, sense);
                    js.extend(self.jump_if(r, sense));
                    return js;
                }
                if op == BinOp::And || op == BinOp::Or {
                    let skip = self.jump_if(l, !sense);
                    let js = self.jump_if(r, sense);
                    for j in skip {
                        self.patch(j);
                    }
                    return js;
                }
                if op.is_cmp() && !sense && self.tag_comparison(l, r).is_none() {
                    let m = self.mark();
                    let (ls, rs) = (self.scalar(l), self.scalar(r));
                    let j = if ls == Scalar::Int && rs == Scalar::Int {
                        if let ExprKind::Int(k) = r.kind
                            && k == k as i32 as i64
                        {
                            let a = self.expr_any(l) & !TAKE;
                            self.emit(
                                cond.pos,
                                Op::JmpCmpIK {
                                    op,
                                    a,
                                    k: k as i32,
                                    t: 0,
                                },
                            )
                        } else if let ExprKind::Int(k) = l.kind
                            && k == k as i32 as i64
                        {
                            let a = self.expr_any(r) & !TAKE;
                            self.emit(
                                cond.pos,
                                Op::JmpCmpIK {
                                    op: op.flipped(),
                                    a,
                                    k: k as i32,
                                    t: 0,
                                },
                            )
                        } else {
                            let ops = self.operands(&[l, r]);
                            self.emit(
                                cond.pos,
                                Op::JmpCmpI {
                                    op,
                                    a: ops[0] & !TAKE,
                                    b: ops[1] & !TAKE,
                                    t: 0,
                                },
                            )
                        }
                    } else {
                        let ops = self.operands(&[l, r]);
                        let (a, b) = (ops[0] & !TAKE, ops[1] & !TAKE);
                        if ls == rs && ls == Scalar::Float {
                            self.emit(cond.pos, Op::JmpCmpF { op, a, b, t: 0 })
                        } else if ls == rs && ls == Scalar::Text && matches!(op, BinOp::Eq | BinOp::Ne) {
                            self.emit(
                                cond.pos,
                                Op::JmpEqT {
                                    neg: op == BinOp::Ne,
                                    a,
                                    b,
                                    t: 0,
                                },
                            )
                        } else {
                            self.emit(cond.pos, Op::JmpCmp { op, a, b, t: 0 })
                        }
                    };
                    self.reset(m);
                    return vec![j];
                }
            }
            _ => {}
        }
        let m = self.mark();
        let c = self.expr_any(cond) & !TAKE;
        self.reset(m);
        let j = if sense {
            self.emit(cond.pos, Op::JmpT { c, t: 0 })
        } else {
            self.emit(cond.pos, Op::JmpF { c, t: 0 })
        };
        vec![j]
    }

    fn if_expr(&mut self, pos: Pos, conds: &[Expr], thens: &[Block], els: Option<&Block>, dst: Option<Reg>) {
        if let Some(d) = dst
            && els.is_none()
        {
            // An `if` without `else` is Unit, whichever branch runs.
            self.if_expr(pos, conds, thens, None, None);
            self.emit(pos, Op::Unit { dst: d });
            return;
        }
        let mut ends = vec![];
        for (i, cond) in conds.iter().enumerate() {
            let next = self.jump_if(cond, false);
            let m = self.push();
            self.block(&thens[i], dst);
            self.pop(m);
            if i + 1 < conds.len() || els.is_some() {
                ends.push(self.emit(pos, Op::Jmp { t: 0 }));
            }
            for j in next {
                self.patch(j);
            }
        }
        if let Some(b) = els {
            let m = self.push();
            self.block(b, dst);
            self.pop(m);
        }
        for j in ends {
            self.patch(j);
        }
    }

    fn match_expr(&mut self, e: &Expr, scrut: &Expr, arms: &[Arm], dst: Option<Reg>) {
        // A `let` or parameter is matched in place; anything else is evaluated once into a register.
        let mut tmp = None;
        if let Some(n) = scrut.ident()
            && let Some(l) = self.lookup_local(n)
            && !l.mutable
            && l.enum_of.is_none()
        {
            tmp = Some(l.reg);
        }
        let own = tmp.is_none();
        let tmp = match tmp {
            Some(t) => t,
            None => {
                let t = self.alloc();
                self.expr_to(scrut, t);
                t
            }
        };
        let exhaustive = self.check_exhaustive(e.pos, arms);
        if !self.switch_match(e.pos, arms, tmp, dst) {
            let mut ends = vec![];
            for (i, arm) in arms.iter().enumerate() {
                let m = self.push();
                let mut fails = vec![];
                // Every other constructor of an exhaustive match has an earlier arm that takes all its
                // values, so the last arm's tag needs no test.
                self.f().trust_tag = exhaustive && i + 1 == arms.len();
                self.pattern(tmp, &arm.pat, &mut fails);
                self.f().trust_tag = false;
                if let Some(g) = &arm.guard {
                    fails.extend(self.jump_if(g, false));
                }
                match dst {
                    Some(d) => self.expr_to(&arm.body, d),
                    None => self.discard(&arm.body),
                }
                self.pop(m);
                ends.push(self.emit(arm.pos, Op::Jmp { t: 0 }));
                for f in fails {
                    self.patch(f);
                }
            }
            let fi = self.fail_idx("no match arm fits the value", "E-RT-MATCH");
            self.emit(e.pos, Op::Fail { fail: fi });
            for j in ends {
                self.patch(j);
            }
        }
        if own && self.c.ty_at(scrut).is_none_or(|t| self.c.ty.may_hold_collection(t)) {
            self.emit(e.pos, Op::Clear { r: tmp });
        }
    }

    /// A match whose arms are distinct union constructors with names or `_` for fields and no guards
    /// (optionally ending in `_` or a name) is one SwitchTag jump. Reports whether it had that shape.
    fn switch_match(&mut self, pos: Pos, all: &[Arm], slot: Reg, dst: Option<Reg>) -> bool {
        let mut arms = all;
        let mut last = None;
        if let Some(a) = all.last()
            && irrefutable(&a.pat)
            && a.guard.is_none()
        {
            last = Some(a);
            arms = &all[..all.len() - 1];
        }
        if arms.len() < 3 {
            return false;
        }
        let mut seen = HashSet::new();
        let (mut lo, mut hi) = (u32::MAX, 0);
        for a in arms {
            let PatKind::Ctor { name, args } = &a.pat.kind else {
                return false;
            };
            if a.guard.is_some() {
                return false;
            }
            let Some(ci) = self.c.ctor(name) else { return false };
            if ci.is_record || seen.contains(&ci.id) || args.len() != ci.fields.len() {
                return false;
            }
            if !args.iter().all(irrefutable) {
                return false;
            }
            seen.insert(ci.id);
            lo = lo.min(ci.id);
            hi = hi.max(ci.id);
        }
        let sw = TagSwitch {
            lo,
            pcs: vec![u32::MAX; (hi - lo + 1) as usize],
            def: 0,
        };
        let p = &mut self.f().proto;
        p.switches.push(sw);
        let idx = p.switches.len() - 1;
        self.emit(
            pos,
            Op::SwitchTag {
                r: slot,
                table: idx as u32,
            },
        );
        let mut ends = vec![];
        let mut arm = |g: &mut Self, a: &Arm| {
            let m = g.push();
            g.f().trust_tag = true;
            let mut fails = vec![];
            g.pattern(slot, &a.pat, &mut fails);
            g.f().trust_tag = false;
            match dst {
                Some(d) => g.expr_to(&a.body, d),
                None => g.discard(&a.body),
            }
            g.pop(m);
            ends.push(g.emit(a.pos, Op::Jmp { t: 0 }));
        };
        for a in arms {
            let PatKind::Ctor { name, .. } = &a.pat.kind else {
                unreachable!()
            };
            let id = self.c.ctor(name).unwrap().id;
            let h = self.here();
            self.f().proto.switches[idx].pcs[(id - lo) as usize] = h;
            arm(self, a);
        }
        let h = self.here();
        self.f().proto.switches[idx].def = h;
        match last {
            Some(a) => arm(self, a),
            None => {
                let fi = self.fail_idx("no match arm fits the value", "E-RT-MATCH");
                self.emit(pos, Op::Fail { fail: fi });
            }
        }
        for j in ends {
            self.patch(j);
        }
        true
    }

    /// Whether `p` matches every value of its type: `_`, a name, or a record pattern whose parts
    /// always match.
    fn always_matches(&self, p: &Pattern) -> bool {
        match &p.kind {
            PatKind::Wild | PatKind::Bind(_) => true,
            PatKind::Ctor { name, args } => {
                self.c.ctor(name).is_some_and(|ci| ci.is_record) && args.iter().all(|a| self.always_matches(a))
            }
            _ => false,
        }
    }

    /// Reports a match that misses a case, and returns whether it covers every value.
    fn check_exhaustive(&mut self, pos: Pos, arms: &[Arm]) -> bool {
        let mut covered: HashSet<String> = HashSet::new();
        let mut siblings: Option<Vec<String>> = None;
        for arm in arms {
            if arm.guard.is_some() {
                continue;
            }
            match &arm.pat.kind {
                PatKind::Wild | PatKind::Bind(_) => return true,
                PatKind::Ctor { name, args } => {
                    let all = args.iter().all(|a| self.always_matches(a));
                    let Some(ci) = self.c.ctor(name) else { return false };
                    if ci.is_record {
                        if all {
                            return true;
                        }
                        continue;
                    }
                    siblings = Some(ci.siblings.clone());
                    if all {
                        covered.insert(name.clone());
                    }
                }
                PatKind::Lit(x) => {
                    if let ExprKind::Bool(b) = x.kind {
                        covered.insert(b.to_string());
                        siblings = Some(vec!["true".into(), "false".into()]);
                    }
                }
                PatKind::Text(_) => {}
            }
        }
        let missing: Vec<String> = siblings
            .iter()
            .flatten()
            .filter(|s| !covered.contains(s.as_str()))
            .cloned()
            .collect();
        if siblings.is_some() && missing.is_empty() {
            return true;
        }
        if !missing.is_empty() {
            let ms = missing.join(", ");
            self.err(
                pos,
                "E-MATCH-NONEXHAUSTIVE",
                &format!("add arms for: {ms}"),
                format!("match does not cover: {ms}"),
            );
            return false;
        }
        self.err(
            pos,
            "E-MATCH-NONEXHAUSTIVE",
            "add a final `_ -> ...` arm",
            "match on literals or text patterns needs a final `_` arm".into(),
        );
        false
    }

    fn for_expr(&mut self, pos: Pos, pats: &[Pattern], iter: &Expr, body: &Block) {
        if pats.len() == 1
            && let ExprKind::Call { func, args, method } = &iter.kind
            && func.ident() == Some("pairs")
            && args.len() == 1
            && !self.c.defs.contains_key("pairs")
            && self.c.ctor("pairs").is_none()
            && !(!method && (self.lookup_local("pairs").is_some() || self.is_capturable("pairs")))
        {
            self.for_pairs(pos, &pats[0], &args[0], body);
            return;
        }
        if pats.len() == 1
            && matches!(pats[0].kind, PatKind::Bind(_) | PatKind::Wild)
            && let ExprKind::Call { func, args, method } = &iter.kind
            && let Some(name @ ("neighbors" | "neighbors8")) = func.ident()
            && args.len() == 2
            && !self.c.defs.contains_key(name)
            && self.c.ctor(name).is_none()
            && !(!method && (self.lookup_local(name).is_some() || self.is_capturable(name)))
            && self.ty_name(&args[0]).as_deref() == Some("Grid")
            && self.ty_name(&args[1]).as_deref() == Some("Pos")
            && !(args[0]
                .ident()
                .and_then(|n| self.lookup_local(n))
                .is_some_and(|l| l.mutable)
                && body
                    .stmts
                    .iter()
                    .any(|s| !matches!(s, Stmt::Let { x, .. } | Stmt::Expr { x, .. } if !may_mutate(x))))
        {
            self.for_near(pos, &pats[0], &args[0], &args[1], name == "neighbors8", body);
            return;
        }
        let outer = self.push();
        let simple = pats.iter().all(|p| matches!(p.kind, PatKind::Bind(_) | PatKind::Wild));
        if let ExprKind::Range { lo, hi, inclusive } = &iter.kind
            && pats.len() == 1
            && simple
        {
            let checked = self.scalar(lo) == Scalar::Int && self.scalar(hi) == Scalar::Int;
            let c = self.alloc();
            let end = self.alloc();
            let m = self.mark();
            self.expr_to(lo, c);
            self.expr_to(hi, end);
            self.reset(m);
            if !checked {
                self.emit(pos, Op::CheckInts { a: c, b: end });
            }
            if *inclusive {
                self.emit(pos, Op::AddIK { dst: end, a: end, k: 1 });
            }
            if let PatKind::Bind(n) = &pats[0].kind {
                self.check_var_name(pats[0].pos, n);
                self.bind(n, c, false);
            }
            let exit = self.emit(pos, Op::ForRange { c, end, t: 0 });
            let top = self.here();
            self.f().loops.push(LoopCtx::default());
            let m = self.push();
            self.block(body, None);
            self.pop(m);
            let lp = self.f().loops.pop().unwrap();
            for j in lp.continues {
                self.patch(j);
            }
            self.emit(pos, Op::RangeNext { c, end, top, exit: 0 });
            self.patch(exit);
            for j in lp.breaks {
                self.patch(j);
            }
            self.pop(outer);
            return;
        }
        let src = self.alloc();
        let idx = self.alloc();
        let m = self.mark();
        self.loop_source_to(iter, src);
        self.reset(m);
        self.emit(pos, Op::IntK { dst: idx, v: 0 });
        let mut regs = vec![];
        for p in pats {
            let r = match &p.kind {
                PatKind::Bind(n) => {
                    let r = self.alloc();
                    self.check_var_name(p.pos, n);
                    r
                }
                _ => self.alloc(),
            };
            regs.push(r);
        }
        // `for Pair(x, y) in xs` over a List binds the fields straight from the element.
        let is_list = self.ty_name(iter).as_deref() == Some("List");
        let pair_ok = self.c.ctor("Pair").is_some_and(|c| c.ty == "Pair");
        let mut pair_fields = None;
        if is_list
            && pats.len() == 1
            && pair_ok
            && let PatKind::Ctor { name, args } = &pats[0].kind
            && name == "Pair"
            && args.len() == 2
            && args.iter().all(irrefutable)
        {
            let a = self.alloc_n(2);
            for (k, p) in args.iter().enumerate() {
                if let PatKind::Bind(n) = &p.kind {
                    self.check_var_name(p.pos, n);
                }
                let _ = k;
            }
            pair_fields = Some((a, args));
        }
        let (a, b) = (regs[0], if regs.len() > 1 { regs[1] } else { NO_REG });
        let entry = self.emit(pos, Op::Jmp { t: 0 });
        let top = self.here();
        if let Some((fa, args)) = pair_fields {
            for (k, p) in args.iter().enumerate() {
                if let PatKind::Bind(n) = &p.kind {
                    self.bind(n, fa + k as u32, false);
                }
            }
        } else {
            for (i, p) in pats.iter().enumerate() {
                match &p.kind {
                    PatKind::Bind(n) => self.bind(n, regs[i], false),
                    PatKind::Wild => {}
                    _ => self.pattern_or_fail(
                        pos,
                        regs[i],
                        p,
                        "element does not match the `for` pattern",
                        "E-RT-FOR-PATTERN",
                    ),
                }
            }
        }
        self.f().loops.push(LoopCtx::default());
        let m = self.push();
        self.block(body, None);
        self.pop(m);
        let lp = self.f().loops.pop().unwrap();
        for j in lp.continues {
            self.patch(j);
        }
        self.patch(entry);
        let step = match pair_fields {
            Some((fa, _)) => self.emit(
                pos,
                Op::ListPairStep {
                    src,
                    idx,
                    a: fa,
                    top,
                    exit: 0,
                },
            ),
            None if is_list && b == NO_REG => self.emit(
                pos,
                Op::ListStep {
                    src,
                    idx,
                    x: a,
                    top,
                    exit: 0,
                },
            ),
            None => self.emit(
                pos,
                Op::IterStep {
                    src,
                    idx,
                    a,
                    b,
                    top,
                    exit: 0,
                },
            ),
        };
        if pair_fields.is_none() {
            let (ka, kb) = self.loop_kinds(iter, b != NO_REG);
            self.note_reg_kind(step, a, ka);
            if b != NO_REG {
                self.note_reg_kind(step, b, kb);
            }
        }
        for j in lp.breaks {
            self.patch(j);
        }
        self.emit(pos, Op::Clear { r: src });
        self.pop(outer);
    }

    fn check_var_name(&mut self, pos: Pos, name: &str) {
        if name != "_" && name != "result" && !crate::compiler::is_snake(name) {
            let o = self.owner();
            self.c.err_at(
                pos,
                &o,
                "E-NAME-CASE",
                &format!("rename to `{}`", crate::compiler::to_snake(name)),
                format!("variable `{name}` must be snake_case"),
            );
        }
    }

    /// `for q in neighbors(g, p)` (or `neighbors8`) as a loop of `GridFn::Near` steps, so the List of
    /// positions is never built. A grid in a local is read in place: a `let`, or a `var` the body
    /// cannot change (the caller checks).
    fn for_near(&mut self, pos: Pos, pat: &Pattern, g: &Expr, p: &Expr, all8: bool, body: &Block) {
        let outer = self.push();
        let borrowed = self.local_reg(g).is_some();
        let gr = match self.local_reg(g) {
            Some(r) => r,
            None => {
                let t = self.alloc();
                let m = self.mark();
                self.expr_to(g, t);
                self.reset(m);
                t
            }
        };
        let pr = self.alloc();
        let m = self.mark();
        self.expr_to(p, pr);
        self.reset(m);
        let idx = self.alloc();
        let x = self.alloc();
        self.emit(pos, Op::IntK { dst: idx, v: 0 });
        let entry = self.emit(pos, Op::Jmp { t: 0 });
        let top = self.here();
        if let PatKind::Bind(n) = &pat.kind {
            self.check_var_name(pat.pos, n);
            self.bind(n, x, false);
        }
        self.f().loops.push(LoopCtx::default());
        let m = self.push();
        self.block(body, None);
        self.pop(m);
        let lp = self.f().loops.pop().unwrap();
        for j in lp.continues {
            self.patch(j);
        }
        self.patch(entry);
        let f = if all8 { GridFn::Near8 } else { GridFn::Near };
        let (a, b, c, d) = (gr, pr, idx, NO_REG);
        self.emit(pos, Op::Grid { f, dst: x, a, b, c, d });
        // Back to the top while the step found a position (its offset is then at most the count).
        let k = if all8 { 8 } else { 4 };
        self.emit(
            pos,
            Op::JmpCmpIK {
                op: BinOp::Gt,
                a: idx,
                k,
                t: top,
            },
        );
        for j in lp.breaks {
            self.patch(j);
        }
        self.emit(pos, Op::Clear { r: pr });
        if !borrowed {
            self.emit(pos, Op::Clear { r: gr });
        }
        self.pop(outer);
    }

    /// `for pat in pairs(xs)` as two index loops, so the pair list is never built. A `Pair(a, b)` pattern
    /// whose parts are names or `_` binds the elements without making a Pair.
    fn for_pairs(&mut self, pos: Pos, pat: &Pattern, xs: &Expr, body: &Block) {
        let outer = self.push();
        let list = self.alloc();
        let n = self.alloc();
        let i = self.alloc();
        let j = self.alloc();
        let m = self.mark();
        let xr = self.expr_any(xs);
        let tl = builtins::lookup("to_list").unwrap() as u16;
        self.emit(
            pos,
            Op::CallB {
                dst: list,
                b: tl,
                n: 1,
                a: [xr, NO_REG, NO_REG],
            },
        );
        let len = builtins::lookup("length").unwrap() as u16;
        self.emit(
            pos,
            Op::CallB {
                dst: n,
                b: len,
                n: 1,
                a: [list, NO_REG, NO_REG],
            },
        );
        self.reset(m);
        self.emit(pos, Op::IntK { dst: i, v: 0 });
        let exit_outer = self.emit(pos, Op::ForRange { c: i, end: n, t: 0 });
        let outer_top = self.here();
        self.emit(pos, Op::AddIK { dst: j, a: i, k: 1 });
        let exit_inner = self.emit(pos, Op::ForRange { c: j, end: n, t: 0 });
        let inner_top = self.here();
        let pair_ok = self.c.ctor("Pair").is_some_and(|c| c.ty == "Pair");
        match &pat.kind {
            PatKind::Ctor { name, args }
                if name == "Pair" && args.len() == 2 && pair_ok && args.iter().all(irrefutable) =>
            {
                for (k, a) in args.iter().enumerate() {
                    if let PatKind::Bind(nm) = &a.kind {
                        let r = self.declare(a.pos, nm, false);
                        self.emit(
                            a.pos,
                            Op::IndexL {
                                dst: r,
                                x: list,
                                i: [i, j][k],
                            },
                        );
                    }
                }
            }
            _ => {
                let s = self.alloc_n(2);
                self.emit(pos, Op::IndexL { dst: s, x: list, i });
                self.emit(
                    pos,
                    Op::IndexL {
                        dst: s + 1,
                        x: list,
                        i: j,
                    },
                );
                let t = self.alloc();
                self.emit(
                    pos,
                    Op::Data {
                        dst: t,
                        ctor: PAIR_ID,
                        start: s,
                        n: 2,
                    },
                );
                if let PatKind::Bind(nm) = &pat.kind {
                    let r = self.declare(pat.pos, nm, false);
                    self.emit(pos, Op::Move { dst: r, src: t | TAKE });
                } else {
                    self.pattern_or_fail(
                        pos,
                        t,
                        pat,
                        "element does not match the `for` pattern",
                        "E-RT-FOR-PATTERN",
                    );
                }
            }
        }
        self.f().loops.push(LoopCtx::default());
        let mb = self.push();
        self.block(body, None);
        self.pop(mb);
        let lp = self.f().loops.pop().unwrap();
        for c in lp.continues {
            self.patch(c);
        }
        self.emit(
            pos,
            Op::RangeNext {
                c: j,
                end: n,
                top: inner_top,
                exit: 0,
            },
        );
        self.patch(exit_inner);
        self.emit(
            pos,
            Op::RangeNext {
                c: i,
                end: n,
                top: outer_top,
                exit: 0,
            },
        );
        self.patch(exit_outer);
        for b in lp.breaks {
            self.patch(b);
        }
        self.emit(pos, Op::Clear { r: list });
        self.pop(outer);
    }

    fn while_expr(&mut self, pos: Pos, cond: &Expr, body: &Block) {
        let top = self.here();
        let exits = self.jump_if(cond, false);
        self.f().loops.push(LoopCtx::default());
        let m = self.push();
        self.block(body, None);
        self.pop(m);
        let lp = self.f().loops.pop().unwrap();
        for j in lp.continues {
            self.patch_to(j, top);
        }
        self.emit(pos, Op::Jmp { t: top });
        for j in exits {
            self.patch(j);
        }
        for j in lp.breaks {
            self.patch(j);
        }
    }

    fn jump_out(&mut self, e: &Expr) {
        if self.f().loops.is_empty() {
            self.err(
                e.pos,
                "E-LOOP-OUTSIDE",
                "",
                "`break` and `continue` must be inside a loop".into(),
            );
            return;
        }
        let j = self.emit(e.pos, Op::Jmp { t: 0 });
        let lp = self.f().loops.last_mut().unwrap();
        if matches!(e.kind, ExprKind::Break) {
            lp.breaks.push(j);
        } else {
            lp.continues.push(j);
        }
    }

    fn lambda(&mut self, pos: Pos, params: &[Param], body: &Expr, dst: Reg) {
        let idx = self.protos.len() as u32;
        self.protos.push(Proto::default());
        let effects = self.fs.last().unwrap().effects.clone();
        let owner = self.owner();
        self.new_func(format!("{owner}.fn@{pos}"), effects, &owner);
        for prm in params {
            self.declare(prm.pos, &prm.name, false);
        }
        self.f().proto.nparams = params.len() as u32;
        let ret = self.alloc();
        self.f().ret = ret;
        self.expr_to(body, ret);
        self.epilogue(pos, &[]);
        let mut inner = self.fs.pop().unwrap();
        thread_jumps(&mut inner.proto.code);
        crate::moves::apply(&mut inner.proto, &inner.moves);
        self.protos[idx as usize] = inner.proto;
        let n = inner.caps.len() as u32;
        let start = self.alloc_n(n);
        for (i, cp) in inner.caps.iter().enumerate() {
            let r = start + i as u32;
            if cp.from_local {
                self.emit(pos, Op::Move { dst: r, src: cp.idx });
            } else {
                self.emit(pos, Op::Cap { dst: r, i: cp.idx });
            }
        }
        self.emit(
            pos,
            Op::Closure {
                dst,
                proto: idx,
                start,
                n,
            },
        );
    }
}

fn int_k(op: BinOp, dst: Reg, a: Reg, k: i32) -> Op {
    match op {
        BinOp::Add => Op::AddIK { dst, a, k },
        BinOp::Sub => Op::SubIK { dst, a, k },
        BinOp::Mul => Op::MulIK { dst, a, k },
        BinOp::Div => Op::DivIK { dst, a, k },
        _ => Op::ModIK { dst, a, k },
    }
}

// ---- inlined higher-order builtins ----
//
// `xs.map(fn(x) => x * 2)` and `xs.filter(_ > 0)` with the lambda written in place compile to a loop in
// the caller: no closure is built, and the body runs in the caller's frame. Only bodies that cannot
// tell the difference are inlined: no assignment, mutating builtin, `return`, `?`, `break`, `continue`,
// loop, or statement block other than `let`s and then an expression. A chain of `map` and `filter`
// stages under a sink joins one loop when the bodies are pure and the sink visits every element, so
// fusing cannot be observed; `sum`, `product`, `min` and `max` of such a chain run in the loop too,
// with no List built.

/// Whether a lambda body means the same when compiled into the caller's frame.
fn inlineable(e: &Expr) -> bool {
    let one = |b: &Block| matches!(b.stmts.as_slice(), [Stmt::Expr { x, .. }] if inlineable(x));
    match &e.kind {
        ExprKind::Int(_) | ExprKind::Float(_) | ExprKind::Text(_) | ExprKind::Bool(_) | ExprKind::Ident(_) => true,
        ExprKind::List(xs) => xs.iter().all(inlineable),
        ExprKind::Record { fields, .. } => fields.iter().all(|f| inlineable(&f.x)),
        ExprKind::With { x, fields } => inlineable(x) && fields.iter().all(|f| inlineable(&f.x)),
        ExprKind::Call { func, args, .. } => {
            let f_ok = match func.ident() {
                Some(n) => !builtins::lookup(n).is_some_and(|b| builtins::BUILTINS[b].mutates),
                None => inlineable(func),
            };
            f_ok && args.iter().all(inlineable)
        }
        ExprKind::Field { x, .. } | ExprKind::Unary { x, .. } => inlineable(x),
        ExprKind::Index { x, idx } => inlineable(x) && inlineable(idx),
        ExprKind::Binary { l, r, .. } => inlineable(l) && inlineable(r),
        ExprKind::Range { lo, hi, .. } => inlineable(lo) && inlineable(hi),
        ExprKind::If { conds, thens, els } => {
            conds.iter().all(inlineable) && thens.iter().all(one) && els.as_ref().is_none_or(one)
        }
        ExprKind::Match { scrut, arms } => {
            inlineable(scrut)
                && arms
                    .iter()
                    .all(|a| a.guard.as_ref().is_none_or(inlineable) && inlineable(&a.body))
        }
        // A nested lambda is compiled as its own function either way; it only captures from here.
        ExprKind::Lambda { .. } => true,
        ExprKind::Block(b) => lets_inlineable(b),
        _ => false,
    }
}

/// Whether b is a `do` block of `let name = x` statements and then one expression: its names are
/// locals of the caller's frame in a scope of their own, which nothing else can see or change.
fn lets_inlineable(b: &Block) -> bool {
    let Some((last, lets)) = b.stmts.split_last() else {
        return false;
    };
    let lets_ok = lets.iter().all(|s| {
        matches!(s, Stmt::Let { pat, x, mutable: false, .. } if matches!(pat.kind, PatKind::Bind(_)) && inlineable(x))
    });
    lets_ok && matches!(last, Stmt::Expr { x, .. } if inlineable(x))
}

/// The single expression of an inlineable `if` branch.
fn branch_expr(b: &Block) -> &Expr {
    match b.stmts.as_slice() {
        [Stmt::Expr { x, .. }] => x,
        _ => unreachable!("an inlineable branch is one expression"),
    }
}

/// Calls the visitor on every expression directly inside an inlineable body.
fn children<'e>(e: &'e Expr, f: &mut dyn FnMut(&'e Expr)) {
    match &e.kind {
        ExprKind::List(xs) => xs.iter().for_each(f),
        ExprKind::Record { fields, .. } => fields.iter().for_each(|x| f(&x.x)),
        ExprKind::With { x, fields } => {
            f(x);
            fields.iter().for_each(|x| f(&x.x));
        }
        ExprKind::Call { func, args, .. } => {
            if func.ident().is_none() {
                f(func);
            }
            args.iter().for_each(f);
        }
        ExprKind::Field { x, .. } | ExprKind::Unary { x, .. } => f(x),
        ExprKind::Index { x, idx } => {
            f(x);
            f(idx);
        }
        ExprKind::Binary { l, r, .. } => {
            f(l);
            f(r);
        }
        ExprKind::Range { lo, hi, .. } => {
            f(lo);
            f(hi);
        }
        ExprKind::If { conds, thens, els } => {
            for (i, c) in conds.iter().enumerate() {
                f(c);
                f(branch_expr(&thens[i]));
            }
            if let Some(b) = els {
                f(branch_expr(b));
            }
        }
        ExprKind::Match { scrut, arms } => {
            f(scrut);
            for a in arms {
                if let Some(g) = &a.guard {
                    f(g);
                }
                f(&a.body);
            }
        }
        ExprKind::Block(b) => {
            for s in &b.stmts {
                if let Stmt::Let { x, .. } | Stmt::Expr { x, .. } = s {
                    f(x);
                }
            }
        }
        _ => {}
    }
}

/// Whether an inlineable body contains a lambda, which could capture a local by its register.
fn has_lambda(e: &Expr) -> bool {
    if matches!(e.kind, ExprKind::Lambda { .. }) {
        return true;
    }
    let mut found = false;
    children(e, &mut |x| found = found || has_lambda(x));
    found
}

/// One `map` or `filter` of a pipeline compiled as a single loop.
struct Stage<'e> {
    name: &'static str,
    param: &'e Param,
    body: &'e Expr,
}

impl<'a, 'm> Gen<'a, 'm> {
    /// Whether an inlineable body calls nothing with an effect (`trace` included) and builds no lambda,
    /// so running it earlier or later than written cannot be observed.
    fn pure(&self, e: &Expr) -> bool {
        match &e.kind {
            ExprKind::Lambda { .. } => return false,
            ExprKind::Call { func, .. } => {
                if let Some(n) = func.ident() {
                    if self.c.def(n).is_some_and(|d| !d.effects.is_empty()) {
                        return false;
                    }
                    if n == "trace" || builtins::lookup(n).is_some_and(|b| !builtins::BUILTINS[b].effect.is_empty()) {
                        return false;
                    }
                }
            }
            _ => {}
        }
        let mut ok = true;
        children(e, &mut |x| ok = ok && self.pure(x));
        ok
    }

    /// Whether the call is to the builtin `name` with argc arguments, not a def, constructor or local
    /// function value of the same name.
    fn calls_builtin(&self, e: &Expr, name: &str, argc: usize) -> bool {
        let ExprKind::Call { func, args, method } = &e.kind else {
            return false;
        };
        if func.ident() != Some(name) || args.len() != argc {
            return false;
        }
        if self.c.defs.contains_key(name) || self.c.ctor(name).is_some() {
            return false;
        }
        if !method && (self.lookup_local(name).is_some() || self.is_capturable(name)) {
            return false;
        }
        builtins::lookup(name).is_some()
    }

    /// When e calls one of the inlined builtins with a one-parameter lambda written in place whose body
    /// can run in the caller's frame: the builtin's name, the lambda's parameter and body, and the source.
    fn inline_lambda<'e>(&self, e: &'e Expr) -> Option<(&'static str, &'e Param, &'e Expr, &'e Expr)> {
        let ExprKind::Call { func, args, .. } = &e.kind else {
            return None;
        };
        let name: &'static str = match func.ident()? {
            "map" => "map",
            "filter" => "filter",
            "any" => "any",
            "all" => "all",
            "count" => "count",
            "find" => "find",
            _ => return None,
        };
        if !self.calls_builtin(e, name, 2) {
            return None;
        }
        if self.ty_name(&args[0]).as_deref() == Some("Grid") {
            return None; // `count(g, f)` passes cells, not positions
        }
        let ExprKind::Lambda { params, body } = &args[1].kind else {
            return None;
        };
        if params.len() != 1 || !inlineable(body) {
            return None;
        }
        Some((name, &params[0], body, &args[0]))
    }

    /// When e calls `fold` or `scan` with a two-parameter lambda written in place whose body can run in
    /// the caller's frame: the builtin's name, the accumulator and element parameters, the body, the
    /// initial value and the source.
    #[allow(clippy::type_complexity)]
    fn inline_fold<'e>(
        &self,
        e: &'e Expr,
    ) -> Option<(&'static str, &'e Param, &'e Param, &'e Expr, &'e Expr, &'e Expr)> {
        let ExprKind::Call { func, args, .. } = &e.kind else {
            return None;
        };
        let name: &'static str = match func.ident()? {
            "fold" => "fold",
            "scan" => "scan",
            _ => return None,
        };
        if !self.calls_builtin(e, name, 3) {
            return None;
        }
        let ExprKind::Lambda { params, body } = &args[2].kind else {
            return None;
        };
        if params.len() != 2 || !inlineable(body) {
            return None;
        }
        Some((name, &params[0], &params[1], body, &args[1], &args[0]))
    }

    /// xs when e is the builtin `enumerate(xs)` over a List or `chars(t)`, which a fused loop walks by
    /// index, and Pair is the built-in record.
    fn enumerate_arg<'e>(&self, e: &'e Expr) -> Option<&'e Expr> {
        let ExprKind::Call { args, .. } = &e.kind else {
            return None;
        };
        if !self.calls_builtin(e, "enumerate", 1) || !self.c.ctor("Pair").is_some_and(|c| c.ty == "Pair") {
            return None;
        }
        let xs = &args[0];
        if self.chars_arg(xs).is_some() || self.ty_name(xs).as_deref() == Some("List") {
            return Some(xs);
        }
        None
    }

    /// t when e is the builtin `chars(t)` on a Text.
    fn chars_arg<'e>(&self, e: &'e Expr) -> Option<&'e Expr> {
        let ExprKind::Call { args, .. } = &e.kind else {
            return None;
        };
        if !self.calls_builtin(e, "chars", 1) || self.scalar(&args[0]) != Scalar::Text {
            return None;
        }
        Some(&args[0])
    }

    /// Builds the Pair an inlined enumerate parameter stands for, into dst.
    fn enum_pair(&mut self, pos: Pos, count: Reg, elem: Reg, dst: Reg) {
        let s = self.alloc_n(2);
        self.emit(pos, Op::SubIK { dst: s, a: count, k: 1 });
        self.emit(pos, Op::Move { dst: s + 1, src: elem });
        self.emit(
            pos,
            Op::Data {
                dst,
                ctor: PAIR_ID,
                start: s,
                n: 2,
            },
        );
    }

    /// Binds a stage's or the sink's lambda parameter to reg in a new scope (the caller pops it).
    fn bind_param(&mut self, p: &Param, reg: Reg, enum_count: Option<Reg>) -> Reg {
        let m = self.push();
        self.check_var_name(p.pos, &p.name);
        self.f().scopes.last_mut().unwrap().insert(
            p.name.clone(),
            Local {
                reg,
                mutable: false,
                enum_of: enum_count,
            },
        );
        m
    }

    /// Compiles a call to builtin `name` inline into dst, and reports whether it did.
    fn inline_ho(&mut self, e: &Expr, name: &str, args: &[Expr], dst: Reg) -> bool {
        let mut stages: Vec<Stage> = vec![];
        let mut src: &Expr;
        let mut sink: &'static str;
        let sink_lam: Option<(&Param, &Expr)>;
        // fold and scan: the accumulator's parameter and initial value.
        let mut fold: Option<(&Param, &Expr)> = None;
        if let Some((n, p, body, s)) = self.inline_lambda(e) {
            sink = n;
            sink_lam = Some((p, body));
            src = s;
        } else if let Some((n, ap, xp, body, init, s)) = self.inline_fold(e) {
            sink = n;
            sink_lam = Some((xp, body));
            fold = Some((ap, init));
            src = s;
        } else {
            // sum, product, min and max of an inlined map or filter with a pure lambda.
            sink = match name {
                "sum" => "sum",
                "product" => "product",
                "min" => "min",
                "max" => "max",
                _ => return false,
            };
            if !self.calls_builtin(e, name, 1) {
                return false;
            }
            match self.inline_lambda(&args[0]) {
                Some((n, _, body, _)) if (n == "map" || n == "filter") && self.pure(body) => {}
                _ => return false,
            }
            sink_lam = None;
            src = &args[0];
        }
        // Fusing runs the stages element by element instead of one after another, which is invisible
        // when their bodies have no effects and every element reaches the sink; `any`, `all` and `find`
        // stop early, so they take no stages.
        if sink_lam.is_none_or(|(_, b)| self.pure(b)) && !matches!(sink, "any" | "all" | "find") {
            while let Some((n, p, body, s)) = self.inline_lambda(src) {
                if !(n == "map" || n == "filter") || !self.pure(body) {
                    break;
                }
                stages.push(Stage {
                    name: n,
                    param: p,
                    body,
                });
                src = s;
            }
        }
        stages.reverse();
        let mut sink_lam = sink_lam;
        if sink == "map" || sink == "filter" {
            let (p, body) = sink_lam.take().unwrap();
            stages.push(Stage {
                name: sink,
                param: p,
                body,
            });
            sink = "list";
        }
        let pos = e.pos;
        let outer = self.push();
        let first_body = stages.first().map_or_else(|| sink_lam.unwrap().1, |s| s.body);
        let mut enumerate = false;
        if let Some(inner) = self.enumerate_arg(src)
            && !has_lambda(first_body)
        {
            enumerate = true;
            src = inner;
        }
        // A List is walked by index and `chars(t)` by byte offset, with no list of characters.
        let mut chars = false;
        if let Some(t) = self.chars_arg(src) {
            chars = true;
            src = t;
        }
        let is_list = self.ty_name(src).as_deref() == Some("List");
        assert!(
            !enumerate || chars || is_list,
            "inline_ho: enumerate of a source not walked by index"
        );
        let src_reg = self.alloc();
        let idx = self.alloc_n(2); // for chars: the byte offset, then the count of characters
        let count = if chars { idx + 1 } else { idx };
        let acc = self.alloc();
        let have = self.alloc(); // min and max: whether acc holds an element yet; scan: the states
        // One register per stage parameter, then one for the value that reaches the sink.
        let vals = self.alloc_n(stages.len() as u32 + 1);
        let m = self.mark();
        self.loop_source_to(src, src_reg);
        self.reset(m);
        self.emit(pos, Op::IntK { dst: idx, v: 0 });
        if chars {
            self.emit(pos, Op::IntK { dst: idx + 1, v: 0 });
        }
        match sink {
            "list" => {
                let like = if chars || is_list { src_reg } else { NO_REG };
                self.emit(pos, Op::ListNew { dst: acc, like });
            }
            "sum" | "product" if self.is_frac(e) => {
                let k = self.const_idx(crate::frac::mk(i64::from(sink == "product"), 1));
                self.emit(pos, Op::Const { dst: acc, k });
            }
            "count" | "sum" => {
                if sink == "sum" && self.scalar(e) == Scalar::Float {
                    let k = self.const_idx(Value::Float(0.0));
                    self.emit(pos, Op::Const { dst: acc, k });
                } else {
                    self.emit(pos, Op::IntK { dst: acc, v: 0 });
                }
            }
            "product" => {
                self.emit(pos, Op::IntK { dst: acc, v: 1 });
            }
            "min" | "max" => {
                self.emit(pos, Op::Bool { dst: have, v: false });
            }
            "fold" | "scan" => {
                // The initial value is evaluated after the source, as the builtin's arguments are.
                let m = self.mark();
                self.expr_to(fold.unwrap().1, acc);
                self.reset(m);
                if sink == "scan" {
                    let like = if chars || is_list { src_reg } else { NO_REG };
                    self.emit(pos, Op::ListNew { dst: have, like });
                }
            }
            _ => {}
        }
        let entry = self.emit(pos, Op::Jmp { t: 0 });
        let top = self.here();
        let mut next: Vec<usize> = vec![]; // jumps to the loop step: an element a filter dropped
        let mut found: Vec<usize> = vec![]; // jumps out of the loop with the answer in acc
        let mut cur = vals; // the register holding the current element
        let mut whole = enumerate; // cur is an enumerate element whose Pair is not built
        for st in &stages {
            let m = self.bind_param(st.param, cur, if whole { Some(count) } else { None });
            if st.name == "map" {
                self.expr_to(st.body, cur + 1);
            } else {
                next.extend(self.jump_if(st.body, false));
                if whole {
                    // The element passes on as the Pair it stands for.
                    self.enum_pair(pos, count, cur, cur + 1);
                } else {
                    self.emit(pos, Op::Move { dst: cur + 1, src: cur });
                }
            }
            self.pop(m);
            cur += 1;
            whole = false;
        }
        match sink {
            "list" => {
                self.emit(
                    pos,
                    Op::Append {
                        list: acc,
                        x: cur | TAKE,
                    },
                );
            }
            "count" | "any" | "find" | "all" => {
                let (p, body) = sink_lam.unwrap();
                let m = self.bind_param(p, cur, if whole { Some(count) } else { None });
                let skip = self.jump_if(body, sink == "all");
                self.pop(m);
                match sink {
                    "count" => {
                        next.extend(skip);
                        self.emit(pos, Op::AddIK { dst: acc, a: acc, k: 1 });
                    }
                    "any" | "all" => {
                        self.emit(
                            pos,
                            Op::Bool {
                                dst: acc,
                                v: sink == "any",
                            },
                        );
                        found.push(self.emit(pos, Op::Jmp { t: 0 }));
                        next.extend(skip);
                    }
                    _ => {
                        if whole {
                            let pr = self.alloc();
                            self.enum_pair(pos, count, cur, pr);
                            self.emit(pos, Op::Some { dst: acc, x: pr | TAKE });
                        } else {
                            self.emit(pos, Op::Some { dst: acc, x: cur });
                        }
                        found.push(self.emit(pos, Op::Jmp { t: 0 }));
                        next.extend(skip);
                    }
                }
            }
            "fold" | "scan" => {
                // scan keeps each state before the step, and the last one after the loop.
                if sink == "scan" {
                    self.emit(pos, Op::Append { list: have, x: acc });
                }
                let (p, body) = sink_lam.unwrap();
                let ma = self.bind_param(fold.unwrap().0, acc, None);
                let mx = self.bind_param(p, cur, if whole { Some(count) } else { None });
                let t = self.alloc();
                self.expr_to(body, t);
                self.pop(mx);
                self.pop(ma);
                self.emit(
                    pos,
                    Op::Move {
                        dst: acc,
                        src: t | TAKE,
                    },
                );
            }
            "sum" | "product" => {
                // acc + x: Int + and * commute, overflow included.
                let s = self.scalar(e);
                let op = if sink == "sum" { BinOp::Add } else { BinOp::Mul };
                self.binop_regs(pos, op, s, s, acc, cur, acc);
            }
            _ => {
                // min and max: the first element starts acc; a later one replaces it only when strictly
                // better, so ties keep the earlier element, as the one-argument builtin does.
                let first = self.emit(pos, Op::JmpF { c: have, t: 0 });
                if self.scalar(e) == Scalar::Int {
                    let op = if sink == "min" { BinOp::Lt } else { BinOp::Gt };
                    next.push(self.emit(
                        pos,
                        Op::JmpCmpI {
                            op,
                            a: cur,
                            b: acc,
                            t: 0,
                        },
                    ));
                    self.emit(pos, Op::Move { dst: acc, src: cur });
                } else {
                    let b = builtins::lookup(sink).unwrap() as u16;
                    self.emit(
                        pos,
                        Op::CallB {
                            dst: acc,
                            b,
                            n: 2,
                            a: [acc | TAKE, cur, NO_REG],
                        },
                    );
                }
                next.push(self.emit(pos, Op::Jmp { t: 0 }));
                self.patch(first);
                self.emit(pos, Op::Move { dst: acc, src: cur });
                self.emit(pos, Op::Bool { dst: have, v: true });
            }
        }
        for j in next {
            self.patch(j);
        }
        self.patch(entry);
        if chars {
            self.emit(
                pos,
                Op::CharsStep {
                    src: src_reg,
                    idx,
                    x: vals,
                    top,
                    exit: 0,
                },
            );
        } else if is_list {
            self.emit(
                pos,
                Op::ListStep {
                    src: src_reg,
                    idx,
                    x: vals,
                    top,
                    exit: 0,
                },
            );
        } else {
            self.emit(
                pos,
                Op::IterStep {
                    src: src_reg,
                    idx,
                    a: vals,
                    b: NO_REG,
                    top,
                    exit: 0,
                },
            );
        }
        // The loop ran out of elements: the answer when nothing was found.
        match sink {
            "min" | "max" => {
                // No element: the builtin on an empty List fails as `min(xs)` would.
                found.push(self.emit(pos, Op::JmpT { c: have, t: 0 }));
                let l = self.alloc();
                self.emit(pos, Op::List { dst: l, start: l, n: 0 });
                let b = builtins::lookup(sink).unwrap() as u16;
                self.emit(
                    pos,
                    Op::CallB {
                        dst: acc,
                        b,
                        n: 1,
                        a: [l | TAKE, NO_REG, NO_REG],
                    },
                );
            }
            "any" | "all" => {
                self.emit(
                    pos,
                    Op::Bool {
                        dst: acc,
                        v: sink == "all",
                    },
                );
            }
            "find" => {
                let k = self.const_tag(crate::compiler::NONE_ID);
                self.emit(pos, Op::Const { dst: acc, k });
            }
            "scan" => {
                self.emit(
                    pos,
                    Op::Append {
                        list: have,
                        x: acc | TAKE,
                    },
                );
            }
            _ => {}
        }
        for j in found {
            self.patch(j);
        }
        let res = if sink == "scan" { have } else { acc };
        self.emit(pos, Op::Move { dst, src: res | TAKE });
        self.emit(pos, Op::Clear { r: src_reg });
        self.pop(outer);
        true
    }
}
