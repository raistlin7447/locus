//! Hints for code written with another language's habits. Each entry gives the Locus spelling as a
//! diagnostic's fix, instead of the nearest name by edit distance.

use crate::lexer::{TokKind, Token};

const SHORTEST_HINT: &str = concat!(
    "use `shortest(start, next, done)`, or `shortest(start, next, done, h)` with h a ",
    "lower bound on the steps left"
);

const FOREIGN_NAMES: &[(&str, &str)] = &[
    ("len", "use `length(x)` or `x.length()`"),
    ("astar", SHORTEST_HINT),
    ("a_star", SHORTEST_HINT),
    ("shortest_path", SHORTEST_HINT),
    (
        "dijkstra",
        "use `shortest(start, next, done)` when every step costs 1, else a Heap (`empty_heap()`)",
    ),
    ("size", "use `length(x)` or `x.length()`"),
    (
        "append",
        "use `push(xs, x)` (on a var) to add one element, or `xs ++ ys` to join lists",
    ),
    ("push_back", "use `push(xs, x)` (on a var)"),
    (
        "insert",
        "use `add(s, x)` for a set, `m[k] = v` for a map, or `push(xs, x)` for a list",
    ),
    ("has", "use `contains(c, x)`"),
    ("has_key", "use `contains(m, k)`"),
    ("contains_key", "use `contains(m, k)`"),
    ("includes", "use `contains(c, x)`"),
    ("items", "use `entries(m)`, or loop with `for k, v in m do ... end for`"),
    ("sorted", "use `sort(xs)` (or `sort_desc`, `sort_by`)"),
    ("reversed", "use `reverse(xs)`"),
    ("reduce", "use `fold(xs, init, fn(acc, x) => ...)`"),
    ("foldl", "use `fold(xs, init, fn(acc, x) => ...)`"),
    (
        "accumulate",
        "use `scan(xs, init, fn(acc, x) => ...)`: init, then each state",
    ),
    (
        "scanl",
        "use `scan(xs, init, fn(acc, x) => ...)`: init, then each state",
    ),
    (
        "scan_left",
        "use `scan(xs, init, fn(acc, x) => ...)`: init, then each state",
    ),
    (
        "running_fold",
        "use `scan(xs, init, fn(acc, x) => ...)`: init, then each state",
    ),
    (
        "cumsum",
        "use `scan(xs, 0, fn(acc, x) => acc + x)`: 0, then each prefix sum",
    ),
    ("ceil_div", "use `div_ceil(a, b)`: a / b rounded up"),
    ("ceildiv", "use `div_ceil(a, b)`: a / b rounded up"),
    ("div_ceiling", "use `div_ceil(a, b)`: a / b rounded up"),
    ("head", "use `first(xs)`"),
    ("tail", "use `drop(xs, 1)`"),
    ("nth", "use `xs[i]`, or `get(xs, i)` for an Option"),
    ("concat", "join with `++`"),
    ("strip", "use `trim(t)`"),
    ("splitlines", "use `lines(t)`"),
    ("split_lines", "use `lines(t)`"),
    ("startswith", "use `starts_with(t, p)`"),
    ("endswith", "use `ends_with(t, s)`"),
    ("isdigit", "use `is_digit(t)`"),
    ("to_lowercase", "use `lower(t)`"),
    ("to_uppercase", "use `upper(t)`"),
    (
        "int",
        "use `to_int(t)` for text (`parse_int` for an Option), or `round(x)` for a Float \
         (`trunc`/`floor`/`ceil` toward zero, down, up)",
    ),
    ("float", "use `to_float(x)`"),
    ("string", "use `str(x)`"),
    ("to_string", "use `str(x)`"),
    ("atoi", "use `to_int(t)`, or `parse_int(t)` for an Option"),
    ("println", "use `print(x)` in a def that declares `effects [console]`"),
    ("null", "there is no null: use an Option, `None` or `Some(x)`"),
    ("nil", "there is no null: use an Option, `None` or `Some(x)`"),
    ("undefined", "there is no null: use an Option, `None` or `Some(x)`"),
    ("True", "write `true`"),
    ("False", "write `false`"),
    (
        "lambda",
        "a lambda is `fn(x) => ...`; for one parameter `_` also works: `xs.map(_ * 2)`",
    ),
    (
        "self",
        "there are no methods: `a.f(b)` means `f(a, b)`, so write the receiver as a parameter",
    ),
    (
        "this",
        "there are no methods: `a.f(b)` means `f(a, b)`, so write the receiver as a parameter",
    ),
    ("mut", "declare a mutable local with `var x = ...`"),
    ("elsif", "write `elif`"),
    ("elseif", "write `elif`"),
    ("unwrap_or_else", "use `unwrap_or(o, default)`"),
    (
        "oct",
        "use `to_base(n, 8)` (Text; `to_int(to_base(n, 8))` reads the digits as decimal)",
    ),
    ("bin", "use `to_base(n, 2)`"),
    ("hex", "use `to_base(n, 16)`"),
    ("radix", "use `to_base(n, b)` or `from_base(t, b)`"),
    ("to_string_radix", "use `to_base(n, b)`"),
    ("from_str_radix", "use `from_base(t, b)`"),
    ("parse_int_base", "use `from_base(t, b)`"),
    (
        "in_bounds",
        "use `contains(g, p)` for a Grid, or `get_or(g, p, default)` to read with a default",
    ),
    (
        "neighbours",
        "use `neighbors(g, p)` (sides) or `neighbors8(g, p)` (with diagonals)",
    ),
    (
        "adjacent",
        "use `neighbors(g, p)` (sides) or `neighbors8(g, p)` (with diagonals)",
    ),
    ("find_all", "use `positions(g, x)` for a Grid, or `filter(xs, f)`"),
    ("width", "use `cols(g)` for a Grid"),
    ("height", "use `rows(g)` for a Grid"),
    ("popcount", "use `bit_count(n)`, the number of 1 bits"),
    ("popcnt", "use `bit_count(n)`, the number of 1 bits"),
    ("count_ones", "use `bit_count(n)`, the number of 1 bits"),
    ("ones_count", "use `bit_count(n)`, the number of 1 bits"),
    ("ctz", "use `trailing_zeros(n)`, the index of the lowest 1 bit"),
    ("countr_zero", "use `trailing_zeros(n)`, the index of the lowest 1 bit"),
    (
        "xor",
        "write `a ^ b`; `&`, `|`, `~`, `<<` and `>>` are the other bit operators",
    ),
    ("Fraction", "use `frac(n, d)`, an exact fraction"),
    ("Rational", "use `frac(n, d)`, an exact fraction"),
    ("fraction", "use `frac(n, d)`, an exact fraction"),
    ("numerator", "use `num(f)`"),
    ("denominator", "use `den(f)`"),
    ("is_integer", "use `is_int(f)`"),
    (
        "inv",
        "there is no matrix inverse: `solve(a, b)` gives x with a x = b, exactly (Fracs)",
    ),
    (
        "inverse",
        "there is no matrix inverse: `solve(a, b)` gives x with a x = b, exactly (Fracs)",
    ),
    ("linalg", "use `solve(a, b)`: x with a x = b, exactly (Fracs)"),
    ("linsolve", "use `solve(a, b)`: x with a x = b, exactly (Fracs)"),
    (
        "lstsq",
        "use `solve(a, b)`: x with a x = b, exactly (Fracs); `None` if no x fits",
    ),
];

/// Fixes for a builtin whose alternatives are too many to list well, called with arguments it does not
/// take.
pub fn arg_hint(name: &str) -> &'static str {
    match name {
        "solve" => concat!(
            "`solve(a, b)` is exact, never Float: rows of Int or Frac coefficients ",
            "(`List[List[Int]]`, `List[Map[K, Frac]]`), `b` a `List` of Int or Frac; `frac(n, d)` for a fraction"
        ),
        _ => "",
    }
}

/// Fixes for a builtin called on a Grid that it does not take.
pub fn grid_hint(name: &str) -> &'static str {
    match name {
        "length" | "is_empty" => "a Grid has `rows(g)` and `cols(g)`",
        "map" => "loop with `for p, x in g do ... end for`, or build one with `grid(rows, cols, x)`",
        "filter" => "use `positions(g, f)`, which gives the Pos of every cell where f is true",
        "index_of" => "use `positions(g, x)`",
        "find" => "use `positions(g, f)`",
        _ => "",
    }
}

/// Fixes for a builtin called on a Map with arguments it does not take.
pub fn map_hint(name: &str) -> &'static str {
    match name {
        "retain" => "a Map's `retain` passes the key and the value: `m.retain(fn(k, v) => v != 0)`",
        _ => "",
    }
}

/// Fixes for a builtin called on a Float that it does not take.
pub fn float_hint(name: &str) -> &'static str {
    match name {
        "to_int" => {
            "use `round(x)`, the nearest Int: a whole number computed in Float can land just below it, \
             like 42.99999999999997; `trunc`, `floor` and `ceil` go toward zero, down and up, and a Frac keeps \
             the result exact"
        }
        _ => "",
    }
}

/// The fix for a name another language uses, or "".
pub fn foreign_hint(name: &str) -> &'static str {
    FOREIGN_NAMES.iter().find(|(n, _)| *n == name).map_or("", |(_, h)| h)
}

/// The fix for `x.name` without a call, when name is a function: `xs.length`.
pub fn field_hint(name: &str) -> String {
    if crate::builtins::lookup(name).is_some() {
        return format!("`{name}` is a function: write `x.{name}()`");
    }
    foreign_hint(name).to_string()
}

/// The fix for a call to the program's def `name` that does not fit, when a builtin has that name too:
/// the def hides the builtin everywhere, also in method form (`xs.extend(ys)`).
pub fn hidden_builtin_fix(name: &str) -> String {
    if crate::builtins::public(name).is_none() {
        return String::new();
    }
    format!("this calls your def `{name}`, which hides the builtin `{name}`: rename your def to reach the builtin")
}

/// The fix for a parse error at t, when t is another language's syntax.
pub fn token_hint(prev: Option<&Token>, t: &Token) -> &'static str {
    if let Some(p) = prev
        && p.kind == TokKind::Ident
        && p.text == "lambda"
    {
        return foreign_hint("lambda");
    }
    if t.kind == TokKind::Ident && t.text == "where" {
        return "there is no `where`: constrain a type parameter in the brackets, `def f[T: Num](...)`";
    }
    if t.kind != TokKind::Punct {
        return "";
    }
    match t.text.as_str() {
        "<" => "type parameters and arguments use brackets: `def f[T](xs: List[T])`; `[T: Num]` for arithmetic on T",
        "=>" => "a lambda is `fn(x) => ...`; for one parameter `_` also works: `xs.map(_ * 2)`",
        "|" => "write `or` for logical or; a lambda is `fn(x) => ...`",
        "{" | "}" => {
            "blocks use keywords: `if c then ... end if`, `for x in xs do ... end for`, `def ... body ... end f`"
        }
        ":" => "blocks use keywords, not `:`: `if c then ... end if`, `for x in xs do ... end for`",
        _ => "",
    }
}

/// The fix for what a match arm cannot hold: a `let`, or a second statement.
pub const ARM_BODY_FIX: &str = "wrap statements in `do ... end do`: `pattern -> do ... end do`";

/// Whether t, where the next match arm's pattern should start, can only start a statement: the line
/// belongs to the arm above.
pub fn arm_statement_start(t: &Token) -> bool {
    match t.kind {
        TokKind::Keyword => matches!(
            t.text.as_str(),
            "let" | "var" | "if" | "for" | "while" | "match" | "do" | "return" | "break" | "continue"
        ),
        TokKind::Punct => is_assign_op(&t.text),
        _ => false,
    }
}

/// Whether t, right after an arm's pattern, shows that the "pattern" was the start of a statement:
/// `total += x`, `seen.add(p)`, `m[k] = v`, `print(x)`.
pub fn arm_statement_after_pattern(t: &Token) -> bool {
    t.kind == TokKind::Punct && (is_assign_op(&t.text) || t.text == "." || t.text == "[" || t.text == "(" && !t.nl)
}

fn is_assign_op(s: &str) -> bool {
    matches!(
        s,
        "=" | "+=" | "-=" | "*=" | "/=" | "%=" | "++=" | "&=" | "|=" | "^=" | "<<=" | ">>="
    )
}
