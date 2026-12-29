# O0 artifacts of the fixed compiler on `main` (new cohort)

Recorded 2026-12-29. `main` moved on 2026-12-29 from `ccb73432` to `79e6c69d` (#2154, squash of
`dd12d966`, tree `48afaa7a`), which changes `crates/sm-ir/src/legacy_lowering.rs` so that an
unsuffixed literal on the left of a binary operator is evaluated before its peer again. This
directory is kept apart from `../o0_causes/` (old cohort): its numbers are **not** part of the
#2139 verdict, which stays measured against old `main` `ccb73432` (36 identical, 21 differ of
57 that compile at `f9db74b6`).

Script: `../o0_identity/o0_identity.py`, revision R1, 78 pinned probes. Builds: `BUILD.json`.
No binary is committed. The `smc` of `79e6c69d` was built twice (incrementally and from an
empty target directory); both builds give SHA-256 `ec01bde6…`.

| File | Comparison | identical | differs | baseline does not compile, candidate does | neither compiles |
|---|---|---:|---:|---:|---:|
| `repeat_fixedmain.json` | fixed main, compiled twice | 66 | 0 | 0 | 12 |
| `cmp_base_fixedmain.json` | base `f9db74b6` → fixed main | 37 | 20 | 9 | 12 |
| `cmp_s8_fixedmain.json` | S8 `1f47c91b` → fixed main | 62 | 3 | 1 | 12 |
| `cmp_oldmain_fixedmain.json` | old main `ccb73432` → fixed main | 63 | 3 | 0 | 12 |
| `cmp_pre76218237_fixedmain.json` | `9fd8f4cb` (parent of `76218237`) → fixed main | 63 | 0 | 3 | 12 |

Every run exited 0 with `ok: true`.

- The three probes that differ between old and fixed `main` are `A01_main`, `A01_neg_false_law`
  and `A09_quota_frames`: exactly the probes that `76218237` changed.
- Against `9fd8f4cb`, the commit before `76218237`, every probe that compiles on both sides is
  byte-identical. The fixed compiler therefore emits, for these 78 probes, the operand order that
  `76218237` replaced.
- Against base `f9db74b6`, `A09_quota_frames` is identical again; the 20 that still differ are
  the 20 probes of `ca4551a7` (range-loop lowering, `../o0_causes/README.md`).
