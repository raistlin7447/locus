# Design

Locus starts from the draft spec "Locus: A Language Built for LLM Authors"
(https://claude.ai/artifact/FGC6FpYD3W6PDBVUNCzyuz). That spec is a starting point, not a requirement
list. This file records what v0 takes from it, what it changes for Advent of Code, and why.

## Goal

A rudimentary compiler and language in which Claude writes each Advent of Code 2026 solution, with
the toolchain catching mistakes before they become wrong answers. We extend the language and its
standard library as each puzzle demands.

## Architecture

```
source .loc ──▶ lexer ──▶ parser ──▶ AST ──▶ compiler/checker ──▶ bytecode ──▶ stack VM
                (lexer.go) (parser.go) (ast.go) (compiler.go)    (bytecode.go)  (vm.go, builtins.go)
```

File names are from the Go implementation in `impl/go/internal/lang/`.

## Repositories and implementations

- This repo holds the language: `spec/` (shared by every implementation), `tests/conformance/`, and one
  directory per implementation under `impl/`. Implementations are interchangeable behind the
  command-line contract in `spec/CLI.md`. `scripts/conformance.ps1` tests a binary only through that
  contract, so the same suite judges Go, Rust, or anything else.
- Solutions live in a separate repo (`AoC2026`, `locus/dayNN/dayNN.loc`) that uses whichever binary
  `$env:LOCUS` names. Every solution carries the puzzle's example as `test` blocks, so
  `conformance.ps1 -Extra ..\AoC2026\locus` turns all solved days into regression tests without
  publishing anyone's puzzle input.

- Implementation language: Go 1.22, standard library only. It was already installed; Rust was not.
  The spec defaulted to Rust; a Rust port can live in `impl/rust/` and be compared on the same suite.
- One pass over the AST resolves names, checks arity, effects, naming, exhaustiveness and mutation
  rules, and emits bytecode. Diagnostics are collected rather than stopping at the first.
- The VM is a stack machine with per-call frames (`vm.go`). Recursion does not use the Go stack, so deep
  recursion is limited only by `MaxDepth`.
- Values are 16 bytes (`value.go`): a pointer that says what the value is, and a payload word. Ints,
  floats and bools do not allocate. See "Go VM performance notes".

## Kept from the spec

| Spec | v0 |
| --- | --- |
| LANG-1 keyword blocks with labeled terminators | Yes; mismatches name the open block (E-PARSE-TERMINATOR) |
| LANG-2 header order | Yes, enforced (E-PARSE-CLAUSE-ORDER) |
| LANG-3 everything is an expression, `?` early exit | Yes. `break`/`continue` added (see below) |
| LANG-6 naming enforced | Yes (E-NAME-CASE) |
| LANG-7 overflow is a failure, never a wrap | Yes |
| LANG-9 records, unions, Option, Result, Pair, no null or tuples | Yes |
| LANG-12 exhaustive matching | Yes, top-level constructors and Bool |
| LANG-13 immutable records with `with` | Yes |
| LANG-14/15 declared effects, exact call reported | Yes, statically |
| LANG-19 tests, test clause must name a real test | Yes (example tests; no properties yet) |
| LANG-22 no exceptions, implicit conversions, default args, globals | Yes |
| VER-7 contracts as runtime assertions | Yes; `--release` turns them off |
| RT-1 structured runtime failures with call chain | Yes (code, args, stack) |
| RT-3 `trace` in pure code | Yes |
| TOOL-1 JSON diagnostics | `--json` flag; human text is the default for AoC work |

## Changed for v0 (decisions)

- **Q5 local mutation: yes.** `var` locals with in-place updates. AoC is full of grids, BFS queues and
  visited sets; pure recursion would make solutions longer and slower. Mutation stays local, because
  collections have value semantics: a var's collection is copied on write once it has been shared.
  No caller or callee can see another's changes.
- **Q6 loops: yes.** `for ... in`, `while`, `break`, `continue`.
- **Types are checked at runtime in v0.** Signatures are required and their outer kind is verified on
  every call and return. Static inference (LANG-10 generics, LANG-11 refinements) is the next big
  milestone. Annotations are already written in the static form, so code will not need rewriting.
  A first slice of it exists for speed (see "Static types for typed instructions"): it proves some
  values are Ints and never rejects a program.
- **Scalar annotations are checked in every mode, record fields included.** Typed instructions trust
  that a parameter, result or field annotated `Int`, `Float`, `Bool` or `Text` holds that kind, so
  `--release` keeps those checks (a pointer comparison each) and drops only the rest. Fields were not
  checked at all before; now `Point(1.5, 2)` aborts when built instead of whenever `.x` is used. `for`
  over `a..b` checks its bounds like any other range: `for i in 0..2.5` used to run for 2^62 steps.
- **`Int`/`Float` instead of `Int64`/`Float64`.** Shorter, and they are the only numeric types.
- **Method syntax.** `a.f(b)` is sugar for `f(a, b)`, so chains read left to right.
- **Descending sorts are builtins** (`sort_desc`, `sort_by_desc`), not a flag or a negated key. Negating
  only works for numbers, and `reverse(sort(xs))` reverses the order of ties. AoC day 1 ranked by count
  both ways.
- **Compound assignment** (`+= -= *= /= %= ++=`) is a statement on a var or an element of one, like
  `=`. AoC day 2 kept writing `total = total + d` and `left[c] = left[c] - 1`. Index expressions are
  evaluated once, so `m[f()] += 1` calls `f` once and the container is not copied. No `++`/`--`.
- **`for` binds patterns, and `pairs(xs)` lists unordered pairs.** AoC day 3 compared every pair of trees
  in a row, which took a nested loop over `xs.drop(i + 1)`. `for Pair(a, b) in xs.pairs()` says it
  directly. `for` takes the same patterns as `let`, so records destructure too; an element that does not
  match aborts (`E-RT-FOR-PATTERN`) rather than being skipped, so a typo cannot hide data.
  `for` over a direct `pairs(xs)` call compiles to two index loops, the way `for x in a..b` needs no
  Range object: day 3's 850k pairs of trees spent a third of their time building the list.
  `for Pair(a, b) in xs.pairs()` then binds the elements without making a Pair at all. The list
  form stays for everything else (`map`, `filter`, `let ps = xs.pairs()`), with the same result.
- **Placeholder lambdas: `_` in a call argument.** AoC day 1 wrote `fn(e) => e.first` and
  `fn(e) => e.second` around every sort and map; Lean's `(· == id)` in a friend's solution did the same
  job in one token. The scope is Scala's: the innermost call argument that is more than a bare `_`.
  So `_.first` and `_ > 0` close at their own argument, while `seen.contains(_)` closes one level out,
  where it is useful. Unlike Scala, an argument may use `_` once: `_ + _` would mean two parameters to
  some readers and one to others, so it is refused (`E-PARSE-PLACEHOLDER`). `_` never crosses an
  explicit `fn`, and a stray `_` is an error rather than an undefined name. A field-only shorthand
  (`.first`) was rejected: it would not cover `_ > 0` or `seen.contains(_)`.
- **`return x` for early exit.** AoC day 4 asked "does this period fit?" by scanning a 20,000-color
  barcode, stopping at the first clash. Without `return` that took a `var ok` flag, a `break` and
  `ok` again at the end; the `all(...)` alternative built every class in full, about 20x the work.
  `return` is an expression, like `break`, so it fits in `if ... then return false end if`. It always
  takes a value, leaves the innermost def or lambda the way a failing `?` does, and passes through the
  same exit, so `ensures` and the return-type check cannot be skipped.
- **A line-leading `-` starts a new expression.** Whitespace is not significant, so a `match` arm
  `-1 -> ...` was read as subtraction from the previous arm's body (or the scrutinee). This extends the
  rule that a call's `(` or index's `[` must be on the same line as what precedes it: a binary `-` must
  be on its left operand's line. Only `-` needs it, as it is the only operator that is also a prefix.
  The alternative, the arm parser looking ahead for `-<Int> ->`, fixes only arms: a block whose last
  line is `-1` (or `-x`) after another statement had the same problem, and `-1 if` cannot be told
  from a statement followed by an `if` without more lookahead. Nothing in the suite or the AoC
  solutions continued a line with a leading `-`.
- **Floored `/` and `%`** (Python semantics). They suit modular arithmetic in AoC.
- **Capabilities (LANG-16) deferred.** Effects are checked statically, but no capability values are
  passed. AoC entry points `part1(input: Text)` and `part2(input: Text)` are pure; the runner reads
  the input.
- **Single-file programs.** `namespace` is parsed; `use`, the content-addressed store, Git drivers, SMT
  and property testing (STORE, VC, VER-2..6) are out of scope until the language needs them.

## Value semantics implementation

Collections carry a `frozen` flag. An unfrozen collection has exactly one owner (a var slot or an
unfrozen parent), so it is mutated in place. Any read that lets a value escape (load into another
binding, pass as an argument, read an element out) calls `share`, which sets the flag. A mutation
through a var first clones a frozen collection shallowly, which marks the children shared. The
compiler uses non-sharing loads (`LOAD_B`) only for builtins that read without retaining (`length`,
`contains`, `get`, indexing...). That keeps `seen.contains(p)` followed by `seen.add(p)` O(1).
A function's final expression is returned without sharing because its frame is dead.

## Go VM performance notes

Profiling AoC day 4 (a 541k-step scan loop) showed the Go VM about 4x slower than CPython on the same
loop, so the compiler now emits fewer, larger instructions where the shape is common:

- Constructors without fields (`None`, `Stop`) are one shared constant, and `x == None` is a tag test.
  Constructors with up to two fields keep them inline, so `Some(x)` or a `Point` is one allocation.
- Conditions in `if`, `while` and guards compile to branches: comparisons fuse with their jump
  (`JMP_F_LT`), and `and`/`or`/`not` become jumps rather than Bool values.
- `if`, `match`, loops and `do` in statement position push no unit value to pop again.
- Patterns test a tag in one instruction (`JMP_NOT_TAG`), and copy fields straight into slots
  (`FIELD_STORE`). In `let` and `for`, a failed tag aborts in place (`CHECK_TAG`), with no jump around
  the failure on the hot path.
- `xs[i] = v` is one instruction (`SET_INDEX`); other mutations no longer allocate an argument slice.
  Jumps that land on a `JMP` go straight to its target.
- Text values carry their code-point count, so `length` is O(1) and ASCII text slices by byte.
- The 128 one-character ASCII texts are built once and shared. `chars` on a grid row used to box a new
  Go string per cell; every one-character ASCII result (`chars`, `slice`, `from_char_code`...) now
  comes from that table, through the `Text` constructor, so no producer can miss it.
- The CLI sets Go's GC target to 200% unless `GOGC` is set: AoC runs are short and allocation-heavy.

Day 4 part 2 went from 103 ms to 54 ms, day 3 part 2 from 135 ms to 118 ms. What remains is mostly
dispatch and GC scanning.

**16-byte values.** A `Value` was `{K Kind, N int64, O any}`: 32 bytes, three of its four words for
the kind and an interface. It is now `{p unsafe.Pointer, N int64}`. Every object a value points at
starts with a small header (`hdr`) holding its kind, the copy-on-write `frozen` flag and whether a
function is a builtin, so the old `any` type switches became one byte load. Bool, Int and Float point
at one shared header each and keep their bits in `N`, so `v.IsInt()` is a pointer comparison with no
load at all. Unit is the zero value (`p == nil`), so fresh slots and `Value{}` are Unit. Text keeps its
code-point count in `N` and its string in a small object (boxing a string in an `any` allocated the
same amount). Considered and rejected:
- Kind bits in the pointer's low bits or in `N`: Ints use all 64 bits of `N`, and tagged pointers need
  arithmetic the Go GC and `unsafe` rules only tolerate inside one allocation.
- A 24-byte `{p, N, K}`: no header load, but half again the memory traffic and GC scanning.
The `unsafe` use is limited to converting `p` to the object type its header names (`unsafe.Pointer`
rule 1); no pointer arithmetic, so the GC sees every reference. Code outside `value.go` reads data
values only through `tag()`, `field(i)`, `nfields()` and `ctor()`, which leaves room to store some of
them without an object (see Option below).

**Option without objects.** Day 4 stored `Some(color)` in a slot per residue class, one allocation
each, and builtins such as `get` and `find` returned a fresh `Some` or `None` object per call. Like
Rust's niche-packed `Option<char>`, an Option now borrows spare room in the value it holds:
- `None` is one shared object.
- `Some(x)` for a Unit, Bool, Int or Float points at a shared "Some of that kind" header and keeps
  `x`'s bits in `N`.
- `Some(x)` for any `x` that points at an object keeps that pointer and adds `1 << 56` to `N`. Objects
  use `N` only for Text's code-point count, so the top byte counts the `Some`s around the object, and
  `Some(Some(xs))` is free too.
- Only a `Some` around a `Some` of a scalar (or 255 deep) is an ordinary object.
`K()`, `tag()`, `field(i)`, `nfields()` and `ctor()` decode these, so pattern matching, `==`, hashing,
ordering, `show`, `?`, `unwrap` and the runtime type checks see one `Some` constructor as before. The
order (scalar sentinels, then packing) was chosen after the 16-byte layout because that layout's spare
`N` word on objects is what makes the packing possible. A tagged-pointer or extra-word design was not
needed. `share` may freeze a collection inside a packed `Some`; that only costs a copy if it is later
mutated through a var, which it cannot be without first being read out (and shared) anyway.

**Static types for typed instructions.** `types.go` works out, during codegen, which expressions are
certainly Int (or Float, Bool, Text): literals; operators (`x + 1` is an Int or an abort, since mixed
kinds abort); builtins with one result kind (`length`, `count`...); `let`s; parameters, results and
fields annotated with a scalar type (checked in every mode, see above); `for` counters over checked
ranges; and fields by name, when every constructor with a field of that name declares the same scalar
type (`a.r` for a `Point`). A `var` takes its initializer's type; when an assignment gives it another,
the definition is compiled again with that var unknown, until nothing changes. Typed instructions use
these facts. `ADD_I` and friends skip the kind checks; `ADD_LL a b`, `ADD_LK a 1`, `ADD_SL a` and
`ADD_SK 1` also read locals and small literals directly instead of pushing them; compare-and-branch
has the same shapes (`JMP_F_GT_LK dc 0`). `x += 1` is `ADD_LK x 1; STORE x`. Anything not known keeps
the generic, checked instruction. Field reads use a per-program table (field name, constructor) to
index instead of comparing names. Day 3 part 2 went from 117 ms to 91 ms. Day 4 does not change: its
hot `i % period` reads `i` out of a `Pair` from a `List[Pair[Int, Text]]`, and element types of
generics are not tracked yet (see PLAN.md).
