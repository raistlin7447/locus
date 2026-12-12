# Design

Locus starts from the draft spec "Locus: A Language Built for LLM Authors"
(https://claude.ai/artifact/FGC6FpYD3W6PDBVUNCzyuz). That spec is a starting point, not a requirement
list. This file records what v0 takes from it, what it changes for Advent of Code, and why.

## Goal

A language in which LLMs develop faster, and ship faster programs, than in any language LLMs use
today. Two goals, both measured against what an LLM writes in Python and Rust for the same task:

1. **Fast iteration.** The time from a task to a correct answer is round trips × (generation +
   thinking + toolchain + execution). Round trips matter most: catch mistakes before anything runs
   (static types, exhaustive matching, example tests, fixes that name the Locus spelling), and avoid
   whole classes of LLM errors (value semantics instead of aliasing and borrow-checker fights). Keep
   the language small and regular so the spec fits in context and generation stays short. Keep
   `check` and `test` at milliseconds: an interpreter or a fast native tier for the edit-test loop,
   never a slow compile in it.
2. **Fast release executables.** Native code (a Cranelift back end in the planned Rust implementation,
   LLVM later if needed), plus optimizations that only Locus's guarantees allow: no aliasing (values
   are copied on write), automatic parallelism for pure code (effects are declared), checks dropped
   where types and contracts prove them, and fast data structures by default.

Advent of Code 2026 is the proving ground. Claude writes each solution, the toolchain catches mistakes
before they become wrong answers, and the language and standard library grow as each puzzle demands.
The AoC2026 repo measures both goals per day: `DRAFTS.md` (mistakes while writing) and `TIMINGS.md`
(run time, beside friends' solutions and, from day 6, Claude's own Python and Rust baselines). A
change that helps one goal must not quietly cost the other; when it does, record the trade-off here.

## Architecture

```
source .loc ──▶ lexer ──▶ parser ──▶ AST ──▶ compiler/checker ──▶ bytecode ──▶ stack VM
                (lexer.go) (parser.go) (ast.go) (compiler.go)    (bytecode.go)  (vm.go, builtins.go)
```

File names are from the Go implementation in `impl/go/internal/lang/`.

## Repositories and implementations

- This repo holds the language: `spec/` (shared by every implementation), `tests/conformance/`, and one
  directory per implementation under `impl/`. Implementations are interchangeable behind the
  command-line contract in `spec/CLI.md`. `scripts/conformance.ps1` tests a binary only through that
  contract, so the same suite judges Go, Rust, or anything else.
- Solutions live in a separate repo (`AoC2026`, `locus/dayNN/dayNN.loc`) that uses whichever binary
  `$env:LOCUS` names. Every solution carries the puzzle's example as `test` blocks, so
  `conformance.ps1 -Extra ..\AoC2026\locus` turns all solved days into regression tests without
  publishing anyone's puzzle input.

- Implementation language: Go, standard library only. It was already installed; Rust was not. It
  needs Go 1.25 since the start-up work ("Start-up" under the Go VM performance notes).
  The spec defaulted to Rust; the Rust port in `impl/rust/` is compared on the same suite (see "Rust
  implementation").
- The checker (`check.go`) infers every expression's type first. Then one pass over the AST resolves
  names, checks arity, effects, naming, exhaustiveness and mutation rules, and emits bytecode.
  Diagnostics are collected rather than stopping at the first.
- The VM is a stack machine with per-call frames (`vm.go`). Recursion does not use the Go stack, so deep
  recursion is limited only by `MaxDepth`.
- Values are 16 bytes (`value.go`): a pointer that says what the value is, and a payload word. Ints,
  floats and bools do not allocate. See "Go VM performance notes".

## Kept from the spec

| Spec | v0 |
| --- | --- |
| LANG-1 keyword blocks with labeled terminators | Yes; mismatches name the open block (E-PARSE-TERMINATOR) |
| LANG-2 header order | Yes, enforced (E-PARSE-CLAUSE-ORDER) |
| LANG-3 everything is an expression, `?` early exit | Yes. `break`/`continue` added (see below) |
| LANG-6 naming enforced | Yes (E-NAME-CASE) |
| LANG-7 overflow is a failure, never a wrap | Yes |
| LANG-9 records, unions, Option, Result, Pair, no null or tuples | Yes |
| LANG-12 exhaustive matching | Yes, top-level constructors and Bool; a record pattern of names and `_`, at any depth, always matches |
| LANG-13 immutable records with `with` | Yes |
| LANG-14/15 declared effects, exact call reported | Yes, statically |
| LANG-19 tests, test clause must name a real test | Yes (example tests; no properties yet) |
| LANG-22 no exceptions, implicit conversions, default args, globals | Yes |
| VER-7 contracts as runtime assertions | Yes; `--release` turns them off |
| RT-1 structured runtime failures with call chain | Yes (code, args, stack) |
| RT-3 `trace` in pure code | Yes |
| TOOL-1 JSON diagnostics | `--json` flag; human text is the default for AoC work |
| TOOL-3/4, STORE queries | `locus query`, `locus view`, `locus rename`, computed from source (see below) |

## Changed for v0 (decisions)

- **Q5 local mutation: yes.** `var` locals with in-place updates. AoC is full of grids, BFS queues and
  visited sets; pure recursion would make solutions longer and slower. Mutation stays local, because
  collections have value semantics: a var's collection is copied on write once it has been shared.
  No caller or callee can see another's changes.
- **Q6 loops: yes.** `for ... in`, `while`, `break`, `continue`.
- **Types are checked statically** (LANG-10 generics; LANG-11 refinements are not done). See "Static
  type checker" below. v0 started with runtime kind checks only; annotations were already written in
  the static form, so no solution needed rewriting.
- **Scalar annotations are checked in every mode, record fields included.** Typed instructions trust
  that a parameter, result or field annotated `Int`, `Float`, `Bool` or `Text` holds that kind, so
  `--release` keeps those checks (a pointer comparison each) and drops only the rest. Fields were not
  checked at all before; now `Point(1.5, 2)` aborts when built instead of whenever `.x` is used. `for`
  over `a..b` checks its bounds like any other range: `for i in 0..2.5` used to run for 2^62 steps.
- **`Int`/`Float` instead of `Int64`/`Float64`.** Shorter, and they are the only numeric types.
- **Method syntax.** `a.f(b)` is sugar for `f(a, b)`, so chains read left to right.
- **Maps and Sets keep insertion order after `remove`.** Both implementations used to move the last key
  into the removed one's place (O(1)), so `[a, b, c, d]` without `a` iterated as `[d, b, c]`, while
  STDLIB.md promised insertion order. The Rust port exposed the gap. Python's `dict`, JavaScript's `Map`
  and Rust's `IndexMap::shift_remove` all keep order, so an LLM writing Locus assumes it, and a wrong
  order is a silent wrong answer (`keys(m).first()`, a printed map) that no check catches: a round trip
  lost to save nanoseconds. A removal now leaves a hole (a tombstone, marked in a side array that exists
  only once a key is removed), so it stays O(1); removing the last key drops it and any holes before it,
  and the arrays are compacted once holes make up half of them. Readers see only live keys: `length`,
  `keys`, `show`, equality and hashing skip holes, and a `for` loop compacts its own copy first, so
  `for i, x in s` counts live elements. Maps that never remove (most) pay nothing. Shifting the arrays on
  every removal was rejected: O(n) per removal makes draining a large map quadratic.
  `pass/display_and_removal.loc` checks the order against several removals and a compaction.
- **`empty_map(d)`: maps with a default** (AoC day 6). Grouping into a map of lists was
  `adj[a] = get_or(adj, a, []) ++ [b]`, which copies the list on every edge (1.2 ms of day 6 part 1's
  2.2), where Python writes `defaultdict(list)` and `append`. A missing key of `empty_map(d)` reads as
  `d`, and a mutation through it (`m[k].push(x)`, `m[k] += 1`, `m[k][j] = v`) inserts a copy of `d`
  first. Reading does not insert (Python's `defaultdict` does, a known trap), so `contains`, `get`,
  `get_or`, `length` and iteration see only written keys. The default is not part of `==`. Chosen
  over a `get_or_insert` builtin, which cannot hand back a place to mutate, and over a `group` builtin,
  which covers grouping but not counting.
- **`bfs` takes several starts** (AoC day 6): `bfs(starts, next)` with a List or Set of states. Both
  friends who flood-filled from the four corners, and Claude's Python, did one search from many
  starts; Locus had to run four and combine them (0.96 ms against 0.18). The checker tells the forms
  apart by the states `next` takes: the first argument is many starts when it is a List or Set of
  those states and could not be one itself, so `bfs([0, 0], step)` over List states is still one start.
  When both readings fit to the end (the states never become known), it is one start, as before.
- **Descending sorts are builtins** (`sort_desc`, `sort_by_desc`), not a flag or a negated key. Negating
  only works for numbers, and `reverse(sort(xs))` reverses the order of ties. AoC day 1 ranked by count
  both ways.
- **Compound assignment** (`+= -= *= /= %= ++=`) is a statement on a var or an element of one, like
  `=`. AoC day 2 kept writing `total = total + d` and `left[c] = left[c] - 1`. Index expressions are
  evaluated once, so `m[f()] += 1` calls `f` once and the container is not copied. No `++`/`--`.
- **`for` binds patterns, and `pairs(xs)` lists unordered pairs.** AoC day 3 compared every pair of trees
  in a row, which took a nested loop over `xs.drop(i + 1)`. `for Pair(a, b) in xs.pairs()` says it
  directly. `for` takes the same patterns as `let`, so records destructure too; an element that does not
  match aborts (`E-RT-FOR-PATTERN`) rather than being skipped, so a typo cannot hide data.
  `for` over a direct `pairs(xs)` call compiles to two index loops, the way `for x in a..b` needs no
  Range object: day 3's 850k pairs of trees spent a third of their time building the list.
  `for Pair(a, b) in xs.pairs()` then binds the elements without making a Pair at all. The list
  form stays for everything else (`map`, `filter`, `let ps = xs.pairs()`), with the same result.
- **Placeholder lambdas: `_` in a call argument.** AoC day 1 wrote `fn(e) => e.first` and
  `fn(e) => e.second` around every sort and map; Lean's `(· == id)` in a friend's solution did the same
  job in one token. The scope is Scala's: the innermost call argument that is more than a bare `_`.
  So `_.first` and `_ > 0` close at their own argument, while `seen.contains(_)` closes one level out,
  where it is useful. Unlike Scala, an argument may use `_` once: `_ + _` would mean two parameters to
  some readers and one to others, so it is refused (`E-PARSE-PLACEHOLDER`). `_` never crosses an
  explicit `fn`, and a stray `_` is an error rather than an undefined name. A field-only shorthand
  (`.first`) was rejected: it would not cover `_ > 0` or `seen.contains(_)`.
- **`return x` for early exit.** AoC day 4 asked "does this period fit?" by scanning a 20,000-color
  barcode, stopping at the first clash. Without `return` that took a `var ok` flag, a `break` and
  `ok` again at the end; the `all(...)` alternative built every class in full, about 20x the work.
  `return` is an expression, like `break`, so it fits in `if ... then return false end if`. It always
  takes a value, leaves the innermost def or lambda the way a failing `?` does, and passes through the
  same exit, so `ensures` and the return-type check cannot be skipped.
- **A line-leading `-` starts a new expression.** Whitespace is not significant, so a `match` arm
  `-1 -> ...` was read as subtraction from the previous arm's body (or the scrutinee). This extends the
  rule that a call's `(` or index's `[` must be on the same line as what precedes it: a binary `-` must
  be on its left operand's line. Only `-` needs it, as it is the only operator that is also a prefix.
  The alternative, the arm parser looking ahead for `-<Int> ->`, fixes only arms: a block whose last
  line is `-1` (or `-x`) after another statement had the same problem, and `-1 if` cannot be told
  from a statement followed by an `if` without more lookahead. Nothing in the suite or the AoC
  solutions continued a line with a leading `-`.
- **Text patterns: `"[*" ++ n ++ "]"` in `match` and `let`.** AoC day 5 parsed buttons like `[*9]`,
  `[1->9]` and `[oct]`; the first draft was an `if` chain of `starts_with` and
  `slice(label, 1, length(label))`, the only index arithmetic in the solution, and every friend called
  the parsing the tedious part (two used regexes). A pattern says the shape once and binds the pieces,
  and arms keep the exhaustiveness rule of literal matches (a final `_`). The form follows Elixir's
  `"move " <> rest`, generalized to names in the middle: a name ends at the first occurrence of the next
  literal, and the last literal must end the text. Leftmost-first is what `split`/`index_of` already
  do, so the result is predictable; two adjacent names are refused because no rule for dividing the
  text would be obvious. Rejected: regex literals (a second language inside the first, with its own
  escaping and no types for captures) and a `scan`-style format builtin (the result is a list of Text,
  so the arity and names are lost). `strip_prefix`/`split_once` builtins would return Options that a
  `match` then has to unpack; the pattern does both in one arm. Each pattern compiles to one
  `TEXT_PAT` instruction that writes the captures straight into their slots.
- **`bfs(start, next)` is a builtin.** AoC day 5 (every number a microwave's buttons can reach) was
  solved the same way by all four people who compared notes: a seen set, a frontier and a loop until
  it runs dry, with a step limit for part 1. Breadth-first search recurs in most AoC years (grids,
  mazes, state spaces), and the hand-written loop has the usual traps: marking states seen when they
  are dequeued rather than enqueued, forgetting the start, or counting levels off by one. The builtin
  returns the distance map, which answers "what is reachable", "how far is X" and "what is within n
  steps" (the optional limit). It keeps states in a map whose tail is the frontier, so it needs no
  queue, and calls `next` once per state. The goal-directed early exit is `shortest`, and the
  weighted search `dijkstra`, both below.
- **`shortest(start, next, done[, h])` → `Option[Int]`** (AoC day 10). Part 2 moved up to 12 robots at
  once, each in its own maze; the state (every robot's cell) is far too large for `bfs`. Claude's Rust
  ran a layer-by-layer BFS to the first goal (53 s), Python an A* with a lower bound (1.06 s), and the
  Locus solution wrote A* by hand: 25 lines with a Heap, a best-distance Map and the stale-entry check,
  the traps `bfs` was added to remove. Decisions, each for what an LLM would write first:
  - Its starts and states are `bfs`'s: one state or a List or Set of them, compared like map keys, so
    swapping `bfs(...)[goal]` for `shortest` changes nothing else.
  - `done` is a predicate or a goal state, told apart by type (a function is never a state). "Fewest
    steps from S to E" is the commonest call; a predicate covers "any shelter" and "every robot home".
  - `h` turns breadth-first into A* with unit steps. It must never overestimate; with it the answer is
    the same, so adding `h` is only ever a speed change. States are reopened when reached by a shorter
    path, so a lower bound that is not consistent is still correct. `h` is called once per state; a
    negative `h`, or `h > 0` at a done state, is a runtime error (a bound that is wrong where it can be
    seen). Ties in `g + h` go to the larger `g`, then to the first pushed, so the order is fixed.
  - It returns the length, as the puzzles ask; a path form waits for a puzzle that asks for the path.
  - Weighted steps get their own name (`dijkstra`, below): `next` returning (state, cost) Pairs cannot
    be told apart by type from Pair states such as (position, direction), common in AoC.
  - Rust's `CallB` holds three operands; a builtin call with more goes through `Op::Call` on the
    builtin as a value, so the hot instruction keeps its size.
- **`dijkstra(start, next[, done[, h]])`: `bfs` and `shortest` with weighted steps** (AoC day 12).
  Day 12 built door-to-door distance tables with Dijkstra over a grid of sub-rooms; all three languages
  wrote it by hand, Locus in 30 lines (a dist List, a Heap, the stale-entry check). Decisions:
  - The name is the one an LLM types first: it was already in the table of foreign names, pointing
    at `shortest` and a Heap. `next(state)` gives `pair(state, cost)` steps, so Pair states such as
    (cell, direction) stay unambiguous. Costs are Ints of 0 or more; a negative one is a runtime
    error, since the answer would silently be wrong.
  - Two arguments give `bfs`'s `Map[T, Int]`, in the order states are settled: cheapest first, ties
    in the order first reached. As with `bfs`, `keys().last()` is the farthest state, and with every
    step costing 1 the map equals `bfs`'s, order included. A third argument is `shortest`'s done test
    or goal state (giving `Option[Int]`) and a fourth its lower bound `h`, A*. One name with
    `shortest`'s arguments beats a second pair of names to remember; the result type follows the
    arity, as `bfs`'s limit does. There is no step limit: a third Int argument would read as a goal
    when states are Ints.
  - The checker waits until it knows what `next` gives before requiring a (state, cost) Pair, so bare
    states are reported as "a step of `dijkstra`" with a fix naming `pair(state, cost)` and `bfs` /
    `shortest`, not as a mismatch somewhere inside `next`.
  - Both implementations run it on `shortest`'s A* queue (smallest g + h, then larger g, then first
    pushed). Int states below 2^20, the usual encoded node ids, are found through a table indexed by
    value instead of a hash; the result Map is built once at the end, in settled order. Rust compiles
    `pair(a, b)` to the Pair constructor, which its native tier builds in place, as it does `Pair(a,
    b)`: a `next` that builds steps with `pair` was 15% slower than with `Pair` before.
  - Day 12 with `block` rewritten (part 1, release, min of 7 runs of `--repeat 3`): Rust tier 80 ms
    with a loop building the steps (88 ms with filter and map) against 83 ms hand-written; Go 275 ms
    (300 ms) against 222 ms. Go's gap is its interpreter running `next` and allocating each state's
    step List, which the hand-written loop inlines; the search itself is about a fifth of the time.
- **Floored `/` and `%`** (Python semantics). They suit modular arithmetic in AoC.
- **Capabilities (LANG-16) deferred.** Effects are checked statically, but no capability values are
  passed. AoC entry points `part1(input: Text)` and `part2(input: Text)` are pure; the runner reads
  the input.
- **Single-file programs.** `namespace` is parsed; `use`, the content-addressed store, Git drivers, SMT
  and property testing (STORE, VC, VER-2..6) are out of scope until the language needs them.
- **Diagnostics answer another language's habits.** Whoever writes Locus has written far more Python,
  JavaScript, Rust and Go, so a first draft says `len(xs)`, `xs.append(x)`, `a && b`, `x => x * 2`,
  `f"{n}"` or `end`. The nearest name by edit distance was often wrong (`len` suggested `get`, `null`
  suggested `all`), and a parse error named only the token. Diagnostics now carry the Locus spelling
  as their `fix` (`hints.go`): a table of foreign names, hints for foreign operators and block syntax,
  `xs.length` naming the call, and `E-LEX-TEXT-PREFIX` for prefixed text literals. The language did
  not change to accept those spellings: one way to write each thing keeps the spec small and the code
  uniform, and a precise fix costs one round trip. Conformance checks the fixes with `// fix:` lines.
- **`LOCUS_LOG` records what goes wrong while a program is written.** Whether Locus makes an LLM
  faster and more accurate than a popular language is the question the project exists to answer, and
  the friction log only records what felt awkward. With `LOCUS_LOG` set, every diagnostic, failing test
  and runtime error is appended to a file; the AoC repo counts them per day (`DRAFTS.md`). It is opt-in
  and an environment variable, so conformance runs and other users log nothing, and it never records
  answers or input.
- **A match arm holds one expression or one assignment; `unit` is a literal** (AoC day 7). Day 7 needed
  `do m[name] = Between(a, b) end do` in three arms, and `None -> unit` failed with
  `E-NAME-UNDEFINED` though the spec said an `if` without `else` "has value `unit`"; the parse error at
  the `=` read as a broken pattern. Rust (`pat => x += 1,`), Kotlin and Scala all take an assignment
  as an arm, so an LLM writes one. The arm's value is Unit, like a block that ends in an assignment, so
  a match whose value is used still cannot mix it with an Int arm (`E-TYPE-MISMATCH`). `break`,
  `continue` and `return x` were already expressions. A `let` stays out (the name would die with the
  arm), and so do several statements: arms end where the next pattern starts, and a pattern looks like
  an expression (`total` in `total += x`), so a multi-statement arm would need lookahead to tell a
  statement from the next arm, with `if` meaning both a guard and a statement. A one-statement arm
  keeps the grammar simple; the line that follows instead gets `E-PARSE-ARM-BODY` with the
  `do ... end do` fix, detected where the next arm should start (a statement keyword or an assignment
  operator) or right after its "pattern" (`=`, `op=`, `.`, `[`, a same-line `(`). Blocks (`if`, loops,
  `do`) keep holding any statements. The parser lowers an assignment arm to a one-statement block and
  `unit` to an empty block, so the checker, both code generators and the native tier need nothing new.
  `unit` is a keyword like `true`; no program used it as a name.
- **`retain(c, f)` filters a List, Set or Map in place; a Map's f takes `fn(k, v)`** (AoC day 7). Day 7
  dropped zero coefficients with `map_of(coef.entries().filter(_.second != 0))`: a list of entries, a
  filtered list and a new map on every call of a function part 2 calls thousands of times, because
  `filter` on a Map walks its keys and returns a List. Python pops in place or rebuilds with a dict
  comprehension; Rust has `HashMap::retain(|k, v| ...)`. `retain` takes the name and the shape from
  Rust, Kotlin (`retainAll`) and C++ (`erase_if`), all of which keep what f approves: a mutating builtin
  on a var, O(n) in place when the var is the only holder, insertion order kept. A Map's f gets the key
  and the value, like `for k, v in m` and Rust's closure, because a test on either is common and the key
  alone would make f index the map it is changing. That rules out the placeholder (`_` makes a
  one-parameter lambda), so `m.retain(_ != 0)` reports `E-TYPE-OPERAND` with the fix
  `m.retain(fn(k, v) => v != 0)`; a value-only f for the one-parameter form was rejected, since a
  one-parameter f on a Map would then mean the value in `retain` and the key in `filter`, `count` and
  `any`. A Set's and a List's f takes the element, so the name means one thing everywhere. f decides
  every element before any is dropped, so it sees the collection as it was (it captured a copy anyway),
  and a failing f leaves it unchanged. `filter` on a Map still returns a List of its keys: every other
  reader of a Map as a sequence (`map`, `count`, `any`, `sum`, `sort`) sees its keys, chains like
  `m.filter(f).map(g)` fuse into one loop over them, no AoC day filtered a Map directly (days 6 and 7
  went through `keys()` and `entries()`), and `retain` covers keeping a map a map.
  Go's `retain` reads its arguments before calling f, since the VM lays a mutating builtin's arguments
  above the stack top; Rust's is the only `BFn::MutVm`, which the VM runs on the place moved out of its
  register and puts back after, since f may move the registers. `pass/retain.loc`,
  `pass/retain_release.loc`, `fail/hint_retain_map.loc`.
- **`Frac`: exact rationals, and an Int mixes with a Frac in operators** (AoC day 7). Day 7 part 2
  solved linear equations by integer Gauss-Jordan: cross-multiplying rows, dividing out gcds and checking
  divisibility at the end (day 6 part 2 needed integer Cramer's rule). Claude's Python baseline wrote the
  same elimination over `fractions.Fraction` as its first idea, in half the size. The decisions, each
  from what an LLM that knows `Fraction` expects:
  - The type is `Frac` (short, like `Int`), built by `frac(n, d)` and `frac(n)`; there is no literal
    (`3/4` stays Int division). Always reduced with the sign on the numerator, so `==` and hashing
    compare the two parts and a Frac is a map key with no normalising. `num(f)`, `den(f)` read it
    (Python's `.numerator`/`.denominator` get those as fixes); `Fraction`, `Rational` hint `frac`.
  - **An Int mixes with a Frac in `+ - * / %` and comparisons**, giving a Frac: `f * 2`, `1 / f`,
    `f == 0`, `coef[n] += k`. This is the one exception to "no implicit conversions", because the reason
    for that rule does not apply: `1 + 1.0` is refused since the Int would silently lose exactness and
    the right conversion (`to_float`, `floor`, `round`) is a choice, while an Int is a Frac exactly and
    there is nothing to choose. Python does the same, so an LLM writes it, and refusing it would cost a
    round trip at nearly every constant in a solver. The mix stops at operators: list elements, `var`s,
    arguments and `get_or`/`min` defaults still unify (`frac(n)` is the fix the mismatch gives), and
    Int `/` Int stays floored, so `frac(a, b)` or `frac(a) / b` says "exact". A Float never mixes: the
    fix says `to_float(f)`. The checker waits while one side is unknown and the other is an Int or Frac
    (`xs.map(_ * 2)` over Fracs), as it does for Pos scaling; a side that stays unknown unifies.
  - `%` comes too (`a - b * floor(a / b)`, sign of b, like Int and Python). `floor`, `ceil`, `trunc`
    and `round` give an Int, with `round` taking halves away from zero as it does for a Float (not
    Python's half-to-even). `to_int(f)` takes the exact Int out and aborts (`E-RT-ARG`) unless f is
    whole, the check day 7 wrote by hand; `is_int(f)` asks. `abs`, `sign`, `sum`, `product`, `min`,
    `max`, `sort` and `to_float` take Fracs. Pos stays Int-only.
  - `str` writes `3/4` and a whole one as `5`, as Python's `str` does; `show` writes `frac(3, 4)` and
    `frac(5)`, a literal that evaluates back, so a failing test's two sides say they are Fracs.
  - Both parts are Ints. An operation aborts with `E-RT-OVERFLOW` exactly when its reduced result does
    not fit: intermediates are exact (Rust computes in i128, where every product and sum of two parts
    fits; Go runs Knuth's gcd-first forms on int64 with overflow checks and falls back to `math/big`
    when one fails), so the boundary is the same in both and an exact result is never lost to an
    intermediate. Division by zero, `% 0` and `frac(n, 0)` are `E-RT-DIV-ZERO`. Arbitrary precision was
    rejected: Int overflow already aborts, and AoC coordinates keep reduced parts small.
  - A Frac is a heap object (Go: a `KFrac` object; Rust: `Value::Frac(Rc<(i64, i64)>)`), handled by the
    generic arithmetic, comparison and negate instructions; typed Int instructions apply only when both
    sides are Ints, so a mixed operation never reaches them. `sum` and `product` of Fracs call
    `__qsum`/`__qproduct` (and fused reductions start from `frac(0)`/`frac(1)`), so an empty one is a
    Frac. The Rust native tier takes its slow path for them. `pass/frac.loc`, `pass/frac_release.loc`,
    `fail/type_frac_float.loc`, `fail/type_frac_to_int.loc`, `fail/rt_frac_*.loc`, `fail/frac_builtin.loc`,
    `fail/hint_fraction.loc`, `fail/hint_numerator.loc`.

- **`solve(a, b)`: exact linear equations** (AoC 2026 days 6 and 7). Day 6 part 2 was a 3x3 affine map,
  which Locus wrote as 10 lines of integer Cramer's rule and two friends (Perry, Bill) wrote as NumPy's
  `B @ inv(A)`, where Bill's float result truncated to a wrong answer. Day 7 part 2 was 744 named
  unknowns with redundant equations and free ones, eliminated by hand over `Map[Text, Frac]` rows (and
  by Claude's Python over `Fraction` dicts). Both systems had two right-hand sides (x and y) sharing
  their coefficients. The decisions, from what an LLM that knows `numpy.linalg.solve` and `Fraction`
  reaches for:
  - **One name, `solve(a, b)`, NumPy's argument order**: `a` the rows of coefficients, `b` one right-hand
    side per row. Over Fracs, never Float, so an answer that should be whole is whole (`to_int` aborts
    if not); Int coefficients and right-hand sides are accepted as they are (no `frac` around each), and
    every result is a Frac. A user `def solve` still wins over the builtin, as for every builtin name.
  - **Two row shapes.** A `List` row is the dense matrix row an LLM writes for a small system; a
    `Map[K, Int|Frac]` row names its unknowns (any key type, a missing key is 0), the shape day 7 and
    Python's dicts used, so a sparse system needs no numbering and the result is read by name.
  - **Any number of equations; `None` only for a contradiction, and free unknowns left out.** Puzzle
    systems are overdetermined (redundant instructions) and partly underdetermined (names that nothing
    pins down, like the example's `G is +0,-0 from H`), and the question asks for one unknown. So the
    Map form returns every unknown the equations pin down, and a missing one aborts at `x[name]` with
    `E-RT-KEY`. A List cannot have holes, so the List form is `None` unless every unknown is pinned:
    NumPy's square-and-singular error becomes the Option an LLM unwraps. A contradiction is `None` rather
    than an abort so a search can try candidate systems (the eight orientations on day 6) and keep the
    consistent one. Least squares is out: an inconsistent puzzle system is a bug.
  - **One right-hand side per call.** Both days had two; NumPy's matrix `b` (or a `List[List]` `b`)
    would double the overloads for a saving of one line, and the elimination is cheap.
  - **Exactness without big integers: fraction-free rows.** Each equation is kept as Ints, its terms
    over their least common denominator divided by their gcd, and Gauss-Jordan combines two rows as
    `a*r - b*p` (with `a`, `b` divided by their gcd) then divides the result by its gcd. Every row of
    the reduced form, so scaled, is a list of minors of the input (Cramer's rule), so nothing grows
    past what the answer's common denominator needs; each step is exact (Rust: i128, where `a*x - b*y`
    of Int parts always fits; Go: int64 with a `math/big` fallback), and a row whose reduced form does
    not fit aborts with `E-RT-OVERFLOW` (`solve: an equation's coefficients passed Int during
    elimination`), at the same row in both. The first version ran Gauss-Jordan over Frac operations and
    overflowed on a product `k * p` that the following subtraction would have brought back
    (`pass/solve.loc`'s `large_coefficients`, a 2x2 with coefficients near 10^9): a fused step is what
    keeps the boundary at the answer. Simulated on 20,000 random systems (Python, both orders exact
    with an Int check per step), integer rows succeed wherever Frac operations do and also on 15 to 50%
    more: square Int systems with coefficients to 1,000 and up to 6 unknowns 82% against 61%, to 10^9
    in up to 3 unknowns 50% against 0%. The values are `frac(rhs, pivot)` of the pinned rows.
  - Elimination order is fixed, so both implementations abort or succeed alike: rows in order; each row
    first has every existing pivot column it holds cleared (ascending), then, unless it is empty, takes
    its smallest column (a List's index, a Map key's order of first use) as its pivot, is negated if
    that coefficient is negative, and clears that column from every earlier pivot row that holds it
    (found through an index from column to the pivot rows holding it: scanning every pivot row made day
    7 quadratic, 7.7 ms a part in Go; each row's update is independent, so their order changes neither a
    result nor whether one aborts). An empty row with
    a non-zero right-hand side is the contradiction. An unknown is pinned when its pivot row has no
    other column left. Rows are sparse (sorted column, value pairs), so day 7's rows of 1 to 3 terms
    stay small. Mismatched lengths (`a` and `b`, or List rows of different lengths) are `E-RT-ARG`. A
    call whose rows are Maps compiles to `__solve_map`, so it gives a Map even with no rows. The builtin
    is the same in both implementations (Go `linsolve.go`, Rust `linsolve.rs`); the native tier calls
    it through its builtin slow path. `inv`, `inverse`, `linalg`, `linsolve` and `lstsq` hint at it.
    `pass/solve.loc`, `pass/solve_release.loc`, `fail/rt_solve_*.loc`, `fail/hint_inv.loc`,
    `fail/type_solve_float.loc` (a call that takes none of the eight alternatives gets one fix, not the list).

- **`scan(xs, init, f)` returns init, then each state of the fold** (AoC2025 day 1): a running state
  over a sequence otherwise needs `var` + `for`, since lambdas cannot assign captures. Including init
  (length n + 1) is what Haskell's `scanl`, Scala's `scanLeft`, Kotlin's `scan`/`runningFold`, F#'s
  `List.scan` and Python's `accumulate(xs, f, initial=init)` do, so it is the first guess; Rust's
  stateful `Iterator::scan` is the outlier. It also keeps `scan(xs, i, f).last() == fold(xs, i, f)`,
  empty xs included. `f(acc, x)` in fold's order. `accumulate`, `scanl`, `scan_left`, `running_fold`
  and `cumsum` hint at it. `pass/scan.loc`, `pass/scan_release.loc`, `fail/hint_scan.loc`.

- **`div_ceil(a, b)` is a / b rounded up** (AoC2025 day 2): the lowest block whose multiple reaches a
  bound is a ceiling division, and every solution needed one. Rust's name (`i64::div_ceil`), since
  Python has none (`-(-a // b)`) and `ceil_div` is a common guess that hints at it. Right for every
  sign, where the `(a + b - 1) / b` an LLM writes otherwise is wrong for a negative a. Division by zero
  aborts like `/`. `pass/div_ceil.loc`, `fail/rt_div_ceil_zero.loc`, `fail/hint_div_ceil.loc`.

- **A failure on a None or Err says where it was made** (AoC 2026 day 9: `unwrap called on None` named
  the `unwrap` in part2, and finding which of three `return None` sites two calls down fired took 4 runs
  with `trace`; Python's traceback shows the raising line). Without `--release`, `unwrap`, a
  `let Some(..)` / `let Ok(..)` and `fail` in a `None` / `Err` arm add `(returned by propagate at line
  158, then by search)` when they read a call's result directly or through a `let`. The note
  names the line and the defs, not the source text (the reader opens the line anyway), nor the file: a
  program is one file, and the stack trace names it. Rules, in source
  terms so the two implementations agree: a def that returns an Option or Result *makes* a None or Err
  at the `return` or `?` it leaves by (the body's last statement for its value), unless the value is a
  call's it returns as its own (under `?`, `return`, or the call its body ends in, in any if or match
  arm), which it *passes up*. Repeats in a row are dropped (recursion), and after four names the rest
  are counted. One note at a time lives in the VM, tagged with the frame depth, proto and call pc it
  was returned to; a failure shows it only when that is the call its site reads, so a stale note (a
  None handled earlier, another made later) never shows. A generic def or lambda in the chain is not
  noted, and the failure then says nothing rather than something wrong. Cost: nothing in `--release`
  (Go checks inside the result check `--release` skips; Rust's `Ret` reads its line operand, 0 outside
  such defs). Each `?` and `return` of such a def gets its own epilogue copy, so its return carries
  the line. Rust's native tier leaves the protos that note or read a note in the VM without
  `--release` (`LOCUS_NATIVE=all`). Measured on every solved day, both modes: nothing moved but Go's day 9
  part 2 (+2 to 3%), which a change to code that never runs (in `Protect`) moves by as much: the Go
  binary's layout, not the note. `fail/rt_provenance.loc` and `fail/rt_provenance_release.loc`
  pin the text with a new `// message: text` header (some error's whole message), the runtime twin of
  `// fix:`: the rename round trip runs every `tools/` program's tests, so they cannot fail there.

- **Bit operators on Int: `& | ^ ~ << >>`, and `bit_count`, `trailing_zeros`** (AoC 2026 day 9: each
  cell's remaining shapes, 6 of them, were a `List[Text]`, 96 ms for part 1 in release on the Rust binary;
  Claude's hand-written Rust kept a `u8` mask with `&`, `|`, `!`, `count_ones` and `trailing_zeros` and ran
  9.9 ms; a Locus rewrite that emulated bits with `(m / pw[i]) % 2` and lookup tables ran 25 ms).
  Operators rather than named builtins: C, Rust, Python, Go and JavaScript all spell them so, and
  `m & 1 << i != 0` is what an LLM writes first. Precedence is Python's and Rust's: shifts, then `&`,
  `^`, `|`, all between `+ -` and the comparisons, so that line tests bit i (C's `&` below `==` is the
  trap both removed); `..` stays looser, Rust's place. Ints only, `T: Num` included: on a Bool, `& | ^ ~`
  are E-TYPE-OPERAND with the fix `and`, `or`, `!=`, `not`, which is what was meant, and the failed
  operator types as unknown so no second error follows. `&&` stays E-LEX-CHAR ("write `and`"); `!` keeps
  "write `not`" and adds that `~n` flips an Int's bits (Rust's `!` on an integer). Shifts are read as
  arithmetic, as Python reads them, which keeps Int's overflow-is-an-error rule: `x << n` is x * 2^n and
  aborts with E-RT-OVERFLOW when that does not fit (`1 << 63` aborts; Rust's release build would give a
  negative number silently), `x >> n` is floor(x / 2^n), so 64 and past give 0 or -1 with no error. A
  negative count is the new E-RT-SHIFT (Python's ValueError): reading it as the other shift would hide
  the bug that made it. `& | ^ ~` work on the 64-bit two's complement and cannot fail. `&= |= ^= <<= >>=`
  as for the other operators. `bit_count` is Python's name (`popcount`, `popcnt`, `count_ones`,
  `ones_count` hint at it) and counts the two's complement's 1 bits, so `bit_count(-1) == 64` as Rust's
  `count_ones` (Python counts |n|'s, which disagrees with `~`); `trailing_zeros` is Rust's name (`ctz`,
  `countr_zero` hint), the lowest member of a mask, 64 for 0. No `bits(m)` List of members: masks are
  for not building Lists, and `trailing_zeros` with `rest &= rest - 1` walks them. STDLIB.md "Bits" gives
  the small-set idiom. Go: BIT_I, BIT_SK (Int literal on the right) and BIT_NOT; Rust: BitI, BitIK,
  BitNot. Rust's native tier lowers all three inline (`ishl` is checked by shifting back; a count outside
  0..64 or a lost bit takes the VM's step, which gives the result or the error) and `bit_count` /
  `trailing_zeros` of an Int to `popcnt` / `ctz`. Day 9 part 1 rewritten with masks (scratch, not in
  AoC2026), `run --release --repeat 10`, median of part 1's own time: Rust 7.4 ms (6.2 ms of compiling
  happens on the background thread during the first call), Rust VM alone 31 ms, Go 31 ms; the
  `List[Text]` original 96 and 280. `pass/bit_ops.loc`, `pass/bit_ops_release.loc`,
  `fail/rt_shift_negative{,_release}.loc`, `fail/rt_shift_overflow{,_release}.loc`,
  `fail/type_bit_bool.loc`, `fail/hint_popcount.loc`.

- **Text from a file has `\n` line endings** (AoC 2026 day 10: the input is regions separated by blank
  lines, and the solution spent a 17-line helper, `lines` plus `trim(line) == ""` plus push/clear, on
  splitting it, because `split(input, "\n\n")` was not trusted with CRLF). It was right not to trust
  it: `"""` text already read `\r\n` as `\n`, but `locus run` passed the input file's bytes through, so
  on a CRLF file the obvious split gave one section while the tests on the `"""` example passed, a
  wrong answer with nothing failing. `locus run`'s input and `read_file` now read each `\r\n` as `\n`
  (a lone `\r` stays), so every text a program gets from outside has the line endings its tests had.
  Chosen over the two other fixes. A `paragraphs(t)` builtin adds a name that only helps the LLM that
  remembers it, while `split(input, "\n\n")` is what Python and Rust habits write first (both day 10
  baselines did) and it now works. `split` treating `"\n"` in its separator as `\r?\n` would make one
  builtin's separator not mean its text, and would leave `\r` for `replace`, `ends_with`, `chars` and
  the rest. Normalising at the boundary fixes them all, costs nothing when the file has no `\r\n`, and
  breaks no program: `lines` already dropped the `\r`, and no AoC input means anything by it. Text
  literals keep what they spell: `"a\r\n"` is still four characters. What remains is the final newline:
  the last section is `"...\n"`, which `lines`, `grid`, `ints` and `words` ignore, and STDLIB.md says
  to `trim` first when blank lines trail. `pass/blank_line_sections.loc`, and `tools/sections.expect`
  (the `tools/` harness now copies `X_input.txt` beside `X.loc`; `.gitattributes` keeps its CRLF).

## Grid and Pos (AoC day 3, both implementations)

AoC is full of 2D character maps. Locus code wrote them as `lines(input).map(chars)` (a List of Lists
of one-character Texts, indexed `g[r][c]` with hand-written bounds checks) or as a Set of a `Point`
record of its own (day 3), with `plus`/`minus` helper defs and a loop to collect the `#` cells. Both were
long, and the Set was slow: day 3 part 2 took 37 ms against 2.6 ms for Claude's Rust, which indexes a
bool grid. The decisions:

- **One generic type, `Grid[T]`: rows × cols cells in one flat array, row by row.** A Grid of Text is
  what `grid(input)` reads; a Grid of Int or Bool (`grid(rows, cols, -1)`, `grid([[1, 2], [3, 4]])`)
  holds distances, heights or a visited mark with no second type. Cells are ordinary 16-byte values in
  both implementations (Go `GridObj{rows, cols, cells []Value}`, Rust `GridObj{rows, cols, cells:
  Vec<Value>}`), so there is no per-cell allocation (one-character ASCII Texts are shared in Go and
  inline in Rust), indexing is a multiply and an add, and the native tier sees one flat array. A byte
  grid would have been flatter still but needs a second type for numbers; this is the simpler layout.
  Grids have value semantics like every collection (copy on write).
- **A built-in record `Pos { r: Int, c: Int }`, with `+` and `-`.** A grid needs a position type that
  builtins can return (`positions`, `neighbors`), so one is built in, like `Pair`. Row and column, not
  x and y: they say which index is which, matching `rows`/`cols` and the order of lines, and avoid the
  x/y swap that is the most common grid bug. `+`/`-` work on Pos only, not on every record of Ints: the
  checker rule stays one line, and anyone writing grid code has Pos. Pos packs into the value (two
  small Ints, "Records without objects"), so building one allocates nothing and a Set of Pos hashes a
  word. A user type named `Pos` is an error whose fix says it is built in.
- **An Int scales a Pos: `k * p`, `p * k`, `p / k`, `p % k`, and `-p` negates (AoC day 7).** Day 7
  wrote `known[n] + known[n]` to double a position, a `half` def whose `requires` checked both fields
  even, and an `Eq` record of two Int fields instead of a Pos, all because a Pos could not be scaled.
  Each operator is the Int operator on both fields, so `p / 2` floors like `7 / 2` rather than aborting
  when a field is odd: one rule to learn, and what an LLM expects from `p / 2` given what `p.r / 2`
  does (an exact division, as day 7's, says so with `requires p % 2 == Pos(0, 0)`). `%` comes with `/`,
  as for Int. Overflow and division by zero abort as for Int. The Int goes on either side of `*` but
  only on the right of `/` and `%`. `Pos * Pos` is `E-TYPE-OPERAND` with the fix to write the fields
  out: componentwise products are rare, and a dot or cross product would be a guess. The checker waits
  while a side that could be the Pos is unknown, since a lambda's body is checked before its parameter
  is (`dirs.map(fn(d) => d * 3)`); one that stays unknown takes the old rule, both sides one number type.
  Both VMs run these through the generic `*`, `/`, `%` and negate instructions (a scaled Pos is rarer than
  a step), and the Rust native tier takes its slow path for them.
- **The API reads like a Map from Pos to cell, with the names LLMs already reach for.** `g[p]`,
  `get(g, p)`, `get_or(g, p, d)`, `contains(g, p)`, `for p, x in g` and `g[p] = x` are the Map forms
  with a Pos key, so nothing new is learned for them, and `get_or(g, p, ".")` is the bounds-safe read
  (out of range is a default, never a wrapped index). New names only where Maps have no word:
  `grid`, `rows`, `cols`, `positions`, `neighbors`, `neighbors8`. `count` and `positions` take either a
  value (`g.count("#")`, as Python's `count`) or a predicate (`g.count(_ == "#")`, as Locus's List
  `count`), so both habits work. Loops and `positions` go in reading order, and `neighbors` lists
  up, left, right, down (the same rule), so searches are deterministic.
- **`g[r][c]` is a type error with the fix `g[Pos(r, c)]`**, not a second syntax: a Grid row is not a
  List. `length(g)` names `rows`/`cols`; `in_bounds`, `width`, `height`, `neighbours`, `adjacent` and
  `find_all` get their Locus spelling. A ragged `grid(text)` aborts (`E-RT-ARG`) rather than padding.
- **Grid reads and Pos arithmetic are instructions when the checker proves the types.** Go has
  `GRID_AT`, `GRID_GET_OR`, `GRID_HAS` and `POS_ARITH`; Rust has one `Op::Grid` whose `GridFn` says
  which. A position written `Pos(r, c)` passes r and c as two Ints, so `g[Pos(r, c)]` builds no Pos,
  and Go reads a grid held in a local in place. As builtin calls through the generic `ADD`, the Grid
  version of day 3 part 2 took 56 ms in Go; with the instructions, 31.
  In Rust, four instructions with their own cases in `run` moved day 4 part 2 by 3% (layout, as in
  "Records without objects"); one case calling one out-of-line function left every other day level,
  at a cost of about 2 ms on the Grid version of day 3 part 2 (29.6 to 31.9 ms). `grid(text)` reads bytes once into a preallocated array: 0.10 ms for
  day 3's 141 × 141 input against 0.16 for `lines(input).map(chars)`.

Day 3 rewritten with the Grid (AoC2026 `locus/day03`) drops the `Point` type and the `trees` helper:
part 2 is `for Pair(a, b) in g.positions("#").pairs()` with `g.get_or(a + turn, ".") == "#"`. Release
times, median of 15 interleaved runs, old solution against Grid version: Go part 1 0.79 to 0.77 ms,
part 2 36.7 to 30.8 ms; Rust part 1 0.77 to 0.79 ms, part 2 37.4 to 31.9 ms. Claude's Rust is still
12x ahead on part 2: what is left is the dispatch of about 20 instructions per pair (constant loads and
repeated field reads among them), which is the native tier's job.

## Value semantics implementation

Collections carry a `frozen` flag. An unfrozen collection has exactly one owner (a var slot or an
unfrozen parent), so it is mutated in place. Any read that lets a value escape (load into another
binding, pass as an argument, read an element out) calls `share`, which sets the flag. A mutation
through a var first clones a frozen collection shallowly, which marks the children shared. The
compiler uses non-sharing loads (`LOAD_B`) only for builtins that read without retaining (`length`,
`contains`, `get`, indexing...). That keeps `seen.contains(p)` followed by `seen.add(p)` O(1).
A function's final expression is returned without sharing because its frame is dead.

**Read-only parameters (Go).** The flag is sticky: passing a var's collection to a def used to share
it, so the caller's next mutation copied it even after the callee had returned. Day 7 passed a growing
`Map[Text, Pos]` to `solve(rule, known)` on every step and then wrote `known[n] = p`, so every write
copied the map (`cloneShallow` 16% and GC 27% of part 1). Now a parameter the callee only reads is
*borrowed*: the caller loads the argument with `LOAD_B`, and the callee's slot holds the caller's
unfrozen object for the duration of the call. That is sound because a callee cannot mutate a parameter
(parameters are not `var`s), the caller cannot run while the callee does, and every read in the callee
that lets the value or a piece of it escape (`LOAD`, `MOVE`, element and field reads, captures) still
calls `share`, which marks the caller's object itself; the caller's next write then copies, as before.
What borrowing must exclude is a non-sharing escape. `borrow.go` decides it after codegen and fusion,
on each def's final bytecode: a parameter stays borrowed unless an instruction returns its slot
without sharing (`LOAD_MOVE`: `xs` as the body's last line, `return xs`), mutates it in place, passes
it to another def's parameter that is not borrowed, or is an instruction the analysis does not
classify (then every operand counts as an escaping slot, so a new instruction costs speed, never
correctness). Passing on is a fixed point over the defs: every parameter starts borrowed and the loop
clears the ones that cannot be, which handles recursion and mutual recursion. Codegen marks each
plain local passed to a def as `LOAD_ARG` (callee, parameter index), which the analysis rewrites to
`LOAD_B` or `LOAD`; it does so only when no later argument could change that var before the call (all
later arguments are `inlineable`, so `f(xs, do xs.push(1) ... end do)` still shares). A `-tags
locusverify` build checks on every return that no borrowed, still unfrozen argument is reachable from
the result. Rust needs none of this: its `Rc` counts are exact, so a reference that has been dropped
does not force a copy. `pass/borrowed_args.loc` pins the behaviour.

**Borrowed captures (Go, AoC 2026 day 9).** A lambda's captures were shared when its closure was built,
so a borrowed parameter or a `var` read inside `dirs.all(fn(d) => do ... cand[q] ... end do)` was frozen
by the capture, and the caller's next write copied it: day 9's `fits` borrowed a 140x140
`Grid[List[Text]]`, but its check lambda captured it, and every `cand[p] = keep` in `deduce` copied all
19,600 cells (part 1 1.5 s, `share` + `cloneShallow` 41% plus GC). A lambda whose body only reads, like
`filter(fn(s) => fits(...))`, cost nothing because it is compiled inline as a loop (no closure); a `do`
body is not inlined. Now a capture is a slot of the lambda's own frame, filled from the closure on entry,
so fused local reads (`cand[q]` as `INDEX_LL`) apply to it, and `borrow.go` decides each capture as it
does a parameter. The closure is built with `LOAD_ARG` (capture index) instead of `LOAD` only when it is
written in place as the function argument of a builtin that only calls it (`callsOnly`: `map`, `filter`,
`any`, `all`, `count`, `find`, `fold`, `scan`, `flat_map`, `sort_by`, `sort_by_desc`, `min_by`,
`max_by`, `bfs`; none keeps the function, none mutates its first argument) and no later argument can
change a captured var; any other closure (stored, returned, passed to a def or a user function value)
can outlive the call, so it still shares. Builtins that may keep a value (`push`, `get_or`, `repeat`,
`grid`...) are left out, since a closure kept there would carry an unfrozen capture. Day 9 part 1:
1.5 s to 0.29 s, about what rewriting `fits` as a `for` loop gave. `pass/borrowed_captures.loc` pins
value semantics around both kinds of closure; the `-tags locusverify` check covers lambdas' returns.

## Go VM performance notes

Profiling AoC day 4 (a 541k-step scan loop) showed the Go VM about 4x slower than CPython on the same
loop, so the compiler now emits fewer, larger instructions where the shape is common:

- Constructors without fields (`None`, `Stop`) are one shared constant, and `x == None` is a tag test.
  Constructors with up to two fields keep them inline, so `Some(x)` or a `Point` is one allocation.
- Conditions in `if`, `while` and guards compile to branches: comparisons fuse with their jump
  (`JMP_F_LT`), and `and`/`or`/`not` become jumps rather than Bool values.
- `if`, `match`, loops and `do` in statement position push no unit value to pop again.
- Patterns test a tag in one instruction (`JMP_NOT_TAG`), and copy fields straight into slots
  (`FIELD_STORE`). In `let` and `for`, a failed tag aborts in place (`CHECK_TAG`), with no jump around
  the failure on the hot path.
- `xs[i] = v` is one instruction (`SET_INDEX`); other mutations no longer allocate an argument slice.
  Jumps that land on a `JMP` go straight to its target.
- Text values carry their code-point count, so `length` is O(1) and ASCII text slices by byte.
- The 128 one-character ASCII texts are built once and shared. `chars` on a grid row used to box a new
  Go string per cell; every one-character ASCII result (`chars`, `slice`, `from_char_code`...) now
  comes from that table, through the `Text` constructor, so no producer can miss it.
- The CLI sets Go's GC target to 200% unless `GOGC` is set: AoC runs are short and allocation-heavy.

Day 4 part 2 went from 103 ms to 54 ms, day 3 part 2 from 135 ms to 118 ms. What remains is mostly
dispatch and GC scanning.

**16-byte values.** A `Value` was `{K Kind, N int64, O any}`: 32 bytes, three of its four words for
the kind and an interface. It is now `{p unsafe.Pointer, N int64}`. Every object a value points at
starts with a small header (`hdr`) holding its kind, the copy-on-write `frozen` flag and whether a
function is a builtin, so the old `any` type switches became one byte load. Bool, Int and Float point
at one shared header each and keep their bits in `N`, so `v.IsInt()` is a pointer comparison with no
load at all. Unit is the zero value (`p == nil`), so fresh slots and `Value{}` are Unit. Text keeps its
code-point count in `N` and its string in a small object (boxing a string in an `any` allocated the
same amount). Considered and rejected:
- Kind bits in the pointer's low bits or in `N`: Ints use all 64 bits of `N`, and tagged pointers need
  arithmetic the Go GC and `unsafe` rules only tolerate inside one allocation.
- A 24-byte `{p, N, K}`: no header load, but half again the memory traffic and GC scanning.
The `unsafe` use is limited to converting `p` to the object type its header names (`unsafe.Pointer`
rule 1); no pointer arithmetic, so the GC sees every reference. Code outside `value.go` reads data
values only through `tag()`, `field(i)`, `nfields()` and `ctor()`, which leaves room to store some of
them without an object (see Option below).

**Option without objects.** Day 4 stored `Some(color)` in a slot per residue class, one allocation
each, and builtins such as `get` and `find` returned a fresh `Some` or `None` object per call. Like
Rust's niche-packed `Option<char>`, an Option now borrows spare room in the value it holds:
- `None` is one shared object.
- `Some(x)` for a Unit, Bool, Int or Float points at a shared "Some of that kind" header and keeps
  `x`'s bits in `N`.
- `Some(x)` for any `x` that points at an object keeps that pointer and adds `1 << 56` to `N`. Objects
  use `N` only for Text's code-point count, so the top byte counts the `Some`s around the object, and
  `Some(Some(xs))` is free too.
- Only a `Some` around a `Some` of a scalar (or 255 deep) is an ordinary object.
`K()`, `tag()`, `field(i)`, `nfields()` and `ctor()` decode these, so pattern matching, `==`, hashing,
ordering, `show`, `?`, `unwrap` and the runtime type checks see one `Some` constructor as before. The
order (scalar sentinels, then packing) was chosen after the 16-byte layout because that layout's spare
`N` word on objects is what makes the packing possible. A tagged-pointer or extra-word design was not
needed. `share` may freeze a collection inside a packed `Some`; that only costs a copy if it is later
mutated through a var, which it cannot be without first being read out (and shared) anyway.

**Beating CPython on day 5.** A friend's Python solved day 5 part 2 (a breadth-first search over
every number a microwave's buttons reach, 79k button presses) in 11.7 ms; Locus took 26 ms. AoC
solutions should not be slower in the language built for them, so other people's solutions are now
timed beside ours (AoC2026 `TIMINGS.md`, "Other implementations"). A micro-benchmark showed plain
loops already beat CPython (3M iterations: 38 ms vs 64 ms) but a call cost 35 ns against Python's 28, and
a profile put a quarter of the time in allocation. The changes, each measured:
- **Higher-order builtins with a lambda written in place compile to loops** (`inline.go`): `map`,
  `filter`, `any`, `all`, `count` and `find` run the body in the caller's frame, so there is no
  closure, no re-entry into the VM and no frame per element. Bodies that could mean something
  different in the caller (assignment, a mutating builtin, `return`, `?`, `break`, a statement block)
  are not inlined. Chains of `map`/`filter` share one loop, but only when the bodies are pure (no
  effectful call, no `trace`, no nested lambda) and the chain ends in a sink that visits every
  element, so fusing cannot be observed: `xs.map(f).any(p)` still runs `f` on every element first.
  `fold` and `scan` with a two-parameter lambda written in place are sinks of the same loop: the
  accumulator is a local, set from the initial value after the source is evaluated, and `scan` appends
  each state to a List sized for n + 1 (2025 day 1: `scan` calling its lambda per element cost 0.06 to
  0.12 ms of 0.26 in the Rust native tier, which could only call the lambda through `call2`).
- **Cheaper calls**: builtins call lambdas without a heap-allocated argument slice (`call1`/`call2`),
  a def without `ensures` returns in one `RET_CHECK` instead of store/check/load/return, a jump to a
  return is the return, and a passing `requires` clause is one compare-and-jump to an out-of-line stub.
  1M calls: 35 ms to 21 ms (CPython: 28 ms).
- **Loops step at the bottom in one instruction** (`LIST_NEXT`, `RANGE_NEXT`): a List is walked by index
  with no iterator object, whatever the `for` pattern.
- **`match` dispatch**: a match on a `let` or parameter reads it in place, and one over three or more
  distinct constructors with plain fields is one `SWITCH_TAG` table jump instead of a test per arm.
- **Fewer and smaller allocations**: constructor values keep up to four fields inline (a Pair or
  `Some` of a record is one object of 32 to 48 bytes; it was 80), short Lists keep up to eight elements
  inline, short Texts from `str`, `to_base` and `++` are one allocation, and a record field whose type is
  known is read by index. The inline storage is reached with `unsafe.Add` inside the object's own
  allocation, which `-race`/checkptr builds accept.
- **Int keys** of Maps and Sets live in an open-addressing table (`inttable.go`) instead of a Go map
  keyed by a struct with a string; adding is one probe sequence.
Day 5 part 2: 26 ms to 9.1 ms (CPython 11.5 ms). Day 3 part 2: 84 ms to 74 ms. Day 4 part 1 was still
behind CPython (4.1 ms vs 3.25 ms): its time is spread over small allocations (`chars`, `enumerate`,
a fresh list per trial period) and dispatch. GC tuning (GOGC 100 to off) changed nothing measurable.

**Catching up on day 4.** Day 4 part 1 builds `chars(b).enumerate().filter(_.second != "?")` for 3,970
short barcodes, then tries periods; part 2 runs one 541k-step loop (`for Pair(i, c) in known`, a
`match color[slot]`, a store) and makes a `repeat(None, period)` List for each of 1,759 periods. Each
change was measured on its own (warm medians; the solution itself did not change):
- **`ip` and `base` in locals** of the dispatch loop; the frame still gets `ip` stored on every step,
  so stack traces and nested calls see it. Part 1 3.3 to 3.1 ms, part 2 2-3%. Dropping that store
  (saving `ip` only before calls) was tried: 1%, not worth stale lines in errors.
- **Fused instructions** (`fuse.go`), a peephole pass after codegen: an Int op or element read into
  a local (`MOD_LL; STORE` is `MOD_LLS`), `LOAD; STORE` (`MOVE`), `CONST; STORE`, the two
  `FIELD_STORE`s of a Pair, `LOAD; LOAD; JMP_F_EQ_T`, `LOAD; DATA Some`. Loop `MARK`s that no
  `break` or `continue` resets are dropped, and `xs[i] = v` with a local index skips pushing it
  (`SET_INDEX_L`). A sequence is fused only if no jump lands inside it; targets are renumbered.
  Part 2 24 to 20 ms.
- **List-free sources**: `chars(t)` and `enumerate(xs)` feeding an inlined `map`/`filter`/... chain
  are walked in place (`CHARS_NEXT` by byte offset; `enumerate` over a List or `chars`). The lambda's
  Pair parameter is never built for `.first`/`.second`; only a body that uses it whole, or a later
  stage it flows into, builds it. A body with a lambda inside keeps the builtin, since the lambda could
  capture the Pair's slot. Part 1 2.9 to 2.4 ms: the 20,000 Pairs `enumerate` built became 6,757.
- **Dead Lists are reused.** A List left in a `var` when its def returns, not frozen and not the
  result, can be reached by nothing: copy-on-write already relies on that rule to change it in place.
  The VM keeps up to eight such Lists and `repeat` takes one that is big enough; when none is, the
  new List gets twice the room of the one dropped, so a List that grows by one slot per call is
  reused after a few calls. Go's collector would only find these later, after touching fresh memory
  for every new List, where Rust or C would free and reuse them at once. Part 2 21 to 17.7 ms.
- **Inline fast paths**: `SOME_L` and `SET_INDEX_L` handle the common case (an object to pack the
  Some into; an unshared List and an Int index in range) without a call, and Int `+ - * / %` are small
  enough for Go to inline, with the failures and negative operands out of line. Part 2 17.7 to 15.3 ms.
- **Cold instructions leave `run`.** Go stops inlining callees that cost more than 20 into a function
  of more than 5,000 nodes, and the new handlers pushed `run` over: `share`, `push` and `listAt`
  became calls, and day 3 part 1 lost 20%. Instructions the AoC days rarely run (untyped arithmetic
  and comparisons, `with`, `?`, closures, contracts, text patterns) moved to `cold`, an ordinary
  call (about 2.5 ns more each). Day 3 part 2 72 to 64 ms, day 4 part 2 15 to 13 ms. Placement is
  sensitive: moving `CHECK_RET`, run once per call, to `cold` made day 4 part 1 2.3 ms to 5.1 ms in
  one build, and `LOAD_CAP` and list literals cost up to 10% in loops that use them, so they stay in
  `run`. After any change to `run`, time every day.
- **Loop steps carry their exit.** `LIST_NEXT` and `RANGE_NEXT` jump to an exit operand when done
  instead of falling through (the index slot is the list slot + 1, freeing an operand), so a `JMP` to
  a step becomes a copy of the step and a `match` arm's end loops back in one dispatch.
  `for Pair(a, b) in xs` is one `LIST_NEXT_PAIR` that binds both fields, and `for Pair(a, b) in
  xs.pairs()` steps at the bottom like other ranges. Part 2 13 to 10.4 ms; part 2's loop is 6
  dispatches per element, from 13.
Day 4 part 1: 4.2 ms to 2.1 ms (CPython 3.3 ms). Part 2: 25 ms to 10.5 ms. Day 3 part 2: 75 ms to
65 ms; day 5 part 2: 9.3 ms to 8.6 ms. nforrester's Rust, now built and timed here as whole processes,
takes 10 ms for day 4 against 24 ms for `locus run`: about 11 ms of each Locus run is process start
(`locus version` alone takes 10.9 ms here, against 7 ms for the whole of Rust's day 2).

### Start-up

Timed as `timings.ps1` does (a Stopwatch around the process from PowerShell), a whole `locus run` on
day 2 took 11.8 ms, of which the parts take 0.17 ms. A Go hello-world took 9.9 ms and a Rust one
about 7 ms, so most of the cost was Go itself, before `main`:

- **Go 1.22's `internal/poll` started Winsock in its `init`** (`WSAStartup` plus `WSAEnumProtocols`,
  1 to 2.4 ms by `GODEBUG=inittrace=1`), and every program that imports `os` paid it. Its runtime also
  loaded `ws2_32.dll` and `winmm.dll` at start. Go 1.25 defers both until the `net` package or a
  high-resolution timer needs them, so the Go implementation now requires Go 1.25 (`go.mod`; the
  `go` command switches to that toolchain by itself). Hello-world: 2.5 ms faster. The same build made
  day 3 part 2 65 to 60.5 ms; other parts are unchanged.
- **Builtin signatures parse on first use.** The `lang` package parsed all of `sigs.go`'s signature
  sources at init (3,800 allocations, 0.35 ms); `builtinSigs(name)` now parses one builtin's on the
  first call the checker types, so a program pays for the few dozen it uses. Init is 590 allocations.

Tried and dropped: stripping symbols (`-ldflags=-s -w`, 5.3 to 3.7 MB) and `GOMAXPROCS` 1 to 8 made
no measurable difference, and `GOGC` 100, 400 or off (with a memory limit) was no better than 200.

What is left of a day 2 run (9.3 ms) after `main` is about 0.75 ms: reading the source (0.15 ms, the
first file open), parsing (0.15), checking and compiling (0.23), reading the input (0.1) and the
first JSON line (0.05), mostly first-touch page faults in cold code. After `os.Exit` the process
takes 1.5 to 2.5 ms to be reaped, more with a bigger heap. The rest is Windows creating the process
and Go's runtime starting (still about 1.3 ms more than Rust's, for its threads, heap and DLLs).
So Locus stays about 2 ms behind a compiled Rust binary on a day whose parts take no time.

A second pass (both implementations) timed processes with a small spawning harness, which is steadier
than a PowerShell Stopwatch, and had each child print the performance counter at `main` and before it
exits. `locus version` (Go 7.0 ms, Rust 5.3) now costs the same as a hello-world in its own language
(Go 7.1, Rust 5.6): package init is under 0.1 ms. Go's runtime costs about 1 ms more than Rust's
before `main` and 0.6 ms more after `os.Exit`:

- **It loads `powrprof.dll` in every program** (`monitorSuspendResume` in `runtime/os_windows.go`,
  to wake timers after the machine sleeps), which brings in `RPCRT4`, `UMPDC` and `ucrtbase`. A Rust
  hello-world that loads it gets 0.55 ms slower to `main` and 0.1 ms slower to exit. Nothing in a
  program avoids it: Go 1.27.4 still does it (and was no faster), and `go build -overlay` refuses to
  replace a file of a toolchain that lives in the module cache, where the `go` command puts the one
  `go.mod` asks for. The rest of the gap is the runtime's threads and heap.
- No difference: `GOMAXPROCS=1` (fewer threads to tear down) and `TerminateProcess` instead of
  `ExitProcess`.

Our own part of a light day is about what Rust's is (Go day 2: read the source 0.10 ms, parse 0.15,
check and compile 0.23, read the input 0.09, parts and output 0.21). A file open costs 0.04 ms even
when warm, in both languages. Run twice in one process, parse and check take half as long the second
time; the first takes a fresh heap page (0.4 µs each here) or a cold code page about 300 times. The
one cheap win was the lexer, which both implementations had written the same way: it tried each of 37
punctuators in turn, moved through every byte with a line and column update, and grew its token list
from empty (182 KB allocated for day 7's 3.7 KB). It now matches punctuators by a switch, skips spans
without a newline in one step and sizes the token list from the source: day 7 lexes in 20 µs instead
of 56 (Go), and a whole `check` is 0.05 ms faster in each implementation. Not done: Go's first
`json.Marshal` costs 0.05 ms cold (0.025 even for a lone string and float), but matching its escaping
by hand would duplicate `encoding/json` for that.

### Fused reductions and first-call cost (AoC day 6)

`sum`, `product`, `min` and `max` of an inlined `map`/`filter` chain with pure lambdas now run in the
chain's loop (`inline.go`, `reduceSink`), with no List built: `dists.map(_[v]).max()` per light was
0.26 ms of day 6 part 1. `sum` and `product` add into an accumulator (Int `+` and `*` commute, overflow
included); `min` and `max` start from the first element and then keep the accumulator unless the next
is strictly better, in one Int compare instruction for Ints and the two-argument builtin otherwise, so
ties keep the earlier element as the one-argument builtin does. An empty chain calls the builtin on
an empty List, which fails with its own error.

A part's first call in a process cost about 1 ms more than a warm call on day 6 (Python: 0.3 ms). No
GC cycle ran and `GOGC=off` saved 0.4 ms, so it was fresh heap pages and cold caches, and it grew with
allocation. `--memprofile` shows it: the old day 6 part 1 allocated 4.7 MB (0.8 ms first-call gap),
the one using `empty_map([])` and many-start `bfs` 2.2 MB (0.36 ms). What remains is mostly map growth
(`bfs` results and the adjacency map). Pre-faulting the heap while compiling was not done: it would
move the cost into the whole run, which Rust already wins by start-up alone.

### Records without objects (AoC days 3 and 4, both implementations)

Day 3 part 2 probes a Set with a fresh `Point(r, c)` 426,000 times, and day 4 part 2 runs a 541,000-step
loop over `Pair(i, c)`s that fills a slot table with `Some(c)`. Both ran the same algorithm as Claude's
Rust 20x and 70x slower. Profiles put day 3's time in building the record (an allocation each) and
hashing it (Go: a Go map keyed by a struct holding a string), and day 4's in dispatch and value moves.
The changes, the same in both implementations:

- **Small constructors are stored in the value.** A constructor other than `Some` with two fields that
  are each a small Int or a one-character ASCII Text, or with one Int field, keeps them in the 16-byte
  value instead of an object, as `Some` already did:
  - Go: the value points at a header shared by all of the constructor's packed values of one layout
    (`hdr.packed`: the field count, and a flag per field that is a character; four headers made with the
    `CtorInfo`) and keeps the fields in `N`: two fields of 28 bits, an Int x of -2^27 to 2^27 - 1 as
    x + 2^27 and a character as its code, at `a << 28 | b`; or one Int field of -2^55 to 2^55 - 1. `N`
    stays below the `someStep` bit, so a `Some` still packs around it, and the packing keeps the fields'
    order, so values with one header compare by `N` alone. The builtin constructors (`Ok`, `Err`, `Pair`)
    that the compiler registers again per program share the builtins' headers, so a `Pair` from
    `enumerate` and one from `Pair(a, b)` look alike. The all-Int case is small enough for Go to inline
    into the VM; characters take a call.
  - Rust: two new variants among those that own no `Rc`: `Rec2(word, i32, i32)`, whose first word is the
    constructor id with a flag bit per field that is a character, and `Rec1(ctor, i64)`.
  - Characters are what day 4 needs: `chars(b).enumerate()` makes `Pair(Int, Text)`s, and its loop
    reads one per step. Other Texts (longer, empty, non-ASCII) keep the object.
  - Every constructor path (the `DATA` instruction, `with`, and the builtins' `pair`/`mkData` in Go,
    `Value::pair`/`Value::data` in Rust) packs when
    the fields allow, so equal values have one representation; outside the value code, fields are
    read only through `field`/`nfields` (Go) or `field`/`with_fields` (Rust).
  - Set and Map keys: Go's key index gives the first packed constructor it meets an `intTable` keyed by
    `N` (the one Int keys use), so a `Point` probe is a multiply and usually one cache line; Rust hashes
    `Rec2` as one word.
  Values outside the ranges get an object as before, so nothing changes for a program.
  `pass/small_records.loc` checks equality, keys, order, `with` and display on both sides of each limit.
  Day 3 part 2: Go 57 to 40 ms from this alone; day 4 part 1 (6,757 Pairs built) Go 1.85 to 1.69 ms.
- **Field reads of packed values in place.** Go's `FIELD_LL` and `FIELD_STORE` decode a packed record
  and unwrap a `Some` packed into its value's object without calling `field` (Go does not inline it):
  day 3 part 2 40 to 36 ms.
- **Rust writes whole values.** A handler that builds an Int as a tag byte and a payload word, followed
  by one that copies the register as 16 bytes, stalls the CPU's store forwarding (a load cannot take its
  bytes from two stores; about 12 cycles). `Value` is now `repr(u8)`, so the VM writes Int, Float and
  Bool results, and `Some` of a short Text (an SText's bytes with another tag), as one 16-byte store
  (`set_words`). `FieldAt` and `ListPairStep` write a packed field on their own path rather than through
  the merged arms, which built the value in a stack temporary the same way: with `Rec2` and the old
  `FieldAt`, day 3 was no faster than with an `Rc` per `Point`, and packing day 4's `Pair(i, c)` lost
  1.3 ms until `ListPairStep` stored the character whole (the next instruction, `Some(c)`, copies it).
  Day 4 part 2 12.6 to 11.2 ms, then to 10.0 ms with packed Pairs.
- **Short Text equality in two words** (Rust): an SText's bytes past its length are zero, so two are
  equal when their 15 bytes are, two overlapping 8-byte compares; the slice compare called `memcmp`.
  `JmpEqT`/`EqT` use it without the general `equal`. Day 3 part 1 0.85 to 0.72 ms.
- **`%` by a 32-bit divide** when both operands are in 0..2^32 (both): day 4 part 2's `i % period` is
  one divide per step, and a 64-bit one costs more. **`repeat` fills by bulk copies** (Go: doubling
  `copy`, one write-barrier check per copy instead of per element; Rust: plain stores for a value without
  an `Rc` instead of a clone call each).

Results (AoC2026 TIMINGS.md, release, median of 11 single runs, before and after; Go / Rust):

| Part | Go | Rust |
| --- | ---: | ---: |
| Day 3 part 1 | 0.76 to 0.77 ms | 0.89 to 0.76 ms |
| Day 3 part 2 | 58.9 to 36.6 ms | 52.2 to 37.7 ms |
| Day 4 part 1 | 2.15 to 1.96 ms | 1.79 to 1.68 ms |
| Day 4 part 2 | 10.5 to 9.6 ms | 12.6 to 10.0 ms |
| Day 5 part 2 | 8.34 to 8.26 ms | 6.10 to 5.58 ms |

Other parts are level within noise (Go's day 2 part 2, 0.054 to 0.060 ms on single cold runs, is level
in repeated ones). Claude's Rust still takes 2.6 and 0.16 ms on the two targets: what is left on both
days is dispatch. Day 3's pair loop is 12 instructions per pair at about 2.5 ns each and day 4's is 6
per step, with the list read a chain of dependent loads. Fewer, larger instructions or the native
tier are the next lever, not value layout.

Notes for the next change to the dispatch loops: in Go, any edit to `run` moves the other handlers'
code, and day 3 part 1 moved by 5% with handlers it does not run; in Rust, adding cases to `run` changed
which decoded operands stay in registers. Time every part of every day after such an edit.

### Text map keys (AoC day 7, both implementations)

Day 7 keys every Map by a location name of 1 to 6 capital letters, and most AoC days key something by
a name. In Go a Text key went to the key index's generic `map[hkey]int`, whose hash covers a 4-field
struct (kind, a 32-bit field, an Int and the string): 14% of day 7 part 2 was that hash and 30% Map
get and set. Rust already keeps texts of up to 14 bytes inside the Value (`SText`) but hashed them
byte by byte, one multiply per byte.

- **Go: short texts are words.** A text of up to 7 bytes is keyed in its own `intTable` (the one Int
  keys use) by `shortKey`: its bytes, first byte lowest, under its length in the top byte, read with
  two overlapping 4-byte loads. The word is the text, so equal texts share a key however they were
  built (a literal, `split`, `slice`, `++`, a text pattern) and different ones never do, NUL bytes
  included. Longer texts go to a `map[string]int`, Go's string-keyed fast path. `table` stays small
  enough to inline, so Int and packed-record keys run exactly as before; texts are checked after it.
- **Rust: an SText hashes as its two words.** A SmallStr is 15 bytes whose bytes past its length are
  zero, so its two overlapping 8-byte words (the ones `==` already compares) are the whole text:
  `mix(w0 * K ^ w7)`. `key_eq` compares two STexts before its other cases. Long Texts keep the byte
  loop; no day has a key longer than 14 bytes yet.

Measured and not taken: one `map[string]int` for every Go text (no packing) is 5.9 ms on a Text-keyed
microbenchmark (3000 names, 180,000 gets and sets) against 5.1 ms packed, and day 7 part 2 10.3 against
9.8 ms warm. Caching the hash in the Text object helps neither: Go's map cannot take a precomputed hash,
a word more on every `textObj` costs every Text built, and Rust's short texts have no object to keep it
in. Interning texts would move the hash to every text read from the input, which is where day 7's keys
come from. Insertion order, value semantics, equality and `show` are untouched: only the index from a
key to its position changed. `pass/text_keys.loc` finds texts built at run time with literals at every
length around both limits (7 and 14 bytes), with non-ASCII text, NUL bytes, removal and copies.

| Warm (`--repeat`), release | Go | Rust |
|---|---|---|
| Microbenchmark, Text keys (Int keys) | 11.0 to 5.1 ms (4.4) | 5.7 to 4.6 ms (3.2) |
| Day 7 part 1 | 1.66 to 1.35 ms | 1.25 to 1.10 ms |
| Day 7 part 2 | 12.0 to 9.8 ms | 8.06 to 7.35 ms |

In fresh runs (`timings.ps1`, 11 runs, release) day 7 is 1.97 / 13.89 to 1.63 / 11.38 ms in Go and
1.59 / 9.95 to 1.53 / 9.81 ms in Rust, where compiling to native code dominates part 2. Every other day
is level in both, warm A/B and fresh.

### Composite map keys (AoC 2026 day 10, Go)

Day 10 part 2's A* keeps a Map from each joint state, a `List[Int]` of robot cells, to its best cost.
Go keyed every value that is not an Int, a packed record or a Text by `encode`, which wrote the value
out as text with `fmt.Fprintf` (`%d:%d` per Int), then used that string as a Go map key. `encode` was
29% of part 2's profile, most of it `fmt`.

- **Go: a structural hash, confirmed by structural equality.** `keyHash` folds a value's parts into
  64 bits (Int elements as they are, Texts through `hash/maphash`, Sets and Maps as a sum of their
  members' mixed hashes, so order does not matter). `hashTable` maps that hash to the key's position
  in the Map's or Set's key slice (an `intTable`), and a hit is confirmed with `keyEq` against the
  stored key, so `get` and `getOrPut` take that slice. Keys whose hashes collide are kept apart in
  `clash`. `keyEq` is the equality `encode` gave: structural, Floats by their bits (NaN finds NaN,
  -0.0 is not 0.0), an Int never a Frac. The table hangs off `keyIndex` by a pointer, allocated with
  the first such key, because an inline one made every Map 64 bytes bigger and Map-heavy days slower.
- **Rust already did this.** `key_hash` and `key_eq` (value.rs) hash and compare structurally into an
  open-addressing `KeyIndex`; nothing is formatted. It was not changed.

Day 10 part 2, release, warm, interleaved medians: 1412 to 681 ms (both modes about 0.48 of before).
`pass/composite_keys.loc` pins List, record, Option, Set and Map keys, element order, removal,
compaction and copies; `TestHashClash` gives every key one hash to exercise `clash`.

The change moved code. `(*VM).run` started at 32 mod 64 instead of on a 64-byte boundary, and with
the same instructions days 3 and 9 ran 2-5% slower. A throwaway build that shifted it back made them
level again, so `layoutPad` at the end of value.go keeps `run` on the boundary. Check
`go tool nm bin\go\locus.exe` for `lang.(*VM).run` after changing the package. Linking with
`-funcalign=64` keeps every function aligned instead: days 3 and 9 ran 1-2% faster than before, but
day 7 default mode ran 6% slower in its linear solver, whose code is unchanged, so it was not taken.
On the branch alone, day 7 parts 1-2 stayed 0-3% slower and day 5 part 2 2.5-4% slower, while Go
benchmarks of `get`/`getOrPut` on the same Text and Int keys ran level against the old source. Merged
into main with `shortest` and the other day 10 changes, which add code but leave the key path as it
was, both days are level against the old binary (within 1%, interleaved in the same session in which
the branch's binary was still 2-5% slower), and `run` is still on the boundary. So it was code
placement, not the key path, and there is nothing to fix.

### `slice` of a Text (AoC 2025 day 2, both implementations)

Brute-forcing 2025 day 2 slices 2.8M short texts per part: part 1 compares `slice(s, 0, n / 2)` with
`slice(s, n / 2, n)`, part 2 tests `contains(slice(s ++ s, 1, -1), s)`, where `s ++ s` is a long Text
(16 to 20 bytes) for 8 to 10 digit IDs. `slice` was a plain builtin call in both. Its cost was the
result's allocation (Go: a `textObj` each, most of `slice`'s fifth of part 2) and, in Rust, the generic
`h_callb` (argument moves, kind checks, `text_len`).

- **Go: the result's object comes from `subText`'s slab,** as text-pattern captures' do: one allocation
  per 64 results; the bytes stay the sliced string's (a live result keeps its block alive).
- **Rust native tier: a short ASCII Text is cut inline.** Its two words with the tag and length cleared,
  as one i128, shift down by 8 x start, then up and back down by 8 x (14 - length) to clear the bytes
  past the end; the bounds clamp with `smin`/`smax` as `clamp_slice` does. ASCII is one test of the words
  against 0x80 in every byte (the bytes past the length are zero).
- **Any other Text with Int bounds goes to `h_slice_t`,** which reads the register in place: an ASCII
  Text (a long one whose code-point count is its byte count) is cut by bytes, and a long result from a
  temporary nobody else holds (TAKE and `Rc::get_mut`) is that Text's own buffer cut down, so
  `slice(s ++ s, 1, -1)` allocates nothing past the `++`. A non-ASCII Text or a List returns MISS and
  takes `h_callb`.

| Brute force, warm (`--repeat`), release | Go | Rust native |
|---|---|---|
| Part 1 (`slice` halves, `==`) | 225 to 177 ms | 211 to 129 ms |
| Part 2 (`contains(slice(s ++ s, 1, -1), s)`) | 271 to 230 ms | 254 to 195 ms |

In Rust, the helper alone took part 2 to 218 ms, the inline short case to 206, reusing the temporary to
195. No solved day slices a Text (2026 day 8 slices Lists), and every day of both years is level head to
head with the previous build, fresh runs. `pass/text_slice_release.loc` covers bounds from either end,
crossed and out of range; results of 0, 1, 14 and 15+ bytes; a shared long Text left unchanged; a var
sliced into itself; code points; and Lists.

### Constant literals and do-block lambdas (AoC 2026 day 9, both implementations)

Day 9's natural solution calls `links(s)`, a `match` whose arms are `[Pos(-1, 0), Pos(1, 0)]` and the
like, about a million times, and checks a cell's neighbours with `dirs.all(fn(d) => do let q = p + d
... end do)`. Both cost more than the work they stand for.

- **Constant literals are built once.** A List, record or constructor literal whose parts are all
  literals (Int, Float, Text, Bool, and such literals nested) is built when its def is compiled and
  kept as a constant; every evaluation loads that one value (`constfold.go`, `const_value` in
  `codegen.rs`). Value semantics make the sharing invisible: Go freezes the List, so a change copies
  it first, and Rust's constant holds a reference, so the List is never unique and `Rc::make_mut`
  copies. Not folded: an empty List (`var xs = []` must start a List of its own, which the first `push`
  would otherwise copy), `Some`/`None`/`Ok`/`Err` (left to the instructions that note where a `None`
  or `Err` came from), and anything with a name, call or operator in it. Go checks the annotated scalar
  field types it checks at run time, and leaves a literal that would fail them to `DATA`.
- **A `do` block of `let`s and then an expression inlines** like a one-expression lambda body: `let
  name = x` (no `var`, no pattern) binds a local of the caller's frame in a scope of its own, which
  nothing else can see or change, so the body means the same in the caller's loop. Anything else in a
  block (an assignment, a `var`, a pattern `let`, a statement before the end that is not a `let`)
  keeps the builtin and its closure.
- **Go: a Text literal pattern compares with `JMP_F_EQ_T`**, as Rust's `JmpEqT`, instead of `JMP_F_EQ`,
  whose generic equality sits outside the VM's main loop; a one-character Text is a shared value, so
  the compare is one pointer test. Day 9 part 1: 191 to 170 ms in Go.

| AoC 2026 day 9, release, median of 10 | Go part 1 | Go part 2 | Rust part 1 | Rust part 2 |
|---|---|---|---|---|
| Before | 289 ms | 89 | 92 | 25 |
| Constant literals and do-block lambdas | 193 | 82 | 68 | 23 |
| With the native tier's `contains` and inlined defs (DESIGN.md "Native tier") | 193 | 82 | 41 | 20 |
| With the Text jump in Go | 170 | 79 | 41 | 20 |

### Heaps (AoC 2026 day 12, both implementations)

Day 12 runs a hand-written Dijkstra (`let Pair(du, u) = heap.pop()`, Int priorities and Int values).
In the Rust tier, push and pop were 54% of the run: a generic call into the Mut builtin, a generic
`compare` per sift step, swaps in two parallel Vecs, and a Pair built per pop that, with priorities
past 32 bits, was a boxed record. Day 12 needs a `dijkstra` builtin too, but hand-written searches
stay common, so the Heap is fast on its own.

- **Pop order is pinned.** Both implementations run the same binary-heap steps: push appends and sifts
  up while the new priority is strictly less than its parent's; pop moves the last entry to the root
  and swaps it with its least child while that child is strictly less, the left one when the two
  children tie. Entries with equal priorities therefore leave in one fixed order (not
  first-in-first-out), the same in every run and both implementations; `pass/heap_order.loc` pins it
  for Int, Text, Float and Pair priorities and for pushes between pops. The changes below keep every comparison, so the order did not move.
- **Entries in one array, Int priorities compared as Ints.** A Heap holds `(priority, value)` pairs in
  one Vec (Go: slice) and counts its priorities that are not Ints. While that count is 0, push and pop
  compare raw Ints, and the moving entry is held aside while the entries it passes move into its place
  (one write a step, as std's `BinaryHeap` does with its `Hole`; Go writes the slice the same way).
  Other priorities take the generic `compare`, which reports a mismatch as before.
- **`let Pair(p, v) = h.pop()` builds no Pair.** When h is a var holding a Heap, pop is the builtin and
  p and v are names or `_`, codegen emits one instruction (Rust `Op::HeapPop`, Go `HEAP_POP`) that
  writes both names. Go shares both, as the field reads it replaces did. `h.pop()` anywhere else still
  returns a Pair.
- **Rust native tier: no frame decoding.** `h.push(p, x)` passes the root register's address and the
  words of p and x to `h_heap_push`, and `HeapPop` passes three register addresses to `h_heap_pop`;
  each calls the Heap code directly and reports an error as `h_callb` does. `length` and `is_empty` of
  what the checker proved a Heap compile to the internal builtins `__heap_length` and
  `__heap_is_empty`, which native code answers by reading the Vec's length (`HeapObj` is `repr(C)`
  with the Vec first; the layout probe finds the offset): 4.5 ms of day 12's 58. Testing for a Heap
  inside a List's `length` instead, even only on its slow path, changed Cranelift's register
  allocation in day 9's two largest functions, which call `length` on Lists, and made that day 2-3%
  slower; with the separate builtins, every day without a Heap compiles to the same machine code.

## Rust implementation

`impl/rust/` is a second implementation of the whole language: front end, checker, bytecode VM,
standard library and the query tools, behind the same CLI. It passes the conformance suite and every
AoC day, and a differential run (every conformance and AoC program's `test --json` output, and
22,240 `query`/`view`/`rename` commands over every identifier) found no difference from Go in codes,
spans, fixes, messages or stack traces. Rust has the native tier (below).

**Both implementations take every change (decided 2026-12-07).** Go used to take language changes
first while Rust followed. Now each change lands in both in the same commit, judged by one suite. The
spec stays the reference: porting a change is a second, independent reading of it, and wherever the two
readings differ the spec was unclear. The port already found two such gaps (Float display, and map order
after `remove`), and both were settled in the spec. These choices are decided for an LLM writing Locus,
as the language's first user, not by whichever implementation happened to behave one way. The cost is
writing each change twice, which matters less than an LLM reading a spec that says one thing while
either binary does another. Its only dependencies are the Cranelift crates of that tier.

| Go (`internal/lang`) | Rust (`src/`) |
| --- | --- |
| `lexer.go`, `parser.go`, `ast.go`, `hints.go` | `lexer.rs`, `parser.rs`, `ast.rs`, `hints.rs` |
| `types.go`, `sigs.go`, `check.go` | `types.rs`, `sigs.rs`, `check.rs` |
| `compiler.go` (registration, diagnostics, codegen), `inline.go`, `fuse.go` | `compiler.rs`, `codegen.rs` |
| `bytecode.go`, `vm.go`, `value.go`, `builtins.go`, `inttable.go` | `bytecode.rs`, `vm.rs`, `value.rs`, `builtins.rs` |
| `index.go`, `internal/tools` | `tools.rs` |
| `borrow.go` (no counterpart) | `moves.rs` (no counterpart; see "Moving a local at its last read") |

- **Same front end, ported rather than redesigned.** Diagnostics are part of the contract (codes, and
  `fix` text that conformance checks), so the checker and the codegen checks follow Go's algorithms
  closely: the same unification, the same pending-check queue, the same overload choice, the same order
  of resolution. Rust differences are in representation: types live in an arena indexed by `Ty`, every
  expression has an id that indexes the checker's type table, and pending checks are an enum of tasks
  instead of closures.
- **A register VM instead of a stack VM.** Locals and temporaries are registers of the frame, so an
  instruction names its operands and destination (`AddI dst a b`, `JmpCmpIK op a k t`) and a local is
  read in place with no load. Go needed fused instructions (`fuse.go`, `MOD_LLS`, `LOAD; STORE`) to get
  the same effect from a stack machine; the register form has it by construction, so there is no
  peephole pass beyond jump threading. A callee's frame starts at the arguments its caller put at the
  top of its own registers, so a call copies nothing. Calls between Locus functions use an explicit
  frame stack (recursion depth is `max_depth`, not the native stack); builtins that call back into
  Locus (`map` with a function value, `sort_by`, `bfs`) run a nested dispatch loop, on a thread with a
  1 GB stack reservation for deep recursion through them.
- **Copy-on-write by reference count.** Collections are `Rc`s and a mutation through a var calls
  `Rc::make_mut`, which copies only when the count says the collection is shared. Go's `frozen` flag and
  `share` calls are not needed, and the count is exact (Go's flag stays set after the other holder dies).
  The price is that a stale reference costs a copy, so instructions *move* values out of temporaries:
  an operand register with the `TAKE` bit set is a temporary that dies with that use. Loop sources and
  match scrutinees that could hold a collection are cleared when the loop or match ends.
- **Moving a local at its last read (decided 2026-12-11, Rust only).** Codegen gave `TAKE` only to
  temporaries, so a local passed to a call was cloned into it and reached the callee shared: AoC 2026 day
  11's `spans.sort_by(_.lo)` and `undone.flat_map(...)` copied their input's Vec although the local was
  never read again (`Vec::clone` under `seq_into` was 4-5% of part 2). Now codegen records each read of
  a local holding a collection (List, Map, Set, Heap or Grid, or a type variable) that hands it on: a
  `Move` into another register (a def's or function value's argument, or another local, as in
  `var todo = moves`), a `CallB` operand, or a mutating builtin's argument after the first, as in
  `rows.push(row)`. `moves.rs` sets `TAKE` on it once the
  proto's code is final, when a backward liveness pass over the registers finds the register dead after
  that instruction on every path: not read again before a write, in this loop iteration or the next
  (a loop step writes its variables only on its back edge, so a loop variable is dead there). The pass
  works on registers, not names, so shadowing needs no special case. A closure copies its captures into
  registers when it is built, so one built later is a later read and one built earlier holds its own
  reference. A register read twice by one instruction is moved by neither read. `requires` and `ensures`
  failures print the arguments, so those instructions read every parameter register: a def with
  `ensures` keeps its parameters to the end (`tools/moved_args.expect`). Errors and stack traces are
  otherwise unchanged, since a moved value is the one the callee reports and traces show no values.
  Only reads that can save a copy move. Anything but a collection (a `Pos`, a record, a Text) is never
  copied on write, so moving it only adds a store. Two reads keep the local:
  - a loop's source, which is only read;
  - a return, where the frame drops the local anyway.
  A List, record or constructor built from a local does take it. A List's element can then change in
  place (`rows[0].push(x)`). A record field can't, but the record holding the only reference frees it
  with the record.
  The first version moved loop sources, returns and Pos or record values, and missed `var x = local`.
  Day 9 part 2 lost 4-5% on the native tier:
  - its list of moves reached `propagate` unshared, but `var todo = moves` shared it again;
  - so the first `pop` still copied it, and the list's 100k records were then freed somewhere else;
  - `cells` was moved into `for c in cells` on every step.
  Day 9 part 2 also swings by about 2% with when its Grids are freed: moving `off` and `ends` into
  `State(...)` once makes it 2% faster. Builds of identical source differ by up to 2.5% on such days,
  so compare them interleaved, with a second build of the baseline as a control, and with both parts
  in one process as `timings.ps1` runs them.
  Day 11 part 2, native tier: 76 to 64 ms median over 21 interleaved rounds; the VM 280 to 269 ms.
  Go needs no counterpart: its builtins that only read a collection (`map`, `filter`, `flat_map`,
  `sort_by`...) are borrowed, loaded with `LOAD_B`, and walk the List's slice in place, so passing a local
  costs no copy of the input there; what they copy is their own result. A def's read-only parameters are
  borrowed too (see "Read-only parameters"). What a move could still save in Go is a builtin reusing a
  dead input's slice (sorting it in place), which needs the builtin to know its argument is owned, and
  `LOAD_B` passes unfrozen values that are still owned by a var. `pass/moved_locals.loc` and
  `pass/moved_locals_release.loc` pin value semantics around moved locals.
- **16-byte values.** `Value` is a `repr(u8)` enum: Unit, Bool, Int, Float, Text of up to 14 bytes,
  constructors without fields, builtins, `Some` of an Int or short Text, and constructors of one or two
  small Ints (`Rec1`, `Rec2`; see "Records without objects") are stored inline (no allocation; the
  `Some`s are Go's packed `Some`, chosen for AoC day 4's slot tables); Text, collections, ranges, records and
  closures are `Rc`s. The variants that own nothing come first, so one tag comparison decides whether a
  register write needs a drop and whether a copy needs a reference count. Rust otherwise calls the
  enum's out-of-line drop glue on every register write; skipping it (with `panic = "abort"`, which
  removes the unwinding bookkeeping) took the plain loop benchmark from 239 to 174 ms.
- **Maps and Sets** keep keys in insertion order in a Vec with an open-addressing index beside it, and
  `remove` leaves a tombstone, as Go's does (see "Maps keep insertion order after `remove`"). Keys
  compare structurally with Floats by their bits, like Go's.
- **A small-object allocator** (`alloc.rs`): per-thread free lists in 16-byte classes up to 256 bytes,
  carved from 256 KB chunks. The Windows heap took about 55 ns to allocate and free a `Some`; this takes
  a few. Freed blocks are reused but never returned to the system, which suits a process that runs one
  program. mimalloc was tried first: it helped less on these benchmarks and its C build adds 19 s to a
  clean build. Blocks from 256 bytes to 4 MB are rounded to a size class (four per power of two) and a
  freed one is kept for reuse while the kept ones total at most 32 MB: the process heap decommits a
  freed block of that size, so a 73 KB List of 4577 lines page-faulted back in each time it was built
  (2025 day 1: `lines` plus `map` 0.155 to 0.100 ms from this alone).
- **Inlined higher-order builtins** (`inline_ho` in `codegen.rs`) are Go's `inline.go` on registers:
  the same rules for what is inlined and fused, so the same programs produce the same errors and stack
  traces.
- **Runtime kind checks only where the checker cannot see.** Go checks the kinds of Int, Float, Bool and
  Text parameters, results and fields at run time, although the checker proves them, as defence in
  depth. Rust checks parameter kinds where the CLI calls `part1`, `part2` or `main` (the one call the
  checker does not see) and trusts the checker elsewhere; a typed instruction that meets the wrong kind
  still fails with `E-RT-TYPE` rather than misbehaving.
- **Build and test cost.** One crate, the release profile with incremental compilation, 16 codegen
  units: a clean release build took 3.9 s here before the native tier's Cranelift crates (80 s with
  them, once), an edit to the VM or checker 1.3 to 2.0 s, and
  `cargo test --release` after that edit 2.8 s more (it compiles the crate once more in test mode and
  runs the suite in-process, plus a rename of every symbol of every program and back). Go: 0.95 s to
  build after an edit, 2.2 s for its tests. A workspace split was not needed at this size, full LTO with
  one codegen unit was no faster on any AoC day, and `scripts\build.ps1 -Impl rust` (fmt check, build,
  clippy with warnings as errors, tests) takes 10 s after an edit against Go's 6 to 9 s.
- **Profiling: a sampler outside the binary, line tables in the release build (decided 2026-12-11).** Go
  has `--cpuprofile` from its runtime; Rust has nothing built in, and a flag would mean a sampling thread
  and a symbolizer inside `locus.exe`. `scripts\profile.ps1` (`sampler.py`, Python's `ctypes` over
  dbghelp) does it from outside with no admin rights: it starts the program suspended, so no early
  milliseconds are lost, and every millisecond suspends each thread that used CPU, copies its registers
  and up to 64 KB of stack, resumes it (33 µs stopped, median), then walks the copy with `StackWalk64`
  while the thread runs on: about 770 samples a second of one busy thread. Cranelift code has no unwind
  tables, so a frame outside any image is walked through by `rbp` until a return lands in an image again:
  the helpers native code calls and the VM frames that entered it both resolve. A `debug = false` pdb has
  only public symbols, and identical-code folding gives one body several of them, so names come out wrong;
  the release profile has `debug = "line-tables-only"` and `build.ps1` keeps `locus.pdb` beside the exe.
  Line tables change the code a little (`.text` 512 bytes longer), not its speed: interleaved against a
  `debug = false` build of the same source, AoC 2026 days 5, 7 and 9 are within 1% and days 10-11 level or
  faster (day 11 part 2 median 126 against 134 ms). It found the AoC 2026 day 11 findings (PLAN.md) in
  minutes.

### Native tier

`locus run --release` in the Rust implementation compiles hot functions to machine code with Cranelift
(`impl/rust/src/native.rs`); `check`, `test` and `--no-native` stay in the VM. The decisions:

- **The register bytecode is the input, one proto at a time.** No second front end: each instruction
  becomes a few lines of Cranelift IR, so native code has the VM's semantics by construction.
- **Common cases inline, everything else through the VM's own handler.** An instruction whose operands
  are the usual kinds (Ints, Bools, Floats, short Texts, packed records, Lists, Grids, `Pos`) runs
  inline: arithmetic with its overflow branch, comparisons and branches, List and Grid reads with their
  bounds checks, `Pos` `+`, `-`, `*`, negation and `==`, field reads of packed records, `Some`, small
  constructors, unique-List and Grid writes, appends, `push` and `pop`, loop steps (also over a Grid),
  captured values, builtin calls (through a thin call, not the VM).
  A record with an object (a field past 32 bits, a long Text, a List...) is read inline too: `Fields` is
  `repr(u8)`, so its variant and its inline array or Vec sit at offsets `probe` finds; an Int field is
  two loads and anything else a load and an inline reference count increment. Its constructor, when the
  fields do not pack, is one direct call (`h_data_obj`), not `Vm::step` (AoC 2026 day 11's `Span`s near
  1e13: part 2 123 to 103 ms; day 9 part 2 10.6 to 9.3 ms). The Int field read, and the constructor's
  call, are cold blocks at the function's end, the Int read with a slow path of its own: in line with
  the packed path, or sharing its slow path, they cost day 3's loop of packed `Pos` reads 1-2% through
  register allocation alone (split critical edges in line, and `0xFF` held in a callee-saved register
  for a loaded tag's `and`, which a byte load avoids). Check a change there in the `LOCUS_NATIVE_ASM`
  output, not just the IR.
  Objects whose layout Rust does not fix (Maps, Sets) go through small runtime
  helpers rather than `Vm::step`: a field of anything else that has fields (any value, cloned), a Map's
  `m[k]` (with its default) and a List's, `m[k] = v` and `m[k] op= x` (the VM's `set_index`, so
  copy-on-write is the VM's), `for` over a Map's keys or entries and a Set's elements (compacting holes at
  step 0, as the VM), Pair patterns in `for Pair(a, b) in xs` over records with objects, list literals,
  empty Lists from `map`/`filter`, constructors of more than two fields, text patterns, and `to_int` of a
  short Text of digits (14 cannot overflow; anything else is the builtin). A text pattern of one literal
  of up to 7 bytes then one name, on a short Text, runs inline: the capture is the text's words shifted
  down by the literal's length, which works because a short Text's bytes past its length are zero (day 1
  of 2025, `"L" ++ n -> -to_int(n)` per line: 0.40 to 0.20 ms a part). `++` of two short Texts whose
  bytes fit one runs inline the same way: b's words shifted up past a's bytes, or'd in; a longer result
  calls the VM's concatenation directly, which cannot fail, instead of `Vm::step` (2025 day 2 by brute
  force, `contains(slice(s ++ s, 1, -1), s)` per ID: part 2 284 to 254 ms). `slice` of a Text with Int
  bounds cuts a short ASCII Text inline the same way and gives other Texts to a direct helper ("`slice`
  of a Text" below). Each helper is the one call
  the instruction already made (to `Vm::step`) and runs the VM's handler itself for any other case, so
  errors stay the VM's. Two rules came from measuring: a second call on a cold path in a loop body costs
  the hot path (Cranelift's register allocator weighs by loop depth, not by how often a block runs: day 4's
  loop over packed values got 3% slower), and a slow path of a lowering that hot loops use for packed
  values keeps its exact shape (a value-returning call there cost day 3's loop of `Pos` reads 2%), so
  `SetIndex`, `IterStep`, `ListPairStep` and Int field reads only point their slow path at a helper with
  `Vm::step`'s protocol. A helper that returns the value is faster (26 against 30 ns a read of a Map
  field in a loop), so other field reads, `Index` and `Mut` use that form. Comparing two Bools or two
  Ints the analysis knows is a plain compare. Anything else, and every failure (overflow, a bound, a
  wrong kind), takes a slow path that runs the VM's handler for that one instruction (`Vm::step`) on the
  frame's spill area. So every function compiles, and errors are the VM's: same codes, messages and
  traces (each native frame adds its line on the way out). A differential run over every conformance
  and AoC program (`test --json` with every function native against the VM, and `run` of each day)
  finds no difference.
- **Registers: a spill area always current, machine registers where the kind is known.** Every
  register has a 16-byte place in the frame's spill area, written on every write, so a slow path's
  handler reads and writes it in place with no spilling. Where a forward analysis proves a register an
  Int, Bool or Float, a Cranelift variable also holds its payload and reads use that (loop counters,
  indexes, totals, the fields read out of a `Pos`). The analysis starts from what the checker proved:
  codegen records each instruction whose result the checker typed Int, Float or Bool
  (`Proto::dst_kinds`; the VM ignores it), and a def's parameters have their declared kinds. A first
  version kept each register in one place for the whole function (a variable when it held one scalar
  kind everywhere it was live); codegen reuses registers across kinds, so day 3's temporaries stayed in
  memory, and making every register a variable instead doubled compile time (phis and register
  pressure across every slow path). The analysis also drops type checks and reference-count traffic it
  proves unneeded, and each register's place is an alias region of its own, so Cranelift forwards a
  stored value to a later read of the same register.
- **Native frames are real native frames.** A compiled function calls another through a table of code
  addresses (filled as functions compile), and the VM through `Vm::step`. Recursion depth counts native
  frames with the VM's (E-RT-DEPTH at the same call), and below a stack limit calls go through the VM, so
  deep recursion behaves as before. Values keep the VM's ownership: a copy increments a reference count,
  an overwrite releases the old value, and a return releases every register.
- **Small defs are lowered into their callers** (`inline_def`). A def of at most 64 instructions that
  calls nothing (no def, builtin or function value) and has no loop is compiled in place at each call,
  within 640 such instructions per function: its instructions are lowered with `Lower`'s per-proto state (proto, registers, blocks,
  exits) swapped for its own, on a spill area of its own in the caller's frame, so a slow path runs the
  VM's handler on its registers and an error adds its frame and then the caller's, as a native call
  does. The check of a call's depth stays (when it fails, the VM makes the call), but the callee calls
  nothing and needs no native stack, so the depth is not counted up and down and the stack limit is not
  read; a callee register that never holds an object is emptied once, at the function's entry, rather
  than at each call, and an argument that holds no object is not emptied after it moves. Day 9's
  `back(k)`, `1 << ((k + 2) % 4)` called 8 times a cell, went from 16% to 6% of part 1. A native call costs
  about 7 ns: 3M calls of day 9's `ek` went from 64 to 44 ms (its arithmetic written in place takes
  about 30). Day 9 itself gained little, since its calls were a small part of its time. A def that
  calls builtins spends its time in them, and lowering it again costs compile time that a short part
  waits for: day 5's `press` (30 instructions, mostly builtin calls) in its `bfs` lambda took that
  lambda's compile from 0.5 to 1.6 ms and part 2 from 4.3 to 4.8 ms, so such defs keep their calls.
- **`Range` and a full List's `Append`** run natively (a helper builds the Range; a full List grows
  in place through `h_grow`, as `push` does) instead of through the VM.
- **A release is inline unless it frees.** An overwrite or a return releases what a register held: a
  reference count above one is decremented in place (what `Rc::drop` does when others remain), and only
  the last reference calls the runtime to free the object. Every release of a collection had been a
  call, 7% of day 9 part 1. Freeing a List (its last reference) drops only the elements that hold an
  object, in a loop that does not dispatch on each element's kind, then frees the buffer: day 4 part 2
  builds and frees 1.5 million elements in `repeat(None, period)`, and freeing them through the
  generic drop was a fifth of its time (9.4 to 8.2 ms). `is_empty` and `length` of a List read its
  length word: the builtin call,
  which clones and drops the List, was 9% of day 9 part 1 (`while not stack.is_empty()`).
- **`x[i] op= v` on a Grid or List element** is compiled, in both implementations, as `x[i] = x[i] op v`
  would be with the index evaluated once: the typed element read, the operator, the plain element
  write. The generic read and `__set_index` it used before have no inline lowering, so day 9's
  `on[p] |= b` ran through the VM (part 2 16.1 to 11.3 ms with the release change above). A Map element
  keeps the generic path, whose helpers already handle its default.
- **Loop variables, constant tables and neighbour loops** (AoC 2026 day 9 with masks). Codegen records
  the kinds the checker proved for a `for` loop's variables (a List's index and Int elements, a
  Range's values) at the loop's step, for the edge that goes on looping only (at the exit they were
  not written), and on the copy of the step that starts the loop. `xs[i]` where `xs` is a constant
  whose value is a literal List (`const links = [5, 10, 6, 12, 3, 9]`, `const dirs = [Pos(-1, 0),
  ...]`) is `Op::IndexK`: the constant is read in place, so no register holds the List and nothing
  takes or drops a reference to it. `for q in neighbors(g, p)` (and `neighbors8`) is a loop of
  `Op::Grid` with `GridFn::Near`, which finds the next position inside the grid itself and moves an
  offset register past it (natively: the offsets packed two bits each in a constant, tried in a small
  loop), then a `JmpCmpIK` on that offset back to the top, so the List of positions is never built or
  freed; a grid in a `var` the loop body may change keeps the builtin call, which evaluates the grid
  once. In day 9 part 1 the builtin call and the free were 10% of the time. A loop-step instruction of
  its own (with the jump built in) was tried first: its case in the VM's dispatch loop, even with its
  work out of line, made day 2 part 1 11% slower in the VM (0.139 to 0.155 ms) by changing the code of
  the loop around every other instruction; `Op::Grid`'s case already calls out of line.
- **Dead registers are released on the way into a loop.** Codegen reuses registers across kinds, so a
  temporary that held a `Pos` or a List before a loop and Ints inside it is "may hold an object" at the
  loop's head, and every write to it in the loop checked for an object to release. A backward liveness
  pass finds the registers that no successor reads before writing; at a block's end that enters a loop
  (a forward edge to the target of a back edge), those that may hold an object are released there,
  once, and enter the loop empty. Doing this at every block's end was slower (day 3 part 2: 13.9 to
  14.7 ms), since a register that holds an object in every iteration then paid a release and two
  stores per iteration instead of one check. An entry from the VM in the middle of a loop releases the
  dead registers the kinds call empty, which the VM's frame may still hold.
- **An Int or Float written over one** leaves the tag word in the spill area as it is: only the
  payload is stored.
- **`xs.contains(x)` on a List** compares words in a loop when x has no object (a Bool, Int, short
  Text, packed record or `Some`, a constructor without fields): equal values of those kinds have the
  same variant and the same words less padding, so each element is compared under a mask for x's kind.
  An element with an object (a Frac can equal an Int), an x with one, or another collection takes the
  builtin. Day 9 part 1 calls it about 3M times: 68 to 41 ms.
- **Closure calls, List equality and Heaps** (AoC 2026 day 10's A*, `let h = fn(s) => ...` called
  three times a state). `Op::Call` of a function value went through `Vm::step` even when the closure
  was compiled. Natively it now reads the closure's proto from the value, and calls that proto's code
  from the run's table directly, with the closure as its captures, when the code exists and the proto
  takes as many parameters as the call passes. The table's second half holds each proto's number of
  parameters, so the check is one load, not a walk through the Program. A builtin value, a closure not
  compiled yet (the VM's call counts toward compiling it) and a wrong arity go through the VM. `==` and
  `!=` of two Lists (the generic `JmpCmp`, after the packed-`Pos` case) are equal for the same
  object, unequal for different lengths, and otherwise compare elements in an inline loop while both
  are Ints; any other element sends the whole comparison to the VM, which is safe since comparing has
  no effects. `push` on a Heap (two arguments, which only a Heap takes) and the slow path of `pop` run
  the builtin through `h_heap_at`, which keeps `Vm::step`'s protocol and skips its dispatch (push and
  `let Pair(p, v) = h.pop()` now have helpers of their own: "Heaps (AoC 2026 day 12)"). Day 10
  part 2: 1.0M list comparisons, 0.9M closure calls and 0.6M Heap operations had gone through the VM;
  392 to 345 ms. What is left there is the runtime's work: hashing a List key three times per new
  state (`get_or`, `best[next] =`, `best[s]`), Heap sifts, and a Range and a List made per `h` call
  and per move.
- **Compile only what is hot, off the main thread.** Each proto has a budget of VM work (20,000 loop
  back edges, a call counting 4); when it is spent, a background thread compiles it while the VM goes on,
  and the VM switches at the next call or, for a running loop, at its next back edge (on-stack
  replacement: the frame's registers move into the native code, which starts at that instruction). The
  thread takes the newest request first (day 3 part 1's request, too late to help it, delayed part 2's
  by 2 ms) and starts at the first request: starting it with every run to warm Cranelift up made the
  runs that compile nothing 0.1 to 0.3 ms slower. Short runs compile nothing and pay only the counters
  (under 2% in the VM), so whole runs do not get slower; compiling a 40-instruction function takes
  about 2 ms. Budgets from 5,000 to 20,000 gave the same times; 50,000 cost day 3 part 2 0.7 ms.
  `LOCUS_NATIVE=all` instead compiles every function at its first call, on the main thread, to run the
  conformance suite natively; `LOCUS_NATIVE_BUDGET=n` sets the budget for experiments.
- **Dependencies:** `cranelift-codegen`, `-frontend` and `-native` 0.138.1, pinned, behind the default
  `native` feature. Code goes into pages the tier allocates itself (`VirtualAlloc`/`mmap`), and the tier
  fills in its relocations itself ("Native code cache"), so `cranelift-jit` and `-module` are not needed. The
  in-crate tests build without the feature (the test harness unwinds, which would compile Cranelift
  twice); the conformance runs test the tier instead.

Results (AoC release; whole runs are the median of 21 interleaved runs of the binary before the tier and
this one, parts from TIMINGS.md):

| Day | Whole run before / now | Part 2 VM / native | Compiled | Claude's Rust (part 2, whole) |
| ---: | ---: | ---: | --- | ---: |
| 1 | 7.26 / 6.94 ms | 0.10 / 0.10 ms | nothing | 0.05, 7.1 ms |
| 2 | 7.78 / 7.43 ms | 0.06 / 0.06 ms | nothing | 0.007, 6.8 ms |
| 3 | 40.7 / 19.1 ms | 31.8 / 10.4 ms | part1, part2 | 2.55, 9.5 ms |
| 4 | 19.1 / 15.5 ms | 10.0 / 6.1 ms | repeats_every, instructions | 0.16, 6.4 ms |
| 5 | 13.2 / 12.0 ms | 5.58 / 4.61 ms | press and part 2's lambda | 3.27, 10.8 ms |
| 6 | 10.1 / 9.8 ms | 1.24 / 1.26 ms | nothing | 0.39, 8.8 ms |

Day 3 part 2 runs in 6.9 ms when its code is ready from the start (`LOCUS_NATIVE=all`); the rest is the
VM's share while Cranelift starts (about 1 ms the first time) and compiles part 2 (2 ms). Day 4 part 2
is bounded by its algorithm: 541,000 loop steps of about 7 ns (29 in the VM), each with a divide for `%`,
and 1.5 million slots filled by `repeat`; Claude's Rust does far less work. With every function native,
376 of the 381 functions in the conformance and AoC programs compile (the other 5 are never called).

AoC 2026 day 9 (deducing pipe shapes on a grid of `Pos`) spent 2.6 million slow paths a run in
instructions the tier left to `Vm::step`. Now inline: `k * p`, `p * k` and `-p` of a packed `Pos` (an
overflow, or a field that leaves an i32, goes to the VM, which makes the unpacked `Pos` or the error);
`p == q` and `p != q` branches on two packed `Pos`; `g[p] = x` on a Grid of its own; `for p in g` and
`for p, x in g`; and `xs.push(x)` and `xs.pop()` on a List of its own (push grows a full List through a
helper). Set `add` and `remove` call the builtin through a helper, and a closure is built by one, as list
literals are. A `push`/`pop` loop had run slower native than in the VM (123 against 77 ms for 2 million
of each), since every `Mut` went through `Vm::step`; now 8 ms. Day 9, median of 15: part 1 108 to 93 ms,
part 2 39 to 25. Its `pick` and `search` never compile: `search` runs a handful of times (`propagate`
forces nearly every link), so neither spends its budget, and compiling everything at its first call
(`LOCUS_NATIVE_BUDGET=0`) gives the same times. Its 17 ms of compiling is all for hot functions
(`propagate` 4 to 6 ms, `part2` 4 to 8, `deduce` 3.5 to 5, the rest under 2.5), on the background
thread, so compiling more lazily would not help; cheaper compiles would. The rest of part 1 is the
program's own work: `links(s)` builds a List at each of about a million calls (matching without one
runs part 1 in 48 ms), and `dirs.all(fn(d) => do ... end do)` calls its lambda through the builtin,
because codegen inlines only a lambda of one expression (a `for` loop instead saves 14 ms).

What would close more of the gap, in order: compile less (the IR of a 40-instruction function is about
1,800 Cranelift instructions, at about 1 µs each, most of it in inline type dispatch and slow paths);
let a register that holds one packed record (a `Pos`) skip its tag checks; and call small defs with
their arguments in machine registers.

### Native code cache

A run of the native tier saves the machine code it compiled, and the next run of the same program
starts with it (`impl/rust/src/native_cache.rs`, decided 2026-12-10). Day 9 spent 8 to 19 ms of every
run compiling, about all of Claude's hand-written Rust's part 1 (9.9 ms), which pays its compiling in
`cargo build`, outside the timing. The user asked for compiled code saved and reused automatically, for
every release run. The decisions:

- **Every address in compiled code is a relocation.** A lowering never puts an address in as a
  constant: `Lower::helper` and `call_h` call a function of this binary as an imported function, and
  `Lower::addr` gives the address of a static, of the run's table of code (`call_def`) or of a
  constant's `Rc` as a symbol. Cranelift reports each one as a relocation, and one `link` fills them in
  for fresh code and for code from the cache alike, so every compile in the conformance suite tests that
  path. An address in this binary is saved as its offset from one function (`anchor`): Windows and Linux
  move a binary as a whole, so the offset holds in every run of the same binary, and a helper that a new
  lowering adds needs no registration. The code is the same `movabs` as before (day 9 timed both ways in
  one binary: equal). `ic` checks that a constant does not look like an address (near this binary, the
  table or a constant's `Rc`); code where one does runs, but is not saved.
- **Keyed so that stale code never runs.** A file's name is a cheap hash: this binary's path,
  `--release`, and each proto's name and sizes, so a run with no file pays one failed open (0.06 ms).
  Inside is a fingerprint, computed only when the file exists: the binary's size and modification time,
  Cranelift's target and the CPU features it detected, the value layout the tier probes, and all of the
  bytecode the tier reads (each proto's instructions, constants, lines, patterns and kinds; the
  constructors, globals and field table). A different fingerprint, a bad checksum, or a relocation that
  does not fit the program is a miss: the run compiles as if there were no file, then overwrites it. An
  edit to the program, a rebuild of locus or another CPU therefore recompiles. Functions that cannot
  compile are saved too, so the next run does not try them.
- **Saving costs the run little.** The compiling thread writes the file once it has had no request for
  20 ms, beside the run, and gets the fingerprint ready while idle; exit writes only what is left. A
  write costs about 0.5 ms on Windows, most of it creating the file, so a run whose unsaved code took
  under 1 ms to compile writes nothing (`LOCUS_NATIVE=all` always writes, to test the cache). The file is
  written in place, not as a temporary file renamed over it: the checksum already makes a half-written
  file a miss, and the rename cost 0.3 ms. Writing after each compile instead delayed day 9's later
  compiles by 0.9 ms each.
- **Where, and how big.** `%LOCALAPPDATA%\locus\cache` on Windows, `$XDG_CACHE_HOME/locus` or
  `~/.cache/locus` on Linux, `~/Library/Caches/locus` on macOS; `LOCUS_CACHE=off` turns it off and
  `LOCUS_CACHE=<dir>` moves it. When a new file takes the directory over 64 MB, the least recently used
  files go until it is under 48 MB (a hit marks its file used, at most once an hour). Day 9's file is
  79 KB, and the files of every conformance and AoC program, all functions compiled, 2.4 MB.
- **The bytecode is not cached.** The front end takes about 1.2 ms of day 9's run (`check` 7.1 ms
  against `version` 5.9), and caching it would mean serializing all of `Program`, where a field that a
  later change forgets to save would be a wrong answer instead of a miss.

Day by day (release, median of 11 interleaved whole runs; cold with an empty cache, which then saves,
warm with the file the run before saved, off with `LOCUS_CACHE=off`):

| Day | Whole run off / cold / warm | Part 1, part 2 off | Part 1, part 2 warm |
| ---: | ---: | ---: | ---: |
| 3 | 17.9 / 18.8 / 14.2 ms | 0.79, 9.99 ms | 0.24, 7.07 ms |
| 4 | 15.3 / 16.0 / 13.2 ms | 1.67, 5.88 ms | 0.84, 4.68 ms |
| 5 | 10.9 / 11.9 / 9.9 ms | 0.06, 4.24 ms | 0.06, 2.96 ms |
| 9 | 140.4 / 141.7 / 126.9 ms | 98.7, 33.2 ms | 93.4, 25.1 ms |

Days that compile nothing (6, 7, 8, and 2025's 1 and 2) are level within noise. Day 9's part 1 gains
5 ms: a cold run compiles its hot functions early in part 1 anyway (17 ms of compiling, on the other
thread), and the rest of part 1 is the program's own work (above). The cache keys on the whole program, so the first run after any edit is
cold; keying each function by what its own code depends on would keep the code of the functions an
edit did not touch.

## Static type checker

`check.go` infers a type for every expression, one definition at a time, before codegen; `types.go`
holds the types and unification, `sigs.go` the builtin signatures. Codegen then reads the final types
(`typeOf`) to choose typed instructions. Decisions:

- **Inference by unification within a definition.** Def signatures are annotated, so inference only
  fills in locals, lambda parameters and results, empty collections and generic calls' type arguments.
  Lambdas are monomorphic (no let-polymorphism): AoC code passes lambdas straight to builtins, and a
  `let`-bound lambda used at two types is rare enough to annotate around. A `var` keeps one type.
- **No implicit conversions and no mixed comparisons.** `1 + 1.0`, `1 == 1.0` and `Some(1) != Some(1.0)`
  are errors. Values of different types are never equal at run time, so comparing them in a puzzle is
  a bug, not a test.
- **A type parameter is rigid in its own def**: no fields, and arithmetic only with `T: Num` (below).
  `==`, `<`, `str` and Map keys work on any type, structurally, so they need no constraint.
- **One constraint, `Num`, written `def total[T: Num](xs: List[T]) -> T`** (2026-12-07). An LLM that
  writes a generic sum or mean reaches for Rust's `T: Num`-style bound or Swift's `T: Numeric`, and the
  bracket keeps it next to the name as Locus already writes `[T]`. `Num` means Int, Float or Frac, the
  set `sum` takes; Pos is left out because `*` and `/` on two Pos are errors. There is no `Ord`, `Eq` or
  `Hash`: every type already compares and hashes, so such a bound would only be noise. Any other
  name is `E-TYPE-CONSTRAINT`: one from another language that means a number (`Numeric`, `Add`,
  `Integral`...) gets the fix "write `Num`" and then counts as `Num`, so the body reports nothing more;
  the rest (`Ord`, `Comparable`...) get "remove it". `where T: Num` and `def f<T>` are parse errors whose
  fix shows the bracket form. Arithmetic on an unconstrained `T` stays `E-TYPE-OPERAND`, now with the
  def's brackets rewritten as the fix (`def rem[T: Num](...)`); a call whose argument for a `T: Num`
  is Text, Pos or an unconstrained type parameter of the caller is `E-TYPE-CONSTRAINT`.
- **An Int literal in a `T: Num` def takes type T where it meets one.** `var s = 0` then `s += x` is
  what every LLM writes first, and Haskell, Swift and TypeScript accept it (Rust's `T::zero()` would be
  a new API to learn). In such a def each Int literal gets a literal variable that unifies only with
  Int or a `T: Num`, and becomes Int if nothing else decides it (before a waiting overload gives up), so
  `xs[0]` and `0..n` are unchanged. An Int *variable* does not mix with T (`x * n` is
  `E-TYPE-MISMATCH`, fix "an Int literal can be a `T: Num`, but an Int value cannot"), and neither does a
  Float literal: there are still no implicit conversions. Outside such defs literals are Int as before.
- **A `T: Num` def compiles once per numeric instantiation.** The def's own proto is the one where
  every `T: Num` is Int; a call or use whose type arguments are Float or Frac gets a proto of its own
  (`total[Float]`), compiled after the rest, with the def's rigid T bound to that type while codegen
  runs, so `typeOf` reads concrete types throughout the body. Literals become `0.0` or `frac(0)`,
  `sum` of an empty `List[Float]` is `0.0`, and typed Int and Float instructions apply, which erased
  generics with a runtime literal conversion could not give. At most 3^k protos for k `Num`
  parameters; other type parameters stay erased. Stack traces name the def. Unknown type arguments
  (`total([])`) take the Int proto, which is sound since such a list holds no values.
- **Builtins are overloaded, so signatures are alternatives** (`length(Text)`, `length(Seq[T])`...).
  `Seq[T]` expands to List, Set, Map-by-key and Range (T = Int). A call picks the alternatives its
  argument types fit and, among those, the most specific (`repeat(Text, Int)` over `repeat(T, Int)`).
  When an argument's type is not known yet (`repeat(None, n)` before the slot is assigned), the choice
  waits; at the end of the definition a choice still open is dropped without an error. That is sound:
  an expression whose type nothing ever constrains cannot hold a value when the program runs (it is a
  never-called lambda's parameter or the element of a collection that stays empty), and no typed
  instruction is chosen for it. `flat_map`, `flatten` and `transpose` take sequences of sequences, so
  they are typed by code instead.
- **A builtin used as a value takes its arity from its use**: `fold(xs, 0, max)` is two-argument `max`.
- **Branches only agree when their value is used.** An `if` or `match` in statement position may have
  arms of different types; one that is a value may not.
- **`if` without `else` is Unit even when its branch runs.** It used to leave the branch's value,
  which contradicted the reference and would have made its type a lie.
- **`sum` of Floats is a Float.** At run time an empty list does not know its element type and summed
  to Int 0; the compiler now calls a Float sum when the checker proves the elements are Floats.
- **Tests must end in a Bool.** `?` in a test may leave with None or Err; the test then fails.
- **Soundness: typed instructions trust only what the checker proved.** Every call site is checked
  against the callee's annotations, so element types (`List[Pair[Int, Text]]`) hold whenever the
  program runs; the one unchecked entry, the CLI calling `part1`/`part2`/`main`, passes Text and the VM
  checks parameter kinds there. Two rules keep inference honest. A type variable never constrained has
  no values (above). And a type parameter may not choose between overloads: `repeat(x, n)` with `x: T`
  would be typed as a List but repeat text when T is Text, so it is `E-TYPE-OPERAND`. A
  `-tags locusverify` build makes every typed instruction check its operands' kinds and panic on a
  mismatch; `build.ps1` runs the Go tests in that mode as well, and the AoC days pass under it.
- **The runtime checks stay.** Parameter, result and field kinds are still checked by the VM (scalars
  also in `--release`). The checker makes them unreachable from typed code, but they cost a pointer
  comparison and still guard `locus run` calling `part1`/`part2` and any checker bug.
- **Conformance cases that relied on mixed kinds changed.** `fail/rt_type.loc` and four others passed a
  Float to an Int parameter (and similar) to reach the runtime check; the same programs now fail to
  compile, so they became `fail/type_*.loc` expecting `E-TYPE-MISMATCH`. `pass/value_kinds.loc`,
  `option_values.loc`, `for_patterns.loc` and `typed_ints.loc` kept lists of mixed kinds, a var that
  changed type and arithmetic on a type parameter; each now tests the same values within one type, and
  the mixed forms are `fail/` cases.

Typed instructions use the inferred types: `ADD_I` and friends skip the kind checks; `ADD_LL a b`,
`ADD_LK a 1`, `ADD_SL a` and `ADD_SK 1` also read locals and small literals directly instead of pushing
them; compare-and-branch has the same shapes (`JMP_F_GT_LK dc 0`). `x += 1` is `ADD_LK x 1; STORE x`.
Field reads use a per-program table (field name, constructor) to index instead of comparing names.
The first version (scalar facts only, never rejecting a program) took day 3 part 2 from 117 ms to
91 ms. With element types tracked, day 4's hot `i % period` (with `i` from a `List[Pair[Int, Text]]`)
is `MOD_LL` too. Other kinds got typed instructions where the AoC loops spend time: Float arithmetic
and comparisons (`ARITH_F`, `CMP_F`, `JMP_F_CMP_F`), Int comparisons as values (`CMP_I`, for lambdas
such as `_ > 0`), Text `==`/`!=` (`EQ_T`, `JMP_F_EQ_T`, a pointer comparison first, since one-character
texts are shared) and `++` (`CONCAT_T`), and indexing a known List with a known Int (`INDEX_LL` for two
locals, `INDEX_SL`, `INDEX_L`). An operator takes one operand kind byte (`ARITH_F 3` is `/`) rather
than one opcode per operator, to keep the opcode table small; Int arithmetic keeps its per-shape
opcodes because it is the hottest. Float `<` keeps the generic semantics, including NaN.
Two pattern tests went too, both justified by the checker: a record pattern (`for Pair(i, c) in xs`)
needs no tag test, since a record type has one constructor; and the last arm of an exhaustive `match`
needs none either, since every other constructor has an earlier arm that takes all its values. Day 4
part 2 went from 34 ms to 28 ms, day 3 part 2 from 94 ms to 84 ms.

## Structural queries and rename

An LLM editing a large codebase finds "who calls this?" by text search, and misses or over-matches:
`c` the field and `c` the loop variable look the same to grep. The draft spec answers with a
content-addressed store of definitions with dependency edges (STORE-1..9) behind `locus query`,
`locus view` (TOOL-3) and structural edits (TOOL-4). This first slice builds the queries and a checked
rename without the store:

- **References come from the checker's name resolution.** `check.go` already resolves every name the
  way codegen does (local, capture, const, def, constructor, builtin) and knows each value's type, so it
  records a reference wherever it resolves a top-level name: calls and values, constructors in
  patterns and record literals, type annotations, and fields (`x.f` is resolved through `x`'s type, so
  `Point.x` and `Cell.x` are different symbols). `index.go` adds field types in type declarations and
  def `test` clauses. Recording is off for ordinary compiles. Reading the checker instead of the
  bytecode matters: codegen fuses `x == Stop` into a tag test and `for ... in xs.pairs()` into loops,
  so some names never reach a resolution call there.
- **Computed on demand from source; no SQLite store yet.** Checking a puzzle file takes milliseconds,
  and a store would need invalidation and a Git story (STORE-5..9) before it paid off. The index is the
  same data the store would hold, so the store can be added behind the same commands later.
- **One file is one program.** Locus has no imports, so commands take several files only so that one
  call can cover a directory; references never cross files. When `use` arrives, the index becomes
  per-program instead of per-file.
- **The program must compile.** A broken program's references may be missing (an undefined name
  resolves to nothing), so an answer from it could be quietly incomplete. Diagnostics come back instead.
- **A name, not a declaration, is the unit.** `rename hop step` renames everything spelled `hop` at top
  level: a record's type and constructor (which must share a name) together, and a def and test of the
  same name together. Fields are named `Type.field`, since many types share field names.
- **Rename proves itself.** It applies the edits, re-checks the result, and compares every reference in
  the new program with the old one (positions shifted by the edits, the renamed symbol mapped to its new
  name). Any difference means a local captured the new name or the new name captured a local, and the
  rename is refused (`E-RENAME-SHADOW`) without writing. Up-front checks give clearer errors for the
  common cases: case rules, a name already declared, and a builtin the new name would hide (refused even
  when nothing calls the builtin yet, since the next edit might).
- **Comments and text are reported, not rewritten.** They are not resolved names: rewriting `area` in
  `"The area of s."` would be a guess. Rename lists each whole-word mention (as `mention` objects) so the
  author can decide. A test that compares `show(x)` with a text literal can fail after renaming a type,
  constructor or field for the same reason; its mention is in that list.
- **Conformance tests drive the commands through the CLI**: `tests/conformance/tools/X.expect` scripts
  run commands against a scratch copy of `X.loc` and compare JSON output by subset (expected fields
  only), so messages and timings stay out of the contract. A Go test renames every symbol in every
  conformance program (and every AoC day with `LOCUS_EXTRA`), runs its tests, renames it back and
  requires the original bytes.
