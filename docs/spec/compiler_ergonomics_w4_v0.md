# SEP-W4 ergonomics v0: statement if-let, unwrap/expect/panic

Status: implemented on evo-w4/lang-expansion. No new opcodes and no SemCode revision.

## Statement `if let`
`if let P = e { A } [else { B } | else if ...]` in statement position desugars in the
parser to `match e { P => { A } _ => { B or empty } }`. Ownership is that of the statement
match: a binding capture moves the payload path (use `ref` to borrow).

## Builtins `unwrap`, `expect`, `panic`
- `unwrap(x)` / `x.unwrap()`: `x: Option(T)` or `Result(T, E)` -> `T`.
- `expect(x, msg)` / `x.expect(msg)`: same, `msg: text`.
- `panic(msg)`: `msg: text`, value unit, always traps.
- Lowering: ADT_TAG, LOAD_I32 (Option::Some = 1, Result::Ok = 0), CMP_EQ, ASSERT, ADT_GET.
  Failure is the existing deterministic trap `AssertionFailed`. The message is type-checked
  and evaluated, but not carried into the trap (v0 limitation).
- A user function with the same name takes precedence (call and method syntax).

## Not in this wave (OWNER/ADR, see evidence diffs/attempts_reverted_p2.md)
- break/continue targeting `for` (contract #2045 defines them as transparent).
- Copy semantics for scalar payload captures.
- Or-patterns, match guards on statement if-let, let-else (while-let landed in W3, 1850b6b).
