# Changelog

## Unreleased
- `for` binds patterns like `let`: `for Pair(a, b) in ps`, `for i, Point(x, _) in pts`, `for _ in 0..n`.
  An element that does not match aborts with `E-RT-FOR-PATTERN`.
- `pairs(xs)`: every unordered pair `xs[i]`, `xs[j]` with `i < j`, in order.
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
