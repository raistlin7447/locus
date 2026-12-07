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

## Next
- Solve AoC 2026 days 1-6 (already released) one at a time, extending Locus where it is awkward.
- Typing, possible later steps (none is needed by a puzzle yet):
  - Constraints on type parameters (`T: Num`), so a generic def can do arithmetic. Today it is an error.
  - Let-polymorphism for lambdas bound with `let` (each lambda has one type now).
  - Refinement types (LANG-11), e.g. `Int where >= 0`, checked statically where possible.
  - Dropping the runtime parameter and field kind checks in `--release`: the checker proves them, but
    they cost one pointer comparison and still guard `locus run` and checker bugs.
- Text interpolation, if puzzles make `++ str(x)` painful.
- Review `DRAFTS.md` after each day: a code that recurs means a missing hint or a language trap.
- Structural queries and edits, later steps: more checked edits (`replace_def`, moving a def,
  changing a signature with its callers), the persistent store (STORE) once programs span files or
  re-checking gets slow, and queries across files once `use` exists.
- Possible: a Rust implementation in `impl/rust/`, compared on the conformance suite.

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

## Open questions
- Should integer overflow promote to big integers instead of failing? Not needed yet.
