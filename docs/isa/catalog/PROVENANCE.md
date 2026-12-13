# Provenance of imported ISA reference data (SEP-W4, fetched 2026-12-13)

All sources are public, fetched once over HTTPS from the authoritative upstream, pinned by
revision and SHA-256, and parsed as **data only** by `docs/isa/import_reference_tables.mjs`
(no downloaded script, build file or executable was run). The archives and extracted trees are
kept outside the repository in the W4 evidence root (`research/isa/`).

| Source | Upstream / revision | Archive SHA-256 | License | Derived file |
|---|---|---|---|---|
| riscv-opcodes | github.com/riscv/riscv-opcodes @ a97ddb2afb310d34f681ef0e41845a4130b5decb (2026-12-03) | 69405fd452db99629364077556fdb97c214292a2badc72b22e788f87f09529ac | BSD-3-Clause (RISC-V International) | `riscv64_opcodes.tsv` (1010 rows, 86 extension files; `kind` marks assembler pseudo rows) |
| Intel XED | github.com/intelxed/xed tag v2026.11.29 @ 65b44abb914477fa25fbe78f0dcc6abd4d6586f1 | 973ecb2a2f11952086462eccd4672157e86dc29ebf57d57bd9024a1bbb0ae5ed | Apache-2.0 | `x86_64_xed_iclasses.tsv` (9288 pattern records, 1983 iclasses, 266 ISA sets, CPUID bits from cpuid.xed.txt) |
| LLVM MC tests | llvm-project tag llvmorg-19.1.5, llvm/test/MC/AArch64/basic-a64-instructions.s | 4a770df92fc444ecc97ddf506e587bc7f0359878d72a8d5d7c69fde41d6d1879 | Apache-2.0 WITH LLVM-exception (LICENSE.TXT sha256 8d85c105…) | `../oracle/aarch64_llvm_mc_vectors.tsv` (2089 vectors) |

Regenerate: `node docs/isa/import_reference_tables.mjs <riscv-opcodes dir> <xed dir> <basic-a64-instructions.s>`.

## Blockers recorded (not worked around)
- **ARM A64 machine-readable XML / AARCHMRS**: the permalink URLs tried on developer.arm.com
  returned 404, and the download portal is not resolvable without its interactive web UI. It was not
  fetched; no licence was accepted on the OWNER's behalf. AArch64 catalogs therefore remain stdarch-derived
  (623 mnemonics) plus the LLVM MC vectors; a full A64 catalog needs that XML.
- **LLVM X86 TableGen**: `X86*.td` needs `llvm-tblgen` to flatten. It is not present locally and
  installing toolchains is not authorized, so XED was used as the machine-readable x86 table.
- **RISC-V assembler oracle**: the Visual Studio LLVM has no RISC-V target registered, so the RV64
  encoder is checked against riscv-opcodes match/mask plus per-field decoding (independent of the
  hand-written encoder), not against an assembler.
