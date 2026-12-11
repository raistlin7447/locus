# Locus

A small language for solving Advent of Code 2026, grown one puzzle at a time. This repo is the
language; solutions live in the sibling repo `..\AoC2026` (see its CLAUDE.md for the puzzle workflow).

The mission: an LLM-first language. LLMs iterate faster in Locus, and get faster release executables,
than in any language they use today. Weigh every change against both goals (`spec/DESIGN.md`, "Goal"),
and when they pull apart, ask first what an LLM writing Locus would expect and get right on the first try.

## Layout

- `spec/`: shared by every implementation. `REFERENCE.md` and `STDLIB.md` are the whole language
  (loaded as context when writing Locus); `errors.md` lists diagnostic codes; `CLI.md` is the
  command-line contract every implementation follows; `DESIGN.md` records architecture and decisions.
- `tests/conformance/`: implementation-neutral programs. `pass/*.loc` must pass `locus test`;
  `fail/*.loc` start with `// expect: E-CODE` and must produce that code. A `pass/` file may start
  with `// flags: --release` to run with those flags, and a `fail/` file may have that line second.
  A `fail/` file's `// fix: text` lines require a diagnostic whose `fix` contains that text, and its
  `// message: text` lines a diagnostic or runtime error whose whole message is that text.
  `tools/X.expect` scripts `locus` commands (query, view, rename, test) against a copy of `X.loc`.
- `impl/go/`: the Go implementation (Go 1.25, stdlib only).
- `impl/rust/`: the Rust implementation of the same language (front end, checker, VM, stdlib, query
  tools), plus a Cranelift native tier for `run --release`; its only dependencies are the Cranelift
  crates. `spec/DESIGN.md` "Rust implementation" maps each Go file to its Rust counterpart.
- `scripts/build.ps1 [-Impl go|rust]` builds `bin/<impl>/locus.exe` and runs that implementation's
  own checks. `scripts/conformance.ps1 [-Locus <exe>] [-Extra ..\AoC2026\locus, ..\AoC2025\locus]` runs the suite
  through the binary.

## Build and test

```
.\scripts\build.ps1                                   # go build + vet + gofmt check + go test, also -tags locusverify
.\scripts\build.ps1 -Impl rust                        # cargo build --release + the crate's tests
.\scripts\conformance.ps1 -Extra ..\AoC2026\locus, ..\AoC2025\locus   # suite + every solved day's tests, Go
.\scripts\conformance.ps1 -Locus bin\rust\locus.exe -Extra ..\AoC2026\locus, ..\AoC2025\locus   # Rust
```

All four must pass before a commit. In the PowerShell tool, put cargo on PATH first
(`$env:Path = "$env:USERPROFILE\.cargo\bin;$env:Path"`), and don't redirect `build.ps1` with `*>`: cargo
writes progress to stderr, which then reads as a failure.

## Changing the language

- Every change lands in both implementations, Go and Rust, in the same commit, and both pass the
  suite. The spec is the reference, not either implementation. When porting a change forces a choice
  the spec leaves open, or the two disagree, decide it in the spec (reason from what an LLM writing
  Locus would expect), pin it with a conformance case, then make both match. Treat that as the point
  of having two: each port is a second reading of the spec. Only the Rust native tier may lag: an
  instruction without a lowering falls back to the VM, which must be complete.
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
- Rust pipeline (`impl/rust/src/`): `lexer.rs` → `parser.rs` (`ast.rs`) → `check.rs` (`types.rs`,
  `sigs.rs`) → `compiler.rs` / `codegen.rs` (`bytecode.rs`) → `vm.rs` (+ `builtins.rs`, values in
  `value.rs`; native tier in `native.rs`). New builtins go in `BUILTINS` in `builtins.rs` (`m(...)` if
  they mutate arg 0). Diagnostics, `fix` texts, runtime errors and stack traces must match Go's exactly.
- Collections have value semantics via copy-on-write (Go: `share` / `frozen`; Rust: `Rc`). Any builtin
  that copies an element out of a container must share it (Go: pass it through `share()`).
- Speed work is measured in both: `..\AoC2026\scripts\timings.ps1` once with Go's binary and once with
  `$env:LOCUS` set to `bin\rust\locus.exe`, and neither may regress a day. Profile Go with
  `locus run <file> --release --repeat N --cpuprofile FILE` and Rust with
  `.\scripts\profile.ps1 [-Lines] run <file> --release --repeat N` (a sampler; `spec/CLI.md`).

## Licensing

The whole repo is MIT. Do not copy code from projects with incompatible licenses.

## Conventions

- Keep source lines at or under 120 columns. Commit at each passing checkpoint.
- When a language change comes from a puzzle, commit it here first, then commit the solution in
  AoC2026.
