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

## calibrated-v3 (SEP-W5R / GAP-04)

`calibrated-v3` is `calibrated-v2` plus a charge for **scalar-keyed** Map access
(`map_contains`, `map_get`, `map_set`, `map_remove` on i32/u32/bool/quad/text keys),
which every earlier model charged as the single Step of the instruction:

| model | scalar Map access (extra Steps) |
|---|---|
| legacy-v1, calibrated-v2 | 0 (unchanged) |
| calibrated-v3 | `(height + 2) * ceil(max(key_bytes, 1) / 64)` |

`key_bytes` uses the record-key encoding (5 for i32/u32, 2 for bool/quad, 5 + length for
text). Record-keyed charges are exactly v2's. Admission, reporting and quota enforcement are
those of v2 (`--envelope trusted-compiler`). Under legacy-v1 and v2 no extra charge and no
extra quota check happen, so their Steps are unchanged (pinned by tests).

Calibration (release build, least-squares slope of execution time over charged Steps across
three sizes, median of 9 runs; `gap04/calibration_v3_slopes.json` in the S8 evidence):

| workload | legacy-v1 | calibrated-v2 | calibrated-v3 |
|---|---|---|---|
| plain instructions (run-to-run band) | 103 | 101 | 176 |
| i32-keyed maps, 4k–64k entries | 201 | 340 | **88** |
| 2000-byte equal-prefix text keys, 256–2048 entries | 6 | 11 | 5 |

v1/v2 under-charge scalar maps by 2–3× a plain Step; v3 is at or below the plain-Step cost
on every measured scalar workload, including adversarial comparison cost and map height.
Memory: the peak working set grows by about 210 bytes per entry; every insert costs at least
`height + 3` Steps under v3, so the Step quota also bounds Map memory.

## Qualified profile for the GAP-04 witnesses (SEP-W5R)

`smc compile --opt-level O1` (available-value elimination, below) and, for Map-heavy code,
`--envelope trusted-compiler --cost-model calibrated-v3`, with the **default** 100 000-Step
quota:

| witness | O0 legacy-v1 | O1 legacy-v1 | O1 calibrated-v3 |
|---|---|---|---|
| A01_main (Q8) | 124 446 (exceeds) | **76 332** | 76 332 |
| A05_main | 134 169 (exceeds) | 119 873 (exceeds) | **91 158** |
| A10_ctx_c256 | 113 982 (exceeds) | 112 442 (exceeds) | **25 385** |

The O1 reduction is real work removed, not cheaper accounting: O1 adds an
available-value elimination pass (`sm-ir/src/passes/loadprop.rs`) that removes a `LoadVar`
or a pure instruction whose value is already in a register on every path (forward dataflow,
facts killed by stores and register redefinitions, rewrites confined to single-definition
temporaries used later in the same block). On all 65 compiling SAPA probes the O1 artifact
gives identical output, outcome and errors and never more Steps than O0 (2 545 286 → 2 453 106
Steps in total). O0 artifacts are byte-identical to S7.

## What this is not

No speedup is claimed from v2. It changes accounting only, and the execution time of the same
artifact under both models is equal within noise. The measured speedups of W5 come from a
separate change to the dispatch loop, which reuses the resolved function and its dead-operand
map instead of cloning and hashing the function name on every instruction. That change is
measured on identical inputs with identical Step counts (`GAP04_PROFILE_W5.md`).
