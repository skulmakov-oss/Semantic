# Default cost-model and optimization-level migration plan (SEP-W5R / GAP-04)

Status: **proposal for OWNER disposition. Nothing in this plan is active.** The defaults stay
legacy-v1 accounting and the O0 compile.

## Versions

| id | meaning | status |
|---|---|---|
| legacy-v1 | S6 accounting; scalar Map access = 1 Step | default, frozen |
| calibrated-v2 | v1 + calibrated record-key charge | admitted with trusted-compiler (S7) |
| calibrated-v3 | v2 + scalar Map charge | admitted with trusted-compiler (S8) |
| O1 | + available-value elimination | opt-in compile flag |

## Compatibility rules
1. No silent change. A run's model is part of `ExecutionConfig` and every metrics line, and an
   artifact's opt level is part of its bytes and hash. Programs and artifacts that do not opt in
   keep their exact Steps and bytes, pinned by `bytecode_compat`, `w5_cost_model` and the
   63-probe byte-identity check.
2. A version is never edited after admission. Corrections ship as a new id (v2 → v3).

## Proposed steps (each needs a separate OWNER decision)
- **M1 — admit for verified-local:** allow `calibrated-v3` without trusted-compiler. Gate: the
  calibration in `cost_model_v2.md` reproduced on a second host, and the full Q1–Q8/R1
  matrix green under v3.
- **M2 — opt-in default per package:** a manifest field selects `cost_model = "calibrated-v3"`
  and `opt = "O1"`. Metrics and artifacts carry the choice. Old packages are unchanged.
- **M3 — default flip:** new packages default to v3 + O1, and `legacy-v1`/O0 stay selectable
  indefinitely. Gate: one release cycle after M2 with no differential (output or trap)
  regressions on the corpus, plus a published Step-delta table.
- **Rollback:** each step is a default value, not a format change, so rollback means restoring
  the previous default. No artifact needs re-signing.

## Risks recorded
- v3 raises Steps for scalar-map-heavy programs (A05: +8.5k vs v2). Under a flip, programs near
  the quota could cross it. The M3 gate's Step-delta table exists to surface these.
- Timing calibration is host-specific, and run-to-run noise on this host is about ±40% on plain
  loops. The margins (v3 ≤ 88 ns/Step against ≥ 101 plain) are stated against the lowest plain
  measurement.
