# Changelog

## 0.1.0 - 2026-12-06
- First version: Go compiler and VM, language reference, stdlib, conformance suite.
- Repository laid out for multiple implementations: `spec/`, `tests/conformance/`, `impl/go/`.
- `spec/CLI.md` command-line contract; `--json` for `test`, `run` and `check`; `locus version`.
- `scripts/conformance.ps1` runs the suite through any implementation's binary, with `-Extra` dirs.
- Flags are accepted anywhere after the command (`locus run f.loc --part 2`).
- `locus new` creates `dayNN/dayNN.loc`; `run` reads `dayNN_input.txt` beside the source.
- The lexer ignores a leading UTF-8 byte-order mark.
- Licensed: toolchain AGPL-3.0-or-later with the Locus Program Exception (programs written in Locus and
  compiler output are not covered); `spec/` CC BY 4.0; `tests/conformance/` MIT.
