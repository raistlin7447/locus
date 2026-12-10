# Diagnostic codes

Compile-time diagnostics stop the program from running. `locus check --json` prints one JSON object
per line: `code`, `file`, `span`, `def`, `message`, and `fix` when one exists. Runtime errors abort with
a code, a message, argument values where relevant, and the call stack.
Codes marked † have a case in `tests/conformance/fail/`.

## Lexing and parsing
| Code | Meaning |
| --- | --- |
| E-LEX-CHAR | A character that is not part of the language |
| E-LEX-BAD-ESCAPE | Unknown `\` escape in a text literal |
| E-LEX-UNTERMINATED-TEXT | Text literal not closed (`"` on one line, `"""` across lines) |
| E-LEX-INT-RANGE | Integer literal does not fit in 64 bits |
| E-LEX-TEXT-PREFIX † | A prefixed text literal such as `f"..."` or `r"..."`; there is no interpolation |
| E-PARSE-TERMINATOR † | Missing or wrong `end <label>`; names the block and where it opened |
| E-PARSE-EXPECTED, E-PARSE-EXPR, E-PARSE-PATTERN, E-PARSE-TOPLEVEL | Unexpected token |
| E-PARSE-RETURN-TYPE † | `def` without `-> Type` |
| E-PARSE-PARAM-TYPE | `def` parameter without a type |
| E-PARSE-CLAUSE-ORDER † | Clauses must go effects, requires, ensures, why, test |
| E-PARSE-CHAINED-COMPARISON | `a < b < c`; write `a < b and b < c` |
| E-PARSE-VAR-PATTERN | `var` with a destructuring pattern |
| E-PARSE-FOR-VARS | `for` binds one or two patterns |
| E-PARSE-ARM-BODY † | A match arm holding a `let`, or a second statement on the lines after it; the fix wraps them in `do ... end do` |
| E-PARSE-PLACEHOLDER † | `_` used twice in one call argument, outside any call argument, or for an explicit `fn`'s parameter |

## Checking
| Code | Meaning |
| --- | --- |
| E-NAME-UNDEFINED † | Unknown name; the fix suggests the closest known name |
| E-NAME-DUPLICATE † | A def, type, constructor, const or test is defined twice, or a type named like a built-in one (`Pos`, `Frac`) |
| E-NAME-CASE † | Values must be snake_case; types and constructors PascalCase |
| E-TYPE-UNKNOWN † | Unknown type name, or a type parameter that was not declared |
| E-TYPE-ARGS † | A type annotation with the wrong number of type arguments (`List` instead of `List[Int]`) |
| E-TYPE-MISMATCH † | A value's type is not the one its place needs (argument, operand, element, result...) |
| E-TYPE-OPERAND † | An operator or builtin does not take this type (`"a" + "b"`, `length(3)`, `p * q` on two Pos, `T % T` without `T: Num`: the fix adds it) |
| E-TYPE-CONSTRAINT † | A constraint other than `Num` (`T: Ord`; the fix says what to write), or a call whose type argument for a `T: Num` parameter is not Int, Float or Frac |
| E-TYPE-FIELD † | A field that the value's type does not have |
| E-ARITY † | Wrong number of arguments to a def, constructor or builtin |
| E-EFFECT-UNDECLARED † | A call needs an effect the caller does not declare |
| E-EFFECT-UNKNOWN | An `effects` list names an unknown effect |
| E-TEST-UNDEFINED † | A `test` clause names a test that does not exist |
| E-MATCH-NONEXHAUSTIVE † | A match misses constructors, or a literal match lacks `_` |
| E-MUT-NOT-VAR † | Assigning to, or mutating, something that is not a `var` |
| E-MUT-CAPTURED † | A lambda tries to assign to a captured variable |
| E-MUT-FIELD | Assigning a record field; use `with` |
| E-MUT-VALUE | A mutating builtin used as a function value |
| E-CTOR-VALUE | A constructor with fields used as a value; wrap it in `fn` |
| E-RECORD-FIELD | Unknown, missing or repeated field in a record literal |
| E-RECORD-SYNTAX | Braces used with a union constructor |
| E-LOOP-OUTSIDE | `break` or `continue` outside a loop |

## Tools (`query`, `view`, `rename`)
Every code here except E-RENAME-INTERNAL has a case in `tests/conformance/tools/`.

| Code | Meaning |
| --- | --- |
| E-QUERY-UNKNOWN | No file declares the name (a field is written `Type.field`); the fix names the nearest one |
| E-RENAME-NAME | The new name is not an identifier, is a keyword, or equals the old one |
| E-RENAME-COLLISION | The new name is already declared (or is a field of the type), or is a builtin it would hide |
| E-RENAME-SHADOW | After renaming, a name would resolve differently: a local captures it, or it captures a local |
| E-RENAME-BROKEN | The renamed program does not compile; its diagnostics follow |
| E-RENAME-BUILTIN | Builtins cannot be renamed |
| E-RENAME-INTERNAL | The index disagrees with the source; a toolchain bug |

## Runtime
| Code | Meaning |
| --- | --- |
| E-RT-OVERFLOW † | Int overflow in arithmetic (`<<` included), `abs`, `pow`, conversions; a Frac whose reduced parts do not fit in Int, a `solve` equation that passes Int |
| E-RT-DIV-ZERO † | Division or modulo by zero, `frac(n, 0)` |
| E-RT-SHIFT † | `x << n` or `x >> n` with a negative n |
| E-RT-INDEX † | List index out of range, or `g[p]` outside a Grid |
| E-RT-KEY † | Map key missing for `m[k]` |
| E-RT-TYPE | Wrong kind at run time; only reachable past the checker (`part1` taking an Int) |
| E-RT-REQUIRES †, E-RT-ENSURES † | A contract clause was false; argument values and result shown |
| E-RT-DEPTH † | Recursion deeper than the limit (1,000,000 frames) |
| E-RT-MATCH, E-RT-LET-PATTERN, E-RT-FOR-PATTERN | No arm matched / a `let` or `for` pattern failed |
| E-RT-UNWRAP | `unwrap` of `None` or `Err` |
| E-RT-EMPTY | `first`, `last`, `min`, `max`, `pop` on an empty collection |
| E-RT-PARSE | `to_int` / `to_float` / `from_base` on malformed text |
| E-RT-ARG †, E-RT-ARITY, E-RT-FIELD, E-RT-RANGE | Bad builtin argument (`grid` or `solve` rows of different lengths, `to_int` of a Frac that is not whole), call arity, field, or huge range |
| E-RT-ASSERT, E-RT-FAIL | `assert` failed / `fail(msg)` called |
| E-RT-CONST-CYCLE | A constant depends on itself |

Without `--release`, a failure on a `None` or `Err` that a call returned says where it was made: the def
and line that returned it, and the defs that passed it up through `?`, `return` or the call their body
ends in, as in `unwrap called on None (returned by propagate at line 158, then by search)`. This
covers `unwrap`, `let Some(..)` / `let Ok(..)`, and `fail` in a `None` / `Err` arm, when they read the
call directly or a `let` bound to it (`value does not match the `let` pattern (None returned by ...)`).
