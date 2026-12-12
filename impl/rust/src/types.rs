//! Static types and unification. A type is a constructor with arguments (`Int`, `List[Text]`,
//! `Fn(Int, Int) -> Bool`, `Point`), a variable that inference binds, or a rigid type parameter, which
//! inside its own generic def equals only itself. Types live in an arena and are named by `Ty`.

use std::rc::Rc;

pub type Ty = u32;

#[derive(Clone, Debug)]
struct Node {
    /// Constructor or type parameter name; empty for a variable.
    name: Rc<str>,
    /// Constructor arguments; for Fn, the parameters then the result.
    args: Rc<[Ty]>,
    /// What a bound variable stands for.
    link: Option<Ty>,
    /// A type parameter of the def being checked.
    rigid: bool,
    /// A rigid type parameter declared `T: Num`.
    num: bool,
    /// A variable for an Int literal in a def with a `T: Num` parameter: Int or such a T.
    lit: bool,
}

pub const INT: Ty = 0;
pub const FLOAT: Ty = 1;
pub const BOOL: Ty = 2;
pub const TEXT: Ty = 3;
pub const UNIT: Ty = 4;
pub const RANGE: Ty = 5;

pub struct Types {
    nodes: Vec<Node>,
    empty: Rc<str>,
    no_args: Rc<[Ty]>,
}

/// The scalar kind a static type promises, which typed instructions rely on.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Scalar {
    Any,
    Int,
    Float,
    Bool,
    Text,
}

impl Default for Types {
    fn default() -> Self {
        Self::new()
    }
}

impl Types {
    pub fn new() -> Types {
        let mut t = Types {
            nodes: Vec::with_capacity(1024),
            empty: Rc::from(""),
            no_args: Rc::from(vec![]),
        };
        for n in ["Int", "Float", "Bool", "Text", "Unit", "Range"] {
            t.con(n, &[]);
        }
        t
    }

    pub fn var(&mut self) -> Ty {
        self.nodes.push(Node {
            name: self.empty.clone(),
            args: self.no_args.clone(),
            link: None,
            rigid: false,
            num: false,
            lit: false,
        });
        (self.nodes.len() - 1) as Ty
    }

    pub fn con(&mut self, name: &str, args: &[Ty]) -> Ty {
        if args.is_empty() && self.nodes.len() > RANGE as usize {
            match name {
                "Int" => return INT,
                "Float" => return FLOAT,
                "Bool" => return BOOL,
                "Text" => return TEXT,
                "Unit" => return UNIT,
                "Range" => return RANGE,
                _ => {}
            }
        }
        let name: Rc<str> = Rc::from(name);
        let args = if args.is_empty() {
            self.no_args.clone()
        } else {
            Rc::from(args)
        };
        self.nodes.push(Node {
            name,
            args,
            link: None,
            rigid: false,
            num: false,
            lit: false,
        });
        (self.nodes.len() - 1) as Ty
    }

    pub fn rigid(&mut self, name: &str) -> Ty {
        self.nodes.push(Node {
            name: Rc::from(name),
            args: self.no_args.clone(),
            link: None,
            rigid: true,
            num: false,
            lit: false,
        });
        (self.nodes.len() - 1) as Ty
    }

    /// A rigid type parameter declared `T: Num`.
    pub fn rigid_num(&mut self, name: &str) -> Ty {
        let t = self.rigid(name);
        self.nodes[t as usize].num = true;
        t
    }

    /// A variable for an Int literal in a def with a `T: Num` parameter.
    pub fn lit_var(&mut self) -> Ty {
        let t = self.var();
        self.nodes[t as usize].lit = true;
        t
    }

    /// Binds (or, with None, unbinds) a `T: Num` parameter while codegen compiles one numeric
    /// instantiation of its def; prune then follows it like a variable.
    pub fn bind_param(&mut self, t: Ty, to: Option<Ty>) {
        self.nodes[t as usize].link = to;
    }

    /// Whether the pruned t is a type parameter declared `T: Num`.
    pub fn is_num_param(&self, t: Ty) -> bool {
        self.nodes[self.prune(t) as usize].num
    }

    /// Whether t is Int, Float, Frac or a type parameter declared `T: Num`.
    pub fn is_num(&self, t: Ty) -> bool {
        let n = &self.nodes[self.prune(t) as usize];
        n.num || !n.rigid && matches!(&*n.name, "Int" | "Float" | "Frac")
    }

    /// If t is still an unbound Int literal variable, makes it Int and reports true.
    pub fn default_lit(&mut self, t: Ty) -> bool {
        let p = self.prune(t);
        if self.nodes[p as usize].name.is_empty() {
            self.nodes[p as usize].link = Some(INT);
            return true;
        }
        false
    }

    pub fn func(&mut self, params: &[Ty], ret: Ty) -> Ty {
        let mut a = params.to_vec();
        a.push(ret);
        self.con("Fn", &a)
    }

    /// Follows bound variables to what they stand for. While codegen compiles one numeric
    /// instantiation of a generic def, that def's `T: Num` parameters are bound too (bind_param).
    pub fn prune(&self, mut t: Ty) -> Ty {
        loop {
            match self.nodes[t as usize].link {
                Some(l) => t = l,
                None => return t,
            }
        }
    }

    pub fn is_var(&self, t: Ty) -> bool {
        self.nodes[self.prune(t) as usize].name.is_empty()
    }

    pub fn is_rigid(&self, t: Ty) -> bool {
        self.nodes[self.prune(t) as usize].rigid
    }

    /// The constructor name of the pruned type ("" for a variable).
    pub fn name(&self, t: Ty) -> &str {
        &self.nodes[self.prune(t) as usize].name
    }

    pub fn args(&self, t: Ty) -> Rc<[Ty]> {
        self.nodes[self.prune(t) as usize].args.clone()
    }

    pub fn arg(&self, t: Ty, i: usize) -> Ty {
        self.nodes[self.prune(t) as usize].args[i]
    }

    pub fn nargs(&self, t: Ty) -> usize {
        self.nodes[self.prune(t) as usize].args.len()
    }

    /// Whether t has no unknowns left.
    pub fn ground(&self, t: Ty) -> bool {
        !self.is_var(t) && self.args(t).iter().all(|&a| self.ground(a))
    }

    /// Whether t (pruned) is the non-rigid constructor `name`.
    pub fn is(&self, t: Ty, name: &str) -> bool {
        let n = &self.nodes[self.prune(t) as usize];
        !n.rigid && &*n.name == name
    }

    pub fn show(&self, t: Ty) -> String {
        let t = self.prune(t);
        let n = &self.nodes[t as usize];
        if n.name.is_empty() {
            return if n.lit { "Int" } else { "_" }.into();
        }
        if &*n.name == "Fn" && !n.args.is_empty() {
            let k = n.args.len();
            let ps: Vec<String> = n.args[..k - 1].iter().map(|a| self.show(*a)).collect();
            return format!("Fn({}) -> {}", ps.join(", "), self.show(n.args[k - 1]));
        }
        if n.args.is_empty() {
            return n.name.to_string();
        }
        let as_: Vec<String> = n.args.iter().map(|a| self.show(*a)).collect();
        format!("{}[{}]", n.name, as_.join(", "))
    }

    fn occurs(&self, v: Ty, t: Ty) -> bool {
        let t = self.prune(t);
        if t == v {
            return true;
        }
        self.nodes[t as usize].args.iter().any(|a| self.occurs(v, *a))
    }

    /// Makes a and b the same type by binding variables, and reports whether it could. A failed
    /// unification may leave some variables bound.
    pub fn unify(&mut self, a: Ty, b: Ty) -> bool {
        let (a, b) = (self.prune(a), self.prune(b));
        if a == b {
            return true;
        }
        if self.nodes[a as usize].name.is_empty() {
            if self.occurs(a, b) {
                return false;
            }
            if self.nodes[a as usize].lit {
                let nb = &self.nodes[b as usize];
                if nb.name.is_empty() {
                    self.nodes[b as usize].lit = true;
                } else if !nb.num && (nb.rigid || &*nb.name != "Int") {
                    return false;
                }
            }
            self.nodes[a as usize].link = Some(b);
            return true;
        }
        if self.nodes[b as usize].name.is_empty() {
            return self.unify(b, a);
        }
        let (na, nb) = (&self.nodes[a as usize], &self.nodes[b as usize]);
        if na.rigid || nb.rigid || na.name != nb.name || na.args.len() != nb.args.len() {
            return false;
        }
        let (aa, ba) = (na.args.clone(), nb.args.clone());
        for i in 0..aa.len() {
            if !self.unify(aa[i], ba[i]) {
                return false;
            }
        }
        true
    }

    /// Whether a and b could be made the same type: unknowns match anything.
    pub fn may_equal(&self, a: Ty, b: Ty) -> bool {
        let (a, b) = (self.prune(a), self.prune(b));
        let (na, nb) = (&self.nodes[a as usize], &self.nodes[b as usize]);
        if a == b || na.name.is_empty() || nb.name.is_empty() {
            return true;
        }
        if na.rigid || nb.rigid || na.name != nb.name || na.args.len() != nb.args.len() {
            return false;
        }
        (0..na.args.len()).all(|i| self.may_equal(na.args[i], nb.args[i]))
    }

    /// Whether a and b are the same type once solved; unknowns are equal only to themselves.
    pub fn same(&self, a: Ty, b: Ty) -> bool {
        let (a, b) = (self.prune(a), self.prune(b));
        if a == b {
            return true;
        }
        let (na, nb) = (&self.nodes[a as usize], &self.nodes[b as usize]);
        if na.name.is_empty() || nb.name.is_empty() || na.rigid || nb.rigid || na.name != nb.name {
            return false;
        }
        if na.args.len() != nb.args.len() {
            return false;
        }
        (0..na.args.len()).all(|i| self.same(na.args[i], nb.args[i]))
    }

    /// Whether the type, once solved, can hold a collection that copy-on-write tracks. Unknown and
    /// rigid types might.
    pub fn may_hold_collection(&self, t: Ty) -> bool {
        let n = &self.nodes[self.prune(t) as usize];
        if n.name.is_empty() || n.rigid {
            return true;
        }
        match &*n.name {
            "Int" | "Float" | "Bool" | "Text" | "Unit" | "Range" | "Pos" | "Frac" => false,
            "Option" | "List" | "Set" | "Map" | "Heap" | "Result" | "Pair" | "Fn" => {
                n.name.as_ref() != "Option" || self.may_hold_collection(n.args[0])
            }
            _ => true,
        }
    }

    pub fn scalar(&self, t: Ty) -> Scalar {
        let n = &self.nodes[self.prune(t) as usize];
        if n.rigid {
            return Scalar::Any;
        }
        match &*n.name {
            "Int" => Scalar::Int,
            "Float" => Scalar::Float,
            "Bool" => Scalar::Bool,
            "Text" => Scalar::Text,
            _ => Scalar::Any,
        }
    }
}

/// The number of arguments a built-in type takes (Fn: any), or None for other names.
pub fn type_arity(name: &str) -> Option<usize> {
    match name {
        "Int" | "Float" | "Bool" | "Text" | "Unit" | "Range" | "Pos" | "Frac" => Some(0),
        "List" | "Set" | "Option" | "Grid" => Some(1),
        "Map" | "Heap" | "Result" | "Pair" => Some(2),
        _ => None,
    }
}

pub const BUILTIN_TYPE_NAMES: &[&str] = &[
    "Int", "Float", "Bool", "Text", "Unit", "List", "Map", "Set", "Heap", "Option", "Result", "Pair", "Fn", "Range",
    "Grid", "Pos", "Frac",
];

pub fn is_builtin_type(name: &str) -> bool {
    BUILTIN_TYPE_NAMES.contains(&name)
}
