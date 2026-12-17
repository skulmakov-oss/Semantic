# Default cost-model and optimization-level migration plan (SEP-W5R / GAP-04)

Status: **proposal for OWNER disposition. Nothing in this plan is active.** The defaults stay
legacy-v1 accounting and the O0 compile.

## Versions

| id | meaning | status |
|---|---|---|
| legacy-v1 | S6 accounting; scalar Map access = 1 Step | default, frozen |
| calibrated-v2 | v1 + calibrated record-key charge | admitted with trusted-compiler (S7) |
| calibrated-v3 | v2 + scalar Map charge | admitted with trusted-compiler (S8) |
| calibrated-v4-effects | v3 + deterministic host-effect latency & per-4KiB payload charges | admitted with trusted-compiler (S12; local opt-in only, not default) |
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

## M2 (SEP-W5T: implemented locally under OWNER GO SEP_W5_S9_RESIDUAL 2026-12-14)
Status: implemented on the local branch (not released). Specification: project_model_v0.md, section "Optional [profile]". Tests: tests/w5t_m2_profile.rs (M2-1..M2-7). The default is unchanged (O0 + legacy-v1), and v2/v3 still need trusted-compiler (M1 is open).

### Original design notes (SEP-W5S G4-6)
An optional `semantic.toml` table selects a package's profile:

    [profile]
    opt = "O1"                    # O0 | O1
    cost_model = "calibrated-v3"  # legacy-v1 | calibrated-v2 | calibrated-v3 | calibrated-v4-effects

- Identity: the profile id is `<opt>+<cost_model>`. It is recorded in artifact provenance,
  and since manifest bytes already feed artifact identity, a profile change is a new identity.
- Precedence: CLI flag > manifest > default (`O0+legacy-v1`).
- Admission: v2/v3 keep requiring the trusted-compiler envelope until M1. A manifest
  never widens admission.
- Rollback: remove the table. Old artifacts are untouched.
- Strictness: unknown keys or values are manifest errors.
- Step-delta evidence (319 programs, 4 profiles, no outcome changes):
  SEP_W5_S9 evidence `gap04/g4_6_step_delta.json`.

## M3 tooling with the gate closed (SEP-W5T G4-8)
`smc migrate profile <root> --to <opt>+<cost-model> [--apply | --rollback | --default]`:
- preview (default) prints the exact block it would append; nothing is written;
- `--apply` appends one canonical `[profile]` block (refused when a profile exists) and
  validates the result with the manifest parser before an atomic replace;
- `--rollback` removes that block only when it is still byte-identical, so the manifest and
  every artifact identity return to their previous bytes; a hand-edited table is refused;
- `--default` is always refused with the gate's three conditions (M1 on an independent host,
  one release cycle after M2 without regressions plus a Step-delta table, OWNER approval).
The tool never changes a default, an envelope or an admission rule: a migrated calibrated
package still needs `--envelope trusted-compiler`. Tests: tests/w5t_m3_migration.rs.

## M1 kit (SEP-W5S G4-7)
A portable second-host calibration kit (cases, harness, reference summary, acceptance
criterion) is in the SEP_W5_S9 evidence `gap04/m1_kit`. Host-1 result on HEAD: i32-map
v3 cost is 84–112 ns per charged Step against 101–115 ns for plain loops. That is parity
within noise, not strict dominance (finding F-G4-5a).
