# Versioned Step cost model (SEP-W5 / GAP-04)

Status: delivered. Code: `sm_runtime_core::CostModel` and `ExecutionConfig::cost_model`, plus the
structural-Map charge in `sm-vm` (`eval_map_builtin`). CLI: `--cost-model` on `smc run`/`run-smc`.
Tests: `tests/w5_cost_model.rs` and the `cost_model_tests` in `sm-runtime-core`.

## Contract

| model | structural (record-keyed) Map access | everything else |
|---|---|---|
| `legacy-v1` (default) | `size * (height + 2)` Steps | unchanged |
| `calibrated-v2` | `(height + 2) * (2 + ceil(size / 64))` Steps | identical to legacy-v1 |

`size` is the encoded key size in bytes, which `record_map_key_size` computes unchanged: type name,
5 bytes per i32/u32, 2 per bool/quad, and 5 plus the length for text, up to 16 KiB. `height` is the
AVL height. Both formulas saturate and never wrap.

* **Default and legacy preservation.** With no flag, a run uses `legacy-v1`. The Steps of every
  program are identical to the S6 runtime; this is pinned by A10_ctx_c256 = 113 982 Steps.
  Artifacts and the SemCode format are unchanged, and no quota default changed.
* **Explicit admission.** `--cost-model calibrated-v2` is accepted only together with
  `--envelope trusted-compiler`, the same admission rule as `--max-steps`. Unknown and duplicate
  values are errors. The model is part of `ExecutionConfig` and appears in every
  `semantic.run.metrics/0.1` line as `"cost_model"`, so no run is accounted under a model it did
  not declare.
* **Quotas stay enforced.** Every limit applies unchanged under v2. The tests pin the exact
  boundary: the run passes at max-steps equal to its v2 Steps and fails one below. They also show
  that legacy-v1 does not silently receive the v2 charge.
* **Semantics.** Only the Step counter differs. Output, traps and other counters are identical,
  as the differential tests check.

## Calibration (release build, this host, `gap04/` in the W5 evidence)

The unit is the host time of one plain instruction Step. Each value below is the slope of
execution time over charged Steps, taken across 3–4 problem sizes with the median of 9 runs.
A charge is **conservative** when a workload's ns per charged Step is at or below the
plain-instruction value.

| workload | legacy-v1 ns/Step | calibrated-v2 ns/Step |
|---|---|---|
| plain instructions (`empty` loop) | 122.6 | 120.8 |
| record keys `CK{text,i32}`, maps of 2k–16k entries | 11.6 | 56.3 |
| adversarial keys: 7 × 2000-byte equal-prefix text + i32 (≈14 KB) | 0.1 | 6.8 |
| i32-keyed maps (charge identical in both models) | 346.7 | 188 |

Legacy-v1 over-charges record keys about 10× and adversarial keys about 1000× relative to a
plain Step. Calibrated-v2 stays conservative by about 2× on typical keys and about 18× on
adversarial keys.

A v2 variant with one Step per comparison was measured first and rejected: it came out at
79–113 ns/Step on 16k-entry maps, which is break-even rather than conservative.

Finding outside this change: scalar-keyed Map access is already charged less than a plain
instruction per unit of host work (188–347 ns/Step) in both models. That pre-existing gap is
recorded and was not altered here.

## What this is not

No speedup is claimed from v2. It changes accounting only, and the execution time of the same
artifact under both models is equal within noise. The measured speedups of W5 come from a
separate change to the dispatch loop, which reuses the resolved function and its dead-operand
map instead of cloning and hashing the function name on every instruction. That change is
measured on identical inputs with identical Step counts (`GAP04_PROFILE_W5.md`).
