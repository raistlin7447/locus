//! The compiler's shared state: the declarations of a module, registered before checking; the driver
//! that runs the checker (check.rs) and code generation (codegen.rs); and the references the query
//! tools read.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use crate::ast::*;
use crate::bytecode::Program;
use crate::diag::{Diag, Pos};
use crate::sigs::SigCache;
use crate::types::{Ty, Types, is_builtin_type, type_arity};

#[derive(Clone, Debug)]
pub struct CtorInfo {
    pub id: u32,
    pub ty: String,
    pub name: String,
    /// Empty strings for positional fields.
    pub fields: Vec<String>,
    pub is_record: bool,
    /// Every constructor of the union, for exhaustiveness.
    pub siblings: Vec<String>,
}

pub const SOME_ID: u32 = 0;
pub const NONE_ID: u32 = 1;
pub const OK_ID: u32 = 2;
pub const ERR_ID: u32 = 3;
pub const PAIR_ID: u32 = 4;
pub const POS_ID: u32 = 5;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub enum SymKind {
    Def,
    Const,
    Type,
    Ctor,
    Field,
    Test,
    Builtin,
}

impl SymKind {
    pub fn as_str(self) -> &'static str {
        match self {
            SymKind::Def => "def",
            SymKind::Const => "const",
            SymKind::Type => "type",
            SymKind::Ctor => "ctor",
            SymKind::Field => "field",
            SymKind::Test => "test",
            SymKind::Builtin => "builtin",
        }
    }
}

/// A top-level name: a def, const, type, constructor, field (Type.field), test or builtin.
#[derive(Clone, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct Sym {
    pub kind: SymKind,
    pub name: String,
}

impl Sym {
    pub fn new(kind: SymKind, name: &str) -> Sym {
        Sym {
            kind,
            name: name.to_string(),
        }
    }
    pub fn field(ty: &str, field: &str) -> Sym {
        Sym {
            kind: SymKind::Field,
            name: format!("{ty}.{field}"),
        }
    }
}

/// How a reference names its target.
pub mod uses {
    pub const CALL: &str = "call";
    pub const VALUE: &str = "value";
    pub const TYPE: &str = "type";
    pub const PATTERN: &str = "pattern";
    pub const RECORD: &str = "record";
    pub const FIELD: &str = "field";
    pub const FIELD_INIT: &str = "field_init";
    pub const TEST_CLAUSE: &str = "test_clause";
}

/// One resolved use of `to` inside the definition `from`; `pos` is where the name is spelled.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Ref {
    pub from: Sym,
    pub to: Sym,
    pub pos: Pos,
    pub use_: &'static str,
}

pub struct Compiler<'m> {
    pub m: &'m Module,
    pub diags: Vec<Diag>,
    pub ctors: Vec<CtorInfo>,
    pub ctor_idx: HashMap<String, u32>,
    /// Record types by type name (their constructor).
    pub records: HashMap<String, u32>,
    pub unions: HashMap<String, Vec<String>>,
    /// Defs by name: the index in m.defs of the first with that name.
    pub defs: HashMap<String, usize>,
    /// Constants by name: their global index (and the order globals are numbered in).
    pub globals: HashMap<String, usize>,
    pub global_names: Vec<String>,
    // Static types (types.rs, check.rs).
    pub ty: Types,
    /// Every checked expression's type, by expression id (`NO_TY` when unchecked).
    pub expr_ty: Vec<Ty>,
    pub const_ty: HashMap<String, Ty>,
    pub const_busy: HashSet<String>,
    /// The declaration each constant name refers to (the first).
    pub const_decl: HashMap<String, usize>,
    /// Types by name, Option, Result and Pair included, with the index of the module's declaration.
    pub tdecls: HashMap<String, (Rc<TypeDecl>, Option<usize>)>,
    pub ctor_decls: HashMap<String, Vec<Param>>,
    pub sigs: SigCache,
    /// A def's `T: Num` parameters, rigid, in order. Such a def compiles once per numeric
    /// instantiation (codegen.rs).
    pub num_params: HashMap<String, Vec<Ty>>,
    /// What a call or use (by expression id) of such a def gives its `T: Num` parameters.
    pub inst: HashMap<u32, Vec<Ty>>,
    // Resolved references, recorded for the query tools when want_refs is set.
    pub want_refs: bool,
    pub refs: Vec<Ref>,
}

pub const NO_TY: Ty = u32::MAX;

pub const KNOWN_EFFECTS: &[&str] = &["clock", "console", "io.fs.read", "io.fs.write", "net", "random"];

/// Checks and compiles a module. Returns the program, or every diagnostic found.
pub fn compile(m: &Module) -> Result<Program, Vec<Diag>> {
    let mut c = Compiler::new(m, false);
    c.front();
    let prog = crate::codegen::generate(&mut c);
    finish_diags(&mut c.diags);
    if c.diags.is_empty() {
        Ok(prog)
    } else {
        Err(std::mem::take(&mut c.diags))
    }
}

/// Runs registration, checking and the codegen checks, keeping the references, for the tools.
pub fn analyze(m: &Module) -> Compiler<'_> {
    let mut c = Compiler::new(m, true);
    c.front();
    let _ = crate::codegen::generate(&mut c);
    finish_diags(&mut c.diags);
    c
}

fn finish_diags(d: &mut [Diag]) {
    d.sort_by_key(|a| a.pos);
}

impl<'m> Compiler<'m> {
    pub fn new(m: &'m Module, want_refs: bool) -> Compiler<'m> {
        Compiler {
            m,
            diags: vec![],
            ctors: vec![],
            ctor_idx: HashMap::new(),
            records: HashMap::new(),
            unions: HashMap::new(),
            defs: HashMap::new(),
            globals: HashMap::new(),
            global_names: vec![],
            ty: Types::new(),
            expr_ty: vec![NO_TY; m.nexprs as usize],
            const_ty: HashMap::new(),
            const_busy: HashSet::new(),
            const_decl: HashMap::new(),
            tdecls: HashMap::new(),
            ctor_decls: HashMap::new(),
            sigs: SigCache::default(),
            num_params: HashMap::new(),
            inst: HashMap::new(),
            want_refs,
            refs: vec![],
        }
    }

    /// Registration and type checking.
    fn front(&mut self) {
        self.register_builtin_types();
        self.register_types();
        self.register_type_decls();
        self.register_defs();
        self.check_program();
        self.decl_refs();
    }

    pub fn err_at(&mut self, pos: Pos, owner: &str, code: &str, fix: &str, msg: String) {
        let mut d = Diag::new(code, &self.m.file, pos, msg);
        d.def = owner.to_string();
        d.fix = fix.to_string();
        self.diags.push(d);
    }

    pub fn ctor(&self, name: &str) -> Option<&CtorInfo> {
        self.ctor_idx.get(name).map(|&i| &self.ctors[i as usize])
    }

    pub fn def(&self, name: &str) -> Option<&'m Def> {
        self.defs.get(name).map(|&i| &self.m.defs[i])
    }

    fn add_ctor(&mut self, ty: &str, name: &str, fields: Vec<String>, is_record: bool, siblings: Vec<String>) -> u32 {
        let id = self.ctors.len() as u32;
        self.ctors.push(CtorInfo {
            id,
            ty: ty.into(),
            name: name.into(),
            fields,
            is_record,
            siblings,
        });
        self.ctor_idx.insert(name.into(), id);
        id
    }

    fn register_builtin_types(&mut self) {
        let opt = vec!["Some".to_string(), "None".to_string()];
        let res = vec!["Ok".to_string(), "Err".to_string()];
        self.add_ctor("Option", "Some", vec!["value".into()], false, opt.clone());
        self.add_ctor("Option", "None", vec![], false, opt.clone());
        self.add_ctor("Result", "Ok", vec!["value".into()], false, res.clone());
        self.add_ctor("Result", "Err", vec!["error".into()], false, res.clone());
        self.unions.insert("Option".into(), opt);
        self.unions.insert("Result".into(), res);
        let p = self.add_ctor("Pair", "Pair", vec!["first".into(), "second".into()], true, vec![]);
        self.records.insert("Pair".into(), p);
        let p = self.add_ctor("Pos", "Pos", vec!["r".into(), "c".into()], true, vec![]);
        self.records.insert("Pos".into(), p);
    }

    fn check_snake(&mut self, pos: Pos, owner: &str, what: &str, name: &str) {
        if !is_snake(name) {
            self.err_at(
                pos,
                owner,
                "E-NAME-CASE",
                &format!("rename to `{}`", to_snake(name)),
                format!("{what} `{name}` must be snake_case"),
            );
        }
    }

    fn register_types(&mut self) {
        let m = self.m;
        for td in &m.types {
            if !is_pascal(&td.name) {
                self.err_at(
                    td.pos,
                    "",
                    "E-NAME-CASE",
                    "",
                    format!("type `{}` must be PascalCase", td.name),
                );
            }
            if is_builtin_type(&td.name) || self.records.contains_key(&td.name) || self.unions.contains_key(&td.name) {
                let fix = match td.name.as_str() {
                    "Pos" => {
                        "`Pos` is built in: `Pos(r, c)` with fields `r` and `c`, and `+`/`-`; use it or rename yours"
                    }
                    "Grid" => "`Grid[T]` is built in: `grid(text)` reads one; rename yours",
                    "Frac" => "`Frac` is built in: `frac(n, d)` is an exact fraction; use it or rename yours",
                    _ => "",
                };
                self.err_at(
                    td.pos,
                    "",
                    "E-NAME-DUPLICATE",
                    fix,
                    format!("type `{}` is already defined", td.name),
                );
                continue;
            }
            if !td.is_union {
                let mut fields = vec![];
                for f in &td.fields {
                    self.check_snake(f.pos, &td.name, "field", &f.name);
                    fields.push(f.name.clone());
                }
                let id = self.add_ctor(&td.name, &td.name, fields, true, vec![]);
                self.records.insert(td.name.clone(), id);
                continue;
            }
            let names: Vec<String> = td.ctors.iter().map(|c| c.name.clone()).collect();
            self.unions.insert(td.name.clone(), names.clone());
            for cd in &td.ctors {
                if !is_pascal(&cd.name) {
                    self.err_at(
                        cd.pos,
                        &td.name,
                        "E-NAME-CASE",
                        "",
                        format!("constructor `{}` must be PascalCase", cd.name),
                    );
                }
                if self.ctor_idx.contains_key(&cd.name) {
                    self.err_at(
                        cd.pos,
                        &td.name,
                        "E-NAME-DUPLICATE",
                        "",
                        format!("constructor `{}` is already defined", cd.name),
                    );
                    continue;
                }
                let fields = cd.fields.iter().map(|f| f.name.clone()).collect();
                self.add_ctor(&td.name, &cd.name, fields, false, names.clone());
            }
        }
    }

    /// Records the declaration behind every type and constructor, including the built-in Option, Result
    /// and Pair, so the checker can instantiate them.
    fn register_type_decls(&mut self) {
        let tp = |n: &str| Some(TypeExpr::named(n));
        let prm = |n: &str, t: &str| Param {
            name: n.into(),
            ty: tp(t),
            pos: Pos::default(),
        };
        let ctor = |n: &str, fields: Vec<Param>| CtorDecl {
            name: n.into(),
            fields,
            pos: Pos::default(),
        };
        let decl = |n: &str, tps: &[&str], is_union, fields, ctors| TypeDecl {
            pos: Pos::default(),
            name_pos: Pos::default(),
            end_pos: Pos::default(),
            name: n.into(),
            tparams: tps.iter().map(|s| s.to_string()).collect(),
            is_union,
            fields,
            ctors,
        };
        let builtin = vec![
            decl(
                "Option",
                &["T"],
                true,
                vec![],
                vec![ctor("Some", vec![prm("value", "T")]), ctor("None", vec![])],
            ),
            decl(
                "Result",
                &["T", "E"],
                true,
                vec![],
                vec![
                    ctor("Ok", vec![prm("value", "T")]),
                    ctor("Err", vec![prm("error", "E")]),
                ],
            ),
            decl(
                "Pair",
                &["A", "B"],
                false,
                vec![prm("first", "A"), prm("second", "B")],
                vec![],
            ),
            decl("Pos", &[], false, vec![prm("r", "Int"), prm("c", "Int")], vec![]),
        ];
        let m = self.m;
        let all: Vec<(Rc<TypeDecl>, Option<usize>)> = builtin
            .into_iter()
            .map(|d| (Rc::new(d), None))
            .chain(m.types.iter().enumerate().map(|(i, d)| (Rc::new(d.clone()), Some(i))))
            .collect();
        for (td, src) in all {
            // register_types rejects a user type named like a built-in one, and keeps the first of two.
            if src.is_some() && (is_builtin_type(&td.name) || self.tdecls.contains_key(&td.name)) {
                continue;
            }
            self.tdecls.insert(td.name.clone(), (td.clone(), src));
            if !td.is_union {
                self.ctor_decls.insert(td.name.clone(), td.fields.clone());
            }
            for cd in &td.ctors {
                if self.ctor(&cd.name).is_some_and(|ci| ci.ty == td.name) && !self.ctor_decls.contains_key(&cd.name) {
                    self.ctor_decls.insert(cd.name.clone(), cd.fields.clone());
                }
            }
        }
        // Field annotations are checked once here; instantiation later converts them silently.
        for (i, td) in m.types.iter().enumerate() {
            if self.tdecls.get(&td.name).is_none_or(|(_, s)| *s != Some(i)) {
                continue;
            }
            let mut env = HashMap::new();
            for p in &td.tparams {
                let r = self.ty.rigid(p);
                env.insert(p.clone(), r);
            }
            let fields = td.fields.iter().chain(td.ctors.iter().flat_map(|c| c.fields.iter()));
            let owner = td.name.clone();
            for f in fields {
                self.ty_of(f.ty.as_ref(), &env, Some(&owner));
            }
        }
    }

    fn register_defs(&mut self) {
        let m = self.m;
        for (i, d) in m.defs.iter().enumerate() {
            self.check_snake(d.pos, "", "function", &d.name);
            if self.defs.contains_key(&d.name) {
                self.err_at(
                    d.pos,
                    "",
                    "E-NAME-DUPLICATE",
                    "",
                    format!("function `{}` is already defined", d.name),
                );
                continue;
            }
            self.defs.insert(d.name.clone(), i);
        }
        let mut tests = HashSet::new();
        for t in &m.tests {
            self.check_snake(t.pos, "", "test", &t.name);
            if !tests.insert(t.name.clone()) {
                self.err_at(
                    t.pos,
                    "",
                    "E-NAME-DUPLICATE",
                    "",
                    format!("test `{}` is already defined", t.name),
                );
            }
        }
        for d in &m.defs {
            for (i, tn) in d.tests.iter().enumerate() {
                if !tests.contains(tn) {
                    self.err_at(
                        d.test_pos[i],
                        &d.name,
                        "E-TEST-UNDEFINED",
                        &format!("define `test {tn} ... end {tn}`"),
                        format!("`{}` names test `{tn}`, which does not exist", d.name),
                    );
                }
            }
            for (i, e) in d.effects.iter().enumerate() {
                if !KNOWN_EFFECTS.contains(&e.as_str()) {
                    self.err_at(
                        d.eff_pos[i],
                        &d.name,
                        "E-EFFECT-UNKNOWN",
                        "",
                        format!("unknown effect `{e}` (known: {})", KNOWN_EFFECTS.join(", ")),
                    );
                }
            }
        }
        for k in &m.consts {
            self.check_snake(k.pos, "", "constant", &k.name);
            if self.globals.contains_key(&k.name) || self.defs.contains_key(&k.name) {
                self.err_at(
                    k.pos,
                    "",
                    "E-NAME-DUPLICATE",
                    "",
                    format!("`{}` is already defined", k.name),
                );
                continue;
            }
            self.globals.insert(k.name.clone(), self.global_names.len());
            self.global_names.push(k.name.clone());
        }
    }

    /// Converts an annotation to a type. env maps type parameters in scope to their types. With an
    /// owner, unknown names and wrong argument counts are reported (once per annotation).
    pub fn ty_of(&mut self, te: Option<&TypeExpr>, env: &HashMap<String, Ty>, owner: Option<&str>) -> Ty {
        let Some(te) = te else { return self.ty.var() };
        if te.args.is_empty()
            && let Some(t) = env.get(&te.name)
        {
            return *t;
        }
        let mut args: Vec<Ty> = te.args.iter().map(|a| self.ty_of(Some(a), env, owner)).collect();
        if te.name == "Fn" {
            if args.is_empty() {
                if let Some(o) = owner {
                    self.err_at(
                        te.pos,
                        o,
                        "E-TYPE-ARGS",
                        "write it as `Fn(Int) -> Int`",
                        "`Fn` needs parameter and result types".into(),
                    );
                }
                return self.ty.var();
            }
            return self.ty.con("Fn", &args);
        }
        let mut arity = type_arity(&te.name);
        if arity.is_none()
            && let Some((td, _)) = self.tdecls.get(&te.name)
        {
            arity = Some(td.tparams.len());
        }
        let Some(arity) = arity else {
            if let Some(o) = owner {
                if te.name.len() == 1 && is_upper(&te.name) {
                    self.err_at(
                        te.pos,
                        o,
                        "E-TYPE-UNKNOWN",
                        &format!("declare it: `def f[{}](...)`", te.name),
                        format!("type parameter `{}` is not declared", te.name),
                    );
                } else {
                    self.err_at(te.pos, o, "E-TYPE-UNKNOWN", "", format!("unknown type `{}`", te.name));
                }
            }
            return self.ty.var();
        };
        if args.len() != arity {
            if let Some(o) = owner {
                let plural = if arity == 1 { "" } else { "s" };
                self.err_at(
                    te.pos,
                    o,
                    "E-TYPE-ARGS",
                    "",
                    format!("`{}` takes {arity} type argument{plural}, got {}", te.name, args.len()),
                );
            }
            args.truncate(arity);
            while args.len() < arity {
                let v = self.ty.var();
                args.push(v);
            }
        }
        self.ty.con(&te.name, &args)
    }

    /// Instantiates a constructor: the type of the values it builds and of its fields.
    pub fn ctor_type(&mut self, ctor_name: &str) -> (Ty, Vec<Ty>) {
        let Some(ci) = self.ctor(ctor_name) else {
            return (self.ty.var(), vec![]);
        };
        let tyname = ci.ty.clone();
        let Some((td, _)) = self.tdecls.get(&tyname).cloned() else {
            return (self.ty.var(), vec![]);
        };
        let mut env = HashMap::new();
        let mut args = vec![];
        for p in &td.tparams {
            let v = self.ty.var();
            env.insert(p.clone(), v);
            args.push(v);
        }
        let decls = self.ctor_decls.get(ctor_name).cloned().unwrap_or_default();
        let fields = decls.iter().map(|f| self.ty_of(f.ty.as_ref(), &env, None)).collect();
        (self.ty.con(&td.name, &args), fields)
    }

    /// The type of field `name` of a value of type t (a record or union), or None when no constructor of t
    /// has that field; and whether the constructors that have it agree on its type.
    pub fn field_of(&mut self, t: Ty, name: &str) -> (Option<Ty>, bool) {
        if self.ty.is_rigid(t) {
            return (None, false);
        }
        let tn = self.ty.name(t).to_string();
        let Some((td, _)) = self.tdecls.get(&tn).cloned() else {
            return (None, false);
        };
        let targs = self.ty.args(t);
        let mut env = HashMap::new();
        for (i, p) in td.tparams.iter().enumerate() {
            if i < targs.len() {
                env.insert(p.clone(), targs[i]);
            }
        }
        let mut ft: Option<Ty> = None;
        let mut consistent = true;
        let lists = std::iter::once(&td.fields).chain(td.ctors.iter().map(|c| &c.fields));
        for fs in lists {
            for f in fs {
                if f.name != name {
                    continue;
                }
                let t = self.ty_of(f.ty.as_ref(), &env, None);
                match ft {
                    None => ft = Some(t),
                    Some(prev) => {
                        if !self.ty.unify(prev, t) {
                            consistent = false;
                        }
                    }
                }
            }
        }
        (ft, consistent)
    }

    /// The final static type of an expression, if the checker gave it one.
    pub fn ty_at(&self, e: &Expr) -> Option<Ty> {
        let t = *self.expr_ty.get(e.id as usize)?;
        if t == NO_TY { None } else { Some(self.ty.prune(t)) }
    }

    // ---- references for the tools ----

    pub fn add_ref(&mut self, from: &Sym, to: Sym, pos: Pos, use_: &'static str) {
        if self.want_refs {
            self.refs.push(Ref {
                from: from.clone(),
                to,
                pos,
                use_,
            });
        }
    }

    /// Records the declared types an annotation names, resolving names as ty_of does.
    pub fn type_refs(&mut self, from: &Sym, te: Option<&TypeExpr>, tparams: &dyn Fn(&str) -> bool) {
        let Some(te) = te else { return };
        if !self.want_refs {
            return;
        }
        if (!tparams(&te.name) || !te.args.is_empty()) && self.tdecls.contains_key(&te.name) {
            self.refs.push(Ref {
                from: from.clone(),
                to: Sym::new(SymKind::Type, &te.name),
                pos: te.pos,
                use_: uses::TYPE,
            });
        }
        for a in &te.args {
            self.type_refs(from, Some(a), tparams);
        }
    }

    /// The references the checker does not see: field types in type declarations and the tests a def's
    /// `test` clause names.
    fn decl_refs(&mut self) {
        if !self.want_refs {
            return;
        }
        let m = self.m;
        for (i, td) in m.types.iter().enumerate() {
            if self.tdecls.get(&td.name).is_none_or(|(_, s)| *s != Some(i)) {
                continue;
            }
            let from = Sym::new(SymKind::Type, &td.name);
            let tps = td.tparams.clone();
            let is_tp = move |n: &str| tps.iter().any(|p| p == n);
            for f in td.fields.iter().chain(td.ctors.iter().flat_map(|c| c.fields.iter())) {
                self.type_refs(&from, f.ty.as_ref(), &is_tp);
            }
        }
        let tests: HashSet<&str> = m.tests.iter().map(|t| t.name.as_str()).collect();
        for d in &m.defs {
            for (i, tn) in d.tests.iter().enumerate() {
                if tests.contains(tn.as_str()) {
                    self.refs.push(Ref {
                        from: Sym::new(SymKind::Def, &d.name),
                        to: Sym::new(SymKind::Test, tn),
                        pos: d.test_pos[i],
                        use_: uses::TEST_CLAUSE,
                    });
                }
            }
        }
    }
}

pub fn is_snake(s: &str) -> bool {
    let b = s.as_bytes();
    if b.is_empty() || !(b[0].is_ascii_lowercase() || b[0] == b'_') {
        return false;
    }
    b.iter()
        .all(|&c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
}

pub fn is_pascal(s: &str) -> bool {
    is_upper(s) && !s.contains('_')
}

pub fn to_snake(s: &str) -> String {
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if c.is_ascii_uppercase() {
            if i > 0 {
                out.push('_');
            }
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

pub fn edit_distance(a: &str, b: &str) -> usize {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut cur = vec![0; b.len() + 1];
        cur[0] = i;
        for j in 1..=b.len() {
            let cost = if a[i - 1] == b[j - 1] { 0 } else { 1 };
            cur[j] = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + cost);
        }
        prev = cur;
    }
    prev[b.len()]
}

/// The candidate nearest to name by edit distance, if any is within 2 edits (ties: the first in order).
pub fn closest(name: &str, cands: &mut [String]) -> String {
    cands.sort();
    let (mut best, mut bd) = (String::new(), 3);
    for c in cands.iter() {
        let d = edit_distance(name, c);
        if d < bd {
            best = c.clone();
            bd = d;
        }
    }
    best
}
