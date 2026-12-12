# Locus standard library (v0)

All functions can be called as `f(x, ...)` or `x.f(...)`. "Seq" means any List, Set, Map (its keys)
or Range. Functions marked **mut** change their first argument, which must be a `var` (or an element
of one). Every function has static signatures (an overload per row below), checked at compile time:
`sum` of Floats is a Float (0.0 when empty), `pow` takes two Ints or two Floats, and a function used
as a value (`map(chars)`, `fold(xs, 0, max)`) takes its form from how it is called.

## Text
| Function | Result |
| --- | --- |
| `lines(t)` | `List[Text]`, split on `\n`/`\r\n`, no trailing empty line |
| `split(t, sep)`, `words(t)` | split on a separator / on runs of whitespace; `split(input, "\n\n")` gives blank-line sections (`trim` first if blank lines trail) |
| `trim(t)`, `upper(t)`, `lower(t)`, `reverse(t)` | `Text` |
| `chars(t)` | `List[Text]` of code points |
| `ints(t)` | every integer in the text, with `-` signs: `ints("x=-3,y=4") == [-3, 4]`; a `-` right after a digit separates: `ints("7-8") == [7, 8]` |
| `to_int(t)` | `Int`, aborts if malformed; `parse_int(t)` gives `Option[Int]` |
| `to_float(x)` | from Int, Frac or Text |
| `starts_with(t, p)`, `ends_with(t, s)`, `contains(t, sub)`, `is_digit(t)` | `Bool` |
| `replace(t, old, new)`, `repeat(t, n)`, `slice(t, a, b)` | `Text` (slice counts code points; negative indexes count from the end) |
| `index_of(t, sub)` | `Option[Int]` |
| `join(seq, sep)` | `Text`, elements converted with `str` |
| `char_code(t)`, `from_char_code(n)` | code point conversions |
| `str(x)` / `show(x)` | display text / Locus literal (text quoted); `str(2.0) == "2.0"`, `str(1000000.0) == "1e+06"` |

Text read from a file (the input `locus run` passes, `read_file`) has `\n` line endings, as `"""` text
does: each `\r\n` in the file arrives as `\n`.

## Lists and sequences
Every function here that reads `xs` (not the **mut** ones) takes any Seq: `ids.sum()` on a Set,
`(1..n).max()`, `m.count(f)` over a Map's keys, `set.sort()`. The result is a List where a List is shown.

| Function | Result |
| --- | --- |
| `length(x)`, `is_empty(x)` | any Text or collection |
| `get(xs, i)` | `Option[T]`; `xs[i]` aborts when out of range |
| `get_or(xs_or_map, key, default)` | value or default |
| `first(xs)`, `last(xs)` | abort if empty |
| `slice(xs, a, b)`, `take(xs, n)`, `drop(xs, n)`, `reverse(xs)` | `List` |
| `map(xs, f)`, `filter(xs, f)`, `flat_map(xs, f)`, `fold(xs, init, f)` | as usual; `f(acc, x)` for fold |
| `scan(xs, init, f)` | `List`: init, then each state of the fold: `[3, 1].scan(0, fn(a, x) => a + x) == [0, 3, 4]` |
| `any(xs, f)`, `all(xs, f)`, `count(xs, f)`, `find(xs, f)` | `Bool`, `Bool`, `Int`, `Option` |
| `contains(xs, x)`, `index_of(xs, x)` | `Bool`, `Option[Int]` |
| `sum(xs)`, `product(xs)` | Int (overflow-checked) or Float sum |
| `min(xs)`, `max(xs)`, `min(a, b)`, `max(a, b)`, `min_by(xs, f)`, `max_by(xs, f)` | element |
| `sort(xs)`, `sort_by(xs, key_fn)` | new sorted `List` (stable) |
| `sort_desc(xs)`, `sort_by_desc(xs, key_fn)` | same, largest first (still stable: ties keep input order) |
| `zip(a, b)`, `enumerate(xs)` | `List[Pair]` |
| `unique(xs)`, `flatten(xss)`, `to_list(seq)` | `List` |
| `windows(xs, n)`, `chunks(xs, n)`, `transpose(rows)` | `List[List[T]]` |
| `pairs(xs)` | `List[Pair]` of every `xs[i]`, `xs[j]` with `i < j`, in order; `for` over it builds no list |
| `counts(xs)` | `Map[T, Int]` |
| `range(a, b)`, `range(a, b, step)` | `List[Int]` (`a..b` is a lazy Range) |
| `repeat(x, n)` | `List` of n copies |
| `push(xs, x)`, `pop(xs)`, `extend(xs, ys)`, `swap(xs, i, j)`, `sort_in_place(xs)`, `clear(xs)` | **mut** |
| `retain(xs, f)` | **mut**: keeps the elements where `f(x)`, in order (also on a Set) |

## Maps and sets
| Function | Result |
| --- | --- |
| `empty_map()`, `map_of(pairs)` | `Map`; iterates in insertion order, also after `remove` (a key added again goes last) |
| `empty_map(d)` | a `Map` whose missing keys read as `d`; `m[k].push(x)` and `m[k] += 1` start from it |
| `m[k]`, `get(m, k)`, `get_or(m, k, d)`, `contains(m, k)` | lookup |
| `keys(m)`, `values(m)`, `entries(m)` | `List`, `List`, `List[Pair]` |
| `m[k] = v`, `remove(m, k)`, `clear(m)` | **mut** |
| `retain(m, fn(k, v) => v != 0)` | **mut**: keeps the entries where f is true, in order. `filter(m, f)` is a List of keys |
| `empty_set()`, `set_of(seq_or_text)` | `Set`; insertion-ordered like a Map |
| `contains(s, x)`, `union(a, b)`, `intersect(a, b)`, `difference(a, b)` | |
| `add(s, x)` → `Bool` (true if new), `remove(s, x)` → `Bool` | **mut** |

Any value can be a key, including records and lists. Small Int records (such as `Point`) hash fast.
`var adj = empty_map([])` then `adj[a].push(b)` groups; `var tally = empty_map(0)` then `tally[w] += 1`
counts. Only written keys are in the map: `contains`, `get`, `get_or`, `length` and loops see those.

## Grids
`Grid[T]` is a rectangle of cells, read and written by position: `Pos(r, c)` (row and column from 0;
fields `r`, `c`). `+` and `-` add Pos, `-p` negates, and an Int scales one: `p + Pos(0, 1)` is one step
right, `p + 3 * d` three steps along d, `p / 2` and `p % 2` divide each field and floor like Int `/` and `%`. A Grid reads like a Map
from Pos to cell: `g[p]` (aborts outside), `get(g, p)`, `get_or(g, p, d)`, `contains(g, p)` (inside the
grid), `for p, x in g` and `for p in g` in reading order, and `g[p] = x` / `g[p] += 1` on a var.
Write `g[Pos(r, c)]`, not `g[r][c]`.

| Function | Result |
| --- | --- |
| `grid(t)` | `Grid[Text]`, one cell per character of each line of t; every row must have one length |
| `grid(rows)` | `Grid[Text]` from a `List[Text]`, one row per Text; `Grid[T]` from a `List[List[T]]`; rows of one length |
| `grid(n_rows, n_cols, x)` | `Grid[T]`, n_rows by n_cols copies of x |
| `rows(g)`, `cols(g)` | `Int` |
| `positions(g, x)`, `positions(g, f)` | `List[Pos]` of the cells equal to x, or where `f(cell)`, in reading order |
| `count(g, x)`, `count(g, f)` | `Int`, the same cells |
| `neighbors(g, p)`, `neighbors8(g, p)` | `List[Pos]` of the 4 sides (or 8 with diagonals) inside the grid, in reading order |
| `str(g)` | one line per row (Text cells side by side, others separated by spaces); `print(g)` |

```
let g = grid(input)
let start = g.positions("S").first()
let dist = bfs(start, fn(p) => g.neighbors(p).filter(g[_] != "#"))
```

## Search
`bfs(start, next)` → `Map[T, Int]`: every state reachable from `start` through `next(state)` (a
`List[T]`), with its distance in steps, in the order a breadth-first search reaches them (`start` maps
to 0). `bfs(start, next, n)` stops after `n` steps. States are compared like map keys.
`bfs(starts, next)` with a List or Set of states starts from all of them at once (each maps to 0);
`bfs(corners, next).keys().last()` is the state farthest from every start.
`bfs(start, next)[goal]` is a shortest path length (on a grid, see Grids); `bfs(0, f, 3).keys()` is what
three steps reach.
`shortest(start, next, done)` → `Option[Int]`: the fewest steps from `start` (or any of a List or Set of
starts) to a state where `done(state)`, breadth-first, stopping at the first; `None` if none is reachable.
`done` may be a goal state instead: `shortest(start, next, goal)`. For a space too large to explore whole,
`shortest(start, next, done, h)` searches A*-style: `h(state)` is a lower bound on the steps left (never
more, 0 when done), and the answer is the same, reached sooner. Every step costs 1.
```
// a state is every robot's cell; each robot needs at least its own distance to a shelter
let h = fn(cells) => cells.map(dist_left).max()
shortest(start_cells, fn(cells) => dirs.map(move_all(cells, _)), fn(cells) => h(cells) == 0, h)
```
`dijkstra(start, next)` → `Map[T, Int]` is `bfs` with weighted steps: `next(state)` gives
`List[Pair[T, Int]]`, a `pair(state, cost)` per step, costs 0 or more. Each reachable state maps to its
cheapest cost, cheapest first (ties: first reached). `dijkstra(start, next, done[, h])` → `Option[Int]`
is `shortest` with such steps; `h` bounds the cost left.
```
dijkstra(start, fn(p) => g.neighbors(p).map(fn(q) => pair(q, to_int(g[q]))), goal)  // Some(cost) or None
```

## Heap (min-priority queue)
`empty_heap()`; `push(h, priority, value)` **mut**; `pop(h)` **mut** returns
`Pair { first: priority, second: value }` with the smallest priority; `length(h)`. Equal priorities
leave in a fixed order, but not the order pushed. `let Pair(p, x) = h.pop()` builds no Pair.

## Option, Result, Pair
`Some(x)`, `None`, `Ok(x)`, `Err(e)`, `unwrap(o)`, `unwrap_or(o, d)`, `is_some`, `is_none`,
`is_ok`, `is_err`, `pair(a, b)`, `Pair { first: a, second: b }`, `x?`.

## Math
`abs`, `sign`, `pow(b, e)` (Int, overflow-checked), `div_ceil(a, b)` (a / b rounded up, any signs), `gcd`,
`lcm`, `isqrt`, `sqrt` (Float),
`floor`, `ceil`, `round`, `trunc` (Float or Frac to Int), `to_float`. `to_base(n, b)` is n's digits in base
b (2 to 36, lowercase letters past 9): `to_base(123, 8) == "173"`; `from_base(t, b)` is the reverse.

## Bits
`& | ^ ~ << >>` work on Int (REFERENCE.md). `bit_count(n)` is the number of 1 bits, `trailing_zeros(n)`
the index of the lowest 1 bit (64 for 0); both read the 64-bit two's complement (`bit_count(-1) == 64`).
A small set (members 0 to 62) is an Int mask, cheaper than a `Set` or `List`: `m | 1 << i` adds i,
`m & ~(1 << i)` removes it, `m & 1 << i != 0` tests it, `a & b` intersects, `bit_count(m)` counts, and
`trailing_zeros(m)` is the lowest member (the only one when `bit_count(m) == 1`).

## Fractions
`Frac` is an exact rational, always reduced with a positive denominator. `+ - * / %` and comparisons
take two Fracs or a Frac and an Int (`f * 2`, `1 / f`, `f == 0`), giving a Frac; Int `/` still floors, so
an exact quotient is `frac(a, b)` or `frac(a) / b`. A Float does not mix: `to_float(f)`. A reduced part
past Int aborts (overflow), as does dividing by zero. Fracs are map keys and work with `sort`, `min`,
`max`, `sum`, `product`, `abs`, `sign`. For linear equations, `solve` (below) eliminates for you.

| Function | Result |
| --- | --- |
| `frac(n, d)`, `frac(n)` | `Frac`: `frac(6, -8) == frac(-3, 4)` |
| `num(f)`, `den(f)` | `Int` numerator, positive denominator |
| `floor(f)`, `ceil(f)`, `round(f)`, `trunc(f)` | `Int`; `round` takes halves away from zero |
| `to_int(f)`, `is_int(f)` | the exact `Int` (aborts unless whole); whether it is whole |
| `str(f)`, `show(f)` | `"3/4"` (whole: `"5"`); `"frac(3, 4)"` |

## Linear equations
`solve(a, b)` solves the equations `a x = b` exactly (fraction-free Gauss-Jordan elimination, never
Float). Row i of `a` holds equation i's coefficients (Int or Frac) and `b[i]` its right-hand side; there
may be more equations than unknowns. The result is `None` if the equations contradict each other.
- List rows (unknown j is column j): `Some` of a `List[Frac]`, or `None` if an unknown is left free.
  `solve([[2, 1], [1, 3]], [3, 5]) == Some([frac(4, 5), frac(7, 5)])`
- Map rows (`Map[K, Int]` or `Map[K, Frac]`, a missing key is 0): `Some` of a `Map[K, Frac]` holding the
  unknowns the equations pin down, in order of first use; the free ones are left out. Build a row with
  `var row = empty_map(0)` and `row[name] += k`.

Equations with the same coefficients and two right-hand sides (x and y) take one `solve` each.

## Effects and debugging
`print(x)` (`console`), `read_file(path)` → `Result[Text, Text]` (`io.fs.read`),
`trace(label, x)` → `x`, `assert(cond, msg?)`, `fail(msg)`.
