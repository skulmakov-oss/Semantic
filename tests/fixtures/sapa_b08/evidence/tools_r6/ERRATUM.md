# Evidence tools, revision R6: erratum and tests

Recorded 2026-12-29. R6 answers the two findings of Graphify run
`ee624027-8e8c-44be-8bd8-e3ffc3fe5929` on R5 (`dac488aad02dc0633e9b09b7eb28a26ff27d07d1`). It changes
one script and one test file. It changes no measurement, table, protocol or verdict: the #2139
criterion "O0 artifacts of previously compiling probes byte-identical" stays **not met**. The errata
in `../tools_r4/` and `../tools_r5/` stay valid for everything else.

## Changed files

The old revisions are in commit `4e0d0f12b228f78db01041aa053e0e7f176a5d3c` (R4) and, unchanged, in R5.

| File | Old Git blob | Old SHA-256 |
|---|---|---|
| `o0_causes/disasm_diff.py` | `56ef1819bdb2751c0a7965e071dc2399ef0ce332` | `0b59a1015df9a2c7824df46f1cbd305d37e6839f9a9725c31db05a945739f2aa` |
| `tools_r4/test_a09_disasm.py` | `7b54a6f9dfbe60e43181cb2eb671faff9747481b` | `7affae1fcbe6f04f6e06a11685bf27bda613b72863a530825e02cae32b8c5668` |

The frozen `o0_causes/disasm/` belongs to neither: it was made by blob
`6d6d21796b92192ff1e0cedaf744aa4cdb13675e` (see `../tools_r4/ERRATUM.md`) and was not regenerated.

**Manifests.** Older manifests are unchanged. On the current tree `sha256sum -c` differs for:

| Manifest | Entries that differ | Listed revision |
|---|---|---|
| `a09_order_fixed/SHA256SUMS.txt` | `a09_order.py` | see `../tools_r5/ERRATUM.md` |
| `o0_causes/SHA256SUMS.txt` | `disasm_diff.py` | see `../tools_r4/ERRATUM.md` |
| `tools_r4/SHA256SUMS.txt` | `a09_order_fixed/a09_order.py` | see `../tools_r5/ERRATUM.md` |
| `tools_r4/SHA256SUMS.txt` | `o0_causes/disasm_diff.py`, `tools_r4/test_a09_disasm.py` | table above |

`SHA256SUMS.txt` here lists the files of R6, relative to `evidence/`.

## Finding 1: the clean-run test of `a09_order.py`

`test_clean_run_keeps_the_frozen_row_shape` compared the rows with the frozen file by field names
only. The compile exit and the runs of all 8 rows were already checked by `assert_others_good`, and
the `--max-steps` threshold of one row by its own assertion. Not checked were the other 7 step
thresholds, all 8 frame thresholds and all 8 artifact hashes.

`assert_others_good` now also compares each whole row with `expected_row`, which follows from the
rules of the fake compiler and VM and not from the tool. The old assertions are kept, the comparison
with the frozen field names too. No fake value is compared with a recorded one.

With one threshold for all rows a mix-up between rows cannot be seen. So the fake VM can take a limit
per artifact, the fake artifact also names the optimisation level, and a new test,
`test_rows_with_different_quotas_are_not_mixed_up`, gives each row its own pair of limits.

`a09_order.py` had no defect here and is not changed.

## Finding 2: the probes file of `disasm_diff.py`

The probes file was read outside the guarded block, so a file that is missing or cannot be read ended
in a traceback and exit status 1. It was also decoded with the encoding of the locale: bytes that are
not UTF-8 gave a traceback or a list of unreadable names, depending on the machine.

R6 reads the file as UTF-8 inside the input check. The result is exit status 2 with
`[E_PROBES_READ]` or `[E_PROBES_UTF8]`, before the output directory is made or anything is compiled.
Valid lists are read as before: all probe names are ASCII, so the encoding makes no difference.

## Tests

    python3 -I -B -m unittest discover -s tests/fixtures/sapa_b08/evidence/tools_r6 -p 'test_*.py' -v

`test_a09_row_checks.py` changes one value of a clean report, keeps the keys, and requires the test
in `tools_r4` to fail; it does so for each of the 8 rows. `test_disasm_probes_file.py` tests the
second finding. With `SAPA_TOOLS_DIR` set to the `evidence/` directory of R5 both show the old state.

## Limits of R6

- `o0_causes/find_changes.py:29` reads its probes file in the way `disasm_diff.py` did. It is outside
  the two findings and is not changed.
- The file without read permission is imitated in the tests; the missing file, the directory in place
  of the file and the bad bytes are real.
