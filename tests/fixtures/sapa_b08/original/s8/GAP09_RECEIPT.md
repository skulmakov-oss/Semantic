# GAP-09 receipt — metaprogramming residual (SEP-W5R)

Branch evo-w5r/residual, base 87a8405c (GAP-07 closed), HEAD 88cdf9983a8bfb0ff4f6406c19f0ef2fac629a4c.
Status: **implemented, awaiting OWNER disposition** (no self-approval).

## Commits
- 88cdf99 GAP-09 R9.6: runtime reflection over admitted types (derive(Reflect))
- c16519f GAP-09 R9.7: record-shaped schemas are nominal record types
- a0a94cc GAP-09 R9.3: macro_rules! with ordered arms, fragments, repetitions, hygiene and item macros
- 02d30a1 GAP-09 R9.1/R9.2: user-defined derives as typed, pure, bounded transformers
- d64a933 GAP-09 R9.4/R9.5: staged consts (text, aggregates) evaluated in the VM at compile time; consts in contracts

## Closure matrix (residual list of S7 gap09/PHASE2_RECEIPT.md)
| Row | Capability | Delivered | Evidence |
|---|---|---|---|
| R9.1 | user-defined derives | `derive_macro Name = fn;` over the typed `DeriveItem` carrier; generated code parsed and type-checked like user code | 02d30a1d; w5r_meta::user_derives_run_typed_pure_bounded_transformers; spec §1c |
| R9.2 | typed, pure, bounded procedural transformation | transformers are Semantic functions run in the VM as staged consts: no host, any print is an error, Step quota, 1 MiB output, no nested derive_macro | same; effect/loop/badcode/collision/nested witnesses |
| R9.3 | pattern and item macros | `macro_rules!`: ordered arms, expr/ident/ty/tt/literal fragments, `$( ) sep *\|+\|?` repetitions, recursion, expression hygiene, item position (may carry derive) | a0a94cc1; w5r_meta::macro_rules_arms_repetitions_hygiene_and_items; spec §1d |
| R9.4 | text and aggregate consts | non-scalar consts staged and evaluated once in the VM on the artifact, materialized as literals | d64a9330; w5r_meta::text_and_aggregate_consts_are_evaluated_at_compile_time; spec §1b |
| R9.5 | consts in contracts | consts substituted in requires/ensures/invariant; param shadowing fixed (S7 bug) | d64a9330; w5r_meta::consts_in_contract_clauses_and_lexical_shadowing |
| R9.6 | runtime reflection | `derive(Reflect)`: `T_reflect` (run-time variant/members/values), `T_field` (run-time name lookup); explicit admission; ordinary-code resource accounting | 88cdf998; w5r_meta::runtime_reflection_is_admitted_typed_and_ordinary_code; spec §1f |
| R9.7 | schema-as-type | record-shaped schemas are nominal record types (fields in order); tagged unions are not types | c16519f9; w5r_meta::record_schemas_are_nominal_record_types; spec §1e |

## Invariants kept
- Hygiene: expression macros rename template binders (`#rK`), arguments keep caller meaning; generated items collide loudly (`duplicate function`), never shadow.
- Determinism: every new feature has a same-input/same-output test (expansion and artifact bytes).
- Bounds: MAX_MACRO_EXPANSIONS 4096, MAX_EXPANDED_TOKENS 2^20, MAX_MATCH_STEPS 100000, MAX_DERIVED_BYTES 1 MiB, VM Step quota for consts/transformers.
- No host effects: compile-time evaluation runs with UnavailableVmHost; any observable effect fails compilation.
- Compatibility: after each commit, all 63 originally compiling probes produce byte-identical artifacts to S7.

## A07/A08 re-evaluation (gap09/a07_a08_reeval.json, all outputs stable across runs)
| Probe | S7 | Now |
|---|---|---|
| A07_dsl_main | ok | ok (A07_DSL_OK) |
| A07_neg_macro | undefined (rejected) | compiles and runs (R9.3) |
| A07_neg_schema_as_type | undefined (rejected) | compiles and runs (R9.7) |
| A07_neg_priv_escalation | capability denied | still denied (no escalation); final remeasure uses the S7 manifest harness |
| A07_neg_compound_unit | undefined | rejected: unit algebra `f64[m/s]`, outside GAP-09 (type-system item, reported separately) |
| A08_flat / A08_main | ok | ok, identical output |
| A08_meaning / A08_model | undefined | import-only modules (no main), unchanged |

## Residual observations (not hidden)
- RO-09-1: diagnostics inside user-derive generated code carry no derive provenance (position 0); `smc expand` shows the code.
- RO-09-2: `smc expand` output containing hygiene-renamed names (`x#m1`, `t#r1`) is a view, not re-parseable source; expansion stability is established as determinism, not as a re-expansion fixed point.
- RO-09-3: user-derive carriers give member types as text, not a structured type AST.
- RO-09-4: reflection requires `derive(Reflect)` admission; generic types are not reflectable; members need Show.
- RO-09-5: tagged-union schemas are not types.
- RO-09-6: A07_neg_compound_unit (compound unit algebra) is outside GAP-09.
