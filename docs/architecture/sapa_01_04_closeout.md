# SAPA-01..04 closeout: S8 commit map, landing evidence and criteria

Status: closeout record for #2138, #2139, #2140 and #2141 (umbrella #2136). Branch
`sapa/02-closeout-b08`, base `main` at `ccb73432e71aded48af26a265822ab723fdc7759`. This document
records what can be checked in this repository; it closes no issue and changes no checkbox.

Fix round R1 (2026-12-29) adds section 7a and the erratum `tests/fixtures/sapa_b08/PROTOCOL_ERRATA.md`
(dated 2026-12-27). Since then `main` has moved to `79e6c69de6dcad7e02d09026820ed03f983d3104`
(#2154). This branch is not rebased: every verdict below is measured against `ccb73432`, and the
compiler of `79e6c69d` is compared separately (section 7a.4).

#2138 asks for the map under `reports/`. The active Harness forbids `reports/**`, so it lives
here under `docs/architecture/`.

## 1. How the delivery differs from the plan

#2138 planned a series of reviewable draft PRs, one or more per gap, rebased onto `main` in
dependency order. That is not what happened. All 67 S8 commits (`f9db74b6..1f47c91b`) and 38
later commits reached `main` through **one** PR, #2137, merged as the single squash commit
`0f5228e483bdeaef367d591f9080e481a85e0d82` (PR head `f06fc3e6`, base `f9db74b6`, 105 commits).
Two later PRs built on it: #2147 (SEP-W6-02, squash `b83a041f`) and #2152 (SAPA-01 witness
pins, squash `ccb73432`). No per-gap PR series and no PR plan exist, and none is invented here.

Because #2137 was squashed, `1f47c91b` is not an ancestor of `main`. It was read with
`git fetch origin refs/pull/2137/head`; `git rev-list --count f9db74b6..1f47c91b` is 67.

The ISA commits of S8 (`3c71e995`, `5c10e6d7`, `65c96f67`) did **not** reach `main`: commit
`b1c2824a` of #2137 ("defer ISA payload … from PR 2137") removed them before the squash. Their
code is absent on `main` (section 4).

## 2. Method

- **Gap assignment.** By commit subject where it names a gap; otherwise by the changed files and
  the gap register of the S8 interim report (#2136, comment of 2026-12-14). Commits that fit no
  gap are marked "none" with the reason. Assignments without a gap tag in the subject are
  judgment, and are open to review.
- **Code presence on `main`.** A commit message is not evidence. For every non-merge S8 commit,
  `tests/fixtures/sapa_b08/evidence/s8_presence/presence.py` takes each added line of at least
  12 characters (not a lone brace) and checks whether the same trimmed line exists in the same
  file at `ccb73432`, following renames made inside S8 or between `1f47c91b` and `main`. The
  table shows present/added. This is a line-level heuristic: later rewrites (S9-S12, W6) lower
  the fraction without meaning the work is missing, and a present line does not prove
  identical behaviour. Raw output: `evidence/s8_presence/presence_s8.jsonl`.
- **Tests on `main`.** Test files that S8 commits added or changed, checked to exist at
  `ccb73432`, with their `#[test]` counts there; and the 78 original probes pinned by
  `tests/sapa_daix_witnesses.rs` (#2152). Whether they pass is shown by the workspace run on this
  branch's final commit (PR body).

## 3. The 67 S8 commits

"Present" = added lines found on `main` / significant added lines (section 2).

| # | Commit | Subject | Gap | Present |
|---:|---|---|---|---:|
| 1 | `79e0e1d3` | fix(sm-ir): capture enclosing closures called inside closure bodies (GAP-01) | GAP-01 | 297/297 |
| 2 | `46f919a6` | fix(diagnostics): anchor call failures, name nominal types, locate helper parse errors (GAP-02) | GAP-02 | 274/281 |
| 3 | `3c5a9345` | feat(quad): named quad families and opt-in W0260 quad-family lint (GAP-03) | GAP-03 | 277/294 |
| 4 | `cb078fc6` | feat(front): enum equality, S2043 exhaustive-match returns, contextual None/[], trailing commas (GAP-06 partial) | GAP-06 | 307/323 |
| 5 | `0881d98f` | feat(front,ir,stdlib): two-parameter generics, strict parse_i32/u32, text split/join, typed map/filter/fold (GAP-08 partial) | GAP-08 (also GAP-05: two-parameter generics) | 324/335 |
| 6 | `15f03fcb` | test(w1-gap02): run artifacts with the plain run-smc form | GAP-02 | 1/1 |
| 7 | `6d536111` | test(w1-gap03): statement blocks in the oracle; count the lint report once | GAP-03 | 5/5 |
| 8 | `e3ab7fb0` | fix(w1-gap06): keep the builtin registry scan exact; test fixes | GAP-06 | 9/13 |
| 9 | `05f90594` | fix(w1-gap08): no type-variable local annotations in combinators; test fixes | GAP-08 | 21/21 |
| 10 | `27d04f60` | test(w1-gap03): plain run-smc form in the oracle test | GAP-03 | 1/1 |
| 11 | `894ef65f` | fix(w1-gap06): reword registry-scan comment; parser-rejection fragment | GAP-06 | 7/7 |
| 12 | `d23a3bd7` | Merge evo-w1/b-gap02-diagnostics into evo-w1/integration | none: merge | merge |
| 13 | `37b61d52` | Merge evo-w1/c-gap03-quad into evo-w1/integration | none: merge | merge |
| 14 | `6611499e` | Merge evo-w1/d-gap06-ergonomics into evo-w1/integration | none: merge | merge |
| 15 | `aa996b13` | Merge evo-w1/e-gap08-library into evo-w1/integration | none: merge | merge |
| 16 | `17c705ad` | feat(front): bounded Option/Result '?' as a block-continuation desugaring (GAP-06 HOLD-1) | GAP-06 | 214/216 |
| 17 | `6e10e9ef` | Merge evo-w1/f-hold1-try into evo-w1/integration | none: merge | merge |
| 18 | `216980b4` | fix(language-surface): operator.try executable (draft-only), coalesce parse-rejected (HOLD-1) | GAP-06 | 7/10 |
| 19 | `1a6b1c9e` | fix(front): reject '?' after an operator expression (HOLD-1) | GAP-06 | 16/16 |
| 20 | `1a43bc6a` | fix(diagnostics): locate quad-condition and non-exhaustive match failures (GAP-02) | GAP-02 | 101/109 |
| 21 | `3f68ebe5` | feat(quad): material implication helper; W0260 names quad '->' and qtruth_impl (GAP-03) | GAP-03 | 43/43 |
| 22 | `d8424c0b` | feat(stdlib): pure fl_bytes_equal (GAP-08 E3, no contract change) | GAP-08 | 34/35 |
| 23 | `063d802c` | feat(stdlib): positional fl_text_format (GAP-08 formatting) | GAP-08 | 60/60 |
| 24 | `464d6106` | fix(diagnostics): name nominal types in every type-check failure (GAP-02) | GAP-02 | 32/33 |
| 25 | `dd6f3763` | style(tests): rustfmt W1-G regression tests | none: style (rustfmt of GAP-02/GAP-08 tests) | 2/2 |
| 26 | `21b422be` | SEP-W2: native map_remove and structural Map/Bytes equality (rev30) | GAP-08 | 389/409 |
| 27 | `f800e4ac` | SEP-W2: multi-parameter closures and pure helper calls in contracts | GAP-05 (also GAP-07: pure helper calls in contracts) | 533/538 |
| 28 | `021d9759` | SEP-W2: integer bit operators and f64/fx ordering (rev31) | none: language expansion outside the nine gaps (bit operators, f64/fx ordering) | 257/274 |
| 29 | `80a3668a` | SEP-W2: static trait-method dispatch | GAP-05 | 431/436 |
| 30 | `3c71e995` | SEP-W2: native ISA catalogs and first typed x86-64 encoder slice | none: ISA work | 0/3254 |
| 31 | `60902791` | SEP-W2: f-string interpolation and to_text(f64) | GAP-08 | 103/104 |
| 32 | `227865b1` | SEP-W2: inline closure literals as generic arguments | GAP-05 | 43/44 |
| 33 | `ec1bca2c` | docs: Semantic vs Rust capability matrix after SEP-W2 | none: documentation (capability matrix) | 31/31 |
| 34 | `2793b95d` | test(api): admit rev30/rev31 headers and W2 public items in contract snapshots | none: snapshots (public API contracts) | 11/12 |
| 35 | `dd613e2c` | test: narrow pinned negatives to features still unsupported after SEP-W2 | none: test maintenance after SEP-W2 | 23/29 |
| 36 | `2a6fd26c` | SEP-W3: type-variable locals, Eq bound and sound instance checking | GAP-05 | 358/361 |
| 37 | `19fce2eb` | stdlib: seq_map/filter/fold/contains and generic key_intern (SEP-W3) | GAP-08 | 56/56 |
| 38 | `1850b6b4` | SEP-W3: explicit and/or short-circuit and while let | none: language expansion outside the nine gaps (and/or, while let; documents x.m()) | 115/115 |
| 39 | `ca4551a7` | SEP-W3 GAP-04: single-bound test for literal range loops | GAP-04 | 120/120 |
| 40 | `5c10e6d7` | ISA R2: x86-64 memory operands, ALU immediates, rel32 branches; LLVM oracle | none: ISA work | 0/920 |
| 41 | `375ed028` | docs: SEP-W3 capability matrix and assessed plans for the open waves | none: documentation (capability matrix) | 32/32 |
| 42 | `9fd8f4cb` | SEP-W4: generic records and enums (applied types, instances, inference) | GAP-05 | 934/967 |
| 43 | `76218237` | SEP-W4: i8/i16/i64/u8/u16/u64 and checked 'as' conversions (rev32) | none: language expansion outside the nine gaps (integer widths, checked as) | 825/825 |
| 44 | `1ee08dd1` | SEP-W4: statement if-let and unwrap/expect/panic builtins | GAP-06 (error handling: unwrap/expect/panic, if-let) | 172/175 |
| 45 | `65c96f67` | SEP-W4 ISA: RV64 and A64 typed encoders, XED/riscv-opcodes/LLVM-MC reference tables | none: ISA work | 0/8767 |
| 46 | `c164b931` | SEP-W4: ergonomics spec note (while-let landed in W3) | none: documentation (spec note) | 1/1 |
| 47 | `2da52c61` | SEP-W4 GAP-07: bounded static verification of requires at constant call sites | GAP-07 | 52/140 |
| 48 | `f8774b89` | SEP-W4: qualification fixes (fmt, sm-front API snapshot, sm-sema numeric-error pins) | none: qualification fixes (fmt, API snapshot, pins) | 25/26 |
| 49 | `9a0025f2` | SEP-W4: gate contract_static on alloc like its sibling modules | GAP-07 (build gate of contract_static) | 2/2 |
| 50 | `5138c99c` | SEP-W4: rustfmt sm-sema numeric-error pin test | none: style (rustfmt) | 3/3 |
| 51 | `00a6943f` | GAP-07: static contract verification v1 (prover, CLI, certificates) | GAP-07 | 1138/1169 |
| 52 | `9c8f26a7` | GAP-09: deterministic metaprogramming v1 (const, derive, hygienic macros) | GAP-09 | 693/733 |
| 53 | `2740debb` | GAP-04: faster dispatch, versioned calibrated cost model (opt-in) | GAP-04 | 276/290 |
| 54 | `91aec65d` | public API snapshot: sm_runtime_core CostModel | none: snapshot (public API, GAP-04 CostModel) | 8/8 |
| 55 | `5ea469c1` | qualification fixes: surface registry for top-level const, clippy borrows | none: qualification fixes | 26/29 |
| 56 | `e369fe89` | GAP-07 stage A: artifact-bound contract calculus scp-2 | GAP-07 | 1431/1485 |
| 57 | `ab835f44` | GAP-07 stage B: sym-sat method for scp-2 (bit-precise symbolic execution with RUP-checked proofs) | GAP-07 | 1522/1674 |
| 58 | `87a8405c` | GAP-07 stage C: proof-authorized assert elision (semantic.assert-elision/1); generic carriers in sym-sat | GAP-07 | 414/441 |
| 59 | `d64a9330` | GAP-09 R9.4/R9.5: staged consts (text, aggregates) evaluated in the VM at compile time; consts in contracts | GAP-09 | 360/392 |
| 60 | `02d30a1d` | GAP-09 R9.1/R9.2: user-defined derives as typed, pure, bounded transformers | GAP-09 | 356/379 |
| 61 | `a0a94cc1` | GAP-09 R9.3: macro_rules! with ordered arms, fragments, repetitions, hygiene and item macros | GAP-09 | 391/393 |
| 62 | `c16519f9` | GAP-09 R9.7: record-shaped schemas are nominal record types | GAP-09 | 52/57 |
| 63 | `88cdf998` | GAP-09 R9.6: runtime reflection over admitted types (derive(Reflect)) | GAP-09 | 92/123 |
| 64 | `3a1e36f4` | GAP-04: O1 available-value elimination, calibrated-v3 scalar Map charge, qualified witnesses | GAP-04 | 967/975 |
| 65 | `75196189` | Cargo.lock: record sm-ir's sm-vm/sm-runtime-core dependencies (GAP-09 R9.4) | GAP-09 (Cargo.lock entry for R9.4) | 1/1 |
| 66 | `1dcc1ec5` | SEP-W5R: fix regressions found by the integrated Q matrix | none: qualification fixes across gaps (integrated Q matrix) | 226/239 |
| 67 | `1f47c91b` | SEP-W5R: public API snapshot for the staged evaluator hook; rename to StagedValue | none: snapshot (public API, staged evaluator hook) | 24/24 |

## 4. Each gap: commits, landing, dependencies, tests

All rows landed through #2137 (squash `0f5228e4`). "Present" sums section 3 over the gap's own
commits. Probe names refer to `tests/fixtures/sapa_daix/` and are pinned at O0 and O1 by
`tests/sapa_daix_witnesses.rs` (#2152, `every_probe_keeps_its_recorded_result_at_o0_and_o1`).
Dependencies are the order visible in S8 history and in the commit messages, not a separate
dependency analysis.

| Gap | S8 commits | Present on `main` | Later work in #2137 | Depends on | Tests on `main` (count of `#[test]`) and original probes |
|---|---|---:|---|---|---|
| GAP-01 closures | 1 | 297/297 | — | — | `w1_gap01_closure_capture.rs` (9); probes `A01_counterexample_closure_compose`, `P02a_closure_capture_record_storage`, `P02b_closure_sequence_dispatch` |
| GAP-02 diagnostics | 2, 6, 20, 24 | 408/424 | RO-09-1 locates derive and checker diagnostics (`6ea6ab40`, `670970e5`) | — | `w1_gap02_diagnostics.rs` (8, includes B08 bug 1 and bug 2 and index traps with length); the four B08 probes |
| GAP-03 quad operations | 3, 7, 10, 21 | 326/343 | — | — | `w1_gap03_quad_families.rs` (4); probe `P05_quad_all_tables` |
| GAP-04 cost and quota | 39, 53, 64 | 1363/1385 | M2 profile opt-in, G4-3 translation validation, G4-5b calibrated-v4-effects, G4-8 migrate (section 5) | 64 builds on 53 | `w5_cost_model.rs` (10), `w5r_gap04.rs` (2), range-loop test in `w3_language_expansion.rs`; probes `A01_main`, `A05_main`, `A10_ctx_c256` |
| GAP-05 generics, closures, traits | 27, 29, 32, 36, 42 (and the generic part of 5) | 2299/2346 | — | 36 builds on 5; 42 on 36 | `w2_language_expansion.rs` (11), `w3_language_expansion.rs` (6), `w4_language_expansion.rs` (10), `issue_2119_executable_generics.rs` (5); probes `P03b_generic_2param_negative`, `P03c_generic_record_negative`, `P04a_trait_custom_impl_no_call` |
| GAP-06 enum/match ergonomics, errors | 4, 8, 11, 16, 18, 19, 44 | 732/760 | W6-01 pattern completion P1 (`db84b226`); later #2147 (nested/tuple patterns, enum let-else) | 16 and 19 refine 4 | `w1_gap06_ergonomics.rs` (7), `w1_gap06_try.rs` (4), `w4_language_expansion.rs`; probes `B02`, `B03`, `B07`, `A02_main`, `A03_main` |
| GAP-07 static contracts | 47, 49, 51, 56, 57, 58 (and the contract part of 27) | 4559/4911 | RO-07-1..5 (S9-S12) | 57 on 56; 58 on 57 | `w5_static_contracts.rs` (4), `w5r_scp2.rs` (23); probes `P06a_contracts_ok`, `P06b_contracts_violation_trap`, `P06c_contracts_call_in_requires_negative` |
| GAP-08 library | 5, 9, 22, 23, 26, 31, 37 | 987/1020 | — | 37 on 36 (GAP-05) | `w1_gap08_library.rs` (6), `w2_language_expansion.rs`; probe `P07a_structural_map_keys_and_obs` |
| GAP-09 metaprogramming | 52, 59-63, 65 | 1945/2078 | RO-09-1..6 (S9-S12) | 59 uses GAP-07 contracts | `w5_metaprogramming.rs` (6), `w5r_meta.rs` (14); probes `A07_neg_macro`, `A07_neg_schema_as_type`, `A07_neg_compound_unit`, `P08_schema_compile_only` |
| none: ISA | 30, 40, 45 | 0/12941 | removed from #2137 by `b1c2824a` | — | none on `main` |

Probe-to-gap attribution follows the probe names and section 4 of the study findings
(`tests/fixtures/sapa_b08/original/03_DAIX_FINDINGS.md`); it is a reading, not a field of
`expected.json`.

## 5. Later commits of #2137 (after S8)

`git log 1f47c91b..f06fc3e6` (38 commits), grouped:

| Group | Commits | Content |
|---|---|---|
| GAP-07 residuals (S9-S12) | `7ba40b1d`, `b20af45f`, `28e559e6`, `9461455a`, `fad23798`, `7714cfd2`, `4f36fc5c`, `8be97fc0`, `6f9b25f0`, `5c8e6974`, `07ca02cf`, `a3db0f5f` | RO-07-1..5: sym-abs, eval-enum elision, relational division, wide integers/fx/f64/closures in scp-2, IEEE binary64, helper summaries, ring normalization, loop invariants, helper ensures, closure witnesses, modular affine invariants |
| GAP-09 residuals (S9-S12) | `6ea6ab40`, `7e97a041`, `b9ef73fc`, `b233c35d`, `ab3bd239`, `70e3be3a`, `313a437e`, `fd53cad7`, `670970e5`, `a6ac34da`, `96f5c375`, `c79136fd` | RO-09-1..6: derive diagnostics, reparsable expansion, type carriers, reflection, tagged-union schemas, units, Codec; S12 hygiene and bounds fixes |
| GAP-04 | `fc13a246`, `ecbfd280`, `37ad2892`, `52858209`, `6ca02bb7`, `e657b884`, `cca75ee3` | M2 per-package profile opt-in, O1 translation validation (`smc opt-validate`), migrate profile, calibrated-v4-effects |
| Formatting and hygiene | `1436a3d4`, `7e56b96c`, `9f5bb960`, `506f60ce` | clippy, CRLF-proof fixtures, rustfmt only |
| W6-01 | `db84b226` | Pattern Completion P1: or-patterns, integer ranges, nested tuple let |
| PR scope fixes | `b1c2824a`, `f06fc3e6` | defer ISA payload and a root re-export; rename proof identifiers (CodeQL false positives) |

After #2137: **#2147** (`b83a041f`, 6 commits) added nested and tuple patterns in `match` and
enum let-else (GAP-06 area). **#2152** (`ccb73432`, 7 commits) pinned the 78 original probes
against independent expectations (`tests/sapa_daix_witnesses.rs`).

## 6. S8 evidence

Published in this repository (`tests/fixtures/sapa_b08/original/s8/`, all six files match their
lines in `SHA256SUMS.subset`): `MANIFEST.md`, `CLOSURE_MATRIX.md`, `GAP04_RECEIPT.md`,
`GAP07_RECEIPT.md`, `GAP09_RECEIPT.md`, `runs_q_final/STATUS.txt`, and `SHA256SUMS.subset`
(18 of the 3,986 lines of the full `SHA256SUMS`).

**Not publicly available** (local to the owner; only hashes are known):

- the full S8 `SHA256SUMS` (3,986 lines, SHA-256
  `5e3bfb2d9904d8e943df4b277a96569986967a691e17c1a78e3164aac93fccfe`), which cannot be checked
  here;
- the rest of the S8 package: `audit/`, `gap04/` measurements, calibration, differential and
  witnesses (including `o0_identity_final.json` and `final_differential.json`), `gap07/` and
  `gap09/` working material, `remeasure_vs_s7.json`, `probes/`, `harness/` (remeasure copy and
  archive), `runs/` logs Q1-Q8 and R1 and the failed attempts;
- the S8 release `smc` binary (SHA-256
  `25156a82af2c2d9cccb0e6069aeb4108005ba4f24c08e76e01de6c2b17657025`);
- the S7 package (2,917 files) and earlier seals.

## 7. Criteria of #2138-#2141

Verdicts: met, partly met, not met, cannot be checked. "Hosted CI" means the check runs GitHub
reports for the commit; "this branch" means the final commit of this PR (commands and totals in
the PR body).

### #2138 SAPA-01

| Done when | Verdict | Evidence |
|---|---|---|
| Commit-to-gap map committed | partly met | sections 3-5 of this file, in this draft PR (under `docs/architecture/`, since the Harness forbids `reports/`); not on `main` until merged |
| PR plan with order and dependencies posted | not met | no plan was posted; one PR (#2137) delivered everything (section 1) |
| Each target PR opened as draft | not met | no per-gap PRs; #2137 was the only one |
| Rebased candidate passes the S8 qualification | partly met | hosted CI on squash `0f5228e4` passed every job (pr-ready, boundary-enforcement, public-api-guard, runtime-release-gates, release-bundle-process, pcc-qualification-7hell, test-std, check-no-std, clippy-sarif, native matrix on four platforms, full-qualification, repository-hygiene, CodeQL analysis); S8's own Q1-Q8/R1 matrix (FullPreflight, all-features clippy, release build hashes) was not rerun on that commit |

### #2139 SAPA-02 (GAP-01, GAP-05)

| Done when | Verdict | Evidence |
|---|---|---|
| Merged with original witnesses as regression tests | met | #2137 merged; GAP-01 probes `A01_counterexample_closure_compose`, `P02a`, `P02b` and GAP-05 probes `P03b`, `P03c`, `P04a` pinned at O0 and O1 by `tests/sapa_daix_witnesses.rs::every_probe_keeps_its_recorded_result_at_o0_and_o1` (#2152). `A01_counterexample_closure_compose` is a `snapshot` row: nothing independent confirms its output |
| Spec/docs for every newly admitted surface | partly met | `foundation_source_profile_v1.md` (two-parameter generics), `language_w2_closures_contracts_v0.md`, `language_w2_higher_order_v0.md`, `language_w2_traits_dispatch_v0.md`, `language_w3_generic_bodies_v0.md`, `language_w4_generics_v0.md`, all on `main`. `language_w2_traits_dispatch_v0.md` line 17 still listed `x.m()` as "Not yet" although `language_w3_control_v0.md` admits it; corrected in this PR (section 8). Several of these documents are titled "candidate" |
| O0 artifacts of previously compiling probes byte-identical | not met (against `f9db74b6`) | `evidence/o0_identity/`: `smc` built from `f9db74b6` and from this branch (= `ccb73432`), all 78 probes compiled at O0. 57 compile at `f9db74b6`; 36 identical, **21 differ** (A10 x14, `A01_main`, `A01_neg_false_law`, `A02_main`, `A05_main`, `A08_flat`, `A09_quota_frames`, `B01`); none stops compiling. Causes (section 7a): `ca4551a7` (range-loop lowering, 20 probes) and `76218237` (operand order, 3 probes). The witness test pins the outputs of all 21, which is output equality, not byte identity. S8's "63/63 byte-identical" compares S7 with S8, not `f9db74b6` with `main` |
| Workspace qualification green on exact merge HEAD | met (hosted CI) | squash `0f5228e4`: all hosted jobs success (see #2138); `main` `ccb73432` likewise |

### #2140 SAPA-03 (GAP-06, GAP-08)

| Done when | Verdict | Evidence |
|---|---|---|
| Merged with original witnesses as regression tests | partly met | #2137 merged; GAP-06 witnesses of the findings (`B02`, `B03`, `B07`, `A02_main`, `A03_main`, and the A01/A03/A05 trailing-comma cases) pinned by the witness test. GAP-08 has no failing study witness among the 78; it is covered by `w1_gap08_library.rs` and `w2_language_expansion.rs`, which are not original witnesses |
| Foundation/stdlib accepted API docs updated | met after this PR | `stdlib/foundation_collections/ACCEPTED_API.md` lists `fl_parse_u32/i32`, `fl_text_join/split/format`, `fl_seq_map/filter/fold`, `fl_bytes_equal`, `seq_map/filter/fold/contains`, `key_intern`. It still said source-level Bytes `==`/`!=` "stays deferred", although `compiler_collections_rev30_v0.md` and `w2_language_expansion.rs` admit it; corrected in this PR. `map_remove`, Map/Bytes equality and f-strings are language surfaces with their own specs, not library entries |
| No regression in Foundation Collections contracts (#2119) | met, with one disclosure | `tests/issue_2119_*.rs` (6 files) pass on this branch (PR body). `2a6fd26c` (SEP-W3) retargeted one negative in `issue_2119_executable_generics.rs`: a generic body may now use its type parameter as a Map key; a non-key instance argument still fails closed |
| Workspace qualification green on exact merge HEAD | met (hosted CI) | as #2139 |

### #2141 SAPA-04 (GAP-02, GAP-03)

| Done when | Verdict | Evidence |
|---|---|---|
| Merged; diagnostic fixtures cover the B08 witnesses | met | #2137 merged; all four B08 probes pinned by the witness test (compile errors with byte offsets 47, 69, 93; bug 3 runtime message with length); bug 1 and bug 2 also in `w1_gap02_diagnostics.rs::b08_condition_and_exhaustiveness_failures_are_located` |
| Expanded DAIX actionability scoring recorded | partly met | `tests/fixtures/sapa_b08/RESULTS.md` in this draft PR (pre-registered protocol, two blind scorers, old output rescored); not on `main` until merged; four tasks only. One shortened hash in the frozen `PROTOCOL.md` is wrong; `PROTOCOL_ERRATA.md` (2026-12-27) corrects it and changes no input, run or score |
| Spec documents the new operations and their relation to legacy operators | met | `source_semantics.md`, `diagnostics.md`, `foundation_stdlib_v0.md` (quad families, `qtruth_impl`, W0260) |
| Workspace qualification green on exact merge HEAD | met (hosted CI) | as #2139 |

## 7a. The 21 O0 differences: causes, A09 and the fixed compiler (fix round R1)

Recorded 2026-12-27 and 2026-12-29 in the Duet cloud task, Rust 1.97.1, `cargo build --locked
--release --bin smc`. Receipts, build hashes and SHA-256 manifests are under
`tests/fixtures/sapa_b08/evidence/`; no binary is committed. Observed data and explanation are kept
apart: each table below is a count from a receipt; the reading follows it.

### 7a.1 Script

`evidence/o0_identity/o0_identity.py` is now revision R1. It verifies the 78 unique probe paths
against `ORIGINAL_MANIFEST.sha256`, `expected.json` and the disk, pins the SHA-256 of both lists,
rejects unsafe paths and symlinks, counts a compile as successful only with a regular non-empty
artifact, reports `identical` only when both sides succeeded with equal hashes, treats a timeout,
a signal or an exit code other than 0 or 1 as an error, checks that the verdicts add up to 78 and
exits non-zero on any error. `test_o0_identity.py` (19 tests, standard library, a fake compiler)
shows that the previous revision reported `identical` when both compiles exited 0 without an
artifact, and when the baseline wrote no artifact and the candidate failed. The frozen `o0_identity.json` was produced by the revision at `2724c01e` (git blob
`b8885130`) and is unchanged; revision R1 gives the same counts.

### 7a.2 Old cohort: base `f9db74b6`, S7 `5ea469c1`, S8 `1f47c91b`, old `main` `ccb73432`

Each binary compiled twice gives identical artifacts for every probe it compiles (57, 63, 65, 66).

| Interval | identical | differs | only candidate compiles | neither compiles |
|---|---:|---:|---:|---:|
| S7 → S8 | 63 | 0 | 2 | 13 |
| base → old `main` | 36 | 21 | 9 | 12 |
| base → S7 | 36 | 21 | 6 | 15 |
| S8 → old `main` | 65 | 0 | 1 | 12 |

S7 → S8 agrees with the S8 claim "63/63 byte-identical"; the sealed receipt itself
(`gap04/o0_identity_final.json`) is not public and was not read. All 21 differences arise between
base and S7. A first-parent change-point search over the 44 commits of `f9db74b6..5ea469c1` found
two responsible commits and nothing else:

| Commit | Probes | What changed in `smc disasm` | Cause class |
|---|---|---|---|
| `ca4551a7` SEP-W3 GAP-04: single-bound test for literal range loops | `A01_main`, `A01_neg_false_law`, `A02_main`, `A05_main`, `A08_flat`, `B01`, 14 A10 probes (20) | per `a..b` loop, the runtime inclusive-flag test is removed (`TUPLE_GET`, `BOOL_AND`, compares and jumps); nothing added | codegen: loop lowering, intended |
| `76218237` SEP-W4: integer widths and checked `as` (rev32) | `A01_main`, `A01_neg_false_law`, `A09_quota_frames` (3) | same opcodes; an unsuffixed literal on the left of a binary operator is loaded after its peer | operand order |

`A01_main` and `A01_neg_false_law` carry both causes. No difference is unexplained. Per-probe
table: `evidence/o0_causes/README.md`.

### 7a.3 A09: is the operand-order change observable?

Yes, at a quota boundary. `let x = 1 + div(1, zero);` compiled at O0 and run with
`--max-steps 10`: base and `9fd8f4cb` stop with `quota exceeded: Steps limit=10 used=11`;
`76218237` and old `main` stop with `runtime trap: DivisionByZero`. The literal is evaluated after
the call, which `docs/spec/source_semantics.md` ("binary expressions evaluate the left operand
before the right operand") does not allow, and no specification found allows. This was reported on
2026-12-27 as a possible compiler defect and the round stopped. #2154 (`79e6c69d`) changed the
lowering.

Rerun on 2026-12-29 with ten programs (literal on the left with `+ - * < ==`, negative and nested
literals, literal on the right, and a trapping operand against a deep call on either side), at O0
and O1, compiled by base, `9fd8f4cb`, `76218237`, old `main` and `79e6c69d`, all run on one VM,
under Steps 1..200, Frames 1..8, Calls 1..8 and without a quota (`evidence/a09_order_fixed/`):

- With `79e6c69d` at O0 the Steps thresholds and all outcomes equal base for every program.
- At O1 every compiler from `3a1e36f4` on (old and fixed `main`) needs 3 Steps fewer than base on
  these programs, including those without a literal on the left. That comes from O1
  available-value elimination (`3a1e36f4`, specified in `cost_model_v2.md`); its O1 artifacts are
  byte-identical to old `main`'s. With a literal on the left, `79e6c69d` still reaches the trap
  later than with the literal on the right, so the left operand is evaluated first.
- The Frames and Calls sweeps give the same outcome sequence with every compiler.

No other compiler defect was found.

### 7a.4 New cohort: the compiler on `main` after #2154 (not used for any verdict)

| Comparison (78 probes) | identical | differs | only candidate compiles | neither compiles |
|---|---:|---:|---:|---:|
| `79e6c69d` compiled twice | 66 | 0 | 0 | 12 |
| base → `79e6c69d` | 37 | 20 | 9 | 12 |
| old `main` → `79e6c69d` | 63 | 3 | 0 | 12 |
| `9fd8f4cb` → `79e6c69d` | 63 | 0 | 3 | 12 |

The three that differ from old `main` are the three probes of `76218237`; against `9fd8f4cb`
every probe that compiles on both sides is byte-identical. Against base, `A09_quota_frames` is
identical again and the 20 probes of `ca4551a7` still differ. The #2139 verdict stays "not met":
it is measured against old `main`, and even the fixed compiler differs from base in 20 probes.

## 8. Corrections in this PR and other drift

Corrected, because a criterion above depends on it:

1. `docs/spec/language_w2_traits_dispatch_v0.md` listed method-call syntax `x.m()` as "Not
   yet". The parser desugars `x.m(a)` to `m(x, a)` (`crates/sm-front/src/parser.rs`,
   `parse_primary`), and trait dispatch resolves that call. `tests/w3_language_expansion.rs`
   covers chained `x.m()` on plain functions; no test on `main` covers `x.m()` reaching a trait
   impl. That was checked here with the W2 trait program rewritten to dot calls (receiver
   record, enum and `T: Area`), at O0 and O1 with `verify`: `evidence/w2_method_call/`. The
   sentence now points to "Method calls" in `language_w3_control_v0.md`.
2. `stdlib/foundation_collections/ACCEPTED_API.md` (see #2140).

Noticed, not corrected (no criterion depends on them):

- No test pins `x.m()` dispatch to trait impls (item 1).
- `language_w3_control_v0.md` and the W2/W3 capability matrices are still titled "candidate"
  although they are on `main`.
- The S8 interim report counts 63 previously compiling O0 artifacts; at `f9db74b6` 57 of the 78
  probes compile (section 7). The two counts have different baselines; S7 → S8 gives 63/63
  (section 7a.2).
- `stdlib/foundation_collections/src/foundation_bytes.sm` lines 3-4 still say "source-level Bytes
  ==/!= stays deferred", like the `ACCEPTED_API.md` sentence corrected in item 2. It is a comment
  in source; this round edits no source, so it is left as it is.

## 9. Deviations from the handoff, by owner decision

1. 2026-12-27 14:09 Asia/Almaty, OWNER (Said): the third-party tools required by `AGENTS.md`
   (Codebase Memory MCP, mcp-local-rag) were not used; discovery used `git`, `rg` and reading
   the exact sources. Before that decision the two servers had been installed but could not be
   loaded by the running session, and the embedding model of mcp-local-rag could not be
   downloaded (network refused `huggingface.co`).
2. Same decision: the work ran in the isolated Duet cloud task, not the Default environment.
3. Fix round R1 stopped on 2026-12-27 when the operand-order change of `76218237` proved
   observable (section 7a.3); the owner held it ("Держать R1 до решения", 2026-12-27 17:36
   Asia/Almaty) and resumed it on 2026-12-29 09:36 Asia/Almaty after #2154. No compiler change was
   made here.
4. Two historical commits, `88cdf998` and `3a1e36f4`, were built with `cargo build --offline`
   instead of `--locked`: their `Cargo.lock` lacks entries that `75196189` added, and `--locked`
   fails. Only the O1 attribution in section 7a.3 uses them; the `3a1e36f4` binary is
   byte-identical to the `--locked` build of `75196189`.
