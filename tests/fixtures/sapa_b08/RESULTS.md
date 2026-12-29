# SAPA B08 rerun: results

Refs #2141. Protocol: `PROTOCOL.md` and `SCORING_RULES.md`, frozen in commit
`ee943e8c5db2f8f20ca7f03faa2a8d6302f44f98` before the run. Run: `run_ee943e8c/` (smc built from
that commit, SHA-256 `2e5df9278444b2696863b83ee45b74c5afa5f0a3ee4d0b0046a9def8af2ec3dc`).
Scoring material: `scoring/` (blinded packet, both sheets unchanged, key, packet builder).

Erratum: `PROTOCOL_ERRATA.md` (2026-12-27) corrects the shortened SHA-256 of
`original/daix_benchmarks.json` given in `PROTOCOL.md` section 3. It changes no input, run or score.

Four small tasks, one run each. This measures these four diagnostics and nothing else. It makes
no claim that any language is better, and no claim about anyone's productivity.

## 1. Scores per bug and language

"Old" is the original raw output in `original/daix_benchmarks.json`, rescored with the frozen
rules; "new" is this run. F is the main reading (scale as the findings applied it), P the literal
scale of `04_DAIX_BENCHMARK.md`. Each cell shows scorer A / scorer B. The published score is
copied from `original/03_DAIX_FINDINGS.md` section 3 and was not produced by these rules.

| Bug | Language | Published | Old F (A/B) | Old P (A/B) | New F (A/B) | New P (A/B) | What changed in the diagnostic |
|---|---|---:|---:|---:|---:|---:|---|
| 1 quad in `if` | Semantic | 2 | 2 / 2 | 3 / 3 | 3 / 3 | 3 / 3 | `range` was `null`; now line 3, columns 8-14 (the condition `sensor`). Message unchanged. |
| 1 | Rust | 3 | 2 / 2 | 2 / 2 | 2 / 2 | 2 / 2 | none (paths only) |
| 1 | Python | 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | none: silent escape, prints `ON_SILENT_BUG` |
| 2 missing arm | Semantic | 2 | 2 / 2 | 2 / 2 | 2 / 2 | 2 / 2 | `range` was `null`; now line 3, columns 11-12 (the `match` scrutinee `m`). Message unchanged; still no remedy. |
| 2 | Rust | 3 | 3 / 3 | 3 / 3 | 3 / 3 | 3 / 3 | none (paths only) |
| 2 | Python | 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | none: silent escape, prints `None` |
| 3 index 5 of 2 | Semantic | 1.5 | 2 / 2 | 2 / 2 | 2 / 2 | 2 / 2 | runtime message now adds `(length 2)`; still no line, still labelled `runtime type mismatch` |
| 3 | Rust | 3 | 2 / 2 | 2 / 2 | 2 / 2 | 2 / 2 | none (paths and thread id only) |
| 3 | Python | 3 | 2 / 2 | 2 / 2 | 2 / 2 | 2 / 2 | none (paths only) |
| 4 i32 for u32 | Semantic | 2 | 2 / 2 | 2 / 2 | 2 / 2 | 2 / 2 | `range` was `null`; now line 4, columns 13-19 (the callee name `take_u` on the call line). Message unchanged; still no remedy. |
| 4 | Rust | 3 | 3 / 3 | 3 / 3 | 3 / 3 | 3 / 3 | none (paths only) |
| 4 | Python | 0 | 0 / 0 | 0 / 0 | 0 / 0 | 0 / 0 | none: silent escape, prints `-4` |

## 2. Means (plain mean of four, three decimals)

| Language | Published | Old F | Old P | New F | New P |
|---|---:|---:|---:|---:|---:|
| Semantic | 1.875 | 2.000 | 2.250 | 2.250 | 2.250 |
| Rust | 3 | 2.500 | 2.500 | 2.500 | 2.500 |
| Python | 0.75 | 0.500 | 0.500 | 0.500 | 0.500 |

The published values are shown next to the rescoring and never mixed into it. The study's
`00_EXECUTIVE_SUMMARY.md` (not in this repository) gives 1.9 for Semantic and 2.9 for Rust; the
findings give 1.88 (mean 1.875) and 3.00.

## 3. Scorers and disagreements

- Scorer A and scorer B were two fresh agent instances. Neither ran the tasks; each saw only
  `SCORING_RULES.md` and the blinded `scoring/PACKET.md`, with item order shuffled by
  `random.Random(20262141)` and path prefixes shown as `<src>/`. Neither saw the other's sheet,
  the published scores, `PROTOCOL.md` or `03_DAIX_FINDINGS.md`. The key was attached only after
  both sheets were in.
- **Disagreements: none.** Both sheets give the same F and P score on all 24 items, so no
  settlement was needed. The reasons differ only in wording; both sheets are kept unchanged in
  `scoring/`.
- Both scorers, and the orchestrator who built the packet, are Claude-based agents. They are not
  fully independent of each other, and their full agreement should be read with that in mind.
  A separate review outside Duet follows.

## 4. Findings

1. Under one rule set, the old Semantic output scores 2.000 (F), not the published 1.875; the
   difference comes from bug 3, which the findings scored 1.5, a value the scale does not
   define. Rust and Python old outputs score lower than published (2.500 and 0.500) because the
   frozen rules do not count a statement of fact as a remedy (Rust bugs 1 and 3, Python bug 3).
2. On the current compiler, three of four Semantic diagnostics now carry a source range at the
   seeded defect (bugs 1, 2 and 4). Only bug 1 changes score under F (2 to 3), because its
   message already stated what must be written; bugs 2 and 4 now have exact locations but still
   state facts only, without a remedy.
3. Bug 3 (runtime out-of-bounds) still has no source location in Semantic, and the message still
   starts with `runtime type mismatch` although the defect is a bounds violation. The added
   `(length 2)` improves the cause, not the score.
4. Rust and Python outputs are unchanged apart from paths and the panic thread id.
5. No compiler defect was found: every Semantic task either was rejected at `check` or, for bug
   3, passed `check`, compiled and failed at run time with a bounds message, as before.

## 5. Limitations

- One run per task, four tasks: no statement about variance or about other diagnostics.
- Linux x86_64 instead of Windows; Python 3.13.18 instead of 3.13.17 (3.13.17 was not available
  and nothing else was downloaded); rustc 1.97.1 matches.
- `smc --version` is not accepted by this `smc`; `MANIFEST.json` keeps that receipt and
  `TOOLS.json` adds the same binary's `smc version --json` without repeating any task command.
- Python tracebacks print the absolute path of the throwaway run directory (`/tmp/sapa_b08_*`).
- The original runner did not keep the output of a successful `smc compile`, so in the packet
  only the first failing stage's output is shown for every item, old and new alike.
- The old Semantic outputs come from `smc` at `f9db74b6` on Windows, not rebuilt here; they are
  rescored as stored.
