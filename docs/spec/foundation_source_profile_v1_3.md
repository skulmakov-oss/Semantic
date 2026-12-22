# Semantic Foundation Source Profile 1.3 (successor candidate)

Status: additive successor candidate to Foundation Source 1.2; pending OWNER acceptance; not published stable
Successor of: `docs/spec/foundation_source_profile_v1.md` (`semantic.foundation.source/1.2`)
Candidate identifier: `semantic.foundation.source/1.3`
Origin: SEP-W6-01 Pattern Completion P1, branch `evo-w6/01-pattern-p1` from `cca75ee3df615dc5958986f8788e7531a99a5dd0`
SemCode relationship: unchanged (`SEMCOD22` revision 23 by default; no opcode, header, verifier, VM, quota or cost-model change)

## Activation state

This document is normative for the three source capabilities below. It does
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

Not part of this candidate: nested tuple patterns in `match` arms, nested
tuple `let` in value-producing blocks and loop bodies, tuple field access,
new Copy semantics, or new reference types.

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
