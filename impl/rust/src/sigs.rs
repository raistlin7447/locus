//! Builtin signatures for the static checker. Each builtin has one or more alternatives, written as
//! Locus types. Names that are not built-in types are type variables, instantiated afresh per call;
//! `N` must be Int, Float or Frac. `Seq[T]` stands for List[T], Set[T], Map[T, _] (iterated by key) and Range
//! (then T is Int), and expands into one alternative each.

use std::collections::HashMap;
use std::rc::Rc;

use crate::ast::TypeExpr;
use crate::lexer::lex;
use crate::parser::Parser;
use crate::types::{Ty, Types, is_builtin_type};

pub const SIG_SRC: &[(&str, &[&str])] = &[
    ("print", &["(T) -> Unit"]),
    ("read_file", &["(Text) -> Result[Text, Text]"]),
    ("trace", &["(A, T) -> T"]),
    ("str", &["(T) -> Text"]),
    ("show", &["(T) -> Text"]),
    ("assert", &["(Bool) -> Unit", "(Bool, T) -> Unit"]),
    ("fail", &["(A) -> T"]),
    ("pair", &["(A, B) -> Pair[A, B]"]),
    ("unwrap", &["(Option[T]) -> T", "(Result[T, E]) -> T"]),
    ("unwrap_or", &["(Option[T], T) -> T", "(Result[T, E], T) -> T"]),
    ("is_some", &["(Option[T]) -> Bool"]),
    ("is_none", &["(Option[T]) -> Bool"]),
    ("is_ok", &["(Result[T, E]) -> Bool"]),
    ("is_err", &["(Result[T, E]) -> Bool"]),
    ("lines", &["(Text) -> List[Text]"]),
    ("split", &["(Text, Text) -> List[Text]"]),
    ("words", &["(Text) -> List[Text]"]),
    ("trim", &["(Text) -> Text"]),
    ("chars", &["(Text) -> List[Text]"]),
    ("to_int", &["(Text) -> Int", "(Frac) -> Int"]),
    ("parse_int", &["(Text) -> Option[Int]"]),
    (
        "to_float",
        &[
            "(Int) -> Float",
            "(Float) -> Float",
            "(Frac) -> Float",
            "(Text) -> Float",
        ],
    ),
    ("ints", &["(Text) -> List[Int]"]),
    ("starts_with", &["(Text, Text) -> Bool"]),
    ("ends_with", &["(Text, Text) -> Bool"]),
    ("replace", &["(Text, Text, Text) -> Text"]),
    ("join", &["(Seq[T], Text) -> Text"]),
    ("upper", &["(Text) -> Text"]),
    ("lower", &["(Text) -> Text"]),
    ("repeat", &["(Text, Int) -> Text", "(T, Int) -> List[T]"]),
    ("char_code", &["(Text) -> Int"]),
    ("from_char_code", &["(Int) -> Text"]),
    ("is_digit", &["(Text) -> Bool"]),
    ("length", &["(Text) -> Int", "(Seq[T]) -> Int", "(Heap[P, V]) -> Int"]),
    (
        "is_empty",
        &["(Text) -> Bool", "(Seq[T]) -> Bool", "(Heap[P, V]) -> Bool"],
    ),
    (
        "contains",
        &["(Text, Text) -> Bool", "(Seq[T], T) -> Bool", "(Grid[T], Pos) -> Bool"],
    ),
    (
        "get",
        &[
            "(List[T], Int) -> Option[T]",
            "(Map[K, V], K) -> Option[V]",
            "(Grid[T], Pos) -> Option[T]",
        ],
    ),
    (
        "get_or",
        &[
            "(List[T], Int, T) -> T",
            "(Map[K, V], K, V) -> V",
            "(Grid[T], Pos, T) -> T",
        ],
    ),
    ("first", &["(Seq[T]) -> T"]),
    ("last", &["(Seq[T]) -> T"]),
    ("slice", &["(Text, Int, Int) -> Text", "(List[T], Int, Int) -> List[T]"]),
    ("take", &["(Seq[T], Int) -> List[T]"]),
    ("drop", &["(Seq[T], Int) -> List[T]"]),
    ("reverse", &["(Text) -> Text", "(Seq[T]) -> List[T]"]),
    ("sort", &["(Seq[T]) -> List[T]"]),
    ("sort_desc", &["(Seq[T]) -> List[T]"]),
    ("sort_by", &["(Seq[T], Fn(T) -> K) -> List[T]"]),
    ("sort_by_desc", &["(Seq[T], Fn(T) -> K) -> List[T]"]),
    ("map", &["(Seq[T], Fn(T) -> U) -> List[U]"]),
    ("filter", &["(Seq[T], Fn(T) -> Bool) -> List[T]"]),
    ("fold", &["(Seq[T], A, Fn(A, T) -> A) -> A"]),
    ("scan", &["(Seq[T], A, Fn(A, T) -> A) -> List[A]"]),
    ("any", &["(Seq[T], Fn(T) -> Bool) -> Bool"]),
    ("all", &["(Seq[T], Fn(T) -> Bool) -> Bool"]),
    (
        "count",
        &[
            "(Seq[T], Fn(T) -> Bool) -> Int",
            "(Grid[T], Fn(T) -> Bool) -> Int",
            "(Grid[T], T) -> Int",
        ],
    ),
    ("find", &["(Seq[T], Fn(T) -> Bool) -> Option[T]"]),
    (
        "index_of",
        &["(Text, Text) -> Option[Int]", "(Seq[T], T) -> Option[Int]"],
    ),
    ("sum", &["(Seq[N]) -> N"]),
    ("product", &["(Seq[Int]) -> Int", "(Seq[Frac]) -> Frac"]),
    ("min", &["(Seq[T]) -> T", "(T, T) -> T"]),
    ("max", &["(Seq[T]) -> T", "(T, T) -> T"]),
    ("min_by", &["(Seq[T], Fn(T) -> K) -> T"]),
    ("max_by", &["(Seq[T], Fn(T) -> K) -> T"]),
    ("zip", &["(Seq[A], Seq[B]) -> List[Pair[A, B]]"]),
    ("enumerate", &["(Seq[T]) -> List[Pair[Int, T]]"]),
    ("to_list", &["(Seq[T]) -> List[T]"]),
    ("unique", &["(Seq[T]) -> List[T]"]),
    ("windows", &["(Seq[T], Int) -> List[List[T]]"]),
    ("chunks", &["(Seq[T], Int) -> List[List[T]]"]),
    ("pairs", &["(Seq[T]) -> List[Pair[T, T]]"]),
    ("counts", &["(Seq[T]) -> Map[T, Int]"]),
    (
        "bfs",
        &[
            "(T, Fn(T) -> List[T]) -> Map[T, Int]",
            "(T, Fn(T) -> List[T], Int) -> Map[T, Int]",
            "(Seq[T], Fn(T) -> List[T]) -> Map[T, Int]",
            "(Seq[T], Fn(T) -> List[T], Int) -> Map[T, Int]",
        ],
    ),
    (
        "shortest",
        &[
            "(T, Fn(T) -> List[T], Fn(T) -> Bool) -> Option[Int]",
            "(T, Fn(T) -> List[T], T) -> Option[Int]",
            "(T, Fn(T) -> List[T], Fn(T) -> Bool, Fn(T) -> Int) -> Option[Int]",
            "(Seq[T], Fn(T) -> List[T], Fn(T) -> Bool) -> Option[Int]",
            "(Seq[T], Fn(T) -> List[T], Fn(T) -> Bool, Fn(T) -> Int) -> Option[Int]",
        ],
    ),
    (
        "dijkstra",
        &[
            "(T, Fn(T) -> List[Pair[T, Int]]) -> Map[T, Int]",
            "(T, Fn(T) -> List[Pair[T, Int]], Fn(T) -> Bool) -> Option[Int]",
            "(T, Fn(T) -> List[Pair[T, Int]], T) -> Option[Int]",
            "(T, Fn(T) -> List[Pair[T, Int]], Fn(T) -> Bool, Fn(T) -> Int) -> Option[Int]",
            "(Seq[T], Fn(T) -> List[Pair[T, Int]]) -> Map[T, Int]",
            "(Seq[T], Fn(T) -> List[Pair[T, Int]], Fn(T) -> Bool) -> Option[Int]",
        ],
    ),
    ("range", &["(Int, Int) -> List[Int]", "(Int, Int, Int) -> List[Int]"]),
    (
        "grid",
        &[
            "(Text) -> Grid[Text]",
            "(List[Text]) -> Grid[Text]",
            "(List[List[T]]) -> Grid[T]",
            "(Int, Int, T) -> Grid[T]",
        ],
    ),
    ("rows", &["(Grid[T]) -> Int"]),
    ("cols", &["(Grid[T]) -> Int"]),
    (
        "positions",
        &["(Grid[T], Fn(T) -> Bool) -> List[Pos]", "(Grid[T], T) -> List[Pos]"],
    ),
    ("neighbors", &["(Grid[T], Pos) -> List[Pos]"]),
    ("neighbors8", &["(Grid[T], Pos) -> List[Pos]"]),
    ("push", &["(List[T], T) -> Unit", "(Heap[P, V], P, V) -> Unit"]),
    ("pop", &["(List[T]) -> T", "(Heap[P, V]) -> Pair[P, V]"]),
    ("extend", &["(List[T], Seq[T]) -> Unit"]),
    ("swap", &["(List[T], Int, Int) -> Unit"]),
    ("sort_in_place", &["(List[T]) -> Unit"]),
    ("empty_map", &["() -> Map[K, V]", "(V) -> Map[K, V]"]),
    ("empty_set", &["() -> Set[T]"]),
    ("empty_heap", &["() -> Heap[P, V]"]),
    ("set_of", &["(Text) -> Set[Text]", "(Seq[T]) -> Set[T]"]),
    ("map_of", &["(Seq[Pair[K, V]]) -> Map[K, V]"]),
    ("keys", &["(Map[K, V]) -> List[K]"]),
    ("values", &["(Map[K, V]) -> List[V]"]),
    ("entries", &["(Map[K, V]) -> List[Pair[K, V]]"]),
    ("union", &["(Set[T], Set[T]) -> Set[T]"]),
    ("intersect", &["(Set[T], Set[T]) -> Set[T]"]),
    ("difference", &["(Set[T], Set[T]) -> Set[T]"]),
    ("add", &["(Set[T], T) -> Bool"]),
    ("remove", &["(Set[T], T) -> Bool", "(Map[K, V], K) -> Bool"]),
    (
        "clear",
        &[
            "(List[T]) -> Unit",
            "(Set[T]) -> Unit",
            "(Map[K, V]) -> Unit",
            "(Heap[P, V]) -> Unit",
        ],
    ),
    (
        "retain",
        &[
            "(List[T], Fn(T) -> Bool) -> Unit",
            "(Set[T], Fn(T) -> Bool) -> Unit",
            "(Map[K, V], Fn(K, V) -> Bool) -> Unit",
        ],
    ),
    ("abs", &["(N) -> N"]),
    ("sign", &["(Int) -> Int", "(Frac) -> Int"]),
    ("frac", &["(Int) -> Frac", "(Int, Int) -> Frac"]),
    ("num", &["(Frac) -> Int"]),
    ("den", &["(Frac) -> Int"]),
    ("is_int", &["(Frac) -> Bool"]),
    ("pow", &["(Int, Int) -> Int", "(Float, Float) -> Float"]),
    ("gcd", &["(Int, Int) -> Int"]),
    ("div_ceil", &["(Int, Int) -> Int"]),
    ("to_base", &["(Int, Int) -> Text"]),
    ("from_base", &["(Text, Int) -> Int"]),
    ("lcm", &["(Int, Int) -> Int"]),
    ("sqrt", &["(Int) -> Float", "(Float) -> Float"]),
    ("isqrt", &["(Int) -> Int"]),
    ("bit_count", &["(Int) -> Int"]),
    ("trailing_zeros", &["(Int) -> Int"]),
    ("floor", &["(Int) -> Int", "(Float) -> Int", "(Frac) -> Int"]),
    ("ceil", &["(Int) -> Int", "(Float) -> Int", "(Frac) -> Int"]),
    ("round", &["(Int) -> Int", "(Float) -> Int", "(Frac) -> Int"]),
    ("trunc", &["(Int) -> Int", "(Float) -> Int", "(Frac) -> Int"]),
    (
        "solve",
        &[
            "(List[List[Int]], List[Int]) -> Option[List[Frac]]",
            "(List[List[Int]], List[Frac]) -> Option[List[Frac]]",
            "(List[List[Frac]], List[Int]) -> Option[List[Frac]]",
            "(List[List[Frac]], List[Frac]) -> Option[List[Frac]]",
            "(List[Map[K, Int]], List[Int]) -> Option[Map[K, Frac]]",
            "(List[Map[K, Int]], List[Frac]) -> Option[Map[K, Frac]]",
            "(List[Map[K, Frac]], List[Int]) -> Option[Map[K, Frac]]",
            "(List[Map[K, Frac]], List[Frac]) -> Option[Map[K, Frac]]",
        ],
    ),
];

/// Builtins typed by code in the checker: sequences of sequences, and `bfs`, `shortest` and `dijkstra`,
/// whose first argument is one state or a List or Set of them (their signatures above are for messages
/// and `view`).
pub const CUSTOM: &[&str] = &["flat_map", "flatten", "transpose", "bfs", "shortest", "dijkstra"];

pub fn is_custom(name: &str) -> bool {
    CUSTOM.contains(&name)
}

pub fn sig_src(name: &str) -> &'static [&'static str] {
    SIG_SRC.iter().find(|(n, _)| *n == name).map_or(&[], |(_, s)| s)
}

#[derive(Clone, Debug)]
pub struct BSig {
    pub params: Vec<TypeExpr>,
    pub ret: TypeExpr,
}

/// Parsed signatures, memoized per name: a program calls a few dozen builtins at most.
#[derive(Default)]
pub struct SigCache {
    memo: HashMap<String, Rc<Vec<BSig>>>,
}

impl SigCache {
    pub fn get(&mut self, name: &str) -> Rc<Vec<BSig>> {
        if let Some(s) = self.memo.get(name) {
            return s.clone();
        }
        let mut out = vec![];
        for src in sig_src(name) {
            let (params, ret) = parse_sig(src);
            let mut all = params;
            all.push(ret);
            for mut alt in expand_seq(all, 0) {
                let ret = alt.pop().unwrap();
                out.push(BSig { params: alt, ret });
            }
        }
        let rc = Rc::new(out);
        self.memo.insert(name.to_string(), rc.clone());
        rc
    }
}

pub fn parse_sig(src: &str) -> (Vec<TypeExpr>, TypeExpr) {
    let toks = lex("<builtin>", src).expect("builtin signature lexes");
    let mut p = Parser::new("<builtin>", toks);
    p.signature().expect("builtin signature parses")
}

/// Whether a name in a builtin signature is a type variable.
pub fn is_type_var(name: &str) -> bool {
    !is_builtin_type(name) && name != "Seq"
}

pub fn is_tvar_te(t: &TypeExpr) -> bool {
    t.args.is_empty() && is_type_var(&t.name)
}

fn find_seq(t: &TypeExpr, path: &mut Vec<usize>) -> bool {
    if t.name == "Seq" {
        return true;
    }
    for (i, a) in t.args.iter().enumerate() {
        path.push(i);
        if find_seq(a, path) {
            return true;
        }
        path.pop();
    }
    false
}

/// Replaces the first `Seq[X]` in ts with each kind of sequence, recursively.
fn expand_seq(ts: Vec<TypeExpr>, fresh: usize) -> Vec<Vec<TypeExpr>> {
    let mut path = vec![];
    let mut at = None;
    for (i, t) in ts.iter().enumerate() {
        path.clear();
        if find_seq(t, &mut path) {
            at = Some(i);
            break;
        }
    }
    let Some(at) = at else { return vec![ts] };
    let mut seq = &ts[at];
    for &i in &path {
        seq = &seq.args[i];
    }
    let x = seq.args[0].clone();
    let w = TypeExpr::named(&format!("Seq{fresh}Value"));
    let kinds = [
        TypeExpr {
            name: "List".into(),
            args: vec![x.clone()],
            pos: Default::default(),
        },
        TypeExpr {
            name: "Set".into(),
            args: vec![x.clone()],
            pos: Default::default(),
        },
        TypeExpr {
            name: "Map".into(),
            args: vec![x.clone(), w],
            pos: Default::default(),
        },
    ];
    let mut out = vec![];
    for k in kinds {
        out.extend(expand_seq(replace_at(&ts, at, &path, k), fresh + 1));
    }
    if is_tvar_te(&x) || (x.args.is_empty() && x.name == "Int") {
        // A Range yields Ints: the element variable becomes Int everywhere, and Seq[Int] takes one too.
        let r = replace_at(&ts, at, &path, TypeExpr::named("Range"));
        let r: Vec<TypeExpr> = r.iter().map(|t| subst(t, &x.name, &TypeExpr::named("Int"))).collect();
        out.extend(expand_seq(r, fresh + 1));
    }
    out
}

fn replace_at(ts: &[TypeExpr], at: usize, path: &[usize], with: TypeExpr) -> Vec<TypeExpr> {
    fn rep(t: &TypeExpr, path: &[usize], with: TypeExpr) -> TypeExpr {
        if path.is_empty() {
            return with;
        }
        let mut cp = t.clone();
        cp.args[path[0]] = rep(&t.args[path[0]], &path[1..], with);
        cp
    }
    let mut out = ts.to_vec();
    out[at] = rep(&ts[at], path, with);
    out
}

fn subst(t: &TypeExpr, name: &str, with: &TypeExpr) -> TypeExpr {
    if t.name == name && t.args.is_empty() {
        return with.clone();
    }
    TypeExpr {
        name: t.name.clone(),
        args: t.args.iter().map(|a| subst(a, name, with)).collect(),
        pos: t.pos,
    }
}

/// Instantiates a signature type, creating each variable in env on first use.
pub fn sig_ty(ty: &mut Types, t: &TypeExpr, env: &mut HashMap<String, Ty>) -> Ty {
    if is_tvar_te(t) {
        if let Some(v) = env.get(&t.name) {
            return *v;
        }
        let v = ty.var();
        env.insert(t.name.clone(), v);
        return v;
    }
    let args: Vec<Ty> = t.args.iter().map(|a| sig_ty(ty, a, env)).collect();
    ty.con(&t.name, &args)
}

/// Whether a value of type a can be passed where the signature expects p. `sure` is false when that
/// depends on a variable of a not bound yet; `loose` counts known parts of a matched only by a type
/// variable of p, so a smaller count means a more specific alternative.
pub fn fit(ty: &Types, p: &TypeExpr, a: Ty) -> (bool, bool, u32) {
    let a = ty.prune(a);
    if is_tvar_te(p) {
        return (true, true, if ty.is_var(a) { 0 } else { 1 });
    }
    if ty.is_var(a) {
        return (true, false, 0);
    }
    if ty.is_rigid(a) || ty.name(a) != p.name || ty.nargs(a) != p.args.len() {
        return (false, true, 0);
    }
    let mut sure = true;
    let mut loose = 0;
    for (i, pa) in p.args.iter().enumerate() {
        let (ok, s, l) = fit(ty, pa, ty.arg(a, i));
        if !ok {
            return (false, true, 0);
        }
        sure = sure && s;
        loose += l;
    }
    (true, sure, loose)
}

/// A builtin's alternatives for a message, with Seq written once.
pub fn sig_list(name: &str) -> String {
    sig_src(name)
        .iter()
        .map(|s| format!("`{}{}`", name, s.trim()))
        .collect::<Vec<_>>()
        .join(", ")
}
