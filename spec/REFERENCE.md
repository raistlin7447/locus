# Locus language reference (v0, AoC dialect)

Locus is a small, expression-oriented language with keyword blocks, records, tagged unions,
pattern matching, contracts and declared effects. Source files end in `.loc`. Whitespace is not
significant; comments start with `//`.

## Program shape

```
namespace day01

type Point = record
  x: Int
  y: Int
end Point

type Move = union
  Step(dx: Int, dy: Int)
  Turn(Int)
  Stop
end Move

const example = """
  L68
  R30
  """

def part1(input: Text) -> Int
  effects []                      // optional; pure when omitted
  requires length(input) > 0      // zero or more, checked on entry
  ensures result >= 0             // zero or more; `result` is the return value
  why "Counts the dial's zero hits."
  test part1_example
body
  lines(input).length()
end part1

test part1_example
  part1(example) == 3
end part1_example
```

- Header clauses must appear in this order: `effects`, `requires`, `ensures`, `why`, `test`, then `body`.
- Every block closes with a labeled terminator: `end <def name>`, `end <TypeName>`, `end if`,
  `end match`, `end for`, `end while`, `end do`, `end <test name>`.
- Parameters and return types are required on `def`. Generic defs: `def first_or[T](xs: List[T], d: T) -> T`.
- Names: values, functions, fields, tests are `snake_case`; types and constructors are `PascalCase`.
- `private def` marks a definition as internal (reserved for multi-file use).
- A `test` block passes when its final expression is `true`. If it ends in `a == b`, a failure
  prints both sides.

## Types

`Int` (64-bit, overflow is a runtime error), `Float`, `Bool`, `Text` (UTF-8), `Unit`,
`List[T]`, `Map[K, V]`, `Set[T]`, `Heap[P, V]`, `Option[T]` (`Some(x)` / `None`),
`Result[T, E]` (`Ok(x)` / `Err(e)`), `Pair[A, B]` (record with `first`, `second`), `Range`,
`Fn(A, B) -> C`. There is no null and there are no tuples. There are no implicit conversions:
`1 + 1.0` is an error.

v0 checks types at runtime: argument and result kinds are verified on every call (List vs Int, or
which declared type a record/union value belongs to), and record or constructor fields declared `Int`,
`Float`, `Bool` or `Text` are checked when the value is built. Element types inside generics are not
checked yet. `--release` keeps only the checks on those four scalar types, which the compiler relies on.

## Expressions

| Form | Example |
| --- | --- |
| Literals | `42`, `1_000_000`, `-3`, `2.5`, `true`, `"a\tb\n"`, `"""` multi-line `"""` |
| List | `[1, 2, 3]` |
| Record | `Point { x: 1, y: 2 }`, positional `Point(1, 2)`, update `p with { x: 5 }` |
| Union | `Step(1, 0)`, `Stop`, `Some(3)`, `None` |
| Field / index | `p.x`, `xs[0]`, `grid[r][c]`, `m[key]` (missing key aborts; use `get`/`get_or`) |
| Call | `f(a, b)`; method form `a.f(b)` means exactly `f(a, b)` |
| Lambda | `fn(x) => x * 2`, `fn(acc, x) => acc + x`; captures are by value |
| Placeholder | `xs.map(_.first)` is `xs.map(fn(x) => x.first)`; see below |
| Ranges | `0..n` (excludes n), `1..=n` (includes n); bounds must be Int, in `for` too |
| Arithmetic | `+ - * / %`; Int `/` and `%` floor like Python: `-7 / 2 == -4`, `-7 % 3 == 2` |
| Concat | `"a" ++ "b"`, `[1] ++ [2]`; `+` does not join text |
| Compare | `== != < <= > >=` (structural; lists and records compare lexicographically). No chaining |
| Logic | `and`, `or`, `not` (Bool only, short-circuit) |
| Error propagation | `parse(x)?` unwraps `Some`/`Ok` or returns the `None`/`Err` from the current def |
| Block | `do let a = 1  a + 2 end do` has the value of its last expression |

Precedence, loosest first: `or`, `and`, `not`, comparisons, `..`, `+ - ++`, `* / %`, unary `-`,
then postfix (call, `.field`, `.method()`, `[index]`, `?`, `with`).
A call's `(` or index's `[` must be on the same line as what precedes it, and so must a binary `-`:
a `-` that starts a line begins a new expression, so a match arm can start with `-1 ->`.

A call argument that contains `_` becomes a one-parameter lambda: `xs.filter(_ > 0)`,
`ps.sort_by(_.second)`, `rows.map(_.count(_ > 4))` (each `_` belongs to the innermost argument around it).
A bare `_` argument, or `_` as a method receiver, belongs to the enclosing argument instead:
`xs.filter(seen.contains(_))`. One `_` per argument; `_` outside a call argument or for an explicit
`fn`'s parameter is an error. Use `fn(acc, x) => ...` for more than one parameter.

### Conditionals and matching

```
if x < 0 then "neg" elif x == 0 then "zero" else "pos" end if

match shape
  Circle(r) -> 3 * r * r
  Rect(w, h) if w == h -> w * w     // guard
  Rect(w, h) -> w * h
  _ -> 0
end match
```

`if` without `else` has value `unit`. Patterns: `_`, a name (binds), a literal (`0`, `-1`,
`"L"`, `true`), or a constructor with sub-patterns (`Some(Pair(a, _))`; records match
positionally). A match over a union must cover every constructor or end with `_`/a name; a match on
literals needs a final `_` arm. An arm body is one expression; use `do ... end do` for more.

## Bindings, mutation, loops

```
let total = 0                 // immutable
let Pair(a, b) = split_pair   // destructuring (aborts if the pattern fails)
var count = 0                 // mutable local
count = count + 1
count += 1                    // also -= *= /= %= ++=; `x op= v` is `x = x op v`
var grid = lines(input).map(chars)
grid[r][c] = "#"              // element assignment on a var
tally[key] += 1               // index expressions are evaluated once
var seen = empty_set()
seen.add(p)                   // mutating builtins need a var receiver
for x in xs do ... end for            // lists, sets, maps (keys), ranges
for i, x in xs do ... end for         // index and element
for k, v in m do ... end for          // map key and value
for Pair(a, b) in xs.pairs() do ... end for   // each name is a pattern, as in `let`
while queue_has_work do ... end while
break / continue                      // innermost loop
return x                              // leave the def (or lambda) now with x; `ensures` still apply
```

Values have **value semantics**: `let copy = grid` takes a snapshot; later changes to `grid`
do not affect `copy`, and passing a collection to a function never lets the callee change yours.
Mutation is in place and O(1) when the var is the only holder. After the value has been shared,
the first mutation copies it once.
Lambdas cannot assign to captured variables.

Mutating builtins (var receiver only): `push`, `pop`, `extend`, `swap`, `sort_in_place`,
`add`, `remove`, `clear`, and `x[i] = v` / `m[k] = v` (or `x[i] op= v`).

## Effects

Functions are pure unless they declare effects: `effects [console]`. Known effects: `console`,
`io.fs.read`, `io.fs.write`, `clock`, `random`, `net`. A caller must declare every effect of the
functions and builtins it calls (`print` needs `console`, `read_file` needs `io.fs.read`).
Constants and tests must be pure. `trace(label, value)` is allowed anywhere: it prints to stderr
and returns `value`. `--release` silences it.

## Contracts and runtime failures

`requires` is checked on entry and `ensures` on exit, with argument values in the report.
Runtime failures abort with a code, message, argument values, and call stack: overflow, division by
zero, index out of range, missing map key, contract failure, pattern failure, recursion deeper than
1,000,000 calls, `unwrap` of `None`/`Err`, and `fail(msg)`. They cannot be caught. Use `Option` and
`Result` for recoverable cases.

## Running

```
locus run day01/day01.loc               # calls part1(input) and part2(input); input = day01/day01_input.txt
locus run day01.loc my_input.txt --part 2
locus test day01/day01.loc              # runs test blocks
locus check file.loc --json             # diagnostics only
```

A program with `def main() -> Unit` runs `main` instead (declare `effects [console]` to print).
