# S8 — SEP-W5 residual closure matrix (OWNER GO 2026-12-13)

Final HEAD 1f47c91b91fe43cacad7f1f0540e491c00899248 on evo-w5r/residual. The frozen main f9db74b6 is untouched, and S7 and earlier seals are unmodified.
**No gap is self-closed. Each row awaits OWNER disposition. W6 has not started.**

| Gap | Delivered | Status | Receipt |
|---|---|---|---|
| GAP-07 static contracts | scp-2 calculus (A), sym-sat bit-precise method with RUP proofs (B), proof-authorized assert elision (C) | delivered with residual obligations | gap07/GAP07_RECEIPT.md |
| GAP-09 metaprogramming | R9.1–R9.7: user derives, macro_rules!, staged consts, consts in contracts, Reflect, schemas as record types | delivered; residual observations RO-09-1..6 | gap09/GAP09_RECEIPT.md |
| GAP-04 cost/quota | O1 available-value elimination (A01 124 446 → 76 332); calibrated-v3 scalar Map charge; adversarial calibration; qualified profile puts A01/A05/A10c256 under the default 100k; migration plan (proposal); VM move-plan soundness fix | delivered for the qualified profile; the defaults stay frozen by design | gap04/GAP04_RECEIPT.md |

## Integrated verification on the final HEAD
| Check | Result | Evidence |
|---|---|---|
| Q1 targeted (+ w5r_meta, w5r_scp2, w5r_gap04) | pass | runs/q_final/Q1_targeted.log |
| Q2 libs | pass | Q2_libs.log |
| Q3 workspace all-targets | pass | Q3_workspace.log |
| Q4 doctests | pass | Q4_doctests.log |
| Q5/Q6 clippy (-D warnings, all features) | pass | Q5/Q6 logs |
| Q7 no_std | pass | Q7_nostd.log |
| Q8 FullPreflight (junction removed, target intact) | pass | Q8_fullpreflight.log |
| R1 release smc/svm | pass; smc sha256 25156a82af2c2d9cccb0e6069aeb4108005ba4f24c08e76e01de6c2b17657025 | R1 log |
| 78-probe remeasure | 76 identical to S7; 2 changed by design (A07_neg_macro, A07_neg_schema_as_type now accepted, via GAP-09 R9.3/R9.7) | harness/archive/candidate, remeasure_vs_s7.json |
| O0 artifact identity | 63/63 byte-identical to S7 | gap04/o0_identity_final.json |
| O0/O1 differential | identical outcome/output/errors; Steps never higher | gap04/final_differential.json |
| Failed attempts kept | attempt 1 (7519618), attempt 2 (1dcc1ec) | runs/q_final_attempt* |

## Open items for OWNER
1. Disposition of GAP-07, GAP-09 and GAP-04 (each receipt lists its residuals).
2. GAP-04 migration steps M1–M3 (docs/spec/cost_model_migration_plan.md). Nothing has been activated.
3. Observation: GAP-07 R7.2 proved A01_main under an explicit 200k profile. Under O1 the same witness runs in 76 332 Steps, so a 100k scp-2 certificate at O1 is now plausible. This has not been run.
