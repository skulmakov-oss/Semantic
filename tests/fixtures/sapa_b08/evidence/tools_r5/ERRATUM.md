# Evidence tools, revision R5: erratum, dispositions and tests

Recorded 2026-12-29. R5 changes one script, `a09_order_fixed/a09_order.py`. It changes no
measurement, table, protocol or verdict: the #2139 criterion "O0 artifacts of previously compiling
probes byte-identical" stays **not met**. `../tools_r4/ERRATUM.md` stays valid for everything else.

## The change

| Revision | Commit | Git blob | SHA-256 |
|---|---|---|---|
| that produced the frozen `a09.json` | `e33ca51c61d9e25e30fc52a33a835d67c2a3d4b2` | `2bef4c7b8afcbff8cd08839f9e5560ebda0672a4` | `9f3ddd69f8067640c3f5571e14069df2aaa8ac96b7c87f914312c79301612730` |
| R4, no record | `4e0d0f12b228f78db01041aa053e0e7f176a5d3c` | `530fbb7fe2d9d83a8dd8b184e39e607e1aeb5d8f` | `af6aaeecd7908081164aa50f60b6d7f5e71b039a84cfb1f780e12cac7d6c0061` |

R4 looked at a compiler's output through links (independent review, R4-A09-1). When a compiler that
exits 0 left a symbolic link or a hard link to a foreign file, R4 hashed and ran that file and
reported the row as good. R5 looks at the path itself and accepts only a non-empty regular file with
one name that can be opened. Anything else is a row without a hash or runs, and exit status 1:

| Output of the compiler | `error_kind` in R4 | in R5 |
|---|---|---|
| symbolic link to a file | none, accepted | `symlink_artifact` |
| hard link to a foreign file | none, accepted | `linked_artifact` |
| dangling link, link to a directory | `no_artifact` | `symlink_artifact` |
| junction or another Windows reparse point | `no_artifact` for a junction | `reparse_artifact` |
| directory | `no_artifact` | `not_regular_artifact` |
| empty file | `no_artifact` | `empty_artifact` |
| nothing | `no_artifact` | `no_artifact` |
| lookup or opening fails | `no_artifact`, or no report | `artifact_lookup_<type>`, `artifact_open_<type>` |

The frozen `a09.json` has no such row: all its rows have `compile_exit` 0 and come from `smc`, which
writes a plain file. It was not regenerated.

**Manifests.** Older manifests are unchanged. On the current tree `sha256sum -c` differs for
`a09_order.py` in `a09_order_fixed/SHA256SUMS.txt` (first blob above) and in
`tools_r4/SHA256SUMS.txt` (R4 blob above), and for `disasm_diff.py` in `o0_causes/SHA256SUMS.txt`
(see `../tools_r4/ERRATUM.md`). `SHA256SUMS.txt` here lists the files of R5, relative to `evidence/`.

## All 16 findings of the review of `e7bf9167`

Graphify run `6c606689-43a0-44ae-869b-d1490f3fbdb8`. Numbers are given where they are known; the
others are named by their GitHub discussion.

| Finding | Place | Disposition | Evidence |
|---|---|---|---|
| 1 | `original/B08/B08_bug2_missing_enum_arm.rs:3`, no `Mode::Fault` arm | intentional seeded defect, not changed | `SeededDefects` |
| 2 | `original/run_daix_benchmarks.py:992`, `ESCAPED` after a failed compile | true for the printed line; known limitation of a frozen file | the JSON keeps check and run separately; no recorded B08 case has it |
| 3, r5084239273 | `o0_identity.py`, setup failure | fixed in R4 | `tools_r4/test_o0_setup_errors.py` |
| 4 | `run_ee943e8c/run_b08.py:103`, skipped stages have no record | follows `PROTOCOL.md` section 4 (compile only on check exit 0); known limitation of a frozen file | the check exit is recorded |
| 5, r5084240313 | `a09_order.py`, hanging run | fixed in R4 | `tools_r4/test_a09_disasm.py` |
| r5084240343 | `a09_order.py`, hanging compile | fixed in R4 | same |
| r5084240354 | `disasm_diff.py`, failing disassembler | fixed in R4 | same |
| r5084239479 | `presence.py`, lines starting with `++` | fixed in R4 | `tools_r4/test_presence.py` |
| r5084239671 | `presence.py`, root commit | fixed in R4 | same |
| r5084239904 | `presence.py`, quoted paths | fixed in R4 | same |
| r5084240131 | `presence.py`, repeated renames | fixed in R4 | same |
| 10, `db44ba61299058a897e60049` | `presence.py:75`, line found anywhere in the file | true; documented heuristic, known limitation; a stronger metric needs separate approval | `PresenceIsLineMembership` |
| 13 | `original/B08/B08_bug2_missing_enum_arm.py:4`, `None` for `Mode.FAULT` | intentional seeded defect, not changed | `SeededDefects` |
| 14, `00c9f69909a936877ad17ae6` | `run_b08.py:112`, Python child inherits the environment | true; known limitation of a frozen file; a change needs separate approval | `Runner` |
| 15, `95f125516627f26de39d2d5d` | `run_b08.py:50` (reported at 46), output directory made before the inputs are checked | true; known limitation of a frozen file; a change needs separate approval | `Runner` |
| 16 | `original/B08/B08_bug1_quad_bool_coercion.py:5`, enum member is truthy | intentional seeded defect, not changed; the fixture uses `Quad.S`, and `Quad.N` is truthy too | `SeededDefects` |

### Finding 10: what the presence numbers mean

`presence.py` asks whether the trimmed text of an added line is anywhere in the same file at the
target. It ignores position and number of copies. So a reverted line still counts when the same text
is elsewhere in the file, three added copies count as three when one is left, and a line moved into
another function counts. Lines in other files do not count.

The closeout says exactly this in section 2 ("the same trimmed line exists in the same file", "a
present line does not prove identical behaviour"), so its statement stands. 14525 of 28155 is line
presence. It is not proof that a change survived, that behaviour is equal, or that code is
semantically equivalent. The metric and the 67 rows are not changed.

A future stronger metric, under its own name and next to this one, could count each line at most as
often as the target has it beyond the copies in the parent commit, or follow lines with
`git blame` from the target. It needs separate approval.

### Finding 14: environment of the Python child

`run_b08.py` removes only `RUST_BACKTRACE` and `PYTHONPATH` and starts `python3 <bid>.py`, as the
protocol says, without `-I`. Variables such as `PYTHONOPTIMIZE` or `PYTHONUSERBASE` would reach the
child, and the manifest records no environment. There is no sign that this affected the run: the four
recorded Python outputs are what the fixtures give. The records cannot exclude it either.
For a future run: start Python with `-I`, pass a listed minimal environment and record it.

### Finding 15: output directory before input check

`run_b08.py` creates `<out_dir>` with `exist_ok=False`, then checks the input hashes. After a
mismatch the empty directory stays and a retry with the same path ends in `FileExistsError`; the
scratch directory stays too. This fails safe: no command has run and nothing can be mistaken for a
result. The published run is complete and not affected. For a future runner: check the inputs first,
then create the directory.

## Tests

    python3 -I -B -m unittest discover -s tests/fixtures/sapa_b08/evidence/tools_r5 -p 'test_*.py' -v

`test_a09_artifact.py` tests the change; `SAPA_TOOLS_DIR` runs it against older scripts.
`test_known_limits.py` shows that the recorded limitations are real; it passes on R4 as well.

## Limits of R5

- The check is made once, after the compiler has exited. A process the compiler left behind could
  still swap the file afterwards. The VM gets the expected SHA-256, but of the file as it is then.
- The compiler is not confined: it can write anywhere the user can.
- `presence.py`, `o0_identity.py` and `disasm_diff.py` are those of R4.
