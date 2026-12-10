//! Source text to a Module. Parsing stops at the first syntax error.

use crate::ast::*;
use crate::diag::{Diag, Pos};
use crate::hints;
use crate::lexer::{TokKind, Token, lex};

type PResult<T> = Result<T, Diag>;

pub struct Parser {
    file: String,
    toks: Vec<Token>,
    i: usize,
    /// The `_` placeholders not yet claimed by a call argument: (expression id, position).
    holes: Vec<(ExprId, Pos)>,
    next_id: ExprId,
}

pub fn parse(file: &str, src: &str) -> Result<Module, Diag> {
    let toks = lex(file, src)?;
    let mut p = Parser::new(file, toks);
    p.module()
}

impl Parser {
    pub fn new(file: &str, toks: Vec<Token>) -> Parser {
        Parser {
            file: file.into(),
            toks,
            i: 0,
            holes: vec![],
            next_id: 0,
        }
    }

    fn cur(&self) -> &Token {
        &self.toks[self.i]
    }

    fn peek(&self) -> &Token {
        &self.toks[(self.i + 1).min(self.toks.len() - 1)]
    }

    fn next(&mut self) -> Token {
        let t = self.toks[self.i].clone();
        self.i += 1;
        t
    }

    fn mk(&mut self, pos: Pos, kind: ExprKind) -> Expr {
        let id = self.next_id;
        self.next_id += 1;
        Expr { id, pos, kind }
    }

    fn err(&self, pos: Pos, code: &str, msg: String) -> Diag {
        let mut fix = "";
        let t = self.cur();
        if t.pos == pos {
            let prev = if self.i > 0 { Some(&self.toks[self.i - 1]) } else { None };
            fix = hints::token_hint(prev, t);
        }
        Diag::new(code, &self.file, pos, msg).with_fix(fix)
    }

    fn is(&self, kind: TokKind, text: &str) -> bool {
        let t = self.cur();
        t.kind == kind && t.text == text
    }

    fn is_kw(&self, s: &str) -> bool {
        self.is(TokKind::Keyword, s)
    }

    fn is_punct(&self, s: &str) -> bool {
        self.is(TokKind::Punct, s)
    }

    fn accept(&mut self, kind: TokKind, text: &str) -> bool {
        if self.is(kind, text) {
            self.i += 1;
            true
        } else {
            false
        }
    }

    fn expect_punct(&mut self, s: &str) -> PResult<Token> {
        if !self.is_punct(s) {
            return Err(self.err(
                self.cur().pos,
                "E-PARSE-EXPECTED",
                format!("expected `{s}`, found {}", describe(self.cur())),
            ));
        }
        Ok(self.next())
    }

    fn expect_kw(&mut self, s: &str) -> PResult<Token> {
        if !self.is_kw(s) {
            return Err(self.err(
                self.cur().pos,
                "E-PARSE-EXPECTED",
                format!("expected `{s}`, found {}", describe(self.cur())),
            ));
        }
        Ok(self.next())
    }

    fn ident(&mut self) -> PResult<Token> {
        if self.cur().kind != TokKind::Ident {
            return Err(self.err(
                self.cur().pos,
                "E-PARSE-EXPECTED",
                format!("expected a name, found {}", describe(self.cur())),
            ));
        }
        Ok(self.next())
    }

    /// Consumes `end <label>`, reporting which construct was left open; returns the label's position.
    fn close_block(&mut self, label: &str, opened: Pos) -> PResult<Pos> {
        let t = self.cur().clone();
        let fix = format!("every block closes with `end` and its label: write `end {label}`");
        if !self.is_kw("end") {
            return Err(Diag::new(
                "E-PARSE-TERMINATOR",
                &self.file,
                t.pos,
                format!(
                    "expected `end {label}` to close the block opened at {opened}, found {}",
                    describe(&t)
                ),
            )
            .with_fix(fix));
        }
        self.next();
        let lt = self.cur().clone();
        if lt.text != label || (lt.kind != TokKind::Ident && lt.kind != TokKind::Keyword) {
            return Err(Diag::new(
                "E-PARSE-TERMINATOR",
                &self.file,
                lt.pos,
                format!(
                    "expected `end {label}` to close the block opened at {opened}, found `end {}`",
                    lt.text
                ),
            )
            .with_fix(fix));
        }
        self.next();
        Ok(lt.pos)
    }

    // ---- top level ----

    pub fn module(&mut self) -> PResult<Module> {
        let mut m = Module {
            file: self.file.clone(),
            ..Default::default()
        };
        if self.accept(TokKind::Keyword, "namespace") {
            m.namespace = self.dotted()?;
        }
        while self.cur().kind != TokKind::Eof {
            let private = self.accept(TokKind::Keyword, "private");
            if self.is_kw("def") {
                let mut d = self.def()?;
                d.private = private;
                m.defs.push(d);
            } else if self.is_kw("type") {
                m.types.push(self.type_decl()?);
            } else if self.is_kw("const") {
                m.consts.push(self.const_decl()?);
            } else if self.is_kw("test") {
                m.tests.push(self.test_decl()?);
            } else {
                return Err(self.err(
                    self.cur().pos,
                    "E-PARSE-TOPLEVEL",
                    format!(
                        "expected `def`, `type`, `const` or `test` at top level, found {}",
                        describe(self.cur())
                    ),
                ));
            }
            if let Some(&(_, pos)) = self.holes.first() {
                return Err(hole_err(
                    &self.file,
                    pos,
                    "`_` stands for a value only inside a call argument",
                    "write `fn(x) => ...`, or use `_` in an argument such as `xs.map(_ * 2)`",
                ));
            }
        }
        m.nexprs = self.next_id;
        Ok(m)
    }

    fn dotted(&mut self) -> PResult<String> {
        let mut parts = vec![self.ident()?.text];
        while self.is_punct(".") {
            self.next();
            parts.push(self.ident()?.text);
        }
        Ok(parts.join("."))
    }

    /// Parses `[A, B]`; with bounds (a def), each name may take constraints: `[T: Num]`, and
    /// `T: A + B` parses so the checker can say which one is not a constraint.
    fn type_params(&mut self, mut bounds: Option<&mut Vec<TBound>>) -> PResult<Vec<String>> {
        let mut ps = vec![];
        if self.is_punct("[") {
            self.next();
            while !self.is_punct("]") {
                let name = self.ident()?.text;
                if let Some(bs) = bounds.as_deref_mut()
                    && self.accept(TokKind::Punct, ":")
                {
                    loop {
                        let b = self.ident()?;
                        bs.push(TBound {
                            param: name.clone(),
                            name: b.text,
                            pos: b.pos,
                        });
                        if !self.accept(TokKind::Punct, "+") {
                            break;
                        }
                    }
                }
                ps.push(name);
                if !self.accept(TokKind::Punct, ",") {
                    break;
                }
            }
            self.expect_punct("]")?;
        }
        Ok(ps)
    }

    fn params(&mut self) -> PResult<Vec<Param>> {
        self.expect_punct("(")?;
        let mut ps = vec![];
        while !self.is_punct(")") {
            let t = self.ident()?;
            let mut prm = Param {
                name: t.text,
                ty: None,
                pos: t.pos,
            };
            if self.accept(TokKind::Punct, ":") {
                prm.ty = Some(self.type_expr()?);
            }
            ps.push(prm);
            if !self.accept(TokKind::Punct, ",") {
                break;
            }
        }
        self.expect_punct(")")?;
        Ok(ps)
    }

    pub fn type_expr(&mut self) -> PResult<TypeExpr> {
        let t = self.ident()?;
        let mut te = TypeExpr {
            name: t.text.clone(),
            args: vec![],
            pos: t.pos,
        };
        if t.text == "Fn" && self.is_punct("(") {
            self.next();
            while !self.is_punct(")") {
                te.args.push(self.type_expr()?);
                if !self.accept(TokKind::Punct, ",") {
                    break;
                }
            }
            self.expect_punct(")")?;
            self.expect_punct("->")?;
            te.args.push(self.type_expr()?);
            return Ok(te);
        }
        if self.is_punct("[") && !self.cur().nl {
            self.next();
            while !self.is_punct("]") {
                te.args.push(self.type_expr()?);
                if !self.accept(TokKind::Punct, ",") {
                    break;
                }
            }
            self.expect_punct("]")?;
        }
        Ok(te)
    }

    /// Parses a builtin signature such as `(Seq[T], Int) -> List[T]`.
    pub fn signature(&mut self) -> PResult<(Vec<TypeExpr>, TypeExpr)> {
        let mut params = vec![];
        self.expect_punct("(")?;
        while !self.is_punct(")") {
            params.push(self.type_expr()?);
            if !self.accept(TokKind::Punct, ",") {
                break;
            }
        }
        self.expect_punct(")")?;
        self.expect_punct("->")?;
        Ok((params, self.type_expr()?))
    }

    fn def(&mut self) -> PResult<Def> {
        let start = self.expect_kw("def")?.pos;
        let name = self.ident()?;
        let mut tbounds = vec![];
        let tparams = self.type_params(Some(&mut tbounds))?;
        let params = self.params()?;
        for prm in &params {
            if prm.ty.is_none() {
                return Err(self.err(
                    prm.pos,
                    "E-PARSE-PARAM-TYPE",
                    format!(
                        "parameter `{}` of `{}` needs a type, as in `{}: Int`",
                        prm.name, name.text, prm.name
                    ),
                ));
            }
        }
        if !self.is_punct("->") {
            return Err(self.err(
                self.cur().pos,
                "E-PARSE-RETURN-TYPE",
                format!(
                    "`{}` needs a return type, as in `-> Int`, before its clauses",
                    name.text
                ),
            ));
        }
        self.next();
        let ret = self.type_expr()?;
        let mut d = Def {
            pos: start,
            name_pos: name.pos,
            body_pos: Pos::default(),
            end_pos: Pos::default(),
            name: name.text.clone(),
            tparams,
            tbounds,
            params,
            ret,
            effects: vec![],
            eff_pos: vec![],
            requires: vec![],
            ensures: vec![],
            why: String::new(),
            tests: vec![],
            test_pos: vec![],
            body: Block {
                pos: Pos::default(),
                stmts: vec![],
            },
            private: false,
        };
        let mut order = 0;
        while !self.is_kw("body") {
            let t = self.cur().clone();
            let (n, kw) = match (t.kind, t.text.as_str()) {
                (TokKind::Keyword, "effects") => (1, "effects"),
                (TokKind::Keyword, "requires") => (2, "requires"),
                (TokKind::Keyword, "ensures") => (3, "ensures"),
                (TokKind::Keyword, "why") => (4, "why"),
                (TokKind::Keyword, "test") => (5, "test"),
                _ => {
                    return Err(self.err(
                        t.pos,
                        "E-PARSE-EXPECTED",
                        format!(
                            "expected `body` or a clause (effects, requires, ensures, why, test) in `{}`, found {}",
                            d.name,
                            describe(&t)
                        ),
                    ));
                }
            };
            if n < order {
                return Err(self.err(
                    self.cur().pos,
                    "E-PARSE-CLAUSE-ORDER",
                    format!("`{kw}` is out of order; clauses go effects, requires, ensures, why, test, then body"),
                ));
            }
            order = n;
            self.next();
            match n {
                1 => {
                    self.expect_punct("[")?;
                    while !self.is_punct("]") {
                        let pos = self.cur().pos;
                        d.effects.push(self.dotted()?);
                        d.eff_pos.push(pos);
                        if !self.accept(TokKind::Punct, ",") {
                            break;
                        }
                    }
                    self.expect_punct("]")?;
                }
                2 => {
                    let e = self.expr()?;
                    d.requires.push(e);
                }
                3 => {
                    let e = self.expr()?;
                    d.ensures.push(e);
                }
                4 => {
                    if self.cur().kind != TokKind::Text {
                        return Err(self.err(self.cur().pos, "E-PARSE-EXPECTED", "`why` takes a text literal".into()));
                    }
                    d.why = self.next().text;
                }
                _ => loop {
                    let tt = self.ident()?;
                    d.tests.push(tt.text);
                    d.test_pos.push(tt.pos);
                    if !self.accept(TokKind::Punct, ",") {
                        break;
                    }
                },
            }
        }
        d.body_pos = self.next().pos;
        d.body = self.block()?;
        d.end_pos = self.close_block(&name.text, start)?;
        Ok(d)
    }

    fn type_decl(&mut self) -> PResult<TypeDecl> {
        let start = self.expect_kw("type")?.pos;
        let name = self.ident()?;
        let mut td = TypeDecl {
            pos: start,
            name_pos: name.pos,
            end_pos: Pos::default(),
            name: name.text.clone(),
            tparams: self.type_params(None)?,
            is_union: false,
            fields: vec![],
            ctors: vec![],
        };
        self.expect_punct("=")?;
        if self.accept(TokKind::Keyword, "record") {
            while !self.is_kw("end") {
                let f = self.ident()?;
                self.expect_punct(":")?;
                let ty = self.type_expr()?;
                td.fields.push(Param {
                    name: f.text,
                    ty: Some(ty),
                    pos: f.pos,
                });
                self.accept(TokKind::Punct, ",");
            }
        } else if self.accept(TokKind::Keyword, "union") {
            td.is_union = true;
            while !self.is_kw("end") {
                let c = self.ident()?;
                let mut cd = CtorDecl {
                    name: c.text,
                    fields: vec![],
                    pos: c.pos,
                };
                if self.is_punct("(") && !self.cur().nl {
                    self.next();
                    while !self.is_punct(")") {
                        if self.cur().kind == TokKind::Ident
                            && self.peek().kind == TokKind::Punct
                            && self.peek().text == ":"
                        {
                            let f = self.next();
                            self.next();
                            let ty = self.type_expr()?;
                            cd.fields.push(Param {
                                name: f.text,
                                ty: Some(ty),
                                pos: f.pos,
                            });
                        } else {
                            let pos = self.cur().pos;
                            let ty = self.type_expr()?;
                            cd.fields.push(Param {
                                name: String::new(),
                                ty: Some(ty),
                                pos,
                            });
                        }
                        if !self.accept(TokKind::Punct, ",") {
                            break;
                        }
                    }
                    self.expect_punct(")")?;
                }
                td.ctors.push(cd);
                self.accept(TokKind::Punct, ",");
            }
        } else {
            return Err(self.err(
                self.cur().pos,
                "E-PARSE-EXPECTED",
                format!("expected `record` or `union` after `type {} =`", td.name),
            ));
        }
        td.end_pos = self.close_block(&td.name, start)?;
        Ok(td)
    }

    fn const_decl(&mut self) -> PResult<ConstDecl> {
        let start = self.expect_kw("const")?.pos;
        let name = self.ident()?;
        let mut ty = None;
        if self.accept(TokKind::Punct, ":") {
            ty = Some(self.type_expr()?);
        }
        self.expect_punct("=")?;
        let x = self.expr()?;
        Ok(ConstDecl {
            pos: start,
            name_pos: name.pos,
            name: name.text,
            ty,
            x,
        })
    }

    fn test_decl(&mut self) -> PResult<TestDecl> {
        let start = self.expect_kw("test")?.pos;
        let name = self.ident()?;
        let body = self.block()?;
        let end_pos = self.close_block(&name.text, start)?;
        Ok(TestDecl {
            pos: start,
            name_pos: name.pos,
            end_pos,
            name: name.text,
            body,
        })
    }

    // ---- blocks and statements ----

    fn at_block_end(&self) -> bool {
        let t = self.cur();
        t.kind == TokKind::Eof || t.kind == TokKind::Keyword && matches!(t.text.as_str(), "end" | "elif" | "else")
    }

    fn block(&mut self) -> PResult<Block> {
        let mut b = Block {
            pos: self.cur().pos,
            stmts: vec![],
        };
        while !self.at_block_end() {
            b.stmts.push(self.stmt()?);
        }
        Ok(b)
    }

    fn stmt(&mut self) -> PResult<Stmt> {
        let t = self.cur().clone();
        if self.is_kw("let") || self.is_kw("var") {
            self.next();
            let mutable = t.text == "var";
            let pat = self.pattern()?;
            if mutable && !matches!(pat.kind, PatKind::Bind(_)) {
                return Err(self.err(
                    pat.pos,
                    "E-PARSE-VAR-PATTERN",
                    "`var` binds a single name; destructure with `let`".into(),
                ));
            }
            let mut ty = None;
            if self.accept(TokKind::Punct, ":") {
                ty = Some(self.type_expr()?);
            }
            self.expect_punct("=")?;
            let x = self.expr()?;
            return Ok(Stmt::Let {
                pos: t.pos,
                pat,
                ty,
                x,
                mutable,
            });
        }
        let x = self.expr()?;
        if self.is_punct("=") {
            let eq = self.next();
            let v = self.expr()?;
            return Ok(Stmt::Assign {
                pos: eq.pos,
                target: x,
                x: v,
                op: None,
            });
        }
        for op in ["+=", "-=", "*=", "/=", "%=", "++=", "&=", "|=", "^=", "<<=", ">>="] {
            if self.is_punct(op) {
                let eq = self.next();
                let v = self.expr()?;
                let bop = BinOp::from_str(&op[..op.len() - 1]);
                return Ok(Stmt::Assign {
                    pos: eq.pos,
                    target: x,
                    x: v,
                    op: bop,
                });
            }
        }
        Ok(Stmt::Expr { pos: t.pos, x })
    }

    // ---- patterns ----

    fn plus_in_pattern(&self) -> Diag {
        Diag::new(
            "E-PARSE-PATTERN",
            &self.file,
            self.cur().pos,
            "text patterns are joined with `++`, not `+`".into(),
        )
        .with_fix("write `++`: `\"move \" ++ rest`")
    }

    fn pattern(&mut self) -> PResult<Pattern> {
        let first = self.pattern_part()?;
        if self.is_punct("+") && !self.cur().nl {
            return Err(self.plus_in_pattern());
        }
        if !self.is_punct("++") {
            return Ok(first);
        }
        let pos = first.pos;
        let mut parts = vec![first];
        while self.accept(TokKind::Punct, "++") {
            parts.push(self.pattern_part()?);
            if self.is_punct("+") && !self.cur().nl {
                return Err(self.plus_in_pattern());
            }
        }
        let (mut names, mut prev_name) = (0, false);
        for part in &parts {
            match &part.kind {
                PatKind::Bind(_) | PatKind::Wild => {
                    if prev_name {
                        return Err(self.err(
                            part.pos,
                            "E-PARSE-PATTERN",
                            "two names side by side in a text pattern; put a text literal between them, such as \
                             `a ++ \",\" ++ b`"
                                .into(),
                        ));
                    }
                    names += 1;
                    prev_name = true;
                }
                PatKind::Lit(x) if matches!(x.kind, ExprKind::Text(_)) => prev_name = false,
                _ => {
                    return Err(self.err(
                        part.pos,
                        "E-PARSE-PATTERN",
                        "a text pattern joins text literals and names with `++`".into(),
                    ));
                }
            }
        }
        if names == 0 {
            return Err(self.err(
                pos,
                "E-PARSE-PATTERN",
                "a text pattern needs a name to bind, such as `\"move \" ++ rest`".into(),
            ));
        }
        Ok(Pattern {
            pos,
            kind: PatKind::Text(parts),
        })
    }

    /// One pattern that is not a text pattern.
    fn pattern_part(&mut self) -> PResult<Pattern> {
        let t = self.cur().clone();
        match t.kind {
            TokKind::Ident => {
                self.next();
                if t.text == "_" {
                    return Ok(Pattern {
                        pos: t.pos,
                        kind: PatKind::Wild,
                    });
                }
                if is_upper(&t.text) {
                    let mut args = vec![];
                    if self.is_punct("(") && !self.cur().nl {
                        self.next();
                        while !self.is_punct(")") {
                            args.push(self.pattern()?);
                            if !self.accept(TokKind::Punct, ",") {
                                break;
                            }
                        }
                        self.expect_punct(")")?;
                    }
                    return Ok(Pattern {
                        pos: t.pos,
                        kind: PatKind::Ctor { name: t.text, args },
                    });
                }
                return Ok(Pattern {
                    pos: t.pos,
                    kind: PatKind::Bind(t.text),
                });
            }
            TokKind::Int => {
                self.next();
                let x = self.mk(t.pos, ExprKind::Int(t.int));
                return Ok(Pattern {
                    pos: t.pos,
                    kind: PatKind::Lit(x),
                });
            }
            TokKind::Text => {
                self.next();
                let x = self.mk(t.pos, ExprKind::Text(t.text));
                return Ok(Pattern {
                    pos: t.pos,
                    kind: PatKind::Lit(x),
                });
            }
            TokKind::Keyword if t.text == "true" || t.text == "false" => {
                self.next();
                let x = self.mk(t.pos, ExprKind::Bool(t.text == "true"));
                return Ok(Pattern {
                    pos: t.pos,
                    kind: PatKind::Lit(x),
                });
            }
            TokKind::Punct if t.text == "-" && self.peek().kind == TokKind::Int => {
                self.next();
                let n = self.next();
                let x = self.mk(t.pos, ExprKind::Int(n.int.wrapping_neg()));
                return Ok(Pattern {
                    pos: t.pos,
                    kind: PatKind::Lit(x),
                });
            }
            _ => {}
        }
        Err(self.err(
            t.pos,
            "E-PARSE-PATTERN",
            format!(
                "expected a pattern (_, a name, a constructor, or a literal), found {}",
                describe(&t)
            ),
        ))
    }

    // ---- expressions ----

    pub fn expr(&mut self) -> PResult<Expr> {
        self.or_expr()
    }

    fn binary(&mut self, pos: Pos, op: BinOp, l: Expr, r: Expr) -> Expr {
        self.mk(
            pos,
            ExprKind::Binary {
                op,
                l: Box::new(l),
                r: Box::new(r),
            },
        )
    }

    fn or_expr(&mut self) -> PResult<Expr> {
        let mut l = self.and_expr()?;
        while self.is_kw("or") {
            let t = self.next();
            let r = self.and_expr()?;
            l = self.binary(t.pos, BinOp::Or, l, r);
        }
        Ok(l)
    }

    fn and_expr(&mut self) -> PResult<Expr> {
        let mut l = self.not_expr()?;
        while self.is_kw("and") {
            let t = self.next();
            let r = self.not_expr()?;
            l = self.binary(t.pos, BinOp::And, l, r);
        }
        Ok(l)
    }

    fn not_expr(&mut self) -> PResult<Expr> {
        if self.is_kw("not") {
            let t = self.next();
            let x = self.not_expr()?;
            return Ok(self.mk(
                t.pos,
                ExprKind::Unary {
                    op: UnOp::Not,
                    x: Box::new(x),
                },
            ));
        }
        self.cmp_expr()
    }

    fn cmp_op(&self) -> Option<BinOp> {
        let t = self.cur();
        if t.kind != TokKind::Punct {
            return None;
        }
        BinOp::from_str(&t.text).filter(|o| o.is_cmp())
    }

    fn cmp_expr(&mut self) -> PResult<Expr> {
        let mut l = self.range_expr()?;
        if let Some(op) = self.cmp_op() {
            let t = self.next();
            let r = self.range_expr()?;
            l = self.binary(t.pos, op, l, r);
            if self.cmp_op().is_some() {
                return Err(self.err(
                    self.cur().pos,
                    "E-PARSE-CHAINED-COMPARISON",
                    "comparisons do not chain; write `a < b and b < c`".into(),
                ));
            }
        }
        Ok(l)
    }

    fn range_expr(&mut self) -> PResult<Expr> {
        let l = self.bit_or_expr()?;
        if self.is_punct("..") || self.is_punct("..=") {
            let t = self.next();
            let hi = self.bit_or_expr()?;
            return Ok(self.mk(
                t.pos,
                ExprKind::Range {
                    lo: Box::new(l),
                    hi: Box::new(hi),
                    inclusive: t.text == "..=",
                },
            ));
        }
        Ok(l)
    }

    // The bit operators bind as in Python and Rust: looser than `+`, tighter than comparisons, so
    // `m & 1 << i != 0` is `(m & (1 << i)) != 0`.
    fn bit_or_expr(&mut self) -> PResult<Expr> {
        self.bin_level(Self::bit_xor_expr, &["|"])
    }

    fn bit_xor_expr(&mut self) -> PResult<Expr> {
        self.bin_level(Self::bit_and_expr, &["^"])
    }

    fn bit_and_expr(&mut self) -> PResult<Expr> {
        self.bin_level(Self::shift_expr, &["&"])
    }

    fn shift_expr(&mut self) -> PResult<Expr> {
        self.bin_level(Self::add_expr, &["<<", ">>"])
    }

    /// A left-associative chain of the operators `ops` over operands from `next`.
    fn bin_level(&mut self, next: fn(&mut Self) -> PResult<Expr>, ops: &[&str]) -> PResult<Expr> {
        let mut l = next(self)?;
        while ops.iter().any(|o| self.is_punct(o)) {
            let t = self.next();
            let r = next(self)?;
            let op = BinOp::from_str(&t.text).unwrap();
            l = self.binary(t.pos, op, l, r);
        }
        Ok(l)
    }

    /// A `-` that starts a line starts a new expression, so a match arm `-1 -> ...` is not subtracted
    /// from the previous arm.
    fn add_expr(&mut self) -> PResult<Expr> {
        let mut l = self.mul_expr()?;
        while self.is_punct("+") || self.is_punct("-") && !self.cur().nl || self.is_punct("++") {
            let t = self.next();
            let r = self.mul_expr()?;
            let op = BinOp::from_str(&t.text).unwrap();
            l = self.binary(t.pos, op, l, r);
        }
        Ok(l)
    }

    fn mul_expr(&mut self) -> PResult<Expr> {
        let mut l = self.unary_expr()?;
        while self.is_punct("*") || self.is_punct("/") || self.is_punct("%") {
            let t = self.next();
            let r = self.unary_expr()?;
            let op = BinOp::from_str(&t.text).unwrap();
            l = self.binary(t.pos, op, l, r);
        }
        Ok(l)
    }

    fn unary_expr(&mut self) -> PResult<Expr> {
        if self.is_punct("-") {
            let t = self.next();
            let x = self.unary_expr()?;
            return Ok(match x.kind {
                ExprKind::Int(v) => Expr {
                    id: x.id,
                    pos: t.pos,
                    kind: ExprKind::Int(v.wrapping_neg()),
                },
                ExprKind::Float(v) => Expr {
                    id: x.id,
                    pos: t.pos,
                    kind: ExprKind::Float(-v),
                },
                _ => self.mk(
                    t.pos,
                    ExprKind::Unary {
                        op: UnOp::Neg,
                        x: Box::new(x),
                    },
                ),
            });
        }
        if self.is_punct("~") {
            let t = self.next();
            let x = self.unary_expr()?;
            return Ok(self.mk(
                t.pos,
                ExprKind::Unary {
                    op: UnOp::BitNot,
                    x: Box::new(x),
                },
            ));
        }
        let p = self.primary()?;
        self.postfix(p)
    }

    fn args(&mut self) -> PResult<Vec<Expr>> {
        self.expect_punct("(")?;
        let mut v = vec![];
        while !self.is_punct(")") {
            v.push(self.placeholder_arg()?);
            if !self.accept(TokKind::Punct, ",") {
                break;
            }
        }
        self.expect_punct(")")?;
        Ok(v)
    }

    /// One call argument. An argument that contains a `_` placeholder, other than a bare `_`, becomes
    /// the lambda `fn(_) => argument`, so each `_` belongs to the innermost argument around it. A bare
    /// `_` (and a `_` in a method receiver) is left for an enclosing argument.
    fn placeholder_arg(&mut self) -> PResult<Expr> {
        let mark = self.holes.len();
        let a = self.expr()?;
        let own = &self.holes[mark..];
        if own.is_empty() || (own.len() == 1 && a.id == own[0].0) {
            return Ok(a);
        }
        if own.len() > 1 {
            return Err(hole_err(
                &self.file,
                own[1].1,
                "a call argument may use `_` only once",
                "name the value: `fn(x) => ...`",
            ));
        }
        let hole_pos = own[0].1;
        self.holes.truncate(mark);
        let pos = a.pos;
        Ok(self.mk(
            pos,
            ExprKind::Lambda {
                params: vec![Param {
                    name: "_".into(),
                    ty: None,
                    pos: hole_pos,
                }],
                body: Box::new(a),
            },
        ))
    }

    fn field_inits(&mut self) -> PResult<Vec<FieldInit>> {
        self.expect_punct("{")?;
        let mut fs = vec![];
        while !self.is_punct("}") {
            let f = self.ident()?;
            self.expect_punct(":")?;
            let x = self.expr()?;
            fs.push(FieldInit {
                name: f.text,
                x,
                pos: f.pos,
            });
            if !self.accept(TokKind::Punct, ",") {
                break;
            }
        }
        self.expect_punct("}")?;
        Ok(fs)
    }

    fn postfix(&mut self, mut x: Expr) -> PResult<Expr> {
        loop {
            let t = self.cur().clone();
            if self.is_punct("(") && !t.nl {
                let args = self.args()?;
                x = self.mk(
                    t.pos,
                    ExprKind::Call {
                        func: Box::new(x),
                        args,
                        method: false,
                    },
                );
            } else if self.is_punct("[") && !t.nl {
                self.next();
                let idx = self.expr()?;
                self.expect_punct("]")?;
                x = self.mk(
                    t.pos,
                    ExprKind::Index {
                        x: Box::new(x),
                        idx: Box::new(idx),
                    },
                );
            } else if self.is_punct(".") {
                self.next();
                let name = self.ident()?;
                if self.is_punct("(") && !self.cur().nl {
                    let rest = self.args()?;
                    let func = self.mk(name.pos, ExprKind::Ident(name.text.clone()));
                    let mut args = vec![x];
                    args.extend(rest);
                    x = self.mk(
                        name.pos,
                        ExprKind::Call {
                            func: Box::new(func),
                            args,
                            method: true,
                        },
                    );
                } else {
                    x = self.mk(
                        name.pos,
                        ExprKind::Field {
                            x: Box::new(x),
                            name: name.text,
                        },
                    );
                }
            } else if self.is_punct("?") && !t.nl {
                self.next();
                x = self.mk(t.pos, ExprKind::Try(Box::new(x)));
            } else if self.is_kw("with") {
                self.next();
                let fields = self.field_inits()?;
                x = self.mk(t.pos, ExprKind::With { x: Box::new(x), fields });
            } else {
                return Ok(x);
            }
        }
    }

    fn primary(&mut self) -> PResult<Expr> {
        let t = self.cur().clone();
        match t.kind {
            TokKind::Int => {
                self.next();
                return Ok(self.mk(t.pos, ExprKind::Int(t.int)));
            }
            TokKind::Float => {
                self.next();
                return Ok(self.mk(t.pos, ExprKind::Float(t.flt)));
            }
            TokKind::Text => {
                self.next();
                return Ok(self.mk(t.pos, ExprKind::Text(t.text)));
            }
            TokKind::Ident => {
                self.next();
                if is_upper(&t.text) && self.is_punct("{") {
                    let fields = self.field_inits()?;
                    return Ok(self.mk(t.pos, ExprKind::Record { ty: t.text, fields }));
                }
                let hole = t.text == "_";
                let e = self.mk(t.pos, ExprKind::Ident(t.text));
                if hole {
                    self.holes.push((e.id, e.pos));
                }
                return Ok(e);
            }
            TokKind::Punct => match t.text.as_str() {
                "(" => {
                    self.next();
                    let x = self.expr()?;
                    self.expect_punct(")")?;
                    return Ok(x);
                }
                "[" => {
                    self.next();
                    let mut elems = vec![];
                    while !self.is_punct("]") {
                        elems.push(self.expr()?);
                        if !self.accept(TokKind::Punct, ",") {
                            break;
                        }
                    }
                    self.expect_punct("]")?;
                    return Ok(self.mk(t.pos, ExprKind::List(elems)));
                }
                _ => {}
            },
            TokKind::Keyword => match t.text.as_str() {
                "true" | "false" => {
                    self.next();
                    return Ok(self.mk(t.pos, ExprKind::Bool(t.text == "true")));
                }
                "unit" => {
                    // `unit` is the empty block's value, so it needs no node of its own.
                    self.next();
                    let b = Block {
                        pos: t.pos,
                        stmts: vec![],
                    };
                    return Ok(self.mk(t.pos, ExprKind::Block(b)));
                }
                "if" => return self.if_expr(),
                "match" => return self.match_expr(),
                "do" => {
                    self.next();
                    let b = self.block()?;
                    self.close_block("do", t.pos)?;
                    return Ok(self.mk(t.pos, ExprKind::Block(b)));
                }
                "for" => return self.for_expr(),
                "while" => {
                    self.next();
                    let cond = self.expr()?;
                    self.expect_kw("do")?;
                    let body = self.block()?;
                    self.close_block("while", t.pos)?;
                    return Ok(self.mk(
                        t.pos,
                        ExprKind::While {
                            cond: Box::new(cond),
                            body,
                        },
                    ));
                }
                "break" => {
                    self.next();
                    return Ok(self.mk(t.pos, ExprKind::Break));
                }
                "continue" => {
                    self.next();
                    return Ok(self.mk(t.pos, ExprKind::Continue));
                }
                "return" => {
                    self.next();
                    let x = self.expr()?;
                    return Ok(self.mk(t.pos, ExprKind::Return(Box::new(x))));
                }
                "fn" => {
                    self.next();
                    let params = self.params()?;
                    self.expect_punct("=>")?;
                    let mark = self.holes.len();
                    let body = self.expr()?;
                    if self.holes.len() > mark {
                        return Err(hole_err(
                            &self.file,
                            self.holes[mark].1,
                            "`_` cannot stand for a parameter of an explicit `fn`",
                            "name the parameter, or move the `_` into a call argument",
                        ));
                    }
                    return Ok(self.mk(
                        t.pos,
                        ExprKind::Lambda {
                            params,
                            body: Box::new(body),
                        },
                    ));
                }
                _ => {}
            },
            _ => {}
        }
        Err(self.err(
            t.pos,
            "E-PARSE-EXPR",
            format!("expected an expression, found {}", describe(&t)),
        ))
    }

    fn if_expr(&mut self) -> PResult<Expr> {
        let start = self.expect_kw("if")?.pos;
        let mut conds = vec![self.expr()?];
        self.expect_kw("then")?;
        let mut thens = vec![self.block()?];
        while self.is_kw("elif") {
            self.next();
            conds.push(self.expr()?);
            self.expect_kw("then")?;
            thens.push(self.block()?);
        }
        let mut els = None;
        if self.accept(TokKind::Keyword, "else") {
            els = Some(self.block()?);
        }
        self.close_block("if", start)?;
        Ok(self.mk(start, ExprKind::If { conds, thens, els }))
    }

    fn match_expr(&mut self) -> PResult<Expr> {
        let start = self.expect_kw("match")?.pos;
        let scrut = self.expr()?;
        let mut arms = vec![];
        while !self.is_kw("end") {
            if self.cur().kind == TokKind::Eof {
                self.close_block("match", start)?;
            }
            if !arms.is_empty() && hints::arm_statement_start(self.cur()) {
                return Err(self.arm_body_err());
            }
            let pos = self.cur().pos;
            let pat = self.pattern()?;
            if !arms.is_empty() && hints::arm_statement_after_pattern(self.cur()) {
                return Err(self.arm_body_err());
            }
            let mut guard = None;
            if self.accept(TokKind::Keyword, "if") {
                guard = Some(self.expr()?);
            }
            self.expect_punct("->")?;
            let body = self.arm_body()?;
            arms.push(Arm { pat, guard, body, pos });
        }
        self.close_block("match", start)?;
        Ok(self.mk(
            start,
            ExprKind::Match {
                scrut: Box::new(scrut),
                arms,
            },
        ))
    }

    /// A match arm's body: one expression, or one assignment, whose value is Unit.
    fn arm_body(&mut self) -> PResult<Expr> {
        let t = self.cur().clone();
        if self.is_kw("let") || self.is_kw("var") {
            return Err(Diag::new(
                "E-PARSE-ARM-BODY",
                &self.file,
                t.pos,
                format!("a match arm's body is one expression or assignment, not a `{}`", t.text),
            )
            .with_fix(hints::ARM_BODY_FIX));
        }
        match self.stmt()? {
            s @ Stmt::Assign { .. } => {
                let pos = match &s {
                    Stmt::Assign { target, .. } => target.pos,
                    _ => unreachable!(),
                };
                Ok(self.mk(pos, ExprKind::Block(Block { pos, stmts: vec![s] })))
            }
            Stmt::Expr { x, .. } => Ok(x),
            Stmt::Let { .. } => unreachable!(),
        }
    }

    /// The current token, where the next match arm should start, is a second statement of the arm above.
    fn arm_body_err(&self) -> Diag {
        let t = self.cur();
        Diag::new(
            "E-PARSE-ARM-BODY",
            &self.file,
            t.pos,
            format!(
                "a match arm's body is one expression or assignment; this line is a second statement for the \
                 arm above (at {}), not the next arm",
                describe(t)
            ),
        )
        .with_fix(hints::ARM_BODY_FIX)
    }

    fn for_expr(&mut self) -> PResult<Expr> {
        let start = self.expect_kw("for")?.pos;
        let mut pats = vec![];
        loop {
            pats.push(self.pattern()?);
            if !self.accept(TokKind::Punct, ",") {
                break;
            }
        }
        if pats.len() > 2 {
            return Err(self.err(
                start,
                "E-PARSE-FOR-VARS",
                "`for` binds one or two patterns (`for x in xs`, `for i, x in xs`, `for Pair(a, b) in ps`)".into(),
            ));
        }
        self.expect_kw("in")?;
        let iter = self.expr()?;
        self.expect_kw("do")?;
        let body = self.block()?;
        self.close_block("for", start)?;
        Ok(self.mk(
            start,
            ExprKind::For {
                pats,
                iter: Box::new(iter),
                body,
            },
        ))
    }
}

fn hole_err(file: &str, pos: Pos, msg: &str, fix: &str) -> Diag {
    Diag::new("E-PARSE-PLACEHOLDER", file, pos, msg.into()).with_fix(fix)
}

pub fn describe(t: &Token) -> String {
    match t.kind {
        TokKind::Eof => "end of file".into(),
        TokKind::Text => "text literal".into(),
        TokKind::Int | TokKind::Float => format!("number {}", t.text),
        _ => format!("`{}`", t.text),
    }
}
