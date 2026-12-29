# GAP-04 receipt — genuine cost and quota (SEP-W5R)

Commit 3a1e36f43772e23927d8b2dbd28f8aacaf45c99a on evo-w5r/residual. Status: **implemented, awaiting OWNER disposition**. Not marked closed, and no move to W6.

## Rows
| Row | Requirement | Result | Evidence |
|---|---|---|---|
| R4.1 | A01/Q8 genuine cost via algorithm/dispatch/IR | O1 available-value elimination: 124 446 → **76 332** Steps, from fewer executed instructions (LoadVar was 38% of the mix). Exact behavior: 65/65 compiling probes give identical outcome/output/errors at O1, and none charges more Steps | gap04/meas, gap04/o0_o1_differential.json, gap04/final_differential.json, tests/w5r_gap04.rs |
| R4.2 | scalar Map undercharge | `calibrated-v3` charges scalar access `(h+2)·ceil(bytes/64)`. v1/v2 unchanged | crates/sm-runtime-core, sm-vm charge_scalar_map_access, tests/w5_cost_model.rs |
| R4.3 | adversarial validation (key shapes, comparison, size/height, memory, host work) | i32 maps 4k–64k: 88 ns/charged Step under v3 (v1 201, v2 340, plain ≥ 101). 2 KB equal-prefix text keys: 5. Memory ≈ 210 B/entry, bounded by ≥ h+3 Steps per insert. Record keys: S7 calibration of v2 is unchanged in v3 | gap04/calibration_v3_slopes.json, gap04/micro2*, docs/spec/cost_model_v2.md |
| R4.4 | A05, A10c256, A01-Q8 within 100k, no quota raise or undercharge | qualified profile O1 (+ calibrated-v3 for Map work): A01 76 332, A05 91 158, A10 25 385, all ok under the default 100k | gap04/witness_steps.json, tests/w5r_gap04.rs |
| R4.5 | versioned default-migration plan, no silent legacy change | docs/spec/cost_model_migration_plan.md (M1–M3, gates, rollback); defaults untouched; 63/63 O0 artifacts byte-identical | docs, final_differential.json |

## Honest limits
- The witnesses fit only in the **qualified profile** (opt-in O1, plus the admitted calibrated-v3 for Map work). Under the frozen defaults (O0, legacy-v1) all three still exceed, by design. Changing the defaults is M3 of the migration plan and needs an OWNER decision.
- A05 fits only with calibrated-v3 (O1 legacy: 119 873). Its Map work is over-charged by legacy-v1, as S7 measured.
- Timing calibration comes from one host, with about ±40% run-to-run noise on plain loops. The stated margins use the lowest plain measurement. M1 requires a second host.
- Observation-mode output was compared for all pairs that complete. Application-mode runs do not print, so outcome, steps and errors were compared there.

## Addendum — regressions found by the integrated matrix, and their fixes
Integrated q_final attempt 1 (7519618) and attempt 2 (1dcc1ec) failed. Both logs are kept as `runs/q_final_attempt1_7519618` and `runs/q_final_attempt2_1dcc1ec`. All failures were real and all are fixed (1dcc1ec, 1f47c91):
- **VM move-plan unsoundness (soundness fix).** The pattern move planners in sm-vm (STORE_VAR source, SEQUENCE_PUSH/POP operand) assumed a moved register is never read again. O1 register reuse then read a moved-out register: shf_v1_evidence at O1 failed closed with "read uninitialized reg r47", with no wrong output. A planned move is now kept only when CFG liveness proves the register dead. The plain-lowering plans are unchanged (63/63 O0 artifacts identical; Steps unchanged). This makes the VM sound for any verified bytecode that reuses registers.
- **Layering.** GAP-09 R9.4 had made sm-ir depend on sm-vm, which dependency_boundaries forbids. This is inverted now: sm-ir defines `StagedValue` and `CompileTimeEvaluator`, and smc-cli installs the VM-backed evaluator.
- **Fixtures.** The ctf_e1 `ir_hash` changed because IR Debug gained the GAP-07 `origin` field; `semcode_hash` is unchanged. The s15c1 VM-decoding fixture changed in its O1 sections only, and sm-verify's equivalence test is green. The public API snapshot was updated, and fmt was fixed (smc-cli).
- **Lesson.** The per-checkpoint test list missed workspace-level boundary and fixture tests. Only the full Q3 run caught them.

## Final evidence (HEAD 1f47c91b91fe43cacad7f1f0540e491c00899248)
- witness_final.json (release smc sha256 25156a82af2c2d9cccb0e6069aeb4108005ba4f24c08e76e01de6c2b17657025): A01 O1 legacy-v1 76 332 ok; A05 O1 calibrated-v3 91 158 ok; A10_ctx_c256 O1 calibrated-v3 25 385 ok. max_steps = 100 000 (default) for each.
- o0_identity_final.json: 63/63 O0 artifacts byte-identical to S7.
