# Native ISA R2 (SEP-W3): encoding coverage and source-level intrinsic design (candidate)

## Status by level (no level implies the next)

| Level | x86-64 | AArch64 | RISC-V 64 |
|---|---|---|---|
| Catalog: mnemonic→feature map generated from rustc stdarch | 939 mnemonics, 199 target features | 622 mnemonics, 349 features | 24 mnemonics, 349 features |
| Typed encoding (`semantic-core-backend::isa_x86_64`) | reg-reg ALU/mov, imm64 mov, shifts, popcnt/lzcnt/tzcnt/andn (W2); **W3: memory operands (ModRM/SIB/disp0/8/32/RIP), group-1 ALU imm8/imm32 incl. accumulator form, rel32 jcc×16/jmp/call** | none | none |
| Encoding oracle | **563 cases byte-identical to LLVM 19.1.5** (`docs/isa/oracle/x86_64_llvm_oracle.tsv`, regenerated offline by `regenerate.mjs` with Visual Studio's bundled clang/llvm-objdump) | — | — |
| Source integration (Semantic syntax → encoder) | design below, **not implemented** | — | — |
| Execution of emitted bytes | **none, by design** (bytes only; privileged and nondeterministic forms are refused unless an explicit `EncodePolicy` admits them) | — | — |

Validation before encoding: target features (no silent fallback), privilege, determinism, shift count `<64`, SIB scale
∈{1,2,4,8}, and the rule that `rsp` cannot be an index. Every form records `reads_memory`/`writes_memory`.

## Dependencies (not obtained; would need explicit permission)
- Full x86 coverage (operand-form tables beyond hand-written forms): LLVM `X86.td` TableGen output or Intel XED tables. The only
  offline LLVM here is the Visual Studio clang 19 binary, without llvm-tblgen or .td sources.
- AArch64 encodings: the ARM A64 machine-readable XML (ARM, license terms apply). RISC-V: `riscv-opcodes` (BSD). No AArch64 or
  RISC-V assembler is available offline to act as an oracle (the VS clang may support `--target=aarch64`; untested).

## Source-level intrinsic design (proposal for OWNER review)
1. **The target is explicit and per-module:** `#![target(x86_64, features = "popcnt,bmi1")]`. No feature is implied by the host.
   Detection is a separate, reporting-only API.
2. **Intrinsics are typed functions in a target namespace,** for example `x86::popcnt(x: u64) -> u64` and
   `x86::lzcnt(x: u64) -> u64`. Each binds to exactly one catalog mnemonic. The checker rejects a call whose catalog feature
   is not in the module's target set, with the diagnostic "requires feature 'popcnt'". There is no software fallback unless the
   source says so with `x86::popcnt_or(x, fallback_fn)`.
3. **Portable SemCode keeps a `NativeCall{target, mnemonic, operands}` opcode only behind a new capability bit.** The portable VM
   refuses it, which preserves determinism. A native backend lowers it through `X86Inst::encode`.
4. **Memory-touching and privileged intrinsics** (`x86::load`, `rdtsc`, `cpuid`, `hlt`) require an `unsafe(native)` block plus a
   capability grant that the profile records, matching the encoder's `EncodePolicy`. They are never admitted under the
   `pure` profile.
5. **Verification:** every intrinsic gets (a) an LLVM-oracle encoding test, as here, (b) a reference semantics function in
   Semantic (for example a popcount loop), and (c) an equivalence test of encoder vs. reference, but only on hosts that execute
   natively and only under an explicit test feature.
