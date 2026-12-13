# Deterministic metaprogramming v1 (SEP-W5 / GAP-09)

Status: three mechanisms are delivered; the rest is listed under "Research / not delivered".
Implementation: `crates/sm-front/src/meta.rs`, hooked into the RustLike parse and admission
paths (`parser.rs`). Compile-time evaluation reuses the bounded interpreter in
`contract_static.rs`. CLI: `smc expand <input.sm>`. Tests: unit tests in `meta.rs` and
`tests/w5_metaprogramming.rs`.

## 1. Compile-time constants

```
const LIMIT: i32 = 10 * 10;
const HALF: i32 = half(LIMIT);   // may call pure user functions and earlier consts
```

* Top-level only, with a type annotation required. Allowed types are `bool` and the integer
  types (`i32`, `u32`, `i8`..`u64`).
* Evaluated once, at compile time, in declaration order. The evaluator is the bounded,
  effect-free interpreter of `static_contracts_v1.md` (fuel 200 000, call depth 64).
  Builtins are never evaluated. A trap, fuel exhaustion, an out-of-range value, a builtin
  or effect, or a forward reference is a compile error that names the reason.
* The value becomes a literal `const NAME: T = <value>;` at the head of each function body
  that mentions `NAME`. Ordinary block scoping applies, so a local `let NAME` shadows it.
* Not visible in `requires`/`ensures`/`invariant` clauses in v1, which must use literals.

## 2. Derives

A `derive(...)` form placed directly before a top-level `record` or `enum` generates ordinary
functions, which are then type-checked like hand-written code:

| derive | record `R<T..>` | enum `E<T..>` |
|---|---|---|
| `Show` | `R_show(v: R<T..>, show_T: Closure(T -> text)..) -> text`: `R { f: .., g: .. }` | `E_show`: `V(..)` / `V` |
| `Eq` | `R_eq(a, b, eq_T: Closure((T, T) -> bool)..) -> bool`, field by field | `E_eq`, variant by variant and then payload by payload |
| `Schema` | `R_schema() -> text` (canonical declaration), `R_fields() -> Sequence(text)` | `E_schema()`, `E_variants()`, `E_tag(v) -> i32` |

* Each type parameter is served by an explicit closure, which amounts to dictionary passing.
  The type system has no generic `==` or `to_text` on a type variable.
* A field or payload type is supported if it is a primitive, `text`, a type parameter, or a
  non-generic type in the same file that derives the same trait. Anything else is a compile
  error that names the field type.
* The only derives are `Show`, `Eq` and `Schema`. User-defined derives do not exist, so no
  compiler plugin can run.

## 3. Hygienic declarative macros

```
macro swap_sum(x, y) { let t = x; let u = y; t * 10 + u }
... swap_sum!(u, t) ...
```

* Definitions are top-level, the parameters are plain identifiers, and the body is a block
  (`stmts; tail`). An invocation `name!(args)` is an expression and expands to
  `({ let x#mK = (arg1); ...; <renamed body> })`.
* **Single evaluation:** each argument is evaluated exactly once, before the body, in the
  caller's scope. Parenthesisation prevents operator-precedence capture.
* **Hygiene:** the K-th expansion renames every local-variable identifier of the body to
  `name#mK`. That covers parameters, `let`/`for` binders and their uses. `#` cannot appear
  in source identifiers, so template names can never collide with caller names. The renaming
  skips:
  * a name used as a call (`f(`) or a macro invocation (`m!(`);
  * field names (`.f`, `f:`) and path segments (`::`);
  * capitalised type and constructor names;
  * builtin type names, `mut` and `result`.

  A free variable in a template therefore fails closed (`unknown variable 'x#m1'`), so a
  template cannot capture a caller's local.
* **Limits:** at most 4 096 expansions per program, so recursion ends in an error, and the
  expanded program is limited to 2^20 tokens.
* **Provenance:** generated tokens carry the source position of the invocation (for a derive,
  of the `derive` token). Diagnostics inside an expansion therefore point at the call site.
* Invoking an unknown macro, passing the wrong number of arguments, or defining a macro twice
  is a compile error. Rust's `macro_rules!` is not this syntax and stays rejected.

## Determinism, isolation, reproducibility

Expansion is a pure function of the token stream, with no clock, environment, file system
or host call. Macro bodies are token templates that are never executed. Derive output is
fixed text generation. Const evaluation is limited to the effect-free fragment. `smc expand`
prints the expanded stream and its sha256, and the tests check that two runs are
byte-identical. Every expansion is type-checked and verified like ordinary source. Programs
without `derive`/`macro`/`name!(`/top-level `const` get back the unchanged token stream.

## Research / not delivered

* Procedural or user-defined derives, and compiler plugins. These are excluded by design: no
  host code runs at compile time.
* Pattern-based macros (repetitions, multiple arms) and item-position macros, meaning macros
  that generate declarations.
* Runtime reflection over arbitrary values. The delivered carriers are compile-time and
  generated per type.
* `schema` declarations used as value types (A07_neg_schema_as_type) and compound units.
  These are separate type-system features and stay rejected.
* Consts of `text`, sequences or records, and consts inside contract clauses.
