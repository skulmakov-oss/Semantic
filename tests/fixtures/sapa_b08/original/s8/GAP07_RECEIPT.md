# GAP-07 receipt — static contracts (SEP-W5R, 2026-12-13)

Branch evo-w5r/residual: stage A e369fe89, stage B ab835f44, stage C 87a8405c.
Status: **delivered with explicit residual obligations, awaiting OWNER disposition** (not self-closed).

## Closure matrix (audit/RESIDUAL_AUDIT_S7.md)

| id | acceptance | status | evidence |
|---|---|---|---|
| R7.1 | every Assert site is an obligation with origin | **met** | AssertOrigin on every IrInstr::Assert (10 emission sites); `s` lines list function, pc, kind, clause; stage A receipt |
| R7.2 | original A01 / A01_neg / compose decided without rewriting | **met** for the originals (program scope executes records, Sequence, closures, Option, quad builtins); A01_main: 17/17 proved under the explicit 200k profile, limit-quota under 100k; A01_neg refuted at its own assert; compose proved | tests/w5r_scp2.rs original_a01_witnesses_are_decided_without_rewriting |
| R7.3 | bit-precise symbolic decision over full i32/u32, VM-validated counterexamples | **met** for bool/i32/u32/quad/tuple/record/Option/Result/user enums, inlined calls, bounded paths; P06a bounded_add refuted (1073741824, 2147483647) | sat.rs, contract_symbolic.rs; STAGE_B_RECEIPT.md |
| R7.4 | certificate binds source, artifact, site, property, profile, calculus; independent checkers | **met**: source sha, artifact sha (re-compiled), s-lines, profile line, eval/sym limits, proofs sha; VM re-execution for eval proofs; RUP checker + re-encoder for sym-sat proofs | check_certificate; adversarial tests (forged, stale, re-profiled, dropped sites, gutted RUP, relabelled refutation, missing side file) |
| R7.5 | proof-authorized elision under a versioned contract; identical traps/effects/Steps; admission re-checks | **met** (opt-in): semantic.assert-elision/1, contracts-run re-checks the certificate, elided ASSERT still charged; 63/63 analysable probes identical result and Steps under --check-equivalence | spec §7; probe_sweep/sweep_c5.json |
| R7.6 | precise calculus, per-rule soundness, differential/adversarial tests | **met**: docs/spec/static_contracts_v2.md §1–4, 3b, 7; differential VM-vs-symbolic grids (10 functions, verdict counts pinned); adversarial certificate tests | contract_symbolic::tests, contract_proof::tests, tests/w5r_scp2.rs (8) |
| R7.7 | every Unknown carries a reason class; receipts list them | **met**: limit-quota / limit-domain / limit-work / limit-paths / limit-unroll / limit-depth / limit-solver / limit-queries / input-dependent / unsupported-op <name> / encoder-disagreement | probe_sweep/residual_unknowns.json (below) |

## Sweep over the 78 original probes (debug smc at 87a8405c)
- 63 analysable; the other 15 do not compile at all in S7's own record (no main / intentional negative probes): identical set.
- 63/63 certificates VALID; 63/63 elision equivalence (identical result and Steps).
- Program scope: 160 proved, 2 refuted (A01_neg_false_law, P06b — exactly the two assertion-trap runs), 35 unknown (limit-quota).
- Function scope: 1 proved, 2 refuted, 21 unknown.
- 0 disagreements with recorded run outcomes.

## Residual obligations (genuine, not hidden) — OWNER decision requested
| id | what | witnesses | nature |
|---|---|---|---|
| RO-07-1 | fn-scope reasoning over unbounded Sequence / Text / Map (and recursion through them) | A02_main, A04_main, A05_main, A06_main, A07_dsl_main, A08_main, B02, P01b | needs an inductive / length-abstraction theory; bit-blasting cannot prove "for all lengths". Program scope decides their closed runs. |
| RO-07-2 | program-scope limit-quota under the 100k profile | A05_main, A10_ctx_c256 (GAP-04 targets), A09_quota_frames (intentional quota probe), A01_main (decided at 200k) | resource limit, linked to GAP-04 |
| RO-07-3 | non-linear 32-bit identities exceed the solver budget | stageA/law_safe_div.sm | budget raise is an OWNER call |
| RO-07-4 | wide ints (i8/i16/i64/u8/u16/u64), F64/Fx, closures as parameters: unmodelled in sym-sat (-> unknown) | none of the 78 probes hit them | missing implementation; sound (unknown) |
| RO-07-5 | eval-enum fn proofs do not authorize elision | — | conservative: hidden VM state (PRNG) not yet excluded |

## Negative results kept
- First symbolic run unbounded (10 min, stopped); query budget added.
- clamp unprovable before structural hashing.
- Stage-A harness attempt runs/w5r_A_ck (exit inside step) kept.
