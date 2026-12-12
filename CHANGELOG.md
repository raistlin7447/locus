# Changelog

## Unreleased
- `grid(rows)` also takes a `List[Text]`, one row per Text and one cell per character, as `grid(t)` reads
  a line (PLAN.md day 12 finding 3): `grid(input.lines())` and `grid(ws.take(n))` read a grid the way
  Python's and Rust's parsers hold one. Rows must have one length (E-RT-ARG). A `List[Text]` is not a
  `List[List[T]]`, so the two overloads never both fit a known type; an empty or untyped `[]` makes an
  empty grid either way. `pass/grid_text_rows.loc`, `fail/rt_grid_text_rows_ragged.loc`.
- Faster Heaps, in both implementations (PLAN.md day 12 finding 2; DESIGN.md "Heaps (AoC 2026 day
  12)"). A Heap keeps its (priority, value) entries in one array; while every priority is an Int, push
  and pop compare Ints directly and move entries over a hole instead of swapping. The comparisons are
  the same, so the pop order did not change: `pass/heap_order.loc` now pins it, ties included, and
  STDLIB.md says equal priorities leave in a fixed order that is not the push order. `let Pair(p, v) =
  h.pop()` on a Heap var compiles to one instruction (Rust `Op::HeapPop`, Go `HEAP_POP`) that writes
  both names without building the Pair. In the Rust native tier, push and that pop call helpers of
  their own instead of the generic Mut-builtin call, and `length` and `is_empty` of a Heap (sent by
  codegen to `__heap_length` and `__heap_is_empty`) read its length inline. Release, `--repeat 5`, 11
  rounds interleaved with 3c45ead's binaries:
  - Rust tier: day 12 part 1 85.1 to 53.2 ms (0.63), day 10 part 2 349 to 303 ms (0.87).
  - Go: day 12 part 1 223 to 187 ms (0.84), day 10 part 2 672 to 616 ms (0.92).
  - Every other Go day is within 2.5% (31 rounds for days 1 and 8).
  - Rust days without a Heap compile to the same native code as before (checked with
    `LOCUS_NATIVE_ASM` on days 4, 5, 9 and 11), but against the old incremental build, days 1 (0.05
    ms), 5 part 2 and 9 part 2 read 1.13, 1.05 and 1.03. Built non-incrementally, the same two sources
    put those days at 0.97, 0.99 and 0.98, and AoC 2025 day 2 part 2 (0.16 ms) at 1.06 instead.
    Adding one unused builtin to the old source moves day 1 by 9%. These small days move with code
    layout, not with this change.
- `dijkstra(start, next)` -> `Map[T, Int]`, `dijkstra(start, next, done[, h])` -> `Option[Int]`: `bfs` and
  `shortest` with weighted steps, where `next(state)` gives `pair(state, cost)` steps (PLAN.md day 12
  finding 1). Starts as in `bfs`; the Map is in settled order, cheapest first, ties first reached; a
  negative cost is E-RT-ARG. Next giving bare states is E-TYPE-MISMATCH "a step of `dijkstra`" with a fix
  naming `pair(state, cost)` and `bfs` / `shortest`. `dijkstra` is no longer a foreign-name hint. Both
  implementations share `shortest`'s A* queue and find Int states below 2^20 through a table. Rust
  compiles `pair(a, b)` to the Pair constructor, which the native tier builds in place. `pass/dijkstra.loc`,
  `fail/dijkstra_step_type.loc`, `fail/rt_dijkstra_cost.loc`; `fail/shortest_hint.loc` now uses `a_star`.
- Rust's moves at a local's last read now go only where they can help (DESIGN.md, "Moving a local at
  its last read"). 50eb55b made AoC 2026 day 9 part 2 4-5% slower on the native tier.
  - It now moves only collections (List, Map, Set, Heap, Grid) and type variables, not a `Pos`, record
    or Text, which copy-on-write never copies.
  - It also moves a local copied into another (`var todo = moves`), so `propagate`'s list stays
    unshared and its first `pop` no longer copies 100k elements.
  - It no longer moves into a loop's source or a value that is only returned.
  Release, `--repeat 5`, both parts per process, interleaved with dcce693's binary and a second build of
  it as a control:
  - day 9 part 2 is 0.980 median and min, 31 rounds (the control 1.006 and 0.999);
  - day 11 part 2 is 0.876 median and 0.879 min, 21 rounds;
  - day 10 part 2 is level, 21 rounds: 1.008 median and 0.997 min (control 1.004 and 0.996).
  A full 21-round sweep of every AoC 2026 day and AoC 2025 days 1-2, both tiers, found nothing else
  outside �2.5%. `pass/moved_locals*.loc` adds copies into a variable, a drained copy, a Grid, a loop
  source and a List built from a local.
- Rust moves a local into a call at its last read instead of cloning it (PLAN.md day 11 finding 3, the
  codegen half): codegen records each local holding anything but an Int, Float or Bool that it passes
  to a def, a function value, a builtin or a mutating builtin's later arguments, and `moves.rs` sets
  `TAKE` on that read when a liveness pass over the proto's registers finds it dead afterwards on every
  path (not read again in this loop iteration or the next, nor by a closure built later; `requires` and
  `ensures` read every parameter, since their failures show them). So `spans.sort_by(_.lo)`,
  `undone.flat_map(...)` and `spans = preimage(ins, spans)` hand over a List nothing else holds, and the
  builtin takes its Vec instead of copying it. Go is unchanged: its reading builtins are borrowed and
  walk the slice in place (DESIGN.md, "Moving a local at its last read"). AoC 2026 day 11 part 2,
  release, `--repeat 5`, 21 rounds interleaved with main's binary: native tier 76.2 to 63.6 ms median
  (min 68.9 to 59.4), VM 280 to 269 ms. Every other AoC 2026 day and AoC 2025 days 1-2 level in both
  tiers (days 3, 4 and 9 rechecked over 31-41 rounds against a main-against-main control).
  `pass/moved_locals.loc`, `pass/moved_locals_release.loc`, `tools/moved_args.expect`.
- `scripts\profile.ps1` (with `scripts\sampler.py`): a sampling profiler for the Rust implementation, its
  counterpart of Go's `--cpuprofile`. It starts `bin\rust\locus.exe` suspended, samples each busy thread
  every millisecond (a copy of its stack, walked with dbghelp while the thread runs on; native-tier code
  through its frame pointers) and prints the share of time per function, self and inclusive, and with
  `-Lines` per source line; `-Folded FILE` writes flame graph input. Python and Windows only, no admin.
  The release profile now builds with `debug = "line-tables-only"`, and `build.ps1` copies `locus.pdb`
  beside the exe: function names in a `debug = false` pdb are only publics, wrong where identical code
  was folded. Speed is unchanged: interleaved against a `debug = false` build of the same source, AoC
  2026 days 5, 7 and 9 within 1%, days 10-11 level or faster.
- Go: `is_empty`, `get_or` and `to_int`'s fallback after a fused load call `length`, `get` and `to_int`
  directly instead of looking them up by name on every call, and `sort`, `sort_desc`, `sort_by`,
  `sort_by_desc` and `sort_in_place` use `slices.SortStableFunc` instead of `sort.SliceStable` and its
  reflect swapper, with `sort_by` comparing Int keys as `int64`. Order, stability and errors are
  unchanged. AoC 2026 day 11 part 2, release, interleaved medians: 231 to 210 ms with `sort_by(_.lo)`,
  270 to 231 ms with `sort()`. Every other day level. `pass/sort_stable_long.loc`.
- Rust's higher-order builtins (`map`, `filter`, `flat_map`, `fold`, `scan`, `any`, `all`, `count`,
  `find`, `sort`, `sort_by`, `min_by`, `max_by`, `to_list`) take the Vec of a List nothing else holds
  instead of cloning every element, and `flat_map` moves the elements of each unique result list.
  `sort_by` (and `sort_by_desc`) sorts Int keys with a primitive compare, still stable. AoC 2026 day 11
  part 2, interleaved with main's binary, 21 rounds: native tier 129 to 122 ms (min 124 to 115), VM 196
  to 188 ms. Every other AoC 2026 day and AoC 2025 days 1-2 level. `pass/builtin_inputs.loc`.
- Rust's native tier builds and reads records with an object itself (AoC 2026 day 11's `Span(lo, hi)`
  near 1e13): a 1- or 2-field constructor whose fields do not pack is one direct call (`h_data_obj`)
  instead of `Vm::step`, and a field read of a `Value::Data` loads the field from the `DataObj` inline
  (an Int as two loads, anything else with an inline reference count increment) instead of calling
  `h_field_at` / `h_int_field_at`. `Fields` is `repr(u8)` so its layout can be probed. The Int read and
  the constructor's call are cold blocks at the function's end, so the packed path's code and register
  allocation are what they were (in line, they cost day 3's loop of packed `Pos` reads 1.5-2%).
  Release, best of 9 interleaved rounds of `--repeat 5` against main's binary: day 11 part 2 122.7 to
  103.0 ms (-16%), day 9 part 2 10.6 to 9.3 ms (-12%), day 10 part 2 342 to 314 ms (-8%), day 3 part 2
  -0.6% (25 rounds); the rest level, but for parts of 0.05-0.12 ms (AoC 2026 day 2 part 1, AoC 2025
  day 1) 2-3 µs slower, whose native code is identical to main's: placement in the binary.
  `pass/native_wide_records_release.loc`.
- Rust's native tier answers small builtins inline instead of through `h_callb` (PLAN.md day 11 finding
  2): `first` and `last` of a non-empty List (the element, with a reference taken), `min` and `max` of two
  Ints (one instruction, and an Int result the flow analysis knows when both operands are Ints), and
  `index_of` of a List by the word-by-word search `contains` already used. `length` and `is_empty`
  results are known to be an Int and a Bool. An empty List, other kinds of value and an element with an
  object before a match go to the builtin as before, so errors and traces are the VM's. Release, `--repeat
  5`, medians of 10 rounds interleaved with main's binary: day 11 part 2 128 to 100 ms, day 9 part 2 11.1
  to 10.0 ms; every other AoC 2026 day and AoC 2025 days 1-2 level. `pass/small_builtins_release.loc`,
  `fail/rt_last_empty_release.loc`.
- `shortest(start, next, done)` → `Option[Int]`: the fewest steps to a state where `done(state)` (or to a
  goal state), breadth-first, stopping at the first; `shortest(start, next, done, h)` searches A*-style
  with `h` a lower bound on the steps left. Starts and states as in `bfs`. Unknown-name hints for
  `astar`, `a_star`, `dijkstra` and `shortest_path`. Rust calls a builtin with more than three arguments
  through `Op::Call` on the builtin as a value. `pass/shortest.loc`, `fail/rt_shortest_h.loc`,
  `fail/rt_shortest_h_done.loc`, `fail/shortest_goal_type.loc`, `fail/shortest_hint.loc`.
- Rust's native tier on AoC 2026 day 10's A* (`broadcast_moves`), whose closures were compiled but
  whose calls of them were not: `f(x)` of a closure in a register calls its native code directly, with
  the closure as its captures, once the closure is compiled (the run's table of code addresses now also
  holds each proto's number of parameters, which the call checks); `==` and `!=` of two Lists compare
  them inline while their elements are Ints; and `push` and `pop` on a Heap run the builtin through a
  helper instead of `Vm::step`. Day 10 part 2, release, in-process medians interleaved with the old
  binary: 392 to 345 ms (11 rounds: 392 to 353). Every other AoC 2026 day and AoC 2025 days 1-2 level.
  `pass/native_calls_release.loc`, `fail/rt_empty_heap_native_release.loc`.
- Go keys Maps and Sets by composite values (Lists, records, Options, Sets, Maps, Grids, Ranges,
  Fracs, records not packed into a word) with a structural 64-bit hash confirmed by structural equality, instead of
  writing each key out as text with `fmt` (DESIGN.md "Composite map keys"). Equality is unchanged.
  Rust already hashed structurally. AoC 2026 day 10 part 2, release, warm: 1412 to 681 ms. Every other
  AoC 2026 day and AoC 2025 days 1-2 are level on main against the binary from before the day 10
  merges. On the branch alone day 7 was 0-3% and day 5 part 2 2.5-4% slower; merged, with the same key
  code, both are level (day 5 part 2 within 1%, day 7 averaging +0.3% over four runs), so that was code
  placement. `pass/composite_keys.loc`.
- `locus run`'s input and `read_file` read each `\r\n` as `\n`, as `"""` text already did, so
  `split(input, "\n\n")` gives the blank-line sections of a CRLF file too (it gave one section, while
  tests on a `"""` example passed). STDLIB.md says so beside `split` (DESIGN.md "Text from a file has
  `\n` line endings"). `tools/` scripts get `X_input.txt` copied beside `X.loc`.
  `pass/blank_line_sections.loc`, `tools/sections.expect`.
- Rust's native tier on AoC 2026 day 9 as committed (masks, 64-entry tables, `back(k)`, `for k, d in
  dirs`, `g.neighbors(p)`, duplicate pushes): `for q in neighbors(g, p)` and `neighbors8` loop without
  building the List (`GridFn::Near`; a `var` grid the body may change keeps the builtin); `xs[i]` of a
  constant whose value is a literal List reads it in place (`Op::IndexK`); a `for` loop's Int variables
  (a List's index and Int elements, a Range's values) keep their kind; a small def lowered in place
  keeps only the depth check, empties registers that never hold an object once per function, and leaves
  scalar arguments alone; registers that die before a loop are released on the way in (liveness); and an
  Int or Float written over one stores only its payload (DESIGN.md "Native tier"). Day 9, release, median
  of 20 in one process: part 1 18.6 to 10.9 ms (the bit-operator session's own rewrite, the 7.4 ms
  reference, measured 11.2 on the base binary at the same time), part 2 25.2 to 17.7; fresh runs as
  TIMINGS.md takes them: 19.2 to 12.7 and 26.7 to 19.3. Day 3 part 2 13.7 to 13.0. Freeing a List from
  native code drops only its elements with an object: day 4 part 2 9.4 to 8.2 ms.
  `pass/neighbor_loops_release.loc`, `pass/const_tables_release.loc`,
  `fail/rt_const_table_index_release.loc`.
- `x[i] op= v` on a Grid or a List element compiles as `x[i] = x[i] op v` would (the index once, then
  the typed read and the plain element write) instead of a generic read and the `__set_index` builtin,
  in both implementations; Maps keep their path. In Rust's native tier the old form ran every such
  assignment through the VM (AoC 2026 day 9's `on[p] |= b`: 19k slow paths a run in `propagate`).
  Rust's native tier also releases a shared value inline (a reference count above one is decremented in
  place; only the last reference calls the runtime), and answers `is_empty` and `length` of a List from
  its length word. Day 9, release, median of 10: Rust part 1 10.5 to 8.9 ms, part 2 16.1 to 11.3; Go part
  2 86 to 83. `pass/compound_elements_release.loc`, `pass/lengths_release.loc`,
  `fail/rt_compound_index_release.loc`.
- Rust's `run --release` reuses the native code an earlier run of the same program compiled: each run
  saves what it compiled in the user's cache directory (`%LOCALAPPDATA%\locus\cache`, 64 MB at most),
  and the next run starts with it, so those functions are native from their first call
  (DESIGN.md "Native code cache"). `LOCUS_CACHE=off` turns it off; `LOCUS_CACHE=<dir>` moves it (CLI.md).
  Compiled code now reaches helpers, statics, the code table and constants only through relocations.
  AoC 2026, whole runs, median of 11, cache off against warm: day 9 140.4 to 126.9 ms (part 2 33.2 to
  25.1), day 3 17.9 to 14.2, day 4 15.3 to 13.2, day 5 10.9 to 9.9; a first run, which saves, 0.7 to
  1.3 ms slower than with the cache off; days that compile nothing level. `tools/native_cache.expect`
  (an `.expect` script may now set environment variables with `# env NAME=value`), and
  `build.ps1 -Impl rust` checks that a second run compiles nothing.
  Merged with constant literals built once: a program's constant Lists and records join the cache key
  by their literal text and structural hash (before, any such constant turned the cache off), and an
  inlined def's error exit reaches `h_unwind` through a relocation.
- Go: a Text literal pattern (`match s` with `"|" -> ...`) compares with the Text jump, as Rust does,
  instead of generic equality outside the VM's main loop. AoC 2026 day 9 part 1 (a million `match`es
  of a one-character Text): 191 to 170 ms. `pass/match_text_literals.loc`.
- Rust's native tier lowers small defs (at most 64 instructions, no call, no loop) into their callers,
  runs `xs.contains(x)` on a List inline for an x without an object, and builds Ranges and grows a full
  List's `Append` without the VM (DESIGN.md "Native tier"). AoC 2026 day 9, release, median of 10: part 1 68 to 41 ms, part 2 23 to 20; 3M calls of a
  small def 64 to 44 ms. `pass/native_inline_release.loc`, `fail/rt_inlined_def_release.loc`.
- A List, record or constructor literal of literals (`[Pos(-1, 0), Pos(1, 0)]`) is built once, when
  its def is compiled, and shared; value semantics copy it before a change. A lambda written in place
  whose body is a `do` block of `let`s and then an expression now runs in the caller's loop like a
  one-expression body (`dirs.all(fn(d) => do let q = p + d ... end do)`). Both implementations
  (DESIGN.md "Constant literals and do-block lambdas"). AoC 2026 day 9 part 1, release, median of 10:
  Go 289 to 193 ms, Rust 92 to 68. `pass/const_literals.loc`, `pass/const_literals_release.loc`,
  `pass/inline_do_lambdas.loc`.
- Bit operators on Int: `a & b`, `a | b`, `a ^ b`, `~a`, `a << n`, `a >> n`, and `&= |= ^= <<= >>=`, with
  Python's and Rust's precedence (looser than `+ -`, tighter than comparisons: `m & 1 << i != 0` tests
  bit i); builtins `bit_count(n)` and `trailing_zeros(n)`. `x << n` overflows like `x * 2^n`, `x >> n`
  floors, a negative count is the new `E-RT-SHIFT`. A Bool operand gets the logical operator as its fix;
  `popcount`, `count_ones`, `ctz` and `xor` hint at the Locus spelling. STDLIB.md "Bits" shows a small set
  as an Int mask. Both implementations; Rust's native tier lowers them inline. AoC 2026 day 9 part 1 as
  masks (scratch rewrite), release, median of 10: Rust 7.4 ms against 96 for the `List[Text]` original,
  Go 31 against 280 (DESIGN.md). `pass/bit_ops.loc`, `pass/bit_ops_release.loc`, `fail/rt_shift_*.loc`,
  `fail/type_bit_bool.loc`, `fail/hint_popcount.loc`.
- Rust's native tier does day 9's slow paths itself: `k * p`, `p * k`, `-p` and `p == q` of a `Pos`,
  `g[p] = x`, `for p, x in g`, `push`/`pop` on a List of its own, Set `add`/`remove` and building a
  closure (DESIGN.md "Native tier"). AoC 2026 day 9, release, median of 15: part 1 108 to 93 ms, part 2
  39 to 25; a `push`/`pop` loop 123 to 8 ms (it was slower than the VM's 77). No other solved day moved.
  `pass/native_pos_release.loc`, `pass/native_collections_release.loc`,
  `fail/rt_pos_scale_overflow_release.loc`, `fail/rt_pop_empty_release.loc`.
- Go: a lambda passed straight to a builtin that only calls it (`xs.all(fn(d) => do ... end do)`, also
  `map`, `filter`, `any`, `count`, `find`, `fold`, `scan`, `flat_map`, `sort_by`, `min_by`, `max_by`,
  `bfs`) no longer shares the collections it captures, so the caller's next write does not copy them.
  AoC 2026 day 9 part 1 (a helper checking a 140x140 grid through such a lambda): 1.5 s to 0.29 s. No
  change in Rust, whose reference counts are exact. `pass/borrowed_captures.loc`.
- A runtime failure on a `None` or `Err` says where it was made (AoC 2026 day 9): without `--release`,
  `unwrap called on None (returned by propagate at line 158, then by search)`, and the same note
  on `let Some(..)` / `let Ok(..)` and on `fail` in a `None` / `Err` arm. Both implementations;
  `fail/rt_provenance.loc`, `fail/rt_provenance_release.loc`. Conformance `fail/` files may require an
  error's whole message with `// message: text` lines.
- Faster `slice` of a Text. Rust's native tier cuts a short ASCII Text inline and calls a direct helper
  for other ASCII Texts, which reuses a long temporary nobody else holds (`slice(s ++ s, 1, -1)`); Go
  takes the result's object from the slab text-pattern captures use. AoC 2025 day 2 by brute force,
  release, warm: Rust part 1 211 to 129 ms, part 2 254 to 195; Go 225 to 177 and 271 to 230. No solved
  day of 2025 or 2026 moved. `pass/text_slice_release.loc`.
- Faster `++` on Texts in Rust's native tier: two short Texts whose bytes fit one (14) join inline, and a
  longer result calls the concatenation directly instead of the VM's step (AoC 2025 day 2 by brute force,
  `contains(slice(s ++ s, 1, -1), s)` over 2.8M IDs: part 2 284 to 254 ms). `pass/text_concat_release.loc`.
- A Range fits a builtin's `Seq[Int]` parameter, as it fits `Seq[N]`: `(1..5).product()` was
  `E-TYPE-OPERAND` in both implementations (`product` is the only such signature).
  `pass/seq_functions.loc`.
- `div_ceil(a, b)`: a / b rounded up, right for every sign (AoC 2025 day 2, where all three solutions
  needed it and Locus's `(a + b - 1) / b` is wrong for a negative a). Division by zero is
  `E-RT-DIV-ZERO`; `ceil_div`, `ceildiv` and `div_ceiling` hint at it. `pass/div_ceil.loc`,
  `fail/rt_div_ceil_zero.loc`, `fail/hint_div_ceil.loc`.
- STDLIB.md says the "Lists and sequences" functions that read `xs` take any Seq (`ids.sum()` on a
  Set). `pass/seq_functions.loc`.
- `locus new` writes the year of the folder (the 2025 of `AoC2025\locus`) in the template's `why`, or
  none, instead of always 2026.
- A call to a def that hides a builtin of the same name (`def extend(...)`, then `s.extend(xs)` inside it)
  and does not fit gets a fix on its `E-TYPE-MISMATCH` or `E-ARITY`: "this calls your def `extend`, which
  hides the builtin `extend`: rename your def to reach the builtin". REFERENCE.md says a def hides a
  builtin, also in method form (AoC 2026 day 8). `fail/hidden_builtin_type.loc`, `fail/hidden_builtin_arity.loc`.
- `solve(a, b)`: exact linear equations, in both implementations (AoC 2026 days 6 and 7). Rows of
  Int or Frac coefficients, one right-hand side each, any number of equations; never Float. List rows
  give `Option[List[Frac]]` (`None` unless every unknown is pinned down); Map rows (`Map[K, Int]` or
  `Map[K, Frac]`, a missing key is 0) give `Option[Map[K, Frac]]` of the unknowns the equations pin
  down. `None` when they contradict each other. Fraction-free Gauss-Jordan on Int rows divided by their
  gcd, each step exact (Rust i128, Go int64 with a math/big fallback), so it aborts (`E-RT-OVERFLOW`)
  only when a reduced equation passes Int; ragged rows or a length mismatch are `E-RT-ARG`. `inv`,
  `inverse`, `linalg`, `linsolve` and `lstsq` hint at it, and a call with Floats gets a fix that says
  why. `pass/solve.loc`, `pass/solve_release.loc`, `fail/rt_solve_overflow.loc`,
  `fail/rt_solve_frac_overflow.loc`, `fail/rt_solve_lengths.loc`, `fail/hint_inv.loc`,
  `fail/type_solve_float.loc`.
- `to_int(x)` on a Float (`E-TYPE-OPERAND`) now has a fix that leads with `round(x)`: a whole number
  computed in Float can land just below it (a friend's day 6 NumPy solve gave 42.99999999999997, which
  Python's `int()` truncated to a wrong answer). It names `trunc`/`floor`/`ceil` for the other directions
  and Frac for an exact result. The hint for `int(x)` leads with `round` the same way.
  `fail/hint_float_to_int.loc`, `fail/hint_foreign_int.loc`.
- Faster `lines`, `scan` and `fold`, in both implementations (2025 day 1). `fold` and `scan` with a
  two-parameter lambda written in place compile to a loop in the caller, as `map` and `count` do, after
  any `map`/`filter` chain before them; a failure in the body is traced to the caller, as for `map`.
  `lines` splits in one pass into a List counted beforehand (Go: Text objects from one block; Rust: a
  short line read as one 16-byte word, as `split` and `words` now do too). Rust's allocator keeps freed
  blocks of 256 bytes to 4 MB for reuse (up to 32 MB) instead of letting the process heap decommit them.
  Go fuses `to_int` of a local into one instruction that parses a Text of digits in place, and runs
  `TEXT_PAT` in the VM's main loop. Day 1 warm in release: Go 0.45 / 0.44 to 0.29 / 0.34 ms, Rust 0.26 / 0.20
  to 0.12 / 0.12 ms. `pass/inline_fold_scan.loc`, `pass/lines_split_words.loc`.
- Faster text patterns, in both implementations (2025 day 1 parses each line with
  `"L" ++ n -> -to_int(n)`). Rust's native tier matches a literal of up to 7 bytes then one name on a
  short Text inline (the capture is the text's words shifted down), sends other patterns to a helper
  instead of `Vm::step`, and parses `to_int` of a short Text of digits directly; the VM's match no
  longer allocates its capture lists. Go's match binds in place without a closure, compares literals
  byte by byte, does not recount an ASCII capture's code points, and takes captures' Text objects from
  a block of 64. Day 1 warm in release: Go 0.53 / 0.52 to 0.45 / 0.44 ms, Rust 0.45 / 0.34 to 0.28 /
  0.15-0.22 ms; 2026 day 5 part 2 (Rust, `to_int` in its search) 4.6 to 4.3 ms. `pass/text_patterns_release.loc`.
- `scan(xs, init, f)`, the running fold: a List of init, then the state after each element
  (`[3, 1].scan(0, fn(a, x) => a + x) == [0, 3, 4]`), in both implementations. `accumulate`, `scanl`,
  `scan_left`, `running_fold` and `cumsum` hint at it. `pass/scan.loc`, `pass/scan_release.loc`,
  `fail/hint_scan.loc`.
- Constraints on type parameters: `def total[T: Num](xs: List[T]) -> T` may use `+ - * / %`, unary
  `-`, `sum` and `abs` on T, which is then Int, Float or Frac. `Num` is the only constraint (`==`, `<`
  and hashing already work on every type). In such a def an Int literal takes type T where it meets one,
  so `var s = 0` then `s += x` works for Floats and Fracs too. Each numeric instantiation compiles to
  its own proto, so literals become `0.0` / `frac(0)` there and typed instructions apply. New
  `E-TYPE-CONSTRAINT` for another constraint name (`T: Ord`: remove it; `T: Numeric`: write `Num`) or a
  call that passes a non-numeric type; arithmetic on an unconstrained T keeps `E-TYPE-OPERAND`, now
  with the def's brackets as the fix. `def f<T>` and `where T: Num` get hints. Go's constant pool no
  longer merges two different Frac constants. `pass/num_constraint.loc`, `pass/num_constraint_release.loc`,
  `fail/type_constraint_*.loc`, `fail/type_num_int_value.loc`, `fail/hint_angle_generics.loc`,
  `fail/hint_where_clause.loc`.
- Faster lexing, in both implementations: punctuators match by a switch instead of trying all 37 in
  turn, spans without a newline advance in one step, and the token list is sized from the source.
  Tokens, comments, positions and diagnostics are unchanged (checked against the old lexers on every
  conformance and AoC file and their truncations). Day 7 lexes in 20 µs instead of 56 (Go); `check`
  is 0.05 ms faster per run in each. Start-up otherwise measured and left: `locus version` costs what
  a hello-world does in each language, and Go's 1.7 ms gap to Rust is its runtime (DESIGN.md
  "Start-up").
- Faster Maps and Sets keyed by Text, in both implementations (AoC day 7 keys every Map by a location
  name). Go keys a text of up to 7 bytes by one word (its bytes and length) in the table Int keys use,
  and a longer one by its string, instead of hashing a 4-field struct; Rust hashes a text of up to 14
  bytes as the two words it is stored in instead of byte by byte. Order, equality, value semantics and
  `show` are unchanged. Day 7 warm in release: Go 1.66 / 12.0 to 1.35 / 9.8 ms, Rust 1.25 / 8.06 to
  1.10 / 7.35 ms; a Text-keyed microbenchmark Go 11.0 to 5.1 ms, Rust 5.7 to 4.6 ms. No day slower.
  `pass/text_keys.loc`.
- Rust native tier: more instructions stay out of `Vm::step` (AoC day 7's `combine` and `position` read
  Maps out of records and loop over them). A field of any record or Pair (a Map, a List, a Text, an Int
  of a record with more than two fields), `m[k]` on a Map (with its default) or a List, `m[k] = v` and
  `m[k] op= x` on a Map, `for` over a Map's keys or entries and a Set, `for Pair(a, b) in xs` over Pairs
  that do not pack, list literals, the empty List that `map`/`filter` start from, and constructors of
  more than two fields go through small runtime helpers; comparing two Bools or two Ints is inline.
  Each helper runs the VM's handler for anything else, so copy-on-write, insertion order, errors and
  traces are the VM's. Day 7 in release, warm: part 1 1.33 to 1.25 ms, part 2 9.21 to 8.05 ms; in one
  fresh run (timings.ps1) part 2 10.09 to 9.83 ms, as `combine` is not compiled before part 2 ends. No
  day slower, in the VM or native. A second helper call on a cold path made day 4's loop 3% slower, so
  each helper replaces the `Vm::step` call one for one.
  `pass/native_maps_records_release.loc`, `fail/rt_key_native_release.loc`,
  `fail/rt_overflow_map_native_release.loc`.
- Go: a def's parameter that only reads its argument no longer marks it shared, so the caller's next
  change through its var no longer copies the whole collection (AoC day 7 passed a growing map to a
  helper on every step and then wrote to it: each write copied the map). After codegen, a fixed point
  over every def's bytecode keeps a parameter borrowed unless its def returns it unshared (the body's
  final local or `return xs`), mutates it in place, passes it on to a parameter that is not borrowed,
  or uses it in an instruction the analysis does not know; call sites then load such an argument
  without sharing it, unless a later argument could change that var first. A read that lets a value
  escape (an element, a stored or captured argument) still shares it. A `-tags locusverify` build
  checks that no def returns a borrowed argument unshared. Behaviour is unchanged, and Rust needs
  nothing (its `Rc` counts are exact). Day 7 part 1 in Go: 2.7 to 1.6 ms warm, 4.8 to 1.9 ms in a fresh
  process. `pass/borrowed_args.loc`.
- `Frac`, an exact rational (AoC day 7 solved linear equations by integer Gauss-Jordan with gcds and a
  divisibility check). `frac(n, d)` and `frac(n)` build one, always reduced with a positive
  denominator; `num(f)`, `den(f)`, `is_int(f)`, `to_int(f)` (exact, aborts with `E-RT-ARG` unless
  whole), `floor`/`ceil`/`round`/`trunc` and `to_float` read it. `+ - * / %` and comparisons take two
  Fracs or a Frac and an Int (`f * 2`, `f == 0`), giving a Frac; a Float does not mix
  (`E-TYPE-MISMATCH` with the fix `to_float(f)`), and an Int where a Frac is wanted gets the fix
  `frac(n)`. `str` writes `3/4` (whole: `5`), `show` writes `frac(3, 4)`. Fracs are map keys and work
  with `sort`, `min`, `max`, `sum`, `product` (an empty one is `frac(0)`/`frac(1)`), `abs`, `sign`.
  A result whose reduced parts do not fit an Int aborts with `E-RT-OVERFLOW` (intermediates are exact),
  division by zero and `frac(n, 0)` with `E-RT-DIV-ZERO`. A user type named `Frac` is
  `E-NAME-DUPLICATE`; `Fraction`, `numerator`, `denominator` get hints. Both implementations; the Rust
  native tier takes its slow path for Frac operations. `pass/frac.loc`, `pass/frac_release.loc`,
  `fail/type_frac_float.loc`, `fail/type_frac_to_int.loc`, `fail/rt_frac_div_zero.loc`,
  `fail/rt_frac_zero_denominator.loc`, `fail/rt_frac_overflow.loc`, `fail/rt_frac_not_whole.loc`,
  `fail/frac_builtin.loc`, `fail/hint_fraction.loc`, `fail/hint_numerator.loc`.
- `retain(c, f)` keeps only the elements of a var's List or Set where `f(x)`, or the entries of its Map
  where `f(k, v)`, in place and in insertion order (AoC day 7 rebuilt a map with
  `map_of(coef.entries().filter(_.second != 0))`). It is **mut** like `push`, O(n) and copy-free when
  the var is the only holder; a copy taken before is unchanged. `m.retain(_ != 0)` reports
  `E-TYPE-OPERAND` with the fix `m.retain(fn(k, v) => v != 0)`. `filter` on a Map still returns a List
  of keys. Both implementations; the Rust native tier runs it through its VM fallback.
  `pass/retain.loc`, `pass/retain_release.loc`, `fail/hint_retain_map.loc`.
- An Int scales a `Pos`: `k * p` and `p * k` multiply both fields, `p / k` and `p % k` divide each field
  and floor like Int `/` and `%` (`Pos(7, -3) / 2 == Pos(3, -2)`), and `-p` negates both (it reported
  `E-TYPE-OPERAND`, AoC day 7, which doubled with `p + p` and halved with a `half` def). Overflow and
  division by zero abort as for Int; `*=`, `/=` and `%=` work too. `Pos * Pos` and `k / p` are
  `E-TYPE-OPERAND`, the first with the fix `Pos(a.r * b.r, a.c * b.c)`; `p * 1.5` is
  `E-TYPE-MISMATCH`. The checker waits for a lambda parameter's type before choosing between a number
  and a Pos (`dirs.map(fn(d) => d * 3)`). Both implementations, through the generic arithmetic and
  negate instructions; the Rust native tier takes its slow path for them. `pass/pos_scaling.loc`,
  `pass/pos_scaling_release.loc`, `fail/type_pos_times_pos.loc`, `fail/type_int_div_pos.loc`,
  `fail/type_pos_float.loc`, `fail/rt_pos_overflow.loc`, `fail/rt_pos_div_zero.loc`.
- A match arm's body may be one assignment as well as an expression (`Set(n, v) -> m[n] = v`,
  `Some(v) -> total += v`, `"#" -> g[p] = "X"`); it has value Unit. `unit` is a literal of type Unit, so
  `None -> unit` is a do-nothing arm (it reported `E-NAME-UNDEFINED`, AoC day 7). A `let` in an arm, or
  a second statement on the next line, reports the new `E-PARSE-ARM-BODY` with the fix "wrap
  statements in `do ... end do`" instead of `E-PARSE-PATTERN` at the `=`. A match whose value is used
  still cannot mix a Unit arm with another type. `unit` is now a keyword. Both implementations (parser
  only: an assignment arm is a one-statement block, `unit` an empty one); `pass/arm_assignments.loc`,
  `fail/arm_let.loc`, `fail/arm_second_statement.loc`, `fail/arm_second_statement_keyword.loc`,
  `fail/type_arm_unit_mix.loc`.
- A record pattern whose parts are names, `_` or such record patterns always matches, so it covers its
  constructor in a match at any depth: `Some(Pair(n, p))` and `None` is exhaustive (it reported
  `E-MATCH-NONEXHAUSTIVE: match does not cover: Some`, AoC day 7). A literal or union constructor
  inside still makes the arm refutable. Both implementations; `pass/irrefutable_records.loc`,
  `fail/nonexhaustive_nested.loc`.
- A native tier for the Rust implementation (DESIGN.md "Native tier"): `locus run --release` compiles
  hot functions to machine code with Cranelift on a background thread and moves running loops into it;
  `check`, `test` and short runs stay in the VM, and `--no-native` (or `LOCUS_NATIVE=off`) keeps `run`
  there. Results, errors and stack traces are the VM's (a differential run over every conformance and
  AoC program finds no difference). `LOCUS_NATIVE=all` compiles every function at its first call, for
  running the conformance suite natively; `LOCUS_NATIVE_STATS=1` reports what was compiled. Codegen
  records the checker's Int, Float and Bool results for the tier (`Proto::dst_kinds`). AoC release,
  whole runs before and after: day 3 40.7 to 19.1 ms (part 2 31.8 to 10.4), day 4 19.1 to 15.5 ms
  (part 2 10.0 to 6.1), day 5 13.2 to 12.0 ms; days 1, 2 and 6 compile nothing and are level. Go is
  unchanged.
- `Grid[T]` and `Pos` in both implementations (DESIGN.md "Grid and Pos"). `grid(input)` reads a 2D
  map; `g[Pos(r, c)]`, `get_or(g, p, d)`, `get(g, p)`, `contains(g, p)`, `for p, x in g` and
  `g[p] = x` read and write it like a Map from Pos to cell; `rows`, `cols`, `positions(g, x or f)`,
  `count(g, x or f)`, `neighbors(g, p)` and `neighbors8(g, p)` work on the whole grid; `print(g)` shows
  the map. `Pos { r, c }` is a built-in record with `+` and `-`. `grid(rows)` and `grid(n, m, x)` build
  Grids of any cell type. Diagnostics: `g[r][c]` gets the fix `g[Pos(r, c)]`, `length(g)` names
  `rows`/`cols`, a user type named `Pos` says it is built in, `+` on another record names Pos, and
  `in_bounds`, `width`, `height`, `neighbours`, `adjacent` and `find_all` get their Locus spelling.
  A ragged grid aborts with `E-RT-ARG`, `g[p]` outside with `E-RT-INDEX`. Grid reads and Pos `+`/`-`
  compile to typed instructions. AoC day 3 with a Grid, release, Go / Rust: part 2 36.7 to 30.8 /
  37.4 to 31.9 ms, part 1 level; other days level. `pass/grid.loc`, `fail/hint_grid_*.loc`,
  `fail/pos_builtin.loc`, `fail/type_record_plus.loc`, `fail/rt_grid_*.loc`.
- Cheaper values in both implementations (DESIGN.md "Records without objects"). A constructor of one
  small Int or of two fields that are each a small Int or a one-character ASCII Text (`Point(r, c)`,
  `Pair(i, "x")`, `Ok(5)`) is stored in the value with no object, and is a Set or Map key hashed as a
  word. Rust writes Int, Float and Bool results and `Some` of a short Text as one 16-byte store and
  compares short Texts in two words; Go reads packed fields without a call. `%` uses a 32-bit divide
  when it can, and `repeat` fills by bulk copies. AoC release times, Go / Rust: day 3 part 2 58.9 to
  36.6 ms / 52.2 to 37.7 ms; day 4 part 2 10.5 to 9.6 / 12.6 to 10.0 ms; day 4 part 1 2.15 to 1.96 /
  1.79 to 1.68 ms; Rust day 3 part 1 0.89 to 0.76 ms. No program changes; `pass/small_records.loc`
  checks records on both sides of the size limits.
- A Rust implementation in `impl/rust/` (`scripts\build.ps1 -Impl rust` builds `bin\rust\locus.exe`):
  the whole language and the query tools behind the same CLI, with no dependencies. It passes the
  conformance suite and every AoC day with output identical to Go's, and runs 9 of the 12 AoC parts
  faster (day 6: 0.87 and 1.23 ms against 1.30 and 1.90; day 4 part 2 is still slower, 12.5 ms against
  10.6), with every whole run 1 to 7 ms quicker. See DESIGN.md "Rust implementation".
- Maps and Sets keep insertion order after `remove` (it moved the last key into the removed one's
  place, contrary to STDLIB.md); a key added again goes last. Removal is still O(1): it leaves a hole
  that iteration skips, compacted once holes are half the entries. Both implementations.
- STDLIB.md now says how a Float displays: `str(2.0) == "2.0"`, `str(1000000.0) == "1e+06"`.
  `pass/display_and_removal.loc` covers both.
- `empty_map(d)`: a map whose missing keys read as `d`, so `adj[a].push(b)` groups and `tally[w] += 1`
  counts without `get_or` (Python's `defaultdict`). Only written keys are in the map. `pass/default_maps.loc`.
- `bfs(starts, next)` searches from a List or Set of states at once, each at distance 0; the checker
  tells it from one start by the states `next` takes. `pass/bfs.loc`.
- `sum`, `product`, `min` and `max` of a `map`/`filter` chain with pure lambdas run in the chain's loop
  with no List built (Int `min`/`max` in one compare instruction). `pass/fused_reductions.loc`,
  `fail/rt_fused_min_empty.loc`.
- `--memprofile FILE` for `run` and `test`: a Go allocation profile, and the bytes and objects allocated
  on stderr.
- A missing map key's error now also suggests `empty_map(default)`.
- AoC day 6 with these: part 1 3.2 to 1.25 ms, part 2 2.8 to 1.8 ms (release, first call in a process),
  ahead of CPython (1.65 and 2.5 ms).
- STDLIB.md now says that `ints` reads a `-` right after a digit as a separator (`ints("7-8") == [7, 8]`),
  as it always has; `tour.loc` checks it.
- Faster start-up: every `locus run` is 2.1 to 2.5 ms quicker (day 2's whole run 11.8 to 9.3 ms).
  The Go implementation now needs Go 1.25, which no longer starts Winsock or loads `ws2_32.dll` and
  `winmm.dll` in every program (1 to 2.4 ms on Windows); `go.mod` names it, so `go build` switches
  toolchains by itself. Builtin signatures are parsed when the checker first meets a call to that
  builtin, not all at start-up (3,800 allocations). Day 3 part 2 also went from 65 to 60.5 ms with
  the newer Go. Behaviour is unchanged.
- Faster loops, matching day 4 against a friend's CPython (part 1: 4.2 ms to 2.1 ms; part 2: 25 ms to
  10.5 ms; day 3 part 2: 75 ms to 65 ms). `chars(t)` and `enumerate(xs)` feeding an inlined
  `map`/`filter`/`count`/`any`/`all`/`find` are walked in place, and the enumerate Pair is only built
  when the body uses it whole. A peephole pass fuses common sequences (an Int op or element read into a
  local, two Text locals compared, a Pair's two fields, `Some` of a local) and drops loop marks nothing
  resets; `xs[i] = v` with a local index skips a push. `for Pair(a, b) in xs` binds both fields in its
  loop step, `pairs()` loops step at the bottom, and a jump to a loop step is the step. A List left in a
  `var` when its def returns, never shared, is reused by `repeat`. Rarely run instructions moved out of
  the dispatch loop so Go keeps inlining its helpers. Fixed: the dispatch loop kept a stale frame pointer
  after a mutating builtin that calls back into the VM. Behaviour is unchanged.
  `pass/list_free_loops.loc`, `pass/reused_lists.loc`, `pass/fused_instructions.loc`,
  `fail/rt_typed_sub_overflow.loc`, `fail/rt_typed_mul_overflow.loc`, `fail/rt_typed_set_index.loc`.
- Faster calls and higher-order code (AoC day 5 part 2: 26 ms to about 15 ms). `map`, `filter`, `any`,
  `all`, `count` and `find` with a lambda written in place compile to a loop in the caller (a List is
  walked by index and sizes the result); builtins call lambdas without allocating an argument slice;
  a def without `ensures` returns in one `RET_CHECK`; a jump to a return is the return; a `match` on a
  `let` or parameter reads it in place, and one over three or more distinct constructors is one
  `SWITCH_TAG` jump; Map and Set keep Int keys in a plain Int-keyed index; `str` of an Int, `to_base`
  and Text `++` build short results in one allocation. Behaviour is unchanged.
- Loops step at the bottom in one instruction (`LIST_NEXT` for a `for` over a List and for inlined
  builtins, `RANGE_NEXT` for ranges); chains of inlined `map`/`filter` with pure lambdas share one loop and
  build no intermediate list (not before `any`/`all`/`find`, which stop early); a passing `requires`
  clause is one compare-and-jump; `to_int` parses plain digits directly; `replace` on ASCII text skips
  counting code points. Day 5 part 2: about 12 ms. `pass/inline_higher_order.loc`,
  `fail/rt_map_before_any.loc`.
- Int keys of Maps and Sets live in an open-addressing table, and adding a key is one probe sequence
  (`pass/int_keys.loc`).
- Smaller objects and fewer allocations: a constructor value keeps up to four fields in its own
  allocation (a Pair is 48 bytes, was 80), a short List keeps up to eight elements in its own, `for` with
  a pattern over a List walks it by index, and a field of a record whose type is known is read by index
  (`FIELD_LL`). Day 3 part 2: 84 ms to 74 ms; day 4 part 1: 5.2 ms to 4.1 ms.
- `locus run --repeat N` (median of N calls per part) and `--cpuprofile FILE` (Go implementation).
- `bfs(start, next)` and `bfs(start, next, max_steps)`: the distance of every state reachable from
  `start`, as a `Map[T, Int]` in breadth-first order. A negative limit is `E-RT-ARG`.
  `pass/bfs.loc`, `fail/rt_bfs_limit.loc`.
- `to_base(n, base)` and `from_base(text, base)` for bases 2 to 36 (`to_base(123, 8) == "173"`). A base
  outside 2..36 is `E-RT-ARG`; a digit outside the base is `E-RT-PARSE`. `pass/base_conversion.loc`,
  `fail/rt_base_digit.loc`, `fail/rt_base_range.loc`. `oct`, `bin`, `hex` and radix names hint at them.
- Text patterns: `match t  "[*" ++ n ++ "]" -> ...` and `let "x=" ++ x ++ ",y=" ++ y = t`. Text literals
  and names (or `_`) joined by `++`; a name ends at the first occurrence of the literal after it, and
  the last literal must end the text. A match with text patterns needs a final `_` arm. Two adjacent
  names are `E-PARSE-PATTERN`. `pass/text_patterns.loc`, `fail/text_pattern_adjacent_names.loc`,
  `fail/text_pattern_needs_wild.loc`, `fail/rt_text_let_pattern.loc`; `+` in a pattern gets a `++` fix
  (`fail/text_pattern_plus.loc`).
- `locus query callers|deps|dependents|effects-of <name>`, `locus view <name>` and
  `locus rename <old> <new> [--dry-run]` (spec/CLI.md). Answers come from the checker's resolved
  names, so a local, parameter or field that shares a def's name is not a reference; fields are named
  `Type.field`. Rename re-checks the program and refuses (writing nothing) when the new name collides,
  breaks the case rules, would be captured by a local, or the result does not compile; it reports
  mentions in comments and text without changing them. New codes `E-QUERY-UNKNOWN` and `E-RENAME-*`.
  New conformance kind `tests/conformance/tools/*.expect`: scripted CLI commands with expected JSON.
  A diagnostic without a position has no `span`.
- Fixes for other languages' habits. A diagnostic for a name, operator or block that another language
  would use now gives the Locus spelling as its `fix`: `len`/`size` (`length`), `append` (`push`),
  `sorted`, `null`/`nil`, `True`, `lambda`, `range(n)` (`0..n`), `&&`/`||`/`!` (`and`/`or`/`not`),
  `x => ...` (`fn(x) => ...`), `{` blocks, a bare `end`, and `xs.length` without a call. `f"..."` and
  other prefixed text literals are `E-LEX-TEXT-PREFIX`. A negative list index's `E-RT-INDEX` says that
  it does not count from the end. Conformance `fail/` files may require a fix with `// fix: text`
  lines; ten new `fail/hint_*.loc` cases and `fail/text_prefix.loc` use them.
- `LOCUS_LOG`: `run`, `test` and `check` append every diagnostic, failing test and runtime error, plus
  one line per command, to the named file (spec/CLI.md), so first-draft mistakes can be counted.
- Typed instructions for Float arithmetic and comparisons, Int comparisons used as values, Text
  `==`/`!=` and `++`, and indexing a List with an Int; record patterns and the last arm of an exhaustive
  `match` skip their tag test. Day 4 part 2: 34 ms to 28 ms; day 3 part 2: 94 ms to 84 ms. Behaviour is
  unchanged; `pass/typed_values.loc`, `fail/rt_typed_index.loc` and a `control_flow.loc` case pin it.
- Soundness of typed instructions: a generic def can no longer pass a type parameter to a builtin whose
  overloads differ by type (`repeat(x, n)` with `x: T` is `E-TYPE-OPERAND`; it was typed as a List but
  repeated text for a Text). A `-tags locusverify` Go build checks every typed instruction's operands at
  run time; `build.ps1` runs the tests that way too.
- Static type checking with inference. Every expression gets a type, generic element types included
  (`List[Pair[Int, Text]]`, Option, Result, records, unions, `Fn`), and a program whose types do not fit
  fails in `locus check` with a new code: `E-TYPE-MISMATCH` (`1 + 1.0`, a Float passed to an Int
  parameter, a var changing type, mixed list elements, `1 == 1.0`), `E-TYPE-OPERAND` (`"a" + "b"`,
  `length(3)`, arithmetic on a type parameter), `E-TYPE-FIELD` and `E-TYPE-ARGS`. `E-TYPE-UNKNOWN` now
  also covers type arguments, `let` annotations and record fields. Builtins have overloaded
  signatures. Typed instructions now apply to values read out of collections, records and lambdas:
  day 4's `i % period` is `MOD_LL`. Programs that compiled before and are well-typed are unchanged;
  every AoC solution is.
- `if` without `else` is Unit even when its branch runs (it used to be the branch's value).
- `sum` of an empty `List[Float]` is `0.0` (it was the Int `0`).
- Conformance: the five `fail/rt_*` cases that reached a runtime kind check (`rt_type`, `rt_option_type`,
  `rt_field_type`, `rt_release_param_type`, `rt_for_range_bounds`) now fail to compile and are
  `fail/type_*.loc`. Pass cases that mixed kinds in one list or var test each kind on its own, and the
  mixed forms are new `fail/type_*` cases. New `pass/static_types.loc`.
- Static types, first slice: the compiler proves where values are Ints (literals, operators, builtins
  such as `length`, `let`s, `var`s whose assignments agree, scalar-annotated parameters, results and
  fields, `for` counters) and emits typed instructions there, which skip kind checks and read locals and
  small literals directly. Field reads index through a table instead of comparing names. Day 3 part 2:
  116 ms to 91 ms. `pass/typed_ints.loc` pins the arithmetic and comparisons in every operand shape.
- Record and constructor fields declared `Int`, `Float`, `Bool` or `Text` are checked when a value is
  built or updated with `with` (`E-RT-TYPE`). `--release` still checks parameters, results and fields of
  those four types, because typed instructions rely on them. `for i in a..b` checks that the bounds are
  Ints, like any other range; `0..2.5` used to loop for about 2^62 steps.
- Conformance `fail/` files may have a `// flags: ...` second line.
- Go VM: `None` and `Some(x)` no longer allocate. `None` is one shared value, and `Some(x)` is packed into
  `x`'s own representation (day 4 part 2: 45 ms to 33 ms; day 2: 0.20 ms to 0.16 ms). Behaviour is
  unchanged; `pass/option_values.loc`, `fail/rt_unwrap_none.loc` and `fail/rt_option_type.loc` pin it down.
- Go VM: a value is 16 bytes instead of 32, a pointer and a payload word, with its kind in a header the
  pointer leads to (day 4 part 2: 50 ms to 45 ms; part 1: 8.0 ms to 6.5 ms). Behaviour is unchanged;
  `pass/value_kinds.loc` pins down every kind's display, equality, ordering and hashing.
- Go VM: one-character ASCII texts are shared values made once, so `chars`, `set_of(text)`, one-character
  slices and the like no longer allocate per character (day 3 part 1: 2.7 ms to 2.2 ms; day 4 part 2:
  52 ms to 50 ms). Behaviour is unchanged; `pass/single_char_text.loc` pins it down.
- A `-` that starts a line begins a new expression instead of subtracting from the line before, so
  negative literal patterns (`-1 -> ...`) work in any `match` arm. Before, `-1` was read as subtraction
  from the scrutinee or the previous arm's body. Write a binary `-` at the end of the line to continue.
- Go VM speed-ups from profiling AoC day 4 (part 2: 103 ms to 54 ms; day 3 part 2: 135 ms to 118 ms).
  Fused compare-and-branch conditions, statement-position control flow without unit values, one-step
  pattern tag tests and field binds, a `SET_INDEX` instruction, shared constructors without fields,
  inline fields for small constructors, jump threading, O(1) Text `length`, and a GC target of 200%
  unless `GOGC` is set. Behaviour is unchanged; `pass/control_flow.loc` and `fail/rt_let_pattern.loc`
  pin it down.
- `return x` leaves the innermost def or lambda early with `x`, from inside loops too. `ensures`
  clauses and the return-type check still apply. `return` is now a keyword.
- `--release` now skips contract clauses without evaluating them. Before, each clause still ran and
  only its result was ignored, so contracts cost the same time in release mode. Conformance `pass/`
  files may start with `// flags: --release`.
- Placeholder lambdas: a call argument containing `_` is `fn(x) => ...` with `x` for the `_`
  (`xs.map(_.first)`, `xs.filter(_ > 0)`, `xs.filter(seen.contains(_))`). New code `E-PARSE-PLACEHOLDER`.
  Reading a parameter named `_` (`fn(_, x) => _`) is no longer possible; `_` still ignores a parameter.
- `for` binds patterns like `let`: `for Pair(a, b) in ps`, `for i, Point(x, _) in pts`, `for _ in 0..n`.
  An element that does not match aborts with `E-RT-FOR-PATTERN`.
- `pairs(xs)`: every unordered pair `xs[i]`, `xs[j]` with `i < j`, in order. A `for` over
  `xs.pairs()` runs as nested index loops without building the list (day 3 part 2: 212 ms to 135 ms).
- `ms` timings in `run` and `test` output use a microsecond-resolution clock. On Windows, Go's clock
  only advanced in steps of about 0.5 ms.
- Compound assignment `+=`, `-=`, `*=`, `/=`, `%=`, `++=` on a var or an element of one
  (`counts[k] += 1`). Index expressions are evaluated once.
- `sort_desc(xs)` and `sort_by_desc(xs, key_fn)`: stable descending sorts, for any comparable key.

## 0.1.0 - 2026-12-06
- First version: Go compiler and VM, language reference, stdlib, conformance suite.
- Repository laid out for multiple implementations: `spec/`, `tests/conformance/`, `impl/go/`.
- `spec/CLI.md` command-line contract; `--json` for `test`, `run` and `check`; `locus version`.
- `scripts/conformance.ps1` runs the suite through any implementation's binary, with `-Extra` dirs.
- Flags are accepted anywhere after the command (`locus run f.loc --part 2`).
- `locus new` creates `dayNN/dayNN.loc`; `run` reads `dayNN_input.txt` beside the source.
- The lexer ignores a leading UTF-8 byte-order mark.
- Licensed under MIT.
