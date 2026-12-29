# Evidence tools, revision R4: erratum and tests

Recorded 2026-12-29. R4 changes four scripts under `evidence/` after eight review findings on
`e7bf9167`. It changes no measurement, table or verdict. In particular the #2139 criterion "O0
artifacts of previously compiling probes byte-identical" stays **not met**.

## Which revision produced which record

The records below are frozen and were not regenerated. Each belongs to the script revision named
here, not to the file now at that path. `git cat-file blob <blob>` prints the exact old script.

| Script | Frozen record | Commit | Git blob | SHA-256 |
|---|---|---|---|---|
| `s8_presence/presence.py` | `presence_s8.jsonl` | `2724c01e87140db450c97b6133d53d7a57a75d02` | `e4902df35d663b9d69c9958f0bdc49c0697113e3` | `a46fbda126f530b33d6e487ece2dd4d3b75a5a00b387de0004857d875ad07b89` |
| `a09_order_fixed/a09_order.py` | `a09.json` | `e33ca51c61d9e25e30fc52a33a835d67c2a3d4b2` | `2bef4c7b8afcbff8cd08839f9e5560ebda0672a4` | `9f3ddd69f8067640c3f5571e14069df2aaa8ac96b7c87f914312c79301612730` |
| `o0_causes/disasm_diff.py` | `disasm/` | `e33ca51c61d9e25e30fc52a33a835d67c2a3d4b2` | `6d6d21796b92192ff1e0cedaf744aa4cdb13675e` | `7dadf0547dab78838ac572e132e1a9f89773930d85d691064cf0a852a3192b37` |
| `o0_identity/o0_identity.py` (R3) | none | `e7bf916766c6aad17708b14ea2f01e2f82f71324` | `b74196aefc844ae314d7a649089247c496e1551e` | `ca33578eb44b9b708836c9e65d0f598adcca83c9889ccef9faf9c9eb1278dfb5` |

`o0_identity.json` was produced at `2724c01e` (blob `b8885130`) and the files in `o0_causes/` and
`o0_fixed_main/` with revision R1, as their README files say.

**Old manifests.** `a09_order_fixed/SHA256SUMS.txt` and `o0_causes/SHA256SUMS.txt` are unchanged and
list the old `a09_order.py` and `disasm_diff.py`. `sha256sum -c` on the current tree therefore
reports exactly those two entries as different; every other entry verifies, and the two entries
verify against the blobs above. The scripts of R4 are listed in `SHA256SUMS.txt` here, with paths
relative to `evidence/`.

## Findings and changes

| # | Script | Before | R4 |
|---:|---|---|---|
| 1 | `o0_identity.py` | an OS error while one probe was prepared ended the run without a report | `error:setup_<type>` for that probe, all 78 rows, exit 1; also `error:artifact_io_<type>` for an unreadable artifact |
| 2 | `presence.py` | an added line whose text starts with `++` was taken for a diff header | lines are read by the counts of the hunk header |
| 3 | `presence.py` | `IndexError` at a commit without a parent | compared with the empty tree; a parent cut off by a shallow clone is an error, exit 2 |
| 4 | `presence.py` | quoted paths were looked up as written and reported missing | NUL-separated paths; one that is not UTF-8 is refused, exit 2 |
| 5 | `presence.py` | a later rename of the same old path replaced the earlier one | renames are followed along the history from each commit; several surviving candidates are `ambiguous`, count nothing, exit 1 |
| 6 | `a09_order.py` | a run over the time limit lost the report | `error:timeout` for that point, every row kept, exit 1; it is no quota, trap or threshold |
| 7 | `a09_order.py` | a compile over the time limit lost the report | row with `error_kind: compile_timeout`; a partial or stale artifact is never run |
| 8 | `disasm_diff.py` | a failing disassembler lost the summary; there was no time limit | `error:disasm_<reason>` per side, every probe in `summary.json`, exit 1 |

Defects next to these, found while fixing them and covered by the same tests: `presence.py` took a
directory at the target for a file, let glob characters in a path select other files, and reported
an unknown target ref as "nothing present"; `disasm_diff.py` accepted empty output and an empty
probe list, decoded output with the locale's encoding and overwrote earlier results.

`presence.py` R4 on the same range and target (`f9db74b6..1f47c91b`, `ccb73432`) gives the frozen
`presence_s8.jsonl` byte for byte: 67 rows, 14525 of 28155 significant added lines present, exit 0.
The defects above do not occur in that range.

## Tests

    python3 -I -B -m unittest discover -s tests/fixtures/sapa_b08/evidence/tools_r4 -p 'test_*.py' -v

Standard library and `git` only; the compiler, VM and disassembler are fakes. With `SAPA_TOOLS_DIR`
set to a directory holding the old scripts the same tests run against those. The 79 tests of
`o0_identity/test_o0_identity.py` are kept; the only change there is the pinned revision label in
`test_full_78_probe_fake_run`, `"R3"` to `"R4"`, as in the round before.

## Limits

- `a09_order.py` still tries every point of a sweep after a timeout, so a VM that always hangs costs
  one time limit per point.
- `presence.py` does not follow a rename made by a merge commit itself, and git decides by
  similarity what a rename is. It remains a line-level heuristic: a line counts as present when the
  same trimmed line is anywhere in the file at the target.
