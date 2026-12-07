# Locus

A small language for solving Advent of Code 2026, grown one puzzle at a time. This repo is the
language; solutions live in the sibling repo `..\AoC2026` (see its CLAUDE.md for the puzzle workflow).

The aim: LLMs iterate faster in Locus, and get faster release executables, than in any language they
use today. Weigh every change against both goals (`spec/DESIGN.md`, "Goal").

## Layout

- `spec/`: shared by every implementation. `REFERENCE.md` and `STDLIB.md` are the whole language
  (loaded as context when writing Locus); `errors.md` lists diagnostic codes; `CLI.md` is the
  command-line contract every implementation follows; `DESIGN.md` records architecture and decisions.
- `tests/conformance/`: implementation-neutral programs. `pass/*.loc` must pass `locus test`;
  `fail/*.loc` start with `// expect: E-CODE` and must produce that code. A `pass/` file may start
  with `// flags: --release` to run with those flags, and a `fail/` file may have that line second.
  A `fail/` file's `// fix: text` lines require a diagnostic whose `fix` contains that text.
  `tools/X.expect` scripts `locus` commands (query, view, rename, test) against a copy of `X.loc`.
- `impl/go/`: the Go implementation (Go 1.22, stdlib only). `impl/rust/` is reserved for a port.
- `scripts/build.ps1 [-Impl go|rust]` builds `bin/<impl>/locus.exe` and runs that implementation's
  own checks. `scripts/conformance.ps1 [-Locus <exe>] [-Extra ..\AoC2026\locus]` runs the suite
  through the binary.

## Build and test

```
.\scripts\build.ps1                                   # go build + vet + gofmt check + go test, also -tags locusverify
.\scripts\conformance.ps1 -Extra ..\AoC2026\locus     # suite + every solved day's example tests
```

Both must pass before a commit.

## Changing the language

- Every new feature or builtin gets a case in `tests/conformance/pass/`. Every new diagnostic code
  gets a `fail/` case. Test through behaviour visible from the CLI, never implementation internals.
- Update `spec/REFERENCE.md` / `spec/STDLIB.md` / `spec/errors.md` / `spec/CLI.md` in the same change.
  Keep REFERENCE.md under about 4,000 tokens and STDLIB.md under about 3,000.
- Record decisions that change syntax, semantics or the stdlib in `spec/DESIGN.md` with the reason.
  Add a CHANGELOG.md entry per change.
- Never weaken a conformance test to make it pass.
- Go pipeline (`impl/go/internal/lang/`): `lexer.go` → `parser.go` (AST in `ast.go`) → `compiler.go`
  (checks + codegen, opcodes in `bytecode.go`) → `vm.go` (+ `builtins.go`, values in `value.go`). New
  builtins register in `builtins.go`; mark `.mut()` if they mutate arg 0, `.borrow()` if they only
  read arg 0.
- Collections have value semantics via copy-on-write (`share` / `frozen`). Any builtin that copies an
  element out of a container must pass it through `share()`.

## Licensing

The whole repo is MIT. Do not copy code from projects with incompatible licenses.

## Conventions

- Keep source lines at or under 120 columns. Commit at each passing checkpoint.
- When a language change comes from a puzzle, commit it here first, then commit the solution in
  AoC2026.
