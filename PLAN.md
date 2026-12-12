# Plan

## Done
- v0 (2026-12-06): lexer, parser, one-pass checker and bytecode compiler, stack VM, about 100 builtins.
  Value semantics with copy-on-write collections; `var`, `for`/`while`/`break`/`continue`. Contracts
  as runtime assertions, declared effects checked statically, runtime kind checks on calls.
- Repo split (2026-12-06): `spec/`, `tests/conformance/`, `impl/go/`. CLI contract (`spec/CLI.md`)
  with `--json` output for every command, and a conformance runner that drives any binary.
  Solutions moved to the `AoC2026` repo.
- Licensing (2026-12-06): MIT for the whole repo. Settles spec question Q4.
- Speed: a 30M-iteration loop plus 1M set and 1M map updates takes about 1.6 s.
- Static type checker with inference (2026-12-07): every expression typed, generic element types
  included; builtin overloads; `E-TYPE-MISMATCH`/`-OPERAND`/`-FIELD`/`-ARGS`; typed instructions for
  Int, Float, Text and list indexing that trust only proved types, checked by a `locusverify` build.
  See DESIGN.md "Static type checker".
- Fixes for other languages' habits and `LOCUS_LOG` (2026-12-07): diagnostics give the Locus spelling
  for `len`, `append`, `&&`, `x => x`, `f"..."` and similar; the AoC repo logs every mistake made
  while writing a day and summarizes them in `DRAFTS.md`.
- Structural queries and a checked rename (2026-12-07): `locus query callers|deps|dependents|
  effects-of`, `locus view` and `locus rename`, from the checker's resolved names. See DESIGN.md
  "Structural queries and rename".

- Rust implementation (2026-12-07): `impl/rust/`, the whole language and the query tools with no
  dependencies; `scripts\build.ps1 -Impl rust`. All 104 conformance programs and every AoC day pass, with
  output identical to Go's (a differential run over every program's tests and 22,240 query/view/rename
  commands). AoC release times, Rust against Go (TIMINGS.md, timed together, 11 runs; parts / whole run):
  day 1 0.14 + 0.09 / 6.6 ms against 0.22 + 0.19 / 9.6; day 2 0.10 + 0.06 / 7.4 against 0.11 + 0.06 / 9.5;
  day 3 0.89 + 54 / 63 against 0.80 + 59 / 70; day 4 1.77 + 12.5 / 21.5 against 2.14 + 10.6 / 22.5; day 5
  0.05 + 6.1 / 13.6 against 0.06 + 8.4 / 18.3; day 6 0.87 + 1.23 / 9.5 against 1.30 + 1.90 / 13.3. Against
  the baselines (COMPARISON.md): faster than Claude's Python on every whole run and on 9 of 12 parts; behind
  on day 2 (0.10 + 0.06 ms against 0.07 + 0.05) and day 4 part 2 (12.5 ms against 3.7). Claude's Rust is 2
  to 80x faster per part (day 4 part 2: 0.16 ms); its whole runs are level with Locus's on days 1, 2, 5 and
  6 (Locus 0.5 ms faster on day 1, up to 2.6 ms slower on the others) and far ahead on days 3 and 4 (9.5 and
  6.4 ms against 63 and 21.5). nforrester's Rust is level on the whole runs of days 1, 2, 5 and 6 and 2x
  ahead on days 3 and 4. Build and test times on this machine, Rust against Go: clean build 3.9 s; after an
  edit to the VM or checker, build 1.3 to 2.0 s against 0.95 s, then tests 2.8 s against 2.2 s; `build.ps1`
  10 s against 6 to 9 s. How: one crate, incremental release builds, in-crate tests run in-process
  (DESIGN.md "Rust implementation").
- Cheaper values (2026-12-07): small constructors (one Int, or two fields each a small Int or an ASCII
  character) live in the value in both implementations, and Rust writes scalars as whole 16-byte stores.
  AoC release, Go / Rust: day 3 part 2 58.9 to 36.6 / 52.2 to 37.7 ms, day 4 part 2 10.5 to 9.6 / 12.6
  to 10.0 ms; no part slower. Claude's Rust is still 14x and 60x ahead on these two: what is left is
  dispatch (DESIGN.md "Records without objects").
- Grid and Pos (2026-12-07): `Grid[T]` (flat cells, read and written by `Pos { r, c }` like a Map),
  `grid`, `rows`, `cols`, `positions`, `count`, `neighbors`, `neighbors8`, `+`/`-` on Pos, hints for
  `g[r][c]` and other languages' grid names, and typed instructions for grid reads and Pos arithmetic,
  in both implementations. Day 3 rewritten with it: shorter, part 2 36.7 to 30.8 ms (Go) and 37.4 to
  31.9 ms (Rust), part 1 level. See DESIGN.md "Grid and Pos".

- Native tier, first step (2026-12-07): Cranelift compiles hot functions of `run --release` in the
  Rust implementation on a background thread, with on-stack replacement into running loops; every
  instruction has a lowering (inline for the common kinds, the VM's handler otherwise). Whole runs
  before and after: day 3 40.7 to 19.1 ms, day 4 19.1 to 15.5, day 5 13.2 to 12.0; days 1, 2 and 6
  level. Claude's Rust is still ahead: day 3 part 2 2.55 ms against 10.4, day 4 part 2 0.16 against
  6.1 (its algorithm does far less work). See DESIGN.md "Native tier". Build cost of the Cranelift
  crates (this machine): clean release build 3.9 s to 80 s (once per machine or `cargo clean`); an
  edit to the VM or the tier still rebuilds in about 1 s, and the in-crate tests, built without the
  tier, still take 2 to 3 s after an edit (6 s from clean). `build.ps1 -Impl rust` from clean also
  runs clippy over the dependencies (about 2 minutes once).

- Constraints on type parameters (2026-12-07): `def total[T: Num](xs: List[T]) -> T` does arithmetic on T
  (Int, Float or Frac); `Num` is the only constraint, since `==`, `<` and hashing work on every type. An
  Int literal takes type T in such a def (`var s = 0` sums Floats), and each numeric instantiation
  compiles to its own proto. `E-TYPE-CONSTRAINT`, and fixes that rewrite the def's brackets. No puzzle
  needed it; it is for the generic sum an LLM writes first. See DESIGN.md "Static type checker".
- Bit operators (2026-12-10, AoC 2026 day 9): `& | ^ ~ << >>` on Int with their `op=` forms,
  `bit_count`, `trailing_zeros`, lowered inline by the native tier. A small set as an Int mask took day 9
  part 1 from 96 to 7.4 ms (Rust, release; Go 280 to 31), under Claude's Rust's 9.9. See DESIGN.md.

- Native code cache (2026-12-10): Rust's `run --release` saves the native code a run compiles in the
  user's cache directory and starts the next run of the same program with it, so a repeated run pays no
  compiling (day 9's 8 to 19 ms a run was what Claude's Rust pays in `cargo build`). Warm against cache
  off, whole runs: day 9 140.4 to 126.9 ms, day 3 17.9 to 14.2, day 4 15.3 to 13.2, day 5 10.9 to 9.9; a
  first run 0.7 to 1.3 ms slower. Compiled code now refers to addresses only through relocations. See
  DESIGN.md "Native code cache".

## Next
- Solve AoC 2026 days 1-6 (already released) one at a time, extending Locus where it is awkward.
- Typing, possible later steps (none is needed by a puzzle yet):
  - Let-polymorphism for lambdas bound with `let` (each lambda has one type now).
  - Refinement types (LANG-11), e.g. `Int where >= 0`, checked statically where possible.
  - Dropping the runtime parameter and field kind checks in `--release`: the checker proves them, but
    they cost one pointer comparison and still guard `locus run` and checker bugs.
- Text interpolation, if puzzles make `++ str(x)` painful.
- Review `DRAFTS.md` after each day: a code that recurs means a missing hint or a language trap.
- Speed, where TIMINGS.md shows another implementation ahead. Rust solutions are timed as whole
  processes; Go's `locus version` now costs what a Go hello-world does, about 1.7 ms more than Rust's
  (DESIGN.md "Start-up"). Most of that is Go's runtime (0.55 ms of it loading `powrprof.dll`), so the
  Rust binary is the one to time against other Rust; a light day's own work is about 0.7 ms in both.
  In the VM: ranges as list-free sources for inlined loops (they still use an
  iterator object); not sharing values whose static type holds no collection; more three-address
  forms where profiles show stack traffic.
- Structural queries and edits, later steps: more checked edits (`replace_def`, moving a def,
  changing a signature with its callers), the persistent store (STORE) once programs span files or
  re-checking gets slow, and queries across files once `use` exists.
- Toward the two goals in DESIGN.md:
  - Baselines (AoC2026, from day 6): Claude solves each day in Python and Rust too, in fresh sessions,
    with the same logging, so "faster than today's languages" is measured, not assumed.
  - A Rust implementation in `impl/rust/`: done (2026-12-07), see "Done". Every change now lands in
    both implementations (CLAUDE.md, DESIGN.md "Rust implementation").
  - The user's three speed sessions (2026-12-07) are all done: cheaper values, `Grid`/`Pos`, then the
    Cranelift tier.
  - Compilation roadmap (decided 2026-12-07). Locus already compiles to machine code: Cranelift turns
    our bytecode into x86-64. The question is how far to own that step. In this order:
    1. Locus-aware optimisations on our own bytecode, before any backend. This is where Locus can beat
       other languages, because it knows what they must guess:
       - value semantics: nothing aliases, so copies can be skipped;
       - checker-proved types and contracts: their checks can go;
       - pure functions: they can run in parallel or be memoised;
       - a small set of builtins with exact meanings: chains of them fuse into one loop.
       These speed up both VMs and the native tier at once. Concretely: automatic parallelism for pure
       `map`/`filter`/`fold` over large collections, dropping proved checks, fast hashing by default.
    2. Keep Cranelift as the native tier. Next for it:
       - key the native code cache per function, by what each function's code depends on, so the first
         run after an edit keeps the code of the functions the edit did not touch (it is cold now);
       - inline the instructions that still take the VM's handler in hot loops (`LOCUS_NATIVE_STATS=1`
         lists them);
       - keep `Any` registers that hold one packed record kind in machine registers;
       - call small defs directly.
    3. A small copy-and-patch tier of our own, only if compile wait keeps showing in short runs (day 3
       spends about 3 ms of 10 waiting for Cranelift). It stitches precompiled machine-code templates
       together in microseconds, serving the iteration goal; its code is slower than Cranelift's.
    4. LLVM for a standalone `--release` executable, only if Cranelift leaves a measured gap to Rust on
       tight loops.
    5. Our own optimising backend (instruction selection, register allocation, encoding): last, and
       probably never. Its only gains are compile latency (step 3 gets most of that) and no dependency.
       Its costs: worse loops than Cranelift or LLVM, one backend per CPU (x86-64, then ARM64), and
       miscompiles that give silent wrong answers, the worst failure for an LLM iterating.
    Later, maybe: a compiler written in Locus (self-hosting). It would test the language on a large
    codebase, not just puzzle-sized programs.

## Friction log
(Add an entry whenever a puzzle exposes something awkward in the language.)

- Day 1 (frequency ranking, most and least common IDs): no descending sort. `sort_by(fn(e) => -e.second)`
  only works for numeric keys, and `reverse(sort(...))` flips ties. Added `sort_desc` / `sort_by_desc`.
  Also `map(fn(e) => e.first)` for a field was verbose; after comparing with a friend's Lean solution
  (`(· == id)`), added `_` placeholder lambdas (`map(_.first)`). The Lean version also proved its
  counting fold correct; Day 1 now states the same property as `ensures` clauses on `id_counts`.
- Day 2 (robot hops round a 6-colour cycle; part 2 greedily picks the longest hop from a multiset):
  every update repeated its target, `total = total + hop(at, next)` and `left[next] = left[next] - 1`.
  Added compound assignment. Also noticed, not changed yet: "decrement a count, drop the key at zero"
  is a multiset pattern (`left.remove(next)` after the check). Worth a builtin if it recurs.
- Day 3 (count grid-aligned squares with a tree at each corner): pairing every tree in a row with every
  later one needed `for i, a in cols do for b in cols.drop(i + 1) do`. Added `pairs(xs)` and patterns
  in `for`. Also noticed, not changed yet: "columns where the row has a `#`" was
  `(0..row.length()).filter(fn(c) => row[c] == "#")`; fine for now, but grids will keep coming.
  Part 2 (squares at any rotation) wanted point arithmetic: two four-line `plus`/`minus` defs on a
  `Point` record, and a nested loop to collect the `#` cells into a set. If the next grid day repeats
  both, consider a stdlib grid-to-positions helper and `+`/`-` on records whose fields are all Int.
  Done later as `Grid[T]` with `positions` and the built-in `Pos` with `+`/`-` (only Pos: one rule,
  and grid code has Pos); day 3 now reads its map with `grid(input)` (DESIGN.md "Grid and Pos").
  Comparing with friends' solutions: counting each square once from one canonical corner beat counting
  each side and dividing by 4 (564 ms to 290 ms). Building the 850k-element `pairs()` list cost about
  80 ms, so `for` over `pairs(xs)` now iterates in place. Calling small defs such as `plus`/`minus`
  per pair cost another ~80 ms; call overhead is worth profiling when the VM gets attention.
- Day 4 (shortest repeating color cycle that fits a barcode with `?` gaps; part 2 joins 20,000 colors
  into one): "does this period fit?" is a scan that should stop at the first clash, and Locus had no
  early exit from a def. The choices were a `var ok` flag with `break`, or `all(...)` over the residue
  classes, which builds every class in full. Added `return x`. Also noticed, not changed yet:
  `repeat("?", n)` is the text `"???"`, not a list of n `"?"`, because `repeat` on Text means text
  repetition. The solution used `repeat(None, n)` with `Some(color)`, which reads better anyway, but
  the overload is a trap for a list of texts. Consider `fill(x, n)`, or renaming the text form.
  Comparing with friends: nforrester's Rust used the same slots-and-early-exit loop (`continue 'sizes`,
  under 10 ms), and Perry's Python built a set per residue class with `islice` (133 ms). CPython ran our
  exact loop in 30 ms against Locus's 130 ms. Profiling showed a third of the time in dispatch and a
  fifth in GC, so the Go VM got fused branches, one-step patterns, shared `None`, inline small
  constructors and O(1) Text `length` (see DESIGN.md): 54 ms. The solution itself now matches on
  `color[slot]` (`None ->` / `Some(k) ->`) like the Rust, instead of comparing against `Some(c)`.
  Labeled loops were not needed: `return` from a helper says the same and names the check.
  Also found: whitespace is not significant, so a negative literal pattern at the start of a `match`
  arm (`-1 -> ...`) was read as subtraction from the scrutinee or the previous arm's body. Fixed: a
  `-` that starts a line begins a new expression, like a call's `(` (see DESIGN.md).

- Day 5 (sum every number a microwave's buttons reach; part 2 caps the screen at four digits): parsing
  `[*9]`, `[1->9]`, `[oct]` took an `if` chain of `starts_with` and `slice(label, 1, length(label))`;
  every friend called the parsing tedious, two used regexes. Added text patterns
  (`"[*" ++ a ++ "]" -> ...`). Python's `oct()` saved Bill a helper; added `to_base`/`from_base`. All
  four people wrote the same breadth-first search loop; added `bfs(start, next[, max_steps])`.
  The first draft compiled and passed first time (`DRAFTS.md`: 0 mistakes).
  Comparing with friends: Bill's Python (same search, arithmetic append) ran part 2 in 11.7 ms against
  Locus's 26 ms. Profiling led to inlined higher-order calls, cheaper calls and returns, bottom-tested
  loops, tag switches, inline object storage and an Int hash table (DESIGN.md "Beating CPython on day
  5"): now 9.1 ms. Other people's timings are now tracked per day (AoC2026 `references.csv`,
  `scripts\references.ps1`, `TIMINGS.md`), and `timings.ps1` warns where one beats Locus.
  Still behind: day 4 part 1 (Bill's Python 3.25 ms vs 4.1 ms) and day 4 part 2 (nforrester's Rust,
  reported under 10 ms, vs 25 ms).
- Day 4, catching up (no change to the solution): part 1 spent most of its time building
  `chars(b).enumerate()` lists and Pairs that the filter then dropped, and part 2 a fresh
  `repeat(None, period)` List per period plus 13 dispatches per element. Added list-free `chars` and
  `enumerate` sources with lazily built Pairs, fused instructions, reuse of dead `var` Lists, loop steps
  with an exit operand and `LIST_NEXT_PAIR` (DESIGN.md "Catching up on day 4"). Part 1: 4.2 to 2.1 ms
  (Bill's Python 3.3 ms). Part 2: 25 to 10.5 ms; nforrester's Rust is now built here and takes 10 ms
  for the whole process, against 24 ms for `locus run`, of which about 11 ms is start-up. Lesson: Go
  stops inlining small helpers into a function past 5,000 nodes, so new handlers in `run` can slow
  unrelated days by 20%; keep rare ones in `cold` and time every day.
- Start-up, against nforrester's Rust timed as whole processes (no change to any solution): a Go
  hello-world took 9.9 ms here and a Rust one about 7. Go 1.22 started Winsock in every program that
  imports `os` (1 to 2.4 ms); Go 1.25 does not, so the Go implementation moved to it. Builtin
  signatures now parse on first use (DESIGN.md "Start-up"). Whole runs 2.1 to 2.5 ms faster (day 2:
  11.8 to 9.3 ms against Rust's 7.1). What remains is Go's runtime start and process teardown (about
  2 ms more than Rust's), and on days 3 to 5 the parts themselves. Lesson: measure a hello-world in
  the host language before optimising a CLI's start-up; most of ours was outside our code.
- Start-up, second pass (both implementations, no change to any solution): `locus version` already
  cost what a hello-world does (Go 7.0 against 7.1 ms, Rust 5.3 against 5.6); the 10.9 ms in "Next"
  predated the first pass. Go's runtime is about 1.7 ms behind Rust's, 0.55 ms of
  it loading `powrprof.dll`, which no program can avoid (DESIGN.md "Start-up"). The lexers, alike in
  both, tried 37 punctuators per token and grew their token list from empty: now a switch and a sized
  list, day 7 lexed in 20 µs instead of 56 and `check` 0.05 ms faster, inside run-to-run noise for a
  whole run. Lesson: time start-up with interleaved A/B runs of the old and new binary; a 5-run
  timings.ps1 pass moved by up to 1 ms with the machine's load while neither binary changed.
- Day 6 (graph of wires `7-8,6`): I took `ints("7-8")` to give `[7, -8]`, because STDLIB.md said only
  "with `-` signs", and parsed each line with a text pattern instead. `ints` already reads a `-` after a
  digit as a separator; STDLIB.md now says so with an example, and the solution uses `ints`. Lesson: a
  builtin whose rule has an edge an LLM will guess at needs that edge in its one-line description.
- Day 6 against Claude's Python and Rust (reflection, nothing changed yet). Iteration was even: 4 commands
  to both answers in every language (Locus's 7 include 3 after the answers), 0 mistakes, Locus the
  shortest (1321 characters against 1817 and 2605); Locus lost its 9 s to Python on part 1 reading the
  spec and working around `ints`. Speed, release, fresh processes on an idle machine: Locus 3.2 and
  2.8 ms (the 4.2 ms recorded ran beside the baselines' builds), Python 1.65 and 2.5, Rust 0.45 and 0.39.
  Warm (`--repeat 300`) Locus part 1 is 2.2 ms: building the adjacency map with
  `adj[a] = get_or(adj, a, []) ++ [b]` 1.2 ms (`ints` and the loop alone 0.38; inserting `[]` then
  `push` 0.74; Python's `defaultdict(set)` 0.8), four `bfs` 0.7 (one Locus `bfs` 0.18 ms against 0.34 to
  0.5 for CPython's deque loop), and `min_by` over `dists.map(_[v]).max()` 0.26. Python did one
  multi-source BFS from the border instead of four, which `bfs` cannot express. The first call in a
  process costs about 1 ms more than a warm one (Python about 0.3); no GC cycle runs (`gctrace` is
  empty) and `GOGC=off` saves only 0.4 ms, so it is fresh heap pages. Ranked:
  1. Default-valued maps (`empty_map([])`, `empty_map(0)`; `m[k].push(x)`, `m[k] += 1` on a missing
     key), Python's `defaultdict`: about 0.5 ms of each day 6 part, and shorter counting and grouping.
  2. Multi-source `bfs` (a List or Set of starts): day 6 part 1 from 2.2 to about 1 ms warm, and
     `bfs(border, f).keys().last()` says Python's idea in one line.
  3. The first-call ~1 ms: add `--memprofile`, cut allocation (items 1, 4), or pre-fault the heap while
     compiling.
  4. Fuse `.map(f).max()` / `.min()` / `.sum()` into one loop with no List: 0.26 ms here, every day.
  5. AoC2026 scripts: stop counting commands at the last answer; time on an idle machine.
  Rust's lead (Vec adjacency by index, Vec distances) is out of an interpreter's reach.
  Done, all five: `empty_map(d)`, many-start `bfs`, fused `sum`/`product`/`min`/`max`, `--memprofile`
  (allocation halved: 4.7 to 2.2 MB, first-call gap 0.8 to 0.36 ms), and `baseline.ps1` counting
  commands only up to the answers. Day 6: part 1 3.2 to 1.25 ms, part 2 2.8 to 1.8 ms, both ahead of
  CPython now.
  Friends: nforrester (Rust, 9 ms whole process against Locus's 17 ms re-timed idle) also flood-filled
  from all four corners at once and took the last light reached, the second independent use of a
  multi-source BFS (item 2). For part 2 he found the four edges and matched BFS distances from lights 1,
  2 and 3 to each edge against the given coordinates over the eight orientations; Perry solved the
  homogeneous 3x3 transform with numpy. Locus's integer Cramer's rule took 10 lines and no library, so
  no matrix stdlib yet; record it if a second day needs linear algebra.
  Bill (Python with NumPy, AoC2026 references.csv; reflection, nothing changed): part 1 peels rings
  inward from every light with fewer than 4 wires, the third independent multi-source BFS (`bfs(border,
  f)` now says it). Part 2 skips row/column layout: BFS distances to a corner and its nearer neighbouring
  corner are already affine coordinates, so one homogeneous 3x3 `B @ inv(A)` maps them straight onto the
  given points (Locus's `layout` with `isqrt` and the halving could go; a solution note, not a language
  one). On our input that float map gives 42.99999999999997 and 36.999999999999964, and `int()`
  truncates them to `(42, 36)`, a wrong answer; ours, 43,37, was accepted. Speed, release, fresh
  processes: Bill 3.53 + 4.00 ms (NumPy's import outside the timed part); Locus Rust 0.91 + 1.24 (3.9x
  and 3.2x faster), Go 1.31 + 1.79 (2.7x and 2.2x). Ranked:
  1. `to_int(x)` on a Float is `E-TYPE-OPERAND` whose fix lists only `to_int(Text)` and `to_int(Frac)`;
     the `int` hint names `floor`/`round`/`trunc` but floor first. Both should lead with `round(x)` (a
     whole number computed in Float can land just below it, as Bill's did) and offer Frac for an exact
     result. An LLM porting a float matrix solve gets the right fix in one step instead of reaching for
     `trunc`, Python's `int()`. Small: `check.go` / `check.rs`'s overload fix and `hints.go` / `hints.rs`.
     Done in de74c6c: `to_int` of a Float keeps `E-TYPE-OPERAND`, with a fix that leads with `round(x)`
     and names `trunc`/`floor`/`ceil` and Frac; the `int` hint leads with `round` too
     (`fail/hint_float_to_int.loc`, `fail/hint_foreign_int.loc`).
  2. A matrix solve stays out: two friends took NumPy for a 3x3 on day 6 and day 7 needed elimination,
     but Locus's Cramer took 10 lines and Frac now makes elimination exact. Revisit on a third day of
     linear algebra, and then make it exact over Frac, never Float.
     Done in 278cba0, before a third day, since the user expects more linear algebra: `solve(a, b)` over
     List rows (`Option[List[Frac]]`) or Map rows (`Option[Map[K, Frac]]` of the pinned unknowns), Int or
     Frac, never Float; `None` on a contradiction. Fraction-free Gauss-Jordan on gcd-reduced Int rows:
     the first version, over Frac operations, overflowed on a 2x2 with coefficients near 10^9, and on
     20,000 simulated systems Int rows succeed wherever Frac operations do and on 15-50% more. Day 6's
     `place` is Bill's affine map, solved exactly (1245 to 1119 characters; part 2 release Go 1.70 to
     1.75 ms, Rust 1.05 to 1.07, within noise: part 1, unchanged, moved +0.03 ms); day 7's elimination
     is two `solve` calls (1549 to 861 characters, Python 1667; release Go 3.62 + 3.46 to 2.69 + 2.56 ms,
     Rust 2.26 + 2.04 to 1.64 + 1.42). Scanning every pivot row for the new pivot's column first made
     day 7 7.7 ms a part in Go; an index from column to pivot rows fixed it.
     Friction seen while writing the tests: `[frac(1, 2), 0]` is `E-TYPE-MISMATCH` (list elements unify;
     the fix says `frac(n)`), so a Frac matrix with a literal 0 costs a round trip. Int rows sidestep it
     (`solve` takes Ints), but a mixed literal row is what an LLM writes for a Frac system. Consider
     letting an Int literal take type Frac in a list whose other elements are Fracs, as a `T: Num` def
     already does for literals.

- Day 7 (location instructions `B is +17,-161 from A`, `D is between E and B`; part 2 solves the
  instructions as linear equations, since names repeat and some unknowns only close in loops). Three
  compile errors, nothing changed yet:
  1. `name ++ " is between " ++ a ++ " and " ++ b -> m[name] = Between(a, b)`: an assignment as a match
     arm body gave `E-PARSE-PATTERN ... expected a pattern, found '='`, which reads as a broken pattern.
     The fix (wrap it in `do ... end do`) is nowhere in the message. Hint wanted: an `=` after an arm's
     expression means "an arm body is one expression; wrap statements in do ... end do".
  2. `match solve(rule, known)` with arms `Some(Pair(n, p)) -> ...` and `None -> ...` gave
     `E-MATCH-NONEXHAUSTIVE: match does not cover: Some`. A record sub-pattern of names always matches,
     so the match is exhaustive; the checker treats any nested constructor as refutable.
  3. `None -> unit` gave `E-NAME-UNDEFINED: unit`, though REFERENCE.md says an `if` without `else` "has
     value `unit`". There is no way to write a do-nothing arm; I rewrote the loop with `is_some` and
     `unwrap`. Either add a `unit` value or let a statement-position match arm be empty.
  Second day needing linear algebra (day 6 part 2 was the first): integer Gauss-Jordan over a
  `Map[Text, Int]` per equation with gcd reduction took about 50 lines (`combine` and `position`).
- Day 7 against Claude's Python and Rust (reflection, nothing changed yet). Locus 2:56 total (part 1
  0:33, part 2 2:23), Python 1:49, Rust 2:30; 8 commands with 3 failed (3 compile errors, 1 runtime
  error) against Python's 6/1 and Rust's 10/2; 3675 characters against 1667 and 3434. Part 1 was the
  quickest it could be; part 2 lost its minute to the three compile errors above and to solving the
  instructions one unknown at a time first (Rust did the same and also failed on X). Python wrote one
  sparse Gauss-Jordan over `Fraction`s for both parts from the start, so it never needed a second idea:
  about half of Locus's size is keeping two algorithms, the rest is integer elimination (gcd
  normalisation in `combine`, cross-multiplying, a divisibility check) and Eq's split `x`/`y` fields.
  Speed, release: Go 5.07 + 14 ms (3.0 + 13.6 warm), Rust native tier 1.6 + 9.9, Claude's Rust
  0.40 + 8.6 (dense elimination modulo 2^61-1 over all 744 names). Go part 1's profile: `cloneShallow`
  16% and GC 27%. `solve(rule, known)` and `holds(_, known)` take `known` as an argument, which sets
  Go's sticky `frozen` flag, so every later `known[n] = p` copies the whole map (333 copies of up to 333
  entries); Rust's exact reference count does not. Part 2: Text-key hashing (`hkey`) 15%, map get/set
  30%, and `combine` building four collections per call. Rust, same input: VM 1.56 + 9.9 ms warm;
  release 1.31 + 9.26, so the native tier gains little here. It compiles 2 of 21 functions (`solve`,
  `position`) and in `position` takes the slow path 8,473 times a run on one `FieldAt` (reading `coef`,
  a Map, out of an `Eq` record). With `LOCUS_NATIVE=all`, `combine` falls back on `FieldAt` of Pair and
  record fields, map `IterStep` and map `Mut`. Rust part 1 needs no fix: its reference counts are exact.
  Ranked by what helps an LLM writing Locus, then speed; Go / Rust is what each takes:
  1. Exhaustiveness: a record pattern whose arguments are all irrefutable is irrefutable, so
     `Some(Pair(n, p))` with `None` is exhaustive. One compile error and an `is_some`/`unwrap` rewrite;
     any `Some(Pair(...))` (heap `pop`, `find` over pairs) hits it. Go: `irrefutable` in compiler.go
     recurses into record ctors (it needs `prog.Ctors`). Rust: `Pattern::irrefutable` in ast.rs
     only knows Wild and Bind, so add a ctor-aware version in codegen.rs's `check_exhaustive` (and check
     its other callers). A `pass/` case. Small in both.
     Done in e2e976a: `alwaysMatches` / `always_matches` in check only; the fast paths stay shallow.
  2. Statements in match arms: an arm body may be an assignment (`=`, `op=`) as well as an expression,
     with value `unit`, and `unit` becomes a value (REFERENCE.md already names it) for a do-nothing arm.
     Two of the three compile errors and three `do ... end do` wrappers. Go: parser.go's arm parsing
     and the checker's arm-type rule; Rust: parser.rs and check.rs, with matching diagnostics. If
     declined, at least a hint (hints.go / hints.rs): `E-PARSE-PATTERN` on an `=` after an arm body says
     to wrap it in `do ... end do`. Medium in both.
     Done in 2c2a124: one expression or assignment per arm, `unit` a keyword; `let` or a second statement
     is `E-PARSE-ARM-BODY` with the `do ... end do` fix. Parser-only lowering in both.
  3. Exact rationals (`Frac`, gcd-reduced, overflow-checked): the second day of linear algebra (day 6
     used integer Cramer's rule). Python's whole solver leans on `Fraction`; expected about 500
     characters off day 7, and a general solver becomes the cheap first idea. Risk: Int64 overflow
     where Python has big integers. Go: a value kind in value.go, `+ - * /` and compare in vm.go, the
     type in the checker, stdlib (`frac`, `num`, `den`). Rust: the same in value.rs, vm.rs, types.rs,
     check.rs, builtins.rs; the native tier may fall back. Large in both.
     Done in 9515328: `frac(n, d)`, Int mixes in operators and comparisons, overflow at the reduced result.
  4. Pos scaling: `k * p` and `p / k` (exact, aborting otherwise). `known[n] + known[n]`, `half`, and an
     `Eq` with `x`/`y` fields instead of a `Pos` right-hand side. Go: the checker's operator rule and the
     VM's Pos arithmetic. Rust: check.rs and vm.rs; the native tier can fall back. Small in both.
     Done in 70f4274: `k * p`, `p * k`, `p / k`, `p % k` per field, floored like Int (not aborting), and
     `-p`; `Pos * Pos` is `E-TYPE-OPERAND`. Generic VM instructions; the native tier's slow path.
  5. A map-keeping filter (`retain(m, f)` mut): `combine` went through `entries().filter(...)` and
     `map_of` to drop zero coefficients. A builtin in builtins.go and builtins.rs. Small in both.
     Done in 17a3617: `retain` on List, Set (`fn(x)`) and Map (`fn(k, v)`), in place; `filter` unchanged.
  6. Speed, Go: a parameter the callee only reads (indexes, passes to non-retaining builtins or to
     another such parameter) does not freeze its argument; the caller loads it with `LOAD_B`. Expected
     part 1 3.0 to about 1.5 ms warm (Rust's 1.3 is the bound), and every day that hands a growing set,
     map or grid to a helper in a loop. compiler.go only (a fixed point over defs); Rust needs nothing.
     Done in 5bf22d5: part 1 2.7 to 1.6 ms warm (4.8 to 1.9 ms per fresh run); no day slower.
  7. Speed, Rust native tier: lower `FieldAt` of records whose fields hold collections or Pairs, map
     `IterStep` and map `Mut`, so `combine` and `position` stay native. native.rs only; Go has no tier.
     Expected part 2 9.3 ms towards Claude's Rust's 8.6 at least.
     Done in 16d56c0: part 2 9.21 to 8.05 ms warm (1.33 to 1.25 part 1), 10.09 to 9.83 per fresh run.
  8. Speed, both: Text map keys. Go hashes a 4-field `hkey` (15% of part 2); cache the hash in the Text,
     or intern short texts used as keys. Rust: measure first (no `--cpuprofile` in Rust yet).
     Done in 4016612: texts as words (Go <= 7 bytes in an intTable, Rust SText's two words); part 2
     warm Go 12.0 to 9.8 ms, Rust 8.06 to 7.35 ms (part 1 1.66 to 1.35, 1.25 to 1.10); no day slower.
  Day 7 rewritten with the new features (AoC2026, after item 8): one Gaussian elimination over
  `Map[Text, Frac]` rows for both parts (`retain` drops cancelled terms, arms assign or `break`),
  substituting back only into the asked-for name. 3675 to 1549 characters (Python 1667). Release, Go
  1.63 + 11.4 to 3.66 + 3.51 ms, Rust 1.53 + 9.81 to 2.28 + 2.15; part 1 is slower because it now
  eliminates every instruction instead of solving one unknown at a time. Full Gauss-Jordan (every new
  pivot cleared from every row, as Python did) took 23 ms a part: forward elimination is the cheap form.

- 2025 day 1 (dial rotations, AoC2025 practice run). No friction while solving: 4 commands, 0 mistakes in
  all three languages (Locus 0:25, Python 0:21, Rust 0:28). The text pattern `"L" ++ n -> -to_int(n)`
  read as directly as Python's `line[0]`/`line[1:]`, and floored `/` `%` let part 2's
  multiples-of-100 formula port as written (Rust needed `rem_euclid` and a mirrored dial; the user's
  Python wrapped the dial by hand and used three `elif` cases). Size 498 chars (Python 374, Rust 556).
  Reflection, ranked:
  1. Speed, parsing: 0.50 ms a part (both VMs) against Rust's 0.06. Measured: `lines` 0.06-0.10 ms,
     `rotations` (map lambda, text pattern, `to_int`) 0.35 ms, the loop about 0.1. Rust's native tier
     compiles `rotations` but runs every `TextPat` on the slow path (636k slow-path calls over 50
     repeats); Go spends 33% in `textPat.match` and Text allocation. Lower a pattern of a leading
     literal plus one trailing name natively (Rust), and let `to_int` of a pattern-bound name parse the
     slice without allocating a Text (both). Every day that parses lines with a text pattern gains.
     Done in 4d5071f: Rust's native tier matches a literal of up to 7 bytes then one name on a short
     Text inline (the capture is the text's two words shifted down; a short Text's spare bytes are
     zero), other patterns go to a helper, and `to_int` of a short Text of digits parses directly; the
     VM's match no longer allocates. Go binds in place (no closure, no zeroed capture array), compares
     literals byte by byte, skips recounting ASCII captures, and takes capture objects from a block of
     64. Day 1 warm (`--repeat 300`, release): Go 0.53 / 0.52 to 0.45 / 0.44 ms, Rust 0.45 / 0.34 to
     0.28 / 0.15-0.22 ms. What is left: `lines` plus the map loop (~0.12 ms in each), Go's `to_int`
     call, and in part 1 (now `scan` with a lambda) the builtin calling the lambda once per rotation
     (part 1 is 0.06-0.12 ms slower than part 2 in Rust). 2026 day 5 part 2 (Rust, `to_int` in its search) 4.6 to 4.3 ms; other days level.
     Done in 8b6a7f3 (`lines`, `scan` and the map loop): `fold` and `scan` with a lambda written in
     place compile to loops in the caller, as `map`/`count` do (Rust's native tier could only call the
     lambda through `call2`). The biggest single cost was the allocator, not `lines`: Windows' process
     heap decommits a freed 73 KB block, so each List of 4577 lines page-faulted back in; Rust now keeps
     freed blocks of 256 B to 4 MB in size classes (up to 32 MB), which alone took `lines` plus `map`
     from 0.155 to 0.100 ms. Rust's `lines` reads a short line as one 16-byte word (0.060 to 0.034 ms with
     the above); Go's splits in one pass with the Text objects from one block (0.105 to 0.034 ms), fuses
     `to_int` of a local into `TO_INT_L` and runs `TEXT_PAT` in the main loop. Day 1 warm (`--repeat
     300`, release, old and new alternated): Go 0.446 / 0.441 to 0.291 / 0.338 ms, Rust 0.259 / 0.197 to
     0.121 / 0.121 ms. Every 2026 day level or faster in both (Rust 2026 days 3-6 3-10% faster from the
     allocator). Left: Rust's `to_int` helper (4 ns a line) and Go's part 2 loop (35 ns an iteration).
  2. `scan(xs, init, f)`: the running fold (init then each state). Part 1 would be
     `rotations(input).scan(50, fn(d, r) => (d + r) % 100).count(_ == 0)`; Locus lambdas cannot assign
     captures, so the Rust trick (stateful `filter`) is closed and the loop takes 7 lines. Common in AoC
     (prefix sums, positions over time). A builtin in both, small.
     Done in 5e22075: `scan(xs, init, f)` returns init, then each state (n + 1 elements), as Haskell's
     `scanl`, Kotlin's `scan` and Python's `accumulate(..., initial=)` do; Rust's `scan` is the outlier.
     So `scan(...).last() == fold(...)`. Hints for `accumulate`, `scanl`, `scan_left`, `running_fold`,
     `cumsum`. Part 1 is now one line.
  3. `locus new`'s template says "Advent of Code 2026" in the `why` (main.go, main.rs); in AoC2025 it
     is wrong. Take the year from the folder or drop it. Trivial.
  4. Whole run: Go 9.7 ms, Rust VM 7.2, Claude's Rust 6.3 (process start-up dominates); the user's
     Python 28 ms a part. Nothing day-specific.
- 2025 day 2 (sum the IDs in ranges made of a digit block repeated: twice, then two or more times).
  No friction: 4 commands, 0 mistakes in all three languages (Locus 0:53 to both answers, Python 0:32,
  Rust 0:37). All three Claude solutions skip brute force: a p-digit block x repeated to length l is
  x * (10^l - 1) / (10^p - 1), so each range takes the x between two bounds, collected in a set (222222
  is 2 x6, 22 x3 and 222 x2). `ints("11-22,...").chunks(2)` parsed the ranges in one line, exactly as
  STDLIB says (a `-` after a digit separates). Size 563 chars (Python 674, Rust 1044). The user's Python
  brute-forces 2.8M IDs with `str` (part 2 with the `(s + s).find(s, 1, -1)` rotation trick): 713 / 562
  ms a whole run. Ranked:
  1. `locus new` still writes "Advent of Code 2026" in the `why` (2025 day 1 item 3, not yet done):
     seen again. Take the year from the folder (AoC2025) or drop it. Trivial, both implementations.
     Done in 6c2ce34: the year is the first `20xx` in the deepest folder name that has one, else none.
  2. Ceiling division: all three needed it for the lowest block in range. Rust wrote `lo.div_ceil(m)`,
     Python `-(-lo // m)`, Locus `(a + m - 1) / m`, which is wrong for a negative a. A `div_ceil(a, b)`
     (with hints for `ceil_div`, `ceildiv`) says it directly and is right for every sign. Small, both.
     Done in 6c2ce34, with `div_ceiling` hinting too.
  3. STDLIB: `sum`, `min`, `max`, `count`, `any` sit in the "Lists and sequences" table with `xs`, so it
     is not said that they take a Set (`ids.sum()` worked; I guessed). Say "Seq" in those rows. Doc only.
     Done in 6c2ce34: one sentence above the table, `pass/seq_functions.loc`. Probing every row found one
     gap: `product` of a Range is `E-TYPE-OPERAND` in both (`sum` of one works); handed on with item 4.
     Done in 85f6208: a Range fits `Seq[Int]` as it fits `Seq[N]`; `product` was the only such signature.
  4. Speed, Rust native tier: a brute-force part 2 like the user's (`contains(slice(s ++ s, 1, -1), s)`
     per ID) runs every Text `++` on the slow path (`ConcatT`, 2.78M slow-path calls); part 2 takes
     320 ms against part 1's 215 (slices and `==` native). Lower `ConcatT` of short texts natively.
     Brute force in Locus is already 2-3x the user's Python (Go 214 / 281 ms in-part, Python 672 / 517).
     Done in 85f6208: two short Texts whose bytes fit one join inline, a longer result calls the
     concatenation directly (no slow path left). Brute force, Rust --release: part 2 284 to 254 ms (part 1
     211, unchanged); no day of 2025 or 2026 moved. The rest of the gap to part 1 is `slice` of the long
     doubled text (~85 ms of 2.8M builtin calls that allocate), not `++`.
     Done in 68af289: `slice` of a short ASCII Text runs inline, other ASCII Texts call a direct helper
     that reuses a long temporary nobody else holds; Go takes results from the text slab. Brute force,
     release, warm: Rust part 1 211 to 129 ms, part 2 254 to 195; Go part 1 225 to 177, part 2 271 to 230.
     No solved day of 2025 or 2026 moved (none slices a Text).
  5. No change: my solution looped l over 2..=10 for every range where Python and Rust used the digit
     counts of the bounds (`length(str(r[0]))..=length(str(r[1]))` works in Locus). With that, Go 0.16 /
     0.19 to 0.13 / 0.11 ms, Rust VM 0.10 / 0.065, level with Claude's Python (0.08 / 0.12 in-process).
     A solution choice, and a magic bound that would miss 11-digit IDs; nothing for the language.
- Day 8 (a seed grows by steps: step k appends the k letters from the k-th, reversed; part 2 reads 16
  letters 10^14 in, so each index walks back through the copies to the seed). One mistake, two compile
  errors: I named the builder `extend` and called the builtin as `s.extend(...)` inside it. Method form
  resolved to my def and gave `argument `seed` of `extend`: expected Text, got List[Text]`, which reads as
  if the builtin `extend` wanted Text; nothing said a def hid it. Fixed (see below).
- Day 8 against Claude's Python and Rust. Answers at 23 s + 14 s (Locus), 23 + 8 (Python), 33 + 8 (Rust);
  5 commands with 1 failed against 4/0 and 4/0; 911 characters against 621 and 1044. All three walked
  each index back the same way. Locus is bigger than Python because part 1 still builds the string (two
  algorithms where Python and Rust use the walk for both) and because it finds the step with `isqrt` and
  two correction loops where Python inverts the triangular number in one line, `(1 + isqrt(1 + 8q)) // 2`:
  solution choices, not language. Speed: each part is microseconds (Go 0.10 / 0.017 ms, Rust 0.065 /
  0.013), so the whole run is process start-up: Go 8.4 ms, Rust VM 6.6, Claude's Rust 5.8, Python 77.
  Ranked:
  1. Hint when a call to a def that hides a builtin does not fit (E-TYPE-MISMATCH, E-ARITY): "this calls
     your def `extend`, which hides the builtin `extend`: rename your def to reach the builtin", and one
     line in REFERENCE.md saying a def hides a builtin, also in method form. Would have spared the failed
     command. Done in both implementations, with two `fail/` cases.
  2. Not done, for the user to pick: refuse a def named like a builtin outright (`E-NAME-BUILTIN`). It
     would stop the mistake before any call, but it also refuses harmless defs (a `count` that never meets
     the builtin) and every earlier day would need checking; the hint covers the case seen.
     The user chose the hint alone: defs named like a builtin stay legal.
  3. Speed: nothing day-specific.
- Day 9 (a grid of traces: part 1 narrows each damaged cell's possible shapes until neighbours agree;
  part 2 finds the one closed loop through every non-obstruction cell: links on/off/unknown, two per cell,
  no loop closed early, backtracking when stuck). All three languages used the same algorithms. Answers at
  0:57 + 2:29 (Locus), 0:33 + 1:02 (Python), 0:36 + 1:22 (Rust); 9 commands with 5 failed against 4/0 and
  5/1; 3737 characters against 3668 and 5062. Release: Locus Go 1.48 s / 89 ms, Rust VM 111 / 45 ms,
  Python 197 / 64, Claude's Rust 9.9 / 5.2.
  The 5 failures were one logic bug: after joining two cells, the no-early-loop rule saw the new path's
  ends side by side and ruled out the link just made. Both baselines guarded it. Finding which of three
  `return None` sites fired took 4 runs with `trace` patched in: `unwrap called on None` named the
  `unwrap` in part2, not where the None was made two calls down. Python's `raise Contradiction` traceback
  would have shown the line at once.
  Go part 1 took 1.48 s: `cloneShallow` 41% plus GC. `fits(g, cand, p, s)` borrows `cand`, but its body
  is `dirs.all(fn(d) => do ... cand[q] ... end do)`, and that capture shares the caller's grid, so each
  of `deduce`'s `cand[p] = keep` writes copied all 19,600 cells. Rewriting `fits` as a `for` loop: 1.40 s
  to 0.26 s (Rust VM 110 to 92 ms). The `filter(fn(s) => fits(g, cand, p, s))` lambda in `deduce` itself
  does not cost anything.
  Ranked:
  1. Done: Go borrows the captures of a closure passed straight to a builtin that only calls it (day 9
     part 1 1.5 s to 0.29 s; DESIGN.md "Borrowed captures"). Was: a lambda that does not outlive the call
     (passed straight to `all`/`any`/`map`/`filter`/... ) should
     not share what it captures from a borrowed parameter or local. Measured 5.7x on day 9 part 1 (Go 1.48 s
     to ~0.26 s, below Python's 0.20 s only with more work); `xs.all(fn(d) => ...)` in a helper is how an
     LLM writes a check.
  2. Diagnostic: when `unwrap` (or a test) meets a None that came up through `?` or `return None`, say where
     it was made (`None from return at day09.loc:158, through search`). Would have saved the 4 trace runs.
     Done: `unwrap called on None (returned by propagate at line 158, then by search)`, also for
     `let Some(..)` and `fail` in a `None` arm; default mode only (DESIGN.md decisions).
  3. Rust native tier: lower `Int * Pos` (600k slow-path calls in `ek`) and `-Pos` (960k in `fits`'s lambda),
     and find why `pick` and `search` stay in the VM. Rust VM is 111 / 45 ms against Claude's Rust 10 / 5.
  All three went to their own sessions. Where the rest of the gap to Claude's Rust is (part 1, Rust binary,
  release, warm): the solution as written 107 ms; `fits` as a loop 89; also a constant `link_table` instead of
  `links` building a list per call, 89 (Go 257 to 147); a dense version with a 6-bit Int mask per cell and
  lookup tables (no bit operators, so `/` and `%`) 25 ms, 8 of them Cranelift compiling, Go 79. So about 4x
  is representation (List[Text] of shapes, `links(s).contains(-d)` on fresh List[Pos]), 8-19 ms per run is
  native compile, which Claude's Rust pays in `cargo build` outside the timing, and the rest is VM fallbacks
  (Pos `Neg` 929k, list `push`/`pop`, grid `SetIndex`, grid iteration, small def calls). COMPARISON.md
  reports Go's binary: day 9 Go 1.48 s against Rust 111 ms; on days 6-8 the Rust binary is level with or
  ahead of Claude's Rust (day 7 part 1 1.6 against 8.6 ms).
  After A-D merged (6fa39e6), day 9 rewritten with masks and the bit operators (d491a69 in AoC2026): release,
  Rust part 1 40 to 20 ms, part 2 20 to 27; Go 176 to 122 and 79 to 91. Part 2's loss is `on[p] |= b` on a
  Grid element: the native tier leaves compound assignment to an element on the slow path (`Index` + `Mut`,
  ~19k each in `propagate`); spelled `on[p] = on[p] | b` it is 23 ms with no slow paths. Lower `x[i] op= v`
  like `x[i] = x[i] op v`.
  Done (2026-12-10, branch claude/day09-7ms-0d883b, CHANGELOG and DESIGN.md "Native tier"): `x[i] op= v`
  compiles as `x[i] = x[i] op v` in both implementations; the Rust native tier releases shared values
  inline, frees Lists without per-element dispatch, answers List `is_empty`/`length` inline, loops over
  `neighbors(g, p)` without the List (`GridFn::Near`), reads constant tables in place (`Op::IndexK`), keeps
  loop variables' Int kinds, slims small defs lowered in place, and releases dead registers on loop
  entry. Measured with a sampling profiler (a thread that suspends the main one and maps its instruction
  pointer to Cranelift source locations, one per bytecode instruction; kept out of the tree).
  The machine has two speed states about 1.7x apart (the bit-operator session's 7.4 ms reference and the
  20 / 27 ms in TIMINGS.md were taken in the slow one), so every comparison was interleaved. Slow state,
  release, median of 20 in one process: the committed solution's part 1 18.6 to 10.9 ms against 11.2 for
  the 7.4 ms reference (the bit-operator session's rewrite on the base binary), so 7.2 ms on that scale;
  part 2 25.2 to 17.7. Fresh runs as TIMINGS.md takes them: 19.2 to 12.7 and 26.7 to 19.3. The same
  rewrite on the new binary: 7.2 ms (11.2 before). Go: part 1 122 to 122 (only the compound assignment
  applies), part 2 86 to 84. Go's "79 to 91" was the two speed states: in one state, the previous
  solution's part 2 takes 144 ms and the mask rewrite 86.
  What is left is the solution's algorithm: it pushes a cell again when it is already on the stack, so
  part 1 pops 66,021 cells where a `queued` grid (`var queued = grid(g.rows(), g.cols(), false)`, set on
  push, cleared on pop, checked before pushing) pops 42,637; with that change part 1 is 7.97 ms (the
  base binary's reference is 11.2), 27% less. Per pop the committed solution now costs about what the
  rewrite does (165 against 169 ns). Every other AoC 2026 day and AoC 2025 days 1-2 are level or faster
  on both binaries (in-process medians; day 4 part 2 9.4 to 8.2 ms, day 3 part 2 13.7 to 13.0), except
  Go day 6 part 1 in release, 1.54 to 1.60 ms, whose bytecode and VM source are unchanged (default mode
  1.53 to 1.51): binary layout.
- Day 10 (robots in walled-off mazes: part 1 a min-cost robot/shelter matching, part 2 the fewest
  broadcast moves until every robot sits on a shelter at once): no friction. 5 commands, 0 mistakes, answers
  at 0:38 and 0:43 (Python 7:22 with 3 failed test runs, Rust 1:39). Release: Rust tier 389 ms, Go 1.45 s,
  Python 1.14 s, Claude's Rust 53.6 s. Part 2 is the puzzle DESIGN.md's `bfs` note waited for: a joint
  state space too large to explore whole. Claude's Rust ran a plain BFS to the first goal layer (53 s native);
  Python and Locus wrote A* by hand (Locus: 25 lines with a Heap, a best-g Map and the stale-entry check;
  Python's bound is the exact cost of the worst pair of robots, so it expands fewer states).
  Findings, ranked:
  1. A goal-directed search builtin, e.g. `shortest(start, next, done)` (BFS that stops at the first state
     where `done`, `Option[Int]`) and the same with a lower bound `h` (A*). The hand-written A* has the traps
     `bfs` was added to remove (stale heap entries, when to test the goal, a consistent bound), and a native
     search would hash states in Rust rather than in the VM.
     Done: `shortest(start, next, done)` → `Option[Int]` (breadth-first, stops at the first done state;
     `done` a predicate or a goal state; starts as in `bfs`) and `shortest(start, next, done, h)` (A* over
     unit steps, `h` a lower bound; reopens states, so an inconsistent bound is still exact; a negative `h`
     or `h > 0` at a done state is E-RT-ARG). Weighted steps and a path result wait for a puzzle (DESIGN.md).
     `broadcast_moves` rewritten with it: body 25 lines to 4, 916164000 as before. Release, part 2, median
     of 5 in one process, 5 rounds interleaved with the committed solution on the same binary (medians of
     the rounds): Rust tier 394 to 224 ms, Go 1455 to 883 ms. The builtin calls `h` once per state and
     keeps g and the queue in the host language; the hand-written loop called `h` twice per pop and once per push.
  2. Go: `encode` (value.go) formats every Int map/set key with `fmt.Fprintf("%d:%d")`; on part 2 (List[Int]
     keys in `best`) `encode` is 29% of the profile, `fmt` most of that. `strconv.AppendInt` into the
     builder (or a hash of List[Int] that skips text) should take a quarter off Go's 1.45 s.
     Done: Go hashes such keys structurally and confirms with structural equality, building no text
     (DESIGN.md "Composite map keys"); Rust already did. Part 2, release, warm, interleaved medians:
     1412 to 681 ms. Days 3 and 9 slowed 2-5% because `(*VM).run` moved off a 64-byte boundary;
     `layoutPad` puts it back. The branch left day 7 0-3% and day 5 part 2 2.5-4% slower, with the
     key path level in Go benchmarks on their keys. On main after the merges (7aa60a1), same key code,
     both are level against 331afdd, interleaved in the same session in which the branch's binary was
     still 2-5% slower: day 5 part 2 0.99-1.01, day 7 averaging 1.003 over four runs (each part and mode
     within -2.7% to +3.9%). Code placement, so nothing to fix; every other day level too.
  3. Rust native tier: `broadcast_moves`'s closures (`h`, the `map` lambda inside it) did not compile
     (`LOCUS_NATIVE_STATS`: 5 of 14 functions), so 895k closure `Call`s, 640k `Mut`s (Map set, Heap push with
     List keys) and 1.02M `JmpCmp Ne` on two List[Int] take the slow path.
     Outcome: the closures did compile (`h` fuses its `map(...).max()` into a loop, so its lambda is not a
     function of its own); the slow paths were the `Call` instruction itself, which went through `Vm::step`
     for every closure, and the `Mut`s were Heap `push` and `pop` (the Map set is a `SetIndex`, already a
     helper). The Rust native tier now calls a compiled closure directly, compares Lists of Ints inline, and
     runs Heap `push`/`pop` through a helper; no slow path is left in part 2. Release, interleaved in-process
     medians: 392 to 345 ms (the Rust VM alone: 640 ms); every other day level. The rest is List-key
     hashing, Heap sifts, and the Range and List made per `h` call and per move.
  4. Doc/stdlib, smaller: splitting the input on blank lines took a 17-line helper (`lines` + `trim(line) ==
     ""`), where Python wrote `text.strip().split("\n\n")`; `split(t, "\n\n")` breaks on CRLF input. A
     CRLF-safe `paragraphs(t)` (or `split` treating `"\n"` as `\r?\n`) would save it.
     Done, as neither: `locus run` passed a CRLF input through while `"""` text read `\r\n` as `\n`, so
     `split(input, "\n\n")` gave one section on a CRLF file with the example tests passing. `locus run`'s
     input and `read_file` now read `\r\n` as `\n` in both implementations, so the Python habit works
     (`split(input, "\n\n").map(grid)` is day 10's `regions`); STDLIB.md says so beside `split`, with
     `trim` first if blank lines trail (DESIGN.md "Text from a file has `\n` line endings").
- Day 11 (an accumulator program of `acc = acc + X` / `acc = X - acc` with optional `if acc < Y`; part 2
  counts every start that ends at 2026): no friction. 4 commands, 0 mistakes, answers at 0:20 and 0:32
  (Python 3:06 with one run killed after 133 s, Claude's Rust 0:48). All three ran the program backwards
  on a merged list of spans (118k spans at most, 839k over the 172 steps). Release, part 2: Rust tier
  131 ms, Go 221 ms, Python 224 ms, Claude's Rust 8.4 ms, so Locus is 15x behind it.
  The idiom is not the cost: `map(clip).filter(...)` in place of `flat_map` of one-element lists and
  `sort()` in place of `sort_by(_.lo)` only took the Rust tier from 125 to 104 ms. Profiled with a
  sampling profiler (dbghelp stack walks of a `debug = "line-tables-only"` build; see finding 4), part 2,
  Rust tier, inclusive: `h_callb` 53% (`sort_by` 19%, `flat_map` 9%, `last` 7.5%, `min`/`max` 2%; 13%
  self in the call itself), `h_step` 16% (all of it `Data` of a wide `Span`: `rec2_chars`, `Rc::new`),
  `h_int_field_at` 10%, Value drops 7%, `clone_rc` 6%. Days 9 and 10 show the same helpers: `h_callb`
  20-25%, `h_field_at` + `h_int_field_at` 30% (day 9) and 14% (day 10). Go, part 2: GC 25%, `call1`
  from builtins 31%, `newData` 6%, `sort.SliceStable` 6%, a string-keyed map lookup 4%.
  Findings, ranked:
  1. Rust native tier, records with an object. A 2-field record is packed inline only when both fields
     fit in 32 bits, so every `Span(lo, hi)` (values near 1e13) builds through `h_step` and `Vm::step`
     (1.25M slow-path `Data`; 1.25M constructions take 28.9 ms wide against 4.0 ms small), and every
     `.lo`/`.hi` read goes through `h_int_field_at`, which spills, decodes the instruction again and
     calls out. Build such records natively (a direct `h_data`-style helper, no VM step) and read their
     fields inline from the `DataObj` (Int fields as a load; others with an inline refcount increment).
     Gains on days 9, 10 and 11; expected 20-25% off day 11 part 2 and day 9.
       Done: `h_data_obj` builds a record whose fields do not pack (no `Vm::step`; n > 2 already used
       `h_data`), and field reads of a `Value::Data` load from the `DataObj` inline (`Fields` is now
       `repr(u8)`; Int fields two loads, others an inline refcount increment). Day 11 part 2 has no
       slow-path `Data` left (1.07M before). The Int read is cold code at the function's end with its own
       slow path: in line it cost day 3 part 2 1.5-2% through register allocation alone (split critical
       edges, 0xFF kept in a callee-saved register for a loaded tag's `and`). Best of 9 interleaved
       rounds against main's binary: day 11 part 2 122.7 to 103.0 ms (-16%), day 9 part 2 10.6 to 9.3 ms
       (-12%), day 10 part 2 342 to 314 ms (-8%), day 3 part 2 -0.6% over 25 rounds; the rest level
       (2-3 µs slower on AoC 2026 day 2 part 1 and AoC 2025 day 1, whose native code is unchanged).
       Day 11 part 2 profile after: `h_step` 16% to 1.9% inclusive, `h_int_field_at` gone, `h_data_obj`
       9.7% (its `Rc::new`). Less than the expected 20-25% on day 11: the allocation remains.
  2. Rust native tier, small builtins through `h_callb`: `last`, `first`, `length`, `is_empty` of a
     List and `min`/`max` of two Ints each cost a generic call that moves three Values in and out
     (13% self on day 11, 5.5% day 9, plus `b_last` 7.5% and `minmax` 2% on day 11). Lower them inline
     in native code. Expected 15% off day 11 part 2.
     Done: `first`/`last` of a non-empty List, `min`/`max` of two Ints and `index_of` of a List (day 9's
     `dirs.index_of(y - x)`, 8.8% inclusive there) are answered inline; `length` and `is_empty` already
     were, and now give the flow analysis an Int and a Bool. Empty Lists and other values go to the
     builtin (same E-RT-EMPTY message and trace as the VM and Go). Release, `--repeat 5`, medians of 10
     rounds interleaved with main's binary: day 11 part 2 127.8 to 99.7 ms (0.78), day 9 part 2 11.1 to
     10.0 ms (0.90); every other AoC 2026 day and AoC 2025 days 1-2 within 0.96-1.03 (AoC 2025 day 1,
     which calls none of these, at 0.12 ms reads 1.01-1.02 against a build of the unchanged source too:
     placement). Profiles: `h_callb` 12.8% self to under 1.4% on day 11 (what is left in it is `sort_by`
     and `flat_map`, finding 3), 19.3% inclusive to 4.4% on day 9. Letting `can_inline` take small defs
     that call only these builtins (day 11's `clip`) measured level, so defs with any builtin call still
     stay out.
  3. Rust, higher-order builtins copy their input: `map`, `filter`, `flat_map`, `sort_by` and the like
     start from `seq(..).into_owned()`, which clones every element even when the List was moved in
     (unique), and `sort_by` clones each again for its key call; `flat_map` clones the elements of
     each result list. Take the Vec of a unique List and move elements out; give `sort_by` Int keys a
     primitive compare. Day 11: `sort_by` self 9%, `clone_rc` 6%, drops 7%. Expected 10%.
     Done: `seq_into` hands a builtin the Vec of a unique List (`Rc::try_unwrap`), used by `map`,
     `filter`, `flat_map` (also for each result), `fold`, `scan`, `any`, `all`, `count`, `find`, `sort`,
     `sort_by`, `min_by`/`max_by`, `to_list`; `sort_by` sorts Int keys as `(i64, Value)` by
     `sort_by_key`. Day 11 part 2, 21 interleaved rounds against main's binary: native tier 129 to
     122 ms median (124 to 115 min), VM 196 to 188 ms; every other day level (day 7 rechecked over 41
     rounds). Short of the 10% because day 11's `sort_by` and `flat_map` inputs are locals (`spans`,
     `undone`, `after`), which codegen clones into a call even at their last read (only temporaries
     carry `TAKE`), so their Vec is still copied: `Vec::clone` from `seq_into` is 4-5% of the new
     profile. Moving a local at its last read would remove that, in both implementations.
     Done (codegen half, 2026-12-11): codegen records a non-scalar local passed to a call, and
     `moves.rs` sets `TAKE` where register liveness finds it dead afterwards (DESIGN.md, "Moving a local
     at its last read"). Day 11 part 2, 21 interleaved rounds against main's binary: native 76 to 64 ms
     median (0.84), VM 280 to 269 ms; every other day level. Go needs no counterpart: its reading
     builtins are borrowed and walk the slice in place, so no input copy happens there.
  4. Tooling: no `--cpuprofile` in Rust. A ~150-line Python sampler (dbghelp `StackWalk64` and
     `SymGetLineFromAddr64`, no admin) found 1-3 above in minutes, once the pdb had line tables; release
     builds with `debug = false` give only publics, whose names are wrong (ICF). Set
     `debug = "line-tables-only"` in the release profile (same speed: 122 vs 126 ms on day 11 part 2)
     and commit the sampler under `scripts/`, documented beside Go's `--cpuprofile`.
     Done (2026-12-11, branch claude/rust-profiler-125409; CLI.md, CLAUDE.md, DESIGN.md "Profiling"):
     `.\scripts\profile.ps1 [-Lines] [-Top N] [-Stacks K] [-Folded FILE] run <file> --release --repeat N`
     over `scripts\sampler.py`. It starts locus suspended (a 10 ms run is sampled from its first
     instruction; the old one attached after 150 ms), finds threads with `NtGetNextThread` (a Toolhelp
     snapshot took 50 ms a call), and copies each busy thread's stack while it is suspended (33 µs
     median) and walks the copy after resuming it (the old walk held the thread for ~800 µs, so day 11
     ran 4x slower under it); about 770 samples a second. It walks native-tier frames by `rbp`, so stacks
     now reach `Vm::call_proto` and `real_main` through Cranelift code: on day 11 part 2, `flat_map`
     inclusive is 29%, not the 9% the old walk, which stopped at the first `?jit` frame, reported.
     `debug = "line-tables-only"` is on, and `build.ps1` copies `locus.pdb` beside `bin\rust\locus.exe`.
     The line tables make `.text` 512 bytes longer, but interleaved against a `debug = false` build of
     the same source, days 5, 7 and 9 are within 1% and days 10-11 level or faster.
  5. Go: `is_empty`, `get_or` and `OpToIntL`'s fallback find another builtin by
     `builtinIndex["length"]` (a string-keyed map) on every call: 4.3% of day 11 part 2. Resolve the
     index once.
     Done: `length`, `get` and `to_int` are named Go functions (`bLength`, `bGet`, `bToInt`) that
     `is_empty`, `get_or` and `OpToIntL` call directly; `mapaccess1_faststr` is gone from the profile.
     Measured together with 6 below.
  6. Go: `sort`, `sort_by` (and the desc forms, `sort_in_place`) use `sort.SliceStable`, whose reflect
     swapper shows in the profile: 6.4% of day 11 part 2. Use `slices.SortStableFunc` on typed slices,
     with an Int-key fast path for `sort_by`. Also explains `sort()` of records being slower than
     `sort_by(_.lo)` in Go (243 vs 213 ms) while the Rust tier is faster with it (112 vs 126 ms).
     Done: the four sorts and `sort_in_place` use `slices.SortStableFunc` (the same insertion-sort and
     symMerge steps, so a mixed-kind List still fails on the same pair), and `sort_by` sorts (key, value)
     pairs, with Int keys compared as `int64` when every key is an Int. With 5, day 11 part 2, release,
     11 interleaved rounds of `--repeat 15` against main's code: 231 to 210 ms median (min 214 to 199);
     default mode 233 to 218. `sort()` in place of `sort_by(_.lo)`: 270 to 231 ms median (min 243 to
     208), now level with `sort_by`. Every other AoC 2026 day and AoC 2025 days 1-2 level in both
     modes (days 4, 7 and 9 rechecked at `--repeat 15`: within 2%); `(*VM).run` stays on a 64-byte
     boundary. `pass/sort_stable_long.loc` sorts Lists long enough to merge runs.
  7. Not a candidate yet: Go boxes wide records too (`newData`, and most of the 25% GC). Packing two
     64-bit fields needs a wider Value; leave it unless a later day needs it.
  8. Diagnostics: nothing. `filter(_.lo <= _.hi)`, tried only while measuring, gives E-PARSE-PLACEHOLDER
     with a fix that points the right way. Merging spans is new on day 11 (no earlier solution does it),
     so no stdlib builtin for it yet.
- Day 12 (a room schematic expanded recursively 8 times, a 19^10-cell maze; fewest steps from the left
  edge to the right edge; part 2 is the final-day star with no question): every room has one door in
  the middle of each wall, so an expanded room acts as a room with four doors. Each room type and
  level gets a 4x4 door-distance table, built by Dijkstra over its 19x19 grid of sub-rooms. All three
  languages used the same method. 4 commands, 2 failed, answer at 3:10 (Python 2:27, Claude's Rust
  3:16). Size: 2533 chars (Python 2764, Rust 4527). Release, part 1: Rust tier 86 ms, Go 232 ms,
  Python 504 ms, Claude's Rust 36 ms. Claude's Rust runs 6 Dijkstras per room and level where Locus
  runs 4, so on the same work Locus is about 3.5x behind.
  Mistakes:
  - `grid(ws.take(n))` on a `List[Text]` of rows gave E-TYPE-OPERAND twice (one mistake, two calls).
    The fix line lists the overloads; `.join("\n")` was the fix.
  - E-RT-ASSERT x2 was the solution's own check, written too strictly, that rim doors off the middle
    are dead. Not a language issue.
  Findings, ranked:
  1. Done: `dijkstra(start, next[, done[, h]])` (DESIGN.md). With `block` rewritten as
     `dijkstra(a, steps(n, sub, _))` per middle door and `links` as `steps(...).map(_.first)`, the
     file goes from 210 to 184 lines (`block` 41 to 9, plus a 15-line `steps` that replaces `links`),
     same answer. Release, part 1, min of 7 runs of `--repeat 3`, against the committed solution's
     83 ms (Rust tier) and 222 ms (Go): Rust tier 88 ms with `steps` written with filter and map, 80 ms
     with a loop; Go 300 ms and 275 ms. Rust got there by compiling `pair(a, b)` as the Pair
     constructor (115 to 98 ms) and finding Int states through a table instead of a hash (98 to 80).
     Go's gap is its interpreter calling `next` and building each state's step List.
     Was: a weighted search builtin. All three wrote Dijkstra by hand: Locus spent 30 lines in `block`
     (dist List, Heap, the stale-entry check). DESIGN.md says weighted steps get their own name when a
     puzzle needs them, and this is that puzzle. Proposed:
     - `dijkstra(start_or_starts, next)` → `Map[T, Int]`, where `next(state)` returns
       `List[Pair[T, Int]]` (state, cost).
     - An early-exit form mirroring `shortest`.
     Rust-tier profile of the hand-written loop: Heap push/pop is 54% inclusive (`h_heap_at` → generic
     Mut builtin → `HeapObj::pop`, `compare`, `swap`, `rec2_chars` building the popped Pair, drop).
     A builtin keeps the queue in the host language, as `bfs` and `shortest` do.
  2. Heap speed, for loops still written by hand. Two parts:
     - An Int-priority fast path that compares raw Ints instead of the generic `compare`.
     - `let Pair(p, v) = h.pop()` that skips building the Pair.
     In the Rust tier, push and pop go through `h_heap_at`'s generic Mut-builtin call.
     Done (2026-12-11, branch claude/heap-speed-2ae3ab; DESIGN.md "Heaps (AoC 2026 day 12)"): one
     array of entries, Int compares and hole moves while every priority is an Int, `let Pair(p, v) =
     h.pop()` as one instruction that builds no Pair (both implementations), and in the Rust tier
     direct push/pop helpers and an inline `length`/`is_empty` of a Heap. Pop order unchanged, ties
     included (`pass/heap_order.loc`). Release, `--repeat 5`, 11 interleaved rounds against 3c45ead:
     Rust tier day 12 part 1 85.1 to 53.2 ms (0.63; Claude's Rust baseline 36 ms with 1.5x the
     work), day 10 part 2 349 to 303 ms; Go day 12 part 1 223 to 187 ms, day 10 part 2 672 to 616 ms.
     No other day moved beyond code-layout noise (CHANGELOG.md has the details): in Rust, days
     without a Heap compile to the same native code, and which small days read a few percent slower
     changes between incremental and non-incremental builds of the same sources.
  3. `grid(List[Text])` as rows, which is what Python's and Rust's parsers hold after splitting. It
     cost the day's only compile error. If it is not accepted, the E-TYPE-OPERAND fix for that case
     should say `grid(rows.join("\n"))`.
     Done (2026-12-11, branch claude/grid-text-rows-7c0f50): `grid(rows)` takes a `List[Text]`, one
     row per Text; `pass/grid_text_rows.loc`, `fail/rt_grid_text_rows_ragged.loc`.
  4. Not a candidate: in the Dijkstra loop, the per-pop closure `sub(i, j)` (a Text-keyed Map read and
     a grid read) costs 12% (78 to 69 ms when hoisted into a List). That is the program's choice, not
     the language's. Constant list literals indexed in the loop (`[-1, 0, 0, 1][d]`) cost about 1 ms:
     already cheap.

## Open questions
- Should integer overflow promote to big integers instead of failing? Not needed yet.
