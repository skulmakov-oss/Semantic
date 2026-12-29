# A09: observable operand order under quotas, old and fixed compilers

Recorded 2026-12-29. Question (FIX R1, Finding 3): did the operand-order change in
`A09_quota_frames` change observable evaluation order, and does the compiler on `main` after
#2154 (`79e6c69d`) still do so?

Specification: `docs/spec/source_semantics.md` (lines 198-212 at `79e6c69d`): "binary expressions
evaluate the left operand before the right operand". No other document found allows a
reordering (`compiler_int_widths_rev32_v0.md`, `cost_model_v2.md`, `vm.md` were read). Step
reductions at O1 are specified in `cost_model_v2.md` lines 99-105 (O1 available-value
elimination, `sm-ir/src/passes/loadprop.rs`).

## Method

`a09_order.py` compiles each program in `programs/` at O0 and O1 with five compilers and runs
every artifact on one VM, the `smc` of `79e6c69d` (VM, runtime, emitter and verifier code are
unchanged between `ccb73432` and `79e6c69d`). Each artifact runs once without a quota flag and
under `--max-steps` 1..200, `--max-frames` 1..8 and `--max-calls` 1..8 (`--profile pure`,
`--envelope trusted-compiler`). Results: `a09.json` (exit 0, `ok: true`). Builds: `BUILDS.json`.

Compilers: `base` `f9db74b6`; `pre76218237` `9fd8f4cb`; `at76218237` `76218237`; `oldmain`
`ccb73432`; `fixedmain` `79e6c69d`.

## Steps quota: smallest limit at which the run reaches the trap

Below that limit the outcome is `quota exceeded: Steps`; from it on, `runtime trap:
DivisionByZero`. Without a quota flag every artifact ends in `DivisionByZero`.

| Program (`let x = …`) | Opt | base | pre76218237 | at76218237 | oldmain | fixedmain |
|---|---|---:|---:|---:|---:|---:|
| `1 + div(1, zero)` | O0 | 11 | 11 | 10 | 10 | 11 |
| `1 + div(1, zero)` | O1 | 11 | 11 | 10 | 7 | 8 |
| `div(1, zero) + 1` | O0 | 10 | 10 | 10 | 10 | 10 |
| `div(1, zero) + 1` | O1 | 10 | 10 | 10 | 7 | 7 |
| `1 - div(1, zero)` | O0 | 11 | 11 | 10 | 10 | 11 |
| `1 - div(1, zero)` | O1 | 11 | 11 | 10 | 7 | 8 |
| `2 * div(1, zero)` | O0 | 11 | 11 | 10 | 10 | 11 |
| `2 * div(1, zero)` | O1 | 11 | 11 | 10 | 7 | 8 |
| `1 < div(1, zero)` | O0 | 11 | 11 | 10 | 10 | 11 |
| `1 < div(1, zero)` | O1 | 11 | 11 | 10 | 7 | 8 |
| `1 == div(1, zero)` | O0 | 11 | 11 | 10 | 10 | 11 |
| `1 == div(1, zero)` | O1 | 11 | 11 | 10 | 7 | 8 |
| `-5 + div(1, zero)` | O0 | 13 | 13 | 10 | 10 | 13 |
| `-5 + div(1, zero)` | O1 | 13 | 13 | 10 | 7 | 10 |
| `1 + (2 + div(1, zero))` | O0 | 12 | 12 | 10 | 10 | 12 |
| `1 + (2 + div(1, zero))` | O1 | 12 | 12 | 10 | 7 | 9 |
| `div(1, zero) + deep(6)` | O0 | 10 | 10 | 10 | 10 | 10 |
| `div(1, zero) + deep(6)` | O1 | 10 | 10 | 10 | 7 | 7 |
| `deep(6) + div(1, zero)` | O0 | 103 | 103 | 103 | 103 | 103 |
| `deep(6) + div(1, zero)` | O1 | 97 | 97 | 97 | 81 | 81 |

The case named in FIX R1, `1 + div(1, zero)` at O0 with `--max-steps 10`: base, `9fd8f4cb` and
fixed `main` give `quota exceeded: Steps limit=10 used=11`; `76218237` and old `main` give
`runtime trap: DivisionByZero`.

## Frames and Calls quotas

For each program the Frames and Calls sweeps give the same outcome sequence with every compiler
at O0 and O1:

- every program whose left operand traps or is a literal stops on the Frames quota at 1 frame and
  traps from 2 frames; under any Calls quota from 1 it traps;
- `deep(6) + div(1, zero)` stops on the Frames quota below 8 frames and on the Calls quota below
  8 calls, and traps from 8: the left call runs to completion before the right operand traps.

## Reading

- **Old compiler (`76218237` and old `main`).** With a literal on the left, the run reaches the
  trap one Step earlier than base (two for the nested case, three for `-5`), and at exactly that
  limit the outcome changes from a quota stop to a trap. The left operand's evaluation was moved
  after the right operand's call: an observable change of evaluation order that
  `source_semantics.md` does not allow. It was reported on 2026-12-27 and stopped this round.
- **Fixed `main` at O0.** Thresholds and outcomes equal base for every program. Artifacts are
  byte-identical to base except `-5 + div(1, zero)`, whose registers are renumbered with the same
  instruction order (`smc disasm`), as the #2154 register-budget change does.
- **Fixed `main` at O1.** Every threshold is base minus 3 (or minus 16 for `deep(6) + …`),
  including the programs with no literal on the left. `o1_attribution.json` puts that change on
  `3a1e36f4` ("GAP-04: O1 available-value elimination"): its O1 artifacts are byte-identical to
  old `main`'s, its parent `88cdf998` gives base's thresholds. `cost_model_v2.md` documents that
  pass as removing loads whose value is already in a register. With a literal on the left, fixed
  `main` reaches the trap 1, 2 or 3 Steps later than with the literal on the right, which is the
  cost of evaluating the left operand first.
- **No other defect found.** The fixed compiler keeps left-before-right at O0 and O1 for every
  program here, under Steps, Frames and Calls quotas and without one.

`at3a1e36f4` and `pre3a1e36f4` were built with `--offline` instead of `--locked` because their
`Cargo.lock` lacks entries that `75196189` added; the `3a1e36f4` binary is byte-identical to the
`--locked` build of `75196189` (`BUILDS.json`).
