# Command-line contract

Every Locus implementation (`impl/<name>/`) builds a `locus` binary with this interface.
`scripts/conformance.ps1` checks an implementation only through it, so the suite in
`tests/conformance/` works for any of them.

## Commands

| Command | Behaviour |
| --- | --- |
| `locus run <file> [input]` | Runs `main()` if defined. Otherwise calls `part1(input)` and `part2(input)` (whichever exist) with the input file's text (each `\r\n` read as `\n`) and prints `part1: <answer>`. Input defaults to `<name>_input.txt` beside the source |
| `locus test <file>...` | Runs every `test` block |
| `locus check <file>...` | Compiles only |
| `locus query <kind> <name> <file>...` | `callers`, `deps`, `dependents` or `effects-of` of a name (below) |
| `locus view <name> <file>...` | A definition and the signatures of what it uses (below) |
| `locus rename <old> <new> <file>...` | Renames a definition and its references, if the result compiles (below) |
| `locus new <day> [dir]` | Creates `dir/dayNN/dayNN.loc` from a template |
| `locus version` | Prints `locus <semver> (<implementation>)` |
| `locus disasm`, `locus builtins` | Implementation-specific debugging aids (optional) |

Flags may appear anywhere after the command: `--json`, `--release` (skip contracts, `trace`, and the
runtime type checks other than those on `Int`, `Float`, `Bool` and `Text` parameters, results and
fields, which the compiler relies on), `--part N`, `--dry-run` (`rename` only). An implementation may
add profiling flags; the Go one has `--cpuprofile FILE` and `--memprofile FILE` (allocations, with
their totals on stderr) for `run` and `test`; both have `--repeat N`, which makes `run` call each part N
times and report the median time. Rust has no profiling flag: `scripts\profile.ps1 run <file> --release
--repeat N` samples `bin\rust\locus.exe` (Windows x64) and prints the share of time in each function, by
itself and with what it calls, and with `-Lines` in each source line (`-Top N`, `-Stacks K`, `-Folded
FILE` for a flame graph). It reads the line tables in `locus.pdb` beside the exe.

An implementation with a native tier (Rust) compiles hot functions to machine code in `run --release`
by default; `--no-native` keeps `run` in its bytecode VM. Results, output, error codes, messages and
stack traces are the same either way. Environment variables for testing it, which other
implementations ignore: `LOCUS_NATIVE=off` is `--no-native`; `LOCUS_NATIVE=all` compiles every
function at its first call (without `--release`, those that note where a `None` or `Err` came from stay
in the VM), in `run` and `test`, with or without `--release`, so the conformance suite
runs through the native tier; `LOCUS_NATIVE_STATS=1` prints to stderr which functions were compiled
and which instructions ran most often through the VM from native code; `LOCUS_NATIVE_BUDGET=n` sets
how much VM work a function does before it is compiled.

Such an implementation may save the machine code a run compiles and start the next run of the same
program with it. Rust does, in the user's cache directory (`%LOCALAPPDATA%\locus\cache`,
`$XDG_CACHE_HOME/locus` or `~/.cache/locus`, `~/Library/Caches/locus`), at most about 64 MB.
`LOCUS_CACHE=off` turns that off and `LOCUS_CACHE=<dir>` uses another directory. Output never depends
on it: a file from another program, binary or machine, or a damaged one, is ignored.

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

- `code` values come from `errors.md`. Conformance compares codes, and message text only where a `fail/`
  file asks for it with `// message: text` lines (some diagnostic's or runtime error's whole message).
- A `test` with status `error` carries the runtime error's `code`, `message` and `stack`, innermost
  first. `fail` means the test's value was `false`. When the test ended in `a == b`, `detail` shows
  both sides.
- `ms` is the wall-clock time of that part or test, with at least microsecond resolution.
- `diagnostic` spans are 1-based, and absent when a diagnostic has no position. `fix` is optional.
  When the code looks like another language's spelling (`len(xs)`, `&&`, `x => x`, `f"..."`,
  `xs.length` for a function), `fix` gives the Locus one; conformance `fail/` files can require a `fix`
  with `// fix: text` lines.

## Queries, view and rename

These commands read the checker's resolved names, never text, so a local variable, parameter, pattern
binding or record field that shares a definition's name is not a reference to it. Every file must
compile (otherwise the diagnostics are printed and the exit code is 1). Each file is its own program;
with several files, each answers on its own.

A `<name>` is a def, const, type, constructor, test, builtin function, or a field written `Type.field`
(a union's field covers every constructor that has it). A record's name is both its type and its
constructor. A name that no file declares is `E-QUERY-UNKNOWN`, with the nearest name as the `fix`.

| Kind | One object per | `kind`, then fields besides `file` |
| --- | --- | --- |
| `callers` | reference to `name` | `ref`: `name`, `target_kind`, `from`, `from_kind`, `use`, `span` |
| `deps` | thing `name` uses directly, by first use | `dep`: `name`, `from_kind`, `target`, `target_kind`, `uses`, `span` |
| `dependents` | definition that reaches `name`, nearest first | `dependent`: `name`, `from`, `from_kind`, `depth`, `span` |
| `effects-of` | effect a def declares or a builtin needs | `effect`: `name`, `from_kind`, `effect`, `via` |

Kinds (`target_kind`, `from_kind`) are `def`, `const`, `type`, `ctor`, `field`, `test` and `builtin`;
references come from defs, consts, types and tests. `use` is `call`, `value` (a def, constructor or
const used as a value), `type` (an annotation), `pattern`, `record` (`T { ... }`), `field` (`x.f`),
`field_init` (`T { f: ... }`, `with { f: ... }`) or `test_clause` (a def's `test` clause). For `deps`
and `dependents`, a constructor or field counts as its type. A `deps` span is the first use, a
`dependents` span the dependent's declaration, and `via` lists the direct callees that need the effect.
A pure definition prints no `effect`.

`locus view <name>` prints `{"kind":"view", "name", "def_kind", "span", "source", "used_by"}`: `source`
is the declaration's text with the `//` comment lines just above it, and `used_by` lists what references
it (`"def part1"`). Then one `{"kind":"context", "target", "target_kind", "source"}` per thing it uses,
in order of first use: a def's header (comment, signature, effects, contracts, `why`, tests), a type's
or test's whole declaration, a constant's declaration (`const name: Type = ...` past three lines), or a
builtin's signatures (plus `effect`).

`locus rename <old> <new>` rewrites every declaration site (the name and its `end` label) and every
resolved reference of `old`; for a field, `old` is `Type.field` and `new` the new field name. It writes
nothing unless the renamed program compiles and every reference resolves to the same definition as
before. It refuses a `new` that is not a name (`E-RENAME-NAME`), breaks the case rules
(`E-NAME-CASE`), is already declared or built in (`E-RENAME-COLLISION`), would be captured by a local
or capture one (`E-RENAME-SHADOW`), or does not compile (`E-RENAME-BROKEN`, then the diagnostics).
Builtins cannot be renamed (`E-RENAME-BUILTIN`). With `--json`, one object per edit, then mentions,
then a summary:

```
{"kind":"edit","file":"f.loc","span":{"line":11,"col":5},"old":"area","new":"surface","target_kind":"def",
 "use":"declaration"}
{"kind":"mention","file":"f.loc","span":{"line":10,"col":52},"in":"comment","text":"// Area of a shape ..."}
{"kind":"rename","old":"area","new":"surface","files":["f.loc"],"edits":5,"written":true}
```

A `mention` is the old name, as a whole word, in a comment or text literal (`why` included): rename
leaves those alone and reports them. `--dry-run` prints the same objects (JSON even without `--json`)
with `"written":false` and writes nothing. Without either flag, rename prints a summary line and the
mentions.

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
