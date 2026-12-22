# O1 translation validation (SEP-W5T, G4-3)

`smc opt-validate <input.sm|project-root>` compiles the program to IR at O0
and at O1 and checks, function by function, that the O1 code simulates the O0
code (`crates/smc-cli/src/tv.rs`). It exits non-zero and names the function
and block if any function is not validated. The checker does not read the
optimizer's passes or trust their output.

## Rules (hardened in S12-03)

1. **Blocks, labels and module bijection.** Every function name must be unique
   in both O0 and O1, with exact name bijection and equal callable signatures
   (`f0.params == f1.params`). Empty labels, cross-group duplicate labels
   (whether real or alias blocks), and jumps to undefined labels are rejected
   fail-closed without panicking. A run of consecutive labels is one block; a
   block starting with `jmp M` is an alias for `M`, and entry alias hops
   (`hops[""]`) are counted at entry. Labels are put into classes shared by
   both versions; a class naming two real blocks in one version is rejected.
2. **Symbolic execution per block & uninitialized registers.** Values are
   hash-consed terms. Events, compared in order with equal terms:
   - `WriteSite(id)` checks for `StoreVar` / `MakeRecord` carrying a
     `WriteSiteId` (emitted before source-register reads, matching `sm-vm`'s
     top-of-dispatch `check_write_execution_site` trap order);
   - reads of any register not proven initialized on every path from function
     entry (where ONLY parameter registers `0..f.params.len()` are initialized);
   - stores, calls, asserts and other effects;
   - every operation that may trap (checked arithmetic, division, indexing,
     collection/text growth, map access, `CmpEq`, `CmpNe`, `AdtTag`,
     `SequenceLen`, `SequenceIsEmpty`, `SequenceContains`) unless a constant
     fold proved it does not trap, or the identical operation already ran on
     every path here;
   - reads of a slot not proven bound;
   - conditional branches.
   The terminator must be equal too.
3. **Constant folds are re-evaluated by the VM.** An operation whose operands
   are constants is emitted as a one-instruction SemCode function (remapping
   `uses` to `0..n` with checked `u16` bounds and `dst` to its `uses` slot if
   `dst` aliases a used register or to `n` otherwise, with `Ret` returning that
   exact `ret_reg`), verified, and run; the result replaces the term only if
   the VM returned a value.
4. **Must-analysis per version.** Facts at a block entry: initialized register
   set `init_regs`, a location's value as a term over entry slots and
   arguments, and relational facts that a register or slot holds the value of a
   slot. Facts must hold on every incoming edge (meet intersection). Classes of
   equal slots get one representative. A register whose value is an operation
   over values held by bound slots is rewritten over those slots. After
   2·blocks+8 rounds a forced descent keeps only facts also present in the
   previous round. The result is accepted only when a further round changes
   nothing (an inductive invariant). A jump back into the entry block is
   rejected.
5. **Shared registers & ownership coherence.** At function entry ONLY parameter
   registers `0..f0.params.len()` are shared; at other blocks a register is
   shared when a greatest fixpoint over matched edges shows every predecessor
   leaves it equal. Both O0 and O1 must pass `validate_activation_sites` and
   `validate_write_sites`, and must match on `FrameEntry` Borrow `AccessPath`
   multisets and every reachable `ActivationSiteId` Borrow / `WriteSiteId`
   Write `AccessPath`.
6. **Prefix/block-exit Steps & register quota.** Entry alias hops are included
   in the entry block's initial Step count. At **every** observable event
   (taken conditional branches checking both pre-branch base Steps and
   branch+hop Steps, traps, asserts, stores, effects, write-site checks, and
   uninitialized-register reads) AND at block exit:
   - O1 executes no more IR instructions than O0;
   - O1's defined-register set is a subset of O0's (bounding
     `QuotaKind::Registers`);
   - O1's prefix multiset of value-charged operations (map access,
     `ConcatText`, `MakeSequence`, `SequencePush`, `SequencePrepend`) is a
     sub-multiset of O0's with equal operand terms.
7. **Binary-exact emitter boundary.** `emitted_matches` decodes the shipped
   SemCode artifact directly via `sm_format::semcode_decode::decode_semcode`
   (no text-disassembly truncation) and verifies: header revision (rejecting
   `EVR0`), exact function-set bijection (no duplicates or extra functions),
   standalone `validate_activation_sites` / `validate_write_sites`, exact
   `SIG0` parameter families, instruction-by-instruction exact `Opcode`,
   registers, immediates (`f64::to_bits()`, `fx`, `i32`, `u32`, `u16`, `bool`,
   `QuadVal`), resolved string-table entries, jump target PCs against
   `label_pc` (rejecting empty or non-consecutive duplicate labels), `ADT0`
   descriptor consistency for every `MakeAdt`/`AdtTag`/`AdtGet` on
   ADT-enabled revisions, zero trailing bytes, exact `OWN0` `borrowed_paths` /
   `write_paths` with every IR anchor claimed by `OWN0`, and fail-closed
   rejection of pre-anchor revisions (`rev < 21`) carrying IR ownership sites.
   Non-semantic metadata (`DBG0` debug symbols/line numbers and unreferenced
   string-table entries) is intentionally not constrained by `emitted_matches`.

## Remaining TCB & Established vs Tested

Remaining Trusted Computing Base (after removing the emitter from the TCB for
validated artifacts): frontend lowering (source→O0, including the
well-typed-IR assumption for remaining `C::Pure` scalar/boolean/quad ops),
`tv.rs` (`shape`, `charged`, symbolic block checker), `sm-format` decoder,
`sm-verify`, and `sm-vm` (including post-emission consumption/liveness planner
& cost models).

| Claim | Status |
|---|---|
| For each validated function, every O0 execution is matched by O1 with the same events, traps, ownership checks and result | Established per program by the checker |
| O1 never needs more IR instructions or defined registers at any branch/trap/effect prefix or block exit than O0 | Established per program (rules 1, 6) |
| VM Steps and `QuotaKind::Registers` of O1 never exceed O0 | Established per program relative to VM charging rules (rules 6–7) |
| All verified semantic sections (`header`, `SIG0`, bytecode opcodes/operands/jumps/resolved strings, `OWN0` paths/anchors, `ADT0` descriptors for used ADT ops) of the shipped SemCode artifact match the validated IR | Established per program (rule 7; `DBG0` and unreferenced string-table entries are unchecked non-semantic metadata) |
| The O1 passes (`StructuralCleanupPass`, `CrystalFoldPass`, `LoadPropagationPass`) are universally correct for all arbitrary programs | **Not** established universally: the checker validates each compiled program per-artifact and fails closed on any violation |
| The checker rejects wrong O1 code and emitter corruptions | Tested (finite): single-point mutants of loop/branch/trap functions (checking result, Steps `<= O0`, asserts, and effects/observations), plus malformed IR & emitter corruption suite (dangling non-alias jumps, duplicate alias/empty labels, uninitialized regs, trapping `CmpEq` fold/drop, prefix Step shifts before branches/traps/effects including reduced-alias-hop masking, extra defined registers, entry alias hops, signature/duplicate-fn/ownership tampering, pre-anchor ownership sites, standalone unclaimed sites, and binary operand/immediate/string/jump/extra-fn/`SIG0`/`OWN0`/`ADT0` corruptions) |
| The checker accepts the real O1 output | Tested (finite): seeded generated programs plus the 319-program corpus |
