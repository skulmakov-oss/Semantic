# Deterministic metaprogramming v1 (SEP-W5 / GAP-09)

Status: delivered mechanisms include compile-time and staged constants (§1–§1b), user derives with structured type carriers and provenance (§1c, §1g), `macro_rules!` and v1 hygienic declarative macros with canonical export (§1d, §1g, §3), record and tagged-union schemas as nominal types (§1e, §1g), structural opt-in runtime reflection (§1f, §1g), built-in derives (§2), and reversible `derive(Codec)` (§1h). Remaining non-delivered boundaries are listed under "Research / not delivered".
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

## 1b. Staged consts — text, aggregates, contracts (SEP-W5R, R9.4/R9.5)

**Which consts are staged.** A `bool`/integer const is evaluated by the v1
evaluator above. Any other const (text, tuple, record, sequence, Option/Result,
user enum, quad, f64, fx), and a scalar one that the v1 evaluator cannot handle
for a *fragment* reason (unsupported form, builtin call, fuel, a name bound to a
staged const), is **staged**. v1 traps, range and type failures stay v1 compile
errors.

**Semantics.** A staged const `NAME` becomes the nullary function `const#NAME`
(`#` cannot occur in a source identifier). After the artifact is emitted, the
compiler runs `const#NAME` once in the VM on that artifact under the
verified-local profile with **no host** (host builtins fail) and **no observable
effect** (any `print` is an error), bounded by the Step quota. Its body is then
replaced by a literal materialization of the value (LOAD_TEXT / MAKE_SEQUENCE /
MAKE_RECORD / …) and the program is re-emitted. Any failure — trap, effect, host
access, quota, unmaterializable value (bytes, map, closure, unit, wide integer
inside an aggregate) — is a compile error at the const. Determinism: same source
→ same bytes. Resource semantics: each use costs only the materialization.

**Scope.** A const is visible in every function that mentions it (a `let` at
the head of the body), including later staged consts. A const may refer only to
consts declared before it (`unbound name`). A parameter of the same name
shadows the const in its function and clauses (S7 bound the const over the
parameter; fixed).

**Consts in contracts (R9.5).** In `requires`/`ensures`/`invariant` the const
is substituted in place (literal, or a call of `const#NAME`), since clauses run
before the body.

**Unchanged.** Programs without staged consts compile to identical bytes (all
63 compiling original probes re-checked).

## 1c. User derives (SEP-W5R, R9.1/R9.2)

`derive_macro Name = transformer;` declares a derive whose transformer is an
ordinary Semantic function `fn transformer(item: DeriveItem) -> text`. The
carrier is typed:

    record DeriveTypeNode { kind: text, name: text, arity: i32 }
    record DeriveField { name: text, ty: text, tree: Sequence(DeriveTypeNode) }
    record DeriveVariant { name: text, payload: Sequence(text), trees: Sequence(DeriveTypeNode) }
    record DeriveItem { kind: text, name: text, params: Sequence(text),
                        fields: Sequence(DeriveField), variants: Sequence(DeriveVariant) }

**Expansion.** For each `derive(Name, ...)` on a record or enum, the compiler
builds a meta program (prelude, the type/macro items, the functions and consts
reachable from the transformers, plus one staged const per use) and evaluates
each use exactly like a staged const (§1b): no host, no observable effect,
Step-quota bounded. The generated text is appended after the prelude to the
input, whose byte offsets are preserved (declarations and user derive names are
blanked), and is then parsed and type-checked like user code. `smc expand`
shows it.

**Bounds and hygiene.** At most 1 MiB of generated text per program; generated
text may not declare `derive_macro` (no nested derives); name collisions with
user items are compile errors (`duplicate function`), never silent shadowing;
built-in derive names cannot be redeclared; transformers must be functions.
Determinism: same source → same expansion and artifact. Programs without
`derive_macro` are untouched.

**Provenance.** See §1g: diagnostics inside generated derive code are reported at the `derive(...)` invocation site with the generated line/column and expansion stack (or explicitly marked "generated position unavailable" when the checker has no location).

## 1d. `macro_rules!` (SEP-W5R, R9.3)

`macro_rules! name { (pattern) => { template }; ... }` at the top level. Arms
are tried in order; the first whose pattern matches the whole invocation wins.
Fragments: `$x:expr` (token trees up to a top-level `,` `;` `=>`), `$x:ty`
(also stops at `=` `{` `:`), `$x:ident`, `$x:literal`, `$x:tt`.
Repetitions `$( ... ) sep? *|+|?` in patterns and templates; a template
repetition iterates the repeating variables it uses, whose counts must agree.

**Position.** `name!(...)` / `name![...]` / `name!{...}` at the top level is an
*item macro*: its expansion is spliced as items (an optional `;` is consumed)
and may carry `derive(...)`. Elsewhere it is an expression `({ template })`;
an `expr` fragment of several tokens is parenthesized.

**Hygiene.** In expression position, identifiers the template binds with
`let`, `let mut` or `for` are renamed per expansion (`t#rK`); identifiers from
the arguments keep the caller's meaning. Item macros are deliberately
unhygienic: the items they define are visible by name.

**Bounds.** At most ${MAX_MACRO_EXPANSIONS} = 4096 expansions, 2^20 tokens,
and 100 000 matcher steps per invocation (backtracking over ambiguous
patterns); an expansion may not define `macro_rules!`. Every violation is a
compile error. `$` is a token only here. Programs without `macro_rules!` are
unchanged.

## 1e. Schema-as-type (SEP-W5R, R9.7)

A **record-shaped** schema `[role] schema Name [version(n)] { f: T, ... }` is
also the nominal record type `Name`, with exactly the schema's fields in
declaration order: `Name { ... }` constructs it (every field required, as for
any record literal), `v.f` reads a field, and it may appear in any type
position. The schema's role, version and validation plan are unchanged; the
type carries no role/version at run time. Admission is by shape and is
total: names are already unique across records, enums, functions and schemas,
so the type can never shadow another declaration. A **tagged-union** schema is
also a nominal enum type (see §1g). Programs that do not use a schema as a
type compile to identical bytes.

## 1f. Runtime reflection (SEP-W5R, R9.6)

**Admission.** A type is reflectable iff it derives `Reflect` (records, enums, or schemas, including generic types via `show_T` dictionary passing — see §1g for structural reflection rules without requiring `Show`). Reflecting a non-admitted type is a compile error (no such function); there is no implicit reflection of arbitrary values.

**Type.** The carrier is declared once per program that derives `Reflect`:

    record Reflected { type_name: text, kind: text, variant: text,
                       names: Sequence(text), types: Sequence(text),
                       values: Sequence(text) }

`T_reflect(v: T) -> Reflected` reports, at run time, the variant actually held
(`""` for a record), member names (field names for records and tagged-union
schemas, or payload positions `0`, `1`, ... for ordinary enum variants),
declared member types, and each member rendered per §1g (Show, structural
Reflect, Codec, composite Sequence/Option, or `<opaque T: no Show, Reflect or
Codec>`).
`T_field(v: T, name: text) -> Option(text)` looks a member up by a run-time
name (`None` if the held value has no such member). Values are read-only:
reflection cannot construct or mutate.

**Resources.** Reflection is ordinary generated code: it is charged by the
VM's normal Step/allocation accounting (linear in the value's rendered size),
needs no host, and is deterministic. A user record named `Reflected` collides
(`duplicate record`) in programs that derive `Reflect`.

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
* Built-in derives are `Show`, `Eq`, `Schema`, `Reflect`, and `Codec`. Pure, bounded, effect-free user derives are declared with `derive_macro` (§1c, §1g); arbitrary host compiler plugins remain excluded.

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
  is a compile error. Pattern-based `macro_rules!` is specified separately in §1d.

## Determinism, isolation, reproducibility

Expansion is a pure function of the token stream, with no clock, environment, file system
or host call. Macro bodies are token templates that are never executed. Derive output is
fixed text generation. Const evaluation is limited to the effect-free fragment. `smc expand`
prints the expanded stream and its sha256, and the tests check that two runs are
byte-identical. Every expansion is type-checked and verified like ordinary source. Programs
without `derive`/`macro`/`name!(`/top-level `const` get back the unchanged token stream.

## Research / not delivered

* Arbitrary host compiler plugins or effectful/unbounded compile-time execution (excluded by design: user derives and staged consts run strictly inside the pure, no-host, Step-quota-bounded VM).
* Runtime reflection over *non-admitted* values (by design; see §1f–§1g).
* Automatic cross-version schema migration decoding (see §1h).
* Implicit reflection or codec generation for types that did not opt in.

## 1g. Expansion export and derive provenance (SEP-W5S, RO-09-1/RO-09-2)

**Canonical export.** `smc expand <file>` prints the expansion as canonical,
reparsable source, followed by a `// expansion sha256:` line. Both `macro_rules!`
hygiene (`name#rK`) and v1 `macro` hygiene (`name#mK`) rename template-introduced
bindings internally. The export maps every `#rK` and `#mK` mark to `name__hK`,
or to `name__hK_N` with the smallest N >= 1 when the program already uses that
identifier (without touching staged-const `const#` identifiers). Distinct marks
get distinct names, and no new name equals any existing identifier, so this is
an alpha-renaming: every reference keeps its binder. Round trip: the export
parses, checks and runs with the same observable output as the original.
Re-expanding the export reproduces it byte for byte (a fixed point).
`smc expand <file> --debug` is the debug view: it keeps the `#rK`/`#mK` marks
and is deliberately not reparsable.

**Derive provenance.** User-derive code is generated after the user text and
validated once. A diagnostic inside a generated segment is reported at the
`derive(...)` attribute (exact source range), with the generated line/column,
the generated line, and the expansion stack:
`derive(X) at L:C -> transformer 'f'(DeriveItem 'Item')`. Transformer
failures (traps, quotas) carry the same stack. A checker error with no
location is attributed to the first derive whose generated prefix fails. It is
reported as "generated position unavailable"; no position is invented
(truthful-diagnostics policy). Canonical `check --format json` carries the
invocation range.

**Structured type carriers (RO-09-3).** `DeriveField.tree` (and
`DeriveVariant.trees`, the payload trees in order) holds the type as its
preorder node list. Each node `(kind, name, arity)` is followed by its
`arity` children. The kinds are:
- `prim`: i32, u32, i8..u64, bool, f64, fx, quad, text, bytes, unit;
- `param`: a generic parameter of the item;
- `named`: a nominal type, with its type arguments as children;
- `ctor`: Sequence, Map, Option, Result, Closure (param, ret);
- `tuple`;
- `measured`: children are the base and a `unit` leaf whose name is the unit text.

The encoding is total and deterministic. A type whose tokens do not parse
completely becomes a single `opaque` leaf carrying its text, never a partial
tree. The `ty` text is kept for compatibility.

**Structural reflection (RO-09-4).** `Reflected` also carries
`types: Sequence(text)`, the declared type of each member. Reflection renders
each member with the first of these that applies:
1. the member type's `Show`;
2. the member type's own `Reflect`, through the generated
   `reflected_text(r: Reflected) -> text` (`T { f: v, .. }` or
   `T::V { 0: v, .. }`). This makes `Show` unnecessary for structural
   reflection;
3. the member type's `Codec` encoding;
4. structurally, for `Sequence(T)` (`[a, b]`) and `Option(T)` (`Some(a)` /
   `None`) when `T` renders by these rules, at any nesting depth (SEP-W5T:
   one generated monomorphic helper `R__reflectK` per composite member type;
   a generic item's helpers take its `show_T` dictionaries);
5. otherwise `<opaque T: no Show, Reflect or Codec>`, naming the reason.

A type whose owner admitted neither `Show` nor `Reflect` therefore reveals no
data through reflection, even as a member of an admitted type. A generic type
`R<T..>` derives `Reflect` with one `show_T: Closure(T -> text)` per
parameter (the same dictionary passing as `Show`). Reflecting a type that did
not derive `Reflect` is still a compile error. `reflected_text` is reserved
like `Reflected` in programs that derive `Reflect`.

**Tagged-union schemas as types (RO-09-5).** A tagged-union schema
`[role] schema E [version(k)] { V { f: T, .. }, .. }` is also the nominal enum
type `E`. It has one variant per schema variant, in order, and each variant's
payload is its fields in declaration order (`E::V(t1, ..)`; `V {}` is a unit
variant). Matches are exhaustiveness-checked, constructor payloads are
type-checked (arity and types), and identity is nominal: a structurally equal
enum is a different type.

`derive(Show, Eq, Schema, Reflect, Codec)` may precede a schema, which then derives as
its type does.
- **Encoding:** `E_show` is the canonical text encoding (`V(v1, ..)`), and
  `derive(Codec)` generates reversible `E_encode` / `E_decode` (§1h). The
  schema's own declaration names the fields.
- **Tags:** `E_tag` gives the stable variant index.
- **Compatibility:** versions are classified by
  `smc_cli::classify_tagged_union_schema_compatibility`
  (Equivalent/Additive/Breaking, with per-variant changes; versions must
  increase).
- **Reflection:** tagged-union schema payloads reflect by declared schema field
  name (§1h), while ordinary enum payloads stay positional (`0`, `1`, ..).

## §1h derive(Codec): reversible typed encoding (SEP-W5T / RO-09-5)

`derive(Codec)` on a record, enum or schema (including tagged-union schemas) generates:
- `T_encode(v: T) -> text`
- `T_decode(s: text) -> Result(T, text)`

**Canonical encoding**, versioned by the schema's `version(k)` (0 for records and enums):

    value  := "<" Name "@" version "#" variant-index ":" field* ">"
    i32    := "i" ["-"] digits ";"      (canonical: no leading zero, no -0)
    bool   := "b0;" | "b1;"
    text   := "t" byte-length ":" bytes
    f64    := "fnan;" | "f+inf;" | "f-inf;" | "f+0;" | "f-0;"
            | "f" ("+" | "-") 13-lowercase-hex-digits "p" ["-"] digits ";"
              (exact normalized binary64 significand; re-encoded on decode to
               enforce uniqueness; exponent in -1074..=1023)
    seq    := "s" count ":" elem*       (count bounded by remaining input bytes)
    nested := value of a type deriving Codec (or instantiation G<A, ..> with wire
              header name "G<A, ..>" and functions G__A_encode / G__A_decode)

**Properties:**
- Encoding is injective and canonical.
- `T_decode(T_encode(v)) == Ok(v)` and `T_encode(T_decode(s)?) == s`.

**The decoder rejects, with the reason and byte offset:**
- truncated input;
- malformed bytes or malformed `bool` / `f64` sign, digit, or exponent;
- a wrong type name;
- a version mismatch;
- an unknown variant tag;
- wrong field types or arity;
- trailing bytes;
- out-of-range or non-canonical integers / `f64` spellings;
- sequence lengths exceeding the remaining input;
- text lengths past the end or off a character boundary.

**Limits:** inputs over 1 MiB (`CODEC_MAX_BYTES`) and nesting deeper than 64 (`CODEC_MAX_DEPTH`, enforced across both nested Codec values and nested `Sequence(..)` elements).

**Domain:** field types must be `i32`, `bool`, `text`, `f64`, `Sequence(..)` of domain types, a type deriving `Codec`, or an instantiation `G<A, ..>` of a generic type deriving `Codec` (instantiated automatically when referenced by a field or named directly via `G__A_encode` / `G__A_decode`, including nested `Seq` / generic arguments). Anything else (e.g. `u32`, `fx`, `quad`, `bytes`, `Map`, `Option`, `Closure`, or types that did not opt in) is a derive-time error that names the member and type. A decoder can construct only types that opted in.

**Version compatibility:** decoding requires the exact version. Cross-version classification stays with `classify_tagged_union_schema_compatibility`. Not provided: decoding older versions through a migration.

**Reflection:**
- Schema tagged-union payloads reflect by field name; ordinary enum payloads stay positional.
- `Reflect` renders a member whose type derives `Codec`, but neither `Show` nor `Reflect`, by its canonical encoding.
