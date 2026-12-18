# Semantic native ISA capability matrix and roadmap (SEP-W2, candidate)

OWNER addendum 2026-12-13: Semantic must know every processor instruction, target by target.
Order: x86-64, AArch64 (with Apple distinctions), RISC-V. Rules: no privileged execution on the
host, no verifier bypass, no silent fallback.

## Audit of what existed (before W2)

| Component | What it does | Gap |
|---|---|---|
| `semantic-core-backend` `BackendCaps` / `detect_x86_caps` / `detect_arm_caps` | 7 booleans (popcnt, bmi1, bmi2, avx2, avx512f, neon, sve) from host detection; picks scalar or auto kernels for quad tiles | Detection only. No instruction model, no encoding, no catalog, no per-target guarantees |
| SemCode / sm-vm | Portable bytecode with a verifier and capability bits (rev31 adds integer bit ops) | Portable only; no target-specific level |
| Stella / CPU profiles | Not found in this workspace (`grep -ri stella` finds nothing in crates/ or docs/) | Belongs to the hardware campaign; out of scope here and not restarted |

## Four levels (kept separate)

1. **Portable primitives** in the language and SemCode (`&`, `|`, `^`, `~`, `<<`, `>>` at rev31; next: popcount, clz, ctz, rotate, wide multiply) with the same result on every target.
2. **Typed intrinsics**: `x86_64::popcnt(x: u64) -> u32` style. Each one is gated on a target feature and checked statically against the declared target. A missing feature is a compile error, never an emulation.
3. **Explicit native/asm**: typed instruction values (this slice: `semantic_core_backend::isa_x86_64::X86Inst`) encoded after validating operands, features and policy. Native artifacts are a separate format. The SemCode verifier never admits native bytes.
4. **SemCode/VM**: unchanged. Native code is never a verifier bypass. Executing native artifacts needs a separate signed, sandboxed runner and an OWNER decision.

## Catalogs (generated, `docs/isa/catalog/`)

`node docs/isa/generate_catalog.mjs` rebuilds them offline and deterministically from the local toolchain (rustc 1.97.1): stdarch `core_arch` sources (intrinsic → `#[target_feature]` → `#[assert_instr]`) and `rustc --print target-features|cfg`.

| Target | Intrinsics (stdarch) | With asserted instruction | Distinct mnemonics | Target features |
|---|---|---|---|---|
| x86-64 (x86 + x86_64) | 6209 | 5675 | 939 | 199 (default: 3) |
| AArch64 (aarch64 + arm_shared) | 7909 | 7612 | 623 | 349 (linux default: 1; **apple-darwin default: 28**) |
| RISC-V 64 (riscv_shared + riscv64) | 130 | 128 | 24 | 349 (default: 8) |

Coverage honesty: stdarch lists the instructions *reachable through intrinsics*. It is not the full ISA. Not covered:

- the scalar base ISA (mov, jumps, addressing forms), system and privileged instructions, and x87;
- most RISC-V V (vector) instructions: they have no stable intrinsics here.

"All instructions" therefore needs a second source per architecture (next milestones R2–R4).

## Matrix (slice status)

| Capability | x86-64 | AArch64 | RISC-V |
|---|---|---|---|
| Feature catalog (generated) | DONE | DONE (Linux and Apple) | DONE |
| Intrinsic → mnemonic catalog (generated) | DONE | DONE | DONE (scalar crypto/bitmanip only) |
| Typed instruction model plus validation | SLICE: 19 forms (ALU rr, mov imm64, shifts, popcnt/lzcnt/tzcnt, BMI1 andn, nop, ret; rdtsc/cpuid/hlt modeled and refused) | TODO | TODO |
| Encoder reference tests | DONE: SDM vectors, plus an independent LLVM oracle that matches 19/19 byte for byte | TODO | TODO |
| Feature gating, no fallback | DONE (MissingFeature error) | TODO | TODO |
| Privileged and nondeterministic policy | DONE (refused by default; with explicit policy, bytes only) | TODO | TODO |
| Catalog ↔ encoder consistency test | DONE | TODO | TODO |
| Language surface (typed intrinsics) | TODO (R5) | TODO | TODO |
| Native artifact plus sandboxed runner | NOT AUTHORIZED (separate OWNER decision) | — | — |

## Dependency-ordered roadmap

- **R1** (this slice): catalogs, the x86-64 typed encoder with validation, and the LLVM oracle.
- **R2** x86-64 completeness. Memory operands (ModRM/SIB/disp/RIP), the full GPR ALU, jcc/call/jmp with relocations, and SSE/AVX VEX/EVEX forms. The table comes from a machine-readable source (LLVM `X86` TableGen via `llvm-tblgen --dump-json` when an LLVM toolchain is authorized, or Intel XED tables). Coverage is checked against the R1 mnemonic catalog. Every form has an LLVM oracle round-trip test.
- **R3** AArch64. A64 fixed-width encoder from the ARM machine-readable XML (needs an authorized download) or LLVM TableGen. The Apple profile (apple-m1+ default features, x18 reserved, no SVE) is modeled as its own target.
- **R4** RISC-V. RV64GC plus Zba/Zbb/Zbs/Zk* from riscv-opcodes (machine-readable), then V.
- **R5** Language level 2: `target` declarations in source, `#[target_feature]`-style gating, typed intrinsics lowered to the portable primitive when the target lacks the feature only if the source asks for the portable form explicitly (no silent fallback).
- **R6** Native artifact format plus verifier (structural checks, feature manifest). An OWNER decision is needed before any execution path.

Downloads (ARM XML, riscv-opcodes, XED) and an LLVM toolchain install were not authorized in this GO. R2–R4 sources are named, not fetched.

## SEP-W4 update (2026-12-13)

| Capability | x86-64 | AArch64 | RISC-V 64 |
|---|---|---|---|
| Full machine-readable instruction table | **DONE: Intel XED v2026.11.29, 1983 iclasses / 266 ISA sets / CPUID bits** | BLOCKED (ARM XML not fetchable, see catalog/PROVENANCE.md); LLVM MC vectors (2089) imported | **DONE: riscv-opcodes, 1010 rows / 86 extensions** |
| Typed encoder + validation | W2/W3 forms (39 mnemonics in the oracle) + XED iclass/CPL consistency test | **NEW `isa_aarch64`: 63 mnemonics** (add/sub reg+imm, logical, movz/movn/movk, div/shifts/smulh/umulh, rbit/rev/clz/cls, CSSC ctz/cnt/abs, madd/msub, csel family×14 conds, ldr/str b/h/w/x, LSE ldadd/ldclr/ldeor/ldset/swp, b/bl/b.cond/cbz/cbnz/br/blr/ret, nop; wfi/eret/svc/brk/mrs cntvct modeled and refused) | **NEW `isa_riscv64`: RV64I + M + Zba + Zbb + Zbs complete except fence/fence.tso**, Zicntr counters (refused as nondeterministic), ecall/ebreak/wfi/mret refused |
| Byte-level oracle | 563 LLVM cases (W3) | **780 cases byte-identical to LLVM 19.1.5** (`oracle/aarch64_llvm_oracle.tsv`) + 23 pinned forms equal to upstream LLVM MC CHECK vectors | **riscv-opcodes match/mask + field decode on every case (>600)**; 10 manual vectors |
| Feature gating, no fallback | DONE | DONE (lse, cssc; names checked against the rustc Apple and Linux feature catalogs) | DONE (m, zba, zbb, zbs, zicntr) |
| Apple distinction | — | **`Aarch64Target::APPLE_M1`: LSE on, CSSC off, x18 reserved → `ReservedRegister(18)`** | — |
| Source-level intrinsics (R5) | TODO (design in R2 doc) | TODO | TODO |
| Native execution | NOT AUTHORIZED | NOT AUTHORIZED | NOT AUTHORIZED |
