package lang

import (
	"fmt"
	"strings"
)

// Hints for code written with another language's habits. Locus is new to whoever writes it, so the
// first draft often spells things the way Python, JavaScript, Rust or Go would. Each entry gives the
// Locus spelling as a diagnostic's fix, instead of the nearest name by edit distance.

const shortestHint = "use `shortest(start, next, done)`, or `shortest(start, next, done, h)` with h a " +
	"lower bound on the steps left"

// foreignNames maps a function or value name from another language to what Locus calls it.
var foreignNames = map[string]string{
	"len":             "use `length(x)` or `x.length()`",
	"astar":           shortestHint,
	"a_star":          shortestHint,
	"shortest_path":   shortestHint,
	"dijkstra":        "use `shortest(start, next, done)` when every step costs 1, else a Heap (`empty_heap()`)",
	"size":            "use `length(x)` or `x.length()`",
	"append":          "use `push(xs, x)` (on a var) to add one element, or `xs ++ ys` to join lists",
	"push_back":       "use `push(xs, x)` (on a var)",
	"insert":          "use `add(s, x)` for a set, `m[k] = v` for a map, or `push(xs, x)` for a list",
	"has":             "use `contains(c, x)`",
	"has_key":         "use `contains(m, k)`",
	"contains_key":    "use `contains(m, k)`",
	"includes":        "use `contains(c, x)`",
	"items":           "use `entries(m)`, or loop with `for k, v in m do ... end for`",
	"sorted":          "use `sort(xs)` (or `sort_desc`, `sort_by`)",
	"reversed":        "use `reverse(xs)`",
	"reduce":          "use `fold(xs, init, fn(acc, x) => ...)`",
	"foldl":           "use `fold(xs, init, fn(acc, x) => ...)`",
	"accumulate":      "use `scan(xs, init, fn(acc, x) => ...)`: init, then each state",
	"scanl":           "use `scan(xs, init, fn(acc, x) => ...)`: init, then each state",
	"scan_left":       "use `scan(xs, init, fn(acc, x) => ...)`: init, then each state",
	"running_fold":    "use `scan(xs, init, fn(acc, x) => ...)`: init, then each state",
	"cumsum":          "use `scan(xs, 0, fn(acc, x) => acc + x)`: 0, then each prefix sum",
	"ceil_div":        "use `div_ceil(a, b)`: a / b rounded up",
	"ceildiv":         "use `div_ceil(a, b)`: a / b rounded up",
	"div_ceiling":     "use `div_ceil(a, b)`: a / b rounded up",
	"head":            "use `first(xs)`",
	"tail":            "use `drop(xs, 1)`",
	"nth":             "use `xs[i]`, or `get(xs, i)` for an Option",
	"concat":          "join with `++`",
	"strip":           "use `trim(t)`",
	"splitlines":      "use `lines(t)`",
	"split_lines":     "use `lines(t)`",
	"startswith":      "use `starts_with(t, p)`",
	"endswith":        "use `ends_with(t, s)`",
	"isdigit":         "use `is_digit(t)`",
	"to_lowercase":    "use `lower(t)`",
	"to_uppercase":    "use `upper(t)`",
	"int":             intHint,
	"float":           "use `to_float(x)`",
	"string":          "use `str(x)`",
	"to_string":       "use `str(x)`",
	"atoi":            "use `to_int(t)`, or `parse_int(t)` for an Option",
	"println":         "use `print(x)` in a def that declares `effects [console]`",
	"null":            "there is no null: use an Option, `None` or `Some(x)`",
	"nil":             "there is no null: use an Option, `None` or `Some(x)`",
	"undefined":       "there is no null: use an Option, `None` or `Some(x)`",
	"True":            "write `true`",
	"False":           "write `false`",
	"lambda":          "a lambda is `fn(x) => ...`; for one parameter `_` also works: `xs.map(_ * 2)`",
	"self":            "there are no methods: `a.f(b)` means `f(a, b)`, so write the receiver as a parameter",
	"this":            "there are no methods: `a.f(b)` means `f(a, b)`, so write the receiver as a parameter",
	"mut":             "declare a mutable local with `var x = ...`",
	"elsif":           "write `elif`",
	"elseif":          "write `elif`",
	"unwrap_or_else":  "use `unwrap_or(o, default)`",
	"oct":             "use `to_base(n, 8)` (Text; `to_int(to_base(n, 8))` reads the digits as decimal)",
	"bin":             "use `to_base(n, 2)`",
	"hex":             "use `to_base(n, 16)`",
	"radix":           "use `to_base(n, b)` or `from_base(t, b)`",
	"to_string_radix": "use `to_base(n, b)`",
	"from_str_radix":  "use `from_base(t, b)`",
	"parse_int_base":  "use `from_base(t, b)`",
	"in_bounds":       "use `contains(g, p)` for a Grid, or `get_or(g, p, default)` to read with a default",
	"neighbours":      "use `neighbors(g, p)` (sides) or `neighbors8(g, p)` (with diagonals)",
	"adjacent":        "use `neighbors(g, p)` (sides) or `neighbors8(g, p)` (with diagonals)",
	"find_all":        "use `positions(g, x)` for a Grid, or `filter(xs, f)`",
	"width":           "use `cols(g)` for a Grid",
	"Fraction":        "use `frac(n, d)`, an exact fraction",
	"Rational":        "use `frac(n, d)`, an exact fraction",
	"fraction":        "use `frac(n, d)`, an exact fraction",
	"numerator":       "use `num(f)`",
	"denominator":     "use `den(f)`",
	"is_integer":      "use `is_int(f)`",
	"inv":             "there is no matrix inverse: `solve(a, b)` gives x with a x = b, exactly (Fracs)",
	"inverse":         "there is no matrix inverse: `solve(a, b)` gives x with a x = b, exactly (Fracs)",
	"linalg":          "use `solve(a, b)`: x with a x = b, exactly (Fracs)",
	"linsolve":        "use `solve(a, b)`: x with a x = b, exactly (Fracs)",
	"lstsq":           "use `solve(a, b)`: x with a x = b, exactly (Fracs); `None` if no x fits",
	"height":          "use `rows(g)` for a Grid",
	"popcount":        "use `bit_count(n)`, the number of 1 bits",
	"popcnt":          "use `bit_count(n)`, the number of 1 bits",
	"count_ones":      "use `bit_count(n)`, the number of 1 bits",
	"ones_count":      "use `bit_count(n)`, the number of 1 bits",
	"ctz":             "use `trailing_zeros(n)`, the index of the lowest 1 bit",
	"countr_zero":     "use `trailing_zeros(n)`, the index of the lowest 1 bit",
	"xor":             "write `a ^ b`; `&`, `|`, `~`, `<<` and `>>` are the other bit operators",
}

// gridHints are fixes for a builtin called on a Grid that it does not take.
var gridHints = map[string]string{
	"length":   "a Grid has `rows(g)` and `cols(g)`",
	"is_empty": "a Grid has `rows(g)` and `cols(g)`",
	"map":      "loop with `for p, x in g do ... end for`, or build one with `grid(rows, cols, x)`",
	"filter":   "use `positions(g, f)`, which gives the Pos of every cell where f is true",
	"index_of": "use `positions(g, x)`",
	"find":     "use `positions(g, f)`",
}

// mapHints are fixes for a builtin called on a Map with arguments it does not take.
var mapHints = map[string]string{
	"retain": "a Map's `retain` passes the key and the value: `m.retain(fn(k, v) => v != 0)`",
}

// intHint is the fix for Python's `int(x)`: a Float leads with `round`, since truncation turns a whole
// number computed in Float, like 42.99999999999997, into the one below.
const intHint = "use `to_int(t)` for text (`parse_int` for an Option), or `round(x)` for a Float " +
	"(`trunc`/`floor`/`ceil` toward zero, down, up)"

// floatHints are fixes for a builtin called on a Float that it does not take.
var floatHints = map[string]string{
	"to_int": "use `round(x)`, the nearest Int: a whole number computed in Float can land just below it, " +
		"like 42.99999999999997; `trunc`, `floor` and `ceil` go toward zero, down and up, and a Frac keeps " +
		"the result exact",
}

// argHints are fixes for a builtin whose alternatives are too many to list well, called with
// arguments it does not take.
var argHints = map[string]string{
	"solve": "`solve(a, b)` is exact, never Float: rows of Int or Frac coefficients " +
		"(`List[List[Int]]`, `List[Map[K, Frac]]`), `b` a `List` of Int or Frac; `frac(n, d)` for a fraction",
}

// foreignHint returns the fix for a name another language uses, or "".
func foreignHint(name string) string {
	return foreignNames[name]
}

// fieldHint is the fix for `x.name` without a call, when name is a function: `xs.length`.
func fieldHint(name string) string {
	if _, ok := builtinIndex[name]; ok {
		return fmt.Sprintf("`%s` is a function: write `x.%s()`", name, name)
	}
	if h := foreignHint(name); h != "" {
		return h
	}
	return ""
}

// hiddenBuiltinFix is the fix for a call to the program's def `name` that does not fit, when a builtin
// has that name too: the def hides the builtin everywhere, also in method form (`xs.extend(ys)`).
func hiddenBuiltinFix(name string) string {
	if _, ok := builtinIndex[name]; !ok || strings.HasPrefix(name, "__") {
		return ""
	}
	return fmt.Sprintf("this calls your def `%s`, which hides the builtin `%s`: rename your def to reach the builtin",
		name, name)
}

// tokenHint is the fix for a parse error at t, when t is another language's syntax.
func tokenHint(prev, t Token) string {
	if prev.Kind == TIdent && prev.Text == "lambda" {
		return foreignNames["lambda"]
	}
	if t.Kind == TIdent && t.Text == "where" {
		return "there is no `where`: constrain a type parameter in the brackets, `def f[T: Num](...)`"
	}
	if t.Kind != TPunct {
		return ""
	}
	switch t.Text {
	case "<":
		return "type parameters and arguments use brackets: `def f[T](xs: List[T])`; `[T: Num]` for arithmetic on T"
	case "=>":
		return "a lambda is `fn(x) => ...`; for one parameter `_` also works: `xs.map(_ * 2)`"
	case "|":
		return "write `or` for logical or; a lambda is `fn(x) => ...`"
	case "{", "}":
		return "blocks use keywords: `if c then ... end if`, `for x in xs do ... end for`, `def ... body ... end f`"
	case ":":
		return "blocks use keywords, not `:`: `if c then ... end if`, `for x in xs do ... end for`"
	}
	return ""
}

// armBodyFix is the fix for what a match arm cannot hold: a `let`, or a second statement.
const armBodyFix = "wrap statements in `do ... end do`: `pattern -> do ... end do`"

// armStatementStart reports whether t, where the next match arm's pattern should start, can only
// start a statement: the line belongs to the arm above.
func armStatementStart(t Token) bool {
	switch t.Kind {
	case TKeyword:
		switch t.Text {
		case "let", "var", "if", "for", "while", "match", "do", "return", "break", "continue":
			return true
		}
	case TPunct:
		return isAssignOp(t.Text)
	}
	return false
}

// armStatementAfterPattern reports whether t, right after an arm's pattern, shows that the "pattern"
// was the start of a statement: `total += x`, `seen.add(p)`, `m[k] = v`, `print(x)`.
func armStatementAfterPattern(t Token) bool {
	if t.Kind != TPunct {
		return false
	}
	return isAssignOp(t.Text) || t.Text == "." || t.Text == "[" || t.Text == "(" && !t.NL
}

func isAssignOp(s string) bool {
	switch s {
	case "=", "+=", "-=", "*=", "/=", "%=", "++=", "&=", "|=", "^=", "<<=", ">>=":
		return true
	}
	return false
}

// charHint is the fix for a character that Locus does not use at all.
func charHint(src string) string {
	switch {
	case len(src) >= 2 && src[:2] == "&&", src[0] == '&':
		return "write `and`"
	case src[0] == '!':
		return "write `not` (on an Int, `~n` flips its bits)"
	case src[0] == '\'':
		return "text literals use double quotes: \"a\""
	case src[0] == ';':
		return "statements need no separator; put each on its own line"
	case src[0] == '#':
		return "comments start with `//`"
	case src[0] == '`':
		return "text literals use double quotes; `\"\"\"` for multi-line text"
	}
	return ""
}

// indexError is E-RT-INDEX for a list index outside [0, n).
func indexError(i int64, n int) *RuntimeError {
	if i < 0 {
		return rtErr("E-RT-INDEX", "index %d is out of range for a list of length %d (a negative index does not "+
			"count from the end: use last(xs) or xs[length(xs) - 1])", i, n)
	}
	return rtErr("E-RT-INDEX", "index %d is out of range for a list of length %d", i, n)
}
