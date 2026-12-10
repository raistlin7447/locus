//! Where a None or Err came from (DESIGN.md, "A failure on a None or Err says where it was made").
//! Without --release, a def that returns an Option or Result notes each None or Err it returns: the line
//! that returned it, unless the value is the result of a call the def returns as its own (under `?` or
//! `return`, or the call its body ends in), in which case the def only adds its name to the callee's
//! note (`Vm::note_return`). A failure on that value in the caller (`unwrap`, a `let Some(..)` /
//! `let Ok(..)`, `fail` in a `None` / `Err` arm) that reads the call directly or through a `let` names
//! the line and the defs that passed it up (`Vm::prov_note`). This module finds, before a body is
//! compiled, the calls that take part.

use std::collections::{HashMap, HashSet};

use crate::ast::*;

#[derive(Default)]
pub struct ProvMarks {
    /// Calls whose result the def returns as its own.
    pub pass: HashSet<ExprId>,
    /// Calls whose result some failure site reads.
    pub read: HashSet<ExprId>,
    /// Failure site (an unwrap or fail call) -> the call it reads.
    pub sites: HashMap<ExprId, ExprId>,
    /// The value of a `let Some(..)` / `let Ok(..)` -> the call it reads.
    pub lets: HashMap<ExprId, ExprId>,
}

type Env = HashMap<String, ExprId>;

/// The marks of a def's or test's body; pass is set for a def that returns an Option or Result. Lambdas
/// are left out: they run in frames of their own.
pub fn scan(b: &Block, pass: bool) -> ProvMarks {
    let mut m = ProvMarks::default();
    if pass {
        m.tail_block(b);
    }
    m.block(b, &Env::new(), pass);
    m
}

/// The call whose result x is: x itself, or the call a `let` bound x's name to.
fn call_of(x: &Expr, env: &Env) -> Option<ExprId> {
    match &x.kind {
        ExprKind::Call { .. } => Some(x.id),
        ExprKind::Ident(n) => env.get(n).copied(),
        _ => None,
    }
}

/// x when it calls name with one argument, and that argument.
fn call_to<'e>(x: &'e Expr, name: &str) -> Option<&'e Expr> {
    match &x.kind {
        ExprKind::Call { func, args, .. } if args.len() == 1 && func.ident() == Some(name) => Some(&args[0]),
        _ => None,
    }
}

fn unbind(p: &Pattern, env: &mut Env) {
    match &p.kind {
        PatKind::Bind(n) => {
            env.remove(n);
        }
        PatKind::Ctor { args, .. } | PatKind::Text(args) => {
            for a in args {
                unbind(a, env);
            }
        }
        _ => {}
    }
}

impl ProvMarks {
    fn tail(&mut self, e: &Expr) {
        match &e.kind {
            ExprKind::Call { .. } => {
                self.pass.insert(e.id);
            }
            ExprKind::If { thens, els, .. } => {
                for b in thens {
                    self.tail_block(b);
                }
                if let Some(b) = els {
                    self.tail_block(b);
                }
            }
            ExprKind::Match { arms, .. } => {
                for a in arms {
                    self.tail(&a.body);
                }
            }
            ExprKind::Block(b) => self.tail_block(b),
            _ => {}
        }
    }

    fn tail_block(&mut self, b: &Block) {
        if let Some(Stmt::Expr { x, .. }) = b.stmts.last() {
            self.tail(x);
        }
    }

    fn site(&mut self, at: ExprId, c: Option<ExprId>) {
        if let Some(c) = c {
            self.sites.insert(at, c);
            self.read.insert(c);
        }
    }

    fn block(&mut self, b: &Block, env: &Env, pass: bool) {
        let mut env = env.clone();
        for s in &b.stmts {
            match s {
                Stmt::Let { pat, x, mutable, .. } => {
                    self.expr(x, &env, pass);
                    if let PatKind::Ctor { name, .. } = &pat.kind
                        && (name == "Some" || name == "Ok")
                        && let Some(c) = call_of(x, &env)
                    {
                        self.lets.insert(x.id, c);
                        self.read.insert(c);
                    }
                    unbind(pat, &mut env);
                    if let PatKind::Bind(n) = &pat.kind
                        && !*mutable
                        && matches!(x.kind, ExprKind::Call { .. })
                    {
                        env.insert(n.clone(), x.id);
                    }
                }
                Stmt::Assign { target, x, .. } => {
                    self.expr(target, &env, pass);
                    self.expr(x, &env, pass);
                }
                Stmt::Expr { x, .. } => self.expr(x, &env, pass),
            }
        }
    }

    fn expr(&mut self, e: &Expr, env: &Env, pass: bool) {
        match &e.kind {
            ExprKind::Call { func, args, .. } => {
                if let Some(a) = call_to(e, "unwrap") {
                    self.site(e.id, call_of(a, env));
                }
                if func.ident().is_none() {
                    self.expr(func, env, pass);
                }
                for a in args {
                    self.expr(a, env, pass);
                }
            }
            ExprKind::Try(x) => {
                if pass && matches!(x.kind, ExprKind::Call { .. }) {
                    self.pass.insert(x.id);
                }
                self.expr(x, env, pass);
            }
            ExprKind::Return(x) => {
                if pass {
                    self.tail(x);
                }
                self.expr(x, env, pass);
            }
            ExprKind::Match { scrut, arms } => {
                self.expr(scrut, env, pass);
                let read = call_of(scrut, env);
                for a in arms {
                    let mut arm_env = env.clone();
                    unbind(&a.pat, &mut arm_env);
                    if let PatKind::Ctor { name, .. } = &a.pat.kind
                        && (name == "None" || name == "Err")
                        && read.is_some()
                    {
                        self.fail_sites(&a.body, read);
                    }
                    if let Some(g) = &a.guard {
                        self.expr(g, &arm_env, pass);
                    }
                    self.expr(&a.body, &arm_env, pass);
                }
            }
            ExprKind::If { conds, thens, els } => {
                for c in conds {
                    self.expr(c, env, pass);
                }
                for b in thens {
                    self.block(b, env, pass);
                }
                if let Some(b) = els {
                    self.block(b, env, pass);
                }
            }
            ExprKind::Block(b) => self.block(b, env, pass),
            ExprKind::For { pats, iter, body } => {
                self.expr(iter, env, pass);
                let mut inner = env.clone();
                for p in pats {
                    unbind(p, &mut inner);
                }
                self.block(body, &inner, pass);
            }
            ExprKind::While { cond, body } => {
                self.expr(cond, env, pass);
                self.block(body, env, pass);
            }
            ExprKind::With { x, fields } => {
                self.expr(x, env, pass);
                for f in fields {
                    self.expr(&f.x, env, pass);
                }
            }
            ExprKind::List(xs) => {
                for x in xs {
                    self.expr(x, env, pass);
                }
            }
            ExprKind::Record { fields, .. } => {
                for f in fields {
                    self.expr(&f.x, env, pass);
                }
            }
            ExprKind::Field { x, .. } | ExprKind::Unary { x, .. } => self.expr(x, env, pass),
            ExprKind::Index { x, idx } => {
                self.expr(x, env, pass);
                self.expr(idx, env, pass);
            }
            ExprKind::Binary { l, r, .. } => {
                self.expr(l, env, pass);
                self.expr(r, env, pass);
            }
            ExprKind::Range { lo, hi, .. } => {
                self.expr(lo, env, pass);
                self.expr(hi, env, pass);
            }
            _ => {}
        }
    }

    /// Marks a `fail(..)` that is a `None` or `Err` arm's body, or a statement of it.
    fn fail_sites(&mut self, body: &Expr, read: Option<ExprId>) {
        if call_to(body, "fail").is_some() {
            self.site(body.id, read);
            return;
        }
        if let ExprKind::Block(b) = &body.kind {
            for s in &b.stmts {
                if let Stmt::Expr { x, .. } = s
                    && call_to(x, "fail").is_some()
                {
                    self.site(x.id, read);
                }
            }
        }
    }
}
