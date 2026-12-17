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

## calibrated-v4-effects (SEP-W5 / S12-04, G4-5b)

`calibrated-v4-effects` is `calibrated-v3` plus deterministic per-class Step weights and
per-4KiB payload scaling for the 8 admitted application host effects (`sm_runtime_core::HostEffectClass`).
Under `legacy-v1`, `calibrated-v2`, and `calibrated-v3`, all 8 host effects charge `0` extra
Steps (identical to earlier releases; only `max_effect_calls = 1024` and wall clock bounded them).

| `HostEffectClass` | Covered builtins | Base extra Steps (`<= 4096 B`) | Extra per started 4 KiB (`> 4096 B`) |
|---|---|---:|---:|
| `InMemory` | `args_read`, `stdin_read_text`, `time_duration_ms`, `stdout_write` | `260` | `+8` |
| `Stderr` | `stderr_write` | `480` | `+8` |
| `PathInspect` | `path_inspect` | `2,200` | `+16` |
| `FsRead` | `fs_read_text` | `3,200` | `+128` |
| `FsWrite` | `fs_write_text` | `5,200` | `+128` |

Formula (`CostModel::host_effect_steps`, saturating arithmetic, never wraps):
- `base + ((payload_bytes - 1) / 4096) * per_4k` when `payload_bytes > 4096`, else `base`.
- Request payload bytes are `path.len() + text.len()` for `fs_write_text`, `text.len()` for
  `stdout_write`/`stderr_write`, `path.len()` for `path_inspect`/`fs_read_text`, and `0` for
  `args_read`/`stdin_read_text`/`time_duration_ms`. Read effects (`args_read`, `stdin_read_text`,
  `fs_read_text`) charge the deterministic response payload term (`host_effect_payload_steps`)
  upon return if `response.len() > 4096`.

**Charging order & failure semantics:**
1. **Admission:** `--cost-model calibrated-v4-effects` (and `semantic.toml [profile]`) is accepted
   ONLY together with `--envelope trusted-compiler`. `legacy-v1` remains the default; `legacy-v1`,
   `calibrated-v2`, and `calibrated-v3` remain bit-for-bit unchanged.
2. **Manifest/observation denials:** Capability denials (`CapabilityDenied`) and writes before a
   host observation (`InvalidInput`) fail before effect-Step charging and before `effect_calls`
   increment, charging `0` extra effect Steps.
3. **Independent `EffectCalls` & wall-clock quotas:** `max_effect_calls` (`1024`) and wall-clock
   limits remain independently enforced alongside Steps.
4. **Fail-closed pre-adapter charging:** Base + request-payload Steps are charged strictly BEFORE
   invoking the host adapter. If Steps are exhausted, execution fails with `QuotaExceeded { kind: Steps }`
   and no host I/O (e.g., `fs_write_text`) is executed.
5. **Host-adapter refusals:** Once admitted by the manifest, a host-adapter refusal (e.g., reading a
   missing file) IS charged both 1 `effect_calls` unit and the base effect Step charge, preventing
   unmetered host-probing loops.
6. **Determinism:** Charges depend strictly on `HostEffectClass` and deterministic UTF-8 byte
   lengths, never on host clock or OS I/O latency.

**Calibration (host 1 only, release build, 15 seeded paired randomized rounds, seed `2026121704`,
`s12_04_trials_v2/summary.json`):**

Live plain-loop reference on the same run: `214.62 ns/Step` median (CI95 `[197.23, 223.43]`);
S10 plain-loop reference upper bound: `212.22 ns/Step`. All 8 effects at `N=256` and `N=1023`, plus
9 KiB `fs_read_text`/`fs_write_text` payloads (`N=16 -> 256`), stay strictly conservative
(`CI95 upper <= 212.22 ns/Step`):

| workload | legacy-v1 CI95 upper (ns/Step) | v4-effects N=1023 slope median (ns/Step) | v4-effects N=1023 slope CI95 upper (ns/Step) |
|---|---:|---:|---:|
| `args_read` | `2,286.90` | `92.33` | `100.76` |
| `stdin_read_text` | `2,618.13` | `115.24` | `135.71` |
| `time_duration_ms` | `2,795.53` | `99.09` | `106.81` |
| `stdout_write` | `2,730.00` | `103.94` | `113.65` |
| `stderr_write` | `6,174.15` | `137.92` | `142.44` |
| `path_inspect` | `30,523.56` | `149.87` | `158.29` |
| `fs_read_text` (small / 9 KiB) | `44,118.83` | `147.46` / `165.06` | `153.85` / `170.42` |
| `fs_write_text` (small / 9 KiB) | `67,776.30` | `137.58` / `129.62` | `149.74` / `163.20` |

*Disclosure:* `N=1` paired differences (and `N=16` for fast in-memory effects) remain dominated by
OS process-startup jitter (fixed overhead independent of `N`); per-effect marginal slopes
(`N=1 -> 256` and `N=1 -> 1023`, plus `N=16 -> 256` for 9 KiB payloads) measure steady-state effect
cost. Measurements are from host 1 only and do NOT satisfy M1 (independent second physical host);
`calibrated-v4-effects` is local opt-in only, NOT default, and NOT activated.

## What this is not

No speedup is claimed from v2. It changes accounting only, and the execution time of the same
artifact under both models is equal within noise. The measured speedups of W5 come from a
separate change to the dispatch loop, which reuses the resolved function and its dead-operand
map instead of cloning and hashing the function name on every instruction. That change is
measured on identical inputs with identical Step counts (`GAP04_PROFILE_W5.md`).
