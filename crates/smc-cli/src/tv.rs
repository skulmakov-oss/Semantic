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
//! - **Steps.** Along the matched path, O1 executes no more IR instructions
//!   than O0 in each block (alias jumps `L: jmp M` counted), takes no more
//!   alias jumps on any branch, and its map accesses are a sub-multiset of
//!   O0's with equal operands (the value-dependent Map charges of every
//!   versioned cost model). That VM Steps follow from IR instruction counts
//!   relies on both levels sharing the IR-to-SemCode emitter; it is checked
//!   by the O0/O1 differential (Steps per run), not proved here.
//!
//! What this establishes: for the validated function, every O0 execution is
//! matched by the O1 execution with the same events, traps and result, with
//! no more IR instructions per block. Trust base: the term semantics (equal
//! terms over equal inputs give equal values, the VM is deterministic), the
//! instruction table `shape` (which instruction is pure, may trap, has an
//! effect), and the VM for constant folds. What it does not: it is a check of each compiled program, not
//! a proof that the passes are correct for all programs. Rejection is
//! fail-closed (the program is reported, never assumed correct).

use std::collections::{BTreeMap, BTreeSet};

use sm_ir::{IrFunction, IrInstr};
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
            class: C::Pure,
        },
        I::SequenceIsEmpty { dst, src } => Shape {
            def: Some(*dst),
            uses: {
                let u: Vec<u16> = vec![*src];
                u
            },
            key: "SequenceIsEmpty".to_string(),
            class: C::Pure,
        },
        I::SequenceContains { dst, seq, val } => Shape {
            def: Some(*dst),
            uses: {
                let u: Vec<u16> = vec![*seq, *val];
                u
            },
            key: "SequenceContains".to_string(),
            class: C::Pure,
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
            class: C::Pure,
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
            class: C::Pure,
        },
        I::TupleGet { dst, src, index } => Shape {
            def: Some(*dst),
            uses: {
                let u: Vec<u16> = vec![*src];
                u
            },
            key: format!("TupleGet{:?}", (index,)),
            class: C::Pure,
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
            class: C::Pure,
        },
        I::CmpNe { dst, lhs, rhs } => Shape {
            def: Some(*dst),
            uses: {
                let u: Vec<u16> = vec![*lhs, *rhs];
                u
            },
            key: "CmpNe".to_string(),
            class: C::Pure,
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
        let regs = shape(op).uses;
        let mut instrs = Vec::new();
        for (k, l) in loads.iter().enumerate() {
            instrs.push(remap(l, &|_| k as u16));
        }
        let n = loads.len() as u16;
        instrs.push(remap(op, &|r| {
            regs.iter().position(|x| *x == r).map_or(n, |p| p as u16)
        }));
        instrs.push(IrInstr::Ret { src: Some(n) });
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

fn blocks(gs: &[Group], cl: &mut Classes) -> Result<Blocks, String> {
    let mut b = Blocks {
        at: BTreeMap::new(),
        canon: BTreeMap::new(),
        hops: BTreeMap::new(),
    };
    let by_label: BTreeMap<&str, &Group> = gs
        .iter()
        .flat_map(|g| g.labels.iter().map(move |l| (l.as_str(), g)))
        .collect();
    for g in gs {
        for l in &g.labels {
            b.canon.insert(l.clone(), cl.find(l));
            let (mut cur, mut n) = (g, 0);
            while let Some(t) = &cur.alias {
                n += 1;
                match by_label.get(t.as_str()) {
                    Some(next) if n <= gs.len() => cur = next,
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
    Facts { val, bound, eqs }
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

/// At function entry every register holds its argument (or nothing).
fn entry_facts(tm: &mut Terms, f: &IrFunction) -> Facts {
    let mut val = BTreeMap::new();
    for i in &f.instrs {
        let s = shape(i);
        for r in s.uses.into_iter().chain(s.def) {
            val.insert(Loc::Reg(r), tm.intern(Term::Param(r)));
        }
    }
    Facts {
        val,
        bound: BTreeSet::new(),
        eqs: BTreeSet::new(),
    }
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
    let init = entry_facts(tm, f);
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
            let run = run_block(tm, f, b, name, ver, st, &none)?;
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
    edges: Vec<Edge>,
    /// `goto` or `ret` (with its term).
    end: (String, Vec<usize>),
    steps: usize,
    maps: Vec<(String, Vec<usize>)>,
    /// Alias jumps taken on each conditional edge, in event order.
    br_hops: Vec<usize>,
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
) -> Result<Run, String> {
    let (lo, hi) = b.at[name];
    let mut regs: BTreeMap<u16, usize> = BTreeMap::new();
    let mut slots: BTreeMap<String, usize> = BTreeMap::new();
    let mut bound: BTreeSet<String> = BTreeSet::new();
    // Operations that already ran on every path here cannot trap again.
    let mut traps: BTreeSet<usize> = BTreeSet::new();
    for t in facts.val.values() {
        subterms(tm, *t, &mut traps);
    }
    let mut run = Run::default();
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
                bound: &BTreeSet<String>| Edge {
        to,
        regs: regs.clone(),
        slots: slots.clone(),
        bound: bound.clone(),
    };
    for i in &f.instrs[lo..hi] {
        let s = shape(i);
        if !matches!(i, IrInstr::Label { .. }) {
            run.steps += 1;
        }
        let args: Vec<usize> = s.uses.iter().map(|r| read(tm, &regs, *r)).collect();
        match (s.class, i) {
            (C::Control, IrInstr::JmpIf { label, .. }) => {
                let to = b.canon[label].clone();
                match tm.bool_const(args[0]) {
                    Some(true) => {
                        run.steps += b.hops[label];
                        run.end = ("goto ".to_string() + &to, Vec::new());
                        run.edges.push(edge(to, &regs, &slots, &bound));
                        return Ok(run);
                    }
                    Some(false) => {}
                    None => {
                        run.br_hops.push(b.hops[label]);
                        run.events.push((format!("br {to}"), args));
                        run.edges.push(edge(to, &regs, &slots, &bound));
                    }
                }
            }
            (C::Control, IrInstr::Jmp { label }) => {
                run.steps += b.hops[label];
                let to = b.canon[label].clone();
                run.end = ("goto ".to_string() + &to, Vec::new());
                run.edges.push(edge(to, &regs, &slots, &bound));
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
                            run.events.push((format!("load {x}"), Vec::new()));
                        }
                        bound.insert(x.clone());
                        known.unwrap_or_else(|| tm.intern(Term::Slot(x.clone())))
                    }
                };
                regs.insert(*dst, t);
            }
            (C::Store, IrInstr::StoreVar { name: x, .. }) => {
                run.events.push((s.key.clone(), args.clone()));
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
                    run.events.push((format!("op {}", s.key), args));
                }
                if let Some(d) = s.def {
                    regs.insert(d, t);
                }
            }
            (C::Effect, _) => {
                let k = run.events.len();
                run.events.push((s.key.clone(), args));
                if let Some(d) = s.def {
                    let t = tm.intern(Term::Res(name.to_string(), k));
                    regs.insert(d, t);
                }
            }
            (c, _) => return Err(format!("unclassified {c:?} {i:?}")),
        }
    }
    if let Some(IrInstr::Label { name: l }) = f.instrs.get(hi) {
        run.steps += b.hops[l];
        let to = b.canon[l].clone();
        run.end = ("goto ".to_string() + &to, Vec::new());
        run.edges.push(edge(to, &regs, &slots, &bound));
        return Ok(run);
    }
    Err(format!("block '{name}' falls off the end"))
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
    let (b0, b1) = (blocks(&g0, &mut cl)?, blocks(&g1, &mut cl)?);
    let entry = cl.find("");
    let m0 = must_facts(&mut tm, f0, &b0, &entry, 0)?;
    let m1 = must_facts(&mut tm, f1, &b1, &entry, 1)?;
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
    let mut shared: BTreeMap<String, BTreeSet<u16>> =
        b0.at.keys().map(|k| (k.clone(), regs.clone())).collect();
    loop {
        let mut changed = false;
        let mut reach = vec![entry.clone()];
        let mut seen = BTreeSet::new();
        let mut report = FnReport::default();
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
            let r0 = run_block(&mut tm, f0, &b0, &name, 0, &m0[&name], &sh)?;
            let r1 = run_block(&mut tm, f1, &b1, &name, 1, &m1[&name], &sh)?;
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
            if r1.br_hops.iter().zip(&r0.br_hops).any(|(a, b)| a > b) {
                return Err(format!(
                    "block '{name}': O1 takes more alias jumps on a branch"
                ));
            }
            if r1.steps > r0.steps {
                return Err(format!(
                    "block '{name}': O1 runs {} instructions, O0 {}",
                    r1.steps, r0.steps
                ));
            }
            let mut left = r0.maps.clone();
            for m in &r1.maps {
                let Some(p) = left.iter().position(|x| x == m) else {
                    return Err(format!(
                        "block '{name}': O1 value-charged operation {} not in O0",
                        m.0
                    ));
                };
                left.remove(p);
            }
            report.blocks += 1;
            report.events += r0.events.len();
            report.steps_o0 += r0.steps;
            report.steps_o1 += r1.steps;
            reach.extend(r0.edges.iter().map(|e| e.to.clone()));
        }
        if !changed {
            *tm_vm_evals += tm.vm_evals;
            return Ok(report);
        }
    }
}

/// The emitter boundary: every function of the artifact `bytes` (read back
/// by the VM's own disassembler) has exactly one bytecode operation per
/// non-label IR instruction of `funcs`, of the same kind, in order. Then the
/// per-block IR bounds checked by [`validate`] are bounds on emitted
/// operations, and the validated IR is the code that runs.
pub(crate) fn emitted_matches(funcs: &[IrFunction], bytes: &[u8]) -> Result<usize, String> {
    let text =
        sm_vm::disasm_semcode(bytes).map_err(|e| format!("artifact does not disassemble: {e}"))?;
    let mut ops: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut cur: Option<String> = None;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("fn ") {
            // "fn <name>: code=…" (names may contain "::").
            let name = rest
                .rsplit_once(": code=")
                .map_or(rest, |(n, _)| n)
                .to_string();
            ops.insert(name.clone(), Vec::new());
            cur = Some(name);
        } else if let (Some(f), Some((_, op))) = (&cur, line.trim_start().split_once(": ")) {
            let m = op.split_whitespace().next().unwrap_or_default().to_string();
            ops.get_mut(f).expect("current function").push(m);
        }
    }
    // IR variant `CmpI32Lt` is emitted as opcode `CMP_I32_LT`: compare
    // case-insensitively with underscores removed.
    let kind = |s: &str| s.replace('_', "").to_uppercase();
    let snake = |i: &IrInstr| {
        let v = format!("{i:?}");
        kind(
            &v.chars()
                .take_while(|c| c.is_alphanumeric())
                .collect::<String>(),
        )
    };
    let mut n = 0;
    for f in funcs {
        let Some(got) = ops.get(&f.name) else {
            return Err(format!("function '{}' is not in the artifact", f.name));
        };
        let want: Vec<String> = f
            .instrs
            .iter()
            .filter(|i| !matches!(i, IrInstr::Label { .. }))
            .map(snake)
            .collect();
        if want.len() != got.len() {
            return Err(format!(
                "function '{}': {} IR instructions, {} bytecode operations",
                f.name,
                want.len(),
                got.len()
            ));
        }
        if let Some(k) = want.iter().zip(got).position(|(a, b)| *a != kind(b)) {
            return Err(format!(
                "function '{}' op {k}: IR {} emitted as {}",
                f.name, want[k], got[k]
            ));
        }
        n += want.len();
    }
    Ok(n)
}

/// Validates every function of an O1 module against its O0 module.
pub(crate) fn validate(
    o0: &[IrFunction],
    o1: &[IrFunction],
) -> Vec<(String, Result<FnReport, String>)> {
    let mut evals = 0;
    let mut out: Vec<_> = o0
        .iter()
        .map(|f0| {
            let r = match o1.iter().find(|f| f.name == f0.name) {
                None => Err("missing at O1".to_string()),
                Some(f1) => validate_function(&mut evals, f0, f1),
            };
            (f0.name.clone(), r)
        })
        .collect();
    if o1.len() != o0.len() {
        out.push((
            "<module>".into(),
            Err(format!("{} functions at O0, {} at O1", o0.len(), o1.len())),
        ));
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

    /// Runs `f` in the VM; `None` if the module does not emit or verify.
    fn run(funcs: &[IrFunction], f: &str, args: &[i32]) -> Option<String> {
        let bytes = sm_ir::emit_ir_to_semcode(funcs, false).ok()?;
        let config = crate::contract_proof::exec_config(None, sm_runtime_core::CostModel::LegacyV1);
        let token = verify_semcode_token_with_quotas(&bytes, config.quotas).ok()?;
        let entry = token.require_entry(f).ok()?;
        let args = args.iter().map(|a| Value::I32(*a)).collect();
        let (v, _) = run_verified_function_semcode_observing_asserts(&entry, args, config);
        Some(format!("{v:?}"))
    }

    fn accepts(o0: &[IrFunction], o1: &[IrFunction]) -> bool {
        validate(o0, o1).iter().all(|(_, r)| r.is_ok())
    }

    const GRID: [i32; 7] = [-7, -1, 0, 1, 2, 5, 40];

    fn grid(funcs: &[IrFunction]) -> Vec<Option<String>> {
        let mut out = Vec::new();
        for a in GRID {
            for b in GRID {
                out.push(run(funcs, "f", &[a, b]));
            }
        }
        out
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
                .any(|w| w.as_deref().is_some_and(|w| w.contains("Err"))),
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
            assert_eq!(
                got, want,
                "validator accepted a non-equivalent mutant: {what}"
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
                    assert_eq!(
                        run(&o0, "f", &[a, b]),
                        run(&o1, "f", &[a, b]),
                        "program {p} ({a},{b})\n{src}"
                    );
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
                sm_ir::compile_program_to_semcode_and_ir(F, CompileProfile::RustLike, opt)
                    .unwrap();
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
}
