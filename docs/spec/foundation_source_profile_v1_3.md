# Semantic Foundation Source Profile 1.3 (successor candidate)

Status: additive successor candidate to Foundation Source 1.2; pending OWNER acceptance; not published stable
Successor of: `docs/spec/foundation_source_profile_v1.md` (`semantic.foundation.source/1.2`)
Candidate identifier: `semantic.foundation.source/1.3`
Origin: SEP-W6-01 Pattern Completion P1, branch `evo-w6/01-pattern-p1` from `cca75ee3df615dc5958986f8788e7531a99a5dd0`; extended by SEP-W6-02 (nested and tuple patterns, OWNER decision D4 option B: same candidate, one activation), branch `evo-w6/02-nested-tuple-patterns` from `0f5228e483bdeaef367d591f9080e481a85e0d82`
SemCode relationship: unchanged (`SEMCOD22` revision 23 by default; no opcode, header, verifier, VM, quota or cost-model change)

## Activation state

This document is normative for the source capabilities below (P1-A, P1-B,
P1-C from SEP-W6-01 and the W6-02 section). It does
**not** yet replace the live contract identifier. The live identifier stays
`semantic.foundation.source/1.2` because the SSF-01 evidence map
(`docs/roadmap/stable_foundation/stable_public_language_contract.md`) must
carry the same identifier (pinned by
`tests/ssf_language_contract_drift.rs`), and that map is outside the paths the
current Harness task allows this change to edit. Bumping the live identifier
is a separate governance step for OWNER.

Until then, the forms below are accepted by the tooling in this branch and
are qualified by the tests named in "Evidence", but receive their contract
promise only from this successor candidate. Every form that was Included
under 1.2 keeps exactly its 1.2 meaning and, where 1.2 behavior is
unchanged, its exact SemCode bytes.

This candidate is additive: no program accepted under 1.2 changes meaning.
Every newly accepted program was rejected under 1.2.

## P1-A: or-pattern match arms

Syntax: `PAT_1 | PAT_2 | ... | PAT_n => BODY`, optionally with a guard
`if GUARD`. Alternatives may be any match pattern that is admitted for the
scrutinee family on its own, including `_`, literals, integer ranges and
`Type::Variant` patterns with bindings. Admitted for every scrutinee family
of 1.2: `quad`, nominal enums/ADTs, `Option(T)`, `Result(T, E)`, `i32` and
`u32`. `if let PAT_1 | PAT_2 = e` follows the same rules, since `if let`
lowers as a two-arm `match`.

Matching:

1. The scrutinee is evaluated exactly once, before any arm is tested.
2. Arms are tried in source order. Within an arm, alternatives are tried
   left to right and the first matching alternative is selected.
3. Bindings of the selected alternative are established, then the guard, if
   any, is evaluated exactly once.
4. If the guard is false, control continues with the **next arm**. It does
   not try later alternatives of the same arm, even if they would also
   match.
5. The arm body is executed exactly once.

Binding consistency (checked at typecheck time):

- every alternative must bind the same set of names with the same capture
  mode (`move` by default, or `ref`); otherwise: "all or-pattern
  alternatives must bind the same names with the same capture modes";
- each name must have the same type in every alternative; otherwise:
  "or-pattern binding 'NAME' must have the same type in every alternative".

Ownership: the capture plan of an or-arm is the union of the capture paths
of all alternatives. An alternative's capture is added to the union unless
an identical capture (same path and same capture mode) is already present;
alternatives that name different variants therefore contribute disjoint
paths. A repeated variant whose alternatives capture the same payload path
in different modes (for example `P::R(w, ref h) | P::R(ref h, w)`) is
rejected by the existing overlapping-capture check ("conflicting captures
on overlapping pattern paths ..."); the second alternative of such an arm
can never match, so the rejection is conservative. Moves out of the
scrutinee through an alternative are recorded exactly as for the equivalent
single-pattern arm; a later whole-value use is rejected with the existing
"use of partially moved value" diagnostic. All alternatives store into the
same binding slot before the shared body is entered, so the body sees one
binding per name regardless of which alternative matched. No new Copy
semantics are introduced.

Coverage:

- for enum/ADT, `Option` and `Result` scrutinees, an or-arm without a guard
  covers the union of the variants its alternatives cover; a `_`
  alternative covers every variant. A guarded arm covers nothing for
  exhaustiveness. Exhaustiveness diagnostics are the 1.2 ones
  ("non-exhaustive match ...; missing variants: ...");
- for `quad`, `i32` and `u32` scrutinees, the 1.2 policy is unchanged: a
  match still requires a default arm `_` ("match requires default arm '_'"),
  whether or not the alternatives happen to cover every value;
- overlapping or duplicate alternatives are accepted; the first matching
  alternative wins, and this has no observable effect beyond rule 2.

Mixed families inside one arm are rejected by the per-alternative family
check of 1.2 (for example "quad match pattern requires quad scrutinee").

## P1-B: nonempty integer range arms

Syntax: `lo..hi` (half-open) and `lo..=hi` (closed) with bare,
non-negative, unsuffixed integer literal bounds. Admitted only for `i32` and
`u32` scrutinees, also as or-pattern alternatives.

Semantics: `lo..=hi` matches `x` iff `lo <= x && x <= hi`; `lo..hi` matches
iff `lo <= x && x < hi`. Comparisons use the scrutinee's family: signed for
`i32`, unsigned for `u32` (so `u32` values above `i32::MAX` compare
correctly). Bounds are never normalized; no `hi + 1` or `hi - 1` is formed,
so `hi` may be the family maximum.

The singleton forms of 1.2 (`5`, `5..=5`) keep their 1.2 lowering and
produce byte-identical SemCode.

Still rejected:

| Form | Phase | Diagnostic |
| --- | --- | --- |
| `5..5` (empty half-open) | typecheck | integer range match pattern 5..5 is empty |
| `5..=4`, `6..5` (reversed) | typecheck | int range pattern start (5) must be <= end (4) |
| bound above the family maximum | lowering | integer match pattern literal is outside i32 range / ...u32 range |
| range on a non-integer scrutinee | typecheck | integer match pattern requires i32 or u32 scrutinee |
| negative bound (`-5..=5`) | parse | expected match pattern |
| suffixed bound (`5u32..=7u32`) | parse | range pattern bound does not accept a type suffix |

Phase transfer: under 1.2, `5..5` was rejected at lowering with "integer
range match pattern lowering is not yet implemented in the IR backend".
Under 1.3 it is rejected earlier, at typecheck, with the message above. It
stays negative.

Exhaustiveness for `i32`/`u32` is unchanged: a match with range arms still
needs `_`.

## P1-C: nested tuple destructuring in `let`

Syntax: a plain `let` tuple pattern may contain nested tuple patterns at any
depth, for example `let ((a, (b, c)), d) = e;`, with an optional type
annotation. Items are names, `_`, `ref name`, or nested tuple patterns.

Semantics:

- the right-hand side is evaluated exactly once into a typed temporary;
  each nested level is projected into its own typed temporary with the
  existing tuple projection, and leaves are bound left to right, depth
  first, exactly as a flat tuple binds left to right;
- bindings are in scope after the statement, as for a flat tuple let; none
  leaks out of the enclosing block;
- ownership and drop follow the flat rules applied per level: moving a leaf
  moves that tuple path, a later whole-value use is rejected as a partial
  move, and `ref` items borrow their path;
- a name may appear only once across all levels ("tuple destructuring
  pattern cannot repeat 'NAME'", at parse time);
- arity and shape mismatches use the existing diagnostics ("tuple pattern
  arity mismatch ...", "tuple pattern requires tuple scrutinee ...").

A plain tuple `let` is irrefutable. A quad literal item at any depth makes
the pattern refutable and is rejected at parse time with the existing
"quad literal tuple patterns currently require let-else; ..." diagnostic.
`let PATTERN = e else return ...;` keeps its 1.2 behavior and now also
accepts nested levels, with each refutable leaf checked in order.

Phase transfers (both stay negative): a name repeated across nesting levels,
and a quad literal nested inside a plain tuple `let`, were rejected under
1.2 at lowering with the generic nested-tuple message. Under 1.3 both are
rejected at parse time with the diagnostics above.

Placement limit: a nested tuple `let` is admitted in function bodies and
statement blocks. Before the tail value of a value-producing block, and in
a value-producing `loop` body, it is not yet admitted and is rejected at
typecheck with "value-producing block does not yet support nested tuple
let destructuring before the tail value" and "loop expression body
currently does not allow let-else or nested tuple let destructuring"
respectively. The flat tuple `let` keeps its 1.2 placement.

Not part of this capability: nested tuple `let` in value-producing blocks
and loop bodies, tuple field access, new Copy semantics, or new reference
types. Tuple patterns in `match` arms are added by the W6-02 section below.

## W6-02: nested and tuple patterns

Added by SEP-W6-02 to this same candidate (OWNER decision D4, option B). The
1.3 identifier is activated once, for P1 and W6-02 together, by a separate
OWNER step.

### Syntax

A **sub-pattern** may stand in a payload slot of an enum pattern, as an item
of a tuple pattern, or as the target of a record pattern field:

```
SUB   := ALT ('|' ALT)*
ALT   := '_' | NAME | 'ref' NAME | QUAD | INT | INT '..' INT | INT '..=' INT
       | Type '::' Variant [ '(' SUB (',' SUB)* ')' ]
       | Record '{' FIELD (',' FIELD)* '}'
       | '(' SUB ',' SUB (',' SUB)* ')'
FIELD := field | field ':' SUB
```

At the top of a `match` arm the 1.2/P1 forms are unchanged, and a tuple
pattern such as `(SUB, SUB)` is admitted when the scrutinee is a tuple. A plain
`NAME`, `ref NAME` or `_` in a payload slot keeps exactly its 1.2 meaning.

Admitted forms:

1. nested enum patterns: `Option::Some(Option::Some(x))`,
   `Result::Ok(Option::Some(x))`, and any depth of nominal enums, `Option(T)`
   and `Result(T, E)`;
2. a record pattern inside an enum payload:
   `Shape::Dot(Point { x: 0, y })`; `field` alone binds the field to its own
   name; fields not listed are not inspected;
3. a tuple scrutinee with tuple patterns:
   `match (a, b) { (0, y) => { return y; } _ => { return a; } }`,
   and tuple patterns nested inside other patterns;
4. refutable enum let-else: `let Option::Some(v) = o else return d;`, with
   the same nested forms (an or-pattern of enum patterns is also accepted);
5. quad and integer literals, integer ranges and or-patterns inside payloads
   and tuple items: `Option::Some(1 | 2)`, `Option::Some(3..=9)`,
   `Option::Some(F | N)`.

Not admitted: a rest pattern (`..` stands only inside an integer range), a
record or bool or text scrutinee at the top of an arm, a
bare name at the top of an arm, negative or suffixed range bounds (as in
P1-B), enum let-else in value-producing blocks and value-producing `loop`
expression bodies (statement `while` and `loop` bodies accept it), and `ref`
captures in enum let-else ("enum let-else does not yet support `ref`
captures; bind by value or use match").

### Typing

Each sub-pattern is checked against the type of the slot it stands in: a
payload slot has the variant's declared payload type, a tuple item the item
type, a record field the field type. Diagnostics: "tuple pattern requires
tuple value, got ..", "tuple pattern arity mismatch: ..", "tuple pattern
requires at least two items", "record pattern 'R' does not match value of
type ..", "record type 'R' has no field named 'f' in record pattern",
"quad match pattern requires quad scrutinee, got ..", "integer match pattern
requires i32 or u32 scrutinee, got ..". In a pattern that uses a W6-02 form,
a name may be bound only once at every depth ("pattern binds 'x' more than
once"); patterns with no W6-02 form keep their 1.2/P1 checks unchanged.
Or-alternatives at any depth follow the P1-A binding-consistency rules. A
nested pattern may expand into at most 64 or-free alternatives ("nested
pattern expands to N or-alternatives, more than the limit of 64; split the
arm"). Known conservative limitation, as in P1-A: alternatives that capture
different but overlapping paths are rejected as conflicting captures when at
least one capture moves (`(Option::Some(x), y) | (y, Option::Some(x))`), even
though only one alternative is selected.

### Matching

1. The scrutinee is evaluated exactly once.
2. Arms are tried in source order. Within an arm, or-alternatives at any
   depth are expanded into or-free alternatives, tried left to right (the
   leftmost or-pattern varies slowest); the first alternative whose every
   test passes is selected.
3. An alternative is tested top-down, left to right: a variant tag is
   compared before its payload is read, then each payload slot, tuple item or
   record field in order. The first failed test moves on to the next
   alternative, then to the next arm.
4. Guards and bodies follow P1-A: bindings of the selected alternative, then
   the guard once; a false guard continues with the next arm.

Enum let-else evaluates the value once, tests the alternatives the same way,
binds the selected alternative's names into the enclosing scope, and runs
the `else return` when none matches. The `else return` payload sees the
scope as it was before the statement: a name the pattern shadows still
denotes the outer binding there.

### Exhaustiveness

A `match` with a tuple scrutinee or any nested form and no `_` default arm
must be exhaustive. Exhaustiveness is decided by pattern-matrix usefulness
over constructors: the variants of an enum, `Option` or `Result`; the single
constructor of a tuple or record; `N`, `F`, `T`, `S` for `quad`. Integer
domains are treated as infinite, so an integer position is covered only by a
binding or `_`. Guarded arms do not count. The diagnostic names one missing
pattern: "non-exhaustive match for Option(T); missing pattern:
Option::Some(Option::None)", "non-exhaustive match for tuple of 2 items;
missing pattern: (N, N)" or "... missing pattern: Shape::Dot(Point { x: _, y:
_ })". Matches with no nested form keep the 1.2 variant
check and its messages.

### Ownership

Each binding captures the sub-value at its full pattern path (payload slot,
tuple index or record field, composed with the scrutinee's own access path),
with the existing move/borrow rules: a nested move makes a later whole-value
use a partial-move error, a nested `ref` borrows that path.

### Lowering

Nested arms lower to sequential test chains over the existing instructions
(`AdtTag`, `AdtGet`, `TupleGet`, `RecordGet`, `LoadQ`/`LoadI32`/`LoadU32`,
`CmpEq`, the P1-B range compares, `JmpIf`, `Jmp`). No opcode, SemCode
format, verifier, VM or cost-model change. Every match with no nested form
and no tuple scrutinee lowers exactly as before, so programs accepted under
1.2/P1 keep their SemCode bytes.

### Exact SSF-07 transitions (W6-02)

OWNER confirmed decision D3 on 2026-12-23: the W6-01 and W6-02 GOs cover the
SSF-07 reclassification of pinned negative tests for the newly admitted
forms. W6-02 changes no fixture under `examples/qualification/match_surface/`
and no repository `.sm` program that was rejected before changes outcome
except the new `tests/fixtures/w6_02/` positives. One registry entry moves:

| Registry entry (`crates/sm-front/src/language_surface.rs`) | 1.2 | 1.3 |
| --- | --- | --- |
| `control.let_else.adt_pattern` | unsupported, parse reject | current-main-experimental, executable |
| `control.match.nested_pattern` | (new entry) | current-main-experimental, executable |
| `control.match.tuple_scrutinee` | (new entry) | current-main-experimental, executable |

### Rust AST API (`sm-front`)

W6-02 intentionally extends the public AST enums:

| Enum | New variants |
| --- | --- |
| `MatchPattern` | `Tuple(Vec<MatchPattern>)`, `Record(RecordMatchPattern)`, `Bind { name, capture }` |
| `AdtPatternItem` | `Pattern(Box<MatchPattern>)` |
| `Stmt` | `LetElsePattern { pattern, value, else_return }` |

These enums are not `#[non_exhaustive]`, so this is a source-breaking change
for Rust code outside this repository that matches on them exhaustively: such
a `match` stops compiling until it has arms for the new variants. A tool that
does not support the new forms should report them as unsupported in those arms
rather than ignore them. Existing variants keep their names, fields and
meaning, and a program without W6-02 forms parses to the same tree as before.
The crate version, the SemCode format and the live source profile identifier
do not change.

### Evidence

- `tests/w6_02_nested_patterns.rs` and `tests/fixtures/w6_02/`;
- `tests/s2043_language_surface.rs` (registry probes run through the
  pipeline).

## Exact SSF-07 transitions

Fixtures under `examples/qualification/match_surface/` keep their bytes and
directory names; only their classification in
`tests/match_surface_qualification.rs` changes.

| Fixture | 1.2 classification | 1.3 classification |
| --- | --- | --- |
| negative_quad_or_pattern_lowering_rejected | typecheck reject | positive, full pipeline |
| negative_i32_or_pattern_lowering_rejected | typecheck reject | positive, full pipeline |
| negative_u32_or_pattern_lowering_rejected | typecheck reject | positive, full pipeline |
| negative_enum_or_pattern_no_wildcard_lowering_rejected | typecheck reject | positive, full pipeline |
| negative_enum_or_pattern_with_wildcard_lowering_rejected | typecheck reject | positive, full pipeline |
| negative_option_or_pattern_no_wildcard_lowering_rejected | typecheck reject | positive, full pipeline |
| negative_option_or_pattern_with_wildcard_lowering_rejected | typecheck reject | positive, full pipeline |
| negative_result_or_pattern_no_wildcard_lowering_rejected | typecheck reject | positive, full pipeline |
| negative_result_or_pattern_with_wildcard_lowering_rejected | typecheck reject | positive, full pipeline |
| negative_i32_multivalue_range_lowering_rejected | lowering reject | positive, full pipeline |
| negative_i32_exclusive_multivalue_range_lowering_rejected | lowering reject | positive, full pipeline |
| negative_u32_multivalue_range_lowering_rejected | lowering reject | positive, full pipeline |
| negative_i32_exclusive_singleton_range_lowering_rejected | lowering reject | typecheck reject (stays negative) |
| negative_u32_exclusive_singleton_range_lowering_rejected | lowering reject | typecheck reject (stays negative) |

The oversized-bound fixtures stay lowering rejects with unchanged messages.

## Evidence

- `tests/w6_01_pattern_completion.rs` and `tests/fixtures/w6_01/`;
- `tests/match_surface_qualification.rs`;
- `tests/s2043_if_let.rs` (`integer_range_if_let_runs_like_match_under_1_3`);
- the `*_under_1_3` unit tests in `crates/sm-front/src/typecheck.rs` and the
  nested-tuple parser tests in `crates/sm-front/src/parser.rs`.
