# Source Diagnostics Specification

Status: draft v0
Primary frontend owners: `sm-front`, `sm-sema`

## Purpose

The Stable Foundation Source 1.2 selection and its required rejection phases
are defined in `foundation_source_profile_v1.md`. This document owns the
component diagnostic taxonomy referenced by that narrower contract.

This document defines the current public diagnostics contract for Semantic
source programs.

It covers source-facing parse, policy, type, and module/linkage diagnostics. It
does not redefine verifier, VM, or host-ABI error reporting.

## Diagnostic Layers

The current source toolchain exposes diagnostics from distinct layers:

1. Rust-like and Logos parsing in `sm-front`
2. source-level type checking in `sm-front`
3. module/import/export and Logos semantic checks in `sm-sema`

These layers are all source-facing, but they do not yet share one fully frozen
diagnostic code taxonomy.

## Frontend Parse Diagnostics

The parser already emits rendered source diagnostics with code-bearing messages
for many syntax and Logos-surface failures.

Current examples include:

- `E0200` aggregated Logos parse failures
- `E0201` and nearby codes for `System` parsing
- `E0210` to `E0216` for `Entity` parsing
- `E0220` to `E0233` for `Law` and `When` parsing
- `E0234` to `E0237` for type/expression-level parser expectations
- block-expression parse failures such as missing trailing tail values
- `if`-expression parse failures such as missing `else` in value position
- expression-bodied function parse failures such as missing trailing `;`
- pipeline parse failures such as missing function-stage targets after `|>`
- short-lambda parse failures such as standalone non-invoked lambdas
- short-lambda surface failures such as rejected outer-local capture in v0
- `guard`-clause parse failures such as missing `else return`
- `let-else` parse failures such as plain binding targets, discard targets, or
  non-`return` else branches in the current v0 surface
- `match`-expression parse failures such as invalid literal arm patterns
- top-level parse failures such as unexpected items other than `fn`, `record`,
  `schema`, or `enum`
- malformed role-marked schema declarations such as `config`/`api`/`wire`
  appearing without a following `schema`
- malformed schema version markers such as missing parentheses, non-decimal
  forms, suffixed literals, or non-positive values
- extended numeric-literal parse failures such as invalid typed suffix/body
  combinations or decimal-only `f64`/`fx` requirements

Current guarantees:

- parser diagnostics include source position
- many parser diagnostics include rendered line/column context
- keyword mistakes may include case-insensitive suggestions

Current honest limit:

- the repository does not yet claim that every parser diagnostic code or exact
  wording is frozen as a long-term compatibility promise
- current `main` now admits executable double-quoted text literals and `text`
  type spelling in the source parser path
- exact parse wording for text-surface gaps is not yet a long-term frozen
  compatibility promise
- current `main` now admits standalone first-class closure literal syntax in
  contextual source positions
- current `main` now also admits direct invocation and verified runtime
  execution for one first-wave closure family
- exact parse/type wording for closure-surface gaps is not yet a long-term
  frozen compatibility promise

RustLike admission-boundary provenance:

- direct authoritative RustLike admission failures preserve the frontend byte
  position into the `sm-sema` diagnostic location
- their optional `frontend_error_kind` preserves whether the frontend
  classified the failure as `Syntax` or `PolicyViolation`
- this is transitional frontend-boundary provenance, not a complete diagnostic
  taxonomy or an external JSON/LSP schema
- `E0000` remains the current `sm-sema` facade code for these failures; parser
  numeric-code compatibility is not frozen
- direct-source `provider_module_id` remains `None`
- RustLike type-check location quality: only the anchored families listed
  under "Location truthfulness" below carry a source position; every other
  type-check failure is unlocated
- imported-module diagnostic behavior remains owned by #1699

## Policy Diagnostics

The frontend distinguishes ordinary syntax failures from policy rejections.

Current rules:

- policy-gated rejections are surfaced as `policy violation: ...`
- `FrontendErrorKind` currently distinguishes `Syntax` from
  `PolicyViolation`
- policy rejections cover source features disabled by the active parser profile

Current examples include:

- `f64` surface disabled by profile policy
- Logos surface disabled by profile policy
- schema surface disabled by profile policy
- legacy compatibility paths disabled by profile policy

## Type Diagnostics

The Rust-like type checker currently reports source-level type failures as plain
messages rather than as a stable numeric code family.

Current message families include:

- unknown variable
- unknown assignment target
- assignment to const binding
- unknown function
- argument count mismatch
- argument type mismatch
- invalid `assert` argument count
- invalid `assert` condition type
- statement-only `assert` used in value position
- non-bool `requires` condition
- unsupported expression form inside `requires`
- non-bool `ensures` condition
- unsupported expression form inside `ensures`
- non-exhaustive enum `match`
- `quad` match without explicit default arm
- reserved `result` parameter name while `ensures` clauses are present
- non-bool `invariant` condition
- unsupported expression form inside `invariant`
- reserved `result` parameter name while `invariant` clauses are present
- `result` referenced from `invariant` on a unit-return function
- positional arguments after named arguments
- named arguments on builtin calls
- unknown named parameter
- duplicate named argument
- missing named argument for a declared parameter
- required parameter after default parameter
- non-const-safe default parameter initializer
- default parameter type mismatch
- non-bool `requires` condition
- unsupported expression form inside `requires`
- let-binding type mismatch
- discard-binding type mismatch
- invalid unit annotation on non-numeric type family
- measured numeric type mismatch across binding/call/return transport
- `*` / `/` / `%` requested on unit-carrying values in the first-wave surface
- `Option::None` without contextual `Option(T)` type
- `Result::Ok(...)` / `Result::Err(...)` without contextual `Result(T, E)` type
- non-const-safe initializer in const declaration
- invalid typed numeric literal form
- range literal requires `i32` bounds
- range equality not part of stable v0 range surface
- range literal rejected in tuple/user-data position
- first-class closure literals without contextual `Closure(T -> U)` type
- direct invocation of first-class closure values requires exactly one
  positional argument in the current `M8.4` first-wave surface
- named arguments on direct closure invocation are rejected in the current
  `M8.4` first-wave surface
- closure equality is not part of the current `M8.4` first-wave surface
- for-range requires `i32` range expression
- relational operators beyond plain same-family `i32` operands remain outside the
  first application-completeness wave
- iterable `for x in collection` loop over a non-iterable value
- iterable `for x in collection` loop whose explicit `Iterable` impl does not
  satisfy the executable contract `fn next(self: Self, index: i32) -> Option(Item)`
- iterable `for x in collection` loop that relies on ADT/schema or indirect
  explicit `Iterable` dispatch beyond the direct-record slice on current `main`
- duplicate record declaration
- duplicate schema declaration
- top-level record/function name collision
- top-level schema/function name collision
- top-level schema/record name collision
- top-level schema/enum name collision
- empty record declaration
- empty schema declaration
- duplicate record field name
- duplicate schema field name
- duplicate tagged-union schema variant name
- duplicate tagged-union schema field name
- unknown record field type
- unknown schema field type
- generated validation-plan failure for missing required record field
- generated validation-plan failure for incompatible record field type
- generated validation-plan failure for disallowed tagged-union branch
- generated validation-plan failure for missing required tagged-union branch field
- generated validation-plan failure for incompatible tagged-union branch field type
- generated API contract build failure while parsing or validating canonical
  source/schema declarations
- generated API contract build failure while canonicalizing declared field or
  payload types into artifact-surface type text
- generated wire-contract build failure while parsing or validating canonical
  source/schema declarations
- generated wire-contract build failure while canonicalizing tagged-union
  payload or patch-field types into artifact-surface type text
- non-`bool` `while` condition
- `break expr;` outside `loop` expression bodies, including inside `while`
  statements
- bare `break;` outside admitted `while` or statement-loop context
- `continue;` outside admitted `while` or statement-loop context
- recursive record field graph
- record type declared but not yet available in executable parameter/return annotation positions
- duplicate field in record literal
- unknown field in record literal
- missing field in record literal
- unknown field in record field access
- record field access on non-record value
- duplicate field in record destructuring bind pattern
- duplicate binding in record destructuring bind pattern
- unknown record type in record destructuring bind
- unknown field in record destructuring bind
- record destructuring bind on non-matching record value
- unknown record type in record let-else
- unknown field in record let-else
- record let-else on non-matching record value
- record let-else without refutable quad literal field pattern
- record let-else literal pattern on non-quad field
- unknown record type in record copy-with
- record copy-with on non-record base
- empty record copy-with override set
- duplicate field in record copy-with
- unknown field in record copy-with
- record equality requested outside the stable field-equality subset
- invalid tuple arity
- tuple type mismatch
- tuple destructuring bind requires tuple value
- tuple destructuring bind arity mismatch
- let-else tuple destructuring bind requires tuple value
- let-else tuple destructuring bind arity mismatch
- let-else tuple literal pattern requires quad element
- nested tuple destructuring bind rejected in v0 (under the SEP-W6-01
  successor candidate `foundation_source_profile_v1_3.md` a parsed nested
  tuple `let` lowers; the remaining message, "nested tuple patterns are not
  yet supported in plain let bindings; use let-else form", is reachable
  only through a directly built AST)
- value-producing block does not yet support nested tuple let destructuring
  before the tail value (SEP-W6-01 candidate)
- loop expression body currently does not allow let-else or nested tuple
  let destructuring (SEP-W6-01 candidate)
- SEP-W6-02 (successor candidate `foundation_source_profile_v1_3.md`):
  "tuple pattern requires tuple value, got ...", "tuple pattern arity
  mismatch: ...", "tuple pattern requires at least two items", "record
  pattern 'R' does not match value of type ...", "record type 'R' has no
  field named 'f' in record pattern", "pattern binds 'x' more than once",
  "non-exhaustive match for LABEL; missing pattern: PATTERN", "enum pattern
  let is refutable and requires let-else, for example `let Option::Some(v) =
  value else return;`", "enum let-else requires an
  enum, Option(T) or Result(T, E) value, got ...", "enum let-else does not
  yet support `ref` captures; bind by value or use match"
- tuple destructuring assignment requires tuple value
- tuple destructuring assignment arity mismatch
- unknown tuple assignment target
- tuple destructuring assignment to const target
- malformed or empty `where` binding lists
- `break expr;` outside `loop` expression context
- loop-expression bodies that currently use unsupported `for-range`,
  iterable `for-each`, `guard`, or `return`
- UFCS method-call sugar written without explicit `(...)`
- return type mismatch
- invalid `guard` condition type
- invalid `if` condition type
- `if`-expression branch type mismatch
- invalid `match` guard condition type
- `match`-expression branch type mismatch
- invalid `match` scrutinee or missing `_` arm
- enum match pattern that does not match the scrutinee enum
- standard-form match pattern that does not match the scrutinee `Option(T)` /
  `Result(T, E)` family
- non-exhaustive `Option(T)` / `Result(T, E)` match without `_`
- enum match payload arity mismatch
- unsupported enum match payload item shape
- unsupported statement forms inside a value-producing block
- unsupported operator for a type family
- explicit `fx` coercion gap messages for still-narrow source cases
- runtime trap / diagnostics for plain `fx` division by zero or arithmetic
  overflow in the widened post-stable execution path
- explicit gap messages for unit-carrying `fx` arithmetic outside the first
  post-stable `fx` arithmetic slice
- explicit gap messages for text concatenation or text arithmetic beyond the
  current `M8.1` Wave 3 literal/equality/runtime surface
- explicit gap messages for collection-helper forms beyond the current `M8.3`
  first-wave iterable/carrier/index/equality surface
- explicit source/runtime failures for non-`i32` sequence indexes, negative
  sequence indexes, or out-of-bounds sequence indexes in the current `M8.3`
  first-wave execution path

Current honest limit:

- exact wording of type-check messages is not yet a fully frozen compatibility
  contract
- current `main` now admits executable text literal typing and same-family
  equality in the source type-check path
- current `main` now also admits verified runtime execution for the same narrow
  text literal/equality surface
- current `main` now also admits executable ordered sequence literals,
  same-family equality, `expr[index]`, and `for value in sequence` through the
  current `M8.3` first-wave carrier/iterable path
- current `main` now also admits plain same-family `i32` relational typing and
  lowering through the existing verified compare path
- current `main` still reports explicit gap messages for non-`i32` relational
  operators until later application-completeness waves land
- current `main` still reports explicit gap messages for text arithmetic beyond
  equality until later `M8.1` waves land
- generated validation failures are currently documented as deterministic plan
  categories, not yet as a separate runtime or CLI diagnostic family
- generated API contract failures are currently documented as deterministic
  build-error families prefixed as `generated API contract build error: ...`,
  not yet as a separate numeric-code taxonomy
- generated wire-contract failures are currently documented as deterministic
  build-error families prefixed as `generated wire contract build error: ...`,
  not yet as a separate numeric-code taxonomy
- users should treat the failure class as stable before treating the full text
  as stable

## Module And Linkage Diagnostics

The current module/import/export surface carries the most explicit stable source
diagnostic codes in the language contract.

Current public codes include:

- `E0238` cyclic imports
- `E0239` import read/parse/load failures
- `E0240` re-export policy violation
- `E0241` alias or binding collisions
- `E0242` public re-export collisions
- `E0243` symbol re-export cycles with deterministic chain traces
- `E0244` missing selected import symbol
- `E0245` duplicate select alias, wildcard/select conflict, or kind mismatch

Current guarantees:

- these diagnostics are rendered as source-level semantic errors
- line/column information is preserved where available
- repository tests exercise these failure families directly
- wildcard overlap is currently resolved by declaration-order fallback rather
  than by a dedicated ambiguity diagnostic

Module parse-failure position:

- a Logos parse failure wrapped as `E0239` by the project/module loader
  preserves the parser-provided byte position as the diagnostic line/column
  (columns are counted in source bytes, matching the lexer); this applies to
  every module processed through the loader, including the root module
- for an aggregate parser failure the location is the first reported error's
  position; the wrapped message still carries every parser error
- the `E0239` code, the `failed to parse module '<module>': <parser message>`
  wrapper wording, and the module identification through the message are
  unchanged
- `E0239` read, invalid-UTF-8, and import-resolution failures have no
  structured source position and remain positionless
- this does not establish a canonical FileIdentity, a new parser code
  taxonomy, or an external JSON/LSP schema

## Logos Semantic Diagnostics

The Logos path also emits semantic warnings and errors.

Current warning families include:

- `W0240` dead law branch (a `When` condition proven `bool`-false: `false`, or a
  literal comparison such as `T == F`; quad-valued conditions such as `N` are never
  claimed dead)
- `W0241` constant-folding candidate for a literal-only `fx.*` call (catalogued but
  not emitted: no fixed-point evaluator is available to `sm-sema`, and host `f64`
  is not `fx` semantics)
- `W0250` non-idiomatic law naming
- `W0251` large law
- `W0252` unused entity field (only parsed, resolved `Entity.field` references count
  as use)
- `W0253` magic-number style warning (parsed numeric literals other than `0`/`1`)
- `W0260` opt-in quad-family lint, emitted only by `smc lint --quad-families`
  (SEP-EVO-W1-C): each `&&`/`||` the type checker resolved on `quad` operands,
  the knowledge-lattice meet/join, is named with its truth-table counterpart;
  each quad `->` and `qtruth_impl` call (!a || b over the knowledge join,
  T -> T == S) is named with material implication `qtruth_or(qtruth_not(a), b)`
  (SEP-EVO-W1-G).
  It never rewrites code and never changes `smc check` or plain `smc lint`;
  roots with imports are skipped with a note

Current rule:

- warnings are part of the source contract, but they do not currently block
  execution in the same way as source errors

Module warning provenance:

- `provider_module_id` is optional provider-graph provenance only
- it is populated only when module/provider authority is established, currently
  for successful warnings aggregated through the module/provider pipeline
- direct `check_source` diagnostics leave it as `None`
- it is not canonical `FileIdentity`, filesystem identity, or a replacement
  for `SourceMark.file_id`
- it is not an external serialization, JSON, or LSP schema contract
- existing error provenance behavior is unchanged

## Location truthfulness (S2043)

A diagnostic either carries a position its producer proved or it carries
none; no layer substitutes a guessed one.

- an unlocated diagnostic is rendered by the legacy `smc check` / `smc watch`
  text as `Error [CODE]: message (location unavailable)` with no source
  excerpt or caret, never as `at line 1:1`; the canonical JSON keeps
  `range: null`
- byte offset `0` is a real position (line 1, column 1) and is rendered as
  one; "no position" is never encoded as offset `0`
- the RustLike type checker anchors four failure families at a token the
  parser recorded: a `let` binding type mismatch at the binding name, an
  unknown variable at its identifier, an `if let` pattern or branch-type
  failure at its `if` keyword, and ownership path-availability or
  pattern-capture failures (`use of moved value`, `use of partially moved
  value`, `cannot move from borrowed path`, etc.) at the offending variable or
  scrutinee root identifier; the range is that token's exact extent, proven
  against the analyzed source tokens
- SEP-W5T / RO-09-1: every other checker failure is anchored too. The parser
  records the first token of every statement and expression (layout and
  separator tokens excluded; finer anchors such as a call's callee are kept),
  and a checker error raised without a position takes the innermost enclosing
  expression's, then statement's, then function's anchor. What remains
  unlocated has no single source position: whole-program properties
  (`program must define fn main()`), surface-claim decisions (E0007/E0008),
  multi-file import-graph and admission errors, and a duplicate function
  merged from two modules (anchoring it to one module's offset could name the
  wrong file). A diagnostic located in an imported module is published on that
  module (its own source, and its own URI in the LSP).
- `E0201` ownership path-availability and pattern-capture diagnostics render
  ownership-specific help guidance rather than generic type-compatibility help;
  ordinary `E0201` type mismatches keep their existing type-compatibility help
- a range that refers to a composed executable bundle is never presented as a
  position of the root or of one helper file; it is either mapped back to the
  single original source it lies in or the diagnostic is unlocated
- SEP-EVO-W1-B (GAP-02): call argument-type, arity and named-argument
  failures, and direct closure-invocation failures, are anchored at the callee
  identifier token; a failure inside an argument expression keeps its own
  location (or inherits the enclosing expression/statement/function anchor per
  SEP-W5T / RO-09-1 above, which also anchors unknown-function and return-type
  failures)
- E0201 type mismatches name nominal types (`Record(Point)`, `Adt(Color)`,
  measured units) by their source names; other type spellings are unchanged
- an imported helper module that fails to parse still reports `E0009` with
  `source: null` and `range: null`; its message text ends with
  `(at <helper>:<line>:<column>)`, the column counted in Unicode scalar values
- SEP-EVO-W1-G (GAP-02): a non-bool (`quad`) condition of `if`, `while`,
  a guard clause, an `if` expression or a match guard is anchored at the
  condition when the parser recorded an anchor for it (a variable, field or
  call); a non-exhaustive `match` statement or expression is anchored at its
  scrutinee on the same terms. Other conditions inherit their enclosing
  expression/statement/function anchor per SEP-W5T / RO-09-1 above
- runtime traps such as `SEQUENCE_GET index out of bounds: <i> (length <n>)`
  carry no source location: SemCode has no instruction-to-source map
- `smc compile` failure text keeps the legacy `at <byte offset>: message`
  form; for anchored type-check failures the offset is the proven anchor,
  while unanchored failures still report offset `0` there (known limit)

## Diagnostic Stability Rules

Current stability expectations:

- source diagnostics should remain deterministic for the same input and active
  profile
- introducing a new stable diagnostic code family should update this document
- changing the meaning of an existing module/import/export code should update
  this document in the same change series

The `A` code class (`A0001`, S15-B2) is not a source diagnostic. It is the
`HOST_MATH_FREE@draft1` admission refusal of a strict VM invocation:
- it is owned by `sm-vm` and specified in `portable_math_profile_draft_v0.md`
  §5 Q3;
- it is catalogued for `smc explain`;
- no source stage emits it;
- it has no `DiagnosticFamily` or `semantic.diagnostics` v1 representation.

Current honest limits:

- not every frontend type error has a stable numeric code yet
- exact prose wording is not fully frozen across all source layers

## Non-Goals

This document does not yet claim stable support for:

- localized diagnostics
- machine-readable JSON diagnostics as a frozen public API
- a single complete numeric-code taxonomy for every frontend/type error

## Contract Rule

Any public change to source-facing diagnostic families, stable source error
codes, or policy/type/module diagnostic boundaries should update this document
in the same change series.

## Canonical carrier and machine schema (SSF-09 `#1580`)

Every source-stage diagnostic above is also projected, by its producer's own
adapter, into the canonical internal carrier `sm-diagnostic`, and from there
into the versioned external schema `semantic.diagnostics` v1
(`diagnostics_machine_schema_v1.md`, `smc check --format json`) and the
canonical human renderer (`smc check --format human`). In that projection:

- the retired generic code `E0000` is never emitted: lexer failures keep the
  lexer's own `E0001`-`E0004`/`E0101`; RustLike parse failures use `E0005`
  (syntax) or `E0006` (profile policy); the Logos parser's own `E02xx` codes
  are relayed from its structured error detail; surface resolution uses
  `E0007` (ambiguous) or `E0008` (no claim); executable-bundle composition
  uses `E0009`; the RustLike type checker keeps `E0201`;
- a source range is present only when producer authority proves it and is
  otherwise absent (never `1:1`, never zero-width from a legacy point);
- imported-module diagnostics are bound to that module's own source and its
  package identity (`package`, module-root-relative `module` path).

The legacy default `smc check` rendering described above is unchanged
transitional presentation.

