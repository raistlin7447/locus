//! The static checker infers a type for every expression, one top-level definition at a time, by
//! unification: signatures are annotated, so inference only fills in locals, lambdas, empty collections
//! and the type arguments of generic calls. Builtins are overloaded, so a call whose argument types are
//! not known yet waits in `pending` until they are; at the end of the definition anything still unknown
//! stays unknown. Name resolution mirrors codegen's exactly.

use std::collections::HashMap;
use std::rc::Rc;

use crate::ast::*;
use crate::builtins;
use crate::compiler::{Compiler, Sym, SymKind, uses};
use crate::diag::Pos;
use crate::hints::field_hint;
use crate::sigs::{BSig, fit, is_custom, is_tvar_te, sig_list, sig_ty};
use crate::types::{BOOL, FLOAT, INT, RANGE, TEXT, Ty, UNIT};

/// A check that waits until a type's outermost form is known.
#[derive(Clone)]
enum Task {
    Numeric {
        pos: Pos,
        what: String,
    },
    /// A use of def `name`, whose type parameter `tp` is declared `Num`.
    NumArg {
        pos: Pos,
        name: String,
        tp: String,
    },
    /// Unary `-`: Int, Float or Pos.
    Neg {
        pos: Pos,
    },
    /// An arithmetic operator on two sides of one type: Int, Float or Frac, and Pos for `+` and `-`
    /// (scale is false).
    Arith {
        pos: Pos,
        op: &'static str,
        scale: bool,
    },
    Elem {
        pos: Pos,
        e: Ty,
        what: String,
    },
    Field {
        pos: Pos,
        name: String,
        r: Ty,
        use_: &'static str,
    },
    Index {
        pos: Pos,
        idx_pos: Pos,
        it: Ty,
        r: Ty,
    },
    Try {
        pos: Pos,
        r: Ty,
        ret: Ty,
        try_free: bool,
    },
    Concat {
        pos: Pos,
    },
    Apply {
        pos: Pos,
        args: Vec<Ty>,
        arg_pos: Vec<Pos>,
        r: Ty,
    },
    For {
        pos: Pos,
        elems: Vec<Ty>,
    },
}

#[derive(Clone)]
enum Pending {
    WhenKnown(Ty, Task),
    BuiltinValue {
        pos: Pos,
        name: &'static str,
        min: usize,
        max: usize,
        f: Ty,
    },
    Builtin {
        pos: Pos,
        name: String,
        args: Vec<Ty>,
        r: Ty,
        alts: Rc<Vec<BSig>>,
    },
    /// The first argument of `bfs`, `shortest` or `dijkstra`: one state of type s, or a List or Set of
    /// them.
    Starts {
        pos: Pos,
        name: &'static str,
        arg: Ty,
        s: Ty,
    },
    /// The third argument of `shortest` or `dijkstra`: a test of a state when it is a function, else a
    /// goal state.
    Goal {
        pos: Pos,
        name: &'static str,
        arg: Ty,
        s: Ty,
    },
    /// What `dijkstra`'s next gives, a (state, cost) Pair once it is known, so that bare states are named
    /// as such rather than reported inside next.
    Step {
        pos: Pos,
        step: Ty,
        s: Ty,
    },
    /// `+ - * / %`, waiting for a side that could be a Pos, or an Int or Frac (see arithop).
    ArithOp {
        pos: Pos,
        op: BinOp,
        l: Ty,
        r: Ty,
        res: Ty,
    },
    /// A comparison, waiting for a side that could be an Int or a Frac (see cmpop).
    CmpOp {
        pos: Pos,
        op: BinOp,
        l: Ty,
        r: Ty,
    },
}

/// A def, const, test or lambda body being checked.
struct TFn {
    scopes: Vec<HashMap<String, Ty>>,
    /// What `return` and a failing `?` leave with.
    ret: Ty,
    /// A test: `?` may leave with anything (the test then fails).
    try_free: bool,
}

struct Checker<'a, 'm> {
    c: &'a mut Compiler<'m>,
    owner: String,
    from: Sym,
    fns: Vec<TFn>,
    tenv: HashMap<String, Ty>,
    /// The def being checked, if any.
    def: Option<&'m Def>,
    /// Int literals' variables, when the def has a `T: Num` parameter.
    lits: Vec<Ty>,
    pending: Vec<Pending>,
}

/// Whether d declares its type parameter tp `tp: Num`. Another language's name for it (`T: Numeric`)
/// counts too, after its own diagnostic, so the def's arithmetic reports nothing more.
pub fn num_bound(d: &Def, tp: &str) -> bool {
    d.tbounds
        .iter()
        .any(|b| b.param == tp && (b.name == "Num" || NUMERIC_NAMES.contains(&b.name.as_str())))
}

/// Constraints from other languages that mean `Num`.
const DIJKSTRA_STEP_FIX: &str = concat!(
    "next gives `pair(state, cost)` for each step; when every step costs 1, use `bfs` or ",
    "`shortest`"
);

const NUMERIC_NAMES: &[&str] = &[
    "Numeric",
    "Number",
    "Integer",
    "Integral",
    "Real",
    "Fractional",
    "Float",
    "Int",
    "Add",
    "Sub",
    "Mul",
    "Div",
    "Rem",
    "Neg",
    "Sum",
    "Arithmetic",
    "Signed",
    "Zero",
    "AdditiveArithmetic",
    "BinaryInteger",
    "FloatingPoint",
    "SignedNumeric",
];

/// The fix for a constraint that does not exist.
fn bound_fix(name: &str) -> String {
    if NUMERIC_NAMES.contains(&name) {
        return "write `Num` for arithmetic: `T: Num`".into();
    }
    format!(
        "remove `: {name}`: every type already has `==`, `<`, `str` and works as a Map key; {}",
        "`Num` is only for arithmetic"
    )
}

impl<'m> Compiler<'m> {
    /// Types every const, def and test; codegen reads the results from expr_ty.
    pub fn check_program(&mut self) {
        let m = self.m;
        for (i, k) in m.consts.iter().enumerate() {
            self.const_decl.entry(k.name.clone()).or_insert(i);
        }
        for (i, k) in m.consts.iter().enumerate() {
            if self.const_decl.get(&k.name) == Some(&i) {
                self.const_type(&k.name);
            }
        }
        for (i, d) in m.defs.iter().enumerate() {
            if self.defs.get(&d.name) == Some(&i) {
                self.check_def(d);
            }
        }
        for t in &m.tests {
            let mut k = Checker::new(self, &t.name, BOOL, Sym::new(SymKind::Test, &t.name));
            k.fns[0].try_free = true;
            k.push();
            let bt = k.block(&t.body, true);
            k.pop();
            k.expect(t.body.last_pos(t.pos), bt, BOOL, "a test must end in a Bool");
            k.solve();
        }
    }

    /// The type of a constant, checked on first use. A constant that depends on itself gets an unknown
    /// type here; codegen reports the cycle at run time.
    pub fn const_type(&mut self, name: &str) -> Ty {
        if let Some(t) = self.const_ty.get(name) {
            return *t;
        }
        let m = self.m;
        let Some(&di) = self.const_decl.get(name) else {
            return self.ty.var();
        };
        if self.const_busy.contains(name) {
            return self.ty.var();
        }
        let decl = &m.consts[di];
        self.const_busy.insert(name.to_string());
        let t = self.ty.var();
        let mut k = Checker::new(self, name, t, Sym::new(SymKind::Const, name));
        if let Some(te) = &decl.ty {
            k.type_refs(Some(te));
            let owner = k.owner.clone();
            let at = k.c.ty_of(Some(te), &HashMap::new(), Some(&owner));
            k.expect(decl.pos, at, t, &format!("constant `{name}`"));
        }
        let xt = k.expr(&decl.x);
        k.expect(decl.x.pos, xt, t, &format!("constant `{name}`"));
        k.solve();
        self.const_ty.insert(name.to_string(), t);
        self.const_busy.remove(name);
        t
    }

    /// Instantiates d's signature; env maps its type parameters (rigid inside d, fresh at a call).
    fn def_sig(&mut self, d: &Def, env: &HashMap<String, Ty>, owner: Option<&str>) -> (Vec<Ty>, Ty) {
        let params = d.params.iter().map(|p| self.ty_of(p.ty.as_ref(), env, owner)).collect();
        (params, self.ty_of(Some(&d.ret), env, owner))
    }

    /// Instantiates d's signature at a use. It also returns the types its `T: Num` parameters take
    /// there, in order, which codegen uses to pick the def's instantiation.
    fn inst_def(&mut self, d: &Def) -> (Vec<Ty>, Ty, Vec<Ty>) {
        let mut env = HashMap::new();
        let mut nums = vec![];
        for tp in &d.tparams {
            let v = self.ty.var();
            env.insert(tp.clone(), v);
            if num_bound(d, tp) {
                nums.push(v);
            }
        }
        let (params, ret) = self.def_sig(d, &env, None);
        (params, ret, nums)
    }

    fn check_def(&mut self, d: &'m Def) {
        let mut tenv = HashMap::new();
        let mut nums = vec![];
        for tp in &d.tparams {
            let r = if num_bound(d, tp) {
                let r = self.ty.rigid_num(tp);
                nums.push(r);
                r
            } else {
                self.ty.rigid(tp)
            };
            tenv.insert(tp.clone(), r);
        }
        if !nums.is_empty() {
            self.num_params.insert(d.name.clone(), nums);
        }
        for b in &d.tbounds {
            if b.name != "Num" {
                let msg = format!(
                    "`{}` is not a constraint; the one constraint is `Num` (Int, Float or Frac)",
                    b.name
                );
                self.err_at(b.pos, &d.name, "E-TYPE-CONSTRAINT", &bound_fix(&b.name), msg);
            }
        }
        let (params, ret) = self.def_sig(d, &tenv, Some(&d.name));
        let mut k = Checker::new(self, &d.name, ret, Sym::new(SymKind::Def, &d.name));
        k.tenv = tenv;
        k.def = Some(d);
        for (i, p) in d.params.iter().enumerate() {
            k.type_refs(p.ty.as_ref());
            k.declare(&p.name, params[i]);
        }
        k.type_refs(Some(&d.ret));
        for r in &d.requires {
            let t = k.expr(r);
            k.expect(r.pos, t, BOOL, "a `requires` clause");
        }
        k.push();
        let bt = k.block(&d.body, true);
        k.pop();
        k.expect(d.body.last_pos(d.pos), bt, ret, &format!("the result of `{}`", d.name));
        k.push();
        k.declare("result", ret);
        for e in &d.ensures {
            let t = k.expr(e);
            k.expect(e.pos, t, BOOL, "an `ensures` clause");
        }
        k.pop();
        k.solve();
    }
}

impl<'a, 'm> Checker<'a, 'm> {
    fn new(c: &'a mut Compiler<'m>, owner: &str, ret: Ty, from: Sym) -> Checker<'a, 'm> {
        Checker {
            c,
            owner: owner.to_string(),
            from,
            fns: vec![TFn {
                scopes: vec![HashMap::new()],
                ret,
                try_free: false,
            }],
            tenv: HashMap::new(),
            def: None,
            lits: vec![],
            pending: vec![],
        }
    }

    fn err(&mut self, pos: Pos, code: &str, fix: &str, msg: String) {
        let owner = self.owner.clone();
        self.c.err_at(pos, &owner, code, fix, msg);
    }

    fn show(&self, t: Ty) -> String {
        self.c.ty.show(t)
    }

    fn rf(&mut self, to: Sym, pos: Pos, use_: &'static str) {
        let from = self.from.clone();
        self.c.add_ref(&from, to, pos, use_);
    }

    fn type_refs(&mut self, te: Option<&TypeExpr>) {
        if !self.c.want_refs {
            return;
        }
        let from = self.from.clone();
        let tenv: Vec<String> = self.tenv.keys().cloned().collect();
        self.c.type_refs(&from, te, &|n| tenv.iter().any(|p| p == n));
    }

    /// Unifies got with want, reporting E-TYPE-MISMATCH (what names the place) when they differ.
    fn expect(&mut self, pos: Pos, got: Ty, want: Ty, what: &str) -> bool {
        self.expect_fix(pos, got, want, what, "")
    }

    /// expect with a fix that, when not empty, replaces the one the types suggest.
    fn expect_fix(&mut self, pos: Pos, got: Ty, want: Ty, what: &str, hint: &str) -> bool {
        if self.c.ty.unify(got, want) {
            return true;
        }
        let (g, w) = (self.c.ty.name(got).to_string(), self.c.ty.name(want).to_string());
        let fix = match (g.as_str(), w.as_str()) {
            ("Int", "Float") | ("Float", "Int") => {
                "there are no implicit conversions: use to_float(x), or floor/round/trunc"
            }
            ("Frac", "Float") | ("Float", "Frac") => "a Frac mixes with an Int, not a Float: use to_float(f)",
            ("Int", "Frac") => "frac(n) makes an Int a Frac",
            ("Frac", "Int") => "to_int(f) for a whole Frac, or floor/ceil/round/trunc",
            _ => {
                let ty = &self.c.ty;
                let num_with = |a: Ty, b: Ty, name: &str| ty.is_num_param(a) && ty.is(b, name);
                if num_with(got, want, "Int") || num_with(want, got, "Int") {
                    "an Int literal can be a `T: Num`, but an Int value cannot; there is no conversion to T"
                } else if num_with(got, want, "Float") || num_with(want, got, "Float") {
                    "a `T: Num` may be Int, so it does not mix with a Float; take the value as a T parameter"
                } else {
                    ""
                }
            }
        };
        let fix = if hint.is_empty() { fix } else { hint };
        let msg = format!("{what}: expected {}, got {}", self.show(want), self.show(got));
        self.err(pos, "E-TYPE-MISMATCH", fix, msg);
        false
    }

    /// Runs the task with t's outermost form as soon as that is known: now, or later in the definition.
    /// The task never runs if t stays unknown.
    fn when_known(&mut self, t: Ty, task: Task) {
        if !self.c.ty.is_var(t) {
            let p = self.c.ty.prune(t);
            self.run_task(p, task);
            return;
        }
        self.pending.push(Pending::WhenKnown(t, task));
    }

    /// Settles the pending checks. When none can make progress, Int literals still unknown become Int;
    /// if there are none, the oldest check is told it is final (it gives up, or takes a default), which
    /// may unblock the others.
    fn solve(&mut self) {
        while !self.pending.is_empty() {
            let mut progress = false;
            let mut i = 0;
            while i < self.pending.len() {
                let p = self.pending[i].clone();
                if self.try_pending(p, false) {
                    self.pending.remove(i);
                    progress = true;
                } else {
                    i += 1;
                }
            }
            if !progress && self.default_lits() {
                continue;
            }
            if !progress {
                let p = self.pending.remove(0);
                self.try_pending(p, true);
            }
        }
        self.default_lits();
    }

    /// Makes the Int literals whose type is still unknown Int, and reports whether there were any.
    fn default_lits(&mut self) -> bool {
        let mut any = false;
        for v in std::mem::take(&mut self.lits) {
            any |= self.c.ty.default_lit(v);
        }
        any
    }

    /// The fix for arithmetic on t when t is a type parameter of the def being checked without `Num`:
    /// the def's brackets with the constraint added.
    fn num_fix(&self, t: Ty) -> String {
        let Some(d) = self.def else { return String::new() };
        if !self.c.ty.is_rigid(t) {
            return String::new();
        }
        let tn = self.c.ty.name(t);
        let ps: Vec<String> = d
            .tparams
            .iter()
            .map(|tp| {
                if tp == tn || num_bound(d, tp) {
                    format!("{tp}: Num")
                } else {
                    tp.clone()
                }
            })
            .collect();
        format!(
            "declare `{tn}: Num` to use {tn} as a number: `def {}[{}](...)`",
            d.name,
            ps.join(", ")
        )
    }

    /// Records the types a use (expression id) of d gives its `T: Num` parameters, and checks that
    /// each is numeric.
    fn num_args(&mut self, pos: Pos, id: u32, d: &Def, nums: Vec<Ty>) {
        if nums.is_empty() {
            return;
        }
        self.c.inst.insert(id, nums.clone());
        let tps = d.tparams.iter().filter(|tp| num_bound(d, tp));
        for (t, tp) in nums.into_iter().zip(tps) {
            let task = Task::NumArg {
                pos,
                name: d.name.clone(),
                tp: tp.clone(),
            };
            self.when_known(t, task);
        }
    }

    fn try_pending(&mut self, p: Pending, fin: bool) -> bool {
        match p {
            Pending::WhenKnown(t, task) => {
                if !self.c.ty.is_var(t) {
                    let p = self.c.ty.prune(t);
                    self.run_task(p, task);
                    return true;
                }
                fin
            }
            Pending::BuiltinValue { pos, name, min, max, f } => {
                let isvar = self.c.ty.is_var(f);
                if isvar && !fin {
                    return false;
                }
                let mut n = min;
                if !isvar && self.c.ty.name(f) == "Fn" {
                    let k = self.c.ty.nargs(f) - 1;
                    if k >= min && k <= max {
                        n = k;
                    }
                }
                let mk = self.builtin_fn_ty(pos, name, n);
                self.expect(pos, f, mk, &format!("`{name}` used as a value"));
                true
            }
            Pending::Builtin {
                pos,
                name,
                args,
                r,
                alts,
            } => self.try_builtin(pos, &name, &args, r, &alts, fin),
            Pending::Starts { pos, name, arg, s } => {
                let a = self.c.ty.prune(arg);
                let one = self.c.ty.may_equal(a, s);
                let t = &self.c.ty;
                let many = !t.is_var(a)
                    && !t.is_rigid(a)
                    && (t.name(a) == "List" || t.name(a) == "Set")
                    && t.may_equal(t.arg(a, 0), s);
                if one && many && !fin || t.is_var(a) && !fin {
                    return false;
                }
                if many && !one {
                    let e = self.c.ty.arg(a, 0);
                    self.expect(pos, e, s, &format!("a start of `{name}`"));
                } else {
                    self.expect(pos, arg, s, &format!("argument 1 of `{name}`"));
                }
                true
            }
            Pending::Goal { pos, name, arg, s } => {
                let d = self.c.ty.prune(arg);
                if self.c.ty.is_var(d) && !fin {
                    return false;
                }
                let what = format!("argument 3 of `{name}`");
                if !self.c.ty.is_var(d) && self.c.ty.name(d) == "Fn" {
                    let f = self.c.ty.func(&[s], BOOL);
                    self.expect(pos, arg, f, &what);
                } else {
                    self.expect(pos, arg, s, &what);
                }
                true
            }
            Pending::Step { pos, step, s } => {
                if !self.c.ty.ground(step) && !fin {
                    return false;
                }
                let p = self.c.ty.con("Pair", &[s, INT]);
                self.expect_fix(pos, step, p, "a step of `dijkstra`", DIJKSTRA_STEP_FIX);
                true
            }
            Pending::ArithOp { pos, op, l, r, res } => self.try_arithop(pos, op, l, r, res, fin),
            Pending::CmpOp { pos, op, l, r } => self.try_cmpop(pos, op, l, r, fin),
        }
    }

    fn run_task(&mut self, t: Ty, task: Task) {
        match task {
            Task::Numeric { pos, what } => {
                if !self.is_num(t) {
                    let fix = if self.c.ty.name(t) == "Text" && what == "`+`" {
                        "join text with ++".to_string()
                    } else {
                        self.num_fix(t)
                    };
                    let msg = format!("{what} needs Int, Float or Frac, got {}", self.show(t));
                    self.err(pos, "E-TYPE-OPERAND", &fix, msg);
                }
            }
            Task::NumArg { pos, name, tp } => {
                if !self.is_num(t) {
                    let fix = self.num_fix(t);
                    let msg = format!("`{name}` needs {tp}: Num (Int, Float or Frac), got {}", self.show(t));
                    self.err(pos, "E-TYPE-CONSTRAINT", &fix, msg);
                }
            }
            Task::Neg { pos } => {
                if !self.is_num(t) && !self.is_pos(t) {
                    let fix = self.num_fix(t);
                    let msg = format!("unary `-` needs Int, Float, Frac or Pos, got {}", self.show(t));
                    self.err(pos, "E-TYPE-OPERAND", &fix, msg);
                }
            }
            Task::Arith { pos, op, scale } => {
                let name = self.c.ty.name(t);
                if !self.is_num(t) && !(!scale && self.is_pos(t)) {
                    let fix = if name == "Text" && op == "+" {
                        "join text with ++".to_string()
                    } else if !scale && name != "Text" && !self.c.ty.is_rigid(t) && self.c.records.contains_key(name) {
                        "`+` and `-` work on Int, Float and the built-in `Pos { r: Int, c: Int }`".to_string()
                    } else {
                        self.num_fix(t)
                    };
                    let msg = if scale {
                        format!("`{op}` needs Int, Float or Frac, got {}", self.show(t))
                    } else {
                        format!("`{op}` needs Int, Float, Frac or Pos, got {}", self.show(t))
                    };
                    self.err(pos, "E-TYPE-OPERAND", &fix, msg);
                }
            }
            Task::Elem { pos, e, what } => {
                let ty = &self.c.ty;
                if ty.is_rigid(t) {
                } else if matches!(ty.name(t), "List" | "Set" | "Map") {
                    let a = ty.arg(t, 0);
                    self.c.ty.unify(e, a);
                    return;
                } else if ty.name(t) == "Range" {
                    self.c.ty.unify(e, INT);
                    return;
                }
                let msg = format!("{what} needs a List, Set, Map or Range, got {}", self.show(t));
                self.err(pos, "E-TYPE-OPERAND", "", msg);
            }
            Task::Field { pos, name, r, use_ } => self.field(pos, t, &name, r, use_),
            Task::Index { pos, idx_pos, it, r } => {
                if self.c.ty.is(t, "List") {
                    self.expect(idx_pos, it, INT, "list index");
                    let a = self.c.ty.arg(t, 0);
                    self.c.ty.unify(r, a);
                } else if self.c.ty.is(t, "Map") {
                    let (k, v) = (self.c.ty.arg(t, 0), self.c.ty.arg(t, 1));
                    self.expect(idx_pos, it, k, "map key");
                    self.c.ty.unify(r, v);
                } else if self.c.ty.is(t, "Grid") {
                    // An Int index is most likely `g[r][c]`; the element type stays unknown then, so the
                    // second index reports nothing more.
                    let pos_ty = self.c.ty.con("Pos", &[]);
                    if !self.c.ty.unify(it, pos_ty) {
                        let msg = format!("grid index: expected Pos, got {}", self.show(it));
                        self.err(
                            idx_pos,
                            "E-TYPE-MISMATCH",
                            "index a Grid with a Pos: `g[Pos(r, c)]`",
                            msg,
                        );
                        return;
                    }
                    let a = self.c.ty.arg(t, 0);
                    self.c.ty.unify(r, a);
                } else {
                    let fix = match self.c.ty.name(t) {
                        "Text" => "use chars(t)[i] or slice(t, a, b)",
                        "Pos" => "index a Grid with the whole Pos: `g[Pos(r, c)]`, not `g[r][c]`",
                        _ => "",
                    };
                    let msg = format!("only a List, Map or Grid can be indexed, got {}", self.show(t));
                    self.err(pos, "E-TYPE-OPERAND", fix, msg);
                }
            }
            Task::Try { pos, r, ret, try_free } => {
                if self.c.ty.is(t, "Option") {
                    let a = self.c.ty.arg(t, 0);
                    self.c.ty.unify(r, a);
                    if !try_free {
                        let v = self.c.ty.var();
                        let want = self.c.ty.con("Option", &[v]);
                        self.expect(pos, ret, want, "`?` on an Option leaves with None, so the result");
                    }
                } else if self.c.ty.is(t, "Result") {
                    let a = self.c.ty.arg(t, 0);
                    self.c.ty.unify(r, a);
                    if !try_free {
                        let v = self.c.ty.var();
                        let e = self.c.ty.arg(t, 1);
                        let want = self.c.ty.con("Result", &[v, e]);
                        self.expect(pos, ret, want, "`?` on a Result leaves with its Err, so the result");
                    }
                } else {
                    let msg = format!("`?` needs an Option or Result, got {}", self.show(t));
                    self.err(pos, "E-TYPE-OPERAND", "", msg);
                }
            }
            Task::Concat { pos } => {
                if self.c.ty.is_rigid(t) || self.c.ty.name(t) != "Text" && self.c.ty.name(t) != "List" {
                    let msg = format!("`++` joins two Texts or two Lists, got {}", self.show(t));
                    self.err(pos, "E-TYPE-OPERAND", "convert with str(x)", msg);
                }
            }
            Task::Apply { pos, args, arg_pos, r } => {
                if self.c.ty.name(t) != "Fn" || self.c.ty.is_rigid(t) {
                    let msg = format!("only a function can be called, got {}", self.show(t));
                    self.err(pos, "E-TYPE-OPERAND", "", msg);
                    return;
                }
                let n = self.c.ty.nargs(t) - 1;
                if n != args.len() {
                    let msg = format!("this function takes {n} arguments, got {}", args.len());
                    self.err(pos, "E-TYPE-MISMATCH", "", msg);
                    return;
                }
                for (i, a) in args.iter().enumerate() {
                    let p = self.c.ty.arg(t, i);
                    self.expect(arg_pos[i], *a, p, &format!("argument {}", i + 1));
                }
                let res = self.c.ty.arg(t, n);
                self.c.ty.unify(r, res);
            }
            Task::For { pos, elems } => {
                let pos_ty = self.c.ty.con("Pos", &[]);
                let ty = &self.c.ty;
                let got: Option<(Ty, Ty)> = if ty.is_rigid(t) {
                    None
                } else {
                    match ty.name(t) {
                        "List" | "Set" => Some((INT, ty.arg(t, 0))),
                        "Map" => Some((ty.arg(t, 0), ty.arg(t, 1))),
                        "Range" => Some((INT, INT)),
                        "Grid" => Some((pos_ty, ty.arg(t, 0))),
                        _ => None,
                    }
                };
                let Some(got) = got else {
                    let msg = format!(
                        "`for` iterates over a List, Set, Map, Range or Grid, got {}",
                        self.show(t)
                    );
                    self.err(pos, "E-TYPE-OPERAND", "", msg);
                    return;
                };
                if elems.len() == 1 {
                    if matches!(self.c.ty.name(t), "Map" | "Grid") {
                        self.c.ty.unify(elems[0], got.0); // a Map iterates by key, a Grid by position
                    } else {
                        self.c.ty.unify(elems[0], got.1);
                    }
                    return;
                }
                self.c.ty.unify(elems[0], got.0);
                self.c.ty.unify(elems[1], got.1);
            }
        }
    }

    fn push(&mut self) {
        self.fns.last_mut().unwrap().scopes.push(HashMap::new());
    }

    fn pop(&mut self) {
        self.fns.last_mut().unwrap().scopes.pop();
    }

    fn declare(&mut self, name: &str, t: Ty) {
        self.fns
            .last_mut()
            .unwrap()
            .scopes
            .last_mut()
            .unwrap()
            .insert(name.to_string(), t);
    }

    /// A local of this function or of an enclosing one (a capture).
    fn lookup(&self, name: &str) -> Option<Ty> {
        for f in self.fns.iter().rev() {
            for s in f.scopes.iter().rev() {
                if let Some(t) = s.get(name) {
                    return Some(*t);
                }
            }
        }
        None
    }

    fn is_num(&self, t: Ty) -> bool {
        self.c.ty.is_num(t)
    }

    /// Requires t to be Int, Float or Frac, for the operator or builtin named by what.
    fn numeric(&mut self, pos: Pos, t: Ty, what: &str) {
        self.when_known(t, Task::Numeric { pos, what: what.into() });
    }

    /// The element type of a sequence (List, Set, Map keys, Range), for the builtin named by what.
    fn elem_of(&mut self, pos: Pos, t: Ty, what: &str) -> Ty {
        let e = self.c.ty.var();
        self.when_known(
            t,
            Task::Elem {
                pos,
                e,
                what: what.into(),
            },
        );
        e
    }

    // ---- statements ----

    /// Checks statements (the caller pushes a scope). With want, the block's value is used: it is its
    /// final expression's, or Unit.
    fn block(&mut self, b: &Block, want: bool) -> Ty {
        let mut result = UNIT;
        let n = b.stmts.len();
        for (i, s) in b.stmts.iter().enumerate() {
            let last = i + 1 == n;
            match s {
                Stmt::Let { pat, ty, x, .. } => {
                    let mut xt = self.expr(x);
                    if let Some(te) = ty {
                        self.type_refs(Some(te));
                        let owner = self.owner.clone();
                        let tenv = self.tenv.clone();
                        let at = self.c.ty_of(Some(te), &tenv, Some(&owner));
                        self.expect(x.pos, xt, at, "the value of this `let`");
                        xt = at;
                    }
                    self.pattern(pat, xt);
                }
                Stmt::Assign { pos, target, x, op } => self.assign(*pos, target, x, *op),
                Stmt::Expr { x, .. } => {
                    let t = self.expr_w(x, last && want);
                    if last {
                        result = t;
                    }
                }
            }
            if last && !matches!(s, Stmt::Expr { .. }) {
                result = UNIT;
            }
        }
        result
    }

    fn assign(&mut self, pos: Pos, target: &Expr, x: &Expr, op: Option<BinOp>) {
        let tt = self.expr(target);
        let vt = self.expr(x);
        match op {
            None => {
                self.expect(x.pos, vt, tt, "assigned value");
            }
            Some(op) => {
                let r = self.binop(pos, op, tt, vt);
                self.expect(x.pos, r, tt, &format!("`{}=` result", op.as_str()));
            }
        }
    }

    fn pattern(&mut self, p: &Pattern, t: Ty) {
        match &p.kind {
            PatKind::Wild => {}
            PatKind::Bind(name) => self.declare(name, t),
            PatKind::Lit(x) => {
                let lt = self.expr(x);
                self.expect(p.pos, t, lt, "pattern");
            }
            PatKind::Text(parts) => {
                self.expect(p.pos, t, TEXT, "text pattern");
                for part in parts {
                    if let PatKind::Bind(n) = &part.kind {
                        self.declare(n, TEXT);
                    }
                }
            }
            PatKind::Ctor { name, args } => {
                if self.c.ctor(name).is_none() {
                    return;
                }
                self.rf(Sym::new(SymKind::Ctor, name), p.pos, uses::PATTERN);
                let (res, fields) = self.c.ctor_type(name);
                self.expect(p.pos, t, res, &format!("pattern `{name}`"));
                if args.len() == fields.len() {
                    for (i, a) in args.iter().enumerate() {
                        self.pattern(a, fields[i]);
                    }
                }
            }
        }
    }

    // ---- expressions ----

    fn expr(&mut self, e: &Expr) -> Ty {
        self.expr_w(e, true)
    }

    /// Checks e and records its type. want is false when e's value is discarded, so the branches of an
    /// `if` or `match` need not agree.
    fn expr_w(&mut self, e: &Expr, want: bool) -> Ty {
        let t = self.infer(e, want);
        self.c.expr_ty[e.id as usize] = t;
        t
    }

    fn infer(&mut self, e: &Expr, want: bool) -> Ty {
        match &e.kind {
            ExprKind::Int(_) => {
                if self.def.is_some_and(|d| self.c.num_params.contains_key(&d.name)) {
                    let v = self.c.ty.lit_var();
                    self.lits.push(v);
                    v
                } else {
                    INT
                }
            }
            ExprKind::Float(_) => FLOAT,
            ExprKind::Text(_) => TEXT,
            ExprKind::Bool(_) => BOOL,
            ExprKind::Ident(name) => self.ident(e.pos, e.id, name),
            ExprKind::List(elems) => {
                let el = self.c.ty.var();
                for x in elems {
                    let t = self.expr(x);
                    self.expect(x.pos, t, el, "list elements must have one type");
                }
                self.c.ty.con("List", &[el])
            }
            ExprKind::Record { ty, fields } => {
                let Some(ci) = self.c.records.get(ty).copied() else {
                    for f in fields {
                        self.expr(&f.x);
                    }
                    return self.c.ty.var();
                };
                self.rf(Sym::new(SymKind::Ctor, ty), e.pos, uses::RECORD);
                let (res, ftys) = self.c.ctor_type(ty);
                let names = self.c.ctors[ci as usize].fields.clone();
                for f in fields {
                    let ft = self.expr(&f.x);
                    for (i, n) in names.iter().enumerate() {
                        if *n == f.name && i < ftys.len() {
                            self.rf(Sym::field(ty, &f.name), f.pos, uses::FIELD_INIT);
                            self.expect(f.x.pos, ft, ftys[i], &format!("field `{}` of {ty}", f.name));
                        }
                    }
                }
                res
            }
            ExprKind::Call { func, args, method } => self.call(e, func, args, *method),
            ExprKind::Field { x, name } => {
                let xt = self.expr(x);
                let r = self.c.ty.var();
                self.when_known(
                    xt,
                    Task::Field {
                        pos: e.pos,
                        name: name.clone(),
                        r,
                        use_: uses::FIELD,
                    },
                );
                r
            }
            ExprKind::Index { x, idx } => {
                let ct = self.expr(x);
                let it = self.expr(idx);
                let r = self.c.ty.var();
                self.when_known(
                    ct,
                    Task::Index {
                        pos: e.pos,
                        idx_pos: idx.pos,
                        it,
                        r,
                    },
                );
                r
            }
            ExprKind::Unary { op, x } => {
                let xt = self.expr(x);
                if *op == UnOp::Not {
                    self.expect(x.pos, xt, BOOL, "`not`");
                    return BOOL;
                }
                if *op == UnOp::BitNot {
                    if !self.bit_operand(e.pos, "~", xt) {
                        return self.c.ty.var();
                    }
                    return INT;
                }
                self.when_known(xt, Task::Neg { pos: e.pos });
                xt
            }
            ExprKind::Binary { op, l, r } => {
                let lt = self.expr(l);
                let rt = self.expr(r);
                self.binop(e.pos, *op, lt, rt)
            }
            ExprKind::Range { lo, hi, .. } => {
                let t = self.expr(lo);
                self.expect(lo.pos, t, INT, "range bound");
                let t = self.expr(hi);
                self.expect(hi.pos, t, INT, "range bound");
                RANGE
            }
            ExprKind::If { conds, thens, els } => {
                let r = self.c.ty.var();
                for (i, cond) in conds.iter().enumerate() {
                    let t = self.expr(cond);
                    self.expect(cond.pos, t, BOOL, "`if` condition");
                    self.branch(&thens[i], want && els.is_some(), r);
                }
                let Some(els) = els else { return UNIT };
                self.branch(els, want, r);
                if !want { UNIT } else { r }
            }
            ExprKind::Match { scrut, arms } => {
                let st = self.expr(scrut);
                let r = self.c.ty.var();
                for arm in arms {
                    self.push();
                    self.pattern(&arm.pat, st);
                    if let Some(g) = &arm.guard {
                        let t = self.expr(g);
                        self.expect(g.pos, t, BOOL, "guard");
                    }
                    let bt = self.expr_w(&arm.body, want);
                    if want {
                        self.expect(arm.body.pos, bt, r, "`match` arms must have one type");
                    }
                    self.pop();
                }
                if !want { UNIT } else { r }
            }
            ExprKind::Block(b) => {
                self.push();
                let t = self.block(b, want);
                self.pop();
                t
            }
            ExprKind::For { pats, iter, body } => {
                let it = self.expr(iter);
                let elems: Vec<Ty> = pats.iter().map(|_| self.c.ty.var()).collect();
                self.when_known(
                    it,
                    Task::For {
                        pos: iter.pos,
                        elems: elems.clone(),
                    },
                );
                self.push();
                for (i, p) in pats.iter().enumerate() {
                    self.pattern(p, elems[i]);
                }
                self.push();
                self.block(body, false);
                self.pop();
                self.pop();
                UNIT
            }
            ExprKind::While { cond, body } => {
                let t = self.expr(cond);
                self.expect(cond.pos, t, BOOL, "`while` condition");
                self.push();
                self.block(body, false);
                self.pop();
                UNIT
            }
            ExprKind::Break | ExprKind::Continue => self.c.ty.var(),
            ExprKind::Lambda { params, body } => self.lambda(params, body),
            ExprKind::With { x, fields } => {
                let xt = self.expr(x);
                for f in fields {
                    let ft = self.expr(&f.x);
                    self.when_known(
                        xt,
                        Task::Field {
                            pos: f.pos,
                            name: f.name.clone(),
                            r: ft,
                            use_: uses::FIELD_INIT,
                        },
                    );
                }
                xt
            }
            ExprKind::Try(x) => {
                let xt = self.expr(x);
                let r = self.c.ty.var();
                let f = self.fns.last().unwrap();
                let task = Task::Try {
                    pos: e.pos,
                    r,
                    ret: f.ret,
                    try_free: f.try_free,
                };
                self.when_known(xt, task);
                r
            }
            ExprKind::Return(x) => {
                let xt = self.expr(x);
                let ret = self.fns.last().unwrap().ret;
                self.expect(x.pos, xt, ret, "`return` value");
                self.c.ty.var()
            }
        }
    }

    /// One branch of an `if`; with want, its value must have type r.
    fn branch(&mut self, b: &Block, want: bool, r: Ty) {
        self.push();
        let t = self.block(b, want);
        self.pop();
        if want {
            self.expect(b.last_pos(b.pos), t, r, "`if` branches must have one type");
        }
    }

    /// Unifies r with the type of field name of a value of type t; use_ says how the field is named.
    fn field(&mut self, pos: Pos, t: Ty, name: &str, r: Ty, use_: &'static str) {
        let (ft, consistent) = self.c.field_of(t, name);
        let Some(ft) = ft else {
            let msg = format!("{} has no field `{name}`", self.show(t));
            self.err(pos, "E-TYPE-FIELD", &field_hint(name), msg);
            return;
        };
        let tn = self.c.ty.name(t).to_string();
        self.rf(Sym::field(&tn, name), pos, use_);
        if !consistent {
            self.err(
                pos,
                "E-TYPE-FIELD",
                "",
                format!("the constructors of {tn} give field `{name}` different types"),
            );
        }
        self.expect(pos, r, ft, &format!("field `{name}`"));
    }

    fn binop(&mut self, pos: Pos, op: BinOp, l: Ty, r: Ty) -> Ty {
        if matches!(op, BinOp::And | BinOp::Or) {
            let what = format!("`{}`", op.as_str());
            self.expect(pos, l, BOOL, &what);
            self.expect(pos, r, BOOL, &what);
            return BOOL;
        }
        if matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod) {
            return self.arithop(pos, op, l, r);
        }
        if op.is_bit() {
            if !self.bit_operand(pos, op.as_str(), l) || !self.bit_operand(pos, op.as_str(), r) {
                return self.c.ty.var(); // one error, not a second one about the result
            }
            return INT;
        }
        if op == BinOp::Concat {
            self.expect(pos, r, l, "both sides of `++` must have one type");
            self.when_known(l, Task::Concat { pos });
            return l;
        }
        if !self.try_cmpop(pos, op, l, r, false) {
            self.pending.push(Pending::CmpOp { pos, op, l, r });
        }
        BOOL
    }

    /// Checks an operand of `& | ^ << >> ~`, which take Ints only, and reports whether it is one.
    fn bit_operand(&mut self, pos: Pos, op: &str, t: Ty) -> bool {
        let p = self.c.ty.prune(t);
        if self.c.ty.is_var(p) {
            return self.expect(pos, t, INT, &format!("`{op}`"));
        }
        if !self.c.ty.is_rigid(p) && self.c.ty.name(p) == "Int" {
            return true;
        }
        let fix = if !self.c.ty.is_rigid(p) && self.c.ty.name(p) == "Bool" {
            match op {
                "&" => "write `and` for Bools",
                "|" => "write `or` for Bools",
                "^" => "write `!=` for Bools",
                "~" => "write `not` for Bools",
                _ => "",
            }
        } else {
            ""
        };
        let msg = format!("`{op}` needs Int, got {}", self.show(p));
        self.err(pos, "E-TYPE-OPERAND", fix, msg);
        false
    }

    fn is_pos(&self, t: Ty) -> bool {
        !self.c.ty.is_rigid(t) && self.c.ty.name(t) == "Pos"
    }

    fn is_frac(&self, t: Ty) -> bool {
        !self.c.ty.is_rigid(t) && self.c.ty.name(t) == "Frac"
    }

    /// Whether t is Int or Frac, the two types an operator mixes (`f * 2`, `f == 0`).
    fn mixable(&self, t: Ty) -> bool {
        !self.c.ty.is_rigid(t) && matches!(self.c.ty.name(t), "Int" | "Frac")
    }

    /// Whether l and r are an Int and a Frac, in either order.
    fn mixed(&self, l: Ty, r: Ty) -> bool {
        self.mixable(l) && self.mixable(r) && self.is_frac(l) != self.is_frac(r)
    }

    /// Types `+ - * / %`: two Ints, Floats or Fracs, or an Int with a Frac (exact, so the result is a
    /// Frac); `+` and `-` on two Pos; and a Pos scaled by an Int (`k * p`, `p * k`, `p / k`, `p % k`).
    /// While a side is unknown (a lambda parameter) and the other is an Int or Frac, or could be scaled,
    /// the check waits; a side that stays unknown takes the plain rule: both sides one type.
    fn arithop(&mut self, pos: Pos, op: BinOp, l: Ty, r: Ty) -> Ty {
        let res = self.c.ty.var();
        if !self.try_arithop(pos, op, l, r, res, false) {
            self.pending.push(Pending::ArithOp { pos, op, l, r, res });
        }
        res
    }

    fn try_arithop(&mut self, pos: Pos, op: BinOp, l: Ty, r: Ty, res: Ty, fin: bool) -> bool {
        let o = op.as_str();
        let scale = matches!(op, BinOp::Mul | BinOp::Div | BinOp::Mod);
        let (lp, rp, fp) = (self.is_pos(l), self.is_pos(r), self.is_pos(res));
        let (lv, rv, fv) = (self.c.ty.is_var(l), self.c.ty.is_var(r), self.c.ty.is_var(res));
        let what = format!("`{o}` result");
        if scale && lp && rp {
            let fix = format!("apply it to each field: `Pos(a.r {o} b.r, a.c {o} b.c)`");
            self.err(
                pos,
                "E-TYPE-OPERAND",
                &fix,
                format!("`{o}` scales a Pos by an Int, not by another Pos"),
            );
        } else if scale && lp {
            self.expect(pos, r, INT, "a Pos scales by an Int");
        } else if scale && rp && op == BinOp::Mul {
            self.expect(pos, l, INT, "a Pos scales by an Int");
        } else if scale && rp {
            let msg = format!(
                "`{o}` needs the Pos on the left and an Int on the right: `p {o} k`, got {} {o} Pos",
                self.show(l)
            );
            self.err(pos, "E-TYPE-OPERAND", "", msg);
        } else if self.mixed(l, r) {
            let frac = self.c.ty.con("Frac", &[]);
            self.expect(pos, frac, res, &what);
            return true;
        } else if !fin
            && (fv || fp || self.is_frac(res))
            && (scale && (lv || rv && op == BinOp::Mul) || lv && self.mixable(r) || rv && self.mixable(l))
        {
            return false;
        } else {
            self.expect(pos, r, l, &format!("both sides of `{o}` must have one type"));
            self.when_known(l, Task::Arith { pos, op: o, scale });
            self.expect(pos, l, res, &what);
            return true;
        }
        let pos_ty = self.c.ty.con("Pos", &[]);
        self.expect(pos, pos_ty, res, &what);
        true
    }

    /// Types a comparison: both sides one type, or an Int and a Frac. A side that is unknown while the
    /// other is an Int or Frac waits, as in arithop.
    fn try_cmpop(&mut self, pos: Pos, op: BinOp, l: Ty, r: Ty, fin: bool) -> bool {
        let (lv, rv) = (self.c.ty.is_var(l), self.c.ty.is_var(r));
        if self.mixed(l, r) {
            return true;
        }
        if !fin && (lv && self.mixable(r) || rv && self.mixable(l)) {
            return false;
        }
        self.expect(
            pos,
            r,
            l,
            &format!("both sides of `{}` must have one type", op.as_str()),
        );
        true
    }

    fn ident(&mut self, pos: Pos, id: u32, name: &str) -> Ty {
        if let Some(t) = self.lookup(name) {
            return t;
        }
        if self.c.globals.contains_key(name) {
            self.rf(Sym::new(SymKind::Const, name), pos, uses::VALUE);
            return self.c.const_type(name);
        }
        if let Some(d) = self.c.def(name) {
            self.rf(Sym::new(SymKind::Def, name), pos, uses::VALUE);
            let (params, ret, nums) = self.c.inst_def(d);
            self.num_args(pos, id, d, nums);
            return self.c.ty.func(&params, ret);
        }
        if let Some(ci) = self.c.ctor(name) {
            let nf = ci.fields.len();
            self.rf(Sym::new(SymKind::Ctor, name), pos, uses::VALUE);
            if nf == 0 {
                return self.c.ctor_type(name).0;
            }
            return self.c.ty.var();
        }
        if let Some(b) = builtins::public(name) {
            self.rf(Sym::new(SymKind::Builtin, name), pos, uses::VALUE);
            return self.builtin_value(pos, b.name, b.min as usize, b.max as usize);
        }
        self.c.ty.var()
    }

    fn args(&mut self, args: &[Expr]) -> Vec<Ty> {
        args.iter().map(|a| self.expr(a)).collect()
    }

    fn call(&mut self, e: &Expr, func: &Expr, args: &[Expr], method: bool) -> Ty {
        let Some(name) = func.ident() else {
            let ft = self.expr(func);
            let ats = self.args(args);
            return self.apply(e.pos, ft, ats, args);
        };
        if !method && let Some(t) = self.lookup(name) {
            self.c.expr_ty[func.id as usize] = t;
            let ats = self.args(args);
            return self.apply(e.pos, t, ats, args);
        }
        if let Some(d) = self.c.def(name) {
            self.rf(Sym::new(SymKind::Def, name), func.pos, uses::CALL);
            let (params, ret, nums) = self.c.inst_def(d);
            let ats = self.args(args);
            if ats.len() == params.len() {
                let hidden = crate::hints::hidden_builtin_fix(name);
                for (i, a) in ats.iter().enumerate() {
                    let what = format!("argument `{}` of `{name}`", d.params[i].name);
                    self.expect_fix(args[i].pos, *a, params[i], &what, &hidden);
                }
            }
            self.num_args(e.pos, e.id, d, nums);
            return ret;
        }
        if let Some(ci) = self.c.ctor(name) {
            let fnames = ci.fields.clone();
            self.rf(Sym::new(SymKind::Ctor, name), func.pos, uses::CALL);
            let (res, fields) = self.c.ctor_type(name);
            let ats = self.args(args);
            if ats.len() == fields.len() {
                for (i, a) in ats.iter().enumerate() {
                    let what = if fnames[i].is_empty() {
                        format!("field {} of `{name}`", i + 1)
                    } else {
                        format!("field `{}` of `{name}`", fnames[i])
                    };
                    self.expect(args[i].pos, *a, fields[i], &what);
                }
            }
            return res;
        }
        let ats = self.args(args);
        if let Some(b) = builtins::public(name) {
            self.rf(Sym::new(SymKind::Builtin, name), func.pos, uses::CALL);
            let r = self.c.ty.var();
            if ats.len() >= b.min as usize && ats.len() <= b.max as usize {
                self.builtin(e.pos, b.name, ats, r);
            }
            return r;
        }
        self.c.ty.var()
    }

    /// Calls a function value of type ft.
    fn apply(&mut self, pos: Pos, ft: Ty, args: Vec<Ty>, arg_exprs: &[Expr]) -> Ty {
        let r = self.c.ty.var();
        if self.c.ty.is_var(ft) {
            let f = self.c.ty.func(&args, r);
            self.c.ty.unify(ft, f);
            return r;
        }
        let arg_pos = arg_exprs.iter().map(|a| a.pos).collect();
        self.when_known(ft, Task::Apply { pos, args, arg_pos, r });
        r
    }

    /// The type of a builtin used as a function value taking n arguments.
    fn builtin_fn_ty(&mut self, pos: Pos, name: &'static str, n: usize) -> Ty {
        let params: Vec<Ty> = (0..n).map(|_| self.c.ty.var()).collect();
        let r = self.c.ty.var();
        self.builtin(pos, name, params.clone(), r);
        self.c.ty.func(&params, r)
    }

    /// Types a builtin used as a value. Its arity, when it has a choice, comes from how it is used.
    fn builtin_value(&mut self, pos: Pos, name: &'static str, min: usize, max: usize) -> Ty {
        if min == max {
            return self.builtin_fn_ty(pos, name, min);
        }
        let f = self.c.ty.var();
        self.pending.push(Pending::BuiltinValue { pos, name, min, max, f });
        f
    }

    /// Types a call of a builtin with arguments of types args, unifying its result with r. The
    /// alternative is chosen as soon as the argument types single one out.
    fn builtin(&mut self, pos: Pos, name: &str, args: Vec<Ty>, r: Ty) {
        if is_custom(name) {
            self.custom_builtin(pos, name, args, r);
            return;
        }
        let all = self.c.sigs.get(name);
        let alts: Rc<Vec<BSig>> = Rc::new(all.iter().filter(|s| s.params.len() == args.len()).cloned().collect());
        if !self.try_builtin(pos, name, &args, r, &alts, false) {
            self.pending.push(Pending::Builtin {
                pos,
                name: name.to_string(),
                args,
                r,
                alts,
            });
        }
    }

    fn try_builtin(&mut self, pos: Pos, name: &str, args: &[Ty], r: Ty, alts: &Rc<Vec<BSig>>, fin: bool) -> bool {
        let mut cands: Vec<&BSig> = vec![];
        let mut all_sure = true;
        let mut best: Option<usize> = None;
        let mut best_loose = 0;
        for s in alts.iter() {
            let (mut ok, mut sure, mut loose) = (true, true, 0);
            for (i, p) in s.params.iter().enumerate() {
                let (o, su, l) = fit(&self.c.ty, p, args[i]);
                ok = ok && o;
                sure = sure && su;
                loose += l;
            }
            if !ok {
                continue;
            }
            cands.push(s);
            all_sure = all_sure && sure;
            if best.is_none() || loose < best_loose {
                best = Some(cands.len() - 1);
                best_loose = loose;
            }
        }
        if cands.is_empty() {
            let got: Vec<String> = args.iter().map(|a| self.show(*a)).collect();
            let msg = format!("`{name}` does not take ({})", got.join(", "));
            let mut fix = format!("it takes {}", sig_list(name));
            let hint = crate::hints::grid_hint(name);
            if !hint.is_empty() && !args.is_empty() && self.c.ty.name(args[0]) == "Grid" {
                fix = hint.to_string();
            }
            let hint = crate::hints::map_hint(name);
            if !hint.is_empty() && !args.is_empty() && self.c.ty.name(args[0]) == "Map" {
                fix = hint.to_string();
            }
            let hint = crate::hints::float_hint(name);
            if !hint.is_empty() && !args.is_empty() && self.c.ty.name(args[0]) == "Float" {
                fix = hint.to_string();
            }
            let hint = crate::hints::arg_hint(name);
            if !hint.is_empty() {
                fix = hint.to_string();
            }
            self.err(pos, "E-TYPE-OPERAND", &fix, msg);
            return true;
        }
        if cands.len() > 1 && !all_sure {
            return fin;
        }
        let s = cands[best.unwrap()].clone();
        // A type parameter can stand for any type at run time, so it cannot pick the catch-all
        // alternative over a specific one: `repeat(x, n)` with `x: T` would repeat text when T is Text.
        for (i, p) in s.params.iter().enumerate() {
            if !self.c.ty.is_rigid(args[i]) || !is_tvar_te(p) {
                continue;
            }
            for o in alts.iter() {
                if !is_tvar_te(&o.params[i]) {
                    let msg = format!(
                        "`{name}` does different things for different types, so its argument {} cannot be the type \
                         parameter {}",
                        i + 1,
                        self.show(args[i])
                    );
                    self.err(pos, "E-TYPE-OPERAND", &format!("it takes {}", sig_list(name)), msg);
                    return true;
                }
            }
        }
        let mut env = HashMap::new();
        for (i, p) in s.params.iter().enumerate() {
            let pt = sig_ty(&mut self.c.ty, p, &mut env);
            self.expect(pos, args[i], pt, &format!("argument {} of `{name}`", i + 1));
        }
        let rt = sig_ty(&mut self.c.ty, &s.ret, &mut env);
        self.c.ty.unify(r, rt);
        if let Some(n) = env.get("N").copied() {
            self.numeric(pos, n, &format!("`{name}`"));
        }
        true
    }

    fn custom_builtin(&mut self, pos: Pos, name: &str, args: Vec<Ty>, r: Ty) {
        let what = format!("`{name}`");
        match name {
            "flat_map" => {
                let t = self.elem_of(pos, args[0], &what);
                let res = self.c.ty.var();
                let f = self.c.ty.func(&[t], res);
                self.expect(pos, args[1], f, "argument 2 of `flat_map`");
                let e = self.elem_of(pos, res, "the function passed to `flat_map`");
                let l = self.c.ty.con("List", &[e]);
                self.c.ty.unify(r, l);
            }
            "flatten" => {
                let inner = self.elem_of(pos, args[0], &what);
                let e = self.elem_of(pos, inner, &what);
                let l = self.c.ty.con("List", &[e]);
                self.c.ty.unify(r, l);
            }
            "transpose" => {
                let inner = self.elem_of(pos, args[0], &what);
                let e = self.elem_of(pos, inner, &what);
                let l = self.c.ty.con("List", &[e]);
                let ll = self.c.ty.con("List", &[l]);
                self.c.ty.unify(r, ll);
            }
            "bfs" => {
                let s = self.c.ty.var();
                let ls = self.c.ty.con("List", &[s]);
                let f = self.c.ty.func(&[s], ls);
                self.expect(pos, args[1], f, "argument 2 of `bfs`");
                if args.len() == 3 {
                    self.expect(pos, args[2], INT, "argument 3 of `bfs`");
                }
                let m = self.c.ty.con("Map", &[s, INT]);
                self.c.ty.unify(r, m);
                self.pending.push(Pending::Starts {
                    pos,
                    name: "bfs",
                    arg: args[0],
                    s,
                });
            }
            // shortest: (T or List[T] or Set[T], Fn(T) -> List[T], Fn(T) -> Bool or T[, Fn(T) -> Int]) ->
            // Option[Int]; dijkstra: the same with Fn(T) -> List[Pair[T, Int]], or only its first two ->
            // Map[T, Int]
            "shortest" | "dijkstra" => {
                let name = if name == "shortest" { "shortest" } else { "dijkstra" };
                let s = self.c.ty.var();
                let step = if name == "dijkstra" { self.c.ty.var() } else { s };
                let ls = self.c.ty.con("List", &[step]);
                let f = self.c.ty.func(&[s], ls);
                self.expect(pos, args[1], f, &format!("argument 2 of `{name}`"));
                if name == "dijkstra" {
                    self.pending.push(Pending::Step { pos, step, s });
                }
                if args.len() == 4 {
                    let h = self.c.ty.func(&[s], INT);
                    self.expect(pos, args[3], h, &format!("argument 4 of `{name}`"));
                }
                self.pending.push(Pending::Starts {
                    pos,
                    name,
                    arg: args[0],
                    s,
                });
                if args.len() == 2 {
                    let m = self.c.ty.con("Map", &[s, INT]);
                    self.c.ty.unify(r, m);
                    return;
                }
                let o = self.c.ty.con("Option", &[INT]);
                self.c.ty.unify(r, o);
                self.pending.push(Pending::Goal {
                    pos,
                    name,
                    arg: args[2],
                    s,
                });
            }
            _ => unreachable!(),
        }
    }

    fn lambda(&mut self, params: &[Param], body: &Expr) -> Ty {
        let ret = self.c.ty.var();
        self.fns.push(TFn {
            scopes: vec![HashMap::new()],
            ret,
            try_free: false,
        });
        let mut ps = vec![];
        for p in params {
            let mut t = self.c.ty.var();
            if let Some(te) = &p.ty {
                self.type_refs(Some(te));
                let owner = self.owner.clone();
                let tenv = self.tenv.clone();
                t = self.c.ty_of(Some(te), &tenv, Some(&owner));
            }
            self.declare(&p.name, t);
            ps.push(t);
        }
        let bt = self.expr(body);
        self.expect(body.pos, bt, ret, "the result of this `fn`");
        self.fns.pop();
        self.c.ty.func(&ps, ret)
    }
}
