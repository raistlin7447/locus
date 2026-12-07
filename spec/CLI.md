# Command-line contract

Every Locus implementation (`impl/<name>/`) builds a `locus` binary with this interface.
`scripts/conformance.ps1` checks an implementation only through it, so the suite in
`tests/conformance/` works for any of them.

## Commands

| Command | Behaviour |
| --- | --- |
| `locus run <file> [input]` | Runs `main()` if defined. Otherwise calls `part1(input)` and `part2(input)` (whichever exist) with the input file's text and prints `part1: <answer>`. Input defaults to `<name>_input.txt` beside the source |
| `locus test <file>...` | Runs every `test` block |
| `locus check <file>...` | Compiles only |
| `locus new <day> [dir]` | Creates `dir/dayNN/dayNN.loc` from a template |
| `locus version` | Prints `locus <semver> (<implementation>)` |
| `locus disasm`, `locus builtins` | Implementation-specific debugging aids (optional) |

Flags may appear anywhere after the command: `--json`, `--release` (skip contracts, `trace`, and the
runtime type checks other than those on `Int`, `Float`, `Bool` and `Text` parameters, results and
fields, which the compiler relies on), `--part N`.

## Exit codes

`0` success; `1` a compile error, runtime error, or failing test; `2` bad usage.

## JSON output (`--json`)

One JSON object per line on stdout. Every object has a `kind`.

```
{"kind":"diagnostic","code":"E-NAME-UNDEFINED","file":"f.loc","span":{"line":4,"col":7},
 "def":"f","message":"`lenght` is not defined","fix":"did you mean `length`?"}
{"kind":"test","file":"f.loc","test":"odd","status":"pass|fail|error","ms":0.1,
 "code":"E-RT-REQUIRES","message":"...","stack":["half (f.loc:3)","test odd (f.loc:9)"],
 "detail":"arguments: x = 3"}
{"kind":"summary","file":"f.loc","passed":3,"failed":1}
{"kind":"answer","part":1,"value":"142","ms":3.2}
{"kind":"error","file":"f.loc","def":"part1","code":"E-RT-INDEX","message":"...","stack":[...]}
```

- `code` values come from `errors.md`. Conformance compares codes, never message text.
- A `test` with status `error` carries the runtime error's `code`, `message` and `stack`, innermost
  first. `fail` means the test's value was `false`. When the test ended in `a == b`, `detail` shows
  both sides.
- `ms` is the wall-clock time of that part or test, with at least microsecond resolution.
- `diagnostic` spans are 1-based. `fix` is optional. When the code looks like another language's
  spelling (`len(xs)`, `&&`, `x => x`, `f"..."`, `xs.length` for a function), `fix` gives the Locus one;
  conformance `fail/` files can require a `fix` with `// fix: text` lines.

## Event log (`LOCUS_LOG`)

When the environment variable `LOCUS_LOG` names a file, `run`, `test` and `check` append to it, one
JSON object per line: every `diagnostic`, every `test` whose status is not `pass`, every `error`, each
file's `summary`, and last an `invocation` object with the command's `files`, `release` and `exit`
code. Each object is the one `--json` prints (whether or not `--json` was given) plus `ts` (UTC,
RFC 3339) and `cmd`. Answers are not logged. The log is for counting the mistakes made while a program
is written; the AoC repo's `scripts\drafts.ps1` summarizes it.

```
{"cmd":"check","code":"E-LEX-CHAR","file":"day05.loc","fix":"write `and`","kind":"diagnostic",...,"ts":"..."}
{"cmd":"check","exit":1,"files":["day05.loc"],"kind":"invocation","release":false,"ts":"..."}
```
