use crate::semcode_format::{
    read_f64_le, read_i32_le, read_u16_le, read_u32_le, read_u8, CallableSignature,
    CallableValueFamily, Opcode, SemcodeFormatError, SemcodeHeaderSpec,
};
use crate::QuadVal;
use prom_abi::{
    AbiError, AbiFailureKind, AbiQuad, AbiValue, ApplicationHostAbi, HostCallId, PrometheusHostAbi,
};
use prom_cap::{CapabilityChecker, CapabilityDenied};
use semantic_core_quad::{QuadState, QuadroReg32};
use sm_format::semcode_format::{
    rev30_builtin, structural_map_builtin_arity, CapabilityBits, CAP_MAP_OBSERVATION,
    CAP_MAP_REMOVE, CAP_STRUCTURAL_MAP_KEYS,
};
use sm_runtime_core::hello_observation_sink::{
    HelloObservationClass, HelloObservationEvent, HelloObservationSequenceIndex,
};
use sm_runtime_core::{
    AccessPath, AdtCarrier, ExecutionConfig, ExecutionContext, QuotaExceeded, QuotaKind,
    RecordCarrier, RuntimeQuotas, RuntimeSymbolTable, RuntimeTrap, SymbolId,
};
use sm_verify::RejectReport;
use sm_verify::{
    analyze_host_math_free_draft1, verify_semcode_token, verify_semcode_token_with_quotas,
    EntryResolutionError, HostMathAnalysis, HostMathAnalysisLimits, HostMathBuiltin,
    HostMathIndeterminate, HostMathVerdict, VerifiedEntrySemCode, HOST_MATH_FREE_DRAFT1_PROFILE,
};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

pub use crate::sem_map::{Iter as SemMapIter, SemMap};

/// Exact ordered representation of the admitted scalar and nominal Map keys.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum MapKey {
    I32(i32),
    U32(u32),
    Bool(bool),
    Text(String),
    Quad(u8),
    Record(RecordMapKey),
}

/// A validated, flat nominal key. Only scalar variants occur in the fields.
/// Comparison uses the exact type name and declaration-ordered field values.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct RecordMapKey {
    type_name: String,
    fields: Box<[MapKey]>,
    size: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ClosureValue {
    pub function_name: String,
    pub captures: Vec<Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Quad(QuadVal),
    Bool(bool),
    Text(String),
    Bytes(Vec<u8>),
    /// Sequence storage is shared copy-on-write (#2037, SHF-P3): a logical copy of a
    /// `Value::Sequence` shares the buffer, and every update goes through
    /// `Arc::make_mut`, which copies the buffer only while it is still shared. Programs
    /// therefore keep independent value semantics; only physical storage is shared.
    Sequence(Arc<Vec<Value>>),
    /// Map storage is a persistent ordered tree (SHF-P1, `sem_map.rs`): a logical copy
    /// shares the tree in O(1), and `MAP_SET` copies only the O(log n) nodes on one
    /// path that are still shared. No shared node is ever mutated.
    Map(SemMap),
    Closure(ClosureValue),
    I32(i32),
    F64(f64),
    U32(u32),
    /// SEP-W4 (rev32): an i8/i16/i64/u8/u16/u64 value.
    Int(WideInt),
    Fx(i32),
    Tuple(Vec<Value>),
    Record(RecordCarrier<Value>),
    Adt(AdtCarrier<Value>),
    Unit,
}

// Private VM structural copy: inline carriers are copied in encoded order
// without recursively invoking their derived Clone implementations. Sequence
// and Map remain shared leaves; no traversal or copying of their contents.
// The public Value::clone and the public carrier declarations are unchanged.
// A single branch frame is inline; only nested branches allocate the worklist.
enum InlineCloneKind<'a> {
    Tuple,
    Record(&'a str),
    Adt(&'a str, &'a str, u16),
    Closure(&'a str),
}

struct InlineCloneFrame<'a> {
    kind: InlineCloneKind<'a>,
    remaining: std::slice::Iter<'a, Value>,
    copied: Vec<Value>,
}

impl<'a> InlineCloneFrame<'a> {
    fn new(kind: InlineCloneKind<'a>, values: &'a [Value]) -> Self {
        Self {
            kind,
            remaining: values.iter(),
            copied: Vec::with_capacity(values.len()),
        }
    }

    fn finish(self) -> Value {
        match self.kind {
            InlineCloneKind::Tuple => Value::Tuple(self.copied),
            InlineCloneKind::Record(name) => Value::Record(RecordCarrier {
                type_name: name.to_owned(),
                slots: self.copied,
            }),
            InlineCloneKind::Adt(name, variant, tag) => Value::Adt(AdtCarrier {
                type_name: name.to_owned(),
                variant_name: variant.to_owned(),
                tag,
                payload: self.copied,
            }),
            InlineCloneKind::Closure(name) => Value::Closure(ClosureValue {
                function_name: name.to_owned(),
                captures: self.copied,
            }),
        }
    }
}

enum ClonePart<'a> {
    Leaf(Value),
    Branch(InlineCloneFrame<'a>),
}

fn clone_part(value: &Value) -> ClonePart<'_> {
    #[cfg(test)]
    VM_TEST_CLONED_NODES.with(|c| c.set(c.get() + 1));
    let leaf = match value {
        Value::Tuple(items) => {
            return ClonePart::Branch(InlineCloneFrame::new(InlineCloneKind::Tuple, items))
        }
        Value::Record(r) => {
            return ClonePart::Branch(InlineCloneFrame::new(
                InlineCloneKind::Record(&r.type_name),
                &r.slots,
            ))
        }
        Value::Adt(a) => {
            return ClonePart::Branch(InlineCloneFrame::new(
                InlineCloneKind::Adt(&a.type_name, &a.variant_name, a.tag),
                &a.payload,
            ))
        }
        Value::Closure(c) => {
            return ClonePart::Branch(InlineCloneFrame::new(
                InlineCloneKind::Closure(&c.function_name),
                &c.captures,
            ))
        }
        Value::Quad(x) => Value::Quad(*x),
        Value::Bool(x) => Value::Bool(*x),
        Value::Text(x) => Value::Text(x.clone()),
        Value::Bytes(x) => Value::Bytes(x.clone()),
        Value::Sequence(x) => Value::Sequence(Arc::clone(x)),
        Value::Map(x) => Value::Map(x.clone()),
        Value::I32(x) => Value::I32(*x),
        Value::F64(x) => Value::F64(*x),
        Value::U32(x) => Value::U32(*x),
        Value::Int(x) => Value::Int(*x),
        Value::Fx(x) => Value::Fx(*x),
        Value::Unit => Value::Unit,
    };
    ClonePart::Leaf(leaf)
}

fn clone_vm_value(value: &Value) -> Value {
    let mut current = match clone_part(value) {
        ClonePart::Leaf(value) => return value,
        ClonePart::Branch(frame) => frame,
    };
    let mut pending = Vec::new();
    loop {
        if let Some(child) = current.remaining.next() {
            match clone_part(child) {
                ClonePart::Leaf(value) => current.copied.push(value),
                ClonePart::Branch(frame) => {
                    pending.push(current);
                    current = frame;
                }
            }
        } else {
            let result = current.finish();
            match pending.pop() {
                Some(mut parent) => {
                    parent.copied.push(result);
                    current = parent;
                }
                None => return result,
            }
        }
    }
}

/// SHF-P3 (#2037): the public runtime types must stay `Send + Sync` after the
/// switch to shared sequence storage (`Arc`, never `Rc`). Compile-time only.
#[allow(dead_code)]
fn assert_public_runtime_types_are_send_sync() {
    fn check<T: Send + Sync>() {}
    check::<Value>();
    check::<ClosureValue>();
    check::<Frame>();
    check::<VM>();
}

// Copy-on-write for a sequence buffer that never invokes the derived, recursive
// `Value::clone`. A shared buffer is copied element-wise through the iterative
// `clone_vm_value` (Sequence/Map children stay shared leaves) and this owner is
// released through `retire_value`; `Arc::make_mut` then only sees a unique
// buffer and cannot clone. Logical Steps charging is unchanged.
fn make_sequence_mut(items: &mut Arc<Vec<Value>>) -> &mut Vec<Value> {
    if Arc::strong_count(items) > 1 {
        let copied: Vec<Value> = items.iter().map(clone_vm_value).collect();
        retire_value(Value::Sequence(std::mem::replace(items, Arc::new(copied))));
    }
    Arc::make_mut(items)
}

// Release VM-owned non-map containers without recursing through their
// children on the host stack. A shared sequence relinquishes only this
// owner; Arc::into_inner transfers children only to the last owner. Keep
// the current iterator inline and suspend only nonempty ancestor iterators:
// flat containers and single-child chains need no additional heap allocation.
// A Map relinquishes its persistent tree; last-owner entry destruction in
// sem_map handles nested map/value graphs. Values outside these explicit VM
// sites and map entry ownership still use ordinary Rust destruction. This is
// not a universal stack or host-memory bound for the public Value type.
fn retire_value(mut value: Value) {
    let mut siblings: Option<std::vec::IntoIter<Value>> = None;
    let mut pending = Vec::new();
    loop {
        let children = match value {
            Value::Sequence(items) => Arc::into_inner(items),
            Value::Tuple(items) => Some(items),
            Value::Record(record) => Some(record.slots),
            Value::Adt(adt) => Some(adt.payload),
            Value::Closure(closure) => Some(closure.captures),
            Value::Map(map) => {
                drop(map);
                None
            }
            Value::Text(text) => {
                drop(text);
                None
            }
            Value::Bytes(bytes) => {
                drop(bytes);
                None
            }
            Value::Quad(_)
            | Value::Bool(_)
            | Value::I32(_)
            | Value::F64(_)
            | Value::U32(_)
            | Value::Int(_)
            | Value::Fx(_)
            | Value::Unit => None,
        };
        if let Some(children) = children.filter(|items| !items.is_empty()) {
            if let Some(previous) = siblings.take().filter(|iter| iter.len() != 0) {
                pending.push(previous);
            }
            siblings = Some(children.into_iter());
        }
        loop {
            if let Some(next) = siblings.as_mut().and_then(Iterator::next) {
                value = next;
                break;
            }
            siblings = pending.pop();
            if siblings.is_none() {
                return;
            }
        }
    }
}

// Private owner for argument/operand vectors until ownership is transferred.
// All early Result returns release collected values through the same VM
// retirement path as registers and frames. No public Value Drop change.
struct TemporaryValues(Vec<Value>);

impl TemporaryValues {
    fn into_values(mut self) -> Vec<Value> {
        std::mem::take(&mut self.0)
    }
}

impl Drop for TemporaryValues {
    fn drop(&mut self) {
        for value in self.0.drain(..) {
            retire_value(value);
        }
    }
}

fn retire_register(slot: RegisterSlot) {
    if let RegisterSlot::Value(value) = slot {
        retire_value(value);
    }
}

fn retire_frame(frame: Frame) {
    for slot in frame.regs {
        retire_register(slot);
    }
    for (_, value) in frame.locals {
        retire_value(value);
    }
}

/// A single register slot.
///
/// Physical slot existence (storage capacity) and Semantic value
/// definition are distinct properties: a slot may exist without ever
/// having been written by an instruction. `Value::Unit` is an ordinary
/// Semantic value, never a stand-in for "nothing was written here" --
/// that state is represented explicitly by `Uninitialized`.
#[derive(Debug, Clone)]
enum RegisterSlot {
    Uninitialized,
    Value(Value),
}

/// #1726 Checkpoint D3: a Borrow event's runtime activation authority,
/// mirroring `sm_format::semcode_decode::DecodedBorrowActivation` in the VM's
/// own domain. `StoreVarSite`'s `usize` is frame-relative - the same
/// `Frame.pc` domain (byte offset relative to `instr_start`, the
/// opcode-byte position of the instruction being executed) D1 established
/// and D2b verified the anchor against; it is never a string-table index,
/// lowered-local symbol, or IR/event ordinal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BorrowActivation {
    FrameEntry,
    StoreVarSite(usize),
}

/// A decoded Borrow path paired with its runtime activation authority. Legacy
/// (pre-rev21) artifacts and explicit rev21 `FrameEntry` events both map to
/// `BorrowActivation::FrameEntry` here - the wire distinction between "no
/// activation field at all" and "explicit FrameEntry" is a D2a decode-layer
/// concern; by the time a path reaches the VM, both mean the same runtime
/// thing: active immediately at frame creation.
#[derive(Debug, Clone)]
pub struct BorrowedPath {
    pub path: AccessPath,
    pub activation: BorrowActivation,
}

/// A `StoreVarSite` Borrow not yet activated: it becomes active only after
/// the real StoreVar instruction at `anchor` (this frame's own PC domain)
/// successfully commits its write. Frame-local, non-static - never a
/// global/shared cursor (per Checkpoint D3 item 3).
#[derive(Debug, Clone)]
struct PendingSiteBorrow {
    anchor: usize,
    path: AccessPath,
}

/// #1891 Checkpoint W2F: every rev21+ Write ownership path attached to one
/// exact, verifier-authenticated (`StoreVarSite`/`MakeRecordSite`, Checkpoint
/// W2E) executable PC, grouped once when `FunctionBytecode` is built and
/// never mutated afterward. `pc` is the same frame-relative opcode-start
/// byte offset domain as `Frame.pc`/`BorrowActivation::StoreVarSite`/
/// `PendingSiteBorrow::anchor`. `paths` may hold more than one entry - W2A/W2E
/// already established that a single MakeRecord site legitimately carries
/// 1..N Write paths (multi-field `RecordUpdate`) - in the artifact's own
/// declared event order, never reordered. The runtime never needs to know
/// whether `pc` is a StoreVar or a MakeRecord instruction: W2E already
/// proved the anchor matches its declared opcode class, and re-deriving that
/// here would be a second verifier inside the VM.
#[derive(Debug, Clone)]
struct WriteExecutionSite {
    pc: usize,
    paths: Vec<AccessPath>,
}

#[derive(Debug, Clone)]
pub struct Frame {
    pub pc: usize,
    regs: Vec<RegisterSlot>,
    pub locals: HashMap<SymbolId, Value>,
    /// Borrow paths already active in this frame: `FrameEntry` paths from the
    /// moment the frame was pushed, plus any `StoreVarSite` paths whose
    /// anchor has since been visited and successfully committed.
    pub active_borrowed_paths: Vec<AccessPath>,
    /// `StoreVarSite` Borrow paths not yet activated in this frame. Checked
    /// (and, on a match, drained into `active_borrowed_paths`) only from
    /// inside the `StoreVar` opcode handler, after that instruction's own
    /// write has already committed.
    pending_site_borrows: Vec<PendingSiteBorrow>,
    pub func: String,
    pub return_dst: Option<u16>,
}

#[derive(Debug, Clone)]
pub struct FunctionBytecode {
    pub name: String,
    pub strings: Vec<String>,
    pub symbol_ids: Vec<SymbolId>,
    pub debug_symbols: Vec<DebugSymbol>,
    pub borrowed_paths: Vec<BorrowedPath>,
    /// #1891 Checkpoint W2F: sorted ascending by `pc` (built once via a
    /// `BTreeMap`, never mutated), so the dispatch loop's per-instruction
    /// lookup is `binary_search_by_key` - no allocation, no rebuilding, no
    /// HashMap-order nondeterminism.
    write_execution_sites: Vec<WriteExecutionSite>,
    pub code: Vec<u8>,
    pub instr_start: usize,
    /// The decoded canonical callable-signature record (#1773 / FA-09-005),
    /// retained unchanged from `DecodedFunctionEnvelope::signature`. `None`
    /// means the artifact's header predates canonical signatures
    /// (`SEMCODE_SIGNATURE_MIN_REVISION`) - `validate_call_arguments` treats
    /// that as "nothing to enforce", preserving pre-#1773 behavior exactly.
    pub signature: Option<CallableSignature>,
    capabilities: CapabilityBits,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DebugSymbol {
    pub pc: usize,
    pub line: u32,
    pub col: u16,
}

#[derive(Debug, Clone)]
pub struct VM {
    pub functions: HashMap<String, FunctionBytecode>,
    pub callstack: Vec<Frame>,
    pub config: ExecutionConfig,
    pub effect_calls: usize,
    /// #1759: execution-wide opcode-dispatch fuel counter, per
    /// `ssf08_1759_steps_calls_contract_decision.md` - charged once per
    /// successfully decoded opcode in `exec_loop_with_profile`, before that
    /// instruction's semantic body runs. Versioned Map enumeration additionally
    /// charges for output cells and copied key bytes. Never reset by frame entry/exit.
    pub steps: usize,
    /// #1759: execution-wide admitted non-root call counter, per
    /// `ssf08_1759_steps_calls_contract_decision.md` - charged once per
    /// `push_frame` invocation that occurs while the callstack is already
    /// non-empty. The root/entry frame never charges this counter.
    pub calls: usize,
    pub symbols: RuntimeSymbolTable,
    /// PRNG state for random_seed / random_next_i32 (xorshift64; 0 = unseeded).
    pub prng_state: u64,
    /// SHF-R (#2030): high-water mark of the call stack length, updated in
    /// `push_frame` after every quota check for the new frame has passed.
    /// Observation only; never consulted by quota enforcement.
    pub peak_frames: usize,
    /// Optional ARG v3 governor. `None` preserves the established v2 path.
    arg_governor: Option<crate::arg_policy::AdaptiveGovernor>,
}

#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
enum VmTestStatus {
    Completed,
    Failed,
}

#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
struct VmTestObservation {
    status: VmTestStatus,
    observable: Option<String>,
    trap: Option<String>,
}

#[cfg(test)]
thread_local! {
    static VM_TEST_TERMINAL_OBSERVATION: std::cell::RefCell<Option<VmTestObservation>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
thread_local! {
    static VM_TEST_E2_FIELD_MOVES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static VM_TEST_E2_FALLBACKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static VM_TEST_SEQ_PUSH_CLONES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static VM_TEST_SEQ_POP_COPIED_ELEMENTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// GM-14 / VL-03: Value nodes produced by the VM structural copy (test builds only).
    static VM_TEST_CLONED_NODES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// GM-14 / VL-03: differential switch; disables only the constructor-restored plan.
    static VM_TEST_DISABLE_CONSTRUCTOR_MOVES: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static VM_TEST_DISABLE_LIVENESS_MOVES: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
fn vm_test_reset_e2_counters() {
    VM_TEST_E2_FIELD_MOVES.with(|c| c.set(0));
    VM_TEST_E2_FALLBACKS.with(|c| c.set(0));
    VM_TEST_SEQ_PUSH_CLONES.with(|c| c.set(0));
}

#[cfg(test)]
fn vm_test_get_e2_counters() -> (usize, usize) {
    (
        VM_TEST_E2_FIELD_MOVES.with(|c| c.get()),
        VM_TEST_E2_FALLBACKS.with(|c| c.get()),
    )
}

#[cfg(test)]
fn vm_test_get_seq_push_clones() -> usize {
    VM_TEST_SEQ_PUSH_CLONES.with(|c| c.get())
}

#[cfg(test)]
fn vm_test_record_e2_move() {
    VM_TEST_E2_FIELD_MOVES.with(|c| c.set(c.get() + 1));
}

#[cfg(test)]
fn vm_test_record_e2_fallback() {
    VM_TEST_E2_FALLBACKS.with(|c| c.set(c.get() + 1));
}

#[cfg(test)]
fn vm_test_record_seq_push_clone() {
    VM_TEST_SEQ_PUSH_CLONES.with(|c| c.set(c.get() + 1));
}

#[cfg(test)]
fn vm_test_clear_terminal_observation() {
    VM_TEST_TERMINAL_OBSERVATION.with(|slot| {
        *slot.borrow_mut() = None;
    });
}

#[cfg(test)]
fn vm_test_store_terminal_observation(observation: VmTestObservation) {
    VM_TEST_TERMINAL_OBSERVATION.with(|slot| {
        *slot.borrow_mut() = Some(observation);
    });
}

#[cfg(test)]
fn vm_test_take_terminal_observation() -> Option<VmTestObservation> {
    VM_TEST_TERMINAL_OBSERVATION.with(|slot| slot.borrow_mut().take())
}

#[cfg(test)]
fn vm_test_format_terminal_observable(
    ret_val: &Value,
    frame: &Frame,
    symbols: &sm_runtime_core::RuntimeSymbolTable,
) -> String {
    let mut locals = frame
        .locals
        .iter()
        .map(|(symbol, value)| {
            let name = symbols.resolve(*symbol).unwrap_or("<unknown>").to_string();
            let value = format!("{value:?}");
            (name, value)
        })
        .collect::<Vec<_>>();
    locals.sort_by(|lhs, rhs| lhs.0.cmp(&rhs.0));
    let locals = if locals.is_empty() {
        "[]".to_string()
    } else {
        let joined = locals
            .into_iter()
            .map(|(name, value)| format!("{name}={value}"))
            .collect::<Vec<_>>()
            .join(", ");
        format!("[{joined}]")
    };
    format!("return={ret_val:?}; locals={locals}")
}
trait OpcodeProfileSink {
    fn record_opcode(&mut self, opcode: Opcode);
    /// SEP-W5R / GAP-07: an `ASSERT` at `pc` of `function` evaluated its
    /// condition. No-op except for the contract prover's observer.
    #[inline(always)]
    fn record_assert(&mut self, _function: &str, _pc: usize, _holds: bool) {}
    /// SEP-W5R / GAP-07 stage C: whether the `ASSERT` at `pc` of `function`
    /// is elided under [`ASSERT_ELISION_CONTRACT`]. Always false except for
    /// [`AssertElision`].
    #[inline(always)]
    fn elides(&mut self, _function: &str, _pc: usize) -> bool {
        false
    }
}
struct NoopOpcodeProfile;

impl OpcodeProfileSink for NoopOpcodeProfile {
    #[inline(always)]
    fn record_opcode(&mut self, _opcode: Opcode) {}
}

#[cfg(feature = "vm-profile")]
const OPCODE_PROFILE_SLOT_COUNT: usize = 80;

#[cfg(feature = "vm-profile")]
const OPCODE_PROFILE_OPCODES: [Opcode; OPCODE_PROFILE_SLOT_COUNT] = [
    Opcode::LoadQ,
    Opcode::LoadBool,
    Opcode::LoadI32,
    Opcode::AddI32,
    Opcode::SubI32,
    Opcode::MulI32,
    Opcode::DivI32,
    Opcode::ModI32,
    Opcode::ConcatText,
    Opcode::LoadU32,
    Opcode::LoadVar,
    Opcode::StoreVar,
    Opcode::QAnd,
    Opcode::QOr,
    Opcode::QNot,
    Opcode::QImpl,
    Opcode::BoolAnd,
    Opcode::BoolOr,
    Opcode::BoolNot,
    Opcode::CmpEq,
    Opcode::CmpNe,
    Opcode::CmpI32Lt,
    Opcode::CmpI32Le,
    Opcode::Jmp,
    Opcode::JmpIf,
    Opcode::Call,
    Opcode::Ret,
    Opcode::Assert,
    Opcode::MakeTuple,
    Opcode::TupleGet,
    Opcode::MakeRecord,
    Opcode::RecordGet,
    Opcode::MakeAdt,
    Opcode::AdtTag,
    Opcode::AdtGet,
    Opcode::LoadF64,
    Opcode::AddF64,
    Opcode::SubF64,
    Opcode::MulF64,
    Opcode::DivF64,
    Opcode::LoadFx,
    Opcode::AddFx,
    Opcode::SubFx,
    Opcode::MulFx,
    Opcode::DivFx,
    Opcode::LoadText,
    Opcode::MakeSequence,
    Opcode::SequenceGet,
    Opcode::MakeClosure,
    Opcode::ClosureCall,
    Opcode::SequenceLen,
    Opcode::SequenceIsEmpty,
    Opcode::SequenceContains,
    Opcode::SequencePush,
    Opcode::SequencePrepend,
    Opcode::SequencePop,
    Opcode::MapEmpty,
    Opcode::MapContains,
    Opcode::MapGet,
    Opcode::MapSet,
    Opcode::RngSeed,
    Opcode::RngNextI32,
    Opcode::GateRead,
    Opcode::GateWrite,
    Opcode::PulseEmit,
    Opcode::StateQuery,
    Opcode::StateUpdate,
    Opcode::EventPost,
    Opcode::ClockRead,
    Opcode::QTruthAnd,
    Opcode::QTruthOr,
    Opcode::QTruthNot,
    Opcode::QTruthImpl,
    Opcode::CmpU32Lt,
    Opcode::CmpU32Le,
    Opcode::AddU32,
    Opcode::SubU32,
    Opcode::MulU32,
    Opcode::DivU32,
    Opcode::ModU32,
];

#[cfg(feature = "vm-profile")]
fn opcode_profile_index(opcode: Opcode) -> usize {
    match opcode {
        Opcode::LoadQ => 0,
        Opcode::LoadBool => 1,
        Opcode::LoadI32 => 2,
        Opcode::AddI32 => 3,
        Opcode::SubI32 => 4,
        Opcode::MulI32 => 5,
        Opcode::DivI32 => 6,
        Opcode::ModI32 => 7,
        Opcode::ConcatText => 8,
        Opcode::LoadU32 => 9,
        Opcode::LoadVar => 10,
        Opcode::StoreVar => 11,
        Opcode::QAnd => 12,
        Opcode::QOr => 13,
        Opcode::QNot => 14,
        Opcode::QImpl => 15,
        Opcode::BoolAnd => 16,
        Opcode::BoolOr => 17,
        Opcode::BoolNot => 18,
        Opcode::CmpEq => 19,
        Opcode::CmpNe => 20,
        Opcode::CmpI32Lt => 21,
        Opcode::CmpI32Le => 22,
        Opcode::Jmp => 23,
        Opcode::JmpIf => 24,
        Opcode::Call => 25,
        Opcode::Ret => 26,
        Opcode::Assert => 27,
        Opcode::MakeTuple => 28,
        Opcode::TupleGet => 29,
        Opcode::MakeRecord => 30,
        Opcode::RecordGet => 31,
        Opcode::MakeAdt => 32,
        Opcode::AdtTag => 33,
        Opcode::AdtGet => 34,
        Opcode::LoadF64 => 35,
        Opcode::AddF64 => 36,
        Opcode::SubF64 => 37,
        Opcode::MulF64 => 38,
        Opcode::DivF64 => 39,
        Opcode::LoadFx => 40,
        Opcode::AddFx => 41,
        Opcode::SubFx => 42,
        Opcode::MulFx => 43,
        Opcode::DivFx => 44,
        Opcode::LoadText => 45,
        Opcode::MakeSequence => 46,
        Opcode::SequenceGet => 47,
        Opcode::MakeClosure => 48,
        Opcode::ClosureCall => 49,
        Opcode::SequenceLen => 50,
        Opcode::SequenceIsEmpty => 51,
        Opcode::SequenceContains => 52,
        Opcode::SequencePush => 53,
        Opcode::SequencePrepend => 54,
        Opcode::SequencePop => 55,
        Opcode::MapEmpty => 56,
        Opcode::MapContains => 57,
        Opcode::MapGet => 58,
        Opcode::MapSet => 59,
        Opcode::RngSeed => 60,
        Opcode::RngNextI32 => 61,
        Opcode::GateRead => 62,
        Opcode::GateWrite => 63,
        Opcode::PulseEmit => 64,
        Opcode::StateQuery => 65,
        Opcode::StateUpdate => 66,
        Opcode::EventPost => 67,
        Opcode::ClockRead => 68,
        Opcode::QTruthAnd => 69,
        Opcode::QTruthOr => 70,
        Opcode::QTruthNot => 71,
        Opcode::QTruthImpl => 72,
        Opcode::CmpU32Lt => 73,
        Opcode::CmpU32Le => 74,
        Opcode::AddU32 => 75,
        Opcode::SubU32 => 76,
        Opcode::MulU32 => 77,
        Opcode::DivU32 => 78,
        Opcode::ModU32 => 79,
    }
}

#[cfg(feature = "vm-profile")]
#[allow(dead_code)]
fn opcode_from_profile_index(index: usize) -> Option<Opcode> {
    OPCODE_PROFILE_OPCODES.get(index).copied()
}

#[cfg(feature = "vm-profile")]
#[derive(Debug, Clone)]
pub struct VmOpcodeProfile {
    total_instructions: u64,
    opcode_counts: [u64; OPCODE_PROFILE_SLOT_COUNT],
}

#[cfg(feature = "vm-profile")]
impl Default for VmOpcodeProfile {
    fn default() -> Self {
        Self {
            total_instructions: 0,
            opcode_counts: [0; OPCODE_PROFILE_SLOT_COUNT],
        }
    }
}

#[cfg(feature = "vm-profile")]
impl VmOpcodeProfile {
    pub fn total_instructions(&self) -> u64 {
        self.total_instructions
    }

    pub fn count(&self, opcode: Opcode) -> u64 {
        self.opcode_counts[opcode_profile_index(opcode)]
    }

    pub fn is_empty(&self) -> bool {
        self.total_instructions == 0
    }

    pub fn top_n(&self, n: usize) -> Vec<(Opcode, u64)> {
        if n == 0 {
            return Vec::new();
        }
        let mut entries: Vec<(usize, Opcode, u64)> = OPCODE_PROFILE_OPCODES
            .iter()
            .enumerate()
            .filter_map(|(index, &opcode)| {
                let count = self.opcode_counts[index];
                (count > 0).then_some((index, opcode, count))
            })
            .collect();
        entries.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.cmp(&b.0)));
        entries
            .into_iter()
            .take(n)
            .map(|(_, opcode, count)| (opcode, count))
            .collect()
    }

    pub fn summary_top_n(&self, n: usize) -> String {
        use std::fmt::Write as _;

        let top = self.top_n(n);
        let mut out = String::new();
        let _ = write!(
            &mut out,
            "sm-vm opcode profile: total_instructions={} top={}",
            self.total_instructions,
            top.len()
        );
        for (opcode, count) in top {
            let _ = write!(&mut out, "\n  {:?}: {}", opcode, count);
        }
        out
    }

    fn record_opcode_slot(&mut self, opcode: Opcode) {
        self.total_instructions = self.total_instructions.saturating_add(1);
        let index = opcode_profile_index(opcode);
        self.opcode_counts[index] = self.opcode_counts[index].saturating_add(1);
    }
}

#[cfg(feature = "vm-profile")]
impl OpcodeProfileSink for VmOpcodeProfile {
    #[inline(always)]
    fn record_opcode(&mut self, opcode: Opcode) {
        self.record_opcode_slot(opcode);
    }
}

enum HelloObservationMode<'a> {
    Discard,
    Collect(&'a mut Vec<HelloObservationEvent>),
}

struct HelloObservationRuntime<'a> {
    mode: HelloObservationMode<'a>,
    sequence_index: u64,
}

impl<'a> HelloObservationRuntime<'a> {
    fn discard() -> Self {
        Self {
            mode: HelloObservationMode::Discard,
            sequence_index: 0,
        }
    }

    fn collect(events: &'a mut Vec<HelloObservationEvent>) -> Self {
        Self {
            mode: HelloObservationMode::Collect(events),
            sequence_index: 0,
        }
    }

    fn record_controlled_text_observation(&mut self, text: String) -> Result<(), RuntimeError> {
        if matches!(
            text.as_str(),
            "stdout" | "print" | "io.write" | "file" | "network" | "stdin"
        ) {
            return Err(RuntimeError::TypeMismatchRuntime(format!(
                "builtin 'print' does not admit host-output marker '{}'",
                text
            )));
        }

        let event = HelloObservationEvent {
            operation_kind: "controlled_observation_text",
            observation_class: HelloObservationClass::ControlledText,
            text,
            sequence_index: HelloObservationSequenceIndex(self.sequence_index),
        };
        // #1766: the VM is the only sequence authority. Progression is checked
        // so an exhausted index space fails closed before the event is
        // delivered, never wrapping to 0 or reusing an index.
        self.sequence_index = self
            .sequence_index
            .checked_add(1)
            .ok_or(RuntimeError::Trap(RuntimeTrap::ArithmeticOverflow))?;
        if let HelloObservationMode::Collect(events) = &mut self.mode {
            events.push(event);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuntimeError {
    BadHeader,
    UnsupportedBytecodeVersion { found: String, supported: String },
    BadFormat(String),
    UnknownFunction(String),
    InvalidJumpAddress { func: String, addr: usize },
    TypeMismatchRuntime(String),
    StackUnderflow,
    StackOverflow,
    QuotaExceeded(QuotaExceeded),
    VerifierRejected(RejectReport),
    UnknownVariable(String),
    InvalidStringId(u16),
    HostAbi(AbiError),
    CapabilityDenied(CapabilityDenied),

    Trap(RuntimeTrap),
}

impl core::fmt::Display for RuntimeError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            RuntimeError::BadHeader => write!(f, "bad SemCode header"),
            RuntimeError::UnsupportedBytecodeVersion { found, supported } => write!(
                f,
                "unsupported SemCode version '{}'; supported versions: {}. hint: recompile source with current semantic",
                found, supported
            ),
            RuntimeError::BadFormat(m) => write!(f, "bad SemCode format: {}", m),
            RuntimeError::UnknownFunction(n) => write!(f, "unknown function '{}'", n),
            RuntimeError::InvalidJumpAddress { func, addr } => {
                write!(f, "invalid jump address {} in '{}'", addr, func)
            }
            RuntimeError::TypeMismatchRuntime(m) => write!(f, "runtime type mismatch: {}", m),
            RuntimeError::StackUnderflow => write!(f, "stack underflow"),
            RuntimeError::StackOverflow => write!(f, "stack overflow"),
            RuntimeError::QuotaExceeded(exceeded) => write!(
                f,
                "quota exceeded: {:?} limit={} used={}",
                exceeded.kind, exceeded.limit, exceeded.used
            ),
            RuntimeError::VerifierRejected(report) => write!(f, "{report}"),
            RuntimeError::UnknownVariable(n) => write!(f, "unknown variable '{}'", n),
            RuntimeError::InvalidStringId(id) => write!(f, "invalid string id {}", id),
            RuntimeError::HostAbi(err) => write!(f, "{err}"),
            RuntimeError::CapabilityDenied(err) => write!(f, "{err}"),

            RuntimeError::Trap(RuntimeTrap::AssertionFailed) => write!(f, "assertion failed"),
            RuntimeError::Trap(RuntimeTrap::BorrowWriteConflict) => {
                write!(f, "write path overlaps active borrow")
            }
            RuntimeError::Trap(trap) => write!(f, "runtime trap: {:?}", trap),
        }
    }
}

impl std::error::Error for RuntimeError {}

/// Raw execution path.
///
/// Bypasses `sm-verify` admission and executes raw SemCode bytes.
/// Intentionally retained for tests, diagnostics, and malformed-byte behavior.
/// Must not be confused with verified execution.
pub fn run_semcode(bytes: &[u8]) -> Result<(), RuntimeError> {
    run_semcode_with_config(
        bytes,
        ExecutionConfig::for_context(ExecutionContext::VerifiedLocal),
    )
}

/// Compatibility verified-bytes shim.
///
/// Preserves older byte-based call sites. Internally performs admission through
/// `verify_semcode_token`, resolves the entry via `require_entry`, and delegates
/// to canonical token execution. It should not be preferred for new internal callers.
pub fn run_verified_semcode(bytes: &[u8]) -> Result<(), RuntimeError> {
    let token = verify_semcode_token(bytes).map_err(RuntimeError::VerifierRejected)?;
    let entry_token = token.require_entry("main").map_err(|err| match err {
        EntryResolutionError::MissingEntry { entry } => RuntimeError::UnknownFunction(entry),
    })?;
    run_verified_entry_semcode_with_config(
        &entry_token,
        ExecutionConfig::for_context(ExecutionContext::VerifiedLocal),
    )
}

/// Raw execution path.
///
/// Bypasses `sm-verify` admission and executes raw SemCode bytes.
/// Intentionally retained for tests, diagnostics, and malformed-byte behavior.
/// Must not be confused with verified execution.
pub fn run_semcode_collecting_hello_observations(
    bytes: &[u8],
) -> Result<Vec<HelloObservationEvent>, RuntimeError> {
    run_semcode_collecting_hello_observations_with_config(
        bytes,
        ExecutionConfig::for_context(ExecutionContext::VerifiedLocal),
    )
}

/// Raw execution path, config-aware sibling of
/// `run_semcode_collecting_hello_observations`.
///
/// Bypasses `sm-verify` admission and executes raw SemCode bytes under the
/// caller-supplied `ExecutionConfig`, rather than hardcoding one
/// internally. Lets a caller construct a single `ExecutionConfig` once and
/// thread the SAME instance through admission, execution, and provenance
/// recording (#1762, FA-08-004) - never reconstructing a second,
/// independently-hardcoded config that happens to agree today but is not
/// the same authority.
pub fn run_semcode_collecting_hello_observations_with_config(
    bytes: &[u8],
    config: ExecutionConfig,
) -> Result<Vec<HelloObservationEvent>, RuntimeError> {
    let mut events = Vec::new();
    let collected = run_semcode_with_entry_and_config_with_observation_runtime(
        bytes,
        "main",
        config,
        HelloObservationRuntime::collect(&mut events),
    )?;
    debug_assert!(events.is_empty());
    Ok(collected)
}

/// Raw execution path.
///
/// Bypasses `sm-verify` admission and executes raw SemCode bytes.
/// Intentionally retained for tests, diagnostics, and malformed-byte behavior.
/// Must not be confused with verified execution.
pub fn run_semcode_with_entry(bytes: &[u8], entry: &str) -> Result<(), RuntimeError> {
    run_semcode_with_entry_and_config(
        bytes,
        entry,
        ExecutionConfig::for_context(ExecutionContext::VerifiedLocal),
    )
}

/// Raw execution path.
///
/// Bypasses `sm-verify` admission and executes raw SemCode bytes.
/// Intentionally retained for tests, diagnostics, and malformed-byte behavior.
/// Must not be confused with verified execution.
pub fn run_semcode_with_config(bytes: &[u8], config: ExecutionConfig) -> Result<(), RuntimeError> {
    run_semcode_with_entry_and_config(bytes, "main", config)
}

/// Compatibility verified-bytes shim.
///
/// Preserves older byte-based call sites. Internally performs admission through
/// `verify_semcode_token`, resolves the entry via `require_entry`, and delegates
/// to canonical token execution. It should not be preferred for new internal callers.
pub fn run_verified_semcode_with_config(
    bytes: &[u8],
    config: ExecutionConfig,
) -> Result<(), RuntimeError> {
    let token = verify_semcode_token_with_quotas(bytes, config.quotas)
        .map_err(RuntimeError::VerifierRejected)?;
    let entry_token = token.require_entry("main").map_err(|err| match err {
        EntryResolutionError::MissingEntry { entry } => RuntimeError::UnknownFunction(entry),
    })?;
    run_verified_entry_semcode_with_config(&entry_token, config)
}

/// Compatibility verified-bytes shim.
///
/// Preserves older byte-based call sites. Internally performs admission through
/// `verify_semcode_token`, resolves the entry via `require_entry`, and delegates
/// to canonical token execution. It should not be preferred for new internal callers.
pub fn run_verified_semcode_with_entry(bytes: &[u8], entry: &str) -> Result<(), RuntimeError> {
    let token = verify_semcode_token(bytes).map_err(RuntimeError::VerifierRejected)?;
    let entry_token = token.require_entry(entry).map_err(|err| match err {
        EntryResolutionError::MissingEntry { entry } => RuntimeError::UnknownFunction(entry),
    })?;
    run_verified_entry_semcode_with_config(
        &entry_token,
        ExecutionConfig::for_context(ExecutionContext::VerifiedLocal),
    )
}

/// Compatibility verified-bytes shim.
///
/// Preserves older byte-based call sites. Internally performs admission through
/// `verify_semcode_token`, resolves the entry via `require_entry`, and delegates
/// to canonical token execution. It should not be preferred for new internal callers.
pub fn run_verified_semcode_with_entry_and_config(
    bytes: &[u8],
    entry: &str,
    config: ExecutionConfig,
) -> Result<(), RuntimeError> {
    let token = verify_semcode_token_with_quotas(bytes, config.quotas)
        .map_err(RuntimeError::VerifierRejected)?;
    let entry_token = token.require_entry(entry).map_err(|err| match err {
        EntryResolutionError::MissingEntry { entry } => RuntimeError::UnknownFunction(entry),
    })?;
    run_verified_entry_semcode_with_config(&entry_token, config)
}

/// Compatibility verified-bytes shim.
///
/// Preserves older byte-based call sites. Internally performs admission through
/// `verify_semcode_token`, resolves the entry via `require_entry`, and delegates
/// to canonical token execution. It should not be preferred for new internal callers.
pub fn run_verified_semcode_with_host_and_capabilities<
    H: PrometheusHostAbi,
    C: CapabilityChecker,
>(
    bytes: &[u8],
    host: &mut H,
    capabilities: &C,
) -> Result<(), RuntimeError> {
    let config = ExecutionConfig::for_context(ExecutionContext::KernelBound);
    let token = verify_semcode_token_with_quotas(bytes, config.quotas)
        .map_err(RuntimeError::VerifierRejected)?;
    let entry_token = token.require_entry("main").map_err(|err| match err {
        EntryResolutionError::MissingEntry { entry } => RuntimeError::UnknownFunction(entry),
    })?;
    run_verified_entry_semcode_with_host_and_capabilities_and_config(
        &entry_token,
        host,
        capabilities,
        config,
    )
}

/// Compatibility verified-bytes shim.
///
/// Preserves older byte-based call sites. Internally performs admission through
/// `verify_semcode_token`, resolves the entry via `require_entry`, and delegates
/// to canonical token execution. It should not be preferred for new internal callers.
pub fn run_verified_semcode_with_host_and_capabilities_and_config<
    H: PrometheusHostAbi,
    C: CapabilityChecker,
>(
    bytes: &[u8],
    entry: &str,
    host: &mut H,
    capabilities: &C,
    config: ExecutionConfig,
) -> Result<(), RuntimeError> {
    let token = verify_semcode_token_with_quotas(bytes, config.quotas)
        .map_err(RuntimeError::VerifierRejected)?;
    let entry_token = token.require_entry(entry).map_err(|err| match err {
        EntryResolutionError::MissingEntry { entry } => RuntimeError::UnknownFunction(entry),
    })?;
    run_verified_entry_semcode_with_host_and_capabilities_and_config(
        &entry_token,
        host,
        capabilities,
        config,
    )
}

pub fn run_verified_semcode_with_application_host_and_capabilities_and_config<
    H: ApplicationHostAbi,
    C: CapabilityChecker,
>(
    bytes: &[u8],
    entry: &str,
    host: &mut H,
    capabilities: &C,
    config: ExecutionConfig,
) -> Result<(), RuntimeError> {
    let token = verify_semcode_token_with_quotas(bytes, config.quotas)
        .map_err(RuntimeError::VerifierRejected)?;
    let entry_token = token.require_entry(entry).map_err(|err| match err {
        EntryResolutionError::MissingEntry { entry } => RuntimeError::UnknownFunction(entry),
    })?;
    run_verified_entry_semcode_with_application_host_and_capabilities_and_config(
        &entry_token,
        host,
        capabilities,
        config,
    )
}

/// Canonical verified token execution path.
///
/// This is the canonical and preferred path for internal verified execution.
/// It requires a `VerifiedEntrySemCode` token, ensuring that admission
/// and entry resolution have already occurred, and does not accept raw bytes.
pub fn run_verified_entry_semcode_with_host_and_capabilities_and_config<
    H: PrometheusHostAbi,
    C: CapabilityChecker,
>(
    token: &VerifiedEntrySemCode<'_, '_>,
    host: &mut H,
    capabilities: &C,
    config: ExecutionConfig,
) -> Result<(), RuntimeError> {
    let program = prepare_verified_execution(token, config.quotas)?;
    let mut vm = VM {
        functions: program.functions,
        callstack: Vec::new(),
        config,
        effect_calls: 0,
        steps: 0,
        calls: 0,
        symbols: program.runtime_symbols,
        prng_state: 0,
        peak_frames: 0,
        arg_governor: None,
    };
    push_frame(&mut vm, token.entry(), Vec::new(), None)?;
    let mut bridge = PrometheusVmHost { host, capabilities };
    let mut observation = HelloObservationRuntime::discard();
    exec_loop(&mut vm, &mut bridge, &mut observation).map(retire_value)
}

pub fn run_verified_entry_semcode_with_application_host_and_capabilities_and_config<
    H: ApplicationHostAbi,
    C: CapabilityChecker,
>(
    token: &VerifiedEntrySemCode<'_, '_>,
    host: &mut H,
    capabilities: &C,
    config: ExecutionConfig,
) -> Result<(), RuntimeError> {
    run_verified_entry_semcode_with_application_host_and_capabilities_and_config_metered(
        token,
        host,
        capabilities,
        config,
    )
    .result
}

/// SHF-R (#2030): deterministic execution counters read from the VM at
/// termination, whether execution succeeded or failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExecutionCounters {
    /// Charged `Steps` (decoded opcodes) - the `VM.steps` counter.
    pub steps: usize,
    /// Charged non-root `Calls` - the `VM.calls` counter.
    pub calls: usize,
    /// Call-stack high-water mark, including the root frame.
    pub peak_frames: usize,
    /// Charged effect calls: application-host effects plus VM-charged
    /// gate/state effects.
    pub effect_calls: usize,
}

/// SHF-R (#2030): outcome of a metered run. `counters` is `None` exactly
/// when execution never started (the verified program could not be
/// prepared, so no VM existed); it is never a fabricated zero record.
#[derive(Debug)]
pub struct MeteredRun {
    pub result: Result<(), RuntimeError>,
    pub counters: Option<ExecutionCounters>,
}

/// Metered variant of
/// `run_verified_entry_semcode_with_application_host_and_capabilities_and_config`.
/// Identical execution semantics; additionally returns the counters at
/// termination. A failure is never turned into success.
pub fn run_verified_entry_semcode_with_application_host_and_capabilities_and_config_metered<
    H: ApplicationHostAbi,
    C: CapabilityChecker,
>(
    token: &VerifiedEntrySemCode<'_, '_>,
    host: &mut H,
    capabilities: &C,
    config: ExecutionConfig,
) -> MeteredRun {
    let program = match prepare_verified_execution(token, config.quotas) {
        Ok(program) => program,
        Err(error) => {
            return MeteredRun {
                result: Err(error),
                counters: None,
            }
        }
    };
    let mut vm = VM {
        functions: program.functions,
        callstack: Vec::new(),
        config,
        effect_calls: 0,
        steps: 0,
        calls: 0,
        symbols: program.runtime_symbols,
        prng_state: 0,
        peak_frames: 0,
        arg_governor: None,
    };
    let quotas = vm.config.quotas;
    let mut bridge = ApplicationVmHost {
        host,
        capabilities,
        observed: false,
        quotas,
        effect_calls: 0,
    };
    let result = push_frame(&mut vm, token.entry(), Vec::new(), None).and_then(|()| {
        let mut observation = HelloObservationRuntime::discard();
        exec_loop(&mut vm, &mut bridge, &mut observation).map(retire_value)
    });
    let counters = ExecutionCounters {
        steps: vm.steps,
        calls: vm.calls,
        peak_frames: vm.peak_frames,
        effect_calls: vm.effect_calls.saturating_add(bridge.effect_calls),
    };
    MeteredRun {
        result,
        counters: Some(counters),
    }
}

/// Canonical verified token execution path.
///
/// This is the canonical and preferred path for internal verified execution.
/// It requires a `VerifiedEntrySemCode` token, ensuring that admission
/// and entry resolution have already occurred, and does not accept raw bytes.
pub fn run_verified_entry_semcode(
    token: &VerifiedEntrySemCode<'_, '_>,
) -> Result<(), RuntimeError> {
    run_verified_entry_semcode_with_config(
        token,
        ExecutionConfig::for_context(ExecutionContext::VerifiedLocal),
    )
}

/// Canonical verified token execution path that returns controlled observations.
pub fn run_verified_entry_semcode_collecting_hello_observations(
    token: &VerifiedEntrySemCode<'_, '_>,
) -> Result<Vec<HelloObservationEvent>, RuntimeError> {
    run_verified_entry_semcode_collecting_hello_observations_with_config(
        token,
        ExecutionConfig::for_context(ExecutionContext::VerifiedLocal),
    )
}

/// Canonical verified token execution path.
///
/// This is the canonical and preferred path for internal verified execution.
/// It requires a `VerifiedEntrySemCode` token, ensuring that admission
/// and entry resolution have already occurred, and does not accept raw bytes.
pub fn run_verified_entry_semcode_with_config(
    token: &VerifiedEntrySemCode<'_, '_>,
    config: ExecutionConfig,
) -> Result<(), RuntimeError> {
    let program = prepare_verified_execution(token, config.quotas)?;
    run_vm_program_view_with_entry_and_config_with_observation_runtime(
        program,
        token.entry(),
        config,
        HelloObservationRuntime::discard(),
    )
    .map(|_| ())
}

fn quotas_within_admitted(requested: RuntimeQuotas, admitted: RuntimeQuotas) -> bool {
    requested.max_steps <= admitted.max_steps
        && requested.max_calls <= admitted.max_calls
        && requested.max_stack_depth <= admitted.max_stack_depth
        && requested.max_frames <= admitted.max_frames
        && requested.max_registers <= admitted.max_registers
        && requested.max_symbol_table <= admitted.max_symbol_table
        && requested.max_effect_calls <= admitted.max_effect_calls
        && requested.max_debug_symbols_per_function <= admitted.max_debug_symbols_per_function
}

/// Canonical token-first verified execution path collecting Hello observation
/// events under an explicit [`ExecutionConfig`] (SPQ-1H `WP-P0-01` / `F-SPQ-01`).
///
/// Consumes a [`VerifiedEntrySemCode`] proof token directly so verifier
/// admission and VM execution remain type-continuously bound. Rejects any
/// `config.quotas` that would widen execution authority beyond the token's
/// `admitted_quotas()` before preparing or running VM state.
pub fn run_verified_entry_semcode_collecting_hello_observations_with_config(
    token: &VerifiedEntrySemCode<'_, '_>,
    config: ExecutionConfig,
) -> Result<Vec<HelloObservationEvent>, RuntimeError> {
    let program = prepare_verified_execution(token, config.quotas)?;
    let mut events = Vec::new();
    let collected = run_vm_program_view_with_entry_and_config_with_observation_runtime(
        program,
        token.entry(),
        config,
        HelloObservationRuntime::collect(&mut events),
    )?;
    debug_assert!(events.is_empty());
    Ok(collected)
}

/// Canonical verified function invocation path with arguments and structured return value.
///
/// Requires a `VerifiedEntrySemCode` token ensuring bytecode verification has
/// passed. The execution target is `token.entry()` -- the entry this token
/// was resolved against -- and is not independently selectable. Possession
/// of a token bound to one function must not authorize executing a
/// different function from the same verified artifact (#1772).
pub fn run_verified_function_semcode_with_args(
    token: &VerifiedEntrySemCode<'_, '_>,
    args: Vec<Value>,
) -> Result<Value, RuntimeError> {
    run_verified_function_semcode_with_args_and_config(
        token,
        args,
        ExecutionConfig::for_context(ExecutionContext::VerifiedLocal),
    )
}

/// See [`run_verified_function_semcode_with_args`]. The execution target is
/// `token.entry()`, not independently selectable (#1772).
pub fn run_verified_function_semcode_with_args_and_config(
    token: &VerifiedEntrySemCode<'_, '_>,
    args: Vec<Value>,
    config: ExecutionConfig,
) -> Result<Value, RuntimeError> {
    let program = prepare_verified_execution(token, config.quotas)?;
    let func_name = token.entry();
    if !program.functions.contains_key(func_name) {
        return Err(RuntimeError::UnknownFunction(func_name.to_string()));
    }
    let mut vm = VM {
        functions: program.functions,
        callstack: Vec::new(),
        config,
        effect_calls: 0,
        steps: 0,
        calls: 0,
        symbols: program.runtime_symbols,
        prng_state: 0,
        peak_frames: 0,
        arg_governor: None,
    };
    // Argument validation happens inside `push_frame` itself (#1773 /
    // FA-09-005) - see `validate_call_arguments`'s doc comment.
    push_frame(&mut vm, func_name, args, None)?;
    let mut host = UnavailableVmHost;
    let mut observation = HelloObservationRuntime::discard();
    exec_loop(&mut vm, &mut host, &mut observation)
}

/// SEP-W5R / GAP-07: the `ASSERT` instructions one run executed.
///
/// Sites are `(function, pc)` with `pc` the offset of the `ASSERT` opcode
/// in the function's instruction stream, as listed by [`semcode_assert_sites`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AssertObservation {
    /// Per site, how many executions found the condition true.
    pub held: BTreeMap<(String, usize), u64>,
    /// The site whose condition was false. The run trapped there.
    pub failed: Option<(String, usize)>,
    /// Steps the run charged.
    pub steps: usize,
}

impl OpcodeProfileSink for AssertObservation {
    fn record_opcode(&mut self, _opcode: Opcode) {}
    fn record_assert(&mut self, function: &str, pc: usize, holds: bool) {
        let site = (function.to_string(), pc);
        if holds {
            *self.held.entry(site).or_insert(0) += 1;
        } else {
            self.failed = Some(site);
        }
    }
}

/// SEP-W5R / GAP-07: [`run_verified_function_semcode_with_args_and_config`]
/// that also reports every executed `ASSERT`. Execution, charging and the
/// result are identical: the observer only records. The host is
/// unavailable and `print` output is discarded, so a run that needs host input
/// fails instead of reading it.
pub fn run_verified_function_semcode_observing_asserts(
    token: &VerifiedEntrySemCode<'_, '_>,
    args: Vec<Value>,
    config: ExecutionConfig,
) -> (Result<Value, RuntimeError>, AssertObservation) {
    let mut seen = AssertObservation::default();
    let (result, steps) = run_function_with_sink(token, args, config, &mut seen);
    seen.steps = steps;
    (result, seen)
}

/// SEP-W5R / GAP-07 stage C: version of the assert-elision contract. Under it,
/// a site may be elided only for a run in the context its proof was made in:
/// the certified artifact and Step quota, no host, `print` discarded. An
/// elided `ASSERT` is still charged its Step; it only skips the check, so the
/// result, every trap and every resource counter equal the unelided run's
/// whenever the proof is sound.
pub const ASSERT_ELISION_CONTRACT: &str = "semantic.assert-elision/1";

/// The sites a run elides, as `(function, pc)`, and how often it did so.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AssertElision {
    pub sites: BTreeSet<(String, usize)>,
    pub elided: u64,
    pub steps: usize,
}

impl OpcodeProfileSink for AssertElision {
    fn record_opcode(&mut self, _opcode: Opcode) {}
    fn elides(&mut self, function: &str, pc: usize) -> bool {
        let hit = self.sites.iter().any(|(f, p)| *p == pc && f == function);
        self.elided += u64::from(hit);
        hit
    }
}

/// SEP-W5R / GAP-07 stage C: [`run_verified_function_semcode_observing_asserts`]
/// with the `ASSERT`s of `elision.sites` elided ([`ASSERT_ELISION_CONTRACT`]).
/// The caller is responsible for the authorization (a checked proof).
pub fn run_verified_function_semcode_eliding_asserts(
    token: &VerifiedEntrySemCode<'_, '_>,
    args: Vec<Value>,
    config: ExecutionConfig,
    elision: &mut AssertElision,
) -> Result<Value, RuntimeError> {
    let (result, steps) = run_function_with_sink(token, args, config, elision);
    elision.steps = steps;
    result
}

fn run_function_with_sink<P: OpcodeProfileSink>(
    token: &VerifiedEntrySemCode<'_, '_>,
    args: Vec<Value>,
    config: ExecutionConfig,
    sink: &mut P,
) -> (Result<Value, RuntimeError>, usize) {
    let program = match prepare_verified_execution(token, config.quotas) {
        Ok(program) => program,
        Err(e) => return (Err(e), 0),
    };
    let func_name = token.entry();
    if !program.functions.contains_key(func_name) {
        return (Err(RuntimeError::UnknownFunction(func_name.to_string())), 0);
    }
    let mut vm = VM {
        functions: program.functions,
        callstack: Vec::new(),
        config,
        effect_calls: 0,
        steps: 0,
        calls: 0,
        symbols: program.runtime_symbols,
        prng_state: 0,
        peak_frames: 0,
        arg_governor: None,
    };
    if let Err(e) = push_frame(&mut vm, func_name, args, None) {
        return (Err(e), 0);
    }
    let mut host = UnavailableVmHost;
    let mut observation = HelloObservationRuntime::discard();
    let result = exec_loop_with_profile(&mut vm, &mut host, &mut observation, sink);
    (result, vm.steps)
}

/// SEP-W5R / GAP-09: evaluates the nullary function `name` of an artifact at
/// compile time. Admission is the verifier's; there is no host (host builtins
/// fail), any observable effect (`print`) is an error, and `config` bounds the
/// run. Used for staged consts; the result is a value, never a side effect.
pub fn evaluate_compile_time_function(
    bytes: &[u8],
    name: &str,
    config: ExecutionConfig,
) -> Result<Value, String> {
    let token = sm_verify::verify_semcode_token_with_quotas(bytes, config.quotas)
        .map_err(|e| format!("artifact not admitted: {e:?}"))?;
    let entry = token
        .require_entry(name)
        .map_err(|e| format!("no admissible function: {e:?}"))?;
    let program =
        prepare_verified_execution(&entry, config.quotas).map_err(|e| format!("{e:?}"))?;
    let mut vm = VM {
        functions: program.functions,
        callstack: Vec::new(),
        config,
        effect_calls: 0,
        steps: 0,
        calls: 0,
        symbols: program.runtime_symbols,
        prng_state: 0,
        peak_frames: 0,
        arg_governor: None,
    };
    push_frame(&mut vm, name, Vec::new(), None).map_err(|e| format!("{e:?}"))?;
    let mut host = UnavailableVmHost;
    let mut events = Vec::new();
    let result = {
        let mut observation = HelloObservationRuntime::collect(&mut events);
        exec_loop_with_profile(&mut vm, &mut host, &mut observation, &mut NoopOpcodeProfile)
    };
    if !events.is_empty() {
        return Err("it performs an observable effect (print)".to_string());
    }
    result.map_err(|e| match e {
        RuntimeError::Trap(t) => format!("evaluation traps: {t:?}"),
        other => format!("{other:?}"),
    })
}

/// SEP-W5R / GAP-07: the VM's own quad operator tables (indices 0..3 are
/// N, F, T, S), so symbolic encoders reuse exactly the VM's semantics.
/// `op` is one of `and`, `or`, `implies`, `truth_and`, `truth_or`,
/// `truth_implies`, `not`, `truth_not`; unary tables ignore the second index.
pub fn quad_op_table(op: &str) -> Option<[[u8; 4]; 4]> {
    let all = [QuadVal::N, QuadVal::F, QuadVal::T, QuadVal::S];
    let index = |v: QuadVal| all.iter().position(|x| *x == v).unwrap_or(0) as u8;
    let f: fn(QuadVal, QuadVal) -> QuadVal = match op {
        "and" => quad_and,
        "or" => quad_or,
        "implies" => quad_implies,
        "truth_and" => quad_truth_and,
        "truth_or" => quad_truth_or,
        "truth_implies" => quad_truth_implies,
        "not" => |a, _| quad_not(a),
        "truth_not" => |a, _| quad_truth_not(a),
        _ => return None,
    };
    let mut table = [[0u8; 4]; 4];
    for (i, a) in all.iter().enumerate() {
        for (j, b) in all.iter().enumerate() {
            table[i][j] = index(f(*a, *b));
        }
    }
    Some(table)
}

/// SEP-W5R / GAP-07: every `ASSERT` site of an artifact, as `(function, pc)`,
/// functions in name order and sites in bytecode order.
pub fn semcode_assert_sites(bytes: &[u8]) -> Result<Vec<(String, usize)>, RuntimeError> {
    let program = parse_semcode(bytes)?;
    let mut names: Vec<&String> = program.functions.keys().collect();
    names.sort();
    let mut sites = Vec::new();
    for name in names {
        let mut ops = Vec::new();
        scan_function_bytecode(&program.functions[name], Some(&mut ops))?;
        sites.extend(
            ops.iter()
                .filter(|op| op.opcode == Some(Opcode::Assert))
                .map(|op| (name.clone(), op.pc)),
        );
    }
    Ok(sites)
}

/// Explicit selection of the `HOST_MATH_FREE@draft1` strict profile by trusted
/// Rust host code (S15-A layer 3a).
///
/// A grant is a selection, not an admission certificate: it says nothing about
/// any artifact and authorizes nothing by itself. It cannot be produced from
/// SemCode, has no `Default`, and is only meaningful as an argument to the
/// `run_host_math_free_*` functions, which always analyse the entry they run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostMathFreeGrant {
    _private: (),
}

impl HostMathFreeGrant {
    /// Select `HOST_MATH_FREE@draft1`.
    pub fn draft1() -> Self {
        Self { _private: () }
    }

    /// The selected profile identity.
    pub fn profile(&self) -> &'static str {
        HOST_MATH_FREE_DRAFT1_PROFILE
    }
}

/// Why a strict invocation produced no value.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum StrictRunError {
    /// The mathematical analysis of the entry was not `Admit`. No VM state was
    /// created and no guest instruction ran. The reasons are in
    /// [`StrictExecutionOutcome::analysis`]; the typed `A0001` record is
    /// [`StrictExecutionOutcome::admission_refusal`].
    AdmissionRefused,
    /// The analysis admitted the entry and the unchanged LOCAL execution path
    /// then failed with this error.
    Runtime(RuntimeError),
}

/// The record of one strict API invocation: the analysis of the entry it was
/// given and the result of executing that same entry (or the refusal).
///
/// `HostMathVerdict::Admit` in a `HostMathAnalysis` is a mathematical result
/// only; this type is the only record that a strict invocation happened, and
/// only the `run_host_math_free_*` functions create it. Type privacy does not
/// stop a host from associating a retained outcome with a different, later
/// execution; recording the outcome with its run is the host's obligation.
#[derive(Debug)]
pub struct StrictExecutionOutcome<T> {
    analysis: HostMathAnalysis,
    result: Result<T, StrictRunError>,
}

impl<T> StrictExecutionOutcome<T> {
    /// The analysis this invocation performed on its entry.
    pub fn analysis(&self) -> &HostMathAnalysis {
        &self.analysis
    }

    pub fn result(&self) -> &Result<T, StrictRunError> {
        &self.result
    }

    pub fn into_result(self) -> Result<T, StrictRunError> {
        self.result
    }

    /// `true` iff the entry was admitted and handed to the LOCAL execution
    /// path; `false` means no VM state was created.
    pub fn execution_attempted(&self) -> bool {
        !matches!(self.result, Err(StrictRunError::AdmissionRefused))
    }

    /// The typed `A0001` record of this invocation: `Some` iff the result is
    /// `Err(StrictRunError::AdmissionRefused)`, `None` on success and on every
    /// runtime failure. The outcome itself is not changed.
    pub fn admission_refusal(&self) -> Option<HostMathAdmissionRefusal> {
        match self.result {
            Err(StrictRunError::AdmissionRefused) => Some(HostMathAdmissionRefusal {
                analysis: self.analysis.clone(),
            }),
            _ => None,
        }
    }
}

/// Every admission diagnostic code `sm-vm` produces, in ascending order. It is
/// separate from the runtime codes and is never an `E`, `R`, `V` or `W` code.
pub const ADMISSION_DIAGNOSTIC_CODES: [&str; 1] = ["A0001"];

/// The `A0001` admission refusal of one strict invocation that the S3b
/// host-math gate of `HOST_MATH_FREE@draft1` refused before any VM state
/// existed. It is evidence of that refusal only, never a grant or token, and
/// it is obtainable only from [`StrictExecutionOutcome::admission_refusal`]:
/// a standalone `HostMathAnalysis` is not an admission event.
///
/// It reports only facts the analysis produced: no source range, program
/// counter, path or witness exists for this refusal. `may` is a lower bound
/// unless `may_exhaustive` is true. `entry` is artifact-controlled text and
/// is never part of `message`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostMathAdmissionRefusal {
    analysis: HostMathAnalysis,
}

impl HostMathAdmissionRefusal {
    pub fn code(&self) -> &'static str {
        ADMISSION_DIAGNOSTIC_CODES[0]
    }

    pub fn class(&self) -> &'static str {
        "admission_refusal"
    }

    pub fn authority(&self) -> &'static str {
        "host_math_admission"
    }

    pub fn profile(&self) -> &'static str {
        self.analysis.profile()
    }

    pub fn analyser(&self) -> &'static str {
        self.analysis.analyser()
    }

    /// The analysed entry name (artifact-derived, untrusted).
    pub fn entry(&self) -> &str {
        self.analysis.entry()
    }

    /// SHA-256 of the verified artifact.
    pub fn artifact_sha256(&self) -> [u8; 32] {
        self.analysis.artifact_hash()
    }

    /// Always `HostMathVerdict::Refuse`.
    pub fn verdict(&self) -> HostMathVerdict {
        self.analysis.verdict()
    }

    /// `"unknown"` iff `indeterminate` is non-empty, else `"known"`.
    pub fn hazards(&self) -> &'static str {
        if self.analysis.hazards_unknown() {
            "unknown"
        } else {
            "known"
        }
    }

    /// Reachable prohibited builtins, sorted by token and duplicate-free.
    pub fn may(&self) -> &[HostMathBuiltin] {
        self.analysis.may()
    }

    /// `true` iff `indeterminate` is empty; otherwise `may` is a lower bound.
    pub fn may_exhaustive(&self) -> bool {
        !self.analysis.hazards_unknown()
    }

    /// Every indeterminate reason, sorted and duplicate-free, with its
    /// structured parameter index where it has one.
    pub fn indeterminate(&self) -> &[HostMathIndeterminate] {
        self.analysis.indeterminate()
    }

    pub fn limits(&self) -> HostMathAnalysisLimits {
        self.analysis.limits()
    }

    pub fn work_units_used(&self) -> u64 {
        self.analysis.work_units_used()
    }

    /// Always `false`: the refusal happened before any VM state existed.
    pub fn execution_attempted(&self) -> bool {
        false
    }

    /// Fixed text, independent of the artifact.
    pub fn message(&self) -> &'static str {
        "HOST_MATH_FREE@draft1 admission refused the entry before execution; \
         the structured reasons are in the typed refusal record."
    }
}

/// The single strict gate: analyse `entry`, and only on `Admit` pass the same
/// borrowed `entry` to `execute`. Nothing in `execute` (VM preparation, frame
/// push, argument validation, the dispatch loop) runs on a refusal.
fn run_host_math_free<T>(
    entry: &VerifiedEntrySemCode<'_, '_>,
    _grant: &HostMathFreeGrant,
    limits: &HostMathAnalysisLimits,
    execute: impl FnOnce(&VerifiedEntrySemCode<'_, '_>) -> Result<T, RuntimeError>,
) -> StrictExecutionOutcome<T> {
    let analysis = analyze_host_math_free_draft1(entry, limits);
    let result = match analysis.verdict() {
        HostMathVerdict::Admit => execute(entry).map_err(StrictRunError::Runtime),
        HostMathVerdict::Refuse => Err(StrictRunError::AdmissionRefused),
    };
    StrictExecutionOutcome { analysis, result }
}

/// Strict sibling of [`run_verified_entry_semcode_with_config`]: analyses
/// `entry` against `HOST_MATH_FREE@draft1` and executes it, unchanged, only if
/// the analysis admits it. Refusal happens before any VM state exists.
pub fn run_host_math_free_entry_semcode_with_config(
    entry: &VerifiedEntrySemCode<'_, '_>,
    grant: &HostMathFreeGrant,
    limits: &HostMathAnalysisLimits,
    config: ExecutionConfig,
) -> StrictExecutionOutcome<()> {
    run_host_math_free(entry, grant, limits, |entry| {
        run_verified_entry_semcode_with_config(entry, config)
    })
}

/// Strict sibling of [`run_verified_function_semcode_with_args_and_config`].
/// Admission comes first: a refused entry never validates or reads `args`;
/// an admitted one validates them exactly as the LOCAL path does.
pub fn run_host_math_free_function_semcode_with_args_and_config(
    entry: &VerifiedEntrySemCode<'_, '_>,
    grant: &HostMathFreeGrant,
    limits: &HostMathAnalysisLimits,
    args: Vec<Value>,
    config: ExecutionConfig,
) -> StrictExecutionOutcome<Value> {
    run_host_math_free(entry, grant, limits, move |entry| {
        run_verified_function_semcode_with_args_and_config(entry, args, config)
    })
}

/// Explicit ARG v3 invocation. The policy is validated before bytecode
/// execution and remains immutable to the guest; `None` is never an implicit
/// privilege transition from the established v2 path.
pub fn run_verified_function_semcode_with_args_and_policy(
    token: &VerifiedEntrySemCode<'_, '_>,
    args: Vec<Value>,
    policy: crate::arg_policy::ArgPolicy,
) -> Result<Value, RuntimeError> {
    let config = policy
        .execution_config()
        .map_err(|error| RuntimeError::BadFormat(format!("invalid ARG policy: {error:?}")))?;
    let governor = crate::arg_policy::AdaptiveGovernor::from_policy(&policy)
        .map_err(|error| RuntimeError::BadFormat(format!("invalid ARG policy: {error:?}")))?;
    let ceiling = policy
        .hard_max_quotas()
        .map_err(|error| RuntimeError::BadFormat(format!("invalid ARG policy: {error:?}")))?;
    let program = prepare_verified_execution(token, ceiling)?;
    let func_name = token.entry();
    if !program.functions.contains_key(func_name) {
        return Err(RuntimeError::UnknownFunction(func_name.to_string()));
    }
    let mut vm = VM {
        functions: program.functions,
        callstack: Vec::new(),
        config,
        effect_calls: 0,
        steps: 0,
        calls: 0,
        symbols: program.runtime_symbols,
        prng_state: 0,
        peak_frames: 0,
        arg_governor: Some(governor),
    };
    push_frame(&mut vm, func_name, args, None)?;
    let mut host = UnavailableVmHost;
    let mut observation = HelloObservationRuntime::discard();
    exec_loop(&mut vm, &mut host, &mut observation)
}

/// ARG v3 qualification path returning the canonical adaptive decisions.
pub fn run_verified_function_semcode_with_args_and_policy_events(
    token: &VerifiedEntrySemCode<'_, '_>,
    args: Vec<Value>,
    policy: crate::arg_policy::ArgPolicy,
) -> Result<(Value, Vec<crate::arg_policy::AdaptiveEvent>), RuntimeError> {
    let config = policy
        .execution_config()
        .map_err(|error| RuntimeError::BadFormat(format!("invalid ARG policy: {error:?}")))?;
    let governor = crate::arg_policy::AdaptiveGovernor::from_policy(&policy)
        .map_err(|error| RuntimeError::BadFormat(format!("invalid ARG policy: {error:?}")))?;
    let ceiling = policy
        .hard_max_quotas()
        .map_err(|error| RuntimeError::BadFormat(format!("invalid ARG policy: {error:?}")))?;
    let program = prepare_verified_execution(token, ceiling)?;
    let func_name = token.entry();
    if !program.functions.contains_key(func_name) {
        return Err(RuntimeError::UnknownFunction(func_name.to_string()));
    }
    let mut vm = VM {
        functions: program.functions,
        callstack: Vec::new(),
        config,
        effect_calls: 0,
        steps: 0,
        calls: 0,
        symbols: program.runtime_symbols,
        prng_state: 0,
        peak_frames: 0,
        arg_governor: Some(governor),
    };
    push_frame(&mut vm, func_name, args, None)?;
    let mut host = UnavailableVmHost;
    let mut observation = HelloObservationRuntime::discard();
    let result = exec_loop(&mut vm, &mut host, &mut observation)?;
    let events = vm.arg_governor.take().expect("ARG policy governor").events;
    Ok((result, events))
}

/// Local opcode profiling path for verified token execution.
///
/// This is a feature-gated, local measurement harness that collects opcode
/// execution counts for verified VM execution. Effectful opcodes are denied by
/// the capability-aware host used by this local harness. It does not change VM
/// semantics and it is not production telemetry.
#[cfg(feature = "vm-profile")]
pub fn run_verified_entry_semcode_with_profile(
    token: &VerifiedEntrySemCode<'_, '_>,
    config: ExecutionConfig,
) -> Result<VmOpcodeProfile, RuntimeError> {
    let program = prepare_verified_execution(token, config.quotas)?;
    let mut vm = VM {
        functions: program.functions,
        callstack: Vec::new(),
        config,
        effect_calls: 0,
        steps: 0,
        calls: 0,
        symbols: program.runtime_symbols,
        prng_state: 0,
        peak_frames: 0,
        arg_governor: None,
    };
    push_frame(&mut vm, token.entry(), Vec::new(), None)?;
    let mut host = prom_abi::RecordingHostAbi::default();
    let capabilities = prom_cap::CapabilityManifest::for_application_profile(
        prom_cap::ApplicationCapabilityProfile::Pure,
    );
    let mut bridge = PrometheusVmHost {
        host: &mut host,
        capabilities: &capabilities,
    };
    let mut observation = HelloObservationRuntime::discard();
    let mut profile = VmOpcodeProfile::default();
    retire_value(exec_loop_with_profile(
        &mut vm,
        &mut bridge,
        &mut observation,
        &mut profile,
    )?);
    Ok(profile)
}

/// Raw execution path.
///
/// Bypasses `sm-verify` admission and executes raw SemCode bytes.
/// Intentionally retained for tests, diagnostics, and malformed-byte behavior.
/// Must not be confused with verified execution.
pub fn run_semcode_with_entry_and_config(
    bytes: &[u8],
    entry: &str,
    config: ExecutionConfig,
) -> Result<(), RuntimeError> {
    run_semcode_with_entry_and_config_with_observation_runtime(
        bytes,
        entry,
        config,
        HelloObservationRuntime::discard(),
    )
    .map(|_| ())
}

fn run_semcode_with_entry_and_config_with_observation_runtime<'a>(
    bytes: &[u8],
    entry: &str,
    config: ExecutionConfig,
    observation: HelloObservationRuntime<'a>,
) -> Result<Vec<HelloObservationEvent>, RuntimeError> {
    let program = parse_semcode(bytes)?;
    run_vm_program_view_with_entry_and_config_with_observation_runtime(
        program,
        entry,
        config,
        observation,
    )
}

fn run_vm_program_view_with_entry_and_config_with_observation_runtime<'a>(
    program: VmProgramView,
    entry: &str,
    config: ExecutionConfig,
    mut observation: HelloObservationRuntime<'a>,
) -> Result<Vec<HelloObservationEvent>, RuntimeError> {
    let mut vm = VM {
        functions: program.functions,
        callstack: Vec::new(),
        config,
        effect_calls: 0,
        steps: 0,
        calls: 0,
        symbols: program.runtime_symbols,
        prng_state: 0,
        peak_frames: 0,
        arg_governor: None,
    };
    push_frame(&mut vm, entry, Vec::new(), None)?;
    let mut host = UnavailableVmHost;
    retire_value(exec_loop(&mut vm, &mut host, &mut observation)?);
    match observation.mode {
        HelloObservationMode::Discard => Ok(Vec::new()),
        HelloObservationMode::Collect(events) => Ok(std::mem::take(events)),
    }
}

/// Diagnostic raw-byte path.
///
/// Intentionally parses raw SemCode for diagnostic output without verifier enforcement.
/// Not a verified execution API.
#[cfg(feature = "disasm")]
pub fn disasm_semcode(bytes: &[u8]) -> Result<String, RuntimeError> {
    let program = parse_semcode(bytes)?;
    let spec = program.header;
    let functions = program.functions;
    let mut out = String::new();
    let header = if bytes.len() >= 8 { &bytes[0..8] } else { &[] };
    out.push_str(&format!(
        "{} epoch={}.{} caps=0x{:08x}\n",
        String::from_utf8_lossy(header),
        spec.epoch,
        spec.rev,
        spec.capabilities
    ));
    let mut ordered = functions.values().collect::<Vec<_>>();
    ordered.sort_by(|left, right| left.name.cmp(&right.name));
    for f in ordered {
        out.push_str(&format!(
            "fn {}: code={} bytes, strings={}, debug={}\n",
            f.name,
            f.code.len(),
            f.strings.len(),
            f.debug_symbols.len()
        ));
        let mut pc = 0usize;
        while pc < f.code.len().saturating_sub(f.instr_start) {
            let (line, next) = disasm_one(f, pc)?;
            out.push_str(&format!("  {:04x}: {}\n", pc, line));
            pc = next;
        }
    }
    Ok(out)
}

struct VmProgramView {
    // Only read by `disasm_semcode` (`#[cfg(feature = "disasm")]`) - a
    // default-feature build has no reader for it at all, which is a
    // genuine, pre-existing (not #1891-related) `dead_code` false positive
    // under that configuration rather than actually-unused data.
    #[cfg_attr(not(feature = "disasm"), allow(dead_code))]
    header: SemcodeHeaderSpec,
    runtime_symbols: RuntimeSymbolTable,
    functions: HashMap<String, FunctionBytecode>,
}

fn decode_and_map_errors(
    bytes: &[u8],
) -> Result<
    (
        SemcodeHeaderSpec,
        Vec<sm_format::semcode_decode::DecodedFunctionEnvelope<'_>>,
    ),
    RuntimeError,
> {
    let (header, functions) =
        sm_format::semcode_decode::decode_semcode_envelope(bytes).map_err(|e| match e {
            sm_format::semcode_decode::DecodeError::BadHeader => RuntimeError::BadHeader,
            sm_format::semcode_decode::DecodeError::UnsupportedVersion { found, supported } => {
                RuntimeError::UnsupportedBytecodeVersion { found, supported }
            }
            sm_format::semcode_decode::DecodeError::TruncatedFunction { msg, .. } => {
                RuntimeError::BadFormat(msg.to_string())
            }
            sm_format::semcode_decode::DecodeError::InvalidFunctionName { msg, .. } => {
                RuntimeError::BadFormat(msg.to_string())
            }
            sm_format::semcode_decode::DecodeError::InvalidStringTable { msg, .. } => {
                RuntimeError::BadFormat(msg.to_string())
            }
            sm_format::semcode_decode::DecodeError::InvalidDebugSection { msg, .. } => {
                RuntimeError::BadFormat(msg.to_string())
            }
            sm_format::semcode_decode::DecodeError::InvalidOwnershipSection { msg, .. } => {
                RuntimeError::BadFormat(msg.to_string())
            }
            sm_format::semcode_decode::DecodeError::InvalidSignatureSection { msg, .. } => {
                RuntimeError::BadFormat(msg.to_string())
            }
            sm_format::semcode_decode::DecodeError::InvalidAdtDescriptorSection { msg, .. } => {
                RuntimeError::BadFormat(msg.to_string())
            }
            sm_format::semcode_decode::DecodeError::InvalidEvidenceSection { msg, .. } => {
                RuntimeError::BadFormat(msg.to_string())
            }
            sm_format::semcode_decode::DecodeError::ResourceLimit { msg, .. } => {
                RuntimeError::BadFormat(msg)
            }
        })?;
    // Raw/diagnostic paths must not execute structurally parsed rev27.
    if header.rev == sm_format::semcode_format::SEMCODE_EVR0_MIN_REVISION {
        return Err(RuntimeError::BadFormat(
            "rev27 EVR0 is structural-only and not executable".to_string(),
        ));
    }
    Ok((header, functions))
}

fn parse_semcode(bytes: &[u8]) -> Result<VmProgramView, RuntimeError> {
    let (header, decoded_functions) = decode_and_map_errors(bytes)?;
    build_vm_program_view_from_decoded(header, &decoded_functions)
}

/// Common admission continuity gate for every verified execution route.
/// ARG callers pass the policy hard ceiling, not merely its initial budget.
fn prepare_verified_execution(
    token: &VerifiedEntrySemCode<'_, '_>,
    requested: RuntimeQuotas,
) -> Result<VmProgramView, RuntimeError> {
    let admitted = token.admitted_quotas();
    if !quotas_within_admitted(requested, admitted) {
        return Err(RuntimeError::VerifierRejected(RejectReport {
            diagnostics: vec![sm_verify::VerificationDiagnostic {
                code: sm_verify::VerificationCode::ResourceLimitExceeded,
                function: Some(token.entry().to_string()),
                offset: None,
                message: "execution configuration widens quotas beyond verified token admission"
                    .to_string(),
            }],
        }));
    }
    // These two quotas are enforced statically by the verifier, not by
    // runtime charging. A new static envelope requires fresh admission.
    if requested.max_symbol_table != admitted.max_symbol_table
        || requested.max_debug_symbols_per_function != admitted.max_debug_symbols_per_function
    {
        return Err(RuntimeError::VerifierRejected(RejectReport {
            diagnostics: vec![sm_verify::VerificationDiagnostic {
                code: sm_verify::VerificationCode::ResourceLimitExceeded,
                function: Some(token.entry().to_string()),
                offset: None,
                message: "changed static symbol/debug quotas require fresh admission".to_string(),
            }],
        }));
    }
    token
        .artifact()
        .with_decoded_envelopes(|header, decoded_functions| {
            build_vm_program_view_from_decoded(header.clone(), decoded_functions)
        })
}

fn build_vm_program_view_from_decoded(
    header: SemcodeHeaderSpec,
    decoded_functions: &[sm_format::semcode_decode::DecodedFunctionEnvelope<'_>],
) -> Result<VmProgramView, RuntimeError> {
    let mut out = HashMap::new();
    let mut runtime_symbols = RuntimeSymbolTable::new();

    for env in decoded_functions {
        let name = env.name.clone();
        let strings = env.strings.clone();

        let debug_symbols = env
            .debug_symbols
            .iter()
            .map(|s| DebugSymbol {
                pc: s.pc,
                line: s.line,
                col: s.col,
            })
            .collect();

        let symbol_ids = strings
            .iter()
            .map(|name| runtime_symbols.intern(name))
            .collect::<Vec<_>>();

        let remap_paths = |paths: &[sm_format::semcode_decode::DecodedAccessPath]| {
            paths
                .iter()
                .map(|path| {
                    // #1725 (FA-04-019): `root_symbol_id` is an index into
                    // this function's own string table (`symbol_ids`, built
                    // just above from `strings` in table order) - the
                    // producer (`emit_ownership_events`) now writes that
                    // index rather than a raw frontend SymbolId, so a
                    // lookup miss here means the artifact's OWN0 section
                    // references a local this function's string table
                    // never declared. Fails closed: no fallback to
                    // reinterpreting the raw wire number as if it were
                    // already a valid runtime SymbolId - that fallback is
                    // exactly the identity confusion #1725 exists to fix.
                    let local_root = path.root_symbol_id as usize;
                    let root = symbol_ids.get(local_root).copied().ok_or_else(|| {
                        RuntimeError::BadFormat(format!(
                            "ownership path root index {} out of bounds for function '{}' string table (len {})",
                            local_root,
                            name,
                            symbol_ids.len()
                        ))
                    })?;
                    let mut p = AccessPath::new(root);
                    for c in &path.components {
                        match c {
                            sm_format::semcode_decode::DecodedAccessPathComponent::TupleIndex(
                                i,
                            ) => {
                                p = p.tuple_index(*i);
                            }
                            sm_format::semcode_decode::DecodedAccessPathComponent::FieldSymbol(
                                s,
                            ) => {
                                p = p.field(SymbolId(*s));
                            }
                            sm_format::semcode_decode::DecodedAccessPathComponent::AdtPayload {
                                variant,
                                index,
                            } => {
                                p = p.adt_payload(SymbolId(*variant), *index);
                            }
                            sm_format::semcode_decode::DecodedAccessPathComponent::SequenceIndexStatic(
                                index,
                            ) => {
                                p = p.sequence_index_static(*index);
                            }
                        }
                    }
                    Ok(p)
                })
                .collect::<Result<Vec<_>, RuntimeError>>()
        };

        // #1726 Checkpoint D3: reuses `remap_paths` (unchanged) for the
        // `AccessPath` half, then zips back onto `env.borrowed_paths`'s own
        // `.activation` in the same order to attach each path's runtime
        // activation authority - never a second, independently-maintained
        // root/component resolver for the Borrow case.
        let borrowed_paths = remap_paths(&env.borrowed_paths)?
            .into_iter()
            .zip(env.borrowed_paths.iter())
            .map(|(path, decoded)| BorrowedPath {
                path,
                activation: match decoded.activation {
                    None | Some(sm_format::semcode_decode::DecodedBorrowActivation::FrameEntry) => {
                        BorrowActivation::FrameEntry
                    }
                    Some(sm_format::semcode_decode::DecodedBorrowActivation::StoreVarSite(
                        anchor,
                    )) => BorrowActivation::StoreVarSite(anchor as usize),
                },
            })
            .collect::<Vec<_>>();
        // #1891 Checkpoint W2F: a pre-rev21 Write ownership event carries a
        // path but no executable anchor at all - the wire grammar has no
        // field for one below `SEMCODE_OWNERSHIP_ANCHOR_MIN_REVISION` (see
        // `WRITE_EXECUTION_MODE_STORE_VAR_SITE`'s own doc comment). The
        // sequential cursor this checkpoint removes was the only mechanism
        // such an event was ever runtime-checked by, and it was never a
        // sound "exact execution site" authority even historically - a
        // static-order guess, exactly what SSF-08's own governing charter
        // (`docs/roadmap/stable_foundation/ssf08_ownership_position_decision.md`,
        // "Fail closed: cannot prove ownership state -> deterministic
        // rejection. Never: cannot find binding/path/state -> assume
        // Available.") forbids approximating. No producer in the current
        // compiler can emit such an artifact any more (#1891 Checkpoint W2A
        // made every Write event mint a resolved `WriteSiteId`
        // unconditionally, and Checkpoint W2D's floor extension promotes any
        // artifact carrying one to this revision), and no existing
        // compatibility/release contract (`tests/bytecode_compat.rs` and its
        // siblings) exercises a legacy Write-bearing artifact through real
        // execution - so this rejects deterministically rather than
        // inventing an authority that was never exact.
        if !env.write_paths.is_empty()
            && header.rev < sm_format::semcode_format::SEMCODE_OWNERSHIP_ANCHOR_MIN_REVISION
        {
            return Err(RuntimeError::BadFormat(format!(
                "function '{}' declares {} legacy (pre-rev21) Write ownership event(s) with no executable anchor; runtime execution of legacy Write-bearing artifacts is not supported - recompile with a current compiler",
                name,
                env.write_paths.len()
            )));
        }

        // #1891 Checkpoint W2F: group by the exact verifier-authenticated PC
        // (Checkpoint W2E) rather than keep one flat, order-matched list -
        // `BTreeMap` gives deterministic ascending-`pc` iteration for free,
        // matching the artifact's own per-PC event order within each group
        // since paths are appended in decode order.
        let write_execution_sites = {
            let mut by_pc: BTreeMap<usize, Vec<AccessPath>> = BTreeMap::new();
            for (path, decoded) in remap_paths(&env.write_paths)?
                .into_iter()
                .zip(env.write_paths.iter())
            {
                let anchor = match decoded.write_execution {
                    None => unreachable!("legacy Write events are rejected above"),
                    Some(sm_format::semcode_decode::DecodedWriteExecution::StoreVarSite(a)) => {
                        a as usize
                    }
                    Some(sm_format::semcode_decode::DecodedWriteExecution::MakeRecordSite(a)) => {
                        a as usize
                    }
                };
                by_pc.entry(anchor).or_default().push(path);
            }
            by_pc
                .into_iter()
                .map(|(pc, paths)| WriteExecutionSite { pc, paths })
                .collect::<Vec<_>>()
        };

        let f = FunctionBytecode {
            name: name.clone(),
            strings,
            symbol_ids,
            debug_symbols,
            borrowed_paths,
            write_execution_sites,
            code: env.code_slice.to_vec(),
            instr_start: env.instr_start_offset,
            signature: env.signature.clone(),
            capabilities: header.capability_bits(),
        };
        validate_function_bytecode(&f)?;
        if out.insert(name.clone(), f).is_some() {
            return Err(RuntimeError::BadFormat(format!(
                "duplicate function '{}'",
                name
            )));
        }
    }
    Ok(VmProgramView {
        header,
        runtime_symbols,
        functions: out,
    })
}

fn map_format_err(err: SemcodeFormatError) -> RuntimeError {
    match err {
        SemcodeFormatError::UnexpectedEof => RuntimeError::BadFormat("unexpected EOF".to_string()),
        SemcodeFormatError::InvalidUtf8 => RuntimeError::BadFormat("invalid utf8".to_string()),
        SemcodeFormatError::UnknownOpcode(op) => {
            RuntimeError::BadFormat(format!("unknown opcode 0x{:02x}", op))
        }
    }
}

/// The canonical structural walk over a function's instruction stream, shared by
/// load-time validation and by the SHF-P3 consumption planner. When `operands`
/// is given, every instruction start and every `u16` operand read is recorded;
/// validation behaviour (reads, errors, order) is identical either way. Returns
/// the jump targets of the function.
fn scan_function_bytecode(
    f: &FunctionBytecode,
    mut operands: Option<&mut Vec<InstrOperands>>,
) -> Result<Vec<usize>, RuntimeError> {
    if f.instr_start > f.code.len() {
        return Err(RuntimeError::BadFormat(format!(
            "invalid instr_start in '{}'",
            f.name
        )));
    }
    let mut cur = f.instr_start;
    let mut starts: HashSet<usize> = HashSet::new();
    let mut jumps: Vec<usize> = Vec::new();
    while cur < f.code.len() {
        starts.insert(cur - f.instr_start);
        if let Some(ops) = operands.as_deref_mut() {
            ops.push(InstrOperands {
                pc: cur - f.instr_start,
                opcode: None,
                u16s: Vec::new(),
                writes_dst: true,
            });
        }
        let opcode = Opcode::from_byte(read_u8(&f.code, &mut cur).map_err(map_format_err)?)
            .map_err(map_format_err)?;
        if let Some(last) = operands.as_deref_mut().and_then(|ops| ops.last_mut()) {
            last.opcode = Some(opcode);
        }
        match opcode {
            Opcode::LoadQ => {
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_u8(&f.code, &mut cur).map_err(map_format_err)?;
            }
            Opcode::LoadBool => {
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_u8(&f.code, &mut cur).map_err(map_format_err)?;
            }
            Opcode::LoadI32 => {
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_i32_le(&f.code, &mut cur).map_err(map_format_err)?;
            }
            Opcode::AddI32 => {
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
            }
            Opcode::SubI32 | Opcode::MulI32 | Opcode::DivI32 | Opcode::ModI32 => {
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
            }
            Opcode::LoadU32 => {
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_u32_le(&f.code, &mut cur).map_err(map_format_err)?;
            }
            Opcode::LoadF64 => {
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_f64_le(&f.code, &mut cur).map_err(map_format_err)?;
            }
            Opcode::LoadFx => {
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_i32_le(&f.code, &mut cur).map_err(map_format_err)?;
            }
            Opcode::AddFx | Opcode::SubFx | Opcode::MulFx | Opcode::DivFx => {
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
            }
            Opcode::MakeTuple => {
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let count = read_u16_operand(&f.code, &mut cur, &mut operands)? as usize;
                if count < 2 {
                    return Err(RuntimeError::BadFormat(format!(
                        "tuple literal arity must be at least 2 in '{}'",
                        f.name
                    )));
                }
                for _ in 0..count {
                    let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                }
            }
            Opcode::MakeSequence => {
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let count = read_u16_operand(&f.code, &mut cur, &mut operands)? as usize;
                for _ in 0..count {
                    let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                }
            }
            Opcode::MakeClosure => {
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let count = read_u16_operand(&f.code, &mut cur, &mut operands)? as usize;
                for _ in 0..count {
                    let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                }
            }
            Opcode::MakeRecord => {
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let count = read_u16_operand(&f.code, &mut cur, &mut operands)? as usize;
                if count == 0 {
                    return Err(RuntimeError::BadFormat(format!(
                        "record literal slot count must be at least 1 in '{}'",
                        f.name
                    )));
                }
                for _ in 0..count {
                    let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                }
            }
            Opcode::MakeAdt => {
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let count = read_u16_operand(&f.code, &mut cur, &mut operands)? as usize;
                for _ in 0..count {
                    let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                }
            }
            Opcode::AdtTag => {
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
            }
            Opcode::AdtGet => {
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
            }
            Opcode::RecordGet => {
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
            }
            Opcode::TupleGet => {
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
            }
            Opcode::SequenceGet => {
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
            }
            Opcode::SequenceLen => {
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
            }
            Opcode::SequenceIsEmpty => {
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
            }
            Opcode::SequenceContains | Opcode::SequencePush | Opcode::SequencePrepend => {
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
            }
            Opcode::SequencePop => {
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
            }
            Opcode::MapEmpty => {
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
            }
            Opcode::MapContains => {
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
            }
            Opcode::MapGet => {
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
            }
            Opcode::MapSet => {
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
            }
            Opcode::RngSeed => {
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
            }
            Opcode::RngNextI32 => {
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
            }
            Opcode::ClosureCall => {
                let has_dst = read_u8(&f.code, &mut cur).map_err(map_format_err)? != 0;
                if let Some(last) = operands.as_deref_mut().and_then(|ops| ops.last_mut()) {
                    last.writes_dst = has_dst;
                }
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
            }
            Opcode::LoadVar => {
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
            }
            Opcode::StoreVar => {
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
            }
            Opcode::QNot | Opcode::BoolNot | Opcode::QTruthNot => {
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
            }
            Opcode::LoadText => {
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
            }
            Opcode::ConcatText => {
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
            }
            Opcode::QAnd
            | Opcode::QOr
            | Opcode::QImpl
            | Opcode::QTruthAnd
            | Opcode::QTruthOr
            | Opcode::QTruthImpl
            | Opcode::BoolAnd
            | Opcode::BoolOr
            | Opcode::CmpEq
            | Opcode::CmpNe
            | Opcode::CmpI32Lt
            | Opcode::CmpI32Le
            | Opcode::CmpU32Lt
            | Opcode::CmpU32Le
            | Opcode::AddU32
            | Opcode::SubU32
            | Opcode::MulU32
            | Opcode::DivU32
            | Opcode::ModU32
            | Opcode::AddF64
            | Opcode::SubF64
            | Opcode::MulF64
            | Opcode::DivF64 => {
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
            }
            Opcode::Jmp => {
                let addr = read_u32_le(&f.code, &mut cur).map_err(map_format_err)? as usize;
                jumps.push(addr);
            }
            Opcode::JmpIf => {
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let addr = read_u32_le(&f.code, &mut cur).map_err(map_format_err)? as usize;
                jumps.push(addr);
            }
            Opcode::Call => {
                let has_dst = read_u8(&f.code, &mut cur).map_err(map_format_err)? != 0;
                if let Some(last) = operands.as_deref_mut().and_then(|ops| ops.last_mut()) {
                    last.writes_dst = has_dst;
                }
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let argc = read_u16_operand(&f.code, &mut cur, &mut operands)? as usize;
                for _ in 0..argc {
                    let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                }
            }
            Opcode::Assert => {
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
            }
            Opcode::GateRead => {
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
            }
            Opcode::GateWrite => {
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
            }
            Opcode::PulseEmit => {
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
            }
            Opcode::StateQuery => {
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
            }
            Opcode::StateUpdate => {
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
            }
            Opcode::EventPost => {
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
            }
            Opcode::ClockRead => {
                let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
            }
            Opcode::Ret => {
                let has_src = read_u8(&f.code, &mut cur).map_err(map_format_err)? != 0;
                if has_src {
                    let _ = read_u16_operand(&f.code, &mut cur, &mut operands)?;
                }
            }
        }
    }
    if cur != f.code.len() {
        return Err(RuntimeError::BadFormat(format!(
            "trailing bytes in '{}'",
            f.name
        )));
    }
    let instr_len = f.code.len().saturating_sub(f.instr_start);
    for ds in &f.debug_symbols {
        if ds.pc >= instr_len {
            return Err(RuntimeError::BadFormat(format!(
                "debug pc out of range in '{}': {}",
                f.name, ds.pc
            )));
        }
        // #1746 (FA-07-006): mirrors sm-verify's canonical admission check.
        // `starts` (built above, same instruction walk) already proves
        // which offsets are real instruction boundaries; range alone does
        // not rule out a pc landing inside a decoded operand's bytes.
        if !starts.contains(&ds.pc) {
            return Err(RuntimeError::BadFormat(format!(
                "debug pc not on an instruction boundary in '{}': {}",
                f.name, ds.pc
            )));
        }
    }
    for &addr in jumps.iter() {
        if addr >= instr_len {
            return Err(RuntimeError::BadFormat(format!(
                "jump out of range in '{}': {}",
                f.name, addr
            )));
        }
        if !starts.contains(&addr) {
            return Err(RuntimeError::BadFormat(format!(
                "jump to non-instruction boundary in '{}': {}",
                f.name, addr
            )));
        }
    }
    Ok(jumps)
}

fn validate_function_bytecode(f: &FunctionBytecode) -> Result<(), RuntimeError> {
    scan_function_bytecode(f, None).map(|_| ())
}

/// One instruction as seen by `scan_function_bytecode`: its frame-relative pc,
/// its opcode and every `u16` operand in encoding order (registers, symbol ids,
/// counts and other small immediates alike).
#[derive(Debug, Clone)]
struct InstrOperands {
    pc: usize,
    opcode: Option<Opcode>,
    u16s: Vec<u16>,
    /// False only for a `CALL` / `CLOSURE_CALL` whose `has_dst` flag is 0: its
    /// encoded `dst` field is not written, so liveness must not count it as a def.
    writes_dst: bool,
}

fn read_u16_operand(
    code: &[u8],
    cur: &mut usize,
    operands: &mut Option<&mut Vec<InstrOperands>>,
) -> Result<u16, RuntimeError> {
    let v = read_u16_le(code, cur).map_err(map_format_err)?;
    if let Some(last) = operands.as_deref_mut().and_then(|ops| ops.last_mut()) {
        last.u16s.push(v);
    }
    Ok(v)
}

trait VmHostBridge {
    fn gate_read(&mut self, device_id: u16, port: u16) -> Result<Value, RuntimeError>;
    fn gate_write(&mut self, device_id: u16, port: u16, value: Value) -> Result<(), RuntimeError>;
    fn pulse_emit(&mut self, signal: &str) -> Result<(), RuntimeError>;
    fn state_query(&mut self, key: &str) -> Result<Value, RuntimeError>;
    fn state_update(&mut self, key: &str, value: Value) -> Result<(), RuntimeError>;
    fn event_post(&mut self, signal: &str) -> Result<(), RuntimeError>;
    fn clock_read(&mut self) -> Result<Value, RuntimeError>;
    fn args_read(&mut self, _index: u32) -> Result<Value, RuntimeError> {
        Err(unavailable_host_call(HostCallId::ArgsRead))
    }
    fn args_read_with_charge(
        &mut self,
        index: u32,
        _charge_before: &mut dyn FnMut() -> Result<(), RuntimeError>,
    ) -> Result<Value, RuntimeError> {
        self.args_read(index)
    }
    fn stdin_read_text(&mut self) -> Result<Value, RuntimeError> {
        Err(unavailable_host_call(HostCallId::StdinReadText))
    }
    fn stdin_read_text_with_charge(
        &mut self,
        _charge_before: &mut dyn FnMut() -> Result<(), RuntimeError>,
    ) -> Result<Value, RuntimeError> {
        self.stdin_read_text()
    }
    fn stdout_write(&mut self, _text: &str) -> Result<(), RuntimeError> {
        Err(unavailable_host_call(HostCallId::StdoutWrite))
    }
    fn stdout_write_with_charge(
        &mut self,
        text: &str,
        _charge_before: &mut dyn FnMut() -> Result<(), RuntimeError>,
    ) -> Result<(), RuntimeError> {
        self.stdout_write(text)
    }
    fn stderr_write(&mut self, _text: &str) -> Result<(), RuntimeError> {
        Err(unavailable_host_call(HostCallId::StderrWrite))
    }
    fn stderr_write_with_charge(
        &mut self,
        text: &str,
        _charge_before: &mut dyn FnMut() -> Result<(), RuntimeError>,
    ) -> Result<(), RuntimeError> {
        self.stderr_write(text)
    }
    fn path_inspect(&mut self, _path: &str) -> Result<Value, RuntimeError> {
        Err(unavailable_host_call(HostCallId::PathInspect))
    }
    fn path_inspect_with_charge(
        &mut self,
        path: &str,
        _charge_before: &mut dyn FnMut() -> Result<(), RuntimeError>,
    ) -> Result<Value, RuntimeError> {
        self.path_inspect(path)
    }
    fn fs_read_text(&mut self, _path: &str) -> Result<Value, RuntimeError> {
        Err(unavailable_host_call(HostCallId::FsRead))
    }
    fn fs_read_text_with_charge(
        &mut self,
        path: &str,
        _charge_before: &mut dyn FnMut() -> Result<(), RuntimeError>,
    ) -> Result<Value, RuntimeError> {
        self.fs_read_text(path)
    }
    fn fs_write_text(&mut self, _path: &str, _text: &str) -> Result<(), RuntimeError> {
        Err(unavailable_host_call(HostCallId::FsWrite))
    }
    fn fs_write_text_with_charge(
        &mut self,
        path: &str,
        text: &str,
        _charge_before: &mut dyn FnMut() -> Result<(), RuntimeError>,
    ) -> Result<(), RuntimeError> {
        self.fs_write_text(path, text)
    }
    fn time_duration_millis(&mut self) -> Result<Value, RuntimeError> {
        Err(unavailable_host_call(HostCallId::TimeDuration))
    }
    fn time_duration_millis_with_charge(
        &mut self,
        _charge_before: &mut dyn FnMut() -> Result<(), RuntimeError>,
    ) -> Result<Value, RuntimeError> {
        self.time_duration_millis()
    }
}

fn unavailable_host_call(call: HostCallId) -> RuntimeError {
    RuntimeError::HostAbi(AbiError::new(
        call,
        AbiFailureKind::Unavailable,
        "host boundary does not provide this application operation",
    ))
}

/// #1769 (FA-09-001): the host of every public no-host execution route. A
/// caller that supplied no host boundary gave the VM no authority to invent
/// host semantics, so each host/effect operation fails closed with its exact
/// `HostCallId` instead of returning a synthetic value or a no-op success.
struct UnavailableVmHost;

impl VmHostBridge for UnavailableVmHost {
    fn gate_read(&mut self, _device_id: u16, _port: u16) -> Result<Value, RuntimeError> {
        Err(unavailable_host_call(HostCallId::GateRead))
    }

    fn gate_write(
        &mut self,
        _device_id: u16,
        _port: u16,
        _value: Value,
    ) -> Result<(), RuntimeError> {
        Err(unavailable_host_call(HostCallId::GateWrite))
    }

    fn pulse_emit(&mut self, _signal: &str) -> Result<(), RuntimeError> {
        Err(unavailable_host_call(HostCallId::PulseEmit))
    }

    fn state_query(&mut self, _key: &str) -> Result<Value, RuntimeError> {
        Err(unavailable_host_call(HostCallId::StateQuery))
    }

    fn state_update(&mut self, _key: &str, _value: Value) -> Result<(), RuntimeError> {
        Err(unavailable_host_call(HostCallId::StateUpdate))
    }

    fn event_post(&mut self, _signal: &str) -> Result<(), RuntimeError> {
        Err(unavailable_host_call(HostCallId::EventPost))
    }

    fn clock_read(&mut self) -> Result<Value, RuntimeError> {
        Err(unavailable_host_call(HostCallId::ClockRead))
    }
}

struct PrometheusVmHost<'a, H: PrometheusHostAbi, C: CapabilityChecker> {
    host: &'a mut H,
    capabilities: &'a C,
}

impl<'a, H: PrometheusHostAbi, C: CapabilityChecker> VmHostBridge for PrometheusVmHost<'a, H, C> {
    fn gate_read(&mut self, device_id: u16, port: u16) -> Result<Value, RuntimeError> {
        self.capabilities
            .require_call(HostCallId::GateRead)
            .map_err(RuntimeError::CapabilityDenied)?;
        let raw = self
            .host
            .gate_read(device_id, port)
            .map_err(RuntimeError::HostAbi)?;
        Ok(value_from_abi(raw))
    }

    fn gate_write(&mut self, device_id: u16, port: u16, value: Value) -> Result<(), RuntimeError> {
        self.capabilities
            .require_call(HostCallId::GateWrite)
            .map_err(RuntimeError::CapabilityDenied)?;
        self.host
            .gate_write(device_id, port, value_to_abi(value)?)
            .map_err(RuntimeError::HostAbi)
    }

    fn pulse_emit(&mut self, signal: &str) -> Result<(), RuntimeError> {
        self.capabilities
            .require_call(HostCallId::PulseEmit)
            .map_err(RuntimeError::CapabilityDenied)?;
        self.host.pulse_emit(signal).map_err(RuntimeError::HostAbi)
    }

    fn state_query(&mut self, key: &str) -> Result<Value, RuntimeError> {
        self.capabilities
            .require_call(HostCallId::StateQuery)
            .map_err(RuntimeError::CapabilityDenied)?;
        let raw = self.host.state_query(key).map_err(RuntimeError::HostAbi)?;
        Ok(value_from_abi(raw))
    }

    fn state_update(&mut self, key: &str, value: Value) -> Result<(), RuntimeError> {
        self.capabilities
            .require_call(HostCallId::StateUpdate)
            .map_err(RuntimeError::CapabilityDenied)?;
        self.host
            .state_update(key, value_to_abi(value)?)
            .map_err(RuntimeError::HostAbi)
    }

    fn event_post(&mut self, signal: &str) -> Result<(), RuntimeError> {
        self.capabilities
            .require_call(HostCallId::EventPost)
            .map_err(RuntimeError::CapabilityDenied)?;
        self.host.event_post(signal).map_err(RuntimeError::HostAbi)
    }

    fn clock_read(&mut self) -> Result<Value, RuntimeError> {
        self.capabilities
            .require_call(HostCallId::ClockRead)
            .map_err(RuntimeError::CapabilityDenied)?;
        self.host
            .clock_read()
            .map(Value::U32)
            .map_err(RuntimeError::HostAbi)
    }
}

struct ApplicationVmHost<'a, H: ApplicationHostAbi, C: CapabilityChecker> {
    host: &'a mut H,
    capabilities: &'a C,
    observed: bool,
    quotas: RuntimeQuotas,
    effect_calls: usize,
}

impl<'a, H: ApplicationHostAbi, C: CapabilityChecker> ApplicationVmHost<'a, H, C> {
    fn require(&self, call: HostCallId) -> Result<(), RuntimeError> {
        self.capabilities
            .require_call(call)
            .map_err(RuntimeError::CapabilityDenied)
    }

    fn require_observation(&self, call: HostCallId) -> Result<(), RuntimeError> {
        if self.observed {
            Ok(())
        } else {
            Err(RuntimeError::HostAbi(AbiError::new(
                call,
                AbiFailureKind::InvalidInput,
                "application writes require a preceding successful host observation",
            )))
        }
    }

    /// Charges one effect-call quota unit for an application host operation that
    /// already passed its capability check. Must run after `require`/`require_observation`
    /// and before the actual host dispatch, so quota exhaustion blocks the effect itself.
    ///
    /// #1900 (FA-08-011): reuses the shared `charge_counter` primitive - the
    /// application-builtin boundary's own `EffectCalls` counter, independent
    /// of the free-function `bump_effect_calls(vm)` used by Gate/Pulse/
    /// State/Event/Clock opcodes, but charging the identical `QuotaKind`.
    /// Both must share one arithmetic authority; this was the sibling
    /// unchecked increment discovered while repairing the other.
    #[cfg(test)]
    fn bump_effect_calls(&mut self) -> Result<(), RuntimeError> {
        self.effect_calls = charge_counter(
            self.effect_calls,
            self.quotas.max_effect_calls,
            QuotaKind::EffectCalls,
        )?;
        Ok(())
    }

    fn admit_app_call(
        &mut self,
        call: HostCallId,
        needs_obs: bool,
        charge_before: &mut dyn FnMut() -> Result<(), RuntimeError>,
    ) -> Result<(), RuntimeError> {
        self.require(call)?;
        if needs_obs {
            self.require_observation(call)?;
        }
        let next_calls = charge_counter(
            self.effect_calls,
            self.quotas.max_effect_calls,
            QuotaKind::EffectCalls,
        )?;
        charge_before()?;
        self.effect_calls = next_calls;
        Ok(())
    }
}

impl<'a, H: ApplicationHostAbi, C: CapabilityChecker> VmHostBridge for ApplicationVmHost<'a, H, C> {
    fn gate_read(&mut self, _device_id: u16, _port: u16) -> Result<Value, RuntimeError> {
        Err(unavailable_host_call(HostCallId::GateRead))
    }

    fn gate_write(
        &mut self,
        _device_id: u16,
        _port: u16,
        _value: Value,
    ) -> Result<(), RuntimeError> {
        Err(unavailable_host_call(HostCallId::GateWrite))
    }

    fn pulse_emit(&mut self, _signal: &str) -> Result<(), RuntimeError> {
        Err(unavailable_host_call(HostCallId::PulseEmit))
    }

    fn state_query(&mut self, _key: &str) -> Result<Value, RuntimeError> {
        Err(unavailable_host_call(HostCallId::StateQuery))
    }

    fn state_update(&mut self, _key: &str, _value: Value) -> Result<(), RuntimeError> {
        Err(unavailable_host_call(HostCallId::StateUpdate))
    }

    fn event_post(&mut self, _signal: &str) -> Result<(), RuntimeError> {
        Err(unavailable_host_call(HostCallId::EventPost))
    }

    fn clock_read(&mut self) -> Result<Value, RuntimeError> {
        Err(unavailable_host_call(HostCallId::ClockRead))
    }

    fn args_read(&mut self, index: u32) -> Result<Value, RuntimeError> {
        self.args_read_with_charge(index, &mut || Ok(()))
    }

    fn args_read_with_charge(
        &mut self,
        index: u32,
        charge_before: &mut dyn FnMut() -> Result<(), RuntimeError>,
    ) -> Result<Value, RuntimeError> {
        self.admit_app_call(HostCallId::ArgsRead, false, charge_before)?;
        let value = self.host.args_read(index).map_err(RuntimeError::HostAbi)?;
        self.observed = true;
        Ok(Value::Text(value))
    }

    fn stdin_read_text(&mut self) -> Result<Value, RuntimeError> {
        self.stdin_read_text_with_charge(&mut || Ok(()))
    }

    fn stdin_read_text_with_charge(
        &mut self,
        charge_before: &mut dyn FnMut() -> Result<(), RuntimeError>,
    ) -> Result<Value, RuntimeError> {
        self.admit_app_call(HostCallId::StdinReadText, false, charge_before)?;
        let value = self.host.stdin_read_text().map_err(RuntimeError::HostAbi)?;
        self.observed = true;
        Ok(Value::Text(value))
    }

    fn stdout_write(&mut self, text: &str) -> Result<(), RuntimeError> {
        self.stdout_write_with_charge(text, &mut || Ok(()))
    }

    fn stdout_write_with_charge(
        &mut self,
        text: &str,
        charge_before: &mut dyn FnMut() -> Result<(), RuntimeError>,
    ) -> Result<(), RuntimeError> {
        self.admit_app_call(HostCallId::StdoutWrite, true, charge_before)?;
        self.host.stdout_write(text).map_err(RuntimeError::HostAbi)
    }

    fn stderr_write(&mut self, text: &str) -> Result<(), RuntimeError> {
        self.stderr_write_with_charge(text, &mut || Ok(()))
    }

    fn stderr_write_with_charge(
        &mut self,
        text: &str,
        charge_before: &mut dyn FnMut() -> Result<(), RuntimeError>,
    ) -> Result<(), RuntimeError> {
        self.admit_app_call(HostCallId::StderrWrite, true, charge_before)?;
        self.host.stderr_write(text).map_err(RuntimeError::HostAbi)
    }

    fn path_inspect(&mut self, path: &str) -> Result<Value, RuntimeError> {
        self.path_inspect_with_charge(path, &mut || Ok(()))
    }

    fn path_inspect_with_charge(
        &mut self,
        path: &str,
        charge_before: &mut dyn FnMut() -> Result<(), RuntimeError>,
    ) -> Result<Value, RuntimeError> {
        self.admit_app_call(HostCallId::PathInspect, false, charge_before)?;
        let value = self
            .host
            .path_inspect(path)
            .map_err(RuntimeError::HostAbi)?;
        self.observed = true;
        Ok(Value::Bool(value))
    }

    fn fs_read_text(&mut self, path: &str) -> Result<Value, RuntimeError> {
        self.fs_read_text_with_charge(path, &mut || Ok(()))
    }

    fn fs_read_text_with_charge(
        &mut self,
        path: &str,
        charge_before: &mut dyn FnMut() -> Result<(), RuntimeError>,
    ) -> Result<Value, RuntimeError> {
        self.admit_app_call(HostCallId::FsRead, false, charge_before)?;
        let value = self
            .host
            .fs_read_text(path)
            .map_err(RuntimeError::HostAbi)?;
        self.observed = true;
        Ok(Value::Text(value))
    }

    fn fs_write_text(&mut self, path: &str, text: &str) -> Result<(), RuntimeError> {
        self.fs_write_text_with_charge(path, text, &mut || Ok(()))
    }

    fn fs_write_text_with_charge(
        &mut self,
        path: &str,
        text: &str,
        charge_before: &mut dyn FnMut() -> Result<(), RuntimeError>,
    ) -> Result<(), RuntimeError> {
        self.admit_app_call(HostCallId::FsWrite, true, charge_before)?;
        self.host
            .fs_write_text(path, text)
            .map_err(RuntimeError::HostAbi)
    }

    fn time_duration_millis(&mut self) -> Result<Value, RuntimeError> {
        self.time_duration_millis_with_charge(&mut || Ok(()))
    }

    fn time_duration_millis_with_charge(
        &mut self,
        charge_before: &mut dyn FnMut() -> Result<(), RuntimeError>,
    ) -> Result<Value, RuntimeError> {
        self.admit_app_call(HostCallId::TimeDuration, false, charge_before)?;
        let value = self
            .host
            .time_duration_millis()
            .map_err(RuntimeError::HostAbi)?;
        self.observed = true;
        Ok(Value::U32(value))
    }
}

fn exec_loop<'a, H: VmHostBridge>(
    vm: &mut VM,
    host: &mut H,
    observation: &mut HelloObservationRuntime<'a>,
) -> Result<Value, RuntimeError> {
    let mut profile = NoopOpcodeProfile;
    exec_loop_with_profile(vm, host, observation, &mut profile)
}

fn exec_loop_with_profile<'a, H, P>(
    vm: &mut VM,
    host: &mut H,
    observation: &mut HelloObservationRuntime<'a>,
    profile: &mut P,
) -> Result<Value, RuntimeError>
where
    H: VmHostBridge,
    P: OpcodeProfileSink,
{
    // SHF-RF Z2 (#2037): split the VM into a shared borrow of its function
    // table and an exclusive view of the remaining execution state. The table
    // stays owned by the VM and in place for the whole session (no clone, no
    // move); the loop reads the current function by reference instead of
    // deep-cloning its `FunctionBytecode` on every instruction.
    let (functions, mut state) = split_vm(vm);
    let plan = ConsumptionPlan::build(functions);
    let result = exec_loop_on(&mut state, functions, &plan, host, observation, profile);
    // Terminal failures do not expose frames to public callers. Release
    // the retained frame-owned values here, without changing the error or
    // the execution counters. This is not a recovery/resume path.
    if result.is_err() {
        while let Some(frame) = state.callstack.pop() {
            retire_frame(frame);
        }
    }
    result
}

/// SHF-RF Z2 (#2037): the mutable execution state of a `VM`, without its
/// function table.
///
/// Built only by `split_vm`, which destructures the `VM` so that
/// `VM.functions` is borrowed shared while these fields are borrowed
/// exclusively. Code holding an `ExecState` therefore has no path to
/// `VM.functions`, and the borrow checker rejects any mutation of the table
/// for as long as the shared borrow handed out next to it is alive.
struct ExecState<'vm> {
    callstack: &'vm mut Vec<Frame>,
    config: &'vm ExecutionConfig,
    effect_calls: &'vm mut usize,
    steps: &'vm mut usize,
    calls: &'vm mut usize,
    peak_frames: &'vm mut usize,
    // Read only by the test-build terminal observation in the `Ret` arm; kept
    // so the split stays exhaustive over `VM`'s fields.
    #[cfg_attr(not(test), allow(dead_code))]
    symbols: &'vm RuntimeSymbolTable,
    prng_state: &'vm mut u64,
    arg_governor: &'vm mut Option<crate::arg_policy::AdaptiveGovernor>,
}

/// Splits a `VM` into its immutable function table and its mutable execution
/// state. The destructuring pattern is exhaustive, so adding a field to `VM`
/// fails to compile here until the field is assigned to one side.
fn split_vm(vm: &mut VM) -> (&HashMap<String, FunctionBytecode>, ExecState<'_>) {
    let VM {
        functions,
        callstack,
        config,
        effect_calls,
        steps,
        calls,
        peak_frames,
        symbols,
        prng_state,
        arg_governor,
    } = vm;
    (
        functions,
        ExecState {
            callstack,
            config,
            effect_calls,
            steps,
            calls,
            peak_frames,
            symbols,
            prng_state,
            arg_governor,
        },
    )
}

fn adaptive_charge(
    vm: &mut ExecState<'_>,
    resource: crate::arg_policy::ArgResource,
    kind: QuotaKind,
    amount: u64,
) -> Result<bool, RuntimeError> {
    let Some(governor) = vm.arg_governor.as_mut() else {
        return Ok(false);
    };
    let used_before = governor.used(resource);
    match governor.charge(resource, amount) {
        Ok(_) => Ok(true),
        Err(crate::arg_policy::AdaptiveError::Exhausted)
        | Err(crate::arg_policy::AdaptiveError::Overflow) => {
            let used = used_before.saturating_add(amount).min(usize::MAX as u64) as usize;
            let limit = governor.budget(resource).min(usize::MAX as u64) as usize;
            Err(RuntimeError::QuotaExceeded(QuotaExceeded {
                kind,
                limit,
                used,
            }))
        }
    }
}

/// The dispatch loop. `vm` is the split execution state and `functions` the
/// shared borrow of the VM's own function table (see `split_vm`).
fn exec_loop_on<'a, H, P>(
    vm: &mut ExecState<'_>,
    functions: &HashMap<String, FunctionBytecode>,
    plan: &ConsumptionPlan,
    host: &mut H,
    observation: &mut HelloObservationRuntime<'a>,
    profile: &mut P,
) -> Result<Value, RuntimeError>
where
    H: VmHostBridge,
    P: OpcodeProfileSink,
{
    // SEP-W5 / GAP-04: the function of the top frame is resolved once and
    // reused while the top frame's function name is unchanged (checked by
    // string equality every instruction), instead of cloning the name and
    // hashing it per instruction. Charging and semantics are unchanged.
    #[allow(clippy::type_complexity)]
    let mut cached: Option<(&FunctionBytecode, Option<&HashMap<usize, Vec<u16>>>)> = None;
    loop {
        let Some(frame_idx) = vm.callstack.len().checked_sub(1) else {
            return Ok(Value::Unit);
        };
        let (f, dead_map) = match cached {
            Some((f, dead_map)) if f.name == vm.callstack[frame_idx].func => (f, dead_map),
            _ => {
                let f = functions
                    .get(vm.callstack[frame_idx].func.as_str())
                    .ok_or_else(|| {
                        RuntimeError::UnknownFunction(vm.callstack[frame_idx].func.clone())
                    })?;
                let dead_map = plan.dead_operands_for(&f.name);
                cached = Some((f, dead_map));
                (f, dead_map)
            }
        };
        let func_name: &str = f.name.as_str();
        let pc = vm.callstack[frame_idx].pc;
        let instr_rel_len = f.code.len().saturating_sub(f.instr_start);
        if pc >= instr_rel_len {
            return Err(RuntimeError::BadFormat(format!(
                "pc out of range in '{}': {}",
                func_name, pc
            )));
        }
        let mut cur = f.instr_start + pc;
        let opcode = Opcode::from_byte(read_u8(&f.code, &mut cur).map_err(map_format_err)?)
            .map_err(map_format_err)?;
        // #1759: charge for dispatch immediately after a
        // successful opcode decode, before profiling (non-authoritative),
        // the write-execution-site check, and this opcode's own semantic
        // body. A failed decode above never reaches this line, so a
        // malformed opcode byte charges no Step. No refund on a later
        // failure within this same dispatch - see
        // ssf08_1759_steps_calls_contract_decision.md §2-§3.
        charge_steps(vm, 1)?;
        profile.record_opcode(opcode);
        // #1891 Checkpoint W2F: check every Write path attached to this
        // exact PC against the frame's currently active borrows BEFORE the
        // instruction below commits any effect - covers both StoreVar and
        // MakeRecord uniformly (see `WriteExecutionSite`'s own doc comment
        // for why the VM never needs to know which opcode class `pc`
        // belongs to). Reads `active_borrowed_paths` as it stood before this
        // instruction, so a Borrow this same StoreVar is about to activate
        // (`pending_site_borrows`, checked further below only after the
        // write commits) cannot retroactively conflict with the write that
        // introduced it.
        check_write_execution_site(f, pc, &vm.callstack[frame_idx].active_borrowed_paths)?;
        let next_pc: usize;

        match opcode {
            Opcode::LoadQ => {
                let dst = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let q = match read_u8(&f.code, &mut cur).map_err(map_format_err)? {
                    0 => QuadVal::N,
                    1 => QuadVal::F,
                    2 => QuadVal::T,
                    3 => QuadVal::S,
                    v => {
                        return Err(RuntimeError::BadFormat(format!(
                            "invalid quad literal {}",
                            v
                        )))
                    }
                };
                set_reg(vm, frame_idx, dst, Value::Quad(q))?;
                next_pc = cur - f.instr_start;
            }
            Opcode::LoadBool => {
                let dst = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let b = read_u8(&f.code, &mut cur).map_err(map_format_err)? != 0;
                set_reg(vm, frame_idx, dst, Value::Bool(b))?;
                next_pc = cur - f.instr_start;
            }
            Opcode::LoadI32 => {
                let dst = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let v = read_i32_le(&f.code, &mut cur).map_err(map_format_err)?;
                set_reg(vm, frame_idx, dst, Value::I32(v))?;
                next_pc = cur - f.instr_start;
            }
            Opcode::AddI32 => {
                let dst = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let lhs = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let rhs = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let l = as_i32(get_reg(vm, frame_idx, lhs)?)?;
                let r = as_i32(get_reg(vm, frame_idx, rhs)?)?;
                let out = l.wrapping_add(r);
                set_reg(vm, frame_idx, dst, Value::I32(out))?;
                next_pc = cur - f.instr_start;
            }
            Opcode::SubI32 => {
                let dst = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let lhs = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let rhs = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let l = as_i32(get_reg(vm, frame_idx, lhs)?)?;
                let r = as_i32(get_reg(vm, frame_idx, rhs)?)?;
                let out = l.wrapping_sub(r);
                set_reg(vm, frame_idx, dst, Value::I32(out))?;
                next_pc = cur - f.instr_start;
            }
            Opcode::MulI32 => {
                let dst = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let lhs = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let rhs = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let l = as_i32(get_reg(vm, frame_idx, lhs)?)?;
                let r = as_i32(get_reg(vm, frame_idx, rhs)?)?;
                let out = l.wrapping_mul(r);
                set_reg(vm, frame_idx, dst, Value::I32(out))?;
                next_pc = cur - f.instr_start;
            }
            Opcode::DivI32 => {
                let dst = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let lhs = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let rhs = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let l = as_i32(get_reg(vm, frame_idx, lhs)?)?;
                let r = as_i32(get_reg(vm, frame_idx, rhs)?)?;
                let out = i32_div_raw(l, r)?;
                set_reg(vm, frame_idx, dst, Value::I32(out))?;
                next_pc = cur - f.instr_start;
            }
            Opcode::ModI32 => {
                let dst = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let lhs = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let rhs = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let l = as_i32(get_reg(vm, frame_idx, lhs)?)?;
                let r = as_i32(get_reg(vm, frame_idx, rhs)?)?;
                let out = i32_mod_raw(l, r)?;
                set_reg(vm, frame_idx, dst, Value::I32(out))?;
                next_pc = cur - f.instr_start;
            }
            Opcode::LoadU32 => {
                let dst = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let v = read_u32_le(&f.code, &mut cur).map_err(map_format_err)?;
                set_reg(vm, frame_idx, dst, Value::U32(v))?;
                next_pc = cur - f.instr_start;
            }
            Opcode::LoadF64 => {
                let dst = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let v = read_f64_le(&f.code, &mut cur).map_err(map_format_err)?;
                set_reg(vm, frame_idx, dst, Value::F64(v))?;
                next_pc = cur - f.instr_start;
            }
            Opcode::LoadFx => {
                let dst = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let v = read_i32_le(&f.code, &mut cur).map_err(map_format_err)?;
                set_reg(vm, frame_idx, dst, Value::Fx(v))?;
                next_pc = cur - f.instr_start;
            }
            Opcode::LoadText => {
                let dst = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let sid = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let value = decode_text_literal(lookup_str(f, sid)?);
                set_reg(vm, frame_idx, dst, Value::Text(value))?;
                next_pc = cur - f.instr_start;
            }
            Opcode::ConcatText => {
                let dst = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let lhs = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let rhs = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let lhs_len = match get_reg_ref(vm, frame_idx, lhs)? {
                    Value::Text(s) => s.len(),
                    _ => {
                        return Err(RuntimeError::TypeMismatchRuntime(
                            "expected text".to_string(),
                        ))
                    }
                };
                let rhs_len = match get_reg_ref(vm, frame_idx, rhs)? {
                    Value::Text(s) => s.len(),
                    _ => {
                        return Err(RuntimeError::TypeMismatchRuntime(
                            "expected text".to_string(),
                        ))
                    }
                };
                charge_materialization_work(vm, lhs_len, rhs_len)?;
                let mut out = String::with_capacity(lhs_len + rhs_len);
                if let Value::Text(s) = get_reg_ref(vm, frame_idx, lhs)? {
                    out.push_str(s);
                }
                if let Value::Text(s) = get_reg_ref(vm, frame_idx, rhs)? {
                    out.push_str(s);
                }
                set_reg(vm, frame_idx, dst, Value::Text(out))?;
                next_pc = cur - f.instr_start;
            }
            Opcode::MakeSequence => {
                let dst = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let count = read_u16_le(&f.code, &mut cur).map_err(map_format_err)? as usize;
                let dead_ops = plan.dead_operands_at(func_name, pc);
                let mut srcs = Vec::with_capacity(count);
                for _ in 0..count {
                    srcs.push(read_u16_le(&f.code, &mut cur).map_err(map_format_err)?);
                }
                charge_materialization_work(vm, count, 0)?;
                let items = collect_register_values(vm, frame_idx, &srcs, dead_ops)?;
                set_reg(vm, frame_idx, dst, Value::Sequence(Arc::new(items)))?;
                next_pc = cur - f.instr_start;
            }
            Opcode::MakeClosure => {
                let dst = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let sid = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let count = read_u16_le(&f.code, &mut cur).map_err(map_format_err)? as usize;
                let function_name = lookup_str(f, sid)?.to_string();
                let dead_ops = plan.dead_operands_at(func_name, pc);
                let mut srcs = Vec::with_capacity(count);
                for _ in 0..count {
                    srcs.push(read_u16_le(&f.code, &mut cur).map_err(map_format_err)?);
                }
                let captures = collect_register_values(vm, frame_idx, &srcs, dead_ops)?;
                set_reg(
                    vm,
                    frame_idx,
                    dst,
                    Value::Closure(ClosureValue {
                        function_name,
                        captures,
                    }),
                )?;
                next_pc = cur - f.instr_start;
            }
            Opcode::MakeTuple => {
                let dst = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let count = read_u16_le(&f.code, &mut cur).map_err(map_format_err)? as usize;
                let dead_ops = plan.dead_operands_at(func_name, pc);
                let mut srcs = Vec::with_capacity(count);
                for _ in 0..count {
                    srcs.push(read_u16_le(&f.code, &mut cur).map_err(map_format_err)?);
                }
                let items = collect_register_values(vm, frame_idx, &srcs, dead_ops)?;
                set_reg(vm, frame_idx, dst, Value::Tuple(items))?;
                next_pc = cur - f.instr_start;
            }
            Opcode::MakeRecord => {
                let dst = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let sid = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let count = read_u16_le(&f.code, &mut cur).map_err(map_format_err)? as usize;
                let type_name = lookup_str(f, sid)?.to_string();
                let dead_ops = plan.dead_operands_at(func_name, pc);
                let mut srcs = Vec::with_capacity(count);
                for _ in 0..count {
                    srcs.push(read_u16_le(&f.code, &mut cur).map_err(map_format_err)?);
                }
                let slots = collect_register_values(vm, frame_idx, &srcs, dead_ops)?;
                set_reg(
                    vm,
                    frame_idx,
                    dst,
                    Value::Record(RecordCarrier { type_name, slots }),
                )?;
                next_pc = cur - f.instr_start;
            }
            Opcode::MakeAdt => {
                let dst = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let sid = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let variant_sid = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let tag = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let count = read_u16_le(&f.code, &mut cur).map_err(map_format_err)? as usize;
                let type_name = lookup_str(f, sid)?.to_string();
                let variant_name = lookup_str(f, variant_sid)?.to_string();
                let dead_ops = plan.dead_operands_at(func_name, pc);
                let mut srcs = Vec::with_capacity(count);
                for _ in 0..count {
                    srcs.push(read_u16_le(&f.code, &mut cur).map_err(map_format_err)?);
                }
                let payload = collect_register_values(vm, frame_idx, &srcs, dead_ops)?;
                set_reg(
                    vm,
                    frame_idx,
                    dst,
                    Value::Adt(AdtCarrier {
                        type_name,
                        variant_name,
                        tag,
                        payload,
                    }),
                )?;
                next_pc = cur - f.instr_start;
            }
            Opcode::AdtTag => {
                let dst = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let src = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let sid = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let expected_name = lookup_str(f, sid)?.to_string();
                let adt = get_reg_ref(vm, frame_idx, src)?;
                let Value::Adt(adt) = adt else {
                    return Err(RuntimeError::TypeMismatchRuntime(
                        "ADT_TAG source must be enum".to_string(),
                    ));
                };
                if adt.type_name != expected_name {
                    return Err(RuntimeError::TypeMismatchRuntime(format!(
                        "ADT_TAG expected enum '{}', got '{}'",
                        expected_name, adt.type_name
                    )));
                }
                set_reg(vm, frame_idx, dst, Value::I32(i32::from(adt.tag)))?;
                next_pc = cur - f.instr_start;
            }
            Opcode::AdtGet => {
                let dst = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let src = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let sid = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let index = read_u16_le(&f.code, &mut cur).map_err(map_format_err)? as usize;
                let expected_name = lookup_str(f, sid)?.to_string();
                let adt = get_reg_ref(vm, frame_idx, src)?;
                let Value::Adt(adt) = adt else {
                    return Err(RuntimeError::TypeMismatchRuntime(
                        "ADT_GET source must be enum".to_string(),
                    ));
                };
                if adt.type_name != expected_name {
                    return Err(RuntimeError::TypeMismatchRuntime(format!(
                        "ADT_GET expected enum '{}', got '{}'",
                        expected_name, adt.type_name
                    )));
                }
                let item = adt.payload.get(index).map(clone_vm_value).ok_or_else(|| {
                    RuntimeError::BadFormat(format!("adt-get index out of bounds: {}", index))
                })?;
                set_reg(vm, frame_idx, dst, item)?;
                next_pc = cur - f.instr_start;
            }
            Opcode::RecordGet => {
                let dst = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let src = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let sid = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let index = read_u16_le(&f.code, &mut cur).map_err(map_format_err)? as usize;
                let expected_name = lookup_str(f, sid)?.to_string();

                // Always validate the actual source register first (zero-clone borrow) to preserve error precedence
                {
                    let src_val = get_reg_ref(vm, frame_idx, src)?;
                    let Value::Record(src_record) = src_val else {
                        return Err(RuntimeError::TypeMismatchRuntime(
                            "RECORD_GET source must be record".to_string(),
                        ));
                    };
                    if src_record.type_name != expected_name {
                        return Err(RuntimeError::TypeMismatchRuntime(format!(
                            "RECORD_GET expected record '{}', got '{}'",
                            expected_name, src_record.type_name
                        )));
                    }
                    if index >= src_record.slots.len() {
                        return Err(RuntimeError::BadFormat(format!(
                            "record-get index out of bounds: {}",
                            index
                        )));
                    }
                }

                // SHF-P2 / E2 / WP-P1-02B: move the consumed field out of the local's
                // owned RecordCarrier and clear the same slot in statically proven
                // allowed snapshot registers. Each local and register owns its own
                // RecordCarrier by value; shared storage exists only inside COW field
                // buffers (e.g. Value::Sequence(Arc<Vec<Value>>)). Any other local or
                // unproven register (whether an unrelated record of the same type or an
                // actual alias) retains its own RecordCarrier and Arc handle untouched,
                // so Arc::make_mut still clones automatically whenever truly aliased.
                let mut moved_item = None;
                if let Some(site) = plan.field_move_at(func_name, pc) {
                    if site.field_idx == index {
                        let frame = &mut vm.callstack[frame_idx];
                        let local_matches = match frame.locals.get(&site.local_symbol) {
                            Some(Value::Record(r)) => {
                                r.type_name == expected_name && index < r.slots.len()
                            }
                            _ => false,
                        };
                        if local_matches {
                            if let Some(Value::Record(rec)) =
                                frame.locals.get_mut(&site.local_symbol)
                            {
                                moved_item =
                                    Some(std::mem::replace(&mut rec.slots[index], Value::Unit));
                            }
                            // Also clear this consumed field slot in any live registers holding the snapshot
                            // (such as earlier base record registers). This drops their reference to the buffer.
                            for &r_idx in &site.allowed_registers {
                                let r_idx = r_idx as usize;
                                if let Some(RegisterSlot::Value(Value::Record(r))) =
                                    frame.regs.get_mut(r_idx)
                                {
                                    if r.type_name == expected_name && index < r.slots.len() {
                                        retire_value(std::mem::replace(
                                            &mut r.slots[index],
                                            Value::Unit,
                                        ));
                                    }
                                }
                            }
                            #[cfg(test)]
                            vm_test_record_e2_move();
                        } else {
                            #[cfg(test)]
                            vm_test_record_e2_fallback();
                        }
                    }
                }

                let item = match moved_item {
                    Some(v) => v,
                    None => {
                        let Value::Record(src_record) = get_reg_ref(vm, frame_idx, src)? else {
                            unreachable!("RECORD_GET source validated above");
                        };
                        clone_vm_value(&src_record.slots[index])
                    }
                };
                set_reg(vm, frame_idx, dst, item)?;
                next_pc = cur - f.instr_start;
            }
            Opcode::TupleGet => {
                let dst = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let src = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let index = read_u16_le(&f.code, &mut cur).map_err(map_format_err)? as usize;
                let tuple = get_reg_ref(vm, frame_idx, src)?;
                let Value::Tuple(items) = tuple else {
                    return Err(RuntimeError::TypeMismatchRuntime(
                        "TUPLE_GET source must be tuple".to_string(),
                    ));
                };
                let item = items.get(index).map(clone_vm_value).ok_or_else(|| {
                    RuntimeError::BadFormat(format!("tuple-get index out of bounds: {}", index))
                })?;
                set_reg(vm, frame_idx, dst, item)?;
                next_pc = cur - f.instr_start;
            }
            Opcode::SequenceGet => {
                let dst = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let src = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let index_reg = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let sequence = get_reg_ref(vm, frame_idx, src)?;
                let Value::Sequence(items) = sequence else {
                    return Err(RuntimeError::TypeMismatchRuntime(
                        "SEQUENCE_GET source must be sequence".to_string(),
                    ));
                };
                let index = as_i32(get_reg(vm, frame_idx, index_reg)?)?;
                if index < 0 {
                    return Err(RuntimeError::TypeMismatchRuntime(format!(
                        "SEQUENCE_GET index must be non-negative: {} (length {})",
                        index,
                        items.len()
                    )));
                }
                let item = items
                    .get(index as usize)
                    .map(clone_vm_value)
                    .ok_or_else(|| {
                        RuntimeError::TypeMismatchRuntime(format!(
                            "SEQUENCE_GET index out of bounds: {} (length {})",
                            index,
                            items.len()
                        ))
                    })?;
                set_reg(vm, frame_idx, dst, item)?;
                next_pc = cur - f.instr_start;
            }
            Opcode::SequenceLen => {
                let dst = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let src = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let sequence = get_reg_ref(vm, frame_idx, src)?;
                let Value::Sequence(items) = sequence else {
                    return Err(RuntimeError::TypeMismatchRuntime(
                        "SEQUENCE_LEN source must be sequence".to_string(),
                    ));
                };
                let len = i32::try_from(items.len()).map_err(|_| {
                    RuntimeError::BadFormat("SEQUENCE_LEN exceeds i32 range".to_string())
                })?;
                set_reg(vm, frame_idx, dst, Value::I32(len))?;
                next_pc = cur - f.instr_start;
            }
            Opcode::SequenceIsEmpty => {
                let dst = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let src = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let sequence = get_reg_ref(vm, frame_idx, src)?;
                let Value::Sequence(items) = sequence else {
                    return Err(RuntimeError::TypeMismatchRuntime(
                        "SEQUENCE_IS_EMPTY source must be sequence".to_string(),
                    ));
                };
                set_reg(vm, frame_idx, dst, Value::Bool(items.is_empty()))?;
                next_pc = cur - f.instr_start;
            }
            Opcode::SequenceContains => {
                let dst = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let seq_reg = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let val_reg = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let sequence = get_reg_ref(vm, frame_idx, seq_reg)?;
                let Value::Sequence(items) = sequence else {
                    return Err(RuntimeError::TypeMismatchRuntime(
                        "SEQUENCE_CONTAINS first argument must be sequence".to_string(),
                    ));
                };
                let search = get_reg_ref(vm, frame_idx, val_reg)?;
                let found = sequence_membership(items, search)?;
                set_reg(vm, frame_idx, dst, Value::Bool(found))?;
                next_pc = cur - f.instr_start;
            }
            Opcode::SequencePush => {
                let dst = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let seq_reg = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let val_reg = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                if !matches!(get_reg_ref(vm, frame_idx, seq_reg)?, Value::Sequence(_)) {
                    return Err(RuntimeError::TypeMismatchRuntime(
                        "SEQUENCE_PUSH first argument must be sequence".to_string(),
                    ));
                }
                // Model D (OD-03): charge 1 deterministic logical element-append work
                // unit before consuming operands or mutating (independent of Arc refcount).
                charge_materialization_work(vm, 1, 0)?;
                let dead_ops = plan.dead_operands_at(func_name, pc);
                let sequence = if plan.site(func_name, pc) == Some(ConsumeSite::SequenceOperand)
                    || (seq_reg != val_reg && dead_ops.is_some_and(|ops| ops.contains(&seq_reg)))
                {
                    take_reg(vm, frame_idx, seq_reg)?
                } else {
                    get_reg(vm, frame_idx, seq_reg)?
                };
                let Value::Sequence(items) = sequence else {
                    unreachable!("SEQUENCE_PUSH first argument validated above");
                };
                let new_val =
                    if seq_reg != val_reg && dead_ops.is_some_and(|ops| ops.contains(&val_reg)) {
                        take_reg(vm, frame_idx, val_reg)?
                    } else {
                        get_reg(vm, frame_idx, val_reg)?
                    };
                let mut new_items = items;
                #[cfg(test)]
                if Arc::strong_count(&new_items) > 1 {
                    vm_test_record_seq_push_clone();
                }
                make_sequence_mut(&mut new_items).push(new_val);
                set_reg(vm, frame_idx, dst, Value::Sequence(new_items))?;
                next_pc = cur - f.instr_start;
            }
            Opcode::SequencePrepend => {
                let dst = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let seq_reg = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let val_reg = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let seq_len = match get_reg_ref(vm, frame_idx, seq_reg)? {
                    Value::Sequence(items) => items.len(),
                    _ => {
                        return Err(RuntimeError::TypeMismatchRuntime(
                            "SEQUENCE_PREPEND first argument must be sequence".to_string(),
                        ));
                    }
                };
                charge_materialization_work(vm, seq_len, 1)?;
                let sequence = get_reg(vm, frame_idx, seq_reg)?;
                let Value::Sequence(items) = sequence else {
                    unreachable!("SEQUENCE_PREPEND first argument validated above");
                };
                let new_val = get_reg(vm, frame_idx, val_reg)?;
                let mut new_items = Vec::with_capacity(items.len() + 1);
                new_items.push(new_val);
                match Arc::try_unwrap(items) {
                    Ok(owned) => new_items.extend(owned),
                    Err(shared) => {
                        new_items.extend(shared.iter().map(clone_vm_value));
                        retire_value(Value::Sequence(shared));
                    }
                }
                set_reg(vm, frame_idx, dst, Value::Sequence(Arc::new(new_items)))?;
                next_pc = cur - f.instr_start;
            }
            Opcode::SequencePop => {
                let dst = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let src = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let Value::Sequence(items) = get_reg_ref(vm, frame_idx, src)? else {
                    return Err(RuntimeError::TypeMismatchRuntime(
                        "SEQUENCE_POP source must be sequence".to_string(),
                    ));
                };
                if items.is_empty() {
                    return Err(RuntimeError::TypeMismatchRuntime(
                        "SEQUENCE_POP source must be non-empty".to_string(),
                    ));
                }
                // The logical Steps contract is unchanged. A proven dead operand
                // can be moved instead of cloning its Arc; a true alias still
                // forces COW. The accumulator plan restores the consumed local.
                let sequence = if plan.site(func_name, pc) == Some(ConsumeSite::SequenceOperand)
                    || plan
                        .dead_operands_at(func_name, pc)
                        .is_some_and(|ops| ops.contains(&src))
                {
                    take_reg(vm, frame_idx, src)?
                } else {
                    get_reg(vm, frame_idx, src)?
                };
                let Value::Sequence(mut new_items) = sequence else {
                    unreachable!("SEQUENCE_POP source validated above");
                };
                #[cfg(test)]
                if Arc::strong_count(&new_items) > 1 {
                    VM_TEST_SEQ_POP_COPIED_ELEMENTS.with(|c| c.set(c.get() + new_items.len()));
                }
                if let Some(removed) = make_sequence_mut(&mut new_items).pop() {
                    retire_value(removed);
                }
                set_reg(vm, frame_idx, dst, Value::Sequence(new_items))?;
                next_pc = cur - f.instr_start;
            }
            Opcode::MapEmpty => {
                let dst = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                set_reg(vm, frame_idx, dst, Value::Map(SemMap::new()))?;
                next_pc = cur - f.instr_start;
            }
            Opcode::MapContains => {
                let dst = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let map_reg = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let key_reg = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let map_val = get_reg(vm, frame_idx, map_reg)?;
                let Value::Map(pairs) = map_val else {
                    return Err(RuntimeError::TypeMismatchRuntime(
                        "MAP_CONTAINS first argument must be a map".to_string(),
                    ));
                };
                let key = map_key_from_value(get_reg(vm, frame_idx, key_reg)?)?;
                charge_scalar_map_access(vm, &key, pairs.height())?;
                let found = pairs.contains_key(&key);
                set_reg(vm, frame_idx, dst, Value::Bool(found))?;
                next_pc = cur - f.instr_start;
            }
            Opcode::MapGet => {
                let dst = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let map_reg = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let key_reg = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let default_reg = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let map_val = get_reg(vm, frame_idx, map_reg)?;
                let Value::Map(pairs) = map_val else {
                    return Err(RuntimeError::TypeMismatchRuntime(
                        "MAP_GET first argument must be a map".to_string(),
                    ));
                };
                let key = map_key_from_value(get_reg(vm, frame_idx, key_reg)?)?;
                charge_scalar_map_access(vm, &key, pairs.height())?;
                let result = match pairs.get(&key) {
                    Some(v) => clone_vm_value(v),
                    None => get_reg(vm, frame_idx, default_reg)?,
                };
                set_reg(vm, frame_idx, dst, result)?;
                next_pc = cur - f.instr_start;
            }
            Opcode::MapSet => {
                let dst = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let map_reg = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let key_reg = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let val_reg = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let map_val = get_reg(vm, frame_idx, map_reg)?;
                let Value::Map(mut map) = map_val else {
                    return Err(RuntimeError::TypeMismatchRuntime(
                        "MAP_SET first argument must be a map".to_string(),
                    ));
                };
                let key = map_key_from_value(get_reg(vm, frame_idx, key_reg)?)?;
                if matches!(map.root_key(), Some(MapKey::Record(_))) {
                    return Err(RuntimeError::TypeMismatchRuntime(
                        "scalar MAP_SET cannot change a nominal record Map's key family"
                            .to_string(),
                    ));
                }
                charge_scalar_map_access(vm, &key, map.height())?;
                let val = get_reg(vm, frame_idx, val_reg)?;
                // `map` shares its tree with the source register; `insert` copies only
                // the still-shared nodes on one path, so the source value is unchanged.
                map.insert(key, val);
                set_reg(vm, frame_idx, dst, Value::Map(map))?;
                next_pc = cur - f.instr_start;
            }
            Opcode::RngSeed => {
                let dst = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let seed_reg = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let seed_val = get_reg(vm, frame_idx, seed_reg)?;
                let Value::I32(seed) = seed_val else {
                    return Err(RuntimeError::TypeMismatchRuntime(
                        "RNG_SEED seed argument must be i32".to_string(),
                    ));
                };
                // Map i32 seed to a non-zero u64.  seed==0 becomes 1 to avoid
                // the xorshift64 zero fixed-point.
                let raw = seed as u64;
                *vm.prng_state = if raw == 0 { 1 } else { raw };
                set_reg(vm, frame_idx, dst, Value::Unit)?;
                next_pc = cur - f.instr_start;
            }
            Opcode::RngNextI32 => {
                let dst = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let lo_reg = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let hi_reg = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let lo_val = get_reg(vm, frame_idx, lo_reg)?;
                let hi_val = get_reg(vm, frame_idx, hi_reg)?;
                let (Value::I32(lo), Value::I32(hi)) = (lo_val, hi_val) else {
                    return Err(RuntimeError::TypeMismatchRuntime(
                        "RNG_NEXT_I32 lo and hi must be i32".to_string(),
                    ));
                };
                if lo >= hi {
                    return Err(RuntimeError::TypeMismatchRuntime(format!(
                        "random_next_i32: lo ({lo}) must be strictly less than hi ({hi})"
                    )));
                }
                // Compute range through i64 to handle the full i32 span without
                // overflow (e.g. lo=i32::MIN, hi=i32::MAX gives range=4294967295).
                let range = i64::from(hi) - i64::from(lo);
                let raw = xorshift64_step(&mut *vm.prng_state);
                let offset = (raw % (range as u64)) as i64;
                let result = i64::from(lo) + offset;
                let result = i32::try_from(result)
                    .map_err(|_| RuntimeError::Trap(RuntimeTrap::ArithmeticOverflow))?;
                set_reg(vm, frame_idx, dst, Value::I32(result))?;
                next_pc = cur - f.instr_start;
            }
            Opcode::LoadVar => {
                let dst = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let sid = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let symbol = lookup_symbol(f, sid)?;
                let unknown = || {
                    let name = lookup_str(f, sid).unwrap_or("<unknown>");
                    RuntimeError::UnknownVariable(name.to_string())
                };
                // SHF-P3 / WP-P1-02B: an accepted accumulator or call-restored local
                // move takes the local into the register; it is restored by the paired
                // STORE_VAR. A GM-15 liveness move takes a local that is dead on every
                // CFG path after this load (no restore needed). Same error if absent.
                let val = if plan.site(func_name, pc) == Some(ConsumeSite::Local)
                    || plan.call_local_move_at(func_name, pc) == Some(ConsumeSite::Local)
                    || plan.liveness_move_at(func_name, pc)
                {
                    vm.callstack[frame_idx]
                        .locals
                        .remove(&symbol)
                        .ok_or_else(unknown)?
                } else {
                    vm.callstack[frame_idx]
                        .locals
                        .get(&symbol)
                        .map(clone_vm_value)
                        .ok_or_else(unknown)?
                };
                set_reg(vm, frame_idx, dst, val)?;
                next_pc = cur - f.instr_start;
            }
            Opcode::StoreVar => {
                let sid = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let src = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let symbol = lookup_symbol(f, sid)?;
                let val = if plan.site(func_name, pc) == Some(ConsumeSite::StoreSource)
                    || plan.call_local_move_at(func_name, pc) == Some(ConsumeSite::StoreSource)
                    || plan
                        .dead_operands_at(func_name, pc)
                        .is_some_and(|ops| ops.contains(&src))
                {
                    take_reg(vm, frame_idx, src)?
                } else {
                    get_reg(vm, frame_idx, src)?
                };
                // #1891 Checkpoint W2F: the exact-PC write check above
                // (`check_write_execution_site`) already ran before this
                // match started, using `pc` and `active_borrowed_paths` as
                // they stood before this instruction's own write - commit
                // unconditionally here.
                if let Some(previous) = vm.callstack[frame_idx].locals.insert(symbol, val) {
                    retire_value(previous);
                }
                // #1726 Checkpoint D3: activation happens strictly after the
                // write above has committed, never before - this instruction
                // (`pc`, captured at the top of the dispatch loop before any
                // operand was read, the same frame-relative "opcode-byte
                // position" domain `ExecutableAnchor` and D2b's admission
                // check already use) is only now eligible to satisfy a
                // pending site. Uses `position` + `remove` (not `retain`) so
                // a loop's second visit to the same anchor - already
                // consumed on the first - finds no match and is a harmless
                // no-op, never re-activating or erroring; nothing is ever
                // removed just because control passed elsewhere without this
                // exact PC executing.
                if let Some(index) = vm.callstack[frame_idx]
                    .pending_site_borrows
                    .iter()
                    .position(|pending| pending.anchor == pc)
                {
                    let activated = vm.callstack[frame_idx].pending_site_borrows.remove(index);
                    vm.callstack[frame_idx]
                        .active_borrowed_paths
                        .push(activated.path);
                }
                next_pc = cur - f.instr_start;
            }
            Opcode::QAnd
            | Opcode::QOr
            | Opcode::QImpl
            | Opcode::QTruthAnd
            | Opcode::QTruthOr
            | Opcode::QTruthImpl => {
                let dst = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let lhs = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let rhs = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let lq = as_quad(get_reg(vm, frame_idx, lhs)?)?;
                let rq = as_quad(get_reg(vm, frame_idx, rhs)?)?;
                let out_q = match opcode {
                    Opcode::QAnd => quad_and(lq, rq),
                    Opcode::QOr => quad_or(lq, rq),
                    Opcode::QImpl => quad_implies(lq, rq),
                    Opcode::QTruthAnd => quad_truth_and(lq, rq),
                    Opcode::QTruthOr => quad_truth_or(lq, rq),
                    Opcode::QTruthImpl => quad_truth_implies(lq, rq),
                    _ => unreachable!(),
                };
                set_reg(vm, frame_idx, dst, Value::Quad(out_q))?;
                next_pc = cur - f.instr_start;
            }
            Opcode::QNot | Opcode::QTruthNot => {
                let dst = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let src = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let q = as_quad(get_reg(vm, frame_idx, src)?)?;
                let out_q = if opcode == Opcode::QNot {
                    quad_not(q)
                } else {
                    quad_truth_not(q)
                };
                set_reg(vm, frame_idx, dst, Value::Quad(out_q))?;
                next_pc = cur - f.instr_start;
            }
            Opcode::BoolAnd | Opcode::BoolOr => {
                let dst = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let lhs = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let rhs = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let lb = as_bool(get_reg(vm, frame_idx, lhs)?)?;
                let rb = as_bool(get_reg(vm, frame_idx, rhs)?)?;
                let out_b = if opcode == Opcode::BoolAnd {
                    lb && rb
                } else {
                    lb || rb
                };
                set_reg(vm, frame_idx, dst, Value::Bool(out_b))?;
                next_pc = cur - f.instr_start;
            }
            Opcode::BoolNot => {
                let dst = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let src = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let b = as_bool(get_reg(vm, frame_idx, src)?)?;
                set_reg(vm, frame_idx, dst, Value::Bool(!b))?;
                next_pc = cur - f.instr_start;
            }
            Opcode::CmpEq | Opcode::CmpNe => {
                let dst = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let lhs = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let rhs = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let lv = get_reg_ref(vm, frame_idx, lhs)?;
                let rv = get_reg_ref(vm, frame_idx, rhs)?;
                let eq = value_eq(lv, rv)?;
                let out = if opcode == Opcode::CmpEq { eq } else { !eq };
                set_reg(vm, frame_idx, dst, Value::Bool(out))?;
                next_pc = cur - f.instr_start;
            }
            Opcode::CmpU32Lt | Opcode::CmpU32Le => {
                // SHF-3A2: unsigned comparison of the actual u32 values - no
                // cast through i32/usize/isize.
                let dst = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let lhs = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let rhs = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let l = as_u32(get_reg(vm, frame_idx, lhs)?)?;
                let r = as_u32(get_reg(vm, frame_idx, rhs)?)?;
                let out = if opcode == Opcode::CmpU32Lt {
                    l < r
                } else {
                    l <= r
                };
                set_reg(vm, frame_idx, dst, Value::Bool(out))?;
                next_pc = cur - f.instr_start;
            }
            Opcode::AddU32 | Opcode::SubU32 | Opcode::MulU32 | Opcode::DivU32 | Opcode::ModU32 => {
                let dst = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let lhs = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let rhs = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let l = as_u32(get_reg(vm, frame_idx, lhs)?)?;
                let r = as_u32(get_reg(vm, frame_idx, rhs)?)?;
                let out = u32_arith(opcode, l, r)?;
                set_reg(vm, frame_idx, dst, Value::U32(out))?;
                next_pc = cur - f.instr_start;
            }
            Opcode::CmpI32Lt | Opcode::CmpI32Le => {
                let dst = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let lhs = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let rhs = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let l = as_i32(get_reg(vm, frame_idx, lhs)?)?;
                let r = as_i32(get_reg(vm, frame_idx, rhs)?)?;
                let out = if opcode == Opcode::CmpI32Lt {
                    l < r
                } else {
                    l <= r
                };
                set_reg(vm, frame_idx, dst, Value::Bool(out))?;
                next_pc = cur - f.instr_start;
            }
            Opcode::AddF64 | Opcode::SubF64 | Opcode::MulF64 | Opcode::DivF64 => {
                let dst = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let lhs = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let rhs = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let l = as_f64(get_reg(vm, frame_idx, lhs)?)?;
                let r = as_f64(get_reg(vm, frame_idx, rhs)?)?;
                let out = match opcode {
                    Opcode::AddF64 => l + r,
                    Opcode::SubF64 => l - r,
                    Opcode::MulF64 => l * r,
                    Opcode::DivF64 => l / r,
                    _ => unreachable!(),
                };
                set_reg(vm, frame_idx, dst, Value::F64(out))?;
                next_pc = cur - f.instr_start;
            }
            Opcode::AddFx | Opcode::SubFx | Opcode::MulFx | Opcode::DivFx => {
                let dst = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let lhs = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let rhs = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let l = as_fx(get_reg(vm, frame_idx, lhs)?)?;
                let r = as_fx(get_reg(vm, frame_idx, rhs)?)?;
                let out = match opcode {
                    Opcode::AddFx => fx_add_raw(l, r)?,
                    Opcode::SubFx => fx_sub_raw(l, r)?,
                    Opcode::MulFx => fx_mul_raw(l, r)?,
                    Opcode::DivFx => fx_div_raw(l, r)?,
                    _ => unreachable!(),
                };
                set_reg(vm, frame_idx, dst, Value::Fx(out))?;
                next_pc = cur - f.instr_start;
            }
            Opcode::Jmp => {
                let addr = read_u32_le(&f.code, &mut cur).map_err(map_format_err)? as usize;
                if addr >= instr_rel_len {
                    return Err(RuntimeError::InvalidJumpAddress {
                        func: func_name.to_string(),
                        addr,
                    });
                }
                next_pc = addr;
            }
            Opcode::JmpIf => {
                let cond = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let addr = read_u32_le(&f.code, &mut cur).map_err(map_format_err)? as usize;
                let b = as_bool(get_reg(vm, frame_idx, cond)?)?;
                if b {
                    if addr >= instr_rel_len {
                        return Err(RuntimeError::InvalidJumpAddress {
                            func: func_name.to_string(),
                            addr,
                        });
                    }
                    next_pc = addr;
                } else {
                    next_pc = cur - f.instr_start;
                }
            }
            // Call target resolution precedence (#1653 / #1750, umbrella #1617):
            // an internal/program function named `callee` always wins over a
            // same-named builtin. This mirrors the verifier's already-correct
            // rule (crates/sm-verify/src/lib.rs: `known_functions.contains`
            // short-circuits before any builtin capability check) and the
            // source-level rule (crates/sm-front: user table checked before
            // `builtin_sig`). Before this fix, `try_eval_builtin_call` ran
            // unconditionally first, so a user-defined `sin`/`to_text`/etc.
            // was silently shadowed by the builtin at the one layer (the VM)
            // that actually executes code, even though both the frontend and
            // the verifier had already admitted/proven the user function.
            // Builtin resolution now only happens when no internal function
            // by that name exists.
            Opcode::Call => {
                let has_dst = read_u8(&f.code, &mut cur).map_err(map_format_err)? != 0;
                let dst = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let callee_sid = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let argc = read_u16_le(&f.code, &mut cur).map_err(map_format_err)? as usize;
                let callee = lookup_str(f, callee_sid)?.to_string();
                let internal = functions.contains_key(&callee);
                let map_arity = (!internal)
                    .then(|| map_builtin_arity(f.capabilities, &callee))
                    .flatten();
                if let Some(expected) = map_arity {
                    if argc != expected {
                        return Err(RuntimeError::TypeMismatchRuntime(format!(
                            "builtin '{callee}' requires {expected} argument(s)"
                        )));
                    }
                    // Validate key families and sizes on borrowed values
                    // before cloning any application-controlled argument.
                    let mut registers = [0; 3];
                    for reg in &mut registers[..argc] {
                        *reg = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                    }
                    let result = eval_map_builtin(vm, frame_idx, &callee, &registers[..argc])?;
                    if has_dst {
                        set_reg(vm, frame_idx, dst, result)?;
                    } else {
                        retire_value(result);
                    }
                    next_pc = cur - f.instr_start;
                } else {
                    let mut arg_regs = Vec::with_capacity(argc);
                    for _ in 0..argc {
                        arg_regs.push(read_u16_le(&f.code, &mut cur).map_err(map_format_err)?);
                    }
                    // WP-P1-02B: move dead argument registers on their last occurrence in
                    // the call operand list BEFORE pushing the callee frame (internal calls
                    // `continue` past the post-dispatch E1 dead-operand cleanup, so clearing
                    // here drops the caller's Arc handle while the callee executes).
                    let dead_ops = plan.dead_operands_at(func_name, pc);
                    let args = TemporaryValues(collect_register_values(
                        vm, frame_idx, &arg_regs, dead_ops,
                    )?);
                    if internal {
                        // Argument validation happens inside `push_frame` itself
                        // (#1773 / FA-09-005) - see `validate_call_arguments`'s
                        // doc comment.
                        vm.callstack[frame_idx].pc = cur - f.instr_start;
                        push_frame_in(
                            vm,
                            functions,
                            &callee,
                            args.into_values(),
                            if has_dst { Some(dst) } else { None },
                        )?;
                        continue;
                    } else if let Some(result) =
                        try_eval_builtin_call(vm, host, observation, &callee, &args.0)?
                    {
                        if has_dst {
                            set_reg(vm, frame_idx, dst, result)?;
                        } else {
                            retire_value(result);
                        }
                        next_pc = cur - f.instr_start;
                    } else {
                        // Truly unknown callee: neither an internal function nor
                        // a builtin. Route through push_frame so the error
                        // (RuntimeError::UnknownFunction) is unchanged from
                        // pre-fix behavior.
                        vm.callstack[frame_idx].pc = cur - f.instr_start;
                        push_frame_in(
                            vm,
                            functions,
                            &callee,
                            args.into_values(),
                            if has_dst { Some(dst) } else { None },
                        )?;
                        continue;
                    }
                }
            }
            Opcode::ClosureCall => {
                let has_dst = read_u8(&f.code, &mut cur).map_err(map_format_err)? != 0;
                let dst = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let closure_reg = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let arg_reg = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let Value::Closure(closure) = get_reg_ref(vm, frame_idx, closure_reg)? else {
                    return Err(RuntimeError::TypeMismatchRuntime(
                        "CLOSURE_CALL source must be closure".to_string(),
                    ));
                };
                let function_name = closure.function_name.clone();
                let mut args =
                    TemporaryValues(closure.captures.iter().map(clone_vm_value).collect());
                args.0.push(get_reg(vm, frame_idx, arg_reg)?);
                vm.callstack[frame_idx].pc = cur - f.instr_start;
                push_frame_in(
                    vm,
                    functions,
                    &function_name,
                    args.into_values(),
                    if has_dst { Some(dst) } else { None },
                )?;
                continue;
            }
            Opcode::Assert => {
                let cond = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                // The Step for this instruction is charged before dispatch either
                // way; an elided site only skips reading and checking `cond`.
                if profile.elides(func_name, pc) {
                    next_pc = cur - f.instr_start;
                } else {
                    match get_reg(vm, frame_idx, cond)? {
                        Value::Bool(true) => {
                            profile.record_assert(func_name, pc, true);
                            next_pc = cur - f.instr_start;
                        }
                        Value::Bool(false) => {
                            profile.record_assert(func_name, pc, false);
                            return Err(RuntimeError::Trap(RuntimeTrap::AssertionFailed));
                        }
                        other => {
                            return Err(RuntimeError::TypeMismatchRuntime(format!(
                                "ASSERT requires bool register, got {:?}",
                                other
                            )));
                        }
                    }
                }
            }
            Opcode::GateRead => {
                bump_effect_calls(vm)?;
                let dst = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let device_id = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let port = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let value = host.gate_read(device_id, port)?;
                set_reg(vm, frame_idx, dst, value)?;
                next_pc = cur - f.instr_start;
            }
            Opcode::GateWrite => {
                bump_effect_calls(vm)?;
                let device_id = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let port = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let src = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let value = get_reg(vm, frame_idx, src)?;
                host.gate_write(device_id, port, value)?;
                next_pc = cur - f.instr_start;
            }
            Opcode::PulseEmit => {
                bump_effect_calls(vm)?;
                let sid = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let signal = lookup_str(f, sid)?;
                host.pulse_emit(signal)?;
                next_pc = cur - f.instr_start;
            }
            Opcode::StateQuery => {
                bump_effect_calls(vm)?;
                let dst = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let sid = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let key = lookup_str(f, sid)?;
                let value = host.state_query(key)?;
                set_reg(vm, frame_idx, dst, value)?;
                next_pc = cur - f.instr_start;
            }
            Opcode::StateUpdate => {
                bump_effect_calls(vm)?;
                let sid = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let src = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let key = lookup_str(f, sid)?;
                let value = get_reg(vm, frame_idx, src)?;
                host.state_update(key, value)?;
                next_pc = cur - f.instr_start;
            }
            Opcode::EventPost => {
                bump_effect_calls(vm)?;
                let sid = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let signal = lookup_str(f, sid)?;
                host.event_post(signal)?;
                next_pc = cur - f.instr_start;
            }
            Opcode::ClockRead => {
                bump_effect_calls(vm)?;
                let dst = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                let value = host.clock_read()?;
                set_reg(vm, frame_idx, dst, value)?;
                next_pc = cur - f.instr_start;
            }
            Opcode::Ret => {
                let has_src = read_u8(&f.code, &mut cur).map_err(map_format_err)? != 0;
                let ret_val = if has_src {
                    let src = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                    take_reg(vm, frame_idx, src)?
                } else {
                    Value::Unit
                };
                let finished = vm.callstack.pop().ok_or(RuntimeError::StackUnderflow)?;
                if let Some(caller) = vm.callstack.last_mut() {
                    let transfer = if let Some(dst) = finished.return_dst {
                        write_reg(caller, dst as usize, ret_val, &vm.config.quotas)
                    } else {
                        retire_value(ret_val);
                        Ok(())
                    };
                    retire_frame(finished);
                    transfer?;
                } else {
                    #[cfg(test)]
                    {
                        let observable =
                            vm_test_format_terminal_observable(&ret_val, &finished, vm.symbols);
                        vm_test_store_terminal_observation(VmTestObservation {
                            status: VmTestStatus::Completed,
                            observable: Some(observable),
                            trap: None,
                        });
                    }
                    retire_frame(finished);
                    return Ok(ret_val);
                }
                continue;
            }
        }

        // SHF-P2 / E1: clear operand registers that became dead after this instruction.
        if let Some(dead_regs) = dead_map.and_then(|m| m.get(&pc)) {
            if let Some(frame) = vm.callstack.get_mut(frame_idx) {
                for &reg in dead_regs {
                    let r = reg as usize;
                    if r < frame.regs.len() {
                        retire_register(std::mem::replace(
                            &mut frame.regs[r],
                            RegisterSlot::Uninitialized,
                        ));
                    }
                }
            }
        }

        vm.callstack[frame_idx].pc = next_pc;
    }
}

fn value_to_abi(value: Value) -> Result<AbiValue, RuntimeError> {
    match value {
        Value::Quad(q) => Ok(AbiValue::Quad(quad_to_abi(q))),
        Value::Bool(v) => Ok(AbiValue::Bool(v)),
        Value::Text(_) => Err(RuntimeError::TypeMismatchRuntime(
            "text values are not part of the PROMETHEUS host ABI surface".to_string(),
        )),
        Value::Bytes(_) => Err(RuntimeError::TypeMismatchRuntime(
            "Bytes values are not part of the PROMETHEUS host ABI surface".to_string(),
        )),
        Value::Sequence(_) => Err(RuntimeError::TypeMismatchRuntime(
            "sequence values are not part of the PROMETHEUS host ABI surface".to_string(),
        )),
        Value::Map(_) => Err(RuntimeError::TypeMismatchRuntime(
            "map values are not part of the PROMETHEUS host ABI surface".to_string(),
        )),
        Value::Closure(_) => Err(RuntimeError::TypeMismatchRuntime(
            "closure values are not part of the PROMETHEUS host ABI surface".to_string(),
        )),
        Value::I32(v) => Ok(AbiValue::I32(v)),
        Value::F64(v) => Ok(AbiValue::F64(v)),
        Value::U32(v) => Ok(AbiValue::U32(v)),
        Value::Int(_) => Err(RuntimeError::TypeMismatchRuntime(
            "i8/i16/i64/u8/u16/u64 values are not part of the PROMETHEUS host ABI surface"
                .to_string(),
        )),
        Value::Fx(v) => Ok(AbiValue::Fx(v)),
        Value::Tuple(_) => Err(RuntimeError::TypeMismatchRuntime(
            "tuple values are not part of the PROMETHEUS host ABI surface".to_string(),
        )),
        Value::Record(_) => Err(RuntimeError::TypeMismatchRuntime(
            "record values are not part of the PROMETHEUS host ABI surface".to_string(),
        )),
        Value::Adt(_) => Err(RuntimeError::TypeMismatchRuntime(
            "enum values are not part of the PROMETHEUS host ABI surface".to_string(),
        )),
        Value::Unit => Ok(AbiValue::Unit),
    }
}

/// Converts a host-supplied `AbiValue` into a VM `Value`.
///
/// This is the untrusted host-ABI -> VM boundary (FA-09-007 / #1775). Since
/// #1778 every `AbiValue` is canonical by construction (`AbiQuad` is closed),
/// so the conversion is total and never needs to normalize anything.
fn value_from_abi(value: AbiValue) -> Value {
    match value {
        // #1778: `AbiQuad` is closed, so every ABI quad is already canonical;
        // the conversion is an exhaustive table with no masking.
        AbiValue::Quad(quad) => Value::Quad(quad_from_abi(quad)),
        AbiValue::Bool(v) => Value::Bool(v),
        AbiValue::I32(v) => Value::I32(v),
        AbiValue::F64(v) => Value::F64(v),
        AbiValue::U32(v) => Value::U32(v),
        AbiValue::Fx(v) => Value::Fx(v),
        AbiValue::Unit => Value::Unit,
    }
}

/// The executable runtime family a `Value` actually belongs to (#1773 /
/// FA-09-005). Mirrors `sm-format`'s `CallableValueFamily` 1:1 - this is
/// the runtime-side half of the wire family tag; `callable_family_for_type`
/// in `sm-ir` is the compile-time half deriving the same tag from a source
/// `Type`. Exhaustive match, no wildcard, so a future `Value` variant added
/// without a family arm here is a compile-time error.
fn value_family(value: &Value) -> CallableValueFamily {
    match value {
        Value::Quad(_) => CallableValueFamily::Quad,
        Value::Bool(_) => CallableValueFamily::Bool,
        Value::Text(_) => CallableValueFamily::Text,
        Value::Bytes(_) => CallableValueFamily::Bytes,
        Value::Sequence(_) => CallableValueFamily::Sequence,
        Value::Map(_) => CallableValueFamily::Map,
        Value::Closure(_) => CallableValueFamily::Closure,
        Value::I32(_) => CallableValueFamily::I32,
        Value::F64(_) => CallableValueFamily::F64,
        Value::U32(_) => CallableValueFamily::U32,
        Value::Int(_) => CallableValueFamily::Int,
        Value::Fx(_) => CallableValueFamily::Fx,
        Value::Tuple(_) => CallableValueFamily::Tuple,
        Value::Record(_) => CallableValueFamily::Record,
        Value::Adt(_) => CallableValueFamily::Adt,
        Value::Unit => CallableValueFamily::Unit,
    }
}

/// The one authoritative invocation validator (#1773 / FA-09-005),
/// fused directly into `push_frame` (see below) rather than called
/// separately at each of its callers. An earlier revision of this PR called
/// it explicitly from just the public invocation helper and internal
/// `Opcode::Call`, reasoning that `push_frame` also backs the deliberately
/// unverified raw execution path and other verified entry routes shouldn't
/// need to remember to call it too. Codex review on this PR correctly
/// identified that reasoning as incomplete on both counts: several other
/// genuinely *verified* entry routes (`run_verified_entry_semcode_with_config`
/// and the PROMETHEUS/application host routes) call `push_frame` directly
/// and were left unvalidated, and `Opcode::ClosureCall` - not just
/// `Opcode::Call` - also calls `push_frame` and was left unvalidated too,
/// letting a `MAKE_CLOSURE` with the wrong capture count/family enter its
/// target frame unchecked. Fusing into `push_frame` closes every call site
/// at once, including any future one, rather than relying on each caller to
/// remember to call this separately. The raw/unverified path is safe to
/// include: it always passes empty args, so this only ever produces a
/// clean, deterministic rejection in place of a later, more confusing
/// uninitialized-register error - never a false rejection of a scenario the
/// raw path is trying to exercise.
///
/// `target_contract: None` means the callee's artifact header predates
/// canonical signatures (`SEMCODE_SIGNATURE_MIN_REVISION`) - nothing to
/// enforce, preserving pre-#1773 behavior for old artifacts exactly.
/// Checks too-few/too-many args and wrong family in both used AND unused
/// parameters (family is checked for every supplied argument regardless of
/// whether the callee's body ever reads that register), so no body
/// instruction is needed to expose a type mismatch.
fn validate_call_arguments(
    func_name: &str,
    target_contract: Option<&CallableSignature>,
    args: &[Value],
) -> Result<(), RuntimeError> {
    let Some(contract) = target_contract else {
        return Ok(());
    };
    if args.len() != contract.families.len() {
        return Err(RuntimeError::TypeMismatchRuntime(format!(
            "call to '{}' passed {} argument(s), but its canonical signature declares {} parameter(s)",
            func_name,
            args.len(),
            contract.families.len()
        )));
    }
    for (index, (arg, expected_family)) in args.iter().zip(&contract.families).enumerate() {
        let actual_family = value_family(arg);
        if actual_family != *expected_family {
            return Err(RuntimeError::TypeMismatchRuntime(format!(
                "call to '{}' argument {} has runtime family {:?}, but its canonical signature declares {:?}",
                func_name, index, actual_family, expected_family
            )));
        }
    }
    Ok(())
}

/// Frame admission for callers outside the dispatch loop (entry setup).
/// Delegates to the single authoritative implementation, `push_frame_in`.
fn push_frame(
    vm: &mut VM,
    func_name: &str,
    args: Vec<Value>,
    return_dst: Option<u16>,
) -> Result<(), RuntimeError> {
    let (functions, mut state) = split_vm(vm);
    push_frame_in(&mut state, functions, func_name, args, return_dst)
}

/// The one authoritative frame-admission path: callee resolution, argument
/// validation, Frames/StackDepth/Registers admission, Calls charging and frame
/// construction, in that order (#1759, #1773).
fn push_frame_in(
    vm: &mut ExecState<'_>,
    functions: &HashMap<String, FunctionBytecode>,
    func_name: &str,
    args: Vec<Value>,
    return_dst: Option<u16>,
) -> Result<(), RuntimeError> {
    let args = TemporaryValues(args);
    let f = functions
        .get(func_name)
        .ok_or_else(|| RuntimeError::UnknownFunction(func_name.to_string()))?;
    validate_call_arguments(func_name, f.signature.as_ref(), &args.0)?;
    let next_depth = vm.callstack.len() + 1;
    let prior_depth = vm
        .arg_governor
        .as_ref()
        .map(|governor| governor.used(crate::arg_policy::ArgResource::Frames) as usize)
        .unwrap_or(0);
    let depth_delta = next_depth.saturating_sub(prior_depth) as u64;
    let adaptive_depth = depth_delta == 0
        || adaptive_charge(
            vm,
            crate::arg_policy::ArgResource::Frames,
            QuotaKind::Frames,
            depth_delta,
        )?;
    if !adaptive_depth {
        enforce_quota(&vm.config.quotas, QuotaKind::Frames, next_depth)?;
        match enforce_quota(&vm.config.quotas, QuotaKind::StackDepth, next_depth) {
            Err(RuntimeError::QuotaExceeded(_)) => return Err(RuntimeError::StackOverflow),
            other => other?,
        }
    }
    let initial_reg_count = 16usize.max(args.0.len());
    enforce_quota(&vm.config.quotas, QuotaKind::Registers, initial_reg_count)?;
    // #1759: the sole Calls choke point. `push_frame` is the single,
    // universal frame-construction path (root/entry and every nested
    // Opcode::Call/ClosureCall invocation alike), so the root exemption
    // uses the same structural signal already used above for the Frames
    // quota: the callstack was empty before this push only for the very
    // first (root/entry) frame of an execution. Charged immediately after
    // Frames/StackDepth/Registers admit this invocation and strictly before
    // any frame state (registers, ownership-borrow setup, the `Frame`
    // itself) is materialized - not merely before the eventual
    // `vm.callstack.push`, per the exact admission order frozen in
    // ssf08_1759_steps_calls_contract_decision.md §4 and §6: "construct
    // frame, push" is one combined final step that comes entirely after
    // the Calls charge, not interleaved with it.
    if !vm.callstack.is_empty() {
        if adaptive_charge(
            vm,
            crate::arg_policy::ArgResource::Calls,
            QuotaKind::Calls,
            1,
        )? {
            *vm.calls = vm
                .arg_governor
                .as_ref()
                .expect("adaptive governor")
                .used(crate::arg_policy::ArgResource::Calls) as usize;
        } else {
            *vm.calls = charge_counter(*vm.calls, vm.config.quotas.max_calls, QuotaKind::Calls)?;
        }
    }
    let mut regs = vec![RegisterSlot::Uninitialized; initial_reg_count];
    for (i, v) in args.into_values().into_iter().enumerate() {
        regs[i] = RegisterSlot::Value(v);
    }
    // #1726 Checkpoint D3: `FrameEntry` Borrow paths are active from the
    // moment this frame exists (unchanged legacy/eager behavior, including
    // every rev20 artifact and every explicit rev21 `FrameEntry` event).
    // `StoreVarSite` paths start pending; they only move into
    // `active_borrowed_paths` when the `StoreVar` opcode handler observes
    // its own instruction's frame-relative PC match the anchor, after that
    // instruction's write has already committed - see the `StoreVar` arm
    // below.
    let mut active_borrowed_paths = Vec::new();
    let mut pending_site_borrows = Vec::new();
    for borrowed in &f.borrowed_paths {
        match borrowed.activation {
            BorrowActivation::FrameEntry => active_borrowed_paths.push(borrowed.path.clone()),
            BorrowActivation::StoreVarSite(anchor) => {
                pending_site_borrows.push(PendingSiteBorrow {
                    anchor,
                    path: borrowed.path.clone(),
                })
            }
        }
    }
    let frame = Frame {
        pc: 0,
        regs,
        locals: HashMap::new(),
        active_borrowed_paths,
        pending_site_borrows,
        func: f.name.clone(),
        return_dst,
    };
    vm.callstack.push(frame);
    *vm.peak_frames = (*vm.peak_frames).max(vm.callstack.len());
    Ok(())
}

fn access_paths_overlap(lhs: &AccessPath, rhs: &AccessPath) -> bool {
    if lhs.root != rhs.root {
        return false;
    }
    let shared_len = lhs.components.len().min(rhs.components.len());
    lhs.components[..shared_len] == rhs.components[..shared_len]
}

fn ensure_write_path_allowed(
    write_path: &AccessPath,
    borrowed_paths: &[AccessPath],
) -> Result<(), RuntimeError> {
    if borrowed_paths
        .iter()
        .any(|borrowed_path| access_paths_overlap(write_path, borrowed_path))
    {
        return Err(RuntimeError::Trap(RuntimeTrap::BorrowWriteConflict));
    }
    Ok(())
}

/// #1891 Checkpoint W2F: the single dynamic hook - called once per
/// instruction dispatch, before that instruction's own effects commit (see
/// the call site in the dispatch loop above). Looks up every Write path
/// verifier-authenticated (Checkpoint W2E) against this exact PC and checks
/// each in the artifact's own declared order (`write_execution_sites` is a
/// plain sorted `Vec`, never a HashMap, so this is always deterministic).
/// Uniform across StoreVar and MakeRecord - see `WriteExecutionSite`'s own
/// doc comment for why the VM never re-derives which opcode class `pc`
/// belongs to. A PC with no matching site (the overwhelming majority of
/// instructions) costs one `binary_search_by_key` and nothing else - no
/// allocation, no per-visit rebuilding.
fn check_write_execution_site(
    f: &FunctionBytecode,
    pc: usize,
    active_borrowed_paths: &[AccessPath],
) -> Result<(), RuntimeError> {
    if let Ok(index) = f
        .write_execution_sites
        .binary_search_by_key(&pc, |site| site.pc)
    {
        for write_path in &f.write_execution_sites[index].paths {
            ensure_write_path_allowed(write_path, active_borrowed_paths)?;
        }
    }
    Ok(())
}

fn lookup_str<'a>(f: &'a FunctionBytecode, sid: u16) -> Result<&'a str, RuntimeError> {
    f.strings
        .get(sid as usize)
        .map(|s| s.as_str())
        .ok_or(RuntimeError::InvalidStringId(sid))
}

fn lookup_symbol(f: &FunctionBytecode, sid: u16) -> Result<SymbolId, RuntimeError> {
    f.symbol_ids
        .get(sid as usize)
        .copied()
        .ok_or(RuntimeError::InvalidStringId(sid))
}

/// SHF-P3 (#2037) verified consumption: where an already-admitted instruction may
/// move a value instead of copying it. Built once per execution from the same
/// function table the execution runs (owned by that execution; never global,
/// never thread-local), so it cannot go stale or leak across programs, VM
/// instances or threads. It never decides admission: a site that is not proven
/// safe simply keeps the ordinary copying path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConsumeSite {
    /// `LOAD_VAR rX, S` of an accepted accumulator triple: move `S` into `rX`.
    Local,
    /// `SEQUENCE_PUSH rZ, rX, rV` or `SEQUENCE_POP rZ, rX`: move the sequence out of `rX`.
    SequenceOperand,
    /// `STORE_VAR S, rZ`: move the result out of `rZ` back into `S`.
    StoreSource,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FieldMoveSite {
    local_symbol: SymbolId,
    field_idx: usize,
    allowed_registers: Vec<u16>,
}

#[derive(Debug, Default)]
struct ConsumptionPlan {
    sites: HashMap<String, HashMap<usize, ConsumeSite>>,
    call_local_moves: HashMap<String, HashMap<usize, ConsumeSite>>,
    dead_operands: HashMap<String, HashMap<usize, Vec<u16>>>,
    field_moves: HashMap<String, HashMap<usize, FieldMoveSite>>,
    /// GM-15: `LOAD_VAR` pcs whose local is dead afterwards on every CFG path.
    liveness_moves: HashMap<String, HashSet<usize>>,
}

impl ConsumptionPlan {
    fn build(functions: &HashMap<String, FunctionBytecode>) -> Self {
        let mut sites = HashMap::new();
        let mut call_local_moves = HashMap::new();
        let mut dead_operands = HashMap::new();
        let mut field_moves = HashMap::new();
        let mut liveness_moves = HashMap::new();
        for (name, f) in functions {
            let s = plan_function(f);
            let fm = plan_record_field_consumption(f);
            let mut s = s;
            let mut cm = plan_call_local_moves(f);
            plan_constructor_local_moves(f, &s, &fm, &mut cm);
            let d = compute_register_liveness(f);
            retain_dead_register_moves(f, &d, &mut s);
            retain_dead_register_moves(f, &d, &mut cm);
            let lm = plan_liveness_local_moves(f, &s, &fm, &cm);
            if !lm.is_empty() {
                liveness_moves.insert(name.clone(), lm);
            }
            if !s.is_empty() {
                sites.insert(name.clone(), s);
            }
            if !cm.is_empty() {
                call_local_moves.insert(name.clone(), cm);
            }
            if !d.is_empty() {
                dead_operands.insert(name.clone(), d);
            }
            if !fm.is_empty() {
                field_moves.insert(name.clone(), fm);
            }
        }
        Self {
            sites,
            call_local_moves,
            dead_operands,
            field_moves,
            liveness_moves,
        }
    }

    #[inline]
    fn site(&self, func: &str, pc: usize) -> Option<ConsumeSite> {
        // Programs without an accepted triple pay no per-instruction lookup.
        if self.sites.is_empty() {
            return None;
        }
        self.sites.get(func).and_then(|s| s.get(&pc)).copied()
    }

    #[inline]
    fn call_local_move_at(&self, func: &str, pc: usize) -> Option<ConsumeSite> {
        if self.call_local_moves.is_empty() {
            return None;
        }
        self.call_local_moves
            .get(func)
            .and_then(|s| s.get(&pc))
            .copied()
    }

    #[inline]
    fn liveness_move_at(&self, func: &str, pc: usize) -> bool {
        !self.liveness_moves.is_empty()
            && self
                .liveness_moves
                .get(func)
                .is_some_and(|s| s.contains(&pc))
    }

    /// SEP-W5 / GAP-04: the per-function dead-operand map, resolved once per
    /// function switch by the dispatch loop instead of once per instruction.
    #[inline]
    fn dead_operands_for(&self, func: &str) -> Option<&HashMap<usize, Vec<u16>>> {
        if self.dead_operands.is_empty() {
            return None;
        }
        self.dead_operands.get(func)
    }

    #[inline]
    fn dead_operands_at(&self, func: &str, pc: usize) -> Option<&[u16]> {
        if self.dead_operands.is_empty() {
            return None;
        }
        self.dead_operands
            .get(func)
            .and_then(|m| m.get(&pc))
            .map(|v| v.as_slice())
    }

    #[inline]
    fn field_move_at(&self, func: &str, pc: usize) -> Option<&FieldMoveSite> {
        if self.field_moves.is_empty() {
            return None;
        }
        self.field_moves.get(func).and_then(|m| m.get(&pc))
    }
}

/// SHF-P2: Instruction register destination and source operand classification for liveness analysis.
/// `instruction_defs_uses` for a scanned instruction: a call without a destination defines nothing.
fn operand_defs_uses(opcode: Opcode, ins: &InstrOperands) -> (Option<u16>, Vec<u16>) {
    let (def, uses) = instruction_defs_uses(opcode, &ins.u16s);
    (def.filter(|_| ins.writes_dst), uses)
}

fn instruction_defs_uses(opcode: Opcode, u16s: &[u16]) -> (Option<u16>, Vec<u16>) {
    match opcode {
        // Loads with literal or empty map: dst = u16s[0], uses = []
        Opcode::LoadQ
        | Opcode::LoadBool
        | Opcode::LoadI32
        | Opcode::LoadU32
        | Opcode::LoadF64
        | Opcode::LoadFx
        | Opcode::MapEmpty => {
            let dst = u16s.first().copied();
            (dst, Vec::new())
        }
        // LoadText: dst = u16s[0], u16s[1] is string id
        Opcode::LoadText => {
            let dst = u16s.first().copied();
            (dst, Vec::new())
        }
        // LoadVar: dst = u16s[0], u16s[1] is symbol id
        Opcode::LoadVar => {
            let dst = u16s.first().copied();
            (dst, Vec::new())
        }
        // StoreVar: u16s[0] is symbol id, u16s[1] is src register
        Opcode::StoreVar => {
            let uses = u16s.get(1).copied().into_iter().collect();
            (None, uses)
        }
        // Unary arithmetic/logical: dst = u16s[0], src = u16s[1]
        Opcode::BoolNot | Opcode::QNot | Opcode::QTruthNot => {
            let dst = u16s.first().copied();
            let uses = u16s.get(1).copied().into_iter().collect();
            (dst, uses)
        }
        // Binary arithmetic/logical: dst = u16s[0], lhs = u16s[1], rhs = u16s[2]
        Opcode::AddI32
        | Opcode::SubI32
        | Opcode::MulI32
        | Opcode::DivI32
        | Opcode::ModI32
        | Opcode::AddU32
        | Opcode::SubU32
        | Opcode::MulU32
        | Opcode::DivU32
        | Opcode::ModU32
        | Opcode::AddF64
        | Opcode::SubF64
        | Opcode::MulF64
        | Opcode::DivF64
        | Opcode::AddFx
        | Opcode::SubFx
        | Opcode::MulFx
        | Opcode::DivFx
        | Opcode::BoolAnd
        | Opcode::BoolOr
        | Opcode::QAnd
        | Opcode::QOr
        | Opcode::QImpl
        | Opcode::QTruthAnd
        | Opcode::QTruthOr
        | Opcode::QTruthImpl
        | Opcode::CmpEq
        | Opcode::CmpNe
        | Opcode::CmpI32Lt
        | Opcode::CmpI32Le
        | Opcode::CmpU32Lt
        | Opcode::CmpU32Le
        | Opcode::ConcatText => {
            let dst = u16s.first().copied();
            let mut uses = Vec::with_capacity(2);
            if let Some(&l) = u16s.get(1) {
                uses.push(l);
            }
            if let Some(&r) = u16s.get(2) {
                uses.push(r);
            }
            (dst, uses)
        }
        // Container constructors
        Opcode::MakeTuple => {
            let dst = u16s.first().copied();
            let count = u16s.get(1).copied().unwrap_or(0) as usize;
            let uses = u16s.get(2..2 + count).unwrap_or(&[]).to_vec();
            (dst, uses)
        }
        Opcode::MakeSequence => {
            let dst = u16s.first().copied();
            let count = u16s.get(1).copied().unwrap_or(0) as usize;
            let uses = u16s.get(2..2 + count).unwrap_or(&[]).to_vec();
            (dst, uses)
        }
        Opcode::MakeClosure => {
            let dst = u16s.first().copied();
            // u16s[1] is fn symbol id
            let count = u16s.get(2).copied().unwrap_or(0) as usize;
            let uses = u16s.get(3..3 + count).unwrap_or(&[]).to_vec();
            (dst, uses)
        }
        Opcode::MakeRecord => {
            let dst = u16s.first().copied();
            // u16s[1] is type symbol id
            let count = u16s.get(2).copied().unwrap_or(0) as usize;
            let uses = u16s.get(3..3 + count).unwrap_or(&[]).to_vec();
            (dst, uses)
        }
        Opcode::MakeAdt => {
            let dst = u16s.first().copied();
            // u16s[1] type symbol id, u16s[2] variant symbol id, u16s[3] tag
            let count = u16s.get(4).copied().unwrap_or(0) as usize;
            let uses = u16s.get(5..5 + count).unwrap_or(&[]).to_vec();
            (dst, uses)
        }
        // Container projections / inspectors
        Opcode::AdtTag => {
            let dst = u16s.first().copied();
            let uses = u16s.get(1).copied().into_iter().collect();
            (dst, uses)
        }
        Opcode::AdtGet => {
            let dst = u16s.first().copied();
            let uses = u16s.get(1).copied().into_iter().collect();
            (dst, uses)
        }
        Opcode::RecordGet => {
            let dst = u16s.first().copied();
            let uses = u16s.get(1).copied().into_iter().collect();
            (dst, uses)
        }
        Opcode::TupleGet => {
            let dst = u16s.first().copied();
            let uses = u16s.get(1).copied().into_iter().collect();
            (dst, uses)
        }
        Opcode::SequenceGet => {
            let dst = u16s.first().copied();
            let mut uses = Vec::with_capacity(2);
            if let Some(&s) = u16s.get(1) {
                uses.push(s);
            }
            if let Some(&idx) = u16s.get(2) {
                uses.push(idx);
            }
            (dst, uses)
        }
        Opcode::SequenceLen | Opcode::SequenceIsEmpty => {
            let dst = u16s.first().copied();
            let uses = u16s.get(1).copied().into_iter().collect();
            (dst, uses)
        }
        Opcode::SequenceContains => {
            let dst = u16s.first().copied();
            let mut uses = Vec::with_capacity(2);
            if let Some(&s) = u16s.get(1) {
                uses.push(s);
            }
            if let Some(&v) = u16s.get(2) {
                uses.push(v);
            }
            (dst, uses)
        }
        Opcode::SequencePush | Opcode::SequencePrepend => {
            let dst = u16s.first().copied();
            let mut uses = Vec::with_capacity(2);
            if let Some(&s) = u16s.get(1) {
                uses.push(s);
            }
            if let Some(&v) = u16s.get(2) {
                uses.push(v);
            }
            (dst, uses)
        }
        Opcode::SequencePop => {
            let dst = u16s.first().copied();
            let uses = u16s.get(1).copied().into_iter().collect();
            (dst, uses)
        }
        Opcode::MapContains => {
            let dst = u16s.first().copied();
            let mut uses = Vec::with_capacity(2);
            if let Some(&m) = u16s.get(1) {
                uses.push(m);
            }
            if let Some(&k) = u16s.get(2) {
                uses.push(k);
            }
            (dst, uses)
        }
        Opcode::MapGet => {
            let dst = u16s.first().copied();
            let mut uses = Vec::with_capacity(3);
            if let Some(&m) = u16s.get(1) {
                uses.push(m);
            }
            if let Some(&k) = u16s.get(2) {
                uses.push(k);
            }
            if let Some(&d) = u16s.get(3) {
                uses.push(d);
            }
            (dst, uses)
        }
        Opcode::MapSet => {
            let dst = u16s.first().copied();
            let mut uses = Vec::with_capacity(3);
            if let Some(&m) = u16s.get(1) {
                uses.push(m);
            }
            if let Some(&k) = u16s.get(2) {
                uses.push(k);
            }
            if let Some(&v) = u16s.get(3) {
                uses.push(v);
            }
            (dst, uses)
        }
        Opcode::RngSeed => {
            let dst = u16s.first().copied();
            let uses = u16s.get(1).copied().into_iter().collect();
            (dst, uses)
        }
        Opcode::RngNextI32 => {
            let dst = u16s.first().copied();
            let mut uses = Vec::with_capacity(2);
            if let Some(&lo) = u16s.get(1) {
                uses.push(lo);
            }
            if let Some(&hi) = u16s.get(2) {
                uses.push(hi);
            }
            (dst, uses)
        }
        Opcode::ClosureCall => {
            let dst = u16s.first().copied();
            let mut uses = Vec::with_capacity(2);
            if let Some(&c) = u16s.get(1) {
                uses.push(c);
            }
            if let Some(&arg) = u16s.get(2) {
                uses.push(arg);
            }
            (dst, uses)
        }
        Opcode::Call => {
            let dst = u16s.first().copied();
            // u16s[1] is callee sid
            let argc = u16s.get(2).copied().unwrap_or(0) as usize;
            let uses = u16s.get(3..3 + argc).unwrap_or(&[]).to_vec();
            (dst, uses)
        }
        Opcode::Assert => {
            let uses = u16s.first().copied().into_iter().collect();
            (None, uses)
        }
        Opcode::Ret => {
            let uses = u16s.first().copied().into_iter().collect();
            (None, uses)
        }
        Opcode::Jmp => (None, Vec::new()),
        Opcode::JmpIf => {
            let uses = u16s.first().copied().into_iter().collect();
            (None, uses)
        }
        Opcode::GateRead => {
            let dst = u16s.first().copied();
            let mut uses = Vec::with_capacity(2);
            if let Some(&d) = u16s.get(1) {
                uses.push(d);
            }
            if let Some(&p) = u16s.get(2) {
                uses.push(p);
            }
            (dst, uses)
        }
        Opcode::GateWrite => {
            let mut uses = Vec::with_capacity(3);
            if let Some(&d) = u16s.first() {
                uses.push(d);
            }
            if let Some(&p) = u16s.get(1) {
                uses.push(p);
            }
            if let Some(&v) = u16s.get(2) {
                uses.push(v);
            }
            (None, uses)
        }
        Opcode::PulseEmit | Opcode::EventPost => (None, Vec::new()),
        Opcode::StateQuery => {
            let dst = u16s.first().copied();
            (dst, Vec::new())
        }
        Opcode::StateUpdate => {
            let uses = u16s.get(1).copied().into_iter().collect();
            (None, uses)
        }
        Opcode::ClockRead => {
            let dst = u16s.first().copied();
            (dst, Vec::new())
        }
    }
}

/// Computes dead operands at each instruction for backward CFG register liveness (SHF-P2 / E1).
fn compute_register_liveness(f: &FunctionBytecode) -> HashMap<usize, Vec<u16>> {
    let mut instrs = Vec::new();
    let Ok(jumps) = scan_function_bytecode(f, Some(&mut instrs)) else {
        return HashMap::new();
    };
    if instrs.is_empty() {
        return HashMap::new();
    }

    let n = instrs.len();
    let pc_to_idx: HashMap<usize, usize> = instrs
        .iter()
        .enumerate()
        .map(|(i, ins)| (ins.pc, i))
        .collect();

    // Find basic block leaders
    let mut is_leader = vec![false; n];
    is_leader[0] = true;
    for &target in &jumps {
        if let Some(&idx) = pc_to_idx.get(&target) {
            is_leader[idx] = true;
        }
    }
    for (i, ins) in instrs.iter().enumerate() {
        if matches!(
            ins.opcode,
            Some(Opcode::Jmp) | Some(Opcode::JmpIf) | Some(Opcode::Ret)
        ) && i + 1 < n
        {
            is_leader[i + 1] = true;
        }
    }

    // Build basic blocks
    struct BasicBlock {
        start: usize,
        end: usize, // exclusive
        successors: Vec<usize>,
    }

    let mut block_starts = Vec::new();
    for (i, &leader) in is_leader.iter().enumerate() {
        if leader {
            block_starts.push(i);
        }
    }

    let num_blocks = block_starts.len();
    let mut blocks = Vec::with_capacity(num_blocks);
    for (b_idx, &start) in block_starts.iter().enumerate() {
        let end = if b_idx + 1 < num_blocks {
            block_starts[b_idx + 1]
        } else {
            n
        };
        blocks.push(BasicBlock {
            start,
            end,
            successors: Vec::new(),
        });
    }

    // Map instruction index to block index
    let mut instr_to_block = vec![0; n];
    for (b_idx, b) in blocks.iter().enumerate() {
        for slot in &mut instr_to_block[b.start..b.end] {
            *slot = b_idx;
        }
    }

    // Wire successors for each block
    for b in &mut blocks {
        let last_i = b.end - 1;
        let last_ins = &instrs[last_i];
        match last_ins.opcode {
            Some(Opcode::Ret) => {}
            Some(Opcode::Jmp) => {
                let mut cur = f.instr_start + last_ins.pc + 1; // skip opcode
                if let Ok(addr) = read_u32_le(&f.code, &mut cur) {
                    if let Some(&tgt_idx) = pc_to_idx.get(&(addr as usize)) {
                        b.successors.push(instr_to_block[tgt_idx]);
                    }
                }
            }
            Some(Opcode::JmpIf) => {
                // Target from JmpIf
                let mut cur = f.instr_start + last_ins.pc + 1 + 2; // skip opcode + cond u16
                if let Ok(addr) = read_u32_le(&f.code, &mut cur) {
                    if let Some(&tgt_idx) = pc_to_idx.get(&(addr as usize)) {
                        b.successors.push(instr_to_block[tgt_idx]);
                    }
                }
                // Fallthrough
                if last_i + 1 < n {
                    b.successors.push(instr_to_block[last_i + 1]);
                }
            }
            _ => {
                if last_i + 1 < n {
                    b.successors.push(instr_to_block[last_i + 1]);
                }
            }
        }
    }

    // Precompute defs and uses per instruction
    let mut instr_defs = Vec::with_capacity(n);
    let mut instr_uses = Vec::with_capacity(n);
    for ins in &instrs {
        let (d, u) = if let Some(op) = ins.opcode {
            operand_defs_uses(op, ins)
        } else {
            (None, Vec::new())
        };
        instr_defs.push(d);
        instr_uses.push(u);
    }

    // Precompute block GEN (use before def) and KILL (def)
    let mut block_gen = vec![HashSet::new(); num_blocks];
    let mut block_kill = vec![HashSet::new(); num_blocks];
    for (b_idx, b) in blocks.iter().enumerate() {
        for i in b.start..b.end {
            for &u in &instr_uses[i] {
                if !block_kill[b_idx].contains(&u) {
                    block_gen[b_idx].insert(u);
                }
            }
            if let Some(d) = instr_defs[i] {
                block_kill[b_idx].insert(d);
            }
        }
    }

    // Backward dataflow fixed point
    let mut block_in = vec![HashSet::new(); num_blocks];
    let mut block_out = vec![HashSet::new(); num_blocks];
    let mut changed = true;
    while changed {
        changed = false;
        for b_idx in (0..num_blocks).rev() {
            let mut new_out = HashSet::new();
            for &succ in &blocks[b_idx].successors {
                new_out.extend(&block_in[succ]);
            }
            let mut new_in = block_gen[b_idx].clone();
            for &r in &new_out {
                if !block_kill[b_idx].contains(&r) {
                    new_in.insert(r);
                }
            }
            if new_out != block_out[b_idx] {
                block_out[b_idx] = new_out;
                changed = true;
            }
            if new_in != block_in[b_idx] {
                block_in[b_idx] = new_in;
                changed = true;
            }
        }
    }

    // Per-instruction dead operand computation
    let mut dead_operands = HashMap::new();
    for (b_idx, b) in blocks.iter().enumerate() {
        let mut live = block_out[b_idx].clone();
        for i in (b.start..b.end).rev() {
            let pc = instrs[i].pc;
            let mut dead_here = Vec::new();
            let mut seen = HashSet::new();
            // If the instruction defines a register that is immediately dead (never read), release it
            if let Some(d) = instr_defs[i] {
                if !live.contains(&d) && seen.insert(d) {
                    dead_here.push(d);
                }
            }
            for &u in &instr_uses[i] {
                if !live.contains(&u) && seen.insert(u) {
                    dead_here.push(u);
                }
            }
            if !dead_here.is_empty() {
                dead_operands.insert(pc, dead_here);
            }

            // Update live: live_in(i) = (live_out(i) \ def(i)) U use(i)
            if let Some(d) = instr_defs[i] {
                live.remove(&d);
            }
            for &u in &instr_uses[i] {
                live.insert(u);
            }
        }
    }

    dead_operands
}

/// WP-P1-02B: Straight-line call-restored local consumption (`b = step(b, ...)`).
/// When a local `S` is loaded into a single-use call argument register `r_arg`,
/// passed to `CALL r_ret = callee(..., r_arg, ...)`, and immediately overwritten
/// by `STORE_VAR S, r_ret` with no intervening access to `S`, no control-flow
/// barrier, no jump target inside `(a.pc, c.pc]`, and `S` not in `borrowed_roots`,
/// moving `S` out of `frame.locals` at `LOAD_VAR` drops the caller's duplicate
/// `Arc` reference while `callee` executes.
fn plan_call_local_moves(f: &FunctionBytecode) -> HashMap<usize, ConsumeSite> {
    let mut sites = HashMap::new();
    let mut instrs = Vec::new();
    let Ok(mut jumps) = scan_function_bytecode(f, Some(&mut instrs)) else {
        return sites;
    };
    if !instrs.iter().any(|i| i.opcode == Some(Opcode::Call)) {
        return sites;
    }
    jumps.sort_unstable();

    let symbol_of =
        |sid: Option<&u16>| sid.and_then(|sid| f.symbol_ids.get(*sid as usize).copied());
    let borrowed_roots: HashSet<SymbolId> =
        f.borrowed_paths.iter().map(|bp| bp.path.root).collect();
    let jump_target_in = |lo: usize, hi: usize| {
        let k = jumps.partition_point(|&t| t <= lo);
        jumps.get(k).is_some_and(|&t| t <= hi)
    };
    let mut reg_pcs: HashMap<u16, Vec<usize>> = HashMap::new();
    for ins in &instrs {
        for &r in &ins.u16s {
            reg_pcs.entry(r).or_default().push(ins.pc);
        }
    }
    let used_elsewhere = |reg: u16, allowed: [usize; 2]| {
        reg_pcs
            .get(&reg)
            .is_some_and(|pcs| pcs.iter().any(|pc| !allowed.contains(pc)))
    };

    for (bi, b) in instrs.iter().enumerate() {
        if b.opcode != Some(Opcode::Call) || !b.writes_dst {
            continue;
        }
        let Some(&r_ret) = b.u16s.first() else {
            continue;
        };
        let argc = b.u16s.get(2).copied().unwrap_or(0) as usize;
        let Some(args) = b.u16s.get(3..3 + argc) else {
            continue;
        };
        let Some(c) = instrs.get(bi + 1) else {
            continue;
        };
        if c.opcode != Some(Opcode::StoreVar) || c.u16s.get(1) != Some(&r_ret) {
            continue;
        }
        let Some(local_sym) = symbol_of(c.u16s.first()) else {
            continue;
        };
        if borrowed_roots.contains(&local_sym) {
            continue;
        }
        for &r_arg in args {
            if r_arg == r_ret {
                continue;
            }
            if args.iter().filter(|&&r| r == r_arg).count() != 1 {
                continue;
            }
            let mut found_ai = None;
            for prev in (0..bi).rev() {
                let p = &instrs[prev];
                if p.opcode == Some(Opcode::LoadVar)
                    && p.u16s.first() == Some(&r_arg)
                    && symbol_of(p.u16s.get(1)) == Some(local_sym)
                {
                    found_ai = Some(prev);
                    break;
                }
                if matches!(
                    p.opcode,
                    Some(Opcode::Jmp)
                        | Some(Opcode::JmpIf)
                        | Some(Opcode::Ret)
                        | Some(Opcode::Call)
                        | Some(Opcode::ClosureCall)
                ) {
                    break;
                }
                if (p.opcode == Some(Opcode::LoadVar)
                    && symbol_of(p.u16s.get(1)) == Some(local_sym))
                    || (p.opcode == Some(Opcode::StoreVar)
                        && symbol_of(p.u16s.first()) == Some(local_sym))
                {
                    break;
                }
                let (d, _) = if let Some(op) = p.opcode {
                    operand_defs_uses(op, p)
                } else {
                    (None, Vec::new())
                };
                if d == Some(r_arg) {
                    break;
                }
            }
            let Some(ai) = found_ai else {
                continue;
            };
            let a = &instrs[ai];
            if jump_target_in(a.pc, c.pc) {
                continue;
            }
            if used_elsewhere(r_arg, [a.pc, b.pc]) {
                continue;
            }
            if sites.contains_key(&a.pc) || sites.contains_key(&c.pc) {
                continue;
            }
            sites.insert(a.pc, ConsumeSite::Local);
            sites.insert(c.pc, ConsumeSite::StoreSource);
            break;
        }
    }
    sites
}

/// GM-14 / VL-03: straight-line constructor-restored local consumption
/// (`n = Node { value: i, next: Option::Some(n) }`). When `LOAD_VAR r0, S` feeds a
/// chain of `MAKE_TUPLE`/`MAKE_RECORD`/`MAKE_ADT` instructions - each chain
/// register used exactly once, by the next link, and nowhere else in the
/// function - whose final result is stored straight back by `STORE_VAR S`, the
/// load moves `S` out of `frame.locals` instead of deep-copying it and the store
/// moves the result in. Without this, every such assignment physically copies
/// and then retires the whole previous value: O(size) work per Step.
/// Barriers are those of WP-P1-02B: no jump, return or call between the load
/// and the store, no jump target inside the range, no other load/store of `S`,
/// no planned record-field move on `S`, `S` not a borrowed root, and no pc
/// already claimed by another plan. A terminal error between the load and the
/// store releases the frame (locals are not observable afterwards), so the
/// move is unobservable. Steps and every other counter are unchanged.
fn plan_constructor_local_moves(
    f: &FunctionBytecode,
    accumulator_sites: &HashMap<usize, ConsumeSite>,
    field_moves: &HashMap<usize, FieldMoveSite>,
    sites: &mut HashMap<usize, ConsumeSite>,
) {
    #[cfg(test)]
    if VM_TEST_DISABLE_CONSTRUCTOR_MOVES.with(|c| c.get()) {
        return;
    }
    let is_constructor = |op: Option<Opcode>| {
        matches!(
            op,
            Some(Opcode::MakeTuple) | Some(Opcode::MakeRecord) | Some(Opcode::MakeAdt)
        )
    };
    let mut instrs = Vec::new();
    let Ok(mut jumps) = scan_function_bytecode(f, Some(&mut instrs)) else {
        return;
    };
    if !instrs.iter().any(|i| is_constructor(i.opcode)) {
        return;
    }
    jumps.sort_unstable();
    let symbol_of =
        |sid: Option<&u16>| sid.and_then(|sid| f.symbol_ids.get(*sid as usize).copied());
    let borrowed_roots: HashSet<SymbolId> =
        f.borrowed_paths.iter().map(|bp| bp.path.root).collect();
    let jump_target_in = |lo: usize, hi: usize| {
        let k = jumps.partition_point(|&t| t <= lo);
        jumps.get(k).is_some_and(|&t| t <= hi)
    };
    let mut reg_pcs: HashMap<u16, Vec<usize>> = HashMap::new();
    for ins in &instrs {
        for &r in &ins.u16s {
            reg_pcs.entry(r).or_default().push(ins.pc);
        }
    }
    let used_elsewhere = |reg: u16, allowed: [usize; 2]| {
        reg_pcs
            .get(&reg)
            .is_some_and(|pcs| pcs.iter().any(|pc| !allowed.contains(pc)))
    };
    let claimed = |sites: &HashMap<usize, ConsumeSite>, pc: usize| {
        sites.contains_key(&pc) || accumulator_sites.contains_key(&pc)
    };

    for (ai, a) in instrs.iter().enumerate() {
        if a.opcode != Some(Opcode::LoadVar) {
            continue;
        }
        let (Some(&r0), Some(local)) = (a.u16s.first(), symbol_of(a.u16s.get(1))) else {
            continue;
        };
        if borrowed_roots.contains(&local) {
            continue;
        }
        let (mut reg, mut reg_def_pc, mut links) = (r0, a.pc, 0usize);
        let mut store = None;
        for p in &instrs[ai + 1..] {
            let Some(op) = p.opcode else {
                break;
            };
            if matches!(
                op,
                Opcode::Jmp | Opcode::JmpIf | Opcode::Ret | Opcode::Call | Opcode::ClosureCall
            ) {
                break;
            }
            if field_moves
                .get(&p.pc)
                .is_some_and(|site| site.local_symbol == local)
            {
                break;
            }
            if op == Opcode::LoadVar && symbol_of(p.u16s.get(1)) == Some(local) {
                break;
            }
            if op == Opcode::StoreVar && symbol_of(p.u16s.first()) == Some(local) {
                if links > 0 && p.u16s.get(1) == Some(&reg) {
                    store = Some(p);
                }
                break;
            }
            let (def, uses) = operand_defs_uses(op, p);
            let reads = uses.iter().filter(|&&u| u == reg).count();
            if reads > 0 {
                let Some(dst) = def.filter(|_| reads == 1 && is_constructor(Some(op))) else {
                    break;
                };
                if dst == reg || used_elsewhere(reg, [reg_def_pc, p.pc]) {
                    break;
                }
                (reg, reg_def_pc, links) = (dst, p.pc, links + 1);
            } else if def == Some(reg) {
                break;
            }
        }
        let Some(c) = store else {
            continue;
        };
        if jump_target_in(a.pc, c.pc)
            || used_elsewhere(reg, [reg_def_pc, c.pc])
            || claimed(sites, a.pc)
            || claimed(sites, c.pc)
        {
            continue;
        }
        sites.insert(a.pc, ConsumeSite::Local);
        sites.insert(c.pc, ConsumeSite::StoreSource);
    }
}

/// GM-15: CFG local liveness for `LOAD_VAR r, S` (generalizes the GM-14
/// constructor-restored chain). The load moves `S` out of `frame.locals`
/// instead of deep-copying it when, on every CFG path after the load, `S` is
/// redefined by `STORE_VAR S` before any read of `S` (another `LOAD_VAR S`
/// or a planned record-field move on `S`), or the path ends in `RET`.
/// Soundness rests on these facts of this VM: only `LOAD_VAR`, `STORE_VAR`
/// and planned field moves touch `frame.locals`; host bridges receive values,
/// never frames; a frame is retired on `RET` and every frame is retired on a
/// terminal error without being exposed to public callers; Steps and
/// materialization charges never depend on physical copies or Arc refcounts.
/// `S` must not be a borrowed root. Any decode failure or unresolved jump
/// target plans nothing. The register that receives the value keeps the
/// ordinary register-liveness treatment, so a still-live register copy is
/// still copied.
fn plan_liveness_local_moves(
    f: &FunctionBytecode,
    accumulator_sites: &HashMap<usize, ConsumeSite>,
    field_moves: &HashMap<usize, FieldMoveSite>,
    restored_sites: &HashMap<usize, ConsumeSite>,
) -> HashSet<usize> {
    let mut moves = HashSet::new();
    #[cfg(test)]
    if VM_TEST_DISABLE_LIVENESS_MOVES.with(|c| c.get()) {
        return moves;
    }
    let mut instrs = Vec::new();
    if scan_function_bytecode(f, Some(&mut instrs)).is_err() {
        return moves;
    }
    let symbol_of =
        |sid: Option<&u16>| sid.and_then(|sid| f.symbol_ids.get(*sid as usize).copied());
    let borrowed_roots: HashSet<SymbolId> =
        f.borrowed_paths.iter().map(|bp| bp.path.root).collect();
    let mut loads: HashMap<SymbolId, Vec<usize>> = HashMap::new();
    for (idx, ins) in instrs.iter().enumerate() {
        if ins.opcode == Some(Opcode::LoadVar) {
            if let Some(s) = symbol_of(ins.u16s.get(1)) {
                if !borrowed_roots.contains(&s) {
                    loads.entry(s).or_default().push(idx);
                }
            }
        }
    }
    if loads.is_empty() {
        return moves;
    }
    // ponytail: O(instructions x loaded locals) per function; skip planning
    // (ordinary copies) beyond this bound rather than spend unbounded setup time.
    if instrs.len().saturating_mul(loads.len()) > 1 << 24 {
        return moves;
    }
    let Some(successors) = field_move_successors(f, &instrs) else {
        return moves;
    };
    let mut predecessors = vec![Vec::new(); instrs.len()];
    for (idx, succ) in successors.iter().enumerate() {
        for &s in succ {
            predecessors[s].push(idx);
        }
    }
    let mut live_in = vec![false; instrs.len()];
    let mut pending = Vec::new();
    for (local, load_idxs) in loads {
        let reads = |idx: usize| {
            let ins = &instrs[idx];
            (ins.opcode == Some(Opcode::LoadVar) && symbol_of(ins.u16s.get(1)) == Some(local))
                || field_moves
                    .get(&ins.pc)
                    .is_some_and(|site| site.local_symbol == local)
        };
        let kills = |idx: usize| {
            let ins = &instrs[idx];
            ins.opcode == Some(Opcode::StoreVar) && symbol_of(ins.u16s.first()) == Some(local)
        };
        pending.clear();
        for (idx, live) in live_in.iter_mut().enumerate() {
            *live = reads(idx);
            if *live {
                pending.push(idx);
            }
        }
        while let Some(idx) = pending.pop() {
            for &p in &predecessors[idx] {
                if !live_in[p] && !kills(p) {
                    live_in[p] = true;
                    pending.push(p);
                }
            }
        }
        for idx in load_idxs {
            let pc = instrs[idx].pc;
            if restored_sites.contains_key(&pc) || accumulator_sites.contains_key(&pc) {
                continue;
            }
            if successors[idx].iter().all(|&s| !live_in[s]) {
                moves.insert(pc);
            }
        }
    }
    moves
}

/// Exact CFG successors for the already structurally scanned instruction stream.
/// A failed decode or unresolved target cannot authorize a field move.
fn field_move_successors(
    f: &FunctionBytecode,
    instrs: &[InstrOperands],
) -> Option<Vec<Vec<usize>>> {
    let pc_to_idx: HashMap<usize, usize> = instrs
        .iter()
        .enumerate()
        .map(|(idx, ins)| (ins.pc, idx))
        .collect();
    let mut successors = Vec::with_capacity(instrs.len());
    for (idx, ins) in instrs.iter().enumerate() {
        let mut next = Vec::with_capacity(2);
        match ins.opcode? {
            Opcode::Ret => {}
            Opcode::Jmp | Opcode::JmpIf => {
                let conditional = ins.opcode == Some(Opcode::JmpIf);
                let mut cur = f.instr_start + ins.pc + 1 + if conditional { 2 } else { 0 };
                let target = read_u32_le(&f.code, &mut cur).ok()? as usize;
                next.push(*pc_to_idx.get(&target)?);
                if conditional && idx + 1 < instrs.len() {
                    next.push(idx + 1);
                }
            }
            _ if idx + 1 < instrs.len() => next.push(idx + 1),
            _ => {}
        }
        successors.push(next);
    }
    Some(successors)
}

/// Once a snapshot field has been cleared, every reachable use of that
/// register must be a projection of a different field, until a definite
/// redefinition kills the old value on that path. Follow both forward and
/// backward edges; instruction order is not execution order. Reads precede
/// writes for instructions with overlapping source/destination registers.
fn cleared_snapshot_field_is_unobservable(
    instrs: &[InstrOperands],
    successors: &[Vec<usize>],
    def_uses: &[(Option<u16>, Vec<u16>)],
    reg: u16,
    field_idx: usize,
    start: usize,
) -> bool {
    if start >= instrs.len() {
        return true;
    }
    let mut visited = vec![false; instrs.len()];
    let mut pending = vec![start];
    while let Some(idx) = pending.pop() {
        if visited[idx] {
            continue;
        }
        visited[idx] = true;
        let ins = &instrs[idx];
        let (def, uses) = &def_uses[idx];
        if uses.contains(&reg)
            && !(ins.opcode == Some(Opcode::RecordGet)
                && ins.u16s.get(1) == Some(&reg)
                && ins
                    .u16s
                    .get(3)
                    .is_some_and(|&field| usize::from(field) != field_idx))
        {
            return false;
        }
        if *def != Some(reg) {
            pending.extend(successors[idx].iter().copied());
        }
    }
    true
}

/// SHF-P2 / E2: Field-sensitive analysis for record field consumption from a local.
fn plan_record_field_consumption(f: &FunctionBytecode) -> HashMap<usize, FieldMoveSite> {
    let mut sites = HashMap::new();
    let mut instrs = Vec::new();
    let Ok(mut jumps) = scan_function_bytecode(f, Some(&mut instrs)) else {
        return sites;
    };
    if !instrs.iter().any(|i| i.opcode == Some(Opcode::RecordGet)) {
        return sites;
    }
    jumps.sort_unstable();
    let Some(successors) = field_move_successors(f, &instrs) else {
        return sites;
    };
    let def_uses: Vec<_> = instrs
        .iter()
        .map(|ins| {
            ins.opcode
                .map(|op| operand_defs_uses(op, ins))
                .unwrap_or((None, Vec::new()))
        })
        .collect();

    let symbol_of =
        |sid: Option<&u16>| sid.and_then(|sid| f.symbol_ids.get(*sid as usize).copied());
    let borrowed_roots: HashSet<SymbolId> =
        f.borrowed_paths.iter().map(|bp| bp.path.root).collect();
    let jump_target_in = |lo: usize, hi: usize| {
        let k = jumps.partition_point(|&t| t <= lo);
        jumps.get(k).is_some_and(|&t| t <= hi)
    };

    // Check each candidate RECORD_GET
    for (i, ins) in instrs.iter().enumerate() {
        if ins.opcode != Some(Opcode::RecordGet) {
            continue;
        }
        let Some(&r_src) = ins.u16s.get(1) else {
            continue;
        };
        let Some(&field_idx_u16) = ins.u16s.get(3) else {
            continue;
        };
        let field_idx = field_idx_u16 as usize;

        // Trace definition of r_src backward in straight-line code to LOAD_VAR local
        let mut load_idx = None;
        let mut local_opt = None;
        for prev in (0..i).rev() {
            let prev_ins = &instrs[prev];
            if prev_ins.opcode == Some(Opcode::LoadVar) && prev_ins.u16s.first() == Some(&r_src) {
                load_idx = Some(prev);
                local_opt = symbol_of(prev_ins.u16s.get(1));
                break;
            }
            // If r_src is defined by something else or if a barrier occurs, stop
            let (d, _) = if let Some(op) = prev_ins.opcode {
                operand_defs_uses(op, prev_ins)
            } else {
                (None, Vec::new())
            };
            if d == Some(r_src) {
                break;
            }
            if matches!(
                prev_ins.opcode,
                Some(Opcode::Jmp) | Some(Opcode::JmpIf) | Some(Opcode::Ret)
            ) {
                break;
            }
        }

        let (Some(li), Some(local_sym)) = (load_idx, local_opt) else {
            continue;
        };
        if borrowed_roots.contains(&local_sym) {
            continue;
        }

        // Gap 2A: Verify no STORE_VAR to local_sym occurs between li and i
        let mut local_overwritten_between_load_and_get = false;
        for mid_ins in &instrs[(li + 1)..i] {
            if mid_ins.opcode == Some(Opcode::StoreVar)
                && symbol_of(mid_ins.u16s.first()) == Some(local_sym)
            {
                local_overwritten_between_load_and_get = true;
                break;
            }
        }
        if local_overwritten_between_load_and_get {
            continue;
        }

        // Find the restoring STORE_VAR (or straight-line RET in non-main helper
        // functions where the local dies with the frame) following RECORD_GET.
        let mut store_idx = None;
        for (next, next_ins) in instrs.iter().enumerate().skip(i + 1) {
            if next_ins.opcode == Some(Opcode::Ret) {
                if f.name != "main" {
                    store_idx = Some(next);
                }
                break;
            }
            if matches!(next_ins.opcode, Some(Opcode::Jmp) | Some(Opcode::JmpIf)) {
                break;
            }
            if next_ins.opcode == Some(Opcode::StoreVar)
                && symbol_of(next_ins.u16s.first()) == Some(local_sym)
            {
                store_idx = Some(next);
                break;
            }
        }
        let Some(si) = store_idx else {
            continue;
        };

        // Find earliest LOAD_VAR local_sym in the straight-line block preceding li
        let mut earliest_idx = li;
        for prev in (0..li).rev() {
            let prev_ins = &instrs[prev];
            if matches!(
                prev_ins.opcode,
                Some(Opcode::Jmp) | Some(Opcode::JmpIf) | Some(Opcode::Ret)
            ) {
                break;
            }
            if prev_ins.opcode == Some(Opcode::StoreVar)
                && symbol_of(prev_ins.u16s.first()) == Some(local_sym)
            {
                break;
            }
            if prev_ins.opcode == Some(Opcode::LoadVar)
                && symbol_of(prev_ins.u16s.get(1)) == Some(local_sym)
            {
                // Ensure no jump lands between prev and earliest_idx
                if jump_target_in(prev_ins.pc, instrs[earliest_idx].pc) {
                    break;
                }
                earliest_idx = prev;
            }
        }

        // Control-flow barrier check: no jump targets anywhere strictly inside the window (earliest_idx to si)
        if jump_target_in(instrs[earliest_idx].pc, instrs[si].pc) {
            continue;
        }

        // Collect all definitions (reg, def_idx) loaded from local_sym in [earliest_idx..si]
        let mut defs: Vec<(u16, usize)> = Vec::new();
        for (scan_idx, scan_ins) in instrs.iter().enumerate().take(si).skip(earliest_idx) {
            if scan_ins.opcode == Some(Opcode::LoadVar)
                && symbol_of(scan_ins.u16s.get(1)) == Some(local_sym)
            {
                if let Some(&r) = scan_ins.u16s.first() {
                    defs.push((r, scan_idx));
                }
            }
        }

        // Verify each (reg, def_idx) definition:
        // 1. If def_idx < i: prove reaching definition at move site i (reg not redefined in (def_idx..i)).
        // 2. Scan all uses from def_idx + 1 until a redefinition of reg or end of function.
        //    - If reg is used, it MUST only be RECORD_GET for a field OTHER than field_idx
        //      (or the candidate RECORD_GET itself at i when reg == r_src).
        //    - Any other use (or reading field_idx after i) invalidates the optimization.
        // 3. For registers defined after i (def_idx > i), field_idx in local_sym has already been
        //    moved out (set to Value::Unit). Therefore, loading local_sym after i and reading field_idx
        //    would observe Unit. Scan to verify no use reads field_idx.
        let mut safe_allowed = std::collections::BTreeSet::new();
        let mut all_definitions_safe = true;
        let mut cleared_snapshots = Vec::new();

        for (reg, def_idx) in defs {
            // Verify reaching definition at instruction i if defined before i
            if def_idx < i {
                let mut redefined_before_i = false;
                for mid_ins in &instrs[(def_idx + 1)..i] {
                    let (d, _) = if let Some(op) = mid_ins.opcode {
                        operand_defs_uses(op, mid_ins)
                    } else {
                        (None, Vec::new())
                    };
                    if d == Some(reg) {
                        redefined_before_i = true;
                        break;
                    }
                }
                if redefined_before_i {
                    // Register was overwritten before move site; cannot be part of the valid snapshot at i
                    all_definitions_safe = false;
                    break;
                }
            }

            // Scan uses strictly after def_idx.
            // In straight-line code up to si, instructions are checked linearly.
            // Beyond si (where jumps/branches may occur), a linear redefinition of reg cannot be assumed
            // to kill the register on other CFG branches! Therefore, if reg survives beyond si
            // (i.e. not proven dead at si by CFG backward liveness), we must ensure it cannot observe field_idx
            // on ANY path.
            let mut def_safe = true;
            for scan_ins in instrs.iter().skip(def_idx + 1) {
                let (scan_d, scan_u) = if let Some(op) = scan_ins.opcode {
                    operand_defs_uses(op, scan_ins)
                } else {
                    (None, Vec::new())
                };

                if scan_u.contains(&reg) {
                    if scan_ins.opcode == Some(Opcode::RecordGet)
                        && scan_ins.u16s.get(1) == Some(&reg)
                    {
                        let f_idx = scan_ins.u16s.get(3).copied().unwrap_or(0) as usize;
                        if f_idx == field_idx && scan_ins.pc != ins.pc {
                            def_safe = false;
                            break;
                        }
                    } else {
                        // Any other use of this record snapshot (e.g. argument, sequence, tuple, etc.)
                        def_safe = false;
                        break;
                    }
                }

                // If within the straight-line block [def_idx..=si], redefinition safely ends the lifetime
                // because no jumps enter or leave this straight-line window.
                if scan_d == Some(reg) && scan_ins.pc <= instrs[si].pc {
                    break;
                }
            }

            if !def_safe {
                all_definitions_safe = false;
                break;
            }

            // Existing snapshots are cleared at i. A snapshot loaded from the
            // temporarily cleared local after i is equally tainted, even
            // though it is not in the runtime's allowed-register list.
            if def_idx <= i {
                safe_allowed.insert(reg);
                // RECORD_GET writes its destination after clearing snapshots.
                if def_uses[i].0 != Some(reg) {
                    cleared_snapshots.push((reg, i + 1));
                }
            } else {
                cleared_snapshots.push((reg, def_idx + 1));
            }
        }

        // A suffix scan, even combined with live-out at the restoring store,
        // is insufficient: a live snapshot can reach an earlier instruction
        // through a backedge. Prove unobservability from each actual taint
        // point until a definite register redefinition on every path.
        let cfg_liveness_safe = all_definitions_safe
            && cleared_snapshots.iter().all(|&(reg, start)| {
                cleared_snapshot_field_is_unobservable(
                    &instrs,
                    &successors,
                    &def_uses,
                    reg,
                    field_idx,
                    start,
                )
            });

        if all_definitions_safe && cfg_liveness_safe && safe_allowed.contains(&r_src) {
            let allowed_registers: Vec<u16> = safe_allowed.into_iter().collect();
            sites.insert(
                ins.pc,
                FieldMoveSite {
                    local_symbol: local_sym,
                    field_idx,
                    allowed_registers,
                },
            );
        }
    }

    sites
}

/// Accepts an accumulator triple
///   a: `LOAD_VAR rX, S` ... b: `SEQUENCE_PUSH rZ, rX, rV` or
///   `SEQUENCE_POP rZ, rX`  c: `STORE_VAR S, rZ`
/// only when every condition holds (anything else keeps the copying path):
///  C1 `rX` appears as an operand in no instruction except `a` and `b`;
///  C2 `rZ` appears as an operand in no instruction except `b` and `c`;
///     every `u16` operand counts (registers, symbol ids, counts, immediates):
///     a collision can only reject an optimization, never enable one;
///  C3 `c` immediately follows `b`; no `JMP`/`JMP_IF`/`RET` strictly between `a` and `b`;
///  C4 no jump target `t` with `a < t <= c`: `b` and `c` only run right after `a`;
///  C5 no other `LOAD_VAR`/`STORE_VAR` of `S` strictly between `a` and `c`;
///  C6 no borrowed path of the function is rooted at `S`;
///  and the registers do not overlap (`rX != rZ`, push-only `rV` distinct from both).
///
/// Complexity (SHF-P3-FIX1): one canonical decode, one pass building a register-use
/// index, one sort of the jump targets and one forward pass that answers every
/// condition from indexes instead of rescanning the function per candidate:
/// O(I + U + B + J log J) time and O(I + U + B + J) space for `I` instructions,
/// `U` decoded `u16` operands, `B` borrowed paths and `J` jump targets.
fn plan_function(f: &FunctionBytecode) -> HashMap<usize, ConsumeSite> {
    let mut sites = HashMap::new();
    let mut instrs = Vec::new();
    let Ok(mut jumps) = scan_function_bytecode(f, Some(&mut instrs)) else {
        return sites;
    };
    // No sequence update: the loop cannot insert a site; skip its indexes.
    if !instrs
        .iter()
        .any(|i| matches!(i.opcode, Some(Opcode::SequencePush | Opcode::SequencePop)))
    {
        return sites;
    }
    jumps.sort_unstable();
    let symbol_of =
        |sid: Option<&u16>| sid.and_then(|sid| f.symbol_ids.get(*sid as usize).copied());
    // C1/C2: up to three distinct PCs per u16 value (`None` = more than three).
    // Three suffice: a value used at three distinct PCs is used outside any
    // two-PC allowance.
    let mut uses: HashMap<u16, Option<Vec<usize>>> = HashMap::new();
    for i in &instrs {
        for &v in &i.u16s {
            let entry = uses.entry(v).or_insert_with(|| Some(Vec::new()));
            if let Some(pcs) = entry {
                if pcs.last() != Some(&i.pc) {
                    if pcs.len() == 3 {
                        *entry = None;
                    } else {
                        pcs.push(i.pc);
                    }
                }
            }
        }
    }
    let used_elsewhere = |reg: u16, allowed: [usize; 2]| match uses.get(&reg) {
        Some(Some(pcs)) => pcs.iter().any(|pc| !allowed.contains(pc)),
        Some(None) => true,
        None => false,
    };
    // C4: is there a jump target `t` with `lo < t <= hi`?
    let jump_target_in = |lo: usize, hi: usize| {
        let k = jumps.partition_point(|&t| t <= lo);
        jumps.get(k).is_some_and(|&t| t <= hi)
    };
    let borrowed_roots: HashSet<SymbolId> =
        f.borrowed_paths.iter().map(|bp| bp.path.root).collect();
    // Forward-pass state, always describing instructions strictly before `bi`.
    let mut last_load_into: HashMap<u16, usize> = HashMap::new();
    let mut last_access_of: HashMap<SymbolId, usize> = HashMap::new();
    let mut last_barrier: Option<usize> = None;
    for (bi, b) in instrs.iter().enumerate() {
        if matches!(b.opcode, Some(Opcode::SequencePush | Opcode::SequencePop)) {
            if let Some(ai) = accept_candidate(
                &instrs,
                bi,
                &last_load_into,
                &last_access_of,
                last_barrier,
                &symbol_of,
                &used_elsewhere,
                &jump_target_in,
                &borrowed_roots,
            ) {
                sites.insert(instrs[ai].pc, ConsumeSite::Local);
                sites.insert(b.pc, ConsumeSite::SequenceOperand);
                sites.insert(instrs[bi + 1].pc, ConsumeSite::StoreSource);
            }
        }
        match b.opcode {
            Some(Opcode::LoadVar) => {
                if let Some(&dst) = b.u16s.first() {
                    last_load_into.insert(dst, bi);
                }
                if let Some(sym) = symbol_of(b.u16s.get(1)) {
                    last_access_of.insert(sym, bi);
                }
            }
            Some(Opcode::StoreVar) => {
                if let Some(sym) = symbol_of(b.u16s.first()) {
                    last_access_of.insert(sym, bi);
                }
            }
            Some(Opcode::Jmp) | Some(Opcode::JmpIf) | Some(Opcode::Ret) => {
                last_barrier = Some(bi);
            }
            _ => {}
        }
    }
    sites
}

/// One candidate of `plan_function`, answered from its indexes; returns the
/// index of `a` when C1-C6 and register non-overlap all hold.
#[allow(clippy::too_many_arguments)]
fn accept_candidate(
    instrs: &[InstrOperands],
    bi: usize,
    last_load_into: &HashMap<u16, usize>,
    last_access_of: &HashMap<SymbolId, usize>,
    last_barrier: Option<usize>,
    symbol_of: &impl Fn(Option<&u16>) -> Option<SymbolId>,
    used_elsewhere: &impl Fn(u16, [usize; 2]) -> bool,
    jump_target_in: &impl Fn(usize, usize) -> bool,
    borrowed_roots: &HashSet<SymbolId>,
) -> Option<usize> {
    let b = &instrs[bi];
    let (rz, rx, rv) = match (b.opcode, b.u16s.as_slice()) {
        (Some(Opcode::SequencePush), &[rz, rx, rv]) => (rz, rx, Some(rv)),
        (Some(Opcode::SequencePop), &[rz, rx]) => (rz, rx, None),
        _ => return None,
    };
    let c = instrs.get(bi + 1)?;
    if c.opcode != Some(Opcode::StoreVar) || c.u16s.get(1) != Some(&rz) {
        return None;
    }
    // Nearest preceding `LOAD_VAR` whose destination is `rX`.
    let ai = *last_load_into.get(&rx)?;
    let a = &instrs[ai];
    let local = symbol_of(a.u16s.get(1))?;
    let stored = symbol_of(c.u16s.first())?;
    let accepted = local == stored
        && rx != rz
        && rv.is_none_or(|r| r != rx && r != rz)
        && !used_elsewhere(rx, [a.pc, b.pc])
        && !used_elsewhere(rz, [b.pc, c.pc])
        // C3: no barrier strictly between `a` and `b` (`a` itself is a LOAD_VAR).
        && last_barrier.is_none_or(|k| k < ai)
        && !jump_target_in(a.pc, c.pc)
        // C5: `a` is the last access of `S` before `b` (`b` accesses no local).
        && last_access_of.get(&local) == Some(&ai)
        && !borrowed_roots.contains(&local);
    accepted.then_some(ai)
}

/// Slow reference planner: original pre-FIX1 scan-based push oracle, extended
/// independently to recognize pop triples for differential tests.
#[cfg(test)]
fn plan_function_reference(f: &FunctionBytecode) -> HashMap<usize, ConsumeSite> {
    let mut sites = HashMap::new();
    let mut instrs = Vec::new();
    let Ok(jumps) = scan_function_bytecode(f, Some(&mut instrs)) else {
        return sites;
    };
    let symbol_of =
        |sid: Option<&u16>| sid.and_then(|sid| f.symbol_ids.get(*sid as usize).copied());
    let used_elsewhere = |reg: u16, allowed: [usize; 2]| {
        instrs
            .iter()
            .any(|i| !allowed.contains(&i.pc) && i.u16s.contains(&reg))
    };
    for (bi, b) in instrs.iter().enumerate() {
        let (rz, rx, distinct_value) = match b.opcode {
            Some(Opcode::SequencePush) => {
                let [rz, rx, rv] = b.u16s[..] else { continue };
                (rz, rx, rv != rx && rv != rz)
            }
            Some(Opcode::SequencePop) => {
                let [rz, rx] = b.u16s[..] else { continue };
                (rz, rx, true)
            }
            _ => continue,
        };
        let Some(c) = instrs.get(bi + 1) else {
            continue;
        };
        if c.opcode != Some(Opcode::StoreVar) || c.u16s.get(1) != Some(&rz) {
            continue;
        }
        let Some(ai) = (0..bi).rev().find(|&k| {
            instrs[k].opcode == Some(Opcode::LoadVar) && instrs[k].u16s.first() == Some(&rx)
        }) else {
            continue;
        };
        let a = &instrs[ai];
        let (Some(local), Some(stored)) = (symbol_of(a.u16s.get(1)), symbol_of(c.u16s.first()))
        else {
            continue;
        };
        let accepted = local == stored
            && rx != rz
            && distinct_value
            && !used_elsewhere(rx, [a.pc, b.pc])
            && !used_elsewhere(rz, [b.pc, c.pc])
            && !instrs[ai + 1..bi].iter().any(|i| {
                matches!(
                    i.opcode,
                    Some(Opcode::Jmp) | Some(Opcode::JmpIf) | Some(Opcode::Ret)
                )
            })
            && !jumps.iter().any(|&t| t > a.pc && t <= c.pc)
            && !instrs[ai + 1..bi].iter().any(|i| match i.opcode {
                Some(Opcode::LoadVar) => symbol_of(i.u16s.get(1)) == Some(local),
                Some(Opcode::StoreVar) => symbol_of(i.u16s.first()) == Some(local),
                _ => false,
            })
            && !f.borrowed_paths.iter().any(|bp| bp.path.root == local);
        if accepted {
            sites.insert(a.pc, ConsumeSite::Local);
            sites.insert(b.pc, ConsumeSite::SequenceOperand);
            sites.insert(c.pc, ConsumeSite::StoreSource);
        }
    }
    sites
}

/// SEP-W5R / GAP-04: the pattern planners assume a register they move out of
/// (`STORE_VAR` source, `SEQUENCE_PUSH`/`SEQUENCE_POP` sequence operand) is
/// never read again, which holds for the plain lowering but not for bytecode
/// that reuses a register (O1 available-value elimination, or any other
/// producer). Keep such a move only when CFG liveness proves the register dead
/// after the instruction; otherwise the ordinary copying path runs.
fn retain_dead_register_moves(
    f: &FunctionBytecode,
    dead: &HashMap<usize, Vec<u16>>,
    sites: &mut HashMap<usize, ConsumeSite>,
) {
    if sites.is_empty() {
        return;
    }
    let mut instrs = Vec::new();
    if scan_function_bytecode(f, Some(&mut instrs)).is_err() {
        sites.clear();
        return;
    }
    let moved_reg: HashMap<usize, Option<u16>> = instrs
        .iter()
        .map(|i| (i.pc, i.u16s.get(1).copied()))
        .collect();
    sites.retain(|pc, site| {
        if *site == ConsumeSite::Local {
            return true;
        }
        match moved_reg.get(pc).copied().flatten() {
            Some(r) => dead.get(pc).is_some_and(|ops| ops.contains(&r)),
            None => false,
        }
    });
}

/// Moves a value out of a register, leaving it `Uninitialized` (never
/// `Value::Unit`). Same errors, in the same order, as `get_reg`.
fn take_reg(vm: &mut ExecState<'_>, frame_idx: usize, r: u16) -> Result<Value, RuntimeError> {
    match vm
        .callstack
        .get_mut(frame_idx)
        .and_then(|fr| fr.regs.get_mut(r as usize))
    {
        Some(slot @ RegisterSlot::Value(_)) => {
            match std::mem::replace(slot, RegisterSlot::Uninitialized) {
                RegisterSlot::Value(v) => Ok(v),
                RegisterSlot::Uninitialized => unreachable!("matched Value above"),
            }
        }
        Some(RegisterSlot::Uninitialized) => Err(RuntimeError::BadFormat(format!(
            "read uninitialized reg r{}",
            r
        ))),
        None => Err(RuntimeError::BadFormat(format!("read invalid reg r{}", r))),
    }
}

/// Collect operands in encoded order, moving a dead register only at its last
/// occurrence in this instruction. This preserves duplicate operands and the
/// first-error order of the original per-operand suffix scan.
///
/// Avoid quadratic scans of long argument/constructor lists: the ordered map
/// indexes the last position of every eligible source in O((N+D) log(D+1))
/// time and O(D) auxiliary space (N sources, D dead registers). The tiny-list
/// path has a fixed bound of eight operands and avoids an extra allocation.
/// Neither path changes the logical quota contract or grants a move that the
/// liveness plan did not authorize.
fn collect_register_values(
    vm: &mut ExecState<'_>,
    frame_idx: usize,
    sources: &[u16],
    dead_ops: Option<&[u16]>,
) -> Result<Vec<Value>, RuntimeError> {
    let mut values = TemporaryValues(Vec::with_capacity(sources.len()));
    let Some(dead) = dead_ops.filter(|ops| !ops.is_empty()) else {
        for &r in sources {
            values.0.push(get_reg(vm, frame_idx, r)?);
        }
        return Ok(values.into_values());
    };
    if sources.len() <= 8 {
        for (idx, &r) in sources.iter().enumerate() {
            let value = if dead.contains(&r) && !sources[idx + 1..].contains(&r) {
                take_reg(vm, frame_idx, r)?
            } else {
                get_reg(vm, frame_idx, r)?
            };
            values.0.push(value);
        }
    } else {
        let mut last_uses: BTreeMap<u16, Option<usize>> = dead.iter().map(|&r| (r, None)).collect();
        for (idx, &r) in sources.iter().enumerate() {
            if let Some(last) = last_uses.get_mut(&r) {
                *last = Some(idx);
            }
        }
        for (idx, &r) in sources.iter().enumerate() {
            let value = if last_uses.get(&r) == Some(&Some(idx)) {
                take_reg(vm, frame_idx, r)?
            } else {
                get_reg(vm, frame_idx, r)?
            };
            values.0.push(value);
        }
    }
    Ok(values.into_values())
}

fn get_reg(vm: &ExecState<'_>, frame_idx: usize, r: u16) -> Result<Value, RuntimeError> {
    get_reg_ref(vm, frame_idx, r).map(clone_vm_value)
}

fn get_reg_ref<'a>(
    vm: &'a ExecState<'_>,
    frame_idx: usize,
    r: u16,
) -> Result<&'a Value, RuntimeError> {
    match vm
        .callstack
        .get(frame_idx)
        .and_then(|fr| fr.regs.get(r as usize))
    {
        Some(RegisterSlot::Value(v)) => Ok(v),
        Some(RegisterSlot::Uninitialized) => Err(RuntimeError::BadFormat(format!(
            "read uninitialized reg r{}",
            r
        ))),
        None => Err(RuntimeError::BadFormat(format!("read invalid reg r{}", r))),
    }
}

fn set_reg(vm: &mut ExecState<'_>, frame_idx: usize, r: u16, v: Value) -> Result<(), RuntimeError> {
    if let Some(frame) = vm.callstack.get_mut(frame_idx) {
        write_reg(frame, r as usize, v, &vm.config.quotas)?;
    } else {
        retire_value(v);
    }
    Ok(())
}

fn write_reg(
    frame: &mut Frame,
    r: usize,
    v: Value,
    quotas: &RuntimeQuotas,
) -> Result<(), RuntimeError> {
    if frame.regs.len() <= r {
        let required = r + 1;
        if let Err(error) = enforce_quota(quotas, QuotaKind::Registers, required) {
            retire_value(v);
            return Err(error);
        }
        frame.regs.resize(required, RegisterSlot::Uninitialized);
    }
    retire_register(std::mem::replace(
        &mut frame.regs[r],
        RegisterSlot::Value(v),
    ));
    Ok(())
}

/// SPQ-1H H8 (OD-03 Model D): deterministically charge `base + extra` logical
/// copied-byte or element-materialization work units to `QuotaKind::Steps`
/// before allocating or mutating the destination container. Uses checked
/// arithmetic so overflow fails closed with `QuotaExceeded { kind: Steps, used: usize::MAX }`.
fn charge_materialization_work(
    vm: &mut ExecState<'_>,
    base: usize,
    extra: usize,
) -> Result<(), RuntimeError> {
    let Some(total) = base.checked_add(extra) else {
        let limit = vm
            .arg_governor
            .as_ref()
            .map(|g| {
                g.budget(crate::arg_policy::ArgResource::Steps)
                    .min(usize::MAX as u64) as usize
            })
            .unwrap_or(vm.config.quotas.max_steps);
        return Err(RuntimeError::QuotaExceeded(QuotaExceeded {
            kind: QuotaKind::Steps,
            limit,
            used: usize::MAX,
        }));
    };
    if total == 0 {
        return Ok(());
    }
    charge_steps(vm, total)
}

fn charge_steps(vm: &mut ExecState<'_>, amount: usize) -> Result<(), RuntimeError> {
    if adaptive_charge(
        vm,
        crate::arg_policy::ArgResource::Steps,
        QuotaKind::Steps,
        amount as u64,
    )? {
        *vm.steps = vm
            .arg_governor
            .as_ref()
            .expect("adaptive governor")
            .used(crate::arg_policy::ArgResource::Steps) as usize;
    } else {
        *vm.steps = charge_counter_by(
            *vm.steps,
            vm.config.quotas.max_steps,
            QuotaKind::Steps,
            amount,
        )?;
    }
    Ok(())
}

fn enforce_quota(quotas: &RuntimeQuotas, kind: QuotaKind, used: usize) -> Result<(), RuntimeError> {
    if let Some(exceeded) = quotas.exceed(kind, used) {
        return Err(RuntimeError::QuotaExceeded(exceeded));
    }
    Ok(())
}

/// Shared execution-counter charging primitive (originally #1759, now also
/// #1900): the one place any of `sm-vm`'s execution-wide quota counters is
/// incremented. Overflow-safe by construction: `used.checked_add(1)` never
/// wraps. When the increment itself would overflow (`used` was already
/// `usize::MAX`), this fails closed with the same `RuntimeError::
/// QuotaExceeded` channel, reporting `used: usize::MAX` as SATURATED
/// REPORTING for that one unrepresentable attempted-usage case only - never
/// a silent wraparound, never a new error channel.
///
/// Currently used by: `Steps`, `Calls` (#1759), `EffectCalls` (#1900).
/// VM execution mechanics, not public quota vocabulary - stays private here
/// rather than moving to `sm-runtime-core`.
fn charge_counter(used: usize, limit: usize, kind: QuotaKind) -> Result<usize, RuntimeError> {
    charge_counter_by(used, limit, kind, 1)
}

fn charge_counter_by(
    used: usize,
    limit: usize,
    kind: QuotaKind,
    amount: usize,
) -> Result<usize, RuntimeError> {
    match used.checked_add(amount) {
        Some(next) if next > limit => Err(RuntimeError::QuotaExceeded(QuotaExceeded {
            kind,
            limit,
            used: next,
        })),
        Some(next) => Ok(next),
        None => Err(RuntimeError::QuotaExceeded(QuotaExceeded {
            kind,
            limit,
            used: usize::MAX,
        })),
    }
}

/// #1900 (FA-08-011): reuses the shared `charge_counter` primitive instead
/// of an unchecked `vm.effect_calls + 1`, which wrapped silently in release
/// builds once the counter neared `usize::MAX`. Call sites, ordering
/// relative to capability checks, and host dispatch are unchanged - this
/// only replaces how the counter itself is incremented.
fn bump_effect_calls(vm: &mut ExecState<'_>) -> Result<(), RuntimeError> {
    if adaptive_charge(
        vm,
        crate::arg_policy::ArgResource::EffectCalls,
        QuotaKind::EffectCalls,
        1,
    )? {
        *vm.effect_calls = vm
            .arg_governor
            .as_ref()
            .expect("adaptive governor")
            .used(crate::arg_policy::ArgResource::EffectCalls) as usize;
        return Ok(());
    }
    let limit = vm.config.quotas.max_effect_calls;
    *vm.effect_calls = charge_counter(*vm.effect_calls, limit, QuotaKind::EffectCalls)?;
    Ok(())
}

fn as_quad(v: Value) -> Result<QuadVal, RuntimeError> {
    if let Value::Quad(q) = v {
        Ok(q)
    } else {
        Err(RuntimeError::TypeMismatchRuntime(
            "expected quad".to_string(),
        ))
    }
}

fn as_bool(v: Value) -> Result<bool, RuntimeError> {
    if let Value::Bool(b) = v {
        Ok(b)
    } else {
        Err(RuntimeError::TypeMismatchRuntime(
            "expected bool".to_string(),
        ))
    }
}

fn as_i32(v: Value) -> Result<i32, RuntimeError> {
    if let Value::I32(x) = v {
        Ok(x)
    } else {
        Err(RuntimeError::TypeMismatchRuntime(
            "expected i32".to_string(),
        ))
    }
}

fn as_u32(v: Value) -> Result<u32, RuntimeError> {
    if let Value::U32(x) = v {
        Ok(x)
    } else {
        Err(RuntimeError::TypeMismatchRuntime(
            "expected u32".to_string(),
        ))
    }
}

/// SHF-3A2 (#2008): `semantic.compiler.u32/0.1` arithmetic. `+ - *` are
/// checked: a result outside `0..=u32::MAX` is `ArithmeticOverflow` (never a
/// wrapped or saturated value). `/ %` by zero is `DivisionByZero`; with a
/// non-zero divisor unsigned division cannot overflow.
fn u32_arith(opcode: Opcode, l: u32, r: u32) -> Result<u32, RuntimeError> {
    let overflow = RuntimeError::Trap(RuntimeTrap::ArithmeticOverflow);
    match opcode {
        Opcode::AddU32 => l.checked_add(r).ok_or(overflow),
        Opcode::SubU32 => l.checked_sub(r).ok_or(overflow),
        Opcode::MulU32 => l.checked_mul(r).ok_or(overflow),
        Opcode::DivU32 | Opcode::ModU32 => {
            if r == 0 {
                return Err(RuntimeError::Trap(RuntimeTrap::DivisionByZero));
            }
            Ok(if opcode == Opcode::DivU32 {
                l / r
            } else {
                l % r
            })
        }
        other => Err(RuntimeError::TypeMismatchRuntime(format!(
            "{other:?} is not a u32 arithmetic opcode"
        ))),
    }
}

fn as_f64(v: Value) -> Result<f64, RuntimeError> {
    if let Value::F64(x) = v {
        Ok(x)
    } else {
        Err(RuntimeError::TypeMismatchRuntime(
            "expected f64".to_string(),
        ))
    }
}

fn as_fx(v: Value) -> Result<i32, RuntimeError> {
    if let Value::Fx(x) = v {
        Ok(x)
    } else {
        Err(RuntimeError::TypeMismatchRuntime("expected fx".to_string()))
    }
}

fn map_key_from_value(v: Value) -> Result<MapKey, RuntimeError> {
    match v {
        Value::I32(x) => Ok(MapKey::I32(x)),
        Value::U32(x) => Ok(MapKey::U32(x)),
        Value::Bool(x) => Ok(MapKey::Bool(x)),
        Value::Text(x) => Ok(MapKey::Text(x)),
        Value::Quad(q) => Ok(MapKey::Quad(quad_to_u8(q))),
        other => Err(RuntimeError::TypeMismatchRuntime(format!(
            "map key must be a scalar (i32, u32, bool, text, or quad), got {:?}",
            other
        ))),
    }
}

// Independent per-operation caps bound temporary output even when the caller
// has a high Steps budget. Cells and copied text are also charged to Steps.
const MAX_MAP_KEYS_ENTRIES: usize = 65_536;
const MAX_MAP_KEYS_COPY_BYTES: usize = 1_048_576;

const MAX_RECORD_MAP_KEY_FIELDS: usize = 8;
const MAX_RECORD_MAP_KEY_BYTES: usize = 16_384;

fn map_builtin_arity(capabilities: CapabilityBits, name: &str) -> Option<usize> {
    if capabilities.contains(CapabilityBits::from_bits(CAP_STRUCTURAL_MAP_KEYS)) {
        if let Some(arity) = structural_map_builtin_arity(name) {
            return Some(arity);
        }
    }
    if capabilities.contains(CapabilityBits::from_bits(CAP_MAP_REMOVE))
        && matches!(name, "map_remove" | "$map_record_remove")
    {
        return rev30_builtin(name).map(|(arity, _)| arity);
    }
    (capabilities.contains(CapabilityBits::from_bits(CAP_MAP_OBSERVATION))
        && matches!(name, "map_len" | "map_keys"))
    .then_some(1)
}

fn eval_map_builtin(
    vm: &mut ExecState<'_>,
    frame_idx: usize,
    name: &str,
    regs: &[u16],
) -> Result<Value, RuntimeError> {
    let Value::Map(map) = get_reg_ref(vm, frame_idx, regs[0])? else {
        return Err(RuntimeError::TypeMismatchRuntime(format!(
            "builtin '{name}' argument must be Map"
        )));
    };
    let mut map = map.clone();
    if regs.len() == 1 {
        let record_keys = name.starts_with("$map_record_");
        return eval_map_observation(vm, &map, name.ends_with("_len"), record_keys);
    }
    if name == "map_remove" {
        let key = map_key_from_value(get_reg(vm, frame_idx, regs[1])?)?;
        if map
            .root_key()
            .is_some_and(|root| !same_map_key_family(root, &key))
        {
            return Err(RuntimeError::TypeMismatchRuntime(
                "map_remove key must match the map's scalar key family".to_string(),
            ));
        }
        // One search path, as for the structural calls below.
        charge_steps(vm, map.height() + 2)?;
        charge_scalar_map_access(vm, &key, map.height())?;
        map.remove(&key);
        return Ok(Value::Map(map));
    }

    let Value::Record(record) = get_reg_ref(vm, frame_idx, regs[1])? else {
        return Err(RuntimeError::TypeMismatchRuntime(
            "structural Map access requires a nominal record key".to_string(),
        ));
    };
    let size = record_map_key_size(record)?;
    // An AVL access makes at most height comparisons. The extra units cover
    // construction and comparing the shape against the map's existing root.
    let charge = vm
        .config
        .cost_model
        .structural_map_access(size, map.height());
    charge_steps(vm, charge)?;
    let Value::Record(record) = get_reg_ref(vm, frame_idx, regs[1])? else {
        unreachable!("key register was unchanged while charging Steps");
    };
    let fields = record
        .slots
        .iter()
        .cloned()
        .map(map_key_from_value)
        .collect::<Result<Box<[_]>, _>>()?;
    let key = MapKey::Record(RecordMapKey {
        type_name: record.type_name.clone(),
        fields,
        size,
    });
    if map
        .root_key()
        .is_some_and(|root| !same_map_key_family(root, &key))
    {
        return Err(RuntimeError::TypeMismatchRuntime(
            "structural Map key must match the map's nominal record shape".to_string(),
        ));
    }
    match name {
        "$map_record_contains" => Ok(Value::Bool(map.contains_key(&key))),
        "$map_record_get" => match map.get(&key) {
            Some(value) => Ok(clone_vm_value(value)),
            None => get_reg(vm, frame_idx, regs[2]),
        },
        "$map_record_set" => {
            let value = get_reg(vm, frame_idx, regs[2])?;
            map.insert(key, value);
            Ok(Value::Map(map))
        }
        "$map_record_remove" => {
            map.remove(&key);
            Ok(Value::Map(map))
        }
        _ => unreachable!("the versioned Map call table limits the names"),
    }
}

/// SEP-W5R / GAP-04: encoded size of a Map key, as for record keys.
fn map_key_bytes(key: &MapKey) -> usize {
    match key {
        MapKey::I32(_) | MapKey::U32(_) => 5,
        MapKey::Bool(_) | MapKey::Quad(_) => 2,
        MapKey::Text(t) => t.len().saturating_add(5),
        MapKey::Record(r) => r.size,
    }
}

/// The cost-model charge of one scalar-keyed Map access; nothing (not even a
/// quota check) under models that do not charge it, so their Steps are
/// unchanged.
fn charge_scalar_map_access(
    vm: &mut ExecState<'_>,
    key: &MapKey,
    height: usize,
) -> Result<(), RuntimeError> {
    let extra = vm
        .config
        .cost_model
        .scalar_map_access(map_key_bytes(key), height);
    if extra > 0 {
        charge_steps(vm, extra)?;
    }
    Ok(())
}

fn record_map_key_size(record: &RecordCarrier<Value>) -> Result<usize, RuntimeError> {
    if record.type_name.is_empty() || !(1..=MAX_RECORD_MAP_KEY_FIELDS).contains(&record.slots.len())
    {
        return Err(RuntimeError::TypeMismatchRuntime(
            "a structural Map key requires a nominal record with one to eight scalar fields"
                .to_string(),
        ));
    }
    let limit = MAX_RECORD_MAP_KEY_BYTES;
    let mut size = charge_counter_by(4, limit, QuotaKind::Steps, record.type_name.len())?;
    for field in &record.slots {
        let bytes = match field {
            Value::I32(_) | Value::U32(_) => 5,
            Value::Bool(_) | Value::Quad(_) => 2,
            Value::Text(text) => charge_counter_by(5, limit, QuotaKind::Steps, text.len())?,
            _ => {
                return Err(RuntimeError::TypeMismatchRuntime(
                    "structural Map key fields must be scalar (i32, u32, bool, text, quad)"
                        .to_string(),
                ))
            }
        };
        size = charge_counter_by(size, limit, QuotaKind::Steps, bytes)?;
    }
    Ok(size)
}

fn same_map_key_family(a: &MapKey, b: &MapKey) -> bool {
    match (a, b) {
        (MapKey::Record(a), MapKey::Record(b)) => {
            a.type_name == b.type_name
                && a.fields.len() == b.fields.len()
                && a.fields.iter().zip(&b.fields).all(|(left, right)| {
                    core::mem::discriminant(left) == core::mem::discriminant(right)
                })
        }
        _ => core::mem::discriminant(a) == core::mem::discriminant(b),
    }
}

fn eval_map_observation(
    vm: &mut ExecState<'_>,
    map: &SemMap,
    cardinality_only: bool,
    record_keys: bool,
) -> Result<Value, RuntimeError> {
    if map
        .root_key()
        .is_some_and(|key| matches!(key, MapKey::Record(_)) != record_keys)
    {
        return Err(RuntimeError::TypeMismatchRuntime(
            "map observation requires the declared scalar or nominal record key family".to_string(),
        ));
    }
    if cardinality_only {
        let len = i32::try_from(map.len())
            .map_err(|_| RuntimeError::Trap(RuntimeTrap::ArithmeticOverflow))?;
        return Ok(Value::I32(len));
    }

    charge_counter_by(0, MAX_MAP_KEYS_ENTRIES, QuotaKind::Steps, map.len())?;
    charge_steps(vm, map.len())?;
    let mut keys = Vec::with_capacity(map.len());
    let mut copied_bytes = 0;
    let mut family = None;
    for (key, _) in map.iter() {
        let copy_bytes = match key {
            MapKey::Text(text) => text.len(),
            MapKey::Record(record) => record.size,
            _ => 0,
        };
        copied_bytes = charge_counter_by(
            copied_bytes,
            MAX_MAP_KEYS_COPY_BYTES,
            QuotaKind::Steps,
            copy_bytes,
        )?;
        charge_steps(vm, copy_bytes)?;
        if !same_map_key_family(family.get_or_insert(key), key) {
            return Err(RuntimeError::TypeMismatchRuntime(
                "map_keys requires a homogeneous key family".to_string(),
            ));
        }
        keys.push(map_key_to_value(key)?);
    }
    Ok(Value::Sequence(Arc::new(keys)))
}

fn map_key_to_value(key: &MapKey) -> Result<Value, RuntimeError> {
    Ok(match key {
        MapKey::I32(x) => Value::I32(*x),
        MapKey::U32(x) => Value::U32(*x),
        MapKey::Bool(x) => Value::Bool(*x),
        MapKey::Text(x) => Value::Text(x.clone()),
        MapKey::Quad(x) => Value::Quad(match x {
            0 => QuadVal::N,
            1 => QuadVal::F,
            2 => QuadVal::T,
            3 => QuadVal::S,
            _ => {
                return Err(RuntimeError::TypeMismatchRuntime(
                    "invalid quad Map key".to_string(),
                ))
            }
        }),
        MapKey::Record(record) => Value::Record(RecordCarrier {
            type_name: record.type_name.clone(),
            slots: record
                .fields
                .iter()
                .map(map_key_to_value)
                .collect::<Result<_, _>>()?,
        }),
    })
}

/// Canonical deterministic xorshift64 transition for the Semantic runtime.
///
/// Total Determinism PRNG contract (`docs/spec/foundation_stdlib_v0.md:181-192`):
/// State 0 is mapped to 1 to avoid the zero fixed point.
/// Transitions via xorshift64 (shifts 13, 7, 17) with wrapping u64 operations and no multiplier.
pub fn deterministic_prng_next(state: u64) -> u64 {
    let mut x = if state == 0 { 1 } else { state };
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    x
}

/// Advance the xorshift64 PRNG state by one step and return the new raw value.
/// If state is 0 (unseeded), treat it as seed 1 to avoid the zero fixed point.
pub fn deterministic_prng_step(state: &mut u64) -> u64 {
    let next = deterministic_prng_next(*state);
    *state = next;
    next
}

fn xorshift64_step(state: &mut u64) -> u64 {
    deterministic_prng_step(state)
}

fn fx_add_raw(lhs: i32, rhs: i32) -> Result<i32, RuntimeError> {
    i32::try_from(i64::from(lhs) + i64::from(rhs))
        .map_err(|_| RuntimeError::Trap(RuntimeTrap::ArithmeticOverflow))
}

fn fx_sub_raw(lhs: i32, rhs: i32) -> Result<i32, RuntimeError> {
    i32::try_from(i64::from(lhs) - i64::from(rhs))
        .map_err(|_| RuntimeError::Trap(RuntimeTrap::ArithmeticOverflow))
}

fn fx_mul_raw(lhs: i32, rhs: i32) -> Result<i32, RuntimeError> {
    let scaled = (i64::from(lhs) * i64::from(rhs)) / 1_000;
    i32::try_from(scaled).map_err(|_| RuntimeError::Trap(RuntimeTrap::ArithmeticOverflow))
}

fn fx_div_raw(lhs: i32, rhs: i32) -> Result<i32, RuntimeError> {
    if rhs == 0 {
        return Err(RuntimeError::Trap(RuntimeTrap::DivisionByZero));
    }
    let scaled = (i64::from(lhs) * 1_000) / i64::from(rhs);
    i32::try_from(scaled).map_err(|_| RuntimeError::Trap(RuntimeTrap::ArithmeticOverflow))
}

fn i32_div_raw(lhs: i32, rhs: i32) -> Result<i32, RuntimeError> {
    if rhs == 0 {
        return Err(RuntimeError::Trap(RuntimeTrap::DivisionByZero));
    }
    lhs.checked_div(rhs)
        .ok_or(RuntimeError::Trap(RuntimeTrap::ArithmeticOverflow))
}

fn i32_mod_raw(lhs: i32, rhs: i32) -> Result<i32, RuntimeError> {
    if rhs == 0 {
        return Err(RuntimeError::Trap(RuntimeTrap::DivisionByZero));
    }
    lhs.checked_rem(rhs)
        .ok_or(RuntimeError::Trap(RuntimeTrap::ArithmeticOverflow))
}

fn quad_to_u8(q: QuadVal) -> u8 {
    match q {
        QuadVal::N => 0,
        QuadVal::F => 1,
        QuadVal::T => 2,
        QuadVal::S => 3,
    }
}

// Only exercised by `mod tests`' legacy reference implementations (see
// `legacy_qnot`/`legacy_qand`/`legacy_qor`), which round-trip already-valid
// `QuadVal`s through `u8` and are mathematically closed under `0..=3`. The
// untrusted host-ABI boundary uses `quad_from_abi` instead (see #1775).
#[cfg(test)]
fn u8_to_quad(v: u8) -> QuadVal {
    match v & 0b11 {
        0 => QuadVal::N,
        1 => QuadVal::F,
        2 => QuadVal::T,
        _ => QuadVal::S,
    }
}

/// Host-ABI quad -> VM quad (#1775, #1778). Raw bytes are validated where
/// they enter the ABI (`AbiQuad::try_from`); here the mapping is a total,
/// exhaustive table, so nothing is ever masked into a plausible value.
fn quad_from_abi(quad: AbiQuad) -> QuadVal {
    match quad {
        AbiQuad::N => QuadVal::N,
        AbiQuad::F => QuadVal::F,
        AbiQuad::T => QuadVal::T,
        AbiQuad::S => QuadVal::S,
    }
}

fn quad_to_abi(quad: QuadVal) -> AbiQuad {
    match quad {
        QuadVal::N => AbiQuad::N,
        QuadVal::F => AbiQuad::F,
        QuadVal::T => AbiQuad::T,
        QuadVal::S => AbiQuad::S,
    }
}

fn quadval_to_quadstate(q: QuadVal) -> QuadState {
    match q {
        QuadVal::N => QuadState::N,
        QuadVal::F => QuadState::F,
        QuadVal::T => QuadState::T,
        QuadVal::S => QuadState::S,
    }
}

fn quadstate_to_quadval(s: QuadState) -> QuadVal {
    match s {
        QuadState::N => QuadVal::N,
        QuadState::F => QuadVal::F,
        QuadState::T => QuadVal::T,
        QuadState::S => QuadVal::S,
    }
}

fn quad_lane0(q: QuadVal) -> QuadroReg32 {
    let mut reg = QuadroReg32::from_raw(0);
    reg.set_unchecked(0, quadval_to_quadstate(q));
    reg
}

fn quad_lane0_value(reg: QuadroReg32) -> QuadVal {
    quadstate_to_quadval(reg.try_get(0).unwrap())
}

fn quad_not(a: QuadVal) -> QuadVal {
    quad_lane0_value(quad_lane0(a).lattice_inverse())
}

fn quad_and(a: QuadVal, b: QuadVal) -> QuadVal {
    quad_lane0_value(quad_lane0(a).lattice_meet(quad_lane0(b)))
}

fn quad_or(a: QuadVal, b: QuadVal) -> QuadVal {
    quad_lane0_value(quad_lane0(a).lattice_join(quad_lane0(b)))
}

fn quad_implies(a: QuadVal, b: QuadVal) -> QuadVal {
    quad_lane0_value(quad_lane0(a).lattice_inverse().lattice_join(quad_lane0(b)))
}

fn quad_truth_not(a: QuadVal) -> QuadVal {
    quad_lane0_value(quad_lane0(a).map_not())
}

fn quad_truth_and(a: QuadVal, b: QuadVal) -> QuadVal {
    quad_lane0_value(quad_lane0(a).map_and(quad_lane0(b)))
}

fn quad_truth_or(a: QuadVal, b: QuadVal) -> QuadVal {
    quad_lane0_value(quad_lane0(a).map_or(quad_lane0(b)))
}

fn quad_truth_implies(a: QuadVal, b: QuadVal) -> QuadVal {
    quad_lane0_value(quad_lane0(a).map_implies(quad_lane0(b)))
}

#[cfg(test)]
thread_local! {
    static VM_TEST_EQUALITY_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

// Identity is used only as an invocation-local memo key for live,
// immutably borrowed containers. Pointer identity alone is NOT equality:
// even a container compared with itself can contain NaN. Insert a pair only
// after all of its children have compared equal.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum EqualityPair {
    Sequence(*const Vec<Value>, *const Vec<Value>),
    // Borrowed map wrapper identity; never a root/entry shortcut.
    Map(*const SemMap, *const SemMap),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EqualityMode {
    // The language's CmpEq/CmpNe contract rejects certain operand families.
    Comparable,
    // SequenceContains historically uses Value's structural PartialEq. It
    // includes bytes, maps and closures, and unlike CmpEq mismatched types
    // compare false instead of trapping. Do not conflate these contracts.
    Membership,
}

type ValuePairs<'a> = std::iter::Zip<std::slice::Iter<'a, Value>, std::slice::Iter<'a, Value>>;
type MapPairs<'a> = std::iter::Zip<SemMapIter<'a>, SemMapIter<'a>>;

enum EqualityChildren<'a> {
    Values(ValuePairs<'a>),
    Map(MapPairs<'a>),
}

enum EqualityAdvance<'a> {
    Pair(&'a Value, &'a Value),
    Mismatch,
    Finished,
}

struct EqualityFrame<'a> {
    children: EqualityChildren<'a>,
    pair: Option<EqualityPair>,
}

impl<'a> EqualityFrame<'a> {
    fn new(left: &'a [Value], right: &'a [Value], pair: Option<EqualityPair>) -> Self {
        Self {
            children: EqualityChildren::Values(left.iter().zip(right)),
            pair,
        }
    }

    fn map(left: &'a SemMap, right: &'a SemMap, pair: EqualityPair) -> Self {
        Self {
            children: EqualityChildren::Map(left.iter().zip(right.iter())),
            pair: Some(pair),
        }
    }

    fn advance(&mut self) -> EqualityAdvance<'a> {
        match &mut self.children {
            EqualityChildren::Values(children) => match children.next() {
                Some((a, b)) => EqualityAdvance::Pair(a, b),
                None => EqualityAdvance::Finished,
            },
            EqualityChildren::Map(children) => match children.next() {
                Some(((ak, a), (bk, b))) if ak == bk => EqualityAdvance::Pair(a, b),
                Some(_) => EqualityAdvance::Mismatch,
                None => EqualityAdvance::Finished,
            },
        }
    }
}

fn value_eq(a: &Value, b: &Value) -> Result<bool, RuntimeError> {
    compare_values(a, b, EqualityMode::Comparable)
}

fn sequence_membership(items: &[Value], search: &Value) -> Result<bool, RuntimeError> {
    for item in items {
        if compare_values(item, search, EqualityMode::Membership)? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn compare_values(a: &Value, b: &Value, mode: EqualityMode) -> Result<bool, RuntimeError> {
    compare_values_counted(a, b, mode, &mut 0)
}

/// `work` counts one unit per visited value pair plus one per 32 compared
/// text/byte octets; `$structural_eq` charges it to Steps (SEP-W2).
fn compare_values_counted(
    a: &Value,
    b: &Value,
    mode: EqualityMode,
    work: &mut usize,
) -> Result<bool, RuntimeError> {
    // Iterative left-to-right DFS preserves the old short-circuit and error
    // order without recursive comparison stack growth. Frames retain
    // iterators rather than enqueueing every child of a wide container.
    let mut frames = Vec::<EqualityFrame<'_>>::new();
    let mut proven_equal = HashSet::<EqualityPair>::new();
    let mut pending = Some((a, b));
    loop {
        if let Some((a, b)) = pending.take() {
            #[cfg(test)]
            VM_TEST_EQUALITY_VISITS.with(|c| c.set(c.get() + 1));
            *work = work.saturating_add(1);
            let equal = match (a, b) {
                (Value::Quad(x), Value::Quad(y)) => x == y,
                (Value::Bool(x), Value::Bool(y)) => x == y,
                (Value::Text(x), Value::Text(y)) => {
                    *work = work.saturating_add(x.len().min(y.len()) / 32);
                    x == y
                }
                (Value::Bytes(x), Value::Bytes(y)) => {
                    *work = work.saturating_add(x.len().min(y.len()) / 32);
                    if mode == EqualityMode::Comparable {
                        return Err(RuntimeError::TypeMismatchRuntime(
                            "Bytes values are not comparable with CmpEq/CmpNe".to_string(),
                        ));
                    }
                    x == y
                }
                (Value::Sequence(xs), Value::Sequence(ys)) => {
                    if xs.len() != ys.len() {
                        return Ok(false);
                    }
                    let key = EqualityPair::Sequence(Arc::as_ptr(xs), Arc::as_ptr(ys));
                    if !xs.is_empty() && !proven_equal.contains(&key) {
                        frames.push(EqualityFrame::new(xs, ys, Some(key)));
                    }
                    true
                }
                (Value::Map(xs), Value::Map(ys)) => {
                    if mode == EqualityMode::Comparable {
                        return Err(RuntimeError::TypeMismatchRuntime(
                            "Map values are not comparable with == / !=".to_string(),
                        ));
                    }
                    if xs.len() != ys.len() {
                        return Ok(false);
                    }
                    if !xs.is_empty() {
                        let key = EqualityPair::Map(std::ptr::from_ref(xs), std::ptr::from_ref(ys));
                        if !proven_equal.contains(&key) {
                            frames.push(EqualityFrame::map(xs, ys, key));
                        }
                    }
                    true
                }
                (Value::Closure(xs), Value::Closure(ys)) => {
                    if mode == EqualityMode::Comparable {
                        return Err(RuntimeError::TypeMismatchRuntime(
                            "closure values are not comparable with CmpEq/CmpNe".to_string(),
                        ));
                    }
                    if xs.function_name != ys.function_name
                        || xs.captures.len() != ys.captures.len()
                    {
                        return Ok(false);
                    }
                    frames.push(EqualityFrame::new(&xs.captures, &ys.captures, None));
                    true
                }
                (Value::I32(x), Value::I32(y)) => x == y,
                (Value::F64(x), Value::F64(y)) => x == y,
                (Value::U32(x), Value::U32(y)) => x == y,
                (Value::Int(x), Value::Int(y)) => x == y,
                (Value::Fx(x), Value::Fx(y)) => x == y,
                (Value::Tuple(xs), Value::Tuple(ys)) => {
                    if xs.len() != ys.len() {
                        return Ok(false);
                    }
                    frames.push(EqualityFrame::new(xs, ys, None));
                    true
                }
                (Value::Record(xs), Value::Record(ys)) => {
                    if xs.type_name != ys.type_name || xs.slots.len() != ys.slots.len() {
                        return Ok(false);
                    }
                    frames.push(EqualityFrame::new(&xs.slots, &ys.slots, None));
                    true
                }
                (Value::Adt(xs), Value::Adt(ys)) => {
                    if xs.type_name != ys.type_name
                        || xs.variant_name != ys.variant_name
                        || xs.tag != ys.tag
                        || xs.payload.len() != ys.payload.len()
                    {
                        return Ok(false);
                    }
                    frames.push(EqualityFrame::new(&xs.payload, &ys.payload, None));
                    true
                }
                (Value::Unit, Value::Unit) => true,
                _ => {
                    if mode == EqualityMode::Comparable {
                        return Err(RuntimeError::TypeMismatchRuntime(
                            "CmpEq/CmpNe operands must have same runtime type".to_string(),
                        ));
                    }
                    false
                }
            };
            if !equal {
                return Ok(false);
            }
        }
        // Only a frame whose complete child stream succeeded may enter the
        // memo. No negative/partial/error result is cached; no state survives
        // this comparison, and the hash table is never iterated for decisions.
        while let Some(frame) = frames.last_mut() {
            match frame.advance() {
                EqualityAdvance::Pair(a, b) => {
                    pending = Some((a, b));
                    break;
                }
                EqualityAdvance::Mismatch => return Ok(false),
                EqualityAdvance::Finished => {
                    if let Some(key) = frame.pair {
                        proven_equal.insert(key);
                    }
                    frames.pop();
                }
            }
        }
        if pending.is_none() {
            return Ok(true);
        }
    }
}

/// SEP-W4 (`semantic.compiler.int_widths/0.1`): an i8/i16/i64/u8/u16/u64
/// value. `bits` is canonical: signed families hold the sign-extended two's
/// complement, unsigned families the zero-extended value, so derived
/// equality is value equality.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WideInt {
    /// Portable width code (1 i8, 2 i16, 4 i64, 5 u8, 6 u16, 8 u64).
    pub code: u8,
    pub bits: u64,
}

impl WideInt {
    pub fn is_signed(self) -> bool {
        matches!(self.code, 1 | 2 | 4)
    }

    pub fn value(self) -> i128 {
        if self.is_signed() {
            i128::from(self.bits as i64)
        } else {
            i128::from(self.bits)
        }
    }
}

/// `(min, max, bit width)` of a portable width code; 3 is i32, 7 is u32.
fn int_width(code: u32) -> Option<(i128, i128, u32)> {
    Some(match code {
        1 => (i128::from(i8::MIN), i128::from(i8::MAX), 8),
        2 => (i128::from(i16::MIN), i128::from(i16::MAX), 16),
        3 => (i128::from(i32::MIN), i128::from(i32::MAX), 32),
        4 => (i128::from(i64::MIN), i128::from(i64::MAX), 64),
        5 => (0, i128::from(u8::MAX), 8),
        6 => (0, i128::from(u16::MAX), 16),
        7 => (0, i128::from(u32::MAX), 32),
        8 => (0, i128::from(u64::MAX), 64),
        _ => return None,
    })
}

fn int_operand(value: &Value) -> Option<(u32, i128)> {
    match value {
        Value::I32(x) => Some((3, i128::from(*x))),
        Value::U32(x) => Some((7, i128::from(*x))),
        Value::Int(x) => Some((u32::from(x.code), x.value())),
        _ => None,
    }
}

/// Exact value -> carrier of `code`; out of range traps (no wrapping).
fn make_int(code: u32, value: i128) -> Result<Value, RuntimeError> {
    let (min, max, _) = int_width(code).ok_or_else(|| {
        RuntimeError::TypeMismatchRuntime(format!("unknown integer width code {code}"))
    })?;
    if value < min || value > max {
        return Err(RuntimeError::Trap(RuntimeTrap::ArithmeticOverflow));
    }
    Ok(match code {
        3 => Value::I32(value as i32),
        7 => Value::U32(value as u32),
        _ => Value::Int(WideInt {
            code: code as u8,
            bits: value as u64,
        }),
    })
}

/// Truncates a bit pattern to the family width and re-canonicalizes it.
fn int_from_bits(code: u32, bits: u64) -> Result<Value, RuntimeError> {
    let (min, _, width) = int_width(code).ok_or_else(|| {
        RuntimeError::TypeMismatchRuntime(format!("unknown integer width code {code}"))
    })?;
    let shift = 64 - width;
    let value = if min < 0 {
        i128::from(((bits << shift) as i64) >> shift)
    } else {
        i128::from((bits << shift) >> shift)
    };
    make_int(code, value)
}

/// SEP-W4 rev32 `$int_*` calls. Operands of binary operations share one
/// wide family; arithmetic is exact and traps on overflow, division by zero
/// traps, shifts trap unless `0 <= amount < width`; `>>` is arithmetic for
/// signed and logical for unsigned families.
fn eval_int_builtin(name: &str, args: &[Value]) -> Result<Value, RuntimeError> {
    let (arity, _) = sm_format::semcode_format::rev32_builtin(name).unwrap_or((0, 0));
    expect_builtin_arity(name, args, arity)?;
    let mismatch = || {
        RuntimeError::TypeMismatchRuntime(format!(
            "builtin '{name}' got operands outside its integer family: {args:?}"
        ))
    };
    let code_arg = |value: &Value| match value {
        Value::U32(code) => Ok(*code),
        _ => Err(mismatch()),
    };
    match name {
        "$int_const" => {
            let code = code_arg(&args[0])?;
            let bits = (u64::from(code_arg(&args[1])?) << 32) | u64::from(code_arg(&args[2])?);
            int_from_bits(code, bits)
        }
        "$int_cast" | "$int_try_cast" => {
            let (_, value) = int_operand(&args[0]).ok_or_else(mismatch)?;
            let converted = make_int(code_arg(&args[1])?, value);
            if name == "$int_cast" {
                return converted;
            }
            match converted {
                Ok(value) => Ok(option_value(Some(value))),
                Err(RuntimeError::Trap(RuntimeTrap::ArithmeticOverflow)) => Ok(option_value(None)),
                Err(other) => Err(other),
            }
        }
        "$int_neg" | "$int_not" => {
            let Value::Int(x) = args[0] else {
                return Err(mismatch());
            };
            let code = u32::from(x.code);
            if name == "$int_neg" {
                make_int(code, -x.value())
            } else {
                int_from_bits(code, !x.bits)
            }
        }
        _ => {
            let (Value::Int(a), Value::Int(b)) = (&args[0], &args[1]) else {
                return Err(mismatch());
            };
            if a.code != b.code {
                return Err(mismatch());
            }
            let code = u32::from(a.code);
            let (x, y) = (a.value(), b.value());
            let overflow = RuntimeError::Trap(RuntimeTrap::ArithmeticOverflow);
            let shift_amount = || {
                let (_, _, width) = int_width(code).ok_or_else(mismatch)?;
                if (0..i128::from(width)).contains(&y) {
                    Ok(y as u32)
                } else {
                    Err(RuntimeError::Trap(RuntimeTrap::ArithmeticOverflow))
                }
            };
            match name {
                "$int_add" => make_int(code, x + y),
                "$int_sub" => make_int(code, x - y),
                "$int_mul" => make_int(code, x.checked_mul(y).ok_or(overflow)?),
                "$int_div" | "$int_mod" => {
                    if y == 0 {
                        return Err(RuntimeError::Trap(RuntimeTrap::DivisionByZero));
                    }
                    make_int(code, if name == "$int_div" { x / y } else { x % y })
                }
                "$int_lt" => Ok(Value::Bool(x < y)),
                "$int_le" => Ok(Value::Bool(x <= y)),
                "$int_and" => int_from_bits(code, a.bits & b.bits),
                "$int_or" => int_from_bits(code, a.bits | b.bits),
                "$int_xor" => int_from_bits(code, a.bits ^ b.bits),
                "$int_shl" => int_from_bits(code, a.bits << shift_amount()?),
                // Canonical bits: sign-extended (arithmetic) or zero-extended (logical).
                _ if a.is_signed() => {
                    int_from_bits(code, ((a.bits as i64) >> shift_amount()?) as u64)
                }
                _ => int_from_bits(code, a.bits >> shift_amount()?),
            }
        }
    }
}

/// SEP-W2 `semantic.compiler.bits/0.1`: same-family i32/u32 bit operations.
/// Shifts trap with `ArithmeticOverflow` unless `0 <= amount < 32` (no silent
/// masking); i32 `>>` is arithmetic, u32 `>>` logical.
fn eval_bit_builtin(name: &str, lhs: &Value, rhs: &Value) -> Result<Value, RuntimeError> {
    fn amount(value: u32) -> Result<u32, RuntimeError> {
        if value < 32 {
            Ok(value)
        } else {
            Err(RuntimeError::Trap(RuntimeTrap::ArithmeticOverflow))
        }
    }
    Ok(match (lhs, rhs) {
        (Value::I32(a), Value::I32(b)) => Value::I32(match name {
            "$bit_and" => a & b,
            "$bit_or" => a | b,
            "$bit_xor" => a ^ b,
            "$bit_shl" => a << amount(u32::try_from(*b).unwrap_or(u32::MAX))?,
            _ => a >> amount(u32::try_from(*b).unwrap_or(u32::MAX))?,
        }),
        (Value::U32(a), Value::U32(b)) => Value::U32(match name {
            "$bit_and" => a & b,
            "$bit_or" => a | b,
            "$bit_xor" => a ^ b,
            "$bit_shl" => a << amount(*b)?,
            _ => a >> amount(*b)?,
        }),
        (a, b) => {
            return Err(RuntimeError::TypeMismatchRuntime(format!(
                "builtin '{name}' expects two i32 or two u32 operands, got {a:?} and {b:?}"
            )))
        }
    })
}

fn try_eval_builtin_call<'a, H: VmHostBridge>(
    vm: &mut ExecState<'_>,
    host: &mut H,
    observation: &mut HelloObservationRuntime<'a>,
    name: &str,
    args: &[Value],
) -> Result<Option<Value>, RuntimeError> {
    let value = match name {
        "sin" => Value::F64(expect_builtin_unary_f64(name, args)?.sin()),
        "cos" => Value::F64(expect_builtin_unary_f64(name, args)?.cos()),
        "tan" => Value::F64(expect_builtin_unary_f64(name, args)?.tan()),
        "sqrt" => Value::F64(expect_builtin_unary_f64(name, args)?.sqrt()),
        "abs" => Value::F64(expect_builtin_unary_f64(name, args)?.abs()),
        "pow" => {
            let (lhs, rhs) = expect_builtin_binary_f64(name, args)?;
            Value::F64(lhs.powf(rhs))
        }
        "to_text" => Value::Text(value_to_text(expect_builtin_to_text_arg(name, args)?)?),
        "$bit_not" => {
            expect_builtin_arity(name, args, 1)?;
            match args[0] {
                Value::I32(x) => Value::I32(!x),
                Value::U32(x) => Value::U32(!x),
                ref other => {
                    return Err(RuntimeError::TypeMismatchRuntime(format!(
                        "builtin '$bit_not' expects i32 or u32, got {other:?}"
                    )))
                }
            }
        }
        "$bit_and" | "$bit_or" | "$bit_xor" | "$bit_shl" | "$bit_shr" => {
            expect_builtin_arity(name, args, 2)?;
            eval_bit_builtin(name, &args[0], &args[1])?
        }
        _ if sm_format::semcode_format::rev32_builtin(name).is_some() => {
            eval_int_builtin(name, args)?
        }
        "$real_lt" | "$real_le" => {
            expect_builtin_arity(name, args, 2)?;
            let ordering = match (&args[0], &args[1]) {
                (Value::F64(a), Value::F64(b)) => a.partial_cmp(b),
                (Value::Fx(a), Value::Fx(b)) => Some(a.cmp(b)),
                (a, b) => {
                    return Err(RuntimeError::TypeMismatchRuntime(format!(
                        "builtin '{name}' expects two f64 or two fx operands, got {a:?} and {b:?}"
                    )))
                }
            };
            // IEEE: NaN is unordered, so both orderings are false.
            Value::Bool(match ordering {
                Some(core::cmp::Ordering::Less) => true,
                Some(core::cmp::Ordering::Equal) => name == "$real_le",
                _ => false,
            })
        }
        "$structural_eq" => {
            expect_builtin_arity(name, args, 2)?;
            let mut work = 0;
            let equal =
                compare_values_counted(&args[0], &args[1], EqualityMode::Membership, &mut work)?;
            charge_steps(vm, work)?;
            Value::Bool(equal)
        }
        "text_len" | "text_byte_at" | "text_slice" | "text_starts_with" | "text_ends_with"
        | "text_find" | "text_is_empty" => eval_compiler_text_builtin(vm, name, args)?,
        "bytes_empty" | "bytes_len" | "bytes_push" | "bytes_extend" | "bytes_get"
        | "bytes_slice" => eval_compiler_bytes_builtin(vm, name, args)?,
        "write_u16_le" | "write_u32_le" | "write_i32_le" | "read_u16_le" | "read_u32_le"
        | "read_i32_le" => eval_compiler_endian_builtin(name, args)?,
        "print" => {
            if args.len() != 1 {
                return Err(RuntimeError::TypeMismatchRuntime(format!(
                    "builtin 'print' expects 1 argument, got {}",
                    args.len()
                )));
            }
            let text = match &args[0] {
                Value::Text(s) => s.clone(),
                other => {
                    return Err(RuntimeError::TypeMismatchRuntime(format!(
                        "builtin 'print' expects text, got {:?}",
                        other
                    )));
                }
            };
            observation.record_controlled_text_observation(text)?;
            Value::Unit
        }
        "args_read" => {
            let index = expect_builtin_u32(name, args)?;
            let extra = vm
                .config
                .cost_model
                .host_effect_steps(sm_runtime_core::HostEffectClass::InMemory, 0);
            let out = host.args_read_with_charge(index, &mut || {
                if extra > 0 {
                    charge_steps(vm, extra)?;
                }
                Ok(())
            })?;
            if let Value::Text(ref s) = out {
                charge_host_effect_response(
                    vm,
                    sm_runtime_core::HostEffectClass::InMemory,
                    s.len(),
                )?;
            }
            out
        }
        "stdin_read_text" => {
            expect_builtin_arity(name, args, 0)?;
            let extra = vm
                .config
                .cost_model
                .host_effect_steps(sm_runtime_core::HostEffectClass::InMemory, 0);
            let out = host.stdin_read_text_with_charge(&mut || {
                if extra > 0 {
                    charge_steps(vm, extra)?;
                }
                Ok(())
            })?;
            if let Value::Text(ref s) = out {
                charge_host_effect_response(
                    vm,
                    sm_runtime_core::HostEffectClass::InMemory,
                    s.len(),
                )?;
            }
            out
        }
        "stdout_write" => {
            let text = expect_builtin_text(name, args, 1)?;
            let extra = vm
                .config
                .cost_model
                .host_effect_steps(sm_runtime_core::HostEffectClass::InMemory, text.len());
            host.stdout_write_with_charge(text, &mut || {
                if extra > 0 {
                    charge_steps(vm, extra)?;
                }
                Ok(())
            })?;
            Value::Unit
        }
        "stderr_write" => {
            let text = expect_builtin_text(name, args, 1)?;
            let extra = vm
                .config
                .cost_model
                .host_effect_steps(sm_runtime_core::HostEffectClass::Stderr, text.len());
            host.stderr_write_with_charge(text, &mut || {
                if extra > 0 {
                    charge_steps(vm, extra)?;
                }
                Ok(())
            })?;
            Value::Unit
        }
        "path_inspect" => {
            let path = expect_builtin_text(name, args, 1)?;
            let extra = vm
                .config
                .cost_model
                .host_effect_steps(sm_runtime_core::HostEffectClass::PathInspect, path.len());
            host.path_inspect_with_charge(path, &mut || {
                if extra > 0 {
                    charge_steps(vm, extra)?;
                }
                Ok(())
            })?
        }
        "fs_read_text" => {
            let path = expect_builtin_text(name, args, 1)?;
            let extra = vm
                .config
                .cost_model
                .host_effect_steps(sm_runtime_core::HostEffectClass::FsRead, path.len());
            let out = host.fs_read_text_with_charge(path, &mut || {
                if extra > 0 {
                    charge_steps(vm, extra)?;
                }
                Ok(())
            })?;
            if let Value::Text(ref s) = out {
                charge_host_effect_response(vm, sm_runtime_core::HostEffectClass::FsRead, s.len())?;
            }
            out
        }
        "fs_write_text" => {
            expect_builtin_arity(name, args, 2)?;
            let path = match &args[0] {
                Value::Text(value) => value.as_str(),
                _ => {
                    return Err(RuntimeError::TypeMismatchRuntime(format!(
                        "builtin '{name}' expects text path"
                    )))
                }
            };
            let text = match &args[1] {
                Value::Text(value) => value.as_str(),
                _ => {
                    return Err(RuntimeError::TypeMismatchRuntime(format!(
                        "builtin '{name}' expects text payload"
                    )))
                }
            };
            let extra = vm.config.cost_model.host_effect_steps(
                sm_runtime_core::HostEffectClass::FsWrite,
                path.len().saturating_add(text.len()),
            );
            host.fs_write_text_with_charge(path, text, &mut || {
                if extra > 0 {
                    charge_steps(vm, extra)?;
                }
                Ok(())
            })?;
            Value::Unit
        }
        "time_duration_ms" => {
            expect_builtin_arity(name, args, 0)?;
            let extra = vm
                .config
                .cost_model
                .host_effect_steps(sm_runtime_core::HostEffectClass::InMemory, 0);
            host.time_duration_millis_with_charge(&mut || {
                if extra > 0 {
                    charge_steps(vm, extra)?;
                }
                Ok(())
            })?
        }
        _ => return Ok(None),
    };
    Ok(Some(value))
}

/// SEP-W5 / S12-04: charges deterministic per-4KiB response-payload scaling
/// Steps after a read effect returns > 4 KiB. No-op under `legacy-v1`..`v3` or
/// for responses <= 4 KiB.
fn charge_host_effect_response(
    vm: &mut ExecState<'_>,
    class: sm_runtime_core::HostEffectClass,
    resp_bytes: usize,
) -> Result<(), RuntimeError> {
    let extra = vm
        .config
        .cost_model
        .host_effect_payload_steps(class, resp_bytes);
    if extra > 0 {
        charge_steps(vm, extra)?;
    }
    Ok(())
}

/// SHF-1B (#2004): the seven `semantic.compiler.text/0.1` operations
/// (`docs/spec/compiler_text_v0.md` §6). All indices are UTF-8 byte offsets;
/// `None` results are canonical `Option` values, identical to `MakeAdt`'s.
fn eval_compiler_text_builtin(
    vm: &mut ExecState<'_>,
    name: &str,
    args: &[Value],
) -> Result<Value, RuntimeError> {
    let arity = match name {
        "text_len" | "text_is_empty" => 1,
        "text_slice" => 3,
        _ => 2,
    };
    expect_builtin_arity(name, args, arity)?;
    let text = compiler_text_arg(name, args, 0)?;
    Ok(match name {
        "text_len" => Value::U32(text_len_u32(text)?),
        "text_is_empty" => Value::Bool(text.is_empty()),
        "text_byte_at" => {
            let index = compiler_u32_arg(name, args, 1)? as usize;
            option_value(
                text.as_bytes()
                    .get(index)
                    .map(|byte| Value::U32(u32::from(*byte))),
            )
        }
        "text_slice" => {
            let start = compiler_u32_arg(name, args, 1)? as usize;
            let end = compiler_u32_arg(name, args, 2)? as usize;
            // No clamping or rounding: every invalid bound is `None`.
            let valid = start <= end
                && end <= text.len()
                && text.is_char_boundary(start)
                && text.is_char_boundary(end);
            if valid {
                charge_materialization_work(vm, end - start, 0)?;
            }
            option_value(valid.then(|| Value::Text(text[start..end].to_string())))
        }
        "text_starts_with" => Value::Bool(
            text.as_bytes()
                .starts_with(compiler_text_arg(name, args, 1)?.as_bytes()),
        ),
        "text_ends_with" => Value::Bool(
            text.as_bytes()
                .ends_with(compiler_text_arg(name, args, 1)?.as_bytes()),
        ),
        "text_find" => {
            // `str::find` returns the smallest byte offset; "" matches at 0.
            let found = text.find(compiler_text_arg(name, args, 1)?);
            option_value(match found {
                Some(offset) => Some(Value::U32(usize_to_u32_checked(offset)?)),
                None => None,
            })
        }
        _ => {
            return Err(RuntimeError::UnknownFunction(name.to_string()));
        }
    })
}

/// SHF-2A2 (#2015): the six `semantic.compiler.bytes/0.1` operations
/// (`docs/spec/compiler_bytes_v0.md` §6). All indices are byte offsets;
/// `None` results are canonical `Option` values, identical to `MakeAdt`'s.
fn eval_compiler_bytes_builtin(
    vm: &mut ExecState<'_>,
    name: &str,
    args: &[Value],
) -> Result<Value, RuntimeError> {
    match name {
        "bytes_empty" => {
            expect_builtin_arity(name, args, 0)?;
            Ok(Value::Bytes(Vec::new()))
        }
        "bytes_len" => {
            expect_builtin_arity(name, args, 1)?;
            let bytes = compiler_bytes_arg(name, args, 0)?;
            Ok(Value::U32(bytes_len_u32(bytes)?))
        }
        "bytes_push" => {
            expect_builtin_arity(name, args, 2)?;
            let bytes = compiler_bytes_arg(name, args, 0)?;
            let val = compiler_u32_arg(name, args, 1)?;
            if val <= 255 {
                let current_len = bytes_len_u32(bytes)?;
                let next_len = current_len
                    .checked_add(1)
                    .ok_or(RuntimeError::Trap(RuntimeTrap::ArithmeticOverflow))?;
                let _ = next_len;
                charge_materialization_work(vm, bytes.len(), 1)?;
                let mut new_bytes = bytes.to_vec();
                new_bytes.push(val as u8);
                Ok(option_value(Some(Value::Bytes(new_bytes))))
            } else {
                Ok(option_value(None))
            }
        }
        "bytes_extend" => {
            expect_builtin_arity(name, args, 2)?;
            let a = compiler_bytes_arg(name, args, 0)?;
            let b = compiler_bytes_arg(name, args, 1)?;
            let len_a = bytes_len_u32(a)?;
            let len_b = bytes_len_u32(b)?;
            let _combined_len = len_a
                .checked_add(len_b)
                .ok_or(RuntimeError::Trap(RuntimeTrap::ArithmeticOverflow))?;
            charge_materialization_work(vm, a.len(), b.len())?;
            let mut result = Vec::with_capacity(a.len() + b.len());
            result.extend_from_slice(a);
            result.extend_from_slice(b);
            Ok(Value::Bytes(result))
        }
        "bytes_get" => {
            expect_builtin_arity(name, args, 2)?;
            let bytes = compiler_bytes_arg(name, args, 0)?;
            let index = compiler_u32_arg(name, args, 1)? as usize;
            Ok(option_value(
                bytes.get(index).map(|byte| Value::U32(u32::from(*byte))),
            ))
        }
        "bytes_slice" => {
            expect_builtin_arity(name, args, 3)?;
            let bytes = compiler_bytes_arg(name, args, 0)?;
            let start = compiler_u32_arg(name, args, 1)? as usize;
            let end = compiler_u32_arg(name, args, 2)? as usize;
            let valid = start <= end && end <= bytes.len();
            if valid {
                charge_materialization_work(vm, end - start, 0)?;
            }
            Ok(option_value(
                valid.then(|| Value::Bytes(bytes[start..end].to_vec())),
            ))
        }
        _ => Err(RuntimeError::UnknownFunction(name.to_string())),
    }
}

/// Only fixed-width integer mechanics; no compiler-owned serialization policy.
fn eval_compiler_endian_builtin(name: &str, args: &[Value]) -> Result<Value, RuntimeError> {
    match name {
        "write_u16_le" => {
            expect_builtin_arity(name, args, 1)?;
            let value = compiler_u32_arg(name, args, 0)?;
            Ok(option_value(
                u16::try_from(value)
                    .ok()
                    .map(|value| Value::Bytes(value.to_le_bytes().to_vec())),
            ))
        }
        "write_u32_le" => {
            expect_builtin_arity(name, args, 1)?;
            let value = compiler_u32_arg(name, args, 0)?;
            Ok(Value::Bytes(value.to_le_bytes().to_vec()))
        }
        "write_i32_le" => {
            expect_builtin_arity(name, args, 1)?;
            let Value::I32(value) = args[0] else {
                return Err(RuntimeError::TypeMismatchRuntime(format!(
                    "builtin '{name}' argument 1 expects i32, got {:?}",
                    args[0]
                )));
            };
            Ok(Value::Bytes(value.to_le_bytes().to_vec()))
        }
        "read_u16_le" | "read_u32_le" | "read_i32_le" => {
            expect_builtin_arity(name, args, 2)?;
            let bytes = compiler_bytes_arg(name, args, 0)?;
            let offset = compiler_u32_arg(name, args, 1)?;
            let value = match name {
                "read_u16_le" => read_compiler_octets(bytes, offset)
                    .map(|octets| Value::U32(u32::from(u16::from_le_bytes(octets)))),
                "read_u32_le" => read_compiler_octets(bytes, offset)
                    .map(|octets| Value::U32(u32::from_le_bytes(octets))),
                _ => read_compiler_octets(bytes, offset)
                    .map(|octets| Value::I32(i32::from_le_bytes(octets))),
            };
            Ok(option_value(value))
        }
        _ => Err(RuntimeError::UnknownFunction(name.to_string())),
    }
}

fn read_compiler_octets<const WIDTH: usize>(bytes: &[u8], offset: u32) -> Option<[u8; WIDTH]> {
    // Check the source offset domain before converting either endpoint to a host index.
    let end = offset.checked_add(u32::try_from(WIDTH).ok()?)?;
    let start = usize::try_from(offset).ok()?;
    let end = usize::try_from(end).ok()?;
    bytes.get(start..end)?.try_into().ok()
}

fn compiler_bytes_arg<'a>(
    name: &str,
    args: &'a [Value],
    index: usize,
) -> Result<&'a [u8], RuntimeError> {
    match &args[index] {
        Value::Bytes(bytes) => {
            bytes_len_u32(bytes)?;
            Ok(bytes.as_slice())
        }
        other => Err(RuntimeError::TypeMismatchRuntime(format!(
            "builtin '{name}' argument {} expects Bytes, got {other:?}",
            index + 1
        ))),
    }
}

fn bytes_len_u32(bytes: &[u8]) -> Result<u32, RuntimeError> {
    usize_to_u32_checked(bytes.len())
}

/// Every operation guards its text argument: a text whose byte length cannot
/// be represented as `u32` traps deterministically (never truncates, wraps
/// or saturates), per `compiler_text_v0.md` §7.
fn compiler_text_arg<'a>(
    name: &str,
    args: &'a [Value],
    index: usize,
) -> Result<&'a str, RuntimeError> {
    match &args[index] {
        Value::Text(value) => {
            text_len_u32(value)?;
            Ok(value.as_str())
        }
        other => Err(RuntimeError::TypeMismatchRuntime(format!(
            "builtin '{name}' argument {} expects text, got {other:?}",
            index + 1
        ))),
    }
}

fn compiler_u32_arg(name: &str, args: &[Value], index: usize) -> Result<u32, RuntimeError> {
    match args[index] {
        Value::U32(value) => Ok(value),
        ref other => Err(RuntimeError::TypeMismatchRuntime(format!(
            "builtin '{name}' argument {} expects u32, got {other:?}",
            index + 1
        ))),
    }
}

fn text_len_u32(text: &str) -> Result<u32, RuntimeError> {
    usize_to_u32_checked(text.len())
}

fn usize_to_u32_checked(value: usize) -> Result<u32, RuntimeError> {
    u32::try_from(value).map_err(|_| RuntimeError::Trap(RuntimeTrap::ArithmeticOverflow))
}

fn option_value(value: Option<Value>) -> Value {
    let (variant_name, tag, payload) = match value {
        Some(value) => ("Some", 1, vec![value]),
        None => ("None", 0, Vec::new()),
    };
    Value::Adt(AdtCarrier {
        type_name: "Option".to_string(),
        variant_name: variant_name.to_string(),
        tag,
        payload,
    })
}

fn expect_builtin_arity(name: &str, args: &[Value], expected: usize) -> Result<(), RuntimeError> {
    if args.len() == expected {
        Ok(())
    } else {
        Err(RuntimeError::TypeMismatchRuntime(format!(
            "builtin '{name}' expects {expected} arguments, got {}",
            args.len()
        )))
    }
}

fn expect_builtin_u32(name: &str, args: &[Value]) -> Result<u32, RuntimeError> {
    expect_builtin_arity(name, args, 1)?;
    match args[0] {
        Value::U32(value) => Ok(value),
        ref other => Err(RuntimeError::TypeMismatchRuntime(format!(
            "builtin '{name}' expects u32, got {other:?}"
        ))),
    }
}

fn expect_builtin_text<'a>(
    name: &str,
    args: &'a [Value],
    expected: usize,
) -> Result<&'a str, RuntimeError> {
    expect_builtin_arity(name, args, expected)?;
    match &args[0] {
        Value::Text(value) => Ok(value.as_str()),
        _ => Err(RuntimeError::TypeMismatchRuntime(format!(
            "builtin '{name}' expects text"
        ))),
    }
}

fn decode_text_literal(raw: &str) -> String {
    raw.strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(raw)
        .to_string()
}

fn value_to_text(v: Value) -> Result<String, RuntimeError> {
    match v {
        Value::Text(x) => Ok(x),
        Value::Bool(b) => Ok(if b { "true" } else { "false" }.to_string()),
        Value::I32(x) => Ok(x.to_string()),
        Value::U32(x) => Ok(x.to_string()),
        Value::Int(x) => Ok(x.value().to_string()),
        // SEP-W2: shortest round-trip decimal (Rust `Display`), deterministic.
        Value::F64(x) => Ok(x.to_string()),
        Value::Quad(q) => Ok(match q {
            QuadVal::N => "N",
            QuadVal::T => "T",
            QuadVal::F => "F",
            QuadVal::S => "S",
        }
        .to_string()),
        other => Err(RuntimeError::TypeMismatchRuntime(format!(
            "builtin 'to_text' currently supports text, bool, i32, u32, f64, and quad; got {:?}",
            other
        ))),
    }
}

fn expect_builtin_to_text_arg(name: &str, args: &[Value]) -> Result<Value, RuntimeError> {
    if args.len() != 1 {
        return Err(RuntimeError::TypeMismatchRuntime(format!(
            "builtin '{name}' expects 1 argument, got {}",
            args.len()
        )));
    }
    Ok(args[0].clone())
}

fn expect_builtin_unary_f64(name: &str, args: &[Value]) -> Result<f64, RuntimeError> {
    if args.len() != 1 {
        return Err(RuntimeError::TypeMismatchRuntime(format!(
            "builtin '{name}' expects 1 f64 argument, got {}",
            args.len()
        )));
    }
    as_f64(args[0].clone())
}

fn expect_builtin_binary_f64(name: &str, args: &[Value]) -> Result<(f64, f64), RuntimeError> {
    if args.len() != 2 {
        return Err(RuntimeError::TypeMismatchRuntime(format!(
            "builtin '{name}' expects 2 f64 arguments, got {}",
            args.len()
        )));
    }
    Ok((as_f64(args[0].clone())?, as_f64(args[1].clone())?))
}

#[cfg(feature = "disasm")]
fn disasm_one(f: &FunctionBytecode, pc: usize) -> Result<(String, usize), RuntimeError> {
    let mut cur = f.instr_start + pc;
    let opcode = Opcode::from_byte(read_u8(&f.code, &mut cur).map_err(map_format_err)?)
        .map_err(map_format_err)?;
    let text = match opcode {
        Opcode::LoadQ => {
            let d = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let q = read_u8(&f.code, &mut cur).map_err(map_format_err)?;
            format!("LOAD_Q r{}, {}", d, q)
        }
        Opcode::LoadBool => {
            let d = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let b = read_u8(&f.code, &mut cur).map_err(map_format_err)?;
            format!("LOAD_BOOL r{}, {}", d, b)
        }
        Opcode::LoadText => {
            let d = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let sid = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let text = lookup_str(f, sid)?;
            format!("LOAD_TEXT r{}, {:?}", d, text)
        }
        Opcode::ConcatText => {
            let d = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let l = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let r = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            format!("CONCAT_TEXT r{}, r{}, r{}", d, l, r)
        }
        Opcode::LoadI32 => {
            let d = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let n = read_i32_le(&f.code, &mut cur).map_err(map_format_err)?;
            format!("LOAD_I32 r{}, {}", d, n)
        }
        Opcode::AddI32 => {
            let d = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let l = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let r = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            format!("ADD_I32 r{}, r{}, r{}", d, l, r)
        }
        Opcode::SubI32 => {
            let d = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let l = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let r = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            format!("SUB_I32 r{}, r{}, r{}", d, l, r)
        }
        Opcode::MulI32 => {
            let d = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let l = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let r = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            format!("MUL_I32 r{}, r{}, r{}", d, l, r)
        }
        Opcode::DivI32 => {
            let d = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let l = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let r = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            format!("DIV_I32 r{}, r{}, r{}", d, l, r)
        }
        Opcode::ModI32 => {
            let d = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let l = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let r = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            format!("MOD_I32 r{}, r{}, r{}", d, l, r)
        }
        Opcode::LoadU32 => {
            let d = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let n = read_u32_le(&f.code, &mut cur).map_err(map_format_err)?;
            format!("LOAD_U32 r{}, {}", d, n)
        }
        Opcode::LoadF64 => {
            let d = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let n = read_f64_le(&f.code, &mut cur).map_err(map_format_err)?;
            format!("LOAD_F64 r{}, {}", d, n)
        }
        Opcode::LoadFx => {
            let d = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let n = read_i32_le(&f.code, &mut cur).map_err(map_format_err)?;
            format!("LOAD_FX r{}, raw:{}", d, n)
        }
        Opcode::MakeSequence => {
            let d = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let count = read_u16_le(&f.code, &mut cur).map_err(map_format_err)? as usize;
            let mut regs = Vec::with_capacity(count);
            for _ in 0..count {
                regs.push(read_u16_le(&f.code, &mut cur).map_err(map_format_err)?);
            }
            let regs = regs
                .iter()
                .map(|reg| format!("r{}", reg))
                .collect::<Vec<_>>()
                .join(", ");
            format!("MAKE_SEQUENCE r{}, [{}]", d, regs)
        }
        Opcode::MakeClosure => {
            let d = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let sid = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let count = read_u16_le(&f.code, &mut cur).map_err(map_format_err)? as usize;
            let mut regs = Vec::with_capacity(count);
            for _ in 0..count {
                regs.push(read_u16_le(&f.code, &mut cur).map_err(map_format_err)?);
            }
            let regs = regs
                .iter()
                .map(|reg| format!("r{}", reg))
                .collect::<Vec<_>>()
                .join(", ");
            let target = lookup_str(f, sid)?;
            format!("MAKE_CLOSURE r{}, {}, [{}]", d, target, regs)
        }
        Opcode::AddFx | Opcode::SubFx | Opcode::MulFx | Opcode::DivFx => {
            let d = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let l = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let r = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let op = match opcode {
                Opcode::AddFx => "ADD_FX",
                Opcode::SubFx => "SUB_FX",
                Opcode::MulFx => "MUL_FX",
                Opcode::DivFx => "DIV_FX",
                _ => unreachable!(),
            };
            format!("{} r{}, r{}, r{}", op, d, l, r)
        }
        Opcode::MakeTuple => {
            let d = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let count = read_u16_le(&f.code, &mut cur).map_err(map_format_err)? as usize;
            let mut regs = Vec::with_capacity(count);
            for _ in 0..count {
                regs.push(read_u16_le(&f.code, &mut cur).map_err(map_format_err)?);
            }
            let regs = regs
                .iter()
                .map(|reg| format!("r{}", reg))
                .collect::<Vec<_>>()
                .join(", ");
            format!("MAKE_TUPLE r{}, [{}]", d, regs)
        }
        Opcode::MakeRecord => {
            let d = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let sid = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let count = read_u16_le(&f.code, &mut cur).map_err(map_format_err)? as usize;
            let mut regs = Vec::with_capacity(count);
            for _ in 0..count {
                regs.push(read_u16_le(&f.code, &mut cur).map_err(map_format_err)?);
            }
            let regs = regs
                .iter()
                .map(|reg| format!("r{}", reg))
                .collect::<Vec<_>>()
                .join(", ");
            let name = lookup_str(f, sid)?;
            format!("MAKE_RECORD r{}, {}, [{}]", d, name, regs)
        }
        Opcode::MakeAdt => {
            let d = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let sid = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let variant_sid = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let tag = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let count = read_u16_le(&f.code, &mut cur).map_err(map_format_err)? as usize;
            let mut regs = Vec::with_capacity(count);
            for _ in 0..count {
                regs.push(read_u16_le(&f.code, &mut cur).map_err(map_format_err)?);
            }
            let regs = regs
                .iter()
                .map(|reg| format!("r{}", reg))
                .collect::<Vec<_>>()
                .join(", ");
            let name = lookup_str(f, sid)?;
            let variant = lookup_str(f, variant_sid)?;
            format!(
                "MAKE_ADT r{}, {}::{}, tag={}, [{}]",
                d, name, variant, tag, regs
            )
        }
        Opcode::AdtTag => {
            let d = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let s = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let sid = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let name = lookup_str(f, sid)?;
            format!("ADT_TAG r{}, r{}, {}", d, s, name)
        }
        Opcode::AdtGet => {
            let d = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let s = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let sid = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let i = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let name = lookup_str(f, sid)?;
            format!("ADT_GET r{}, r{}, {}, {}", d, s, name, i)
        }
        Opcode::RecordGet => {
            let d = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let s = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let sid = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let i = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let name = lookup_str(f, sid)?;
            format!("RECORD_GET r{}, r{}, {}, {}", d, s, name, i)
        }
        Opcode::TupleGet => {
            let d = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let s = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let i = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            format!("TUPLE_GET r{}, r{}, {}", d, s, i)
        }
        Opcode::SequenceGet => {
            let d = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let s = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let i = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            format!("SEQUENCE_GET r{}, r{}, r{}", d, s, i)
        }
        Opcode::SequenceLen => {
            let d = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let s = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            format!("SEQUENCE_LEN r{}, r{}", d, s)
        }
        Opcode::SequenceIsEmpty => {
            let d = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let s = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            format!("SEQUENCE_IS_EMPTY r{}, r{}", d, s)
        }
        Opcode::SequenceContains => {
            let d = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let s = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let v = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            format!("SEQUENCE_CONTAINS r{}, r{}, r{}", d, s, v)
        }
        Opcode::SequencePush => {
            let d = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let s = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let v = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            format!("SEQUENCE_PUSH r{}, r{}, r{}", d, s, v)
        }
        Opcode::SequencePrepend => {
            let d = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let s = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let v = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            format!("SEQUENCE_PREPEND r{}, r{}, r{}", d, s, v)
        }
        Opcode::SequencePop => {
            let d = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let s = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            format!("SEQUENCE_POP r{}, r{}", d, s)
        }
        Opcode::MapEmpty => {
            let d = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            format!("MAP_EMPTY r{}", d)
        }
        Opcode::MapContains => {
            let d = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let m = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let k = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            format!("MAP_CONTAINS r{}, r{}, r{}", d, m, k)
        }
        Opcode::MapGet => {
            let d = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let m = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let k = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let dv = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            format!("MAP_GET r{}, r{}, r{}, r{}", d, m, k, dv)
        }
        Opcode::MapSet => {
            let d = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let m = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let k = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let v = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            format!("MAP_SET r{}, r{}, r{}, r{}", d, m, k, v)
        }
        Opcode::RngSeed => {
            let d = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let s = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            format!("RNG_SEED r{}, r{}", d, s)
        }
        Opcode::RngNextI32 => {
            let d = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let lo = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let hi = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            format!("RNG_NEXT_I32 r{}, r{}, r{}", d, lo, hi)
        }
        Opcode::ClosureCall => {
            let has_dst = read_u8(&f.code, &mut cur).map_err(map_format_err)? != 0;
            let d = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let closure = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let arg = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            if has_dst {
                format!("CLOSURE_CALL r{}, r{}, r{}", d, closure, arg)
            } else {
                format!("CLOSURE_CALL -, r{}, r{}", closure, arg)
            }
        }
        Opcode::LoadVar => {
            let d = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let s = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            format!("LOAD_VAR r{}, s{}", d, s)
        }
        Opcode::StoreVar => {
            let s = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let r = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            format!("STORE_VAR s{}, r{}", s, r)
        }
        Opcode::QAnd
        | Opcode::QOr
        | Opcode::QImpl
        | Opcode::QTruthAnd
        | Opcode::QTruthOr
        | Opcode::QTruthImpl
        | Opcode::BoolAnd
        | Opcode::BoolOr
        | Opcode::CmpI32Lt
        | Opcode::CmpI32Le
        | Opcode::CmpU32Lt
        | Opcode::CmpU32Le
        | Opcode::AddU32
        | Opcode::SubU32
        | Opcode::MulU32
        | Opcode::DivU32
        | Opcode::ModU32
        | Opcode::AddF64
        | Opcode::SubF64
        | Opcode::MulF64
        | Opcode::DivF64
        | Opcode::CmpEq
        | Opcode::CmpNe => {
            let d = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let l = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let r = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let op = match opcode {
                Opcode::QAnd => "Q_AND",
                Opcode::QOr => "Q_OR",
                Opcode::QImpl => "Q_IMPL",
                Opcode::QTruthAnd => "Q_TRUTH_AND",
                Opcode::QTruthOr => "Q_TRUTH_OR",
                Opcode::QTruthImpl => "Q_TRUTH_IMPL",
                Opcode::BoolAnd => "BOOL_AND",
                Opcode::BoolOr => "BOOL_OR",
                Opcode::CmpI32Lt => "CMP_I32_LT",
                Opcode::CmpI32Le => "CMP_I32_LE",
                Opcode::CmpU32Lt => "CMP_U32_LT",
                Opcode::CmpU32Le => "CMP_U32_LE",
                Opcode::AddU32 => "ADD_U32",
                Opcode::SubU32 => "SUB_U32",
                Opcode::MulU32 => "MUL_U32",
                Opcode::DivU32 => "DIV_U32",
                Opcode::ModU32 => "MOD_U32",
                Opcode::AddI32 => "ADD_I32",
                Opcode::SubI32 => "SUB_I32",
                Opcode::MulI32 => "MUL_I32",
                Opcode::DivI32 => "DIV_I32",
                Opcode::ModI32 => "MOD_I32",
                Opcode::AddF64 => "ADD_F64",
                Opcode::SubF64 => "SUB_F64",
                Opcode::MulF64 => "MUL_F64",
                Opcode::DivF64 => "DIV_F64",
                Opcode::AddFx => "ADD_FX",
                Opcode::SubFx => "SUB_FX",
                Opcode::MulFx => "MUL_FX",
                Opcode::DivFx => "DIV_FX",
                Opcode::CmpEq => "CMP_EQ",
                _ => "CMP_NE",
            };
            format!("{} r{}, r{}, r{}", op, d, l, r)
        }
        Opcode::QNot | Opcode::BoolNot | Opcode::QTruthNot => {
            let d = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let s = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let op = match opcode {
                Opcode::QNot => "Q_NOT",
                Opcode::QTruthNot => "Q_TRUTH_NOT",
                Opcode::BoolNot => "BOOL_NOT",
                _ => unreachable!(),
            };
            format!("{} r{}, r{}", op, d, s)
        }
        Opcode::Jmp => {
            let a = read_u32_le(&f.code, &mut cur).map_err(map_format_err)?;
            format!("JMP {}", a)
        }
        Opcode::JmpIf => {
            let c = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let a = read_u32_le(&f.code, &mut cur).map_err(map_format_err)?;
            format!("JMP_IF r{}, {}", c, a)
        }
        Opcode::Call => {
            let has = read_u8(&f.code, &mut cur).map_err(map_format_err)?;
            let d = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let n = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let argc = read_u16_le(&f.code, &mut cur).map_err(map_format_err)? as usize;
            for _ in 0..argc {
                let _ = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            }
            format!("CALL dst?{} r{} fn#{} argc={}", has, d, n, argc)
        }
        Opcode::Assert => {
            let r = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            format!("ASSERT r{}", r)
        }
        Opcode::GateRead => {
            let d = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let dev = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let port = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            format!("GATE_READ r{}, dev={}, port={}", d, dev, port)
        }
        Opcode::GateWrite => {
            let dev = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let port = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let s = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            format!("GATE_WRITE dev={}, port={}, r{}", dev, port, s)
        }
        Opcode::PulseEmit => {
            let sid = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            format!("PULSE_EMIT s{}", sid)
        }
        Opcode::StateQuery => {
            let d = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let sid = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            format!("STATE_QUERY r{}, s{}", d, sid)
        }
        Opcode::StateUpdate => {
            let sid = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            let src = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            format!("STATE_UPDATE s{}, r{}", sid, src)
        }
        Opcode::EventPost => {
            let sid = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            format!("EVENT_POST s{}", sid)
        }
        Opcode::ClockRead => {
            let d = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
            format!("CLOCK_READ r{}", d)
        }
        Opcode::Ret => {
            let has = read_u8(&f.code, &mut cur).map_err(map_format_err)?;
            if has != 0 {
                let r = read_u16_le(&f.code, &mut cur).map_err(map_format_err)?;
                format!("RET r{}", r)
            } else {
                "RET".to_string()
            }
        }
    };
    Ok((text, cur - f.instr_start))
}

#[cfg(test)]
mod tests {

    // GM-14 / VL-03: constructor-restored local moves. Differential against the
    // same build with only this plan disabled (test switch): values, errors and
    // Steps must be identical; only the physical copy work may differ.
    mod gm14_vl03_constructor_local_move_tests {
        use super::*;

        const CHAIN: &str = r#"
record Node {
    value: i32,
    next: Option(Node),
}

fn build(depth: i32) -> Node {
    let mut n: Node = Node { value: 0, next: Option::None };
    let mut i: i32 = 0;
    while i < depth {
        n = Node { value: i, next: Option::Some(n) };
        i = i + 1;
    }
    return n;
}

fn keep_alias(depth: i32) -> Node {
    let mut n: Node = Node { value: -1, next: Option::None };
    let mut kept: Node = n;
    let mut i: i32 = 0;
    while i < depth {
        n = Node { value: i, next: Option::Some(n) };
        if i == 2 {
            kept = n;
        }
        i = i + 1;
    }
    return Node { value: kept.value, next: Option::Some(kept) };
}

fn self_read(depth: i32) -> Node {
    let mut n: Node = Node { value: 0, next: Option::None };
    let mut i: i32 = 0;
    while i < depth {
        n = Node { value: n.value + 1, next: Option::Some(n) };
        i = i + 1;
    }
    return n;
}

fn other_target(depth: i32) -> Node {
    let mut n: Node = Node { value: 0, next: Option::None };
    let mut m: Node = n;
    let mut i: i32 = 0;
    while i < depth {
        m = Node { value: i, next: Option::Some(n) };
        n = m;
        i = i + 1;
    }
    return m;
}

fn build_then_trap(depth: i32) -> Node {
    let n: Node = build(depth);
    assert(n.value == -5);
    return n;
}

fn main() {
    return;
}
"#;

        fn run(
            entry: &str,
            depth: i32,
            max_steps: Option<usize>,
            disable: bool,
        ) -> (Result<Value, RuntimeError>, usize) {
            let bytes = compile_program_to_semcode(CHAIN).expect("compile");
            let token = sm_verify::verify_semcode_token(&bytes).expect("verify");
            let entry = token.require_entry(entry).expect("entry");
            let mut config = ExecutionConfig::for_context(ExecutionContext::VerifiedLocal);
            if let Some(steps) = max_steps {
                config.quotas.max_steps = steps;
            }
            VM_TEST_DISABLE_CONSTRUCTOR_MOVES.with(|c| c.set(disable));
            // GM-15: the liveness plan also covers this chain; "disabled" keeps
            // meaning C13 behaviour (no local move for the chain at all).
            VM_TEST_DISABLE_LIVENESS_MOVES.with(|c| c.set(disable));
            VM_TEST_CLONED_NODES.with(|c| c.set(0));
            let result = run_verified_function_semcode_with_args_and_config(
                &entry,
                vec![Value::I32(depth)],
                config,
            );
            let nodes = VM_TEST_CLONED_NODES.with(|c| c.get());
            VM_TEST_DISABLE_CONSTRUCTOR_MOVES.with(|c| c.set(false));
            VM_TEST_DISABLE_LIVENESS_MOVES.with(|c| c.set(false));
            (result, nodes)
        }

        /// Smallest Steps budget that completes: equal in both modes means the
        /// charged Steps are identical.
        fn minimal_steps(entry: &str, depth: i32, disable: bool) -> usize {
            // Budgets may only be tightened below the admitted quota.
            let admitted = ExecutionConfig::for_context(ExecutionContext::VerifiedLocal)
                .quotas
                .max_steps;
            let (mut lo, mut hi) = (1usize, admitted);
            assert!(
                run(entry, depth, Some(hi), disable).0.is_ok(),
                "{entry} {depth}"
            );
            while lo < hi {
                let mid = (lo + hi) / 2;
                if run(entry, depth, Some(mid), disable).0.is_ok() {
                    hi = mid;
                } else {
                    lo = mid + 1;
                }
            }
            lo
        }

        #[test]
        fn gm14_vl03_build_loop_copy_work_is_linear_with_the_plan_and_quadratic_without() {
            let (planned_200, disabled_200) = (
                run("build", 200, None, false).1,
                run("build", 200, None, true).1,
            );
            let (planned_400, disabled_400) = (
                run("build", 400, None, false).1,
                run("build", 400, None, true).1,
            );
            // Red baseline (C13 behaviour): doubling depth roughly quadruples copying.
            assert!(
                disabled_400 * 10 > disabled_200 * 35,
                "{disabled_200} -> {disabled_400}"
            );
            // GM-14: copying is linear and bounded by a small multiple of depth.
            assert!(
                planned_400 <= 2 * planned_200 + 8,
                "{planned_200} -> {planned_400}"
            );
            assert!(planned_400 < 16 * 400, "{planned_400}");
            assert!(
                disabled_400 > 10 * planned_400,
                "{planned_400} vs {disabled_400}"
            );
        }

        #[test]
        fn gm14_vl03_move_preserves_values_errors_and_steps() {
            for entry in ["build", "keep_alias", "self_read", "other_target"] {
                for depth in [0, 1, 3, 40] {
                    let (planned, _) = run(entry, depth, None, false);
                    let (disabled, _) = run(entry, depth, None, true);
                    assert_eq!(
                        planned.as_ref().ok(),
                        disabled.as_ref().ok(),
                        "{entry} {depth}"
                    );
                    assert!(planned.is_ok(), "{entry} {depth}: {planned:?}");
                    assert_eq!(
                        minimal_steps(entry, depth, false),
                        minimal_steps(entry, depth, true),
                        "{entry} {depth}: Steps must be unchanged"
                    );
                }
            }
            // Aliasing: the snapshot taken at i == 2 is unaffected by later moves.
            let (kept, _) = run("keep_alias", 10, None, false);
            let Ok(Value::Record(outer)) = kept else {
                panic!("record expected");
            };
            assert_eq!(outer.slots[0], Value::I32(2));
            // Terminal errors: identical error and identical quota trip points.
            let (planned_trap, _) = run("build_then_trap", 30, None, false);
            let (disabled_trap, _) = run("build_then_trap", 30, None, true);
            assert_eq!(planned_trap.as_ref().err(), disabled_trap.as_ref().err());
            assert!(matches!(
                planned_trap,
                Err(RuntimeError::Trap(RuntimeTrap::AssertionFailed))
            ));
            for budget in [5usize, 60, 200, 333] {
                let (planned_quota, _) = run("build", 30, Some(budget), false);
                let (disabled_quota, _) = run("build", 30, Some(budget), true);
                assert_eq!(
                    planned_quota.as_ref().err(),
                    disabled_quota.as_ref().err(),
                    "{budget}"
                );
                assert!(
                    matches!(planned_quota, Err(RuntimeError::QuotaExceeded(_))),
                    "{budget}"
                );
            }
        }

        #[test]
        fn gm14_vl03_planner_claims_only_the_restored_constructor_chain() {
            let bytes = compile_program_to_semcode(CHAIN).expect("compile");
            let token = sm_verify::verify_semcode_token(&bytes).expect("verify");
            let entry = token.require_entry("main").expect("entry");
            let config = ExecutionConfig::for_context(ExecutionContext::VerifiedLocal);
            let program = prepare_verified_execution(&entry, config.quotas).expect("prepare");
            let plan = ConsumptionPlan::build(&program.functions);
            let claimed = |name: &str| {
                let mut kinds: Vec<_> = plan
                    .call_local_moves
                    .get(name)
                    .map(|m| m.values().copied().collect())
                    .unwrap_or_default();
                kinds.sort_by_key(|k| *k as u8);
                kinds
            };
            let pair = vec![ConsumeSite::Local, ConsumeSite::StoreSource];
            assert_eq!(claimed("build"), pair);
            assert_eq!(claimed("keep_alias"), pair);
            // `n.value` reads S before the moved load; the moved load is the
            // later one, so exactly one pair is still claimed.
            assert_eq!(claimed("self_read"), pair);
            // `m = Node{.., Some(n)}` stores to a different local: no claim.
            assert!(claimed("other_target").is_empty());
        }
    }
    mod gm15_liveness_local_move_tests {
        use super::*;

        const PROGRAM: &str = r#"
record Node {
    value: i32,
    next: Option(Node),
}

fn other_target(depth: i32) -> Node {
    let mut n: Node = Node { value: 0, next: Option::None };
    let mut m: Node = n;
    let mut i: i32 = 0;
    while i < depth {
        m = Node { value: i, next: Option::Some(n) };
        n = m;
        i = i + 1;
    }
    return m;
}

fn other_target_n(depth: i32) -> Node {
    let mut n: Node = Node { value: 0, next: Option::None };
    let mut m: Node = n;
    let mut i: i32 = 0;
    while i < depth {
        m = Node { value: i, next: Option::Some(n) };
        n = m;
        i = i + 1;
    }
    return n;
}

fn swap(depth: i32) -> Node {
    let mut a: Node = Node { value: 0, next: Option::None };
    let mut b: Node = Node { value: 1, next: Option::None };
    let mut t: Node = a;
    let mut i: i32 = 0;
    while i < depth {
        t = a;
        a = b;
        b = Node { value: i, next: Option::Some(t) };
        i = i + 1;
    }
    return Node { value: a.value, next: Option::Some(b) };
}

fn conditional(depth: i32) -> Node {
    let mut n: Node = Node { value: 0, next: Option::None };
    let mut i: i32 = 0;
    while i < depth {
        if i % 3 == 0 {
            n = Node { value: i, next: Option::Some(n) };
        } else {
            let m: Node = Node { value: 0 - i, next: Option::Some(n) };
            n = m;
        }
        i = i + 1;
    }
    return n;
}

fn live_snapshot(depth: i32) -> i32 {
    let mut n: Node = Node { value: 7, next: Option::None };
    let mut kept: Node = n;
    let mut sum: i32 = 0;
    let mut i: i32 = 0;
    while i < depth {
        kept = n;
        n = Node { value: i, next: Option::Some(n) };
        sum = sum + kept.value;
        i = i + 1;
    }
    return sum + n.value + kept.value;
}

fn branch_live(depth: i32) -> i32 {
    let mut n: Node = Node { value: 5, next: Option::None };
    let mut m: Node = n;
    let mut total: i32 = 0;
    let mut i: i32 = 0;
    while i < depth {
        m = n;
        if i % 2 == 1 {
            total = total + n.value;
        }
        n = Node { value: i, next: Option::Some(m) };
        i = i + 1;
    }
    return total + m.value;
}

fn loop_read(depth: i32) -> i32 {
    let n: Node = Node { value: 3, next: Option::None };
    let mut copy: Node = n;
    let mut i: i32 = 0;
    while i < depth {
        copy = n;
        i = i + 1;
    }
    return copy.value + n.value;
}

fn swap_then_trap(depth: i32) -> Node {
    let n: Node = swap(depth);
    assert(n.value == -5);
    return n;
}

fn main() {
    return;
}
"#;

        /// 0: all plans; 1: GM-15 liveness off (C14 behaviour); 2: liveness and
        /// GM-14 constructor plan off.
        fn run(
            entry: &str,
            depth: i32,
            max_steps: Option<usize>,
            mode: u8,
        ) -> (Result<Value, RuntimeError>, usize) {
            let bytes = compile_program_to_semcode(PROGRAM).expect("compile");
            let token = sm_verify::verify_semcode_token(&bytes).expect("verify");
            let entry = token.require_entry(entry).expect("entry");
            let mut config = ExecutionConfig::for_context(ExecutionContext::VerifiedLocal);
            if let Some(steps) = max_steps {
                config.quotas.max_steps = steps;
            }
            VM_TEST_DISABLE_LIVENESS_MOVES.with(|c| c.set(mode >= 1));
            VM_TEST_DISABLE_CONSTRUCTOR_MOVES.with(|c| c.set(mode >= 2));
            VM_TEST_CLONED_NODES.with(|c| c.set(0));
            let result = run_verified_function_semcode_with_args_and_config(
                &entry,
                vec![Value::I32(depth)],
                config,
            );
            let nodes = VM_TEST_CLONED_NODES.with(|c| c.get());
            VM_TEST_DISABLE_LIVENESS_MOVES.with(|c| c.set(false));
            VM_TEST_DISABLE_CONSTRUCTOR_MOVES.with(|c| c.set(false));
            (result, nodes)
        }

        fn minimal_steps(entry: &str, depth: i32, mode: u8) -> usize {
            let admitted = ExecutionConfig::for_context(ExecutionContext::VerifiedLocal)
                .quotas
                .max_steps;
            let (mut lo, mut hi) = (1usize, admitted);
            assert!(
                run(entry, depth, Some(hi), mode).0.is_ok(),
                "{entry} {depth}"
            );
            while lo < hi {
                let mid = (lo + hi) / 2;
                if run(entry, depth, Some(mid), mode).0.is_ok() {
                    hi = mid;
                } else {
                    lo = mid + 1;
                }
            }
            lo
        }

        fn liveness_pcs(entry_fn: &str) -> Vec<usize> {
            let bytes = compile_program_to_semcode(PROGRAM).expect("compile");
            let token = sm_verify::verify_semcode_token(&bytes).expect("verify");
            let entry = token.require_entry("main").expect("entry");
            let config = ExecutionConfig::for_context(ExecutionContext::VerifiedLocal);
            let program = prepare_verified_execution(&entry, config.quotas).expect("prepare");
            let plan = ConsumptionPlan::build(&program.functions);
            let mut pcs: Vec<usize> = plan
                .liveness_moves
                .get(entry_fn)
                .map(|s| s.iter().copied().collect())
                .unwrap_or_default();
            pcs.sort_unstable();
            pcs
        }

        #[test]
        fn gm15_residual_vl03_patterns_copy_linearly_with_liveness() {
            for entry in ["other_target_n", "swap", "conditional"] {
                let n200 = run(entry, 200, None, 0).1;
                let n400 = run(entry, 400, None, 0).1;
                let c14_200 = run(entry, 200, None, 1).1;
                let c14_400 = run(entry, 400, None, 1).1;
                let off_400 = run(entry, 400, None, 2).1;
                // GM-15: bounded per-iteration copying (linear in depth).
                assert!(n400 <= 2 * n200 + 16, "{entry}: {n200} -> {n400}");
                assert!(n400 < 16 * 400, "{entry}: {n400}");
                // No plan at all is quadratic.
                assert!(off_400 > 10 * n400, "{entry}: {n400} vs {off_400}");
                eprintln!("{entry}: gm15 {n200}->{n400} c14 {c14_200}->{c14_400} none {off_400}");
            }
            // Red baseline for patterns C14 did not cover: still quadratic in C14 mode.
            // `other_target` returns `m`, so `m` is live after `n = m` on the loop-exit
            // path: that copy is required (a recorded counterexample, not a move).
            let ot_200 = run("other_target", 200, None, 0).1;
            let ot_400 = run("other_target", 400, None, 0).1;
            assert!(
                ot_400 * 10 > ot_200 * 35,
                "other_target: {ot_200} -> {ot_400}"
            );
            for entry in ["other_target_n", "swap"] {
                let c14_200 = run(entry, 200, None, 1).1;
                let c14_400 = run(entry, 400, None, 1).1;
                assert!(
                    c14_400 * 10 > c14_200 * 35,
                    "{entry}: {c14_200} -> {c14_400}"
                );
            }
        }

        #[test]
        fn gm15_liveness_preserves_values_errors_steps_and_quota_trips() {
            for entry in [
                "other_target",
                "other_target_n",
                "swap",
                "conditional",
                "live_snapshot",
                "branch_live",
                "loop_read",
            ] {
                for depth in [0, 1, 2, 3, 7, 40] {
                    let results: Vec<_> = (0..3).map(|m| run(entry, depth, None, m).0).collect();
                    assert!(results[0].is_ok(), "{entry} {depth}: {:?}", results[0]);
                    assert_eq!(
                        results[0].as_ref().ok(),
                        results[1].as_ref().ok(),
                        "{entry} {depth}"
                    );
                    assert_eq!(
                        results[0].as_ref().ok(),
                        results[2].as_ref().ok(),
                        "{entry} {depth}"
                    );
                }
                let steps: Vec<_> = (0..3).map(|m| minimal_steps(entry, 9, m)).collect();
                assert_eq!(steps[0], steps[1], "{entry}: Steps must be unchanged");
                assert_eq!(steps[0], steps[2], "{entry}: Steps must be unchanged");
                for budget in [5usize, 40, 97, steps[0] - 1] {
                    let errs: Vec<_> = (0..3).map(|m| run(entry, 9, Some(budget), m).0).collect();
                    assert!(
                        matches!(errs[0], Err(RuntimeError::QuotaExceeded(_))),
                        "{entry} {budget}"
                    );
                    assert_eq!(
                        errs[0].as_ref().err(),
                        errs[1].as_ref().err(),
                        "{entry} {budget}"
                    );
                    assert_eq!(
                        errs[0].as_ref().err(),
                        errs[2].as_ref().err(),
                        "{entry} {budget}"
                    );
                }
            }
            let traps: Vec<_> = (0..3)
                .map(|m| run("swap_then_trap", 30, None, m).0)
                .collect();
            assert!(matches!(
                traps[0],
                Err(RuntimeError::Trap(RuntimeTrap::AssertionFailed))
            ));
            assert_eq!(traps[0].as_ref().err(), traps[1].as_ref().err());
            assert_eq!(traps[0].as_ref().err(), traps[2].as_ref().err());
            // Exact expected values (independent of any plan).
            assert_eq!(
                run("live_snapshot", 4, None, 0).0.ok(),
                Some(Value::I32(7 + 1 + 2 + 3 + 2))
            );
            assert_eq!(
                run("branch_live", 4, None, 0).0.ok(),
                Some(Value::I32(2 + 2))
            );
            assert_eq!(run("loop_read", 4, None, 0).0.ok(), Some(Value::I32(6)));
        }

        #[test]
        fn gm15_still_live_values_are_never_moved() {
            // Negative cases: the loaded local is read again on some path before
            // any redefinition, so no LOAD_VAR of it may be planned.
            let bytes = compile_program_to_semcode(PROGRAM).expect("compile");
            let token = sm_verify::verify_semcode_token(&bytes).expect("verify");
            let entry = token.require_entry("main").expect("entry");
            let config = ExecutionConfig::for_context(ExecutionContext::VerifiedLocal);
            let program = prepare_verified_execution(&entry, config.quotas).expect("prepare");
            // Locals are emitted as `__sm_local_<k>_<name>`.
            let is_local = |s: Result<&str, RuntimeError>, name: &str| {
                s.is_ok_and(|s| s.starts_with("__sm_local_") && s.ends_with(&format!("_{name}")))
            };
            // pcs of "LOAD_VAR r, from; STORE_VAR to, r" (a plain local-to-local copy).
            let copies = |func: &str, from: &str, to: &str| -> Vec<usize> {
                let f = &program.functions[func];
                let mut instrs = Vec::new();
                scan_function_bytecode(f, Some(&mut instrs)).expect("scan");
                instrs
                    .windows(2)
                    .filter(|w| {
                        w[0].opcode == Some(Opcode::LoadVar)
                            && is_local(lookup_str(f, w[0].u16s[1]), from)
                            && w[1].opcode == Some(Opcode::StoreVar)
                            && is_local(lookup_str(f, w[1].u16s[0]), to)
                            && w[1].u16s[1] == w[0].u16s[0]
                    })
                    .map(|w| w[0].pc)
                    .collect()
            };
            for (func, from, to) in [
                ("live_snapshot", "n", "kept"),
                ("branch_live", "n", "m"),
                ("loop_read", "n", "copy"),
                ("other_target", "m", "n"),
            ] {
                let loads = copies(func, from, to);
                assert!(!loads.is_empty(), "{func}: {from} -> {to}");
                for pc in loads {
                    assert!(
                        !liveness_pcs(func).contains(&pc),
                        "{func}: {from} is still live after {to} = {from} @ {pc}"
                    );
                }
            }
            // Positive: the swap and the different-destination copies move.
            let planned = liveness_pcs("swap");
            for (from, to) in [("a", "t"), ("b", "a")] {
                // The initializer copy (`let mut t = a`) must copy: `a` is read in the
                // loop. The loop-body copy is the one that moves.
                let loads = copies("swap", from, to);
                let in_loop = *loads.iter().max().expect("copy");
                assert!(
                    planned.contains(&in_loop),
                    "swap: {to} = {from}: {planned:?}"
                );
                if from == "a" {
                    assert_eq!(loads.len(), 2);
                    assert!(!planned.contains(&loads.iter().copied().min().unwrap()));
                }
            }
            let loads = copies("other_target_n", "m", "n");
            assert_eq!(loads.len(), 1);
            assert!(liveness_pcs("other_target_n").contains(&loads[0]));
        }
    }
    use super::*;
    use crate::semcode_format::read_utf8;
    use sm_emit::{
        compile_program_to_semcode, compile_program_to_semcode_with_options, CompileProfile,
        OptLevel, ACTIVATION_MODE_FRAME_ENTRY, OWNERSHIP_EVENT_KIND_BORROW,
        OWNERSHIP_EVENT_KIND_WRITE, OWNERSHIP_PATH_COMPONENT_FIELD_SYMBOL,
        OWNERSHIP_PATH_COMPONENT_TUPLE_INDEX, OWNERSHIP_SECTION_TAG,
        SEMCODE_OWNERSHIP_ANCHOR_MIN_REVISION, SIGNATURE_SECTION_TAG,
        WRITE_EXECUTION_MODE_STORE_VAR_SITE,
    };
    use sm_ir::{emit_ir_to_semcode, IrFunction, IrInstr};
    use sm_runtime_core::{
        ExecutionConfig, ExecutionContext, PathComponent, QuotaExceeded, QuotaKind, RuntimeTrap,
    };

    #[cfg(feature = "vm-profile")]
    mod profile_tests {
        use super::*;
        use sm_emit::Opcode;

        #[test]
        fn opcode_profile_starts_empty_and_records_counts() {
            let mut profile = VmOpcodeProfile::default();
            assert!(profile.is_empty());
            assert_eq!(profile.total_instructions(), 0);
            assert_eq!(profile.count(Opcode::LoadQ), 0);
            assert!(profile.top_n(0).is_empty());

            profile.record_opcode_slot(Opcode::LoadQ);
            profile.record_opcode_slot(Opcode::LoadQ);
            profile.record_opcode_slot(Opcode::QAnd);

            assert!(!profile.is_empty());
            assert_eq!(profile.total_instructions(), 3);
            assert_eq!(profile.count(Opcode::LoadQ), 2);
            assert_eq!(profile.count(Opcode::QAnd), 1);
            assert_eq!(profile.count(Opcode::Ret), 0);
        }

        #[test]
        fn opcode_profile_ranks_and_summarizes_top_entries() {
            let mut profile = VmOpcodeProfile::default();
            profile.record_opcode_slot(Opcode::LoadQ);
            profile.record_opcode_slot(Opcode::LoadQ);
            profile.record_opcode_slot(Opcode::QAnd);
            profile.record_opcode_slot(Opcode::QAnd);
            profile.record_opcode_slot(Opcode::QAnd);
            profile.record_opcode_slot(Opcode::CmpEq);

            let top = profile.top_n(3);
            assert_eq!(top.len(), 3);
            assert_eq!(top[0], (Opcode::QAnd, 3));
            assert_eq!(top[1], (Opcode::LoadQ, 2));
            assert_eq!(top[2], (Opcode::CmpEq, 1));

            let summary = profile.summary_top_n(3);
            assert!(summary.contains("sm-vm opcode profile: total_instructions=6"));
            assert!(summary.contains("QAnd"));
            assert!(summary.contains("LoadQ"));
            assert!(summary.contains("CmpEq"));
        }

        #[test]
        fn opcode_profile_table_round_trips_all_slots() {
            for (index, opcode) in OPCODE_PROFILE_OPCODES.iter().enumerate() {
                assert_eq!(opcode_profile_index(*opcode), index);
                assert_eq!(opcode_from_profile_index(index), Some(*opcode));
            }
            assert_eq!(opcode_from_profile_index(OPCODE_PROFILE_SLOT_COUNT), None);
        }
    }

    mod helper_boundary_result_observation_tests {
        use super::*;

        fn observe_verified_entry_semcode(name: &str, source: &str) -> VmTestObservation {
            let bytes = compile_program_to_semcode(source)
                .unwrap_or_else(|err| panic!("{name}: compile failed: {err:?}"));
            let token = sm_verify::verify_semcode_token(&bytes)
                .unwrap_or_else(|err| panic!("{name}: verify failed: {err}"));
            let entry = token
                .require_entry("main")
                .unwrap_or_else(|err| panic!("{name}: entry resolution failed: {err:?}"));

            let observe = |disable_liveness: bool| {
                VM_TEST_DISABLE_LIVENESS_MOVES.with(|c| c.set(disable_liveness));
                vm_test_clear_terminal_observation();
                let result = run_verified_entry_semcode_with_config(
                    &entry,
                    ExecutionConfig::for_context(ExecutionContext::VerifiedLocal),
                );
                VM_TEST_DISABLE_LIVENESS_MOVES.with(|c| c.set(false));
                match result {
                    Ok(()) => vm_test_take_terminal_observation().unwrap_or(VmTestObservation {
                        status: VmTestStatus::Failed,
                        observable: None,
                        trap: Some(format!("{name}: missing terminal observation")),
                    }),
                    Err(err) => VmTestObservation {
                        status: VmTestStatus::Failed,
                        observable: None,
                        trap: Some(format!("{err}")),
                    },
                }
            };
            // GM-15: this harness also observes the entry frame's final locals,
            // which no production caller can see (frames are retired on RET and
            // on terminal errors). The liveness plan legitimately removes dead
            // locals, so the full-locals observation is taken with that plan off,
            // and the planned run must agree on status, return value and trap,
            // and on every local it still holds.
            let full = observe(true);
            let planned = observe(false);
            assert_eq!(
                planned.status, full.status,
                "{name}: status with liveness plan"
            );
            assert_eq!(planned.trap, full.trap, "{name}: trap with liveness plan");
            match (&planned.observable, &full.observable) {
                (Some(p), Some(f)) => {
                    let (p_ret, p_locals) = p.split_once("; locals=").expect("planned split");
                    let (f_ret, f_locals) = f.split_once("; locals=").expect("full split");
                    assert_eq!(p_ret, f_ret, "{name}: return value with liveness plan");
                    let f_entries: Vec<&str> = f_locals
                        .trim_matches(|c| c == '[' || c == ']')
                        .split(", ")
                        .collect();
                    for entry in p_locals
                        .trim_matches(|c| c == '[' || c == ']')
                        .split(", ")
                        .filter(|e| !e.is_empty())
                    {
                        assert!(f_entries.contains(&entry), "{name}: {entry} not in {f}");
                    }
                }
                (p, f) => assert_eq!(p, f, "{name}: observable with liveness plan"),
            }
            full
        }

        fn canonicalize_terminal_observable(observable: &str, semantic_locals: &[&str]) -> String {
            let (ret_part, locals_part) = observable
                .split_once("; locals=")
                .expect("terminal observable return/locals split");
            let locals_part = locals_part
                .strip_prefix('[')
                .and_then(|s| s.strip_suffix(']'))
                .expect("terminal observable locals list");

            let locals = locals_part
                .split(", ")
                .filter_map(|entry| entry.split_once('='))
                .map(|(name, value)| (name.trim(), value.trim()))
                .collect::<Vec<_>>();

            let mut selected = Vec::new();
            for wanted in semantic_locals {
                let (_, value) = locals
                    .iter()
                    .find(|(name, _)| {
                        name.strip_prefix("__sm_local_")
                            .and_then(|rest| rest.split_once('_'))
                            .map(|(_, semantic_name)| semantic_name)
                            .unwrap_or(name)
                            == *wanted
                    })
                    .unwrap_or_else(|| {
                        panic!("missing expected semantic local '{wanted}' in {observable}")
                    });
                selected.push(format!("{wanted}={value}"));
            }

            format!("{ret_part}; locals=[{}]", selected.join(", "))
        }

        #[test]
        fn private_vm_observation_helper_captures_terminal_state() {
            let observation = observe_verified_entry_semcode("empty_main", "fn main() { return; }");
            assert_eq!(observation.status, VmTestStatus::Completed);
            assert!(observation.trap.is_none());

            let observable = observation
                .observable
                .as_deref()
                .expect("terminal observable");
            assert!(observable.contains("return=Unit"));
            assert!(observable.contains("locals=[]"));
        }

        #[test]
        fn source_qtruth_intrinsics_compile_verify_and_execute() {
            let cases = [
                (
                    "qtruth_and",
                    "fn main() { let result: quad = qtruth_and(T, F); return; }",
                    "return=Unit; locals=[__sm_local_0_result=Quad(F)]",
                ),
                (
                    "qtruth_or",
                    "fn main() { let result: quad = qtruth_or(T, F); return; }",
                    "return=Unit; locals=[__sm_local_0_result=Quad(T)]",
                ),
                (
                    "qtruth_not",
                    "fn main() { let result: quad = qtruth_not(T); return; }",
                    "return=Unit; locals=[__sm_local_0_result=Quad(F)]",
                ),
                (
                    "qtruth_impl",
                    "fn main() { let result: quad = qtruth_impl(T, F); return; }",
                    "return=Unit; locals=[__sm_local_0_result=Quad(F)]",
                ),
            ];

            for (name, source, expected) in cases {
                let observation = observe_verified_entry_semcode(name, source);
                assert_eq!(
                    observation.status,
                    VmTestStatus::Completed,
                    "{name} did not complete"
                );
                assert!(
                    observation.trap.is_none(),
                    "{name} trapped: {:?}",
                    observation.trap
                );
                assert_eq!(
                    observation.observable.as_deref(),
                    Some(expected),
                    "{name} result"
                );
            }
        }

        struct HelperBoundaryPair {
            name: &'static str,
            helper_fixture: &'static str,
            inline_fixture: &'static str,
            helper_source: &'static str,
            inline_source: &'static str,
            semantic_locals: &'static [&'static str],
        }

        const HELPER_BOUNDARY_PAIRS: &[HelperBoundaryPair] = &[
            HelperBoundaryPair {
                name: "vm-m9 helper boundary",
                helper_fixture: "scalar_helper_boundary_helper.sm",
                inline_fixture: "scalar_helper_boundary_inline.sm",
                helper_source: include_str!(
                    "../tests/fixtures/profiling/scalar_movement/scalar_helper_boundary_helper.sm"
                ),
                inline_source: include_str!(
                    "../tests/fixtures/profiling/scalar_movement/scalar_helper_boundary_inline.sm"
                ),
                semantic_locals: &["checksum", "merged_count", "score"],
            },
            HelperBoundaryPair {
                name: "g2 helper single-call",
                helper_fixture: "scalar_helper_boundary_single_call_helper.sm",
                inline_fixture: "scalar_helper_boundary_single_call_inline.sm",
                helper_source: include_str!(
                    "../tests/fixtures/profiling/scalar_movement/g2/scalar_helper_boundary_single_call_helper.sm"
                ),
                inline_source: include_str!(
                    "../tests/fixtures/profiling/scalar_movement/g2/scalar_helper_boundary_single_call_inline.sm"
                ),
                semantic_locals: &["checksum", "hit_count", "score"],
            },
            HelperBoundaryPair {
                name: "g2 helper call-chain",
                helper_fixture: "scalar_helper_boundary_call_chain_helper.sm",
                inline_fixture: "scalar_helper_boundary_call_chain_inline.sm",
                helper_source: include_str!(
                    "../tests/fixtures/profiling/scalar_movement/g2/scalar_helper_boundary_call_chain_helper.sm"
                ),
                inline_source: include_str!(
                    "../tests/fixtures/profiling/scalar_movement/g2/scalar_helper_boundary_call_chain_inline.sm"
                ),
                semantic_locals: &["checksum", "chain_hits", "score"],
            },
        ];

        fn assert_helper_boundary_pair_equivalence(pair: &HelperBoundaryPair) {
            let helper = observe_verified_entry_semcode(pair.helper_fixture, pair.helper_source);
            let inline = observe_verified_entry_semcode(pair.inline_fixture, pair.inline_source);
            let helper_observable = helper.observable.as_deref().map(|observable| {
                canonicalize_terminal_observable(observable, pair.semantic_locals)
            });
            let inline_observable = inline.observable.as_deref().map(|observable| {
                canonicalize_terminal_observable(observable, pair.semantic_locals)
            });

            println!("pair: {}", pair.name);
            println!(
                "  helper: status={:?} observable={:?}",
                helper.status, helper.observable
            );
            println!(
                "  inline:  status={:?} observable={:?}",
                inline.status, inline.observable
            );

            assert_eq!(
                helper.status,
                VmTestStatus::Completed,
                "{} helper run did not complete",
                pair.name
            );
            assert_eq!(
                inline.status,
                VmTestStatus::Completed,
                "{} inline run did not complete",
                pair.name
            );
            assert!(helper.trap.is_none(), "{} helper run trapped", pair.name);
            assert!(inline.trap.is_none(), "{} inline run trapped", pair.name);
            assert_eq!(
                helper_observable, inline_observable,
                "{} helper and inline observations diverged",
                pair.name
            );
        }

        #[test]
        fn helper_boundary_pair_equivalence_harness_matches_terminal_observations() {
            for pair in HELPER_BOUNDARY_PAIRS {
                assert_helper_boundary_pair_equivalence(pair);
            }
        }
    }

    #[test]
    fn vm_runs_empty_main() {
        let src = "fn main() { return; }";
        let bytes = compile_program_to_semcode(src).expect("compile");
        run_semcode(&bytes).expect("run");
    }

    #[test]
    fn verified_entry_routes_share_nonwidening_admission_gate() {
        let bytes = compile_program_to_semcode("fn main() { return; }").expect("compile");
        let config = ExecutionConfig::for_context(ExecutionContext::VerifiedLocal);
        let token = verify_semcode_token_with_quotas(&bytes, config.quotas).expect("verify");
        let entry = token.require_entry("main").expect("entry");
        let caps = prom_cap::CapabilityManifest::for_application_profile(
            prom_cap::ApplicationCapabilityProfile::Pure,
        );
        let mut host = prom_abi::RecordingHostAbi::default();
        let mut app_host = UnusedApplicationHost;
        fn rejected<T>(result: Result<T, RuntimeError>) {
            assert!(matches!(result, Err(RuntimeError::VerifierRejected(report))
                if report.diagnostics.iter().any(|d| d.code == sm_verify::VerificationCode::ResourceLimitExceeded)));
        }
        let mutations: [fn(&mut RuntimeQuotas); 8] = [
            |q| q.max_steps += 1,
            |q| q.max_calls += 1,
            |q| q.max_frames += 1,
            |q| q.max_stack_depth += 1,
            |q| q.max_registers += 1,
            |q| q.max_effect_calls += 1,
            |q| q.max_symbol_table += 1,
            |q| q.max_debug_symbols_per_function += 1,
        ];
        for mutate in mutations {
            let mut widened = config;
            mutate(&mut widened.quotas);
            rejected(run_verified_entry_semcode_with_config(&entry, widened));
            rejected(
                run_verified_entry_semcode_collecting_hello_observations_with_config(
                    &entry, widened,
                ),
            );
            rejected(run_verified_function_semcode_with_args_and_config(
                &entry,
                vec![],
                widened,
            ));
            rejected(
                run_verified_entry_semcode_with_host_and_capabilities_and_config(
                    &entry, &mut host, &caps, widened,
                ),
            );
            rejected(
                run_verified_entry_semcode_with_application_host_and_capabilities_and_config(
                    &entry,
                    &mut app_host,
                    &caps,
                    widened,
                ),
            );
            let metered = run_verified_entry_semcode_with_application_host_and_capabilities_and_config_metered(&entry, &mut app_host, &caps, widened);
            rejected(metered.result);
            assert!(metered.counters.is_none(), "rejected before VM creation");
            #[cfg(feature = "vm-profile")]
            rejected(run_verified_entry_semcode_with_profile(&entry, widened));
        }
        // Tighter execution budgets are enforced, while changed static
        // admission-only limits require a fresh token rather than being ignored.
        let mut tighter = config;
        tighter.quotas.max_symbol_table -= 1;
        rejected(run_verified_entry_semcode_with_config(&entry, tighter));
        tighter = config;
        tighter.quotas.max_debug_symbols_per_function -= 1;
        rejected(run_verified_entry_semcode_with_config(&entry, tighter));
        let mut admitted = config.quotas;
        admitted.max_steps -= 1;
        let small = verify_semcode_token_with_quotas(&bytes, admitted).expect("verify small");
        let small_entry = small.require_entry("main").expect("entry small");
        rejected(run_verified_entry_semcode(&small_entry));
        rejected(run_verified_entry_semcode_collecting_hello_observations(
            &small_entry,
        ));
        rejected(run_verified_function_semcode_with_args(
            &small_entry,
            vec![],
        ));
        assert!(host.reads.is_empty() && host.writes.is_empty() && host.pulses.is_empty());
        run_verified_entry_semcode_with_config(&entry, config).expect("unchanged authority");
    }

    #[test]
    fn arg_hard_ceiling_must_fit_admission_even_before_adaptive_growth() {
        use crate::arg_policy::{ArgBudgets, ArgPolicy};
        let bytes = compile_program_to_semcode("fn main() { return; }").expect("compile");
        let quotas = RuntimeQuotas::verified_local();
        let verified = verify_semcode_token_with_quotas(&bytes, quotas).expect("verify");
        let entry = verified.require_entry("main").expect("entry");
        let initial = ArgBudgets {
            steps: 1,
            calls: 1,
            frames: 1,
            stack_depth: 1,
        };
        let ceiling = ArgBudgets {
            steps: quotas.max_steps as u64 + 1,
            ..initial
        };
        let adaptive = ArgPolicy::custom(initial, ceiling, true, 1).expect("policy");
        for policy in [adaptive, ArgPolicy::god()] {
            assert!(matches!(
                run_verified_function_semcode_with_args_and_policy(&entry, vec![], policy),
                Err(RuntimeError::VerifierRejected(_))
            ));
            assert!(matches!(
                run_verified_function_semcode_with_args_and_policy_events(&entry, vec![], policy),
                Err(RuntimeError::VerifierRejected(_))
            ));
            let token = verify_semcode_token_with_quotas(
                &bytes,
                policy.hard_max_quotas().expect("ceiling"),
            )
            .expect("explicit admission");
            let entry = token.require_entry("main").expect("entry");
            assert_eq!(
                run_verified_function_semcode_with_args_and_policy(&entry, vec![], policy)
                    .expect("authorized policy"),
                Value::Unit
            );
        }
    }

    #[test]
    fn run_verified_entry_semcode_executes_main_token() {
        let src = "fn main() { return; }";
        let bytes = compile_program_to_semcode(src).expect("compile");
        let token = sm_verify::verify_semcode_token(&bytes).expect("verify");
        let entry_token = token.require_entry("main").expect("require entry");
        run_verified_entry_semcode(&entry_token).expect("token execution");
    }

    #[test]
    fn run_verified_entry_semcode_executes_helper_token() {
        let src = r#"
            fn helper() { return; }
            fn main() { return; }
        "#;
        let bytes = compile_program_to_semcode(src).expect("compile");
        let token = sm_verify::verify_semcode_token(&bytes).expect("verify");
        let entry_token = token.require_entry("helper").expect("require entry");
        run_verified_entry_semcode(&entry_token).expect("token execution");
    }

    #[test]
    fn run_verified_entry_semcode_with_config_matches_old_verified_path() {
        let src = "fn main() { return; }";
        let bytes = compile_program_to_semcode(src).expect("compile");
        let token = sm_verify::verify_semcode_token(&bytes).expect("verify");
        let entry_token = token.require_entry("main").expect("require entry");
        let mut config = ExecutionConfig::for_context(ExecutionContext::VerifiedLocal);
        config.quotas.max_stack_depth = 1;
        run_verified_entry_semcode_with_config(&entry_token, config).expect("run");
    }

    // #1757 (FA-07-017): builds "fn main() { let a: bool = true; return; }"
    // and patches LOAD_BOOL's dst register operand to r5000 - the same
    // fixture shape as sm-verify's own r5000 regression tests. LOAD_BOOL is
    // the function's first instruction, so its absolute byte offset is just
    // the function's code-slice start (recovered via pointer arithmetic,
    // since `code_slice` is a genuine subslice of `bytes`) plus
    // `instr_start_offset`.
    //
    // #1770 follow-up: `let a: bool = true;` also emits a STORE_VAR
    // immediately after LOAD_BOOL, reading the same register LOAD_BOOL
    // wrote (`src`), to bind it to local `a`. Relocating only LOAD_BOOL's
    // `dst` to r5000 without also relocating STORE_VAR's `src` left the
    // original register (r0) referenced-but-never-written -- which used to
    // read back as a fail-open `Value::Unit` (the exact #1770 bug) and
    // silently worked by accident. Now that undefined reads are correctly
    // rejected, both operands of this load/store pair must be relocated
    // together so the artifact stays internally consistent; the r5000
    // register-budget property under test is otherwise unaffected.
    fn build_r5000_register_artifact() -> Vec<u8> {
        let mut bytes = compile_program_to_semcode("fn main() { let a: bool = true; return; }")
            .expect("compile");
        let (_, functions) =
            sm_format::semcode_decode::decode_semcode_envelope(&bytes).expect("decode semcode");
        let env = functions
            .iter()
            .find(|f| f.name == "main")
            .expect("main function present");
        let code_start = env.code_slice.as_ptr() as usize - bytes.as_ptr() as usize;
        let opcode_pos = code_start + env.instr_start_offset;
        assert_eq!(
            bytes[opcode_pos],
            Opcode::LoadBool as u8,
            "expected LOAD_BOOL as main's first instruction"
        );
        let dst_pos = opcode_pos + 1;
        bytes[dst_pos..dst_pos + 2].copy_from_slice(&5000u16.to_le_bytes());
        // LOAD_BOOL is [opcode:1][dst:u16][val:u8] = 4 bytes; STORE_VAR
        // follows immediately as [opcode:1][sid:u16][src:u16].
        let store_var_pos = opcode_pos + 4;
        assert_eq!(
            bytes[store_var_pos],
            Opcode::StoreVar as u8,
            "expected STORE_VAR immediately after LOAD_BOOL"
        );
        let store_var_src_pos = store_var_pos + 1 + 2;
        bytes[store_var_src_pos..store_var_src_pos + 2].copy_from_slice(&5000u16.to_le_bytes());
        bytes
    }

    // Config-aware byte shim, KernelBound config: admission must now reach
    // the shim's caller-supplied quotas, so r5000 (within KernelBound's 8192
    // register budget) must no longer be rejected by the old hardcoded
    // VerifiedLocal (4096) admission profile.
    #[test]
    fn run_verified_semcode_with_config_admits_r5000_under_kernel_bound_config() {
        let bytes = build_r5000_register_artifact();
        let config = ExecutionConfig::for_context(ExecutionContext::KernelBound);
        run_verified_semcode_with_config(&bytes, config)
            .expect("KernelBound config must admit and run an r5000 artifact");
    }

    // Same r5000 bytes, VerifiedLocal config: still rejected, proving the
    // canonical stricter path is unaffected by the fix.
    #[test]
    fn run_verified_semcode_with_config_still_rejects_r5000_under_verified_local_config() {
        let bytes = build_r5000_register_artifact();
        let config = ExecutionConfig::for_context(ExecutionContext::VerifiedLocal);
        let err = run_verified_semcode_with_config(&bytes, config)
            .expect_err("VerifiedLocal config must still reject an r5000 artifact");
        assert!(matches!(err, RuntimeError::VerifierRejected(_)));
    }

    // #1757 follow-up (found by adversarial review): the no-`_and_config`
    // sibling `run_verified_semcode_with_host_and_capabilities` hardcodes
    // KernelBound execution but was still admitting via the old
    // hardcoded-VerifiedLocal `verify_semcode_token`. Fixed to admit under
    // the same KernelBound quotas it executes with. r5000 (within
    // KernelBound's 8192 register budget, over VerifiedLocal's 4096) must
    // now be admitted and run instead of rejected at admission.
    #[test]
    fn run_verified_semcode_with_host_and_capabilities_admits_r5000_under_kernel_bound() {
        let bytes = build_r5000_register_artifact();
        let manifest = prom_cap::CapabilityManifest::new();
        let mut host = prom_abi::RecordingHostAbi::default();
        run_verified_semcode_with_host_and_capabilities(&bytes, &mut host, &manifest)
            .expect("KernelBound-hardcoded shim must admit and run an r5000 artifact");
    }

    #[test]
    fn run_verified_semcode_missing_main_keeps_old_error() {
        let mut bytes = compile_program_to_semcode("fn main() { return; }").expect("compile");
        let target = b"main";
        for i in 0..bytes.len() - target.len() {
            if &bytes[i..i + target.len()] == target {
                bytes[i..i + target.len()].copy_from_slice(b"help");
                break;
            }
        }
        let err = run_verified_semcode(&bytes).expect_err("must fail missing main");
        assert!(matches!(err, RuntimeError::UnknownFunction(func) if func == "main"));
    }

    #[test]
    fn vm_runs_assert_statement_when_condition_holds() {
        let src = r#"
            fn main() {
                assert(true);
                return;
            }
        "#;
        let bytes = compile_program_to_semcode(src).expect("compile");
        run_semcode(&bytes).expect("assert(true) should pass");
    }

    #[test]
    fn vm_traps_on_failed_assert() {
        let src = r#"
            fn main() {
                assert(false);
                return;
            }
        "#;
        let bytes = compile_program_to_semcode(src).expect("compile");
        let err = run_semcode(&bytes).expect_err("assert(false) should trap");
        assert!(matches!(
            err,
            RuntimeError::Trap(RuntimeTrap::AssertionFailed)
        ));
    }

    #[test]
    fn vm_runs_function_requires_clause_when_condition_holds() {
        let src = r#"
            record DecisionContext {
                camera: quad,
                quality: f64,
            }

            fn decide(ctx: DecisionContext, expected: quad) -> quad
                requires(ctx.camera == expected)
                requires(ctx.quality == 0.75) {
                return ctx.camera;
            }

            fn main() {
                let ctx: DecisionContext = DecisionContext { camera: T, quality: 0.75 };
                let seen: quad = decide(ctx, T);
                assert(seen == T);
                return;
            }
        "#;
        let bytes = compile_program_to_semcode(src).expect("compile");
        run_semcode(&bytes).expect("requires clause should pass");
    }

    #[test]
    fn vm_traps_on_failed_function_requires_clause() {
        let src = r#"
            fn must_be_true(flag: bool) -> bool requires(flag == true) {
                return flag;
            }

            fn main() {
                let seen: bool = must_be_true(false);
                return;
            }
        "#;
        let bytes = compile_program_to_semcode(src).expect("compile");
        let err = run_semcode(&bytes).expect_err("requires clause should trap");
        assert!(matches!(
            err,
            RuntimeError::Trap(RuntimeTrap::AssertionFailed)
        ));
    }

    #[test]
    fn vm_runs_function_ensures_clause_when_condition_holds() {
        let src = r#"
            record DecisionContext {
                camera: quad,
                quality: f64,
            }

            fn decide(ctx: DecisionContext) -> quad
                ensures(result == ctx.camera)
                ensures(ctx.quality == 0.75) {
                return ctx.camera;
            }

            fn main() {
                let ctx: DecisionContext = DecisionContext { camera: T, quality: 0.75 };
                let seen: quad = decide(ctx);
                assert(seen == T);
                return;
            }
        "#;
        let bytes = compile_program_to_semcode(src).expect("compile");
        run_semcode(&bytes).expect("ensures clause should pass");
    }

    #[test]
    fn vm_traps_on_failed_function_ensures_clause() {
        let src = r#"
            fn must_return_true(flag: bool) -> bool ensures(result == true) {
                return flag;
            }

            fn main() {
                let seen: bool = must_return_true(false);
                return;
            }
        "#;
        let bytes = compile_program_to_semcode(src).expect("compile");
        let err = run_semcode(&bytes).expect_err("ensures clause should trap");
        assert!(matches!(
            err,
            RuntimeError::Trap(RuntimeTrap::AssertionFailed)
        ));
    }

    #[test]
    fn vm_runs_function_invariant_clauses_when_conditions_hold() {
        let src = r#"
            fn keep(flag: bool) -> bool
                invariant(flag == true)
                invariant(result == flag) {
                return flag;
            }

            fn main() {
                let seen: bool = keep(true);
                assert(seen == true);
                return;
            }
        "#;
        let bytes = compile_program_to_semcode(src).expect("compile");
        run_semcode(&bytes).expect("invariant clauses should pass");
    }

    #[test]
    fn vm_traps_on_failed_function_invariant_clause() {
        let src = r#"
            fn must_stay_true(flag: bool) -> bool invariant(result == true) {
                return flag;
            }

            fn main() {
                let seen: bool = must_stay_true(false);
                return;
            }
        "#;
        let bytes = compile_program_to_semcode(src).expect("compile");
        let err = run_semcode(&bytes).expect_err("invariant clause should trap");
        assert!(matches!(
            err,
            RuntimeError::Trap(RuntimeTrap::AssertionFailed)
        ));
    }

    #[test]
    fn vm_runs_bool_ops() {
        let src = r#"
			fn main() {
				let a: bool = true;
				let b: bool = false;
				let c = a && b;
				if c == false { return; } else { return; }
			}
		"#;
        let bytes = compile_program_to_semcode(src).expect("compile");
        run_semcode(&bytes).expect("run");
    }

    #[test]
    fn vm_runs_quad_ops() {
        let src = r#"
			fn main() {
				let a: quad = T;
				let b: quad = S;
				let c = a && b;
				if c == T { return; } else { return; }
			}
		"#;
        let bytes = compile_program_to_semcode(src).expect("compile");
        run_semcode(&bytes).expect("run");
    }

    #[test]
    fn vm_runs_call_ret() {
        let src = r#"
			fn one() -> i32 { return 1; }
			fn main() { let x: i32 = one(); return; }
		"#;
        let bytes = compile_program_to_semcode(src).expect("compile");
        run_semcode(&bytes).expect("run");
    }

    #[cfg(feature = "disasm")]
    #[test]
    fn vm_runs_fx_literal_call_and_compare_path() {
        let src = r#"
            fn id(x: fx) -> fx { return x; }

            fn make() -> fx {
                return -1.25;
            }

            fn main() {
                let x: fx = 1.25;
                let y: fx = id(2);
                let z: fx = make();
                let a = x == x;
                let b = y != z;
                if a == b { return; } else { return; }
            }
        "#;
        let bytes = compile_program_to_semcode(src).expect("compile");
        let disasm = disasm_semcode(&bytes).expect("disasm");
        assert!(disasm.contains("LOAD_FX"));
        run_semcode(&bytes).expect("run");
    }

    #[cfg(feature = "disasm")]
    #[test]
    fn vm_runs_plain_fx_arithmetic_path() {
        let src = r#"
            fn main() {
                let a: fx = 2.5;
                let b: fx = 1.5;
                let sum: fx = a + b;
                let diff: fx = a - b;
                let prod: fx = a * b;
                let quo: fx = a / b;
                let neg: fx = -a;
                let expected_sum: fx = 4.0;
                let expected_diff: fx = 1.0;
                let expected_prod: fx = 3.75;
                let expected_quo: fx = 1.666;
                let expected_neg: fx = -2.5;
                assert(sum == expected_sum);
                assert(diff == expected_diff);
                assert(prod == expected_prod);
                assert(quo == expected_quo);
                assert(neg == expected_neg);
                return;
            }
        "#;
        let bytes = compile_program_to_semcode(src).expect("compile");
        let disasm = disasm_semcode(&bytes).expect("disasm");
        assert!(disasm.contains("ADD_FX"));
        assert!(disasm.contains("SUB_FX"));
        assert!(disasm.contains("MUL_FX"));
        assert!(disasm.contains("DIV_FX"));
        run_semcode(&bytes).expect("run");
    }

    #[cfg(feature = "disasm")]
    #[test]
    fn vm_runs_text_literal_and_equality_path() {
        let src = r#"
            fn echo(x: text) -> text { return x; }

            fn main() {
                let a: text = "alpha";
                let b: text = echo("alpha");
                assert(a == b);
                assert(a != "beta");
                return;
            }
        "#;
        let bytes = compile_program_to_semcode(src).expect("compile");
        let disasm = disasm_semcode(&bytes).expect("disasm");
        assert!(disasm.contains("LOAD_TEXT"));
        run_semcode(&bytes).expect("run");
    }

    #[cfg(feature = "disasm")]
    #[test]
    fn vm_runs_sequence_literal_index_and_equality_path() {
        let src = r#"
            fn main() {
                let values: Sequence(i32) = [1, 2, 3];
                let head: i32 = values[0];
                assert(head == 1);
                assert(values == [1, 2, 3]);
                assert(values != [1, 2, 4]);
                return;
            }
        "#;
        let bytes = compile_program_to_semcode(src).expect("compile");
        let disasm = disasm_semcode(&bytes).expect("disasm");
        assert!(disasm.contains("MAKE_SEQUENCE"));
        assert!(disasm.contains("SEQUENCE_GET"));
        run_semcode(&bytes).expect("run");
    }

    #[cfg(feature = "disasm")]
    #[test]
    fn vm_runs_first_class_closure_direct_invocation_path() {
        let src = r#"
            fn main() {
                let offset: f64 = 1.0;
                let add: Closure(f64 -> f64) = (x => x + offset);
                let total: f64 = add(2.0);
                assert(total == 3.0);
                return;
            }
        "#;
        let bytes = compile_program_to_semcode(src).expect("compile");
        let disasm = disasm_semcode(&bytes).expect("disasm");
        assert!(disasm.contains("MAKE_CLOSURE"));
        assert!(disasm.contains("CLOSURE_CALL"));
        run_semcode(&bytes).expect("run");
    }

    #[test]
    fn vm_traps_on_fx_division_by_zero() {
        let src = r#"
            fn main() {
                let a: fx = 1.0;
                let b: fx = 0.0;
                let bad: fx = a / b;
                assert(bad == a);
                return;
            }
        "#;
        let bytes = compile_program_to_semcode(src).expect("compile");
        let err = run_semcode(&bytes).expect_err("fx division by zero should trap");
        assert!(matches!(
            err,
            RuntimeError::Trap(RuntimeTrap::DivisionByZero)
        ));
    }

    // SSF-07 (issue #1578) freezes i32's existing overflow contract: AddI32/
    // SubI32/MulI32 wrap silently (wrapping_add/sub/mul), while DivI32/ModI32
    // trap on the i32::MIN/-1 overflow edge case and on division/modulo by
    // zero (checked_div/checked_rem, i32_div_raw/i32_mod_raw). This behavior
    // already exists; these tests turn implicit behavior into a guarded
    // contract that would fail loudly if a future change accidentally
    // switched wrapping to panicking (or vice versa). i32::MIN cannot be
    // written as a literal directly (parse_i32_literal parses unsigned digit
    // text before unary negation applies), hence the `0 - 2147483647 - 1`
    // construction throughout.
    // The i32 overflow contract has two independent implementations of the
    // same wrap/trap policy: the VM's runtime opcodes (semcode_vm.rs) used at
    // O0, and crystalfold.rs's O1 constant-folding rewrites, which duplicate
    // the same wrapping_*/checked_* calls at compile time. Nothing forces
    // those two to stay in sync, so every case below runs under both O0 and
    // O1 rather than only the O0 default `compile_program_to_semcode` uses.
    fn assert_wraps_under_all_opt_levels(src: &str, msg: &str) {
        for opt in [OptLevel::O0, OptLevel::O1] {
            let bytes = compile_program_to_semcode_with_options(src, CompileProfile::RustLike, opt)
                .unwrap_or_else(|e| panic!("compile failed under {opt:?}: {e:?}"));
            run_semcode(&bytes).unwrap_or_else(|e| panic!("{msg} (opt={opt:?}): {e:?}"));
        }
    }

    fn assert_traps_under_all_opt_levels(src: &str, msg: &str, expected: RuntimeTrap) {
        for opt in [OptLevel::O0, OptLevel::O1] {
            let bytes = compile_program_to_semcode_with_options(src, CompileProfile::RustLike, opt)
                .unwrap_or_else(|e| panic!("compile failed under {opt:?}: {e:?}"));
            let err = run_semcode(&bytes)
                .err()
                .unwrap_or_else(|| panic!("{msg} (opt={opt:?}) should trap"));
            assert!(
                matches!(&err, RuntimeError::Trap(t) if *t == expected),
                "{msg} (opt={opt:?}): expected trap {expected:?}, got {err:?}"
            );
        }
    }

    #[test]
    fn vm_wraps_i32_addition_past_max() {
        let src = r#"
            fn main() {
                let max_val: i32 = 2147483647;
                let one: i32 = 1;
                let wrapped: i32 = max_val + one;
                let min_val: i32 = 0 - 2147483647 - 1;
                assert(wrapped == min_val);
                return;
            }
        "#;
        assert_wraps_under_all_opt_levels(src, "i32 addition must wrap past i32::MAX, not trap");
    }

    #[test]
    fn vm_wraps_i32_subtraction_past_min() {
        let src = r#"
            fn main() {
                let min_val: i32 = 0 - 2147483647 - 1;
                let one: i32 = 1;
                let wrapped: i32 = min_val - one;
                let max_val: i32 = 2147483647;
                assert(wrapped == max_val);
                return;
            }
        "#;
        assert_wraps_under_all_opt_levels(src, "i32 subtraction must wrap past i32::MIN, not trap");
    }

    #[test]
    fn vm_wraps_i32_multiplication_past_max() {
        let src = r#"
            fn main() {
                let max_val: i32 = 2147483647;
                let two: i32 = 2;
                let wrapped: i32 = max_val * two;
                let expected: i32 = 0 - 2;
                assert(wrapped == expected);
                return;
            }
        "#;
        assert_wraps_under_all_opt_levels(
            src,
            "i32 multiplication must wrap per two's-complement, not trap",
        );
    }

    #[test]
    fn vm_wraps_i32_unary_negation_of_min() {
        let src = r#"
            fn main() {
                let min_val: i32 = 0 - 2147483647 - 1;
                let negated: i32 = -min_val;
                assert(negated == min_val);
                return;
            }
        "#;
        assert_wraps_under_all_opt_levels(
            src,
            "unary negation of i32::MIN lowers through SubI32 and must wrap, not trap",
        );
    }

    #[test]
    fn vm_traps_on_i32_division_min_by_negative_one() {
        let src = r#"
            fn main() {
                let min_val: i32 = 0 - 2147483647 - 1;
                let neg_one: i32 = 0 - 1;
                let bad: i32 = min_val / neg_one;
                assert(bad == min_val);
                return;
            }
        "#;
        assert_traps_under_all_opt_levels(
            src,
            "i32::MIN / -1 should trap with overflow, not wrap",
            RuntimeTrap::ArithmeticOverflow,
        );
    }

    #[test]
    fn vm_traps_on_i32_modulo_min_by_negative_one() {
        let src = r#"
            fn main() {
                let min_val: i32 = 0 - 2147483647 - 1;
                let neg_one: i32 = 0 - 1;
                let bad: i32 = min_val % neg_one;
                assert(bad == min_val);
                return;
            }
        "#;
        assert_traps_under_all_opt_levels(
            src,
            "i32::MIN % -1 should trap with overflow, not wrap",
            RuntimeTrap::ArithmeticOverflow,
        );
    }

    #[test]
    fn vm_traps_on_i32_division_by_zero() {
        let src = r#"
            fn main() {
                let a: i32 = 10;
                let b: i32 = 0;
                let bad: i32 = a / b;
                assert(bad == a);
                return;
            }
        "#;
        assert_traps_under_all_opt_levels(
            src,
            "i32 division by zero should trap",
            RuntimeTrap::DivisionByZero,
        );
    }

    #[test]
    fn vm_traps_on_i32_modulo_by_zero() {
        let src = r#"
            fn main() {
                let a: i32 = 10;
                let b: i32 = 0;
                let bad: i32 = a % b;
                assert(bad == a);
                return;
            }
        "#;
        assert_traps_under_all_opt_levels(
            src,
            "i32 modulo by zero should trap",
            RuntimeTrap::DivisionByZero,
        );
    }

    #[test]
    fn vm_evaluates_named_call_expression_arguments_in_source_order() {
        // FA-04-016 / #1722, real pipeline proof: `add(b = ten / zero,
        // a = min_val % neg_one)` writes `b`'s expression first in source
        // even though `a` is the declared first parameter. `b`'s expression
        // traps with DivisionByZero; `a`'s expression traps with
        // ArithmeticOverflow instead. Only one of the two instructions ever
        // executes (the VM halts on the first trap), so which trap kind
        // surfaces is a direct, deterministic witness of evaluation order:
        // source order traps DivisionByZero, parameter order would trap
        // ArithmeticOverflow.
        let src = r#"
            fn add(a: i32, b: i32) -> i32 {
                return a + b;
            }

            fn main() {
                let ten: i32 = 10;
                let zero: i32 = 0;
                let min_val: i32 = 0 - 2147483647 - 1;
                let neg_one: i32 = 0 - 1;
                let x: i32 = add(b = ten / zero, a = min_val % neg_one);
                assert(x == 0);
                return;
            }
        "#;
        assert_traps_under_all_opt_levels(
            src,
            "named call-expression argument 'b' (division by zero) is written before 'a' (overflow) in source and must trap first",
            RuntimeTrap::DivisionByZero,
        );
    }

    #[test]
    fn vm_evaluates_named_call_statement_arguments_in_source_order() {
        // FA-04-016 / #1722, real pipeline proof for the independent
        // call-statement lowering path: same distinguishing-trap construction
        // as vm_evaluates_named_call_expression_arguments_in_source_order,
        // but with a Unit-returning function invoked as a bare statement.
        let src = r#"
            fn take(a: i32, b: i32) {
                return;
            }

            fn main() {
                let ten: i32 = 10;
                let zero: i32 = 0;
                let min_val: i32 = 0 - 2147483647 - 1;
                let neg_one: i32 = 0 - 1;
                take(b = ten / zero, a = min_val % neg_one);
                return;
            }
        "#;
        assert_traps_under_all_opt_levels(
            src,
            "named call-statement argument 'b' (division by zero) is written before 'a' (overflow) in source and must trap first",
            RuntimeTrap::DivisionByZero,
        );
    }

    #[cfg(feature = "disasm")]
    #[test]
    fn vm_runs_u32_literal_compare_path() {
        let src = r#"
            fn main() {
                let left: u32 = 1_000u32;
                let right: u32 = 0x3e8u32;
                assert(left == right);
                return;
            }
        "#;
        let bytes = compile_program_to_semcode(src).expect("compile");
        let disasm = disasm_semcode(&bytes).expect("disasm");
        assert!(disasm.contains("LOAD_U32"));
        run_semcode(&bytes).expect("run");
    }

    #[cfg(feature = "disasm")]
    #[test]
    fn vm_runs_tuple_return_and_equality_path() {
        let src = r#"
            fn pair(flag: bool) -> (i32, bool) {
                return (1, flag);
            }

            fn main() {
                let left: (i32, bool) = pair(true);
                let right: (i32, bool) = (1, true);
                assert(left == right);
                return;
            }
        "#;
        let bytes = compile_program_to_semcode(src).expect("compile");
        let disasm = disasm_semcode(&bytes).expect("disasm");
        assert!(disasm.contains("MAKE_TUPLE"));
        run_semcode(&bytes).expect("run");
    }

    #[cfg(feature = "disasm")]
    #[test]
    fn vm_runs_tuple_destructuring_bind_path() {
        let src = r#"
            fn pair(flag: bool) -> (i32, bool) = (1, flag);

            fn main() {
                let (count, ready): (i32, bool) = pair(true);
                assert(count == 1);
                assert(ready == true);
                return;
            }
        "#;

        let bytes = compile_program_to_semcode(src).expect("compile");
        let disasm = disasm_semcode(&bytes).expect("disasm");
        assert!(disasm.contains("TUPLE_GET"));
        run_semcode(&bytes).expect("run");
    }

    #[test]
    fn vm_tracks_borrowed_paths_on_frame_push() {
        let bytes = ownership_tracking_bytes();
        let program = parse_semcode(&bytes).expect("parse");
        let mut vm = VM {
            functions: program.functions,
            callstack: Vec::new(),
            config: ExecutionConfig::for_context(ExecutionContext::VerifiedLocal),
            effect_calls: 0,
            steps: 0,
            calls: 0,
            symbols: program.runtime_symbols,
            prng_state: 0,
            peak_frames: 0,
            arg_governor: None,
        };

        push_frame(&mut vm, "main", Vec::new(), None).expect("push frame");

        // #1726 Checkpoint D3: `ownership_tracking_bytes()` compiles a real
        // tuple `ref` destructure, which is a `StoreVarSite` (not
        // `FrameEntry`) Borrow since D2a - so at push time, before its
        // annotated `StoreVar` has executed, this path is pending, not
        // active. This test proves the decoded path/anchor data flows
        // correctly into pending state; `tests/borrow_activation_v20.rs`
        // proves the later activation step itself end to end (a real
        // conflicting write only rejects once the introduction has run).
        assert_eq!(vm.callstack.len(), 1);
        let frame = &vm.callstack[0];
        assert!(frame.active_borrowed_paths.is_empty());
        assert_eq!(frame.pending_site_borrows.len(), 1);
        assert_eq!(
            frame.pending_site_borrows[0].path.components,
            vec![PathComponent::TupleIndex(0)]
        );
        // #1725 (FA-04-019): before this fix, `root_symbol_id` was a raw
        // frontend SymbolId, out of bounds for this function's own string
        // table, so the (now-removed) fail-open fallback treated it as an
        // already-valid *global* runtime SymbolId - which happened to
        // resolve to "pair" only by coincidence (the call `pair(true)`
        // interns that exact raw string as a Call target elsewhere in the
        // artifact). The correct identity is the local binding's own
        // lowered key, not that unrelated string.
        assert_eq!(
            vm.symbols.resolve(frame.pending_site_borrows[0].path.root),
            Some("__sm_local_0_pair")
        );
    }

    #[test]
    fn vm_clears_borrowed_paths_on_frame_exit() {
        let bytes = helper_borrow_bytes();
        let program = parse_semcode(&bytes).expect("parse");
        let mut vm = VM {
            functions: program.functions,
            callstack: Vec::new(),
            config: ExecutionConfig::for_context(ExecutionContext::VerifiedLocal),
            effect_calls: 0,
            steps: 0,
            calls: 0,
            symbols: program.runtime_symbols,
            prng_state: 0,
            peak_frames: 0,
            arg_governor: None,
        };

        push_frame(&mut vm, "main", Vec::new(), None).expect("push main");
        push_frame(
            &mut vm,
            "helper",
            vec![Value::Tuple(vec![Value::I32(1), Value::Bool(true)])],
            None,
        )
        .expect("push helper");

        // #1726 Checkpoint D3: `helper`'s tuple `ref` destructure is a
        // `StoreVarSite` Borrow, pending (not active) before its `StoreVar`
        // executes - this test never runs an instruction, so it stays
        // pending throughout, and frame exit must clear it exactly like it
        // used to clear the (pre-D3) eager active set.
        assert_eq!(vm.callstack.len(), 2);
        assert_eq!(vm.callstack[1].pending_site_borrows.len(), 1);
        assert!(vm.callstack[1].active_borrowed_paths.is_empty());

        let finished = vm.callstack.pop().expect("helper frame");
        assert_eq!(finished.pending_site_borrows.len(), 1);
        assert_eq!(vm.callstack.len(), 1);
        assert!(vm.callstack[0].pending_site_borrows.is_empty());
        assert!(vm.callstack[0].active_borrowed_paths.is_empty());
    }

    #[test]
    fn vm_tracks_record_field_borrowed_paths_on_frame_push() {
        let bytes = record_field_borrow_tracking_bytes();
        let program = parse_semcode(&bytes).expect("parse");
        let mut vm = VM {
            functions: program.functions,
            callstack: Vec::new(),
            config: ExecutionConfig::for_context(ExecutionContext::VerifiedLocal),
            effect_calls: 0,
            steps: 0,
            calls: 0,
            symbols: program.runtime_symbols,
            prng_state: 0,
            peak_frames: 0,
            arg_governor: None,
        };

        push_frame(&mut vm, "main", Vec::new(), None).expect("push frame");

        // #1726 Checkpoint D3: same reasoning as
        // `vm_tracks_borrowed_paths_on_frame_push` above, for the record
        // field producer.
        assert_eq!(vm.callstack.len(), 1);
        let frame = &vm.callstack[0];
        assert!(frame.active_borrowed_paths.is_empty());
        assert_eq!(frame.pending_site_borrows.len(), 1);
        assert!(matches!(
            frame.pending_site_borrows[0].path.components.as_slice(),
            [PathComponent::Field(_)]
        ));
    }

    #[test]
    fn vm_clears_record_field_borrowed_paths_on_frame_exit() {
        let bytes = helper_record_field_borrow_bytes();
        let program = parse_semcode(&bytes).expect("parse");
        let mut vm = VM {
            functions: program.functions,
            callstack: Vec::new(),
            config: ExecutionConfig::for_context(ExecutionContext::VerifiedLocal),
            effect_calls: 0,
            steps: 0,
            calls: 0,
            symbols: program.runtime_symbols,
            prng_state: 0,
            peak_frames: 0,
            arg_governor: None,
        };

        push_frame(&mut vm, "main", Vec::new(), None).expect("push main");
        push_frame(
            &mut vm,
            "helper",
            vec![Value::Record(RecordCarrier {
                type_name: "DecisionContext".to_string(),
                slots: vec![Value::Quad(QuadVal::T), Value::F64(0.75)],
            })],
            None,
        )
        .expect("push helper");

        assert_eq!(vm.callstack.len(), 2);
        assert_eq!(vm.callstack[1].pending_site_borrows.len(), 1);
        assert!(matches!(
            vm.callstack[1].pending_site_borrows[0]
                .path
                .components
                .as_slice(),
            [PathComponent::Field(_)]
        ));

        let finished = vm.callstack.pop().expect("helper frame");
        assert_eq!(finished.pending_site_borrows.len(), 1);
        assert_eq!(vm.callstack.len(), 1);
        assert!(vm.callstack[0].pending_site_borrows.is_empty());
        assert!(vm.callstack[0].active_borrowed_paths.is_empty());
    }

    #[test]
    fn vm_rejects_write_after_borrow_same_path() {
        let bytes = ownership_write_overlap_bytes(&[0], &[0]);
        let err = run_semcode(&bytes).expect_err("overlapping write must fail");
        assert!(matches!(
            err,
            RuntimeError::Trap(RuntimeTrap::BorrowWriteConflict)
        ));
        assert_eq!(format!("{err}"), "write path overlaps active borrow");
    }

    #[test]
    fn vm_rejects_write_when_borrowed_parent_overlaps_child_path() {
        let bytes = ownership_write_overlap_bytes(&[], &[0]);
        let err = run_semcode(&bytes).expect_err("parent-child overlap must fail");
        assert!(matches!(
            err,
            RuntimeError::Trap(RuntimeTrap::BorrowWriteConflict)
        ));
        assert_eq!(format!("{err}"), "write path overlaps active borrow");
    }

    #[test]
    fn vm_rejects_write_when_borrowed_child_overlaps_parent_path() {
        let bytes = ownership_write_overlap_bytes(&[0], &[]);
        let err = run_semcode(&bytes).expect_err("child-parent overlap must fail");
        assert!(matches!(
            err,
            RuntimeError::Trap(RuntimeTrap::BorrowWriteConflict)
        ));
        assert_eq!(format!("{err}"), "write path overlaps active borrow");
    }

    #[test]
    fn vm_allows_write_to_sibling_path_with_active_borrow() {
        let bytes = ownership_write_overlap_bytes(&[0], &[1]);
        run_semcode(&bytes).expect("sibling write must stay allowed");
    }

    #[test]
    fn vm_rejects_record_field_write_after_borrow_same_field() {
        let bytes = record_field_write_overlap_bytes(Some("camera"), Some("camera"));
        let err = run_semcode(&bytes).expect_err("same-field record write must fail");
        assert!(matches!(
            err,
            RuntimeError::Trap(RuntimeTrap::BorrowWriteConflict)
        ));
        assert_eq!(format!("{err}"), "write path overlaps active borrow");
    }

    #[test]
    fn vm_rejects_record_field_write_when_borrowed_parent_overlaps_child_field() {
        let bytes = record_field_write_overlap_bytes(None, Some("camera"));
        let err = run_semcode(&bytes).expect_err("record parent-child overlap must fail");
        assert!(matches!(
            err,
            RuntimeError::Trap(RuntimeTrap::BorrowWriteConflict)
        ));
        assert_eq!(format!("{err}"), "write path overlaps active borrow");
    }

    #[test]
    fn vm_rejects_record_parent_write_when_borrowed_child_field() {
        let bytes = record_field_write_overlap_bytes(Some("camera"), None);
        let err = run_semcode(&bytes).expect_err("record child-parent overlap must fail");
        assert!(matches!(
            err,
            RuntimeError::Trap(RuntimeTrap::BorrowWriteConflict)
        ));
        assert_eq!(format!("{err}"), "write path overlaps active borrow");
    }

    #[test]
    fn vm_allows_record_field_write_to_sibling_field_with_active_borrow() {
        let bytes = record_field_write_overlap_bytes(Some("camera"), Some("quality"));
        run_semcode(&bytes).expect("sibling record field write must stay allowed");
    }

    #[cfg(feature = "disasm")]
    #[test]
    fn vm_runs_stage1_record_literal_path() {
        let src = r#"
            record DecisionContext {
                camera: quad,
                quality: f64,
            }

            fn main() {
                let ctx: DecisionContext = DecisionContext { quality: 0.75, camera: T };
                let shadow: DecisionContext = ctx;
                let _ = shadow;
                return;
            }
        "#;
        let bytes = compile_program_to_semcode(src).expect("compile");
        let disasm = disasm_semcode(&bytes).expect("disasm");
        assert!(disasm.contains("MAKE_RECORD"));
        run_semcode(&bytes).expect("run");
    }

    #[cfg(feature = "disasm")]
    #[test]
    fn vm_runs_stage1_enum_constructor_path() {
        let src = r#"
            enum Maybe {
                None,
                Some(bool),
            }

            fn choose(flag: bool) -> Maybe {
                return Maybe::Some(flag);
            }

            fn main() {
                let left: Maybe = choose(true);
                let right: Maybe = Maybe::None;
                let _ = left;
                let _ = right;
                return;
            }
        "#;

        let bytes = compile_program_to_semcode(src).expect("compile");
        let disasm = disasm_semcode(&bytes).expect("disasm");
        assert!(disasm.contains("MAKE_ADT"));
        run_semcode(&bytes).expect("run");
    }

    #[cfg(feature = "disasm")]
    #[test]
    fn vm_runs_option_and_result_standard_form_paths() {
        let src = r#"
            fn keep(flag: bool) -> Option(bool) {
                let fallback: Option(bool) = Option::None;
                let _ = fallback;
                return Option::Some(flag);
            }

            fn settle(flag: bool) -> Result(bool, quad) {
                if flag {
                    let value: Result(bool, quad) = Result::Ok(true);
                    return value;
                }
                let value: Result(bool, quad) = Result::Err(N);
                return value;
            }

            fn main() {
                let left: Option(bool) = keep(true);
                let right: Result(bool, quad) = settle(false);
                let _ = left;
                let _ = right;
                return;
            }
        "#;

        let bytes = compile_program_to_semcode(src).expect("compile");
        let disasm = disasm_semcode(&bytes).expect("disasm");
        assert!(disasm.contains("MAKE_ADT"));
        run_semcode(&bytes).expect("Option/Result standard-form paths should run");
    }

    #[cfg(feature = "disasm")]
    #[test]
    fn vm_runs_option_and_result_match_ergonomics_paths() {
        let src = r#"
            fn unwrap(opt: Option(bool)) -> bool {
                let out: bool = match opt {
                    Option::Some(value) => { value }
                    Option::None => { false }
                };
                return out;
            }

            fn settle(res: Result(quad, quad)) -> quad {
                let out: quad = match res {
                    Result::Ok(value) => { value }
                    Result::Err(code) => { code }
                };
                return out;
            }

            fn main() {
                let left: bool = unwrap(Option::Some(true));
                let right: bool = unwrap(Option::None);
                let code: quad = settle(Result::Err(S));
                assert(left == true);
                assert(right == false);
                assert(code == S);
                return;
            }
        "#;

        let bytes = compile_program_to_semcode(src).expect("compile");
        let disasm = disasm_semcode(&bytes).expect("disasm");
        assert!(disasm.contains("ADT_TAG"));
        assert!(disasm.contains("ADT_GET"));
        run_semcode(&bytes).expect("Option/Result match ergonomics paths should run");
    }

    #[cfg(feature = "disasm")]
    #[test]
    fn vm_runs_stage1_adt_match_path() {
        let src = r#"
            enum Maybe {
                None,
                Some(f64),
            }

            fn unwrap(value: Maybe) -> f64 {
                let total: f64 = match value {
                    Maybe::Some(inner) => { inner }
                    _ => { 0.0 }
                };
                return total;
            }

            fn main() {
                let total: f64 = unwrap(Maybe::Some(2.5));
                assert(total == 2.5);
                return;
            }
        "#;

        let bytes = compile_program_to_semcode(src).expect("compile");
        let disasm = disasm_semcode(&bytes).expect("disasm");
        assert!(disasm.contains("ADT_TAG"));
        assert!(disasm.contains("ADT_GET"));
        run_semcode(&bytes).expect("run");
    }

    #[cfg(feature = "disasm")]
    #[test]
    fn vm_runs_exhaustive_adt_match_without_default_path() {
        let src = r#"
            enum Maybe {
                None,
                Some(f64),
            }

            fn unwrap(value: Maybe) -> f64 {
                let total: f64 = match value {
                    Maybe::None => { 0.0 }
                    Maybe::Some(inner) => { inner }
                };
                return total;
            }

            fn main() {
                let total: f64 = unwrap(Maybe::Some(2.5));
                assert(total == 2.5);
                return;
            }
        "#;

        let bytes = compile_program_to_semcode(src).expect("compile");
        let disasm = disasm_semcode(&bytes).expect("disasm");
        assert!(disasm.contains("ADT_TAG"));
        assert!(disasm.contains("ASSERT"));
        run_semcode(&bytes).expect("run");
    }

    #[cfg(feature = "disasm")]
    #[test]
    fn vm_runs_adt_payload_ownership_positive_e2e_path() {
        let src = r#"
            enum Maybe {
                None,
                Some(f64),
            }

            fn read_payload(value: Maybe) -> f64 {
                let ret: f64 = match value {
                    Maybe::None => { 0.0 }
                    Maybe::Some(ref inner) => {
                        let v: f64 = inner;
                        v
                    }
                };
                return ret;
            }

            fn main() {
                let out: f64 = read_payload(Maybe::Some(2.5));
                assert(out == 2.5);
                return;
            }
        "#;

        let bytes = compile_program_to_semcode(src).expect("compile");
        let (_, envs) = sm_format::semcode_decode::decode_semcode_envelope(&bytes).expect("decode");
        let mut found_adt_payload = false;
        for env in &envs {
            for path in env.borrowed_paths.iter().chain(env.write_paths.iter()) {
                for component in &path.components {
                    if let sm_format::semcode_decode::DecodedAccessPathComponent::AdtPayload {
                        ..
                    } = component
                    {
                        found_adt_payload = true;
                    }
                }
            }
        }
        assert!(
            found_adt_payload,
            "Expected AdtPayload ownership component to be emitted in SemCode"
        );

        run_semcode(&bytes).expect("run");
    }

    // NOTE(ADT-4): A negative E2E test cannot be expressed cleanly right now because the Semantic frontend
    // does not yet support mutable bindings or mutable re-assignments of ADT payloads (e.g. `inner += 1.0` or mutating the parent `value` while `inner` is borrowed).
    // Therefore, we rely on the runtime-patched tests added in ADT-3 (like `vm_rejects_adt_payload_write_when_borrowed_same_payload`)
    // to prove the VM borrow-checker correctness, and we will add the negative E2E test once the language surface is ready.

    #[cfg(feature = "disasm")]
    #[test]
    fn vm_runs_stage1_record_field_access_path() {
        let src = r#"
            record DecisionContext {
                camera: quad,
                quality: f64,
            }

            fn main() {
                let ctx: DecisionContext = DecisionContext { quality: 0.75, camera: T };
                let seen: quad = ctx.camera;
                assert(seen == T);
                return;
            }
        "#;
        let bytes = compile_program_to_semcode(src).expect("compile");
        let disasm = disasm_semcode(&bytes).expect("disasm");
        assert!(disasm.contains("RECORD_GET"));
        run_semcode(&bytes).expect("run");
    }

    #[cfg(feature = "disasm")]
    #[test]
    fn vm_runs_record_pass_return_and_safe_equality_path() {
        let src = r#"
            record DecisionContext {
                camera: quad,
                quality: f64,
            }

            fn echo(ctx: DecisionContext) -> DecisionContext {
                return ctx;
            }

            fn main() {
                let left: DecisionContext = DecisionContext { quality: 0.75, camera: T };
                let right: DecisionContext = echo(left);
                assert(right == right);
                return;
            }
        "#;
        let bytes = compile_program_to_semcode(src).expect("compile");
        run_semcode(&bytes).expect("record pass/return/equality should run");
    }

    #[cfg(feature = "disasm")]
    #[test]
    fn vm_runs_record_access_policy_scenario() {
        let src = r#"
            record DecisionContext {
                camera: quad,
                badge: quad,
                override_state: quad,
                tamper: quad,
                quality: f64,
            }

            fn allow(ctx: DecisionContext) -> quad {
                if ctx.tamper == T || ctx.tamper == S {
                    return S;
                }
                if ctx.override_state == T {
                    return T;
                }
                if ctx.camera == T && ctx.badge == T {
                    return T;
                }
                return N;
            }

            fn main() {
                let ctx: DecisionContext = DecisionContext {
                    quality: 0.50,
                    tamper: F,
                    override_state: N,
                    badge: T,
                    camera: T,
                };
                let decision: quad = allow(ctx);
                assert(decision == T);
                return;
            }
        "#;
        let bytes = compile_program_to_semcode(src).expect("compile");
        run_semcode(&bytes).expect("record access-policy scenario should run");
    }

    #[cfg(feature = "disasm")]
    #[test]
    fn vm_runs_record_destructuring_bind_path() {
        let src = r#"
            record DecisionContext {
                camera: quad,
                quality: f64,
            }

            fn main() {
                let DecisionContext { camera: seen_camera, quality: _ } =
                    DecisionContext { quality: 0.75, camera: T };
                assert(seen_camera == T);
                return;
            }
        "#;
        let bytes = compile_program_to_semcode(src).expect("compile");
        let disasm = disasm_semcode(&bytes).expect("disassemble");
        assert!(disasm.contains("RECORD_GET"));
        run_semcode(&bytes).expect("record destructuring bind path should run");
    }

    #[cfg(feature = "disasm")]
    #[test]
    fn vm_runs_record_let_else_path() {
        let src = r#"
            record DecisionContext {
                camera: quad,
                quality: f64,
            }

            fn main() {
                let DecisionContext { camera: T, quality: score } =
                    DecisionContext { quality: 0.75, camera: T } else return;
                assert(score == 0.75);
                return;
            }
        "#;
        let bytes = compile_program_to_semcode(src).expect("compile");
        let disasm = disasm_semcode(&bytes).expect("disassemble");
        assert!(disasm.contains("RECORD_GET"));
        run_semcode(&bytes).expect("record let-else path should run");
    }

    #[cfg(feature = "disasm")]
    #[test]
    fn vm_runs_record_copy_with_path() {
        let src = r#"
            record DecisionContext {
                camera: quad,
                quality: f64,
            }

            fn main() {
                let ctx: DecisionContext = DecisionContext { camera: T, quality: 0.75 };
                let patched: DecisionContext = ctx with { quality: 1.0 };
                assert(patched.camera == T);
                assert(patched.quality == 1.0);
                return;
            }
        "#;
        let bytes = compile_program_to_semcode(src).expect("compile");
        let disasm = disasm_semcode(&bytes).expect("disassemble");
        assert!(disasm.contains("RECORD_GET"));
        assert!(disasm.contains("MAKE_RECORD"));
        run_semcode(&bytes).expect("record copy-with path should run");
    }

    #[cfg(feature = "disasm")]
    #[test]
    fn vm_runs_record_stage2_ergonomics_scenario() {
        let src = r#"
            record DecisionContext {
                camera: quad,
                override_state: quad,
                quality: f64,
            }

            fn main() {
                let camera: quad = T;
                let override_state: quad = N;
                let quality: f64 = 0.75;
                let ctx: DecisionContext = DecisionContext { camera, override_state, quality };
                let patched: DecisionContext = ctx with { camera };
                let DecisionContext { camera, quality: _ } = ctx;
                let DecisionContext { camera: T, override_state, quality } =
                    patched else return;
                assert(camera == T);
                assert(override_state == N);
                assert(quality == 0.75);
                return;
            }
        "#;
        let bytes = compile_program_to_semcode(src).expect("compile");
        let disasm = disasm_semcode(&bytes).expect("disassemble");
        assert!(disasm.contains("RECORD_GET"));
        assert!(disasm.contains("MAKE_RECORD"));
        run_semcode(&bytes).expect("record stage-2 ergonomics scenario should run");
    }

    #[cfg(feature = "disasm")]
    #[test]
    fn vm_runs_for_range_inclusive_path() {
        let src = r#"
            fn main() {
                let saw_start: bool = false;
                let saw_end: bool = false;
                for i in 0..=2 {
                    if i == 0 {
                        saw_start ||= true;
                    } else {
                        saw_start ||= false;
                    }
                    if i == 2 {
                        saw_end ||= true;
                    } else {
                        saw_end ||= false;
                    }
                }
                assert(saw_start == true);
                assert(saw_end == true);
                return;
            }
        "#;
        let bytes = compile_program_to_semcode(src).expect("compile");
        let disasm = disasm_semcode(&bytes).expect("disasm");
        assert!(disasm.contains("CMP_I32_LE"));
        assert!(disasm.contains("ADD_I32"));
        run_semcode(&bytes).expect("inclusive for-range should run");
    }

    #[cfg(feature = "disasm")]
    #[test]
    fn vm_runs_for_range_empty_half_open_path() {
        let src = r#"
            fn main() {
                let visited: bool = false;
                for i in 3..3 {
                    visited ||= true;
                }
                assert(visited == false);
                return;
            }
        "#;
        let bytes = compile_program_to_semcode(src).expect("compile");
        let disasm = disasm_semcode(&bytes).expect("disasm");
        assert!(disasm.contains("CMP_I32_LT"));
        run_semcode(&bytes).expect("empty half-open for-range should skip body");
    }

    #[cfg(feature = "disasm")]
    #[test]
    fn vm_runs_iterable_for_over_sequence_path() {
        let src = r#"
            fn main() {
                let items: Sequence(i32) = [1, 2, 3];
                let saw_two: bool = false;
                for item in items {
                    if item == 2 {
                        saw_two ||= true;
                    }
                }
                assert(saw_two == true);
                return;
            }
        "#;
        let bytes = compile_program_to_semcode(src).expect("compile");
        let disasm = disasm_semcode(&bytes).expect("disasm");
        assert!(disasm.contains("SEQUENCE_LEN"));
        assert!(disasm.contains("SEQUENCE_GET"));
        run_semcode(&bytes).expect("Sequence(T) iterable loop should run");
    }

    #[cfg(feature = "disasm")]
    #[test]
    fn vm_runs_iterable_for_over_explicit_record_impl_path() {
        let src = r#"
            trait Iterable {
                fn next(self: Self, index: i32) -> Option(i32);
            }

            record Numbers {
                limit: i32,
            }

            impl Iterable for Numbers {
                fn next(self: Self, index: i32) -> Option(i32) {
                    let _ = self.limit;
                    if index == 0 {
                        return Option::Some(0);
                    }
                    if index == 1 {
                        return Option::Some(1);
                    }
                    if index == 2 {
                        return Option::Some(2);
                    }
                    return Option::None;
                }
            }

            fn main() {
                let numbers: Numbers = Numbers { limit: 4 };
                let saw_two: bool = false;
                for value in numbers {
                    if value == 2 {
                        saw_two ||= true;
                    }
                }
                assert(saw_two == true);
                return;
            }
        "#;
        let bytes = compile_program_to_semcode(src).expect("compile");
        let disasm = disasm_semcode(&bytes).expect("disasm");
        assert!(disasm.contains("__impl::Iterable::Numbers::next"));
        assert!(disasm.contains("ADT_TAG"));
        assert!(disasm.contains("ADT_GET"));
        run_semcode(&bytes).expect("direct record Iterable loop should run");
    }

    #[test]
    fn vm_rejects_unknown_opcode_on_load() {
        let src = "fn main() { return; }";
        let mut bytes = compile_program_to_semcode(src).expect("compile");
        // #1773 (FA-09-005): the first opcode byte's absolute offset now
        // depends on the mandatory OWN0/SIG0 sections preceding the
        // instruction stream - located via the real decode rather than a
        // hand-counted literal, which silently drifted out of the
        // instruction stream (and even out of the function's own code
        // region) once those sections became mandatory.
        // SSF-09 D2-2R1: the function no longer starts at byte 8 (the ADT0
        // section precedes it), so the offset comes entirely from the decoded
        // envelope, and the exact message proves the byte hit was an opcode.
        let (_, functions) =
            sm_format::semcode_decode::decode_semcode_envelope(&bytes).expect("decode");
        let opcode_pos = functions[0].code_offset + functions[0].instr_start_offset;
        bytes[opcode_pos] = 0xff;
        let err = run_semcode(&bytes).expect_err("must fail");
        assert!(
            matches!(&err, RuntimeError::BadFormat(msg) if msg == "unknown opcode 0xff"),
            "{err:?}"
        );
    }

    fn build_qtruth_test_program(opcode: u8) -> Vec<u8> {
        use sm_emit::Opcode;
        let src = "fn main() { return; }";
        let mut bytes = compile_program_to_semcode(src).expect("compile");

        let mut new_code = Vec::new();

        // 0: LoadQ r0, T
        new_code.push(Opcode::LoadQ as u8);
        new_code.extend_from_slice(&0u16.to_le_bytes());
        new_code.push(2); // T

        // 4: LoadQ r1, F
        new_code.push(Opcode::LoadQ as u8);
        new_code.extend_from_slice(&1u16.to_le_bytes());
        new_code.push(1); // F

        // 8: Opcode r2, r0, r1 (or r0 for Not)
        new_code.push(opcode);
        new_code.extend_from_slice(&2u16.to_le_bytes()); // dst = 2
        new_code.extend_from_slice(&0u16.to_le_bytes()); // lhs/src = 0 (T)
        if opcode != 0x19 {
            // QTruthNot = 0x19
            new_code.extend_from_slice(&1u16.to_le_bytes()); // rhs = 1 (F)
        }

        // 21 or 19: Ret r2
        new_code.push(Opcode::Ret as u8);
        new_code.push(1); // has_src
        new_code.extend_from_slice(&2u16.to_le_bytes());

        // #1773 (FA-09-005): the instruction stream's real start/prefix
        // length now depends on the mandatory OWN0/SIG0 sections - located
        // via the real decode rather than hand-counted literals, which
        // silently corrupted this splice (and the resulting `code_len`)
        // once those sections became mandatory. `prefix_len` covers
        // everything before the instruction stream (string table + OWN0 +
        // SIG0), which the splice below leaves untouched.
        let (_, functions) =
            sm_format::semcode_decode::decode_semcode_envelope(&bytes).expect("decode");
        let prefix_len = functions[0].instr_start_offset;
        let code_len_pos = functions[0].name_offset + 2 + 4;
        let opcode_pos = code_len_pos + 4 + prefix_len;
        let old_instr_len = functions[0].code_slice.len() - prefix_len;
        bytes.splice(
            opcode_pos..opcode_pos + old_instr_len,
            new_code.iter().copied(),
        );

        let new_code_len = prefix_len + new_code.len();
        bytes[code_len_pos..code_len_pos + 4].copy_from_slice(&(new_code_len as u32).to_le_bytes());

        bytes
    }

    #[test]
    fn vm_executes_qtruth_opcodes_correctly() {
        vm_test_clear_terminal_observation();

        // T map_and F == F
        let bytes_and = build_qtruth_test_program(0x17);
        run_semcode(&bytes_and).expect("must run");
        assert_eq!(
            vm_test_take_terminal_observation()
                .unwrap()
                .observable
                .unwrap(),
            "return=Quad(F); locals=[]"
        );

        // T map_or F == T
        let bytes_or = build_qtruth_test_program(0x18);
        run_semcode(&bytes_or).expect("must run");
        assert_eq!(
            vm_test_take_terminal_observation()
                .unwrap()
                .observable
                .unwrap(),
            "return=Quad(T); locals=[]"
        );

        // T map_implies F == F
        let bytes_impl = build_qtruth_test_program(0x1A);
        run_semcode(&bytes_impl).expect("must run");
        assert_eq!(
            vm_test_take_terminal_observation()
                .unwrap()
                .observable
                .unwrap(),
            "return=Quad(F); locals=[]"
        );

        // T map_not == F
        let bytes_not = build_qtruth_test_program(0x19);
        run_semcode(&bytes_not).expect("must run");
        assert_eq!(
            vm_test_take_terminal_observation()
                .unwrap()
                .observable
                .unwrap(),
            "return=Quad(F); locals=[]"
        );
    }

    #[test]
    fn vm_rejects_unsupported_bytecode_version_with_hint() {
        let src = "fn main() { return; }";
        let mut bytes = compile_program_to_semcode(src).expect("compile");
        bytes[7] = b'X';
        let err = run_semcode(&bytes).expect_err("must fail");
        match err {
            RuntimeError::UnsupportedBytecodeVersion { found, supported } => {
                // #1773 (FA-09-005): the natural compile of this program is
                // now SEMCOD19 (was SEMCODE0), so the corrupted last byte
                // produces "SEMCOD1X", not "SEMCODEX" - "SEMCOD" is the
                // stable 6-byte prefix shared by every header revision's
                // magic, single- and double-digit alike.
                assert!(found.starts_with("SEMCOD"));
                assert!(supported.contains("SEMCODE0"));
                assert!(supported.contains("SEMCODE1"));
                assert!(supported.contains("SEMCODE2"));
                assert!(supported.contains("SEMCODE3"));
                assert!(supported.contains("SEMCODE4"));
                assert!(supported.contains("SEMCODE5"));
                assert!(supported.contains("SEMCODE6"));
                assert!(supported.contains("SEMCODE7"));
                assert!(supported.contains("SEMCODE8"));
                assert!(supported.contains("SEMCODE9"));
                assert!(supported.contains("SEMCOD10"));
                assert!(supported.contains("SEMCOD11"));
                assert!(supported.contains("SEMCOD12"));
                assert!(supported.contains("SEMCOD13"));
            }
            other => panic!("expected UnsupportedBytecodeVersion, got {other:?}"),
        }
    }

    #[test]
    fn vm_enforces_configured_stack_depth() {
        let src = r#"
            fn helper() { return; }
            fn main() { helper(); return; }
        "#;
        let bytes = compile_program_to_semcode(src).expect("compile");
        let mut config = ExecutionConfig::for_context(ExecutionContext::VerifiedLocal);
        config.quotas.max_stack_depth = 1;
        let err = run_semcode_with_config(&bytes, config).expect_err("must fail");
        assert_eq!(err, RuntimeError::StackOverflow);
    }

    // #1751 (FA-07-011): proves `max_frames` is still enforced against live
    // call-stack depth at execution time (in `push_frame`) after sm-verify
    // stopped misusing the same field name as a static function-definition
    // count. A real 2-level call chain (main -> helper) must still trap once
    // it genuinely exceeds a shrunk frame budget.
    #[test]
    fn vm_enforces_configured_frame_budget() {
        let src = r#"
            fn helper() { return; }
            fn main() { helper(); return; }
        "#;
        let bytes = compile_program_to_semcode(src).expect("compile");
        let mut config = ExecutionConfig::for_context(ExecutionContext::VerifiedLocal);
        config.quotas.max_frames = 1;
        let err = run_semcode_with_config(&bytes, config).expect_err("must fail");
        assert_eq!(
            err,
            RuntimeError::QuotaExceeded(QuotaExceeded {
                kind: QuotaKind::Frames,
                limit: 1,
                used: 2,
            })
        );
    }

    #[test]
    fn vm_enforces_configured_register_budget() {
        let src = r#"
            fn main() {
                let a: bool = true;
                let b: bool = false;
                let c = a && b;
                if c == false { return; } else { return; }
            }
        "#;
        let bytes = compile_program_to_semcode(src).expect("compile");
        let mut config = ExecutionConfig::for_context(ExecutionContext::VerifiedLocal);
        config.quotas.max_registers = 2;
        let err = run_semcode_with_config(&bytes, config).expect_err("must fail");
        assert_eq!(
            err,
            RuntimeError::QuotaExceeded(QuotaExceeded {
                kind: QuotaKind::Registers,
                limit: 2,
                used: 16,
            })
        );
    }

    // --- #1759 (FA-08-001) Steps/Calls runtime enforcement ------------------
    //
    // Implements the contract frozen by PR #1899
    // (docs/roadmap/stable_foundation/ssf08_1759_steps_calls_contract_decision.md).
    // Two test tiers, per that decision's own §10/§12 reproduction design:
    //   1. direct helper-level tests against `charge_counter` itself, so the
    //      `usize::MAX` ceiling case is provable without ever executing
    //      `usize::MAX` real instructions/calls;
    //   2. real end-to-end VM tests proving the frozen Step/Call semantics,
    //      precedence, and root-exemption against actually compiled programs.

    #[test]
    fn charge_counter_admits_when_next_is_under_limit() {
        assert_eq!(
            charge_counter(4, 5, QuotaKind::Steps).expect("must admit"),
            5
        );
    }

    #[test]
    fn charge_counter_admits_when_next_exactly_equals_limit() {
        assert_eq!(
            charge_counter(4, 5, QuotaKind::Calls).expect("must admit"),
            5
        );
    }

    #[test]
    fn charge_counter_rejects_at_zero_limit() {
        let err = charge_counter(0, 0, QuotaKind::Steps).unwrap_err();
        assert_eq!(
            err,
            RuntimeError::QuotaExceeded(QuotaExceeded {
                kind: QuotaKind::Steps,
                limit: 0,
                used: 1,
            })
        );
    }

    #[test]
    fn charge_counter_rejects_one_past_limit() {
        let err = charge_counter(5, 5, QuotaKind::Calls).unwrap_err();
        assert_eq!(
            err,
            RuntimeError::QuotaExceeded(QuotaExceeded {
                kind: QuotaKind::Calls,
                limit: 5,
                used: 6,
            })
        );
    }

    /// #1759 §10: the single unrepresentable-attempted-usage case. `used` was
    /// already `usize::MAX`, so `checked_add(1)` overflows - this must fail
    /// closed via the ordinary `QuotaExceeded` channel with `used` SATURATED
    /// at `usize::MAX` (reporting-only), never a silent wraparound and never
    /// a new error variant. Exercised directly against the helper so this is
    /// provable without executing `usize::MAX` real instructions/calls.
    #[test]
    fn charge_counter_saturates_used_at_usize_max_on_overflow() {
        let err = charge_counter(usize::MAX, usize::MAX, QuotaKind::Steps).unwrap_err();
        assert_eq!(
            err,
            RuntimeError::QuotaExceeded(QuotaExceeded {
                kind: QuotaKind::Steps,
                limit: usize::MAX,
                used: usize::MAX,
            })
        );
    }

    /// Same overflow case as above but with a small, distinct `limit`, to
    /// prove the primitive reports the caller's real configured `limit`
    /// unchanged - saturation applies only to the unrepresentable `used`
    /// value, not to `limit`.
    #[test]
    fn charge_counter_overflow_reports_the_real_configured_limit() {
        let err = charge_counter(usize::MAX, 5, QuotaKind::Calls).unwrap_err();
        assert_eq!(
            err,
            RuntimeError::QuotaExceeded(QuotaExceeded {
                kind: QuotaKind::Calls,
                limit: 5,
                used: usize::MAX,
            })
        );
    }

    /// Runs `main` from freshly parsed SemCode bytes to completion or error,
    /// returning the final `VM` alongside the `Result` so tests can inspect
    /// `vm.steps`/`vm.calls` in BOTH the success and the failure path (e.g.
    /// proving a rejected call left the Calls counter unmoved).
    fn run_semcode_for_test(
        bytes: &[u8],
        config: ExecutionConfig,
    ) -> (VM, Result<(), RuntimeError>) {
        let program = parse_semcode(bytes).expect("parse must succeed for a compiled test fixture");
        let mut vm = VM {
            functions: program.functions,
            callstack: Vec::new(),
            config,
            effect_calls: 0,
            steps: 0,
            calls: 0,
            symbols: program.runtime_symbols,
            prng_state: 0,
            peak_frames: 0,
            arg_governor: None,
        };
        let result = push_frame(&mut vm, "main", Vec::new(), None).and_then(|()| {
            let mut host = UnavailableVmHost;
            let mut observation = HelloObservationRuntime::discard();
            exec_loop(&mut vm, &mut host, &mut observation).map(|_| ())
        });
        (vm, result)
    }

    #[test]
    fn vm_steps_zero_limit_rejects_the_first_opcode() {
        let src = r#"
            fn main() { return; }
        "#;
        let bytes = compile_program_to_semcode(src).expect("compile");
        let mut config = ExecutionConfig::for_context(ExecutionContext::VerifiedLocal);
        config.quotas.max_steps = 0;
        let (vm, result) = run_semcode_for_test(&bytes, config);
        assert_eq!(
            result.unwrap_err(),
            RuntimeError::QuotaExceeded(QuotaExceeded {
                kind: QuotaKind::Steps,
                limit: 0,
                used: 1,
            })
        );
        assert_eq!(
            vm.steps, 0,
            "the rejected opcode itself must not be charged"
        );
    }

    /// Derives the real Step count of a tiny fixed program empirically (a
    /// generous quota first), then proves the frozen `used > limit`
    /// exhaustion boundary exactly: the derived count itself must complete,
    /// and one fewer must fail with `used` equal to that same derived count.
    #[test]
    fn vm_steps_exact_limit_completes_and_one_under_rejects() {
        let src = r#"
            fn main() {
                let x: i32 = 1;
                let y: i32 = x + 1;
                return;
            }
        "#;
        let bytes = compile_program_to_semcode(src).expect("compile");

        let mut generous = ExecutionConfig::for_context(ExecutionContext::VerifiedLocal);
        generous.quotas.max_steps = 1_000_000;
        let (vm, result) = run_semcode_for_test(&bytes, generous);
        result.expect("must complete under a generous step budget");
        let exact = vm.steps;
        assert!(
            exact > 0,
            "a non-trivial program must dispatch at least one opcode"
        );

        let mut exact_config = ExecutionConfig::for_context(ExecutionContext::VerifiedLocal);
        exact_config.quotas.max_steps = exact;
        let (_, result) = run_semcode_for_test(&bytes, exact_config);
        result.expect("exactly enough steps must still complete");

        let mut one_under = ExecutionConfig::for_context(ExecutionContext::VerifiedLocal);
        one_under.quotas.max_steps = exact - 1;
        let (vm, result) = run_semcode_for_test(&bytes, one_under);
        assert_eq!(
            result.unwrap_err(),
            RuntimeError::QuotaExceeded(QuotaExceeded {
                kind: QuotaKind::Steps,
                limit: exact - 1,
                used: exact,
            })
        );
        assert_eq!(
            vm.steps,
            exact - 1,
            "no partial charge past the rejected opcode"
        );
    }

    /// The reproduction case #1759's own contract decision specifies: a
    /// verified backward loop whose natural iteration count vastly exceeds
    /// the configured Step budget must be stopped deterministically by
    /// `Steps`, not run forever and not stopped by any other quota (no
    /// calls, no growing registers, no effect opcodes are in this program).
    ///
    /// The natural bound (10_000, ~50x the configured budget) is
    /// deliberately small rather than near-infinite: this keeps the test
    /// itself fast, and - more importantly - keeps its own mutation proof
    /// (removing the Steps charge) a fast, ordinary test *failure* rather
    /// than a multi-minute test *hang*. A near-infinite bound would still
    /// prove the same property when the implementation is correct, but
    /// would turn "the charge was removed" into "the test suite hangs",
    /// which is a poor permanent regression guard.
    #[test]
    fn vm_steps_deterministically_stops_a_verified_backward_loop() {
        let src = r#"
            fn main() {
                let mut i: i32 = 0;
                while i < 10000 {
                    i = i + 1;
                }
                return;
            }
        "#;
        let bytes = compile_program_to_semcode(src).expect("compile");
        let mut config = ExecutionConfig::for_context(ExecutionContext::VerifiedLocal);
        config.quotas.max_steps = 200;
        let (_, result) = run_semcode_for_test(&bytes, config);
        match result.unwrap_err() {
            RuntimeError::QuotaExceeded(QuotaExceeded {
                kind: QuotaKind::Steps,
                ..
            }) => {}
            other => panic!("expected Steps exhaustion to stop the loop, got {other:?}"),
        }
    }

    #[test]
    fn vm_calls_zero_limit_root_only_program_succeeds() {
        let src = r#"
            fn main() { return; }
        "#;
        let bytes = compile_program_to_semcode(src).expect("compile");
        let mut config = ExecutionConfig::for_context(ExecutionContext::VerifiedLocal);
        config.quotas.max_calls = 0;
        let (vm, result) = run_semcode_for_test(&bytes, config);
        result.expect("a root-only program must run under max_calls = 0");
        assert_eq!(vm.calls, 0);
    }

    #[test]
    fn vm_calls_zero_limit_rejects_the_first_nested_call() {
        let src = r#"
            fn helper() { return; }
            fn main() { helper(); return; }
        "#;
        let bytes = compile_program_to_semcode(src).expect("compile");
        let mut config = ExecutionConfig::for_context(ExecutionContext::VerifiedLocal);
        config.quotas.max_calls = 0;
        let (vm, result) = run_semcode_for_test(&bytes, config);
        assert_eq!(
            result.unwrap_err(),
            RuntimeError::QuotaExceeded(QuotaExceeded {
                kind: QuotaKind::Calls,
                limit: 0,
                used: 1,
            })
        );
        assert_eq!(vm.calls, 0, "the rejected call itself must not be charged");
    }

    /// Primary Calls proof, deliberately iterative/non-recursive so
    /// `StackDepth` cannot mask this quota (the call stack never exceeds
    /// depth 2 - `main` plus one `helper` frame at a time - regardless of
    /// how many times the loop below calls `helper`).
    #[test]
    fn vm_calls_exactly_n_nested_calls_succeeds() {
        let src = r#"
            fn helper() { return; }
            fn main() {
                let mut i: i32 = 0;
                while i < 3 {
                    helper();
                    i = i + 1;
                }
                return;
            }
        "#;
        let bytes = compile_program_to_semcode(src).expect("compile");
        let mut config = ExecutionConfig::for_context(ExecutionContext::VerifiedLocal);
        config.quotas.max_calls = 3;
        let (vm, result) = run_semcode_for_test(&bytes, config);
        result.expect("exactly N nested calls must be admitted under max_calls = N");
        assert_eq!(vm.calls, 3);
    }

    #[test]
    fn vm_calls_n_plus_one_nested_calls_rejects() {
        let src = r#"
            fn helper() { return; }
            fn main() {
                let mut i: i32 = 0;
                while i < 3 {
                    helper();
                    i = i + 1;
                }
                return;
            }
        "#;
        let bytes = compile_program_to_semcode(src).expect("compile");
        let mut config = ExecutionConfig::for_context(ExecutionContext::VerifiedLocal);
        config.quotas.max_calls = 2;
        let (vm, result) = run_semcode_for_test(&bytes, config);
        assert_eq!(
            result.unwrap_err(),
            RuntimeError::QuotaExceeded(QuotaExceeded {
                kind: QuotaKind::Calls,
                limit: 2,
                used: 3,
            })
        );
        assert_eq!(vm.calls, 2, "no partial charge past the rejected call");
    }

    #[test]
    fn vm_closure_call_consumes_one_call() {
        let src = r#"
            fn main() {
                let offset: f64 = 1.0;
                let add: Closure(f64 -> f64) = (x => x + offset);
                let total: f64 = add(2.0);
                assert(total == 3.0);
                return;
            }
        "#;
        let bytes = compile_program_to_semcode(src).expect("compile");
        let config = ExecutionConfig::for_context(ExecutionContext::VerifiedLocal);
        let (vm, result) = run_semcode_for_test(&bytes, config);
        result.expect("closure invocation must complete");
        assert_eq!(vm.calls, 1, "ClosureCall must consume exactly one Call");
    }

    /// `sqrt` resolves via `try_eval_builtin_call` (inline, no `push_frame`)
    /// rather than admitting a real Semantic function - proves builtins are
    /// structurally excluded from the Calls budget, not merely uncounted by
    /// omission. `assert` is a dedicated opcode (never `push_frame`-routed
    /// either), so its presence here does not confound the result.
    #[test]
    fn vm_builtin_call_does_not_consume_calls() {
        let src = r#"
            fn main() {
                let y: f64 = sqrt(4.0);
                assert(y == 2.0);
                return;
            }
        "#;
        let bytes = compile_program_to_semcode(src).expect("compile");
        let config = ExecutionConfig::for_context(ExecutionContext::VerifiedLocal);
        let (vm, result) = run_semcode_for_test(&bytes, config);
        result.expect("builtin call must complete");
        assert_eq!(
            vm.calls, 0,
            "a builtin resolved inline must not consume a Call"
        );
    }

    /// A `CALL` instruction dispatched with zero Step fuel remaining must be
    /// stopped by `Steps` before the dispatch loop's `match` body - and
    /// therefore before `push_frame` - ever runs, so it never reaches the
    /// point where a Calls charge would apply. Proves the frozen precedence
    /// (#1759 §3) specifically for the one opcode that spends both budgets.
    #[test]
    fn vm_call_opcode_with_no_step_fuel_is_stopped_by_steps_before_calls() {
        let src = r#"
            fn helper() { return; }
            fn main() { helper(); return; }
        "#;
        let bytes = compile_program_to_semcode(src).expect("compile");
        let mut config = ExecutionConfig::for_context(ExecutionContext::VerifiedLocal);
        config.quotas.max_steps = 0;
        let (vm, result) = run_semcode_for_test(&bytes, config);
        assert_eq!(
            result.unwrap_err(),
            RuntimeError::QuotaExceeded(QuotaExceeded {
                kind: QuotaKind::Steps,
                limit: 0,
                used: 1,
            })
        );
        assert_eq!(
            vm.calls, 0,
            "Steps exhaustion must preempt any Calls charge"
        );
    }

    /// A nested call rejected by an unrelated structural quota (`Frames`
    /// here) must not consume a Call - `push_frame` returns via `?` before
    /// ever reaching the Calls charge at its own tail end (#1759 §6).
    #[test]
    fn vm_nested_call_rejected_by_frames_does_not_consume_calls() {
        let src = r#"
            fn helper() { return; }
            fn main() { helper(); return; }
        "#;
        let bytes = compile_program_to_semcode(src).expect("compile");
        let mut config = ExecutionConfig::for_context(ExecutionContext::VerifiedLocal);
        config.quotas.max_frames = 1;
        let (vm, result) = run_semcode_for_test(&bytes, config);
        assert_eq!(
            result.unwrap_err(),
            RuntimeError::QuotaExceeded(QuotaExceeded {
                kind: QuotaKind::Frames,
                limit: 1,
                used: 2,
            })
        );
        assert_eq!(
            vm.calls, 0,
            "a call rejected by Frames must not itself consume a Call"
        );
    }

    /// Same proof as above, for `StackDepth` - which fails closed as
    /// `RuntimeError::StackOverflow` rather than `QuotaExceeded`, per the
    /// existing compatibility mapping, but must equally leave `Calls`
    /// unmoved since it too is checked before the Calls charge in
    /// `push_frame`'s admission order (#1759 §6).
    #[test]
    fn vm_nested_call_rejected_by_stack_depth_does_not_consume_calls() {
        let src = r#"
            fn helper() { return; }
            fn main() { helper(); return; }
        "#;
        let bytes = compile_program_to_semcode(src).expect("compile");
        let mut config = ExecutionConfig::for_context(ExecutionContext::VerifiedLocal);
        config.quotas.max_stack_depth = 1;
        let (vm, result) = run_semcode_for_test(&bytes, config);
        assert_eq!(result.unwrap_err(), RuntimeError::StackOverflow);
        assert_eq!(
            vm.calls, 0,
            "a call rejected by StackDepth must not itself consume a Call"
        );
    }

    /// Same proof for `Registers`, the last structural admission check
    /// before Calls in the frozen order (#1759 §6) - the C1 corrective
    /// checkpoint moved the Calls charge to fire immediately after this
    /// check succeeds and strictly before any frame state (registers,
    /// ownership setup, the `Frame` itself) is materialized, so this test
    /// also guards against Calls being charged even though no frame content
    /// was ever built for the rejected invocation.
    ///
    /// Built via raw `IrInstr` rather than compiled source: `push_frame`'s
    /// own `initial_reg_count` check is `16usize.max(args.len())`, so
    /// exceeding it for a *nested* call while the root stays within budget
    /// requires `args.len() > 16` - but through the compiled surface
    /// language every one of N call arguments must simultaneously occupy
    /// its own register at the call site, so the *caller* would need N
    /// live registers to marshal them, tripping the caller's own
    /// register-growth check before `push_frame` for the callee is ever
    /// reached (a real construction bug caught by re-running this exact
    /// mutation proof after C1). The raw `IrInstr::Call.args: Vec<u16>`
    /// list has no such constraint - listing the same register 17 times
    /// gives `helper` an `args.len()` of 17 while `main` only ever
    /// populates that one register, so `main`'s own registers never grow
    /// past 1.
    #[test]
    fn vm_nested_call_rejected_by_registers_does_not_consume_calls() {
        let main_fn = IrFunction {
            name: "main".to_string(),
            instrs: vec![
                IrInstr::LoadI32 { dst: 0, val: 1 },
                IrInstr::Call {
                    dst: None,
                    name: "helper".to_string(),
                    args: vec![0; 17],
                },
                IrInstr::Ret { src: None },
            ],
            ownership_events: Vec::new(),
            params: Vec::new(),
        };
        let helper_fn = IrFunction {
            name: "helper".to_string(),
            instrs: vec![IrInstr::Ret { src: None }],
            ownership_events: Vec::new(),
            params: vec![CallableValueFamily::I32; 17],
        };
        let bytes = emit_ir_to_semcode(&[main_fn, helper_fn], false).expect("emit test program");
        let mut config = ExecutionConfig::for_context(ExecutionContext::VerifiedLocal);
        config.quotas.max_registers = 16;
        let (vm, result) = run_semcode_for_test(&bytes, config);
        assert_eq!(
            result.unwrap_err(),
            RuntimeError::QuotaExceeded(QuotaExceeded {
                kind: QuotaKind::Registers,
                limit: 16,
                used: 17,
            })
        );
        assert_eq!(
            vm.calls, 0,
            "a call rejected by Registers must not itself consume a Call"
        );
    }

    /// Same proof for a signature/arity (`validate_call_arguments`)
    /// rejection - the *earliest* admission check in `push_frame`, ahead of
    /// even Frames. Built via raw `IrInstr` (bypassing the source-level
    /// frontend's own static type checking, which would otherwise reject
    /// this mismatch before it ever reached the VM) and run through the
    /// same raw/unverified `parse_semcode` path `run_semcode_for_test` uses,
    /// so the VM's own independent runtime-family check - not the verifier -
    /// is what actually fires here.
    #[test]
    fn vm_nested_call_rejected_by_signature_mismatch_does_not_consume_calls() {
        let main_fn = IrFunction {
            name: "main".to_string(),
            instrs: vec![
                IrInstr::LoadI32 { dst: 0, val: 42 },
                IrInstr::Call {
                    dst: None,
                    name: "helper".to_string(),
                    args: vec![0],
                },
                IrInstr::Ret { src: None },
            ],
            ownership_events: Vec::new(),
            params: Vec::new(),
        };
        let helper_fn = IrFunction {
            name: "helper".to_string(),
            instrs: vec![IrInstr::Ret { src: None }],
            ownership_events: Vec::new(),
            params: vec![CallableValueFamily::Bool],
        };
        let bytes = emit_ir_to_semcode(&[main_fn, helper_fn], false).expect("emit test program");
        let config = ExecutionConfig::for_context(ExecutionContext::VerifiedLocal);
        let (vm, result) = run_semcode_for_test(&bytes, config);
        match result.unwrap_err() {
            RuntimeError::TypeMismatchRuntime(_) => {}
            other => panic!("expected a runtime family mismatch, got {other:?}"),
        }
        assert_eq!(
            vm.calls, 0,
            "a call rejected by signature/arity validation must not itself consume a Call"
        );
    }

    /// Runs a raw `IrInstr` program (bypassing the source-level frontend, so
    /// a real host+capability effect opcode can be exercised directly) and
    /// returns the final `VM` alongside the result, mirroring
    /// `run_prometheus_program_capturing_value` but preserving `vm` so
    /// `vm.calls`/`vm.steps` remain inspectable afterward.
    fn run_prometheus_program_returning_vm<H: PrometheusHostAbi, C: CapabilityChecker>(
        instrs: Vec<IrInstr>,
        host: &mut H,
        capabilities: &C,
    ) -> (VM, Result<Value, RuntimeError>) {
        run_prometheus_program_with_config_returning_vm(
            instrs,
            host,
            capabilities,
            ExecutionConfig::for_context(ExecutionContext::KernelBound),
        )
    }

    /// Same as `run_prometheus_program_returning_vm`, but with an explicit
    /// `ExecutionConfig` - needed by #1900's own EffectCalls-exhaustion test,
    /// which requires a `max_effect_calls` tighter than `KernelBound`'s
    /// default.
    fn run_prometheus_program_with_config_returning_vm<
        H: PrometheusHostAbi,
        C: CapabilityChecker,
    >(
        instrs: Vec<IrInstr>,
        host: &mut H,
        capabilities: &C,
        config: ExecutionConfig,
    ) -> (VM, Result<Value, RuntimeError>) {
        let bytes = emit_ir_to_semcode(
            &[IrFunction {
                name: "main".to_string(),
                instrs,
                ownership_events: Vec::new(),
                params: Vec::new(),
            }],
            false,
        )
        .expect("emit test program");
        let token = verify_semcode_token_with_quotas(&bytes, config.quotas)
            .expect("test program must admit");
        let entry_token = token.require_entry("main").expect("main entry");
        let program = prepare_verified_execution(&entry_token, config.quotas).expect("prepare");
        let mut vm = VM {
            functions: program.functions,
            callstack: Vec::new(),
            config,
            effect_calls: 0,
            steps: 0,
            calls: 0,
            symbols: program.runtime_symbols,
            prng_state: 0,
            peak_frames: 0,
            arg_governor: None,
        };
        let result = push_frame(&mut vm, entry_token.entry(), Vec::new(), None).and_then(|()| {
            let mut bridge = PrometheusVmHost { host, capabilities };
            let mut observation = HelloObservationRuntime::discard();
            exec_loop(&mut vm, &mut bridge, &mut observation)
        });
        (vm, result)
    }

    /// A `GateRead` effect opcode never calls `push_frame` (it dispatches
    /// its host call inline in its own `match` arm - see #1759's own
    /// architecture inspection), so it must not consume a Call either.
    #[test]
    fn vm_gate_read_effect_opcode_does_not_consume_calls() {
        let mut host = prom_abi::RecordingHostAbi::with_read_value(AbiValue::Quad(AbiQuad::F));
        let capabilities = gate_read_capabilities();
        let (vm, result) = run_prometheus_program_returning_vm(
            gate_read_into_return_program(),
            &mut host,
            &capabilities,
        );
        result.expect("gate read program must succeed");
        assert_eq!(
            vm.calls, 0,
            "an effect opcode must not consume the Calls quota"
        );
    }

    // --- #1900 (FA-08-011) EffectCalls numeric-ceiling fail-closed repair --
    //
    // `bump_effect_calls` is a private free function in this module, so
    // these call it directly against a minimally constructed `VM` rather
    // than driving a full compiled program - the same "test the extracted
    // policy function directly" pattern already used for `charge_counter`
    // itself. The #1900 regression matrix covers both independent
    // `EffectCalls` charge paths: this free VM effect-opcode counter is
    // tested directly below; `ApplicationVmHost` (a separate counter for
    // the application-builtin trust boundary) has its own direct
    // numeric-ceiling tests later in this block; and
    // `tests/ssf04_effect_quota.rs` independently preserves the ordinary
    // application-builtin semantics (exact boundary, zero limit,
    // capability-denied non-charge, quota-blocks-host) across both.

    fn vm_for_effect_calls_test(effect_calls: usize, max_effect_calls: usize) -> VM {
        let mut config = ExecutionConfig::for_context(ExecutionContext::VerifiedLocal);
        config.quotas.max_effect_calls = max_effect_calls;
        VM {
            functions: HashMap::new(),
            callstack: Vec::new(),
            config,
            effect_calls,
            steps: 0,
            calls: 0,
            symbols: RuntimeSymbolTable::new(),
            prng_state: 0,
            peak_frames: 0,
            arg_governor: None,
        }
    }

    #[test]
    fn bump_effect_calls_admits_under_limit() {
        let mut vm = vm_for_effect_calls_test(2, 4);
        bump_effect_calls(&mut split_vm(&mut vm).1).expect("must admit");
        assert_eq!(vm.effect_calls, 3);
    }

    #[test]
    fn bump_effect_calls_rejects_at_zero_limit() {
        let mut vm = vm_for_effect_calls_test(0, 0);
        let err = bump_effect_calls(&mut split_vm(&mut vm).1).unwrap_err();
        assert_eq!(
            err,
            RuntimeError::QuotaExceeded(QuotaExceeded {
                kind: QuotaKind::EffectCalls,
                limit: 0,
                used: 1,
            })
        );
        assert_eq!(vm.effect_calls, 0, "the rejected charge must not persist");
    }

    /// The #1900 edge itself: `effect_calls` already at `usize::MAX` with a
    /// `usize::MAX` limit too, so the ordinary `next > limit` comparison
    /// could never fire even in principle - only `checked_add` failing
    /// closed on the increment itself catches this.
    #[test]
    fn bump_effect_calls_fails_closed_at_usize_max_with_usize_max_limit() {
        let mut vm = vm_for_effect_calls_test(usize::MAX, usize::MAX);
        let err = bump_effect_calls(&mut split_vm(&mut vm).1).unwrap_err();
        assert_eq!(
            err,
            RuntimeError::QuotaExceeded(QuotaExceeded {
                kind: QuotaKind::EffectCalls,
                limit: usize::MAX,
                used: usize::MAX,
            })
        );
        assert_eq!(
            vm.effect_calls,
            usize::MAX,
            "the counter must remain at usize::MAX, never wrap to 0"
        );
    }

    /// Same ceiling case with a small, distinct configured limit - proves
    /// saturation applies only to the unrepresentable *attempted usage*
    /// (`used`), never to the caller's real configured `limit`.
    #[test]
    fn bump_effect_calls_fails_closed_at_usize_max_with_distinct_limit() {
        let mut vm = vm_for_effect_calls_test(usize::MAX, 5);
        let err = bump_effect_calls(&mut split_vm(&mut vm).1).unwrap_err();
        assert_eq!(
            err,
            RuntimeError::QuotaExceeded(QuotaExceeded {
                kind: QuotaKind::EffectCalls,
                limit: 5,
                used: usize::MAX,
            })
        );
        assert_eq!(vm.effect_calls, usize::MAX);
    }

    /// End-to-end proof that an exhausted EffectCalls quota still blocks the
    /// real `GateRead` opcode's host dispatch itself (unchanged call-site
    /// ordering - #1900 only repairs the counter's own arithmetic, not when
    /// it is charged relative to the host call).
    #[test]
    fn gate_read_blocked_by_effect_calls_quota_never_reaches_host() {
        let mut host = prom_abi::RecordingHostAbi::with_read_value(AbiValue::Quad(AbiQuad::F));
        let capabilities = gate_read_capabilities();
        let mut config = ExecutionConfig::for_context(ExecutionContext::KernelBound);
        config.quotas.max_effect_calls = 0;
        let (vm, result) = run_prometheus_program_with_config_returning_vm(
            gate_read_into_return_program(),
            &mut host,
            &capabilities,
            config,
        );
        assert_eq!(
            result.unwrap_err(),
            RuntimeError::QuotaExceeded(QuotaExceeded {
                kind: QuotaKind::EffectCalls,
                limit: 0,
                used: 1,
            })
        );
        assert_eq!(vm.effect_calls, 0, "the rejected charge must not persist");
        assert!(
            host.reads.is_empty(),
            "the host must never be called once the quota rejects the charge"
        );
    }

    /// A minimal `ApplicationHostAbi` implementor for the sibling
    /// `ApplicationVmHost::bump_effect_calls` tests below - never actually
    /// invoked, since those tests call `bump_effect_calls` directly rather
    /// than dispatching a real application builtin.
    struct UnusedApplicationHost;

    impl ApplicationHostAbi for UnusedApplicationHost {
        fn args_read(&mut self, _index: u32) -> Result<String, AbiError> {
            unimplemented!("not exercised by direct bump_effect_calls tests")
        }
        fn stdin_read_text(&mut self) -> Result<String, AbiError> {
            unimplemented!("not exercised by direct bump_effect_calls tests")
        }
        fn stdout_write(&mut self, _text: &str) -> Result<(), AbiError> {
            unimplemented!("not exercised by direct bump_effect_calls tests")
        }
        fn stderr_write(&mut self, _text: &str) -> Result<(), AbiError> {
            unimplemented!("not exercised by direct bump_effect_calls tests")
        }
        fn path_inspect(&mut self, _path: &str) -> Result<bool, AbiError> {
            unimplemented!("not exercised by direct bump_effect_calls tests")
        }
        fn fs_read_text(&mut self, _path: &str) -> Result<String, AbiError> {
            unimplemented!("not exercised by direct bump_effect_calls tests")
        }
        fn fs_write_text(&mut self, _path: &str, _text: &str) -> Result<(), AbiError> {
            unimplemented!("not exercised by direct bump_effect_calls tests")
        }
        fn time_duration_millis(&mut self) -> Result<u32, AbiError> {
            unimplemented!("not exercised by direct bump_effect_calls tests")
        }
    }

    fn application_vm_host_for_test<'a>(
        host: &'a mut UnusedApplicationHost,
        capabilities: &'a prom_cap::CapabilityManifest,
        effect_calls: usize,
        max_effect_calls: usize,
    ) -> ApplicationVmHost<'a, UnusedApplicationHost, prom_cap::CapabilityManifest> {
        let mut quotas = RuntimeQuotas::verified_local();
        quotas.max_effect_calls = max_effect_calls;
        ApplicationVmHost {
            host,
            capabilities,
            observed: false,
            quotas,
            effect_calls,
        }
    }

    // --- #1900 (FA-08-011), owner-authorized scope expansion: the sibling
    // `ApplicationVmHost::bump_effect_calls` charge path shares the exact
    // same `QuotaKind::EffectCalls` resource and had the identical
    // unchecked-increment defect - discovered while repairing the
    // free-function path above, repaired here in the same checkpoint
    // rather than deferred to a second issue, since both are production
    // charge sites for one quota resource, not two separate features.

    #[test]
    fn application_vm_host_bump_effect_calls_admits_under_limit() {
        let mut host = UnusedApplicationHost;
        let capabilities = prom_cap::CapabilityManifest::for_application_profile(
            prom_cap::ApplicationCapabilityProfile::Pure,
        );
        let mut bridge = application_vm_host_for_test(&mut host, &capabilities, 2, 4);
        bridge.bump_effect_calls().expect("must admit");
        assert_eq!(bridge.effect_calls, 3);
    }

    /// The #1900 edge itself, for the sibling counter: `effect_calls`
    /// already at `usize::MAX` with a `usize::MAX` limit too, so the
    /// ordinary `next > limit` comparison could never fire - only
    /// `checked_add` failing closed on the increment itself catches this.
    #[test]
    fn application_vm_host_bump_effect_calls_fails_closed_at_usize_max_with_usize_max_limit() {
        let mut host = UnusedApplicationHost;
        let capabilities = prom_cap::CapabilityManifest::for_application_profile(
            prom_cap::ApplicationCapabilityProfile::Pure,
        );
        let mut bridge =
            application_vm_host_for_test(&mut host, &capabilities, usize::MAX, usize::MAX);
        let err = bridge.bump_effect_calls().unwrap_err();
        assert_eq!(
            err,
            RuntimeError::QuotaExceeded(QuotaExceeded {
                kind: QuotaKind::EffectCalls,
                limit: usize::MAX,
                used: usize::MAX,
            })
        );
        assert_eq!(
            bridge.effect_calls,
            usize::MAX,
            "the counter must remain at usize::MAX, never wrap to 0"
        );
    }

    /// Same ceiling case with a small, distinct configured limit - proves
    /// saturation applies only to the unrepresentable attempted usage
    /// (`used`), never to the caller's real configured `limit`.
    #[test]
    fn application_vm_host_bump_effect_calls_fails_closed_at_usize_max_with_distinct_limit() {
        let mut host = UnusedApplicationHost;
        let capabilities = prom_cap::CapabilityManifest::for_application_profile(
            prom_cap::ApplicationCapabilityProfile::Pure,
        );
        let mut bridge = application_vm_host_for_test(&mut host, &capabilities, usize::MAX, 5);
        let err = bridge.bump_effect_calls().unwrap_err();
        assert_eq!(
            err,
            RuntimeError::QuotaExceeded(QuotaExceeded {
                kind: QuotaKind::EffectCalls,
                limit: 5,
                used: usize::MAX,
            })
        );
        assert_eq!(bridge.effect_calls, usize::MAX);
    }

    // --- #1771 (FA-09-003, umbrella #1617) regression matrix ---------------
    //
    // `Opcode::MapGet`'s missing-key path reads `default_reg` lazily (only
    // when the key is absent) via `get_reg(vm, frame_idx, default_reg)`.
    // Built with `emit_ir_to_semcode` directly (bypassing the source-level
    // `map_get(...)` builtin) specifically so `default_val` can reference a
    // register the program never writes — the source-level builtin always
    // lowers its third argument expression into a register write before
    // `IrInstr::MapGet` is emitted, which would make "physically absent
    // default register" unconstructible from source.
    //
    // `push_frame` materializes at least 16 register slots regardless of
    // arguments, so `r100` is guaranteed physically absent from a fresh
    // zero-arg frame in every case below that uses it, and no instruction
    // in these programs writes a register anywhere near that high.

    /// Builds a two-function program (`helper` returns unit; `main` runs
    /// `main_instrs`) via direct IR emission.
    fn build_map_get_test_program(main_instrs: Vec<IrInstr>) -> Vec<u8> {
        emit_ir_to_semcode(
            &[
                IrFunction {
                    name: "helper".to_string(),
                    instrs: vec![IrInstr::Ret { src: None }],
                    ownership_events: Vec::new(),
                    params: Vec::new(),
                },
                IrFunction {
                    name: "main".to_string(),
                    instrs: main_instrs,
                    ownership_events: Vec::new(),
                    params: Vec::new(),
                },
            ],
            false,
        )
        .expect("emit map_get test program")
    }

    fn run_map_get_test_program(bytes: &[u8]) -> Result<Value, RuntimeError> {
        let token = verify_semcode_token(bytes).expect("verifier must accept: default_reg is a legal in-budget register reference regardless of physical materialization");
        let entry = token.require_entry("main").expect("entry");
        run_verified_function_semcode_with_args(&entry, vec![])
    }

    /// #1756 (FA-07-016): raw/unverified execution with caller-supplied
    /// arguments - bypasses `sm-verify` admission (via `parse_semcode`
    /// rather than a verified token) but exercises the exact same
    /// `push_frame`/`validate_call_arguments`/`get_reg` VM machinery a
    /// verified call would. Several #1770/#1771 regressions constructed a
    /// program whose #1756 proof now correctly fails canonical
    /// verification entirely (that is the intended, documented
    /// consequence: the new static proof subsumes what used to be a
    /// runtime-only VM defense) - this lets those regressions keep proving
    /// their original claim about the VM's own independent execution
    /// semantics, on the identical bytes, without a verified token.
    fn run_raw_semcode_with_args(
        bytes: &[u8],
        entry: &str,
        args: Vec<Value>,
    ) -> Result<Value, RuntimeError> {
        let program = parse_semcode(bytes).expect("parse");
        let mut vm = VM {
            functions: program.functions,
            callstack: Vec::new(),
            config: ExecutionConfig::for_context(ExecutionContext::VerifiedLocal),
            effect_calls: 0,
            steps: 0,
            calls: 0,
            symbols: program.runtime_symbols,
            prng_state: 0,
            peak_frames: 0,
            arg_governor: None,
        };
        push_frame(&mut vm, entry, args, None)?;
        let mut host = UnavailableVmHost;
        let mut observation = HelloObservationRuntime::discard();
        exec_loop(&mut vm, &mut host, &mut observation)
    }

    /// A5.1: missing key + valid initialized default register -> exact
    /// default value.
    #[test]
    fn map_get_missing_key_returns_initialized_default_register_value() {
        let bytes = build_map_get_test_program(vec![
            IrInstr::MapEmpty { dst: 0 },
            IrInstr::LoadI32 { dst: 1, val: 1 },
            IrInstr::LoadI32 { dst: 2, val: 10 },
            IrInstr::MapSet {
                dst: 0,
                map: 0,
                key: 1,
                val: 2,
            },
            IrInstr::LoadI32 { dst: 3, val: 2 }, // requested key (absent: map only has key 1)
            IrInstr::LoadI32 { dst: 4, val: 999 }, // initialized default
            IrInstr::MapGet {
                dst: 5,
                map: 0,
                key: 3,
                default_val: 4,
            },
            IrInstr::Ret { src: Some(5) },
        ]);
        let res = run_map_get_test_program(&bytes).expect("run");
        assert_eq!(res, Value::I32(999));
    }

    /// A5.2 (the core #1771 regression): missing key + a `default_reg` that
    /// is numerically in-budget but physically absent from the frame must
    /// propagate `get_reg`'s own read error, not fabricate `Value::Unit`.
    ///
    /// Confirmed RED against the pre-fix `unwrap_or(Value::Unit)` swallow
    /// (returned `Ok(Value::Unit)` instead of this error) before the
    /// production fix in this same PR was applied.
    #[test]
    fn map_get_missing_key_with_physically_absent_default_register_propagates_error() {
        let bytes = build_map_get_test_program(vec![
            IrInstr::MapEmpty { dst: 0 },
            IrInstr::LoadI32 { dst: 1, val: 1 },
            IrInstr::LoadI32 { dst: 2, val: 10 },
            IrInstr::MapSet {
                dst: 0,
                map: 0,
                key: 1,
                val: 2,
            },
            IrInstr::LoadI32 { dst: 3, val: 2 }, // requested key (absent)
            IrInstr::MapGet {
                dst: 5,
                map: 0,
                key: 3,
                default_val: 100, // never written anywhere in this program
            },
            IrInstr::Ret { src: Some(5) },
        ]);
        // #1756 (FA-07-016): an unwritten `default_reg` is now rejected by
        // canonical verification itself (conservative - key presence is
        // never statically proven), so this program's #1771 runtime-
        // laziness claim is exercised via the raw/unverified path instead.
        let err = run_raw_semcode_with_args(&bytes, "main", Vec::new())
            .expect_err("must propagate the read error");
        assert_eq!(
            err,
            RuntimeError::BadFormat("read invalid reg r100".to_string())
        );
    }

    /// A5.3: present key + physically absent default register -> the map
    /// value is returned and `default_reg` is never observed (laziness
    /// boundary case).
    #[test]
    fn map_get_present_key_ignores_physically_absent_default_register() {
        let bytes = build_map_get_test_program(vec![
            IrInstr::MapEmpty { dst: 0 },
            IrInstr::LoadI32 { dst: 1, val: 1 },
            IrInstr::LoadI32 { dst: 2, val: 10 },
            IrInstr::MapSet {
                dst: 0,
                map: 0,
                key: 1,
                val: 2,
            },
            IrInstr::LoadI32 { dst: 3, val: 1 }, // requested key (present)
            IrInstr::MapGet {
                dst: 5,
                map: 0,
                key: 3,
                default_val: 100, // never written; must not be read
            },
            IrInstr::Ret { src: Some(5) },
        ]);
        // #1756 (FA-07-016): see the doc comment on
        // `run_raw_semcode_with_args` - the verifier's conservative MAP_GET
        // rule now rejects this program regardless of the present-key
        // runtime path, so #1771's laziness claim is exercised raw.
        let res = run_raw_semcode_with_args(&bytes, "main", Vec::new()).expect("run");
        assert_eq!(res, Value::I32(10));
    }

    /// A5.4: present key + valid default register -> the map value still
    /// wins over the default.
    #[test]
    fn map_get_present_key_prefers_map_value_over_valid_default() {
        let bytes = build_map_get_test_program(vec![
            IrInstr::MapEmpty { dst: 0 },
            IrInstr::LoadI32 { dst: 1, val: 1 },
            IrInstr::LoadI32 { dst: 2, val: 10 },
            IrInstr::MapSet {
                dst: 0,
                map: 0,
                key: 1,
                val: 2,
            },
            IrInstr::LoadI32 { dst: 3, val: 1 }, // requested key (present)
            IrInstr::LoadI32 { dst: 4, val: 999 }, // valid default, must be ignored
            IrInstr::MapGet {
                dst: 5,
                map: 0,
                key: 3,
                default_val: 4,
            },
            IrInstr::Ret { src: Some(5) },
        ]);
        let res = run_map_get_test_program(&bytes).expect("run");
        assert_eq!(res, Value::I32(10));
    }

    /// A5.5: the default register genuinely, explicitly holds `Value::Unit`
    /// (written by a real call to a function that returns unit) -> the
    /// missing-key result is a legitimate `Unit`, proving `Unit` itself is
    /// never rejected -- only a *fabricated* `Unit` (from a swallowed read
    /// error) is forbidden.
    #[test]
    fn map_get_missing_key_with_explicit_unit_default_returns_legitimate_unit() {
        let bytes = build_map_get_test_program(vec![
            IrInstr::MapEmpty { dst: 0 },
            IrInstr::LoadI32 { dst: 1, val: 1 },
            IrInstr::LoadI32 { dst: 2, val: 10 },
            IrInstr::MapSet {
                dst: 0,
                map: 0,
                key: 1,
                val: 2,
            },
            IrInstr::LoadI32 { dst: 3, val: 2 }, // requested key (absent)
            IrInstr::Call {
                dst: Some(4),
                name: "helper".to_string(),
                args: vec![],
            }, // r4 = Value::Unit, via a real RET-with-no-src write
            IrInstr::MapGet {
                dst: 5,
                map: 0,
                key: 3,
                default_val: 4,
            },
            IrInstr::Ret { src: Some(5) },
        ]);
        let res = run_map_get_test_program(&bytes).expect("run");
        assert_eq!(res, Value::Unit);
    }

    /// B5 layout evidence: `RegisterSlot` has the same layout as the stdlib
    /// `Option<Value>` alternative would have. This locks in the *relative*
    /// comparison the representation decision was based on; it does not by
    /// itself bound `Value`'s own size (a Rust layout detail of the
    /// compiler/target, not a semantic contract this test should gate) --
    /// the concrete `size_of::<Value>() == size_of::<Option<Value>>() ==
    /// size_of::<RegisterSlot>() == 80` measurement is recorded as PR
    /// evidence instead.
    #[test]
    fn register_slot_layout_matches_option_value() {
        assert_eq!(
            std::mem::size_of::<RegisterSlot>(),
            std::mem::size_of::<Option<Value>>(),
            "RegisterSlot must not cost more than the stdlib Option<Value> alternative"
        );
    }

    // --- #1770 (FA-09-002, umbrella #1617) regression matrix ---------------
    //
    // `push_frame` used to materialize at least 16 register slots with
    // `Value::Unit` regardless of arguments, and `write_reg` filled any gap
    // created by a high-register write the same way. That made "physical
    // slot exists" and "a Semantic value was actually defined here"
    // indistinguishable: an entirely undefined register read back as a
    // plausible `Unit` instead of failing. Built with `emit_ir_to_semcode`
    // directly for the same reason as #1771's tests: precise control over
    // exactly which registers are written, independent of what the
    // source-level compiler happens to allocate.

    fn build_register_init_test_program(functions: Vec<IrFunction>) -> Vec<u8> {
        emit_ir_to_semcode(&functions, false).expect("emit register-init test program")
    }

    // #1773 (FA-09-005): `params` must match what each call site below
    // actually invokes this function with - the new canonical-signature
    // contract is enforced before `push_frame`, so a declared arity that
    // disagreed with the real call would reject before ever reaching the
    // register-initialization behavior these #1770 tests exist to probe.
    fn ret_only_function(
        name: &str,
        src: Option<u16>,
        params: Vec<CallableValueFamily>,
    ) -> IrFunction {
        IrFunction {
            name: name.to_string(),
            instrs: vec![IrInstr::Ret { src }],
            ownership_events: Vec::new(),
            params,
        }
    }

    /// A `CALL`/`CLOSURE_CALL` without a destination (`has_dst = 0`) does not
    /// write its encoded `dst` field. The SHF-P2 / E1 backward liveness must
    /// not treat that field as a definition: otherwise a register that is
    /// still live across the call (here `r0`, read again after the call) is
    /// judged dead at its last use before the call and cleared, and the
    /// verified program fails at run time with "read uninitialized reg r0".
    /// The verifier models the flag correctly and admits the program; the
    /// VM must run it to completion.
    #[test]
    fn call_without_destination_does_not_kill_a_live_register() {
        let bytes = build_register_init_test_program(vec![
            ret_only_function("helper", None, vec![]),
            IrFunction {
                name: "main".to_string(),
                instrs: vec![
                    IrInstr::LoadBool { dst: 0, val: true },
                    IrInstr::Assert {
                        cond: 0,
                        origin: sm_ir::AssertOrigin::Synthetic,
                    },
                    IrInstr::Call {
                        dst: None,
                        name: "helper".to_string(),
                        args: vec![],
                    },
                    IrInstr::Assert {
                        cond: 0,
                        origin: sm_ir::AssertOrigin::Synthetic,
                    },
                    IrInstr::Ret { src: None },
                ],
                ownership_events: Vec::new(),
                params: vec![],
            },
        ]);
        verify_semcode_token(&bytes).expect("the verifier admits: r0 is defined on every path");
        run_semcode_with_entry_and_config(
            &bytes,
            "main",
            ExecutionConfig::for_context(ExecutionContext::VerifiedLocal),
        )
        .expect("a CALL without a destination must not clear a live register");
    }

    /// The same as `call_without_destination_does_not_kill_a_live_register`
    /// for `CLOSURE_CALL`, whose `has_dst = 0` form also leaves `dst` unwritten.
    #[test]
    fn closure_call_without_destination_does_not_kill_a_live_register() {
        let bytes = build_register_init_test_program(vec![
            ret_only_function("closure_target", None, vec![CallableValueFamily::I32]),
            IrFunction {
                name: "main".to_string(),
                instrs: vec![
                    IrInstr::LoadBool { dst: 0, val: true },
                    IrInstr::LoadI32 { dst: 3, val: 5 },
                    IrInstr::MakeClosure {
                        dst: 1,
                        name: "closure_target".to_string(),
                        captures: vec![],
                    },
                    IrInstr::Assert {
                        cond: 0,
                        origin: sm_ir::AssertOrigin::Synthetic,
                    },
                    IrInstr::ClosureCall {
                        dst: None,
                        closure: 1,
                        arg: 3,
                    },
                    IrInstr::Assert {
                        cond: 0,
                        origin: sm_ir::AssertOrigin::Synthetic,
                    },
                    IrInstr::Ret { src: None },
                ],
                ownership_events: Vec::new(),
                params: vec![],
            },
        ]);
        verify_semcode_token(&bytes).expect("the verifier admits: r0 is defined on every path");
        run_semcode_with_entry_and_config(
            &bytes,
            "main",
            ExecutionConfig::for_context(ExecutionContext::VerifiedLocal),
        )
        .expect("a CLOSURE_CALL without a destination must not clear a live register");
    }

    /// A builtin `CALL` without a destination returns to the same frame (no
    /// frame push), so the post-instruction dead-operand clearing runs right
    /// after it; it must not clear a register that is still live.
    #[test]
    fn builtin_call_without_destination_does_not_kill_a_live_register() {
        let bytes = build_register_init_test_program(vec![IrFunction {
            name: "main".to_string(),
            instrs: vec![
                IrInstr::LoadBool { dst: 0, val: true },
                IrInstr::Assert {
                    cond: 0,
                    origin: sm_ir::AssertOrigin::Synthetic,
                },
                IrInstr::Call {
                    dst: None,
                    name: "bytes_empty".to_string(),
                    args: vec![],
                },
                IrInstr::Assert {
                    cond: 0,
                    origin: sm_ir::AssertOrigin::Synthetic,
                },
                IrInstr::Ret { src: None },
            ],
            ownership_events: Vec::new(),
            params: vec![],
        }]);
        verify_semcode_token(&bytes).expect("the verifier admits: r0 is defined on every path");
        run_semcode_with_entry_and_config(
            &bytes,
            "main",
            ExecutionConfig::for_context(ExecutionContext::VerifiedLocal),
        )
        .expect("a builtin CALL without a destination must not clear a live register");
    }

    /// Control: only the destination flag decides whether a call defines its
    /// `dst`; a call with a destination is still a definition for liveness.
    #[test]
    fn call_defines_its_destination_only_when_the_flag_is_set() {
        let call = |writes_dst| InstrOperands {
            pc: 0,
            opcode: Some(Opcode::Call),
            u16s: vec![4, 0, 1, 7],
            writes_dst,
        };
        for op in [Opcode::Call, Opcode::ClosureCall] {
            assert_eq!(operand_defs_uses(op, &call(true)).0, Some(4));
            assert_eq!(operand_defs_uses(op, &call(false)).0, None);
        }
        assert_eq!(operand_defs_uses(Opcode::Call, &call(false)).1, vec![7]);
    }

    /// B12.1 + B13 cross-layer defense, updated for #1756 (FA-07-016): a
    /// zero-arg entry reading `r0` with no preceding definition is now
    /// rejected by the verifier itself (`prove_definite_register_assignment`
    /// proves `ENTRY_DEFS` is empty for a zero-parameter signature, so `r0`
    /// is never definitely defined). The canonical verified route therefore
    /// never reaches the VM for this artifact at all - but the VM's own
    /// independent defense (#1770's `RegisterSlot::Uninitialized`) must
    /// still catch the identical malformed bytes if some other, unverified
    /// path reaches them, which the second half of this test proves via the
    /// raw/unverified execution route that intentionally bypasses
    /// `sm-verify` admission.
    #[test]
    fn frame_reads_zero_arg_entry_register_as_uninitialized_error() {
        let bytes =
            build_register_init_test_program(vec![ret_only_function("main", Some(0), vec![])]);
        let report = verify_semcode_token(&bytes)
            .expect_err("verifier must now reject the undefined r0 read (#1756)");
        assert_eq!(
            report.diagnostics[0].code,
            sm_verify::VerificationCode::UndefinedRegisterRead
        );

        let err = run_semcode_with_entry_and_config(
            &bytes,
            "main",
            ExecutionConfig::for_context(ExecutionContext::VerifiedLocal),
        )
        .expect_err("VM must independently reject the undefined read on the raw/unverified path");
        assert_eq!(
            err,
            RuntimeError::BadFormat("read uninitialized reg r0".to_string())
        );
    }

    /// B12.2, updated for #1756 (FA-07-016): a write to a high register must
    /// not materialize the gap below it as legitimate values. The verifier
    /// now proves this statically too (r50 is read but never written on any
    /// path reaching the `RET`, so it is never definitely defined), so the
    /// canonical verified route rejects before the VM ever runs; the VM's
    /// own independent defense against the identical bytes is proven
    /// separately via the raw/unverified execution route.
    #[test]
    fn write_high_register_then_read_gap_is_uninitialized_error() {
        let bytes = build_register_init_test_program(vec![IrFunction {
            name: "main".to_string(),
            instrs: vec![
                IrInstr::LoadI32 { dst: 100, val: 1 },
                IrInstr::Ret { src: Some(50) },
            ],
            ownership_events: Vec::new(),
            params: Vec::new(),
        }]);
        let report = verify_semcode_token(&bytes)
            .expect_err("verifier must now reject the undefined r50 read (#1756)");
        assert_eq!(
            report.diagnostics[0].code,
            sm_verify::VerificationCode::UndefinedRegisterRead
        );

        let err = run_semcode_with_entry_and_config(
            &bytes,
            "main",
            ExecutionConfig::for_context(ExecutionContext::VerifiedLocal),
        )
        .expect_err("gap register must remain uninitialized on the raw/unverified path");
        assert_eq!(
            err,
            RuntimeError::BadFormat("read uninitialized reg r50".to_string())
        );
    }

    /// B12.3 + B12.9: `Value::Unit` remains an ordinary, readable value once
    /// genuinely written -- including via a real `CALL` whose callee
    /// returns unit (`Ret { src: None }`), proving the call's destination
    /// register becomes explicitly initialized rather than only
    /// incidentally holding `Unit` by virtue of unwritten storage.
    #[test]
    fn explicit_unit_write_then_read_succeeds_and_call_result_is_initialized() {
        let bytes = build_register_init_test_program(vec![
            ret_only_function("helper", None, vec![]),
            IrFunction {
                name: "main".to_string(),
                instrs: vec![
                    IrInstr::Call {
                        dst: Some(5),
                        name: "helper".to_string(),
                        args: vec![],
                    },
                    IrInstr::Ret { src: Some(5) },
                ],
                ownership_events: Vec::new(),
                params: Vec::new(),
            },
        ]);
        let token = verify_semcode_token(&bytes).expect("verify");
        let entry = token.require_entry("main").expect("entry");
        let res = run_verified_function_semcode_with_args(&entry, vec![]).expect("run");
        assert_eq!(res, Value::Unit);
    }

    /// B12.4 + B12.5 (single-argument half), updated for #1756 (FA-07-016):
    /// exactly one supplied argument defines `r0`; a sibling register that
    /// was never supplied and never written must remain uninitialized, not
    /// "magically" defined. `read_r1`'s canonical signature declares one
    /// parameter (`ENTRY_DEFS = {r0}`), yet its body reads `r1` - the
    /// verifier now proves that read undefined and rejects the whole
    /// artifact containing it (verification is per-artifact, not
    /// per-function), so the "sibling register" half of this claim can no
    /// longer share one verified token with the well-formed half; it is
    /// proven on its own via the raw/unverified execution path instead,
    /// preserving the VM's own independent defense.
    #[test]
    fn single_argument_initializes_only_r0() {
        let good_bytes = build_register_init_test_program(vec![
            ret_only_function("main", None, vec![]),
            ret_only_function("read_r0", Some(0), vec![CallableValueFamily::I32]),
        ]);
        let token = verify_semcode_token(&good_bytes).expect("verify");
        let entry_r0 = token.require_entry("read_r0").expect("entry read_r0");
        let ok = run_verified_function_semcode_with_args(&entry_r0, vec![Value::I32(42)])
            .expect("supplied arg register must be defined");
        assert_eq!(ok, Value::I32(42));

        let bad_bytes = build_register_init_test_program(vec![ret_only_function(
            "read_r1",
            Some(1),
            vec![CallableValueFamily::I32],
        )]);
        let report = verify_semcode_token(&bad_bytes)
            .expect_err("verifier must now reject the undefined r1 read (#1756)");
        assert_eq!(
            report.diagnostics[0].code,
            sm_verify::VerificationCode::UndefinedRegisterRead
        );
        // #1756: `run_semcode_with_entry_and_config` always supplies zero
        // args (see its own doc comment on why that's safe for #1773's
        // fused `push_frame` arity check), which would reject on argc
        // mismatch before ever reaching the register read this test needs
        // to observe. `run_raw_semcode_with_args` bypasses only
        // verification, not argument supply, so the real one-argument call
        // shape is preserved.
        let err = run_raw_semcode_with_args(&bad_bytes, "read_r1", vec![Value::I32(42)])
            .expect_err("unsupplied sibling register must not be magically defined");
        assert_eq!(
            err,
            RuntimeError::BadFormat("read uninitialized reg r1".to_string())
        );
    }

    /// B12.5 (multiple-arguments half), updated for #1756 (FA-07-016):
    /// exactly the supplied registers are initialized -- not one more.
    /// `read_r2`'s canonical signature declares two parameters
    /// (`ENTRY_DEFS = {r0, r1}`), yet its body reads `r2` - the verifier now
    /// proves that read undefined and rejects the whole artifact containing
    /// it, so (as in `single_argument_initializes_only_r0` above) the two
    /// halves of this claim can no longer share one verified artifact; the
    /// "past the supplied count" half is proven via the raw/unverified path.
    #[test]
    fn multiple_arguments_initialize_exactly_supplied_registers() {
        let args = vec![Value::I32(1), Value::I32(2)];

        let good_bytes = build_register_init_test_program(vec![
            ret_only_function("main", None, vec![]),
            ret_only_function(
                "read_r1",
                Some(1),
                vec![CallableValueFamily::I32, CallableValueFamily::I32],
            ),
        ]);
        let token = verify_semcode_token(&good_bytes).expect("verify");
        let entry_r1 = token.require_entry("read_r1").expect("entry read_r1");
        let ok = run_verified_function_semcode_with_args(&entry_r1, args.clone())
            .expect("second supplied arg register must be defined");
        assert_eq!(ok, Value::I32(2));

        let bad_bytes = build_register_init_test_program(vec![ret_only_function(
            "read_r2",
            Some(2),
            vec![CallableValueFamily::I32, CallableValueFamily::I32],
        )]);
        let report = verify_semcode_token(&bad_bytes)
            .expect_err("verifier must now reject the undefined r2 read (#1756)");
        assert_eq!(
            report.diagnostics[0].code,
            sm_verify::VerificationCode::UndefinedRegisterRead
        );
        let err = run_raw_semcode_with_args(&bad_bytes, "read_r2", args)
            .expect_err("register past the supplied argument count must be uninitialized");
        assert_eq!(
            err,
            RuntimeError::BadFormat("read uninitialized reg r2".to_string())
        );
    }

    /// B12.10, updated for #1756 (FA-07-016): a `CALL` with no destination
    /// operand must define no register at all -- not even incidentally. The
    /// verifier now proves this too (`r7` is read but nothing on any path
    /// writes it, since the no-dst `CALL` correctly defines nothing), so the
    /// canonical route rejects before the VM runs; the VM's own defense
    /// against the identical bytes is proven via the raw/unverified path.
    #[test]
    fn call_without_destination_creates_no_register_definition() {
        let bytes = build_register_init_test_program(vec![
            ret_only_function("helper", None, vec![]),
            IrFunction {
                name: "main".to_string(),
                instrs: vec![
                    IrInstr::Call {
                        dst: None,
                        name: "helper".to_string(),
                        args: vec![],
                    },
                    IrInstr::Ret { src: Some(7) },
                ],
                ownership_events: Vec::new(),
                params: Vec::new(),
            },
        ]);
        let report = verify_semcode_token(&bytes)
            .expect_err("verifier must now reject the undefined r7 read (#1756)");
        assert_eq!(
            report.diagnostics[0].code,
            sm_verify::VerificationCode::UndefinedRegisterRead
        );

        let err = run_semcode_with_entry_and_config(
            &bytes,
            "main",
            ExecutionConfig::for_context(ExecutionContext::VerifiedLocal),
        )
        .expect_err("no-dst call must not define r7, proven on the raw/unverified path");
        assert_eq!(
            err,
            RuntimeError::BadFormat("read uninitialized reg r7".to_string())
        );
    }

    /// B12.11: a `ClosureCall`'s result register is initialized the same
    /// way a plain `CALL`'s is.
    #[test]
    fn closure_call_result_initialization_preserved() {
        let bytes = build_register_init_test_program(vec![
            // #1773 (FA-09-005): ClosureCall now validates too (see the
            // updated doc comment on `validate_call_arguments`) - this
            // closure has zero captures, so its real invocation passes
            // exactly one argument (the closure's own parameter).
            ret_only_function("closure_target", Some(0), vec![CallableValueFamily::I32]),
            IrFunction {
                name: "main".to_string(),
                instrs: vec![
                    IrInstr::LoadI32 { dst: 0, val: 77 },
                    IrInstr::MakeClosure {
                        dst: 1,
                        name: "closure_target".to_string(),
                        captures: vec![],
                    },
                    IrInstr::ClosureCall {
                        dst: Some(2),
                        closure: 1,
                        arg: 0,
                    },
                    IrInstr::Ret { src: Some(2) },
                ],
                ownership_events: Vec::new(),
                params: Vec::new(),
            },
        ]);
        let token = verify_semcode_token(&bytes).expect("verify");
        let entry = token.require_entry("main").expect("entry");
        let res = run_verified_function_semcode_with_args(&entry, vec![]).expect("run");
        assert_eq!(res, Value::I32(77));
    }

    // --- #1773 (FA-09-005, umbrella #1617) regression matrix ---------------
    //
    // `sm-verify` can only prove argument COUNT statically (registers are
    // untyped storage - see the #1773 architecture checkpoint on issue
    // #1773). Runtime FAMILY enforcement is uniquely `validate_call_
    // arguments`'s responsibility, checked immediately before `push_frame`
    // for both the public invocation helper and internal `Opcode::Call` -
    // these promote the original architecture-checkpoint RED reproductions
    // to permanent coverage for that half of the contract.

    /// Public invocation: a family mismatch (Bool supplied where the
    /// canonical signature declares I32) must be rejected before the frame
    /// is even pushed - not merely "the body traps on the wrong value".
    #[test]
    fn public_invocation_rejects_argument_family_mismatch() {
        let bytes = build_register_init_test_program(vec![ret_only_function(
            "main",
            Some(0),
            vec![CallableValueFamily::I32],
        )]);
        let token = verify_semcode_token(&bytes).expect("verify");
        let entry = token.require_entry("main").expect("entry");
        let err = run_verified_function_semcode_with_args(&entry, vec![Value::Bool(true)])
            .expect_err("family mismatch must be rejected");
        assert!(matches!(err, RuntimeError::TypeMismatchRuntime(_)));
    }

    /// Public invocation: the family check applies even to a parameter the
    /// callee's body never reads - no body instruction should be needed to
    /// expose the mismatch (mirrors #1770's "unused parameter register
    /// storage must not fabricate a value" invariant, one layer up).
    #[test]
    fn public_invocation_rejects_family_mismatch_in_unused_parameter() {
        let bytes = build_register_init_test_program(vec![ret_only_function(
            "main",
            None, // body never reads r0
            vec![CallableValueFamily::I32],
        )]);
        let token = verify_semcode_token(&bytes).expect("verify");
        let entry = token.require_entry("main").expect("entry");
        let err = run_verified_function_semcode_with_args(&entry, vec![Value::Text("x".into())])
            .expect_err("family mismatch in an unused parameter must still be rejected");
        assert!(matches!(err, RuntimeError::TypeMismatchRuntime(_)));
    }

    /// Internal `Opcode::Call`: the exact same family enforcement applies
    /// to a call made from inside another function's body, not just the
    /// public entry point - proving the single shared validator, not two
    /// independently-maintained checks.
    #[test]
    fn internal_call_rejects_argument_family_mismatch() {
        let bytes = build_register_init_test_program(vec![
            ret_only_function("callee", Some(0), vec![CallableValueFamily::I32]),
            IrFunction {
                name: "main".to_string(),
                instrs: vec![
                    IrInstr::LoadBool { dst: 0, val: true },
                    IrInstr::Call {
                        dst: Some(1),
                        name: "callee".to_string(),
                        args: vec![0],
                    },
                    IrInstr::Ret { src: Some(1) },
                ],
                ownership_events: Vec::new(),
                params: Vec::new(),
            },
        ]);
        let token = verify_semcode_token(&bytes).expect("verify");
        let entry = token.require_entry("main").expect("entry");
        let err = run_verified_function_semcode_with_args(&entry, vec![])
            .expect_err("internal call family mismatch must be rejected");
        assert!(matches!(err, RuntimeError::TypeMismatchRuntime(_)));
    }

    /// Internal `Opcode::Call`: multiple call sites to the same two-
    /// parameter callee, each with correct argc/family, must all succeed -
    /// the validator is not a one-shot/first-call-only check.
    #[test]
    fn internal_call_accepts_multiple_correct_call_sites_to_same_callee() {
        let bytes = build_register_init_test_program(vec![
            IrFunction {
                name: "add".to_string(),
                instrs: vec![
                    IrInstr::AddI32 {
                        dst: 2,
                        lhs: 0,
                        rhs: 1,
                    },
                    IrInstr::Ret { src: Some(2) },
                ],
                ownership_events: Vec::new(),
                params: vec![CallableValueFamily::I32, CallableValueFamily::I32],
            },
            IrFunction {
                name: "main".to_string(),
                instrs: vec![
                    IrInstr::LoadI32 { dst: 0, val: 1 },
                    IrInstr::LoadI32 { dst: 1, val: 2 },
                    IrInstr::Call {
                        dst: Some(2),
                        name: "add".to_string(),
                        args: vec![0, 1],
                    },
                    IrInstr::LoadI32 { dst: 3, val: 10 },
                    IrInstr::LoadI32 { dst: 4, val: 20 },
                    IrInstr::Call {
                        dst: Some(5),
                        name: "add".to_string(),
                        args: vec![3, 4],
                    },
                    IrInstr::AddI32 {
                        dst: 6,
                        lhs: 2,
                        rhs: 5,
                    },
                    IrInstr::Ret { src: Some(6) },
                ],
                ownership_events: Vec::new(),
                params: Vec::new(),
            },
        ]);
        let token = verify_semcode_token(&bytes).expect("verify");
        let entry = token.require_entry("main").expect("entry");
        let res = run_verified_function_semcode_with_args(&entry, vec![]).expect("run");
        assert_eq!(res, Value::I32(33)); // (1+2) + (10+20)
    }

    /// Internal `Opcode::Call`: a self-recursive callee's own declared
    /// signature is enforced identically on every recursive call, not only
    /// the initial (non-recursive) entry.
    #[test]
    fn internal_call_enforces_signature_across_recursive_calls() {
        let bytes = build_register_init_test_program(vec![IrFunction {
            name: "count_down".to_string(),
            instrs: vec![
                IrInstr::LoadI32 { dst: 1, val: 0 },
                IrInstr::CmpEq {
                    dst: 2,
                    lhs: 0,
                    rhs: 1,
                },
                IrInstr::JmpIf {
                    cond: 2,
                    label: "base_case".to_string(),
                },
                IrInstr::LoadI32 { dst: 3, val: 1 },
                IrInstr::SubI32 {
                    dst: 4,
                    lhs: 0,
                    rhs: 3,
                },
                IrInstr::Call {
                    dst: Some(5),
                    name: "count_down".to_string(),
                    args: vec![4],
                },
                IrInstr::Ret { src: Some(5) },
                IrInstr::Label {
                    name: "base_case".to_string(),
                },
                IrInstr::Ret { src: Some(0) },
            ],
            ownership_events: Vec::new(),
            params: vec![CallableValueFamily::I32],
        }]);
        let token = verify_semcode_token(&bytes).expect("verify");
        let entry = token.require_entry("count_down").expect("entry");
        let res =
            run_verified_function_semcode_with_args(&entry, vec![Value::I32(3)]).expect("run");
        assert_eq!(res, Value::I32(0));
    }

    /// Builtin-precedence preservation (#1817, re-asserted for #1773): a
    /// call to a name that resolves to a known internal function must still
    /// win over a same-named builtin, unaffected by the new arity/family
    /// validator sitting in front of that same `push_frame` call.
    #[test]
    fn internal_call_precedence_over_builtin_unaffected_by_signature_validation() {
        let bytes = build_register_init_test_program(vec![
            ret_only_function("sqrt", Some(0), vec![CallableValueFamily::I32]),
            IrFunction {
                name: "main".to_string(),
                instrs: vec![
                    IrInstr::LoadI32 { dst: 0, val: 777 },
                    IrInstr::Call {
                        dst: Some(1),
                        name: "sqrt".to_string(),
                        args: vec![0],
                    },
                    IrInstr::Ret { src: Some(1) },
                ],
                ownership_events: Vec::new(),
                params: Vec::new(),
            },
        ]);
        let token = verify_semcode_token(&bytes).expect("verify");
        let entry = token.require_entry("main").expect("entry");
        let res = run_verified_function_semcode_with_args(&entry, vec![]).expect("run");
        assert_eq!(
            res,
            Value::I32(777),
            "internal 'sqrt' must win over the builtin, and its I32 signature must validate \
             cleanly against the I32 arg it is actually called with"
        );
    }

    /// Codex review finding on this PR: `Opcode::ClosureCall` calls
    /// `push_frame` the same way `Opcode::Call` does, and was left
    /// unvalidated by an earlier revision of this fix. A structurally
    /// valid, verifier-admitted artifact could `MAKE_CLOSURE` a target
    /// whose real signature disagrees with what the closure supplies
    /// (captures + the closure's own parameter) and still enter its frame.
    /// Fixed by fusing `validate_call_arguments` directly into
    /// `push_frame`, the one function every real call path - `Call`,
    /// `ClosureCall`, and every verified entry route - already funnels
    /// through.
    #[test]
    fn closure_call_rejects_argument_family_mismatch() {
        let bytes = build_register_init_test_program(vec![
            ret_only_function("closure_target", Some(0), vec![CallableValueFamily::I32]),
            IrFunction {
                name: "main".to_string(),
                instrs: vec![
                    IrInstr::LoadBool { dst: 0, val: true },
                    IrInstr::MakeClosure {
                        dst: 1,
                        name: "closure_target".to_string(),
                        captures: vec![],
                    },
                    IrInstr::ClosureCall {
                        dst: Some(2),
                        closure: 1,
                        arg: 0,
                    },
                    IrInstr::Ret { src: Some(2) },
                ],
                ownership_events: Vec::new(),
                params: Vec::new(),
            },
        ]);
        let token = verify_semcode_token(&bytes).expect("verify");
        let entry = token.require_entry("main").expect("entry");
        let err = run_verified_function_semcode_with_args(&entry, vec![])
            .expect_err("closure call family mismatch must be rejected");
        assert!(matches!(err, RuntimeError::TypeMismatchRuntime(_)));
    }

    /// Codex review finding on this PR: an earlier revision validated only
    /// the argument-taking public helper
    /// (`run_verified_function_semcode_with_args_and_config`) and internal
    /// `Opcode::Call`, leaving every other verified entry route (which
    /// always passes zero args to `push_frame`) unvalidated - a
    /// parameterized function invoked through one of those routes with a
    /// required-but-unused parameter would succeed with no argument at all.
    /// `run_verified_entry_semcode_with_config` is representative of the
    /// whole family (the PROMETHEUS/application host routes share the same
    /// `push_frame` call shape).
    #[test]
    fn verified_entry_route_rejects_zero_args_for_parameterized_function() {
        let bytes = build_register_init_test_program(vec![ret_only_function(
            "main",
            None, // body never reads the unsupplied parameter
            vec![CallableValueFamily::I32],
        )]);
        let token = verify_semcode_token(&bytes).expect("verify");
        let entry = token.require_entry("main").expect("entry");
        let err = run_verified_entry_semcode_with_config(
            &entry,
            ExecutionConfig::for_context(ExecutionContext::VerifiedLocal),
        )
        .expect_err("a required parameter must be rejected, not silently supplied zero args");
        assert!(matches!(err, RuntimeError::TypeMismatchRuntime(_)));
    }

    // --- #1772 (FA-09-004, umbrella #1617) regression matrix ---------------
    //
    // `run_verified_function_semcode_with_args[_and_config]` used to accept
    // an independent `func_name: &str` alongside the entry-bound token,
    // letting a token resolved for "a_fn" execute an unrelated "b_fn" from
    // the same verified artifact. Confirmed RED against pre-fix code before
    // this fix (a temporary probe -- since removed, as its call shape no
    // longer compiles -- called `run_verified_function_semcode_with_args
    // (&entry_a, "b_fn", vec![])` and observed `Ok(Value::I32(222))`,
    // proving b_fn's body genuinely executed). `func_name` is now removed
    // entirely: the execution target is always `token.entry()`, making the
    // divergence structurally impossible to express, not merely rejected
    // at runtime.

    fn build_ab_sentinel_program() -> Vec<u8> {
        emit_ir_to_semcode(
            &[
                IrFunction {
                    name: "a_fn".to_string(),
                    instrs: vec![
                        IrInstr::LoadI32 { dst: 0, val: 111 },
                        IrInstr::Ret { src: Some(0) },
                    ],
                    ownership_events: Vec::new(),
                    params: Vec::new(),
                },
                IrFunction {
                    name: "b_fn".to_string(),
                    instrs: vec![
                        IrInstr::LoadI32 { dst: 0, val: 222 },
                        IrInstr::Ret { src: Some(0) },
                    ],
                    ownership_events: Vec::new(),
                    params: Vec::new(),
                },
            ],
            false,
        )
        .expect("emit")
    }

    /// Item 1: token(A) + request A -> A executes.
    #[test]
    fn entry_token_a_executes_a() {
        let bytes = build_ab_sentinel_program();
        let token = verify_semcode_token(&bytes).expect("verify");
        let entry_a = token.require_entry("a_fn").expect("entry a_fn");
        let res = run_verified_function_semcode_with_args(&entry_a, vec![]).expect("run");
        assert_eq!(res, Value::I32(111));
    }

    /// Item 2: token(A) + "request B" is no longer expressible at all --
    /// `func_name` does not exist as a parameter on this API. The bug is
    /// eliminated by construction, not by a runtime check.
    #[test]
    fn entry_token_execution_target_is_not_independently_selectable() {
        // This test's existence and the crate's own successful compilation
        // ARE the proof: there is no `func_name` parameter through which a
        // caller holding `entry_a` (bound to "a_fn") could name "b_fn".
        let bytes = build_ab_sentinel_program();
        let token = verify_semcode_token(&bytes).expect("verify");
        let entry_a = token.require_entry("a_fn").expect("entry a_fn");
        let res = run_verified_function_semcode_with_args(&entry_a, vec![]).expect("run");
        assert_eq!(
            res,
            Value::I32(111),
            "the only reachable execution target for entry_a is a_fn"
        );
    }

    /// Item 3: independently resolving token(B) -> B executes normally.
    #[test]
    fn entry_token_b_executes_b() {
        let bytes = build_ab_sentinel_program();
        let token = verify_semcode_token(&bytes).expect("verify");
        let entry_b = token.require_entry("b_fn").expect("entry b_fn");
        let res = run_verified_function_semcode_with_args(&entry_b, vec![]).expect("run");
        assert_eq!(res, Value::I32(222));
    }

    /// Item 4: missing entry still produces the existing `require_entry`
    /// failure, unchanged by this fix.
    #[test]
    fn entry_token_missing_entry_still_fails_at_resolution() {
        let bytes = build_ab_sentinel_program();
        let token = verify_semcode_token(&bytes).expect("verify");
        let err = token.require_entry("c_fn").expect_err("must fail");
        assert!(matches!(
            err,
            sm_verify::EntryResolutionError::MissingEntry { .. }
        ));
    }

    /// Item 5: the config-aware sibling obeys the identical identity rule
    /// (execution target is `token.entry()`, args still delivered).
    #[test]
    fn entry_token_config_aware_sibling_uses_token_entry_and_delivers_args() {
        let bytes = emit_ir_to_semcode(
            &[IrFunction {
                name: "id_fn".to_string(),
                instrs: vec![IrInstr::Ret { src: Some(0) }],
                ownership_events: Vec::new(),
                params: vec![CallableValueFamily::I32],
            }],
            false,
        )
        .expect("emit");
        let token = verify_semcode_token(&bytes).expect("verify");
        let entry = token.require_entry("id_fn").expect("entry id_fn");
        let config = ExecutionConfig::for_context(ExecutionContext::VerifiedLocal);
        let res = run_verified_function_semcode_with_args_and_config(
            &entry,
            vec![Value::I32(99)],
            config,
        )
        .expect("run");
        assert_eq!(
            res,
            Value::I32(99),
            "args must still be delivered to the bound target"
        );
    }

    // Item 6 (args delivered correctly) is covered directly by
    // `entry_token_config_aware_sibling_uses_token_entry_and_delivers_args`
    // above and by the many pre-existing single-argument tests in this
    // module and in `crates/sm-vm/src/lib.rs` (e.g.
    // `test_2_invoke_function_accepting_i32`), all of which pass unchanged
    // after `func_name` was dropped from the call.
    //
    // Item 7 (ordinary canonical verified-entry execution unchanged) is
    // covered by the full existing `vm_runs_*` / `test_N_*` suite (~90
    // tests), which passes unchanged.

    #[test]
    fn verified_run_rejects_invalid_bytecode_before_execution() {
        let src = "fn main() { return; }";
        let mut bytes = compile_program_to_semcode(src).expect("compile");
        // SSF-09 D2-2R1: the hand-counted `8 + 2 + 4 + 4 + 2` had already
        // drifted into the OWN0 section; locate the first opcode through the
        // decoded envelope and prove the rejection is for that opcode.
        let (_, functions) =
            sm_format::semcode_decode::decode_semcode_envelope(&bytes).expect("decode");
        let opcode_pos = functions[0].code_offset + functions[0].instr_start_offset;
        bytes[opcode_pos] = 0xff;
        let err = run_verified_semcode(&bytes).expect_err("must fail");
        let RuntimeError::VerifierRejected(report) = &err else {
            panic!("expected VerifierRejected, got {err:?}");
        };
        assert_eq!(
            report.diagnostics[0].code,
            sm_verify::VerificationCode::UnknownOpcode,
            "{report}"
        );
    }

    #[test]
    fn vm_builtin_print_collects_controlled_text_observation_in_memory() {
        let src = r#"
            fn main() {
                print("Hello, World!");
                return;
            }
        "#;
        let bytes = compile_program_to_semcode(src).expect("compile");
        let events = run_semcode_collecting_hello_observations(&bytes).expect("run");

        assert_eq!(events.len(), 1);
        let event = &events[0];
        assert_eq!(event.operation_kind, "controlled_observation_text");
        assert_eq!(
            event.observation_class,
            HelloObservationClass::ControlledText
        );
        assert_eq!(event.text, "Hello, World!");
        assert_eq!(event.sequence_index, HelloObservationSequenceIndex(0));
    }

    #[test]
    fn vm_builtin_print_assigns_deterministic_sequence_indexes() {
        let src = r#"
            fn main() {
                print("Hello, World!");
                print("Hello, World!");
                return;
            }
        "#;
        let bytes = compile_program_to_semcode(src).expect("compile");
        let events = run_semcode_collecting_hello_observations(&bytes).expect("run");

        assert_eq!(events.len(), 2);
        assert_eq!(events[0].sequence_index, HelloObservationSequenceIndex(0));
        assert_eq!(events[1].sequence_index, HelloObservationSequenceIndex(1));
    }

    // #1762 (FA-08-004): `run_semcode_collecting_hello_observations_with_config`
    // must genuinely enforce the caller-supplied `ExecutionConfig`, not
    // silently fall back to a hardcoded `VerifiedLocal` baseline the
    // no-config wrapper uses. This is the load-bearing property behind
    // `smc-cli` threading one `ExecutionConfig` through admission,
    // execution, and audit provenance: if this function ignored its own
    // `config` parameter, that single-authority fix would be cosmetic.
    #[test]
    fn run_semcode_collecting_hello_observations_with_config_enforces_the_passed_quotas() {
        let src = r#"
            fn main() {
                print("Hello, World!");
                print("Hello, World!");
                return;
            }
        "#;
        let bytes = compile_program_to_semcode(src).expect("compile");

        let baseline = run_semcode_collecting_hello_observations_with_config(
            &bytes,
            ExecutionConfig::for_context(ExecutionContext::VerifiedLocal),
        )
        .expect("canonical VerifiedLocal quotas must admit this small program");
        assert_eq!(baseline.len(), 2);

        let tight_config = ExecutionConfig::new(
            ExecutionContext::VerifiedLocal,
            RuntimeQuotas {
                max_steps: 1,
                ..RuntimeQuotas::verified_local()
            },
        );
        let err = run_semcode_collecting_hello_observations_with_config(&bytes, tight_config)
            .expect_err("the passed-in, drastically tighter max_steps must be enforced");
        assert!(matches!(
            err,
            RuntimeError::QuotaExceeded(QuotaExceeded {
                kind: QuotaKind::Steps,
                ..
            })
        ));
    }

    fn builtin_test_vm() -> VM {
        VM {
            functions: HashMap::new(),
            callstack: Vec::new(),
            config: ExecutionConfig::for_context(ExecutionContext::VerifiedLocal),
            effect_calls: 0,
            steps: 0,
            calls: 0,
            symbols: RuntimeSymbolTable::new(),
            prng_state: 0,
            peak_frames: 0,
            arg_governor: None,
        }
    }

    #[test]
    fn vm_builtin_print_rejects_non_text_values_without_implicit_conversion() {
        let mut vm = builtin_test_vm();
        let (_, mut state) = split_vm(&mut vm);
        let mut observation = HelloObservationRuntime::discard();

        let mut host = UnavailableVmHost;
        let err = try_eval_builtin_call(
            &mut state,
            &mut host,
            &mut observation,
            "print",
            &[Value::I32(10)],
        )
        .expect_err("i32 must fail");
        assert!(matches!(err, RuntimeError::TypeMismatchRuntime(_)));

        let err = try_eval_builtin_call(
            &mut state,
            &mut host,
            &mut observation,
            "print",
            &[Value::Quad(QuadVal::T)],
        )
        .expect_err("quad must fail");
        assert!(matches!(err, RuntimeError::TypeMismatchRuntime(_)));
    }

    #[test]
    fn vm_builtin_print_rejects_host_output_markers_without_observation_leakage() {
        for forbidden in ["stdout", "print", "io.write", "file", "network", "stdin"] {
            let src = format!(
                r#"
                    fn main() {{
                        print("{forbidden}");
                        return;
                    }}
                "#
            );
            let bytes = compile_program_to_semcode(&src).expect("compile");
            let err = run_semcode_collecting_hello_observations(&bytes)
                .expect_err("host-output marker must fail");
            assert!(
                matches!(err, RuntimeError::TypeMismatchRuntime(_)),
                "unexpected error for {forbidden}: {err}"
            );
        }
    }

    fn ownership_tracking_bytes() -> Vec<u8> {
        let src = r#"
            fn pair(flag: bool) -> (i32, bool) = (1, flag);

            fn main() {
                let pair: (i32, bool) = pair(true);
                let (ref left, _): (i32, bool) = pair;
                let _ = left;
                return;
            }
        "#;
        compile_program_to_semcode(src).expect("compile")
    }

    fn helper_borrow_bytes() -> Vec<u8> {
        let src = r#"
            fn helper(pair: (i32, bool)) {
                let (ref left, _): (i32, bool) = pair;
                let _ = left;
                return;
            }

            fn main() {
                return;
            }
        "#;
        compile_program_to_semcode(src).expect("compile")
    }

    fn record_field_borrow_tracking_bytes() -> Vec<u8> {
        let src = r#"
            record DecisionContext {
                camera: quad,
                quality: f64,
            }

            fn main() {
                let ctx: DecisionContext = DecisionContext { camera: T, quality: 0.75 };
                let DecisionContext { camera: ref seen_camera, quality: _ } = ctx;
                let _ = seen_camera;
                return;
            }
        "#;
        compile_program_to_semcode(src).expect("compile")
    }

    fn helper_record_field_borrow_bytes() -> Vec<u8> {
        let src = r#"
            record DecisionContext {
                camera: quad,
                quality: f64,
            }

            fn helper(ctx: DecisionContext) {
                let DecisionContext { camera: ref seen_camera, quality: _ } = ctx;
                let _ = seen_camera;
                return;
            }

            fn main() {
                return;
            }
        "#;
        compile_program_to_semcode(src).expect("compile")
    }

    // #1724 (FA-04-018): lowering now assigns each lexical binding its own
    // `__sm_local_<id>_<source_name>` runtime-local key instead of reusing
    // the raw source spelling, so these ownership-overlap fixtures can no
    // longer find their synthetic root by matching the raw name in the
    // string table. This resolver is fail-closed (0 or >1 matches panics)
    // for the same reason `tests/runtime_ownership_e2e.rs`'s resolver is:
    // silently falling back to "first match" would hide a real ambiguity.
    fn resolve_unique_lowered_local_key(strings: &[String], source_name: &str) -> u32 {
        let matches: Vec<usize> = strings
            .iter()
            .enumerate()
            .filter(|(_, candidate)| is_lowered_local_key_for(candidate, source_name))
            .map(|(index, _)| index)
            .collect();
        match matches.as_slice() {
            [] => panic!(
                "no lowered runtime-local key found for source root '{source_name}' - \
                 looked for '__sm_local_<id>_{source_name}' in the function's string \
                 table {strings:?}"
            ),
            [single] => *single as u32,
            multiple => panic!(
                "ambiguous lowered runtime-local key for source root '{source_name}': \
                 indexes {multiple:?} all match - the test must disambiguate which \
                 binding it means"
            ),
        }
    }

    fn is_lowered_local_key_for(candidate: &str, source_name: &str) -> bool {
        let Some(rest) = candidate.strip_prefix("__sm_local_") else {
            return false;
        };
        let digits_end = rest
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(rest.len());
        if digits_end == 0 {
            return false;
        }
        let Some(after_digits) = rest.get(digits_end..) else {
            return false;
        };
        let Some(spelling) = after_digits.strip_prefix('_') else {
            return false;
        };
        spelling == source_name
    }

    fn adt_payload_write_overlap_bytes(
        borrowed_adt: Option<(u32, u16)>,
        write_adt: Option<(u32, u16)>,
    ) -> Vec<u8> {
        let src = r#"
            fn main() {
                let e: f64 = 0.0;
                let other: f64 = 1.0;
                e += 2.0;
                return;
            }
        "#;
        let bytes = compile_program_to_semcode(src).expect("compile");
        rewrite_adt_main_ownership_section(bytes, borrowed_adt, write_adt)
    }

    /// #1891 Checkpoint W2F: harvests a genuine `StoreVarSite` anchor from
    /// the REAL (pre-rewrite) compiled artifact's own Write event, for reuse
    /// as the anchor of a synthetic Write event the fixtures below
    /// hand-author. `check_write_execution_site` (Checkpoint W2F's own
    /// runtime hook) never requires an anchor's instruction to correspond to
    /// the synthetic path's root/component - that provenance is explicitly
    /// out of scope for both the verifier (Checkpoint W2E) and the runtime
    /// (see `WriteExecutionSite`'s own doc comment) - so any genuine
    /// StoreVar PC in this function satisfies it, not only one tied to a
    /// particular local. Every fixture below reassigns a real local via
    /// compound assignment (`x += ...`), which the current compiler
    /// (#1891 Checkpoints W2A/W2C) always resolves to a genuine
    /// `StoreVarSite` Write event - reusing that real anchor here avoids
    /// both a hand-rolled instruction decoder and the `disasm` feature gate
    /// `disasm_semcode` sits behind (these fixtures back tests that run
    /// without that feature enabled).
    fn real_store_var_anchor(env: &sm_format::semcode_decode::DecodedFunctionEnvelope) -> u32 {
        env.write_paths
            .iter()
            .find_map(|p| match p.write_execution {
                Some(sm_format::semcode_decode::DecodedWriteExecution::StoreVarSite(a)) => Some(a),
                _ => None,
            })
            .unwrap_or_else(|| {
                panic!(
                    "function '{}' has no real StoreVarSite Write event to borrow an anchor from",
                    env.name
                )
            })
    }

    /// #1891 Checkpoint W2F, item 5/11.J: white-box proof of the required
    /// Write-check -> StoreVar-commit -> Borrow-activation ordering. No real
    /// source can produce a Borrow and a Write sharing the identical
    /// StoreVar anchor - there is no construct that both reassigns a local
    /// and introduces a `ref` borrow of that same local at the same
    /// instruction - so this hand-declares a synthetic
    /// `Borrow(StoreVarSite(A))` on `x`, rooted at zero components, at the
    /// exact same real anchor `x`'s own genuine `Write(StoreVarSite(A))`
    /// events already carry (harvested via `real_store_var_anchor`, never
    /// invented). Every real Write event is re-emitted verbatim (its own
    /// real anchor/root, not reconstructed from scratch) so this never risks
    /// silently changing what the real compiler actually emitted; only a
    /// deliberate hand-authored Borrow event is added, and only real
    /// instruction bytes execute.
    fn rewrite_main_with_self_referencing_store_var_borrow(bytes: Vec<u8>) -> Vec<u8> {
        let mut cursor = first_function_offset(&bytes);
        let name_len = read_u16_le(&bytes, &mut cursor).expect("name len") as usize;
        let name = read_utf8(&bytes, &mut cursor, name_len).expect("name");
        assert_eq!(name, "main");
        let code_len_pos = cursor;
        let code_len = read_u32_le(&bytes, &mut cursor).expect("code len") as usize;
        let code_start = cursor;
        let code_end = code_start + code_len;
        let code = &bytes[code_start..code_end];
        let (_, mut decoded_functions) =
            sm_format::semcode_decode::decode_semcode_envelope(&bytes).expect("decode");
        let env = decoded_functions.remove(0);
        assert!(
            !env.write_paths.is_empty(),
            "expected at least one real Write event to borrow an anchor from"
        );
        assert!(
            env.write_paths.iter().all(|p| p.components.is_empty()),
            "this fixture only supports bare scalar reassignments (zero-component paths)"
        );
        let real_anchor = real_store_var_anchor(&env);
        let x_root = env.write_paths[0].root_symbol_id;
        let instr_start = env.instr_start_offset;
        let sig0_len = env
            .signature
            .as_ref()
            .map(|sig| SIGNATURE_SECTION_TAG.len() + 2 + sig.families.len())
            .unwrap_or(0);
        let own0_end = instr_start - sig0_len;
        let ownership_start = code[..own0_end]
            .windows(OWNERSHIP_SECTION_TAG.len())
            .position(|window| window == OWNERSHIP_SECTION_TAG)
            .expect("OWN0 section");

        let mut new_own0 = Vec::new();
        new_own0.extend_from_slice(&OWNERSHIP_SECTION_TAG);
        let total = 1 + env.write_paths.len();
        new_own0.extend_from_slice(&(total as u16).to_le_bytes());
        new_own0.push(OWNERSHIP_EVENT_KIND_BORROW);
        new_own0.push(sm_format::semcode_format::ACTIVATION_MODE_STORE_VAR_SITE);
        new_own0.extend_from_slice(&real_anchor.to_le_bytes());
        new_own0.extend_from_slice(&x_root.to_le_bytes());
        new_own0.extend_from_slice(&0u16.to_le_bytes());
        for p in &env.write_paths {
            let anchor = match p.write_execution {
                Some(sm_format::semcode_decode::DecodedWriteExecution::StoreVarSite(a)) => a,
                other => {
                    panic!("expected every real Write event here to be StoreVarSite, got {other:?}")
                }
            };
            new_own0.push(OWNERSHIP_EVENT_KIND_WRITE);
            new_own0.push(WRITE_EXECUTION_MODE_STORE_VAR_SITE);
            new_own0.extend_from_slice(&anchor.to_le_bytes());
            new_own0.extend_from_slice(&p.root_symbol_id.to_le_bytes());
            new_own0.extend_from_slice(&0u16.to_le_bytes());
        }

        let mut new_code = Vec::with_capacity(code.len());
        new_code.extend_from_slice(&code[..ownership_start]);
        new_code.extend_from_slice(&new_own0);
        new_code.extend_from_slice(&code[own0_end..]);

        let mut out = Vec::with_capacity(bytes.len() + new_code.len().saturating_sub(code.len()));
        out.extend_from_slice(&bytes[..code_len_pos]);
        out.extend_from_slice(&(new_code.len() as u32).to_le_bytes());
        out.extend_from_slice(&new_code);
        out.extend_from_slice(&bytes[code_end..]);
        out
    }

    #[test]
    fn j1_write_does_not_conflict_with_the_borrow_it_is_about_to_activate() {
        let src = r#"
            fn main() {
                let mut x: i32 = 1;
                x = 2;
                return;
            }
        "#;
        let bytes = compile_program_to_semcode(src).expect("compile");
        let bytes = rewrite_main_with_self_referencing_store_var_borrow(bytes);
        run_semcode(&bytes).expect(
            "a StoreVar's own write must not conflict with the Borrow it is about to activate \
             at the identical PC - the write check must run before activation, using the \
             active-borrow set as it stood BEFORE this instruction",
        );
    }

    #[test]
    fn j2_later_write_conflicts_once_the_self_activated_borrow_is_active() {
        let src = r#"
            fn main() {
                let mut x: i32 = 1;
                x = 2;
                x = 3;
                return;
            }
        "#;
        let bytes = compile_program_to_semcode(src).expect("compile");
        let bytes = rewrite_main_with_self_referencing_store_var_borrow(bytes);
        let err = run_semcode(&bytes).expect_err(
            "once `x = 2;` has committed and activated its own same-PC Borrow, the LATER, \
             independent `x = 3;` write must now conflict - proving the Borrow really did \
             activate after the first write, not merely that the first write was never checked",
        );
        assert!(matches!(
            err,
            RuntimeError::Trap(RuntimeTrap::BorrowWriteConflict)
        ));
    }

    /// SSF-09 D2-2: offset of the first function envelope, as the canonical
    /// decoder reports it (past the ADT0 section of a V22 artifact).
    fn first_function_offset(bytes: &[u8]) -> usize {
        sm_format::semcode_decode::decode_semcode_envelope(bytes)
            .expect("decode")
            .1
            .first()
            .expect("at least one function")
            .name_offset
    }

    fn rewrite_adt_main_ownership_section(
        bytes: Vec<u8>,
        borrowed_adt: Option<(u32, u16)>,
        write_adt: Option<(u32, u16)>,
    ) -> Vec<u8> {
        let mut cursor = first_function_offset(&bytes);
        let name_len = read_u16_le(&bytes, &mut cursor).expect("name len") as usize;
        let name = read_utf8(&bytes, &mut cursor, name_len).expect("name");
        assert_eq!(name, "main");
        let code_len_pos = cursor;
        let code_len = read_u32_le(&bytes, &mut cursor).expect("code len") as usize;
        let code_start = cursor;
        let code_end = code_start + code_len;
        let code = &bytes[code_start..code_end];
        let (header, mut decoded_functions) =
            sm_format::semcode_decode::decode_semcode_envelope(&bytes).expect("decode");
        let header_rev = header.rev;
        let env = decoded_functions.remove(0);
        // #1891 Checkpoint W2F: harvested from the REAL (pre-rewrite)
        // compiled artifact's own genuine `StoreVarSite` Write event (minted
        // unconditionally by the current compiler for `e += 2.0;` below,
        // per Checkpoints W2A/W2C) - see `real_store_var_anchor`'s own doc
        // comment for why any genuine StoreVar boundary satisfies
        // `check_write_execution_site` regardless of which local it belongs
        // to.
        let real_anchor = real_store_var_anchor(&env);
        let strings = env.strings;
        let instr_start = env.instr_start_offset;
        // #1773 (FA-09-005): see the identical fix (and rationale) in
        // `rewrite_main_ownership_section` above - a real SIG0 section now
        // sits between OWN0 and the instruction stream, so the OWN0
        // replacement must stop at OWN0's own end, not `instr_start`.
        let sig0_len = env
            .signature
            .as_ref()
            .map(|sig| SIGNATURE_SECTION_TAG.len() + 2 + sig.families.len())
            .unwrap_or(0);
        let own0_end = instr_start - sig0_len;
        let e_root = resolve_unique_lowered_local_key(&strings, "e");
        let ownership_start = code[..own0_end]
            .windows(OWNERSHIP_SECTION_TAG.len())
            .position(|window| window == OWNERSHIP_SECTION_TAG)
            .expect("OWN0 section");
        let mut new_code = Vec::with_capacity(code.len());
        new_code.extend_from_slice(&code[..ownership_start]);

        let mut out_ownership = Vec::new();
        out_ownership.extend_from_slice(&OWNERSHIP_SECTION_TAG);
        out_ownership.extend_from_slice(&2u16.to_le_bytes());
        append_adt_payload_ownership_event(
            &mut out_ownership,
            OWNERSHIP_EVENT_KIND_BORROW,
            e_root,
            borrowed_adt,
            header_rev,
            real_anchor,
        );
        append_adt_payload_ownership_event(
            &mut out_ownership,
            OWNERSHIP_EVENT_KIND_WRITE,
            e_root,
            write_adt,
            header_rev,
            real_anchor,
        );

        new_code.extend_from_slice(&out_ownership);
        new_code.extend_from_slice(&code[own0_end..]);

        let mut out = Vec::with_capacity(bytes.len() + new_code.len().saturating_sub(code.len()));
        out.extend_from_slice(&bytes[..code_len_pos]);
        out.extend_from_slice(&(new_code.len() as u32).to_le_bytes());
        out.extend_from_slice(&new_code);
        out.extend_from_slice(&bytes[code_end..]);
        out
    }

    /// #1891 Checkpoint W2F: `real_anchor` must be a genuine StoreVar PC
    /// harvested from this same function's own real compile
    /// (`real_store_var_anchor`) - Checkpoint W2F's runtime now looks up
    /// Write paths by exact PC (`check_write_execution_site`), so a
    /// placeholder like `0` would either miss entirely or, worse,
    /// coincidentally collide with an unrelated real instruction's PC. Any
    /// genuine StoreVar boundary works: this checkpoint's own trust
    /// boundary never requires the anchor's instruction to correspond to
    /// the synthetic path's root/component (see `WriteExecutionSite`'s doc
    /// comment).
    fn append_adt_payload_ownership_event(
        out: &mut Vec<u8>,
        kind: u8,
        root: u32,
        adt: Option<(u32, u16)>,
        header_rev: u16,
        real_anchor: u32,
    ) {
        out.push(kind);
        if header_rev >= SEMCODE_OWNERSHIP_ANCHOR_MIN_REVISION {
            if kind == OWNERSHIP_EVENT_KIND_BORROW {
                out.push(ACTIVATION_MODE_FRAME_ENTRY);
            } else if kind == OWNERSHIP_EVENT_KIND_WRITE {
                out.push(WRITE_EXECUTION_MODE_STORE_VAR_SITE);
                out.extend_from_slice(&real_anchor.to_le_bytes());
            }
        }
        out.extend_from_slice(&root.to_le_bytes());
        match adt {
            Some((variant, index)) => {
                out.extend_from_slice(&1u16.to_le_bytes());
                out.push(sm_format::semcode_format::OWNERSHIP_PATH_COMPONENT_ADT_PAYLOAD);
                out.extend_from_slice(&variant.to_le_bytes());
                out.extend_from_slice(&index.to_le_bytes());
            }
            None => out.extend_from_slice(&0u16.to_le_bytes()),
        }
    }

    // #1718 reconciliation: before this checkpoint, the five tests below
    // proved the VM's borrow-conflict machinery correctly evaluated
    // `Write(AdtPayload)` overlap (same-payload conflicts, different
    // index/variant don't, parent/child overlaps either direction conflict)
    // via a synthetic, hand-patched artifact (`adt_payload_write_overlap_bytes`,
    // `rewrite_adt_main_ownership_section`). That artifact-level surface is
    // now, correctly, not admitted at all: `Write(AdtPayload)` fails closed
    // at decode/verify regardless of header, before the VM's overlap logic
    // is ever reached (see `docs/roadmap/stable_foundation/ssf08_1718_path_family_contract_decision.md`).
    // The five scenarios below are consolidated into one test proving this
    // rejection is unconditional - it does not matter what the synthetic
    // events' *would-be* overlap relationship was, every one of them is
    // refused identically and for the identical reason. This is exactly the
    // "artifact-level Write(AdtPayload) must now fail before execution"
    // requirement, using an even more adversarial construction than a
    // hand-built decode fixture: a *rewritten* real artifact, proving the
    // rejection survives this specific downgrade/re-encode path too.
    //
    // The overlap-detection logic itself (`access_paths_overlap`) is still
    // real production code other path families depend on - its correctness
    // for `AdtPayload`'s specific shape is now proven directly, at the Rust
    // level, by `access_paths_overlap_adt_payload_mechanism_tests` below,
    // entirely independent of whether `AdtPayload` is an admitted artifact
    // surface for any particular event kind.
    #[test]
    fn vm_rejects_synthetic_adt_payload_write_artifact_regardless_of_overlap_shape() {
        type AdtPayloadSpec = Option<(u32, u16)>;
        // SSF-09 D2-2: every scenario here carries a Write(AdtPayload)
        // event. The former fifth scenario - child AdtPayload borrow with a
        // plain parent write - has none: it was only ever rejected because
        // its HEADER_V20 base lacked `CAP_OWNERSHIP_ADT_BORROW_PATHS`. Under
        // HEADER_V22 that borrow is admitted, so it is covered separately by
        // `vm_traps_child_adt_payload_borrow_against_parent_write`.
        let scenarios: [(AdtPayloadSpec, AdtPayloadSpec); 4] = [
            (Some((42, 0)), Some((42, 0))), // same payload
            (Some((42, 0)), Some((42, 1))), // different index
            (Some((42, 0)), Some((43, 0))), // different variant
            (None, Some((42, 0))),          // parent borrow, child write
        ];
        for (borrowed_adt, write_adt) in scenarios {
            let bytes = adt_payload_write_overlap_bytes(borrowed_adt, write_adt);
            let err = run_semcode(&bytes).expect_err(
                "a Write(AdtPayload) event must be rejected before execution regardless of \
                 its overlap relationship with any Borrow event",
            );
            assert!(
                matches!(err, RuntimeError::BadFormat(_)),
                "expected artifact-level rejection (BadFormat), got {err:?} for \
                 borrowed={borrowed_adt:?} write={write_adt:?}"
            );
        }
    }

    #[test]
    fn vm_traps_child_adt_payload_borrow_against_parent_write() {
        // SSF-09 D2-2: Borrow(AdtPayload) is admitted at HEADER_V21 and newer
        // (so under the HEADER_V22 base artifact); a plain write to its
        // parent root overlaps that borrow and must trap at run time.
        let bytes = adt_payload_write_overlap_bytes(Some((42, 0)), None);
        let err = run_semcode(&bytes).expect_err("child borrow vs parent write must trap");
        assert!(
            matches!(err, RuntimeError::Trap(RuntimeTrap::BorrowWriteConflict)),
            "{err:?}"
        );
    }

    // #1718: internal overlap-mechanism tests only - these call
    // `access_paths_overlap`/`ensure_write_path_allowed` directly, at the
    // Rust level, with no SemCode encoding/decoding/verification involved
    // at all. They prove the overlap math itself still correctly handles
    // `PathComponent::AdtPayload`'s equality-based shape (same reasoning
    // `#1725` already established for `Field`'s opaque `SymbolId` treatment)
    // - they are NOT evidence that `Write(AdtPayload)` is an admitted
    // artifact surface, which the test above proves it is not.
    mod access_paths_overlap_adt_payload_mechanism_tests {
        use super::*;

        fn adt_payload_path(root: u32, variant: u32, index: u16) -> AccessPath {
            AccessPath::new(SymbolId(root)).adt_payload(SymbolId(variant), index)
        }

        #[test]
        fn same_payload_overlaps() {
            let borrow = adt_payload_path(1, 42, 0);
            let write = adt_payload_path(1, 42, 0);
            assert!(access_paths_overlap(&write, &borrow));
            assert!(matches!(
                ensure_write_path_allowed(&write, &[borrow]),
                Err(RuntimeError::Trap(RuntimeTrap::BorrowWriteConflict))
            ));
        }

        #[test]
        fn different_index_does_not_overlap() {
            let borrow = adt_payload_path(1, 42, 0);
            let write = adt_payload_path(1, 42, 1);
            assert!(!access_paths_overlap(&write, &borrow));
            assert_eq!(ensure_write_path_allowed(&write, &[borrow]), Ok(()));
        }

        #[test]
        fn different_variant_does_not_overlap() {
            let borrow = adt_payload_path(1, 42, 0);
            let write = adt_payload_path(1, 43, 0);
            assert!(!access_paths_overlap(&write, &borrow));
            assert_eq!(ensure_write_path_allowed(&write, &[borrow]), Ok(()));
        }

        #[test]
        fn parent_borrow_overlaps_child_write() {
            let borrow = AccessPath::new(SymbolId(1)); // parent: root only
            let write = adt_payload_path(1, 42, 0); // child: root.AdtPayload
            assert!(access_paths_overlap(&write, &borrow));
            assert!(matches!(
                ensure_write_path_allowed(&write, &[borrow]),
                Err(RuntimeError::Trap(RuntimeTrap::BorrowWriteConflict))
            ));
        }

        #[test]
        fn child_borrow_overlaps_parent_write() {
            let borrow = adt_payload_path(1, 42, 0); // child: root.AdtPayload
            let write = AccessPath::new(SymbolId(1)); // parent: root only
            assert!(access_paths_overlap(&write, &borrow));
            assert!(matches!(
                ensure_write_path_allowed(&write, &[borrow]),
                Err(RuntimeError::Trap(RuntimeTrap::BorrowWriteConflict))
            ));
        }
    }

    fn record_field_write_overlap_bytes(
        borrowed_field: Option<&str>,
        write_field: Option<&str>,
    ) -> Vec<u8> {
        let src = r#"
            fn main() {
                let camera: f64 = 0.0;
                let quality: f64 = 1.0;
                let ctx: f64 = 1.0;
                ctx += 2.0;
                return;
            }
        "#;
        let bytes = compile_program_to_semcode(src).expect("compile");
        rewrite_record_main_ownership_section(bytes, borrowed_field, write_field)
    }

    fn rewrite_record_main_ownership_section(
        bytes: Vec<u8>,
        borrowed_field: Option<&str>,
        write_field: Option<&str>,
    ) -> Vec<u8> {
        let mut cursor = first_function_offset(&bytes);
        let name_len = read_u16_le(&bytes, &mut cursor).expect("name len") as usize;
        let name = read_utf8(&bytes, &mut cursor, name_len).expect("name");
        assert_eq!(name, "main");
        let code_len_pos = cursor;
        let code_len = read_u32_le(&bytes, &mut cursor).expect("code len") as usize;
        let code_start = cursor;
        let code_end = code_start + code_len;
        let code = &bytes[code_start..code_end];
        let (header, mut decoded_functions) =
            sm_format::semcode_decode::decode_semcode_envelope(&bytes).expect("decode");
        let header_rev = header.rev;
        let env = decoded_functions.remove(0);
        // #1891 Checkpoint W2F: see the identical rationale on
        // `append_adt_payload_ownership_event` - harvested from `ctx += 2.0;`
        // below's own real StoreVarSite Write event.
        let real_anchor = real_store_var_anchor(&env);
        let strings = env.strings;
        let instr_start = env.instr_start_offset;
        // #1773 (FA-09-005): see the identical fix (and rationale) in
        // `rewrite_main_ownership_section` above.
        let sig0_len = env
            .signature
            .as_ref()
            .map(|sig| SIGNATURE_SECTION_TAG.len() + 2 + sig.families.len())
            .unwrap_or(0);
        let own0_end = instr_start - sig0_len;
        let ctx_root = resolve_unique_lowered_local_key(&strings, "ctx");
        let ownership_start = code[..own0_end]
            .windows(OWNERSHIP_SECTION_TAG.len())
            .position(|window| window == OWNERSHIP_SECTION_TAG)
            .expect("OWN0 section");
        let mut new_code = Vec::with_capacity(code.len());
        new_code.extend_from_slice(&code[..ownership_start]);
        new_code.extend_from_slice(&record_field_ownership_section_bytes(
            ctx_root,
            &strings,
            borrowed_field,
            write_field,
            header_rev,
            real_anchor,
        ));
        new_code.extend_from_slice(&code[own0_end..]);

        let mut out = Vec::with_capacity(bytes.len() + new_code.len().saturating_sub(code.len()));
        out.extend_from_slice(&bytes[..code_len_pos]);
        out.extend_from_slice(&(new_code.len() as u32).to_le_bytes());
        out.extend_from_slice(&new_code);
        out.extend_from_slice(&bytes[code_end..]);
        out
    }

    fn record_field_ownership_section_bytes(
        root: u32,
        strings: &[String],
        borrowed_field: Option<&str>,
        write_field: Option<&str>,
        header_rev: u16,
        real_anchor: u32,
    ) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&OWNERSHIP_SECTION_TAG);
        out.extend_from_slice(&2u16.to_le_bytes());
        append_record_field_ownership_event(
            &mut out,
            OWNERSHIP_EVENT_KIND_BORROW,
            root,
            strings,
            borrowed_field,
            header_rev,
            real_anchor,
        );
        append_record_field_ownership_event(
            &mut out,
            OWNERSHIP_EVENT_KIND_WRITE,
            root,
            strings,
            write_field,
            header_rev,
            real_anchor,
        );
        out
    }

    /// #1891 Checkpoint W2F: see `append_adt_payload_ownership_event`'s
    /// identical rationale for `real_anchor`.
    fn append_record_field_ownership_event(
        out: &mut Vec<u8>,
        kind: u8,
        root: u32,
        strings: &[String],
        field: Option<&str>,
        header_rev: u16,
        real_anchor: u32,
    ) {
        out.push(kind);
        if header_rev >= SEMCODE_OWNERSHIP_ANCHOR_MIN_REVISION {
            if kind == OWNERSHIP_EVENT_KIND_BORROW {
                out.push(ACTIVATION_MODE_FRAME_ENTRY);
            } else if kind == OWNERSHIP_EVENT_KIND_WRITE {
                out.push(WRITE_EXECUTION_MODE_STORE_VAR_SITE);
                out.extend_from_slice(&real_anchor.to_le_bytes());
            }
        }
        out.extend_from_slice(&root.to_le_bytes());
        match field {
            Some(field_name) => {
                out.extend_from_slice(&1u16.to_le_bytes());
                out.push(OWNERSHIP_PATH_COMPONENT_FIELD_SYMBOL);
                // This fixture's "field" names (`camera`/`quality`) are
                // actually plain local-variable declarations in the
                // synthetic source above, not real record-type fields, so
                // they go through the same lowered-local mangling as any
                // other local under #1724 and need the same resolver.
                let field_symbol = resolve_unique_lowered_local_key(strings, field_name);
                out.extend_from_slice(&field_symbol.to_le_bytes());
            }
            None => out.extend_from_slice(&0u16.to_le_bytes()),
        }
    }

    fn ownership_write_overlap_bytes(
        borrowed_components: &[u16],
        write_components: &[u16],
    ) -> Vec<u8> {
        let src = r#"
            fn main() {
                let total: f64 = 1.0;
                total += 2.0;
                return;
            }
        "#;
        let bytes = compile_program_to_semcode(src).expect("compile");
        rewrite_main_ownership_section(bytes, borrowed_components, write_components)
    }

    fn rewrite_main_ownership_section(
        bytes: Vec<u8>,
        borrowed_components: &[u16],
        write_components: &[u16],
    ) -> Vec<u8> {
        let mut cursor = first_function_offset(&bytes);
        let name_len = read_u16_le(&bytes, &mut cursor).expect("name len") as usize;
        let name = read_utf8(&bytes, &mut cursor, name_len).expect("name");
        assert_eq!(name, "main");
        let code_len_pos = cursor;
        let code_len = read_u32_le(&bytes, &mut cursor).expect("code len") as usize;
        let code_start = cursor;
        let code_end = code_start + code_len;
        let code = &bytes[code_start..code_end];
        let (header, mut decoded_functions) =
            sm_format::semcode_decode::decode_semcode_envelope(&bytes).expect("decode");
        let header_rev = header.rev;
        let env = decoded_functions.remove(0);
        // #1891 Checkpoint W2F: see the identical rationale on
        // `append_adt_payload_ownership_event` - harvested from
        // `total += 2.0;` below's own real StoreVarSite Write event.
        let real_anchor = real_store_var_anchor(&env);
        let strings = env.strings;
        let instr_start = env.instr_start_offset;
        // #1773 (FA-09-005): a real SIG0 section now sits between OWN0 and
        // the instruction stream (mandatory once the compiled header
        // reaches SEMCODE_SIGNATURE_MIN_REVISION), so the OWN0 replacement
        // below must stop at OWN0's own end - not `instr_start` - or it
        // silently drops SIG0 along with the OWN0 bytes it means to
        // replace, corrupting the artifact its own header still claims to
        // carry a signature for.
        let sig0_len = env
            .signature
            .as_ref()
            .map(|sig| SIGNATURE_SECTION_TAG.len() + 2 + sig.families.len())
            .unwrap_or(0);
        let own0_end = instr_start - sig0_len;
        let total_root = resolve_unique_lowered_local_key(&strings, "total");
        let ownership_start = code[..own0_end]
            .windows(OWNERSHIP_SECTION_TAG.len())
            .position(|window| window == OWNERSHIP_SECTION_TAG)
            .expect("OWN0 section");
        let mut new_code = Vec::with_capacity(code.len());
        new_code.extend_from_slice(&code[..ownership_start]);
        new_code.extend_from_slice(&ownership_section_bytes(
            total_root,
            borrowed_components,
            write_components,
            header_rev,
            real_anchor,
        ));
        new_code.extend_from_slice(&code[own0_end..]);

        let mut out = Vec::with_capacity(bytes.len() + new_code.len().saturating_sub(code.len()));
        out.extend_from_slice(&bytes[..code_len_pos]);
        out.extend_from_slice(&(new_code.len() as u32).to_le_bytes());
        out.extend_from_slice(&new_code);
        out.extend_from_slice(&bytes[code_end..]);
        out
    }

    fn ownership_section_bytes(
        root: u32,
        borrowed_components: &[u16],
        write_components: &[u16],
        header_rev: u16,
        real_anchor: u32,
    ) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&OWNERSHIP_SECTION_TAG);
        out.extend_from_slice(&2u16.to_le_bytes());
        append_ownership_event(
            &mut out,
            OWNERSHIP_EVENT_KIND_BORROW,
            root,
            borrowed_components,
            header_rev,
            real_anchor,
        );
        append_ownership_event(
            &mut out,
            OWNERSHIP_EVENT_KIND_WRITE,
            root,
            write_components,
            header_rev,
            real_anchor,
        );
        out
    }

    /// #1891 Checkpoint W2F: see `append_adt_payload_ownership_event`'s
    /// identical rationale for `real_anchor`.
    fn append_ownership_event(
        out: &mut Vec<u8>,
        kind: u8,
        root: u32,
        components: &[u16],
        header_rev: u16,
        real_anchor: u32,
    ) {
        out.push(kind);
        if header_rev >= SEMCODE_OWNERSHIP_ANCHOR_MIN_REVISION {
            if kind == OWNERSHIP_EVENT_KIND_BORROW {
                out.push(ACTIVATION_MODE_FRAME_ENTRY);
            } else if kind == OWNERSHIP_EVENT_KIND_WRITE {
                out.push(WRITE_EXECUTION_MODE_STORE_VAR_SITE);
                out.extend_from_slice(&real_anchor.to_le_bytes());
            }
        }
        out.extend_from_slice(&root.to_le_bytes());
        out.extend_from_slice(&(components.len() as u16).to_le_bytes());
        for index in components {
            out.push(OWNERSHIP_PATH_COMPONENT_TUPLE_INDEX);
            out.extend_from_slice(&index.to_le_bytes());
        }
    }

    fn legacy_qnot(a: QuadVal) -> QuadVal {
        let v = quad_to_u8(a);
        let r = ((v & 0b10) >> 1) | ((v & 0b01) << 1);
        u8_to_quad(r)
    }

    fn legacy_qand(a: QuadVal, b: QuadVal) -> QuadVal {
        u8_to_quad(quad_to_u8(a) & quad_to_u8(b))
    }

    fn legacy_qor(a: QuadVal, b: QuadVal) -> QuadVal {
        u8_to_quad(quad_to_u8(a) | quad_to_u8(b))
    }

    fn legacy_qimpl(a: QuadVal, b: QuadVal) -> QuadVal {
        legacy_qor(legacy_qnot(a), b)
    }

    const ALL_QUADS: [QuadVal; 4] = [QuadVal::N, QuadVal::F, QuadVal::T, QuadVal::S];

    #[test]
    fn vm_quad_lattice_bridge_qnot_matches_legacy_truth() {
        for a in ALL_QUADS {
            assert_eq!(quad_not(a), legacy_qnot(a), "QNot mismatch for {:?}", a);
        }
    }

    #[test]
    fn vm_quad_lattice_bridge_qand_matches_legacy_truth() {
        for a in ALL_QUADS {
            for b in ALL_QUADS {
                assert_eq!(
                    quad_and(a, b),
                    legacy_qand(a, b),
                    "QAnd mismatch for {:?}, {:?}",
                    a,
                    b
                );
            }
        }
    }

    #[test]
    fn vm_quad_lattice_bridge_qor_matches_legacy_truth() {
        for a in ALL_QUADS {
            for b in ALL_QUADS {
                assert_eq!(
                    quad_or(a, b),
                    legacy_qor(a, b),
                    "QOr mismatch for {:?}, {:?}",
                    a,
                    b
                );
            }
        }
    }

    #[test]
    fn vm_quad_lattice_bridge_qimpl_matches_legacy_truth() {
        for a in ALL_QUADS {
            for b in ALL_QUADS {
                assert_eq!(
                    quad_implies(a, b),
                    legacy_qimpl(a, b),
                    "QImpl mismatch for {:?}, {:?}",
                    a,
                    b
                );
            }
        }
    }

    // #1746 (FA-07-006): mirrors sm-verify's own regression coverage for the
    // same structural invariant, exercised here through `run_semcode` - the
    // raw path that calls `parse_semcode`/`validate_function_bytecode`
    // directly without going through `sm-verify` admission at all, so this
    // check is this path's only structural gate against a malformed debug
    // pc, not merely a redundant defense-in-depth mirror.
    #[test]
    fn vm_rejects_debug_pc_pointing_into_operand_byte() {
        let src = r#"
            fn main() {
                let x: bool = true;
                return;
            }
        "#;
        let bytes = sm_emit::compile_program_to_semcode_with_options_debug(
            src,
            sm_emit::CompileProfile::RustLike,
            sm_emit::OptLevel::O0,
            true,
        )
        .expect("compile with debug symbols");

        let entry_offset = {
            let (_, functions) =
                sm_format::semcode_decode::decode_semcode_envelope(&bytes).expect("decode");
            let f = &functions[0];
            assert_eq!(
                f.debug_symbols.iter().map(|s| s.pc).collect::<Vec<_>>(),
                vec![0, 4, 9],
                "fixture must have real instruction-start debug pcs before mutation"
            );
            f.code_offset + f.string_table_end_offset + 4 + 2
        };
        let mut mutated = bytes.clone();
        // First debug entry's pc: overwrite 0 -> 1, landing inside
        // LOAD_BOOL's 2-byte `dst` operand (instruction 0 spans bytes 0..4),
        // not on any instruction start (0, 4, 9).
        mutated[entry_offset..entry_offset + 4].copy_from_slice(&1u32.to_le_bytes());

        let err =
            run_semcode(&mutated).expect_err("debug pc pointing into an operand byte must reject");
        assert!(
            matches!(err, RuntimeError::BadFormat(ref msg) if msg.contains("debug pc not on an instruction boundary")),
            "unexpected error: {err:?}"
        );
    }

    // #1754 (FA-07-014): cross-check that sm-verify's program-wide distinct
    // runtime symbol count (union of every function's local strings,
    // deduped by exact value) matches what `build_vm_program_view_from_decoded`
    // actually builds into `RuntimeSymbolTable`, for a representative
    // multi-function artifact that reuses some strings across functions.
    // No new production API: `build_vm_program_view_from_decoded` is an
    // existing private fn in this same module, called directly from this
    // in-crate test.
    #[test]
    fn program_wide_symbol_table_matches_verifier_distinct_count() {
        use sm_ir::{IrFunction, IrInstr};

        // f0: a,b,c ; f1: b,c,d (b,c shared with f0) ; f2: d,e (d shared with f1)
        let make = |name: &str, strings: &[&str]| IrFunction {
            name: name.to_string(),
            instrs: {
                let mut instrs: Vec<IrInstr> = strings
                    .iter()
                    .map(|s| IrInstr::LoadText {
                        dst: 0,
                        val: s.to_string(),
                    })
                    .collect();
                instrs.push(IrInstr::Ret { src: None });
                instrs
            },
            ownership_events: Vec::new(),
            params: Vec::new(),
        };
        let funcs = vec![
            make("f0", &["a", "b", "c"]),
            make("f1", &["b", "c", "d"]),
            make("f2", &["d", "e"]),
        ];
        let bytes = sm_emit::emit_ir_to_semcode(&funcs, false).expect("emit");

        // sm-verify must accept it (well under quota).
        sm_verify::verify_semcode_token(&bytes).expect("small duplicate-string program admits");

        // The verifier's counting algorithm, mirrored here: union of every
        // function's local strings, deduped by value.
        let (header, decoded) =
            sm_format::semcode_decode::decode_semcode_envelope(&bytes).expect("decode");
        let verifier_style_distinct = decoded
            .iter()
            .flat_map(|env| env.strings.iter().map(|s| s.as_str()))
            .collect::<std::collections::HashSet<_>>()
            .len();
        assert_eq!(verifier_style_distinct, 5); // a, b, c, d, e

        // The REAL VM resource, built the same way execution builds it.
        let program =
            build_vm_program_view_from_decoded(header, &decoded).expect("build vm program view");
        assert_eq!(program.runtime_symbols.len(), verifier_style_distinct);
    }

    // --- #1775 (FA-09-007, umbrella #1617) regression matrix ---------------
    //
    // The host ABI boundary (`PrometheusHostAbi` -> `Value` via
    // `value_from_abi`/`quad_from_abi`) must reject a raw host `AbiValue::
    // Quad(u8)` byte outside the canonical `0..=3` domain with a
    // deterministic `RuntimeError::HostAbi` error, never silently mask it
    // (e.g. `& 0b11`) into a plausible-but-wrong valid quad value.
    //
    // Pre-fix (confirmed RED against the original `u8_to_quad(q)` masking
    // used directly in `value_from_abi`, before `quad_from_abi` existed):
    // `AbiValue::Quad(4)` -> `4 & 3 == 0` -> `QuadVal::N`, and
    // `AbiValue::Quad(0xff)` -> `0xff & 3 == 3` -> `QuadVal::S`; both
    // executions completed successfully with no error at all.

    /// Runs a single-function `main` program against a real
    /// `PrometheusHostAbi` + `CapabilityChecker` pair and returns `main`'s
    /// terminal `Value`, unlike the public `run_verified_semcode_with_host_
    /// and_capabilities*` family (which discards the return value and only
    /// reports success/failure).
    fn run_prometheus_program_capturing_value<H: PrometheusHostAbi, C: CapabilityChecker>(
        instrs: Vec<IrInstr>,
        host: &mut H,
        capabilities: &C,
    ) -> Result<Value, RuntimeError> {
        let bytes = emit_ir_to_semcode(
            &[IrFunction {
                name: "main".to_string(),
                instrs,
                ownership_events: Vec::new(),
                params: Vec::new(),
            }],
            false,
        )
        .expect("emit #1775 test program");
        let config = ExecutionConfig::for_context(ExecutionContext::KernelBound);
        let token = verify_semcode_token_with_quotas(&bytes, config.quotas)
            .expect("#1775 test program must admit");
        let entry_token = token.require_entry("main").expect("main entry");
        let program = prepare_verified_execution(&entry_token, config.quotas).expect("prepare");
        let mut vm = VM {
            functions: program.functions,
            callstack: Vec::new(),
            config,
            effect_calls: 0,
            steps: 0,
            calls: 0,
            symbols: program.runtime_symbols,
            prng_state: 0,
            peak_frames: 0,
            arg_governor: None,
        };
        push_frame(&mut vm, entry_token.entry(), Vec::new(), None).expect("push main frame");
        let mut bridge = PrometheusVmHost { host, capabilities };
        let mut observation = HelloObservationRuntime::discard();
        exec_loop(&mut vm, &mut bridge, &mut observation)
    }

    /// A `GateRead` into r0 followed by `Ret r0`: the real opcode/host-call
    /// path that turns a host-returned `AbiValue` into a VM `Value`.
    fn gate_read_into_return_program() -> Vec<IrInstr> {
        vec![
            IrInstr::GateRead {
                dst: 0,
                device_id: 0,
                port: 0,
            },
            IrInstr::Ret { src: Some(0) },
        ]
    }

    fn gate_read_capabilities() -> prom_cap::CapabilityManifest {
        let mut manifest = prom_cap::CapabilityManifest::new();
        manifest.allow(prom_cap::CapabilityKind::GateRead);
        manifest
    }

    /// A5.1-A5.4: canonical raw bytes 0/1/2/3 still succeed end-to-end
    /// through the real `GateRead` opcode and decode to exactly N/F/T/S,
    /// unchanged from before this fix.
    #[test]
    fn gate_read_admits_every_canonical_quad_byte() {
        for (raw, expected) in [
            (0u8, QuadVal::N),
            (1u8, QuadVal::F),
            (2u8, QuadVal::T),
            (3u8, QuadVal::S),
        ] {
            let quad = AbiQuad::try_from(raw).expect("canonical byte");
            let mut host = prom_abi::RecordingHostAbi::with_read_value(AbiValue::Quad(quad));
            let capabilities = gate_read_capabilities();
            let result = run_prometheus_program_capturing_value(
                gate_read_into_return_program(),
                &mut host,
                &capabilities,
            )
            .unwrap_or_else(|err| panic!("raw quad byte {raw} must still be admitted: {err:?}"));
            assert_eq!(result, Value::Quad(expected), "mismatch for raw byte {raw}");
        }
    }

    /// A5.5-A5.7 (the core #1775 regression), moved to the ABI boundary by
    /// #1778: raw bytes 4, 5 and 0xff cannot become an `AbiQuad`, so a host
    /// can no longer hand the VM a malformed quad at all (pre-#1775 they were
    /// silently masked to N/F/S).
    #[test]
    fn out_of_domain_quad_bytes_cannot_reach_the_vm() {
        for raw in [4u8, 5u8, 0xffu8] {
            assert_eq!(
                AbiQuad::try_from(raw),
                Err(prom_abi::InvalidAbiQuad(raw)),
                "raw byte {raw} must not be representable"
            );
        }
    }

    /// The VM boundary table is total and exact over the closed ABI domain.
    #[test]
    fn quad_from_abi_matches_canonical_domain_exhaustively() {
        for (abi, vm) in [
            (AbiQuad::N, QuadVal::N),
            (AbiQuad::F, QuadVal::F),
            (AbiQuad::T, QuadVal::T),
            (AbiQuad::S, QuadVal::S),
        ] {
            assert_eq!(quad_from_abi(abi), vm);
            assert_eq!(quad_to_abi(vm), abi);
        }
    }

    /// Ordinary non-`Quad` `AbiValue` variants must be completely
    /// unaffected by the quad-domain validation added at this boundary.
    #[test]
    fn gate_read_of_non_quad_abi_values_is_unaffected() {
        let cases: Vec<(AbiValue, Value)> = vec![
            (AbiValue::Bool(true), Value::Bool(true)),
            (AbiValue::I32(-7), Value::I32(-7)),
            (AbiValue::U32(9), Value::U32(9)),
            (AbiValue::F64(1.5), Value::F64(1.5)),
            (AbiValue::Unit, Value::Unit),
        ];
        for (abi_val, expected) in cases {
            let mut host = prom_abi::RecordingHostAbi::with_read_value(abi_val.clone());
            let capabilities = gate_read_capabilities();
            let result = run_prometheus_program_capturing_value(
                gate_read_into_return_program(),
                &mut host,
                &capabilities,
            )
            .unwrap_or_else(|err| panic!("{abi_val:?} must be unaffected by #1775: {err:?}"));
            assert_eq!(result, expected);
        }
    }

    /// A legitimate `AbiError` returned directly by the host (independent of
    /// any quad-domain issue) must propagate completely unchanged: same
    /// `RuntimeError::HostAbi(..)` wrapping the host's own `AbiError`, not
    /// reinterpreted or swallowed by the new validation.
    #[test]
    fn gate_read_existing_host_error_propagation_is_unchanged() {
        struct FailingHost;
        impl PrometheusHostAbi for FailingHost {
            fn gate_read(&mut self, _device_id: u16, _port: u16) -> Result<AbiValue, AbiError> {
                Err(AbiError::new(
                    HostCallId::GateRead,
                    AbiFailureKind::HostFault,
                    "simulated host fault, unrelated to #1775",
                ))
            }
            fn gate_write(&mut self, _: u16, _: u16, _: AbiValue) -> Result<(), AbiError> {
                unreachable!()
            }
            fn pulse_emit(&mut self, _: &str) -> Result<(), AbiError> {
                unreachable!()
            }
            fn state_query(&mut self, _: &str) -> Result<AbiValue, AbiError> {
                unreachable!()
            }
            fn state_update(&mut self, _: &str, _: AbiValue) -> Result<(), AbiError> {
                unreachable!()
            }
            fn event_post(&mut self, _: &str) -> Result<(), AbiError> {
                unreachable!()
            }
            fn clock_read(&mut self) -> Result<u32, AbiError> {
                unreachable!()
            }
        }

        let mut host = FailingHost;
        let capabilities = gate_read_capabilities();
        let err = run_prometheus_program_capturing_value(
            gate_read_into_return_program(),
            &mut host,
            &capabilities,
        )
        .expect_err("host-returned AbiError must propagate");
        match err {
            RuntimeError::HostAbi(abi_err) => {
                assert_eq!(abi_err.call, HostCallId::GateRead);
                assert_eq!(abi_err.kind, AbiFailureKind::HostFault);
                assert_eq!(abi_err.message, "simulated host fault, unrelated to #1775");
            }
            other => panic!("expected unchanged RuntimeError::HostAbi passthrough, got {other:?}"),
        }
    }

    /// Confirms the second untrusted-boundary call site (`state_query`)
    /// gets the identical repair: canonical bytes still succeed, and an
    /// out-of-domain byte is now rejected with `HostCallId::StateQuery`
    /// context (not `GateRead`'s), proving `call` is threaded through
    /// correctly rather than hardcoded.
    #[test]
    fn state_query_quad_boundary_matches_gate_read() {
        let mut ok_host =
            prom_abi::RecordingHostAbi::with_state_query_value(AbiValue::Quad(AbiQuad::T));
        let mut manifest = prom_cap::CapabilityManifest::new();
        manifest.allow(prom_cap::CapabilityKind::StateQuery);
        let program = vec![
            IrInstr::StateQuery {
                dst: 0,
                key: "k".to_string(),
            },
            IrInstr::Ret { src: Some(0) },
        ];
        let result =
            run_prometheus_program_capturing_value(program.clone(), &mut ok_host, &manifest)
                .expect("canonical raw byte 2 via state_query must succeed");
        assert_eq!(result, Value::Quad(QuadVal::T));

        // #1778: the out-of-domain byte this test once injected through
        // `state_query` is no longer representable as an ABI quad.
        assert!(AbiQuad::try_from(0xff).is_err());
    }

    // #1766: the VM is the only observation sequence authority.
    #[test]
    fn pb06_observation_indexes_are_contiguous_in_collect_and_discard_modes() {
        let mut events = Vec::new();
        let mut collect = HelloObservationRuntime::collect(&mut events);
        for i in 0..5 {
            collect
                .record_controlled_text_observation(format!("event {i}"))
                .expect("record");
        }
        let mut discard = HelloObservationRuntime::discard();
        for _ in 0..5 {
            discard
                .record_controlled_text_observation("x".to_string())
                .expect("record");
        }
        assert_eq!(
            discard.sequence_index, 5,
            "discard mode follows the same sequence"
        );
        let indexes: Vec<u64> = events.iter().map(|e| e.sequence_index.0).collect();
        assert_eq!(indexes, vec![0, 1, 2, 3, 4]);
    }

    #[test]
    fn pb06_observation_sequence_exhaustion_fails_closed_without_wrap() {
        let mut events = Vec::new();
        let mut runtime = HelloObservationRuntime::collect(&mut events);
        runtime.sequence_index = u64::MAX - 1;
        runtime
            .record_controlled_text_observation("last".to_string())
            .expect("index u64::MAX - 1 is still representable");
        let err = runtime
            .record_controlled_text_observation("overflow".to_string())
            .expect_err("index space exhausted");
        assert_eq!(err, RuntimeError::Trap(RuntimeTrap::ArithmeticOverflow));
        assert_eq!(runtime.sequence_index, u64::MAX, "no wrap to 0");
        let indexes: Vec<u64> = events.iter().map(|e| e.sequence_index.0).collect();
        assert_eq!(
            indexes,
            vec![u64::MAX - 1],
            "the failed observation was not delivered"
        );
    }

    /// #1779: the generic application bridge admits a write only after a
    /// preceding *successful* host observation. It proves nothing about
    /// replay capture, and a failed read must not establish observation.
    struct ScriptedApplicationHost {
        read_ok: bool,
        writes: Vec<String>,
    }

    impl ApplicationHostAbi for ScriptedApplicationHost {
        fn args_read(&mut self, _index: u32) -> Result<String, AbiError> {
            if self.read_ok {
                Ok("arg".to_string())
            } else {
                Err(AbiError::new(
                    HostCallId::ArgsRead,
                    AbiFailureKind::Unavailable,
                    "scripted read failure",
                ))
            }
        }
        fn stdin_read_text(&mut self) -> Result<String, AbiError> {
            unimplemented!("not exercised")
        }
        fn stdout_write(&mut self, text: &str) -> Result<(), AbiError> {
            self.writes.push(text.to_string());
            Ok(())
        }
        fn stderr_write(&mut self, _text: &str) -> Result<(), AbiError> {
            unimplemented!("not exercised")
        }
        fn path_inspect(&mut self, _path: &str) -> Result<bool, AbiError> {
            unimplemented!("not exercised")
        }
        fn fs_read_text(&mut self, _path: &str) -> Result<String, AbiError> {
            unimplemented!("not exercised")
        }
        fn fs_write_text(&mut self, _path: &str, _text: &str) -> Result<(), AbiError> {
            unimplemented!("not exercised")
        }
        fn time_duration_millis(&mut self) -> Result<u32, AbiError> {
            unimplemented!("not exercised")
        }
    }

    #[test]
    fn pb07_application_write_requires_a_preceding_successful_observation() {
        let capabilities = prom_cap::CapabilityManifest::for_application_profile(
            prom_cap::ApplicationCapabilityProfile::CliReadOnly,
        );
        let mut host = ScriptedApplicationHost {
            read_ok: false,
            writes: Vec::new(),
        };
        let mut bridge = ApplicationVmHost {
            host: &mut host,
            capabilities: &capabilities,
            observed: false,
            quotas: RuntimeQuotas::verified_local(),
            effect_calls: 0,
        };
        let not_observed = |err: RuntimeError| match err {
            RuntimeError::HostAbi(abi) => {
                assert_eq!(abi.call, HostCallId::StdoutWrite);
                assert_eq!(abi.kind, AbiFailureKind::InvalidInput);
                assert!(abi
                    .message
                    .contains("preceding successful host observation"));
            }
            other => panic!("expected HostAbi, got {other:?}"),
        };

        // Write before any observation: rejected.
        not_observed(
            bridge
                .stdout_write("early")
                .expect_err("no observation yet"),
        );
        // A failed read establishes nothing: the write is still rejected.
        bridge.args_read(0).expect_err("scripted read failure");
        assert!(
            !bridge.observed,
            "a failed read must not set observation state"
        );
        not_observed(
            bridge
                .stdout_write("after failure")
                .expect_err("still no observation"),
        );
        // A successful read establishes observation; the write is admitted.
        bridge.host.read_ok = true;
        bridge.args_read(0).expect("successful read");
        bridge
            .stdout_write("after success")
            .expect("write admitted");
        assert_eq!(host.writes, vec!["after success".to_string()]);
    }

    /// SHF-1B (#2004) supplemental boundary evidence for
    /// `compiler_text_v0.md` §7: allocating a >4 GiB text is unreasonable in
    /// CI, so the checked conversion every text operation routes through is
    /// exercised synthetically. Full-pipeline vectors live in
    /// `tests/shf1b_compiler_text_qualification.rs`.
    #[test]
    fn compiler_text_lengths_beyond_u32_trap_instead_of_truncating() {
        assert_eq!(usize_to_u32_checked(0).expect("zero"), 0);
        assert_eq!(
            usize_to_u32_checked(u32::MAX as usize).expect("u32::MAX fits"),
            u32::MAX
        );
        #[cfg(target_pointer_width = "64")]
        for too_long in [u32::MAX as usize + 1, usize::MAX] {
            assert!(matches!(
                usize_to_u32_checked(too_long),
                Err(RuntimeError::Trap(RuntimeTrap::ArithmeticOverflow))
            ));
        }
    }

    #[test]
    fn compiler_text_builtins_reject_wrong_runtime_families() {
        let mut vm = builtin_test_vm();
        let (_, mut state) = split_vm(&mut vm);
        let err =
            eval_compiler_text_builtin(&mut state, "text_len", &[Value::U32(1)]).expect_err("u32");
        assert!(matches!(err, RuntimeError::TypeMismatchRuntime(_)));
        let err = eval_compiler_text_builtin(
            &mut state,
            "text_byte_at",
            &[Value::Text("a".to_string()), Value::I32(0)],
        )
        .expect_err("i32 index");
        assert!(matches!(err, RuntimeError::TypeMismatchRuntime(_)));
        let err =
            eval_compiler_text_builtin(&mut state, "text_slice", &[Value::Text("a".to_string())])
                .expect_err("arity");
        assert!(matches!(err, RuntimeError::TypeMismatchRuntime(_)));
    }

    #[test]
    fn operand_collection_matches_original_order_moves_and_errors() {
        // Independent reference: the original suffix-scan algorithm. Compare
        // both result and every register after success or the first error.
        fn reference(
            vm: &mut ExecState<'_>,
            sources: &[u16],
            dead: Option<&[u16]>,
        ) -> Result<Vec<Value>, RuntimeError> {
            let mut values = Vec::new();
            for (idx, &r) in sources.iter().enumerate() {
                let value = if !sources[idx + 1..].contains(&r)
                    && dead.is_some_and(|ops| ops.contains(&r))
                {
                    take_reg(vm, 0, r)?
                } else {
                    get_reg(vm, 0, r)?
                };
                values.push(value);
            }
            Ok(values)
        }
        let mut base = builtin_test_vm();
        base.callstack.push(Frame {
            pc: 0,
            regs: (0..64)
                .map(|r| RegisterSlot::Value(Value::Text(format!("value-{r}"))))
                .collect(),
            locals: HashMap::new(),
            active_borrowed_paths: Vec::new(),
            pending_site_borrows: Vec::new(),
            func: "main".into(),
            return_dst: None,
        });
        base.callstack[0].regs[63] = RegisterSlot::Uninitialized;
        let all: Vec<u16> = (0..64).collect();
        let even: Vec<u16> = (0..64).step_by(2).collect();
        let mut cases = 0;
        for n in [0usize, 1, 2, 7, 8, 9, 16, 32, 64, 128, 4096] {
            for repeated in [false, true] {
                let sources: Vec<u16> = (0..n)
                    .map(|i| {
                        if repeated {
                            (i % 3) as u16
                        } else {
                            (i % 63) as u16
                        }
                    })
                    .collect();
                for dead in [None, Some(&[][..]), Some(&all[..]), Some(&even[..])] {
                    for bad in [None, Some(63u16), Some(999u16)] {
                        let mut inputs = sources.clone();
                        if let Some(r) = bad {
                            inputs.insert(inputs.len() / 2, r);
                        }
                        let mut old = base.clone();
                        let mut new = base.clone();
                        let (_, mut old_state) = split_vm(&mut old);
                        let (_, mut new_state) = split_vm(&mut new);
                        let expected = reference(&mut old_state, &inputs, dead);
                        let actual = collect_register_values(&mut new_state, 0, &inputs, dead);
                        assert_eq!(actual, expected, "n={n} repeated={repeated} bad={bad:?}");
                        for r in 0..64 {
                            assert_eq!(
                                get_reg_ref(&new_state, 0, r),
                                get_reg_ref(&old_state, 0, r),
                                "register {r}, n={n}"
                            );
                        }
                        cases += 1;
                    }
                }
            }
        }
        assert_eq!(cases, 264);
    }

    #[test]
    fn materializing_builtins_require_and_charge_live_vm_state() {
        let mut vm = builtin_test_vm();
        vm.config.quotas.max_steps = 7;
        let (_, mut state) = split_vm(&mut vm);
        let args = [
            Value::Text("abcdef".to_string()),
            Value::U32(1),
            Value::U32(4),
        ];
        let result = eval_compiler_text_builtin(&mut state, "text_slice", &args).expect("slice");
        assert_eq!(result, option_value(Some(Value::Text("bcd".to_string()))));
        assert_eq!(*state.steps, 3);
        let args = [Value::Bytes(vec![1, 2]), Value::Bytes(vec![3, 4])];
        let result =
            eval_compiler_bytes_builtin(&mut state, "bytes_extend", &args).expect("extend");
        assert_eq!(result, Value::Bytes(vec![1, 2, 3, 4]));
        assert_eq!(*state.steps, 7);
        let err = eval_compiler_bytes_builtin(
            &mut state,
            "bytes_push",
            &[Value::Bytes(vec![1]), Value::U32(2)],
        )
        .expect_err("must reject before materializing beyond budget");
        assert!(matches!(
            err,
            RuntimeError::QuotaExceeded(QuotaExceeded {
                kind: QuotaKind::Steps,
                ..
            })
        ));
        assert_eq!(*state.steps, 7, "failed charge must not mutate counter");
    }

    #[test]
    fn model_d_materialization_work_checked_overflow_fails_closed() {
        let mut callstack = Vec::new();
        let config = ExecutionConfig::for_context(ExecutionContext::VerifiedLocal);
        let mut effect_calls = 0usize;
        let mut steps = 0usize;
        let mut calls = 0usize;
        let mut peak_frames = 0usize;
        let symbols = RuntimeSymbolTable::default();
        let mut prng_state = 0u64;
        let mut arg_governor = None;
        let mut state = ExecState {
            callstack: &mut callstack,
            config: &config,
            effect_calls: &mut effect_calls,
            steps: &mut steps,
            calls: &mut calls,
            peak_frames: &mut peak_frames,
            symbols: &symbols,
            prng_state: &mut prng_state,
            arg_governor: &mut arg_governor,
        };
        let err = charge_materialization_work(&mut state, usize::MAX, 1)
            .expect_err("overflow must fail closed");
        assert_eq!(
            err,
            RuntimeError::QuotaExceeded(QuotaExceeded {
                kind: QuotaKind::Steps,
                limit: config.quotas.max_steps,
                used: usize::MAX,
            })
        );
        assert_eq!(*state.steps, 0, "failed charge must not mutate steps");
    }

    /// SHF-RF B1/Z2 (#2037): regression coverage for removing the per-instruction
    /// `FunctionBytecode` deep clone. The dispatch loop borrows the VM's own
    /// function table (shared) next to its split execution state; the table is
    /// never cloned or moved and stays owned by the VM. These tests pin
    /// observable behaviour (results,
    /// counters, error classes) and the integrity of the function table on
    /// success and on every failure path. Expected counters are derived from
    /// program structure or measured inside the test, never hard-coded.
    mod shf_rf_b1_tests {
        use super::*;

        /// Order-independent fingerprint of a function table: name, code
        /// bytes, string constants and instruction start of every function.
        fn table_fingerprint(
            functions: &HashMap<String, FunctionBytecode>,
        ) -> Vec<(String, Vec<u8>, Vec<String>, usize)> {
            let mut out: Vec<_> = functions
                .iter()
                .map(|(k, f)| (k.clone(), f.code.clone(), f.strings.clone(), f.instr_start))
                .collect();
            out.sort();
            out
        }

        /// Runs `main` and asserts the VM still owns the complete, unchanged
        /// function table afterwards, whatever the outcome.
        fn run_main_keeping_table(
            bytes: &[u8],
            config: ExecutionConfig,
        ) -> (VM, Result<(), RuntimeError>) {
            let expected = table_fingerprint(&parse_semcode(bytes).expect("parse").functions);
            let (vm, result) = run_semcode_for_test(bytes, config);
            assert_eq!(
                table_fingerprint(&vm.functions),
                expected,
                "vm.functions must stay owned and intact after {result:?}"
            );
            (vm, result)
        }

        fn local_config() -> ExecutionConfig {
            ExecutionConfig::for_context(ExecutionContext::VerifiedLocal)
        }

        fn generous_config() -> ExecutionConfig {
            let mut config = local_config();
            config.quotas.max_steps = 10_000_000;
            config.quotas.max_calls = 1_000_000;
            config
        }

        // R-B1-01: ordinary execution and returned values are unchanged.
        #[test]
        fn b1_basic_execution_and_return_values() {
            let src = r#"
                fn twice(x: i32) -> i32 { return x * 2; }
                fn main() {
                    let a: i32 = twice(21);
                    assert(a == 42);
                    let t: text = "ab";
                    assert(text_len(t + "cd") == 4u32);
                    return;
                }
            "#;
            let bytes = compile_program_to_semcode(src).expect("compile");
            let (vm, result) = run_main_keeping_table(&bytes, local_config());
            assert_eq!(result, Ok(()));
            assert_eq!(vm.calls, 1, "one non-root call to `twice`");
        }

        // R-B1-02: nested calls resolve through the intact table; Calls are
        // charged once per non-root frame push.
        #[test]
        fn b1_nested_calls_resolve_and_charge_calls() {
            let src = r#"
                fn c(x: i32) -> i32 { return x + 1; }
                fn b(x: i32) -> i32 { return c(x) + 1; }
                fn a(x: i32) -> i32 { return b(x) + 1; }
                fn main() {
                    let mut i: i32 = 0;
                    let mut acc: i32 = 0;
                    while i < 10 {
                        acc = acc + a(0);
                        i = i + 1;
                    }
                    assert(acc == 30);
                    return;
                }
            "#;
            let bytes = compile_program_to_semcode(src).expect("compile");
            let (vm, result) = run_main_keeping_table(&bytes, local_config());
            assert_eq!(result, Ok(()));
            assert_eq!(vm.calls, 30, "10 iterations x (a, b, c)");
            assert!(vm.callstack.is_empty());
        }

        // R-B1-03: closure calls resolve their target function, use captured
        // values, and go through the same push_frame path (Calls charged).
        #[test]
        fn b1_closure_call_resolves_target_and_captures() {
            let src = r#"
                fn main() {
                    let offset: i32 = 5;
                    let add: Closure(i32 -> i32) = (x => x + offset);
                    assert(add(2) == 7);
                    assert(add(10) == 15);
                    return;
                }
            "#;
            let bytes = compile_program_to_semcode(src).expect("compile");
            let (vm, result) = run_main_keeping_table(&bytes, local_config());
            assert_eq!(result, Ok(()));
            assert_eq!(vm.calls, 2, "each closure invocation pushes one frame");
        }

        // R-B1-04: exact Steps boundary - success at the measured count,
        // QuotaExceeded{Steps, S-1, S} one below it, committed counter S-1.
        #[test]
        fn b1_steps_exact_boundary_is_unchanged() {
            let src = r#"
                fn inc(x: u32) -> u32 { return x + 1u32; }
                fn main() {
                    let mut i: u32 = 0u32;
                    while i < 20u32 { i = inc(i); }
                    return;
                }
            "#;
            let bytes = compile_program_to_semcode(src).expect("compile");
            let (measured, ok) = run_main_keeping_table(&bytes, generous_config());
            assert_eq!(ok, Ok(()));
            let steps = measured.steps;
            assert!(steps > 1);

            let mut exact = generous_config();
            exact.quotas.max_steps = steps;
            let (vm, result) = run_main_keeping_table(&bytes, exact);
            assert_eq!(result, Ok(()));
            assert_eq!(vm.steps, steps);

            let mut below = generous_config();
            below.quotas.max_steps = steps - 1;
            let (vm, result) = run_main_keeping_table(&bytes, below);
            assert_eq!(
                result,
                Err(RuntimeError::QuotaExceeded(QuotaExceeded {
                    kind: QuotaKind::Steps,
                    limit: steps - 1,
                    used: steps,
                }))
            );
            assert_eq!(vm.steps, steps - 1, "the rejected opcode is not committed");
        }

        // R-B1-05: cumulative Calls boundary, root-call exemption and the
        // Frames boundary are unchanged.
        #[test]
        fn b1_calls_and_frames_boundaries_are_unchanged() {
            let calls_src = r#"
                fn f() { return; }
                fn main() {
                    let mut i: i32 = 0;
                    while i < 7 { f(); i = i + 1; }
                    return;
                }
            "#;
            let bytes = compile_program_to_semcode(calls_src).expect("compile");
            let (vm, ok) = run_main_keeping_table(&bytes, local_config());
            assert_eq!(ok, Ok(()));
            assert_eq!(vm.calls, 7, "root frame is exempt; 7 calls to f");
            let mut limited = local_config();
            limited.quotas.max_calls = 6;
            let (_, result) = run_main_keeping_table(&bytes, limited);
            assert_eq!(
                result,
                Err(RuntimeError::QuotaExceeded(QuotaExceeded {
                    kind: QuotaKind::Calls,
                    limit: 6,
                    used: 7,
                }))
            );

            let root_only = compile_program_to_semcode("fn main() { return; }").expect("compile");
            let (vm, ok) = run_main_keeping_table(&root_only, local_config());
            assert_eq!(ok, Ok(()));
            assert_eq!(vm.calls, 0, "the root/entry frame never charges Calls");

            // down(5) needs main + down(5) .. down(0) = 7 frames.
            let frames_src = r#"
                fn down(n: i32) -> i32 { if n == 0 { return 0; } return 1 + down(n - 1); }
                fn main() { assert(down(5) == 5); return; }
            "#;
            let bytes = compile_program_to_semcode(frames_src).expect("compile");
            let mut exact = local_config();
            exact.quotas.max_frames = 7;
            exact.quotas.max_stack_depth = 7;
            let (_, ok) = run_main_keeping_table(&bytes, exact);
            assert_eq!(ok, Ok(()));
            let mut below = exact;
            below.quotas.max_frames = 6;
            below.quotas.max_stack_depth = 6;
            let (_, result) = run_main_keeping_table(&bytes, below);
            assert_eq!(
                result,
                Err(RuntimeError::QuotaExceeded(QuotaExceeded {
                    kind: QuotaKind::Frames,
                    limit: 6,
                    used: 7,
                }))
            );
        }

        // M2 (#2036 x Z2): `peak_frames` is observed once, after a successful
        // push in the single admission path `push_frame_in`. The root frame
        // counts, returns never lower the high-water mark, and a frame rejected
        // by the Frames quota is never counted.
        #[test]
        fn b1_peak_frames_is_recorded_by_push_frame_in() {
            let root_only = compile_program_to_semcode("fn main() { return; }").expect("compile");
            let (vm, ok) = run_main_keeping_table(&root_only, local_config());
            assert_eq!(ok, Ok(()));
            assert_eq!(vm.peak_frames, 1, "the root frame counts toward the peak");

            // down(5) needs main + down(5) .. down(0) = 7 frames.
            let frames_src = r#"
                fn down(n: i32) -> i32 { if n == 0 { return 0; } return 1 + down(n - 1); }
                fn main() { assert(down(5) == 5); return; }
            "#;
            let bytes = compile_program_to_semcode(frames_src).expect("compile");
            let (vm, ok) = run_main_keeping_table(&bytes, local_config());
            assert_eq!(ok, Ok(()));
            assert_eq!(
                vm.peak_frames, 7,
                "returns must not lower the high-water mark"
            );
            assert_eq!(vm.callstack.len(), 0);

            let mut limited = local_config();
            limited.quotas.max_frames = 6;
            limited.quotas.max_stack_depth = 6;
            let (vm, result) = run_main_keeping_table(&bytes, limited);
            assert_eq!(
                result,
                Err(RuntimeError::QuotaExceeded(QuotaExceeded {
                    kind: QuotaKind::Frames,
                    limit: 6,
                    used: 7,
                }))
            );
            assert_eq!(vm.peak_frames, 6, "a rejected frame is never counted");
            assert_eq!(
                vm.calls, 5,
                "only the five admitted non-root frames charge Calls"
            );
        }

        // R-B1-06: write-site borrow conflicts still trap deterministically
        // (write-site metadata is now read through the borrowed function).
        #[test]
        fn b1_ownership_conflict_trap_is_unchanged() {
            let bytes = ownership_write_overlap_bytes(&[0], &[0]);
            let (_, result) = run_main_keeping_table(&bytes, local_config());
            let err = result.expect_err("overlapping write must fail");
            assert!(matches!(
                err,
                RuntimeError::Trap(RuntimeTrap::BorrowWriteConflict)
            ));
            assert_eq!(format!("{err}"), "write path overlaps active borrow");
        }

        // R-B1-07: a failing host effect propagates its error, keeps effect
        // charging (capability check, then charge, then host call) and leaves
        // the function table intact.
        #[test]
        fn b1_host_failure_propagates_and_keeps_table() {
            let src = r#"
                fn main() {
                    let a: text = args_read(0u32);
                    return;
                }
            "#;
            let bytes = compile_program_to_semcode(src).expect("compile");
            let program = parse_semcode(&bytes).expect("parse");
            let expected = table_fingerprint(&program.functions);
            let mut vm = VM {
                functions: program.functions,
                callstack: Vec::new(),
                config: local_config(),
                effect_calls: 0,
                steps: 0,
                calls: 0,
                peak_frames: 0,
                symbols: program.runtime_symbols,
                prng_state: 0,
                arg_governor: None,
            };
            let capabilities = prom_cap::CapabilityManifest::for_application_profile(
                prom_cap::ApplicationCapabilityProfile::CliReadOnly,
            );
            let mut host = ScriptedApplicationHost {
                read_ok: false,
                writes: Vec::new(),
            };
            let quotas = vm.config.quotas;
            let mut bridge = ApplicationVmHost {
                host: &mut host,
                capabilities: &capabilities,
                observed: false,
                quotas,
                effect_calls: 0,
            };
            let result = push_frame(&mut vm, "main", Vec::new(), None).and_then(|()| {
                let mut observation = HelloObservationRuntime::discard();
                exec_loop(&mut vm, &mut bridge, &mut observation).map(|_| ())
            });
            match result {
                Err(RuntimeError::HostAbi(abi)) => {
                    assert_eq!(abi.call, HostCallId::ArgsRead);
                    assert_eq!(abi.kind, AbiFailureKind::Unavailable);
                }
                other => panic!("expected HostAbi(ArgsRead), got {other:?}"),
            }
            assert_eq!(
                bridge.effect_calls, 1,
                "the effect is charged before the host call"
            );
            assert_eq!(table_fingerprint(&vm.functions), expected);
        }

        // R-B1-08: the function table is never detached or replaced - it is
        // intact after success, after Result::Err from a quota, and after
        // Result::Err from a trap. There is no restoration step in this design.
        #[test]
        fn b1_function_table_is_never_detached() {
            let src = r#"
                fn helper(x: i32) -> i32 { return x + 1; }
                fn main() { assert(helper(1) == 3); return; }
            "#;
            let bytes = compile_program_to_semcode(src).expect("compile");
            let (_, trapped) = run_main_keeping_table(&bytes, local_config());
            assert!(matches!(trapped, Err(RuntimeError::Trap(_))));

            let mut no_steps = local_config();
            no_steps.quotas.max_steps = 0;
            let (_, rejected) = run_main_keeping_table(&bytes, no_steps);
            assert!(matches!(rejected, Err(RuntimeError::QuotaExceeded(_))));

            let ok_src = compile_program_to_semcode(
                "fn helper(x: i32) -> i32 { return x + 1; } fn main() { assert(helper(1) == 2); return; }",
            )
            .expect("compile");
            let (_, ok) = run_main_keeping_table(&ok_src, local_config());
            assert_eq!(ok, Ok(()));
        }

        // R-B1-09: the profiled entry point shares the dispatch loop and
        // records exactly the Steps the ordinary path commits.
        #[cfg(feature = "vm-profile")]
        #[test]
        fn b1_profiled_path_matches_ordinary_steps() {
            let src = r#"
                fn inc(x: u32) -> u32 { return x + 1u32; }
                fn main() {
                    let mut i: u32 = 0u32;
                    while i < 5u32 { i = inc(i); }
                    return;
                }
            "#;
            let bytes = compile_program_to_semcode(src).expect("compile");
            let (vm, ok) = run_main_keeping_table(&bytes, local_config());
            assert_eq!(ok, Ok(()));
            let token = sm_verify::verify_semcode_token(&bytes).expect("verify");
            let entry = token.require_entry("main").expect("main");
            let profile = run_verified_entry_semcode_with_profile(&entry, local_config())
                .expect("profiled run");
            assert_eq!(profile.total_instructions(), vm.steps as u64);
        }
    }

    /// SHF-P3 (#2037): copy-on-write sequence storage keeps independent value
    /// semantics. Every program asserts its own expected values; a failed
    /// `assert` traps and fails the test.
    mod shf_p3_cow_tests {
        use super::*;

        fn run_ok(src: &str) -> VM {
            let bytes = compile_program_to_semcode(src).expect("compile");
            let mut config = ExecutionConfig::for_context(ExecutionContext::VerifiedLocal);
            config.quotas.max_steps = 10_000_000;
            let (vm, result) = run_semcode_for_test(&bytes, config);
            assert_eq!(result, Ok(()), "program must run to completion");
            vm
        }

        #[test]
        fn copy_then_push_leaves_the_original_unchanged() {
            run_ok(
                "fn main() {\n    let a: Sequence(i32) = [1, 2, 3];\n    let mut b: Sequence(i32) = a;\n    b = push(b, 4);\n    assert(len(a) == 3);\n    assert(a[0] == 1 && a[1] == 2 && a[2] == 3);\n    assert(len(b) == 4);\n    assert(b[3] == 4);\n    return;\n}\n",
            );
        }

        #[test]
        fn retained_historical_versions_stay_intact() {
            run_ok(
                "fn main() {\n    let mut xs: Sequence(i32) = [];\n    let mut hist: Sequence(Sequence(i32)) = [];\n    let mut i: i32 = 0;\n    while i < 20 {\n        xs = push(xs, i);\n        hist = push(hist, xs);\n        i = i + 1;\n    }\n    let h0: Sequence(i32) = hist[0];\n    let h19: Sequence(i32) = hist[19];\n    assert(len(h0) == 1 && h0[0] == 0);\n    assert(len(h19) == 20 && h19[19] == 19);\n    return;\n}\n",
            );
        }

        #[test]
        fn nested_sequences_are_independent_after_inner_update() {
            run_ok(
                "fn main() {\n    let mut inner: Sequence(i32) = [1];\n    let mut outer: Sequence(Sequence(i32)) = [];\n    outer = push(outer, inner);\n    inner = push(inner, 2);\n    let first: Sequence(i32) = outer[0];\n    assert(len(first) == 1);\n    assert(len(inner) == 2);\n    let snapshot: Sequence(Sequence(i32)) = outer;\n    outer = push(outer, [9]);\n    assert(len(snapshot) == 1);\n    assert(len(outer) == 2);\n    return;\n}\n",
            );
        }

        #[test]
        fn function_boundaries_and_closures_see_independent_values() {
            run_ok(
                "fn grow(xs: Sequence(i32)) -> Sequence(i32) {\n    let mut ys: Sequence(i32) = xs;\n    ys = push(ys, 7);\n    return ys;\n}\nfn main() {\n    let a: Sequence(i32) = [1];\n    let b: Sequence(i32) = grow(a);\n    assert(len(a) == 1);\n    assert(len(b) == 2 && b[1] == 7);\n    let n: i32 = len(a);\n    let f: Closure(i32 -> i32) = (x => x + n);\n    let c: Sequence(i32) = grow(b);\n    assert(f(0) == 1);\n    assert(len(b) == 2 && len(c) == 3);\n    return;\n}\n",
            );
        }

        #[test]
        fn pop_and_prepend_on_shared_values_do_not_mutate_the_source() {
            run_ok(
                "fn main() {\n    let a: Sequence(i32) = [1, 2, 3];\n    let b: Sequence(i32) = pop(a);\n    let c: Sequence(i32) = prepend(a, 0);\n    assert(len(a) == 3 && a[2] == 3);\n    assert(len(b) == 2);\n    assert(len(c) == 4 && c[0] == 0 && c[3] == 3);\n    return;\n}\n",
            );
        }

        #[test]
        fn shared_storage_is_physically_shared_but_logically_equal() {
            // Direct Value-level check: cloning shares the buffer; an update via
            // make_mut on a shared buffer leaves the other owner untouched.
            let a = Value::Sequence(Arc::new(vec![Value::I32(1), Value::I32(2)]));
            let b = a.clone();
            if let (Value::Sequence(x), Value::Sequence(y)) = (&a, &b) {
                assert!(Arc::ptr_eq(x, y), "a logical copy shares storage");
            }
            let Value::Sequence(mut buf) = b else {
                unreachable!()
            };
            Arc::make_mut(&mut buf).push(Value::I32(3));
            let c = Value::Sequence(buf);
            assert_eq!(
                a,
                Value::Sequence(Arc::new(vec![Value::I32(1), Value::I32(2)]))
            );
            assert_eq!(
                c,
                Value::Sequence(Arc::new(vec![Value::I32(1), Value::I32(2), Value::I32(3)]))
            );
        }
    }

    /// SHF-P3 (#2037): verified consumption. The plan is checked directly, and every
    /// program is executed twice - with the plan and with an empty plan - under every
    /// Steps limit, so a failure lands on every instruction including the ones between
    /// a consumption and its restoring STORE_VAR. Outcome and counters must match.
    mod shf_p3_consume_tests {
        use super::*;

        fn compile(src: &str) -> Vec<u8> {
            compile_program_to_semcode(src).expect("compile")
        }

        fn plan_sites(src: &str) -> Vec<(String, usize, ConsumeSite)> {
            let program = parse_semcode(&compile(src)).expect("parse");
            let plan = ConsumptionPlan::build(&program.functions);
            let mut out: Vec<_> = plan
                .sites
                .iter()
                .flat_map(|(n, s)| s.iter().map(move |(pc, k)| (n.clone(), *pc, *k)))
                .collect();
            out.sort_by_key(|(n, pc, _)| (n.clone(), *pc));
            out
        }

        fn run_with(
            bytes: &[u8],
            config: ExecutionConfig,
            planned: bool,
        ) -> (Result<(), RuntimeError>, usize, usize, usize) {
            let program = parse_semcode(bytes).expect("parse");
            let mut vm = VM {
                functions: program.functions,
                callstack: Vec::new(),
                config,
                effect_calls: 0,
                steps: 0,
                calls: 0,
                symbols: program.runtime_symbols,
                prng_state: 0,
                peak_frames: 0,
                arg_governor: None,
            };
            let result = push_frame(&mut vm, "main", Vec::new(), None).and_then(|()| {
                let (functions, mut state) = split_vm(&mut vm);
                let plan = if planned {
                    ConsumptionPlan::build(functions)
                } else {
                    ConsumptionPlan::default()
                };
                let mut host = UnavailableVmHost;
                let mut observation = HelloObservationRuntime::discard();
                let mut profile = NoopOpcodeProfile;
                exec_loop_on(
                    &mut state,
                    functions,
                    &plan,
                    &mut host,
                    &mut observation,
                    &mut profile,
                )
                .map(|_| ())
            });
            (result, vm.steps, vm.calls, vm.peak_frames)
        }

        fn config(steps: usize) -> ExecutionConfig {
            let mut c = ExecutionConfig::for_context(ExecutionContext::VerifiedLocal);
            c.quotas.max_steps = steps;
            c
        }

        /// Planned and unplanned execution agree at every Steps limit (and unlimited).
        fn assert_equivalent_under_every_steps_limit(src: &str, expect_ok: bool) {
            let bytes = compile(src);
            let full = run_with(&bytes, config(10_000_000), false);
            assert_eq!(
                full.0.is_ok(),
                expect_ok,
                "unplanned reference outcome: {:?}",
                full.0
            );
            assert_eq!(
                run_with(&bytes, config(10_000_000), true),
                full,
                "planned run must equal unplanned run"
            );
            for limit in 1..=full.1 + 1 {
                assert_eq!(
                    run_with(&bytes, config(limit), true),
                    run_with(&bytes, config(limit), false),
                    "planned and unplanned runs differ at max_steps = {limit}"
                );
            }
        }

        const LOOP: &str = "fn main() {\n    let mut xs: Sequence(i32) = [];\n    let mut i: i32 = 0;\n    while i < 12 {\n        xs = push(xs, i * 2);\n        i = i + 1;\n    }\n    assert(len(xs) == 12);\n    assert(xs[11] == 22);\n    return;\n}\n";

        /// SHF-P3-FIX1: the indexed planner accepts exactly the sites of the
        /// pre-FIX1 planner (`plan_function_reference`) for every function.
        fn assert_planners_agree(bytes: &[u8]) -> usize {
            let program = parse_semcode(bytes).expect("parse");
            let mut accepted = 0;
            for (name, f) in &program.functions {
                let fast = plan_function(f);
                assert_eq!(
                    fast,
                    plan_function_reference(f),
                    "planners differ in {name}"
                );
                accepted += fast.len() / 3;
            }
            accepted
        }

        fn ir_main(instrs: Vec<IrInstr>) -> Result<Vec<u8>, String> {
            let main = IrFunction {
                name: "main".to_string(),
                instrs,
                ownership_events: Vec::new(),
                params: Vec::new(),
            };
            emit_ir_to_semcode(&[main], false).map_err(|e| format!("{e:?}"))
        }

        #[test]
        fn indexed_planner_matches_reference_on_source_corpus() {
            let accumulate = |k: usize| {
                let body: String = (0..k)
                    .map(|i| format!("    xs = push(xs, {i});\n"))
                    .collect();
                format!(
                    "fn g() -> i32 {{\n    let mut xs: Sequence(i32) = [];\n{body}    return len(xs);\n}}\n\
                     fn h() -> i32 {{\n    let mut xs: Sequence(i32) = [];\n{body}    return len(xs);\n}}\n\
                     fn main() {{\n    return;\n}}\n"
                )
            };
            let rejected = |k: usize| {
                let body: String = (0..k)
                    .map(|i| format!("    xs = push([7], {i});\n"))
                    .collect();
                format!("fn main() {{\n    let mut xs: Sequence(i32) = [];\n{body}    assert(len(xs) == 2);\n    return;\n}}\n")
            };
            let cases: Vec<(String, usize)> = vec![
                (LOOP.to_string(), 1),
                (accumulate(300), 600),
                (rejected(300), 0),
                ("fn f(xs: Sequence(i32)) -> Sequence(i32) {\n    return push(xs, 1);\n}\nfn main() {\n    let a: Sequence(i32) = f([]);\n    assert(len(a) == 1);\n    return;\n}\n".to_string(), 0),
                ("fn main() {\n    let mut xs: Sequence(i32) = [5];\n    xs = push(xs, len(xs));\n    xs = push(xs, xs[0]);\n    assert(len(xs) == 3);\n    return;\n}\n".to_string(), 0),
                ("fn main() {\n    let mut xs: Sequence(i32) = [];\n    let mut i: i32 = 0;\n    while i < 9 {\n        if i % 2 == 0 { xs = push(xs, i); } else { xs = push(xs, 0 - i); }\n        i = i + 1;\n    }\n    let ys: Sequence(i32) = xs;\n    xs = push(xs, 1);\n    assert(len(ys) == 9);\n    return;\n}\n".to_string(), 3),
                ("fn main() {\n    let mut pair: (i32, i32) = (1, 2);\n    let mut xs: Sequence(i32) = [];\n    xs = push(xs, 1);\n    let (ref left, _) = pair;\n    xs = push(xs, left);\n    pair = (3, 4);\n    return;\n}\n".to_string(), 2),
            ];
            for (src, expect) in cases {
                let bytes = compile(&src);
                assert!(verify_semcode_token(&bytes).is_ok(), "not admitted: {src}");
                assert_eq!(assert_planners_agree(&bytes), expect, "{src}");
            }
        }

        /// Shaped instruction streams. Every case is a planner-oracle check (exact
        /// site maps on the decoded stream). Only cases that pass explicit verifier
        /// admission are additionally executed planned vs unplanned; the cases in
        /// `PLANNER_ONLY` read a register before it is defined and are rejected by
        /// the verifier, so they establish planner equivalence only.
        #[test]
        fn indexed_planner_matches_reference_on_shaped_bytecode() {
            const PLANNER_ONLY: [usize; 2] = [2, 3];
            use IrInstr as I;
            let lv = |dst, n: &str| I::LoadVar {
                dst,
                name: n.to_string(),
            };
            let sv = |n: &str, src| I::StoreVar {
                name: n.to_string(),
                src,
                activation_site: None,
                write_site: None,
            };
            let push = |dst, seq, val| I::SequencePush { dst, seq, val };
            let label = |n: &str| I::Label {
                name: n.to_string(),
            };
            let cases: Vec<(Vec<IrInstr>, usize)> = vec![
                // registers reused by two accumulators: C1/C2 reject both
                (
                    vec![
                        lv(11, "s"),
                        push(12, 11, 19),
                        sv("s", 12),
                        lv(11, "s"),
                        push(12, 11, 19),
                        sv("s", 12),
                    ],
                    0,
                ),
                // rX == rV inside one instruction
                (vec![lv(11, "s"), push(12, 11, 11), sv("s", 12)], 0),
                // rX also read by another instruction
                (
                    vec![
                        I::MakeSequence {
                            dst: 5,
                            items: vec![11],
                        },
                        lv(11, "s"),
                        push(12, 11, 19),
                        sv("s", 12),
                    ],
                    0,
                ),
                // jump target inside (a, c]
                (
                    vec![
                        I::Jmp { label: "m".into() },
                        lv(11, "s"),
                        label("m"),
                        push(12, 11, 19),
                        sv("s", 12),
                    ],
                    0,
                ),
                // barrier between a and b
                (
                    vec![
                        lv(11, "s"),
                        I::JmpIf {
                            cond: 19,
                            label: "e".into(),
                        },
                        push(12, 11, 19),
                        sv("s", 12),
                        label("e"),
                    ],
                    0,
                ),
                // backward jump to before a
                (
                    vec![
                        label("top"),
                        lv(11, "s"),
                        push(12, 11, 19),
                        sv("s", 12),
                        I::JmpIf {
                            cond: 19,
                            label: "top".into(),
                        },
                    ],
                    1,
                ),
                // intervening read / write of the local
                (
                    vec![lv(11, "s"), lv(13, "s"), push(12, 11, 19), sv("s", 12)],
                    0,
                ),
                (
                    vec![lv(11, "s"), sv("s", 19), push(12, 11, 19), sv("s", 12)],
                    0,
                ),
                // the nearest LOAD_VAR into rX loads another local
                (
                    vec![lv(11, "s"), lv(11, "t"), push(12, 11, 19), sv("s", 12)],
                    0,
                ),
                // independent accumulators on distinct registers
                (
                    vec![
                        lv(11, "s"),
                        push(12, 11, 19),
                        sv("s", 12),
                        lv(13, "s"),
                        push(14, 13, 19),
                        sv("s", 14),
                    ],
                    2,
                ),
                // admitted form of case 2: rX read by another instruction after a
                (
                    vec![
                        lv(11, "s"),
                        I::MakeSequence {
                            dst: 5,
                            items: vec![11],
                        },
                        push(12, 11, 19),
                        sv("s", 12),
                    ],
                    0,
                ),
                // admitted form of case 3: a backward jump targets b, with no
                // barrier between a and b (C4 alone rejects)
                (
                    vec![
                        lv(11, "s"),
                        label("m"),
                        push(12, 11, 19),
                        sv("s", 12),
                        I::JmpIf {
                            cond: 19,
                            label: "m".into(),
                        },
                    ],
                    0,
                ),
            ];
            for (i, (body, expect)) in cases.into_iter().enumerate() {
                let mut instrs = vec![
                    I::MakeSequence {
                        dst: 0,
                        items: vec![],
                    },
                    sv("s", 0),
                    sv("t", 0),
                    I::LoadI32 { dst: 19, val: 1 },
                ];
                instrs.extend(body);
                instrs.push(I::Ret { src: None });
                let bytes = ir_main(instrs).expect("emit");
                let admitted = verify_semcode_token(&bytes).is_ok();
                assert_eq!(admitted, !PLANNER_ONLY.contains(&i), "case {i} admission");
                assert_eq!(assert_planners_agree(&bytes), expect, "case {i}");
                if admitted {
                    for limit in 1..=64 {
                        assert_eq!(
                            run_with(&bytes, config(limit), true),
                            run_with(&bytes, config(limit), false),
                            "case {i} differs at max_steps = {limit}"
                        );
                    }
                }
            }
        }

        /// Deterministic random instruction streams over a tiny register, local
        /// and label pool, so operand collisions and jumps are frequent. These are
        /// planner-oracle checks on decoded streams only: verifier admission is not
        /// checked and no stream is executed.
        #[test]
        fn indexed_planner_matches_reference_on_random_streams() {
            use IrInstr as I;
            let mut seed: u64 = 0x5EED_F1C5;
            let mut next = |n: u64| {
                seed = seed
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                ((seed >> 33) % n) as u16
            };
            let names = ["s", "t"];
            let (mut programs, mut accepted) = (0, 0);
            for _ in 0..3000 {
                let mut instrs = vec![I::MakeSequence {
                    dst: 0,
                    items: vec![],
                }];
                let mut fresh = 100;
                for _ in 0..4 + next(28) {
                    // an accumulator triple on fresh registers, sometimes reusing
                    // the previous triple's registers or a pool register as rV
                    if next(3) == 0 {
                        if next(4) != 0 {
                            fresh += 2;
                        }
                        let n: String = names[next(2) as usize].into();
                        instrs.push(I::LoadVar {
                            dst: fresh,
                            name: n.clone(),
                        });
                        instrs.push(I::SequencePush {
                            dst: fresh + 1,
                            seq: fresh,
                            val: 10 + next(6),
                        });
                        instrs.push(I::StoreVar {
                            name: n,
                            src: fresh + 1,
                            activation_site: None,
                            write_site: None,
                        });
                    }
                    instrs.push(match next(9) {
                        0 | 1 => I::LoadVar {
                            dst: 10 + next(6),
                            name: names[next(2) as usize].into(),
                        },
                        2 | 3 => I::StoreVar {
                            name: names[next(2) as usize].into(),
                            src: 10 + next(6),
                            activation_site: None,
                            write_site: None,
                        },
                        4 | 5 => I::SequencePush {
                            dst: 10 + next(6),
                            seq: 10 + next(6),
                            val: 10 + next(6),
                        },
                        6 => I::Jmp {
                            label: format!("l{}", next(3)),
                        },
                        7 => I::JmpIf {
                            cond: 10 + next(6),
                            label: format!("l{}", next(3)),
                        },
                        _ => I::LoadI32 {
                            dst: 10 + next(6),
                            val: next(8) as i32,
                        },
                    });
                    if next(5) == 0 {
                        let at = next(instrs.len() as u64) as usize + 1;
                        instrs.insert(at.min(instrs.len()), I::Ret { src: None });
                    }
                }
                // labels at random positions, each exactly once
                for l in 0..3 {
                    let at = next(instrs.len() as u64) as usize + 1;
                    instrs.insert(
                        at.min(instrs.len()),
                        I::Label {
                            name: format!("l{l}"),
                        },
                    );
                }
                instrs.push(I::Ret { src: None });
                let Ok(bytes) = ir_main(instrs) else { continue };
                programs += 1;
                accepted += assert_planners_agree(&bytes);
            }
            assert!(
                programs > 2000 && accepted > 100,
                "{programs} programs, {accepted} accepted"
            );
        }

        #[test]
        fn accumulator_triple_is_planned() {
            let sites = plan_sites(LOOP);
            let kinds: Vec<_> = sites.iter().map(|(_, _, k)| *k).collect();
            assert_eq!(
                kinds,
                vec![
                    ConsumeSite::Local,
                    ConsumeSite::SequenceOperand,
                    ConsumeSite::StoreSource
                ]
            );
        }

        // GodMode CR-04: test physical copy amplification independently of Steps.
        // The assertions on source semantics and quota-boundary equivalence remain
        // meaningful even when the optimizer declines a site.
        #[test]
        fn pop_accumulator_avoids_quadratic_copying() {
            let src = "fn main() { let mut xs: Sequence(i32) = [1,2,3,4,5,6,7,8]; while len(xs) > 0 { xs = pop(xs); } assert(len(xs) == 0); return; }";
            let bytes = compile(src);
            assert!(verify_semcode_token(&bytes).is_ok());
            VM_TEST_SEQ_POP_COPIED_ELEMENTS.with(|c| c.set(0));
            let unplanned = run_with(&bytes, config(100_000), false);
            let reference_copies = VM_TEST_SEQ_POP_COPIED_ELEMENTS.with(|c| c.get());
            assert_eq!(unplanned.0, Ok(()));
            assert_eq!(reference_copies, 36);
            VM_TEST_SEQ_POP_COPIED_ELEMENTS.with(|c| c.set(0));
            let planned = run_with(&bytes, config(100_000), true);
            let planned_copies = VM_TEST_SEQ_POP_COPIED_ELEMENTS.with(|c| c.get());
            assert_eq!(planned, unplanned);
            assert_eq!(planned_copies, 0, "unnecessary physical sequence copies");
            assert_eq!(assert_planners_agree(&bytes), 1);
            assert_equivalent_under_every_steps_limit(src, true);
        }

        #[test]
        fn pop_accumulator_preserves_true_alias_and_trap_boundaries() {
            let src = "fn main() { let mut xs: Sequence(i32) = [1,2,3,4]; let alias: Sequence(i32) = xs; while len(xs) > 0 { xs = pop(xs); } assert(len(alias) == 4 && alias[3] == 4); assert(len(xs) == 0); return; }";
            let bytes = compile(src);
            assert!(verify_semcode_token(&bytes).is_ok());
            VM_TEST_SEQ_POP_COPIED_ELEMENTS.with(|c| c.set(0));
            assert_eq!(run_with(&bytes, config(100_000), true).0, Ok(()));
            assert_eq!(
                VM_TEST_SEQ_POP_COPIED_ELEMENTS.with(|c| c.get()),
                4,
                "a genuine alias requires one copy, later pops do not"
            );
            assert_equivalent_under_every_steps_limit(src, true);
            assert_equivalent_under_every_steps_limit(
                "fn main() { let mut xs: Sequence(i32) = []; xs = pop(xs); return; }",
                false,
            );
        }

        #[test]
        fn pop_accumulator_scaling_matches_quadratic_reference() {
            for n in [8usize, 16, 32, 64, 128] {
                let values = (1..=n).map(|i| i.to_string()).collect::<Vec<_>>().join(",");
                let src = format!("fn main() {{ let mut xs: Sequence(i32) = [{values}]; while len(xs) > 0 {{ xs = pop(xs); }} assert(len(xs) == 0); return; }}");
                let bytes = compile(&src);
                assert!(verify_semcode_token(&bytes).is_ok());
                assert_eq!(assert_planners_agree(&bytes), 1);
                VM_TEST_SEQ_POP_COPIED_ELEMENTS.with(|c| c.set(0));
                let reference = run_with(&bytes, config(100_000), false);
                let reference_copies = VM_TEST_SEQ_POP_COPIED_ELEMENTS.with(|c| c.get());
                assert_eq!(reference.0, Ok(()));
                assert_eq!(reference_copies, n * (n + 1) / 2);
                VM_TEST_SEQ_POP_COPIED_ELEMENTS.with(|c| c.set(0));
                let candidate = run_with(&bytes, config(100_000), true);
                let candidate_copies = VM_TEST_SEQ_POP_COPIED_ELEMENTS.with(|c| c.get());
                assert_eq!(reference, candidate);
                assert_eq!(candidate_copies, 0);
                eprintln!("pop n={n} reference_copied_elements={reference_copies} planned_copied_elements={candidate_copies} steps={} calls={} frames={}", candidate.1, candidate.2, candidate.3);
            }
        }

        #[test]
        fn pop_accumulator_rejects_unsafe_control_flow_and_uses() {
            use IrInstr as I;
            let lv = |dst, n: &str| I::LoadVar {
                dst,
                name: n.to_string(),
            };
            let sv = |n: &str, src| I::StoreVar {
                name: n.to_string(),
                src,
                activation_site: None,
                write_site: None,
            };
            let pop = || I::SequencePop { dst: 102, src: 101 };
            let cases = [
                (vec![lv(101, "s"), pop(), sv("s", 102)], 1),
                // Branch target inside the triple must prevent the local move.
                (
                    vec![
                        lv(101, "s"),
                        I::Label {
                            name: "middle".into(),
                        },
                        pop(),
                        sv("s", 102),
                        I::JmpIf {
                            cond: 3,
                            label: "middle".into(),
                        },
                    ],
                    0,
                ),
                // Another local access is observable before restoration.
                (vec![lv(101, "s"), lv(103, "s"), pop(), sv("s", 102)], 0),
                // A later use of the original register must not see a consumed value.
                (
                    vec![
                        lv(101, "s"),
                        pop(),
                        sv("s", 102),
                        I::SequenceLen { dst: 103, src: 101 },
                    ],
                    0,
                ),
                // Restoring another local is not an accumulator triple.
                (vec![lv(101, "s"), pop(), sv("t", 102)], 0),
                // Same destination and source is not accepted by this triple planner.
                (
                    vec![
                        lv(101, "s"),
                        I::SequencePop { dst: 101, src: 101 },
                        sv("s", 101),
                    ],
                    0,
                ),
            ];
            for (idx, (body, expected)) in cases.into_iter().enumerate() {
                let mut code = vec![
                    I::LoadI32 { dst: 1, val: 7 },
                    I::MakeSequence {
                        dst: 2,
                        items: vec![1, 1],
                    },
                    sv("s", 2),
                    I::LoadBool { dst: 3, val: false },
                ];
                code.extend(body);
                code.push(I::Ret { src: None });
                let bytes = ir_main(code).expect("emit");
                assert!(
                    verify_semcode_token(&bytes).is_ok(),
                    "case {idx} not admitted"
                );
                assert_eq!(assert_planners_agree(&bytes), expected, "case {idx}");
                let reference = run_with(&bytes, config(100_000), false);
                assert_eq!(reference.0, Ok(()), "case {idx}");
                for limit in 1..=reference.1 + 1 {
                    assert_eq!(
                        run_with(&bytes, config(limit), true),
                        run_with(&bytes, config(limit), false),
                        "case {idx}, limit {limit}"
                    );
                }
            }
        }

        #[test]
        fn returned_push_is_not_planned() {
            assert!(plan_sites("fn f(xs: Sequence(i32)) -> Sequence(i32) {\n    return push(xs, 1);\n}\nfn main() {\n    let a: Sequence(i32) = f([]);\n    assert(len(a) == 1);\n    return;\n}\n").is_empty());
        }

        #[test]
        fn self_referencing_value_is_not_planned() {
            assert!(plan_sites("fn main() {\n    let mut xs: Sequence(i32) = [5];\n    xs = push(xs, len(xs));\n    xs = push(xs, xs[0]);\n    assert(len(xs) == 3);\n    return;\n}\n").is_empty());
        }

        #[test]
        fn loop_accumulation_is_equivalent_at_every_failure_point() {
            assert_equivalent_under_every_steps_limit(LOOP, true);
        }

        #[test]
        fn aliasing_and_history_are_equivalent_at_every_failure_point() {
            assert_equivalent_under_every_steps_limit(
                "fn main() {\n    let a: Sequence(i32) = [1, 2, 3];\n    let mut b: Sequence(i32) = a;\n    b = push(b, 4);\n    let mut hist: Sequence(Sequence(i32)) = [];\n    hist = push(hist, b);\n    b = push(b, 5);\n    assert(len(a) == 3 && len(b) == 5);\n    let h: Sequence(i32) = hist[0];\n    assert(len(h) == 4);\n    return;\n}\n",
                true,
            );
        }

        #[test]
        fn call_inside_pushed_value_is_equivalent_at_every_failure_point() {
            assert_equivalent_under_every_steps_limit(
                "fn sq(i: i32) -> i32 { return i * i; }\nfn main() {\n    let mut xs: Sequence(i32) = [];\n    let mut i: i32 = 0;\n    while i < 8 {\n        xs = push(xs, sq(i));\n        i = i + 1;\n    }\n    assert(xs[7] == 49);\n    return;\n}\n",
                true,
            );
        }

        /// SHF-P3-FIX2: a function without a sequence update returns the empty plan
        /// before any index is built; every function's site map still equals the
        /// reference planner's, and admitted programs run identically planned and
        /// unplanned under every Steps limit.
        #[test]
        fn functions_without_sequence_update_plan_empty_and_match_reference() {
            let has_sequence_update = |f: &FunctionBytecode| {
                let mut instrs = Vec::new();
                scan_function_bytecode(f, Some(&mut instrs)).expect("decode");
                instrs
                    .iter()
                    .any(|i| matches!(i.opcode, Some(Opcode::SequencePush | Opcode::SequencePop)))
            };
            let check = |bytes: &[u8], expect_ok: bool| {
                assert!(verify_semcode_token(bytes).is_ok(), "not admitted");
                let program = parse_semcode(bytes).expect("parse");
                for (name, f) in &program.functions {
                    let fast = plan_function(f);
                    assert_eq!(
                        fast,
                        plan_function_reference(f),
                        "planners differ in {name}"
                    );
                    if !has_sequence_update(f) {
                        assert!(
                            fast.is_empty(),
                            "{name} has no sequence update but planned sites"
                        );
                    }
                }
                let full = run_with(bytes, config(10_000_000), false);
                assert_eq!(full.0.is_ok(), expect_ok, "{:?}", full.0);
                for limit in 1..=full.1 + 1 {
                    assert_eq!(
                        run_with(bytes, config(limit), true),
                        run_with(bytes, config(limit), false),
                        "planned and unplanned runs differ at max_steps = {limit}"
                    );
                }
                assert_planners_agree(bytes)
            };
            // minimal valid function
            let minimal = ir_main(vec![IrInstr::Ret { src: None }]).expect("emit");
            assert_eq!(check(&minimal, true), 0);
            // functions without SEQUENCE_PUSH, one called
            let no_push = "fn f(x: i32) -> i32 {\n    let mut y: i32 = x;\n    y = y + 1;\n    return y;\n}\nfn main() {\n    assert(f(1) == 2);\n    return;\n}\n";
            assert_eq!(check(&compile(no_push), true), 0);
            // many uncalled no-push functions, push functions with and without
            // accepted triples, and a called mixed main
            let uncalled: String = (0..40)
                .map(|j| format!("fn idle{j}(x: i32) -> i32 {{\n    let mut y: i32 = x;\n    y = y * {j};\n    return y;\n}}\n"))
                .collect();
            let mixed = format!(
                "{uncalled}fn no_triple() -> i32 {{\n    let mut xs: Sequence(i32) = [];\n    xs = push([7], 1);\n    xs = push(xs, len(xs));\n    return len(xs);\n}}\n\
                 fn with_triple(n: i32) -> i32 {{\n    let mut xs: Sequence(i32) = [];\n    let mut i: i32 = 0;\n    while i < n {{\n        xs = push(xs, i);\n        i = i + 1;\n    }}\n    return len(xs);\n}}\n\
                 fn main() {{\n    assert(idle3(2) == 6);\n    assert(no_triple() == 3);\n    assert(with_triple(6) == 6);\n    return;\n}}\n"
            );
            assert_eq!(check(&compile(&mixed), true), 1);
        }

        #[test]
        fn trap_between_consumption_and_restore_is_equivalent() {
            assert_equivalent_under_every_steps_limit(
                "fn v(i: i32) -> i32 {\n    assert(i != 5);\n    return i;\n}\nfn main() {\n    let mut xs: Sequence(i32) = [];\n    let mut i: i32 = 0;\n    while i < 9 {\n        xs = push(xs, v(i));\n        i = i + 1;\n    }\n    return;\n}\n",
                false,
            );
        }

        #[test]
        fn plan_is_scoped_to_its_own_program() {
            // Two different programs with the same entry name run back to back in one
            // thread: each execution builds its own plan from its own function table.
            let a = compile(LOOP);
            let b = compile("fn main() {\n    let mut ys: Sequence(i32) = [3];\n    ys = push(ys, len(ys));\n    assert(ys[1] == 1);\n    return;\n}\n");
            for _ in 0..3 {
                assert_eq!(run_with(&a, config(10_000_000), true).0, Ok(()));
                assert_eq!(run_with(&b, config(10_000_000), true).0, Ok(()));
            }
        }

        #[test]
        fn record_field_consumption_loop_equivalence_and_sweep() {
            let src = "record Lx { toks: Sequence(i32), pos: i32 }\n\
                       fn main() {\n\
                           let mut st: Lx = Lx { toks: [], pos: 0 };\n\
                           let mut i: i32 = 0;\n\
                           while i < 15 {\n\
                               st = st with { toks: push(st.toks, i * 2), pos: st.pos + 1 };\n\
                               i = i + 1;\n\
                           }\n\
                           assert(len(st.toks) == 15);\n\
                           assert(st.toks[14] == 28);\n\
                           assert(st.pos == 15);\n\
                           return;\n\
                       }\n";
            assert_equivalent_under_every_steps_limit(src, true);
        }

        #[test]
        fn record_field_aliasing_fallback_is_equivalent() {
            let src = "record Lx { toks: Sequence(i32), pos: i32 }\n\
                       fn main() {\n\
                           let mut st: Lx = Lx { toks: [], pos: 0 };\n\
                           let alias: Lx = st;\n\
                           let mut i: i32 = 0;\n\
                           while i < 5 {\n\
                               st = st with { toks: push(st.toks, i), pos: st.pos + 1 };\n\
                               i = i + 1;\n\
                           }\n\
                           assert(len(alias.toks) == 0);\n\
                           assert(len(st.toks) == 5);\n\
                           return;\n\
                       }\n";
            assert_equivalent_under_every_steps_limit(src, true);
        }

        #[test]
        fn container_constructor_repeated_register_regression() {
            // Regression test for Point 1: repeated register in MakeSequence/MakeTuple
            let src = "fn main() {\n\
                           let x: i32 = 42;\n\
                           let s: Sequence(i32) = [x, x, x];\n\
                           assert(len(s) == 3 && s[0] == 42 && s[1] == 42 && s[2] == 42);\n\
                           let (a, b): (i32, i32) = (x, x);\n\
                           assert(a == 42 && b == 42);\n\
                           return;\n\
                       }\n";
            assert_equivalent_under_every_steps_limit(src, true);
        }

        #[test]
        fn record_get_error_precedence_regression() {
            // Regression test for Point 2: RecordGet on non-record source must fail with TypeMismatchRuntime
            use IrInstr as I;
            let instrs = vec![
                I::LoadI32 { dst: 1, val: 123 },
                I::RecordGet {
                    dst: 2,
                    src: 1,
                    record_name: "Lx".to_string(),
                    index: 0,
                },
                I::Ret { src: None },
            ];
            let bytes = ir_main(instrs).expect("emit");
            let full_planned = run_with(&bytes, config(100), true);
            let full_unplanned = run_with(&bytes, config(100), false);
            assert_eq!(full_planned, full_unplanned);
            assert!(matches!(
                full_planned.0,
                Err(RuntimeError::TypeMismatchRuntime(_))
            ));
        }

        #[test]
        fn partial_with_update_multi_field_records_regression() {
            // Regression test for Point 5: 3, 5, 10, and 15 field records with partial with-updates
            let src_3 = "record State3 {\n\
                             toks: Sequence(i32),\n\
                             pos: i32,\n\
                             tag: i32\n\
                         }\n\
                         fn main() {\n\
                             let mut st: State3 = State3 { toks: [], pos: 0, tag: 99 };\n\
                             let mut i: i32 = 0;\n\
                             while i < 10 {\n\
                                 st = st with { toks: push(st.toks, i), pos: st.pos + 1 };\n\
                                 i = i + 1;\n\
                             }\n\
                             assert(len(st.toks) == 10);\n\
                             assert(st.pos == 10);\n\
                             assert(st.tag == 99);\n\
                             return;\n\
                         }\n";
            assert_equivalent_under_every_steps_limit(src_3, true);

            let src_5 = "record State5 {\n\
                             toks: Sequence(i32),\n\
                             f1: i32,\n\
                             f2: i32,\n\
                             f3: i32,\n\
                             pos: i32\n\
                         }\n\
                         fn main() {\n\
                             let mut st: State5 = State5 { toks: [], f1: 10, f2: 20, f3: 30, pos: 0 };\n\
                             let mut i: i32 = 0;\n\
                             while i < 10 {\n\
                                 st = st with { toks: push(st.toks, i), pos: st.pos + 1 };\n\
                                 i = i + 1;\n\
                             }\n\
                             assert(len(st.toks) == 10);\n\
                             assert(st.pos == 10);\n\
                             assert(st.f1 == 10 && st.f2 == 20 && st.f3 == 30);\n\
                             return;\n\
                         }\n";
            assert_equivalent_under_every_steps_limit(src_5, true);

            let src_10 = "record State10 {\n\
                              toks: Sequence(i32),\n\
                              a1: i32, a2: i32, a3: i32, a4: i32,\n\
                              a5: i32, a6: i32, a7: i32, a8: i32,\n\
                              pos: i32\n\
                          }\n\
                          fn main() {\n\
                              let mut st: State10 = State10 {\n\
                                  toks: [], a1: 1, a2: 2, a3: 3, a4: 4,\n\
                                  a5: 5, a6: 6, a7: 7, a8: 8, pos: 0\n\
                              };\n\
                              let mut i: i32 = 0;\n\
                              while i < 8 {\n\
                                  st = st with { toks: push(st.toks, i * 3), pos: st.pos + 1 };\n\
                                  i = i + 1;\n\
                              }\n\
                              assert(len(st.toks) == 8);\n\
                              assert(st.toks[7] == 21);\n\
                              assert(st.pos == 8);\n\
                              assert(st.a1 == 1 && st.a8 == 8);\n\
                              return;\n\
                          }\n";
            assert_equivalent_under_every_steps_limit(src_10, true);

            let src_15 = "record State15 {\n\
                              toks: Sequence(i32),\n\
                              f1: i32, f2: i32, f3: i32, f4: i32, f5: i32,\n\
                              f6: i32, f7: i32, f8: i32, f9: i32, f10: i32,\n\
                              f11: i32, f12: i32, f13: i32,\n\
                              pos: i32\n\
                          }\n\
                          fn main() {\n\
                              let mut st: State15 = State15 {\n\
                                  toks: [],\n\
                                  f1: 1, f2: 2, f3: 3, f4: 4, f5: 5,\n\
                                  f6: 6, f7: 7, f8: 8, f9: 9, f10: 10,\n\
                                  f11: 11, f12: 12, f13: 13,\n\
                                  pos: 0\n\
                              };\n\
                              let mut i: i32 = 0;\n\
                              while i < 5 {\n\
                                  st = st with { toks: push(st.toks, i * 4), pos: st.pos + 1 };\n\
                                  i = i + 1;\n\
                              }\n\
                              assert(len(st.toks) == 5);\n\
                              assert(st.toks[4] == 16);\n\
                              assert(st.pos == 5);\n\
                              assert(st.f1 == 1 && st.f13 == 13);\n\
                              return;\n\
                          }\n";
            assert_equivalent_under_every_steps_limit(src_15, true);
        }

        #[test]
        fn e2_fast_path_activation_and_moves_count() {
            // Verify that E2 field moves actually execute and do not fall back
            let src_5 = "record State5 {\n\
                             toks: Sequence(i32),\n\
                             f1: i32,\n\
                             f2: i32,\n\
                             f3: i32,\n\
                             pos: i32\n\
                         }\n\
                         fn main() {\n\
                             let mut st: State5 = State5 { toks: [], f1: 10, f2: 20, f3: 30, pos: 0 };\n\
                             let mut i: i32 = 0;\n\
                             while i < 100 {\n\
                                 st = st with { toks: push(st.toks, i), pos: st.pos + 1 };\n\
                                 i = i + 1;\n\
                             }\n\
                             assert(len(st.toks) == 100);\n\
                             return;\n\
                         }\n";
            let bytes = compile(src_5);
            vm_test_reset_e2_counters();
            let res = run_with(&bytes, config(100_000), true);
            assert_eq!(res.0, Ok(()));
            let (moves, fallbacks) = vm_test_get_e2_counters();
            assert!(
                moves >= 100,
                "expected at least 100 field moves, got {moves}"
            );
            assert_eq!(fallbacks, 0, "expected 0 fallbacks");
        }

        #[test]
        fn wp_p1_02b_sibling_record_and_helper_call_achieve_zero_sequence_clones() {
            // 1. Sibling local of identical record type must NOT trigger false aliasing fallback.
            let sibling_src = "record Box { xs: Sequence(i32) }\n\
                               fn main() {\n\
                                   let other: Box = Box { xs: [99] };\n\
                                   let mut b: Box = Box { xs: [] };\n\
                                   let mut i: i32 = 0;\n\
                                   while i < 50 {\n\
                                       b = Box { xs: push(b.xs, i) };\n\
                                       i = i + 1;\n\
                                   }\n\
                                   assert(len(b.xs) == 50 && b.xs[49] == 49);\n\
                                   assert(len(other.xs) == 1 && other.xs[0] == 99);\n\
                                   return;\n\
                               }\n";
            let sibling_bytes = compile(sibling_src);
            vm_test_reset_e2_counters();
            let res = run_with(&sibling_bytes, config(100_000), true);
            assert_eq!(res.0, Ok(()));
            let (moves, fallbacks) = vm_test_get_e2_counters();
            let clones = vm_test_get_seq_push_clones();
            assert!(moves >= 50, "expected >=50 moves, got {moves}");
            assert_eq!(fallbacks, 0, "expected 0 fallbacks with sibling Box local");
            assert_eq!(
                clones, 0,
                "expected 0 Arc::make_mut sequence clones with sibling Box local"
            );
            assert_equivalent_under_every_steps_limit(sibling_src, true);

            // 2. Helper-call record update (`b = step(b, i)`) must move local + dead call arg +
            //    dead parameter field before Ret, achieving 0 Arc::make_mut clones across loop.
            let helper_src = "record Box { xs: Sequence(i32) }\n\
                              fn step(b: Box, x: i32) -> Box {\n\
                                  return Box { xs: push(b.xs, x) };\n\
                              }\n\
                              fn main() {\n\
                                  let mut b: Box = Box { xs: [] };\n\
                                  let mut i: i32 = 0;\n\
                                  while i < 50 {\n\
                                      b = step(b, i);\n\
                                      i = i + 1;\n\
                                  }\n\
                                  assert(len(b.xs) == 50 && b.xs[49] == 49);\n\
                                  return;\n\
                              }\n";
            let helper_bytes = compile(helper_src);
            vm_test_reset_e2_counters();
            let res = run_with(&helper_bytes, config(100_000), true);
            assert_eq!(res.0, Ok(()));
            let (moves, fallbacks) = vm_test_get_e2_counters();
            let clones = vm_test_get_seq_push_clones();
            assert!(moves >= 50, "expected >=50 helper field moves, got {moves}");
            assert_eq!(fallbacks, 0, "expected 0 fallbacks in helper update");
            assert_eq!(
                clones, 0,
                "expected 0 Arc::make_mut sequence clones in helper update"
            );
            assert_equivalent_under_every_steps_limit(helper_src, true);

            // 3. Genuine alias (`let alias = b`) clones ONCE on iteration 0 (preserving alias.xs),
            //    then achieves 0 clones on iterations 1..49!
            let aliased_src = "record Box { xs: Sequence(i32) }\n\
                               fn step(b: Box, x: i32) -> Box {\n\
                                   return Box { xs: push(b.xs, x) };\n\
                               }\n\
                               fn main() {\n\
                                   let mut b: Box = Box { xs: [7] };\n\
                                   let alias: Box = b;\n\
                                   let mut i: i32 = 0;\n\
                                   while i < 20 {\n\
                                       b = step(b, i);\n\
                                       i = i + 1;\n\
                                   }\n\
                                   assert(len(alias.xs) == 1 && alias.xs[0] == 7);\n\
                                   assert(len(b.xs) == 21 && b.xs[20] == 19);\n\
                                   return;\n\
                               }\n";
            let aliased_bytes = compile(aliased_src);
            vm_test_reset_e2_counters();
            let res = run_with(&aliased_bytes, config(100_000), true);
            assert_eq!(res.0, Ok(()));
            assert_eq!(
                vm_test_get_seq_push_clones(),
                1,
                "aliased record must clone exactly once (on first divergence) and preserve alias"
            );
            assert_equivalent_under_every_steps_limit(aliased_src, true);

            // 4. Duplicate argument (`b = combine(b, b)`) must stay completely equivalent!
            let dup_arg_src = "record Box { xs: Sequence(i32) }\n\
                               fn combine(a: Box, c: Box) -> Box {\n\
                                   return Box { xs: push(a.xs, len(c.xs)) };\n\
                               }\n\
                               fn main() {\n\
                                   let mut b: Box = Box { xs: [] };\n\
                                   let mut i: i32 = 0;\n\
                                   while i < 8 {\n\
                                       b = combine(b, b);\n\
                                       i = i + 1;\n\
                                   }\n\
                                   assert(len(b.xs) == 8 && b.xs[7] == 7);\n\
                                   return;\n\
                               }\n";
            assert_equivalent_under_every_steps_limit(dup_arg_src, true);
        }

        #[test]
        fn gap_2a_local_overwrite_between_load_and_record_get_rejected() {
            // Hand-crafted IR:
            // LOAD_VAR r1, s
            // STORE_VAR s, r2  (overwrites s before RECORD_GET)
            // RECORD_GET r3, r1, State, 0
            // E2 must NOT consume field 0 here.
            use IrInstr as I;
            let instrs = vec![
                I::MakeSequence {
                    dst: 10,
                    items: vec![],
                },
                I::LoadI32 { dst: 11, val: 1 },
                I::MakeRecord {
                    dst: 12,
                    name: "Lx".to_string(),
                    items: vec![10, 11],
                    write_site: None,
                },
                I::StoreVar {
                    name: "s".to_string(),
                    src: 12,
                    activation_site: None,
                    write_site: None,
                },
                I::LoadVar {
                    dst: 1,
                    name: "s".to_string(),
                },
                // Overwrite local s with a new record
                I::MakeSequence {
                    dst: 20,
                    items: vec![],
                },
                I::LoadI32 { dst: 21, val: 2 },
                I::MakeRecord {
                    dst: 22,
                    name: "Lx".to_string(),
                    items: vec![20, 21],
                    write_site: None,
                },
                I::StoreVar {
                    name: "s".to_string(),
                    src: 22,
                    activation_site: None,
                    write_site: None,
                },
                // Now RecordGet on r1 (the old snapshot)
                I::RecordGet {
                    dst: 3,
                    src: 1,
                    record_name: "Lx".to_string(),
                    index: 0,
                },
                I::StoreVar {
                    name: "s".to_string(),
                    src: 22,
                    activation_site: None,
                    write_site: None,
                },
                I::Ret { src: None },
            ];
            let bytes = ir_main(instrs).expect("emit");
            let program = parse_semcode(&bytes).expect("parse");
            let plan = ConsumptionPlan::build(&program.functions);
            // Verify that no field move site is planned for main
            let fm = plan.field_moves.get("main");
            assert!(
                fm.is_none() || fm.unwrap().is_empty(),
                "Gap 2A: must reject field move site"
            );
            assert_eq!(
                run_with(&bytes, config(100), true),
                run_with(&bytes, config(100), false)
            );
        }

        #[test]
        fn record_snapshot_read_after_call_without_destination_blocks_field_move() {
            // A snapshot register (r0 = LOAD_VAR s) is read for field 0 after the
            // move site. A builtin CALL without destination sits between the move
            // site and the store; its encoded dst field is r0. It writes nothing, so
            // it must not end r0's lifetime for the E2 forward scan: field 0 of s
            // must not be moved, and execution must match the unplanned VM.
            // Without the operand_defs_uses fix the E1 clearing empties r0 at the
            // call and the planned run diverges (read uninitialized reg r0).
            use IrInstr as I;
            let instrs = vec![
                I::MakeSequence {
                    dst: 10,
                    items: vec![],
                },
                I::LoadI32 { dst: 11, val: 1 },
                I::MakeRecord {
                    dst: 12,
                    name: "Lx".to_string(),
                    items: vec![10, 11],
                    write_site: None,
                },
                I::StoreVar {
                    name: "s".to_string(),
                    src: 12,
                    activation_site: None,
                    write_site: None,
                },
                I::LoadVar {
                    dst: 1,
                    name: "s".to_string(),
                },
                I::LoadVar {
                    dst: 0,
                    name: "s".to_string(),
                },
                I::RecordGet {
                    dst: 2,
                    src: 1,
                    record_name: "Lx".to_string(),
                    index: 0,
                },
                I::Call {
                    dst: None,
                    name: "bytes_empty".to_string(),
                    args: vec![],
                },
                I::LoadI32 { dst: 3, val: 7 },
                I::SequencePush {
                    dst: 4,
                    seq: 2,
                    val: 3,
                },
                I::RecordGet {
                    dst: 5,
                    src: 1,
                    record_name: "Lx".to_string(),
                    index: 1,
                },
                I::MakeRecord {
                    dst: 6,
                    name: "Lx".to_string(),
                    items: vec![4, 5],
                    write_site: None,
                },
                I::StoreVar {
                    name: "s".to_string(),
                    src: 6,
                    activation_site: None,
                    write_site: None,
                },
                // The snapshot still holds the original, empty sequence.
                I::RecordGet {
                    dst: 7,
                    src: 0,
                    record_name: "Lx".to_string(),
                    index: 0,
                },
                I::SequenceLen { dst: 8, src: 7 },
                I::LoadI32 { dst: 9, val: 0 },
                I::CmpEq {
                    dst: 13,
                    lhs: 8,
                    rhs: 9,
                },
                I::Assert {
                    cond: 13,
                    origin: sm_ir::AssertOrigin::Synthetic,
                },
                I::Ret { src: None },
            ];
            let bytes = ir_main(instrs).expect("emit");
            let program = parse_semcode(&bytes).expect("parse");
            let plan = ConsumptionPlan::build(&program.functions);
            // Field 1 may still be moved (only field 0 is observed through r0).
            let moves_field_0 = plan
                .field_moves
                .get("main")
                .is_some_and(|sites| sites.values().any(|s| s.field_idx == 0));
            assert!(
                !moves_field_0,
                "the snapshot r0 reads field 0 after the move site: field 0 must not be moved"
            );
            let planned = run_with(&bytes, config(100), true);
            assert_eq!(planned, run_with(&bytes, config(100), false));
            assert_eq!(planned.0, Ok(()));
        }

        #[test]
        fn false_positive_reaching_definition_premature_break_regression() {
            // Regression test for Argon review finding:
            // earliest_idx defines r7 from local s.
            // A subsequent instruction defines r8 from local s.
            // r8 then reads field 0 (the same field that r9 tries to consume)!
            // Under the buggy analysis, scanning r8 started at earliest_idx, saw scan_d == Some(r8)
            // at the definition of r8 itself (where pc > earliest_idx.pc), and broke prematurely
            // before checking r8's subsequent RECORD_GET on field 0.
            // Under the fixed analysis, r8's uses after its definition are checked, detecting
            // that r8 reads field 0, which rejects the field move site!
            use IrInstr as I;
            let instrs = vec![
                I::MakeSequence {
                    dst: 10,
                    items: vec![],
                },
                I::LoadI32 { dst: 11, val: 42 },
                I::MakeRecord {
                    dst: 12,
                    name: "Rec".to_string(),
                    items: vec![10, 11],
                    write_site: None,
                },
                I::StoreVar {
                    name: "s".to_string(),
                    src: 12,
                    activation_site: None,
                    write_site: None,
                },
                // 1. earliest_idx: loads r7 from s
                I::LoadVar {
                    dst: 7,
                    name: "s".to_string(),
                },
                // 2. r8 loaded from s after earliest_idx
                I::LoadVar {
                    dst: 8,
                    name: "s".to_string(),
                },
                // 3. RECORD_GET candidate on r7 consuming field 0
                I::RecordGet {
                    dst: 9,
                    src: 7,
                    record_name: "Rec".to_string(),
                    index: 0,
                },
                // 4. r8 reads field 0! This MUST prevent E2 move at step 3.
                I::RecordGet {
                    dst: 13,
                    src: 8,
                    record_name: "Rec".to_string(),
                    index: 0,
                },
                // 5. Restoring STORE_VAR for s
                I::MakeRecord {
                    dst: 14,
                    name: "Rec".to_string(),
                    items: vec![9, 11],
                    write_site: None,
                },
                I::StoreVar {
                    name: "s".to_string(),
                    src: 14,
                    activation_site: None,
                    write_site: None,
                },
                I::Ret { src: None },
            ];
            let bytes = ir_main(instrs).expect("emit");
            let program = parse_semcode(&bytes).expect("parse");
            let plan = ConsumptionPlan::build(&program.functions);
            let fm = plan.field_moves.get("main");
            assert!(
                fm.is_none() || fm.unwrap().is_empty(),
                "Must reject field move site because r8 reads field 0 after definition"
            );
            assert_eq!(
                run_with(&bytes, config(100), true),
                run_with(&bytes, config(100), false)
            );
        }

        #[test]
        fn register_reuse_and_definition_ordering_verified() {
            // Test that if a register is reused (redefined by another instruction),
            // its snapshot lifetime ends at the redefinition, and subsequent uses of the new value
            // do not invalidate the earlier snapshot.
            use IrInstr as I;
            let instrs = vec![
                I::MakeSequence {
                    dst: 10,
                    items: vec![],
                },
                I::LoadI32 { dst: 11, val: 100 },
                I::MakeRecord {
                    dst: 12,
                    name: "St".to_string(),
                    items: vec![10, 11],
                    write_site: None,
                },
                I::StoreVar {
                    name: "s".to_string(),
                    src: 12,
                    activation_site: None,
                    write_site: None,
                },
                // Load r7 from s (base)
                I::LoadVar {
                    dst: 7,
                    name: "s".to_string(),
                },
                // Load r8 from s (source for field 0)
                I::LoadVar {
                    dst: 8,
                    name: "s".to_string(),
                },
                // RecordGet r9 = r8.field0
                I::RecordGet {
                    dst: 9,
                    src: 8,
                    record_name: "St".to_string(),
                    index: 0,
                },
                // Redefine r8 with an integer (reused register)
                I::LoadI32 { dst: 8, val: 555 },
                // Use r8 as integer - this should NOT invalidate r8's earlier record snapshot!
                I::AddI32 {
                    dst: 15,
                    lhs: 8,
                    rhs: 11,
                },
                // Read field 1 from r7 (unchanged field)
                I::RecordGet {
                    dst: 16,
                    src: 7,
                    record_name: "St".to_string(),
                    index: 1,
                },
                // Reconstruct and store
                I::MakeRecord {
                    dst: 17,
                    name: "St".to_string(),
                    items: vec![9, 16],
                    write_site: None,
                },
                I::StoreVar {
                    name: "s".to_string(),
                    src: 17,
                    activation_site: None,
                    write_site: None,
                },
                I::Ret { src: None },
            ];
            let bytes = ir_main(instrs).expect("emit");
            let program = parse_semcode(&bytes).expect("parse");
            let plan = ConsumptionPlan::build(&program.functions);
            let fm = plan.field_moves.get("main");
            assert!(
                fm.is_some() && !fm.unwrap().is_empty(),
                "Field move site should be planned because r8 redefinition safely ends its record lifetime"
            );
            // Verify deterministic sorted order of allowed_registers
            for site in fm.unwrap().values() {
                let mut sorted = site.allowed_registers.clone();
                sorted.sort_unstable();
                assert_eq!(site.allowed_registers, sorted);
            }
            assert_eq!(
                run_with(&bytes, config(100), true),
                run_with(&bytes, config(100), false)
            );
        }

        #[test]
        fn diamond_cfg_branch_redefinition_safety_regression() {
            // Regression test for Argon CFG lifetime safety finding:
            // A diamond CFG where r7 is a record snapshot loaded from local s before RECORD_GET on field 0.
            // After the restoring STORE_VAR at si, control flow branches:
            // - Branch A: redefines r7 with an integer 999.
            // - Branch B: does NOT redefine r7, but retains r7 and reads field 0!
            // Under linear scanning without CFG awareness, encountering the redefinition in Branch A
            // could prematurely terminate the check for r7, failing to notice that Branch B retains r7
            // and reads the consumed field.
            // Under CFG-aware liveness checking, r7 is live after si, and Branch B reads field 0,
            // so the candidate field move site must be rejected!
            use IrInstr as I;
            let instrs = vec![
                I::MakeSequence {
                    dst: 10,
                    items: vec![],
                },
                I::LoadI32 { dst: 11, val: 42 },
                I::MakeRecord {
                    dst: 12,
                    name: "Rec".to_string(),
                    items: vec![10, 11],
                    write_site: None,
                },
                I::StoreVar {
                    name: "s".to_string(),
                    src: 12,
                    activation_site: None,
                    write_site: None,
                },
                // Load r7 (base snapshot)
                I::LoadVar {
                    dst: 7,
                    name: "s".to_string(),
                },
                // Load r8 (for field 0 extraction)
                I::LoadVar {
                    dst: 8,
                    name: "s".to_string(),
                },
                // Candidate RECORD_GET on field 0
                I::RecordGet {
                    dst: 9,
                    src: 8,
                    record_name: "Rec".to_string(),
                    index: 0,
                },
                // Restoring STORE_VAR for s
                I::MakeRecord {
                    dst: 13,
                    name: "Rec".to_string(),
                    items: vec![9, 11],
                    write_site: None,
                },
                I::StoreVar {
                    name: "s".to_string(),
                    src: 13,
                    activation_site: None,
                    write_site: None,
                },
                // Condition for diamond branch: if cond goto BranchA else fallthrough to BranchB
                I::LoadBool { dst: 14, val: true },
                I::JmpIf {
                    cond: 14,
                    label: "branch_a".to_string(),
                },
                // Branch B: reads field 0 from r7!
                I::RecordGet {
                    dst: 15,
                    src: 7,
                    record_name: "Rec".to_string(),
                    index: 0,
                },
                I::Jmp {
                    label: "join".to_string(),
                },
                // Branch A: redefines r7
                I::Label {
                    name: "branch_a".to_string(),
                },
                I::LoadI32 { dst: 7, val: 999 },
                // Join block
                I::Label {
                    name: "join".to_string(),
                },
                I::Ret { src: None },
            ];
            let bytes = ir_main(instrs).expect("emit");
            let program = parse_semcode(&bytes).expect("parse");
            let plan = ConsumptionPlan::build(&program.functions);
            let fm = plan.field_moves.get("main");
            assert!(
                fm.is_none() || fm.unwrap().is_empty(),
                "CFG safety: must reject field move site because Branch B reads field 0 from surviving snapshot r7"
            );
            assert_eq!(
                run_with(&bytes, config(100), true),
                run_with(&bytes, config(100), false)
            );
        }

        // An observer earlier in bytecode order is reached *after* the update.
        // Cover both the original snapshot and a snapshot of the temporarily
        // cleared local acquired after RECORD_GET. Refreshing the register at
        // the observer is the positive control: that definition kills the old
        // value and must not prevent a valid optimization.
        fn field_snapshot_backedge_artifact(late_snapshot: bool, refresh: bool) -> Vec<u8> {
            use IrInstr as I;
            let mut instrs = vec![
                I::LoadI32 { dst: 10, val: 42 },
                I::MakeSequence {
                    dst: 11,
                    items: vec![10],
                },
                I::MakeRecord {
                    dst: 12,
                    name: "Rec".into(),
                    items: vec![11, 10],
                    write_site: None,
                },
                I::StoreVar {
                    name: "s".into(),
                    src: 12,
                    activation_site: None,
                    write_site: None,
                },
                I::Jmp {
                    label: "update".into(),
                },
                I::Label {
                    name: "observe".into(),
                },
            ];
            if refresh {
                instrs.push(I::LoadVar {
                    dst: 7,
                    name: "s".into(),
                });
            }
            instrs.extend([
                I::RecordGet {
                    dst: 20,
                    src: 7,
                    record_name: "Rec".into(),
                    index: 0,
                },
                I::SequenceLen { dst: 21, src: 20 },
                I::LoadI32 {
                    dst: 22,
                    val: if refresh { 2 } else { 1 },
                },
                I::CmpEq {
                    dst: 23,
                    lhs: 21,
                    rhs: 22,
                },
                I::Assert {
                    cond: 23,
                    origin: sm_ir::AssertOrigin::Synthetic,
                },
                I::Ret { src: None },
                I::Label {
                    name: "update".into(),
                },
                I::LoadVar {
                    dst: if late_snapshot { 6 } else { 7 },
                    name: "s".into(),
                },
                I::RecordGet {
                    dst: 8,
                    src: if late_snapshot { 6 } else { 7 },
                    record_name: "Rec".into(),
                    index: 0,
                },
            ]);
            if late_snapshot {
                instrs.push(I::LoadVar {
                    dst: 7,
                    name: "s".into(),
                });
            }
            instrs.extend([
                I::SequencePush {
                    dst: 9,
                    seq: 8,
                    val: 10,
                },
                I::MakeRecord {
                    dst: 13,
                    name: "Rec".into(),
                    items: vec![9, 10],
                    write_site: None,
                },
                I::StoreVar {
                    name: "s".into(),
                    src: 13,
                    activation_site: None,
                    write_site: None,
                },
                I::Jmp {
                    label: "observe".into(),
                },
            ]);
            ir_main(instrs).expect("emit")
        }

        fn assert_backedge_snapshot_equivalence(late_snapshot: bool, refresh: bool) {
            let bytes = field_snapshot_backedge_artifact(late_snapshot, refresh);
            let token = verify_semcode_token(&bytes).expect("verifier must admit shaped CFG");
            let entry = token.require_entry("main").expect("main");
            let reference = run_with(&bytes, config(100), false);
            assert_eq!(
                reference.0,
                Ok(()),
                "reference execution must preserve snapshot"
            );
            vm_test_reset_e2_counters();
            let actual = run_with(&bytes, config(100), true);
            assert_eq!(
                actual, reference,
                "backedge must preserve observable snapshot semantics"
            );
            let (moves, _) = vm_test_get_e2_counters();
            if refresh {
                assert!(
                    moves > 0,
                    "a definite redefinition must permit the safe field move"
                );
            } else {
                assert_eq!(moves, 0, "observable snapshots must not be cleared");
            }
            run_verified_entry_semcode_with_config(&entry, config(100))
                .expect("canonical path preserves snapshot");
            for limit in 1..=reference.1 + 1 {
                assert_eq!(
                    run_with(&bytes, config(limit), true),
                    run_with(&bytes, config(limit), false),
                    "budget {limit}"
                );
            }
        }

        #[test]
        fn field_snapshot_live_on_backedge_must_preserve_original_field() {
            assert_backedge_snapshot_equivalence(false, false);
        }

        #[test]
        fn late_field_snapshot_live_on_backedge_must_preserve_original_field() {
            assert_backedge_snapshot_equivalence(true, false);
        }

        #[test]
        fn backedge_definite_redefinition_allows_safe_field_move() {
            assert_backedge_snapshot_equivalence(false, true);
            assert_backedge_snapshot_equivalence(true, true);
        }

        #[test]
        #[ignore]
        fn benchmark_multi_field_state_scaling_sweep() {
            use std::time::Instant;

            let make_state5 = |n: usize| {
                format!(
                    "record State5 {{\n\
                     toks: Sequence(i32),\n\
                     f1: i32,\n\
                     f2: i32,\n\
                     f3: i32,\n\
                     pos: i32\n\
                 }}\n\
                 fn main() {{\n\
                     let mut st: State5 = State5 {{ toks: [], f1: 10, f2: 20, f3: 30, pos: 0 }};\n\
                     let mut i: i32 = 0;\n\
                     while i < {n} {{\n\
                         st = st with {{ toks: push(st.toks, i), pos: st.pos + 1 }};\n\
                         i = i + 1;\n\
                     }}\n\
                     assert(len(st.toks) == {n});\n\
                     return;\n\
                 }}\n"
                )
            };

            let make_state10 = |n: usize| {
                format!(
                    "record State10 {{\n\
                     toks: Sequence(i32),\n\
                     a1: i32, a2: i32, a3: i32, a4: i32,\n\
                     a5: i32, a6: i32, a7: i32, a8: i32,\n\
                     pos: i32\n\
                 }}\n\
                 fn main() {{\n\
                     let mut st: State10 = State10 {{\n\
                         toks: [], a1: 1, a2: 2, a3: 3, a4: 4,\n\
                         a5: 5, a6: 6, a7: 7, a8: 8, pos: 0\n\
                     }};\n\
                     let mut i: i32 = 0;\n\
                     while i < {n} {{\n\
                         st = st with {{ toks: push(st.toks, i), pos: st.pos + 1 }};\n\
                         i = i + 1;\n\
                     }}\n\
                     assert(len(st.toks) == {n});\n\
                     return;\n\
                 }}\n"
                )
            };

            println!("\n=== State5 Benchmark (N=8k, 16k, 32k) ===");
            for &n in &[8_000, 16_000, 32_000] {
                let bytes = compile(&make_state5(n));
                vm_test_reset_e2_counters();
                let start = Instant::now();
                let res = run_with(&bytes, config(50_000_000), true);
                let duration = start.elapsed();
                assert_eq!(res.0, Ok(()));
                let (moves, fallbacks) = vm_test_get_e2_counters();
                println!("State5 N={n:5}: time={duration:?}, moves={moves}, fallbacks={fallbacks}");
            }

            println!("\n=== State10 Benchmark (N=8k, 16k, 32k) ===");
            for &n in &[8_000, 16_000, 32_000] {
                let bytes = compile(&make_state10(n));
                vm_test_reset_e2_counters();
                let start = Instant::now();
                let res = run_with(&bytes, config(50_000_000), true);
                let duration = start.elapsed();
                assert_eq!(res.0, Ok(()));
                let (moves, fallbacks) = vm_test_get_e2_counters();
                println!(
                    "State10 N={n:5}: time={duration:?}, moves={moves}, fallbacks={fallbacks}"
                );
            }
        }
    }
}

/// S15-C2 unit-level evidence for the strict gate itself: the execution path
/// is observed through the `execute` closure, so no production hook exists.
#[cfg(test)]
mod s15c2_strict_gate_tests {
    use super::*;
    use sm_ir::{emit_ir_to_semcode, IrFunction, IrInstr};
    use std::cell::Cell;

    /// `main: LoadF64 r0; [Call sqrt(r0);] Ret`
    fn artifact(hazard: bool) -> Vec<u8> {
        let mut instrs = vec![IrInstr::LoadF64 { dst: 0, val: 2.0 }];
        if hazard {
            instrs.push(IrInstr::Call {
                dst: None,
                name: "sqrt".to_string(),
                args: vec![0],
            });
        }
        instrs.push(IrInstr::Ret { src: None });
        let main = IrFunction {
            name: "main".to_string(),
            instrs,
            ownership_events: Vec::new(),
            params: Vec::new(),
        };
        emit_ir_to_semcode(&[main], false).expect("IR emits")
    }

    /// Runs the gate with an observing executor; returns the outcome and how
    /// many times the executor ran (it asserts it got the analysed token).
    fn gate(
        bytes: &[u8],
        limits: HostMathAnalysisLimits,
        exec_result: Result<u8, RuntimeError>,
    ) -> (StrictExecutionOutcome<u8>, u32) {
        let token = verify_semcode_token(bytes).expect("verifies");
        let entry = token.require_entry("main").expect("entry");
        let runs = Cell::new(0u32);
        let outcome = run_host_math_free(&entry, &HostMathFreeGrant::draft1(), &limits, |e| {
            runs.set(runs.get() + 1);
            assert!(
                std::ptr::eq(e, &entry),
                "execution receives the analysed token"
            );
            exec_result
        });
        assert_eq!(outcome.analysis().entry(), entry.entry());
        assert_eq!(outcome.analysis().artifact_hash(), entry.artifact_hash());
        (outcome, runs.get())
    }

    #[test]
    fn s15c2_refusal_never_invokes_the_execution_path() {
        let (outcome, runs) = gate(
            &artifact(true),
            HostMathAnalysisLimits::draft1_default(),
            Ok(7),
        );
        assert_eq!(runs, 0);
        assert_eq!(outcome.analysis().verdict(), HostMathVerdict::Refuse);
        assert_eq!(outcome.result(), &Err(StrictRunError::AdmissionRefused));
        assert!(!outcome.execution_attempted());
    }

    #[test]
    fn s15c2_indeterminate_never_invokes_the_execution_path() {
        let tiny = HostMathAnalysisLimits::new(1).expect("valid");
        let (outcome, runs) = gate(&artifact(false), tiny, Ok(7));
        assert_eq!(runs, 0);
        assert!(outcome.analysis().may().is_empty());
        assert!(!outcome.analysis().indeterminate().is_empty());
        assert_eq!(outcome.into_result(), Err(StrictRunError::AdmissionRefused));
    }

    #[test]
    fn s15c2_admit_invokes_the_execution_path_once_with_the_analysed_entry() {
        let (outcome, runs) = gate(
            &artifact(false),
            HostMathAnalysisLimits::draft1_default(),
            Ok(7),
        );
        assert_eq!(runs, 1);
        assert_eq!(outcome.analysis().verdict(), HostMathVerdict::Admit);
        assert!(outcome.execution_attempted());
        assert_eq!(outcome.into_result(), Ok(7));
    }

    #[test]
    fn s15c2_runtime_failure_after_admission_stays_a_runtime_error() {
        let trap = RuntimeError::Trap(RuntimeTrap::DivisionByZero);
        let (outcome, runs) = gate(
            &artifact(false),
            HostMathAnalysisLimits::draft1_default(),
            Err(trap.clone()),
        );
        assert_eq!(runs, 1);
        assert!(outcome.execution_attempted());
        assert_eq!(outcome.into_result(), Err(StrictRunError::Runtime(trap)));
    }
}

#[cfg(test)]
mod godmode_equality_tests {
    use super::*;
    use sm_ir::{emit_ir_to_semcode, IrFunction, IrInstr as I};

    // Independently allocated DAGs, sharing each child twice at every level.
    // The ordinary verified token-first entry executes the admitted artifact.
    fn artifact(depth: u16, equal: bool) -> Vec<u8> {
        let mut instrs = vec![
            I::LoadI32 { dst: 0, val: 7 },
            I::LoadI32 {
                dst: 1,
                val: if equal { 7 } else { 8 },
            },
        ];
        for level in 0..depth {
            let left = level * 2;
            let right = left + 1;
            instrs.push(I::MakeSequence {
                dst: left + 2,
                items: vec![left, left],
            });
            instrs.push(I::MakeSequence {
                dst: right + 2,
                items: vec![right, right],
            });
        }
        let lhs = depth * 2;
        let rhs = lhs + 1;
        let dst = rhs + 1;
        instrs.push(if equal {
            I::CmpEq { dst, lhs, rhs }
        } else {
            I::CmpNe { dst, lhs, rhs }
        });
        instrs.push(I::Assert {
            cond: dst,
            origin: sm_ir::AssertOrigin::Synthetic,
        });
        instrs.push(I::Ret { src: None });
        emit_ir_to_semcode(
            &[IrFunction {
                name: "main".to_string(),
                instrs,
                ownership_events: Vec::new(),
                params: Vec::new(),
            }],
            false,
        )
        .expect("emit")
    }

    #[test]
    fn shared_dag_equality_is_not_exponential() {
        let mut observations = Vec::new();
        for depth in [4u16, 8, 12, 16] {
            let bytes = artifact(depth, true);
            let token = verify_semcode_token(&bytes).expect("DAG artifact admitted");
            let entry = token.require_entry("main").expect("main");
            VM_TEST_EQUALITY_VISITS.with(|c| c.set(0));
            run_verified_entry_semcode(&entry).expect("equality execution");
            let visits = VM_TEST_EQUALITY_VISITS.with(|c| c.get());
            eprintln!(
                "depth={depth} expanded_visits={} actual_visits={visits}",
                (1usize << (depth + 1)) - 1
            );
            observations.push((depth, visits));
        }
        for (depth, visits) in observations {
            assert!(
                visits <= usize::from(depth) * 2 + 1,
                "repeated traversal: depth={depth} visits={visits}"
            );
        }
    }
    // The pre-change recursive definition is an oracle in test builds only.
    fn reference_value_eq(a: &Value, b: &Value) -> Result<bool, RuntimeError> {
        match (a, b) {
            (Value::Quad(x), Value::Quad(y)) => Ok(x == y),
            (Value::Bool(x), Value::Bool(y)) => Ok(x == y),
            (Value::Text(x), Value::Text(y)) => Ok(x == y),
            (Value::Bytes(_), Value::Bytes(_)) => Err(RuntimeError::TypeMismatchRuntime(
                "Bytes values are not comparable with CmpEq/CmpNe".to_string(),
            )),
            (Value::Sequence(xs), Value::Sequence(ys)) => {
                if xs.len() != ys.len() {
                    return Ok(false);
                }
                for (x, y) in xs.iter().zip(ys.iter()) {
                    if !reference_value_eq(x, y)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            (Value::Map(_), Value::Map(_)) => Err(RuntimeError::TypeMismatchRuntime(
                "Map values are not comparable with == / !=".to_string(),
            )),
            (Value::Closure(_), Value::Closure(_)) => Err(RuntimeError::TypeMismatchRuntime(
                "closure values are not comparable with CmpEq/CmpNe".to_string(),
            )),
            (Value::I32(x), Value::I32(y)) => Ok(x == y),
            (Value::F64(x), Value::F64(y)) => Ok(x == y),
            (Value::U32(x), Value::U32(y)) => Ok(x == y),
            (Value::Fx(x), Value::Fx(y)) => Ok(x == y),
            (Value::Tuple(xs), Value::Tuple(ys)) => {
                if xs.len() != ys.len() {
                    return Ok(false);
                }
                for (x, y) in xs.iter().zip(ys.iter()) {
                    if !reference_value_eq(x, y)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            (Value::Record(xs), Value::Record(ys)) => {
                if xs.type_name != ys.type_name {
                    return Ok(false);
                }
                if xs.slots.len() != ys.slots.len() {
                    return Ok(false);
                }
                for (x, y) in xs.slots.iter().zip(ys.slots.iter()) {
                    if !reference_value_eq(x, y)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            (Value::Adt(xs), Value::Adt(ys)) => {
                if xs.type_name != ys.type_name
                    || xs.variant_name != ys.variant_name
                    || xs.tag != ys.tag
                    || xs.payload.len() != ys.payload.len()
                {
                    return Ok(false);
                }
                for (x, y) in xs.payload.iter().zip(ys.payload.iter()) {
                    if !reference_value_eq(x, y)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            (Value::Unit, Value::Unit) => Ok(true),
            _ => Err(RuntimeError::TypeMismatchRuntime(
                "CmpEq/CmpNe operands must have same runtime type".to_string(),
            )),
        }
    }

    fn sequence(values: Vec<Value>) -> Value {
        Value::Sequence(Arc::new(values))
    }

    #[test]
    fn memoized_equality_preserves_legacy_results_and_error_order() {
        let leaves = vec![
            Value::Unit,
            Value::Bool(false),
            Value::Bool(true),
            Value::Quad(QuadVal::N),
            Value::Quad(QuadVal::S),
            Value::I32(0),
            Value::I32(1),
            Value::U32(0),
            Value::Fx(-1),
            Value::F64(f64::NAN),
            Value::F64(-0.0),
            Value::F64(0.0),
            Value::F64(1.5),
            Value::Text(String::new()),
            Value::Text("é".into()),
            Value::Bytes(vec![1]),
            Value::Map(SemMap::new()),
            Value::Closure(ClosureValue {
                function_name: "f".into(),
                captures: vec![],
            }),
        ];
        let mut values = leaves.clone();
        values.push(sequence(vec![]));
        values.push(Value::Tuple(vec![]));
        for leaf in &leaves {
            let shared = sequence(vec![leaf.clone()]);
            values.extend([
                shared.clone(),
                sequence(vec![shared.clone(), shared.clone()]),
                Value::Tuple(vec![leaf.clone(), shared.clone()]),
                Value::Record(RecordCarrier {
                    type_name: "R".into(),
                    slots: vec![leaf.clone(), shared.clone()],
                }),
                Value::Adt(AdtCarrier {
                    type_name: "A".into(),
                    variant_name: "V".into(),
                    tag: 0,
                    payload: vec![leaf.clone(), shared],
                }),
            ]);
        }
        values.extend([
            sequence(vec![Value::I32(1), Value::Bytes(vec![])]),
            sequence(vec![Value::I32(2), Value::Bytes(vec![])]),
            sequence(vec![Value::Bytes(vec![]), Value::I32(1)]),
            sequence(vec![Value::Bytes(vec![]), Value::I32(2)]),
            Value::Record(RecordCarrier {
                type_name: "Other".into(),
                slots: vec![Value::Bytes(vec![])],
            }),
            Value::Adt(AdtCarrier {
                type_name: "A".into(),
                variant_name: "W".into(),
                tag: 1,
                payload: vec![Value::Bytes(vec![])],
            }),
        ]);
        for (i, lhs) in values.iter().enumerate() {
            for (j, rhs) in values.iter().enumerate() {
                assert_eq!(
                    value_eq(lhs, rhs),
                    reference_value_eq(lhs, rhs),
                    "oracle mismatch at {i},{j}"
                );
            }
        }
        eprintln!("differential_pairs={}", values.len() * values.len());
    }

    #[test]
    fn pointer_identity_never_authorizes_equality_or_survives_an_operation() {
        let nan = sequence(vec![Value::F64(f64::NAN)]);
        assert_eq!(value_eq(&nan, &nan), Ok(false));
        for leaf in [
            Value::Bytes(vec![]),
            Value::Map(SemMap::new()),
            Value::Closure(ClosureValue {
                function_name: "f".into(),
                captures: vec![],
            }),
        ] {
            let forbidden = sequence(vec![leaf]);
            assert!(matches!(
                value_eq(&forbidden, &forbidden),
                Err(RuntimeError::TypeMismatchRuntime(_))
            ));
        }
        let left = sequence(vec![Value::I32(1)]);
        let mut right = left.clone();
        assert_eq!(value_eq(&left, &right), Ok(true));
        if let Value::Sequence(ref mut xs) = right {
            Arc::make_mut(xs)[0] = Value::I32(2);
        }
        assert_eq!(value_eq(&left, &right), Ok(false));
        // A memo keyed by only one side would incorrectly accept this pair.
        let repeated = sequence(vec![left.clone(), left.clone()]);
        let other = sequence(vec![left, right]);
        assert_eq!(value_eq(&repeated, &other), Ok(false));
    }

    #[test]
    fn verified_cmp_eq_ne_keep_exact_steps_limits() {
        for depth in [4u16, 8, 12, 16] {
            for equal in [true, false] {
                let bytes = artifact(depth, equal);
                let token = verify_semcode_token(&bytes).expect("verify");
                let entry = token.require_entry("main").expect("entry");
                let mut cfg = ExecutionConfig::for_context(ExecutionContext::VerifiedLocal);
                let steps = 5 + 6 * usize::from(depth);
                cfg.quotas.max_steps = steps;
                run_verified_entry_semcode_with_config(&entry, cfg).expect("exact budget");
                let mut short = ExecutionConfig::for_context(ExecutionContext::VerifiedLocal);
                short.quotas.max_steps = steps - 1;
                assert_eq!(
                    run_verified_entry_semcode_with_config(&entry, short),
                    Err(RuntimeError::QuotaExceeded(QuotaExceeded {
                        kind: QuotaKind::Steps,
                        limit: steps - 1,
                        used: steps
                    }))
                );
                eprintln!("depth={depth} equal={equal} exact_steps={steps}");
            }
        }
    }

    #[test]
    fn deep_comparison_uses_explicit_frames_not_recursive_calls() {
        // Retain each intermediate node and drop in reverse order. This
        // isolates comparison from the separate unresolved recursive Drop issue.
        let mut lhs = vec![Value::I32(7)];
        let mut rhs = vec![Value::I32(7)];
        for _ in 0..4096 {
            lhs.push(sequence(vec![lhs.last().unwrap().clone()]));
            rhs.push(sequence(vec![rhs.last().unwrap().clone()]));
        }
        VM_TEST_EQUALITY_VISITS.with(|c| c.set(0));
        assert_eq!(value_eq(lhs.last().unwrap(), rhs.last().unwrap()), Ok(true));
        assert_eq!(VM_TEST_EQUALITY_VISITS.with(|c| c.get()), 4097);
        while lhs.pop().is_some() {}
        while rhs.pop().is_some() {}
    }
    fn membership_artifact(depth: u16, present: bool) -> Vec<u8> {
        let mut instrs = vec![
            I::LoadI32 { dst: 0, val: 7 },
            I::LoadI32 {
                dst: 1,
                val: if present { 7 } else { 8 },
            },
        ];
        for level in 0..depth {
            let lhs = level * 2;
            let rhs = lhs + 1;
            instrs.push(I::MakeSequence {
                dst: lhs + 2,
                items: vec![lhs, lhs],
            });
            instrs.push(I::MakeSequence {
                dst: rhs + 2,
                items: vec![rhs, rhs],
            });
        }
        let lhs = depth * 2;
        let rhs = lhs + 1;
        let haystack = rhs + 1;
        let dst = rhs + 2;
        instrs.push(I::MakeSequence {
            dst: haystack,
            items: vec![lhs],
        });
        instrs.push(I::SequenceContains {
            dst,
            seq: haystack,
            val: rhs,
        });
        if !present {
            instrs.push(I::BoolNot {
                dst: dst + 1,
                src: dst,
            });
        }
        instrs.push(I::Assert {
            cond: dst + u16::from(!present),
            origin: sm_ir::AssertOrigin::Synthetic,
        });
        instrs.push(I::Ret { src: None });
        emit_ir_to_semcode(
            &[IrFunction {
                name: "main".into(),
                instrs,
                ownership_events: Vec::new(),
                params: Vec::new(),
            }],
            false,
        )
        .expect("emit membership")
    }

    #[test]
    fn sequence_contains_verified_bounded_measurement() {
        // A bounded measurement, not a timing-dependent pass/fail gate.
        for depth in [4u16, 8, 12, 16] {
            for present in [true, false] {
                let bytes = membership_artifact(depth, present);
                let token = verify_semcode_token(&bytes).expect("membership admitted");
                let entry = token.require_entry("main").expect("entry");
                let steps = 7 + 6 * usize::from(depth) + usize::from(!present);
                let mut cfg = ExecutionConfig::for_context(ExecutionContext::VerifiedLocal);
                cfg.quotas.max_steps = steps;
                run_verified_entry_semcode_with_config(&entry, cfg).expect("exact steps");
                let mut short = ExecutionConfig::for_context(ExecutionContext::VerifiedLocal);
                short.quotas.max_steps = steps - 1;
                assert_eq!(
                    run_verified_entry_semcode_with_config(&entry, short),
                    Err(RuntimeError::QuotaExceeded(QuotaExceeded {
                        kind: QuotaKind::Steps,
                        limit: steps - 1,
                        used: steps
                    }))
                );
                let mut samples = Vec::new();
                for _ in 0..9 {
                    let start = std::time::Instant::now();
                    run_verified_entry_semcode_with_config(&entry, cfg).expect("membership");
                    samples.push(start.elapsed().as_nanos());
                }
                samples.sort_unstable();
                eprintln!("depth={depth} present={present} exact_steps={steps} median_ns={} samples={samples:?}", samples[4]);
            }
        }
    }
    #[test]
    fn membership_matches_derived_partial_eq_for_all_value_families() {
        let leaves = vec![
            Value::Quad(QuadVal::N),
            Value::Quad(QuadVal::F),
            Value::Quad(QuadVal::T),
            Value::Quad(QuadVal::S),
            Value::Bool(false),
            Value::Bool(true),
            Value::Text("".into()),
            Value::Text("é".into()),
            Value::Bytes(vec![]),
            Value::Bytes(vec![0, 255]),
            Value::I32(1),
            Value::I32(-1),
            Value::U32(1),
            Value::Fx(1),
            Value::F64(f64::NAN),
            Value::F64(-0.0),
            Value::F64(0.0),
            Value::F64(f64::INFINITY),
            Value::Unit,
            Value::Map(SemMap::new()),
            Value::Closure(ClosureValue {
                function_name: "f".into(),
                captures: vec![],
            }),
            Value::Tuple(vec![]),
            sequence(vec![]),
        ];
        let mut corpus = leaves.clone();
        for leaf in &leaves {
            let shared = sequence(vec![leaf.clone()]);
            let map: SemMap = [
                (MapKey::I32(1), shared.clone()),
                (MapKey::I32(2), leaf.clone()),
            ]
            .into_iter()
            .collect();
            let map = Value::Map(map);
            corpus.extend([
                shared.clone(),
                sequence(vec![shared.clone(), shared.clone()]),
                Value::Tuple(vec![leaf.clone(), shared.clone()]),
                Value::Record(RecordCarrier {
                    type_name: "R".into(),
                    slots: vec![leaf.clone(), shared.clone()],
                }),
                Value::Adt(AdtCarrier {
                    type_name: "A".into(),
                    variant_name: "V".into(),
                    tag: 0,
                    payload: vec![shared.clone(), leaf.clone()],
                }),
                Value::Closure(ClosureValue {
                    function_name: "f".into(),
                    captures: vec![shared.clone(), leaf.clone()],
                }),
                map.clone(),
                sequence(vec![map.clone(), map]),
            ]);
        }
        corpus.extend([
            Value::Record(RecordCarrier {
                type_name: "Other".into(),
                slots: vec![Value::I32(1)],
            }),
            Value::Adt(AdtCarrier {
                type_name: "A".into(),
                variant_name: "V".into(),
                tag: 1,
                payload: vec![Value::I32(1)],
            }),
            Value::Adt(AdtCarrier {
                type_name: "A".into(),
                variant_name: "W".into(),
                tag: 0,
                payload: vec![Value::I32(1)],
            }),
            Value::Closure(ClosureValue {
                function_name: "g".into(),
                captures: vec![Value::I32(1)],
            }),
        ]);
        for (i, lhs) in corpus.iter().enumerate() {
            for (j, rhs) in corpus.iter().enumerate() {
                let items = [lhs.clone()];
                assert_eq!(
                    sequence_membership(&items, rhs),
                    Ok(items.contains(rhs)),
                    "oracle mismatch {i},{j}"
                );
                let multiple = [Value::Bytes(vec![1]), lhs.clone(), rhs.clone()];
                assert_eq!(
                    sequence_membership(&multiple, rhs),
                    Ok(multiple.contains(rhs)),
                    "membership order {i},{j}"
                );
            }
        }
        assert_eq!(sequence_membership(&[], &Value::Unit), Ok(false));
        eprintln!(
            "membership_oracle_cases={}",
            2 * corpus.len() * corpus.len()
        );
    }

    #[test]
    fn membership_memoizes_completed_sequence_and_map_pairs_only() {
        for depth in [4u16, 8, 12, 16] {
            let bytes = membership_artifact(depth, true);
            let token = verify_semcode_token(&bytes).expect("verify");
            let entry = token.require_entry("main").expect("entry");
            VM_TEST_EQUALITY_VISITS.with(|c| c.set(0));
            run_verified_entry_semcode(&entry).expect("execute");
            assert_eq!(
                VM_TEST_EQUALITY_VISITS.with(|c| c.get()),
                2 * usize::from(depth) + 1
            );
        }
        fn map_layer(v: &Value) -> Value {
            Value::Map(
                [(MapKey::I32(1), v.clone()), (MapKey::I32(2), v.clone())]
                    .into_iter()
                    .collect(),
            )
        }
        let mut lhs = Value::I32(7);
        let mut rhs = Value::I32(7);
        for depth in 1..=16 {
            lhs = map_layer(&lhs);
            rhs = map_layer(&rhs);
            VM_TEST_EQUALITY_VISITS.with(|c| c.set(0));
            assert_eq!(sequence_membership(&[lhs.clone()], &rhs), Ok(true));
            // Distinct borrowed map wrappers are separate keys, even if they
            // share a root. Revisited entry references still collapse the DAG.
            assert_eq!(VM_TEST_EQUALITY_VISITS.with(|c| c.get()), 4 * depth - 1);
        }
        let nan = map_layer(&Value::F64(f64::NAN));
        assert_eq!(
            sequence_membership(std::slice::from_ref(&nan), &nan),
            Ok(false)
        );
        let mut changed = lhs.clone();
        if let Value::Map(ref mut map) = changed {
            map.insert(MapKey::I32(2), Value::Unit);
        }
        assert_eq!(sequence_membership(&[lhs.clone()], &changed), Ok(false));
        let a = sequence(vec![lhs.clone(), lhs.clone()]);
        let b = sequence(vec![lhs, changed]);
        assert_eq!(sequence_membership(&[a], &b), Ok(false));
    }

    #[test]
    fn membership_map_content_not_tree_shape_or_pointer_identity() {
        let pairs = [
            (MapKey::I32(1), Value::Bytes(vec![7])),
            (MapKey::I32(2), Value::F64(-0.0)),
            (MapKey::I32(3), Value::Unit),
            (MapKey::I32(4), Value::Text("v".into())),
        ];
        let a: SemMap = pairs.clone().into_iter().collect();
        let b: SemMap = pairs.clone().into_iter().rev().collect();
        assert_ne!(a.root_key(), b.root_key());
        assert_eq!(
            sequence_membership(&[Value::Map(a.clone())], &Value::Map(b.clone())),
            Ok(true)
        );
        let mut other = b;
        other.insert(MapKey::I32(2), Value::F64(0.0));
        assert_eq!(
            sequence_membership(&[Value::Map(a.clone())], &Value::Map(other.clone())),
            Ok(true)
        );
        other.insert(MapKey::I32(5), Value::Unit);
        assert_eq!(
            sequence_membership(&[Value::Map(a)], &Value::Map(other)),
            Ok(false)
        );
        let x: SemMap = [(MapKey::I32(1), Value::Unit)].into_iter().collect();
        let y: SemMap = [(MapKey::I32(2), Value::Unit)].into_iter().collect();
        assert_eq!(
            sequence_membership(&[Value::Map(x)], &Value::Map(y)),
            Ok(false)
        );
    }
    // A small, explicit host-stack budget makes this a lifecycle test rather
    // than a test of the machine's default stack reservation. No guest program
    // or resource quota is changed by the fixture.
    #[test]
    fn lifecycle_register_replacement_releases_deep_owned_values() {
        std::thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(|| {
                let leaf = Arc::new(vec![Value::I32(7)]);
                let weak = Arc::downgrade(&leaf);
                let mut value = Value::Sequence(leaf);
                for depth in 0..16384 {
                    value = match depth % 5 {
                        0 => Value::Sequence(Arc::new(vec![value])),
                        1 => Value::Tuple(vec![value, Value::I32(1)]),
                        2 => Value::Record(RecordCarrier {
                            type_name: "R".into(),
                            slots: vec![value],
                        }),
                        3 => Value::Adt(AdtCarrier {
                            type_name: "A".into(),
                            variant_name: "V".into(),
                            tag: 0,
                            payload: vec![value],
                        }),
                        _ => Value::Closure(ClosureValue {
                            function_name: "f".into(),
                            captures: vec![value],
                        }),
                    };
                }
                let mut frame = Frame {
                    pc: 0,
                    regs: vec![RegisterSlot::Uninitialized],
                    locals: HashMap::new(),
                    active_borrowed_paths: Vec::new(),
                    pending_site_borrows: Vec::new(),
                    func: "fixture".into(),
                    return_dst: None,
                };
                let config = ExecutionConfig::for_context(ExecutionContext::VerifiedLocal);
                write_reg(&mut frame, 0, value, &config.quotas).expect("write");
                assert_eq!(weak.strong_count(), 1);
                write_reg(&mut frame, 0, Value::I32(11), &config.quotas).expect("replace");
                assert_eq!(weak.strong_count(), 0, "owned leaf must be released");
                assert!(matches!(frame.regs[0], RegisterSlot::Value(Value::I32(11))));
            })
            .expect("start bounded-stack lifecycle test")
            .join()
            .expect("lifecycle test completed");
    }

    #[test]
    fn lifecycle_shared_sequence_preserves_surviving_owner_and_releases_last() {
        let leaf = Arc::new(vec![Value::I32(19)]);
        let leaf_weak = Arc::downgrade(&leaf);
        let shared = Arc::new(vec![Value::Sequence(leaf), Value::Text("kept".into())]);
        let shared_weak = Arc::downgrade(&shared);
        let other = shared.clone();
        retire_value(Value::Tuple(vec![Value::Sequence(shared), Value::Unit]));
        assert_eq!(shared_weak.strong_count(), 1);
        assert_eq!(leaf_weak.strong_count(), 1);
        assert_eq!(other[1], Value::Text("kept".into()));
        retire_value(Value::Sequence(other));
        assert_eq!(shared_weak.strong_count(), 0);
        assert_eq!(leaf_weak.strong_count(), 0);
    }

    #[test]
    fn lifecycle_frame_release_handles_aliases_in_registers_and_locals() {
        let leaf = Arc::new(vec![Value::I32(23)]);
        let weak = Arc::downgrade(&leaf);
        let frame = Frame {
            pc: 0,
            regs: vec![
                RegisterSlot::Value(Value::Sequence(leaf.clone())),
                RegisterSlot::Uninitialized,
                RegisterSlot::Value(Value::Tuple(vec![Value::Sequence(leaf.clone())])),
            ],
            locals: [(SymbolId::new(0), Value::Sequence(leaf))]
                .into_iter()
                .collect(),
            active_borrowed_paths: Vec::new(),
            pending_site_borrows: Vec::new(),
            func: "fixture".into(),
            return_dst: None,
        };
        assert_eq!(weak.strong_count(), 3);
        retire_frame(frame);
        assert_eq!(weak.strong_count(), 0);
    }

    #[test]
    fn lifecycle_rejected_register_write_preserves_existing_value() {
        let original = Arc::new(vec![Value::I32(2)]);
        let original_weak = Arc::downgrade(&original);
        let rejected = Arc::new(vec![Value::I32(3)]);
        let rejected_weak = Arc::downgrade(&rejected);
        let mut frame = Frame {
            pc: 0,
            regs: vec![RegisterSlot::Value(Value::Sequence(original))],
            locals: HashMap::new(),
            active_borrowed_paths: Vec::new(),
            pending_site_borrows: Vec::new(),
            func: "fixture".into(),
            return_dst: None,
        };
        let mut config = ExecutionConfig::for_context(ExecutionContext::VerifiedLocal);
        config.quotas.max_registers = 1;
        let result = write_reg(&mut frame, 1, Value::Sequence(rejected), &config.quotas);
        assert!(matches!(
            result,
            Err(RuntimeError::QuotaExceeded(QuotaExceeded {
                kind: QuotaKind::Registers,
                limit: 1,
                used: 2,
            }))
        ));
        assert_eq!(frame.regs.len(), 1);
        assert_eq!(original_weak.strong_count(), 1);
        assert_eq!(rejected_weak.strong_count(), 0);
        retire_frame(frame);
        assert_eq!(original_weak.strong_count(), 0);
    }
    #[test]
    fn lifecycle_terminal_paths_release_frame_values_and_preserve_counters() {
        let bytes = sm_emit::compile_program_to_semcode("fn main() { return; }").expect("compile");
        for max_steps in [0, 1] {
            let mut config = ExecutionConfig::for_context(ExecutionContext::VerifiedLocal);
            config.quotas.max_steps = max_steps;
            let token = verify_semcode_token_with_quotas(&bytes, config.quotas).expect("verify");
            let entry = token.require_entry("main").expect("entry");
            let program = prepare_verified_execution(&entry, config.quotas).expect("prepare");
            let mut vm = VM {
                functions: program.functions,
                callstack: Vec::new(),
                config,
                effect_calls: 0,
                steps: 0,
                calls: 0,
                symbols: program.runtime_symbols,
                prng_state: 0,
                peak_frames: 0,
                arg_governor: None,
            };
            push_frame(&mut vm, "main", Vec::new(), None).expect("frame");
            // Inject a host-owned fixture into an otherwise unused register.
            // This tests the terminal cleanup path, not source-language
            // admissibility of arbitrary recursive Value shapes.
            let leaf = Arc::new(vec![Value::I32(29)]);
            let weak = Arc::downgrade(&leaf);
            write_reg(
                &mut vm.callstack[0],
                15,
                Value::Sequence(leaf),
                &vm.config.quotas,
            )
            .expect("fixture register");
            let mut host = UnavailableVmHost;
            let mut observation = HelloObservationRuntime::discard();
            let result = exec_loop(&mut vm, &mut host, &mut observation);
            if max_steps == 0 {
                assert!(matches!(
                    result,
                    Err(RuntimeError::QuotaExceeded(QuotaExceeded {
                        kind: QuotaKind::Steps,
                        limit: 0,
                        used: 1,
                    }))
                ));
                assert_eq!(vm.steps, 0);
            } else {
                assert_eq!(result, Ok(Value::Unit));
                assert_eq!(vm.steps, 1);
            }
            assert_eq!(vm.calls, 0);
            assert_eq!(vm.effect_calls, 0);
            assert_eq!(vm.peak_frames, 1);
            assert!(vm.callstack.is_empty());
            assert_eq!(weak.strong_count(), 0);
        }
    }

    #[test]
    fn lifecycle_concurrent_retirement_releases_shared_buffer_exactly_once() {
        let leaf = Arc::new(vec![Value::I32(31)]);
        let leaf_weak = Arc::downgrade(&leaf);
        let mut value = Value::Sequence(leaf);
        for _ in 0..1024 {
            value = Value::Sequence(Arc::new(vec![value]));
        }
        let Value::Sequence(shared) = value else {
            unreachable!()
        };
        let shared_weak = Arc::downgrade(&shared);
        let other = shared.clone();
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let b = barrier.clone();
        let first = std::thread::spawn(move || {
            b.wait();
            retire_value(Value::Sequence(shared));
        });
        barrier.wait();
        retire_value(Value::Sequence(other));
        first.join().expect("retire shared owner");
        assert_eq!(shared_weak.strong_count(), 0);
        assert_eq!(leaf_weak.strong_count(), 0);
    }

    #[test]
    fn lifecycle_register_replacement_retires_mixed_map_values() {
        std::thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(|| {
                let leaf = Arc::new(vec![Value::I32(37)]);
                let weak = Arc::downgrade(&leaf);
                let mut value = Value::Sequence(leaf);
                for _ in 0..16384 {
                    value = Value::Map([(MapKey::I32(0), value)].into_iter().collect());
                }
                let mut frame = Frame {
                    pc: 0,
                    regs: vec![RegisterSlot::Uninitialized],
                    locals: HashMap::new(),
                    active_borrowed_paths: Vec::new(),
                    pending_site_borrows: Vec::new(),
                    func: "fixture".into(),
                    return_dst: None,
                };
                let config = ExecutionConfig::for_context(ExecutionContext::VerifiedLocal);
                write_reg(&mut frame, 0, Value::Tuple(vec![value]), &config.quotas).expect("write");
                assert_eq!(weak.strong_count(), 1);
                write_reg(&mut frame, 0, Value::I32(11), &config.quotas).expect("replace");
                assert_eq!(weak.strong_count(), 0);
                assert!(matches!(frame.regs[0], RegisterSlot::Value(Value::I32(11))));
            })
            .expect("spawn mixed VM lifecycle fixture")
            .join()
            .expect("retire map from register");
    }

    fn structural_clone_fixture_vm() -> VM {
        VM {
            functions: HashMap::new(),
            callstack: Vec::new(),
            config: ExecutionConfig::for_context(ExecutionContext::VerifiedLocal),
            effect_calls: 0,
            steps: 0,
            calls: 0,
            symbols: RuntimeSymbolTable::new(),
            prng_state: 0,
            peak_frames: 0,
            arg_governor: None,
        }
    }

    #[test]
    fn structural_clone_register_deep_inline_graph() {
        std::thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(|| {
                let leaf = Arc::new(vec![Value::I32(71)]);
                let weak = Arc::downgrade(&leaf);
                let mut value = Value::Sequence(leaf);
                for depth in 0..16384 {
                    value = match depth % 4 {
                        0 => Value::Tuple(vec![Value::I32(depth), value]),
                        1 => Value::Record(RecordCarrier {
                            type_name: "R".into(),
                            slots: vec![value, Value::I32(depth)],
                        }),
                        2 => Value::Adt(AdtCarrier {
                            type_name: "A".into(),
                            variant_name: "V".into(),
                            tag: 7,
                            payload: vec![Value::I32(depth), value],
                        }),
                        _ => Value::Closure(ClosureValue {
                            function_name: "f".into(),
                            captures: vec![value, Value::I32(depth)],
                        }),
                    };
                }
                let mut vm = structural_clone_fixture_vm();
                vm.callstack.push(Frame {
                    pc: 0,
                    regs: vec![RegisterSlot::Value(value)],
                    locals: HashMap::new(),
                    active_borrowed_paths: vec![],
                    pending_site_borrows: vec![],
                    func: "fixture".into(),
                    return_dst: None,
                });
                let cloned = {
                    let (_, state) = split_vm(&mut vm);
                    get_reg(&state, 0, 0).expect("clone register")
                };
                assert_eq!(weak.strong_count(), 2);
                let mut cursor = &cloned;
                for depth in (0..16384).rev() {
                    cursor = match cursor {
                        Value::Tuple(items) if depth % 4 == 0 => {
                            assert_eq!(items.len(), 2);
                            assert_eq!(items[0], Value::I32(depth));
                            &items[1]
                        }
                        Value::Record(r) if depth % 4 == 1 => {
                            assert_eq!(r.type_name, "R");
                            assert_eq!(r.slots.len(), 2);
                            assert_eq!(r.slots[1], Value::I32(depth));
                            &r.slots[0]
                        }
                        Value::Adt(a) if depth % 4 == 2 => {
                            assert_eq!((&*a.type_name, &*a.variant_name, a.tag), ("A", "V", 7));
                            assert_eq!(a.payload.len(), 2);
                            assert_eq!(a.payload[0], Value::I32(depth));
                            &a.payload[1]
                        }
                        Value::Closure(c) if depth % 4 == 3 => {
                            assert_eq!(c.function_name, "f");
                            assert_eq!(c.captures.len(), 2);
                            assert_eq!(c.captures[1], Value::I32(depth));
                            &c.captures[0]
                        }
                        _ => panic!("wrong inline variant at depth {depth}"),
                    };
                }
                assert!(
                    matches!(cursor, Value::Sequence(items) if items.as_slice() == [Value::I32(71)])
                );
                retire_value(cloned);
                assert_eq!(weak.strong_count(), 1);
                retire_frame(vm.callstack.pop().expect("frame"));
                assert_eq!(weak.strong_count(), 0);
            })
            .expect("spawn clone fixture")
            .join()
            .expect("clone fixture completes");
    }

    #[test]
    fn structural_clone_register_matches_derived_and_preserves_sharing() {
        let sequence = Arc::new(vec![Value::Text("shared".into())]);
        let map: SemMap = [(MapKey::I32(1), Value::Sequence(sequence.clone()))]
            .into_iter()
            .collect();
        let original = Value::Tuple(vec![
            Value::Quad(QuadVal::S),
            Value::Bool(true),
            Value::Text("text".into()),
            Value::Bytes(vec![0, 255]),
            Value::Sequence(sequence.clone()),
            Value::Map(map),
            Value::Closure(ClosureValue {
                function_name: "empty".into(),
                captures: vec![],
            }),
            Value::I32(-7),
            Value::F64(-0.0),
            Value::U32(9),
            Value::Fx(-13),
            Value::Tuple(vec![]),
            Value::Record(RecordCarrier {
                type_name: "R".into(),
                slots: vec![],
            }),
            Value::Adt(AdtCarrier {
                type_name: "A".into(),
                variant_name: "V".into(),
                tag: 42,
                payload: vec![Value::Sequence(sequence.clone()), Value::Unit],
            }),
            Value::Unit,
        ]);
        let expected = original.clone();
        let mut vm = structural_clone_fixture_vm();
        vm.callstack.push(Frame {
            pc: 0,
            regs: vec![RegisterSlot::Value(original)],
            locals: HashMap::new(),
            active_borrowed_paths: vec![],
            pending_site_borrows: vec![],
            func: "fixture".into(),
            return_dst: None,
        });
        let cloned = {
            let (_, state) = split_vm(&mut vm);
            get_reg(&state, 0, 0).expect("clone")
        };
        assert_eq!(cloned, expected);
        let Value::Tuple(items) = &cloned else {
            panic!("tuple")
        };
        assert!(matches!(&items[4], Value::Sequence(s) if Arc::ptr_eq(s, &sequence)));
        let Value::Map(map) = &items[5] else {
            panic!("map")
        };
        assert!(
            matches!(map.get(&MapKey::I32(1)), Some(Value::Sequence(s)) if Arc::ptr_eq(s, &sequence))
        );
        let Value::F64(f) = &items[8] else {
            panic!("float")
        };
        assert_eq!(f.to_bits(), (-0.0f64).to_bits());
        retire_value(cloned);
        retire_value(expected);
        retire_frame(vm.callstack.pop().expect("frame"));
        assert_eq!(Arc::strong_count(&sequence), 1);
    }

    // Host-side fixture for ordinary ownership cleanup. This does not assert
    // that an arbitrary nested value is constructible by verified guest code.
    fn temporary_lifecycle_fixture() -> (Value, std::sync::Weak<Vec<Value>>) {
        let leaf = Arc::new(vec![Value::I32(41)]);
        let weak = Arc::downgrade(&leaf);
        let mut value = Value::Sequence(leaf);
        for depth in 0..16384 {
            value = match depth % 4 {
                0 => Value::Tuple(vec![value]),
                1 => Value::Record(RecordCarrier {
                    type_name: "R".into(),
                    slots: vec![value],
                }),
                2 => Value::Adt(AdtCarrier {
                    type_name: "A".into(),
                    variant_name: "V".into(),
                    tag: 0,
                    payload: vec![value],
                }),
                _ => Value::Closure(ClosureValue {
                    function_name: "fixture".into(),
                    captures: vec![value],
                }),
            };
        }
        (value, weak)
    }

    #[test]
    fn temporary_lifecycle_rejected_frame_releases_owned_arguments() {
        std::thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(|| {
                let (value, weak) = temporary_lifecycle_fixture();
                let mut vm = structural_clone_fixture_vm();
                let result = push_frame(&mut vm, "missing", vec![value], None);
                assert_eq!(result, Err(RuntimeError::UnknownFunction("missing".into())));
                assert_eq!(weak.strong_count(), 0);
                assert!(vm.callstack.is_empty());
                assert_eq!(
                    (vm.steps, vm.calls, vm.peak_frames, vm.effect_calls),
                    (0, 0, 0, 0)
                );
            })
            .expect("spawn cleanup fixture")
            .join()
            .expect("rejected frame cleanup");
    }

    #[test]
    fn temporary_lifecycle_partial_operand_collection_preserves_first_error() {
        std::thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(|| {
                for dead in [false, true] {
                    for long in [false, true] {
                        let (value, weak) = temporary_lifecycle_fixture();
                        let mut vm = structural_clone_fixture_vm();
                        vm.callstack.push(Frame {
                            pc: 0,
                            regs: vec![RegisterSlot::Value(value), RegisterSlot::Uninitialized],
                            locals: HashMap::new(),
                            active_borrowed_paths: Vec::new(),
                            pending_site_borrows: Vec::new(),
                            func: "fixture".into(),
                            return_dst: None,
                        });
                        let mut sources = vec![0; if long { 9 } else { 1 }];
                        sources.push(1);
                        sources.push(99);
                        let (_, mut state) = split_vm(&mut vm);
                        let result = collect_register_values(
                            &mut state,
                            0,
                            &sources,
                            if dead { Some(&[0][..]) } else { None },
                        );
                        assert_eq!(
                            result,
                            Err(RuntimeError::BadFormat("read uninitialized reg r1".into()))
                        );
                        assert_eq!(weak.strong_count(), if dead { 0 } else { 1 });
                        assert_eq!(
                            matches!(state.callstack[0].regs[0], RegisterSlot::Uninitialized),
                            dead
                        );
                        retire_frame(vm.callstack.pop().expect("frame"));
                        assert_eq!(weak.strong_count(), 0);
                    }
                }
            })
            .expect("spawn cleanup fixture")
            .join()
            .expect("partial collection cleanup");
    }

    #[test]
    fn v4_effects_unavailable_host_returns_unavailable_with_zero_extra_steps() {
        let src = "fn main() { let _ = args_read(0u32); return; }\n";
        let bytes = sm_ir::compile_program_to_semcode(src).expect("compile");
        let verified = sm_verify::verify_semcode_token(&bytes).expect("verify");
        let entry = verified.require_entry("main").expect("entry");
        let run_no_host = |model: sm_runtime_core::CostModel| {
            let cfg = ExecutionConfig::for_context(ExecutionContext::VerifiedLocal)
                .with_cost_model(model);
            let program = prepare_verified_execution(&entry, cfg.quotas).expect("prepare");
            let mut vm = VM {
                functions: program.functions,
                callstack: Vec::new(),
                config: cfg,
                effect_calls: 0,
                steps: 0,
                calls: 0,
                symbols: program.runtime_symbols,
                prng_state: 0,
                peak_frames: 0,
                arg_governor: None,
            };
            let mut host = UnavailableVmHost;
            let mut obs = HelloObservationRuntime::discard();
            let res = push_frame(&mut vm, entry.entry(), Vec::new(), None)
                .and_then(|()| exec_loop(&mut vm, &mut host, &mut obs).map(retire_value));
            (res, vm.steps)
        };
        let (res_v3, steps_v3) = run_no_host(sm_runtime_core::CostModel::CalibratedV3);
        let (res_v4, steps_v4) = run_no_host(sm_runtime_core::CostModel::CalibratedV4Effects);
        assert!(matches!(
            res_v4,
            Err(RuntimeError::HostAbi(ref e)) if e.kind == AbiFailureKind::Unavailable
        ));
        assert_eq!(res_v3, res_v4);
        assert_eq!(steps_v3, steps_v4);
    }

    #[test]
    fn v4_effects_invokes_capability_checker_exactly_once_per_effect() {
        struct CountingCap {
            inner: prom_cap::CapabilityManifest,
            calls: std::cell::Cell<usize>,
        }
        impl prom_cap::CapabilityChecker for CountingCap {
            fn require(
                &self,
                capability: prom_cap::CapabilityKind,
            ) -> Result<(), prom_cap::CapabilityDenied> {
                self.calls.set(self.calls.get() + 1);
                self.inner.require(capability)
            }

            fn manifest_metadata(&self) -> prom_cap::CapabilityManifestMetadata {
                self.inner.manifest_metadata()
            }
        }
        struct StubAppHost;
        impl prom_abi::ApplicationHostAbi for StubAppHost {
            fn args_read(&mut self, _index: u32) -> Result<String, prom_abi::AbiError> {
                Ok("ok".to_string())
            }
            fn stdin_read_text(&mut self) -> Result<String, prom_abi::AbiError> {
                Ok(String::new())
            }
            fn stdout_write(&mut self, _text: &str) -> Result<(), prom_abi::AbiError> {
                Ok(())
            }
            fn stderr_write(&mut self, _text: &str) -> Result<(), prom_abi::AbiError> {
                Ok(())
            }
            fn path_inspect(&mut self, _path: &str) -> Result<bool, prom_abi::AbiError> {
                Ok(true)
            }
            fn fs_read_text(&mut self, _path: &str) -> Result<String, prom_abi::AbiError> {
                Ok(String::new())
            }
            fn fs_write_text(
                &mut self,
                _path: &str,
                _text: &str,
            ) -> Result<(), prom_abi::AbiError> {
                Ok(())
            }
            fn time_duration_millis(&mut self) -> Result<u32, prom_abi::AbiError> {
                Ok(5)
            }
        }
        let src = "fn main() { let _ = args_read(0u32); stdout_write(\"hi\"); return; }\n";
        let bytes = sm_ir::compile_program_to_semcode(src).expect("compile");
        let verified = sm_verify::verify_semcode_token(&bytes).expect("verify");
        let entry = verified.require_entry("main").expect("entry");
        let mut inner = prom_cap::CapabilityManifest::new();
        inner.allow(prom_cap::CapabilityKind::ArgsRead);
        inner.allow(prom_cap::CapabilityKind::StdoutWrite);
        let cap = CountingCap {
            inner,
            calls: std::cell::Cell::new(0),
        };
        let mut host = StubAppHost;
        let cfg_v4 = ExecutionConfig::for_context(ExecutionContext::VerifiedLocal)
            .with_cost_model(sm_runtime_core::CostModel::CalibratedV4Effects);
        let metered =
            run_verified_entry_semcode_with_application_host_and_capabilities_and_config_metered(
                &entry, &mut host, &cap, cfg_v4,
            );
        assert!(metered.result.is_ok(), "{:?}", metered.result);
        assert_eq!(metered.counters.expect("counters").effect_calls, 2);
        assert_eq!(
            cap.calls.get(),
            2,
            "CapabilityChecker must be invoked exactly once per admitted host effect"
        );
    }
}
