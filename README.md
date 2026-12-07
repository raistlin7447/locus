# Locus

A small language and bytecode compiler for solving Advent of Code 2026. It is based on the
"Locus: A Language Built for LLM Authors" draft spec: keyword blocks with labeled terminators,
records and tagged unions, exhaustive matching, contracts, declared effects, and structured
diagnostics with fixes.

```
def part1(input: Text) -> Int
  why "Sum of first and last digit on each line."
  test part1_example
body
  lines(input)
    .map(fn(line) => chars(line).filter(is_digit))
    .map(fn(ds) => to_int(first(ds) ++ last(ds)))
    .sum()
end part1
```

## Layout

| Path | Contents |
| --- | --- |
| `spec/` | Language reference, standard library, error codes, CLI contract, design notes |
| `tests/conformance/` | Programs every implementation must pass |
| `impl/go/` | Go implementation (compiler to bytecode + stack VM) |
| `impl/rust/` | Reserved for a Rust implementation |
| `scripts/` | `build.ps1`, `conformance.ps1` |

Solutions are in the companion repo `AoC2026`.

## Build

```powershell
.\scripts\build.ps1                 # builds bin\go\locus.exe and runs the Go tests
.\scripts\conformance.ps1           # runs the conformance suite against that binary
.\bin\go\locus.exe help
```

## License

Copyright 2026 raistlin7447.

| Part | License |
| --- | --- |
| Toolchain (`impl/`, `scripts/`) | [GNU AGPL v3.0 or later](LICENSE), with the [Locus Program Exception](LICENSE-EXCEPTION) |
| Specification and docs (`spec/`) | [CC BY 4.0](spec/LICENSE) |
| Conformance programs (`tests/conformance/`) | [MIT](tests/conformance/LICENSE) |

The toolchain is copyleft: if you distribute a modified Locus compiler or runtime, or run one as a
network service, you must publish its source under the same license. Programs you write in Locus,
and the output of the compiler, are yours to license however you like; the exception says so
explicitly. The specification and docs may be reused, quoted, put in prompts or training sets, and
adapted by anyone, with attribution. The conformance programs are MIT so any implementation of
Locus can adopt them.

## Running scripts

If PowerShell says running scripts is disabled, allow local scripts for your account once with
`Set-ExecutionPolicy -Scope CurrentUser RemoteSigned`, or run a script with
`powershell -ExecutionPolicy Bypass -File .\scripts\build.ps1`.
