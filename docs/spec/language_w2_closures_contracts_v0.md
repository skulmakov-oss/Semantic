# SEP-W2 multi-parameter closures and pure contract calls (candidate)

OWNER language expansion GO 2026-12-13 supersedes the GAP-05 (multi-argument
closures) and GAP-07 (calls in contract clauses) HOLDs. No SemCode, verifier or VM
change: both are frontend features over existing admitted mechanisms.

## Multi-parameter closures

- Literal `((a, b, ...) => body)` (two or more names) is the unary closure
  `($args => { let (a, b, ...) = $args; body })`. Captures are collected exactly as
  for unary closures; `$args` cannot be written in source, so it never collides.
- Type `Closure(A, B -> R)` is `Closure((A, B) -> R)`.
- A call `f(x, y)` of a closure whose parameter is an n-tuple with n = argument
  count lowers to `MAKE_TUPLE` + one `CLOSURE_CALL`; one argument keeps the old path.
- Immediate form `((a, b) => body)(x, y)` is a block of `let`s (no closure value).
- Negatives kept: unparenthesized `(x, y) => ...`, duplicate names, wrong arity,
  wrong argument type, `Closure(A, -> R)`.

## Pure calls in requires / ensures / invariant

- A clause may call a builtin from `CONTRACT_PURE_BUILTINS` or a user function in the
  greatest fixpoint of functions whose every call (body, defaults, own clauses) is to
  such a builtin or another admitted function. Effect builtins (print, std streams,
  fs, args, time, random, state/gates), closure-value calls and unknown names exclude
  a function, transitively. Sequence literals are admitted in clauses.
- Clauses stay run-time checks with the existing failure (`assertion failed`); a trap
  inside a clause is a deterministic contract failure; recursion is bounded by quotas.

### Static verification (design, not implemented)

Separate from admission: (1) lower each clause to a side-effect-free IR fragment;
(2) discharge `requires` at call sites whose arguments are constants or flow from
checked `ensures` by symbolic evaluation over the same deterministic semantics;
(3) record proved clauses in an EVR0-style proof section so the VM may skip them only
when the verifier re-checks the proof. Unproved clauses keep the run-time check.
