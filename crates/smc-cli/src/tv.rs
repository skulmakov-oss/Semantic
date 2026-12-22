//! SEP-W5T / G4-3: checked translation validation of the O1 pipeline.
//!
//! For every function, the validator checks that the O1 IR simulates the O0
//! IR block by block, without trusting the optimizer:
//!
//! - **Blocks** are cut at labels (a run of consecutive labels is one block,
//!   named by its first label). Starting at the entry, each reachable O0
//!   block must exist in O1 under the same name.
//! - **Events.** Each block is executed symbolically in both versions. Values
//!   are hash-consed terms over the block-entry state. A block produces a
//!   sequence of observable events: stores, calls, asserts, effects, every
//!   operation that may trap (division, checked arithmetic, indexing, text and
//!   collection growth, map access), loads of a slot not provably bound, and
//!   branches. It ends in a terminator (`goto`, `ret`). Both versions must
//!   produce the same events with equal terms, and the same terminator.
//! - **Normalizations** are justified independently. An operation with
//!   constant operands is evaluated by the VM itself, and folds to that
//!   constant only if the VM returns without trapping. A trapping operation
//!   identical to an earlier one in the same block cannot trap again (the VM
//!   is deterministic). A branch on a constant goes one way.
//! - **Cross-block state.** Slots are equal at a block entry (stores are
//!   events). Each version gets the validator's own forward must-analysis:
//!   a location's value as a term over entry slots and arguments, and
//!   relational facts "register r / slot y holds the value of slot x" that
//!   hold on every incoming edge (normalized to one representative per class
//!   of equal slots). After 2·blocks+8 free rounds a block keeps only facts it
//!   also had in the previous round, so the iteration terminates; whatever it
//!   ends on is accepted only if one more round changes nothing, i.e. every
//!   fact is re-established by every incoming edge (an inductive invariant).
//!   A jump back into the entry block is rejected (entry facts assume the
//!   arguments). A register is shared between the versions when a
//!   greatest-fixpoint check shows every predecessor edge leaves it equal.
//!   Anything else is version-private, and if it reaches an event the
//!   function is rejected.
//! - **Steps & registers.** Along the matched path, O1 executes no more IR
//!   instructions than O0 before any observable event (both pre-event base
//!   Steps and branch+hop Steps) or at block exit (counting entry alias hops),
//!   defines a subset of O0's defined registers (bounding `QuotaKind::Registers`),
//!   and executes a sub-multiset of O0's value-charged operations with equal
//!   operands. `emitted_matches` independently decodes the shipped SemCode
//!   artifact (`header`, `SIG0`, bytecode opcodes/operands/strings/jumps,
//!   `OWN0` paths/anchors, and `ADT0` descriptors) to remove the emitter from
//!   the TCB for validated artifacts.
//!
//! What this establishes: for the validated function, every O0 execution is
//! matched by the O1 execution with the same events, traps, ownership checks
//! and result, with no more IR instructions or defined registers per block or
//! event prefix. Remaining trust base: frontend lowering (source -> O0,
//! including well-typedness of `C::Pure` scalar ops), `tv.rs` (`shape`,
//! `charged`, symbolic checker), `sm-format` decoder, `sm-verify`, and `sm-vm`
//! (including post-emission liveness planner and cost models). What it does
//! not: it validates each compiled artifact rather than proving pass
//! universality for arbitrary programs. Rejection is fail-closed.

use std::collections::{BTreeMap, BTreeSet};

use sm_format::semcode_decode::{
    decode_semcode, DecodedAccessPath, DecodedAccessPathComponent, DecodedBorrowActivation,
    DecodedWriteExecution,
};
use sm_format::semcode_format::{
    read_f64_le, read_i32_le, read_u16_le, read_u32_le, read_u8, Opcode,
    SEMCODE_ADT_DESCRIPTOR_MIN_REVISION, SEMCODE_EVR0_MIN_REVISION,
    SEMCODE_OWNERSHIP_ANCHOR_MIN_REVISION, SEMCODE_SIGNATURE_MIN_REVISION,
};
use sm_ir::{
    AccessPath, ActivationSiteId, IrFunction, IrInstr, OwnershipPathEventKind, PathComponent,
    WriteSiteId,
};
use sm_verify::verify_semcode_token_with_quotas;
use sm_vm::{run_verified_function_semcode_observing_asserts, Value};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum C {
    Pure,
    Trap,
    Effect,
    Control,
    Load,
    Store,
}

struct Shape {
    def: Option<u16>,
    uses: Vec<u16>,
    key: String,
    class: C,
}

/// The validator's own operand table (generated from the `IrInstr`
/// definition, independent of the optimizer's register visitor): the defined
/// register, the used registers in order, the immediates, and the class.
fn shape(i: &IrInstr) -> Shape {
    use IrInstr as I;
    #[allow(unused_variables)]
    match i {
        I::Label { name } => Shape {
            def: None,
            uses: Vec::new(),
            key: format!("Label{:?}", (name,)),
            class: C::Control,
        },
        I::LoadQ { dst, val } => Shape {
            def: Some(*dst),
            uses: Vec::new(),
            key: format!("LoadQ{:?}", (val,)),
            class: C::Pure,
        },
        I::LoadBool { dst, val } => Shape {
            def: Some(*dst),
            uses: Vec::new(),
            key: format!("LoadBool{:?}", (val,)),
            class: C::Pure,
        },
        I::LoadI32 { dst, val } => Shape {
            def: Some(*dst),
            uses: Vec::new(),
            key: format!("LoadI32{:?}", (val,)),
            class: C::Pure,
        },
        I::LoadU32 { dst, val } => Shape {
            def: Some(*dst),
            uses: Vec::new(),
            key: format!("LoadU32{:?}", (val,)),
            class: C::Pure,
        },
        I::LoadF64 { dst, val } => Shape {
            def: Some(*dst),
            uses: Vec::new(),
            key: format!("LoadF64{:?}", (val,)),
            class: C::Pure,
        },
        I::LoadFx { dst, val } => Shape {
            def: Some(*dst),
            uses: Vec::new(),
            key: format!("LoadFx{:?}", (val,)),
            class: C::Pure,
        },
        I::LoadText { dst, val } => Shape {
            def: Some(*dst),
            uses: Vec::new(),
            key: format!("LoadText{:?}", (val,)),
            class: C::Pure,
        },
        I::ConcatText { dst, lhs, rhs } => Shape {
            def: Some(*dst),
            uses: {
                let u: Vec<u16> = vec![*lhs, *rhs];
                u
            },
            key: "ConcatText".to_string(),
            class: C::Trap,
        },
        I::MakeSequence { dst, items } => Shape {
            def: Some(*dst),
            uses: {
                let mut u: Vec<u16> = Vec::new();
                u.extend(items.iter().copied());
                u
            },
            key: "MakeSequence".to_string(),
            class: C::Trap,
        },
        I::SequenceLen { dst, src } => Shape {
            def: Some(*dst),
            uses: {
                let u: Vec<u16> = vec![*src];
                u
            },
            key: "SequenceLen".to_string(),
            class: C::Trap,
        },
        I::SequenceIsEmpty { dst, src } => Shape {
            def: Some(*dst),
            uses: {
                let u: Vec<u16> = vec![*src];
                u
            },
            key: "SequenceIsEmpty".to_string(),
            class: C::Trap,
        },
        I::SequenceContains { dst, seq, val } => Shape {
            def: Some(*dst),
            uses: {
                let u: Vec<u16> = vec![*seq, *val];
                u
            },
            key: "SequenceContains".to_string(),
            class: C::Trap,
        },
        I::SequencePush { dst, seq, val } => Shape {
            def: Some(*dst),
            uses: {
                let u: Vec<u16> = vec![*seq, *val];
                u
            },
            key: "SequencePush".to_string(),
            class: C::Trap,
        },
        I::SequencePrepend { dst, seq, val } => Shape {
            def: Some(*dst),
            uses: {
                let u: Vec<u16> = vec![*seq, *val];
                u
            },
            key: "SequencePrepend".to_string(),
            class: C::Trap,
        },
        I::SequencePop { dst, src } => Shape {
            def: Some(*dst),
            uses: {
                let u: Vec<u16> = vec![*src];
                u
            },
            key: "SequencePop".to_string(),
            class: C::Trap,
        },
        I::MapEmpty { dst } => Shape {
            def: Some(*dst),
            uses: Vec::new(),
            key: "MapEmpty".to_string(),
            class: C::Pure,
        },
        I::MapContains { dst, map, key } => Shape {
            def: Some(*dst),
            uses: {
                let u: Vec<u16> = vec![*map, *key];
                u
            },
            key: "MapContains".to_string(),
            class: C::Trap,
        },
        I::MapGet {
            dst,
            map,
            key,
            default_val,
        } => Shape {
            def: Some(*dst),
            uses: {
                let u: Vec<u16> = vec![*map, *key, *default_val];
                u
            },
            key: "MapGet".to_string(),
            class: C::Trap,
        },
        I::MapSet { dst, map, key, val } => Shape {
            def: Some(*dst),
            uses: {
                let u: Vec<u16> = vec![*map, *key, *val];
                u
            },
            key: "MapSet".to_string(),
            class: C::Trap,
        },
        I::RngSeed { dst, seed } => Shape {
            def: Some(*dst),
            uses: {
                let u: Vec<u16> = vec![*seed];
                u
            },
            key: "RngSeed".to_string(),
            class: C::Effect,
        },
        I::RngNextI32 { dst, lo, hi } => Shape {
            def: Some(*dst),
            uses: {
                let u: Vec<u16> = vec![*lo, *hi];
                u
            },
            key: "RngNextI32".to_string(),
            class: C::Effect,
        },
        I::MakeClosure {
            dst,
            name,
            captures,
        } => Shape {
            def: Some(*dst),
            uses: {
                let mut u: Vec<u16> = Vec::new();
                u.extend(captures.iter().copied());
                u
            },
            key: format!("MakeClosure{:?}", (name,)),
            class: C::Pure,
        },
        I::SequenceGet { dst, src, index } => Shape {
            def: Some(*dst),
            uses: {
                let u: Vec<u16> = vec![*src, *index];
                u
            },
            key: "SequenceGet".to_string(),
            class: C::Trap,
        },
        I::ClosureCall { dst, closure, arg } => Shape {
            def: *dst,
            uses: {
                let u: Vec<u16> = vec![*closure, *arg];
                u
            },
            key: "ClosureCall".to_string(),
            class: C::Effect,
        },
        I::AddFx { dst, lhs, rhs } => Shape {
            def: Some(*dst),
            uses: {
                let u: Vec<u16> = vec![*lhs, *rhs];
                u
            },
            key: "AddFx".to_string(),
            class: C::Trap,
        },
        I::SubFx { dst, lhs, rhs } => Shape {
            def: Some(*dst),
            uses: {
                let u: Vec<u16> = vec![*lhs, *rhs];
                u
            },
            key: "SubFx".to_string(),
            class: C::Trap,
        },
        I::MulFx { dst, lhs, rhs } => Shape {
            def: Some(*dst),
            uses: {
                let u: Vec<u16> = vec![*lhs, *rhs];
                u
            },
            key: "MulFx".to_string(),
            class: C::Trap,
        },
        I::DivFx { dst, lhs, rhs } => Shape {
            def: Some(*dst),
            uses: {
                let u: Vec<u16> = vec![*lhs, *rhs];
                u
            },
            key: "DivFx".to_string(),
            class: C::Trap,
        },
        I::MakeTuple { dst, items } => Shape {
            def: Some(*dst),
            uses: {
                let mut u: Vec<u16> = Vec::new();
                u.extend(items.iter().copied());
                u
            },
            key: "MakeTuple".to_string(),
            class: C::Pure,
        },
        I::MakeRecord {
            dst,
            name,
            items,
            write_site,
        } => Shape {
            def: Some(*dst),
            uses: {
                let mut u: Vec<u16> = Vec::new();
                u.extend(items.iter().copied());
                u
            },
            key: format!("MakeRecord{:?}", (name, write_site)),
            class: C::Pure,
        },
        I::MakeAdt {
            dst,
            adt_name,
            variant_name,
            tag,
            items,
        } => Shape {
            def: Some(*dst),
            uses: {
                let mut u: Vec<u16> = Vec::new();
                u.extend(items.iter().copied());
                u
            },
            key: format!("MakeAdt{:?}", (adt_name, variant_name, tag)),
            class: C::Pure,
        },
        I::AdtTag { dst, src, adt_name } => Shape {
            def: Some(*dst),
            uses: {
                let u: Vec<u16> = vec![*src];
                u
            },
            key: format!("AdtTag{:?}", (adt_name,)),
            class: C::Trap,
        },
        I::AdtGet {
            dst,
            src,
            adt_name,
            index,
        } => Shape {
            def: Some(*dst),
            uses: {
                let u: Vec<u16> = vec![*src];
                u
            },
            key: format!("AdtGet{:?}", (adt_name, index)),
            class: C::Trap,
        },
        I::RecordGet {
            dst,
            src,
            record_name,
            index,
        } => Shape {
            def: Some(*dst),
            uses: {
                let u: Vec<u16> = vec![*src];
                u
            },
            key: format!("RecordGet{:?}", (record_name, index)),
            class: C::Trap,
        },
        I::TupleGet { dst, src, index } => Shape {
            def: Some(*dst),
            uses: {
                let u: Vec<u16> = vec![*src];
                u
            },
            key: format!("TupleGet{:?}", (index,)),
            class: C::Trap,
        },
        I::LoadVar { dst, name } => Shape {
            def: Some(*dst),
            uses: Vec::new(),
            key: format!("LoadVar{:?}", (name,)),
            class: C::Load,
        },
        I::StoreVar {
            name,
            src,
            activation_site,
            write_site,
        } => Shape {
            def: None,
            uses: {
                let u: Vec<u16> = vec![*src];
                u
            },
            key: format!("StoreVar{:?}", (name, activation_site, write_site)),
            class: C::Store,
        },
        I::QAnd { dst, lhs, rhs } => Shape {
            def: Some(*dst),
            uses: {
                let u: Vec<u16> = vec![*lhs, *rhs];
                u
            },
            key: "QAnd".to_string(),
            class: C::Pure,
        },
        I::QOr { dst, lhs, rhs } => Shape {
            def: Some(*dst),
            uses: {
                let u: Vec<u16> = vec![*lhs, *rhs];
                u
            },
            key: "QOr".to_string(),
            class: C::Pure,
        },
        I::QNot { dst, src } => Shape {
            def: Some(*dst),
            uses: {
                let u: Vec<u16> = vec![*src];
                u
            },
            key: "QNot".to_string(),
            class: C::Pure,
        },
        I::QImpl { dst, lhs, rhs } => Shape {
            def: Some(*dst),
            uses: {
                let u: Vec<u16> = vec![*lhs, *rhs];
                u
            },
            key: "QImpl".to_string(),
            class: C::Pure,
        },
        I::QTruthAnd { dst, lhs, rhs } => Shape {
            def: Some(*dst),
            uses: {
                let u: Vec<u16> = vec![*lhs, *rhs];
                u
            },
            key: "QTruthAnd".to_string(),
            class: C::Pure,
        },
        I::QTruthOr { dst, lhs, rhs } => Shape {
            def: Some(*dst),
            uses: {
                let u: Vec<u16> = vec![*lhs, *rhs];
                u
            },
            key: "QTruthOr".to_string(),
            class: C::Pure,
        },
        I::QTruthNot { dst, src } => Shape {
            def: Some(*dst),
            uses: {
                let u: Vec<u16> = vec![*src];
                u
            },
            key: "QTruthNot".to_string(),
            class: C::Pure,
        },
        I::QTruthImpl { dst, lhs, rhs } => Shape {
            def: Some(*dst),
            uses: {
                let u: Vec<u16> = vec![*lhs, *rhs];
                u
            },
            key: "QTruthImpl".to_string(),
            class: C::Pure,
        },
        I::BoolAnd { dst, lhs, rhs } => Shape {
            def: Some(*dst),
            uses: {
                let u: Vec<u16> = vec![*lhs, *rhs];
                u
            },
            key: "BoolAnd".to_string(),
            class: C::Pure,
        },
        I::BoolOr { dst, lhs, rhs } => Shape {
            def: Some(*dst),
            uses: {
                let u: Vec<u16> = vec![*lhs, *rhs];
                u
            },
            key: "BoolOr".to_string(),
            class: C::Pure,
        },
        I::BoolNot { dst, src } => Shape {
            def: Some(*dst),
            uses: {
                let u: Vec<u16> = vec![*src];
                u
            },
            key: "BoolNot".to_string(),
            class: C::Pure,
        },
        I::CmpEq { dst, lhs, rhs } => Shape {
            def: Some(*dst),
            uses: {
                let u: Vec<u16> = vec![*lhs, *rhs];
                u
            },
            key: "CmpEq".to_string(),
            class: C::Trap,
        },
        I::CmpNe { dst, lhs, rhs } => Shape {
            def: Some(*dst),
            uses: {
                let u: Vec<u16> = vec![*lhs, *rhs];
                u
            },
            key: "CmpNe".to_string(),
            class: C::Trap,
        },
        I::CmpI32Lt { dst, lhs, rhs } => Shape {
            def: Some(*dst),
            uses: {
                let u: Vec<u16> = vec![*lhs, *rhs];
                u
            },
            key: "CmpI32Lt".to_string(),
            class: C::Pure,
        },
        I::CmpI32Le { dst, lhs, rhs } => Shape {
            def: Some(*dst),
            uses: {
                let u: Vec<u16> = vec![*lhs, *rhs];
                u
            },
            key: "CmpI32Le".to_string(),
            class: C::Pure,
        },
        I::AddI32 { dst, lhs, rhs } => Shape {
            def: Some(*dst),
            uses: {
                let u: Vec<u16> = vec![*lhs, *rhs];
                u
            },
            key: "AddI32".to_string(),
            class: C::Pure,
        },
        I::SubI32 { dst, lhs, rhs } => Shape {
            def: Some(*dst),
            uses: {
                let u: Vec<u16> = vec![*lhs, *rhs];
                u
            },
            key: "SubI32".to_string(),
            class: C::Pure,
        },
        I::MulI32 { dst, lhs, rhs } => Shape {
            def: Some(*dst),
            uses: {
                let u: Vec<u16> = vec![*lhs, *rhs];
                u
            },
            key: "MulI32".to_string(),
            class: C::Pure,
        },
        I::DivI32 { dst, lhs, rhs } => Shape {
            def: Some(*dst),
            uses: {
                let u: Vec<u16> = vec![*lhs, *rhs];
                u
            },
            key: "DivI32".to_string(),
            class: C::Trap,
        },
        I::ModI32 { dst, lhs, rhs } => Shape {
            def: Some(*dst),
            uses: {
                let u: Vec<u16> = vec![*lhs, *rhs];
                u
            },
            key: "ModI32".to_string(),
            class: C::Trap,
        },
        I::CmpU32Lt { dst, lhs, rhs } => Shape {
            def: Some(*dst),
            uses: {
                let u: Vec<u16> = vec![*lhs, *rhs];
                u
            },
            key: "CmpU32Lt".to_string(),
            class: C::Pure,
        },
        I::CmpU32Le { dst, lhs, rhs } => Shape {
            def: Some(*dst),
            uses: {
                let u: Vec<u16> = vec![*lhs, *rhs];
                u
            },
            key: "CmpU32Le".to_string(),
            class: C::Pure,
        },
        I::AddU32 { dst, lhs, rhs } => Shape {
            def: Some(*dst),
            uses: {
                let u: Vec<u16> = vec![*lhs, *rhs];
                u
            },
            key: "AddU32".to_string(),
            class: C::Trap,
        },
        I::SubU32 { dst, lhs, rhs } => Shape {
            def: Some(*dst),
            uses: {
                let u: Vec<u16> = vec![*lhs, *rhs];
                u
            },
            key: "SubU32".to_string(),
            class: C::Trap,
        },
        I::MulU32 { dst, lhs, rhs } => Shape {
            def: Some(*dst),
            uses: {
                let u: Vec<u16> = vec![*lhs, *rhs];
                u
            },
            key: "MulU32".to_string(),
            class: C::Trap,
        },
        I::DivU32 { dst, lhs, rhs } => Shape {
            def: Some(*dst),
            uses: {
                let u: Vec<u16> = vec![*lhs, *rhs];
                u
            },
            key: "DivU32".to_string(),
            class: C::Trap,
        },
        I::ModU32 { dst, lhs, rhs } => Shape {
            def: Some(*dst),
            uses: {
                let u: Vec<u16> = vec![*lhs, *rhs];
                u
            },
            key: "ModU32".to_string(),
            class: C::Trap,
        },
        I::AddF64 { dst, lhs, rhs } => Shape {
            def: Some(*dst),
            uses: {
                let u: Vec<u16> = vec![*lhs, *rhs];
                u
            },
            key: "AddF64".to_string(),
            class: C::Pure,
        },
        I::SubF64 { dst, lhs, rhs } => Shape {
            def: Some(*dst),
            uses: {
                let u: Vec<u16> = vec![*lhs, *rhs];
                u
            },
            key: "SubF64".to_string(),
            class: C::Pure,
        },
        I::MulF64 { dst, lhs, rhs } => Shape {
            def: Some(*dst),
            uses: {
                let u: Vec<u16> = vec![*lhs, *rhs];
                u
            },
            key: "MulF64".to_string(),
            class: C::Pure,
        },
        I::DivF64 { dst, lhs, rhs } => Shape {
            def: Some(*dst),
            uses: {
                let u: Vec<u16> = vec![*lhs, *rhs];
                u
            },
            key: "DivF64".to_string(),
            class: C::Pure,
        },
        I::Jmp { label } => Shape {
            def: None,
            uses: Vec::new(),
            key: format!("Jmp{:?}", (label,)),
            class: C::Control,
        },
        I::JmpIf { cond, label } => Shape {
            def: None,
            uses: {
                let u: Vec<u16> = vec![*cond];
                u
            },
            key: format!("JmpIf{:?}", (label,)),
            class: C::Control,
        },
        I::Assert { cond, origin } => Shape {
            def: None,
            uses: {
                let u: Vec<u16> = vec![*cond];
                u
            },
            key: format!("Assert{:?}", (origin,)),
            class: C::Effect,
        },
        I::Call { dst, name, args } => Shape {
            def: *dst,
            uses: {
                let mut u: Vec<u16> = Vec::new();
                u.extend(args.iter().copied());
                u
            },
            key: format!("Call{:?}", (name,)),
            class: C::Effect,
        },
        I::GateRead {
            dst,
            device_id,
            port,
        } => Shape {
            def: Some(*dst),
            uses: Vec::new(),
            key: format!("GateRead{:?}", (device_id, port)),
            class: C::Effect,
        },
        I::GateWrite {
            device_id,
            port,
            src,
        } => Shape {
            def: None,
            uses: {
                let u: Vec<u16> = vec![*src];
                u
            },
            key: format!("GateWrite{:?}", (device_id, port)),
            class: C::Effect,
        },
        I::PulseEmit { signal } => Shape {
            def: None,
            uses: Vec::new(),
            key: format!("PulseEmit{:?}", (signal,)),
            class: C::Effect,
        },
        I::StateQuery { dst, key } => Shape {
            def: Some(*dst),
            uses: Vec::new(),
            key: format!("StateQuery{:?}", (key,)),
            class: C::Effect,
        },
        I::StateUpdate { key, src } => Shape {
            def: None,
            uses: {
                let u: Vec<u16> = vec![*src];
                u
            },
            key: format!("StateUpdate{:?}", (key,)),
            class: C::Effect,
        },
        I::EventPost { signal } => Shape {
            def: None,
            uses: Vec::new(),
            key: format!("EventPost{:?}", (signal,)),
            class: C::Effect,
        },
        I::ClockRead { dst } => Shape {
            def: Some(*dst),
            uses: Vec::new(),
            key: "ClockRead".to_string(),
            class: C::Effect,
        },
        I::Ret { src } => Shape {
            def: None,
            uses: {
                let mut u: Vec<u16> = Vec::new();
                u.extend(src.iter().copied());
                u
            },
            key: "Ret".to_string(),
            class: C::Control,
        },
    }
}

/// `i` with every register renamed by `m` (immediates unchanged).
// Generated uniformly over every variant: fields are cloned whatever their type.
#[allow(clippy::clone_on_copy)]
fn remap(i: &IrInstr, m: &dyn Fn(u16) -> u16) -> IrInstr {
    use IrInstr as I;
    match i {
        I::Label { name } => I::Label { name: name.clone() },
        I::LoadQ { dst, val } => I::LoadQ {
            dst: m(*dst),
            val: val.clone(),
        },
        I::LoadBool { dst, val } => I::LoadBool {
            dst: m(*dst),
            val: val.clone(),
        },
        I::LoadI32 { dst, val } => I::LoadI32 {
            dst: m(*dst),
            val: val.clone(),
        },
        I::LoadU32 { dst, val } => I::LoadU32 {
            dst: m(*dst),
            val: val.clone(),
        },
        I::LoadF64 { dst, val } => I::LoadF64 {
            dst: m(*dst),
            val: val.clone(),
        },
        I::LoadFx { dst, val } => I::LoadFx {
            dst: m(*dst),
            val: val.clone(),
        },
        I::LoadText { dst, val } => I::LoadText {
            dst: m(*dst),
            val: val.clone(),
        },
        I::ConcatText { dst, lhs, rhs } => I::ConcatText {
            dst: m(*dst),
            lhs: m(*lhs),
            rhs: m(*rhs),
        },
        I::MakeSequence { dst, items } => I::MakeSequence {
            dst: m(*dst),
            items: items.iter().map(|r| m(*r)).collect(),
        },
        I::SequenceLen { dst, src } => I::SequenceLen {
            dst: m(*dst),
            src: m(*src),
        },
        I::SequenceIsEmpty { dst, src } => I::SequenceIsEmpty {
            dst: m(*dst),
            src: m(*src),
        },
        I::SequenceContains { dst, seq, val } => I::SequenceContains {
            dst: m(*dst),
            seq: m(*seq),
            val: m(*val),
        },
        I::SequencePush { dst, seq, val } => I::SequencePush {
            dst: m(*dst),
            seq: m(*seq),
            val: m(*val),
        },
        I::SequencePrepend { dst, seq, val } => I::SequencePrepend {
            dst: m(*dst),
            seq: m(*seq),
            val: m(*val),
        },
        I::SequencePop { dst, src } => I::SequencePop {
            dst: m(*dst),
            src: m(*src),
        },
        I::MapEmpty { dst } => I::MapEmpty { dst: m(*dst) },
        I::MapContains { dst, map, key } => I::MapContains {
            dst: m(*dst),
            map: m(*map),
            key: m(*key),
        },
        I::MapGet {
            dst,
            map,
            key,
            default_val,
        } => I::MapGet {
            dst: m(*dst),
            map: m(*map),
            key: m(*key),
            default_val: m(*default_val),
        },
        I::MapSet { dst, map, key, val } => I::MapSet {
            dst: m(*dst),
            map: m(*map),
            key: m(*key),
            val: m(*val),
        },
        I::RngSeed { dst, seed } => I::RngSeed {
            dst: m(*dst),
            seed: m(*seed),
        },
        I::RngNextI32 { dst, lo, hi } => I::RngNextI32 {
            dst: m(*dst),
            lo: m(*lo),
            hi: m(*hi),
        },
        I::MakeClosure {
            dst,
            name,
            captures,
        } => I::MakeClosure {
            dst: m(*dst),
            name: name.clone(),
            captures: captures.iter().map(|r| m(*r)).collect(),
        },
        I::SequenceGet { dst, src, index } => I::SequenceGet {
            dst: m(*dst),
            src: m(*src),
            index: m(*index),
        },
        I::ClosureCall { dst, closure, arg } => I::ClosureCall {
            dst: dst.map(m),
            closure: m(*closure),
            arg: m(*arg),
        },
        I::AddFx { dst, lhs, rhs } => I::AddFx {
            dst: m(*dst),
            lhs: m(*lhs),
            rhs: m(*rhs),
        },
        I::SubFx { dst, lhs, rhs } => I::SubFx {
            dst: m(*dst),
            lhs: m(*lhs),
            rhs: m(*rhs),
        },
        I::MulFx { dst, lhs, rhs } => I::MulFx {
            dst: m(*dst),
            lhs: m(*lhs),
            rhs: m(*rhs),
        },
        I::DivFx { dst, lhs, rhs } => I::DivFx {
            dst: m(*dst),
            lhs: m(*lhs),
            rhs: m(*rhs),
        },
        I::MakeTuple { dst, items } => I::MakeTuple {
            dst: m(*dst),
            items: items.iter().map(|r| m(*r)).collect(),
        },
        I::MakeRecord {
            dst,
            name,
            items,
            write_site,
        } => I::MakeRecord {
            dst: m(*dst),
            name: name.clone(),
            items: items.iter().map(|r| m(*r)).collect(),
            write_site: write_site.clone(),
        },
        I::MakeAdt {
            dst,
            adt_name,
            variant_name,
            tag,
            items,
        } => I::MakeAdt {
            dst: m(*dst),
            adt_name: adt_name.clone(),
            variant_name: variant_name.clone(),
            tag: tag.clone(),
            items: items.iter().map(|r| m(*r)).collect(),
        },
        I::AdtTag { dst, src, adt_name } => I::AdtTag {
            dst: m(*dst),
            src: m(*src),
            adt_name: adt_name.clone(),
        },
        I::AdtGet {
            dst,
            src,
            adt_name,
            index,
        } => I::AdtGet {
            dst: m(*dst),
            src: m(*src),
            adt_name: adt_name.clone(),
            index: index.clone(),
        },
        I::RecordGet {
            dst,
            src,
            record_name,
            index,
        } => I::RecordGet {
            dst: m(*dst),
            src: m(*src),
            record_name: record_name.clone(),
            index: index.clone(),
        },
        I::TupleGet { dst, src, index } => I::TupleGet {
            dst: m(*dst),
            src: m(*src),
            index: index.clone(),
        },
        I::LoadVar { dst, name } => I::LoadVar {
            dst: m(*dst),
            name: name.clone(),
        },
        I::StoreVar {
            name,
            src,
            activation_site,
            write_site,
        } => I::StoreVar {
            name: name.clone(),
            src: m(*src),
            activation_site: activation_site.clone(),
            write_site: write_site.clone(),
        },
        I::QAnd { dst, lhs, rhs } => I::QAnd {
            dst: m(*dst),
            lhs: m(*lhs),
            rhs: m(*rhs),
        },
        I::QOr { dst, lhs, rhs } => I::QOr {
            dst: m(*dst),
            lhs: m(*lhs),
            rhs: m(*rhs),
        },
        I::QNot { dst, src } => I::QNot {
            dst: m(*dst),
            src: m(*src),
        },
        I::QImpl { dst, lhs, rhs } => I::QImpl {
            dst: m(*dst),
            lhs: m(*lhs),
            rhs: m(*rhs),
        },
        I::QTruthAnd { dst, lhs, rhs } => I::QTruthAnd {
            dst: m(*dst),
            lhs: m(*lhs),
            rhs: m(*rhs),
        },
        I::QTruthOr { dst, lhs, rhs } => I::QTruthOr {
            dst: m(*dst),
            lhs: m(*lhs),
            rhs: m(*rhs),
        },
        I::QTruthNot { dst, src } => I::QTruthNot {
            dst: m(*dst),
            src: m(*src),
        },
        I::QTruthImpl { dst, lhs, rhs } => I::QTruthImpl {
            dst: m(*dst),
            lhs: m(*lhs),
            rhs: m(*rhs),
        },
        I::BoolAnd { dst, lhs, rhs } => I::BoolAnd {
            dst: m(*dst),
            lhs: m(*lhs),
            rhs: m(*rhs),
        },
        I::BoolOr { dst, lhs, rhs } => I::BoolOr {
            dst: m(*dst),
            lhs: m(*lhs),
            rhs: m(*rhs),
        },
        I::BoolNot { dst, src } => I::BoolNot {
            dst: m(*dst),
            src: m(*src),
        },
        I::CmpEq { dst, lhs, rhs } => I::CmpEq {
            dst: m(*dst),
            lhs: m(*lhs),
            rhs: m(*rhs),
        },
        I::CmpNe { dst, lhs, rhs } => I::CmpNe {
            dst: m(*dst),
            lhs: m(*lhs),
            rhs: m(*rhs),
        },
        I::CmpI32Lt { dst, lhs, rhs } => I::CmpI32Lt {
            dst: m(*dst),
            lhs: m(*lhs),
            rhs: m(*rhs),
        },
        I::CmpI32Le { dst, lhs, rhs } => I::CmpI32Le {
            dst: m(*dst),
            lhs: m(*lhs),
            rhs: m(*rhs),
        },
        I::AddI32 { dst, lhs, rhs } => I::AddI32 {
            dst: m(*dst),
            lhs: m(*lhs),
            rhs: m(*rhs),
        },
        I::SubI32 { dst, lhs, rhs } => I::SubI32 {
            dst: m(*dst),
            lhs: m(*lhs),
            rhs: m(*rhs),
        },
        I::MulI32 { dst, lhs, rhs } => I::MulI32 {
            dst: m(*dst),
            lhs: m(*lhs),
            rhs: m(*rhs),
        },
        I::DivI32 { dst, lhs, rhs } => I::DivI32 {
            dst: m(*dst),
            lhs: m(*lhs),
            rhs: m(*rhs),
        },
        I::ModI32 { dst, lhs, rhs } => I::ModI32 {
            dst: m(*dst),
            lhs: m(*lhs),
            rhs: m(*rhs),
        },
        I::CmpU32Lt { dst, lhs, rhs } => I::CmpU32Lt {
            dst: m(*dst),
            lhs: m(*lhs),
            rhs: m(*rhs),
        },
        I::CmpU32Le { dst, lhs, rhs } => I::CmpU32Le {
            dst: m(*dst),
            lhs: m(*lhs),
            rhs: m(*rhs),
        },
        I::AddU32 { dst, lhs, rhs } => I::AddU32 {
            dst: m(*dst),
            lhs: m(*lhs),
            rhs: m(*rhs),
        },
        I::SubU32 { dst, lhs, rhs } => I::SubU32 {
            dst: m(*dst),
            lhs: m(*lhs),
            rhs: m(*rhs),
        },
        I::MulU32 { dst, lhs, rhs } => I::MulU32 {
            dst: m(*dst),
            lhs: m(*lhs),
            rhs: m(*rhs),
        },
        I::DivU32 { dst, lhs, rhs } => I::DivU32 {
            dst: m(*dst),
            lhs: m(*lhs),
            rhs: m(*rhs),
        },
        I::ModU32 { dst, lhs, rhs } => I::ModU32 {
            dst: m(*dst),
            lhs: m(*lhs),
            rhs: m(*rhs),
        },
        I::AddF64 { dst, lhs, rhs } => I::AddF64 {
            dst: m(*dst),
            lhs: m(*lhs),
            rhs: m(*rhs),
        },
        I::SubF64 { dst, lhs, rhs } => I::SubF64 {
            dst: m(*dst),
            lhs: m(*lhs),
            rhs: m(*rhs),
        },
        I::MulF64 { dst, lhs, rhs } => I::MulF64 {
            dst: m(*dst),
            lhs: m(*lhs),
            rhs: m(*rhs),
        },
        I::DivF64 { dst, lhs, rhs } => I::DivF64 {
            dst: m(*dst),
            lhs: m(*lhs),
            rhs: m(*rhs),
        },
        I::Jmp { label } => I::Jmp {
            label: label.clone(),
        },
        I::JmpIf { cond, label } => I::JmpIf {
            cond: m(*cond),
            label: label.clone(),
        },
        I::Assert { cond, origin } => I::Assert {
            cond: m(*cond),
            origin: origin.clone(),
        },
        I::Call { dst, name, args } => I::Call {
            dst: dst.map(m),
            name: name.clone(),
            args: args.iter().map(|r| m(*r)).collect(),
        },
        I::GateRead {
            dst,
            device_id,
            port,
        } => I::GateRead {
            dst: m(*dst),
            device_id: device_id.clone(),
            port: port.clone(),
        },
        I::GateWrite {
            device_id,
            port,
            src,
        } => I::GateWrite {
            device_id: device_id.clone(),
            port: port.clone(),
            src: m(*src),
        },
        I::PulseEmit { signal } => I::PulseEmit {
            signal: signal.clone(),
        },
        I::StateQuery { dst, key } => I::StateQuery {
            dst: m(*dst),
            key: key.clone(),
        },
        I::StateUpdate { key, src } => I::StateUpdate {
            key: key.clone(),
            src: m(*src),
        },
        I::EventPost { signal } => I::EventPost {
            signal: signal.clone(),
        },
        I::ClockRead { dst } => I::ClockRead { dst: m(*dst) },
        I::Ret { src } => I::Ret { src: src.map(m) },
    }
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Term {
    /// A slot's value at the block entry (equal in both versions).
    Slot(String),
    /// A register at the block entry: version 0 or 1, or 2 when shared.
    Reg(u8, u16),
    /// An operation (constants are operations without operands).
    Op(String, Vec<usize>),
    /// The result of the k-th event of a block.
    Res(String, usize),
    /// A register's value at function entry: the argument (fixed for the
    /// whole invocation, equal in both versions).
    Param(u16),
}

#[derive(Default)]
struct Terms {
    all: Vec<Term>,
    ids: BTreeMap<Term, usize>,
    /// Constants: the term's load instruction (destination register 0).
    konst: BTreeMap<usize, IrInstr>,
    /// VM evaluations: an operation's term and the constant it folds to.
    folds: BTreeMap<usize, Option<usize>>,
    vm_evals: usize,
}

impl Terms {
    fn intern(&mut self, t: Term) -> usize {
        if let Some(id) = self.ids.get(&t) {
            return *id;
        }
        let id = self.all.len();
        self.all.push(t.clone());
        self.ids.insert(t, id);
        id
    }

    fn constant(&mut self, load: &IrInstr) -> usize {
        let load = remap(load, &|_| 0);
        let id = self.intern(Term::Op(shape(&load).key, Vec::new()));
        self.konst.insert(id, load);
        id
    }

    /// The constant `op` evaluates to over constant operands, computed by
    /// the VM (`None`: an operand is not constant, the VM traps, or the
    /// result is not a scalar).
    fn fold(&mut self, op: &IrInstr, id: usize, args: &[usize]) -> Option<usize> {
        if let Some(r) = self.folds.get(&id) {
            return *r;
        }
        let r = self.vm_fold(op, args);
        self.folds.insert(id, r);
        r
    }

    fn vm_fold(&mut self, op: &IrInstr, args: &[usize]) -> Option<usize> {
        let loads: Vec<IrInstr> = args
            .iter()
            .map(|a| self.konst.get(a).cloned())
            .collect::<Option<_>>()?;
        let n = u16::try_from(loads.len()).ok()?;
        let s_op = shape(op);
        let regs = s_op.uses;
        let mut instrs = Vec::new();
        for (k, l) in loads.iter().enumerate() {
            let k_u16 = u16::try_from(k).ok()?;
            instrs.push(remap(l, &|_| k_u16));
        }
        let ret_reg = s_op
            .def
            .and_then(|d| {
                regs.iter()
                    .position(|x| *x == d)
                    .and_then(|p| u16::try_from(p).ok())
            })
            .unwrap_or(n);
        instrs.push(remap(op, &|r| {
            regs.iter()
                .position(|x| *x == r)
                .and_then(|p| u16::try_from(p).ok())
                .unwrap_or(n)
        }));
        instrs.push(IrInstr::Ret { src: Some(ret_reg) });
        let f = IrFunction {
            name: "main".to_string(),
            instrs,
            ownership_events: Vec::new(),
            params: Vec::new(),
        };
        self.vm_evals += 1;
        let bytes = sm_ir::emit_ir_to_semcode(&[f], false).ok()?;
        let config = crate::contract_proof::exec_config(None, sm_runtime_core::CostModel::LegacyV1);
        let token = verify_semcode_token_with_quotas(&bytes, config.quotas).ok()?;
        let entry = token.require_entry("main").ok()?;
        let (v, _) = run_verified_function_semcode_observing_asserts(&entry, Vec::new(), config);
        let load = match v.ok()? {
            Value::I32(val) => IrInstr::LoadI32 { dst: 0, val },
            Value::U32(val) => IrInstr::LoadU32 { dst: 0, val },
            Value::Bool(val) => IrInstr::LoadBool { dst: 0, val },
            Value::Quad(q) => {
                use sm_vm::QuadVal as V;
                let val = match q {
                    V::N => sm_front::QuadVal::N,
                    V::F => sm_front::QuadVal::F,
                    V::T => sm_front::QuadVal::T,
                    V::S => sm_front::QuadVal::S,
                };
                IrInstr::LoadQ { dst: 0, val }
            }
            Value::F64(val) => IrInstr::LoadF64 { dst: 0, val },
            Value::Fx(val) => IrInstr::LoadFx { dst: 0, val },
            Value::Text(val) => IrInstr::LoadText { dst: 0, val },
            _ => return None,
        };
        Some(self.constant(&load))
    }

    fn bool_const(&self, id: usize) -> Option<bool> {
        match self.konst.get(&id) {
            Some(IrInstr::LoadBool { val, .. }) => Some(*val),
            _ => None,
        }
    }
}

impl Terms {
    fn slot(&mut self, x: &str) -> usize {
        self.intern(Term::Slot(x.to_string()))
    }

    /// A term as text, for rejection messages (depth-limited).
    fn show(&self, id: usize, depth: usize) -> String {
        if depth > 4 {
            return "…".into();
        }
        match &self.all[id] {
            Term::Slot(x) => format!("slot({x})"),
            Term::Reg(v, r) => format!("r{r}@{}", ["O0", "O1", "both"][usize::from(*v)]),
            Term::Res(b, k) => format!("res({b}#{k})"),
            Term::Param(r) => format!("arg{r}"),
            Term::Op(k, a) if a.is_empty() => k.clone(),
            Term::Op(k, a) => format!(
                "{k}({})",
                a.iter()
                    .map(|x| self.show(*x, depth + 1))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        }
    }
}

/// A run of consecutive labels and the instructions up to the next label.
struct Group {
    labels: Vec<String>,
    lo: usize,
    hi: usize,
    /// A block that starts with `Jmp L`: the same program point as `L`.
    alias: Option<String>,
}

fn groups(f: &IrFunction) -> Vec<Group> {
    let mut out: Vec<Group> = Vec::new();
    let mut labels = vec![String::new()];
    let mut start = 0;
    let mut i = 0;
    let close = |labels: Vec<String>, lo: usize, hi: usize, out: &mut Vec<Group>| {
        let alias = match &f.instrs[lo..hi] {
            // Whatever follows an unconditional jump in the block is dead.
            [IrInstr::Jmp { label }, ..] => Some(label.clone()),
            _ => None,
        };
        out.push(Group {
            labels,
            lo,
            hi,
            alias,
        });
    };
    while i < f.instrs.len() {
        if let IrInstr::Label { .. } = &f.instrs[i] {
            close(std::mem::take(&mut labels), start, i, &mut out);
            while let Some(IrInstr::Label { name }) = f.instrs.get(i) {
                labels.push(name.clone());
                i += 1;
            }
            start = i;
            continue;
        }
        i += 1;
    }
    close(labels, start, f.instrs.len(), &mut out);
    out
}

/// Label classes shared by both versions (representative: the least label).
#[derive(Default)]
struct Classes(BTreeMap<String, String>);

impl Classes {
    fn find(&mut self, l: &str) -> String {
        let p = self.0.get(l).cloned().unwrap_or_else(|| l.to_string());
        if p == l {
            return p;
        }
        let r = self.find(&p);
        self.0.insert(l.to_string(), r.clone());
        r
    }

    fn union(&mut self, a: &str, b: &str) {
        let (x, y) = (self.find(a), self.find(b));
        if x != y {
            let (lo, hi) = if x < y { (x, y) } else { (y, x) };
            self.0.insert(hi, lo);
        }
    }
}

/// One version's blocks, named by label class.
struct Blocks {
    /// Class -> instruction range of its (single) real block.
    at: BTreeMap<String, (usize, usize)>,
    /// Every label -> its class.
    canon: BTreeMap<String, String>,
    /// Every label -> the alias jumps executed to reach its real block.
    hops: BTreeMap<String, usize>,
}

fn blocks(f: &IrFunction, gs: &[Group], cl: &mut Classes) -> Result<Blocks, String> {
    let mut b = Blocks {
        at: BTreeMap::new(),
        canon: BTreeMap::new(),
        hops: BTreeMap::new(),
    };
    let mut by_label: BTreeMap<&str, (usize, &Group)> = BTreeMap::new();
    for (gi, g) in gs.iter().enumerate() {
        let mut group_seen = BTreeSet::new();
        for l in &g.labels {
            if gi > 0 && l.is_empty() {
                return Err("empty label name is not allowed".into());
            }
            if !group_seen.insert(l.as_str()) {
                // Consecutive identical labels inside one Group are valid at O0
                // (collapsed by StructuralCleanup at O1).
                continue;
            }
            if let Some((prev_gi, _)) = by_label.insert(l.as_str(), (gi, g)) {
                return Err(format!(
                    "duplicate label '{l}' across distinct blocks {prev_gi} and {gi}"
                ));
            }
        }
    }
    for ins in &f.instrs {
        if let IrInstr::Label { name } = ins {
            if name.is_empty() {
                return Err("empty label name is not allowed".into());
            }
        }
        if let IrInstr::Jmp { label } | IrInstr::JmpIf { label, .. } = ins {
            if label.is_empty() || !by_label.contains_key(label.as_str()) {
                return Err(format!("jump to undefined label '{label}'"));
            }
        }
    }
    for g in gs {
        for l in &g.labels {
            b.canon.insert(l.clone(), cl.find(l));
            let (mut cur, mut n) = (g, 0);
            while let Some(t) = &cur.alias {
                n += 1;
                match by_label.get(t.as_str()) {
                    Some((_, next)) if n <= gs.len() => cur = next,
                    _ => return Err(format!("jump to '{t}' does not resolve")),
                }
            }
            b.hops.insert(l.clone(), n);
        }
        if g.alias.is_none() {
            let c = cl.find(&g.labels[0]);
            if b.at.insert(c.clone(), (g.lo, g.hi)).is_some() {
                return Err(format!("label class '{c}' names two distinct blocks"));
            }
        }
    }
    Ok(b)
}

/// A location whose value a fact describes.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Loc {
    Reg(u16),
    Slot(String),
}

/// Must-facts at a block entry, derived by the validator from one version's
/// own code: a location's value as a term over the entry slots, and the
/// slots that are bound on every path.
#[derive(Clone, PartialEq, Eq, Default, Debug)]
struct Facts {
    val: BTreeMap<Loc, usize>,
    bound: BTreeSet<String>,
    /// Location `l` holds the value of slot `x` (on every incoming edge).
    eqs: BTreeSet<(Loc, String)>,
    /// Registers definitely initialized on every path from function entry.
    init_regs: BTreeSet<u16>,
}

/// The entry slots a term reads, or `None` if it depends on a register or
/// an event result (then it cannot describe another block's entry).
fn slots_of(tm: &Terms, t: usize, out: &mut BTreeSet<String>) -> bool {
    match &tm.all[t] {
        Term::Slot(x) => {
            out.insert(x.clone());
            true
        }
        Term::Param(_) => true,
        Term::Reg(..) | Term::Res(..) => false,
        Term::Op(_, a) => a.clone().into_iter().all(|x| slots_of(tm, x, out)),
    }
}

/// Every subterm of `t` (an operation in a fact ran on every path).
fn subterms(tm: &Terms, t: usize, out: &mut BTreeSet<usize>) {
    if out.insert(t) {
        if let Term::Op(_, a) = &tm.all[t] {
            for x in a.clone() {
                subterms(tm, x, out);
            }
        }
    }
}

/// The state on one outgoing edge of a block.
#[derive(Debug, PartialEq, Clone)]
struct Edge {
    to: String,
    regs: BTreeMap<u16, usize>,
    slots: BTreeMap<String, usize>,
    bound: BTreeSet<String>,
    init_regs: BTreeSet<u16>,
}

/// The facts at `e.to` contributed by the edge `e` out of a block entered
/// with `facts`.
fn edge_facts(tm: &mut Terms, facts: &Facts, e: &Edge, names: &BTreeSet<String>) -> Facts {
    let stored: BTreeSet<&String> = e.slots.keys().collect();
    let portable = |t: usize| {
        let mut s = BTreeSet::new();
        slots_of(tm, t, &mut s) && !s.iter().any(|x| stored.contains(x))
    };
    let mut val: BTreeMap<Loc, usize> = facts
        .val
        .iter()
        .filter(|(l, t)| {
            !matches!(l, Loc::Reg(r) if e.regs.contains_key(r))
                && !matches!(l, Loc::Slot(x) if stored.contains(x))
                && portable(**t)
        })
        .map(|(l, t)| (l.clone(), *t))
        .collect();
    for (r, t) in &e.regs {
        if portable(*t) {
            val.insert(Loc::Reg(*r), *t);
        }
    }
    for (x, t) in &e.slots {
        if portable(*t) {
            val.insert(Loc::Slot(x.clone()), *t);
        }
    }
    let mut bound = facts.bound.clone();
    bound.extend(e.bound.iter().cloned());
    // Which registers equal which slots on this edge (by value term).
    let mut holders: BTreeMap<usize, Vec<&String>> = BTreeMap::new();
    for x in names {
        let t = match e.slots.get(x) {
            Some(t) => *t,
            None => match facts.val.get(&Loc::Slot(x.clone())) {
                Some(t) => *t,
                None => tm.slot(x),
            },
        };
        holders.entry(t).or_default().push(x);
    }
    let mut eqs = BTreeSet::new();
    let regs = facts.val.iter().filter_map(|(l, t)| match l {
        Loc::Reg(r) if !e.regs.contains_key(r) => Some((*r, *t)),
        _ => None,
    });
    for (r, t) in regs.chain(e.regs.iter().map(|(r, t)| (*r, *t))) {
        for x in holders.get(&t).into_iter().flatten() {
            eqs.insert((Loc::Reg(r), (*x).clone()));
        }
    }
    // Bound slots holding the same value (an unbound slot traps when read).
    for xs in holders.values() {
        for y in xs.iter().filter(|y| bound.contains(**y)) {
            for x in xs.iter().filter(|x| x != &y && bound.contains(**x)) {
                eqs.insert((Loc::Slot((*y).clone()), (*x).clone()));
            }
        }
    }
    // A register whose value is an operation over values that bound slots
    // hold on this edge equals that operation over the slots' entry values.
    let regs: Vec<(u16, usize)> = facts
        .val
        .iter()
        .filter_map(|(l, t)| match l {
            Loc::Reg(r) if !e.regs.contains_key(r) => Some((*r, *t)),
            _ => None,
        })
        .chain(e.regs.iter().map(|(r, t)| (*r, *t)))
        .collect();
    let named: BTreeMap<usize, String> = holders
        .iter()
        .filter_map(|(t, xs)| {
            xs.iter()
                .find(|x| bound.contains(**x))
                .map(|x| (*t, (*x).clone()))
        })
        .collect();
    for (r, t) in regs {
        if val.contains_key(&Loc::Reg(r)) || named.contains_key(&t) {
            continue;
        }
        if let Some(u) = in_slots(tm, t, &named, &stored) {
            val.insert(Loc::Reg(r), u);
        }
    }
    let mut init_regs = facts.init_regs.clone();
    init_regs.extend(e.init_regs.iter().copied());
    Facts {
        val,
        bound,
        eqs,
        init_regs,
    }
}

/// `t` rewritten over slot entry values: each maximal subterm that a bound
/// slot holds becomes that slot; `None` if a register or event result remains.
fn in_slots(
    tm: &mut Terms,
    t: usize,
    named: &BTreeMap<usize, String>,
    stored: &BTreeSet<&String>,
) -> Option<usize> {
    if let Some(x) = named.get(&t) {
        return Some(tm.slot(x));
    }
    match tm.all[t].clone() {
        Term::Slot(x) => (!stored.contains(&x)).then_some(t),
        Term::Param(_) => Some(t),
        Term::Reg(..) | Term::Res(..) => None,
        Term::Op(k, a) => {
            let mut b = Vec::with_capacity(a.len());
            for x in a {
                b.push(in_slots(tm, x, named, stored)?);
            }
            Some(tm.intern(Term::Op(k, b)))
        }
    }
}

/// At function entry ONLY parameter registers `0..f.params.len()` are
/// initialized (matching `sm-vm` frame initialization).
fn entry_facts(tm: &mut Terms, f: &IrFunction) -> Result<Facts, String> {
    let n = u16::try_from(f.params.len()).map_err(|_| "too many parameters".to_string())?;
    let mut val = BTreeMap::new();
    let mut init_regs = BTreeSet::new();
    for r in 0..n {
        val.insert(Loc::Reg(r), tm.intern(Term::Param(r)));
        init_regs.insert(r);
    }
    Ok(Facts {
        val,
        bound: BTreeSet::new(),
        eqs: BTreeSet::new(),
        init_regs,
    })
}

fn normalize(tm: &mut Terms, fa: &mut Facts) {
    let mut parent: BTreeMap<String, String> = BTreeMap::new();
    fn find(p: &mut BTreeMap<String, String>, x: &str) -> String {
        match p.get(x).cloned() {
            Some(q) if q != x => {
                let r = find(p, &q);
                p.insert(x.to_string(), r.clone());
                r
            }
            _ => x.to_string(),
        }
    }
    for (l, x) in &fa.eqs {
        if let Loc::Slot(y) = l {
            let (a, b) = (find(&mut parent, x), find(&mut parent, y));
            if a != b {
                let (lo, hi) = if a < b { (a, b) } else { (b, a) };
                parent.insert(hi, lo);
            }
        }
    }
    let members: Vec<String> = parent.keys().cloned().collect();
    let mut canon: BTreeMap<String, usize> = BTreeMap::new();
    for y in &members {
        let root = find(&mut parent, y);
        if let Some(t) = fa.val.get(&Loc::Slot(y.clone())) {
            canon.entry(root).or_insert(*t);
        }
    }
    let rep = |tm: &mut Terms, p: &mut BTreeMap<String, String>, x: &str| -> usize {
        let root = find(p, x);
        match canon.get(&root) {
            Some(t) => *t,
            None => tm.slot(&root),
        }
    };
    for y in &members {
        let t = rep(tm, &mut parent, y);
        if t != tm.slot(y) {
            fa.val.insert(Loc::Slot(y.clone()), t);
        }
    }
    let regs: Vec<(u16, String)> = fa
        .eqs
        .iter()
        .filter_map(|(l, x)| match l {
            Loc::Reg(r) => Some((*r, x.clone())),
            Loc::Slot(_) => None,
        })
        .collect();
    for (r, x) in regs {
        if !fa.val.contains_key(&Loc::Reg(r)) {
            let t = match fa.val.get(&Loc::Slot(x.clone())) {
                Some(t) => *t,
                None => rep(tm, &mut parent, &x),
            };
            fa.val.insert(Loc::Reg(r), t);
        }
    }
}

/// The validator's own forward must-analysis of one version: each round
/// recomputes every block's entry facts as the meet over all incoming edges
/// of the previous round (so a fact that changes value is replaced, not
/// lost), until a round changes nothing.
fn must_facts(
    tm: &mut Terms,
    f: &IrFunction,
    b: &Blocks,
    start: &str,
    ver: u8,
) -> Result<BTreeMap<String, Facts>, String> {
    let init = entry_facts(tm, f)?;
    let names: BTreeSet<String> = f
        .instrs
        .iter()
        .filter_map(|i| match i {
            IrInstr::LoadVar { name, .. } | IrInstr::StoreVar { name, .. } => Some(name.clone()),
            _ => None,
        })
        .collect();
    let mut entry: BTreeMap<String, Facts> = BTreeMap::from([(start.to_string(), init.clone())]);
    let none = BTreeSet::new();
    for round in 0..64 * (b.at.len() + 1) {
        let mut next: BTreeMap<String, Facts> = BTreeMap::from([(start.to_string(), init.clone())]);
        let mut met: BTreeSet<String> = BTreeSet::new();
        for (name, st) in &entry {
            let entry_hops = if name == start {
                *b.hops.get("").unwrap_or(&0)
            } else {
                0
            };
            let run = run_block(tm, f, b, name, ver, st, &none, entry_hops)?;
            for e in &run.edges {
                if !b.at.contains_key(&e.to) {
                    return Err(format!("edge to unknown block '{}'", e.to));
                }
                let out = edge_facts(tm, st, e, &names);
                if e.to == start {
                    // Entry facts say "registers hold the arguments": only
                    // true if nothing jumps back to the entry (fail closed).
                    return Err("a jump re-enters the function entry block".into());
                }
                if met.insert(e.to.clone()) {
                    next.insert(e.to.clone(), out);
                } else if let Some(c) = next.get_mut(&e.to) {
                    c.val.retain(|l, t| out.val.get(l) == Some(t));
                    c.bound.retain(|x| out.bound.contains(x));
                    c.eqs.retain(|p| out.eqs.contains(p));
                    c.init_regs.retain(|r| out.init_regs.contains(r));
                }
            }
        }
        // Locations equal to a slot on every edge hold that slot's entry value.
        // Each class of mutually equal bound slots gets one representative
        // (a value the facts agree on, else the least slot's entry value), so
        // the description does not depend on the order facts were found in.
        for (k, fa) in next.iter_mut() {
            if k == start {
                continue;
            }
            normalize(tm, fa);
        }
        // Forced descent: after a few free rounds a block keeps only facts it
        // also had last round, so the iteration terminates. Soundness rests on
        // the final check alone (every kept fact holds on every incoming edge).
        if round >= 2 * b.at.len() + 8 {
            for (k, n) in next.iter_mut() {
                if let Some(o) = entry.get(k) {
                    n.val.retain(|l, t| o.val.get(l) == Some(t));
                    n.eqs.retain(|p| o.eqs.contains(p));
                    n.bound.retain(|x| o.bound.contains(x));
                    n.init_regs.retain(|r| o.init_regs.contains(r));
                }
            }
        }
        if next == entry {
            return Ok(b
                .at
                .keys()
                .map(|k| (k.clone(), entry.get(k).cloned().unwrap_or_default()))
                .collect());
        }
        entry = next;
    }
    Err("must-analysis does not stabilize".into())
}

/// Operations whose VM Step charge depends on operand values (sm-vm
/// `charge_steps` beyond the one Step per dispatched operation): map access,
/// text concatenation and sequence construction/growth. Builtin calls are
/// events, compared with equal operands, so their charges are equal.
fn charged(key: &str) -> bool {
    [
        "Map",
        "ConcatText",
        "MakeSequence",
        "SequencePush",
        "SequencePrepend",
    ]
    .iter()
    .any(|p| key.starts_with(p))
}

/// The outcome of executing one block symbolically.
#[derive(Default, Debug, PartialEq)]
struct Run {
    events: Vec<(String, Vec<usize>)>,
    /// Cumulative IR steps executed up to and including each event (for `JmpIf`,
    /// `(base_steps, base_steps + extra_hops)` at each event: `base_steps`
    /// bounds pre-event instructions (including the fall-through path of
    /// `JmpIf`), while `base_steps + extra_hops` bounds a taken branch's hops.
    event_steps: Vec<(usize, usize)>,
    /// Prefix multiset of value-charged operations executed before/at each event.
    event_maps: Vec<Vec<(String, Vec<usize>)>>,
    /// Prefix set of registers defined before each event (bounds `QuotaKind::Registers`).
    event_defs: Vec<BTreeSet<u16>>,
    edges: Vec<Edge>,
    /// `goto` or `ret` (with its term).
    end: (String, Vec<usize>),
    steps: usize,
    maps: Vec<(String, Vec<usize>)>,
    /// All registers defined in this block (bounds `QuotaKind::Registers`).
    def_regs: BTreeSet<u16>,
    /// Ownership sites executed in this block.
    activation_sites: BTreeSet<ActivationSiteId>,
    write_sites: BTreeSet<WriteSiteId>,
}

fn push_event(run: &mut Run, ev: (String, Vec<usize>), extra_hops: usize) {
    let base = run.steps;
    let with_hops = base + extra_hops;
    run.events.push(ev);
    run.event_steps.push((base, with_hops));
    run.event_maps.push(run.maps.clone());
    run.event_defs.push(run.def_regs.clone());
}

fn check_sub_multiset(
    o1_maps: &[(String, Vec<usize>)],
    o0_maps: &[(String, Vec<usize>)],
    ctx: &str,
) -> Result<(), String> {
    let mut left = o0_maps.to_vec();
    for m in o1_maps {
        let Some(p) = left.iter().position(|x| x == m) else {
            return Err(format!(
                "{ctx}: O1 value-charged operation {} not in O0",
                m.0
            ));
        };
        left.remove(p);
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn run_block(
    tm: &mut Terms,
    f: &IrFunction,
    b: &Blocks,
    name: &str,
    ver: u8,
    facts: &Facts,
    shared: &BTreeSet<u16>,
    entry_hops: usize,
) -> Result<Run, String> {
    let &(lo, hi) =
        b.at.get(name)
            .ok_or_else(|| format!("block '{name}' not found"))?;
    let mut regs: BTreeMap<u16, usize> = BTreeMap::new();
    let mut slots: BTreeMap<String, usize> = BTreeMap::new();
    let mut bound: BTreeSet<String> = BTreeSet::new();
    let mut init_regs: BTreeSet<u16> = facts.init_regs.clone();
    // Operations that already ran on every path here cannot trap again.
    let mut traps: BTreeSet<usize> = BTreeSet::new();
    for t in facts.val.values() {
        subterms(tm, *t, &mut traps);
    }
    let mut run = Run {
        steps: entry_hops,
        ..Run::default()
    };
    let read = |tm: &mut Terms, regs: &BTreeMap<u16, usize>, r: u16| -> usize {
        if let Some(t) = regs.get(&r) {
            return *t;
        }
        if let Some(t) = facts.val.get(&Loc::Reg(r)) {
            return *t;
        }
        tm.intern(Term::Reg(if shared.contains(&r) { 2 } else { ver }, r))
    };
    let edge = |to: String,
                regs: &BTreeMap<u16, usize>,
                slots: &BTreeMap<String, usize>,
                bound: &BTreeSet<String>,
                init_regs: &BTreeSet<u16>| Edge {
        to,
        regs: regs.clone(),
        slots: slots.clone(),
        bound: bound.clone(),
        init_regs: init_regs.clone(),
    };
    for i in &f.instrs[lo..hi] {
        let s = shape(i);
        if !matches!(i, IrInstr::Label { .. }) {
            run.steps += 1;
        }
        // S12-03: sm-vm runs `check_write_execution_site` at the top of the
        // dispatch loop before reading source registers. Emit the write-site
        // event before `read_uninit` so trap ordering matches sm-vm.
        match i {
            IrInstr::MakeRecord {
                write_site: Some(w),
                ..
            }
            | IrInstr::StoreVar {
                write_site: Some(w),
                ..
            } => {
                run.write_sites.insert(*w);
                push_event(&mut run, (format!("WriteSite({})", w.0), Vec::new()), 0);
            }
            _ => {}
        }
        // S12-03: reading a register not proven initialized traps in sm-vm.
        for &r in &s.uses {
            if !init_regs.contains(&r) {
                push_event(&mut run, (format!("read_uninit r{r}"), Vec::new()), 0);
            }
        }
        let args: Vec<usize> = s.uses.iter().map(|r| read(tm, &regs, *r)).collect();
        match (s.class, i) {
            (C::Control, IrInstr::JmpIf { label, .. }) => {
                let to = b
                    .canon
                    .get(label)
                    .ok_or_else(|| format!("undefined branch target '{label}'"))?
                    .clone();
                let hops = *b
                    .hops
                    .get(label)
                    .ok_or_else(|| format!("undefined branch hops '{label}'"))?;
                match tm.bool_const(args[0]) {
                    Some(true) => {
                        run.steps += hops;
                        run.end = ("goto ".to_string() + &to, Vec::new());
                        run.edges.push(edge(to, &regs, &slots, &bound, &init_regs));
                        return Ok(run);
                    }
                    Some(false) => {}
                    None => {
                        push_event(&mut run, (format!("br {to}"), args), hops);
                        run.edges.push(edge(to, &regs, &slots, &bound, &init_regs));
                    }
                }
            }
            (C::Control, IrInstr::Jmp { label }) => {
                let hops = *b
                    .hops
                    .get(label)
                    .ok_or_else(|| format!("undefined jump hops '{label}'"))?;
                let to = b
                    .canon
                    .get(label)
                    .ok_or_else(|| format!("undefined jump target '{label}'"))?
                    .clone();
                run.steps += hops;
                run.end = ("goto ".to_string() + &to, Vec::new());
                run.edges.push(edge(to, &regs, &slots, &bound, &init_regs));
                return Ok(run);
            }
            (C::Control, IrInstr::Ret { .. }) => {
                run.end = ("ret".to_string(), args);
                return Ok(run);
            }
            (C::Control, _) => return Err(format!("unexpected {i:?} inside a block")),
            (C::Load, IrInstr::LoadVar { dst, name: x }) => {
                let t = match slots.get(x) {
                    Some(t) => *t,
                    None => {
                        let known = facts.val.get(&Loc::Slot(x.clone())).copied();
                        if known.is_none() && !facts.bound.contains(x) && !bound.contains(x) {
                            push_event(&mut run, (format!("load {x}"), Vec::new()), 0);
                        }
                        bound.insert(x.clone());
                        known.unwrap_or_else(|| tm.intern(Term::Slot(x.clone())))
                    }
                };
                regs.insert(*dst, t);
                init_regs.insert(*dst);
                run.def_regs.insert(*dst);
            }
            (
                C::Store,
                IrInstr::StoreVar {
                    name: x,
                    activation_site,
                    ..
                },
            ) => {
                if let Some(a) = activation_site {
                    run.activation_sites.insert(*a);
                }
                push_event(&mut run, (s.key.clone(), args.clone()), 0);
                slots.insert(x.clone(), args[0]);
                bound.insert(x.clone());
            }
            (C::Pure | C::Trap, _) => {
                let t = if s.uses.is_empty() && s.class == C::Pure {
                    tm.constant(i)
                } else {
                    let op = tm.intern(Term::Op(s.key.clone(), args.clone()));
                    if args.iter().all(|a| tm.konst.contains_key(a)) {
                        tm.fold(i, op, &args).unwrap_or(op)
                    } else {
                        op
                    }
                };
                if charged(&s.key) {
                    run.maps.push((s.key.clone(), args.clone()));
                }
                // A trap-capable operation is an event unless it folded to a
                // constant (the VM ran it without trapping) or an identical
                // operation already ran on every path to this point.
                if s.class == C::Trap && !tm.konst.contains_key(&t) && traps.insert(t) {
                    push_event(&mut run, (format!("op {}", s.key), args), 0);
                }
                if let Some(d) = s.def {
                    regs.insert(d, t);
                    init_regs.insert(d);
                    run.def_regs.insert(d);
                }
            }
            (C::Effect, _) => {
                let k = run.events.len();
                push_event(&mut run, (s.key.clone(), args), 0);
                if let Some(d) = s.def {
                    let t = tm.intern(Term::Res(name.to_string(), k));
                    regs.insert(d, t);
                    init_regs.insert(d);
                    run.def_regs.insert(d);
                }
            }
            (c, _) => return Err(format!("unclassified {c:?} {i:?}")),
        }
    }
    if let Some(IrInstr::Label { name: l }) = f.instrs.get(hi) {
        let hops = *b
            .hops
            .get(l)
            .ok_or_else(|| format!("undefined fallthrough hops '{l}'"))?;
        let to = b
            .canon
            .get(l)
            .ok_or_else(|| format!("undefined fallthrough target '{l}'"))?
            .clone();
        run.steps += hops;
        run.end = ("goto ".to_string() + &to, Vec::new());
        run.edges.push(edge(to, &regs, &slots, &bound, &init_regs));
        return Ok(run);
    }
    Err(format!("block '{name}' falls off the end"))
}

fn path_sort_key(p: &AccessPath) -> (String, Vec<(u8, u32, u16)>) {
    let comps = p
        .components
        .iter()
        .map(|c| match *c {
            PathComponent::TupleIndex(i) => (0u8, 0u32, i),
            PathComponent::SequenceIndexStatic(i) => (1u8, i, 0u16),
            PathComponent::Field(sym) => (2u8, sym.0, 0u16),
            PathComponent::AdtPayload { variant, index } => (3u8, variant.0, index),
        })
        .collect();
    (p.root.clone(), comps)
}

/// The result of validating one function.
#[derive(Debug, Default, Clone)]
pub(crate) struct FnReport {
    pub blocks: usize,
    pub events: usize,
    pub steps_o0: usize,
    pub steps_o1: usize,
}

/// Validates the O1 function `f1` against its O0 version `f0`.
pub(crate) fn validate_function(
    tm_vm_evals: &mut usize,
    f0: &IrFunction,
    f1: &IrFunction,
) -> Result<FnReport, String> {
    if f0.params != f1.params {
        return Err(format!(
            "signature mismatch: O0 {:?} vs O1 {:?}",
            f0.params, f1.params
        ));
    }
    sm_ir::passes::validate_activation_sites(f0).map_err(|e| format!("O0 ownership: {}", e.0))?;
    sm_ir::passes::validate_activation_sites(f1).map_err(|e| format!("O1 ownership: {}", e.0))?;
    sm_ir::passes::validate_write_sites(f0).map_err(|e| format!("O0 ownership: {}", e.0))?;
    sm_ir::passes::validate_write_sites(f1).map_err(|e| format!("O1 ownership: {}", e.0))?;

    let mut tm = Terms::default();
    let (g0, g1) = (groups(f0), groups(f1));
    let mut cl = Classes::default();
    for g in g0.iter().chain(&g1) {
        for l in &g.labels {
            cl.union(&g.labels[0], l);
        }
        if let Some(t) = &g.alias {
            cl.union(&g.labels[0], t);
        }
    }
    let (b0, b1) = (blocks(f0, &g0, &mut cl)?, blocks(f1, &g1, &mut cl)?);
    let entry = cl.find("");
    if !b0.at.contains_key(&entry) || !b1.at.contains_key(&entry) {
        return Err(format!("entry block class '{entry}' missing"));
    }
    let m0 = must_facts(&mut tm, f0, &b0, &entry, 0)?;
    let m1 = must_facts(&mut tm, f1, &b1, &entry, 1)?;
    let param_count =
        u16::try_from(f0.params.len()).map_err(|_| "too many parameters".to_string())?;
    let param_regs: BTreeSet<u16> = (0..param_count).collect();
    let regs: BTreeSet<u16> = f0
        .instrs
        .iter()
        .chain(&f1.instrs)
        .flat_map(|i| {
            let s = shape(i);
            s.uses.into_iter().chain(s.def)
        })
        .collect();
    // Greatest fixpoint of the registers shared at each block entry.
    // At function entry ONLY parameter registers `0..f0.params.len()` are shared.
    let mut shared: BTreeMap<String, BTreeSet<u16>> = b0
        .at
        .keys()
        .map(|k| {
            (
                k.clone(),
                if k == &entry {
                    param_regs.clone()
                } else {
                    regs.clone()
                },
            )
        })
        .collect();
    loop {
        let mut changed = false;
        let mut reach = vec![entry.clone()];
        let mut seen = BTreeSet::new();
        let mut report = FnReport::default();
        let mut reach_act = BTreeSet::new();
        let mut reach_write = BTreeSet::new();
        while let Some(name) = reach.pop() {
            if !seen.insert(name.clone()) {
                continue;
            }
            if !b1.at.contains_key(&name) {
                return Err(format!(
                    "block '{name}' is reachable at O0 but missing at O1"
                ));
            }
            let sh = shared.get(&name).cloned().unwrap_or_default();
            let f0_facts = m0
                .get(&name)
                .ok_or_else(|| format!("missing O0 facts for '{name}'"))?;
            let f1_facts = m1
                .get(&name)
                .ok_or_else(|| format!("missing O1 facts for '{name}'"))?;
            let entry_hops_0 = if name == entry {
                *b0.hops.get("").unwrap_or(&0)
            } else {
                0
            };
            let entry_hops_1 = if name == entry {
                *b1.hops.get("").unwrap_or(&0)
            } else {
                0
            };
            let r0 = run_block(&mut tm, f0, &b0, &name, 0, f0_facts, &sh, entry_hops_0)?;
            let r1 = run_block(&mut tm, f1, &b1, &name, 1, f1_facts, &sh, entry_hops_1)?;
            for (e0, e1) in r0.edges.iter().zip(&r1.edges) {
                if e0.to != e1.to {
                    continue;
                }
                let Some(h) = shared.get_mut(&e0.to) else {
                    continue;
                };
                let before = h.len();
                h.retain(|r| match (e0.regs.get(r), e1.regs.get(r)) {
                    (Some(a), Some(b)) => a == b,
                    // Untouched in both: equal iff equal at this block's entry.
                    (None, None) => sh.contains(r),
                    _ => false,
                });
                changed |= h.len() != before;
            }
            if changed {
                break;
            }
            if r0.events != r1.events {
                let k = r0
                    .events
                    .iter()
                    .zip(&r1.events)
                    .position(|(a, b)| a != b)
                    .unwrap_or(r0.events.len().min(r1.events.len()));
                let show = |e: Option<&(String, Vec<usize>)>| {
                    e.map(|(n, a)| {
                        let a: Vec<String> = a.iter().map(|x| tm.show(*x, 0)).collect();
                        format!("{n}[{}]", a.join("; "))
                    })
                };
                return Err(format!(
                    "block '{name}': event {k} differs: O0 {:?} vs O1 {:?}",
                    show(r0.events.get(k)),
                    show(r1.events.get(k))
                ));
            }
            if r0.end != r1.end {
                let show = |e: &(String, Vec<usize>)| {
                    let a: Vec<String> = e.1.iter().map(|x| tm.show(*x, 0)).collect();
                    format!("{} [{}]", e.0, a.join("; "))
                };
                return Err(format!(
                    "block '{name}': O0 ends {}, O1 ends {}",
                    show(&r0.end),
                    show(&r1.end)
                ));
            }
            for (k, (&(s1_base, s1_hops), &(s0_base, s0_hops))) in
                r1.event_steps.iter().zip(&r0.event_steps).enumerate()
            {
                if s1_base > s0_base {
                    return Err(format!(
                        "block '{name}': O1 runs {s1_base} instructions before event {k}, O0 {s0_base}"
                    ));
                }
                if s1_hops > s0_hops {
                    return Err(format!(
                        "block '{name}': O1 runs {s1_hops} instructions (with hops) by event {k}, O0 {s0_hops}"
                    ));
                }
            }
            for (k, (d1_ev, d0_ev)) in r1.event_defs.iter().zip(&r0.event_defs).enumerate() {
                if !d1_ev.is_subset(d0_ev) {
                    return Err(format!(
                        "block '{name}': O1 defines extra register(s) before event {k}"
                    ));
                }
            }
            for (k, (m1_ev, m0_ev)) in r1.event_maps.iter().zip(&r0.event_maps).enumerate() {
                check_sub_multiset(m1_ev, m0_ev, &format!("block '{name}' event {k}"))?;
            }
            if !r1.def_regs.is_subset(&r0.def_regs) {
                return Err(format!(
                    "block '{name}': O1 defines register(s) not defined by O0"
                ));
            }
            if r1.steps > r0.steps {
                return Err(format!(
                    "block '{name}': O1 runs {} instructions, O0 {}",
                    r1.steps, r0.steps
                ));
            }
            check_sub_multiset(&r1.maps, &r0.maps, &format!("block '{name}'"))?;
            if r0.activation_sites != r1.activation_sites || r0.write_sites != r1.write_sites {
                return Err(format!("block '{name}': ownership site sets differ"));
            }
            reach_act.extend(r0.activation_sites.iter().copied());
            reach_write.extend(r0.write_sites.iter().copied());
            report.blocks += 1;
            report.events += r0.events.len();
            report.steps_o0 += r0.steps;
            report.steps_o1 += r1.steps;
            reach.extend(r0.edges.iter().map(|e| e.to.clone()));
        }
        if !changed {
            // S12-03: verify FrameEntry Borrow multisets and reachable site AccessPaths.
            let frame_borrows = |f: &IrFunction| -> Vec<_> {
                let mut v: Vec<_> = f
                    .ownership_events
                    .iter()
                    .filter(|e| {
                        e.kind == OwnershipPathEventKind::Borrow && e.activation_site.is_none()
                    })
                    .map(|e| path_sort_key(&e.path))
                    .collect();
                v.sort();
                v
            };
            if frame_borrows(f0) != frame_borrows(f1) {
                return Err("FrameEntry Borrow ownership events differ between O0 and O1".into());
            }
            for site in &reach_act {
                let p0 = f0
                    .ownership_events
                    .iter()
                    .find(|e| {
                        e.kind == OwnershipPathEventKind::Borrow && e.activation_site == Some(*site)
                    })
                    .map(|e| &e.path);
                let p1 = f1
                    .ownership_events
                    .iter()
                    .find(|e| {
                        e.kind == OwnershipPathEventKind::Borrow && e.activation_site == Some(*site)
                    })
                    .map(|e| &e.path);
                if p0 != p1 {
                    return Err(format!(
                        "ActivationSiteId({}) Borrow path differs between O0 and O1",
                        site.0
                    ));
                }
            }
            for site in &reach_write {
                let writes = |f: &IrFunction| -> Vec<_> {
                    let mut v: Vec<_> = f
                        .ownership_events
                        .iter()
                        .filter(|e| {
                            e.kind == OwnershipPathEventKind::Write && e.write_site == Some(*site)
                        })
                        .map(|e| path_sort_key(&e.path))
                        .collect();
                    v.sort();
                    v
                };
                if writes(f0) != writes(f1) {
                    return Err(format!(
                        "WriteSiteId({}) Write paths differ between O0 and O1",
                        site.0
                    ));
                }
            }
            *tm_vm_evals += tm.vm_evals;
            return Ok(report);
        }
    }
}

fn check_str(strings: &[String], sid: u16, expected: &str, ctx: &str) -> Result<(), String> {
    let Some(got) = strings.get(usize::from(sid)) else {
        return Err(format!("{ctx}: string id {sid} out of range"));
    };
    if got != expected {
        return Err(format!("{ctx}: string '{got}' != expected '{expected}'"));
    }
    Ok(())
}

fn check_decoded_path(
    strings: &[String],
    dec: &DecodedAccessPath,
    want: &AccessPath,
    ctx: &str,
) -> Result<(), String> {
    let Some(root) = strings.get(dec.root_symbol_id as usize) else {
        return Err(format!(
            "{ctx}: root symbol id {} out of range",
            dec.root_symbol_id
        ));
    };
    if root != &want.root {
        return Err(format!("{ctx}: root '{root}' != '{}'", want.root));
    }
    if dec.components.len() != want.components.len() {
        return Err(format!("{ctx}: component count mismatch"));
    }
    for (a, b) in dec.components.iter().zip(&want.components) {
        let ok = match (a, b) {
            (DecodedAccessPathComponent::TupleIndex(x), PathComponent::TupleIndex(y)) => x == y,
            (
                DecodedAccessPathComponent::SequenceIndexStatic(x),
                PathComponent::SequenceIndexStatic(y),
            ) => x == y,
            (DecodedAccessPathComponent::FieldSymbol(x), PathComponent::Field(y)) => *x == y.0,
            (
                DecodedAccessPathComponent::AdtPayload {
                    variant: va,
                    index: ia,
                },
                PathComponent::AdtPayload {
                    variant: vb,
                    index: ib,
                },
            ) => *va == vb.0 && ia == ib,
            _ => false,
        };
        if !ok {
            return Err(format!("{ctx}: path component mismatch ({a:?} vs {b:?})"));
        }
    }
    Ok(())
}

/// Binary-exact emitter boundary (S12-03): decodes the shipped SemCode
/// artifact via `sm_format::semcode_decode::decode_semcode` and checks exact
/// function-set bijection, `SIG0` parameter signatures, instruction-by-
/// instruction opcodes/registers/immediates/strings/jump target PCs, `ADT0`
/// descriptor consistency for `MakeAdt`/`AdtTag`/`AdtGet`, zero trailing
/// bytes, standalone ownership-site coherence, and exact `OWN0` paths/anchors.
pub(crate) fn emitted_matches(funcs: &[IrFunction], bytes: &[u8]) -> Result<usize, String> {
    let decoded = decode_semcode(bytes).map_err(|e| format!("artifact does not decode: {e:?}"))?;
    let header = decoded.header;
    if header.rev == SEMCODE_EVR0_MIN_REVISION || decoded.evr0.is_some() {
        return Err("EVR0 artifact revision is not an ordinary emitted artifact".into());
    }
    let adt_table = if header.rev >= SEMCODE_ADT_DESCRIPTOR_MIN_REVISION {
        Some(decoded.adt_descriptors.as_ref().ok_or_else(|| {
            "missing ADT0 descriptor section for ADT-enabled revision".to_string()
        })?)
    } else {
        None
    };
    let dec_funcs = decoded.functions;
    let mut by_name: BTreeMap<&str, &sm_format::semcode_decode::DecodedFunctionEnvelope<'_>> =
        BTreeMap::new();
    for df in &dec_funcs {
        if by_name.insert(df.name.as_str(), df).is_some() {
            return Err(format!(
                "artifact contains duplicate function '{}'",
                df.name
            ));
        }
    }
    let mut seen_ir = BTreeSet::new();
    for f in funcs {
        if !seen_ir.insert(f.name.as_str()) {
            return Err(format!("IR contains duplicate function '{}'", f.name));
        }
    }
    if by_name.len() != funcs.len() {
        return Err(format!(
            "function count mismatch: IR has {}, artifact has {}",
            funcs.len(),
            by_name.len()
        ));
    }

    let mut total_ops = 0usize;
    for f in funcs {
        let Some(&df) = by_name.get(f.name.as_str()) else {
            return Err(format!("function '{}' is not in the artifact", f.name));
        };
        sm_ir::passes::validate_activation_sites(f)
            .map_err(|e| format!("function '{}' ownership: {}", f.name, e.0))?;
        sm_ir::passes::validate_write_sites(f)
            .map_err(|e| format!("function '{}' ownership: {}", f.name, e.0))?;
        // 1. SIG0 parameter signature check.
        if header.rev >= SEMCODE_SIGNATURE_MIN_REVISION {
            let Some(sig) = &df.signature else {
                return Err(format!("function '{}': missing SIG0 signature", f.name));
            };
            if sig.families != f.params {
                return Err(format!(
                    "function '{}': SIG0 {:?} != IR params {:?}",
                    f.name, sig.families, f.params
                ));
            }
        } else if !f.params.is_empty() {
            return Err(format!(
                "function '{}': pre-SIG0 artifact cannot carry non-empty params",
                f.name
            ));
        }

        // 2. Instruction-by-instruction binary decoding & operand verification.
        let code = &df.code_slice[df.instr_start_offset..];
        let mut cursor = 0usize;
        let mut label_pc: BTreeMap<&str, u32> = BTreeMap::new();
        let mut jumps: Vec<(&str, u32, usize)> = Vec::new();
        let mut act_anchors: BTreeMap<ActivationSiteId, u32> = BTreeMap::new();
        let mut write_anchors: BTreeMap<WriteSiteId, DecodedWriteExecution> = BTreeMap::new();
        let mut op_idx = 0usize;

        for ins in &f.instrs {
            let pc = u32::try_from(cursor)
                .map_err(|_| format!("function '{}': bytecode offset overflow", f.name))?;
            if let IrInstr::Label { name } = ins {
                if name.is_empty() {
                    return Err(format!("function '{}': empty label", f.name));
                }
                if let Some(&prev) = label_pc.get(name.as_str()) {
                    if prev != pc {
                        return Err(format!(
                            "function '{}': non-consecutive duplicate label '{name}'",
                            f.name
                        ));
                    }
                } else {
                    label_pc.insert(name.as_str(), pc);
                }
                continue;
            }
            let ctx = format!("function '{}' op {op_idx}", f.name);
            let op_byte =
                read_u8(code, &mut cursor).map_err(|_| format!("{ctx}: truncated opcode"))?;
            let got_op = Opcode::from_byte(op_byte)
                .map_err(|_| format!("{ctx}: unknown opcode byte 0x{op_byte:02x}"))?;

            let req_op = |want: Opcode| -> Result<(), String> {
                if got_op != want {
                    return Err(format!("{ctx}: expected opcode {want:?}, got {got_op:?}"));
                }
                Ok(())
            };
            let ru8 = |c: &mut usize| read_u8(code, c).map_err(|_| format!("{ctx}: truncated u8"));
            let ru16 =
                |c: &mut usize| read_u16_le(code, c).map_err(|_| format!("{ctx}: truncated u16"));
            let ru32 =
                |c: &mut usize| read_u32_le(code, c).map_err(|_| format!("{ctx}: truncated u32"));
            let ri32 =
                |c: &mut usize| read_i32_le(code, c).map_err(|_| format!("{ctx}: truncated i32"));
            let rf64 =
                |c: &mut usize| read_f64_le(code, c).map_err(|_| format!("{ctx}: truncated f64"));
            let eq_u16 = |got: u16, want: u16, what: &str| -> Result<(), String> {
                if got != want {
                    return Err(format!("{ctx}: {what} mismatch ({got} != {want})"));
                }
                Ok(())
            };
            let check_2reg =
                |c: &mut usize, want_op: Opcode, dst: u16, src: u16| -> Result<(), String> {
                    req_op(want_op)?;
                    eq_u16(ru16(c)?, dst, "dst")?;
                    eq_u16(ru16(c)?, src, "src")
                };
            let check_3reg = |c: &mut usize,
                              want_op: Opcode,
                              dst: u16,
                              lhs: u16,
                              rhs: u16|
             -> Result<(), String> {
                req_op(want_op)?;
                eq_u16(ru16(c)?, dst, "dst")?;
                eq_u16(ru16(c)?, lhs, "lhs")?;
                eq_u16(ru16(c)?, rhs, "rhs")
            };

            match ins {
                IrInstr::Label { .. } => unreachable!(),
                IrInstr::LoadQ { dst, val } => {
                    req_op(Opcode::LoadQ)?;
                    eq_u16(ru16(&mut cursor)?, *dst, "dst")?;
                    let want_b = match val {
                        sm_front::QuadVal::N => 0u8,
                        sm_front::QuadVal::F => 1,
                        sm_front::QuadVal::T => 2,
                        sm_front::QuadVal::S => 3,
                    };
                    let got_b = ru8(&mut cursor)?;
                    if got_b != want_b {
                        return Err(format!("{ctx}: quad mismatch ({got_b} != {want_b})"));
                    }
                }
                IrInstr::LoadBool { dst, val } => {
                    req_op(Opcode::LoadBool)?;
                    eq_u16(ru16(&mut cursor)?, *dst, "dst")?;
                    let got_b = ru8(&mut cursor)?;
                    let want_b = u8::from(*val);
                    if got_b != want_b {
                        return Err(format!("{ctx}: bool mismatch ({got_b} != {want_b})"));
                    }
                }
                IrInstr::LoadI32 { dst, val } => {
                    req_op(Opcode::LoadI32)?;
                    eq_u16(ru16(&mut cursor)?, *dst, "dst")?;
                    let got_v = ri32(&mut cursor)?;
                    if got_v != *val {
                        return Err(format!("{ctx}: i32 mismatch ({got_v} != {val})"));
                    }
                }
                IrInstr::LoadU32 { dst, val } => {
                    req_op(Opcode::LoadU32)?;
                    eq_u16(ru16(&mut cursor)?, *dst, "dst")?;
                    let got_v = ru32(&mut cursor)?;
                    if got_v != *val {
                        return Err(format!("{ctx}: u32 mismatch ({got_v} != {val})"));
                    }
                }
                IrInstr::LoadF64 { dst, val } => {
                    req_op(Opcode::LoadF64)?;
                    eq_u16(ru16(&mut cursor)?, *dst, "dst")?;
                    let got_v = rf64(&mut cursor)?;
                    if got_v.to_bits() != val.to_bits() {
                        return Err(format!(
                            "{ctx}: f64 bits mismatch (0x{:016x} != 0x{:016x})",
                            got_v.to_bits(),
                            val.to_bits()
                        ));
                    }
                }
                IrInstr::LoadFx { dst, val } => {
                    req_op(Opcode::LoadFx)?;
                    eq_u16(ru16(&mut cursor)?, *dst, "dst")?;
                    let got_v = ri32(&mut cursor)?;
                    if got_v != *val {
                        return Err(format!("{ctx}: fx mismatch ({got_v} != {val})"));
                    }
                }
                IrInstr::LoadText { dst, val } => {
                    req_op(Opcode::LoadText)?;
                    eq_u16(ru16(&mut cursor)?, *dst, "dst")?;
                    check_str(&df.strings, ru16(&mut cursor)?, val, &ctx)?;
                }
                IrInstr::ConcatText { dst, lhs, rhs } => {
                    check_3reg(&mut cursor, Opcode::ConcatText, *dst, *lhs, *rhs)?;
                }
                IrInstr::MakeSequence { dst, items } => {
                    req_op(Opcode::MakeSequence)?;
                    eq_u16(ru16(&mut cursor)?, *dst, "dst")?;
                    let cnt = ru16(&mut cursor)?;
                    if usize::from(cnt) != items.len() {
                        return Err(format!("{ctx}: item count mismatch"));
                    }
                    for &it in items {
                        eq_u16(ru16(&mut cursor)?, it, "item")?;
                    }
                }
                IrInstr::MakeClosure {
                    dst,
                    name,
                    captures,
                } => {
                    req_op(Opcode::MakeClosure)?;
                    eq_u16(ru16(&mut cursor)?, *dst, "dst")?;
                    check_str(&df.strings, ru16(&mut cursor)?, name, &ctx)?;
                    let cnt = ru16(&mut cursor)?;
                    if usize::from(cnt) != captures.len() {
                        return Err(format!("{ctx}: capture count mismatch"));
                    }
                    for &cap in captures {
                        eq_u16(ru16(&mut cursor)?, cap, "capture")?;
                    }
                }
                IrInstr::SequenceLen { dst, src } => {
                    check_2reg(&mut cursor, Opcode::SequenceLen, *dst, *src)?;
                }
                IrInstr::SequenceIsEmpty { dst, src } => {
                    check_2reg(&mut cursor, Opcode::SequenceIsEmpty, *dst, *src)?;
                }
                IrInstr::SequenceContains { dst, seq, val } => {
                    check_3reg(&mut cursor, Opcode::SequenceContains, *dst, *seq, *val)?;
                }
                IrInstr::SequencePush { dst, seq, val } => {
                    check_3reg(&mut cursor, Opcode::SequencePush, *dst, *seq, *val)?;
                }
                IrInstr::SequencePrepend { dst, seq, val } => {
                    check_3reg(&mut cursor, Opcode::SequencePrepend, *dst, *seq, *val)?;
                }
                IrInstr::SequencePop { dst, src } => {
                    check_2reg(&mut cursor, Opcode::SequencePop, *dst, *src)?;
                }
                IrInstr::MapEmpty { dst } => {
                    req_op(Opcode::MapEmpty)?;
                    eq_u16(ru16(&mut cursor)?, *dst, "dst")?;
                }
                IrInstr::MapContains { dst, map, key } => {
                    check_3reg(&mut cursor, Opcode::MapContains, *dst, *map, *key)?;
                }
                IrInstr::MapGet {
                    dst,
                    map,
                    key,
                    default_val,
                } => {
                    req_op(Opcode::MapGet)?;
                    eq_u16(ru16(&mut cursor)?, *dst, "dst")?;
                    eq_u16(ru16(&mut cursor)?, *map, "map")?;
                    eq_u16(ru16(&mut cursor)?, *key, "key")?;
                    eq_u16(ru16(&mut cursor)?, *default_val, "default_val")?;
                }
                IrInstr::MapSet { dst, map, key, val } => {
                    req_op(Opcode::MapSet)?;
                    eq_u16(ru16(&mut cursor)?, *dst, "dst")?;
                    eq_u16(ru16(&mut cursor)?, *map, "map")?;
                    eq_u16(ru16(&mut cursor)?, *key, "key")?;
                    eq_u16(ru16(&mut cursor)?, *val, "val")?;
                }
                IrInstr::RngSeed { dst, seed } => {
                    check_2reg(&mut cursor, Opcode::RngSeed, *dst, *seed)?;
                }
                IrInstr::RngNextI32 { dst, lo, hi } => {
                    check_3reg(&mut cursor, Opcode::RngNextI32, *dst, *lo, *hi)?;
                }
                IrInstr::SequenceGet { dst, src, index } => {
                    check_3reg(&mut cursor, Opcode::SequenceGet, *dst, *src, *index)?;
                }
                IrInstr::ClosureCall { dst, closure, arg } => {
                    req_op(Opcode::ClosureCall)?;
                    let has_dst = ru8(&mut cursor)?;
                    let dst_reg = ru16(&mut cursor)?;
                    match dst {
                        Some(r) => {
                            if has_dst != 1 || dst_reg != *r {
                                return Err(format!("{ctx}: ClosureCall dst mismatch"));
                            }
                        }
                        None => {
                            if has_dst != 0 || dst_reg != 0 {
                                return Err(format!("{ctx}: ClosureCall None dst mismatch"));
                            }
                        }
                    }
                    eq_u16(ru16(&mut cursor)?, *closure, "closure")?;
                    eq_u16(ru16(&mut cursor)?, *arg, "arg")?;
                }
                IrInstr::MakeTuple { dst, items } => {
                    req_op(Opcode::MakeTuple)?;
                    eq_u16(ru16(&mut cursor)?, *dst, "dst")?;
                    let cnt = ru16(&mut cursor)?;
                    if usize::from(cnt) != items.len() {
                        return Err(format!("{ctx}: tuple count mismatch"));
                    }
                    for &it in items {
                        eq_u16(ru16(&mut cursor)?, it, "item")?;
                    }
                }
                IrInstr::MakeRecord {
                    dst,
                    name,
                    items,
                    write_site,
                } => {
                    if let Some(w) = write_site {
                        if write_anchors
                            .insert(*w, DecodedWriteExecution::MakeRecordSite(pc))
                            .is_some()
                        {
                            return Err(format!(
                                "{ctx}: duplicate MakeRecord WriteSiteId({})",
                                w.0
                            ));
                        }
                    }
                    req_op(Opcode::MakeRecord)?;
                    eq_u16(ru16(&mut cursor)?, *dst, "dst")?;
                    check_str(&df.strings, ru16(&mut cursor)?, name, &ctx)?;
                    let cnt = ru16(&mut cursor)?;
                    if usize::from(cnt) != items.len() {
                        return Err(format!("{ctx}: record count mismatch"));
                    }
                    for &it in items {
                        eq_u16(ru16(&mut cursor)?, it, "item")?;
                    }
                }
                IrInstr::MakeAdt {
                    dst,
                    adt_name,
                    variant_name,
                    tag,
                    items,
                } => {
                    req_op(Opcode::MakeAdt)?;
                    eq_u16(ru16(&mut cursor)?, *dst, "dst")?;
                    check_str(&df.strings, ru16(&mut cursor)?, adt_name, &ctx)?;
                    check_str(&df.strings, ru16(&mut cursor)?, variant_name, &ctx)?;
                    eq_u16(ru16(&mut cursor)?, *tag, "tag")?;
                    let cnt = ru16(&mut cursor)?;
                    if usize::from(cnt) != items.len() {
                        return Err(format!("{ctx}: adt count mismatch"));
                    }
                    for &it in items {
                        eq_u16(ru16(&mut cursor)?, it, "item")?;
                    }
                    if let Some(table) = adt_table {
                        let Some(desc) = table.get(adt_name) else {
                            return Err(format!(
                                "{ctx}: MakeAdt type '{adt_name}' missing in ADT0"
                            ));
                        };
                        let Some(var) = desc.variants().get(usize::from(*tag)) else {
                            return Err(format!(
                                "{ctx}: MakeAdt '{adt_name}' tag {tag} out of range in ADT0"
                            ));
                        };
                        if var.name() != *variant_name {
                            return Err(format!(
                                "{ctx}: MakeAdt '{adt_name}' tag {tag} variant '{variant_name}' != ADT0 '{}'",
                                var.name()
                            ));
                        }
                        if usize::from(var.payload_arity()) != items.len() {
                            return Err(format!(
                                "{ctx}: MakeAdt '{adt_name}::{variant_name}' arity {} != ADT0 {}",
                                items.len(),
                                var.payload_arity()
                            ));
                        }
                    }
                }
                IrInstr::AdtTag { dst, src, adt_name } => {
                    req_op(Opcode::AdtTag)?;
                    eq_u16(ru16(&mut cursor)?, *dst, "dst")?;
                    eq_u16(ru16(&mut cursor)?, *src, "src")?;
                    check_str(&df.strings, ru16(&mut cursor)?, adt_name, &ctx)?;
                    if let Some(table) = adt_table {
                        if table.get(adt_name).is_none() {
                            return Err(format!("{ctx}: AdtTag type '{adt_name}' missing in ADT0"));
                        }
                    }
                }
                IrInstr::AdtGet {
                    dst,
                    src,
                    adt_name,
                    index,
                } => {
                    req_op(Opcode::AdtGet)?;
                    eq_u16(ru16(&mut cursor)?, *dst, "dst")?;
                    eq_u16(ru16(&mut cursor)?, *src, "src")?;
                    check_str(&df.strings, ru16(&mut cursor)?, adt_name, &ctx)?;
                    eq_u16(ru16(&mut cursor)?, *index, "index")?;
                    if let Some(table) = adt_table {
                        let Some(desc) = table.get(adt_name) else {
                            return Err(format!("{ctx}: AdtGet type '{adt_name}' missing in ADT0"));
                        };
                        let max_arity = desc
                            .variants()
                            .iter()
                            .map(|v| v.payload_arity())
                            .max()
                            .unwrap_or(0);
                        if *index >= max_arity {
                            return Err(format!(
                                "{ctx}: AdtGet '{adt_name}' index {index} >= max ADT0 arity {max_arity}"
                            ));
                        }
                    }
                }
                IrInstr::RecordGet {
                    dst,
                    src,
                    record_name,
                    index,
                } => {
                    req_op(Opcode::RecordGet)?;
                    eq_u16(ru16(&mut cursor)?, *dst, "dst")?;
                    eq_u16(ru16(&mut cursor)?, *src, "src")?;
                    check_str(&df.strings, ru16(&mut cursor)?, record_name, &ctx)?;
                    eq_u16(ru16(&mut cursor)?, *index, "index")?;
                }
                IrInstr::TupleGet { dst, src, index } => {
                    req_op(Opcode::TupleGet)?;
                    eq_u16(ru16(&mut cursor)?, *dst, "dst")?;
                    eq_u16(ru16(&mut cursor)?, *src, "src")?;
                    eq_u16(ru16(&mut cursor)?, *index, "index")?;
                }
                IrInstr::LoadVar { dst, name } => {
                    req_op(Opcode::LoadVar)?;
                    eq_u16(ru16(&mut cursor)?, *dst, "dst")?;
                    check_str(&df.strings, ru16(&mut cursor)?, name, &ctx)?;
                }
                IrInstr::StoreVar {
                    name,
                    src,
                    activation_site,
                    write_site,
                } => {
                    if let Some(a) = activation_site {
                        if act_anchors.insert(*a, pc).is_some() {
                            return Err(format!("{ctx}: duplicate ActivationSiteId({})", a.0));
                        }
                    }
                    if let Some(w) = write_site {
                        if write_anchors
                            .insert(*w, DecodedWriteExecution::StoreVarSite(pc))
                            .is_some()
                        {
                            return Err(format!("{ctx}: duplicate StoreVar WriteSiteId({})", w.0));
                        }
                    }
                    req_op(Opcode::StoreVar)?;
                    check_str(&df.strings, ru16(&mut cursor)?, name, &ctx)?;
                    eq_u16(ru16(&mut cursor)?, *src, "src")?;
                }
                IrInstr::QAnd { dst, lhs, rhs } => {
                    check_3reg(&mut cursor, Opcode::QAnd, *dst, *lhs, *rhs)?
                }
                IrInstr::QOr { dst, lhs, rhs } => {
                    check_3reg(&mut cursor, Opcode::QOr, *dst, *lhs, *rhs)?
                }
                IrInstr::QNot { dst, src } => check_2reg(&mut cursor, Opcode::QNot, *dst, *src)?,
                IrInstr::QImpl { dst, lhs, rhs } => {
                    check_3reg(&mut cursor, Opcode::QImpl, *dst, *lhs, *rhs)?
                }
                IrInstr::QTruthAnd { dst, lhs, rhs } => {
                    check_3reg(&mut cursor, Opcode::QTruthAnd, *dst, *lhs, *rhs)?
                }
                IrInstr::QTruthOr { dst, lhs, rhs } => {
                    check_3reg(&mut cursor, Opcode::QTruthOr, *dst, *lhs, *rhs)?
                }
                IrInstr::QTruthNot { dst, src } => {
                    check_2reg(&mut cursor, Opcode::QTruthNot, *dst, *src)?
                }
                IrInstr::QTruthImpl { dst, lhs, rhs } => {
                    check_3reg(&mut cursor, Opcode::QTruthImpl, *dst, *lhs, *rhs)?
                }
                IrInstr::BoolAnd { dst, lhs, rhs } => {
                    check_3reg(&mut cursor, Opcode::BoolAnd, *dst, *lhs, *rhs)?
                }
                IrInstr::BoolOr { dst, lhs, rhs } => {
                    check_3reg(&mut cursor, Opcode::BoolOr, *dst, *lhs, *rhs)?
                }
                IrInstr::BoolNot { dst, src } => {
                    check_2reg(&mut cursor, Opcode::BoolNot, *dst, *src)?
                }
                IrInstr::CmpEq { dst, lhs, rhs } => {
                    check_3reg(&mut cursor, Opcode::CmpEq, *dst, *lhs, *rhs)?
                }
                IrInstr::CmpNe { dst, lhs, rhs } => {
                    check_3reg(&mut cursor, Opcode::CmpNe, *dst, *lhs, *rhs)?
                }
                IrInstr::CmpI32Lt { dst, lhs, rhs } => {
                    check_3reg(&mut cursor, Opcode::CmpI32Lt, *dst, *lhs, *rhs)?
                }
                IrInstr::CmpI32Le { dst, lhs, rhs } => {
                    check_3reg(&mut cursor, Opcode::CmpI32Le, *dst, *lhs, *rhs)?
                }
                IrInstr::AddI32 { dst, lhs, rhs } => {
                    check_3reg(&mut cursor, Opcode::AddI32, *dst, *lhs, *rhs)?
                }
                IrInstr::SubI32 { dst, lhs, rhs } => {
                    check_3reg(&mut cursor, Opcode::SubI32, *dst, *lhs, *rhs)?
                }
                IrInstr::MulI32 { dst, lhs, rhs } => {
                    check_3reg(&mut cursor, Opcode::MulI32, *dst, *lhs, *rhs)?
                }
                IrInstr::DivI32 { dst, lhs, rhs } => {
                    check_3reg(&mut cursor, Opcode::DivI32, *dst, *lhs, *rhs)?
                }
                IrInstr::ModI32 { dst, lhs, rhs } => {
                    check_3reg(&mut cursor, Opcode::ModI32, *dst, *lhs, *rhs)?
                }
                IrInstr::CmpU32Lt { dst, lhs, rhs } => {
                    check_3reg(&mut cursor, Opcode::CmpU32Lt, *dst, *lhs, *rhs)?
                }
                IrInstr::CmpU32Le { dst, lhs, rhs } => {
                    check_3reg(&mut cursor, Opcode::CmpU32Le, *dst, *lhs, *rhs)?
                }
                IrInstr::AddU32 { dst, lhs, rhs } => {
                    check_3reg(&mut cursor, Opcode::AddU32, *dst, *lhs, *rhs)?
                }
                IrInstr::SubU32 { dst, lhs, rhs } => {
                    check_3reg(&mut cursor, Opcode::SubU32, *dst, *lhs, *rhs)?
                }
                IrInstr::MulU32 { dst, lhs, rhs } => {
                    check_3reg(&mut cursor, Opcode::MulU32, *dst, *lhs, *rhs)?
                }
                IrInstr::DivU32 { dst, lhs, rhs } => {
                    check_3reg(&mut cursor, Opcode::DivU32, *dst, *lhs, *rhs)?
                }
                IrInstr::ModU32 { dst, lhs, rhs } => {
                    check_3reg(&mut cursor, Opcode::ModU32, *dst, *lhs, *rhs)?
                }
                IrInstr::AddF64 { dst, lhs, rhs } => {
                    check_3reg(&mut cursor, Opcode::AddF64, *dst, *lhs, *rhs)?
                }
                IrInstr::SubF64 { dst, lhs, rhs } => {
                    check_3reg(&mut cursor, Opcode::SubF64, *dst, *lhs, *rhs)?
                }
                IrInstr::MulF64 { dst, lhs, rhs } => {
                    check_3reg(&mut cursor, Opcode::MulF64, *dst, *lhs, *rhs)?
                }
                IrInstr::DivF64 { dst, lhs, rhs } => {
                    check_3reg(&mut cursor, Opcode::DivF64, *dst, *lhs, *rhs)?
                }
                IrInstr::AddFx { dst, lhs, rhs } => {
                    check_3reg(&mut cursor, Opcode::AddFx, *dst, *lhs, *rhs)?
                }
                IrInstr::SubFx { dst, lhs, rhs } => {
                    check_3reg(&mut cursor, Opcode::SubFx, *dst, *lhs, *rhs)?
                }
                IrInstr::MulFx { dst, lhs, rhs } => {
                    check_3reg(&mut cursor, Opcode::MulFx, *dst, *lhs, *rhs)?
                }
                IrInstr::DivFx { dst, lhs, rhs } => {
                    check_3reg(&mut cursor, Opcode::DivFx, *dst, *lhs, *rhs)?
                }
                IrInstr::Jmp { label } => {
                    req_op(Opcode::Jmp)?;
                    let addr = ru32(&mut cursor)?;
                    jumps.push((label.as_str(), addr, op_idx));
                }
                IrInstr::JmpIf { cond, label } => {
                    req_op(Opcode::JmpIf)?;
                    eq_u16(ru16(&mut cursor)?, *cond, "cond")?;
                    let addr = ru32(&mut cursor)?;
                    jumps.push((label.as_str(), addr, op_idx));
                }
                IrInstr::Assert { cond, .. } => {
                    req_op(Opcode::Assert)?;
                    eq_u16(ru16(&mut cursor)?, *cond, "cond")?;
                }
                IrInstr::Call { dst, name, args } => {
                    req_op(Opcode::Call)?;
                    let has_dst = ru8(&mut cursor)?;
                    let dst_reg = ru16(&mut cursor)?;
                    match dst {
                        Some(r) => {
                            if has_dst != 1 || dst_reg != *r {
                                return Err(format!("{ctx}: Call dst mismatch"));
                            }
                        }
                        None => {
                            if has_dst != 0 || dst_reg != 0 {
                                return Err(format!("{ctx}: Call None dst mismatch"));
                            }
                        }
                    }
                    check_str(&df.strings, ru16(&mut cursor)?, name, &ctx)?;
                    let cnt = ru16(&mut cursor)?;
                    if usize::from(cnt) != args.len() {
                        return Err(format!("{ctx}: Call arg count mismatch"));
                    }
                    for &a in args {
                        eq_u16(ru16(&mut cursor)?, a, "arg")?;
                    }
                }
                IrInstr::GateRead {
                    dst,
                    device_id,
                    port,
                } => {
                    req_op(Opcode::GateRead)?;
                    eq_u16(ru16(&mut cursor)?, *dst, "dst")?;
                    eq_u16(ru16(&mut cursor)?, *device_id, "device_id")?;
                    eq_u16(ru16(&mut cursor)?, *port, "port")?;
                }
                IrInstr::GateWrite {
                    device_id,
                    port,
                    src,
                } => {
                    req_op(Opcode::GateWrite)?;
                    eq_u16(ru16(&mut cursor)?, *device_id, "device_id")?;
                    eq_u16(ru16(&mut cursor)?, *port, "port")?;
                    eq_u16(ru16(&mut cursor)?, *src, "src")?;
                }
                IrInstr::PulseEmit { signal } => {
                    req_op(Opcode::PulseEmit)?;
                    check_str(&df.strings, ru16(&mut cursor)?, signal, &ctx)?;
                }
                IrInstr::StateQuery { dst, key } => {
                    req_op(Opcode::StateQuery)?;
                    eq_u16(ru16(&mut cursor)?, *dst, "dst")?;
                    check_str(&df.strings, ru16(&mut cursor)?, key, &ctx)?;
                }
                IrInstr::StateUpdate { key, src } => {
                    req_op(Opcode::StateUpdate)?;
                    check_str(&df.strings, ru16(&mut cursor)?, key, &ctx)?;
                    eq_u16(ru16(&mut cursor)?, *src, "src")?;
                }
                IrInstr::EventPost { signal } => {
                    req_op(Opcode::EventPost)?;
                    check_str(&df.strings, ru16(&mut cursor)?, signal, &ctx)?;
                }
                IrInstr::ClockRead { dst } => {
                    req_op(Opcode::ClockRead)?;
                    eq_u16(ru16(&mut cursor)?, *dst, "dst")?;
                }
                IrInstr::Ret { src } => {
                    req_op(Opcode::Ret)?;
                    let has_src = ru8(&mut cursor)?;
                    match src {
                        Some(r) => {
                            if has_src != 1 {
                                return Err(format!("{ctx}: Ret has_src mismatch"));
                            }
                            eq_u16(ru16(&mut cursor)?, *r, "src")?;
                        }
                        None => {
                            if has_src != 0 {
                                return Err(format!("{ctx}: Ret None has_src mismatch"));
                            }
                        }
                    }
                }
            }
            op_idx += 1;
        }
        if cursor != code.len() {
            return Err(format!(
                "function '{}': trailing {} bytecode bytes after {op_idx} IR ops",
                f.name,
                code.len() - cursor
            ));
        }
        for (label, got_addr, j_idx) in jumps {
            let Some(&want_addr) = label_pc.get(label) else {
                return Err(format!(
                    "function '{}' op {j_idx}: jump target label '{label}' not defined",
                    f.name
                ));
            };
            if got_addr != want_addr {
                return Err(format!(
                    "function '{}' op {j_idx}: jump '{label}' addr {got_addr} != {want_addr}",
                    f.name
                ));
            }
        }

        // 3. OWN0 ownership section & resolved anchor verification.
        let want_borrows: Vec<_> = f
            .ownership_events
            .iter()
            .filter(|e| e.kind == OwnershipPathEventKind::Borrow)
            .collect();
        let want_writes: Vec<_> = f
            .ownership_events
            .iter()
            .filter(|e| e.kind == OwnershipPathEventKind::Write)
            .collect();
        if df.borrowed_paths.len() != want_borrows.len() {
            return Err(format!(
                "function '{}': OWN0 borrow count {} != IR {}",
                f.name,
                df.borrowed_paths.len(),
                want_borrows.len()
            ));
        }
        if df.write_paths.len() != want_writes.len() {
            return Err(format!(
                "function '{}': OWN0 write count {} != IR {}",
                f.name,
                df.write_paths.len(),
                want_writes.len()
            ));
        }
        let anchored = header.rev >= SEMCODE_OWNERSHIP_ANCHOR_MIN_REVISION;
        if !anchored {
            if !act_anchors.is_empty() || !write_anchors.is_empty() {
                return Err(format!(
                    "function '{}': pre-anchor artifact rev {} cannot carry IR ownership site anchors",
                    f.name, header.rev
                ));
            }
            if want_borrows.iter().any(|e| e.activation_site.is_some())
                || want_writes.iter().any(|e| e.write_site.is_some())
            {
                return Err(format!(
                    "function '{}': pre-anchor artifact rev {} cannot carry IR ownership event site ids",
                    f.name, header.rev
                ));
            }
        }
        let mut claimed_act = BTreeSet::new();
        let mut claimed_write = BTreeSet::new();
        for (k, (dec, want)) in df.borrowed_paths.iter().zip(&want_borrows).enumerate() {
            let ctx = format!("function '{}' OWN0 borrow {k}", f.name);
            check_decoded_path(&df.strings, dec, &want.path, &ctx)?;
            if anchored {
                let want_act = match want.activation_site {
                    None => DecodedBorrowActivation::FrameEntry,
                    Some(site) => {
                        let &pc = act_anchors.get(&site).ok_or_else(|| {
                            format!("{ctx}: missing anchor for ActivationSiteId({})", site.0)
                        })?;
                        claimed_act.insert(site);
                        DecodedBorrowActivation::StoreVarSite(pc)
                    }
                };
                if dec.activation != Some(want_act) {
                    return Err(format!(
                        "{ctx}: activation {:?} != expected {:?}",
                        dec.activation, want_act
                    ));
                }
            } else if dec.activation.is_some() {
                return Err(format!(
                    "{ctx}: pre-anchor artifact rev {} carries unexpected activation {:?}",
                    header.rev, dec.activation
                ));
            }
        }
        for (k, (dec, want)) in df.write_paths.iter().zip(&want_writes).enumerate() {
            let ctx = format!("function '{}' OWN0 write {k}", f.name);
            check_decoded_path(&df.strings, dec, &want.path, &ctx)?;
            if anchored {
                let Some(site) = want.write_site else {
                    return Err(format!("{ctx}: IR write event lacks WriteSiteId"));
                };
                let &want_exec = write_anchors
                    .get(&site)
                    .ok_or_else(|| format!("{ctx}: missing anchor for WriteSiteId({})", site.0))?;
                claimed_write.insert(site);
                if dec.write_execution != Some(want_exec) {
                    return Err(format!(
                        "{ctx}: write execution {:?} != expected {:?}",
                        dec.write_execution, want_exec
                    ));
                }
            } else if dec.write_execution.is_some() {
                return Err(format!(
                    "{ctx}: pre-anchor artifact rev {} carries unexpected write execution {:?}",
                    header.rev, dec.write_execution
                ));
            }
        }
        if anchored {
            for site in act_anchors.keys() {
                if !claimed_act.contains(site) {
                    return Err(format!(
                        "function '{}': ActivationSiteId({}) anchor not claimed by OWN0",
                        f.name, site.0
                    ));
                }
            }
            for site in write_anchors.keys() {
                if !claimed_write.contains(site) {
                    return Err(format!(
                        "function '{}': WriteSiteId({}) anchor not claimed by OWN0",
                        f.name, site.0
                    ));
                }
            }
        }
        total_ops += op_idx;
    }
    Ok(total_ops)
}

/// Validates every function of an O1 module against its O0 module.
pub(crate) fn validate(
    o0: &[IrFunction],
    o1: &[IrFunction],
) -> Vec<(String, Result<FnReport, String>)> {
    let mut evals = 0;
    let mut out: Vec<(String, Result<FnReport, String>)> = Vec::new();
    let mut map0: BTreeMap<&str, &IrFunction> = BTreeMap::new();
    let mut map1: BTreeMap<&str, &IrFunction> = BTreeMap::new();
    for f in o0 {
        if map0.insert(f.name.as_str(), f).is_some() {
            out.push((f.name.clone(), Err("duplicate function name at O0".into())));
        }
    }
    for f in o1 {
        if map1.insert(f.name.as_str(), f).is_some() {
            out.push((f.name.clone(), Err("duplicate function name at O1".into())));
        }
    }
    for (name, f0) in &map0 {
        let r = match map1.get(name) {
            None => Err("missing at O1".to_string()),
            Some(f1) => validate_function(&mut evals, f0, f1),
        };
        out.push(((*name).to_string(), r));
    }
    for name in map1.keys() {
        if !map0.contains_key(name) {
            out.push(((*name).to_string(), Err("extra function at O1".into())));
        }
    }
    out.push((
        "<vm-evaluations>".into(),
        Ok(FnReport {
            events: evals,
            ..Default::default()
        }),
    ));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use sm_emit::{CompileProfile, OptLevel};

    fn ir(src: &str, opt: OptLevel) -> Vec<IrFunction> {
        let profile = sm_front::ParserProfile::foundation_default();
        sm_ir::compile_program_to_ir_with_options_and_profile(
            src,
            CompileProfile::RustLike,
            opt,
            &profile,
        )
        .expect("compiles")
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    struct VmOutcome {
        result: String,
        steps: usize,
        asserts_held: u64,
        assert_failed: bool,
    }

    /// Runs `f` in the VM; `None` if the module does not emit or verify.
    fn run(funcs: &[IrFunction], f: &str, args: &[i32]) -> Option<VmOutcome> {
        let bytes = sm_ir::emit_ir_to_semcode(funcs, false).ok()?;
        let config = crate::contract_proof::exec_config(None, sm_runtime_core::CostModel::LegacyV1);
        let token = verify_semcode_token_with_quotas(&bytes, config.quotas).ok()?;
        let entry = token.require_entry(f).ok()?;
        let args = args.iter().map(|a| Value::I32(*a)).collect();
        let (v, seen) = run_verified_function_semcode_observing_asserts(&entry, args, config);
        Some(VmOutcome {
            result: format!("{v:?}"),
            steps: seen.steps,
            asserts_held: seen.held.values().sum(),
            assert_failed: seen.failed.is_some(),
        })
    }

    fn accepts(o0: &[IrFunction], o1: &[IrFunction]) -> bool {
        validate(o0, o1).iter().all(|(_, r)| r.is_ok())
    }

    const GRID: [i32; 7] = [-7, -1, 0, 1, 2, 5, 40];

    fn grid(funcs: &[IrFunction]) -> Vec<Option<VmOutcome>> {
        let mut out = Vec::new();
        for a in GRID {
            for b in GRID {
                out.push(run(funcs, "f", &[a, b]));
            }
        }
        out
    }

    fn outcomes_refine(o0: &[Option<VmOutcome>], o1: &[Option<VmOutcome>]) -> bool {
        o0.len() == o1.len()
            && o0.iter().zip(o1).all(|(a, b)| match (a, b) {
                (Some(w), Some(g)) => {
                    g.result == w.result
                        && g.steps <= w.steps
                        && g.asserts_held == w.asserts_held
                        && g.assert_failed == w.assert_failed
                }
                _ => false,
            })
    }

    const F: &str = "fn f(a: i32, b: i32) -> i32 {
    let mut s: i32 = 0;
    let mut i: i32 = 0;
    while i < 6 {
        if (a + i) / 3 == 1 { s = s + a * i; } else { s = s - b; }
        if s > 100 { break; }
        i = i + 1;
    }
    let q: i32 = s / (b + 1);
    return q + s - s / (b + 1);
}
fn main() { return; }
";

    /// Every single-point mutation of the O1 code of `f`: constants, operand
    /// order, deleted instructions, retargeted branches, substituted registers.
    fn mutants(o1: &[IrFunction]) -> Vec<(String, Vec<IrFunction>)> {
        let k = o1.iter().position(|f| f.name == "f").expect("f");
        let code = &o1[k].instrs;
        let labels: Vec<String> = code
            .iter()
            .filter_map(|i| match i {
                IrInstr::Label { name } => Some(name.clone()),
                _ => None,
            })
            .collect();
        let mut out = Vec::new();
        let mut put = |what: String, at: usize, new: Option<IrInstr>| {
            let mut m = o1.to_vec();
            match new {
                Some(i) => m[k].instrs[at] = i,
                None => {
                    m[k].instrs.remove(at);
                }
            }
            out.push((format!("{what} at {at}"), m));
        };
        for (at, i) in code.iter().enumerate() {
            let s = shape(i);
            match i {
                IrInstr::LoadI32 { dst, val } => put(
                    "constant+1".into(),
                    at,
                    Some(IrInstr::LoadI32 {
                        dst: *dst,
                        val: val.wrapping_add(1),
                    }),
                ),
                IrInstr::JmpIf { cond, label } => {
                    for l in labels.iter().filter(|l| *l != label) {
                        put(
                            format!("retarget {label}->{l}"),
                            at,
                            Some(IrInstr::JmpIf {
                                cond: *cond,
                                label: l.clone(),
                            }),
                        );
                    }
                }
                IrInstr::Label { .. } => continue,
                _ => {}
            }
            if !matches!(i, IrInstr::Ret { .. }) {
                put("delete".into(), at, None);
            }
            if let [a, b] = s.uses[..] {
                if a != b && Some(a) != s.def && Some(b) != s.def {
                    put(
                        "swap operands".into(),
                        at,
                        Some(remap(i, &|r| {
                            if r == a {
                                b
                            } else if r == b {
                                a
                            } else {
                                r
                            }
                        })),
                    );
                }
            }
            for (u, by) in s
                .uses
                .iter()
                .flat_map(|u| [(*u, u.wrapping_sub(1)), (*u, u.wrapping_add(1))])
            {
                if Some(u) != s.def && Some(by) != s.def {
                    put(
                        format!("r{u}->r{by}"),
                        at,
                        Some(remap(i, &|r| if r == u { by } else { r })),
                    );
                }
            }
        }
        out
    }

    /// Soundness: a mutant the validator accepts must behave exactly like O0
    /// (results and traps) on every grid input, per the VM. Usefulness: most
    /// mutants are rejected. Malformed mutants must be rejected or refused by
    /// the emitter/verifier, never accepted into a crash.
    #[test]
    fn accepted_mutants_behave_like_o0_and_most_are_rejected() {
        let (o0, o1) = (ir(F, OptLevel::O0), ir(F, OptLevel::O1));
        assert!(accepts(&o0, &o1), "{:?}", validate(&o0, &o1));
        assert!(accepts(&o0, &o0));
        let want = grid(&o0);
        assert!(want.iter().all(Option::is_some));
        assert!(
            want.iter()
                .any(|w| w.as_ref().is_some_and(|w| w.result.contains("Err"))),
            "grid must reach a trap"
        );
        let (mut total, mut killed, mut accepted) = (0, 0, Vec::new());
        for (what, m) in mutants(&o1) {
            total += 1;
            if !accepts(&o0, &m) {
                killed += 1;
                continue;
            }
            let got = grid(&m);
            assert!(
                outcomes_refine(&want, &got),
                "validator accepted a non-equivalent/step-increasing mutant: {what}"
            );
            accepted.push(what);
        }
        assert!(total > 150, "{total} mutants");
        eprintln!("mutants: {total}, rejected: {killed}, accepted (VM-equivalent): {accepted:?}");
        assert!(
            killed * 10 >= total * 9,
            "killed {killed} of {total}; accepted {accepted:?}"
        );
    }

    #[test]
    fn malformed_and_targeted_corruptions_are_rejected() {
        let (o0, o1) = (ir(F, OptLevel::O0), ir(F, OptLevel::O1));
        let k = o1.iter().position(|f| f.name == "f").unwrap();
        let edit = |g: &dyn Fn(&mut Vec<IrInstr>)| {
            let mut m = o1.clone();
            g(&mut m[k].instrs);
            m
        };
        let cases: Vec<(&str, Vec<IrFunction>)> = vec![
            (
                "jump to a missing label",
                edit(&|c| {
                    c.insert(
                        0,
                        IrInstr::Jmp {
                            label: "nowhere".into(),
                        },
                    )
                }),
            ),
            (
                "jump back into the entry",
                edit(&|c| {
                    c.insert(0, IrInstr::Label { name: "top".into() });
                    let at = c.len() - 1;
                    c.insert(
                        at,
                        IrInstr::Jmp {
                            label: "top".into(),
                        },
                    );
                }),
            ),
            (
                "store dropped",
                edit(&|c| {
                    let at = c
                        .iter()
                        .position(|i| matches!(i, IrInstr::StoreVar { .. }))
                        .unwrap();
                    c.remove(at);
                }),
            ),
            (
                "trap removed",
                edit(&|c| {
                    let at = c
                        .iter()
                        .position(|i| matches!(i, IrInstr::DivI32 { .. }))
                        .unwrap();
                    let IrInstr::DivI32 { dst, lhs, rhs } = c[at].clone() else {
                        unreachable!()
                    };
                    c[at] = IrInstr::AddI32 { dst, lhs, rhs };
                }),
            ),
            (
                "duplicated label",
                edit(&|c| {
                    let l = c.iter().find_map(|i| match i {
                        IrInstr::Label { name } => Some(name.clone()),
                        _ => None,
                    });
                    let at = c.len() - 1;
                    c.insert(at, IrInstr::Label { name: l.unwrap() });
                }),
            ),
            (
                "function missing",
                o1.iter().filter(|f| f.name != "f").cloned().collect(),
            ),
        ];
        for (what, m) in cases {
            assert!(!accepts(&o0, &m), "accepted: {what}");
        }
    }

    /// Completeness on adversarial generated programs: loops, branches,
    /// redefinitions, aliasing copies and trapping division, from a fixed
    /// seed. The real O1 output must validate and agree with O0 in the VM.
    #[test]
    fn generated_programs_validate_and_agree_in_the_vm() {
        let mut seed: u64 = 0x5eed_0004_0003;
        let mut next = |n: u64| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) % n
        };
        let vars = ["a", "b", "x", "y"];
        for p in 0..40 {
            let mut body = String::from(
                "    let mut x: i32 = a;\n    let mut y: i32 = b;\n    let mut n: i32 = 0;\n",
            );
            body += "    while n < 4 {\n";
            for _ in 0..(3 + next(5)) {
                let (d, l, r) = (
                    ["x", "y"][next(2) as usize],
                    vars[next(4) as usize],
                    vars[next(4) as usize],
                );
                let op = ["+", "-", "*", "/"][next(4) as usize];
                let stmt = match next(4) {
                    0 => format!("        {d} = {l} {op} {r};\n"),
                    1 => format!(
                        "        if {l} < {r} {{ {d} = {l} {op} {r}; }} else {{ {d} = {r}; }}\n"
                    ),
                    2 => format!("        {d} = {l};\n        {d} = {d} {op} {r};\n"),
                    _ => format!("        if {l} == {r} {{ break; }}\n"),
                };
                body += &stmt;
            }
            body += "        n = n + 1;\n    }\n    return x - y;\n";
            let src =
                format!("fn f(a: i32, b: i32) -> i32 {{\n{body}}}\nfn main() {{ return; }}\n");
            let (o0, o1) = (ir(&src, OptLevel::O0), ir(&src, OptLevel::O1));
            assert!(
                accepts(&o0, &o1),
                "program {p} rejected: {:?}\n{src}",
                validate(&o0, &o1)
            );
            for a in GRID {
                for b in GRID {
                    let w = run(&o0, "f", &[a, b]).expect("o0 run");
                    let g = run(&o1, "f", &[a, b]).expect("o1 run");
                    assert_eq!(g.result, w.result, "program {p} ({a},{b})\n{src}");
                    assert!(
                        g.steps <= w.steps,
                        "program {p} ({a},{b}) steps {} > {}\n{src}",
                        g.steps,
                        w.steps
                    );
                    assert_eq!(g.asserts_held, w.asserts_held);
                    assert_eq!(g.assert_failed, w.assert_failed);
                }
            }
        }
    }

    /// The emitter boundary: the artifact is exactly the validated IR, one
    /// operation per instruction; a dropped or substituted instruction in the
    /// IR handed to the checker is detected against the real artifact.
    #[test]
    fn emitted_artifact_matches_validated_ir_instruction_for_instruction() {
        for opt in [OptLevel::O0, OptLevel::O1] {
            let (bytes, funcs) =
                sm_ir::compile_program_to_semcode_and_ir(F, CompileProfile::RustLike, opt).unwrap();
            let n = emitted_matches(&funcs, &bytes).expect("matches");
            assert!(n > 40);
            let k = funcs.iter().position(|f| f.name == "f").unwrap();
            let at = funcs[k]
                .instrs
                .iter()
                .position(|i| matches!(i, IrInstr::DivI32 { .. }))
                .unwrap();
            let mut dropped = funcs.clone();
            dropped[k].instrs.remove(at);
            assert!(emitted_matches(&dropped, &bytes).is_err());
            let mut swapped = funcs.clone();
            let IrInstr::DivI32 { dst, lhs, rhs } = swapped[k].instrs[at].clone() else {
                unreachable!()
            };
            swapped[k].instrs[at] = IrInstr::AddI32 { dst, lhs, rhs };
            assert!(emitted_matches(&swapped, &bytes).is_err());
            assert!(emitted_matches(&funcs, b"not semcode").is_err());
        }
    }

    #[test]
    fn s12_03_hardened_tv_rejects_labels_uninit_prefix_steps_signatures_ownership_and_emitter_corruptions(
    ) {
        let (o0, o1) = (ir(F, OptLevel::O0), ir(F, OptLevel::O1));
        let k = o1.iter().position(|f| f.name == "f").unwrap();

        // 1. Dangling non-alias JmpIf & non-leading Jmp must return Err, never panic.
        {
            let mut m = o1.clone();
            let at = m[k]
                .instrs
                .iter()
                .position(|i| matches!(i, IrInstr::JmpIf { .. }))
                .unwrap();
            if let IrInstr::JmpIf { label, .. } = &mut m[k].instrs[at] {
                *label = "nowhere_jmpif".into();
            }
            assert!(!accepts(&o0, &m), "dangling JmpIf accepted");
        }
        {
            let mut m = o1.clone();
            let at = m[k].instrs.len() - 1;
            m[k].instrs.insert(
                at,
                IrInstr::Jmp {
                    label: "nowhere_nonlead".into(),
                },
            );
            assert!(!accepts(&o0, &m), "dangling non-leading Jmp accepted");
        }

        // 2. Duplicate label involving an alias block must be rejected.
        {
            let mut m = o1.clone();
            let lbl = m[k]
                .instrs
                .iter()
                .find_map(|i| match i {
                    IrInstr::Label { name } => Some(name.clone()),
                    _ => None,
                })
                .unwrap();
            let end_idx = m[k].instrs.len();
            m[k].instrs
                .insert(end_idx, IrInstr::Label { name: lbl.clone() });
            m[k].instrs.insert(end_idx + 1, IrInstr::Jmp { label: lbl });
            assert!(!accepts(&o0, &m), "duplicate alias label accepted");
        }

        // 3. Empty label name must be rejected.
        {
            let mut m = o1.clone();
            m[k].instrs.insert(
                0,
                IrInstr::Label {
                    name: String::new(),
                },
            );
            assert!(!accepts(&o0, &m), "empty label accepted");
        }

        // 4. Uninitialized register read inserted in O1 (entry block) must be rejected.
        {
            let mut m = o1.clone();
            m[k].instrs.insert(
                0,
                IrInstr::AddI32 {
                    dst: 90,
                    lhs: 88,
                    rhs: 88,
                },
            );
            assert!(!accepts(&o0, &m), "uninitialized reg read in O1 accepted");
        }

        // 5. Prefix Step violation before taken JmpIf (equal block-end steps, +1 before branch).
        {
            let src = "fn g(x: i32) -> i32 { if x > 0 { return 1; } let a = 1; let b = 2; return a + b; }\nfn main() { return; }\n";
            let base = ir(src, OptLevel::O0);
            let mut m = base.clone();
            let gi = m.iter().position(|f| f.name == "g").unwrap();
            let br = m[gi]
                .instrs
                .iter()
                .position(|i| matches!(i, IrInstr::JmpIf { .. }))
                .unwrap();
            // Insert a dead LoadI32 before JmpIf and remove two dead instructions after JmpIf
            // (by turning a post-branch block's copy), or compare against base with extra dead load after branch.
            let mut b0 = base.clone();
            b0[gi]
                .instrs
                .insert(br + 1, IrInstr::LoadI32 { dst: 70, val: 0 });
            b0[gi]
                .instrs
                .insert(br + 2, IrInstr::LoadI32 { dst: 71, val: 0 });
            m[gi]
                .instrs
                .insert(br, IrInstr::LoadI32 { dst: 70, val: 0 });
            assert!(
                !accepts(&b0, &m),
                "prefix step violation before JmpIf accepted"
            );
        }

        // 6. Prefix Step violation before trap (DivI32).
        {
            let src =
                "fn g(a: i32, b: i32) -> i32 { let q = a / b; return q; }\nfn main() { return; }\n";
            let mut b0 = ir(src, OptLevel::O0);
            let mut m = b0.clone();
            let gi = m.iter().position(|f| f.name == "g").unwrap();
            let div = m[gi]
                .instrs
                .iter()
                .position(|i| matches!(i, IrInstr::DivI32 { .. }))
                .unwrap();
            b0[gi]
                .instrs
                .insert(div + 1, IrInstr::LoadI32 { dst: 70, val: 0 });
            b0[gi]
                .instrs
                .insert(div + 2, IrInstr::LoadI32 { dst: 71, val: 0 });
            m[gi]
                .instrs
                .insert(div, IrInstr::LoadI32 { dst: 70, val: 0 });
            assert!(
                !accepts(&b0, &m),
                "prefix step violation before trap accepted"
            );
        }

        // 7. Entry alias hop (+1 step at function entry) must be rejected.
        {
            let mut m = o0.clone();
            let fk = m.iter().position(|f| f.name == "f").unwrap();
            m[fk].instrs.insert(
                0,
                IrInstr::Jmp {
                    label: "entry_hop".into(),
                },
            );
            m[fk].instrs.insert(
                1,
                IrInstr::Label {
                    name: "entry_hop".into(),
                },
            );
            assert!(!accepts(&o0, &m), "entry alias hop accepted");
        }

        // 8. Function signature mismatch must be rejected.
        {
            let mut m = o1.clone();
            m[k].params.pop();
            assert!(!accepts(&o0, &m), "signature mismatch accepted");
        }

        // 9. Duplicate function names / extra function (same total len) must be rejected.
        {
            let mut d0 = o0.clone();
            d0.push(d0[k].clone());
            let mut d1 = o1.clone();
            let mut extra = d1[k].clone();
            extra.name = "extra_fn".into();
            d1.push(extra);
            assert!(!accepts(&d0, &d1), "duplicate/extra functions accepted");
        }

        // 10. Ownership tampering (FrameEntry Borrow & MakeRecord write_site drop) must be rejected.
        {
            let mut m = o1.clone();
            m[k].ownership_events.push(sm_ir::OwnershipPathEvent {
                kind: OwnershipPathEventKind::Borrow,
                path: AccessPath::new("__sm_local_0_a".into()),
                activation_site: None,
                write_site: None,
            });
            assert!(!accepts(&o0, &m), "tampered FrameEntry Borrow accepted");
        }
        {
            let mut b0 = o0.clone();
            let mut b1 = o0.clone();
            let fk = b0.iter().position(|f| f.name == "f").unwrap();
            let ws = WriteSiteId(99);
            b0[fk].instrs.insert(
                2,
                IrInstr::MakeRecord {
                    dst: 77,
                    name: "R".into(),
                    items: vec![0],
                    write_site: Some(ws),
                },
            );
            b0[fk].ownership_events.push(sm_ir::OwnershipPathEvent {
                kind: OwnershipPathEventKind::Write,
                path: AccessPath::new("__sm_local_0_a".into()),
                activation_site: None,
                write_site: Some(ws),
            });
            assert!(
                !accepts(&b0, &b1),
                "dropping MakeRecord with write_site accepted"
            );
            // Also verify mutating the Write path for the same WriteSiteId is rejected.
            b1[fk].instrs.insert(
                2,
                IrInstr::MakeRecord {
                    dst: 77,
                    name: "R".into(),
                    items: vec![0],
                    write_site: Some(ws),
                },
            );
            b1[fk].ownership_events.push(sm_ir::OwnershipPathEvent {
                kind: OwnershipPathEventKind::Write,
                path: AccessPath::new("__sm_local_1_b".into()),
                activation_site: None,
                write_site: Some(ws),
            });
            assert!(!accepts(&b0, &b1), "tampered WriteSiteId path accepted");
        }

        // 11. Binary-exact emitter boundary (`emitted_matches`) operand/metadata corruptions.
        {
            let (bytes, funcs) =
                sm_ir::compile_program_to_semcode_and_ir(F, CompileProfile::RustLike, OptLevel::O1)
                    .unwrap();
            let fk = funcs.iter().position(|f| f.name == "f").unwrap();

            // 11a. Corrupted register operand (same opcode).
            let mut bad_reg = funcs.clone();
            let div_i = bad_reg[fk]
                .instrs
                .iter()
                .position(|i| matches!(i, IrInstr::DivI32 { .. }))
                .unwrap();
            if let IrInstr::DivI32 { lhs, rhs, .. } = &mut bad_reg[fk].instrs[div_i] {
                std::mem::swap(lhs, rhs);
            }
            assert!(emitted_matches(&bad_reg, &bytes).is_err());

            // 11b. Corrupted scalar immediate (`LoadI32` val + 1).
            let mut bad_imm = funcs.clone();
            let li = bad_imm[fk]
                .instrs
                .iter()
                .position(|i| matches!(i, IrInstr::LoadI32 { .. }))
                .unwrap();
            if let IrInstr::LoadI32 { val, .. } = &mut bad_imm[fk].instrs[li] {
                *val = val.wrapping_add(1);
            }
            assert!(emitted_matches(&bad_imm, &bytes).is_err());

            // 11c. Corrupted f64 sign bit (+0.0 vs -0.0).
            let f64_src = "fn z() -> f64 { return 0.0; }\nfn main() { return; }\n";
            let (fb, mut ff) = sm_ir::compile_program_to_semcode_and_ir(
                f64_src,
                CompileProfile::RustLike,
                OptLevel::O0,
            )
            .unwrap();
            assert!(emitted_matches(&ff, &fb).is_ok());
            let zi = ff.iter().position(|f| f.name == "z").unwrap();
            let fi = ff[zi]
                .instrs
                .iter()
                .position(|i| matches!(i, IrInstr::LoadF64 { .. }))
                .unwrap();
            if let IrInstr::LoadF64 { val, .. } = &mut ff[zi].instrs[fi] {
                *val = -0.0;
            }
            assert!(emitted_matches(&ff, &fb).is_err());

            // 11d. Corrupted string operand (`StoreVar` name changed).
            let mut bad_str = funcs.clone();
            let si = bad_str[fk]
                .instrs
                .iter()
                .position(|i| matches!(i, IrInstr::StoreVar { .. }))
                .unwrap();
            if let IrInstr::StoreVar { name, .. } = &mut bad_str[fk].instrs[si] {
                *name = "corrupted_var".into();
            }
            assert!(emitted_matches(&bad_str, &bytes).is_err());

            // 11e. Corrupted jump target label.
            let mut bad_jmp = funcs.clone();
            let ji = bad_jmp[fk]
                .instrs
                .iter()
                .position(|i| matches!(i, IrInstr::JmpIf { .. }))
                .unwrap();
            let other_lbl = bad_jmp[fk]
                .instrs
                .iter()
                .find_map(|i| match i {
                    IrInstr::Label { name } => Some(name.clone()),
                    _ => None,
                })
                .unwrap();
            if let IrInstr::JmpIf { label, .. } = &mut bad_jmp[fk].instrs[ji] {
                *label = if *label == other_lbl {
                    "while_0_end".into()
                } else {
                    other_lbl
                };
            }
            assert!(emitted_matches(&bad_jmp, &bytes).is_err());

            // 11f. Extra function in artifact `bytes` not in `funcs`.
            let fewer: Vec<_> = funcs.iter().filter(|f| f.name != "main").cloned().collect();
            assert!(emitted_matches(&fewer, &bytes).is_err());

            // 11g. Corrupted SIG0 (`f.params` mismatch).
            let mut bad_sig = funcs.clone();
            bad_sig[fk].params.pop();
            assert!(emitted_matches(&bad_sig, &bytes).is_err());

            // 11h. Corrupted OWN0 (extra ownership event in IR).
            let mut bad_own = funcs.clone();
            bad_own[fk]
                .ownership_events
                .push(sm_ir::OwnershipPathEvent {
                    kind: OwnershipPathEventKind::Borrow,
                    path: AccessPath::new("__sm_local_0_a".into()),
                    activation_site: None,
                    write_site: None,
                });
            assert!(emitted_matches(&bad_own, &bytes).is_err());
        }

        // 12. Effect (`print`) + `assert` fixture: O0 and O1 validate and match
        // on result, Steps <= O0, asserts, and exact observation trace.
        {
            let eff_src = "fn main() {
    let mut s: i32 = 0;
    let mut i: i32 = 0;
    while i < 4 {
        s = s + i;
        assert(s >= 0);
        print(to_text(s));
        i = i + 1;
    }
    assert(s == 6);
    return;
}
";
            let (b0, ir0) = sm_ir::compile_program_to_semcode_and_ir(
                eff_src,
                CompileProfile::RustLike,
                OptLevel::O0,
            )
            .unwrap();
            let (b1, ir1) = sm_ir::compile_program_to_semcode_and_ir(
                eff_src,
                CompileProfile::RustLike,
                OptLevel::O1,
            )
            .unwrap();
            assert!(accepts(&ir0, &ir1), "{:?}", validate(&ir0, &ir1));
            assert!(emitted_matches(&ir0, &b0).is_ok());
            assert!(emitted_matches(&ir1, &b1).is_ok());
            let cfg =
                crate::contract_proof::exec_config(None, sm_runtime_core::CostModel::LegacyV1);
            let t0 = verify_semcode_token_with_quotas(&b0, cfg.quotas).unwrap();
            let t1 = verify_semcode_token_with_quotas(&b1, cfg.quotas).unwrap();
            let o0_obs =
                sm_vm::run_verified_entry_semcode_collecting_hello_observations_with_config(
                    &t0.require_entry("main").unwrap(),
                    cfg,
                )
                .unwrap();
            let o1_obs =
                sm_vm::run_verified_entry_semcode_collecting_hello_observations_with_config(
                    &t1.require_entry("main").unwrap(),
                    cfg,
                )
                .unwrap();
            assert_eq!(o0_obs, o1_obs);
            let m0 = run(&ir0, "main", &[]).unwrap();
            let m1 = run(&ir1, "main", &[]).unwrap();
            assert_eq!(m1.result, m0.result);
            assert!(m1.steps <= m0.steps);
            assert_eq!(m1.asserts_held, m0.asserts_held);
            assert_eq!(m1.assert_failed, m0.assert_failed);
        }

        // 13. R3 Finding #2: trap-capable `CmpEq` (mismatched types) folded to
        // `LoadBool(false)` or dropped must be rejected by TV.
        {
            let o0_cmp = vec![IrFunction {
                name: "bad_cmp".into(),
                params: Vec::new(),
                ownership_events: Vec::new(),
                instrs: vec![
                    IrInstr::LoadI32 { dst: 0, val: 1 },
                    IrInstr::LoadBool { dst: 1, val: false },
                    IrInstr::CmpEq {
                        dst: 2,
                        lhs: 0,
                        rhs: 1,
                    },
                    IrInstr::Ret { src: Some(2) },
                ],
            }];
            let o1_folded = vec![IrFunction {
                name: "bad_cmp".into(),
                params: Vec::new(),
                ownership_events: Vec::new(),
                instrs: vec![
                    IrInstr::LoadI32 { dst: 0, val: 1 },
                    IrInstr::LoadBool { dst: 1, val: false },
                    IrInstr::LoadBool { dst: 2, val: false },
                    IrInstr::Ret { src: Some(2) },
                ],
            }];
            assert!(
                !accepts(&o0_cmp, &o1_folded),
                "folding trapping CmpEq(I32, Bool) to LoadBool(false) accepted"
            );
            // Also dropping unused trapping CmpEq must be rejected.
            let o0_unused = vec![IrFunction {
                name: "bad_cmp_unused".into(),
                params: Vec::new(),
                ownership_events: Vec::new(),
                instrs: vec![
                    IrInstr::LoadI32 { dst: 0, val: 1 },
                    IrInstr::LoadBool { dst: 1, val: false },
                    IrInstr::CmpEq {
                        dst: 2,
                        lhs: 0,
                        rhs: 1,
                    },
                    IrInstr::Ret { src: Some(0) },
                ],
            }];
            let o1_dropped = vec![IrFunction {
                name: "bad_cmp_unused".into(),
                params: Vec::new(),
                ownership_events: Vec::new(),
                instrs: vec![
                    IrInstr::LoadI32 { dst: 0, val: 1 },
                    IrInstr::LoadBool { dst: 1, val: false },
                    IrInstr::Ret { src: Some(0) },
                ],
            }];
            assert!(
                !accepts(&o0_unused, &o1_dropped),
                "dropping unused trapping CmpEq(I32, Bool) accepted"
            );
        }

        // 14. R3 Finding #5: O0 has alias hop on JmpIf (hops_0 = 1), O1 removes
        // alias hop (hops_1 = 0) while inserting a dead op before JmpIf
        // (s1_base > s0_base even though s1_hops == s0_hops) -> must be rejected.
        {
            let o0_hop = vec![IrFunction {
                name: "hop_br".into(),
                params: vec![sm_format::semcode_format::CallableValueFamily::Bool],
                ownership_events: Vec::new(),
                instrs: vec![
                    IrInstr::JmpIf {
                        cond: 0,
                        label: "alias_t".into(),
                    },
                    IrInstr::LoadI32 { dst: 1, val: 10 },
                    IrInstr::Ret { src: Some(1) },
                    IrInstr::Label {
                        name: "alias_t".into(),
                    },
                    IrInstr::Jmp {
                        label: "real_t".into(),
                    },
                    IrInstr::Label {
                        name: "real_t".into(),
                    },
                    IrInstr::LoadI32 { dst: 1, val: 20 },
                    IrInstr::Ret { src: Some(1) },
                ],
            }];
            let o1_bad = vec![IrFunction {
                name: "hop_br".into(),
                params: vec![sm_format::semcode_format::CallableValueFamily::Bool],
                ownership_events: Vec::new(),
                instrs: vec![
                    IrInstr::LoadI32 { dst: 1, val: 0 },
                    IrInstr::JmpIf {
                        cond: 0,
                        label: "real_t".into(),
                    },
                    IrInstr::LoadI32 { dst: 1, val: 10 },
                    IrInstr::Ret { src: Some(1) },
                    IrInstr::Label {
                        name: "real_t".into(),
                    },
                    IrInstr::LoadI32 { dst: 1, val: 20 },
                    IrInstr::Ret { src: Some(1) },
                ],
            }];
            assert!(
                !accepts(&o0_hop, &o1_bad),
                "dead op before JmpIf masked by reduced alias hops accepted"
            );
        }

        // 15. R3 Finding #6: extra defined register in O1 (QuotaKind::Registers)
        // must be rejected even with equal Step count; write-site check orders
        // before read_uninit.
        {
            let o0_regs = vec![IrFunction {
                name: "reg_bound".into(),
                params: Vec::new(),
                ownership_events: Vec::new(),
                instrs: vec![
                    IrInstr::LoadI32 { dst: 1, val: 1 },
                    IrInstr::LoadI32 { dst: 2, val: 2 },
                    IrInstr::Ret { src: Some(2) },
                ],
            }];
            let o1_extra_reg = vec![IrFunction {
                name: "reg_bound".into(),
                params: Vec::new(),
                ownership_events: Vec::new(),
                instrs: vec![
                    IrInstr::LoadI32 { dst: 99, val: 1 },
                    IrInstr::LoadI32 { dst: 2, val: 2 },
                    IrInstr::Ret { src: Some(2) },
                ],
            }];
            assert!(
                !accepts(&o0_regs, &o1_extra_reg),
                "O1 defining extra register r99 not defined by O0 accepted"
            );
        }

        // 16. R3 Findings #1 & #3: pre-anchor revision with IR ownership sites,
        // standalone unclaimed ownership site, and ADT0 mismatch must be rejected
        // by `emitted_matches`.
        {
            // 16a. Pre-anchor rev (HEADER_V19, rev = 20 < 21) with an IR ownership site.
            use sm_format::semcode_format::{
                write_u16_le, write_u32_le, MAGIC19, OWNERSHIP_EVENT_KIND_BORROW,
                OWNERSHIP_SECTION_TAG, SIGNATURE_SECTION_TAG,
            };
            let mut fn_code = Vec::new();
            // String table: 1 string "x"
            write_u16_le(&mut fn_code, 1);
            write_u16_le(&mut fn_code, 1);
            fn_code.extend_from_slice(b"x");
            // OWN0: 1 borrow ("x"), 0 writes (pre-anchor rev 20 has no activation tag)
            fn_code.extend_from_slice(&OWNERSHIP_SECTION_TAG);
            write_u16_le(&mut fn_code, 1);
            fn_code.push(OWNERSHIP_EVENT_KIND_BORROW);
            write_u32_le(&mut fn_code, 0); // root string id "x"
            write_u16_le(&mut fn_code, 0); // 0 components
                                           // SIG0: 0 params
            fn_code.extend_from_slice(&SIGNATURE_SECTION_TAG);
            write_u16_le(&mut fn_code, 0);
            // Bytecode: LoadI32 r0 1; StoreVar "x" r0; Ret None
            fn_code.push(Opcode::LoadI32 as u8);
            write_u16_le(&mut fn_code, 0);
            fn_code.extend_from_slice(&1i32.to_le_bytes());
            fn_code.push(Opcode::StoreVar as u8);
            write_u16_le(&mut fn_code, 0);
            write_u16_le(&mut fn_code, 0);
            fn_code.push(Opcode::Ret as u8);
            fn_code.push(0);

            let mut pre_anchor_bytes = Vec::new();
            pre_anchor_bytes.extend_from_slice(&MAGIC19);
            write_u16_le(&mut pre_anchor_bytes, 4);
            pre_anchor_bytes.extend_from_slice(b"main");
            write_u32_le(&mut pre_anchor_bytes, fn_code.len() as u32);
            pre_anchor_bytes.extend_from_slice(&fn_code);

            let act = ActivationSiteId(1);
            let ir_with_site = vec![IrFunction {
                name: "main".into(),
                params: Vec::new(),
                ownership_events: vec![sm_ir::OwnershipPathEvent {
                    kind: OwnershipPathEventKind::Borrow,
                    path: AccessPath::new("x".into()),
                    activation_site: Some(act),
                    write_site: None,
                }],
                instrs: vec![
                    IrInstr::LoadI32 { dst: 0, val: 1 },
                    IrInstr::StoreVar {
                        name: "x".into(),
                        src: 0,
                        activation_site: Some(act),
                        write_site: None,
                    },
                    IrInstr::Ret { src: None },
                ],
            }];
            assert!(
                decode_semcode(&pre_anchor_bytes).is_ok(),
                "pre-anchor test fixture must decode"
            );
            assert!(
                emitted_matches(&ir_with_site, &pre_anchor_bytes).is_err(),
                "pre-anchor rev < 21 with IR ownership site must be rejected"
            );

            // 16b. Standalone `emitted_matches` rejects IR with an unclaimed ActivationSiteId.
            let (b_simple, mut ir_simple) = sm_ir::compile_program_to_semcode_and_ir(
                "fn main() { let x: i32 = 1; return; }\n",
                CompileProfile::RustLike,
                OptLevel::O0,
            )
            .unwrap();
            assert!(emitted_matches(&ir_simple, &b_simple).is_ok());
            if let Some(IrInstr::StoreVar {
                activation_site, ..
            }) = ir_simple[0]
                .instrs
                .iter_mut()
                .find(|i| matches!(i, IrInstr::StoreVar { .. }))
            {
                *activation_site = Some(ActivationSiteId(42));
            }
            assert!(
                emitted_matches(&ir_simple, &b_simple).is_err(),
                "unclaimed ActivationSiteId in standalone emitted_matches accepted"
            );

            // 16c. ADT0 descriptor corruption rejected by `emitted_matches`.
            let adt_src = "enum MyBox { TagA(i32), TagB }\nfn use_box() -> i32 { let b = MyBox::TagA(7); match b { MyBox::TagA(v) => { return v; } MyBox::TagB => { return 0; } } }\nfn main() { return; }\n";
            let (adt_bytes, adt_ir) = sm_ir::compile_program_to_semcode_and_ir(
                adt_src,
                CompileProfile::RustLike,
                OptLevel::O0,
            )
            .unwrap();
            assert!(emitted_matches(&adt_ir, &adt_bytes).is_ok());
            // Corrupt `MyBox` variant name `TagA` -> `TagX` in the module-level ADT0
            // section only (leaving the function's string table intact so bytecode
            // still references `TagA` while ADT0 declares `TagX`).
            let mut bad_adt_bytes = adt_bytes.clone();
            let pos = bad_adt_bytes
                .windows(4)
                .position(|w| w == b"TagA")
                .expect("TagA in ADT0");
            bad_adt_bytes[pos + 3] = b'X';
            assert!(
                decode_semcode(&bad_adt_bytes).is_ok(),
                "mutated ADT0 fixture must remain structurally decodable"
            );
            assert!(
                emitted_matches(&adt_ir, &bad_adt_bytes).is_err(),
                "ADT0 variant-name mismatch accepted by emitted_matches"
            );
        }
    }
}
