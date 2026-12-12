//! The standard library. Each builtin has an arity range, an optional effect, and either a pure
//! implementation (which may call back into Locus through the VM) or a mutating one, which the VM hands
//! a unique `&mut` to its first argument (a var or an element path inside one).

use std::borrow::Cow;
use std::cmp::Ordering;
use std::io::Write;
use std::rc::Rc;

use crate::bytecode::Program;
use crate::compiler::{ERR_ID, NONE_ID, OK_ID, PAIR_ID, SOME_ID};
use crate::value::*;
use crate::vm::{R, Vm, index_error, list_index, mul_int, rt};

pub type PureFn = fn(&mut Vm, &mut [Value]) -> R<Value>;
pub type MutFn = fn(&Program, &mut Value, &mut [Value]) -> R<Value>;
/// A mutating builtin that calls back into the VM (retain): the VM moves the target out of its place
/// for the call and puts it back after.
pub type MutVmFn = fn(&mut Vm, &mut Value, &mut [Value]) -> R<Value>;

#[derive(Clone, Copy)]
pub enum BFn {
    Pure(PureFn),
    Mut(MutFn),
    MutVm(MutVmFn),
}

pub struct Builtin {
    pub name: &'static str,
    pub min: u8,
    pub max: u8,
    pub effect: &'static str,
    pub mutates: bool,
    pub f: BFn,
}

const fn p(name: &'static str, min: u8, max: u8, f: PureFn) -> Builtin {
    Builtin {
        name,
        min,
        max,
        effect: "",
        mutates: false,
        f: BFn::Pure(f),
    }
}

const fn m(name: &'static str, min: u8, max: u8, f: MutFn) -> Builtin {
    Builtin {
        name,
        min,
        max,
        effect: "",
        mutates: true,
        f: BFn::Mut(f),
    }
}

const fn mv(name: &'static str, min: u8, max: u8, f: MutVmFn) -> Builtin {
    Builtin {
        name,
        min,
        max,
        effect: "",
        mutates: true,
        f: BFn::MutVm(f),
    }
}

const fn e(name: &'static str, effect: &'static str, f: PureFn) -> Builtin {
    Builtin {
        name,
        min: 1,
        max: 1,
        effect,
        mutates: false,
        f: BFn::Pure(f),
    }
}

pub static BUILTINS: &[Builtin] = &[
    e("print", "console", b_print),
    e("read_file", "io.fs.read", b_read_file),
    p("trace", 2, 2, b_trace),
    p("str", 1, 1, b_str),
    p("show", 1, 1, b_show),
    p("assert", 1, 2, b_assert),
    p("fail", 1, 1, b_fail),
    p("pair", 2, 2, b_pair),
    p("unwrap", 1, 1, b_unwrap),
    p("unwrap_or", 2, 2, b_unwrap_or),
    p("is_some", 1, 1, |_, a| Ok(Value::Bool(a[0].tag() == Some(SOME_ID)))),
    p("is_none", 1, 1, |_, a| Ok(Value::Bool(a[0].tag() == Some(NONE_ID)))),
    p("is_ok", 1, 1, |_, a| Ok(Value::Bool(a[0].tag() == Some(OK_ID)))),
    p("is_err", 1, 1, |_, a| Ok(Value::Bool(a[0].tag() == Some(ERR_ID)))),
    p("lines", 1, 1, b_lines),
    p("split", 2, 2, b_split),
    p("words", 1, 1, |vm, a| {
        let s = arg_text(vm, "words", &a[0])?;
        Ok(text_list(s, s.split_ascii_whitespace_go()))
    }),
    p("trim", 1, 1, |vm, a| {
        Ok(Value::text(arg_text(vm, "trim", &a[0])?.trim()))
    }),
    p("chars", 1, 1, b_chars),
    p("to_int", 1, 1, b_to_int),
    p("parse_int", 1, 1, b_parse_int),
    p("to_float", 1, 1, b_to_float),
    p("ints", 1, 1, b_ints),
    p("starts_with", 2, 2, |vm, a| {
        Ok(Value::Bool(arg_text(vm, "starts_with", &a[0])?.starts_with(a[1].str())))
    }),
    p("ends_with", 2, 2, |vm, a| {
        Ok(Value::Bool(arg_text(vm, "ends_with", &a[0])?.ends_with(a[1].str())))
    }),
    p("replace", 3, 3, b_replace),
    p("join", 2, 2, b_join),
    p("upper", 1, 1, |vm, a| {
        Ok(Value::string(arg_text(vm, "upper", &a[0])?.to_uppercase()))
    }),
    p("lower", 1, 1, |vm, a| {
        Ok(Value::string(arg_text(vm, "lower", &a[0])?.to_lowercase()))
    }),
    p("repeat", 2, 2, b_repeat),
    p("char_code", 1, 1, |vm, a| {
        Ok(Value::Int(
            arg_text(vm, "char_code", &a[0])?
                .chars()
                .next()
                .map_or(0xFFFD, |c| c as i64),
        ))
    }),
    p("from_char_code", 1, 1, b_from_char_code),
    p("is_digit", 1, 1, |vm, a| {
        let s = arg_text(vm, "is_digit", &a[0])?;
        Ok(Value::Bool(!s.is_empty() && s.bytes().all(|c| c.is_ascii_digit())))
    }),
    p("length", 1, 1, b_length),
    p("is_empty", 1, 1, |vm, a| {
        Ok(Value::Bool(matches!(b_length(vm, a)?, Value::Int(0))))
    }),
    p("contains", 2, 2, b_contains),
    p("get", 2, 2, b_get),
    p("get_or", 3, 3, b_get_or),
    p("first", 1, 1, b_first),
    p("last", 1, 1, b_last),
    p("slice", 3, 3, b_slice),
    p("take", 2, 2, b_take),
    p("drop", 2, 2, b_drop),
    p("reverse", 1, 1, b_reverse),
    p("sort", 1, 1, |vm, a| sort(vm, "sort", a, false)),
    p("sort_by", 2, 2, |vm, a| sort_by(vm, "sort_by", a, false)),
    p("sort_desc", 1, 1, |vm, a| sort(vm, "sort_desc", a, true)),
    p("sort_by_desc", 2, 2, |vm, a| sort_by(vm, "sort_by_desc", a, true)),
    p("map", 2, 2, b_map),
    p("flat_map", 2, 2, b_flat_map),
    p("filter", 2, 2, b_filter),
    p("fold", 3, 3, b_fold),
    p("scan", 3, 3, b_scan),
    p("any", 2, 2, b_any),
    p("all", 2, 2, b_all),
    p("count", 2, 2, b_count),
    p("find", 2, 2, b_find),
    p("index_of", 2, 2, b_index_of),
    p("sum", 1, 1, b_sum),
    p("__fsum", 1, 1, b_fsum),
    p("product", 1, 1, b_product),
    p("__qsum", 1, 1, |vm, a| {
        frac_fold(vm, "sum", &a[0], crate::ast::BinOp::Add, 0)
    }),
    p("__qproduct", 1, 1, |vm, a| {
        frac_fold(vm, "product", &a[0], crate::ast::BinOp::Mul, 1)
    }),
    p("min", 1, 2, |vm, a| minmax(vm, "min", a, -1)),
    p("min_by", 2, 2, |vm, a| minmax_by(vm, "min", a, -1)),
    p("max", 1, 2, |vm, a| minmax(vm, "max", a, 1)),
    p("max_by", 2, 2, |vm, a| minmax_by(vm, "max", a, 1)),
    p("zip", 2, 2, b_zip),
    p("enumerate", 1, 1, b_enumerate),
    p("to_list", 1, 1, |vm, a| {
        Ok(Value::list(seq_into(vm, "to_list", std::mem::take(&mut a[0]))?))
    }),
    p("flatten", 1, 1, b_flatten),
    p("unique", 1, 1, b_unique),
    p("windows", 2, 2, b_windows),
    p("pairs", 1, 1, b_pairs),
    p("chunks", 2, 2, b_chunks),
    p("transpose", 1, 1, b_transpose),
    p("bfs", 2, 3, b_bfs),
    p("__bfs_many", 2, 3, b_bfs_many),
    p("shortest", 3, 4, b_shortest),
    p("__shortest_many", 3, 4, b_shortest_many),
    p("dijkstra", 2, 4, b_dijkstra),
    p("__dijkstra_many", 2, 4, b_dijkstra_many),
    p("counts", 1, 1, b_counts),
    p("range", 2, 3, b_range),
    m("push", 2, 3, m_push),
    m("pop", 1, 1, m_pop),
    m("extend", 2, 2, m_extend),
    m("swap", 3, 3, m_swap),
    m("sort_in_place", 1, 1, m_sort_in_place),
    m("__set_index", 3, 3, m_set_index),
    p("grid", 1, 3, b_grid),
    p("rows", 1, 1, |vm, a| {
        Ok(Value::Int(arg_grid(vm, "rows", &a[0])?.rows as i64))
    }),
    p("cols", 1, 1, |vm, a| {
        Ok(Value::Int(arg_grid(vm, "cols", &a[0])?.cols as i64))
    }),
    p("positions", 2, 2, b_positions),
    p("neighbors", 2, 2, |vm, a| near(vm, "neighbors", a, &SIDES)),
    p("neighbors8", 2, 2, |vm, a| near(vm, "neighbors8", a, &AROUND8)),
    p("empty_map", 0, 1, b_empty_map),
    p("empty_set", 0, 0, |_, _| Ok(Value::Set(Rc::new(SetObj::default())))),
    p("empty_heap", 0, 0, |_, _| Ok(Value::Heap(Rc::new(HeapObj::default())))),
    p("set_of", 1, 1, b_set_of),
    p("map_of", 1, 1, b_map_of),
    p("keys", 1, 1, |vm, a| {
        map_part(vm, "keys", &a[0], |m| Value::list(m.live_keys().into_owned()))
    }),
    p("values", 1, 1, |vm, a| {
        map_part(vm, "values", &a[0], |m| Value::list(m.live_vals()))
    }),
    p("entries", 1, 1, |vm, a| {
        map_part(vm, "entries", &a[0], |m| {
            Value::list(m.iter().map(|(k, v)| Value::pair(k.clone(), v.clone())).collect())
        })
    }),
    p("union", 2, 2, |vm, a| set_op(vm, "union", a, |_, _| true)),
    p("intersect", 2, 2, |vm, a| set_op(vm, "intersect", a, |x, y| x && y)),
    p("difference", 2, 2, |vm, a| set_op(vm, "difference", a, |x, y| x && !y)),
    m("add", 2, 2, m_add),
    m("remove", 2, 2, m_remove),
    m("clear", 1, 1, m_clear),
    mv("retain", 2, 2, m_retain),
    p("frac", 1, 2, |vm, a| {
        let d = if a.len() == 2 { arg_int(vm, "frac", &a[1])? } else { 1 };
        crate::frac::new(arg_int(vm, "frac", &a[0])?, d)
    }),
    // The compiler calls __solve_map when the rows are Maps, so that no rows still give a Map.
    p("solve", 2, 2, |vm, a| crate::linsolve::solve(vm, a, false)),
    p("__solve_map", 2, 2, |vm, a| crate::linsolve::solve(vm, a, true)),
    p("num", 1, 1, |vm, a| Ok(Value::Int(arg_frac(vm, "num", &a[0])?.0))),
    p("den", 1, 1, |vm, a| Ok(Value::Int(arg_frac(vm, "den", &a[0])?.1))),
    p("is_int", 1, 1, |vm, a| {
        Ok(Value::Bool(arg_frac(vm, "is_int", &a[0])?.1 == 1))
    }),
    p("abs", 1, 1, b_abs),
    p("sign", 1, 1, |vm, a| {
        if let Value::Frac(f) = &a[0] {
            return Ok(Value::Int(f.0.signum()));
        }
        Ok(Value::Int(arg_int(vm, "sign", &a[0])?.signum()))
    }),
    p("pow", 2, 2, b_pow),
    p("to_base", 2, 2, b_to_base),
    p("from_base", 2, 2, b_from_base),
    p("div_ceil", 2, 2, b_div_ceil),
    p("gcd", 2, 2, |vm, a| {
        Ok(Value::Int(gcd(arg_int(vm, "gcd", &a[0])?, arg_int(vm, "gcd", &a[1])?)))
    }),
    p("lcm", 2, 2, b_lcm),
    p("sqrt", 1, 1, b_sqrt),
    p("isqrt", 1, 1, b_isqrt),
    p("bit_count", 1, 1, |vm, a| {
        Ok(Value::Int(arg_int(vm, "bit_count", &a[0])?.count_ones() as i64))
    }),
    p("trailing_zeros", 1, 1, |vm, a| {
        Ok(Value::Int(arg_int(vm, "trailing_zeros", &a[0])?.trailing_zeros() as i64))
    }),
    p("floor", 1, 1, |vm, a| {
        to_int_f(vm, "floor", &a[0], f64::floor, crate::frac::floor)
    }),
    p("ceil", 1, 1, |vm, a| {
        to_int_f(vm, "ceil", &a[0], f64::ceil, crate::frac::ceil)
    }),
    p("round", 1, 1, |vm, a| {
        to_int_f(vm, "round", &a[0], f64::round, crate::frac::round)
    }),
    p("trunc", 1, 1, |vm, a| {
        to_int_f(vm, "trunc", &a[0], f64::trunc, crate::frac::trunc)
    }),
    // `length` and `is_empty` of what the checker proved a Heap: codegen calls these instead, so native
    // code reads a Heap's length inline without testing for one in a List's length.
    p("__heap_length", 1, 1, b_length),
    p("__heap_is_empty", 1, 1, |vm, a| {
        Ok(Value::Bool(matches!(b_length(vm, a)?, Value::Int(0))))
    }),
];

pub fn lookup(name: &str) -> Option<usize> {
    BUILTINS.iter().position(|b| b.name == name)
}

/// A public (not internal) builtin by name.
pub fn public(name: &str) -> Option<&'static Builtin> {
    if name.starts_with("__") {
        return None;
    }
    BUILTINS.iter().find(|b| b.name == name)
}

pub fn public_names() -> impl Iterator<Item = &'static str> {
    BUILTINS.iter().map(|b| b.name).filter(|n| !n.starts_with("__"))
}

// ---- argument helpers ----

fn type_err(vm: &Vm, f: &str, want: &str, got: &Value) -> Box<crate::vm::RtErr> {
    rt("E-RT-TYPE", format!("{f} expects {want}, got {}", vm.show(got)))
}

fn arg_grid<'v>(vm: &Vm, f: &str, v: &'v Value) -> R<&'v GridObj> {
    match v {
        Value::Grid(g) => Ok(g),
        _ => Err(type_err(vm, f, "a Grid", v)),
    }
}

/// The row and column of a Pos argument.
pub fn arg_pos(vm: &Vm, f: &str, v: &Value) -> R<(i64, i64)> {
    v.as_pos().ok_or_else(|| type_err(vm, f, "a Pos", v))
}

fn arg_int(vm: &Vm, f: &str, v: &Value) -> R<i64> {
    match v {
        Value::Int(n) => Ok(*n),
        _ => Err(type_err(vm, f, "an Int", v)),
    }
}

fn arg_frac(vm: &Vm, f: &str, v: &Value) -> R<(i64, i64)> {
    match v {
        Value::Frac(x) => Ok(**x),
        _ => Err(type_err(vm, f, "a Frac", v)),
    }
}

fn arg_text<'v>(vm: &Vm, f: &str, v: &'v Value) -> R<&'v str> {
    v.as_str().ok_or_else(|| type_err(vm, f, "a Text", v))
}

fn arg_fn(vm: &Vm, f: &str, v: &Value) -> R<()> {
    match v {
        Value::Func(_) | Value::Builtin(_) => Ok(()),
        _ => Err(type_err(vm, f, "a function", v)),
    }
}

fn truthy(vm: &Vm, f: &str, v: Value) -> R<bool> {
    match v {
        Value::Bool(b) => Ok(b),
        v => Err(rt(
            "E-RT-TYPE",
            format!("the function passed to {f} must return a Bool, got {}", vm.show(&v)),
        )),
    }
}

/// The elements of any iterable: a List's or Set's items, a Map's keys, a Range's Ints.
pub fn seq<'v>(vm: &Vm, f: &str, v: &'v Value) -> R<Cow<'v, [Value]>> {
    match v {
        Value::List(l) => Ok(Cow::Borrowed(&l[..])),
        Value::Set(s) => Ok(s.live()),
        Value::Map(m) => Ok(m.live_keys()),
        Value::Range(r) => {
            if r.1.saturating_sub(r.0) > 100_000_000 {
                return Err(rt(
                    "E-RT-RANGE",
                    format!("{f}: range {}..{} is too large to materialize", r.0, r.1),
                ));
            }
            Ok(Cow::Owned((r.0..r.1).map(Value::Int).collect()))
        }
        _ => Err(type_err(vm, f, "a List, Set, Map or Range", v)),
    }
}

/// The elements of any iterable as a Vec the caller owns. A List nothing else holds gives up its own Vec,
/// so its elements move instead of being cloned.
pub fn seq_into(vm: &Vm, f: &str, v: Value) -> R<Vec<Value>> {
    match v {
        Value::List(l) => Ok(Rc::try_unwrap(l).unwrap_or_else(|l| (*l).clone())),
        v => Ok(seq(vm, f, &v)?.into_owned()),
    }
}

/// The parts, slices of whole, as a List of Texts.
fn text_list<'s>(whole: &str, parts: impl Iterator<Item = &'s str>) -> Value {
    Value::list(parts.map(|p| text_in(whole, p)).collect())
}

/// part, a slice of whole, as a Text.
#[inline(always)]
fn text_in(whole: &str, part: &str) -> Value {
    let i = part.as_ptr() as usize - whole.as_ptr() as usize;
    text_at(whole.as_bytes(), i, i + part.len())
}

/// Bytes i..j of all, cut at character boundaries, as a Text. A short one with 16 bytes of all from
/// its start is read as one 16-byte word with the bytes past it cleared, instead of copied.
#[inline(always)]
fn text_at(all: &[u8], i: usize, j: usize) -> Value {
    let len = j - i;
    if len <= SMALL && i + 16 <= all.len() {
        let w = u128::from_le_bytes(all[i..i + 16].try_into().unwrap());
        return Value::small_text(len, w & ((1u128 << (8 * len)) - 1));
    }
    // SAFETY: the caller cuts at character boundaries.
    text_of(unsafe { std::str::from_utf8_unchecked(&all[i..j]) })
}

fn text_of(s: &str) -> Value {
    if s.len() == 1 && s.as_bytes()[0] < 128 {
        return Value::ascii(s.as_bytes()[0]);
    }
    Value::text(s)
}

trait GoFields {
    fn split_ascii_whitespace_go(&self) -> std::str::SplitWhitespace<'_>;
}

impl GoFields for str {
    fn split_ascii_whitespace_go(&self) -> std::str::SplitWhitespace<'_> {
        self.split_whitespace()
    }
}

fn cmp_err(m: String) -> Box<crate::vm::RtErr> {
    rt("E-RT-TYPE", m)
}

// ---- core ----

fn b_print(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    let s = display(vm.prog, &a[0]);
    vm.out.extend_from_slice(s.as_bytes());
    vm.out.push(b'\n');
    if vm.out.len() > 1 << 16 {
        let mut o = std::io::stdout().lock();
        let _ = o.write_all(&vm.out);
        vm.out.clear();
    }
    Ok(Value::Unit)
}

/// The Text a program gets from a file (`locus run`'s input, `read_file`): each "\r\n" reads as "\n",
/// so `split(t, "\n\n")` finds the blank lines of a CRLF file too.
pub fn file_text(b: &[u8]) -> String {
    let s = String::from_utf8_lossy(b);
    if s.contains("\r\n") {
        s.replace("\r\n", "\n")
    } else {
        s.into_owned()
    }
}

fn b_read_file(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    let path = arg_text(vm, "read_file", &a[0])?;
    Ok(match std::fs::read(path) {
        Ok(b) => Value::data(OK_ID, vec![Value::string(file_text(&b))]),
        Err(e) => Value::data(ERR_ID, vec![Value::string(format!("open {path}: {e}"))]),
    })
}

fn b_trace(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    if !vm.release {
        eprintln!("trace {}: {}", display(vm.prog, &a[0]), vm.show(&a[1]));
    }
    Ok(std::mem::take(&mut a[1]))
}

fn b_str(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    Ok(match &a[0] {
        Value::Int(n) => Value::string(n.to_string()),
        v if v.is_text() => std::mem::take(&mut a[0]),
        v => Value::string(display(vm.prog, v)),
    })
}

fn b_show(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    Ok(Value::string(vm.show(&a[0])))
}

fn b_assert(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    match &a[0] {
        Value::Bool(true) => Ok(Value::Unit),
        Value::Bool(false) => {
            let mut msg = "assertion failed".to_string();
            if a.len() > 1 {
                msg.push_str(": ");
                msg.push_str(&display(vm.prog, &a[1]));
            }
            Err(rt("E-RT-ASSERT", msg))
        }
        v => Err(type_err(vm, "assert", "a Bool", v)),
    }
}

fn b_fail(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    let note = vm.prov_value_note_here();
    Err(rt("E-RT-FAIL", format!("{}{}", display(vm.prog, &a[0]), note)))
}

/// " (s)", or "" for an empty s.
fn paren(s: String) -> String {
    if s.is_empty() { s } else { format!(" ({s})") }
}

fn b_pair(_: &mut Vm, a: &mut [Value]) -> R<Value> {
    Ok(Value::pair(std::mem::take(&mut a[0]), std::mem::take(&mut a[1])))
}

fn b_unwrap(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    match a[0].tag() {
        Some(SOME_ID) | Some(OK_ID) => Ok(a[0].field(0)),
        Some(NONE_ID) => Err(rt(
            "E-RT-UNWRAP",
            format!("unwrap called on None{}", paren(vm.prov_note_here())),
        )),
        Some(ERR_ID) => Err(rt(
            "E-RT-UNWRAP",
            format!(
                "unwrap called on Err({}){}",
                vm.show(&a[0].field(0)),
                paren(vm.prov_note_here())
            ),
        )),
        _ => Err(type_err(vm, "unwrap", "an Option or Result", &a[0])),
    }
}

fn b_unwrap_or(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    match a[0].tag() {
        Some(SOME_ID) | Some(OK_ID) => Ok(a[0].field(0)),
        Some(NONE_ID) | Some(ERR_ID) => Ok(std::mem::take(&mut a[1])),
        _ => Err(type_err(vm, "unwrap_or", "an Option or Result", &a[0])),
    }
}

// ---- grids ----

/// Offsets of the neighbors of a cell, in reading order: the four that share a side, then all eight.
pub const SIDES: [(i64, i64); 4] = [(-1, 0), (0, -1), (0, 1), (1, 0)];
pub const AROUND8: [(i64, i64); 8] = [(-1, -1), (-1, 0), (-1, 1), (0, -1), (0, 1), (1, -1), (1, 0), (1, 1)];

fn ragged(row: usize, n: usize, cols: usize) -> Box<crate::vm::RtErr> {
    rt(
        "E-RT-ARG",
        format!("grid rows must have one length: row {row} has {n} cells, row 0 has {cols}"),
    )
}

fn b_grid(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    if a.len() == 3 {
        let (r, c) = (arg_int(vm, "grid", &a[0])?, arg_int(vm, "grid", &a[1])?);
        if r < 0 || c < 0 || r > 1 << 31 || c > 1 << 31 || r * c > 1 << 31 {
            return Err(rt(
                "E-RT-ARG",
                format!("grid({r}, {c}, x): rows and columns must be from 0 to 2^31 cells"),
            ));
        }
        return Ok(Value::Grid(Rc::new(GridObj {
            rows: r as usize,
            cols: c as usize,
            cells: vec![std::mem::take(&mut a[2]); (r * c) as usize],
        })));
    }
    if a.len() == 2 {
        return Err(rt(
            "E-RT-ARITY",
            "grid takes a Text, a List of rows, or (rows, cols, value)".into(),
        ));
    }
    let mut g = GridObj::default();
    if let Some(s) = a[0].as_str() {
        // Rows end at "\n" or "\r\n", and a final line break ends the last row, as `lines` reads them.
        g.cells.reserve(s.len());
        let mut n = 0; // cells in the current row
        let bytes = s.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            let ch = bytes[i];
            if ch == b'\n' {
                if g.rows == 0 {
                    g.cols = n;
                } else if n != g.cols {
                    return Err(ragged(g.rows, n, g.cols));
                }
                g.rows += 1;
                n = 0;
                i += 1;
                continue;
            }
            if ch == b'\r' && bytes.get(i + 1) == Some(&b'\n') {
                i += 1;
                continue;
            }
            if ch < 0x80 {
                g.cells.push(Value::ascii(ch));
                i += 1;
            } else {
                let c = s[i..].chars().next().unwrap();
                g.cells.push(Value::string(c.to_string()));
                i += c.len_utf8();
            }
            n += 1;
        }
        if n > 0 {
            if g.rows == 0 {
                g.cols = n;
            } else if n != g.cols {
                return Err(ragged(g.rows, n, g.cols));
            }
            g.rows += 1;
        }
        return Ok(Value::Grid(Rc::new(g)));
    }
    let rows = match &a[0] {
        Value::List(l) => l.clone(),
        v => return Err(type_err(vm, "grid", "a List", v)),
    };
    g.rows = rows.len();
    for (r, row) in rows.iter().enumerate() {
        let n = g.cells.len();
        if let Some(s) = row.as_str() {
            // A Text row is one cell per character, as grid(text) reads a line.
            g.cells.extend(s.chars().map(|c| {
                if c.is_ascii() {
                    Value::ascii(c as u8)
                } else {
                    Value::string(c.to_string())
                }
            }));
        } else if let Value::List(items) = row {
            g.cells.extend(items.iter().cloned());
        } else {
            return Err(type_err(vm, "grid", "a List", row));
        }
        let len = g.cells.len() - n;
        if r == 0 {
            g.cols = len;
            g.cells.reserve(rows.len().saturating_sub(1) * len);
        } else if len != g.cols {
            return Err(ragged(r, len, g.cols));
        }
    }
    Ok(Value::Grid(Rc::new(g)))
}

/// The indexes of every cell of g that equals x, or for which x returns true when it is a function,
/// in reading order.
fn grid_scan(vm: &mut Vm, f: &str, g: &GridObj, x: &Value) -> R<Vec<usize>> {
    let mut out = vec![];
    if matches!(x, Value::Func(_) | Value::Builtin(_)) {
        for (i, v) in g.cells.iter().enumerate() {
            let r = vm.call1(x, v.clone())?;
            if truthy(vm, f, r)? {
                out.push(i);
            }
        }
        return Ok(out);
    }
    for (i, v) in g.cells.iter().enumerate() {
        if equal(v, x) {
            out.push(i);
        }
    }
    Ok(out)
}

fn b_positions(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    let g = match &a[0] {
        Value::Grid(g) => g.clone(),
        v => return Err(type_err(vm, "positions", "a Grid", v)),
    };
    let hits = grid_scan(vm, "positions", &g, &a[1])?;
    let cols = g.cols.max(1);
    Ok(Value::list(
        hits.into_iter()
            .map(|i| Value::pos((i / cols) as i64, (i % cols) as i64))
            .collect(),
    ))
}

fn near(vm: &mut Vm, f: &str, a: &mut [Value], offs: &[(i64, i64)]) -> R<Value> {
    let g = arg_grid(vm, f, &a[0])?;
    let (r, c) = arg_pos(vm, f, &a[1])?;
    let mut out = Vec::with_capacity(offs.len());
    for (dr, dc) in offs {
        if g.at(r + dr, c + dc).is_some() {
            out.push(Value::pos(r + dr, c + dc));
        }
    }
    Ok(Value::list(out))
}

// ---- text ----

/// The lines of a text: split at "\n", dropping a "\r" before each "\n" and one final line break, in
/// one pass into a List counted beforehand.
fn b_lines(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    let s = arg_text(vm, "lines", &a[0])?;
    let b = s.as_bytes();
    let mut end = b.len();
    if end > 0 && b[end - 1] == b'\n' {
        end -= 1;
        if end > 0 && b[end - 1] == b'\r' {
            end -= 1;
        }
    }
    let b = &b[..end];
    if b.is_empty() {
        return Ok(Value::list(vec![]));
    }
    let n = b.iter().filter(|&&c| c == b'\n').count() + 1;
    let mut out = Vec::with_capacity(n);
    let mut start = 0;
    let all = s.as_bytes();
    // Every cut is at a newline or a carriage return, a character boundary.
    let mut push = |i: usize, j: usize| out.push(text_at(all, i, j));
    for (i, &c) in b.iter().enumerate() {
        if c == b'\n' {
            push(start, if i > start && b[i - 1] == b'\r' { i - 1 } else { i });
            start = i + 1;
        }
    }
    push(start, b.len());
    Ok(Value::list(out))
}

fn b_split(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    let s = arg_text(vm, "split", &a[0])?;
    let sep = arg_text(vm, "split", &a[1])?;
    if sep.is_empty() {
        return Err(rt("E-RT-ARG", "split separator is empty; use chars(t)".into()));
    }
    Ok(text_list(s, s.split(sep)))
}

fn b_chars(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    let s = arg_text(vm, "chars", &a[0])?;
    let mut out = Vec::with_capacity(a[0].text_len());
    if s.is_ascii() {
        for &c in s.as_bytes() {
            out.push(Value::ascii(c));
        }
    } else {
        let mut buf = [0u8; 4];
        for c in s.chars() {
            out.push(text_of(c.encode_utf8(&mut buf)));
        }
    }
    Ok(Value::list(out))
}

/// Go's strconv.ParseInt(s, 10, 64) after trimming a leading '+'.
fn parse_i64(s: &str, base: u32) -> Option<i64> {
    let s = s.strip_prefix('+').unwrap_or(s);
    if s.is_empty() || s.starts_with('+') {
        return None;
    }
    i64::from_str_radix(s, base).ok()
}

fn b_to_int(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    if let Value::Frac(f) = &a[0] {
        if f.1 != 1 {
            let msg = format!(
                "to_int: {} is not a whole number (use floor, ceil, round or trunc)",
                crate::frac::text(f.0, f.1)
            );
            return Err(rt("E-RT-ARG", msg));
        }
        return Ok(Value::Int(f.0));
    }
    let s = arg_text(vm, "to_int", &a[0])?;
    if let Some(n) = parse_i64(s, 10) {
        return Ok(Value::Int(n));
    }
    let t = s.trim();
    match parse_i64(t, 10) {
        Some(n) => Ok(Value::Int(n)),
        None => {
            let mut q = String::new();
            go_quote(t, &mut q);
            Err(rt(
                "E-RT-PARSE",
                format!("to_int: {q} is not an integer (parse_int returns an Option)"),
            ))
        }
    }
}

fn b_parse_int(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    let s = arg_text(vm, "parse_int", &a[0])?.trim();
    Ok(match parse_i64(s, 10) {
        Some(n) => Value::some(Value::Int(n)),
        None => Value::none(),
    })
}

fn b_to_float(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    match &a[0] {
        Value::Int(n) => Ok(Value::Float(*n as f64)),
        Value::Float(_) => Ok(std::mem::take(&mut a[0])),
        Value::Frac(f) => Ok(Value::Float(f.0 as f64 / f.1 as f64)),
        v if v.is_text() => {
            let t = v.str().trim();
            match parse_go_float(t) {
                Some(f) => Ok(Value::Float(f)),
                None => {
                    let mut q = String::new();
                    go_quote(v.str(), &mut q);
                    Err(rt("E-RT-PARSE", format!("to_float: {q} is not a number")))
                }
            }
        }
        v => Err(type_err(vm, "to_float", "an Int, Frac or Text", v)),
    }
}

fn parse_go_float(t: &str) -> Option<f64> {
    let l = t.to_ascii_lowercase();
    let body = l.trim_start_matches(['+', '-']);
    match body {
        "inf" | "infinity" => {
            return Some(if l.starts_with('-') {
                f64::NEG_INFINITY
            } else {
                f64::INFINITY
            });
        }
        "nan" => return Some(f64::NAN),
        _ => {}
    }
    if body.is_empty()
        || !body
            .bytes()
            .all(|c| c.is_ascii_digit() || matches!(c, b'.' | b'e' | b'_' | b'+' | b'-'))
    {
        return None;
    }
    t.replace('_', "").parse().ok()
}

fn b_ints(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    let s = arg_text(vm, "ints", &a[0])?.as_bytes();
    let mut out = vec![];
    let mut i = 0;
    while i < s.len() {
        let mut neg = false;
        if s[i] == b'-' && i + 1 < s.len() && s[i + 1].is_ascii_digit() && (i == 0 || !s[i - 1].is_ascii_digit()) {
            neg = true;
            i += 1;
        }
        if !s[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        let mut j = i;
        while j < s.len() && s[j].is_ascii_digit() {
            j += 1;
        }
        let digits = std::str::from_utf8(&s[i..j]).unwrap();
        let Ok(mut n) = digits.parse::<i64>() else {
            return Err(rt("E-RT-OVERFLOW", format!("ints: {digits} does not fit in Int")));
        };
        if neg {
            n = -n;
        }
        out.push(Value::Int(n));
        i = j;
    }
    Ok(Value::list(out))
}

fn b_replace(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    let t = arg_text(vm, "replace", &a[0])?;
    let old = arg_text(vm, "replace", &a[1])?;
    let new = arg_text(vm, "replace", &a[2])?;
    if !t.contains(old) {
        return Ok(std::mem::take(&mut a[0]));
    }
    if old.is_empty() {
        // Go inserts `new` before every code point and at the end.
        let mut s = String::new();
        for c in t.chars() {
            s.push_str(new);
            s.push(c);
        }
        s.push_str(new);
        return Ok(Value::string(s));
    }
    Ok(Value::string(t.replace(old, new)))
}

fn b_join(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    let sep = arg_text(vm, "join", &a[1])?.to_string();
    let xs = seq(vm, "join", &a[0])?;
    let parts: Vec<String> = xs.iter().map(|x| display(vm.prog, x)).collect();
    Ok(Value::string(parts.join(&sep)))
}

/// n copies of x. Copies of a value without an `Rc` are plain stores, with no per-element clone call.
fn filled(x: Value, n: usize) -> Vec<Value> {
    if x.holds_rc() {
        return vec![x; n];
    }
    let mut v: Vec<Value> = Vec::with_capacity(n);
    let p = v.as_mut_ptr();
    for i in 0..n {
        // SAFETY: i < capacity, and a value without an Rc may be copied bitwise.
        unsafe { std::ptr::copy_nonoverlapping(&x, p.add(i), 1) };
    }
    // SAFETY: the first n elements were just written.
    unsafe { v.set_len(n) };
    v
}

fn b_repeat(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    let n = arg_int(vm, "repeat", &a[1])?;
    if n < 0 {
        return Err(rt("E-RT-ARG", format!("repeat count {n} is negative")));
    }
    if a[0].is_text() {
        return Ok(Value::string(a[0].str().repeat(n as usize)));
    }
    Ok(Value::list(filled(std::mem::take(&mut a[0]), n as usize)))
}

fn b_from_char_code(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    let n = arg_int(vm, "from_char_code", &a[0])?;
    let c = u32::try_from(n).ok().and_then(char::from_u32).unwrap_or('\u{FFFD}');
    let mut buf = [0u8; 4];
    Ok(text_of(c.encode_utf8(&mut buf)))
}

// ---- lists and sequences ----

fn b_length(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    Ok(Value::Int(match &a[0] {
        v if v.is_text() => v.text_len() as i64,
        Value::List(l) => l.len() as i64,
        Value::Map(m) => m.len() as i64,
        Value::Set(s) => s.len() as i64,
        Value::Heap(h) => h.len() as i64,
        Value::Range(r) => (r.1 - r.0).max(0),
        v => return Err(type_err(vm, "length", "a Text or collection", v)),
    }))
}

fn b_contains(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    Ok(Value::Bool(match &a[0] {
        v if v.is_text() => v.str().contains(arg_text(vm, "contains", &a[1])?),
        Value::Set(s) => s.has(&a[1]),
        Value::Map(m) => m.contains(&a[1]),
        Value::Range(r) => matches!(a[1], Value::Int(n) if n >= r.0 && n < r.1),
        Value::Grid(g) => {
            let (r, c) = arg_pos(vm, "contains", &a[1])?;
            g.at(r, c).is_some()
        }
        v => seq(vm, "contains", v)?.iter().any(|x| equal(x, &a[1])),
    }))
}

fn b_get(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    match &a[0] {
        Value::Map(m) => Ok(match m.get(&a[1]) {
            Some(v) => Value::some(v.clone()),
            None => Value::none(),
        }),
        Value::List(l) => {
            let i = arg_int(vm, "get", &a[1])?;
            Ok(if i < 0 || i as usize >= l.len() {
                Value::none()
            } else {
                Value::some(l[i as usize].clone())
            })
        }
        Value::Grid(g) => {
            let (r, c) = arg_pos(vm, "get", &a[1])?;
            Ok(match g.at(r, c) {
                Some(i) => Value::some(g.cells[i].clone()),
                None => Value::none(),
            })
        }
        v => Err(type_err(vm, "get", "a List, Map or Grid", v)),
    }
}

fn b_get_or(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    match &a[0] {
        Value::Map(m) => Ok(match m.get(&a[1]) {
            Some(v) => v.clone(),
            None => std::mem::take(&mut a[2]),
        }),
        Value::List(l) => {
            let i = arg_int(vm, "get", &a[1])?;
            Ok(if i < 0 || i as usize >= l.len() {
                std::mem::take(&mut a[2])
            } else {
                l[i as usize].clone()
            })
        }
        Value::Grid(g) => {
            let (r, c) = arg_pos(vm, "get_or", &a[1])?;
            Ok(match g.at(r, c) {
                Some(i) => g.cells[i].clone(),
                None => std::mem::take(&mut a[2]),
            })
        }
        v => Err(type_err(vm, "get", "a List, Map or Grid", v)),
    }
}

fn b_first(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    if let Value::Range(r) = &a[0] {
        return if r.0 < r.1 {
            Ok(Value::Int(r.0))
        } else {
            Err(rt("E-RT-EMPTY", "first of an empty collection".into()))
        };
    }
    let xs = seq(vm, "first", &a[0])?;
    xs.first()
        .cloned()
        .ok_or_else(|| rt("E-RT-EMPTY", "first of an empty collection".into()))
}

fn b_last(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    if let Value::Range(r) = &a[0] {
        return if r.0 < r.1 {
            Ok(Value::Int(r.1 - 1))
        } else {
            Err(rt("E-RT-EMPTY", "last of an empty collection".into()))
        };
    }
    let xs = seq(vm, "last", &a[0])?;
    xs.last()
        .cloned()
        .ok_or_else(|| rt("E-RT-EMPTY", "last of an empty collection".into()))
}

pub(crate) fn clamp_slice(n: i64, mut a: i64, mut b: i64) -> (usize, usize) {
    if a < 0 {
        a += n;
    }
    if b < 0 {
        b += n;
    }
    let a = a.clamp(0, n);
    let mut b = b.clamp(0, n);
    if b < a {
        b = a;
    }
    (a as usize, b as usize)
}

fn b_slice(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    let lo = arg_int(vm, "slice", &a[1])?;
    let hi = arg_int(vm, "slice", &a[2])?;
    if a[0].is_text() {
        let s = a[0].str();
        let n = a[0].text_len();
        if n == s.len() {
            let (i, j) = clamp_slice(n as i64, lo, hi);
            return Ok(text_of(&s[i..j]));
        }
        let cs: Vec<char> = s.chars().collect();
        let (i, j) = clamp_slice(cs.len() as i64, lo, hi);
        return Ok(Value::string(cs[i..j].iter().collect()));
    }
    match &a[0] {
        Value::List(l) => {
            let (i, j) = clamp_slice(l.len() as i64, lo, hi);
            Ok(Value::list(l[i..j].to_vec()))
        }
        v => Err(type_err(vm, "slice", "a List", v)),
    }
}

fn b_take(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    let n = arg_int(vm, "take", &a[1])?;
    let xs = seq(vm, "take", &a[0])?;
    let (_, j) = clamp_slice(xs.len() as i64, 0, n);
    Ok(Value::list(xs[..j].to_vec()))
}

fn b_drop(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    let n = arg_int(vm, "drop", &a[1])?;
    let xs = seq(vm, "drop", &a[0])?;
    let (i, _) = clamp_slice(xs.len() as i64, n, xs.len() as i64);
    Ok(Value::list(xs[i..].to_vec()))
}

fn b_reverse(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    if a[0].is_text() {
        return Ok(Value::string(a[0].str().chars().rev().collect()));
    }
    let xs = seq(vm, "reverse", &a[0])?;
    Ok(Value::list(xs.iter().rev().cloned().collect()))
}

/// Sorts stably by `cmp`, reporting the first comparison error.
fn stable_sort<T>(xs: &mut [T], cmp: impl Fn(&T, &T) -> Result<Ordering, String>) -> R<()> {
    let mut err = None;
    xs.sort_by(|x, y| match cmp(x, y) {
        Ok(o) => o,
        Err(m) => {
            err.get_or_insert(m);
            Ordering::Equal
        }
    });
    match err {
        Some(m) => Err(cmp_err(m)),
        None => Ok(()),
    }
}

fn sort(vm: &mut Vm, f: &str, a: &mut [Value], desc: bool) -> R<Value> {
    let mut out = seq_into(vm, f, std::mem::take(&mut a[0]))?;
    stable_sort(&mut out, |x, y| {
        compare(x, y).map(|o| if desc { o.reverse() } else { o })
    })?;
    Ok(Value::list(out))
}

fn sort_by(vm: &mut Vm, f: &str, a: &mut [Value], desc: bool) -> R<Value> {
    arg_fn(vm, f, &a[1])?;
    let xs = seq_into(vm, f, std::mem::take(&mut a[0]))?;
    let n = xs.len();
    let mut xs = xs.into_iter();
    // Int keys, the common case, sort by a primitive compare; the first other key moves them all to Values.
    let mut ints: Vec<(i64, Value)> = Vec::with_capacity(n);
    let mut keyed = Vec::new();
    for x in xs.by_ref() {
        match vm.call1(&a[1], x.clone())? {
            Value::Int(k) => ints.push((k, x)),
            k => {
                keyed.reserve(n);
                keyed.extend(ints.drain(..).map(|(k, x)| (Value::Int(k), x)));
                keyed.push((k, x));
                break;
            }
        }
    }
    if keyed.is_empty() {
        if desc {
            ints.sort_by_key(|x| std::cmp::Reverse(x.0));
        } else {
            ints.sort_by_key(|x| x.0);
        }
        return Ok(Value::list(ints.into_iter().map(|(_, x)| x).collect()));
    }
    for x in xs {
        let k = vm.call1(&a[1], x.clone())?;
        keyed.push((k, x));
    }
    stable_sort(&mut keyed, |x, y| {
        compare(&x.0, &y.0).map(|o| if desc { o.reverse() } else { o })
    })?;
    Ok(Value::list(keyed.into_iter().map(|(_, x)| x).collect()))
}

fn b_map(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    arg_fn(vm, "map", &a[1])?;
    let f = a[1].clone();
    let xs = seq_into(vm, "map", std::mem::take(&mut a[0]))?;
    let mut out = Vec::with_capacity(xs.len());
    for x in xs {
        out.push(vm.call1(&f, x)?);
    }
    Ok(Value::list(out))
}

fn b_flat_map(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    arg_fn(vm, "flat_map", &a[1])?;
    let f = a[1].clone();
    let xs = seq_into(vm, "flat_map", std::mem::take(&mut a[0]))?;
    let mut out = vec![];
    for x in xs {
        let ys = vm.call1(&f, x)?;
        if out.is_empty() {
            out = seq_into(vm, "flat_map", ys)?;
        } else {
            out.extend(seq_into(vm, "flat_map", ys)?);
        }
    }
    Ok(Value::list(out))
}

fn b_filter(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    arg_fn(vm, "filter", &a[1])?;
    let f = a[1].clone();
    let xs = seq_into(vm, "filter", std::mem::take(&mut a[0]))?;
    let mut out = vec![];
    for x in xs {
        let r = vm.call1(&f, x.clone())?;
        if truthy(vm, "filter", r)? {
            out.push(x);
        }
    }
    Ok(Value::list(out))
}

fn b_fold(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    arg_fn(vm, "fold", &a[2])?;
    let f = a[2].clone();
    let mut acc = std::mem::take(&mut a[1]);
    let xs = seq_into(vm, "fold", std::mem::take(&mut a[0]))?;
    for x in xs {
        acc = vm.call2(&f, acc, x)?;
    }
    Ok(acc)
}

fn b_scan(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    arg_fn(vm, "scan", &a[2])?;
    let f = a[2].clone();
    let mut acc = std::mem::take(&mut a[1]);
    let xs = seq_into(vm, "scan", std::mem::take(&mut a[0]))?;
    let mut out = Vec::with_capacity(xs.len() + 1);
    for x in xs {
        out.push(acc.clone());
        acc = vm.call2(&f, acc, x)?;
    }
    out.push(acc);
    Ok(Value::list(out))
}

fn b_any(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    arg_fn(vm, "any", &a[1])?;
    let f = a[1].clone();
    let xs = seq_into(vm, "any", std::mem::take(&mut a[0]))?;
    for x in xs {
        let r = vm.call1(&f, x)?;
        if truthy(vm, "any", r)? {
            return Ok(Value::Bool(true));
        }
    }
    Ok(Value::Bool(false))
}

fn b_all(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    arg_fn(vm, "all", &a[1])?;
    let f = a[1].clone();
    let xs = seq_into(vm, "all", std::mem::take(&mut a[0]))?;
    for x in xs {
        let r = vm.call1(&f, x)?;
        if !truthy(vm, "all", r)? {
            return Ok(Value::Bool(false));
        }
    }
    Ok(Value::Bool(true))
}

fn b_count(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    if let Value::Grid(g) = &a[0] {
        let g = g.clone();
        return Ok(Value::Int(grid_scan(vm, "count", &g, &a[1])?.len() as i64));
    }
    arg_fn(vm, "count", &a[1])?;
    let f = a[1].clone();
    let xs = seq_into(vm, "count", std::mem::take(&mut a[0]))?;
    let mut n = 0;
    for x in xs {
        let r = vm.call1(&f, x)?;
        if truthy(vm, "count", r)? {
            n += 1;
        }
    }
    Ok(Value::Int(n))
}

fn b_find(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    arg_fn(vm, "find", &a[1])?;
    let f = a[1].clone();
    let xs = seq_into(vm, "find", std::mem::take(&mut a[0]))?;
    for x in xs {
        let r = vm.call1(&f, x.clone())?;
        if truthy(vm, "find", r)? {
            return Ok(Value::some(x));
        }
    }
    Ok(Value::none())
}

fn b_index_of(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    if a[0].is_text() {
        let s = a[0].str();
        let sub = arg_text(vm, "index_of", &a[1])?;
        return Ok(match s.find(sub) {
            Some(i) => Value::some(Value::Int(s[..i].chars().count() as i64)),
            None => Value::none(),
        });
    }
    let xs = seq(vm, "index_of", &a[0])?;
    Ok(match xs.iter().position(|x| equal(x, &a[1])) {
        Some(i) => Value::some(Value::Int(i as i64)),
        None => Value::none(),
    })
}

fn b_sum(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    if let Value::Range(r) = &a[0] {
        let mut acc: i64 = 0;
        for i in r.0..r.1 {
            acc = acc
                .checked_add(i)
                .ok_or_else(|| rt("E-RT-OVERFLOW", format!("integer overflow: {acc} + {i}")))?;
        }
        return Ok(Value::Int(acc));
    }
    let xs = seq(vm, "sum", &a[0])?;
    if let Some(Value::Float(_)) = xs.first() {
        return fsum(vm, &xs);
    }
    let mut acc = Value::Int(0);
    for x in xs.iter() {
        acc = crate::vm::arith(vm.prog, crate::ast::BinOp::Add, &acc, x)?;
    }
    Ok(acc)
}

fn fsum(vm: &Vm, xs: &[Value]) -> R<Value> {
    let mut s = 0.0;
    for x in xs {
        match x {
            Value::Float(f) => s += f,
            v => return Err(type_err(vm, "sum", "all Floats", v)),
        }
    }
    Ok(Value::Float(s))
}

fn b_fsum(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    let xs = seq(vm, "sum", &a[0])?;
    fsum(vm, &xs)
}

fn b_product(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    let xs = seq(vm, "product", &a[0])?;
    let mut acc = Value::Int(1);
    for x in xs.iter() {
        acc = crate::vm::arith(vm.prog, crate::ast::BinOp::Mul, &acc, x)?;
    }
    Ok(acc)
}

/// `sum` or `product` of Fracs, which the compiler calls when the elements are Fracs, so an empty list
/// gives a Frac.
fn frac_fold(vm: &mut Vm, name: &str, xs: &Value, op: crate::ast::BinOp, start: i64) -> R<Value> {
    let mut acc = crate::frac::mk(start, 1);
    for x in seq(vm, name, xs)?.iter() {
        acc = crate::vm::arith(vm.prog, op, &acc, x)?;
    }
    Ok(acc)
}

fn better(x: &Value, best: &Value, sign: i32) -> R<bool> {
    let c = compare(x, best).map_err(cmp_err)?;
    Ok(if sign > 0 {
        c == Ordering::Greater
    } else {
        c == Ordering::Less
    })
}

fn minmax(vm: &mut Vm, name: &str, a: &mut [Value], sign: i32) -> R<Value> {
    if a.len() == 2 {
        return Ok(if better(&a[1], &a[0], sign)? {
            std::mem::take(&mut a[1])
        } else {
            std::mem::take(&mut a[0])
        });
    }
    let xs = seq(vm, name, &a[0])?;
    let Some(mut best) = xs.first() else {
        return Err(rt("E-RT-EMPTY", format!("{name} of an empty collection")));
    };
    for x in &xs[1..] {
        if better(x, best, sign)? {
            best = x;
        }
    }
    Ok(best.clone())
}

fn minmax_by(vm: &mut Vm, name: &str, a: &mut [Value], sign: i32) -> R<Value> {
    let xs = seq_into(vm, &format!("{name}_by"), std::mem::take(&mut a[0]))?;
    if xs.is_empty() {
        return Err(rt("E-RT-EMPTY", format!("{name}_by of an empty collection")));
    }
    arg_fn(vm, &format!("{name}_by"), &a[1])?;
    let f = a[1].clone();
    let mut bi = 0;
    let mut bk = vm.call1(&f, xs[0].clone())?;
    for (i, x) in xs.iter().enumerate().skip(1) {
        let k = vm.call1(&f, x.clone())?;
        if better(&k, &bk, sign)? {
            bi = i;
            bk = k;
        }
    }
    Ok(xs[bi].clone())
}

fn b_zip(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    let xs = seq(vm, "zip", &a[0])?;
    let ys = seq(vm, "zip", &a[1])?;
    Ok(Value::list(
        xs.iter()
            .zip(ys.iter())
            .map(|(x, y)| Value::pair(x.clone(), y.clone()))
            .collect(),
    ))
}

fn b_enumerate(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    let xs = seq(vm, "enumerate", &a[0])?;
    Ok(Value::list(
        xs.iter()
            .enumerate()
            .map(|(i, x)| Value::pair(Value::Int(i as i64), x.clone()))
            .collect(),
    ))
}

fn b_flatten(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    let xs = seq(vm, "flatten", &a[0])?;
    let mut out = vec![];
    for x in xs.iter() {
        out.extend(seq(vm, "flatten", x)?.iter().cloned());
    }
    Ok(Value::list(out))
}

fn b_unique(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    let xs = seq(vm, "unique", &a[0])?;
    let mut s = SetObj::default();
    let mut out = vec![];
    for x in xs.iter() {
        if s.add(x.clone()) {
            out.push(x.clone());
        }
    }
    Ok(Value::list(out))
}

fn b_windows(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    let n = arg_int(vm, "windows", &a[1])?;
    if n <= 0 {
        return Err(rt("E-RT-ARG", "windows size must be positive".into()));
    }
    let xs = seq(vm, "windows", &a[0])?;
    let n = n as usize;
    let mut out = vec![];
    let mut i = 0;
    while i + n <= xs.len() {
        out.push(Value::list(xs[i..i + n].to_vec()));
        i += 1;
    }
    Ok(Value::list(out))
}

fn b_pairs(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    let xs = seq(vm, "pairs", &a[0])?;
    let n = xs.len();
    if n > 1 && n / 2 * (n - 1) > 100_000_000 {
        return Err(rt(
            "E-RT-RANGE",
            format!("pairs: {n} elements make too many pairs to materialize"),
        ));
    }
    let mut out = Vec::with_capacity(if n > 1 { n * (n - 1) / 2 } else { 0 });
    for i in 0..n {
        for j in i + 1..n {
            out.push(Value::pair(xs[i].clone(), xs[j].clone()));
        }
    }
    Ok(Value::list(out))
}

fn b_chunks(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    let n = arg_int(vm, "chunks", &a[1])?;
    if n <= 0 {
        return Err(rt("E-RT-ARG", "chunks size must be positive".into()));
    }
    let xs = seq(vm, "chunks", &a[0])?;
    Ok(Value::list(
        xs.chunks(n as usize).map(|c| Value::list(c.to_vec())).collect(),
    ))
}

fn b_transpose(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    let rows = seq(vm, "transpose", &a[0])?;
    if rows.is_empty() {
        return Ok(Value::list(vec![]));
    }
    let w = seq(vm, "transpose", &rows[0])?.len();
    let mut cols: Vec<Vec<Value>> = (0..w).map(|_| Vec::with_capacity(rows.len())).collect();
    for row in rows.iter() {
        let items = seq(vm, "transpose", row)?;
        if items.len() != w {
            return Err(rt("E-RT-ARG", "transpose needs rows of equal length".into()));
        }
        for (c, x) in items.iter().enumerate() {
            cols[c].push(x.clone());
        }
    }
    Ok(Value::list(cols.into_iter().map(Value::list).collect()))
}

fn b_bfs(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    let mut m = MapObj::default();
    m.set(a[0].clone(), Value::Int(0));
    bfs_from(vm, m, a)
}

fn b_bfs_many(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    let mut m = MapObj::default();
    for s in seq(vm, "bfs", &a[0])?.iter() {
        m.set(s.clone(), Value::Int(0));
    }
    bfs_from(vm, m, a)
}

/// Breadth-first search from the states already in m (at distance 0). The map's keys after `lo` are the
/// frontier, so no separate queue is kept.
fn bfs_from(vm: &mut Vm, mut m: MapObj, a: &mut [Value]) -> R<Value> {
    arg_fn(vm, "bfs", &a[1])?;
    let f = a[1].clone();
    let mut limit = -1;
    if a.len() == 3 {
        limit = arg_int(vm, "bfs", &a[2])?;
        if limit < 0 {
            return Err(rt("E-RT-ARG", format!("bfs: the step limit is negative ({limit})")));
        }
    }
    let mut d = 1;
    let mut lo = 0;
    // The search only inserts, so the map has no holes and positions are insertion order.
    while lo < m.slots() && (limit < 0 || d <= limit) {
        let hi = m.slots();
        for i in lo..hi {
            let k = m.key_at(i).clone();
            let next = vm.call1(&f, k)?;
            for y in seq(vm, "bfs", &next)?.iter() {
                m.entry(y, || Value::Int(d));
            }
        }
        lo = hi;
        d += 1;
    }
    Ok(Value::Map(Rc::new(m)))
}

fn b_shortest(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    let starts = [a[0].clone()];
    shortest_from(vm, &starts, a)
}

/// `shortest(starts, ...)`, when the first argument is a List or Set of states (as for bfs).
fn b_shortest_many(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    let starts = seq(vm, "shortest", &a[0])?.into_owned();
    shortest_from(vm, &starts, a)
}

/// The fewest steps from starts to a done state. Without a bound (a[3]) the search is breadth-first and
/// tests each state as it is first reached. With one it is A* over unit steps (see best_first).
fn shortest_from(vm: &mut Vm, starts: &[Value], a: &[Value]) -> R<Value> {
    if a.len() == 4 {
        return best_first(vm, "shortest", starts, a, false);
    }
    arg_fn(vm, "shortest", &a[1])?;
    let next = a[1].clone();
    let goal = &a[2];
    let mut m = MapObj::default();
    for s in starts {
        let n = m.slots();
        if m.entry(s, || Value::Unit) == n && is_done(vm, "shortest", goal, s)? {
            return Ok(Value::some(Value::Int(0)));
        }
    }
    let (mut d, mut lo) = (1, 0);
    while lo < m.slots() {
        let hi = m.slots();
        for i in lo..hi {
            let ys = vm.call1(&next, m.key_at(i).clone())?;
            for y in seq(vm, "shortest", &ys)?.iter() {
                let n = m.slots();
                if m.entry(y, || Value::Unit) == n && is_done(vm, "shortest", goal, y)? {
                    return Ok(Value::some(Value::Int(d)));
                }
            }
        }
        lo = hi;
        d += 1;
    }
    Ok(Value::none())
}

/// The third argument of `shortest` or `dijkstra` as a test of state s: the function itself, or equality
/// with the goal state it is.
fn is_done(vm: &mut Vm, name: &str, goal: &Value, s: &Value) -> R<bool> {
    if !matches!(goal, Value::Func(_) | Value::Builtin(_)) {
        return Ok(crate::value::equal(s, goal));
    }
    match vm.call1(goal, s.clone())? {
        Value::Bool(b) => Ok(b),
        v => Err(type_err(vm, name, "a Bool", &v)),
    }
}

fn b_dijkstra(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    let starts = [a[0].clone()];
    best_first(vm, "dijkstra", &starts, a, true)
}

/// `dijkstra(starts, ...)`, when the first argument is a List or Set of states (as for bfs).
fn b_dijkstra_many(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    let starts = seq(vm, "dijkstra", &a[0])?.into_owned();
    best_first(vm, "dijkstra", &starts, a, true)
}

/// `dijkstra` (weighted: next gives (state, cost) Pairs) and the A* form of `shortest` (unit steps). It
/// takes states from the queue by g + h, then the larger g, then the first pushed, and pushes a state
/// again when a cheaper path reaches it. With a done test (a[2]) it returns the cost of the first done
/// state taken, as an Option; without one, every reachable state's cost, in the order they are taken
/// (each once: costs are never negative and there is no h).
fn best_first(vm: &mut Vm, name: &'static str, starts: &[Value], a: &[Value], weighted: bool) -> R<Value> {
    arg_fn(vm, name, &a[1])?;
    let next = a[1].clone();
    let goal = a.get(2);
    let h = match a.get(3) {
        Some(h) => {
            arg_fn(vm, name, h)?;
            Some(h.clone())
        }
        None => None,
    };
    let mut s = Astar {
        name,
        keys: Vec::new(),
        idx: KeyIndex::default(),
        dense: Vec::new(),
        h,
        g: Vec::new(),
        hv: Vec::new(),
        q: std::collections::BinaryHeap::new(),
        pushed: 0,
    };
    for x in starts {
        s.add(vm, x, 0)?;
    }
    let mut order = Vec::new();
    while let Some((_, g, _, i)) = s.q.pop() {
        if g > s.g[i] {
            continue;
        }
        let x = s.keys[i].clone();
        match goal {
            None => order.push(i),
            Some(goal) => {
                if is_done(vm, name, goal, &x)? {
                    if s.hv[i] != 0 {
                        return Err(rt(
                            "E-RT-ARG",
                            format!("{name}: h is {} at a done state, where 0 steps are left", s.hv[i]),
                        ));
                    }
                    return Ok(Value::some(Value::Int(g)));
                }
            }
        }
        let ys = vm.call1(&next, x)?;
        for y in seq(vm, name, &ys)?.iter() {
            if !weighted {
                s.add(vm, y, g + 1)?;
                continue;
            }
            if y.tag() != Some(PAIR_ID) {
                return Err(type_err(vm, name, "a Pair", y));
            }
            let c = arg_int(vm, name, &y.field(1))?;
            if c < 0 {
                return Err(rt("E-RT-ARG", format!("{name}: a step cost is negative ({c})")));
            }
            let gc = g.checked_add(c).ok_or_else(|| crate::vm::overflow("+", g, c))?;
            s.add(vm, &y.field(0), gc)?;
        }
    }
    if goal.is_some() {
        return Ok(Value::none());
    }
    let keys = order.iter().map(|&i| std::mem::take(&mut s.keys[i])).collect();
    let vals = order.iter().map(|&i| Value::Int(s.g[i])).collect();
    Ok(Value::Map(Rc::new(MapObj::from_distinct(keys, vals))))
}

/// Int states below this are found by their value in a table rather than by hashing.
const DENSE: i64 = 1 << 20;

/// The queue of best_first: a state's position in keys indexes its best cost g and its bound hv (0
/// without h); the queue holds (f = g + h, g, push number, position), largest first, so the reversed
/// fields order it by smallest f, then largest g, then first pushed. An Int state n in 0..DENSE has
/// its position + 1 at dense[n]; other states are in idx.
struct Astar {
    name: &'static str,
    keys: Vec<Value>,
    idx: KeyIndex,
    dense: Vec<u32>,
    h: Option<Value>,
    g: Vec<i64>,
    hv: Vec<i64>,
    q: std::collections::BinaryHeap<(std::cmp::Reverse<i64>, i64, std::cmp::Reverse<u64>, usize)>,
    pushed: u64,
}

impl Astar {
    /// The position of x, and whether it is new (then appended to keys).
    #[inline]
    fn find_or_put(&mut self, x: &Value) -> (usize, bool) {
        let at = self.keys.len();
        match *x {
            Value::Int(n) if (0..DENSE).contains(&n) => {
                let n = n as usize;
                if n >= self.dense.len() {
                    self.dense.resize((n + 1).next_power_of_two().max(64), 0);
                }
                if self.dense[n] != 0 {
                    return (self.dense[n] as usize - 1, false);
                }
                self.dense[n] = at as u32 + 1;
            }
            _ => {
                if let Some(i) = self.idx.find_or_put(&self.keys, &[], x, at) {
                    return (i, false);
                }
            }
        }
        self.keys.push(x.clone());
        (at, true)
    }

    fn add(&mut self, vm: &mut Vm, x: &Value, g: i64) -> R<()> {
        let (i, new) = self.find_or_put(x);
        if new {
            let mut hx = 0;
            if let Some(h) = &self.h {
                let v = vm.call1(h, x.clone())?;
                hx = arg_int(vm, self.name, &v)?;
                if hx < 0 {
                    return Err(rt("E-RT-ARG", format!("{}: h is negative ({hx})", self.name)));
                }
            }
            self.g.push(g);
            self.hv.push(hx);
        } else if g < self.g[i] {
            self.g[i] = g;
        } else {
            return Ok(());
        }
        self.pushed += 1;
        let q = (std::cmp::Reverse(g + self.hv[i]), g, std::cmp::Reverse(self.pushed), i);
        self.q.push(q);
        Ok(())
    }
}

fn b_counts(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    let xs = seq(vm, "counts", &a[0])?;
    let mut m = MapObj::default();
    for x in xs.iter() {
        let i = m.entry(x, || Value::Int(0));
        if let Value::Int(n) = m.val_at_mut(i) {
            *n += 1;
        }
    }
    Ok(Value::Map(Rc::new(m)))
}

fn b_range(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    let lo = arg_int(vm, "range", &a[0])?;
    let hi = arg_int(vm, "range", &a[1])?;
    let step = if a.len() == 3 { arg_int(vm, "range", &a[2])? } else { 1 };
    if step == 0 {
        return Err(rt("E-RT-ARG", "range step is 0".into()));
    }
    let mut out = vec![];
    let mut i = lo;
    while (step > 0 && i < hi) || (step < 0 && i > hi) {
        out.push(Value::Int(i));
        match i.checked_add(step) {
            Some(n) => i = n,
            None => break,
        }
    }
    Ok(Value::list(out))
}

// ---- mutating ----

fn m_push(p: &Program, t: &mut Value, a: &mut [Value]) -> R<Value> {
    match t {
        Value::List(l) => {
            if a.len() != 1 {
                return Err(rt("E-RT-ARITY", "push on a List takes one value".into()));
            }
            Rc::make_mut(l).push(std::mem::take(&mut a[0]));
        }
        Value::Heap(h) => {
            if a.len() != 2 {
                return Err(rt("E-RT-ARITY", "push on a Heap takes a priority and a value".into()));
            }
            let (pr, v) = (std::mem::take(&mut a[0]), std::mem::take(&mut a[1]));
            Rc::make_mut(h).push(pr, v).map_err(cmp_err)?;
        }
        v => {
            return Err(rt(
                "E-RT-TYPE",
                format!("push expects a List or Heap, got {}", show(p, v)),
            ));
        }
    }
    Ok(Value::Unit)
}

fn m_pop(p: &Program, t: &mut Value, _: &mut [Value]) -> R<Value> {
    match t {
        Value::List(l) => Rc::make_mut(l)
            .pop()
            .ok_or_else(|| rt("E-RT-EMPTY", "pop from an empty list".into())),
        Value::Heap(h) => {
            if h.is_empty() {
                return Err(rt("E-RT-EMPTY", "pop from an empty heap".into()));
            }
            let (pr, v) = Rc::make_mut(h).pop().map_err(cmp_err)?;
            Ok(Value::pair(pr, v))
        }
        v => Err(rt(
            "E-RT-TYPE",
            format!("pop expects a List or Heap, got {}", show(p, v)),
        )),
    }
}

/// `h.push(pr, v)` with its two values (native code's call): push's errors.
#[cfg_attr(not(feature = "native"), allow(dead_code))]
pub fn heap_push(p: &Program, t: &mut Value, pr: Value, v: Value) -> R<()> {
    if let Value::Heap(h) = t {
        return Rc::make_mut(h).push(pr, v).map_err(cmp_err);
    }
    m_push(p, t, &mut [pr, v]).map(|_| ())
}

/// `let Pair(p, v) = h.pop()` (`Op::HeapPop`): the parts of pop's Pair, with pop's errors.
pub fn heap_pop(p: &Program, t: &mut Value) -> R<(Value, Value)> {
    if let Value::Heap(h) = t
        && !h.is_empty()
    {
        return Rc::make_mut(h).pop().map_err(cmp_err);
    }
    // The checker lets only a Heap here, so this is the empty heap's error.
    Err(m_pop(p, t, &mut []).err().expect("pop of an empty Heap fails"))
}

fn m_extend(p: &Program, t: &mut Value, a: &mut [Value]) -> R<Value> {
    let items: Vec<Value> = match &a[0] {
        Value::List(l) => l.to_vec(),
        Value::Set(s) => s.live().into_owned(),
        Value::Map(m) => m.live_keys().into_owned(),
        Value::Range(r) => (r.0..r.1).map(Value::Int).collect(),
        v => {
            return Err(rt(
                "E-RT-TYPE",
                format!("extend expects a List, Set, Map or Range, got {}", show(p, v)),
            ));
        }
    };
    match t {
        Value::List(l) => Rc::make_mut(l).extend(items),
        v => return Err(rt("E-RT-TYPE", format!("extend expects a List, got {}", show(p, v)))),
    }
    Ok(Value::Unit)
}

fn m_swap(p: &Program, t: &mut Value, a: &mut [Value]) -> R<Value> {
    match t {
        Value::List(l) => {
            let i = list_index(p, l.len(), &a[0])?;
            let j = list_index(p, l.len(), &a[1])?;
            Rc::make_mut(l).swap(i, j);
            Ok(Value::Unit)
        }
        v => Err(rt("E-RT-TYPE", format!("swap expects a List, got {}", show(p, v)))),
    }
}

fn m_sort_in_place(p: &Program, t: &mut Value, _: &mut [Value]) -> R<Value> {
    match t {
        Value::List(l) => {
            stable_sort(Rc::make_mut(l).as_mut_slice(), compare)?;
            Ok(Value::Unit)
        }
        v => Err(rt(
            "E-RT-TYPE",
            format!("sort_in_place expects a List, got {}", show(p, v)),
        )),
    }
}

fn m_set_index(p: &Program, t: &mut Value, a: &mut [Value]) -> R<Value> {
    let (i, v) = (std::mem::take(&mut a[0]), std::mem::take(&mut a[1]));
    crate::vm::set_index(p, t, i, v)
}

fn m_add(p: &Program, t: &mut Value, a: &mut [Value]) -> R<Value> {
    match t {
        Value::Set(s) => {
            if s.has(&a[0]) {
                return Ok(Value::Bool(false));
            }
            Ok(Value::Bool(Rc::make_mut(s).add(std::mem::take(&mut a[0]))))
        }
        v => Err(rt(
            "E-RT-TYPE",
            format!(
                "add expects a Set (use push for lists, m[k] = v for maps), got {}",
                show(p, v)
            ),
        )),
    }
}

fn m_remove(p: &Program, t: &mut Value, a: &mut [Value]) -> R<Value> {
    match t {
        Value::Set(s) => {
            if !s.has(&a[0]) {
                return Ok(Value::Bool(false));
            }
            Ok(Value::Bool(Rc::make_mut(s).remove(&a[0])))
        }
        Value::Map(m) => {
            if !m.contains(&a[0]) {
                return Ok(Value::Bool(false));
            }
            Ok(Value::Bool(Rc::make_mut(m).remove(&a[0])))
        }
        v => Err(rt(
            "E-RT-TYPE",
            format!("remove expects a Set or Map, got {}", show(p, v)),
        )),
    }
}

fn m_clear(p: &Program, t: &mut Value, _: &mut [Value]) -> R<Value> {
    match t {
        Value::List(l) => *l = Rc::new(vec![]),
        Value::Map(m) => *m = Rc::new(MapObj::default()),
        Value::Set(s) => *s = Rc::new(SetObj::default()),
        Value::Heap(h) => *h = Rc::new(HeapObj::default()),
        v => {
            return Err(rt(
                "E-RT-TYPE",
                format!("clear expects a collection, got {}", show(p, v)),
            ));
        }
    }
    Ok(Value::Unit)
}

/// Decides every element before dropping any, then compacts in one pass.
fn m_retain(vm: &mut Vm, t: &mut Value, a: &mut [Value]) -> R<Value> {
    arg_fn(vm, "retain", &a[0])?;
    let f = std::mem::take(&mut a[0]);
    match t {
        Value::List(l) => {
            let mut keep = Vec::with_capacity(l.len());
            for x in l.iter() {
                let r = vm.call1(&f, x.clone())?;
                keep.push(truthy(vm, "retain", r)?);
            }
            if keep.contains(&false) {
                let mut i = 0;
                Rc::make_mut(l).retain(|_| {
                    i += 1;
                    keep[i - 1]
                });
            }
        }
        Value::Map(m) => {
            let mut keep = vec![false; m.slots()];
            for (i, k) in keep.iter_mut().enumerate() {
                if m.is_live(i) {
                    let r = vm.call2(&f, m.key_at(i).clone(), m.val_at(i).clone())?;
                    *k = truthy(vm, "retain", r)?;
                }
            }
            if keep.contains(&false) {
                Rc::make_mut(m).keep_where(&keep);
            }
        }
        Value::Set(s) => {
            let mut keep = vec![false; s.slots()];
            for (i, k) in keep.iter_mut().enumerate() {
                if s.is_live(i) {
                    let r = vm.call1(&f, s.item_at(i).clone())?;
                    *k = truthy(vm, "retain", r)?;
                }
            }
            if keep.contains(&false) {
                Rc::make_mut(s).keep_where(&keep);
            }
        }
        v => return Err(type_err(vm, "retain", "a List, Set or Map", v)),
    }
    Ok(Value::Unit)
}

// ---- maps and sets ----

fn b_empty_map(_: &mut Vm, a: &mut [Value]) -> R<Value> {
    let mut m = MapObj::default();
    if a.len() == 1 {
        m.dflt = Some(std::mem::take(&mut a[0]));
    }
    Ok(Value::Map(Rc::new(m)))
}

fn b_set_of(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    if a[0].is_text() {
        let mut buf = [0u8; 4];
        let s = SetObj::from_items(a[0].str().chars().map(|c| text_of(c.encode_utf8(&mut buf))));
        return Ok(Value::Set(Rc::new(s)));
    }
    let xs = seq(vm, "set_of", &a[0])?;
    Ok(Value::Set(Rc::new(SetObj::from_items(xs.iter().cloned()))))
}

fn b_map_of(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    let xs = seq(vm, "map_of", &a[0])?;
    let mut m = MapObj::default();
    for x in xs.iter() {
        if x.tag() != Some(PAIR_ID) {
            return Err(type_err(vm, "map_of", "a List of Pair", x));
        }
        m.set(x.field(0), x.field(1));
    }
    Ok(Value::Map(Rc::new(m)))
}

fn map_part(vm: &Vm, f: &str, v: &Value, g: impl Fn(&MapObj) -> Value) -> R<Value> {
    match v {
        Value::Map(m) => Ok(g(m)),
        v => Err(type_err(vm, f, "a Map", v)),
    }
}

fn set_op(vm: &mut Vm, name: &str, a: &mut [Value], keep: fn(bool, bool) -> bool) -> R<Value> {
    let (Value::Set(x), Value::Set(y)) = (&a[0], &a[1]) else {
        return Err(rt(
            "E-RT-TYPE",
            format!(
                "{name} expects two Sets, got {} and {}",
                a[0].kind().name(),
                a[1].kind().name()
            ),
        ));
    };
    let _ = vm;
    let mut out = SetObj::default();
    for v in x.iter() {
        if keep(true, y.has(v)) {
            out.add(v.clone());
        }
    }
    for v in y.iter() {
        if keep(x.has(v), true) {
            out.add(v.clone());
        }
    }
    Ok(Value::Set(Rc::new(out)))
}

// ---- math ----

fn b_abs(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    if let Value::Float(f) = a[0] {
        return Ok(Value::Float(f.abs()));
    }
    if let Value::Frac(f) = &a[0] {
        return if f.0 < 0 {
            crate::frac::neg(f.0, f.1)
        } else {
            Ok(a[0].clone())
        };
    }
    let n = arg_int(vm, "abs", &a[0])?;
    n.checked_abs()
        .map(Value::Int)
        .ok_or_else(|| rt("E-RT-OVERFLOW", "abs overflows".into()))
}

fn b_pow(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    if let (Value::Float(b), Value::Float(e)) = (&a[0], &a[1]) {
        return Ok(Value::Float(b.powf(*e)));
    }
    let b = arg_int(vm, "pow", &a[0])?;
    let mut e = arg_int(vm, "pow", &a[1])?;
    if e < 0 {
        return Err(rt("E-RT-ARG", "pow with a negative exponent; use Floats".into()));
    }
    let mut r: i64 = 1;
    while e > 0 {
        r = mul_int(r, b)?;
        e -= 1;
    }
    Ok(Value::Int(r))
}

fn gcd(x: i64, y: i64) -> i64 {
    let (mut x, mut y) = (x.wrapping_abs(), y.wrapping_abs());
    while y != 0 {
        (x, y) = (y, x % y);
    }
    x
}

fn base_arg(vm: &Vm, f: &str, v: &Value) -> R<u32> {
    let b = arg_int(vm, f, v)?;
    if !(2..=36).contains(&b) {
        return Err(rt("E-RT-ARG", format!("{f}: base must be 2 to 36, got {b}")));
    }
    Ok(b as u32)
}

fn b_to_base(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    let n = arg_int(vm, "to_base", &a[0])?;
    let b = base_arg(vm, "to_base", &a[1])? as u64;
    if n == 0 {
        return Ok(Value::ascii(b'0'));
    }
    let neg = n < 0;
    let mut u = n.unsigned_abs();
    let mut digits = vec![];
    while u > 0 {
        let d = (u % b) as u8;
        digits.push(if d < 10 { b'0' + d } else { b'a' + d - 10 });
        u /= b;
    }
    if neg {
        digits.push(b'-');
    }
    digits.reverse();
    Ok(Value::string(String::from_utf8(digits).unwrap()))
}

fn b_from_base(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    let s = arg_text(vm, "from_base", &a[0])?.trim();
    let b = base_arg(vm, "from_base", &a[1])?;
    match parse_i64(s, b) {
        Some(n) => Ok(Value::Int(n)),
        None => {
            let mut q = String::new();
            go_quote(s, &mut q);
            Err(rt(
                "E-RT-PARSE",
                format!("from_base: {q} is not an integer in base {b}"),
            ))
        }
    }
}

fn b_lcm(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    let x = arg_int(vm, "lcm", &a[0])?;
    let y = arg_int(vm, "lcm", &a[1])?;
    if x == 0 || y == 0 {
        return Ok(Value::Int(0));
    }
    let r = mul_int(x / gcd(x, y), y)?;
    Ok(Value::Int(r.wrapping_abs()))
}

fn b_sqrt(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    match a[0] {
        Value::Int(n) => Ok(Value::Float((n as f64).sqrt())),
        Value::Float(f) => Ok(Value::Float(f.sqrt())),
        ref v => Err(type_err(vm, "sqrt", "a Float", v)),
    }
}

fn b_div_ceil(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    let x = arg_int(vm, "div_ceil", &a[0])?;
    let y = arg_int(vm, "div_ceil", &a[1])?;
    if y == 0 {
        return Err(rt("E-RT-DIV-ZERO", format!("division by zero: div_ceil({x}, 0)")));
    }
    if x == i64::MIN && y == -1 {
        return Err(crate::vm::overflow("/", x, y));
    }
    let mut q = x / y;
    if x % y != 0 && ((x < 0) == (y < 0)) {
        q += 1;
    }
    Ok(Value::Int(q))
}

fn b_isqrt(vm: &mut Vm, a: &mut [Value]) -> R<Value> {
    let n = arg_int(vm, "isqrt", &a[0])?;
    if n < 0 {
        return Err(rt("E-RT-ARG", "isqrt of a negative number".into()));
    }
    let mut r = (n as f64).sqrt() as i64;
    while r.checked_mul(r).is_none_or(|x| x > n) {
        r -= 1;
    }
    while (r + 1).checked_mul(r + 1).is_some_and(|x| x <= n) {
        r += 1;
    }
    Ok(Value::Int(r))
}

fn to_int_f(vm: &mut Vm, name: &str, v: &Value, f: fn(f64) -> f64, q: fn(i64, i64) -> i64) -> R<Value> {
    match v {
        Value::Int(n) => Ok(Value::Int(*n)),
        Value::Frac(x) => Ok(Value::Int(q(x.0, x.1))),
        Value::Float(x) => {
            let r = f(*x);
            if r.is_nan() || r >= 9.223_372_036_854_776e18 || r < -9.223_372_036_854_776e18 {
                return Err(rt(
                    "E-RT-OVERFLOW",
                    format!("{name}({}) does not fit in Int", format_float(*x)),
                ));
            }
            Ok(Value::Int(r as i64))
        }
        v => Err(type_err(vm, name, "a Float", v)),
    }
}

#[allow(dead_code)]
fn unused(_: i64, n: usize) -> Box<crate::vm::RtErr> {
    index_error(0, n)
}
