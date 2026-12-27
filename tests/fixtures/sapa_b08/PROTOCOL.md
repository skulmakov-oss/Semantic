# SAPA B08 rerun: pre-registered protocol

Refs #2141. Status: frozen in the protocol commit of branch `sapa/02-closeout-b08`, before any
current diagnostic for the four B08 tasks was produced or read. Later commits may add results
next to this file; they do not change it.

## 1. Purpose and limits

Repeat the B08 "seeded bug diagnosis" study of SAPA-DAIX on the current compiler, and score
the old and the new diagnostics with one rule set. Four small tasks, one run each. This
measures these four diagnostics and nothing else. It makes no claim that any language is
better, and no claim about anyone's productivity.

## 2. What the author had seen before freezing

- Read: every file under `original/` (including the original raw diagnostics and the
  published scores in `03_DAIX_FINDINGS.md`), the four `.sm` tasks under
  `tests/fixtures/sapa_daix/daix/B08/`, `AGENTS.md`, `CONSTRAINTS.md`,
  `docs/agents/WORKFLOW.md`, `docs/agents/VERIFICATION.md`, `.harness/current.task.yaml`.
- Not read: any current output of `smc`, `rustc` or `python` for these tasks;
  `w1_gap02_diagnostics.rs`; the B08 rows of `tests/fixtures/sapa_daix/expected.json`; any
  other test or fixture that quotes current B08 diagnostics; compiler diagnostic sources.
- Before the owner's 2026-12-27 14:09 Astana decision withdrew the third-party tools, the
  repository was indexed once with codebase-memory-mcp 0.8.1 and `get_architecture` was run
  once; only the first 700 bytes of its output (node and edge counts) were viewed. That
  index is not used for this task.

## 3. Tasks and hashes

Inputs are used byte for byte; none is edited or regenerated. All are CRLF.

| Bug | File | SHA-256 |
|---|---|---|
| 1 | `tests/fixtures/sapa_daix/daix/B08/B08_bug1_quad_bool_coercion.sm` | `76a1848826e1d6c74b6c96ea6fe80efab212717ac686e6389977a08e3871ec7e` |
| 1 | `original/B08/B08_bug1_quad_bool_coercion.rs` | `2df6f40b7e13fe5be57472b94ff22b7c18428f434c92b97c248dd4f91e9f8c9d` |
| 1 | `original/B08/B08_bug1_quad_bool_coercion.py` | `d10527f8c9f5592bb3c9c30d2a5ef6dff454c7412ff6c15b50679b45520003ef` |
| 2 | `tests/fixtures/sapa_daix/daix/B08/B08_bug2_missing_enum_arm.sm` | `0c957a5843956c5b50edf2f73f8766e08b5c6ce0599072848e84589a6e837411` |
| 2 | `original/B08/B08_bug2_missing_enum_arm.rs` | `b4aaebe63d92bd843804282b9ca4476f2151be715a24d4086b49b9e235648d3a` |
| 2 | `original/B08/B08_bug2_missing_enum_arm.py` | `19e4d3a57a26259688c0199f71fbb088f1efaf704b4fda68b5fb144cd4e4e08c` |
| 3 | `tests/fixtures/sapa_daix/daix/B08/B08_bug3_oob_index.sm` | `d88094a900517dfe194df7f6f5fa1ee988967060ed1f3d6131716355e16955c5` |
| 3 | `original/B08/B08_bug3_oob_index.rs` | `c5c1cac577ccf1f29ec80e187cdc8a7a44ae4ab9d0701902eb5bc3acb59e6a1c` |
| 3 | `original/B08/B08_bug3_oob_index.py` | `f6c2236a73930afb31a4d07c9481a63db27742d40d52411f65ffd776bfd390bf` |
| 4 | `tests/fixtures/sapa_daix/daix/B08/B08_bug4_type_mismatch_call.sm` | `ed915982670b663e0459312ac16d2e3f52db52f56800a2ad17af3159e43a78c3` |
| 4 | `original/B08/B08_bug4_type_mismatch_call.rs` | `d09a74c3c89b6f06cf27d65552d42429f8c7061eeedc9daeecf43eb4978ae38a` |
| 4 | `original/B08/B08_bug4_type_mismatch_call.py` | `673d1a06d8475e4e60c8b3169b57d9f3d0255e7911d61dfefc9b968d3f13727f` |

All twelve match the study's sealed `STUDY_MANIFEST.subset`. The original raw output is
`original/daix_benchmarks.json` (SHA-256 `b20f3c9c…2dd4f91e9f8c9d`, listed in the manifest).
The original runner `original/run_daix_benchmarks.py` (SHA-256
`877d157f923b6fb0e51b0ae2b99901e8ce8d8ef5747e57a9a73bb82c90365124`) is **not** listed in the
study's manifest, so it is not sealed by the study; it is used here only as the description of
the original commands.

## 4. Commands

Each input is copied byte for byte into a fresh run directory, its hash is checked, and every
command runs with that directory as the working directory and the file name as a relative
path, so no local path enters the receipts. Each command runs once, with a 120 s timeout.
These follow the B08 block of the original runner (from line 955):

| Language | Stage | Command | Runs when |
|---|---|---|---|
| Semantic | check | `smc check <bid>.sm --format json` | always |
| Semantic | compile | `smc compile <bid>.sm -o <bid>.smc --opt-level O1` | check exit 0 |
| Semantic | run | `smc run-smc <bid>.smc` | compile exit 0 |
| Rust | compile | `rustc <bid>.rs -o <bid>_rs` | always |
| Rust | run | `./<bid>_rs` | compile exit 0 |
| Python | run | `python3 <bid>.py` | always |

`smc` is built with `cargo build --locked --release --bin smc` from the commit under test
(recorded in the run manifest; the protocol commit only adds files under
`tests/fixtures/sapa_b08/`, so its compiler sources equal start commit `c7c07387`). The
original Rust B08 compile used no `-O`; this one does the same.

For every command the run stores: the full command, exit code, unedited stdout and stderr,
tool versions, and the SHA-256 of every input and output file, under
`tests/fixtures/sapa_b08/run_<short sha>/` with a manifest.

## 5. Tool versions and environment

| Tool | Original (study) | This run |
|---|---|---|
| `smc` | 0.1.0 at `f9db74b6`, Windows | built from the commit under test, Linux x86_64 |
| `rustc` | 1.97.1, Windows | 1.97.1 (`8bab26f4f`), Linux x86_64 |
| Python | 3.13.17, Windows | 3.13.18, Linux x86_64 (3.13.17 not installed; no other download) |

Differences recorded as limitations: operating system, Python patch version, path style in
messages, and Rust panic thread ids. None of them is a seeded defect.

## 6. Scale and scoring rules

`SCORING_RULES.md` (frozen in the same commit) is the complete rule text. Its main reading F
is the scale as the findings applied it; its second reading P is the literal scale of
`04_DAIX_BENCHMARK.md`. Integer scores only. The aggregate per language and reading is the
plain mean of the four bug scores, reported to three decimals, with no rounding of the inputs.

**The original raw diagnostics are scored again with the same rules as the new ones.** Only
scores from one rule set are compared. The published values (Semantic 1.875, Rust 3, Python
0.75) are always shown next to the rescoring and are never mixed into it.

## 7. Contradictions in the original material, and how they are handled

Decided now, before any result:

1. **Two scales.** `04_DAIX_BENCHMARK.md` defines 0 unusable, 1 location only, 2 cause,
   3 cause and valid remedy. `03_DAIX_FINDINGS.md` section 3 applied another: 0 also for a
   silent escape, 2 for a cause missing location or remedy, 3 only for exact location, cause
   and valid remedy. Handling: findings scale = reading F (main), literal scale = reading P.
2. **Scores that fit neither text.** Semantic bug 1 names a remedy ("explicit compare is
   required for quad") but got 2. Rust bugs 1 and 3 and Python bug 3 show no explicit remedy
   but got 3. Semantic bug 3 got 1.5, and no half steps are defined. Handling: the published
   scores are not corrected or reinterpreted; the old raw output is rescored under F and P
   with integer scores, and both are shown next to the published numbers.
3. **Aggregates.** The findings give Semantic 1.88 (mean 1.875) and Rust 3.00; the study's
   `00_EXECUTIVE_SUMMARY.md` (not included here) rounds Semantic to 1.9 and gives Rust 2.9.
   Handling: the report quotes 1.875 and 3 from the findings as the published values and
   notes the executive-summary variant; it computes its own means only from item scores.
4. **Bug 4 value.** The findings describe bug 4 as `-5` for Semantic. The `.sm` and `.rs`
   files use `5`; only the Python file uses `-5`. Handling: the sealed files run as they are.
   The seeded defect is the signed-to-unsigned argument type, which does not depend on the
   value; the difference is recorded, not fixed.
5. **Runner not sealed.** See section 3.

## 8. Scorers, blinding and disagreements

- Two scorers score every item independently, from the saved raw files and
  `SCORING_RULES.md` only. Both are fresh agent instances that did not run the tasks and have
  not seen each other's sheet, the published scores, `03_DAIX_FINDINGS.md`, this protocol or
  any earlier scoring. (The handoff requires this only of the second; both meet it here.)
- Items: 24 (4 bugs x 3 languages x {original run, this run}). Each scorer gets one packet in
  which items carry opaque ids `I01`-`I24` in an order shuffled with
  `random.Random(20262141)`. In the packet copy only, path prefixes are replaced by `<src>/`
  so the two runs cannot be told apart by path; the stored raw receipts are not edited. The
  key from ids to items is committed only after both sheets are in.
- Both sheets are committed unchanged. Every disagreement (any differing F or P score, or an
  invalid entry) is listed with both reasons. The orchestrator settles each one by applying
  the rule text and records a one-line reason citing the rule. If the rule text genuinely
  allows both scores, the item is marked "unresolved", both scores are shown, and the lower
  one enters the aggregate.
- Two Claude-based scorers are not fully independent of each other, and the orchestrator is
  also Claude-based; the report says so. A separate review outside Duet follows.

## 9. Stop rule

A poor diagnostic is a result to score, not a defect to fix here. If the run shows a real
compiler defect (a panic or crash of `smc`, a nondeterministic result, a verifier-admitted
artifact that misbehaves, or acceptance of a seeded bug that a normative spec requires the
compiler to reject), the work stops and the defect is reported with a minimal example.
