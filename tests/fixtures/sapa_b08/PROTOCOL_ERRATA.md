# Errata to `PROTOCOL.md`

`PROTOCOL.md` stays frozen as committed in `ee943e8c5db2f8f20ca7f03faa2a8d6302f44f98`. Corrections are
recorded here and never written into it.

## E1 (2026-12-27): shortened SHA-256 of `original/daix_benchmarks.json`

- **Where:** `PROTOCOL.md` line 48, section 3.
- **Wrong text:** `` `original/daix_benchmarks.json` (SHA-256 `b20f3c9c…2dd4f91e9f8c9d`, listed in the manifest) ``.
  The tail `2dd4f91e9f8c9d` is not the tail of that file's hash, and no file under
  `tests/fixtures/sapa_b08/` has a SHA-256 ending in it, nor does any line of
  `original/STUDY_MANIFEST.subset` or `original/s8/SHA256SUMS.subset` (searched with `sha256sum` and
  `grep`). Its last 13 characters, `dd4f91e9f8c9d`, are the last 13 characters of the SHA-256 of
  `original/B08/B08_bug1_quad_bool_coercion.rs` on line 35 (`…248dd4f91e9f8c9d`); the 14th character
  from the end differs (`2` against `8`). That points to a copying slip from line 35, but how the slip
  arose is not established.
- **Correct value:** `b20f3c9c2c555dabcbfd4d5511ace656d604e6f973634012f3eb5c5904dd2707`.
- **How it was checked:** `sha256sum tests/fixtures/sapa_b08/original/daix_benchmarks.json` gives the
  correct value, and `original/STUDY_MANIFEST.subset` lists the same value for `raw/daix_benchmarks.json`.
  The file is byte-identical to start commit `c7c07387` (`original/` tree
  `c0e06f2335a7515971216e79d50e9cad74731996`).
- **Effect:** none on inputs, run or scores. The protocol used the file as stored and never checked it
  against the shortened text; the scoring packet was built from the same bytes; `RESULTS.md`, both
  scoring sheets and `run_ee943e8c/` do not change.

## Check of every other hash in `PROTOCOL.md`

Every hash or hash prefix in `PROTOCOL.md` was compared with the file or object it names, on
2026-12-27 and again on 2026-12-29, with `sha256sum`, `git rev-parse` and `rustc -vV`:

| Line | Value in `PROTOCOL.md` | Names | Result |
|---:|---|---|---|
| 34 | `76a18488…3871ec7e` (full) | `tests/fixtures/sapa_daix/daix/B08/B08_bug1_quad_bool_coercion.sm` | matches |
| 35 | `2df6f40b…1e9f8c9d` (full) | `original/B08/B08_bug1_quad_bool_coercion.rs` | matches |
| 36 | `d10527f8…520003ef` (full) | `original/B08/B08_bug1_quad_bool_coercion.py` | matches |
| 37 | `0c957a58…6e837411` (full) | `tests/fixtures/sapa_daix/daix/B08/B08_bug2_missing_enum_arm.sm` | matches |
| 38 | `b4aaebe6…35648d3a` (full) | `original/B08/B08_bug2_missing_enum_arm.rs` | matches |
| 39 | `19e4d3a5…d4e4e08c` (full) | `original/B08/B08_bug2_missing_enum_arm.py` | matches |
| 40 | `d88094a9…e16955c5` (full) | `tests/fixtures/sapa_daix/daix/B08/B08_bug3_oob_index.sm` | matches |
| 41 | `c5c1cac5…b59e6a1c` (full) | `original/B08/B08_bug3_oob_index.rs` | matches |
| 42 | `f6c2236a…bfd390bf` (full) | `original/B08/B08_bug3_oob_index.py` | matches |
| 43 | `ed915982…e43a78c3` (full) | `tests/fixtures/sapa_daix/daix/B08/B08_bug4_type_mismatch_call.sm` | matches |
| 44 | `d09a74c3…978ae38a` (full) | `original/B08/B08_bug4_type_mismatch_call.rs` | matches |
| 45 | `673d1a06…3f13727f` (full) | `original/B08/B08_bug4_type_mismatch_call.py` | matches |
| 48 | `b20f3c9c…2dd4f91e9f8c9d` (shortened) | `original/daix_benchmarks.json` | **wrong tail**, erratum E1 |
| 50 | `877d157f…90365124` (full) | `original/run_daix_benchmarks.py` | matches |
| 72 | `c7c07387` (commit prefix) | start commit `c7c07387f483f76ef98454e66e026afa1dd8271a` | matches |
| 83 | `f9db74b6` (commit prefix) | `f9db74b63825f68233db1b9a9e872d140092ea53` | matches |
| 84 | `8bab26f4f` (commit prefix) | rustc 1.97.1 `commit-hash: 8bab26f4f68e0e26f0bb7960be334d5b520ea452` | matches |

The full values on lines 34-45 and 50 were compared in full; the table abbreviates them only for
width. `SCORING_RULES.md` contains no hashes. The seed `20262141` on line 132 is not a hash.
