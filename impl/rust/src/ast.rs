//! The syntax tree. Every expression has an id, which indexes the checker's type table.

use crate::diag::Pos;

pub type ExprId = u32;

#[derive(Clone, Debug)]
pub struct TypeExpr {
    /// "Int", "List", "T", "Fn"
    pub name: String,
    /// Generic arguments; for Fn, the parameters then the result.
    pub args: Vec<TypeExpr>,
    pub pos: Pos,
}

impl TypeExpr {
    pub fn named(name: &str) -> TypeExpr {
        TypeExpr {
            name: name.into(),
            args: vec![],
            pos: Pos::default(),
        }
    }
}

impl std::fmt::Display for TypeExpr {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        if self.args.is_empty() {
            return f.write_str(&self.name);
        }
        write!(f, "{}[", self.name)?;
        for (i, a) in self.args.iter().enumerate() {
            if i > 0 {
                f.write_str(", ")?;
            }
            write!(f, "{a}")?;
        }
        f.write_str("]")
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum BinOp {
    Or,
    And,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Add,
    Sub,
    Concat,
    Mul,
    Div,
    Mod,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
}

impl BinOp {
    pub fn as_str(self) -> &'static str {
        match self {
            BinOp::Or => "or",
            BinOp::And => "and",
            BinOp::Eq => "==",
            BinOp::Ne => "!=",
            BinOp::Lt => "<",
            BinOp::Le => "<=",
            BinOp::Gt => ">",
            BinOp::Ge => ">=",
            BinOp::Add => "+",
            BinOp::Sub => "-",
            BinOp::Concat => "++",
            BinOp::Mul => "*",
            BinOp::Div => "/",
            BinOp::Mod => "%",
            BinOp::BitAnd => "&",
            BinOp::BitOr => "|",
            BinOp::BitXor => "^",
            BinOp::Shl => "<<",
            BinOp::Shr => ">>",
        }
    }

    pub fn from_str(s: &str) -> Option<BinOp> {
        Some(match s {
            "or" => BinOp::Or,
            "and" => BinOp::And,
            "==" => BinOp::Eq,
            "!=" => BinOp::Ne,
            "<" => BinOp::Lt,
            "<=" => BinOp::Le,
            ">" => BinOp::Gt,
            ">=" => BinOp::Ge,
            "+" => BinOp::Add,
            "-" => BinOp::Sub,
            "++" => BinOp::Concat,
            "*" => BinOp::Mul,
            "/" => BinOp::Div,
            "%" => BinOp::Mod,
            "&" => BinOp::BitAnd,
            "|" => BinOp::BitOr,
            "^" => BinOp::BitXor,
            "<<" => BinOp::Shl,
            ">>" => BinOp::Shr,
            _ => return None,
        })
    }

    pub fn is_cmp(self) -> bool {
        matches!(
            self,
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
        )
    }

    pub fn is_arith(self) -> bool {
        matches!(self, BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Mod)
    }

    pub fn is_bit(self) -> bool {
        matches!(
            self,
            BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor | BinOp::Shl | BinOp::Shr
        )
    }

    /// The comparison with its operands swapped: `0 < x` is `x > 0`.
    pub fn flipped(self) -> BinOp {
        match self {
            BinOp::Lt => BinOp::Gt,
            BinOp::Le => BinOp::Ge,
            BinOp::Gt => BinOp::Lt,
            BinOp::Ge => BinOp::Le,
            o => o,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum UnOp {
    Neg,
    Not,
    BitNot,
}

#[derive(Clone, Debug)]
pub struct Expr {
    pub id: ExprId,
    pub pos: Pos,
    pub kind: ExprKind,
}

#[derive(Clone, Debug)]
pub struct FieldInit {
    pub name: String,
    pub x: Expr,
    pub pos: Pos,
}

#[derive(Clone, Debug)]
pub struct Arm {
    pub pat: Pattern,
    pub guard: Option<Expr>,
    pub body: Expr,
    pub pos: Pos,
}

#[derive(Clone, Debug)]
pub enum ExprKind {
    Int(i64),
    Float(f64),
    Text(String),
    Bool(bool),
    Ident(String),
    List(Vec<Expr>),
    /// `Type { field: expr, ... }`
    Record {
        ty: String,
        fields: Vec<FieldInit>,
    },
    /// `f(a)`, `a.f(b)` (method, the receiver is args[0]) and `Ctor(a)`.
    Call {
        func: Box<Expr>,
        args: Vec<Expr>,
        method: bool,
    },
    Field {
        x: Box<Expr>,
        name: String,
    },
    Index {
        x: Box<Expr>,
        idx: Box<Expr>,
    },
    Unary {
        op: UnOp,
        x: Box<Expr>,
    },
    Binary {
        op: BinOp,
        l: Box<Expr>,
        r: Box<Expr>,
    },
    Range {
        lo: Box<Expr>,
        hi: Box<Expr>,
        inclusive: bool,
    },
    If {
        conds: Vec<Expr>,
        thens: Vec<Block>,
        els: Option<Block>,
    },
    Match {
        scrut: Box<Expr>,
        arms: Vec<Arm>,
    },
    Block(Block),
    /// One pattern (`for x`) or two (`for i, x` / `for k, v`).
    For {
        pats: Vec<Pattern>,
        iter: Box<Expr>,
        body: Block,
    },
    While {
        cond: Box<Expr>,
        body: Block,
    },
    Lambda {
        params: Vec<Param>,
        body: Box<Expr>,
    },
    With {
        x: Box<Expr>,
        fields: Vec<FieldInit>,
    },
    Try(Box<Expr>),
    Return(Box<Expr>),
    Break,
    Continue,
}

impl Expr {
    pub fn ident(&self) -> Option<&str> {
        match &self.kind {
            ExprKind::Ident(n) => Some(n),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Pattern {
    pub pos: Pos,
    pub kind: PatKind,
}

#[derive(Clone, Debug)]
pub enum PatKind {
    Wild,
    Bind(String),
    /// An Int, Text or Bool literal (a negative Int included).
    Lit(Expr),
    Ctor {
        name: String,
        args: Vec<Pattern>,
    },
    /// `"lit" ++ name ++ "lit"...`: parts are Text literals, names and `_`, at least one name, no two
    /// names side by side.
    Text(Vec<Pattern>),
}

impl Pattern {
    pub fn irrefutable(&self) -> bool {
        matches!(self.kind, PatKind::Wild | PatKind::Bind(_))
    }
}

#[derive(Clone, Debug)]
pub enum Stmt {
    Let {
        pos: Pos,
        pat: Pattern,
        ty: Option<TypeExpr>,
        x: Expr,
        mutable: bool,
    },
    /// `target = x`, or `target op= x` with `op` set. The target is an Ident or Index chain.
    Assign {
        pos: Pos,
        target: Expr,
        x: Expr,
        op: Option<BinOp>,
    },
    Expr {
        pos: Pos,
        x: Expr,
    },
}

impl Stmt {
    pub fn pos(&self) -> Pos {
        match self {
            Stmt::Let { pos, .. } | Stmt::Assign { pos, .. } | Stmt::Expr { pos, .. } => *pos,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Block {
    pub pos: Pos,
    pub stmts: Vec<Stmt>,
}

impl Block {
    /// The position of the last statement, or `def` when the block is empty.
    pub fn last_pos(&self, def: Pos) -> Pos {
        self.stmts.last().map_or(def, |s| s.pos())
    }
}

#[derive(Clone, Debug)]
pub struct Param {
    pub name: String,
    pub ty: Option<TypeExpr>,
    pub pos: Pos,
}

#[derive(Clone, Debug)]
pub struct Def {
    /// The `def` keyword.
    pub pos: Pos,
    pub name_pos: Pos,
    /// The `body` keyword.
    pub body_pos: Pos,
    /// The name after `end`.
    pub end_pos: Pos,
    pub name: String,
    pub tparams: Vec<String>,
    /// Constraints on tparams, in source order: `[T: Num]`.
    pub tbounds: Vec<TBound>,
    pub params: Vec<Param>,
    pub ret: TypeExpr,
    pub effects: Vec<String>,
    pub eff_pos: Vec<Pos>,
    pub requires: Vec<Expr>,
    pub ensures: Vec<Expr>,
    pub why: String,
    pub tests: Vec<String>,
    pub test_pos: Vec<Pos>,
    pub body: Block,
    pub private: bool,
}

/// One constraint on a def's type parameter, `T: Num`.
#[derive(Clone, Debug)]
pub struct TBound {
    pub param: String,
    pub name: String,
    /// The constraint's name.
    pub pos: Pos,
}

#[derive(Clone, Debug)]
pub struct CtorDecl {
    pub name: String,
    /// Names are empty for positional fields.
    pub fields: Vec<Param>,
    pub pos: Pos,
}

#[derive(Clone, Debug)]
pub struct TypeDecl {
    pub pos: Pos,
    pub name_pos: Pos,
    pub end_pos: Pos,
    pub name: String,
    pub tparams: Vec<String>,
    pub is_union: bool,
    pub fields: Vec<Param>,
    pub ctors: Vec<CtorDecl>,
}

#[derive(Clone, Debug)]
pub struct ConstDecl {
    pub pos: Pos,
    pub name_pos: Pos,
    pub name: String,
    pub ty: Option<TypeExpr>,
    pub x: Expr,
}

#[derive(Clone, Debug)]
pub struct TestDecl {
    pub pos: Pos,
    pub name_pos: Pos,
    pub end_pos: Pos,
    pub name: String,
    pub body: Block,
}

#[derive(Clone, Debug, Default)]
pub struct Module {
    pub file: String,
    pub namespace: String,
    pub defs: Vec<Def>,
    pub types: Vec<TypeDecl>,
    pub consts: Vec<ConstDecl>,
    pub tests: Vec<TestDecl>,
    /// One more than the largest expression id.
    pub nexprs: u32,
}

pub fn is_upper(s: &str) -> bool {
    s.as_bytes().first().is_some_and(|c| c.is_ascii_uppercase())
}
