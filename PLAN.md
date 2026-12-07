# Plan

## Done
- v0 (2026-12-06): lexer, parser, one-pass checker and bytecode compiler, stack VM, about 100 builtins.
  Value semantics with copy-on-write collections; `var`, `for`/`while`/`break`/`continue`. Contracts
  as runtime assertions, declared effects checked statically, runtime kind checks on calls.
- Repo split (2026-12-06): `spec/`, `tests/conformance/`, `impl/go/`. CLI contract (`spec/CLI.md`)
  with `--json` output for every command, and a conformance runner that drives any binary.
  Solutions moved to the `AoC2026` repo.
- Licensing (2026-12-06): toolchain AGPL-3.0-or-later with the Locus Program Exception, `spec/`
  CC BY 4.0, `tests/conformance/` MIT. Settles spec question Q4.
- Speed: a 30M-iteration loop plus 1M set and 1M map updates takes about 1.6 s.

## Next
- Solve AoC 2026 days 1-6 (already released) one at a time, extending Locus where it is awkward.
- Static type checker with inference (generic signatures are already written in the static form).
- Text interpolation, if puzzles make `++ str(x)` painful.
- Possible: a Rust implementation in `impl/rust/`, compared on the conformance suite.

## Friction log
(Add an entry whenever a puzzle exposes something awkward in the language.)

## Open questions
- Should integer overflow promote to big integers instead of failing? Not needed yet.
