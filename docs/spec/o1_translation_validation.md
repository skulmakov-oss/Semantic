# O1 translation validation (SEP-W5T, G4-3)

`smc opt-validate <input.sm|project-root>` compiles the program to IR at O0
and at O1 and checks, function by function, that the O1 code simulates the O0
code (`crates/smc-cli/src/tv.rs`). It exits non-zero and names the function
and block if any function is not validated. The checker does not read the
optimizer's passes or trust their output.

## Rules

1. **Blocks and labels.** A run of labels is one block. A block that starts
   with `jmp M` is the same program point as `M` (what follows the jump is
   dead), and the hop is counted as an executed instruction. Labels are put
   into classes shared by both versions; a class naming two real blocks in
   one version is rejected.
2. **Symbolic execution per block.** Values are hash-consed terms. Events,
   compared in order with equal terms:
   - stores, calls, asserts and other effects;
   - every operation that may trap (checked arithmetic, division, indexing,
     collection/text growth, map access) unless a constant fold proved it does
     not trap, or the identical operation already ran on every path here;
   - reads of a slot not proven bound;
   - conditional branches.
   The terminator must be equal too.
3. **Constant folds are re-evaluated by the VM.** An operation whose operands
   are constants is emitted as a one-instruction SemCode function, verified,
   and run; the result replaces the term only if the VM returned a value.
4. **Must-analysis per version.** Facts at a block entry: a location's value
   as a term over entry slots and arguments, and relational facts that a
   register or slot holds the value of a slot. Facts must hold on every
   incoming edge. Classes of equal slots get one representative. A register
   whose value is an operation over values held by bound slots is rewritten
   over those slots. After 2·blocks+8 rounds a forced descent keeps only facts
   also present in the previous round. The result is accepted only when a
   further round changes nothing (an inductive invariant). A jump back into
   the entry block is rejected.
5. **Shared registers.** A register is equal in both versions at a block entry
   when a greatest fixpoint over the matched edges shows every predecessor
   leaves it equal.
6. **Steps.** For each block, O1 executes no more IR instructions and takes
   no more alias hops per branch than O0. O1 operations with a
   value-dependent VM charge (map access, `ConcatText`, `MakeSequence`,
   `SequencePush`, `SequencePrepend`; sm-vm `charge_steps`) are a
   sub-multiset of O0's with equal operand terms; builtin calls are events
   with equal operands.
7. **Emitter boundary.** The checker validates the very IR that is emitted
   (`sm_ir::compile_program_to_semcode_and_ir`: after derive
   expansion and staged consts, the same bytes as `smc compile`), and reads
   the artifact back with the VM's disassembler: every function has exactly
   one bytecode operation per non-label IR instruction, of the same kind, in
   order, at both levels.

## Established vs tested

| Claim | Status |
|---|---|
| For each validated function, every O0 execution is matched by O1 with the same events, traps and result | Established per program by the checker (trust base: term semantics, the `shape` instruction table, VM determinism, the VM for folds) |
| O1 never needs more IR instructions per block than O0 | Established per program |
| VM Steps of O1 never exceed O0 | Established per program relative to the VM's charging rules (one Step per dispatched operation plus the value-dependent charges listed in rule 6), which are part of the trust base; rules 6–7 are checked |
| The validated IR is the shipped code | Established per program (rule 7) |
| The passes are correct for all programs | **Not** established: the checker validates each compiled program; unvalidated programs are reported (fail-closed) |
| The checker rejects wrong O1 code | Tested (finite): 169 single-point mutants of a loop/branch/trap function, 167 rejected, 2 accepted and VM-equivalent on a 49-input grid containing traps; malformed IR (missing label, entry re-entry, duplicate label, dropped store, removed trap, missing function) rejected; the 2 accepted mutants are evidence only on that finite grid, not proofs of equivalence; a dropped or substituted instruction against the real artifact is detected by rule 7 |
| The checker accepts the real O1 output | Tested (finite): 40 seeded generated programs (loops, branches, redefinitions, copies, division) plus the 319-program corpus (253 repo fixtures + 66 SAPA probes): 319/319 validated |
