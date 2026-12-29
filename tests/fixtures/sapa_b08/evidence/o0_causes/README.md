# Causes of the 21 O0 differences (old cohort)

FIX R1, Finding 3. Recorded 2026-12-27 on the Duet cloud task; files copied here unchanged on
2026-12-29. Every comparison uses `../o0_identity/o0_identity.py` at revision R1 (fail-closed)
over the 78 pinned probes of `tests/fixtures/sapa_daix`. This directory is the **old cohort**
only: base `f9db74b6`, S7 `5ea469c1`, S8 `1f47c91b` and old `main` `ccb73432`. The compiler on
`main` after #2154 (`79e6c69d`) is compared separately in `../o0_fixed_main/`. Builds and
toolchain: `BUILDS.json`. No binary is committed.

The frozen `../o0_identity/o0_identity.json` was produced by the revision of `o0_identity.py` at
`2724c01e` (git blob `b8885130`). It is not rewritten. `cmp_base_oldmain.json` repeats the same
comparison with revision R1 and gives the same counts.

## Same binary, compiled twice (determinism)

| File | Binary | Compiling | Identical |
|---|---|---:|---:|
| `repeat_base.json` | base `505858ac` | 57 | 57 |
| `repeat_s7.json` | S7 `e6b24aba` | 63 | 63 |
| `repeat_s8.json` | S8 `5b844be7` | 65 | 65 |
| `repeat_oldmain.json` | old main `2e5df927` | 66 | 66 |

## Interval counts (78 probes each, every run exit 0, `ok: true`)

| File | Interval | identical | differs | baseline does not compile, candidate does | neither compiles |
|---|---|---:|---:|---:|---:|
| `cmp_s7_s8.json` | S7 → S8 | 63 | 0 | 2 | 13 |
| `cmp_base_oldmain.json` | base → old main | 36 | 21 | 9 | 12 |
| `cmp_base_s7.json` | base → S7 | 36 | 21 | 6 | 15 |
| `cmp_s8_oldmain.json` | S8 → old main | 65 | 0 | 1 | 12 |

S7 → S8 gives 63 of 63 identical. That agrees with the S8 claim "63/63 byte-identical"
(`gap04/o0_identity_final.json`, SHA-256 `8d0aa861…`), whose file is not public and was not
read; the agreement is with the claim, not a check of that file. All 21 differences between base
and old main already exist at S7, and base → S7 and base → old main list the same 21 probes.

## Responsible commits

`find_changes.py` built `smc` at the first-parent commits of `f9db74b6..5ea469c1` (44 commits) it
needed and split every interval whose end vectors differ for the 21 probes (`probes21.txt`) until
each change sat on one commit (`changes_base_s7.json`, `find.log`). It found two commits and no
other change between the ends. A change that reverts inside an interval would not be seen; none
is needed to explain the end vectors.

`disasm_diff.py` compiled each affected probe with the parent and the commit binary and diffed
`smc disasm` output (`disasm/<commit>/*.diff`, `disasm/<commit>/summary.json`; disassembler:
the `smc` of `79e6c69d`, whose disassembler is unchanged since `ccb73432`). Its artifact hashes
match `changes_base_s7.json`.

| Commit | Subject | Probes | Opcodes removed (one pattern per `a..b` loop) | Added |
|---|---|---:|---|---|
| `ca4551a7` | SEP-W3 GAP-04: single-bound test for literal range loops | 20 | exclusive range: `TUPLE_GET` 1, `JMP_IF` 3, `JMP` 2, `CMP_I32_LE` 1, `CMP_EQ` 1, `BOOL_AND` 1 (19 probes); inclusive range in `A05_main`: `JMP_IF` 2, `JMP` 2, `CMP_I32_LT` 1, `TUPLE_GET` 1, `BOOL_AND` 1 | none |
| `76218237` | SEP-W4: i8..u64 and checked `as` conversions (rev32) | 3 | none: the opcode multiset is unchanged; an unsuffixed integer literal on the left of a binary operator is loaded after the right operand (`crates/sm-ir/src/legacy_lowering.rs`, "A literal left operand is loaded after its peer") | none |

## The 21 probes

| Probe | Interval | Commit(s) | Disassembly difference | Cause class |
|---|---|---|---|---|
| `A01/A01_main.sm` | base → S7 | `ca4551a7`, `76218237` | exclusive-loop pattern removed 11 times; literal-left operands move after their peer | codegen: loop lowering; operand order |
| `A01/A01_neg_false_law.sm` | base → S7 | `ca4551a7`, `76218237` | exclusive-loop pattern removed 9 times; literal-left operands move | codegen: loop lowering; operand order |
| `A02/A02_main.sm` | base → S7 | `ca4551a7` | exclusive-loop pattern removed once | codegen: loop lowering |
| `A05/A05_main.sm` | base → S7 | `ca4551a7` | inclusive-loop pattern removed once | codegen: loop lowering |
| `A08/A08_flat.sm` | base → S7 | `ca4551a7` | exclusive-loop pattern removed once | codegen: loop lowering |
| `A09/A09_quota_frames.sm` | base → S7 | `76218237` | `1 + recurse(..)`: literal loaded after the call | operand order |
| `A10/A10_alg_n2.sm` | base → S7 | `ca4551a7` | exclusive-loop pattern removed 5 times | codegen: loop lowering |
| `A10/A10_alg_n4.sm` | base → S7 | `ca4551a7` | exclusive-loop pattern removed 5 times | codegen: loop lowering |
| `A10/A10_alg_n6.sm` | base → S7 | `ca4551a7` | exclusive-loop pattern removed 5 times | codegen: loop lowering |
| `A10/A10_alg_n8.sm` | base → S7 | `ca4551a7` | exclusive-loop pattern removed 5 times | codegen: loop lowering |
| `A10/A10_alg_n10.sm` | base → S7 | `ca4551a7` | exclusive-loop pattern removed 5 times | codegen: loop lowering |
| `A10/A10_arity_d2.sm` | base → S7 | `ca4551a7` | exclusive-loop pattern removed once | codegen: loop lowering |
| `A10/A10_arity_d4.sm` | base → S7 | `ca4551a7` | exclusive-loop pattern removed once | codegen: loop lowering |
| `A10/A10_arity_d8.sm` | base → S7 | `ca4551a7` | exclusive-loop pattern removed once | codegen: loop lowering |
| `A10/A10_arity_d16.sm` | base → S7 | `ca4551a7` | exclusive-loop pattern removed once | codegen: loop lowering |
| `A10/A10_arity_d32.sm` | base → S7 | `ca4551a7` | exclusive-loop pattern removed once | codegen: loop lowering |
| `A10/A10_ctx_c4.sm` | base → S7 | `ca4551a7` | exclusive-loop pattern removed 2 times | codegen: loop lowering |
| `A10/A10_ctx_c16.sm` | base → S7 | `ca4551a7` | exclusive-loop pattern removed 2 times | codegen: loop lowering |
| `A10/A10_ctx_c64.sm` | base → S7 | `ca4551a7` | exclusive-loop pattern removed 2 times | codegen: loop lowering |
| `A10/A10_ctx_c256.sm` | base → S7 | `ca4551a7` | exclusive-loop pattern removed 2 times | codegen: loop lowering |
| `daix/B01/B01.sm` | base → S7 | `ca4551a7` | exclusive-loop pattern removed once | codegen: loop lowering |

That is 14 A10 probes, not 15. No difference is left unexplained. The repeat counts are the
multiples of the removed opcodes in `disasm/ca4551a7/summary.json`. They match the `a..b` loops
compiled into the artifact, including imported files: `A01_core.sm` has 9, which
`A01_neg_false_law.sm` imports, and `A01_main.sm` imports it and adds 2.

The operand-order change of `76218237` is observable: `../a09_order_fixed/README.md`. It was
reported on 2026-12-27 and changed by #2154 (`79e6c69d`).
