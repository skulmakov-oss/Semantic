use super::*;
use crate::generics::{plan_instances, GenericContext, MAX_INSTANCE_INSTRUCTIONS};
use crate::semcode_decode::{MAX_FUNCTIONS, MAX_SIGNATURE_PARAMETERS_PER_FUNCTION};
use crate::semcode_format::{
    header_spec_from_magic, rev30_builtin, rev31_builtin, rev32_builtin,
    structural_map_builtin_arity, write_f64_le, write_i32_le, write_u16_le, write_u32_le,
    AdtDescriptorTable, CallableValueFamily, Opcode, ACTIVATION_MODE_FRAME_ENTRY,
    ACTIVATION_MODE_STORE_VAR_SITE, MAGIC0, MAGIC1, MAGIC10, MAGIC11, MAGIC12, MAGIC13, MAGIC14,
    MAGIC15, MAGIC16, MAGIC17, MAGIC18, MAGIC2, MAGIC20, MAGIC21, MAGIC22, MAGIC23, MAGIC24,
    MAGIC25, MAGIC27, MAGIC28, MAGIC29, MAGIC3, MAGIC30, MAGIC31, MAGIC4, MAGIC5, MAGIC6, MAGIC7,
    MAGIC8, MAGIC9, OWNERSHIP_EVENT_KIND_BORROW, OWNERSHIP_EVENT_KIND_WRITE,
    OWNERSHIP_PATH_COMPONENT_FIELD_SYMBOL, OWNERSHIP_PATH_COMPONENT_SEQUENCE_INDEX,
    OWNERSHIP_PATH_COMPONENT_TUPLE_INDEX, OWNERSHIP_SECTION_TAG,
    SEMCODE_ADT_DESCRIPTOR_MIN_REVISION, SEMCODE_OWNERSHIP_ANCHOR_MIN_REVISION,
    SEMCODE_SIGNATURE_MIN_REVISION, SIGNATURE_SECTION_TAG, WRITE_EXECUTION_MODE_MAKE_RECORD_SITE,
    WRITE_EXECUTION_MODE_STORE_VAR_SITE,
};
use sm_front::types::{int_cast_target, int_literal_value, IntKind};
use sm_front::types::{
    AdtCtorExpr, ClosureCapturePolicy, ClosureLiteral, ClosureType, ClosureValueFamily, IfLetExpr,
    MatchExprArm, MatchPattern, NumericLiteral, RecordPatternItem, RecordPatternTarget,
    SequenceCollectionFamily, SequenceType,
};
use sm_front::{
    nested_match_exhaustiveness, reject_oversized_or_expansion, substitute_type_variables,
    type_check_program_with_generic_calls, CallArg, LoopExpr, TuplePatternItem,
};
use std::collections::{BTreeMap, BTreeSet};

/// SEP-W5R / GAP-07: the source construct an `IrInstr::Assert` checks.
///
/// Every run-time check the compiler emits is an `Assert`; the origin names
/// which one. Clause indices count the function's clauses of that kind in
/// source order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AssertOrigin {
    /// `assert(cond)` in source.
    Assert,
    /// The function's `requires` clause with this index.
    Requires(u16),
    /// The function's `ensures` clause with this index.
    Ensures(u16),
    /// The function's `invariant` clause with this index, at entry or exit.
    Invariant { clause: u16, exit: bool },
    /// `panic(..)`: always fails when reached.
    Panic,
    /// Payload extraction of an ADT variant checks the variant tag.
    AdtPayload,
    /// A `match` without a catch-all that fell through every arm.
    MatchFallthrough,
    /// Hand-written IR (tests, tools) without a source construct.
    Synthetic,
}

impl AssertOrigin {
    /// Stable kind name used in reports and proof certificates.
    pub fn kind(self) -> &'static str {
        match self {
            Self::Assert => "assert",
            Self::Requires(_) => "requires",
            Self::Ensures(_) => "ensures",
            Self::Invariant { exit: false, .. } => "invariant-entry",
            Self::Invariant { exit: true, .. } => "invariant-exit",
            Self::Panic => "panic",
            Self::AdtPayload => "adt-payload",
            Self::MatchFallthrough => "match-fallthrough",
            Self::Synthetic => "synthetic",
        }
    }

    /// The clause index for contract clauses.
    pub fn clause(self) -> Option<u16> {
        match self {
            Self::Requires(i) | Self::Ensures(i) | Self::Invariant { clause: i, .. } => Some(i),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum IrInstr {
    Label {
        name: String,
    },
    LoadQ {
        dst: u16,
        val: QuadVal,
    },
    LoadBool {
        dst: u16,
        val: bool,
    },
    LoadI32 {
        dst: u16,
        val: i32,
    },
    LoadU32 {
        dst: u16,
        val: u32,
    },
    LoadF64 {
        dst: u16,
        val: f64,
    },
    LoadFx {
        dst: u16,
        val: i32,
    },
    LoadText {
        dst: u16,
        val: String,
    },
    ConcatText {
        dst: u16,
        lhs: u16,
        rhs: u16,
    },
    MakeSequence {
        dst: u16,
        items: Vec<u16>,
    },
    SequenceLen {
        dst: u16,
        src: u16,
    },
    SequenceIsEmpty {
        dst: u16,
        src: u16,
    },
    SequenceContains {
        dst: u16,
        seq: u16,
        val: u16,
    },
    SequencePush {
        dst: u16,
        seq: u16,
        val: u16,
    },
    SequencePrepend {
        dst: u16,
        seq: u16,
        val: u16,
    },
    SequencePop {
        dst: u16,
        src: u16,
    },
    MapEmpty {
        dst: u16,
    },
    MapContains {
        dst: u16,
        map: u16,
        key: u16,
    },
    MapGet {
        dst: u16,
        map: u16,
        key: u16,
        default_val: u16,
    },
    MapSet {
        dst: u16,
        map: u16,
        key: u16,
        val: u16,
    },
    RngSeed {
        dst: u16,
        seed: u16,
    },
    RngNextI32 {
        dst: u16,
        lo: u16,
        hi: u16,
    },
    MakeClosure {
        dst: u16,
        name: String,
        captures: Vec<u16>,
    },
    SequenceGet {
        dst: u16,
        src: u16,
        index: u16,
    },
    ClosureCall {
        dst: Option<u16>,
        closure: u16,
        arg: u16,
    },
    AddFx {
        dst: u16,
        lhs: u16,
        rhs: u16,
    },
    SubFx {
        dst: u16,
        lhs: u16,
        rhs: u16,
    },
    MulFx {
        dst: u16,
        lhs: u16,
        rhs: u16,
    },
    DivFx {
        dst: u16,
        lhs: u16,
        rhs: u16,
    },
    MakeTuple {
        dst: u16,
        items: Vec<u16>,
    },
    MakeRecord {
        dst: u16,
        name: String,
        items: Vec<u16>,
        /// #1891 Checkpoint W2A: `Some` iff this exact `MakeRecord`
        /// materializes a source `Expr::RecordUpdate`'s result - the sole
        /// executable effect one or more of that expression's `Write(Field)`
        /// ownership events may be attached to. `None` for a plain
        /// `RecordLiteral` construction, which carries no ownership Write
        /// effect at all.
        write_site: Option<WriteSiteId>,
    },
    MakeAdt {
        dst: u16,
        adt_name: String,
        variant_name: String,
        tag: u16,
        items: Vec<u16>,
    },
    AdtTag {
        dst: u16,
        src: u16,
        adt_name: String,
    },
    AdtGet {
        dst: u16,
        src: u16,
        adt_name: String,
        index: u16,
    },
    RecordGet {
        dst: u16,
        src: u16,
        record_name: String,
        index: u16,
    },
    TupleGet {
        dst: u16,
        src: u16,
        index: u16,
    },
    LoadVar {
        dst: u16,
        name: String,
    },
    StoreVar {
        name: String,
        src: u16,
        activation_site: Option<ActivationSiteId>,
        /// #1891 Checkpoint W2A: `Some` iff this exact `StoreVar` is a
        /// producer-A (`assign_tuple_items`) or producer-B (`Stmt::Assign`)
        /// write-effect site - the exact instruction a Write ownership
        /// event's overlap check must run against, before this instruction
        /// commits. Independent of `activation_site`: a real StoreVar is
        /// never both today (introductions and reassignments are disjoint
        /// producers), but the two fields carry unrelated authorities and
        /// must not be assumed mutually exclusive as a type-level invariant.
        write_site: Option<WriteSiteId>,
    },
    QAnd {
        dst: u16,
        lhs: u16,
        rhs: u16,
    },
    QOr {
        dst: u16,
        lhs: u16,
        rhs: u16,
    },
    QNot {
        dst: u16,
        src: u16,
    },
    QImpl {
        dst: u16,
        lhs: u16,
        rhs: u16,
    },
    QTruthAnd {
        dst: u16,
        lhs: u16,
        rhs: u16,
    },
    QTruthOr {
        dst: u16,
        lhs: u16,
        rhs: u16,
    },
    QTruthNot {
        dst: u16,
        src: u16,
    },
    QTruthImpl {
        dst: u16,
        lhs: u16,
        rhs: u16,
    },
    BoolAnd {
        dst: u16,
        lhs: u16,
        rhs: u16,
    },
    BoolOr {
        dst: u16,
        lhs: u16,
        rhs: u16,
    },
    BoolNot {
        dst: u16,
        src: u16,
    },
    CmpEq {
        dst: u16,
        lhs: u16,
        rhs: u16,
    },
    CmpNe {
        dst: u16,
        lhs: u16,
        rhs: u16,
    },
    CmpI32Lt {
        dst: u16,
        lhs: u16,
        rhs: u16,
    },
    CmpI32Le {
        dst: u16,
        lhs: u16,
        rhs: u16,
    },
    AddI32 {
        dst: u16,
        lhs: u16,
        rhs: u16,
    },
    SubI32 {
        dst: u16,
        lhs: u16,
        rhs: u16,
    },
    MulI32 {
        dst: u16,
        lhs: u16,
        rhs: u16,
    },
    DivI32 {
        dst: u16,
        lhs: u16,
        rhs: u16,
    },
    ModI32 {
        dst: u16,
        lhs: u16,
        rhs: u16,
    },
    // SHF-3A2 (#2008): plain-u32 arithmetic/ordering (`semantic.compiler.u32/0.1`).
    CmpU32Lt {
        dst: u16,
        lhs: u16,
        rhs: u16,
    },
    CmpU32Le {
        dst: u16,
        lhs: u16,
        rhs: u16,
    },
    AddU32 {
        dst: u16,
        lhs: u16,
        rhs: u16,
    },
    SubU32 {
        dst: u16,
        lhs: u16,
        rhs: u16,
    },
    MulU32 {
        dst: u16,
        lhs: u16,
        rhs: u16,
    },
    DivU32 {
        dst: u16,
        lhs: u16,
        rhs: u16,
    },
    ModU32 {
        dst: u16,
        lhs: u16,
        rhs: u16,
    },
    AddF64 {
        dst: u16,
        lhs: u16,
        rhs: u16,
    },
    SubF64 {
        dst: u16,
        lhs: u16,
        rhs: u16,
    },
    MulF64 {
        dst: u16,
        lhs: u16,
        rhs: u16,
    },
    DivF64 {
        dst: u16,
        lhs: u16,
        rhs: u16,
    },
    Jmp {
        label: String,
    },
    JmpIf {
        cond: u16,
        label: String,
    },
    Assert {
        cond: u16,
        /// SEP-W5R / GAP-07: why lowering emitted this check. Not encoded in
        /// SemCode; carried through passes so obligation sites in an artifact
        /// can be attributed (see `compile_program_to_semcode_with_assert_origins`).
        origin: AssertOrigin,
    },
    Call {
        dst: Option<u16>,
        name: String,
        args: Vec<u16>,
    },
    GateRead {
        dst: u16,
        device_id: u16,
        port: u16,
    },
    GateWrite {
        device_id: u16,
        port: u16,
        src: u16,
    },
    PulseEmit {
        signal: String,
    },
    StateQuery {
        dst: u16,
        key: String,
    },
    StateUpdate {
        key: String,
        src: u16,
    },
    EventPost {
        signal: String,
    },
    ClockRead {
        dst: u16,
    },
    Ret {
        src: Option<u16>,
    },
}

/// Canonical execution-layer access path for ownership transport.
///
/// This is intentionally IR-owned and append-only.
///
/// #1725 (FA-04-019): `root` is the *lowered runtime-local key* - the same
/// `__sm_local_<id>_<spelling>` string a matching `StoreVar`/`LoadVar` for
/// that exact binding carries (see `LoweredLocalEnv::resolve`) - not a raw
/// frontend `SymbolId`. OWN0 emission (`emit_ownership_events`) resolves
/// this string against the function's own `StringInterner` (the same table
/// `LoadVar`/`StoreVar` operands are interned into) to get the artifact-
/// local index the VM already expects on load (`build_vm_program_view_from_decoded`'s
/// `remap_paths`). Before #1725 this field held the raw frontend `SymbolId`
/// number directly, which the VM's *consumer* code already (silently,
/// incorrectly) treated as a string-table index - the producer and
/// consumer were never speaking the same identity domain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessPath {
    pub root: String,
    pub components: Vec<PathComponent>,
}

impl AccessPath {
    pub fn new(root: String) -> Self {
        Self {
            root,
            components: Vec::new(),
        }
    }

    pub fn tuple_index(&self, index: u16) -> Self {
        let mut components = self.components.clone();
        components.push(PathComponent::TupleIndex(index));
        Self {
            root: self.root.clone(),
            components,
        }
    }

    pub fn sequence_index_static(&self, index: u32) -> Self {
        let mut components = self.components.clone();
        components.push(PathComponent::SequenceIndexStatic(index));
        Self {
            root: self.root.clone(),
            components,
        }
    }

    pub fn field(&self, name: SymbolId) -> Self {
        let mut components = self.components.clone();
        components.push(PathComponent::Field(name));
        Self {
            root: self.root.clone(),
            components,
        }
    }

    pub fn adt_payload(&self, variant: SymbolId, index: u16) -> Self {
        let mut components = self.components.clone();
        components.push(PathComponent::AdtPayload { variant, index });
        Self {
            root: self.root.clone(),
            components,
        }
    }
}

#[derive(Clone)]
enum SequenceOwnershipPath {
    Exact(AccessPath),
    DynamicFallback(AccessPath),
}

impl SequenceOwnershipPath {
    fn as_path(&self) -> &AccessPath {
        match self {
            Self::Exact(path) | Self::DynamicFallback(path) => path,
        }
    }

    fn is_dynamic_fallback(&self) -> bool {
        matches!(self, Self::DynamicFallback(_))
    }
}

/// #1725 (FA-04-019) follow-up finding: `Field`'s and `AdtPayload::variant`'s
/// raw `SymbolId` are deliberately left unresolved here, unlike
/// `AccessPath.root`. Verified by exhaustive inspection of every consumer
/// in `sm-vm` (`crates/sm-runtime-core/src/lib.rs`'s `PathComponent` carries
/// the full rationale): they are used exclusively as opaque, root-gated
/// equality keys, never resolved through a runtime symbol table - a
/// materially different, already-sound property from root identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathComponent {
    TupleIndex(u16),
    SequenceIndexStatic(u32),
    Field(SymbolId),
    AdtPayload { variant: SymbolId, index: u16 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwnershipPathEventKind {
    Borrow,
    Write,
}

/// Compiler-internal IR authority: identifies one specific Borrow-introducing
/// `StoreVar` instruction within a single function's lowering. Never a
/// runtime address; never serialized as though it were one. See
/// `ExecutableAnchor` for the artifact-side identity #1726 Checkpoint D1
/// resolves this to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ActivationSiteId(pub u32);

/// #1891 Checkpoint W2A: compiler-internal IR authority for a Write
/// ownership effect's exact execution instruction, mirroring
/// `ActivationSiteId`'s role for Borrow but never reusing that type - the
/// two represent different runtime authorities and must not be conflated:
/// `ActivationSiteId` means "successful execution of this exact instruction
/// activates a Borrow once, consumed"; `WriteSiteId` means "every execution
/// of this exact instruction requires re-checking one or more Write paths
/// against the currently active Borrows, before the instruction commits,
/// never consumed." Allocated from a separate function-local monotonic
/// counter (`LoweredLocalEnv::fresh_write_site`), never derived from or
/// compared against an `ActivationSiteId`. Only `IrInstr::StoreVar` (the
/// exact assignment instruction, producers A/`assign_tuple_items` and
/// B/`Stmt::Assign`) and `IrInstr::MakeRecord` (the exact instruction
/// materializing a `RecordUpdate` expression's result, producer C) may ever
/// carry one - see each producer's own site-minting code for the proof
/// that this is the correct, sole executable effect. Never a runtime
/// address; never serialized as though it were one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WriteSiteId(pub u32);

/// #1726 Checkpoint D1: the exact emitted-instruction-stream identity the VM
/// can actually visit — a byte offset relative to the function's
/// `instr_start`, identical in domain to `Frame.pc`/`DebugSymbol.pc` in
/// `sm-vm`/`sm-format` (confirmed by direct reading of `sm-vm`'s dispatch
/// loop: `cur = f.instr_start + pc` before the opcode byte is read). Distinct
/// from `ActivationSiteId` (compiler IR authority), `SymbolId` (string-table
/// identity), and any IR vector index or instruction ordinal — never conflate
/// these domains. Produced only by reading back the real length of
/// `instr_stream` as `emit_instr` actually writes it, never by a predicted
/// size or by re-deriving position from IR order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ExecutableAnchor(pub u32);

/// The resolved activation authority for one Borrow ownership event, computed
/// at emission time (#1726 Checkpoint D1). `FrameEntry` is today's existing
/// behavior (used by the ADT/Option/Result producer, which never allocates an
/// `ActivationSiteId`). `StoreVarSite` is the frozen Tuple/Record producers'
/// resolved anchor once their `ActivationSiteId` is proven to correspond to
/// exactly one surviving, actually-emitted `StoreVar`. This is a structural
/// resolution only — it carries no verifier admission or VM activation
/// semantics; those are separate, later checkpoints (D2, D3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BorrowActivationResolved {
    FrameEntry,
    StoreVarSite(ExecutableAnchor),
}

/// The resolved execution authority for one Write ownership event, computed
/// at emission time (#1891 Checkpoint W2C), mirroring `BorrowActivationResolved`'s
/// D1 pattern for Borrow but keyed from `WriteSiteId` and never conflated
/// with it. Preserves which of the two valid Write producer instruction
/// kinds (W1.5/W2A: `StoreVar` for producers A/B, `MakeRecord` for producer
/// C) resolved this site, rather than collapsing to a bare `ExecutableAnchor`
/// — this structural distinction is retained as evidence for W2D/W2E's
/// eventual wire-encoding decision, which this checkpoint does not make.
/// This is a structural resolution only, computed purely in-memory — it is
/// never serialized, and today's rev21 Write wire bytes are unchanged by its
/// existence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteExecutionResolved {
    StoreVarSite(ExecutableAnchor),
    MakeRecordSite(ExecutableAnchor),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnershipPathEvent {
    pub kind: OwnershipPathEventKind,
    pub path: AccessPath,
    /// Borrow-only. `write_site` is Write-only. Never both `Some` on the
    /// same event - `validate_write_sites` (#1891 Checkpoint W2A) fails
    /// closed on a Borrow event carrying a `write_site`, mirroring
    /// `validate_activation_sites`'s existing symmetric check for a Write
    /// event carrying an `activation_site`.
    pub activation_site: Option<ActivationSiteId>,
    /// Write-only. See `WriteSiteId`'s own doc comment for the authority
    /// this represents and why it is never `ActivationSiteId`.
    pub write_site: Option<WriteSiteId>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct IrFunction {
    pub name: String,
    pub instrs: Vec<IrInstr>,
    pub ownership_events: Vec<OwnershipPathEvent>,
    /// The canonical callable-signature record for this function (#1773 /
    /// FA-09-005): one executable runtime family per parameter, in
    /// declaration order. This is the source of truth `emit_semcode_function`
    /// writes into each function's `SIG0` wire section - see
    /// `callable_family_for_type` for the source-`Type` to
    /// `CallableValueFamily` mapping this is derived from.
    pub params: Vec<CallableValueFamily>,
}

/// Maps a canonicalized source `Type` to the executable runtime family a
/// value of that type actually has (#1773 / FA-09-005 approved architecture
/// decision). This is the callable-signature type-family checkpoint made
/// executable: every variant is handled explicitly (no wildcard arm), so a
/// future `Type` variant added without updating this function is a
/// compile-time error, not a silent gap.
///
/// `Type::QVec` is the one currently-legal source parameter type with no
/// sound executable family - real, parser-writable, typechecks, and can
/// lower when unused, but `sm-vm::Value` has no corresponding variant and no
/// lowering path anywhere ever constructs one (see the #1773 architecture
/// checkpoint and its QVec follow-up, both posted to issue #1773). Per the
/// owner's decision, this is a deterministic *emission/compilation* failure,
/// not a wire-format tag and not deferred to VM execution.
///
/// `Type::RangeI32` and `Type::TypeVar` can never reach this function as a
/// resolved, written parameter type (see the same checkpoint), so their
/// arms exist only for exhaustiveness and return a descriptive error rather
/// than `unreachable!()`, matching this codebase's "no fallback" discipline
/// if that invariant is ever violated.
fn callable_family_for_type(ty: &Type) -> Result<CallableValueFamily, CompilePipelineError> {
    match ty {
        Type::Quad => Ok(CallableValueFamily::Quad),
        Type::Bool => Ok(CallableValueFamily::Bool),
        Type::Text => Ok(CallableValueFamily::Text),
        Type::Bytes => Ok(CallableValueFamily::Bytes),
        Type::Sequence(_) => Ok(CallableValueFamily::Sequence),
        Type::Map(_) => Ok(CallableValueFamily::Map),
        Type::Closure(_) => Ok(CallableValueFamily::Closure),
        Type::I32 => Ok(CallableValueFamily::I32),
        Type::U32 => Ok(CallableValueFamily::U32),
        Type::Int(_) => Ok(CallableValueFamily::Int),
        Type::Fx => Ok(CallableValueFamily::Fx),
        Type::F64 => Ok(CallableValueFamily::F64),
        // #1773: a unit annotation is compile-time-only (parser restricts it
        // to i32/u32/f64/fx bases; `erase_units()` strips it recursively;
        // `legacy_lowering` has zero `Type::Measured`-specific handling
        // anywhere else) - the runtime family is the erased base's family.
        Type::Measured(base, _) => callable_family_for_type(base),
        Type::Tuple(_) => Ok(CallableValueFamily::Tuple),
        // #1773: both lower via `IrInstr::AdtTag`, the same instruction
        // `Type::Adt` uses (legacy_lowering.rs match arms grouping
        // `Type::Adt(_) | Type::Option(_) | Type::Result(_, _)` together) -
        // the runtime representation genuinely is `Value::Adt` for all three.
        Type::Option(_) => Ok(CallableValueFamily::Adt),
        Type::Result(_, _) => Ok(CallableValueFamily::Adt),
        Type::Record(_) => Ok(CallableValueFamily::Record),
        Type::Adt(_) => Ok(CallableValueFamily::Adt),
        Type::Unit => Ok(CallableValueFamily::Unit),
        Type::QVec(_) => Err(CompilePipelineError::Frontend(FrontendError {
            detail: None,
            pos: 0,
            message:
                "'qvec' has no executable runtime value representation and cannot be used as a \
                 callable parameter type (#1773 architecture decision: qvec is real, \
                 parser-writable, typechecking syntax with no corresponding sm-vm::Value variant \
                 and no lowering path that ever constructs one)"
                    .to_string(),
        })),
        Type::RangeI32 => Err(CompilePipelineError::InternalIr(IrError {
            message: "'RangeI32' is a range-expression-only type and should be \
                       unreachable as a resolved callable parameter type"
                .to_string(),
        })),
        Type::TypeVar(_) => Err(CompilePipelineError::InternalIr(IrError {
            message: "an unresolved type-inference variable should be \
                       unreachable as a resolved callable parameter type"
                .to_string(),
        })),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ImmutableIrProgram {
    funcs: Vec<IrFunction>,
}

impl ImmutableIrProgram {
    pub fn from_vec(funcs: Vec<IrFunction>) -> Self {
        Self { funcs }
    }

    pub fn functions(&self) -> &[IrFunction] {
        &self.funcs
    }
}

#[derive(Debug, Clone, PartialEq)]
struct LoweredFunctionBundle {
    primary: IrFunction,
    lifted: Vec<IrFunction>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogosIrLaw {
    pub name: String,
    pub priority: u32,
    pub when_count: usize,
}

const FX_SCALE: i32 = 1_000;

fn iterable_for_gap_message() -> &'static str {
    "iterable 'for x in collection' currently requires built-in Sequence(type), i32 range, or a direct record `Iterable` impl shaped as `fn next(self: Self, index: i32) -> Option(Item)`"
}

fn encode_fx_literal(value: f64) -> Result<i32, FrontendError> {
    let scaled = value * FX_SCALE as f64;
    if !scaled.is_finite() {
        return Err(FrontendError {
            detail: None,
            pos: 0,
            message: "fx literal is not finite".to_string(),
        });
    }
    let rounded = scaled.round();
    if rounded < i32::MIN as f64 || rounded > i32::MAX as f64 {
        return Err(FrontendError {
            detail: None,
            pos: 0,
            message: "fx literal is out of range for the v1 fixed-point carrier".to_string(),
        });
    }
    Ok(rounded as i32)
}

fn try_encode_fx_literal_expr(
    expr_id: ExprId,
    arena: &AstArena,
) -> Result<Option<i32>, FrontendError> {
    match arena.expr(expr_id) {
        Expr::NumericLiteral(literal) => match literal {
            NumericLiteral::I32(value) => value
                .checked_mul(FX_SCALE)
                .ok_or(FrontendError {
                    detail: None,
                    pos: 0,
                    message: "fx literal is out of range for the v1 fixed-point carrier"
                        .to_string(),
                })
                .map(Some),
            NumericLiteral::Int(..) | NumericLiteral::Unsuffixed(_) => Ok(None),
            NumericLiteral::U32(value) => {
                let value = i32::try_from(*value).map_err(|_| FrontendError {
                    detail: None,
                    pos: 0,
                    message: "fx literal is out of range for the v1 fixed-point carrier"
                        .to_string(),
                })?;
                value
                    .checked_mul(FX_SCALE)
                    .ok_or(FrontendError {
                        detail: None,
                        pos: 0,
                        message: "fx literal is out of range for the v1 fixed-point carrier"
                            .to_string(),
                    })
                    .map(Some)
            }
            NumericLiteral::F64(value) | NumericLiteral::Fx(value) => {
                encode_fx_literal(*value).map(Some)
            }
        },
        Expr::Unary(UnaryOp::Pos, inner) => try_encode_fx_literal_expr(*inner, arena),
        Expr::Unary(UnaryOp::Neg, inner) => {
            let Some(value) = try_encode_fx_literal_expr(*inner, arena)? else {
                return Ok(None);
            };
            value
                .checked_neg()
                .ok_or(FrontendError {
                    detail: None,
                    pos: 0,
                    message: "fx literal is out of range for the v1 fixed-point carrier"
                        .to_string(),
                })
                .map(Some)
        }
        _ => Ok(None),
    }
}

fn is_builtin_assert_name(
    name: SymbolId,
    arena: &AstArena,
    fn_table: &FnTable,
) -> Result<bool, FrontendError> {
    Ok(!fn_table.contains_key(&name) && resolve_symbol_name(arena, name)? == "assert")
}

pub fn lower_logos_laws_to_ir(program: &LogosProgram) -> Vec<LogosIrLaw> {
    let mut laws = program.laws.clone();
    laws.sort_by_key(|law| core::cmp::Reverse(law.priority));
    laws.into_iter()
        .map(|law| LogosIrLaw {
            name: law.name,
            priority: law.priority,
            when_count: law.whens.len(),
        })
        .collect()
}

pub fn lower_expr_to_ir(
    expr: ExprId,
    arena: &AstArena,
    var_types: &HashMap<SymbolId, Type>,
    fn_table: &FnTable,
) -> Result<Vec<IrInstr>, CompilePipelineError> {
    let mut out = Vec::new();
    let mut next = 0u16;
    let mut env = ScopeEnv::new();
    let mut loop_stack = Vec::new();
    let mut closure_state = ClosureLoweringState {
        generics: GenericContext::default(),
        parent_fn_name: "__expr".to_string(),
        next_closure_id: 0,
        lifted_funcs: Vec::new(),
        reclaim_literal_aggregate_registers: false,
        reclaim_lifted: BTreeSet::new(),
        held_left_literals: Vec::new(),
        register_peak: 0,
        share_aggregate_constants: false,
        base_order_oracle: false,
        share_budget: 0,
        spill_left_literals: BTreeSet::new(),
        spill_requests: BTreeSet::new(),
        unspillable_left_literals: BTreeSet::new(),
        spill_used_names: Vec::new(),
        spill_slot_candidates: BTreeMap::new(),
        spill_slot_names: Vec::new(),
        impls: Vec::new(),
    };
    let empty_records = RecordTable::new();
    let empty_adts = AdtTable::new();
    // #1724 (FA-04-018): mirrors `ownership_events` below - no owning
    // `IrFunction`, so a local instance is not the same defect class as a
    // same-function nested path losing its parent's state. `var_types`
    // entries are pre-existing frame locals supplied by the caller under
    // their raw spelling (`bind_raw`), not fresh declarations this
    // function lowers itself - there is nothing to shadow-mangle here.
    let mut lowered_locals = LoweredLocalEnv::new();
    for (name, ty) in var_types {
        env.insert(*name, ty.clone());
        lowered_locals.bind_raw(arena, *name)?;
    }
    // #1709: this entry point has no owning `IrFunction` (it lowers a bare
    // expression, not a compiled function - see the `lifted_funcs` rejection
    // below), so there is no retained sink for these events to preserve
    // into; a local, discarded `Vec` here is not the same defect class as a
    // same-function nested lowering path silently dropping its parent
    // function's events.
    let mut ownership_events = Vec::new();
    let _ = lower_expr(
        expr,
        arena,
        &mut next,
        &mut out,
        &env,
        &mut loop_stack,
        fn_table,
        &empty_records,
        &empty_adts,
        Type::Unit,
        &mut closure_state,
        &mut ownership_events,
        &mut lowered_locals,
    )?;
    if !closure_state.lifted_funcs.is_empty() {
        return Err(CompilePipelineError::InternalIr(IrError {
            message: "lower_expr_to_ir does not emit lifted closure helpers; use compile_program_to_ir for first-class closures".to_string(),
        }));
    }
    Ok(out)
}

/// Direct function lowering and impl-method lowering require concrete
/// signatures. The whole-program pipeline specializes top-level templates.
fn ensure_function_is_ir_concrete(func: &Function, arena: &AstArena) -> Result<(), FrontendError> {
    if !func.type_params.is_empty() {
        return Err(FrontendError {
            detail: None,
            pos: 0,
            message: format!(
                "generic function '{}' requires a top-level declaration and whole-program \
                 executable specialization",
                resolve_symbol_name(arena, func.name)?
            ),
        });
    }
    Ok(())
}

/// P1A0-R1P-D1: a statement's declared annotation is canonicalized once,
/// before the value it annotates is lowered, and that canonical type is both
/// the value's `expected` type and the binding's type. Typecheck does the same
/// (`canonicalize_declared_type` before inference), so lowering never compares
/// a raw `Record(name)` spelling against a canonical `Adt(name)`.
///
/// SEP-W3: inside a generic instance the annotation may name the template's
/// type parameters (`let out: Sequence(B) = []`); the instance substitution is
/// applied first, so the canonical type is always concrete.
fn canonical_annotation(
    ty: Option<&Type>,
    record_table: &RecordTable,
    adt_table: &AdtTable,
    arena: &AstArena,
    substitution: Option<&BTreeMap<SymbolId, Type>>,
) -> Result<Option<Type>, FrontendError> {
    ty.map(|ann| match substitution {
        Some(subst) => canonicalize_declared_type(
            &substitute_type_variables(ann, subst),
            record_table,
            adt_table,
            arena,
        ),
        None => canonicalize_declared_type(ann, record_table, adt_table, arena),
    })
    .transpose()
}

/// P1A0-R1P-D1: record field types are declared types. Typecheck canonicalizes
/// each field type where it reads one; lowering reads them in many places, so
/// the program's record table is canonicalized once, after `type_check_program`
/// has validated every record declaration (all field types resolve).
fn canonicalize_record_field_types(
    record_table: &RecordTable,
    adt_table: &AdtTable,
    arena: &AstArena,
) -> Result<RecordTable, FrontendError> {
    let mut canonical = record_table.clone();
    // SEP-W4: templates and symbolic instances are never lowered.
    for record in canonical.values_mut().filter(|r| r.type_params.is_empty()) {
        for field in &mut record.fields {
            field.ty = canonicalize_declared_type(&field.ty, record_table, adt_table, arena)?;
        }
    }
    Ok(canonical)
}

/// #2120: the per-function register budget every CLI consumer admits SemCode
/// at (`sm_runtime_core::RuntimeQuotas::verified_local().max_registers`, which
/// `smc verify`, `smc run` and `smc run-smc` all use). sm-ir does not depend on
/// sm-runtime-core; the root `issue_2120_aggregate_register_budget` tests pin
/// the two together at the exact last-legal / first-illegal boundary.
const VERIFIED_LOCAL_REGISTER_BUDGET: u16 = 4096;

/// #2120: lowers a function exactly as before; only if that lowering allocated
/// more registers than `VERIFIED_LOCAL_REGISTER_BUDGET` (so the emitted
/// artifact could not verify) is the function lowered once more with
/// literal-only aggregate operand registers reclaimed. Every function whose
/// first lowering fits the budget is returned byte-for-byte unchanged.
fn lower_function_to_ir_with_tables(
    func: &Function,
    arena: &AstArena,
    fn_table: &FnTable,
    record_table: &RecordTable,
    adt_table: &AdtTable,
    impl_list: &[sm_front::ImplDecl],
    generics: GenericContext<'_>,
) -> Result<LoweredFunctionBundle, CompilePipelineError> {
    let mode = |reclaim: bool,
                reclaim_lifted: BTreeSet<String>,
                share: bool,
                oracle: bool,
                spill: BTreeSet<ExprId>,
                slots: BTreeMap<String, Vec<String>>| {
        lower_function_to_ir_with_tables_mode(
            func,
            arena,
            fn_table,
            record_table,
            adt_table,
            impl_list,
            reclaim,
            reclaim_lifted,
            share,
            oracle,
            spill,
            slots,
            generics,
        )
    };
    let (bundle, allocated, lifted_over_budget, _, _, _) = mode(
        false,
        BTreeSet::new(),
        false,
        false,
        BTreeSet::new(),
        BTreeMap::new(),
    )?;
    if allocated <= VERIFIED_LOCAL_REGISTER_BUDGET && lifted_over_budget.is_empty() {
        return Ok(bundle);
    }
    let reclaim_primary = allocated > VERIFIED_LOCAL_REGISTER_BUDGET;
    let (bundle, _, _, spill_requests, _, _) = mode(
        reclaim_primary,
        lifted_over_budget.clone(),
        false,
        false,
        BTreeSet::new(),
        BTreeMap::new(),
    )?;
    if spill_requests.is_empty() {
        return Ok(bundle);
    }
    // #2136: the re-lowered function still exceeded the budget at a point
    // where unsuffixed left literals were held. A function the order
    // `ccb73432` used (left literal after its right operand) did not fit
    // stays rejected; that lowering is only measured, never emitted.
    let (_, _, _, _, base_order_fits, _) = mode(
        reclaim_primary,
        lifted_over_budget.clone(),
        false,
        true,
        BTreeSet::new(),
        BTreeMap::new(),
    )?;
    // First, equal constant operands of literal-only aggregates share
    // registers: the same instructions in the same order, so Steps and
    // strings do not change.
    let (shared, _, _, still_over, shared_fits, _) = mode(
        reclaim_primary,
        lifted_over_budget.clone(),
        true,
        false,
        BTreeSet::new(),
        BTreeMap::new(),
    )?;
    if still_over.is_empty() {
        // Rejected by the base too: keep the rejection; the shared lowering
        // reports the base's register count where it reaches it.
        return Ok(if shared_fits && !base_order_fits {
            bundle
        } else {
            shared
        });
    }
    // Only where that is not enough does a held literal give up its register
    // across the right operand: a constant is loaded again after it (one more
    // instruction), any other literal goes to a local slot (one store, one
    // load) named after a string the function already holds where one is free.
    let mut slot_candidates = BTreeMap::new();
    for function in std::iter::once(&shared.primary).chain(shared.lifted.iter()) {
        slot_candidates.insert(function.name.clone(), spill_slot_candidates(function));
    }
    // A literal that can give up its register in none of these ways (no
    // reload, no free name, not a wide literal) is lowered held instead: the
    // whole function is lowered again, from scratch, without that literal in
    // the spill set. A lowering that reports such a literal is never emitted.
    // Each retry removes at least one literal from a finite set, so there are
    // at most `still_over.len()` retries; with an empty set nothing is
    // spilled and nothing can be reported.
    let mut spill_set = still_over;
    let (spilled, spilled_fits) = loop {
        let (spilled, _, _, _, spilled_fits, unspillable) = mode(
            reclaim_primary,
            lifted_over_budget.clone(),
            true,
            false,
            spill_set.clone(),
            slot_candidates.clone(),
        )?;
        if unspillable.is_empty() {
            break (spilled, spilled_fits);
        }
        let before = spill_set.len();
        spill_set.retain(|id| !unspillable.contains(id));
        if spill_set.len() == before {
            // Only a spilled literal can be reported, so this cannot happen;
            // refuse rather than loop or emit the reporting lowering.
            return Err(CompilePipelineError::from(FrontendError {
                detail: None,
                pos: 0,
                message: "internal: unspillable left literal outside the spill set".to_string(),
            }));
        }
    };
    Ok(if spilled_fits && !base_order_fits {
        bundle
    } else {
        spilled
    })
}

/// #2136: the one constant load that recreates the value `instrs` leave in
/// `result`, when they are constant loads and `SubI32` of constants only (an
/// unsuffixed literal, its sign folded). The load runs again after the right
/// operand in place of keeping `result` live across it.
fn rematerialized_constant(instrs: &[IrInstr], result: u16) -> Option<IrInstr> {
    if let [only] = instrs {
        return constant_load(only)
            .map(|_| only.clone())
            .filter(|_| matches!(constant_load(only), Some((_, _, dst)) if dst == result));
    }
    let mut values: BTreeMap<u16, i32> = BTreeMap::new();
    for instr in instrs {
        match instr {
            IrInstr::LoadI32 { dst, val } => {
                values.insert(*dst, *val);
            }
            IrInstr::SubI32 { dst, lhs, rhs } => {
                let value = values.get(lhs)?.checked_sub(*values.get(rhs)?)?;
                values.insert(*dst, value);
            }
            _ => return None,
        }
    }
    let val = *values.get(&result)?;
    Some(IrInstr::LoadI32 { dst: result, val })
}

fn set_constant_load_dst(instr: &mut IrInstr, to: u16) {
    match instr {
        IrInstr::LoadQ { dst, .. }
        | IrInstr::LoadBool { dst, .. }
        | IrInstr::LoadI32 { dst, .. }
        | IrInstr::LoadF64 { dst, .. }
        | IrInstr::LoadFx { dst, .. }
        | IrInstr::LoadU32 { dst, .. } => *dst = to,
        _ => {}
    }
}

/// #2136: a single constant load, as `(kind, payload, dst)`.
fn constant_load(instr: &IrInstr) -> Option<(u8, u64, u16)> {
    match instr {
        IrInstr::LoadQ { dst, val } => Some((1, *val as u64, *dst)),
        IrInstr::LoadBool { dst, val } => Some((2, u64::from(*val), *dst)),
        IrInstr::LoadI32 { dst, val } => Some((3, *val as i64 as u64, *dst)),
        IrInstr::LoadF64 { dst, val } => Some((4, val.to_bits(), *dst)),
        IrInstr::LoadFx { dst, val } => Some((6, *val as i64 as u64, *dst)),
        IrInstr::LoadU32 { dst, val } => Some((7, u64::from(*val), *dst)),
        _ => None,
    }
}

/// #2136: lets an operand of a literal-only aggregate that lowered to one
/// constant load write a register that already holds the same constant for
/// this aggregate, and gives its own register back. Every operand register is
/// read only by the aggregate instruction, after all operands are loaded, and
/// a shared register is only ever written that same value, so the aggregate
/// reads the same values; the load itself stays, so Steps do not change. A
/// register is never shared with the load just before it, because O1's
/// `StructuralCleanup` drops the first of two consecutive loads to one
/// register, which would remove an executed instruction.
fn share_constant_operand(
    out: &mut [IrInstr],
    start: usize,
    reg: u16,
    next: &mut u16,
    shared: &mut BTreeMap<(u8, u64), Vec<u16>>,
    share_left: &mut usize,
) -> u16 {
    if *share_left == 0 || out.len() != start + 1 || reg.checked_add(1) != Some(*next) {
        return reg;
    }
    let Some((kind, payload, dst)) = constant_load(&out[start]) else {
        return reg;
    };
    if dst != reg {
        return reg;
    }
    let previous_dst = start
        .checked_sub(1)
        .and_then(|i| constant_load(&out[i]))
        .map(|(_, _, d)| d);
    let holders = shared.entry((kind, payload)).or_default();
    match holders.iter().copied().find(|r| Some(*r) != previous_dst) {
        Some(holder) => {
            match &mut out[start] {
                IrInstr::LoadQ { dst, .. }
                | IrInstr::LoadBool { dst, .. }
                | IrInstr::LoadI32 { dst, .. }
                | IrInstr::LoadF64 { dst, .. }
                | IrInstr::LoadFx { dst, .. }
                | IrInstr::LoadU32 { dst, .. } => *dst = holder,
                _ => return reg,
            }
            *next = reg;
            *share_left -= 1;
            holder
        }
        None => {
            holders.push(reg);
            reg
        }
    }
}

/// #2136: where an aggregate's result register may be one of its operands.
/// Only an aggregate formed in place (the outermost literal-only aggregate
/// under held left literals) writes its result into an operand register, and
/// then only into the lowest one, `reclaim_from`, wherever that operand sits
/// in declaration order (a record literal may list its fields in another
/// order) and however often it repeats (shared constants). The VM reads every
/// operand before it writes the result. Any other aggregate's result is never
/// one of its operands.
fn debug_assert_aggregate_dst(dst: u16, items: &[u16], in_place: bool) {
    if in_place {
        debug_assert!(
            items.iter().all(|r| *r >= dst),
            "in-place aggregate result r{dst} must be its lowest operand register: {items:?}"
        );
    } else {
        debug_assert!(
            !items.contains(&dst),
            "aggregate result r{dst} must not be one of its operands: {items:?}"
        );
    }
}

/// #2136: gives back the share budget a literal-only aggregate spent once its
/// operand registers are reclaimed. Called only right after `*next` is reset
/// to `reclaim_from`, never on an early exit: from here on no register at or
/// above `reclaim_from` is live, and every register a share inside this
/// aggregate wrote (`share_constant_operand` shares only within one
/// aggregate's own operands, which are all allocated at or above
/// `reclaim_from`) is one of them. The aggregate's result `dst` was reserved
/// below `reclaim_from`, so it is never one of the reclaimed operands.
///
/// Invariant (with `B = held - 1`, set by the innermost in-place aggregate):
/// at every point, `share_budget` plus the number of live shared operand
/// registers equals `B`. A share decrements the budget while its register is
/// live; this call adds back exactly the shares whose registers just died
/// (those made in this aggregate and in its already finished inner ones, which
/// were given back when those inner ones were reclaimed). So at every register
/// peak at most `B` operand registers are shared, as in the in-place aggregate
/// itself, and an earlier sibling's reclaimed shares no longer reduce what a
/// later, peak-setting sibling may share.
fn release_reclaimed_shares(
    closure_state: &mut ClosureLoweringState<'_>,
    budget_at_entry: usize,
    dst: u16,
    reclaim_from: u16,
) {
    debug_assert!(
        dst < reclaim_from,
        "aggregate result must not be a reclaimed operand"
    );
    closure_state.share_budget = budget_at_entry;
}

/// #2136 E: a wide integer literal as lowered: constant loads of its
/// arguments into registers at or above `floor`, then one `$int_const` call
/// into `result`. Evaluating it again yields the same value, writes only those
/// registers and touches no local, ownership event or effect.
fn replayable_wide_literal(instrs: &[IrInstr], result: u16, floor: u16) -> bool {
    // Exactly what `emit_int_const` produces: three `LoadU32` into `floor`,
    // `floor + 1`, `floor + 2`, then the `$int_const` call on those three
    // registers in that order, writing `floor + 3`, which is `result`.
    let (Some(second), Some(third), Some(call_dst)) = (
        floor.checked_add(1),
        floor.checked_add(2),
        floor.checked_add(3),
    ) else {
        return false;
    };
    let [IrInstr::LoadU32 { dst: a, .. }, IrInstr::LoadU32 { dst: b, .. }, IrInstr::LoadU32 { dst: c, .. }, IrInstr::Call {
        dst: Some(dst),
        name,
        args,
    }] = instrs
    else {
        return false;
    };
    *a == floor
        && *b == second
        && *c == third
        && *dst == call_dst
        && *dst == result
        && name == "$int_const"
        && args.as_slice() == [floor, second, third]
}

/// #2136 route C: callee names this function already interns that no local
/// of it uses. A local slot named after one adds no string to the function's
/// table; calls resolve callees by name, never through the frame's locals.
///
/// Only calls that the O1 passes keep count: a name whose only calls O1
/// deletes (unreachable code) leaves the table at O1, so a slot named after
/// it would add a string there. The calls are read from a copy of the
/// function after the existing O1 pipeline (`passes::run_default_opt_passes`);
/// O0 keeps every call, so the same names are interned at O0 too. If the
/// pipeline refuses the copy, no name is offered.
fn spill_slot_candidates(function: &IrFunction) -> Vec<String> {
    let mut locals = BTreeSet::new();
    for instr in &function.instrs {
        if let IrInstr::StoreVar { name, .. } | IrInstr::LoadVar { name, .. } = instr {
            locals.insert(name.clone());
        }
    }
    let mut optimized = vec![function.clone()];
    if crate::passes::run_default_opt_passes(&mut optimized).is_err() {
        return Vec::new();
    }
    let mut callees = BTreeSet::new();
    for instr in optimized.iter().flat_map(|f| f.instrs.iter()) {
        match instr {
            IrInstr::StoreVar { name, .. } | IrInstr::LoadVar { name, .. } => {
                locals.insert(name.clone());
            }
            IrInstr::Call { name, .. } => {
                callees.insert(name.clone());
            }
            _ => {}
        }
    }
    callees.difference(&locals).cloned().collect()
}

/// Returns the lowered bundle, the primary allocation count, and the lifted
/// function names that exceeded their own allocation budgets.
fn lower_function_to_ir_with_tables_mode(
    func: &Function,
    arena: &AstArena,
    fn_table: &FnTable,
    record_table: &RecordTable,
    adt_table: &AdtTable,
    impl_list: &[sm_front::ImplDecl],
    reclaim_literal_aggregate_registers: bool,
    reclaim_lifted: BTreeSet<String>,
    share_aggregate_constants: bool,
    base_order_oracle: bool,
    spill_left_literals: BTreeSet<ExprId>,
    spill_slot_candidates: BTreeMap<String, Vec<String>>,
    generics: GenericContext<'_>,
) -> Result<
    (
        LoweredFunctionBundle,
        u16,
        BTreeSet<String>,
        BTreeSet<ExprId>,
        bool,
        BTreeSet<ExprId>,
    ),
    CompilePipelineError,
> {
    ensure_function_is_ir_concrete(func, arena)?;
    let parent_fn_name = resolve_symbol_name(arena, func.name)?.to_string();
    let ensures_result_symbol = find_contract_result_symbol(&func.ensures, arena)?;
    let invariants_result_symbol = find_contract_result_symbol(&func.invariants, arena)?;
    let mut ctx = LoweringCtx::new(
        parent_fn_name.clone(),
        func.ensures.clone(),
        ensures_result_symbol,
        func.invariants.clone(),
        invariants_result_symbol,
        impl_list,
    );
    ctx.closure_state.generics = generics;
    ctx.closure_state.reclaim_literal_aggregate_registers = reclaim_literal_aggregate_registers;
    ctx.closure_state.reclaim_lifted = reclaim_lifted;
    ctx.closure_state.share_aggregate_constants = share_aggregate_constants;
    ctx.closure_state.base_order_oracle = base_order_oracle;
    ctx.closure_state.spill_left_literals = spill_left_literals;
    ctx.closure_state.spill_slot_names = spill_slot_candidates
        .get(&parent_fn_name)
        .cloned()
        .unwrap_or_default();
    ctx.closure_state.spill_slot_candidates = spill_slot_candidates;
    let canonical_params = func
        .params
        .iter()
        .map(|(name, ty)| {
            Ok((
                *name,
                canonicalize_declared_type(ty, record_table, adt_table, arena)?,
            ))
        })
        .collect::<Result<Vec<_>, FrontendError>>()?;
    // #1773 (FA-09-005): derived from the same `canonical_params` the
    // register/StoreVar lowering below already uses - this is the exact
    // lowering boundary that previously discarded `func.params` entirely.
    let signature_params = canonical_params
        .iter()
        .map(|(_, ty)| callable_family_for_type(ty))
        .collect::<Result<Vec<_>, CompilePipelineError>>()?;
    let canonical_ret = canonicalize_declared_type(&func.ret, record_table, adt_table, arena)?;
    let mut env = ScopeEnv::with_params(&canonical_params);
    ctx.next_reg = u16::try_from(func.params.len()).map_err(|_| IrError {
        message: "too many function parameters for register space".to_string(),
    })?;
    for (idx, (name, _)) in func.params.iter().enumerate() {
        ctx.instrs.push(IrInstr::StoreVar {
            name: ctx.lowered_locals.bind(arena, *name)?,
            src: idx as u16,
            activation_site: None,
            write_site: None,
        });
    }
    ctx.lowered_locals.contract_scope = Some((env.clone(), ctx.lowered_locals.scopes[0].clone()));
    for (clause, condition) in func.requires.iter().enumerate() {
        let (cond_reg, cond_ty) = lower_expr(
            *condition,
            arena,
            &mut ctx.next_reg,
            &mut ctx.instrs,
            &env,
            &mut ctx.loop_stack,
            fn_table,
            record_table,
            adt_table,
            canonical_ret.clone(),
            &mut ctx.closure_state,
            &mut ctx.ownership_events,
            &mut ctx.lowered_locals,
        )?;
        if cond_ty != Type::Bool {
            return Err(CompilePipelineError::Frontend(FrontendError {
                detail: None,
                pos: 0,
                message: format!(
                    "requires clause condition must be bool in lowering, got {:?}",
                    cond_ty
                ),
            }));
        }
        ctx.instrs.push(IrInstr::Assert {
            cond: cond_reg,
            origin: AssertOrigin::Requires(clause_index(clause)?),
        });
    }
    lower_invariant_clauses(
        &ctx.invariants,
        ctx.invariants_result_symbol,
        None,
        ContractInvariantPhase::Entry,
        arena,
        &mut ctx.next_reg,
        &mut ctx.instrs,
        &mut ctx.loop_stack,
        fn_table,
        record_table,
        adt_table,
        func.ret.clone(),
        &mut ctx.closure_state,
        &mut ctx.ownership_events,
        &mut ctx.lowered_locals,
    )?;
    for stmt in &func.body {
        lower_stmt(
            *stmt,
            arena,
            &mut ctx,
            &mut env,
            canonical_ret.clone(),
            fn_table,
            record_table,
            adt_table,
        )?;
    }

    if !ctx.ends_with_ret() {
        if func.ret == Type::Unit {
            lower_ensures_clauses(
                &ctx.ensures,
                ctx.ensures_result_symbol,
                None,
                arena,
                &mut ctx.next_reg,
                &mut ctx.instrs,
                &mut ctx.loop_stack,
                fn_table,
                record_table,
                adt_table,
                func.ret.clone(),
                &mut ctx.closure_state,
                &mut ctx.ownership_events,
                &mut ctx.lowered_locals,
            )?;
            lower_invariant_clauses(
                &ctx.invariants,
                ctx.invariants_result_symbol,
                None,
                ContractInvariantPhase::Exit,
                arena,
                &mut ctx.next_reg,
                &mut ctx.instrs,
                &mut ctx.loop_stack,
                fn_table,
                record_table,
                adt_table,
                func.ret.clone(),
                &mut ctx.closure_state,
                &mut ctx.ownership_events,
                &mut ctx.lowered_locals,
            )?;
            ctx.instrs.push(IrInstr::Ret { src: None });
        } else {
            return Err(CompilePipelineError::Frontend(FrontendError {
                detail: None,
                pos: 0,
                message: format!(
                    "function '{}' may exit without returning {:?}",
                    resolve_symbol_name(arena, func.name)?,
                    func.ret
                ),
            }));
        }
    }

    let mut lifted = Vec::with_capacity(ctx.closure_state.lifted_funcs.len());
    let mut lifted_over_budget = BTreeSet::new();
    let mut peaks_fit =
        ctx.closure_state.register_peak.max(ctx.next_reg) <= VERIFIED_LOCAL_REGISTER_BUDGET;
    for pending in ctx.closure_state.lifted_funcs {
        peaks_fit &= pending.peak <= VERIFIED_LOCAL_REGISTER_BUDGET;
        if pending.allocated > VERIFIED_LOCAL_REGISTER_BUDGET {
            lifted_over_budget.insert(pending.name.clone());
        }
        let params = pending
            .param_types
            .iter()
            .map(callable_family_for_type)
            .collect::<Result<Vec<_>, CompilePipelineError>>()?;
        lifted.push(IrFunction {
            name: pending.name,
            instrs: pending.instrs,
            ownership_events: pending.ownership_events,
            params,
        });
    }

    let allocated = ctx.next_reg;
    let spill_requests = std::mem::take(&mut ctx.closure_state.spill_requests);
    let unspillable = std::mem::take(&mut ctx.closure_state.unspillable_left_literals);
    Ok((
        LoweredFunctionBundle {
            primary: IrFunction {
                name: parent_fn_name,
                instrs: ctx.instrs,
                ownership_events: ctx.ownership_events,
                params: signature_params,
            },
            lifted,
        },
        allocated,
        lifted_over_budget,
        spill_requests,
        peaks_fit,
        unspillable,
    ))
}

fn impl_method_function_name(
    arena: &AstArena,
    imp: &sm_front::ImplDecl,
    method: &Function,
) -> Result<String, FrontendError> {
    Ok(format!(
        "__impl::{}::{}::{}",
        resolve_symbol_name(arena, imp.trait_name)?,
        resolve_symbol_name(arena, imp.for_type)?,
        resolve_symbol_name(arena, method.name)?,
    ))
}

fn resolve_explicit_iterable_loop_contract(
    iterable_ty: &Type,
    trait_name: SymbolId,
    arena: &AstArena,
    impl_list: &[sm_front::ImplDecl],
) -> Result<Option<(Type, String)>, FrontendError> {
    let nominal = match iterable_ty {
        Type::Record(name) => *name,
        _ => return Ok(None),
    };
    for imp in impl_list {
        if imp.for_type != nominal || imp.trait_name != trait_name {
            continue;
        }
        let method = imp
            .methods
            .iter()
            .find(|method| resolve_symbol_name(arena, method.name).ok() == Some("next"))
            .ok_or(FrontendError {
                detail: None,
                pos: 0,
                message: iterable_for_gap_message().to_string(),
            })?;
        if method.params.len() != 2
            || method.params[0].1 != Type::Record(nominal)
            || method.params[1].1 != Type::I32
        {
            return Err(FrontendError {
                detail: None,
                pos: 0,
                message: iterable_for_gap_message().to_string(),
            });
        }
        let Type::Option(item_ty) = &method.ret else {
            return Err(FrontendError {
                detail: None,
                pos: 0,
                message: iterable_for_gap_message().to_string(),
            });
        };
        return Ok(Some((
            item_ty.as_ref().clone(),
            impl_method_function_name(arena, imp, method)?,
        )));
    }
    Ok(None)
}

pub fn lower_function_to_ir(
    func: &Function,
    arena: &AstArena,
    fn_table: &FnTable,
) -> Result<IrFunction, CompilePipelineError> {
    type_check_function_with_table(func, arena, fn_table)?;
    let empty_records = RecordTable::new();
    let empty_adts = AdtTable::new();
    let lowered = lower_function_to_ir_with_tables(
        func,
        arena,
        fn_table,
        &empty_records,
        &empty_adts,
        &[],
        GenericContext::default(),
    )?;
    if !lowered.lifted.is_empty() {
        return Err(CompilePipelineError::InternalIr(IrError {
            message: "lower_function_to_ir does not emit lifted closure helpers; use compile_program_to_ir for first-class closures".to_string(),
        }));
    }
    Ok(lowered.primary)
}

pub fn compile_program_to_ir(input: &str) -> Result<Vec<IrFunction>, CompilePipelineError> {
    let profile = ParserProfile::foundation_default();
    compile_program_to_ir_with_options_and_profile(
        input,
        CompileProfile::RustLike,
        OptLevel::O0,
        &profile,
    )
}

pub fn compile_program_to_immutable_ir(
    input: &str,
    profile: CompileProfile,
    opt: OptLevel,
) -> Result<ImmutableIrProgram, CompilePipelineError> {
    let parser_profile = ParserProfile::foundation_default();
    Ok(ImmutableIrProgram::from_vec(
        compile_program_to_ir_with_options_and_profile(input, profile, opt, &parser_profile)?,
    ))
}

pub fn compile_program_to_ir_with_options(
    input: &str,
    profile: CompileProfile,
    opt: OptLevel,
) -> Result<Vec<IrFunction>, CompilePipelineError> {
    let parser_profile = ParserProfile::foundation_default();
    compile_program_to_ir_with_options_and_profile(input, profile, opt, &parser_profile)
}

pub fn compile_program_to_ir_with_profile(
    input: &str,
    parser_profile: &ParserProfile,
) -> Result<Vec<IrFunction>, CompilePipelineError> {
    compile_program_to_ir_with_options_and_profile(
        input,
        CompileProfile::RustLike,
        OptLevel::O0,
        parser_profile,
    )
}

// Test-only invocation-counting seams. Output equivalence alone cannot
// prove an explicit profile invokes zero cross-grammar machinery - the
// original #1920 defect called Logos unconditionally and merely discarded
// the result, which output-only tests cannot distinguish from never
// calling it at all. `#[cfg(not(test))]` compiles each seam down to a
// plain, zero-overhead forward; `thread_local!` keeps counts isolated
// across `cargo test`'s one-thread-per-test default.
#[cfg(test)]
thread_local! {
    static LOGOS_ADMISSION_PROBE_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static RUSTLIKE_ADMISSION_PROBE_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static RUSTLIKE_PARSE_PROBE_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(not(test))]
#[inline(always)]
fn admit_logos_program_with_profile_probe(
    input: &str,
    tokens: &[Token],
    profile: &ParserProfile,
) -> GrammarAdmission<LogosProgram> {
    admit_logos_program_with_profile(input, tokens, profile)
}

#[cfg(test)]
fn admit_logos_program_with_profile_probe(
    input: &str,
    tokens: &[Token],
    profile: &ParserProfile,
) -> GrammarAdmission<LogosProgram> {
    LOGOS_ADMISSION_PROBE_CALLS.with(|c| c.set(c.get() + 1));
    admit_logos_program_with_profile(input, tokens, profile)
}

#[cfg(not(test))]
#[inline(always)]
fn admit_program_with_profile_probe(
    input: &str,
    tokens: &[Token],
    profile: &ParserProfile,
) -> GrammarAdmission<Program> {
    admit_program_with_profile(input, tokens, profile)
}

#[cfg(test)]
fn admit_program_with_profile_probe(
    input: &str,
    tokens: &[Token],
    profile: &ParserProfile,
) -> GrammarAdmission<Program> {
    RUSTLIKE_ADMISSION_PROBE_CALLS.with(|c| c.set(c.get() + 1));
    admit_program_with_profile(input, tokens, profile)
}

#[cfg(not(test))]
#[inline(always)]
fn parse_program_with_profile_probe(
    input: &str,
    profile: &ParserProfile,
) -> Result<Program, FrontendError> {
    parse_program_with_profile(input, profile)
}

#[cfg(test)]
fn parse_program_with_profile_probe(
    input: &str,
    profile: &ParserProfile,
) -> Result<Program, FrontendError> {
    RUSTLIKE_PARSE_PROBE_CALLS.with(|c| c.set(c.get() + 1));
    parse_program_with_profile(input, profile)
}

#[cfg(test)]
fn reset_authority_probes() {
    LOGOS_ADMISSION_PROBE_CALLS.with(|c| c.set(0));
    RUSTLIKE_ADMISSION_PROBE_CALLS.with(|c| c.set(0));
    RUSTLIKE_PARSE_PROBE_CALLS.with(|c| c.set(0));
}

#[cfg(test)]
fn logos_admission_probe_calls() -> usize {
    LOGOS_ADMISSION_PROBE_CALLS.with(|c| c.get())
}

#[cfg(test)]
fn rustlike_admission_probe_calls() -> usize {
    RUSTLIKE_ADMISSION_PROBE_CALLS.with(|c| c.get())
}

#[cfg(test)]
fn rustlike_parse_probe_calls() -> usize {
    RUSTLIKE_PARSE_PROBE_CALLS.with(|c| c.get())
}

/// Decision F (2026-09-14): this file's own #1920 correction round found
/// the frozen `sm_front::SurfaceAuthority::Ambiguous`/`NoSurfaceClaim`
/// outcomes each need an `sm-ir`-owned `FrontendError` - `sm-front` only
/// resolves classification, it never renders diagnostics (see
/// `SurfaceAuthority`'s own doc comment). This wording is deliberately
/// distinct from `sm-sema`'s own `ambiguous_surface_error`/
/// `no_surface_claim_error` (`crates/sm-sema/src/std_adapters.rs`) -
/// each consumer renders according to its own contract; no shared
/// diagnostic-message carrier is introduced by Decision F.
fn ambiguous_surface_error<L, R>(
    logos: &Result<L, FrontendError>,
    rustlike: &Result<R, FrontendError>,
) -> FrontendError {
    fn describe<T>(outcome: &Result<T, FrontendError>) -> String {
        match outcome {
            Ok(_) => "accepted".to_string(),
            Err(e) => e.message.clone(),
        }
    }
    FrontendError {
        detail: None,
        pos: 0,
        message: format!(
            "AMBIGUOUS SOURCE SURFACE: this input satisfies both the Logos and RustLike \
             grammar and cannot be lowered without a definitive owner\n\nEvidence:\n\
             Logos     -> {}\nRustLike  -> {}",
            describe(logos),
            describe(rustlike),
        ),
    }
}

fn no_surface_claim_error() -> FrontendError {
    FrontendError {
        detail: None,
        pos: 0,
        message: "NO SURFACE CLAIM: this input establishes no top-level evidence for either \
                   the Logos or RustLike grammar"
            .to_string(),
    }
}

/// Lowers an already-parsed, already-authoritative RustLike `Program` to
/// SemCode function IR. Split out from `compile_program_to_ir_with_options_and_profile`
/// specifically so `SurfaceAuthority::RustLikeOwns(Ok(program))` (Decision
/// F) can reuse the `Program` `resolve_surface_authority` already produced.
/// Re-parsing it via `parse_program_with_profile` would throw away
/// authoritative work Decision F already did and risks re-deriving a
/// subtly different result on a second, independent parse.
/// SEP-W4: the expected type of a value a record pattern destructures; none
/// for a generic template (the value's own type names the instance).
fn pattern_expected_record(
    name: SymbolId,
    record_table: &RecordTable,
    arena: &AstArena,
) -> Option<Type> {
    let generic = record_table.get(&name).is_some_and(|record| {
        sm_front::nominal_generics::is_nominal_template(arena, name, &record.type_params)
    });
    (!generic).then_some(Type::Record(name))
}

/// SEP-W4: materializes every generic nominal instance the program needs
/// (including those only inference reveals) and returns the checked generic
/// facts lowering consumes.
fn expand_generic_nominals(
    program: &mut Program,
) -> Result<
    (
        BTreeMap<ExprId, sm_front::InferredGenericCall>,
        BTreeMap<ExprId, Type>,
    ),
    FrontendError,
> {
    if !sm_front::nominal_generics::program_has_generic_nominals(program) {
        return Ok((
            type_check_program_with_generic_calls(program)?,
            BTreeMap::new(),
        ));
    }
    sm_front::nominal_generics::instantiate_program(
        program,
        sm_front::type_check_program_generic_facts,
    )
}

fn lower_rustlike_program_to_ir(
    mut program: Program,
    opt: OptLevel,
) -> Result<Vec<IrFunction>, CompilePipelineError> {
    let (calls, nominals) = expand_generic_nominals(&mut program)?;
    let fn_table = build_fn_table(&program)?;
    let record_table = build_record_table(&program)?;
    let adt_table = build_adt_table(&program)?;
    let record_table = canonicalize_record_field_types(&record_table, &adt_table, &program.arena)?;
    // The impl dispatch route has no executable method specialization.
    for imp in &program.impls.clone() {
        for method in &imp.methods {
            if !method.type_params.is_empty() {
                let mut named = method.clone();
                let lowered_name = impl_method_function_name(&program.arena, imp, method)?;
                named.name = program.arena.intern_symbol(&lowered_name);
                ensure_function_is_ir_concrete(&named, &program.arena)?;
            }
        }
    }
    let instances = plan_instances(&program, &fn_table, &calls)?;
    let generics = GenericContext {
        calls: Some(&calls),
        substitution: None,
        nominals: Some(&nominals),
    };
    let mut out = Vec::new();
    for f in program
        .functions
        .iter()
        .filter(|f| f.type_params.is_empty())
    {
        let lowered = lower_function_to_ir_with_tables(
            f,
            &program.arena,
            &fn_table,
            &record_table,
            &adt_table,
            &program.impls,
            generics,
        )?;
        out.push(lowered.primary);
        out.extend(lowered.lifted);
    }
    let impls = program.impls.clone();
    for imp in &impls {
        for method in &imp.methods {
            let mut lowered_method = method.clone();
            let lowered_name = impl_method_function_name(&program.arena, imp, method)?;
            lowered_method.name = program.arena.intern_symbol(&lowered_name);
            let lowered = lower_function_to_ir_with_tables(
                &lowered_method,
                &program.arena,
                &fn_table,
                &record_table,
                &adt_table,
                &program.impls,
                generics,
            )?;
            out.push(lowered.primary);
            out.extend(lowered.lifted);
        }
    }
    let mut remaining = MAX_INSTANCE_INSTRUCTIONS;
    for instance in instances {
        let mut function = program
            .functions
            .iter()
            .find(|f| f.name == instance.function)
            .expect("instance comes from the checked function table")
            .clone();
        function.name = program.arena.intern_symbol(&instance.symbol);
        function.type_params.clear();
        function.trait_bounds.clear();
        for (_, ty) in &mut function.params {
            *ty = substitute_type_variables(ty, &instance.substitution);
        }
        function.ret = substitute_type_variables(&function.ret, &instance.substitution);
        let lowered = lower_function_to_ir_with_tables(
            &function,
            &program.arena,
            &fn_table,
            &record_table,
            &adt_table,
            &program.impls,
            GenericContext {
                substitution: Some(&instance.substitution),
                ..generics
            },
        )?;
        let count = lowered.primary.instrs.len()
            + lowered.lifted.iter().map(|f| f.instrs.len()).sum::<usize>();
        remaining = remaining.checked_sub(count).ok_or_else(|| FrontendError {
            detail: None,
            pos: 0,
            message: format!("executable generic specialization exceeds {MAX_INSTANCE_INSTRUCTIONS} generated IR instructions"),
        })?;
        if out.len() + 1 + lowered.lifted.len() > MAX_FUNCTIONS {
            return Err(FrontendError {
                detail: None,
                pos: 0,
                message: format!("executable generic specialization exceeds the SemCode limit of {MAX_FUNCTIONS} functions"),
            }.into());
        }
        out.push(lowered.primary);
        out.extend(lowered.lifted);
    }
    if matches!(opt, OptLevel::O1) {
        run_pipeline_opt_passes(&mut out)?;
    }
    Ok(out)
}

/// O1 step of the lowering pipeline. Optimizer failures are internal compiler
/// defects, never source diagnostics.
fn run_pipeline_opt_passes(out: &mut Vec<IrFunction>) -> Result<(), CompilePipelineError> {
    crate::passes::run_default_opt_passes(out).map_err(|e| IrError { message: e.0 })?;
    Ok(())
}

pub fn compile_program_to_ir_with_options_and_profile(
    input: &str,
    profile: CompileProfile,
    opt: OptLevel,
    parser_profile: &ParserProfile,
) -> Result<Vec<IrFunction>, CompilePipelineError> {
    compile_rustlike_program(
        input,
        profile,
        opt,
        parser_profile,
        lower_rustlike_program_to_ir,
    )
}

/// Surface selection and parsing shared by the IR and SemCode pipelines;
/// `lower` receives the selected RustLike program.
fn compile_rustlike_program<T>(
    input: &str,
    profile: CompileProfile,
    opt: OptLevel,
    parser_profile: &ParserProfile,
    lower: impl FnOnce(Program, OptLevel) -> Result<T, CompilePipelineError>,
) -> Result<T, CompilePipelineError> {
    match profile {
        CompileProfile::RustLike if !cfg!(feature = "profile-rust") => {
            return Err(CompilePipelineError::Configuration(ConfigurationError {
                message:
                    "RustLike profile is disabled at compile time (enable feature 'profile-rust')"
                        .to_string(),
            }));
        }
        CompileProfile::Logos if !cfg!(feature = "profile-logos") => {
            return Err(CompilePipelineError::Configuration(ConfigurationError {
                message:
                    "Logos profile is disabled at compile time (enable feature 'profile-logos')"
                        .to_string(),
            }));
        }
        _ => {}
    }
    match profile {
        // Defect A: explicit RustLike invokes zero cross-grammar machinery
        // - no `lex`-for-admission, no `admit_logos_program_with_profile`,
        // no `admit_program_with_profile`, no `resolve_surface_authority`.
        // Authority is already explicitly selected by the caller (Decision
        // F) - there is nothing to classify, so nothing is classified.
        CompileProfile::RustLike => {
            let program = parse_program_with_profile_probe(input, parser_profile)?;
            lower(program, opt)
        }
        // Explicit Logos: authority is already explicitly selected by the
        // caller - never routed through `resolve_surface_authority`, and
        // never probes RustLike admission or parsing. This function's only
        // lowering target is RustLike-shaped SemCode function IR, so
        // explicit Logos always redirects, unconditionally, regardless of
        // input (unchanged, existing behavior; the profile-logos-disabled
        // case already returned above).
        CompileProfile::Logos => Err(CompilePipelineError::Configuration(ConfigurationError {
            message: "Logos input lowers to LogosIrLaw stream; SemCode function IR requires RustLike frontend".to_string(),
        })),
        CompileProfile::Auto => {
            let tokens = lex(input)?;
            let logos = admit_logos_program_with_profile_probe(input, &tokens, parser_profile);
            let rustlike = admit_program_with_profile_probe(input, &tokens, parser_profile);
            match resolve_surface_authority(logos, rustlike) {
                // A2 (unchanged): a successful Logos program still cannot
                // lower through this RustLike-only IR path - there is no
                // originating failure to preserve, so the existing generic
                // redirect (or feature-disabled message) remains correct.
                SurfaceAuthority::LogosOwns(Ok(_)) => {
                    if cfg!(feature = "profile-logos") {
                        Err(CompilePipelineError::Configuration(ConfigurationError {
                            message: "Logos input lowers to LogosIrLaw stream; SemCode function IR requires RustLike frontend".to_string(),
                        }))
                    } else {
                        Err(CompilePipelineError::Configuration(ConfigurationError {
                            message: "Logos input detected, but Logos profile is disabled at compile time"
                                .to_string(),
                        }))
                    }
                }
                // Blocker 2 fix: the authoritative Logos failure survives
                // exactly, unconditionally - never replaced by the generic
                // redirect above, never discarded in favor of RustLike, and
                // never subject to the profile-logos feature check (there is
                // no "detected but disabled" ambiguity when a real,
                // already-authoritative FrontendError already exists).
                SurfaceAuthority::LogosOwns(Err(e)) => Err(CompilePipelineError::Frontend(e)),
                SurfaceAuthority::RustLikeOwns(Ok(program)) => {
                    if !cfg!(feature = "profile-rust") {
                        return Err(CompilePipelineError::Configuration(ConfigurationError {
                            message: "RustLike lowering is disabled at compile time".to_string(),
                        }));
                    }
                    // Decision F's `Program` is already authoritative -
                    // lower it directly, never re-parse it.
                    lower(program, opt)
                }
                // Symmetric to LogosOwns(Err): authoritative, unconditional,
                // never routed through Logos.
                SurfaceAuthority::RustLikeOwns(Err(e)) => Err(CompilePipelineError::Frontend(e)),
                // Blocker 1 fix: a genuine tie is a terminal classification
                // error - never resolved by fallback, evaluation order, or
                // either side's own Ok/Err alone. Both underlying outcomes
                // are preserved in the rendered message.
                SurfaceAuthority::Ambiguous { logos, rustlike } => {
                    Err(CompilePipelineError::Frontend(ambiguous_surface_error(&logos, &rustlike)))
                }
                // Decision F, settled: terminal once both grammars (the
                // only two candidates this system has) are already
                // evaluated - never an invitation to retry either parser.
                SurfaceAuthority::NoSurfaceClaim => Err(CompilePipelineError::Frontend(no_surface_claim_error())),
            }
        }
    }
}

pub fn compile_program_to_ir_optimized(
    input: &str,
) -> Result<Vec<IrFunction>, CompilePipelineError> {
    let profile = ParserProfile::foundation_default();
    compile_program_to_ir_with_options_and_profile(
        input,
        CompileProfile::RustLike,
        OptLevel::O1,
        &profile,
    )
}

pub fn validate_ir(f: &IrFunction) -> Result<(), IrError> {
    let mut labels: HashMap<String, usize> = HashMap::new();
    let mut has_ret = false;

    for (idx, instr) in f.instrs.iter().enumerate() {
        if let IrInstr::Label { name } = instr {
            if labels.insert(name.clone(), idx).is_some() {
                return Err(IrError {
                    message: format!("duplicate label '{}' in '{}'", name, f.name),
                });
            }
        }
        if matches!(instr, IrInstr::Ret { .. }) {
            has_ret = true;
        }
    }

    if !has_ret {
        return Err(IrError {
            message: format!("function '{}' has no RET", f.name),
        });
    }

    for instr in &f.instrs {
        match instr {
            IrInstr::Jmp { label } | IrInstr::JmpIf { label, .. }
                if !labels.contains_key(label) =>
            {
                return Err(IrError {
                    message: format!("jump to unknown label '{}' in '{}'", label, f.name),
                });
            }
            _ => {}
        }
    }
    Ok(())
}

pub fn compile_program_to_semcode(input: &str) -> Result<Vec<u8>, CompilePipelineError> {
    compile_program_to_semcode_with_options(input, CompileProfile::RustLike, OptLevel::O0)
}

pub fn compile_program_to_semcode_with_options(
    input: &str,
    profile: CompileProfile,
    opt: OptLevel,
) -> Result<Vec<u8>, CompilePipelineError> {
    compile_program_to_semcode_with_options_debug(input, profile, opt, false)
}

pub fn compile_program_to_semcode_with_options_debug(
    input: &str,
    profile: CompileProfile,
    opt: OptLevel,
    debug_symbols: bool,
) -> Result<Vec<u8>, CompilePipelineError> {
    compile_semcode_with_ir(input, profile, opt, debug_symbols).map(|(bytes, _)| bytes)
}

/// The run-time checks of one emitted function, in bytecode order.
pub type FunctionAssertOrigins = (String, Vec<AssertOrigin>);

/// SEP-W5R / GAP-07: compiles exactly as
/// [`compile_program_to_semcode_with_options`] (same bytes) and also returns,
/// per emitted function, the origin of each `Assert` in bytecode order. The
/// origins are read from the very IR that was emitted, so the k-th `ASSERT`
/// opcode of a function in the artifact is the k-th origin of that function.
pub fn compile_program_to_semcode_with_assert_origins(
    input: &str,
    profile: CompileProfile,
    opt: OptLevel,
) -> Result<(Vec<u8>, Vec<FunctionAssertOrigins>), CompilePipelineError> {
    let (bytes, ir) = compile_semcode_with_ir(input, profile, opt, false)?;
    let origins = ir
        .functions()
        .iter()
        .map(|f| {
            let list = f
                .instrs
                .iter()
                .filter_map(|instr| match instr {
                    IrInstr::Assert { origin, .. } => Some(*origin),
                    _ => None,
                })
                .collect();
            (f.name.clone(), list)
        })
        .collect();
    Ok((bytes, origins))
}

/// SEP-W5R / GAP-07: the bytes of [`compile_program_to_semcode_with_options`]
/// together with the exact IR they were emitted from.
pub fn compile_program_to_semcode_and_ir(
    input: &str,
    profile: CompileProfile,
    opt: OptLevel,
) -> Result<(Vec<u8>, Vec<IrFunction>), CompilePipelineError> {
    let (bytes, ir) = compile_semcode_with_ir(input, profile, opt, false)?;
    Ok((bytes, ir.functions().to_vec()))
}

fn clause_index(index: usize) -> Result<u16, FrontendError> {
    u16::try_from(index).map_err(|_| FrontendError {
        detail: None,
        pos: 0,
        message: "too many contract clauses on one function".to_string(),
    })
}

fn compile_semcode_with_ir(
    input: &str,
    profile: CompileProfile,
    opt: OptLevel,
    debug_symbols: bool,
) -> Result<(Vec<u8>, ImmutableIrProgram), CompilePipelineError> {
    let expanded = expand_user_derives(input).map_err(CompilePipelineError::Frontend)?;
    let input = expanded.as_deref().unwrap_or(input);
    compile_semcode_with_ir_values(input, profile, opt, debug_symbols, true)
        .map(|(b, ir, _)| (b, ir))
}

/// The value of each staged const, by const name.
type StagedValues = BTreeMap<String, StagedValue>;

/// SEP-W5R / GAP-09: a value computed at compile time, as the registered
/// [`CompileTimeEvaluator`] returns it. `Other` names a kind that has no
/// constant form (unit, bytes, map, closure, a wide integer in an aggregate).
#[derive(Debug, Clone, PartialEq)]
pub enum StagedValue {
    Bool(bool),
    I32(i32),
    U32(u32),
    F64(f64),
    Fx(i32),
    Quad(QuadVal),
    Text(String),
    Sequence(Vec<StagedValue>),
    Tuple(Vec<StagedValue>),
    Record {
        type_name: String,
        slots: Vec<StagedValue>,
    },
    Adt {
        type_name: String,
        variant_name: String,
        tag: u16,
        payload: Vec<StagedValue>,
    },
    Other(&'static str),
}

/// Runs the nullary function `fn_name` of a verified SemCode artifact at
/// compile time (pure, no host, quota-bounded) and returns its value.
pub type CompileTimeEvaluator = fn(&[u8], &str) -> Result<StagedValue, String>;

static COMPILE_TIME_EVALUATOR: std::sync::OnceLock<CompileTimeEvaluator> =
    std::sync::OnceLock::new();

/// Installs the compile-time evaluator used for staged consts and user
/// derives. The construction layers do not depend on the VM: the toolchain
/// (`smc-cli`) installs the VM-backed evaluator. The first installation wins.
pub fn register_compile_time_evaluator(evaluator: CompileTimeEvaluator) {
    let _ = COMPILE_TIME_EVALUATOR.set(evaluator);
}

/// SEP-W5R / GAP-09 R9.1/R9.2: expands user derives (`derive_macro`). Each
/// transformer runs at compile time as a staged const of a meta program (pure,
/// no host, quota-bounded); its text is appended to the input (whose byte
/// offsets are preserved) and then parsed and type-checked like user code.
/// `Ok(None)` for programs without `derive_macro`.
pub fn expand_user_derives(input: &str) -> Result<Option<String>, FrontendError> {
    let Some(plan) = sm_front::meta::plan_user_derives(input)? else {
        return Ok(None);
    };
    // SEP-W5S / RO-09-1: every derive diagnostic names the invocation (its
    // source position), the item and the expansion stack.
    let stack = |o: &sm_front::meta::UserDeriveOutput| {
        let (line, col) = line_col(input, o.pos);
        format!(
            "expansion: derive({}) at {line}:{col} -> transformer '{}'(DeriveItem '{}')",
            o.derive, o.transformer, o.item
        )
    };
    let at = |o: &sm_front::meta::UserDeriveOutput, why: String| FrontendError {
        pos: o.pos,
        message: format!(
            "derive({}) for '{}': {why}\n  {}",
            o.derive,
            o.item,
            stack(o)
        ),
        detail: None,
    };
    if plan.outputs.is_empty() {
        let mut out = plan.stripped;
        out.push('\n');
        out.push_str(sm_front::meta::DERIVE_PRELUDE);
        return Ok(Some(out));
    }
    let values = match compile_semcode_with_ir_values(
        &plan.meta,
        CompileProfile::RustLike,
        OptLevel::O0,
        false,
        false,
    ) {
        Ok((_, _, values)) => values,
        Err(e) => {
            let msg = match e {
                CompilePipelineError::Frontend(fe) => fe.message,
                other => other.to_string(),
            };
            let Some(o) = plan
                .outputs
                .iter()
                .find(|o| msg.contains(&format!("'{}'", o.const_name)))
                .or_else(|| plan.outputs.first())
            else {
                return Err(FrontendError {
                    pos: 0,
                    message: msg,
                    detail: None,
                });
            };
            let why = msg.replace(
                &format!("const '{}' is", o.const_name),
                "the transformer is",
            );
            return Err(at(o, why));
        }
    };
    let mut out = plan.stripped.clone();
    out.push('\n');
    out.push_str(sm_front::meta::DERIVE_PRELUDE);
    let mut total = 0usize;
    // (start, end) of each use's generated text in `out`.
    let mut segments: Vec<(usize, usize)> = Vec::new();
    for o in &plan.outputs {
        let Some(StagedValue::Text(text)) = values.get(&o.const_name) else {
            return Err(at(o, "the transformer did not produce text".to_string()));
        };
        total += text.len();
        if total > sm_front::meta::MAX_DERIVED_BYTES {
            return Err(at(o, "generated code exceeds the 1 MiB bound".to_string()));
        }
        if text.contains("derive_macro") {
            return Err(at(
                o,
                "generated code may not declare derive_macro".to_string(),
            ));
        }
        out.push_str(&format!(
            "// generated by derive({}) for {}\n",
            o.derive, o.item
        ));
        segments.push((out.len(), out.len() + text.len()));
        out.push_str(text);
        out.push('\n');
    }
    // Validate the generated code once, here: an error located in a generated
    // segment is reported at the derive invocation with the exact generated
    // line/column and the expansion stack (not at the expanded text). Errors
    // in user code keep their offsets (`stripped` preserves them) and are
    // reported by the caller's own compilation.
    if let Err(CompilePipelineError::Frontend(fe)) =
        compile_semcode_with_ir_values(&out, CompileProfile::RustLike, OptLevel::O0, false, true)
    {
        let pos = fe
            .detail
            .as_ref()
            .and_then(|d| d.items.first())
            .map_or(fe.pos, |i| i.pos);
        if let Some(k) = segments.iter().position(|(a, b)| (*a..=*b).contains(&pos)) {
            let o = &plan.outputs[k];
            let text = &out[segments[k].0..segments[k].1];
            let (gl, gc) = line_col(text, pos - segments[k].0);
            let line = text.lines().nth(gl - 1).unwrap_or("");
            let bare = fe
                .detail
                .as_ref()
                .and_then(|d| d.items.first())
                .map_or(fe.message.clone(), |i| i.message.clone());
            return Err(at(
                o,
                format!(
                    "error in generated code: {bare}\n  generated line {gl}, column {gc}: {}",
                    line.trim()
                ),
            ));
        } else if pos == 0 {
            // The checker located no position: bisect over the generated
            // segments. The first prefix that fails names the derive; the
            // generated position is reported as unavailable, not invented.
            let base = segments.first().map_or(out.len(), |s| {
                out[..s.0].rfind("// generated by derive(").unwrap_or(s.0)
            });
            let fails = |end: usize| {
                compile_semcode_with_ir_values(
                    &out[..end],
                    CompileProfile::RustLike,
                    OptLevel::O0,
                    false,
                    true,
                )
                .is_err()
            };
            if !fails(base) {
                if let Some(k) = (0..segments.len()).find(|&k| fails(segments[k].1)) {
                    return Err(at(
                        &plan.outputs[k],
                        format!(
                            "error in generated code: {} (generated position unavailable: the checker reports no location)",
                            fe.message
                        ),
                    ));
                }
            }
        }
    }
    Ok(Some(out))
}

/// 1-based line and column of byte offset `pos` in `text`.
fn line_col(text: &str, pos: usize) -> (usize, usize) {
    let before = &text[..pos.min(text.len())];
    let line = before.matches('\n').count() + 1;
    let col = before.len() - before.rfind('\n').map_or(0, |i| i + 1) + 1;
    (line, col)
}

fn compile_semcode_with_ir_values(
    input: &str,
    profile: CompileProfile,
    opt: OptLevel,
    debug_symbols: bool,
    reemit_staged: bool,
) -> Result<(Vec<u8>, ImmutableIrProgram, StagedValues), CompilePipelineError> {
    if debug_symbols && !cfg!(feature = "debug-symbols") {
        return Err(CompilePipelineError::Configuration(ConfigurationError {
            message: "debug symbols are disabled at compile time (enable feature 'debug-symbols')"
                .to_string(),
        }));
    }
    // SSF-09 D2-2: the ADT0 table comes from the program's own enum
    // declarations (plus the built-ins), never from the emitted instructions.
    // Lowering errors keep precedence over descriptor-table errors.
    let (funcs, adt_descriptors) = compile_rustlike_program(
        input,
        profile,
        opt,
        &ParserProfile::foundation_default(),
        |mut program, opt| {
            // SEP-W4: descriptors must cover enum instances that only
            // type-checking reveals; type errors surface from lowering below.
            let _ = expand_generic_nominals(&mut program);
            let adt_descriptors = adt_descriptor_table(&program);
            let funcs = lower_rustlike_program_to_ir(program, opt)?;
            Ok((funcs, adt_descriptors?))
        },
    )?;
    let ir = ImmutableIrProgram::from_vec(funcs);
    for f in ir.functions() {
        validate_ir(f)?;
    }
    let bytes = emit_semcode(ir.functions(), &adt_descriptors, debug_symbols)?;
    evaluate_staged_consts(
        input,
        ir,
        bytes,
        &adt_descriptors,
        debug_symbols,
        reemit_staged,
    )
}

/// SEP-W5R / GAP-09: compile-time evaluation of staged consts
/// (`sm_front::meta::STAGED_CONST_PREFIX`). Each is run once in the VM on the
/// artifact (no host, no observable effect, verified-local quotas), and its
/// body becomes the literal materialization of the value; the program is then
/// re-emitted (skipped when `reemit_staged == false`, e.g. user-derive meta
/// programs whose evaluated text outputs are consumed directly). Any failure
/// is a compile error at the const. Programs without staged consts are
/// returned unchanged.
fn evaluate_staged_consts(
    input: &str,
    ir: ImmutableIrProgram,
    bytes: Vec<u8>,
    adt_descriptors: &AdtDescriptorTable,
    debug_symbols: bool,
    reemit_staged: bool,
) -> Result<(Vec<u8>, ImmutableIrProgram, StagedValues), CompilePipelineError> {
    let prefix = sm_front::meta::STAGED_CONST_PREFIX;
    let mut values = StagedValues::new();
    if !ir.functions().iter().any(|f| f.name.starts_with(prefix)) {
        return Ok((bytes, ir, values));
    }
    let mut funcs = ir.functions().to_vec();
    for f in funcs.iter_mut().filter(|f| f.name.starts_with(prefix)) {
        let name = f.name[prefix.len()..].to_string();
        let fail = |why: String| {
            CompilePipelineError::Frontend(FrontendError {
                pos: input.find(&format!("const {name}")).unwrap_or(0),
                message: format!("const '{name}' is not evaluable at compile time: {why}"),
                detail: None,
            })
        };
        let evaluate = COMPILE_TIME_EVALUATOR.get().ok_or_else(|| {
            fail("no compile-time evaluator is installed in this build".to_string())
        })?;
        let value = evaluate(&bytes, &f.name).map_err(fail)?;
        if reemit_staged {
            let mut instrs = Vec::new();
            let mut next = 0u16;
            let r = materialize_value(&value, &mut next, &mut instrs).map_err(fail)?;
            instrs.push(IrInstr::Ret { src: Some(r) });
            f.instrs = instrs;
            f.ownership_events = Vec::new();
        }
        values.insert(name, value);
    }
    if !reemit_staged {
        return Ok((bytes, ir, values));
    }
    let ir = ImmutableIrProgram::from_vec(funcs);
    for f in ir.functions() {
        validate_ir(f)?;
    }
    let bytes = emit_semcode(ir.functions(), adt_descriptors, debug_symbols)?;
    Ok((bytes, ir, values))
}

/// The instructions that rebuild `v` (children first); returns its register.
fn materialize_value(
    v: &StagedValue,
    next: &mut u16,
    out: &mut Vec<IrInstr>,
) -> Result<u16, String> {
    use StagedValue as V;
    let dst = *next;
    *next = next
        .checked_add(1)
        .ok_or("the value needs more than 65535 registers")?;
    let all = |items: &[V], next: &mut u16, out: &mut Vec<IrInstr>| {
        items
            .iter()
            .map(|i| materialize_value(i, next, out))
            .collect::<Result<Vec<u16>, String>>()
    };
    let instr = match v {
        V::Bool(b) => IrInstr::LoadBool { dst, val: *b },
        V::I32(x) => IrInstr::LoadI32 { dst, val: *x },
        V::U32(x) => IrInstr::LoadU32 { dst, val: *x },
        V::F64(x) => IrInstr::LoadF64 { dst, val: *x },
        V::Fx(x) => IrInstr::LoadFx { dst, val: *x },
        V::Quad(q) => IrInstr::LoadQ { dst, val: *q },
        V::Text(s) => IrInstr::LoadText {
            dst,
            val: s.clone(),
        },
        V::Sequence(items) => IrInstr::MakeSequence {
            dst,
            items: all(items, next, out)?,
        },
        V::Tuple(items) => IrInstr::MakeTuple {
            dst,
            items: all(items, next, out)?,
        },
        V::Record { type_name, slots } => IrInstr::MakeRecord {
            dst,
            name: type_name.clone(),
            items: all(slots, next, out)?,
            write_site: None,
        },
        V::Adt {
            type_name,
            variant_name,
            tag,
            payload,
        } => IrInstr::MakeAdt {
            dst,
            adt_name: type_name.clone(),
            variant_name: variant_name.clone(),
            tag: *tag,
            items: all(payload, next, out)?,
        },
        V::Other(kind) => {
            return Err(format!(
                "a value of this kind cannot be materialized as a constant: {kind}"
            ))
        }
    };
    out.push(instr);
    Ok(dst)
}

/// Emits IR as SemCode. IR carries no enum declarations, so the only ADT
/// descriptor authority available here is the built-in `Option` and
/// `Result`, and the artifact's `ADT0` table holds exactly those.
///
/// IR whose ADT instructions (`MakeAdt`, `AdtTag`, `AdtGet`) name any other
/// type is rejected with an [`IrError`] before any bytes are produced: its
/// descriptors are never inferred from the instructions. Emit such IR with
/// [`emit_ir_to_semcode_with_adt_descriptors`] instead.
pub fn emit_ir_to_semcode(funcs: &[IrFunction], debug_symbols: bool) -> Result<Vec<u8>, IrError> {
    let builtins_only = AdtDescriptorTable::with_builtins(vec![]).map_err(|e| IrError {
        message: e.to_string(),
    })?;
    // SSF-09 D2-2R1: a gate, not a reconstruction - it only asks whether the
    // table this emitter has can describe each named type.
    for f in funcs {
        for instr in &f.instrs {
            let (IrInstr::MakeAdt { adt_name, .. }
            | IrInstr::AdtTag { adt_name, .. }
            | IrInstr::AdtGet { adt_name, .. }) = instr
            else {
                continue;
            };
            if builtins_only.get(adt_name).is_none() {
                return Err(IrError {
                    message: format!(
                        "function '{}' uses ADT type '{adt_name}', which has no descriptor \
                         authority in bare IR emission; emit it with \
                         emit_ir_to_semcode_with_adt_descriptors",
                        f.name
                    ),
                });
            }
        }
    }
    emit_semcode(funcs, &builtins_only, debug_symbols)
}

/// Emits IR as SemCode with an explicit ADT descriptor authority.
///
/// `adt_descriptors` becomes the artifact's `ADT0` table verbatim: it is the
/// only source of ADT descriptors, never checked against or completed from
/// the IR's instructions. Build it from the program's enum declarations with
/// [`adt_descriptor_table`](crate::adt_descriptor_table), or with
/// `AdtDescriptorTable::with_builtins`. An ADT instruction naming a type,
/// variant or arity the table does not describe yields an artifact the
/// verifier rejects.
pub fn emit_ir_to_semcode_with_adt_descriptors(
    funcs: &[IrFunction],
    adt_descriptors: &AdtDescriptorTable,
    debug_symbols: bool,
) -> Result<Vec<u8>, IrError> {
    emit_semcode(funcs, adt_descriptors, debug_symbols)
}

/// FA-04-022 / #1728 (and FA-04-007 / #1713 defense in depth): producer
/// success must not yield an artifact the canonical decoder rejects for
/// exceeding the same structural maxima. The bounds are `sm-format`'s own
/// decoder constants, imported, never copied. Per-function string and debug
/// symbol counts are checked where they are produced
/// (`emit_semcode_function`).
fn validate_producer_module_limits(funcs: &[IrFunction]) -> Result<(), IrError> {
    // (The callable-signature parameter maximum is already enforced where
    // SIG0 is produced.)
    use sm_format::semcode_decode::{MAX_FUNCTIONS, MAX_STRING_LEN};
    if funcs.len() > MAX_FUNCTIONS {
        return Err(IrError {
            message: format!(
                "SemCode producer limit: {} functions exceed the format maximum of {}",
                funcs.len(),
                MAX_FUNCTIONS
            ),
        });
    }
    let mut names = std::collections::BTreeSet::new();
    for f in funcs {
        if f.name.len() > MAX_STRING_LEN {
            return Err(IrError {
                message: format!(
                    "SemCode producer limit: function name of {} bytes exceeds the format maximum of {}",
                    f.name.len(),
                    MAX_STRING_LEN
                ),
            });
        }
        if !names.insert(f.name.as_str()) {
            return Err(IrError {
                message: format!(
                    "SemCode producer: duplicate function name '{}' in one artifact",
                    f.name
                ),
            });
        }
    }
    Ok(())
}

fn emit_semcode(
    funcs: &[IrFunction],
    adt_descriptors: &AdtDescriptorTable,
    debug_symbols: bool,
) -> Result<Vec<u8>, IrError> {
    validate_producer_module_limits(funcs)?;
    // #1718: fail closed at the single producer boundary every public
    // emission entrypoint converges on (`compile_program_to_semcode_*` and
    // `emit_ir_to_semcode` both call this function) - before any header is
    // chosen, before any bytes are written. `Write(AdtPayload)` is not
    // "unreachable today so it's fine to skip checking" - the frozen
    // contract (PR #1895) requires deterministic rejection of this exact
    // internal state regardless of how it was constructed, including
    // hand-built `IrFunction` values that never went through source lowering
    // at all. No silent drop, no downgrade to a parent/Tuple/Field path, no
    // "emit it and let the verifier catch it" - refuse emission outright.
    if has_adt_write_ownership_event(funcs) {
        return Err(IrError {
            message: "a Write ownership event carries an AdtPayload path \
                      component, which is not an admitted SemCode ownership path under the \
                      current Stable Foundation contour (#1718) - emission refused"
                .to_string(),
        });
    }

    let mut out = Vec::new();
    // require_ownership_section: whenever the chosen header includes CAP_OWNERSHIP_PATHS,
    // every function must have an OWN0 section (even if empty) so the verifier check passes.
    let opcode_driven_magic: [u8; 8];
    let opcode_driven_require_ownership_section;
    // #1718: checked first (highest revision requirement in this chain) so a
    // program needing BOTH V20's exact-site OWN0 grammar AND V21's
    // Sequence/ADT-Borrow admission authority correctly promotes to V21,
    // which is purely additive over V20 (same OWN0 layout, same execution-site
    // grammar - see `HEADER_V21`'s doc comment) and therefore satisfies both
    // requirements at once.
    // Endian calls need their own admission authority; core Bytes programs
    // retain V24 and every other program retains its previous header floor.
    if has_external_call(funcs, |name| rev32_builtin(name).is_some())
        || funcs
            .iter()
            .any(|f| f.params.contains(&CallableValueFamily::Int))
    {
        opcode_driven_magic = MAGIC31;
        opcode_driven_require_ownership_section = true;
    } else if has_external_call(funcs, |name| rev31_builtin(name).is_some()) {
        opcode_driven_magic = MAGIC30;
        opcode_driven_require_ownership_section = true;
    } else if has_external_call(funcs, |name| rev30_builtin(name).is_some()) {
        opcode_driven_magic = MAGIC29;
        opcode_driven_require_ownership_section = true;
    } else if has_external_call(funcs, |name| structural_map_builtin_arity(name).is_some()) {
        opcode_driven_magic = MAGIC28;
        opcode_driven_require_ownership_section = true;
    } else if has_external_call(funcs, |name| matches!(name, "map_len" | "map_keys")) {
        opcode_driven_magic = MAGIC27;
        opcode_driven_require_ownership_section = true;
    } else if has_v25_endian_instr(funcs) {
        opcode_driven_magic = MAGIC25;
        opcode_driven_require_ownership_section = true;
    } else if has_v24_bytes_instr(funcs) {
        opcode_driven_magic = MAGIC24;
        opcode_driven_require_ownership_section = true;
    } else if has_v23_u32_arith_instr(funcs) {
        opcode_driven_magic = MAGIC23;
        opcode_driven_require_ownership_section = true;
    } else if has_v21_sequence_ownership_events(funcs) || has_v21_adt_borrow_ownership_events(funcs)
    {
        opcode_driven_magic = MAGIC21;
        opcode_driven_require_ownership_section = true;
    } else if has_v20_ownership_execution_anchor(funcs) {
        opcode_driven_magic = MAGIC20;
        opcode_driven_require_ownership_section = true;
    } else if has_v18_qtruth_instr(funcs) {
        opcode_driven_magic = MAGIC18;
        opcode_driven_require_ownership_section = true;
    } else if has_v17_application_instr(funcs) {
        opcode_driven_magic = MAGIC17;
        opcode_driven_require_ownership_section = true;
    } else if has_v16_stdout_instr(funcs) {
        opcode_driven_magic = MAGIC16;
        opcode_driven_require_ownership_section = true;
    } else if has_v15_prng_instr(funcs) {
        opcode_driven_magic = MAGIC15;
        opcode_driven_require_ownership_section = true;
    } else if has_v14_map_instr(funcs) {
        opcode_driven_magic = MAGIC14;
        opcode_driven_require_ownership_section = true;
    } else if has_v13_sequence_iter_instr(funcs) {
        opcode_driven_magic = MAGIC13;
        opcode_driven_require_ownership_section = true;
    } else if has_v12_record_field_ownership_events(funcs) {
        opcode_driven_magic = MAGIC12;
        opcode_driven_require_ownership_section = true;
    } else if has_v11_ownership_events(funcs) {
        opcode_driven_magic = MAGIC11;
        opcode_driven_require_ownership_section = true;
    } else if has_v10_closure_instr(funcs) {
        opcode_driven_magic = MAGIC10;
        opcode_driven_require_ownership_section = false;
    } else if has_v9_sequence_instr(funcs) {
        opcode_driven_magic = MAGIC9;
        opcode_driven_require_ownership_section = false;
    } else if has_v8_text_instr(funcs) {
        opcode_driven_magic = MAGIC8;
        opcode_driven_require_ownership_section = false;
    } else if has_v7_clock_read_instr(funcs) {
        opcode_driven_magic = MAGIC7;
        opcode_driven_require_ownership_section = false;
    } else if has_v6_event_post_instr(funcs) {
        opcode_driven_magic = MAGIC6;
        opcode_driven_require_ownership_section = false;
    } else if has_v5_state_update_instr(funcs) {
        opcode_driven_magic = MAGIC5;
        opcode_driven_require_ownership_section = false;
    } else if has_v4_state_query_instr(funcs) {
        opcode_driven_magic = MAGIC4;
        opcode_driven_require_ownership_section = false;
    } else if has_v3_fx_math_instr(funcs) {
        opcode_driven_magic = MAGIC3;
        opcode_driven_require_ownership_section = false;
    } else if has_v2_fx_instr(funcs) {
        opcode_driven_magic = MAGIC2;
        opcode_driven_require_ownership_section = false;
    } else if has_v1_math_instr(funcs) {
        opcode_driven_magic = MAGIC1;
        opcode_driven_require_ownership_section = false;
    } else {
        opcode_driven_magic = MAGIC0;
        opcode_driven_require_ownership_section = false;
    }
    let opcode_driven_header =
        header_spec_from_magic(&opcode_driven_magic).expect("known header just chosen");
    // #1773 (FA-09-005): every function's envelope now carries a canonical
    // callable-signature record unconditionally (see `emit_semcode_function`
    // below), which only a header at or above `SEMCODE_SIGNATURE_MIN_REVISION`
    // can structurally carry - so that revision is now the emitter's floor,
    // regardless of which opcodes a program happens to use. The opcode-driven
    // chain above is preserved unchanged beneath that floor so a future
    // opcode needing an even newer revision still promotes correctly on top
    // of it (mirrors the #1732 precedent: a new header revision closing a
    // version-identity gap, not a capability gap).
    //
    // SSF-09 D2-2: every artifact also carries the mandatory ADT0 section,
    // which only `SEMCODE_ADT_DESCRIPTOR_MIN_REVISION` (HEADER_V22) and newer
    // can carry, so that revision is now the floor. It is above the
    // signature floor, which it therefore subsumes.
    let (chosen_magic, require_ownership_section) =
        if opcode_driven_header.rev < SEMCODE_ADT_DESCRIPTOR_MIN_REVISION {
            (MAGIC22, true)
        } else {
            (opcode_driven_magic, opcode_driven_require_ownership_section)
        };
    out.extend_from_slice(&chosen_magic);
    out.extend_from_slice(&adt_descriptors.encode_section());
    // #1732 (FA-05-002): the `has_vN_*_instr` chain above is a hand-written
    // promotion decision, independent of `Opcode::minimum_semcode_revision`
    // (sm-format's actual admission authority). This is the mechanical
    // safety net closing that gap: every function's actual emitted opcode
    // bytes are checked against the chosen header's revision below, so a
    // future opcode assigned a non-baseline minimum revision without a
    // matching promotion branch here hard-fails at emission time - loudly,
    // at the point of the bug - instead of silently shipping an artifact
    // its own verifier would reject.
    let chosen_header = header_spec_from_magic(&chosen_magic).expect("known header just chosen");
    let mut max_opcode_revision_used: u16 = 1;
    for f in funcs {
        let name_bytes = f.name.as_bytes();
        write_u16_le(
            &mut out,
            u16::try_from(name_bytes.len()).map_err(|_| IrError {
                message: "function name too long".to_string(),
            })?,
        );
        out.extend_from_slice(name_bytes);
        let (code, func_max_revision, _resolved_borrow_activations, _resolved_write_execution) =
            emit_semcode_function(
                f,
                debug_symbols,
                require_ownership_section,
                chosen_header.rev,
            )?;
        max_opcode_revision_used = max_opcode_revision_used.max(func_max_revision);
        write_u32_le(
            &mut out,
            u32::try_from(code.len()).map_err(|_| IrError {
                message: "function code too large".to_string(),
            })?,
        );
        out.extend_from_slice(&code);
    }
    if max_opcode_revision_used > chosen_header.rev {
        return Err(IrError {
            message: format!(
                "emitted opcode requires minimum SemCode revision {}, \
                 but header selection chose revision {} ('{}') - a header-selection \
                 predicate is missing for an opcode with a non-baseline \
                 Opcode::minimum_semcode_revision()",
                max_opcode_revision_used,
                chosen_header.rev,
                String::from_utf8_lossy(&chosen_header.magic)
            ),
        });
    }
    Ok(out)
}

/// #1732 (FA-05-002) review follow-up: reads back the opcode byte
/// `emit_instr` just wrote at `opcode_byte_pos` and returns its
/// `Opcode::minimum_semcode_revision()`. Fails closed - returns
/// `Err(IrError)` - rather than silently skipping, if the byte is
/// missing or unrecognized. Under the current `emit_instr`, every non-Label
/// `IrInstr` variant always writes a real `Opcode::X.byte()` as its first
/// byte, so both error paths are unreachable through the public API today;
/// they exist so a future `emit_instr` change that broke that invariant
/// hard-fails immediately instead of letting the mechanical revision guard
/// silently under-report the required header revision.
fn opcode_minimum_revision_at(code: &[u8], opcode_byte_pos: usize) -> Result<u16, IrError> {
    let raw_opcode = *code.get(opcode_byte_pos).ok_or_else(|| IrError {
        message: "emit_instr produced no opcode byte for a non-Label instruction".to_string(),
    })?;
    let opcode = Opcode::from_byte(raw_opcode).map_err(|_| IrError {
        message: format!(
            "emit_instr wrote an unrecognized opcode byte 0x{raw_opcode:02x} that Opcode::from_byte cannot decode"
        ),
    })?;
    Ok(opcode.minimum_semcode_revision())
}

fn emit_semcode_function(
    f: &IrFunction,
    debug_symbols: bool,
    require_ownership_section: bool,
    chosen_header_rev: u16,
) -> Result<
    (
        Vec<u8>,
        u16,
        Vec<BorrowActivationResolved>,
        Vec<WriteExecutionResolved>,
    ),
    IrError,
> {
    // #1726 Checkpoint D1: this is the one and only place activation sites are
    // resolved, so it must not admit an already-incoherent function. Checkpoint
    // C's optimizer passes already validate this after every rewrite; this is
    // the corresponding check on lowering's own direct output for O0 (which
    // runs no optimizer pass at all, so nothing else validates it before now).
    crate::passes::validate_activation_sites(f).map_err(|e| IrError { message: e.0 })?;
    // #1891 Checkpoint W2A: same reasoning, for the `WriteSiteId` pairing.
    crate::passes::validate_write_sites(f).map_err(|e| IrError { message: e.0 })?;
    let mut interner = StringInterner::new();
    for instr in &f.instrs {
        match instr {
            IrInstr::LoadText { val, .. } => {
                let _ = interner.id(val)?;
            }
            IrInstr::MakeSequence { .. }
            | IrInstr::SequenceGet { .. }
            | IrInstr::SequenceLen { .. }
            | IrInstr::SequenceIsEmpty { .. }
            | IrInstr::SequenceContains { .. }
            | IrInstr::SequencePush { .. }
            | IrInstr::SequencePrepend { .. }
            | IrInstr::SequencePop { .. }
            | IrInstr::MapEmpty { .. }
            | IrInstr::MapContains { .. }
            | IrInstr::MapGet { .. }
            | IrInstr::MapSet { .. }
            | IrInstr::RngSeed { .. }
            | IrInstr::RngNextI32 { .. }
            | IrInstr::ConcatText { .. } => {}
            IrInstr::MakeClosure { name, .. } => {
                let _ = interner.id(name)?;
            }
            IrInstr::ClosureCall { .. } => {}
            IrInstr::LoadVar { name, .. } => {
                let _ = interner.id(name)?;
            }
            IrInstr::StoreVar { name, .. } => {
                let _ = interner.id(name)?;
            }
            IrInstr::MakeRecord { name, .. } => {
                let _ = interner.id(name)?;
            }
            IrInstr::MakeAdt {
                adt_name,
                variant_name,
                ..
            } => {
                let _ = interner.id(adt_name)?;
                let _ = interner.id(variant_name)?;
            }
            IrInstr::RecordGet { record_name, .. } => {
                let _ = interner.id(record_name)?;
            }
            IrInstr::AdtTag { adt_name, .. } | IrInstr::AdtGet { adt_name, .. } => {
                let _ = interner.id(adt_name)?;
            }
            IrInstr::Call { name, .. } => {
                let _ = interner.id(name)?;
            }
            IrInstr::PulseEmit { signal } => {
                let _ = interner.id(signal)?;
            }
            IrInstr::StateQuery { key, .. } => {
                let _ = interner.id(key)?;
            }
            IrInstr::StateUpdate { key, .. } => {
                let _ = interner.id(key)?;
            }
            IrInstr::EventPost { signal } => {
                let _ = interner.id(signal)?;
            }
            IrInstr::ClockRead { .. } => {}
            _ => {}
        }
    }

    let mut label_pc: HashMap<String, u32> = HashMap::new();
    let mut pc: u32 = 0;
    for instr in &f.instrs {
        match instr {
            IrInstr::Label { name } => {
                label_pc.insert(name.clone(), pc);
            }
            _ => {
                pc = pc
                    .checked_add(encoded_size(instr).ok_or_else(|| IrError {
                        message: "label has no encoded size".to_string(),
                    })? as u32)
                    .ok_or_else(|| IrError {
                        message: "bytecode size overflow".to_string(),
                    })?;
            }
        }
    }

    let mut instr_stream = Vec::new();
    let mut dbg = Vec::<(u32, u32, u16)>::new();
    // #1732 (FA-05-002): tracks the maximum Opcode::minimum_semcode_revision()
    // actually emitted, read back from the real opcode byte emit_instr just
    // wrote - not a second hand-maintained opcode/feature table - so the
    // emit_semcode caller can mechanically detect (and hard-fail on) any
    // future opcode whose minimum-revision authority is updated without a
    // matching header-selection promotion, instead of silently emitting an
    // artifact its own verifier would reject.
    let mut max_opcode_revision: u16 = 1;
    // #1726 Checkpoint D1: ActivationSiteId -> ExecutableAnchor, captured only
    // from the real, already-interned `instr_stream.len()` at the moment each
    // instruction is actually written by `emit_instr` below -- never from IR
    // vector index, source order, event order, or `encoded_size`'s
    // pre-emission length prediction (that prediction exists only to resolve
    // forward Label/Jmp targets before this real pass runs; it is not used
    // here on principle, even though it is expected to already agree).
    let mut activation_anchors: HashMap<ActivationSiteId, ExecutableAnchor> = HashMap::new();
    // #1891 Checkpoint W2C: WriteSiteId -> WriteExecutionResolved, captured
    // from the exact same real, already-interned `instr_stream.len()` used
    // for `activation_anchors` above - the identical opcode-start byte
    // offset authority D1 established, never a second/independent PC
    // computation. Kept in its own HashMap keyed by `WriteSiteId`, so a
    // future synthetic instruction carrying both an `ActivationSiteId` and a
    // `WriteSiteId` resolves both, at the identical PC, without either
    // domain constraining or conflicting with the other.
    let mut write_anchors: HashMap<WriteSiteId, WriteExecutionResolved> = HashMap::new();
    for instr in &f.instrs {
        if matches!(instr, IrInstr::Label { .. }) {
            continue;
        }
        let pc = u32::try_from(instr_stream.len()).map_err(|_| IrError {
            message: "instruction stream too large".to_string(),
        })?;
        let opcode_byte_pos = instr_stream.len();
        if let IrInstr::StoreVar {
            activation_site: Some(site),
            ..
        } = instr
        {
            if activation_anchors
                .insert(*site, ExecutableAnchor(pc))
                .is_some()
            {
                return Err(IrError {
                    message: format!(
                        "function `{}`: ActivationSiteId({}) annotated on more than one surviving StoreVar",
                        f.name, site.0
                    ),
                });
            }
        }
        let write_resolution = match instr {
            IrInstr::StoreVar {
                write_site: Some(site),
                ..
            } => Some((
                *site,
                WriteExecutionResolved::StoreVarSite(ExecutableAnchor(pc)),
            )),
            IrInstr::MakeRecord {
                write_site: Some(site),
                ..
            } => Some((
                *site,
                WriteExecutionResolved::MakeRecordSite(ExecutableAnchor(pc)),
            )),
            _ => None,
        };
        if let Some((site, resolved)) = write_resolution {
            if write_anchors.insert(site, resolved).is_some() {
                return Err(IrError {
                    message: format!(
                        "function `{}`: WriteSiteId({}) annotated on more than one surviving write-capable instruction",
                        f.name, site.0
                    ),
                });
            }
        }
        emit_instr(instr, &label_pc, &interner, &mut instr_stream)?;
        let instr_min_revision = opcode_minimum_revision_at(&instr_stream, opcode_byte_pos)?;
        max_opcode_revision = max_opcode_revision.max(instr_min_revision);
        if debug_symbols {
            let line = u32::try_from(dbg.len() + 1).map_err(|_| IrError {
                message: "debug table too large".to_string(),
            })?;
            dbg.push((pc, line, 1));
        }
    }

    // #1726 Checkpoint D1: resolve every Borrow event to its activation
    // authority. A site with no surviving anchor is a coherence failure, not
    // "probably dead" -- Checkpoint C's removal receipt is the only sanctioned
    // place a Borrow-introducing StoreVar may be deleted, and it always
    // removes the paired event in the same step. Reaching this point with an
    // orphaned site means something upstream violated that contract.
    let mut resolved_borrow_activations = Vec::new();
    for event in &f.ownership_events {
        if event.kind != OwnershipPathEventKind::Borrow {
            continue;
        }
        let resolved = match event.activation_site {
            None => BorrowActivationResolved::FrameEntry,
            Some(site) => {
                let anchor = activation_anchors.get(&site).copied().ok_or_else(|| {
                    IrError {
                        message: format!(
                            "function `{}`: Borrow event references ActivationSiteId({}) with no surviving executable anchor",
                            f.name, site.0
                        ),
                    }
                })?;
                BorrowActivationResolved::StoreVarSite(anchor)
            }
        };
        resolved_borrow_activations.push(resolved);
    }

    // #1891 Checkpoint W2C: resolve every Write event to its exact emitted
    // execution site, mirroring the Borrow resolution above. `write_anchors`
    // holds one resolved anchor per WriteSiteId - a MakeRecord site's 1..N
    // Write events all look up the identical map entry, so they resolve to
    // the same exact anchor without minting or copying a new one per event
    // (item 4). `validate_write_sites` (called at the top of this function)
    // already proves every Write event carries a site and every annotated
    // site is claimed by at least one event; reaching this point with a site
    // absent from `write_anchors` means the annotated instruction failed to
    // survive to emission without going through Checkpoint W2B's removal
    // receipt - a coherence failure, not "probably dead".
    let mut resolved_write_execution = Vec::new();
    for event in &f.ownership_events {
        if event.kind != OwnershipPathEventKind::Write {
            continue;
        }
        let site = event.write_site.ok_or_else(|| IrError {
            message: format!(
                "function `{}`: Write event has no WriteSiteId at emission time",
                f.name
            ),
        })?;
        let resolved = write_anchors.get(&site).copied().ok_or_else(|| IrError {
            message: format!(
                "function `{}`: Write event references WriteSiteId({}) with no surviving executable anchor",
                f.name, site.0
            ),
        })?;
        resolved_write_execution.push(resolved);
    }

    let mut code = Vec::new();
    interner.emit_table(&mut code)?;
    if debug_symbols {
        // #1728: the decoder's per-function debug-symbol maximum.
        let max_dbg = sm_format::semcode_decode::MAX_DEBUG_SYMBOLS_PER_FUNCTION;
        if dbg.len() > max_dbg {
            return Err(IrError {
                message: format!(
                    "SemCode producer limit: function '{}' has {} debug symbols, exceeding the format maximum of {}",
                    f.name,
                    dbg.len(),
                    max_dbg
                ),
            });
        }
        code.extend_from_slice(b"DBG0");
        write_u16_le(
            &mut code,
            u16::try_from(dbg.len()).map_err(|_| IrError {
                message: "too many debug symbols".to_string(),
            })?,
        );
        for (pc, line, col) in dbg {
            write_u32_le(&mut code, pc);
            write_u32_le(&mut code, line);
            write_u16_le(&mut code, col);
        }
    }
    emit_ownership_events(
        &f.ownership_events,
        require_ownership_section,
        &interner,
        chosen_header_rev,
        &resolved_borrow_activations,
        &resolved_write_execution,
        &mut code,
    )?;
    // #1773 (FA-09-005): unconditional, never a per-function/emission-time
    // choice like `debug_symbols` - every function gets a SIG0 section once
    // the chosen header can carry one, so `sm-format`'s decoder can expect
    // it deterministically from the header revision alone (see
    // `parse_string_table_debug_and_ownership`'s doc comment on why it is
    // not content-sniffed).
    if chosen_header_rev >= SEMCODE_SIGNATURE_MIN_REVISION {
        // #1773 review follow-up: bounded by the decoder's own
        // MAX_SIGNATURE_PARAMETERS_PER_FUNCTION, not just the wire field's
        // u16 width - without this, a function with 4,097..=65,535
        // parameters would emit successfully (fits in a u16) but produce
        // bytes `decode_semcode_envelope` unconditionally rejects,
        // discovered only downstream at every verified execution route.
        if f.params.len() > MAX_SIGNATURE_PARAMETERS_PER_FUNCTION {
            return Err(IrError {
                message: format!(
                    "function '{}': too many callable-signature parameters: {} (max {})",
                    f.name,
                    f.params.len(),
                    MAX_SIGNATURE_PARAMETERS_PER_FUNCTION
                ),
            });
        }
        code.extend_from_slice(&SIGNATURE_SECTION_TAG);
        write_u16_le(
            &mut code,
            u16::try_from(f.params.len()).map_err(|_| IrError {
                message: "too many callable-signature parameters".to_string(),
            })?,
        );
        for family in &f.params {
            code.push(family.byte());
        }
    }
    code.extend_from_slice(&instr_stream);
    Ok((
        code,
        max_opcode_revision,
        resolved_borrow_activations,
        resolved_write_execution,
    ))
}

fn encoded_size(instr: &IrInstr) -> Option<usize> {
    let s = match instr {
        IrInstr::Label { .. } => return None,
        IrInstr::LoadQ { .. } => 1 + 2 + 1,
        IrInstr::LoadBool { .. } => 1 + 2 + 1,
        IrInstr::LoadI32 { .. } => 1 + 2 + 4,
        IrInstr::LoadU32 { .. } => 1 + 2 + 4,
        IrInstr::LoadF64 { .. } => 1 + 2 + 8,
        IrInstr::LoadFx { .. } => 1 + 2 + 4,
        IrInstr::LoadText { .. } => 1 + 2 + 2,
        IrInstr::ConcatText { .. } => 1 + 2 + 2 + 2,
        IrInstr::MakeSequence { items, .. } => 1 + 2 + 2 + (items.len() * 2),
        IrInstr::SequenceLen { .. } => 1 + 2 + 2,
        IrInstr::SequenceIsEmpty { .. } => 1 + 2 + 2,
        IrInstr::SequenceContains { .. } => 1 + 2 + 2 + 2,
        IrInstr::SequencePush { .. } => 1 + 2 + 2 + 2,
        IrInstr::SequencePrepend { .. } => 1 + 2 + 2 + 2,
        IrInstr::SequencePop { .. } => 1 + 2 + 2,
        IrInstr::MapEmpty { .. } => 1 + 2,
        IrInstr::MapContains { .. } => 1 + 2 + 2 + 2,
        IrInstr::MapGet { .. } => 1 + 2 + 2 + 2 + 2,
        IrInstr::MapSet { .. } => 1 + 2 + 2 + 2 + 2,
        IrInstr::RngSeed { .. } => 1 + 2 + 2,
        IrInstr::RngNextI32 { .. } => 1 + 2 + 2 + 2,
        IrInstr::MakeClosure { captures, .. } => 1 + 2 + 2 + 2 + (captures.len() * 2),
        IrInstr::SequenceGet { .. } => 1 + 2 + 2 + 2,
        IrInstr::ClosureCall { .. } => 1 + 1 + 2 + 2 + 2,
        IrInstr::MakeTuple { items, .. } => 1 + 2 + 2 + (items.len() * 2),
        IrInstr::MakeRecord { items, .. } => 1 + 2 + 2 + 2 + (items.len() * 2),
        IrInstr::MakeAdt { items, .. } => 1 + 2 + 2 + 2 + 2 + 2 + (items.len() * 2),
        IrInstr::AdtTag { .. } => 1 + 2 + 2 + 2,
        IrInstr::AdtGet { .. } => 1 + 2 + 2 + 2 + 2,
        IrInstr::RecordGet { .. } => 1 + 2 + 2 + 2 + 2,
        IrInstr::TupleGet { .. } => 1 + 2 + 2 + 2,
        IrInstr::LoadVar { .. } => 1 + 2 + 2,
        IrInstr::StoreVar { .. } => 1 + 2 + 2,
        IrInstr::QAnd { .. }
        | IrInstr::QOr { .. }
        | IrInstr::QImpl { .. }
        | IrInstr::QTruthAnd { .. }
        | IrInstr::QTruthOr { .. }
        | IrInstr::QTruthImpl { .. }
        | IrInstr::BoolAnd { .. }
        | IrInstr::BoolOr { .. }
        | IrInstr::CmpEq { .. }
        | IrInstr::CmpNe { .. }
        | IrInstr::CmpI32Lt { .. }
        | IrInstr::CmpI32Le { .. }
        | IrInstr::AddI32 { .. }
        | IrInstr::SubI32 { .. }
        | IrInstr::MulI32 { .. }
        | IrInstr::DivI32 { .. }
        | IrInstr::ModI32 { .. }
        | IrInstr::CmpU32Lt { .. }
        | IrInstr::CmpU32Le { .. }
        | IrInstr::AddU32 { .. }
        | IrInstr::SubU32 { .. }
        | IrInstr::MulU32 { .. }
        | IrInstr::DivU32 { .. }
        | IrInstr::ModU32 { .. }
        | IrInstr::AddF64 { .. }
        | IrInstr::SubF64 { .. }
        | IrInstr::MulF64 { .. }
        | IrInstr::DivF64 { .. }
        | IrInstr::AddFx { .. }
        | IrInstr::SubFx { .. }
        | IrInstr::MulFx { .. }
        | IrInstr::DivFx { .. } => 1 + 2 + 2 + 2,
        IrInstr::QNot { .. } | IrInstr::QTruthNot { .. } | IrInstr::BoolNot { .. } => 1 + 2 + 2,
        IrInstr::Jmp { .. } => 1 + 4,
        IrInstr::JmpIf { .. } => 1 + 2 + 4,
        IrInstr::Assert { .. } => 1 + 2,
        IrInstr::Call { args, .. } => 1 + 1 + 2 + 2 + 2 + (args.len() * 2),
        IrInstr::GateRead { .. } => 1 + 2 + 2 + 2,
        IrInstr::GateWrite { .. } => 1 + 2 + 2 + 2,
        IrInstr::PulseEmit { .. } => 1 + 2,
        IrInstr::StateQuery { .. } => 1 + 2 + 2,
        IrInstr::StateUpdate { .. } => 1 + 2 + 2,
        IrInstr::EventPost { .. } => 1 + 2,
        IrInstr::ClockRead { .. } => 1 + 2,
        IrInstr::Ret { src: Some(_) } => 1 + 1 + 2,
        IrInstr::Ret { src: None } => 1 + 1,
    };
    Some(s)
}

fn emit_instr(
    instr: &IrInstr,
    label_pc: &HashMap<String, u32>,
    interner: &StringInterner,
    out: &mut Vec<u8>,
) -> Result<(), IrError> {
    match instr {
        IrInstr::Label { .. } => {}
        IrInstr::LoadQ { dst, val } => {
            out.push(Opcode::LoadQ.byte());
            write_u16_le(out, *dst);
            out.push(match val {
                QuadVal::N => 0,
                QuadVal::F => 1,
                QuadVal::T => 2,
                QuadVal::S => 3,
            });
        }
        IrInstr::LoadBool { dst, val } => {
            out.push(Opcode::LoadBool.byte());
            write_u16_le(out, *dst);
            out.push(if *val { 1 } else { 0 });
        }
        IrInstr::LoadI32 { dst, val } => {
            out.push(Opcode::LoadI32.byte());
            write_u16_le(out, *dst);
            write_i32_le(out, *val);
        }
        IrInstr::LoadU32 { dst, val } => {
            out.push(Opcode::LoadU32.byte());
            write_u16_le(out, *dst);
            write_u32_le(out, *val);
        }
        IrInstr::LoadF64 { dst, val } => {
            out.push(Opcode::LoadF64.byte());
            write_u16_le(out, *dst);
            write_f64_le(out, *val);
        }
        IrInstr::LoadFx { dst, val } => {
            out.push(Opcode::LoadFx.byte());
            write_u16_le(out, *dst);
            write_i32_le(out, *val);
        }
        IrInstr::LoadText { dst, val } => {
            out.push(Opcode::LoadText.byte());
            write_u16_le(out, *dst);
            write_u16_le(out, interner.lookup(val)?);
        }
        IrInstr::ConcatText { dst, lhs, rhs } => {
            out.push(Opcode::ConcatText.byte());
            write_u16_le(out, *dst);
            write_u16_le(out, *lhs);
            write_u16_le(out, *rhs);
        }
        IrInstr::MakeSequence { dst, items } => {
            out.push(Opcode::MakeSequence.byte());
            write_u16_le(out, *dst);
            let count = u16::try_from(items.len()).map_err(|_| IrError {
                message: "sequence literal has too many items".to_string(),
            })?;
            write_u16_le(out, count);
            for item in items {
                write_u16_le(out, *item);
            }
        }
        IrInstr::MakeClosure {
            dst,
            name,
            captures,
        } => {
            out.push(Opcode::MakeClosure.byte());
            write_u16_le(out, *dst);
            write_u16_le(out, interner.lookup(name)?);
            let count = u16::try_from(captures.len()).map_err(|_| IrError {
                message: "closure literal captures exceed v0 limit".to_string(),
            })?;
            write_u16_le(out, count);
            for capture in captures {
                write_u16_le(out, *capture);
            }
        }
        IrInstr::SequenceLen { dst, src } => {
            out.push(Opcode::SequenceLen.byte());
            write_u16_le(out, *dst);
            write_u16_le(out, *src);
        }
        IrInstr::SequenceIsEmpty { dst, src } => {
            out.push(Opcode::SequenceIsEmpty.byte());
            write_u16_le(out, *dst);
            write_u16_le(out, *src);
        }
        IrInstr::SequenceContains { dst, seq, val } => {
            out.push(Opcode::SequenceContains.byte());
            write_u16_le(out, *dst);
            write_u16_le(out, *seq);
            write_u16_le(out, *val);
        }
        IrInstr::SequencePush { dst, seq, val } => {
            out.push(Opcode::SequencePush.byte());
            write_u16_le(out, *dst);
            write_u16_le(out, *seq);
            write_u16_le(out, *val);
        }
        IrInstr::SequencePrepend { dst, seq, val } => {
            out.push(Opcode::SequencePrepend.byte());
            write_u16_le(out, *dst);
            write_u16_le(out, *seq);
            write_u16_le(out, *val);
        }
        IrInstr::SequencePop { dst, src } => {
            out.push(Opcode::SequencePop.byte());
            write_u16_le(out, *dst);
            write_u16_le(out, *src);
        }
        IrInstr::MapEmpty { dst } => {
            out.push(Opcode::MapEmpty.byte());
            write_u16_le(out, *dst);
        }
        IrInstr::MapContains { dst, map, key } => {
            out.push(Opcode::MapContains.byte());
            write_u16_le(out, *dst);
            write_u16_le(out, *map);
            write_u16_le(out, *key);
        }
        IrInstr::MapGet {
            dst,
            map,
            key,
            default_val,
        } => {
            out.push(Opcode::MapGet.byte());
            write_u16_le(out, *dst);
            write_u16_le(out, *map);
            write_u16_le(out, *key);
            write_u16_le(out, *default_val);
        }
        IrInstr::MapSet { dst, map, key, val } => {
            out.push(Opcode::MapSet.byte());
            write_u16_le(out, *dst);
            write_u16_le(out, *map);
            write_u16_le(out, *key);
            write_u16_le(out, *val);
        }
        IrInstr::RngSeed { dst, seed } => {
            out.push(Opcode::RngSeed.byte());
            write_u16_le(out, *dst);
            write_u16_le(out, *seed);
        }
        IrInstr::RngNextI32 { dst, lo, hi } => {
            out.push(Opcode::RngNextI32.byte());
            write_u16_le(out, *dst);
            write_u16_le(out, *lo);
            write_u16_le(out, *hi);
        }
        IrInstr::SequenceGet { dst, src, index } => {
            out.push(Opcode::SequenceGet.byte());
            write_u16_le(out, *dst);
            write_u16_le(out, *src);
            write_u16_le(out, *index);
        }
        IrInstr::ClosureCall { dst, closure, arg } => {
            out.push(Opcode::ClosureCall.byte());
            match dst {
                Some(reg) => {
                    out.push(1);
                    write_u16_le(out, *reg);
                }
                None => {
                    out.push(0);
                    write_u16_le(out, 0);
                }
            }
            write_u16_le(out, *closure);
            write_u16_le(out, *arg);
        }
        IrInstr::MakeTuple { dst, items } => {
            out.push(Opcode::MakeTuple.byte());
            write_u16_le(out, *dst);
            let count = u16::try_from(items.len()).map_err(|_| IrError {
                message: "tuple literal has too many elements".to_string(),
            })?;
            write_u16_le(out, count);
            for item in items {
                write_u16_le(out, *item);
            }
        }
        IrInstr::MakeRecord {
            dst,
            name,
            items,
            write_site: _,
        } => {
            out.push(Opcode::MakeRecord.byte());
            write_u16_le(out, *dst);
            write_u16_le(out, interner.lookup(name)?);
            let count = u16::try_from(items.len()).map_err(|_| IrError {
                message: "record literal has too many fields".to_string(),
            })?;
            write_u16_le(out, count);
            for item in items {
                write_u16_le(out, *item);
            }
        }
        IrInstr::MakeAdt {
            dst,
            adt_name,
            variant_name,
            tag,
            items,
        } => {
            out.push(Opcode::MakeAdt.byte());
            write_u16_le(out, *dst);
            write_u16_le(out, interner.lookup(adt_name)?);
            write_u16_le(out, interner.lookup(variant_name)?);
            write_u16_le(out, *tag);
            let count = u16::try_from(items.len()).map_err(|_| IrError {
                message: "enum constructor has too many payload items".to_string(),
            })?;
            write_u16_le(out, count);
            for item in items {
                write_u16_le(out, *item);
            }
        }
        IrInstr::AdtTag { dst, src, adt_name } => {
            out.push(Opcode::AdtTag.byte());
            write_u16_le(out, *dst);
            write_u16_le(out, *src);
            write_u16_le(out, interner.lookup(adt_name)?);
        }
        IrInstr::AdtGet {
            dst,
            src,
            adt_name,
            index,
        } => {
            out.push(Opcode::AdtGet.byte());
            write_u16_le(out, *dst);
            write_u16_le(out, *src);
            write_u16_le(out, interner.lookup(adt_name)?);
            write_u16_le(out, *index);
        }
        IrInstr::RecordGet {
            dst,
            src,
            record_name,
            index,
        } => {
            out.push(Opcode::RecordGet.byte());
            write_u16_le(out, *dst);
            write_u16_le(out, *src);
            write_u16_le(out, interner.lookup(record_name)?);
            write_u16_le(out, *index);
        }
        IrInstr::TupleGet { dst, src, index } => {
            out.push(Opcode::TupleGet.byte());
            write_u16_le(out, *dst);
            write_u16_le(out, *src);
            write_u16_le(out, *index);
        }
        IrInstr::LoadVar { dst, name } => {
            out.push(Opcode::LoadVar.byte());
            write_u16_le(out, *dst);
            write_u16_le(out, interner.lookup(name)?);
        }
        IrInstr::StoreVar { name, src, .. } => {
            out.push(Opcode::StoreVar.byte());
            write_u16_le(out, interner.lookup(name)?);
            write_u16_le(out, *src);
        }
        IrInstr::QAnd { dst, lhs, rhs } => emit_3reg(Opcode::QAnd, *dst, *lhs, *rhs, out),
        IrInstr::QOr { dst, lhs, rhs } => emit_3reg(Opcode::QOr, *dst, *lhs, *rhs, out),
        IrInstr::QNot { dst, src } => emit_2reg(Opcode::QNot, *dst, *src, out),
        IrInstr::QImpl { dst, lhs, rhs } => emit_3reg(Opcode::QImpl, *dst, *lhs, *rhs, out),
        IrInstr::QTruthAnd { dst, lhs, rhs } => emit_3reg(Opcode::QTruthAnd, *dst, *lhs, *rhs, out),
        IrInstr::QTruthOr { dst, lhs, rhs } => emit_3reg(Opcode::QTruthOr, *dst, *lhs, *rhs, out),
        IrInstr::QTruthNot { dst, src } => emit_2reg(Opcode::QTruthNot, *dst, *src, out),
        IrInstr::QTruthImpl { dst, lhs, rhs } => {
            emit_3reg(Opcode::QTruthImpl, *dst, *lhs, *rhs, out)
        }
        IrInstr::BoolAnd { dst, lhs, rhs } => emit_3reg(Opcode::BoolAnd, *dst, *lhs, *rhs, out),
        IrInstr::BoolOr { dst, lhs, rhs } => emit_3reg(Opcode::BoolOr, *dst, *lhs, *rhs, out),
        IrInstr::BoolNot { dst, src } => emit_2reg(Opcode::BoolNot, *dst, *src, out),
        IrInstr::CmpEq { dst, lhs, rhs } => emit_3reg(Opcode::CmpEq, *dst, *lhs, *rhs, out),
        IrInstr::CmpNe { dst, lhs, rhs } => emit_3reg(Opcode::CmpNe, *dst, *lhs, *rhs, out),
        IrInstr::CmpI32Lt { dst, lhs, rhs } => emit_3reg(Opcode::CmpI32Lt, *dst, *lhs, *rhs, out),
        IrInstr::CmpI32Le { dst, lhs, rhs } => emit_3reg(Opcode::CmpI32Le, *dst, *lhs, *rhs, out),
        IrInstr::AddI32 { dst, lhs, rhs } => emit_3reg(Opcode::AddI32, *dst, *lhs, *rhs, out),
        IrInstr::SubI32 { dst, lhs, rhs } => emit_3reg(Opcode::SubI32, *dst, *lhs, *rhs, out),
        IrInstr::MulI32 { dst, lhs, rhs } => emit_3reg(Opcode::MulI32, *dst, *lhs, *rhs, out),
        IrInstr::DivI32 { dst, lhs, rhs } => emit_3reg(Opcode::DivI32, *dst, *lhs, *rhs, out),
        IrInstr::ModI32 { dst, lhs, rhs } => emit_3reg(Opcode::ModI32, *dst, *lhs, *rhs, out),
        IrInstr::CmpU32Lt { dst, lhs, rhs } => emit_3reg(Opcode::CmpU32Lt, *dst, *lhs, *rhs, out),
        IrInstr::CmpU32Le { dst, lhs, rhs } => emit_3reg(Opcode::CmpU32Le, *dst, *lhs, *rhs, out),
        IrInstr::AddU32 { dst, lhs, rhs } => emit_3reg(Opcode::AddU32, *dst, *lhs, *rhs, out),
        IrInstr::SubU32 { dst, lhs, rhs } => emit_3reg(Opcode::SubU32, *dst, *lhs, *rhs, out),
        IrInstr::MulU32 { dst, lhs, rhs } => emit_3reg(Opcode::MulU32, *dst, *lhs, *rhs, out),
        IrInstr::DivU32 { dst, lhs, rhs } => emit_3reg(Opcode::DivU32, *dst, *lhs, *rhs, out),
        IrInstr::ModU32 { dst, lhs, rhs } => emit_3reg(Opcode::ModU32, *dst, *lhs, *rhs, out),
        IrInstr::AddF64 { dst, lhs, rhs } => emit_3reg(Opcode::AddF64, *dst, *lhs, *rhs, out),
        IrInstr::SubF64 { dst, lhs, rhs } => emit_3reg(Opcode::SubF64, *dst, *lhs, *rhs, out),
        IrInstr::MulF64 { dst, lhs, rhs } => emit_3reg(Opcode::MulF64, *dst, *lhs, *rhs, out),
        IrInstr::DivF64 { dst, lhs, rhs } => emit_3reg(Opcode::DivF64, *dst, *lhs, *rhs, out),
        IrInstr::AddFx { dst, lhs, rhs } => emit_3reg(Opcode::AddFx, *dst, *lhs, *rhs, out),
        IrInstr::SubFx { dst, lhs, rhs } => emit_3reg(Opcode::SubFx, *dst, *lhs, *rhs, out),
        IrInstr::MulFx { dst, lhs, rhs } => emit_3reg(Opcode::MulFx, *dst, *lhs, *rhs, out),
        IrInstr::DivFx { dst, lhs, rhs } => emit_3reg(Opcode::DivFx, *dst, *lhs, *rhs, out),
        IrInstr::Jmp { label } => {
            out.push(Opcode::Jmp.byte());
            let addr = *label_pc.get(label).ok_or_else(|| IrError {
                message: format!("unknown label '{}'", label),
            })?;
            write_u32_le(out, addr);
        }
        IrInstr::JmpIf { cond, label } => {
            out.push(Opcode::JmpIf.byte());
            write_u16_le(out, *cond);
            let addr = *label_pc.get(label).ok_or_else(|| IrError {
                message: format!("unknown label '{}'", label),
            })?;
            write_u32_le(out, addr);
        }
        IrInstr::Assert { cond, .. } => {
            out.push(Opcode::Assert.byte());
            write_u16_le(out, *cond);
        }
        IrInstr::Call { dst, name, args } => {
            out.push(Opcode::Call.byte());
            match dst {
                Some(r) => {
                    out.push(1);
                    write_u16_le(out, *r);
                }
                None => {
                    out.push(0);
                    write_u16_le(out, 0);
                }
            }
            write_u16_le(out, interner.lookup(name)?);
            write_u16_le(
                out,
                u16::try_from(args.len()).map_err(|_| IrError {
                    message: "too many call args".to_string(),
                })?,
            );
            for a in args {
                write_u16_le(out, *a);
            }
        }
        IrInstr::GateRead {
            dst,
            device_id,
            port,
        } => {
            out.push(Opcode::GateRead.byte());
            write_u16_le(out, *dst);
            write_u16_le(out, *device_id);
            write_u16_le(out, *port);
        }
        IrInstr::GateWrite {
            device_id,
            port,
            src,
        } => {
            out.push(Opcode::GateWrite.byte());
            write_u16_le(out, *device_id);
            write_u16_le(out, *port);
            write_u16_le(out, *src);
        }
        IrInstr::PulseEmit { signal } => {
            out.push(Opcode::PulseEmit.byte());
            write_u16_le(out, interner.lookup(signal)?);
        }
        IrInstr::StateQuery { dst, key } => {
            out.push(Opcode::StateQuery.byte());
            write_u16_le(out, *dst);
            write_u16_le(out, interner.lookup(key)?);
        }
        IrInstr::StateUpdate { key, src } => {
            out.push(Opcode::StateUpdate.byte());
            write_u16_le(out, interner.lookup(key)?);
            write_u16_le(out, *src);
        }
        IrInstr::EventPost { signal } => {
            out.push(Opcode::EventPost.byte());
            write_u16_le(out, interner.lookup(signal)?);
        }
        IrInstr::ClockRead { dst } => {
            out.push(Opcode::ClockRead.byte());
            write_u16_le(out, *dst);
        }
        IrInstr::Ret { src } => {
            out.push(Opcode::Ret.byte());
            match src {
                Some(r) => {
                    out.push(1);
                    write_u16_le(out, *r);
                }
                None => {
                    out.push(0);
                }
            }
        }
    }
    Ok(())
}

fn emit_3reg(op: Opcode, dst: u16, lhs: u16, rhs: u16, out: &mut Vec<u8>) {
    out.push(op.byte());
    write_u16_le(out, dst);
    write_u16_le(out, lhs);
    write_u16_le(out, rhs);
}

fn emit_2reg(op: Opcode, dst: u16, src: u16, out: &mut Vec<u8>) {
    out.push(op.byte());
    write_u16_le(out, dst);
    write_u16_le(out, src);
}

fn has_v1_math_instr(funcs: &[IrFunction]) -> bool {
    funcs.iter().any(|f| {
        f.instrs.iter().any(|i| {
            matches!(
                i,
                IrInstr::LoadF64 { .. }
                    | IrInstr::AddF64 { .. }
                    | IrInstr::SubF64 { .. }
                    | IrInstr::MulF64 { .. }
                    | IrInstr::DivF64 { .. }
            )
        })
    })
}

fn has_v2_fx_instr(funcs: &[IrFunction]) -> bool {
    funcs
        .iter()
        .any(|f| f.instrs.iter().any(|i| matches!(i, IrInstr::LoadFx { .. })))
}

fn has_v3_fx_math_instr(funcs: &[IrFunction]) -> bool {
    funcs.iter().any(|f| {
        f.instrs.iter().any(|i| {
            matches!(
                i,
                IrInstr::AddFx { .. }
                    | IrInstr::SubFx { .. }
                    | IrInstr::MulFx { .. }
                    | IrInstr::DivFx { .. }
            )
        })
    })
}

fn has_v4_state_query_instr(funcs: &[IrFunction]) -> bool {
    funcs.iter().any(|f| {
        f.instrs
            .iter()
            .any(|i| matches!(i, IrInstr::StateQuery { .. }))
    })
}

fn has_v5_state_update_instr(funcs: &[IrFunction]) -> bool {
    funcs.iter().any(|f| {
        f.instrs
            .iter()
            .any(|i| matches!(i, IrInstr::StateUpdate { .. }))
    })
}

fn has_v6_event_post_instr(funcs: &[IrFunction]) -> bool {
    funcs.iter().any(|f| {
        f.instrs
            .iter()
            .any(|i| matches!(i, IrInstr::EventPost { .. }))
    })
}

fn has_v7_clock_read_instr(funcs: &[IrFunction]) -> bool {
    funcs.iter().any(|f| {
        f.instrs
            .iter()
            .any(|i| matches!(i, IrInstr::ClockRead { .. }))
    })
}

fn has_external_call(funcs: &[IrFunction], matches_name: impl Fn(&str) -> bool) -> bool {
    let internal_names = funcs
        .iter()
        .map(|function| function.name.as_str())
        .collect::<std::collections::HashSet<_>>();
    funcs.iter().any(|function| {
        function.instrs.iter().any(|instruction| {
            matches!(instruction, IrInstr::Call { name, .. }
                if matches_name(name)
                    && !internal_names.contains(name.as_str()))
        })
    })
}

fn has_v25_endian_instr(funcs: &[IrFunction]) -> bool {
    let internal_names = funcs
        .iter()
        .map(|function| function.name.as_str())
        .collect::<std::collections::HashSet<_>>();
    funcs.iter().any(|f| {
        f.instrs.iter().any(|i| {
            matches!(i,
                IrInstr::Call { name, .. } if matches!(name.as_str(),
                    "write_u16_le" | "write_u32_le" | "write_i32_le"
                    | "read_u16_le" | "read_u32_le" | "read_i32_le"
                ) && !internal_names.contains(name.as_str())
            )
        })
    })
}

fn has_v24_bytes_instr(funcs: &[IrFunction]) -> bool {
    funcs.iter().any(|f| {
        f.params.contains(&CallableValueFamily::Bytes)
            || f.instrs.iter().any(|i| match i {
                IrInstr::Call { name, .. } => matches!(
                    name.as_str(),
                    "bytes_empty"
                        | "bytes_len"
                        | "bytes_push"
                        | "bytes_extend"
                        | "bytes_get"
                        | "bytes_slice"
                ),
                _ => false,
            })
    })
}

fn has_v23_u32_arith_instr(funcs: &[IrFunction]) -> bool {
    funcs.iter().any(|f| {
        f.instrs.iter().any(|i| {
            matches!(
                i,
                IrInstr::CmpU32Lt { .. }
                    | IrInstr::CmpU32Le { .. }
                    | IrInstr::AddU32 { .. }
                    | IrInstr::SubU32 { .. }
                    | IrInstr::MulU32 { .. }
                    | IrInstr::DivU32 { .. }
                    | IrInstr::ModU32 { .. }
            )
        })
    })
}

fn has_v8_text_instr(funcs: &[IrFunction]) -> bool {
    funcs.iter().any(|f| {
        f.instrs.iter().any(|i| match i {
            IrInstr::LoadText { .. } | IrInstr::ConcatText { .. } => true,
            IrInstr::Call { name, .. } => name == "to_text",
            _ => false,
        })
    })
}

fn has_v16_stdout_instr(funcs: &[IrFunction]) -> bool {
    funcs.iter().any(|f| {
        f.instrs
            .iter()
            .any(|i| matches!(i, IrInstr::Call { name, .. } if name == "print"))
    })
}

fn has_v17_application_instr(funcs: &[IrFunction]) -> bool {
    funcs.iter().any(|f| {
        f.instrs.iter().any(|i| {
            matches!(
                i,
                IrInstr::Call { name, .. }
                    if matches!(
                        name.as_str(),
                        "args_read"
                            | "stdin_read_text"
                            | "stdout_write"
                            | "stderr_write"
                            | "path_inspect"
                            | "fs_read_text"
                            | "fs_write_text"
                            | "time_duration_ms"
                    )
            )
        })
    })
}

/// #1732 (FA-05-002): QTruth is the only IR-level trigger whose emitted
/// opcodes (`Opcode::QTruthAnd`/`QTruthOr`/`QTruthNot`/`QTruthImpl`) are
/// currently assigned a non-baseline `Opcode::minimum_semcode_revision()`
/// (see sm-format). This predicate exists to promote the header at the IR
/// level, mirroring every other `has_vN_*_instr` promotion in this file;
/// the actual minimum revision number itself lives in exactly one place,
/// sm-format's `Opcode::minimum_semcode_revision`, which `sm-verify` uses
/// independently to enforce admission - this function only decides
/// *whether* to promote, not *what revision* QTruth requires.
fn has_v18_qtruth_instr(funcs: &[IrFunction]) -> bool {
    funcs.iter().any(|f| {
        f.instrs.iter().any(|i| {
            matches!(
                i,
                IrInstr::QTruthAnd { .. }
                    | IrInstr::QTruthOr { .. }
                    | IrInstr::QTruthNot { .. }
                    | IrInstr::QTruthImpl { .. }
            )
        })
    })
}

fn has_v9_sequence_instr(funcs: &[IrFunction]) -> bool {
    funcs.iter().any(|f| {
        f.instrs.iter().any(|i| {
            matches!(
                i,
                IrInstr::MakeSequence { .. } | IrInstr::SequenceGet { .. }
            )
        })
    })
}

fn has_v13_sequence_iter_instr(funcs: &[IrFunction]) -> bool {
    funcs.iter().any(|f| {
        f.instrs.iter().any(|i| {
            matches!(
                i,
                IrInstr::SequenceLen { .. }
                    | IrInstr::SequenceIsEmpty { .. }
                    | IrInstr::SequenceContains { .. }
                    | IrInstr::SequencePush { .. }
                    | IrInstr::SequencePrepend { .. }
                    | IrInstr::SequencePop { .. }
            )
        })
    })
}

fn has_v14_map_instr(funcs: &[IrFunction]) -> bool {
    funcs.iter().any(|f| {
        f.instrs.iter().any(|i| {
            matches!(
                i,
                IrInstr::MapEmpty { .. }
                    | IrInstr::MapContains { .. }
                    | IrInstr::MapGet { .. }
                    | IrInstr::MapSet { .. }
            )
        })
    })
}

fn has_v15_prng_instr(funcs: &[IrFunction]) -> bool {
    funcs.iter().any(|f| {
        f.instrs
            .iter()
            .any(|i| matches!(i, IrInstr::RngSeed { .. } | IrInstr::RngNextI32 { .. }))
    })
}

fn has_v10_closure_instr(funcs: &[IrFunction]) -> bool {
    funcs.iter().any(|f| {
        f.instrs
            .iter()
            .any(|i| matches!(i, IrInstr::MakeClosure { .. } | IrInstr::ClosureCall { .. }))
    })
}

fn has_v11_ownership_events(funcs: &[IrFunction]) -> bool {
    funcs.iter().any(|f| !f.ownership_events.is_empty())
}

fn has_v12_record_field_ownership_events(funcs: &[IrFunction]) -> bool {
    funcs.iter().any(|function| {
        function.ownership_events.iter().any(|event| {
            event
                .path
                .components
                .iter()
                .any(|component| matches!(component, PathComponent::Field(_)))
        })
    })
}

// #1726 Checkpoint D2a: true exactly when some function's Borrow event
// carries a resolved `ActivationSiteId` (Checkpoint D1's construction sites
// for the frozen Tuple/Record producers) - the ADT/Option/Result producer
// never sets `activation_site`, so it never triggers this promotion on its
// own, matching the design's `FrameEntry`-only treatment for that producer.
// #1891 Checkpoint W2D: extends #1726 Checkpoint D2a's floor to Write's own
// execution-anchor transport - an artifact containing a site-backed Write
// event (produced whether or not it also has an anchored Borrow) requires
// exactly the same rev21 grammar, composed monotonically with every other
// existing floor below via the same rev-number `if opcode_driven_header.rev
// < SEMCODE_SIGNATURE_MIN_REVISION` comparison Checkpoint D1.5 already
// proved correct (see that checkpoint's test and doc comment) - no separate
// Write-specific floor branch or capability bit is needed.
fn has_v20_ownership_execution_anchor(funcs: &[IrFunction]) -> bool {
    funcs.iter().any(|f| {
        f.ownership_events.iter().any(|event| {
            (event.kind == OwnershipPathEventKind::Borrow && event.activation_site.is_some())
                || (event.kind == OwnershipPathEventKind::Write && event.write_site.is_some())
        })
    })
}

/// #1718: true when any function's ownership events contain a
/// `SequenceIndexStatic` path component, in either `Borrow` or `Write`
/// events - the frozen contract (PR #1895) admits both event kinds for this
/// family, so unlike `has_v12_record_field_ownership_events` this predicate
/// does not need to distinguish event kind at all.
fn has_v21_sequence_ownership_events(funcs: &[IrFunction]) -> bool {
    funcs.iter().any(|f| {
        f.ownership_events.iter().any(|event| {
            event
                .path
                .components
                .iter()
                .any(|component| matches!(component, PathComponent::SequenceIndexStatic(_)))
        })
    })
}

/// #1718: true when any function's `Borrow` ownership events contain an
/// `AdtPayload` path component. Deliberately Borrow-only - the frozen
/// contract admits ADT payload ownership in `Borrow` events only; a `Write`
/// event carrying `AdtPayload` is not "not yet promoted," it is
/// unconditionally rejected (see `has_adt_write_ownership_event` and
/// `CAP_OWNERSHIP_ADT_BORROW_PATHS`'s doc comment), so this predicate must
/// never be widened to also match `Write` without a separate, explicitly
/// authorized contract change.
fn has_v21_adt_borrow_ownership_events(funcs: &[IrFunction]) -> bool {
    funcs.iter().any(|f| {
        f.ownership_events.iter().any(|event| {
            event.kind == OwnershipPathEventKind::Borrow
                && event
                    .path
                    .components
                    .iter()
                    .any(|component| matches!(component, PathComponent::AdtPayload { .. }))
        })
    })
}

/// #1718: true when any function's `Write` ownership events contain an
/// `AdtPayload` path component. No source syntax reaches this today (the
/// language has no mutable ADT-payload reassignment), so this should only
/// ever fire for hand-constructed/synthetic `IrFunction` values passed
/// directly to `emit_ir_to_semcode` - but the producer boundary must fail
/// closed regardless of how such a state was constructed, per the frozen
/// contract's explicit "cannot prove -> deterministic rejection" invariant.
/// `emit_semcode` checks this unconditionally, before any header selection,
/// and refuses emission entirely rather than silently dropping, downgrading,
/// or rewriting the event.
fn has_adt_write_ownership_event(funcs: &[IrFunction]) -> bool {
    funcs.iter().any(|f| {
        f.ownership_events.iter().any(|event| {
            event.kind == OwnershipPathEventKind::Write
                && event
                    .path
                    .components
                    .iter()
                    .any(|component| matches!(component, PathComponent::AdtPayload { .. }))
        })
    })
}

fn emit_ownership_events(
    ownership_events: &[OwnershipPathEvent],
    require_section: bool,
    interner: &StringInterner,
    chosen_header_rev: u16,
    resolved_borrow_activations: &[BorrowActivationResolved],
    resolved_write_execution: &[WriteExecutionResolved],
    out: &mut Vec<u8>,
) -> Result<(), IrError> {
    if ownership_events.is_empty() {
        if require_section {
            // Header claims CAP_OWNERSHIP_PATHS; emit an empty OWN0 section so
            // the verifier check "at least one function has OWN0" passes.
            out.extend_from_slice(&OWNERSHIP_SECTION_TAG);
            write_u16_le(out, 0);
        }
        return Ok(());
    }

    out.extend_from_slice(&OWNERSHIP_SECTION_TAG);
    write_u16_le(
        out,
        u16::try_from(ownership_events.len()).map_err(|_| IrError {
            message: "too many ownership path events".to_string(),
        })?,
    );
    // #1726 Checkpoint D2a: `resolved_borrow_activations` was already computed
    // by `emit_semcode_function` from the real, already-emitted instruction
    // stream (Checkpoint D1) - this function only serializes that resolution,
    // it never recomputes or guesses a `StoreVarSite` anchor.
    let mut resolved_borrow_iter = resolved_borrow_activations.iter();
    // #1891 Checkpoint W2D: `resolved_write_execution` was already computed
    // by `emit_semcode_function` from the real, already-emitted instruction
    // stream (Checkpoint W2C) - this function only serializes that
    // resolution, it never recomputes or correlates an anchor to an event
    // again. Mirrors `resolved_borrow_iter` immediately above, as a second,
    // independent iterator - never the same one, never conflated.
    let mut resolved_write_iter = resolved_write_execution.iter();
    for event in ownership_events {
        out.push(match event.kind {
            OwnershipPathEventKind::Borrow => OWNERSHIP_EVENT_KIND_BORROW,
            OwnershipPathEventKind::Write => OWNERSHIP_EVENT_KIND_WRITE,
        });
        if chosen_header_rev >= SEMCODE_OWNERSHIP_ANCHOR_MIN_REVISION {
            match event.kind {
                OwnershipPathEventKind::Borrow => {
                    let resolved = resolved_borrow_iter.next().ok_or_else(|| IrError {
                        message: "fewer resolved Borrow activations than Borrow events".to_string(),
                    })?;
                    match resolved {
                        BorrowActivationResolved::FrameEntry => {
                            out.push(ACTIVATION_MODE_FRAME_ENTRY);
                        }
                        BorrowActivationResolved::StoreVarSite(anchor) => {
                            out.push(ACTIVATION_MODE_STORE_VAR_SITE);
                            write_u32_le(out, anchor.0);
                        }
                    }
                }
                OwnershipPathEventKind::Write => {
                    let resolved = resolved_write_iter.next().ok_or_else(|| IrError {
                        message: "fewer resolved Write executions than Write events".to_string(),
                    })?;
                    match resolved {
                        WriteExecutionResolved::StoreVarSite(anchor) => {
                            out.push(WRITE_EXECUTION_MODE_STORE_VAR_SITE);
                            write_u32_le(out, anchor.0);
                        }
                        WriteExecutionResolved::MakeRecordSite(anchor) => {
                            out.push(WRITE_EXECUTION_MODE_MAKE_RECORD_SITE);
                            write_u32_le(out, anchor.0);
                        }
                    }
                }
            }
        }
        // #1725 (FA-04-019): resolve the lowered-local key against this
        // function's own string table - the same one LoadVar/StoreVar
        // operands for this exact binding are interned into - instead of
        // writing a raw frontend SymbolId the VM has no way to correctly
        // interpret. Fails closed (`StringInterner::lookup`) rather than
        // guessing: every root reaching this point was produced by
        // `LoweredLocalEnv::resolve`, so a lookup miss here means the
        // events walk visited a binding no StoreVar/LoadVar ever recorded -
        // a producer bug, not a case to paper over.
        write_u32_le(out, u32::from(interner.lookup(&event.path.root)?));
        write_u16_le(
            out,
            u16::try_from(event.path.components.len()).map_err(|_| IrError {
                message: "ownership path is too deep".to_string(),
            })?,
        );
        for component in &event.path.components {
            match component {
                PathComponent::TupleIndex(index) => {
                    out.push(OWNERSHIP_PATH_COMPONENT_TUPLE_INDEX);
                    write_u16_le(out, *index);
                }
                PathComponent::SequenceIndexStatic(index) => {
                    out.push(OWNERSHIP_PATH_COMPONENT_SEQUENCE_INDEX);
                    write_u32_le(out, *index);
                }
                PathComponent::Field(name) => {
                    out.push(OWNERSHIP_PATH_COMPONENT_FIELD_SYMBOL);
                    write_u32_le(out, name.0);
                }
                PathComponent::AdtPayload { variant, index } => {
                    out.push(sm_format::semcode_format::OWNERSHIP_PATH_COMPONENT_ADT_PAYLOAD);
                    write_u32_le(out, variant.0);
                    write_u16_le(out, *index);
                }
            }
        }
    }
    Ok(())
}

fn is_numeric_literal_like_expr(expr_id: ExprId, arena: &AstArena) -> bool {
    match arena.expr(expr_id) {
        Expr::NumericLiteral(_) => true,
        Expr::Unary(UnaryOp::Pos | UnaryOp::Neg, inner) => {
            is_numeric_literal_like_expr(*inner, arena)
        }
        _ => false,
    }
}

/// #2120: `true` iff `expr_id` is a literal-only aggregate operand - a quad,
/// bool, text or numeric literal (optionally under unary `+`/`-`), or a
/// record/sequence literal whose operands are all literal-only themselves.
///
/// Lowering such an operand emits only constant loads (plus the constant unary
/// fold of a signed numeric literal) and nested `MakeRecord`/`MakeSequence`:
/// no call, effect, control flow, local binding, closure or ownership event.
/// Every register it allocates is therefore read only by instructions inside
/// the operand itself and, for the operand's own result register, by the
/// enclosing aggregate instruction. That is the precondition under which
/// `lower_expr_with_expected` reclaims those registers once the enclosing
/// aggregate has been formed (see the `RecordLiteral`/`SequenceLiteral` arms).
fn is_literal_only_aggregate_operand(expr_id: ExprId, arena: &AstArena) -> bool {
    match arena.expr(expr_id) {
        Expr::QuadLiteral(_) | Expr::BoolLiteral(_) | Expr::TextLiteral(_) => true,
        Expr::RecordLiteral(record_literal) => record_literal
            .fields
            .iter()
            .all(|field| is_literal_only_aggregate_operand(field.value, arena)),
        Expr::SequenceLiteral(sequence) => sequence
            .items
            .iter()
            .all(|item| is_literal_only_aggregate_operand(*item, arena)),
        _ => is_numeric_literal_like_expr(expr_id, arena),
    }
}

fn erased_expected(expected: Option<&Type>) -> Option<Type> {
    expected.map(Type::erase_units)
}

fn lift_lowered_type(
    expected: Option<&Type>,
    actual: &Type,
    expr_id: ExprId,
    arena: &AstArena,
) -> Type {
    match expected {
        Some(expected_ty)
            if matches!(expected_ty.measured_parts(), Some((base, _)) if base == actual)
                && is_numeric_literal_like_expr(expr_id, arena) =>
        {
            expected_ty.clone()
        }
        _ => actual.clone(),
    }
}

#[derive(Debug, Default)]
struct StringInterner {
    ids: HashMap<String, u16>,
    by_id: Vec<String>,
}

impl StringInterner {
    fn new() -> Self {
        Self::default()
    }

    fn id(&mut self, s: &str) -> Result<u16, IrError> {
        if let Some(id) = self.ids.get(s) {
            return Ok(*id);
        }
        let id = u16::try_from(self.by_id.len()).map_err(|_| IrError {
            message: "string table overflow".to_string(),
        })?;
        self.ids.insert(s.to_string(), id);
        self.by_id.push(s.to_string());
        Ok(id)
    }

    fn lookup(&self, s: &str) -> Result<u16, IrError> {
        self.ids.get(s).copied().ok_or_else(|| IrError {
            message: format!("string '{}' not interned", s),
        })
    }

    fn emit_table(&self, out: &mut Vec<u8>) -> Result<(), IrError> {
        // #1728: the decoder's per-function string-table maxima.
        use sm_format::semcode_decode::{MAX_STRINGS_PER_FUNCTION, MAX_STRING_LEN};
        if self.by_id.len() > MAX_STRINGS_PER_FUNCTION {
            return Err(IrError {
                message: format!(
                    "SemCode producer limit: {} strings in one function exceed the format maximum of {}",
                    self.by_id.len(),
                    MAX_STRINGS_PER_FUNCTION
                ),
            });
        }
        if let Some(s) = self.by_id.iter().find(|s| s.len() > MAX_STRING_LEN) {
            return Err(IrError {
                message: format!(
                    "SemCode producer limit: a string of {} bytes exceeds the format maximum of {}",
                    s.len(),
                    MAX_STRING_LEN
                ),
            });
        }
        write_u16_le(
            out,
            u16::try_from(self.by_id.len()).map_err(|_| IrError {
                message: "string table too large".to_string(),
            })?,
        );
        for s in &self.by_id {
            let b = s.as_bytes();
            write_u16_le(
                out,
                u16::try_from(b.len()).map_err(|_| IrError {
                    message: "string too long".to_string(),
                })?,
            );
            out.extend_from_slice(b);
        }
        Ok(())
    }
}

/// FA-04-007 / #1713: an injective, deterministic encoding of a closure's
/// parent function identity. Each `::`-separated segment is length-prefixed
/// (`<len>s<segment>`), so `__impl::A::B_C::D` and `__impl::A_B::C::D` can
/// never encode to the same text (unlike `replace("::", "_")`).
fn injective_parent_segment(parent: &str) -> String {
    let mut out = String::new();
    for segment in parent.split("::") {
        out.push_str(&segment.len().to_string());
        out.push('s');
        out.push_str(segment);
    }
    out
}

fn next_closure_function_name(closure_state: &mut ClosureLoweringState) -> String {
    let id = closure_state.next_closure_id;
    closure_state.next_closure_id += 1;
    format!(
        "__closure_{}_{}",
        injective_parent_segment(&closure_state.parent_fn_name),
        id
    )
}

fn lower_closure_literal_expr(
    closure: &ClosureLiteral,
    arena: &AstArena,
    next: &mut u16,
    out: &mut Vec<IrInstr>,
    env: &ScopeEnv,
    fn_table: &FnTable,
    record_table: &RecordTable,
    adt_table: &AdtTable,
    expected: Option<&Type>,
    closure_state: &mut ClosureLoweringState,
    lowered_locals: &mut LoweredLocalEnv,
) -> Result<(u16, Type), FrontendError> {
    let Some(Type::Closure(expected_closure)) = expected else {
        return Err(FrontendError {
            detail: None,
            pos: 0,
            message:
                "canonical lowering for first-class closures requires contextual Closure(T -> U) type in M8.4 Wave 3"
                    .to_string(),
        });
    };
    if expected_closure.family != ClosureValueFamily::UnaryDirect
        || expected_closure.capture != ClosureCapturePolicy::Immutable
    {
        return Err(FrontendError {
            detail: None,
            pos: 0,
            message:
                "canonical lowering currently admits only the UnaryDirect immutable closure family in M8.4 Wave 3"
                    .to_string(),
        });
    }

    // SEP-EVO-W1-A / GAP-01: declared captures first (parser order), then the
    // implicit callee captures; this one list fixes the lifted register layout,
    // the helper signature and the MakeClosure capture operands alike.
    let all_captures: Vec<SymbolId> = closure
        .captures
        .iter()
        .copied()
        .chain(implicit_closure_callee_captures(
            closure, arena, env, fn_table,
        )?)
        .collect();
    let helper_name = next_closure_function_name(closure_state);
    let mut lifted_env = ScopeEnv::new();
    let mut lifted_instrs = Vec::new();
    let mut local_next = u16::try_from(all_captures.len() + 1).map_err(|_| FrontendError {
        detail: None,
        pos: 0,
        message: "closure parameter/capture count exceeds register space".to_string(),
    })?;
    let mut local_loop_stack = Vec::new();
    // #1709: the lifted helper is a new `IrFunction`, hence a new
    // function-owned ownership-event sink (§25/§26) - it must NOT share the
    // parent's `ownership_events` sink (that would leak the closure body's
    // own Borrow/Write events into the parent frame's event stream, which
    // later has to line up with the parent's own instruction/frame
    // boundaries) and must NOT be discarded as `Vec::new()` at construction
    // (that was the original #1709 defect for this call site).
    let mut lifted_ownership_events: Vec<OwnershipPathEvent> = Vec::new();
    // #1724 (FA-04-018): same reasoning as `lifted_ownership_events` above,
    // for lexical binding identity instead of ownership events - the
    // lifted helper is a new `IrFunction`, hence its own fresh runtime-local
    // namespace. A capture's parent-side key and its child-side key are
    // deliberately different authorities/values (§11): the child must not
    // resolve captures against the parent's frame.
    let mut lifted_lowered_locals = LoweredLocalEnv::new();
    // #1773 (FA-09-005): the lifted helper's real invocation convention is
    // captures first (r0..captures.len()-1), then the closure's own param
    // (r{captures.len()}) - built here from the exact same `capture_ty`/
    // `expected_closure.param` this function already uses to bind those
    // registers below, so the signature can never drift from the actual
    // register layout.
    let mut lifted_signature_param_types = Vec::with_capacity(all_captures.len() + 1);

    for (index, capture) in all_captures.iter().enumerate() {
        let capture_ty = env.get(*capture).ok_or(FrontendError {
            detail: None,
            pos: 0,
            message: format!(
                "unknown captured value '{}' during closure lowering",
                resolve_symbol_name(arena, *capture)?
            ),
        })?;
        lifted_signature_param_types.push(capture_ty.clone());
        if env.is_const(*capture)? {
            lifted_env.insert_const(*capture, capture_ty.clone());
        } else {
            lifted_env.insert(*capture, capture_ty.clone());
        }
        lifted_instrs.push(IrInstr::StoreVar {
            name: lifted_lowered_locals.bind(arena, *capture)?,
            src: u16::try_from(index).map_err(|_| FrontendError {
                detail: None,
                pos: 0,
                message: "closure capture index exceeds v0 limit".to_string(),
            })?,
            activation_site: None,
            write_site: None,
        });
    }

    let param_reg = u16::try_from(all_captures.len()).map_err(|_| FrontendError {
        detail: None,
        pos: 0,
        message: "closure parameter index exceeds v0 limit".to_string(),
    })?;
    lifted_signature_param_types.push(expected_closure.param.as_ref().clone());
    lifted_env.insert(closure.param, expected_closure.param.as_ref().clone());
    lifted_instrs.push(IrInstr::StoreVar {
        name: lifted_lowered_locals.bind(arena, closure.param)?,
        src: param_reg,
        activation_site: None,
        write_site: None,
    });

    // #1709 corrective: `append_record_update_write_events_from_expr`
    // treats `Expr::Closure` as a deliberate leaf, so no enclosing
    // statement-level scan ever reaches into a closure body - the body is
    // its own function's root, and needs its own root-level prescan the
    // same way a top-level `lower_stmt` arm prescans its own statement's
    // expression before lowering it. Writes into the child's own sink, not
    // the parent's - the closure body is a new function boundary.
    // #2057: names resolve in the child's own environment (its captures
    // and parameter, bound above), never the parent's (#1724 §11).
    append_record_update_write_events_from_expr(
        closure.body,
        arena,
        &mut lifted_ownership_events,
        &lifted_lowered_locals,
    )?;
    // Each lifted body owns its allocator. Synthetic names are stable across
    // both passes because reclaiming literal operands does not visit closures.
    let reclaim_helper = closure_state.reclaim_lifted.contains(&helper_name);
    let reclaim_parent = std::mem::replace(
        &mut closure_state.reclaim_literal_aggregate_registers,
        reclaim_helper,
    );
    // A left literal held by the parent is not live in the lifted body.
    let held_parent = std::mem::take(&mut closure_state.held_left_literals);
    let peak_parent = std::mem::replace(&mut closure_state.register_peak, 0);
    let spill_names_parent = std::mem::take(&mut closure_state.spill_used_names);
    let helper_slot_names = closure_state
        .spill_slot_candidates
        .get(&helper_name)
        .cloned()
        .unwrap_or_default();
    let slot_names_parent =
        std::mem::replace(&mut closure_state.spill_slot_names, helper_slot_names);
    let body = lower_expr_with_expected(
        closure.body,
        arena,
        &mut local_next,
        &mut lifted_instrs,
        &lifted_env,
        &mut local_loop_stack,
        fn_table,
        record_table,
        adt_table,
        Some(expected_closure.ret.as_ref().clone()),
        expected_closure.ret.as_ref().clone(),
        closure_state,
        &mut lifted_ownership_events,
        &mut lifted_lowered_locals,
    );
    closure_state.reclaim_literal_aggregate_registers = reclaim_parent;
    closure_state.held_left_literals = held_parent;
    let lifted_peak = closure_state.register_peak.max(local_next);
    closure_state.register_peak = peak_parent;
    closure_state.spill_used_names = spill_names_parent;
    closure_state.spill_slot_names = slot_names_parent;
    let (body_reg, body_ty) = body?;
    if body_ty != expected_closure.ret.as_ref().clone() {
        return Err(FrontendError {
            detail: None,
            pos: 0,
            message: format!(
                "lifted closure body type mismatch during lowering: expected {:?}, got {:?}",
                expected_closure.ret, body_ty
            ),
        });
    }
    lifted_instrs.push(IrInstr::Ret {
        src: Some(body_reg),
    });
    closure_state.lifted_funcs.push(PendingLiftedFunc {
        name: helper_name.clone(),
        allocated: local_next,
        peak: lifted_peak,
        instrs: lifted_instrs,
        ownership_events: lifted_ownership_events,
        param_types: lifted_signature_param_types,
    });

    let mut capture_regs = Vec::with_capacity(all_captures.len());
    for capture in &all_captures {
        let capture_reg = alloc(next)?;
        out.push(IrInstr::LoadVar {
            dst: capture_reg,
            name: lowered_locals.resolve(arena, *capture)?,
        });
        capture_regs.push(capture_reg);
    }
    let dst = alloc(next)?;
    out.push(IrInstr::MakeClosure {
        dst,
        name: helper_name,
        captures: capture_regs,
    });
    Ok((dst, Type::Closure(expected_closure.clone())))
}

/// SEP-EVO-W1-A / GAP-01: names the closure-literal lowering intercepts as
/// intrinsics before it consults the environment (see the `Expr::Call` arm of
/// `lower_expr_with_expected`). A callee with one of these names never
/// resolves to a captured closure, so it is never captured implicitly.
const CLOSURE_CALLEE_INTRINSIC_NAMES: &[&str] = &[
    "len",
    "is_empty",
    "push",
    "prepend",
    "contains",
    "pop",
    "map_len",
    "map_keys",
    "map_remove",
    "map_empty",
    "map_contains",
    "map_get",
    "map_set",
    "print",
    "to_text",
    "qtruth_and",
    "qtruth_or",
    "qtruth_not",
    "qtruth_impl",
    "random_seed",
    "random_next_i32",
];

/// SEP-EVO-W1-A / GAP-01: the parser's capture collector records free
/// `Expr::Var` names only, so a closure literal whose body *calls* an outer
/// closure binding (`x => f(g(x))`) carried no capture for `f`/`g`. Type
/// checking resolves such callees against the enclosing scope and admits the
/// program, while the lifted helper could not resolve them ("unknown function").
///
/// This returns the additional, implicit captures for exactly the callees that
/// the call lowering would otherwise reject: free in the closure body, not a
/// top-level function, not a builtin signature or lowering intrinsic, and bound
/// in the enclosing scope to a `Closure` value. Programs that already lower are
/// therefore unaffected (no extra capture, identical SemCode). Order is the
/// first-occurrence order of the callee in a deterministic pre-order walk.
/// Names bound anywhere inside the body (let/const/tuple bindings and the
/// closure parameter) are conservatively never captured.
fn implicit_closure_callee_captures(
    closure: &ClosureLiteral,
    arena: &AstArena,
    env: &ScopeEnv,
    fn_table: &FnTable,
) -> Result<Vec<SymbolId>, FrontendError> {
    let mut bound = vec![closure.param];
    let mut callees = Vec::new();
    collect_closure_body_callees(closure.body, arena, &mut bound, &mut callees);
    let mut implicit = Vec::new();
    for name in callees {
        if closure.captures.contains(&name) || bound.contains(&name) || implicit.contains(&name) {
            continue;
        }
        if fn_table.contains_key(&name) {
            continue;
        }
        let text = resolve_symbol_name(arena, name)?;
        if CLOSURE_CALLEE_INTRINSIC_NAMES.contains(&text) || builtin_sig(text).is_some() {
            continue;
        }
        if matches!(env.get(name), Some(Type::Closure(_))) {
            implicit.push(name);
        }
    }
    Ok(implicit)
}

fn collect_closure_body_callees(
    expr_id: ExprId,
    arena: &AstArena,
    bound: &mut Vec<SymbolId>,
    callees: &mut Vec<SymbolId>,
) {
    match arena.expr(expr_id) {
        Expr::QuadLiteral(_)
        | Expr::BoolLiteral(_)
        | Expr::TextLiteral(_)
        | Expr::NumericLiteral(_)
        | Expr::Var(_)
        // Nested closure literals, if-let and loop expressions are rejected in
        // closure bodies by the parser; they contribute no callee here.
        | Expr::Closure(_)
        | Expr::IfLet(_)
        | Expr::Loop(_) => {}
        Expr::Range(range_expr) => {
            collect_closure_body_callees(range_expr.start, arena, bound, callees);
            collect_closure_body_callees(range_expr.end, arena, bound, callees);
        }
        Expr::Tuple(items) => {
            for item in items {
                collect_closure_body_callees(*item, arena, bound, callees);
            }
        }
        Expr::SequenceLiteral(sequence) => {
            for item in &sequence.items {
                collect_closure_body_callees(*item, arena, bound, callees);
            }
        }
        Expr::RecordLiteral(record) => {
            for field in &record.fields {
                collect_closure_body_callees(field.value, arena, bound, callees);
            }
        }
        Expr::AdtCtor(ctor) => {
            for item in &ctor.payload {
                collect_closure_body_callees(*item, arena, bound, callees);
            }
        }
        Expr::RecordField(field_expr) => {
            collect_closure_body_callees(field_expr.base, arena, bound, callees);
        }
        Expr::SequenceIndex(index_expr) => {
            collect_closure_body_callees(index_expr.base, arena, bound, callees);
            collect_closure_body_callees(index_expr.index, arena, bound, callees);
        }
        Expr::RecordUpdate(update_expr) => {
            collect_closure_body_callees(update_expr.base, arena, bound, callees);
            for field in &update_expr.fields {
                collect_closure_body_callees(field.value, arena, bound, callees);
            }
        }
        Expr::Call(name, args) => {
            if !callees.contains(name) {
                callees.push(*name);
            }
            for arg in args {
                collect_closure_body_callees(arg.value, arena, bound, callees);
            }
        }
        Expr::Unary(_, inner) => collect_closure_body_callees(*inner, arena, bound, callees),
        Expr::Binary(lhs, _, rhs) => {
            collect_closure_body_callees(*lhs, arena, bound, callees);
            collect_closure_body_callees(*rhs, arena, bound, callees);
        }
        Expr::Block(block) => collect_closure_block_callees(block, arena, bound, callees),
        Expr::If(if_expr) => {
            collect_closure_body_callees(if_expr.condition, arena, bound, callees);
            collect_closure_block_callees(&if_expr.then_block, arena, bound, callees);
            collect_closure_block_callees(&if_expr.else_block, arena, bound, callees);
        }
        Expr::Match(match_expr) => {
            collect_closure_body_callees(match_expr.scrutinee, arena, bound, callees);
            for arm in &match_expr.arms {
                if let Some(guard) = arm.guard {
                    collect_closure_body_callees(guard, arena, bound, callees);
                }
                collect_closure_block_callees(&arm.block, arena, bound, callees);
            }
            if let Some(default) = &match_expr.default {
                collect_closure_block_callees(default, arena, bound, callees);
            }
        }
    }
}

fn collect_closure_block_callees(
    block: &BlockExpr,
    arena: &AstArena,
    bound: &mut Vec<SymbolId>,
    callees: &mut Vec<SymbolId>,
) {
    for stmt_id in &block.statements {
        match arena.stmt(*stmt_id) {
            Stmt::Const { name, value, .. } | Stmt::Let { name, value, .. } => {
                collect_closure_body_callees(*value, arena, bound, callees);
                bound.push(*name);
            }
            Stmt::LetTuple { items, value, .. } => {
                collect_closure_body_callees(*value, arena, bound, callees);
                bound.extend(items.iter().filter_map(|item| match item {
                    TuplePatternItem::Bind { name, .. } => Some(*name),
                    _ => None,
                }));
            }
            Stmt::Discard { value, .. } => {
                collect_closure_body_callees(*value, arena, bound, callees)
            }
            Stmt::Expr(expr_id) => collect_closure_body_callees(*expr_id, arena, bound, callees),
            // Other statement forms are rejected in closure bodies by the parser.
            _ => {}
        }
    }
    collect_closure_body_callees(block.tail, arena, bound, callees);
}

/// SEP-EVO-W1-D / GAP-06: same classification as the checker's
/// `is_contextual_equality_operand`.
fn is_contextual_equality_operand(
    expr_id: ExprId,
    arena: &AstArena,
) -> Result<bool, FrontendError> {
    Ok(match arena.expr(expr_id) {
        Expr::SequenceLiteral(sequence) => sequence.items.is_empty(),
        Expr::AdtCtor(ctor) => {
            // Bound first, then compared: the builtin-registry scanner treats a
            // quoted literal compared directly against a resolved name as a
            // dispatched builtin call name.
            let family = resolve_symbol_name(arena, ctor.adt_name)?;
            let variant = resolve_symbol_name(arena, ctor.variant_name)?;
            ctor.payload.is_empty() && family == "Option" && variant == "None"
        }
        Expr::Call(name, args) => {
            args.is_empty() && resolve_symbol_name(arena, *name)? == "map_empty"
        }
        _ => false,
    })
}

fn lower_direct_closure_call_expr(
    name: SymbolId,
    args: &[CallArg],
    closure_ty: &ClosureType,
    arena: &AstArena,
    next: &mut u16,
    out: &mut Vec<IrInstr>,
    env: &ScopeEnv,
    loop_stack: &mut Vec<LoopLoweringFrame>,
    fn_table: &FnTable,
    record_table: &RecordTable,
    adt_table: &AdtTable,
    ret_ty: Type,
    closure_state: &mut ClosureLoweringState,
    ownership_events: &mut Vec<OwnershipPathEvent>,
    lowered_locals: &mut LoweredLocalEnv,
) -> Result<(u16, Type), FrontendError> {
    if closure_ty.family != ClosureValueFamily::UnaryDirect
        || closure_ty.capture != ClosureCapturePolicy::Immutable
    {
        return Err(FrontendError {
            detail: None,
            pos: 0,
            message:
                "direct invocation lowering currently admits only the UnaryDirect immutable closure family in M8.4 Wave 3"
                    .to_string(),
        });
    }
    let arity = match closure_ty.param.as_ref() {
        Type::Tuple(items) if args.len() > 1 => items.len(),
        _ => 1,
    };
    if args.len() != arity || args.iter().any(|arg| arg.name.is_some()) {
        return Err(FrontendError {
            detail: None,
            pos: 0,
            message:
                "direct invocation of first-class closure values requires one positional argument per closure parameter"
                    .to_string(),
        });
    }
    if closure_ty.ret.as_ref() == &Type::Unit {
        return Err(FrontendError {
            detail: None,
            pos: 0,
            message: format!(
                "unit-returning direct closure call '{}' cannot be used as expression value",
                resolve_symbol_name(arena, name)?
            ),
        });
    }

    let closure_reg = alloc(next)?;
    out.push(IrInstr::LoadVar {
        dst: closure_reg,
        name: lowered_locals.resolve(arena, name)?,
    });
    let (arg_reg, arg_ty) = lower_closure_argument(
        args,
        closure_ty,
        arena,
        next,
        out,
        env,
        loop_stack,
        fn_table,
        record_table,
        adt_table,
        ret_ty,
        closure_state,
        ownership_events,
        lowered_locals,
    )?;
    if arg_ty != closure_ty.param.as_ref().clone() {
        return Err(FrontendError {
            detail: None,
            pos: 0,
            message: format!(
                "closure argument for '{}' has type {:?}, expected {:?}",
                resolve_symbol_name(arena, name)?,
                arg_ty,
                closure_ty.param
            ),
        });
    }
    let dst = alloc(next)?;
    out.push(IrInstr::ClosureCall {
        dst: Some(dst),
        closure: closure_reg,
        arg: arg_reg,
    });
    Ok((dst, closure_ty.ret.as_ref().clone()))
}

/// SEP-W2: one argument is the closure parameter itself; several arguments of
/// a multi-parameter closure are packed into its tuple parameter (MAKE_TUPLE).
#[allow(clippy::too_many_arguments)]
fn lower_closure_argument(
    args: &[CallArg],
    closure_ty: &ClosureType,
    arena: &AstArena,
    next: &mut u16,
    out: &mut Vec<IrInstr>,
    env: &ScopeEnv,
    loop_stack: &mut Vec<LoopLoweringFrame>,
    fn_table: &FnTable,
    record_table: &RecordTable,
    adt_table: &AdtTable,
    ret_ty: Type,
    closure_state: &mut ClosureLoweringState,
    ownership_events: &mut Vec<OwnershipPathEvent>,
    lowered_locals: &mut LoweredLocalEnv,
) -> Result<(u16, Type), FrontendError> {
    let expected: Vec<Type> = match closure_ty.param.as_ref() {
        Type::Tuple(items) if args.len() > 1 => items.clone(),
        param => vec![param.clone()],
    };
    let mut regs = Vec::with_capacity(args.len());
    let mut types = Vec::with_capacity(args.len());
    for (arg, item) in args.iter().zip(&expected) {
        let (reg, ty) = lower_expr_with_expected(
            arg.value,
            arena,
            next,
            out,
            env,
            loop_stack,
            fn_table,
            record_table,
            adt_table,
            Some(item.clone()),
            ret_ty.clone(),
            closure_state,
            ownership_events,
            lowered_locals,
        )?;
        regs.push(reg);
        types.push(ty);
    }
    if regs.len() == 1 {
        return Ok((regs[0], types.pop().expect("one argument")));
    }
    let dst = alloc(next)?;
    out.push(IrInstr::MakeTuple { dst, items: regs });
    Ok((dst, Type::Tuple(types)))
}

fn lower_direct_closure_call_stmt(
    name: SymbolId,
    args: &[CallArg],
    closure_ty: &ClosureType,
    arena: &AstArena,
    next: &mut u16,
    out: &mut Vec<IrInstr>,
    env: &ScopeEnv,
    loop_stack: &mut Vec<LoopLoweringFrame>,
    fn_table: &FnTable,
    record_table: &RecordTable,
    adt_table: &AdtTable,
    ret_ty: Type,
    closure_state: &mut ClosureLoweringState,
    ownership_events: &mut Vec<OwnershipPathEvent>,
    lowered_locals: &mut LoweredLocalEnv,
) -> Result<(), FrontendError> {
    if closure_ty.family != ClosureValueFamily::UnaryDirect
        || closure_ty.capture != ClosureCapturePolicy::Immutable
    {
        return Err(FrontendError {
            detail: None,
            pos: 0,
            message:
                "direct invocation lowering currently admits only the UnaryDirect immutable closure family in M8.4 Wave 3"
                    .to_string(),
        });
    }
    let arity = match closure_ty.param.as_ref() {
        Type::Tuple(items) if args.len() > 1 => items.len(),
        _ => 1,
    };
    if args.len() != arity || args.iter().any(|arg| arg.name.is_some()) {
        return Err(FrontendError {
            detail: None,
            pos: 0,
            message:
                "direct invocation of first-class closure values requires one positional argument per closure parameter"
                    .to_string(),
        });
    }
    let closure_reg = alloc(next)?;
    out.push(IrInstr::LoadVar {
        dst: closure_reg,
        name: lowered_locals.resolve(arena, name)?,
    });
    let (arg_reg, arg_ty) = lower_closure_argument(
        args,
        closure_ty,
        arena,
        next,
        out,
        env,
        loop_stack,
        fn_table,
        record_table,
        adt_table,
        ret_ty,
        closure_state,
        ownership_events,
        lowered_locals,
    )?;
    if arg_ty != closure_ty.param.as_ref().clone() {
        return Err(FrontendError {
            detail: None,
            pos: 0,
            message: format!(
                "closure argument for '{}' has type {:?}, expected {:?}",
                resolve_symbol_name(arena, name)?,
                arg_ty,
                closure_ty.param
            ),
        });
    }
    let dst = if closure_ty.ret.as_ref() == &Type::Unit {
        None
    } else {
        Some(alloc(next)?)
    };
    out.push(IrInstr::ClosureCall {
        dst,
        closure: closure_reg,
        arg: arg_reg,
    });
    Ok(())
}

fn lower_expr(
    expr_id: ExprId,
    arena: &AstArena,
    next: &mut u16,
    out: &mut Vec<IrInstr>,
    env: &ScopeEnv,
    loop_stack: &mut Vec<LoopLoweringFrame>,
    fn_table: &FnTable,
    record_table: &RecordTable,
    adt_table: &AdtTable,
    ret_ty: Type,
    closure_state: &mut ClosureLoweringState,
    ownership_events: &mut Vec<OwnershipPathEvent>,
    lowered_locals: &mut LoweredLocalEnv,
) -> Result<(u16, Type), FrontendError> {
    lower_expr_with_expected(
        expr_id,
        arena,
        next,
        out,
        env,
        loop_stack,
        fn_table,
        record_table,
        adt_table,
        None,
        ret_ty,
        closure_state,
        ownership_events,
        lowered_locals,
    )
}

fn lower_expr_with_expected(
    expr_id: ExprId,
    arena: &AstArena,
    next: &mut u16,
    out: &mut Vec<IrInstr>,
    env: &ScopeEnv,
    loop_stack: &mut Vec<LoopLoweringFrame>,
    fn_table: &FnTable,
    record_table: &RecordTable,
    adt_table: &AdtTable,
    expected: Option<Type>,
    ret_ty: Type,
    closure_state: &mut ClosureLoweringState,
    ownership_events: &mut Vec<OwnershipPathEvent>,
    lowered_locals: &mut LoweredLocalEnv,
) -> Result<(u16, Type), FrontendError> {
    // SEP-W4: suffixed wide literals, and unsuffixed ones the checker typed
    // from an expected integer family, load through `$int_const`.
    if let Some((suffix, value)) = int_literal_value(expr_id, arena) {
        let kind = match (suffix, expected.as_ref()) {
            (Some(kind), _) => Some(kind),
            (None, Some(Type::Int(kind))) => Some(*kind),
            _ => None,
        };
        if let Some(kind) = kind {
            return emit_int_const(kind, value, next, out);
        }
    }
    match arena.expr(expr_id) {
        Expr::QuadLiteral(v) => {
            let r = alloc(next)?;
            out.push(IrInstr::LoadQ { dst: r, val: *v });
            Ok((r, Type::Quad))
        }
        Expr::BoolLiteral(v) => {
            let r = alloc(next)?;
            out.push(IrInstr::LoadBool { dst: r, val: *v });
            Ok((r, Type::Bool))
        }
        Expr::TextLiteral(lit) => {
            let r = alloc(next)?;
            out.push(IrInstr::LoadText {
                dst: r,
                val: lit.spelling.clone(),
            });
            Ok((r, Type::Text))
        }
        Expr::SequenceLiteral(sequence) => {
            let expected_item_ty = match expected.as_ref() {
                Some(Type::Sequence(sequence_ty)) => Some(sequence_ty.item.as_ref().clone()),
                _ => None,
            };
            if sequence.items.is_empty() && expected_item_ty.is_none() {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message:
                        "empty ordered sequence literal currently requires contextual Sequence(type) in M8.3 Wave 2"
                            .to_string(),
                });
            }
            // #2120: only when re-lowering a function that exceeded
            // `VERIFIED_LOCAL_REGISTER_BUDGET`: for a literal-only sequence the
            // destination is reserved before the items and every register above
            // it is reclaimed once `MakeSequence` has consumed the items (see
            // `is_literal_only_aggregate_operand`). The emitted instructions and
            // their order are unchanged; only register identities differ.
            let literal_only = closure_state.reclaim_literal_aggregate_registers
                && sequence
                    .items
                    .iter()
                    .all(|item| is_literal_only_aggregate_operand(*item, arena));
            // #2136: see `ClosureLoweringState::held_left_literals`.
            let in_place = literal_only
                && !closure_state.held_left_literals.is_empty()
                && !sequence.items.is_empty();
            let reserved_dst = if literal_only && !in_place {
                Some(alloc(next)?)
            } else {
                None
            };
            let reclaim_from = *next;
            let held_outer = if in_place {
                std::mem::take(&mut closure_state.held_left_literals)
            } else {
                Vec::new()
            };
            let mut item_regs = Vec::with_capacity(sequence.items.len());
            let mut item_ty = expected_item_ty;
            // Share only as many registers as the literals held here beyond
            // the one the in-place destination absorbs, so every other operand
            // keeps its own register as before.
            let budget_outer = closure_state.share_budget;
            if in_place && closure_state.share_aggregate_constants {
                closure_state.share_budget = held_outer.len().saturating_sub(1);
            }
            let mut shared_constants = BTreeMap::new();
            for item in &sequence.items {
                let item_start = out.len();
                let (reg, actual_ty) = lower_expr_with_expected(
                    *item,
                    arena,
                    next,
                    out,
                    env,
                    loop_stack,
                    fn_table,
                    record_table,
                    adt_table,
                    item_ty.clone(),
                    ret_ty.clone(),
                    closure_state,
                    ownership_events,
                    lowered_locals,
                )?;
                if let Some(expected_item_ty) = item_ty.as_ref() {
                    if *expected_item_ty != actual_ty {
                        return Err(FrontendError {
                            detail: None,
                            pos: 0,
                            message: format!(
                                "ordered sequence literal item type mismatch during lowering: expected {:?}, got {:?}",
                                expected_item_ty, actual_ty
                            ),
                        });
                    }
                } else {
                    item_ty = Some(actual_ty.clone());
                }
                let reg = if literal_only {
                    share_constant_operand(
                        out,
                        item_start,
                        reg,
                        next,
                        &mut shared_constants,
                        &mut closure_state.share_budget,
                    )
                } else {
                    reg
                };
                item_regs.push(reg);
            }
            if in_place {
                closure_state.share_budget = budget_outer;
            }
            if in_place {
                closure_state.held_left_literals = held_outer;
            }
            let item_ty = item_ty.ok_or(FrontendError {
                detail: None,
                pos: 0,
                message: "ordered sequence literal lowering requires at least one item or contextual Sequence(type)".to_string(),
            })?;
            let dst = match reserved_dst {
                Some(dst) => dst,
                None if in_place => reclaim_from,
                None => alloc(next)?,
            };
            debug_assert_aggregate_dst(dst, &item_regs, in_place);
            out.push(IrInstr::MakeSequence {
                dst,
                items: item_regs,
            });
            closure_state.register_peak = closure_state.register_peak.max(*next);
            if reserved_dst.is_some() {
                *next = reclaim_from;
                release_reclaimed_shares(closure_state, budget_outer, dst, reclaim_from);
            } else if in_place {
                *next = reclaim_from + 1;
            }
            Ok((
                dst,
                Type::Sequence(SequenceType {
                    family: SequenceCollectionFamily::OrderedSequence,
                    item: Box::new(item_ty),
                }),
            ))
        }
        Expr::Closure(closure) => lower_closure_literal_expr(
            closure,
            arena,
            next,
            out,
            env,
            fn_table,
            record_table,
            adt_table,
            expected.as_ref(),
            closure_state,
            lowered_locals,
        ),
        Expr::Range(range_expr) => {
            let (start_reg, start_ty) = lower_expr_with_expected(
                range_expr.start,
                arena,
                next,
                out,
                env,
                loop_stack,
                fn_table,
                record_table,
                adt_table,
                Some(Type::I32),
                ret_ty.clone(),
                closure_state,
                ownership_events,
                lowered_locals,
            )?;
            if start_ty != Type::I32 {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message: format!(
                        "range literal currently requires i32 bounds, got {:?}",
                        start_ty
                    ),
                });
            }
            let (end_reg, end_ty) = lower_expr_with_expected(
                range_expr.end,
                arena,
                next,
                out,
                env,
                loop_stack,
                fn_table,
                record_table,
                adt_table,
                Some(Type::I32),
                ret_ty,
                closure_state,
                ownership_events,
                lowered_locals,
            )?;
            if end_ty != Type::I32 {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message: format!(
                        "range literal currently requires i32 bounds, got {:?}",
                        end_ty
                    ),
                });
            }
            let inclusive_reg = alloc(next)?;
            out.push(IrInstr::LoadBool {
                dst: inclusive_reg,
                val: range_expr.inclusive,
            });
            let dst = alloc(next)?;
            out.push(IrInstr::MakeTuple {
                dst,
                items: vec![start_reg, end_reg, inclusive_reg],
            });
            Ok((dst, Type::RangeI32))
        }
        Expr::Tuple(items) => {
            let expected_items = match expected.as_ref() {
                Some(Type::Tuple(types)) => Some(types),
                _ => None,
            };
            if let Some(types) = expected_items {
                if types.len() != items.len() {
                    return Err(FrontendError {
                        detail: None,
                        pos: 0,
                        message: format!(
                            "tuple arity mismatch in lowering: expected {}, got {}",
                            types.len(),
                            items.len()
                        ),
                    });
                }
            }
            let mut regs = Vec::with_capacity(items.len());
            let mut tys = Vec::with_capacity(items.len());
            for (index, item) in items.iter().enumerate() {
                let item_expected = expected_items.and_then(|types| types.get(index)).cloned();
                let (reg, ty) = lower_expr_with_expected(
                    *item,
                    arena,
                    next,
                    out,
                    env,
                    loop_stack,
                    fn_table,
                    record_table,
                    adt_table,
                    item_expected,
                    ret_ty.clone(),
                    closure_state,
                    ownership_events,
                    lowered_locals,
                )?;
                regs.push(reg);
                tys.push(ty);
            }
            let dst = alloc(next)?;
            out.push(IrInstr::MakeTuple { dst, items: regs });
            Ok((dst, Type::Tuple(tys)))
        }
        Expr::RecordLiteral(record_literal) => {
            // SEP-W4: a literal of a generic template builds the instance
            // the checker resolved for it.
            let literal_name = match closure_state.generics.nominal_type(expr_id) {
                Some(Type::Record(instance)) => instance,
                _ => record_literal.name,
            };
            let record = record_table.get(&literal_name).ok_or(FrontendError {
                detail: None,
                pos: 0,
                message: format!(
                    "unknown record type '{}' in record literal lowering",
                    resolve_symbol_name(arena, literal_name)?
                ),
            })?;
            // #2120: same reservation and reclamation as the literal-only
            // `SequenceLiteral` arm above.
            let literal_only = closure_state.reclaim_literal_aggregate_registers
                && record_literal
                    .fields
                    .iter()
                    .all(|field| is_literal_only_aggregate_operand(field.value, arena));
            // #2136: see `ClosureLoweringState::held_left_literals`.
            let in_place = literal_only
                && !closure_state.held_left_literals.is_empty()
                && !record_literal.fields.is_empty();
            let reserved_dst = if literal_only && !in_place {
                Some(alloc(next)?)
            } else {
                None
            };
            let reclaim_from = *next;
            let held_outer = if in_place {
                std::mem::take(&mut closure_state.held_left_literals)
            } else {
                Vec::new()
            };
            let mut lowered_fields = HashMap::new();
            let budget_outer = closure_state.share_budget;
            if in_place && closure_state.share_aggregate_constants {
                closure_state.share_budget = held_outer.len().saturating_sub(1);
            }
            let mut shared_constants = BTreeMap::new();
            for field in &record_literal.fields {
                let field_start = out.len();
                let expected_field_ty = record
                    .fields
                    .iter()
                    .find(|decl_field| decl_field.name == field.name)
                    .map(|decl_field| decl_field.ty.clone())
                    .ok_or(FrontendError {
                        detail: None,
                        pos: 0,
                        message: format!(
                            "record literal '{}' has no field named '{}' during lowering",
                            resolve_symbol_name(arena, record_literal.name)?,
                            resolve_symbol_name(arena, field.name)?
                        ),
                    })?;
                let (reg, _) = lower_expr_with_expected(
                    field.value,
                    arena,
                    next,
                    out,
                    env,
                    loop_stack,
                    fn_table,
                    record_table,
                    adt_table,
                    Some(expected_field_ty),
                    ret_ty.clone(),
                    closure_state,
                    ownership_events,
                    lowered_locals,
                )?;
                let reg = if literal_only {
                    share_constant_operand(
                        out,
                        field_start,
                        reg,
                        next,
                        &mut shared_constants,
                        &mut closure_state.share_budget,
                    )
                } else {
                    reg
                };
                lowered_fields.insert(field.name, reg);
            }
            if in_place {
                closure_state.share_budget = budget_outer;
            }
            if in_place {
                closure_state.held_left_literals = held_outer;
            }
            let mut ordered_regs = Vec::with_capacity(record.fields.len());
            for decl_field in &record.fields {
                let reg = lowered_fields
                    .get(&decl_field.name)
                    .copied()
                    .ok_or(FrontendError {
                        detail: None,
                        pos: 0,
                        message: format!(
                            "record literal '{}' is missing field '{}' during lowering",
                            resolve_symbol_name(arena, record_literal.name)?,
                            resolve_symbol_name(arena, decl_field.name)?
                        ),
                    })?;
                ordered_regs.push(reg);
            }
            let dst = match reserved_dst {
                Some(dst) => dst,
                None if in_place => reclaim_from,
                None => alloc(next)?,
            };
            debug_assert_aggregate_dst(dst, &ordered_regs, in_place);
            out.push(IrInstr::MakeRecord {
                dst,
                name: resolve_symbol_name(arena, literal_name)?.to_string(),
                items: ordered_regs,
                write_site: None,
            });
            closure_state.register_peak = closure_state.register_peak.max(*next);
            if reserved_dst.is_some() {
                *next = reclaim_from;
                release_reclaimed_shares(closure_state, budget_outer, dst, reclaim_from);
            } else if in_place {
                *next = reclaim_from + 1;
            }
            Ok((dst, Type::Record(literal_name)))
        }
        Expr::RecordField(field_expr) => {
            let (src, base_ty) = lower_expr(
                field_expr.base,
                arena,
                next,
                out,
                env,
                loop_stack,
                fn_table,
                record_table,
                adt_table,
                ret_ty.clone(),
                closure_state,
                ownership_events,
                lowered_locals,
            )?;
            let Type::Record(record_name) = base_ty else {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message: format!(
                        "record field access lowering requires record base before '.{}', got {:?}",
                        resolve_symbol_name(arena, field_expr.field)?,
                        base_ty
                    ),
                });
            };
            let record = record_table.get(&record_name).ok_or(FrontendError {
                detail: None,
                pos: 0,
                message: format!(
                    "unknown record type '{}' in field access lowering",
                    resolve_symbol_name(arena, record_name)?
                ),
            })?;
            let (index, field) = record
                .fields
                .iter()
                .enumerate()
                .find(|(_, field)| field.name == field_expr.field)
                .ok_or(FrontendError {
                    detail: None,
                    pos: 0,
                    message: format!(
                        "record type '{}' has no field named '{}' during lowering",
                        resolve_symbol_name(arena, record_name)?,
                        resolve_symbol_name(arena, field_expr.field)?
                    ),
                })?;
            let dst = alloc(next)?;
            out.push(IrInstr::RecordGet {
                dst,
                src,
                record_name: resolve_symbol_name(arena, record_name)?.to_string(),
                index: u16::try_from(index).map_err(|_| FrontendError {
                    detail: None,
                    pos: 0,
                    message: "record field slot index exceeds v0 limit".to_string(),
                })?,
            });
            Ok((dst, field.ty.clone()))
        }
        Expr::SequenceIndex(index_expr) => {
            let (src, base_ty) = lower_expr(
                index_expr.base,
                arena,
                next,
                out,
                env,
                loop_stack,
                fn_table,
                record_table,
                adt_table,
                ret_ty.clone(),
                closure_state,
                ownership_events,
                lowered_locals,
            )?;
            let Type::Sequence(sequence_ty) = base_ty else {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message: format!(
                        "sequence indexing lowering requires Sequence(type) base before '[...]', got {:?}",
                        base_ty
                    ),
                });
            };
            let (index_reg, index_ty) = lower_expr_with_expected(
                index_expr.index,
                arena,
                next,
                out,
                env,
                loop_stack,
                fn_table,
                record_table,
                adt_table,
                Some(Type::I32),
                ret_ty,
                closure_state,
                ownership_events,
                lowered_locals,
            )?;
            if index_ty != Type::I32 {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message: format!(
                        "sequence indexing currently requires i32 index during lowering, got {:?}",
                        index_ty
                    ),
                });
            }
            let dst = alloc(next)?;
            out.push(IrInstr::SequenceGet {
                dst,
                src,
                index: index_reg,
            });
            Ok((dst, sequence_ty.item.as_ref().clone()))
        }
        Expr::RecordUpdate(update_expr) => {
            let (base_reg, base_ty) = lower_expr(
                update_expr.base,
                arena,
                next,
                out,
                env,
                loop_stack,
                fn_table,
                record_table,
                adt_table,
                ret_ty.clone(),
                closure_state,
                ownership_events,
                lowered_locals,
            )?;
            let Type::Record(record_name) = base_ty else {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message: format!(
                        "record copy-with lowering requires record base before 'with', got {:?}",
                        base_ty
                    ),
                });
            };
            let record = record_table.get(&record_name).ok_or(FrontendError {
                detail: None,
                pos: 0,
                message: format!(
                    "unknown record type '{}' in record copy-with lowering",
                    resolve_symbol_name(arena, record_name)?
                ),
            })?;
            if update_expr.fields.is_empty() {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message: "record copy-with requires at least one explicit override field"
                        .to_string(),
                });
            }
            let mut lowered_overrides = HashMap::new();
            for field in &update_expr.fields {
                let expected_field_ty = record
                    .fields
                    .iter()
                    .find(|decl_field| decl_field.name == field.name)
                    .map(|decl_field| decl_field.ty.clone())
                    .ok_or(FrontendError {
                        detail: None,
                        pos: 0,
                        message: format!(
                            "record copy-with '{}' has no field named '{}' during lowering",
                            resolve_symbol_name(arena, record_name)?,
                            resolve_symbol_name(arena, field.name)?
                        ),
                    })?;
                let (reg, _) = lower_expr_with_expected(
                    field.value,
                    arena,
                    next,
                    out,
                    env,
                    loop_stack,
                    fn_table,
                    record_table,
                    adt_table,
                    Some(expected_field_ty),
                    ret_ty.clone(),
                    closure_state,
                    ownership_events,
                    lowered_locals,
                )?;
                if lowered_overrides.insert(field.name, reg).is_some() {
                    return Err(FrontendError {
                        detail: None,
                        pos: 0,
                        message: format!(
                            "record copy-with '{}' cannot repeat field '{}' during lowering",
                            resolve_symbol_name(arena, record_name)?,
                            resolve_symbol_name(arena, field.name)?
                        ),
                    });
                }
            }
            let mut ordered_regs = Vec::with_capacity(record.fields.len());
            for (index, decl_field) in record.fields.iter().enumerate() {
                if let Some(override_reg) = lowered_overrides.get(&decl_field.name).copied() {
                    ordered_regs.push(override_reg);
                    continue;
                }
                let reg = alloc(next)?;
                out.push(IrInstr::RecordGet {
                    dst: reg,
                    src: base_reg,
                    record_name: resolve_symbol_name(arena, record_name)?.to_string(),
                    index: u16::try_from(index).map_err(|_| FrontendError {
                        detail: None,
                        pos: 0,
                        message: "record copy-with slot index exceeds v0 limit".to_string(),
                    })?,
                });
                ordered_regs.push(reg);
            }
            // #1891 Checkpoint W2A, producer C: this exact `MakeRecord` is
            // this `RecordUpdate` expression's own commit point (proven by
            // Checkpoint W1.5 - the base is never mutated; this instruction
            // is the sole executable effect the ownership model already
            // normatively treats as the RecordUpdate's Write effect). Mint
            // one fresh `WriteSiteId` here, where the events and the
            // `MakeRecord` genuinely coexist in the same lowering step -
            // never recovered afterward by instruction order, event order,
            // or a second traversal. Every overridden field's own `Write`
            // event carries this same `w`; `write_site` on `MakeRecord`
            // stays `None` when there is no resolvable `record_path` (base
            // is not a bare variable), exactly mirroring when the old
            // prescan emitted no events at all for this update.
            let write_site = if let Some(record_path) =
                direct_record_access_path_from_expr(update_expr.base, arena, lowered_locals)?
            {
                let w = lowered_locals.fresh_write_site()?;
                for field in &update_expr.fields {
                    ownership_events.push(OwnershipPathEvent {
                        kind: OwnershipPathEventKind::Write,
                        path: record_path.field(field.name),
                        activation_site: None,
                        write_site: Some(w),
                    });
                }
                Some(w)
            } else {
                None
            };
            let dst = alloc(next)?;
            out.push(IrInstr::MakeRecord {
                dst,
                name: resolve_symbol_name(arena, record_name)?.to_string(),
                items: ordered_regs,
                write_site,
            });
            Ok((dst, Type::Record(record_name)))
        }
        Expr::AdtCtor(ctor_expr) => lower_adt_ctor_expr(
            expr_id,
            ctor_expr,
            arena,
            next,
            out,
            env,
            loop_stack,
            fn_table,
            record_table,
            adt_table,
            expected,
            ret_ty,
            closure_state,
            ownership_events,
            lowered_locals,
        ),
        // SEP-W4: suffixed wide literals returned above; an unsuffixed one
        // outside i32 without an expected integer family is rejected.
        Expr::NumericLiteral(NumericLiteral::Int(..) | NumericLiteral::Unsuffixed(_)) => {
            Err(FrontendError {
                detail: None,
                pos: 0,
                message: "integer literal does not fit i32 and has no integer type".to_string(),
            })
        }
        Expr::NumericLiteral(NumericLiteral::I32(n)) => {
            let r = alloc(next)?;
            let expected_erased = erased_expected(expected.as_ref());
            if expected_erased == Some(Type::Fx) {
                let val = try_encode_fx_literal_expr(expr_id, arena)?.ok_or(FrontendError {
                    detail: None,
                    pos: 0,
                    message: "expected fx literal".to_string(),
                })?;
                out.push(IrInstr::LoadFx { dst: r, val });
                Ok((
                    r,
                    lift_lowered_type(expected.as_ref(), &Type::Fx, expr_id, arena),
                ))
            } else {
                let val = i32::try_from(*n).map_err(|_| FrontendError {
                    detail: None,
                    pos: 0,
                    message: format!("numeric literal {} does not fit in i32", n),
                })?;
                out.push(IrInstr::LoadI32 { dst: r, val });
                Ok((
                    r,
                    lift_lowered_type(expected.as_ref(), &Type::I32, expr_id, arena),
                ))
            }
        }
        Expr::NumericLiteral(NumericLiteral::U32(n)) => {
            let r = alloc(next)?;
            let expected_erased = erased_expected(expected.as_ref());
            if expected_erased == Some(Type::Fx) {
                let val = try_encode_fx_literal_expr(expr_id, arena)?.ok_or(FrontendError {
                    detail: None,
                    pos: 0,
                    message: "expected fx literal".to_string(),
                })?;
                out.push(IrInstr::LoadFx { dst: r, val });
                Ok((
                    r,
                    lift_lowered_type(expected.as_ref(), &Type::Fx, expr_id, arena),
                ))
            } else {
                out.push(IrInstr::LoadU32 { dst: r, val: *n });
                Ok((
                    r,
                    lift_lowered_type(expected.as_ref(), &Type::U32, expr_id, arena),
                ))
            }
        }
        Expr::NumericLiteral(NumericLiteral::F64(n)) => {
            let r = alloc(next)?;
            let expected_erased = erased_expected(expected.as_ref());
            if expected_erased == Some(Type::Fx) {
                out.push(IrInstr::LoadFx {
                    dst: r,
                    val: encode_fx_literal(*n)?,
                });
                Ok((
                    r,
                    lift_lowered_type(expected.as_ref(), &Type::Fx, expr_id, arena),
                ))
            } else {
                out.push(IrInstr::LoadF64 { dst: r, val: *n });
                Ok((
                    r,
                    lift_lowered_type(expected.as_ref(), &Type::F64, expr_id, arena),
                ))
            }
        }
        Expr::NumericLiteral(NumericLiteral::Fx(n)) => {
            let r = alloc(next)?;
            out.push(IrInstr::LoadFx {
                dst: r,
                val: encode_fx_literal(*n)?,
            });
            Ok((
                r,
                lift_lowered_type(expected.as_ref(), &Type::Fx, expr_id, arena),
            ))
        }
        Expr::Var(name) => {
            let ty = env.get(*name).ok_or(FrontendError {
                detail: None,
                pos: 0,
                message: format!("unknown variable '{}'", resolve_symbol_name(arena, *name)?),
            })?;
            let r = alloc(next)?;
            out.push(IrInstr::LoadVar {
                dst: r,
                name: lowered_locals.resolve(arena, *name)?,
            });
            Ok((r, ty))
        }
        Expr::Block(block) => lower_value_block_expr(
            block,
            arena,
            next,
            out,
            env,
            loop_stack,
            fn_table,
            record_table,
            adt_table,
            expected,
            ret_ty,
            closure_state,
            ownership_events,
            lowered_locals,
        ),
        Expr::If(if_expr) => {
            let (cond_reg, cond_ty) = lower_expr(
                if_expr.condition,
                arena,
                next,
                out,
                env,
                loop_stack,
                fn_table,
                record_table,
                adt_table,
                ret_ty.clone(),
                closure_state,
                ownership_events,
                lowered_locals,
            )?;
            if cond_ty != Type::Bool {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message: "if expression condition must be bool".to_string(),
                });
            }

            let id = alloc_if_expr_id(next);
            let then_label = format!("if_expr_{}_then", id);
            let else_label = format!("if_expr_{}_else", id);
            let end_label = format!("if_expr_{}_end", id);
            let result_name = format!("__if_expr_{}_result", id);

            out.push(IrInstr::JmpIf {
                cond: cond_reg,
                label: then_label.clone(),
            });
            out.push(IrInstr::Jmp {
                label: else_label.clone(),
            });

            out.push(IrInstr::Label { name: then_label });
            let (then_reg, then_ty) = lower_value_block_expr(
                &if_expr.then_block,
                arena,
                next,
                out,
                env,
                loop_stack,
                fn_table,
                record_table,
                adt_table,
                expected.clone(),
                ret_ty.clone(),
                closure_state,
                ownership_events,
                lowered_locals,
            )?;
            out.push(IrInstr::StoreVar {
                name: result_name.clone(),
                src: then_reg,
                activation_site: None,
                write_site: None,
            });
            out.push(IrInstr::Jmp {
                label: end_label.clone(),
            });

            out.push(IrInstr::Label { name: else_label });
            let (else_reg, else_ty) = lower_value_block_expr(
                &if_expr.else_block,
                arena,
                next,
                out,
                env,
                loop_stack,
                fn_table,
                record_table,
                adt_table,
                expected.clone(),
                ret_ty.clone(),
                closure_state,
                ownership_events,
                lowered_locals,
            )?;
            if then_ty != else_ty {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message: format!(
                        "if expression branch type mismatch in lowering: then {:?}, else {:?}",
                        then_ty, else_ty
                    ),
                });
            }
            out.push(IrInstr::StoreVar {
                name: result_name.clone(),
                src: else_reg,
                activation_site: None,
                write_site: None,
            });
            out.push(IrInstr::Jmp {
                label: end_label.clone(),
            });

            out.push(IrInstr::Label { name: end_label });
            let dst = alloc(next)?;
            out.push(IrInstr::LoadVar {
                dst,
                name: result_name,
            });
            Ok((dst, then_ty))
        }
        Expr::Loop(loop_expr) => lower_loop_expr(
            loop_expr,
            arena,
            next,
            out,
            env,
            loop_stack,
            fn_table,
            record_table,
            adt_table,
            expected,
            ret_ty,
            closure_state,
            ownership_events,
            lowered_locals,
        ),
        Expr::Match(match_expr) => lower_match_expr(
            match_expr,
            arena,
            next,
            out,
            env,
            loop_stack,
            fn_table,
            record_table,
            adt_table,
            expected,
            ret_ty,
            closure_state,
            ownership_events,
            lowered_locals,
        ),
        Expr::Call(name, args) => {
            if is_builtin_assert_name(*name, arena, fn_table)? {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message:
                        "assert builtin is statement-only and cannot be used as expression value"
                            .to_string(),
                });
            }
            // SEP-W4: `x as T` / `x as? T` -> `$int_cast` / `$int_try_cast`.
            if let Some((checked, target)) = int_cast_target(resolve_symbol_name(arena, *name)?) {
                let operand = args.first().map(|arg| arg.value).ok_or(FrontendError {
                    detail: None,
                    pos: 0,
                    message: "integer conversion takes exactly one operand".to_string(),
                })?;
                let operand_expected = match int_literal_value(operand, arena) {
                    Some((None, _)) if matches!(target, Type::Int(_)) => Some(target.clone()),
                    _ => None,
                };
                let (src, _) = lower_expr_with_expected(
                    operand,
                    arena,
                    next,
                    out,
                    env,
                    loop_stack,
                    fn_table,
                    record_table,
                    adt_table,
                    operand_expected,
                    ret_ty,
                    closure_state,
                    ownership_events,
                    lowered_locals,
                )?;
                let code = alloc(next)?;
                out.push(IrInstr::LoadU32 {
                    dst: code,
                    val: int_family_code(&target),
                });
                let dst = alloc(next)?;
                out.push(IrInstr::Call {
                    dst: Some(dst),
                    name: if checked {
                        "$int_try_cast"
                    } else {
                        "$int_cast"
                    }
                    .to_string(),
                    args: vec![src, code],
                });
                let ty = if checked {
                    Type::Option(Box::new(target))
                } else {
                    target
                };
                return Ok((dst, ty));
            }
            // SEP-W4: unwrap/expect/panic lower to ADT_TAG + ASSERT + ADT_GET
            // (no new opcodes); a failed check traps AssertionFailed.
            let builtin_name = resolve_symbol_name(arena, *name)?;
            if matches!(builtin_name, "unwrap" | "expect" | "panic") && !fn_table.contains_key(name)
            {
                let mut regs = Vec::with_capacity(args.len());
                for arg in args {
                    regs.push(lower_expr_with_expected(
                        arg.value,
                        arena,
                        next,
                        out,
                        env,
                        loop_stack,
                        fn_table,
                        record_table,
                        adt_table,
                        None,
                        ret_ty.clone(),
                        closure_state,
                        ownership_events,
                        lowered_locals,
                    )?);
                }
                if builtin_name == "panic" {
                    let cond = alloc(next)?;
                    out.push(IrInstr::LoadBool {
                        dst: cond,
                        val: false,
                    });
                    out.push(IrInstr::Assert {
                        cond,
                        origin: AssertOrigin::Panic,
                    });
                    let dst = alloc(next)?;
                    out.push(IrInstr::LoadBool { dst, val: false });
                    return Ok((dst, Type::Unit));
                }
                let (src, ty) = regs.first().cloned().ok_or(FrontendError {
                    detail: None,
                    pos: 0,
                    message: format!("builtin '{builtin_name}' requires a value"),
                })?;
                let (adt_name, ok_tag, payload_ty) = match ty {
                    Type::Option(inner) => ("Option", 1, *inner),
                    Type::Result(inner, _) => ("Result", 0, *inner),
                    other => {
                        return Err(FrontendError {
                            detail: None,
                            pos: 0,
                            message: format!(
                                "builtin '{builtin_name}' requires Option(T) or Result(T, E), got {other:?}"
                            ),
                        })
                    }
                };
                let tag = alloc(next)?;
                let expected_tag = alloc(next)?;
                let ok = alloc(next)?;
                let dst = alloc(next)?;
                out.push(IrInstr::AdtTag {
                    dst: tag,
                    src,
                    adt_name: adt_name.to_string(),
                });
                out.push(IrInstr::LoadI32 {
                    dst: expected_tag,
                    val: ok_tag,
                });
                out.push(IrInstr::CmpEq {
                    dst: ok,
                    lhs: tag,
                    rhs: expected_tag,
                });
                out.push(IrInstr::Assert {
                    cond: ok,
                    origin: AssertOrigin::AdtPayload,
                });
                out.push(IrInstr::AdtGet {
                    dst,
                    src,
                    adt_name: adt_name.to_string(),
                    index: 0,
                });
                return Ok((dst, payload_ty));
            }
            // builtin len(sequence) -> i32
            if resolve_symbol_name(arena, *name)? == "len" {
                if args.len() != 1 || args.iter().any(|a| a.name.is_some()) {
                    return Err(FrontendError {
                        detail: None,
                        pos: 0,
                        message: "builtin 'len' takes exactly one positional argument".to_string(),
                    });
                }
                let (src, arg_ty) = lower_expr_with_expected(
                    args[0].value,
                    arena,
                    next,
                    out,
                    env,
                    loop_stack,
                    fn_table,
                    record_table,
                    adt_table,
                    None,
                    ret_ty,
                    closure_state,
                    ownership_events,
                    lowered_locals,
                )?;
                return match &arg_ty {
                    Type::Sequence(_) => {
                        let dst = alloc(next)?;
                        out.push(IrInstr::SequenceLen { dst, src });
                        Ok((dst, Type::I32))
                    }
                    _ => Err(FrontendError {
                        detail: None,
                        pos: 0,
                        message: format!(
                            "builtin 'len' expects a Sequence argument, got {:?}",
                            arg_ty
                        ),
                    }),
                };
            }
            // builtin is_empty(sequence) -> bool
            if resolve_symbol_name(arena, *name)? == "is_empty" {
                if args.len() != 1 || args.iter().any(|a| a.name.is_some()) {
                    return Err(FrontendError {
                        detail: None,
                        pos: 0,
                        message: "builtin 'is_empty' takes exactly one positional argument"
                            .to_string(),
                    });
                }
                let (src, arg_ty) = lower_expr_with_expected(
                    args[0].value,
                    arena,
                    next,
                    out,
                    env,
                    loop_stack,
                    fn_table,
                    record_table,
                    adt_table,
                    None,
                    ret_ty,
                    closure_state,
                    ownership_events,
                    lowered_locals,
                )?;
                return match &arg_ty {
                    Type::Sequence(_) => {
                        let dst = alloc(next)?;
                        out.push(IrInstr::SequenceIsEmpty { dst, src });
                        Ok((dst, Type::Bool))
                    }
                    _ => Err(FrontendError {
                        detail: None,
                        pos: 0,
                        message: format!(
                            "builtin 'is_empty' expects a Sequence argument, got {:?}",
                            arg_ty
                        ),
                    }),
                };
            }
            // builtin push / prepend (sequence, value) -> Sequence(T)  [persistent]
            let name_str = resolve_symbol_name(arena, *name)?;
            if name_str == "push" || name_str == "prepend" {
                if args.len() != 2 || args.iter().any(|a| a.name.is_some()) {
                    return Err(FrontendError {
                        detail: None,
                        pos: 0,
                        message: format!(
                            "builtin '{name_str}' takes exactly two positional arguments"
                        ),
                    });
                }
                let (seq, seq_ty) = lower_expr_with_expected(
                    args[0].value,
                    arena,
                    next,
                    out,
                    env,
                    loop_stack,
                    fn_table,
                    record_table,
                    adt_table,
                    None,
                    ret_ty.clone(),
                    closure_state,
                    ownership_events,
                    lowered_locals,
                )?;
                let Type::Sequence(seq_type) = &seq_ty else {
                    return Err(FrontendError {
                        detail: None,
                        pos: 0,
                        message: format!(
                            "builtin '{name_str}' first argument must be a Sequence, got {:?}",
                            seq_ty
                        ),
                    });
                };
                let elem_ty = seq_type.item.as_ref().clone();
                let (val, val_ty) = lower_expr_with_expected(
                    args[1].value,
                    arena,
                    next,
                    out,
                    env,
                    loop_stack,
                    fn_table,
                    record_table,
                    adt_table,
                    Some(elem_ty.clone()),
                    ret_ty,
                    closure_state,
                    ownership_events,
                    lowered_locals,
                )?;
                if val_ty != elem_ty {
                    return Err(FrontendError {
                        detail: None,
                        pos: 0,
                        message: format!(
                            "builtin '{name_str}' second argument type {:?} does not match \
                             sequence element type {:?}",
                            val_ty, elem_ty
                        ),
                    });
                }
                let dst = alloc(next)?;
                if name_str == "push" {
                    out.push(IrInstr::SequencePush { dst, seq, val });
                } else {
                    out.push(IrInstr::SequencePrepend { dst, seq, val });
                }
                return Ok((dst, seq_ty));
            }
            // builtin contains(sequence, value) -> bool
            if resolve_symbol_name(arena, *name)? == "contains" {
                if args.len() != 2 || args.iter().any(|a| a.name.is_some()) {
                    return Err(FrontendError {
                        detail: None,
                        pos: 0,
                        message: "builtin 'contains' takes exactly two positional arguments"
                            .to_string(),
                    });
                }
                let (seq, seq_ty) = lower_expr_with_expected(
                    args[0].value,
                    arena,
                    next,
                    out,
                    env,
                    loop_stack,
                    fn_table,
                    record_table,
                    adt_table,
                    None,
                    ret_ty.clone(),
                    closure_state,
                    ownership_events,
                    lowered_locals,
                )?;
                let Type::Sequence(seq_type) = &seq_ty else {
                    return Err(FrontendError {
                        detail: None,
                        pos: 0,
                        message: format!(
                            "builtin 'contains' first argument must be a Sequence, got {:?}",
                            seq_ty
                        ),
                    });
                };
                let elem_ty = seq_type.item.as_ref().clone();
                let (val, val_ty) = lower_expr_with_expected(
                    args[1].value,
                    arena,
                    next,
                    out,
                    env,
                    loop_stack,
                    fn_table,
                    record_table,
                    adt_table,
                    Some(elem_ty.clone()),
                    ret_ty,
                    closure_state,
                    ownership_events,
                    lowered_locals,
                )?;
                if val_ty != elem_ty {
                    return Err(FrontendError {
                        detail: None,
                        pos: 0,
                        message: format!(
                            "builtin 'contains' value type {:?} does not match element type {:?}",
                            val_ty, elem_ty
                        ),
                    });
                }
                let dst = alloc(next)?;
                out.push(IrInstr::SequenceContains { dst, seq, val });
                return Ok((dst, Type::Bool));
            }
            // builtin pop(sequence) -> Sequence(T)
            if resolve_symbol_name(arena, *name)? == "pop" {
                if args.len() != 1 || args.iter().any(|a| a.name.is_some()) {
                    return Err(FrontendError {
                        detail: None,
                        pos: 0,
                        message: "builtin 'pop' takes exactly one positional argument".to_string(),
                    });
                }
                let (src, arg_ty) = lower_expr_with_expected(
                    args[0].value,
                    arena,
                    next,
                    out,
                    env,
                    loop_stack,
                    fn_table,
                    record_table,
                    adt_table,
                    None,
                    ret_ty,
                    closure_state,
                    ownership_events,
                    lowered_locals,
                )?;
                return match &arg_ty {
                    Type::Sequence(_) => {
                        let dst = alloc(next)?;
                        let seq_ty = arg_ty.clone();
                        out.push(IrInstr::SequencePop { dst, src });
                        Ok((dst, seq_ty))
                    }
                    _ => Err(FrontendError {
                        detail: None,
                        pos: 0,
                        message: format!(
                            "builtin 'pop' expects a Sequence argument, got {:?}",
                            arg_ty
                        ),
                    }),
                };
            }
            let call_name = resolve_symbol_name(arena, *name)?;
            if matches!(call_name, "map_len" | "map_keys") && !fn_table.contains_key(name) {
                if args.len() != 1 || args[0].name.is_some() {
                    return Err(FrontendError {
                        detail: None,
                        pos: 0,
                        message: format!(
                            "builtin '{call_name}' takes exactly one positional argument"
                        ),
                    });
                }
                let (src, arg_ty) = lower_expr_with_expected(
                    args[0].value,
                    arena,
                    next,
                    out,
                    env,
                    loop_stack,
                    fn_table,
                    record_table,
                    adt_table,
                    None,
                    ret_ty,
                    closure_state,
                    ownership_events,
                    lowered_locals,
                )?;
                let Type::Map(map) = arg_ty else {
                    return Err(FrontendError {
                        detail: None,
                        pos: 0,
                        message: format!(
                            "builtin '{call_name}' argument must be Map, got {arg_ty:?}"
                        ),
                    });
                };
                let dst = alloc(next)?;
                let target = match (map.key.as_ref(), call_name) {
                    (Type::Record(_), "map_len") => "$map_record_len",
                    (Type::Record(_), _) => "$map_record_keys",
                    _ => call_name,
                };
                out.push(IrInstr::Call {
                    dst: Some(dst),
                    name: target.to_string(),
                    args: vec![src],
                });
                let result = if call_name == "map_len" {
                    Type::I32
                } else {
                    Type::Sequence(SequenceType {
                        family: SequenceCollectionFamily::OrderedSequence,
                        item: map.key,
                    })
                };
                return Ok((dst, result));
            }
            // SEP-W2: builtin map_remove(Map(K, V), K) -> Map(K, V) (rev30).
            if call_name == "map_remove" && !fn_table.contains_key(name) {
                if args.len() != 2 || args.iter().any(|a| a.name.is_some()) {
                    return Err(FrontendError {
                        detail: None,
                        pos: 0,
                        message: "builtin 'map_remove' takes exactly two positional arguments"
                            .to_string(),
                    });
                }
                let (map_reg, map_ty) = lower_expr_with_expected(
                    args[0].value,
                    arena,
                    next,
                    out,
                    env,
                    loop_stack,
                    fn_table,
                    record_table,
                    adt_table,
                    None,
                    ret_ty.clone(),
                    closure_state,
                    ownership_events,
                    lowered_locals,
                )?;
                let Type::Map(ref map_type) = map_ty else {
                    return Err(FrontendError {
                        detail: None,
                        pos: 0,
                        message: format!(
                            "builtin 'map_remove' first argument must be Map, got {map_ty:?}"
                        ),
                    });
                };
                let key_ty = map_type.key.as_ref().clone();
                let target = if matches!(key_ty, Type::Record(_)) {
                    "$map_record_remove"
                } else {
                    "map_remove"
                };
                let (key_reg, _) = lower_expr_with_expected(
                    args[1].value,
                    arena,
                    next,
                    out,
                    env,
                    loop_stack,
                    fn_table,
                    record_table,
                    adt_table,
                    Some(key_ty),
                    ret_ty,
                    closure_state,
                    ownership_events,
                    lowered_locals,
                )?;
                let dst = alloc(next)?;
                out.push(IrInstr::Call {
                    dst: Some(dst),
                    name: target.to_string(),
                    args: vec![map_reg, key_reg],
                });
                return Ok((dst, map_ty));
            }
            // builtin map_empty() — contextual type required
            if resolve_symbol_name(arena, *name)? == "map_empty" {
                if !args.is_empty() {
                    return Err(FrontendError {
                        detail: None,
                        pos: 0,
                        message: "builtin 'map_empty' takes no arguments".to_string(),
                    });
                }
                // map_empty requires a contextual Map(K,V) type from the let annotation.
                // We must NOT fall back to a sentinel — if expected is missing or not a Map,
                // typecheck should have already rejected the program before lowering runs.
                let map_ty = match expected {
                    Some(ref t @ Type::Map(_)) => t.clone(),
                    Some(ref other) => {
                        return Err(FrontendError {
                            detail: None,
                            pos: 0,
                            message: format!(
                                "map_empty() requires a Map(K, V) contextual type, got {:?}",
                                other
                            ),
                        })
                    }
                    None => {
                        return Err(FrontendError {
                            detail: None,
                            pos: 0,
                            message: "map_empty() requires a contextual Map(K, V) type; \
                                 use 'let q: Map(K, V) = map_empty()'"
                                .to_string(),
                        })
                    }
                };
                let dst = alloc(next)?;
                out.push(IrInstr::MapEmpty { dst });
                return Ok((dst, map_ty));
            }
            // builtin map_contains(Map(K, V), K) -> bool
            if resolve_symbol_name(arena, *name)? == "map_contains" {
                if args.len() != 2 || args.iter().any(|a| a.name.is_some()) {
                    return Err(FrontendError {
                        detail: None,
                        pos: 0,
                        message: "builtin 'map_contains' takes exactly two positional arguments"
                            .to_string(),
                    });
                }
                let (map_reg, map_ty) = lower_expr_with_expected(
                    args[0].value,
                    arena,
                    next,
                    out,
                    env,
                    loop_stack,
                    fn_table,
                    record_table,
                    adt_table,
                    None,
                    ret_ty.clone(),
                    closure_state,
                    ownership_events,
                    lowered_locals,
                )?;
                let Type::Map(ref map_type) = map_ty else {
                    return Err(FrontendError {
                        detail: None,
                        pos: 0,
                        message: format!(
                            "builtin 'map_contains' first argument must be Map, got {:?}",
                            map_ty
                        ),
                    });
                };
                let key_ty = map_type.key.as_ref().clone();
                let structural_key = matches!(key_ty, Type::Record(_));
                let (key_reg, _) = lower_expr_with_expected(
                    args[1].value,
                    arena,
                    next,
                    out,
                    env,
                    loop_stack,
                    fn_table,
                    record_table,
                    adt_table,
                    Some(key_ty),
                    ret_ty,
                    closure_state,
                    ownership_events,
                    lowered_locals,
                )?;
                let dst = alloc(next)?;
                out.push(map_access_instruction(
                    structural_key,
                    IrInstr::MapContains {
                        dst,
                        map: map_reg,
                        key: key_reg,
                    },
                ));
                return Ok((dst, Type::Bool));
            }
            // builtin map_get(Map(K, V), K, V) -> V
            if resolve_symbol_name(arena, *name)? == "map_get" {
                if args.len() != 3 || args.iter().any(|a| a.name.is_some()) {
                    return Err(FrontendError {
                        detail: None,
                        pos: 0,
                        message: "builtin 'map_get' takes exactly three positional arguments"
                            .to_string(),
                    });
                }
                let (map_reg, map_ty) = lower_expr_with_expected(
                    args[0].value,
                    arena,
                    next,
                    out,
                    env,
                    loop_stack,
                    fn_table,
                    record_table,
                    adt_table,
                    None,
                    ret_ty.clone(),
                    closure_state,
                    ownership_events,
                    lowered_locals,
                )?;
                let Type::Map(ref map_type) = map_ty else {
                    return Err(FrontendError {
                        detail: None,
                        pos: 0,
                        message: format!(
                            "builtin 'map_get' first argument must be Map, got {:?}",
                            map_ty
                        ),
                    });
                };
                let key_ty = map_type.key.as_ref().clone();
                let structural_key = matches!(key_ty, Type::Record(_));
                let val_ty = map_type.val.as_ref().clone();
                let (key_reg, _) = lower_expr_with_expected(
                    args[1].value,
                    arena,
                    next,
                    out,
                    env,
                    loop_stack,
                    fn_table,
                    record_table,
                    adt_table,
                    Some(key_ty),
                    ret_ty.clone(),
                    closure_state,
                    ownership_events,
                    lowered_locals,
                )?;
                let (default_reg, _) = lower_expr_with_expected(
                    args[2].value,
                    arena,
                    next,
                    out,
                    env,
                    loop_stack,
                    fn_table,
                    record_table,
                    adt_table,
                    Some(val_ty.clone()),
                    ret_ty,
                    closure_state,
                    ownership_events,
                    lowered_locals,
                )?;
                let dst = alloc(next)?;
                out.push(map_access_instruction(
                    structural_key,
                    IrInstr::MapGet {
                        dst,
                        map: map_reg,
                        key: key_reg,
                        default_val: default_reg,
                    },
                ));
                return Ok((dst, val_ty));
            }
            // builtin map_set(Map(K, V), K, V) -> Map(K, V)
            if resolve_symbol_name(arena, *name)? == "map_set" {
                if args.len() != 3 || args.iter().any(|a| a.name.is_some()) {
                    return Err(FrontendError {
                        detail: None,
                        pos: 0,
                        message: "builtin 'map_set' takes exactly three positional arguments"
                            .to_string(),
                    });
                }
                let (map_reg, map_ty) = lower_expr_with_expected(
                    args[0].value,
                    arena,
                    next,
                    out,
                    env,
                    loop_stack,
                    fn_table,
                    record_table,
                    adt_table,
                    None,
                    ret_ty.clone(),
                    closure_state,
                    ownership_events,
                    lowered_locals,
                )?;
                let Type::Map(ref map_type) = map_ty else {
                    return Err(FrontendError {
                        detail: None,
                        pos: 0,
                        message: format!(
                            "builtin 'map_set' first argument must be Map, got {:?}",
                            map_ty
                        ),
                    });
                };
                let key_ty = map_type.key.as_ref().clone();
                let structural_key = matches!(key_ty, Type::Record(_));
                let val_ty = map_type.val.as_ref().clone();
                let (key_reg, _) = lower_expr_with_expected(
                    args[1].value,
                    arena,
                    next,
                    out,
                    env,
                    loop_stack,
                    fn_table,
                    record_table,
                    adt_table,
                    Some(key_ty),
                    ret_ty.clone(),
                    closure_state,
                    ownership_events,
                    lowered_locals,
                )?;
                let (val_reg, _) = lower_expr_with_expected(
                    args[2].value,
                    arena,
                    next,
                    out,
                    env,
                    loop_stack,
                    fn_table,
                    record_table,
                    adt_table,
                    Some(val_ty),
                    ret_ty,
                    closure_state,
                    ownership_events,
                    lowered_locals,
                )?;
                let dst = alloc(next)?;
                let ret_map_ty = map_ty.clone();
                out.push(map_access_instruction(
                    structural_key,
                    IrInstr::MapSet {
                        dst,
                        map: map_reg,
                        key: key_reg,
                        val: val_reg,
                    },
                ));
                return Ok((dst, ret_map_ty));
            }
            // builtin print(msg: text) -> ()
            // builtin random_seed(seed: i32) -> ()
            // builtin to_text(value: text|bool|i32|u32|quad) -> text
            if resolve_symbol_name(arena, *name)? == "print" {
                if args.len() != 1 || args.iter().any(|a| a.name.is_some()) {
                    return Err(FrontendError {
                        detail: None,
                        pos: 0,
                        message:
                            "builtin 'print' takes exactly one positional argument (msg: text)"
                                .to_string(),
                    });
                }
                let (arg_reg, _) = lower_expr(
                    args[0].value,
                    arena,
                    next,
                    out,
                    env,
                    loop_stack,
                    fn_table,
                    record_table,
                    adt_table,
                    ret_ty,
                    closure_state,
                    ownership_events,
                    lowered_locals,
                )?;
                let dst = alloc(next)?;
                out.push(IrInstr::Call {
                    dst: Some(dst),
                    name: "print".to_string(),
                    args: vec![arg_reg],
                });
                return Ok((dst, Type::Unit));
            }
            if resolve_symbol_name(arena, *name)? == "to_text" {
                if args.len() != 1 || args.iter().any(|a| a.name.is_some()) {
                    return Err(FrontendError {
                        detail: None,
                        pos: 0,
                        message: "builtin 'to_text' takes exactly one positional argument"
                            .to_string(),
                    });
                }
                let (arg_reg, _) = lower_expr(
                    args[0].value,
                    arena,
                    next,
                    out,
                    env,
                    loop_stack,
                    fn_table,
                    record_table,
                    adt_table,
                    ret_ty,
                    closure_state,
                    ownership_events,
                    lowered_locals,
                )?;
                let dst = alloc(next)?;
                out.push(IrInstr::Call {
                    dst: Some(dst),
                    name: "to_text".to_string(),
                    args: vec![arg_reg],
                });
                return Ok((dst, Type::Text));
            }
            let name_str = resolve_symbol_name(arena, *name)?;
            if matches!(
                name_str,
                "qtruth_and" | "qtruth_or" | "qtruth_not" | "qtruth_impl"
            ) {
                let expected_arity = if name_str == "qtruth_not" { 1 } else { 2 };
                if args.len() != expected_arity || args.iter().any(|arg| arg.name.is_some()) {
                    return Err(FrontendError {
                        detail: None,
                        pos: 0,
                        message: format!(
                            "builtin '{name_str}' takes exactly {expected_arity} positional argument{}",
                            if expected_arity == 1 { "" } else { "s" }
                        ),
                    });
                }
                let mut regs = Vec::with_capacity(expected_arity);
                for arg in args {
                    let (reg, arg_ty) = lower_expr_with_expected(
                        arg.value,
                        arena,
                        next,
                        out,
                        env,
                        loop_stack,
                        fn_table,
                        record_table,
                        adt_table,
                        Some(Type::Quad),
                        ret_ty.clone(),
                        closure_state,
                        ownership_events,
                        lowered_locals,
                    )?;
                    if arg_ty != Type::Quad {
                        return Err(FrontendError {
                            detail: None,
                            pos: 0,
                            message: format!(
                                "builtin '{name_str}' expects quad arguments, got {:?}",
                                arg_ty
                            ),
                        });
                    }
                    regs.push(reg);
                }
                let dst = alloc(next)?;
                match name_str {
                    "qtruth_and" => out.push(IrInstr::QTruthAnd {
                        dst,
                        lhs: regs[0],
                        rhs: regs[1],
                    }),
                    "qtruth_or" => out.push(IrInstr::QTruthOr {
                        dst,
                        lhs: regs[0],
                        rhs: regs[1],
                    }),
                    "qtruth_not" => out.push(IrInstr::QTruthNot { dst, src: regs[0] }),
                    "qtruth_impl" => out.push(IrInstr::QTruthImpl {
                        dst,
                        lhs: regs[0],
                        rhs: regs[1],
                    }),
                    _ => unreachable!("qtruth intrinsic was checked above"),
                }
                return Ok((dst, Type::Quad));
            }
            if resolve_symbol_name(arena, *name)? == "random_seed" {
                if args.len() != 1 || args.iter().any(|a| a.name.is_some()) {
                    return Err(FrontendError {
                        detail: None,
                        pos: 0,
                        message: "builtin 'random_seed' takes exactly one positional argument (seed: i32)"
                            .to_string(),
                    });
                }
                let (seed_reg, _) = lower_expr_with_expected(
                    args[0].value,
                    arena,
                    next,
                    out,
                    env,
                    loop_stack,
                    fn_table,
                    record_table,
                    adt_table,
                    Some(Type::I32),
                    ret_ty,
                    closure_state,
                    ownership_events,
                    lowered_locals,
                )?;
                let dst = alloc(next)?;
                out.push(IrInstr::RngSeed {
                    dst,
                    seed: seed_reg,
                });
                return Ok((dst, Type::Unit));
            }
            // builtin random_next_i32(lo: i32, hi: i32) -> i32
            if resolve_symbol_name(arena, *name)? == "random_next_i32" {
                if args.len() != 2 || args.iter().any(|a| a.name.is_some()) {
                    return Err(FrontendError {
                        detail: None,
                        pos: 0,
                        message:
                            "builtin 'random_next_i32' takes exactly two positional arguments (lo: i32, hi: i32)"
                                .to_string(),
                    });
                }
                let (lo_reg, _) = lower_expr_with_expected(
                    args[0].value,
                    arena,
                    next,
                    out,
                    env,
                    loop_stack,
                    fn_table,
                    record_table,
                    adt_table,
                    Some(Type::I32),
                    ret_ty.clone(),
                    closure_state,
                    ownership_events,
                    lowered_locals,
                )?;
                let (hi_reg, _) = lower_expr_with_expected(
                    args[1].value,
                    arena,
                    next,
                    out,
                    env,
                    loop_stack,
                    fn_table,
                    record_table,
                    adt_table,
                    Some(Type::I32),
                    ret_ty,
                    closure_state,
                    ownership_events,
                    lowered_locals,
                )?;
                let dst = alloc(next)?;
                out.push(IrInstr::RngNextI32 {
                    dst,
                    lo: lo_reg,
                    hi: hi_reg,
                });
                return Ok((dst, Type::I32));
            }
            let sig = if let Some(s) = fn_table.get(name) {
                s.clone()
            } else if let Some(s) = builtin_sig(resolve_symbol_name(arena, *name)?) {
                s
            } else if let Some(Type::Closure(closure_ty)) = env.get(*name) {
                return lower_direct_closure_call_expr(
                    *name,
                    args,
                    &closure_ty,
                    arena,
                    next,
                    out,
                    env,
                    loop_stack,
                    fn_table,
                    record_table,
                    adt_table,
                    ret_ty,
                    closure_state,
                    ownership_events,
                    lowered_locals,
                );
            } else if !args.is_empty()
                && closure_state
                    .impls
                    .iter()
                    .any(|imp| imp.methods.iter().any(|m| m.name == *name))
            {
                // SEP-W2: static trait dispatch, mirrored from the checker.
                let impls = closure_state.impls.clone();
                let (receiver_reg, receiver_ty) = lower_expr_with_expected(
                    args[0].value,
                    arena,
                    next,
                    out,
                    env,
                    loop_stack,
                    fn_table,
                    record_table,
                    adt_table,
                    None,
                    ret_ty.clone(),
                    closure_state,
                    ownership_events,
                    lowered_locals,
                )?;
                let (imp, method) =
                    sm_front::resolve_trait_method(arena, &impls, *name, &receiver_ty)?
                        .expect("an impl defines the method");
                let mut regs = vec![receiver_reg];
                for (arg, (_, declared)) in args.iter().zip(&method.params).skip(1) {
                    let declared = sm_front::canonicalize_declared_type_generic(
                        declared,
                        record_table,
                        adt_table,
                        arena,
                        &[],
                    )?;
                    let (reg, _) = lower_expr_with_expected(
                        arg.value,
                        arena,
                        next,
                        out,
                        env,
                        loop_stack,
                        fn_table,
                        record_table,
                        adt_table,
                        Some(declared),
                        ret_ty.clone(),
                        closure_state,
                        ownership_events,
                        lowered_locals,
                    )?;
                    regs.push(reg);
                }
                let result_ty = sm_front::canonicalize_declared_type_generic(
                    &method.ret,
                    record_table,
                    adt_table,
                    arena,
                    &[],
                )?;
                let dst = alloc(next)?;
                out.push(IrInstr::Call {
                    dst: Some(dst),
                    name: impl_method_function_name(arena, imp, method)?,
                    args: regs,
                });
                return Ok((dst, result_ty));
            } else {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message: format!("unknown function '{}'", resolve_symbol_name(arena, *name)?),
                });
            };
            let (callee, sig) = closure_state
                .generics
                .call_signature(expr_id, *name, sig, arena)?;
            let ordered_args = reorder_call_args(*name, args, &sig, arena)?;
            // Evaluate argument expressions in source order (eval_order), but
            // place each resulting register into its declared parameter slot
            // so the call's register list stays in parameter order. Named
            // arguments only ever reorder slot assignment, never evaluation
            // order — see FA-04-016 / #1722.
            let mut regs: Vec<Option<u16>> = vec![None; ordered_args.slots.len()];
            for &slot in &ordered_args.eval_order {
                let arg = ordered_args.slots[slot];
                let expected_arg_ty = sig.params[slot].clone();
                let (r, t) = lower_expr_with_expected(
                    arg,
                    arena,
                    next,
                    out,
                    env,
                    loop_stack,
                    fn_table,
                    record_table,
                    adt_table,
                    Some(expected_arg_ty.clone()),
                    ret_ty.clone(),
                    closure_state,
                    ownership_events,
                    lowered_locals,
                )?;
                if t != expected_arg_ty {
                    return Err(FrontendError {
                        detail: None,
                        pos: 0,
                        message: format!(
                            "arg {} for '{}' has type {:?}, expected {:?}",
                            slot,
                            resolve_symbol_name(arena, *name)?,
                            t,
                            expected_arg_ty
                        ),
                    });
                }
                regs[slot] = Some(r);
            }
            let regs: Vec<u16> = regs.into_iter().flatten().collect();
            // P1A0-R1P-D2: a call in value position yields its result register
            // whatever its type; a `unit` result is the runtime `Value::Unit`
            // written by the callee's `Ret`. (Statement calls are lowered with
            // `dst: None` by `lower_expr_stmt_with_parts`.)
            let r = alloc(next)?;
            out.push(IrInstr::Call {
                dst: Some(r),
                name: callee,
                args: regs,
            });
            Ok((r, sig.ret.clone()))
        }
        Expr::Unary(op, inner) => {
            let expected_erased = erased_expected(expected.as_ref());
            if expected_erased == Some(Type::Fx) {
                if let Some(value) = try_encode_fx_literal_expr(expr_id, arena)? {
                    let dst = alloc(next)?;
                    out.push(IrInstr::LoadFx { dst, val: value });
                    return Ok((
                        dst,
                        lift_lowered_type(expected.as_ref(), &Type::Fx, expr_id, arena),
                    ));
                }
            }
            let (src, ty) = lower_expr_with_expected(
                *inner,
                arena,
                next,
                out,
                env,
                loop_stack,
                fn_table,
                record_table,
                adt_table,
                expected,
                ret_ty,
                closure_state,
                ownership_events,
                lowered_locals,
            )?;
            // SEP-W4: wide-integer negation and complement (rev32).
            if matches!(ty, Type::Int(_)) && !matches!(op, UnaryOp::Not) {
                if matches!(op, UnaryOp::Pos) {
                    return Ok((src, ty));
                }
                let dst = alloc(next)?;
                let name = if matches!(op, UnaryOp::Neg) {
                    "$int_neg"
                } else {
                    "$int_not"
                };
                out.push(IrInstr::Call {
                    dst: Some(dst),
                    name: name.to_string(),
                    args: vec![src],
                });
                return Ok((dst, ty));
            }
            match op {
                UnaryOp::Not => {
                    let dst = alloc(next)?;
                    match ty {
                        Type::Quad => out.push(IrInstr::QNot { dst, src }),
                        Type::Bool => out.push(IrInstr::BoolNot { dst, src }),
                        _ => {
                            return Err(FrontendError {
                                detail: None,
                                pos: 0,
                                message: format!("operator ! unsupported for {:?}", ty),
                            })
                        }
                    }
                    Ok((dst, ty))
                }
                UnaryOp::BitNot => {
                    if !matches!(ty, Type::I32 | Type::U32) {
                        return Err(FrontendError {
                            detail: None,
                            pos: 0,
                            message: format!("operator ~ requires i32 or u32, got {ty:?}"),
                        });
                    }
                    let dst = alloc(next)?;
                    out.push(IrInstr::Call {
                        dst: Some(dst),
                        name: "$bit_not".to_string(),
                        args: vec![src],
                    });
                    Ok((dst, ty))
                }
                UnaryOp::Pos => {
                    if ty == Type::F64 {
                        Ok((src, Type::F64))
                    } else if ty == Type::I32 {
                        Ok((src, Type::I32))
                    } else if ty == Type::Fx {
                        Ok((src, Type::Fx))
                    } else if matches!(ty.measured_parts(), Some((base, _)) if matches!(*base, Type::F64 | Type::I32 | Type::Fx))
                    {
                        // SEP-W5T / RO-09-6: unary + wherever the carrier has it.
                        Ok((src, ty))
                    } else {
                        Err(FrontendError {
                            detail: None,
                            pos: 0,
                            message: format!("operator + unsupported for {:?}", ty),
                        })
                    }
                }
                UnaryOp::Neg => {
                    // SEP-W5T / RO-09-6: decided on the carrier, so a measured
                    // i32/fx/f64 negates like its plain carrier and keeps its unit.
                    let base = ty.erase_units();
                    if !matches!(base, Type::I32 | Type::Fx | Type::F64) {
                        return Err(FrontendError {
                            detail: None,
                            pos: 0,
                            message: format!("operator - unsupported for {:?}", ty),
                        });
                    }
                    let result_ty = ty.clone();
                    let ty = base;
                    let zero = alloc(next)?;
                    if ty == Type::I32 {
                        out.push(IrInstr::LoadI32 { dst: zero, val: 0 });
                    } else if ty == Type::Fx {
                        out.push(IrInstr::LoadFx { dst: zero, val: 0 });
                    } else {
                        out.push(IrInstr::LoadF64 {
                            dst: zero,
                            val: 0.0,
                        });
                    }
                    let dst = alloc(next)?;
                    if ty == Type::I32 {
                        out.push(IrInstr::SubI32 {
                            dst,
                            lhs: zero,
                            rhs: src,
                        });
                    } else if ty == Type::Fx {
                        out.push(IrInstr::SubFx {
                            dst,
                            lhs: zero,
                            rhs: src,
                        });
                    } else {
                        out.push(IrInstr::SubF64 {
                            dst,
                            lhs: zero,
                            rhs: src,
                        });
                    }
                    Ok((dst, result_ty))
                }
            }
        }
        Expr::Binary(left, op, right) => {
            // SEP-W5S / RO-09-6: as in the checker, an operand of `*`/`/` is not
            // typed by the result's unit (a literal factor is dimensionless).
            let expected = if matches!(op, BinaryOp::Mul | BinaryOp::Div) {
                expected.map(|t| t.erase_units())
            } else {
                expected
            };
            // SEP-W4: mirrors the checker - an unsuffixed integer literal
            // operand adopts the other operand's wide integer family.
            //
            // The left operand is still evaluated first (source_semantics.md,
            // "Deterministic Evaluation Order"). A literal load has no side
            // effect of its own, but it costs Steps, so emitting it after its
            // peer is observable at a quota boundary. The literal's width is
            // known only once the right operand has been lowered, so:
            // - the literal's result register is allocated before the right
            //   operand, so a function relowered with reclaimed aggregate
            //   registers (#2120) cannot hand it to the right operand;
            // - the right operand is lowered once;
            // - the literal is then lowered into its own buffer against the
            //   right operand's wide family (or the outer expectation), its
            //   last instruction is redirected to the reserved register and
            //   the register it allocated for that is given back, and the
            //   buffer is inserted before the right operand's instructions.
            // The literal's temporaries are allocated after the right operand
            // but are written and consumed inside the literal's own
            // instructions, before any instruction of the right operand runs,
            // and the literal uses exactly as many registers as it would have
            // without this reordering.
            let left_untyped = matches!(int_literal_value(*left, arena), Some((None, _)));
            let right_untyped = matches!(int_literal_value(*right, arena), Some((None, _)));
            let (lr, lt, rr, rt) = if left_untyped
                && !right_untyped
                && closure_state.base_order_oracle
            {
                // The `ccb73432` order, measured only (see `base_order_oracle`).
                let (rr, rt) = lower_expr_with_expected(
                    *right,
                    arena,
                    next,
                    out,
                    env,
                    loop_stack,
                    fn_table,
                    record_table,
                    adt_table,
                    expected.clone(),
                    ret_ty.clone(),
                    closure_state,
                    ownership_events,
                    lowered_locals,
                )?;
                let left_expected = if matches!(rt, Type::Int(_)) {
                    Some(rt.clone())
                } else {
                    expected
                };
                let (lr, lt) = lower_expr_with_expected(
                    *left,
                    arena,
                    next,
                    out,
                    env,
                    loop_stack,
                    fn_table,
                    record_table,
                    adt_table,
                    left_expected,
                    ret_ty,
                    closure_state,
                    ownership_events,
                    lowered_locals,
                )?;
                (lr, lt, rr, rt)
            } else if left_untyped && !right_untyped {
                let left_start = out.len();
                let lr = alloc(next)?;
                // Route C: a spilled literal keeps no register across the
                // right operand; its value waits in a named local slot.
                let spill = closure_state.spill_left_literals.contains(left);
                if spill {
                    *next = lr;
                    closure_state.spill_used_names.push(BTreeSet::new());
                } else {
                    closure_state.held_left_literals.push(*left);
                }
                let held_len = closure_state.held_left_literals.len();
                let outer_peak = std::mem::replace(&mut closure_state.register_peak, *next);
                let right_lowered = lower_expr_with_expected(
                    *right,
                    arena,
                    next,
                    out,
                    env,
                    loop_stack,
                    fn_table,
                    record_table,
                    adt_table,
                    expected.clone(),
                    ret_ty.clone(),
                    closure_state,
                    ownership_events,
                    lowered_locals,
                );
                let right_peak = closure_state.register_peak.max(*next);
                closure_state.register_peak = outer_peak.max(right_peak);
                // Slot names taken inside the right operand: its slots are
                // written and read while this literal's slot would be live.
                let inner_names = if spill {
                    closure_state.spill_used_names.pop().unwrap_or_default()
                } else {
                    BTreeSet::new()
                };
                if !spill {
                    closure_state.held_left_literals.truncate(held_len - 1);
                }
                if !spill
                    && closure_state.reclaim_literal_aggregate_registers
                    && right_peak > VERIFIED_LOCAL_REGISTER_BUDGET
                {
                    // Every held literal is live at that peak, so each spilled
                    // one frees a register there; the outermost first, since
                    // they are held across the most code.
                    let overflow = usize::from(right_peak - VERIFIED_LOCAL_REGISTER_BUDGET);
                    let held = closure_state
                        .held_left_literals
                        .iter()
                        .copied()
                        .chain(std::iter::once(*left));
                    for id in held.take(overflow) {
                        closure_state.spill_requests.insert(id);
                    }
                }
                let (rr, rt) = right_lowered?;
                let left_expected = if matches!(rt, Type::Int(_)) {
                    Some(rt.clone())
                } else {
                    expected
                };
                let mut literal = Vec::new();
                let result_floor = *next;
                let (result, lt) = lower_expr_with_expected(
                    *left,
                    arena,
                    next,
                    &mut literal,
                    env,
                    loop_stack,
                    fn_table,
                    record_table,
                    adt_table,
                    left_expected,
                    ret_ty,
                    closure_state,
                    ownership_events,
                    lowered_locals,
                )?;
                let literal_unredirected = literal.clone();
                if result.checked_add(1) != Some(*next)
                    || !redirect_last_dst(&mut literal, result, lr)
                {
                    return Err(FrontendError {
                        detail: None,
                        pos: 0,
                        message: "internal: unsuffixed left literal did not end in its own result register"
                            .to_string(),
                    });
                }
                *next = result;
                // A constant is loaded again after the right operand. Its first
                // load still runs first, into the right operand's result
                // register: free before the right operand and first written
                // inside it. Not when the right operand starts with a constant
                // load to that register, which O1's `StructuralCleanup` would
                // merge with this one.
                let reload_target = rr;
                let right_first_load = out
                    .get(left_start)
                    .and_then(constant_load)
                    .map(|(_, _, dst)| dst);
                let starts_with_load_to_target = right_first_load == Some(reload_target);
                let mut reload = if spill && !starts_with_load_to_target {
                    rematerialized_constant(&literal, lr)
                } else {
                    None
                };
                if reload.is_some() && !redirect_last_dst(&mut literal, lr, reload_target) {
                    reload = None;
                }
                // Any other spilled literal waits in a local slot named after
                // a callee name this function already interns and that no slot
                // inside the right operand uses (those slots are live while
                // this one is). E: with no such name left, a wide literal's
                // own instructions run again after the right operand instead,
                // so no string is added.
                let mut spill_slot = None;
                let mut replay = None;
                if spill && reload.is_none() {
                    spill_slot = closure_state
                        .spill_slot_names
                        .iter()
                        .find(|name| !inner_names.contains(*name))
                        .cloned();
                    if spill_slot.is_none() {
                        if replayable_wide_literal(&literal_unredirected, result, result_floor) {
                            replay = Some(literal_unredirected);
                        } else if rematerialized_constant(&literal, lr).is_some() {
                            // A constant whose first load could not go to the
                            // right operand's result register (the right
                            // operand starts with a load to it, which O1
                            // would merge). Its first load goes to another
                            // register that is free before the right operand
                            // and not the target of its first load: `lr`, or
                            // the one after it. Both are below the right
                            // operand's peak, so no register is added.
                            let target = if right_first_load != Some(lr) {
                                Some(lr)
                            } else {
                                lr.checked_add(1)
                            }
                            .filter(|t| *t < right_peak);
                            if let Some(target) = target {
                                if target == lr || redirect_last_dst(&mut literal, lr, target) {
                                    reload = rematerialized_constant(&literal, target);
                                }
                            }
                        }
                        if reload.is_none() && replay.is_none() {
                            // No way to give up the register (for example a
                            // one-register right operand that starts with a
                            // load to `lr`, and no callee name). Report the
                            // literal: this lowering is discarded and the
                            // function is lowered again with the literal held,
                            // from a clean state. The instructions below only
                            // let this pass finish; they are never emitted.
                            closure_state.unspillable_left_literals.insert(*left);
                        }
                    }
                }
                let mut taken = inner_names;
                if let Some(name) = &spill_slot {
                    taken.insert(name.clone());
                }
                if let Some(parent) = closure_state.spill_used_names.last_mut() {
                    parent.extend(taken);
                }
                // Each arm splices the literal in front of the right
                // operand's instructions; that moves them (`Vec::splice`), so
                // nested held literals cost time proportional to depth times
                // size. The emitted instruction count stays linear.
                let lr = match (reload, spill_slot, replay) {
                    (Some(mut reload), _, _) => {
                        out.splice(left_start..left_start, literal);
                        let reloaded = alloc(next)?;
                        set_constant_load_dst(&mut reload, reloaded);
                        out.push(reload);
                        reloaded
                    }
                    (None, Some(name), _) => {
                        literal.push(IrInstr::StoreVar {
                            name: name.clone(),
                            src: lr,
                            activation_site: None,
                            write_site: None,
                        });
                        out.splice(left_start..left_start, literal);
                        let reloaded = alloc(next)?;
                        out.push(IrInstr::LoadVar {
                            dst: reloaded,
                            name,
                        });
                        reloaded
                    }
                    (None, None, Some(replay)) => {
                        // The first evaluation runs before the right operand
                        // (its result register given to it as before); the
                        // same instructions run again after it, on the
                        // registers they used the first time. Those were
                        // allocated after the right operand, so the right
                        // operand's result and every held value sit below them.
                        out.splice(left_start..left_start, literal);
                        out.extend(replay);
                        *next = result.checked_add(1).ok_or_else(|| FrontendError {
                            detail: None,
                            pos: 0,
                            message: "internal: register overflow replaying a wide literal"
                                .to_string(),
                        })?;
                        result
                    }
                    (None, None, None) => {
                        out.splice(left_start..left_start, literal);
                        lr
                    }
                };
                (lr, lt, rr, rt)
            } else {
                let (lr, lt) = lower_expr_with_expected(
                    *left,
                    arena,
                    next,
                    out,
                    env,
                    loop_stack,
                    fn_table,
                    record_table,
                    adt_table,
                    expected.clone(),
                    ret_ty.clone(),
                    closure_state,
                    ownership_events,
                    lowered_locals,
                )?;
                // SEP-EVO-W1-D / GAP-06: mirrors the checker - a contextual right
                // operand of `==`/`!=` (`Option::None`, `[]`, `map_empty()`) is
                // lowered against the left operand's type.
                let right_expected = if (right_untyped && matches!(lt, Type::Int(_)))
                    || (matches!(op, BinaryOp::Eq | BinaryOp::Ne)
                        && is_contextual_equality_operand(*right, arena)?)
                {
                    Some(lt.clone())
                } else {
                    expected
                };
                let (rr, rt) = lower_expr_with_expected(
                    *right,
                    arena,
                    next,
                    out,
                    env,
                    loop_stack,
                    fn_table,
                    record_table,
                    adt_table,
                    right_expected,
                    ret_ty,
                    closure_state,
                    ownership_events,
                    lowered_locals,
                )?;
                (lr, lt, rr, rt)
            };
            // SEP-W5S/W5T / RO-09-6: measured arithmetic follows the checker's
            // dimension algebra on every carrier. Units are erased, the
            // carrier's own opcode (and overflow policy) applies, and the result
            // type is the checker's exact unit.
            if matches!(
                op,
                BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div
            ) && (lt.measured_parts().is_some() || rt.measured_parts().is_some())
            {
                let ty = match op {
                    BinaryOp::Mul | BinaryOp::Div => {
                        sm_front::measured_product(&lt, &rt, *op == BinaryOp::Div, arena)?
                    }
                    _ if lt == rt => Some(lt.clone()),
                    _ => None,
                };
                if let Some(ty) = ty {
                    let dst = alloc(next)?;
                    let (lhs, rhs) = (lr, rr);
                    let instr = match (lt.erase_units(), op) {
                        (Type::F64, BinaryOp::Add) => IrInstr::AddF64 { dst, lhs, rhs },
                        (Type::F64, BinaryOp::Sub) => IrInstr::SubF64 { dst, lhs, rhs },
                        (Type::F64, BinaryOp::Mul) => IrInstr::MulF64 { dst, lhs, rhs },
                        (Type::F64, BinaryOp::Div) => IrInstr::DivF64 { dst, lhs, rhs },
                        (Type::I32, BinaryOp::Add) => IrInstr::AddI32 { dst, lhs, rhs },
                        (Type::I32, BinaryOp::Sub) => IrInstr::SubI32 { dst, lhs, rhs },
                        (Type::I32, BinaryOp::Mul) => IrInstr::MulI32 { dst, lhs, rhs },
                        (Type::I32, BinaryOp::Div) => IrInstr::DivI32 { dst, lhs, rhs },
                        (Type::U32, BinaryOp::Add) => IrInstr::AddU32 { dst, lhs, rhs },
                        (Type::U32, BinaryOp::Sub) => IrInstr::SubU32 { dst, lhs, rhs },
                        (Type::U32, BinaryOp::Mul) => IrInstr::MulU32 { dst, lhs, rhs },
                        (Type::U32, BinaryOp::Div) => IrInstr::DivU32 { dst, lhs, rhs },
                        (Type::Fx, BinaryOp::Add) => IrInstr::AddFx { dst, lhs, rhs },
                        (Type::Fx, BinaryOp::Sub) => IrInstr::SubFx { dst, lhs, rhs },
                        (Type::Fx, BinaryOp::Mul) => IrInstr::MulFx { dst, lhs, rhs },
                        (Type::Fx, BinaryOp::Div) => IrInstr::DivFx { dst, lhs, rhs },
                        (other, _) => {
                            return Err(FrontendError {
                                detail: None,
                                pos: 0,
                                message: format!("measured arithmetic unsupported for {other:?}"),
                            })
                        }
                    };
                    out.push(instr);
                    return Ok((dst, ty));
                }
            }
            if lt != rt {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message: format!("operator type mismatch: {:?} vs {:?}", lt, rt),
                });
            }
            let dst = alloc(next)?;
            let erased_lt = lt.erase_units();
            // SEP-W4 (rev32): wide-integer arithmetic, bits and ordering are
            // checked native calls; `==`/`!=` stay CMP_EQ/CMP_NE.
            if matches!(lt, Type::Int(_)) {
                let call = match op {
                    BinaryOp::Add => Some(("$int_add", lr, rr, lt.clone())),
                    BinaryOp::Sub => Some(("$int_sub", lr, rr, lt.clone())),
                    BinaryOp::Mul => Some(("$int_mul", lr, rr, lt.clone())),
                    BinaryOp::Div => Some(("$int_div", lr, rr, lt.clone())),
                    BinaryOp::Mod => Some(("$int_mod", lr, rr, lt.clone())),
                    BinaryOp::BitAnd => Some(("$int_and", lr, rr, lt.clone())),
                    BinaryOp::BitOr => Some(("$int_or", lr, rr, lt.clone())),
                    BinaryOp::BitXor => Some(("$int_xor", lr, rr, lt.clone())),
                    BinaryOp::Shl => Some(("$int_shl", lr, rr, lt.clone())),
                    BinaryOp::Shr => Some(("$int_shr", lr, rr, lt.clone())),
                    BinaryOp::Lt => Some(("$int_lt", lr, rr, Type::Bool)),
                    BinaryOp::Le => Some(("$int_le", lr, rr, Type::Bool)),
                    BinaryOp::Gt => Some(("$int_lt", rr, lr, Type::Bool)),
                    BinaryOp::Ge => Some(("$int_le", rr, lr, Type::Bool)),
                    _ => None,
                };
                if let Some((name, lhs, rhs, ty)) = call {
                    out.push(IrInstr::Call {
                        dst: Some(dst),
                        name: name.to_string(),
                        args: vec![lhs, rhs],
                    });
                    return Ok((dst, ty));
                }
            }
            match op {
                BinaryOp::AndAnd => match lt {
                    Type::Quad => out.push(IrInstr::QAnd {
                        dst,
                        lhs: lr,
                        rhs: rr,
                    }),
                    Type::Bool => out.push(IrInstr::BoolAnd {
                        dst,
                        lhs: lr,
                        rhs: rr,
                    }),
                    _ => {
                        return Err(FrontendError {
                            detail: None,
                            pos: 0,
                            message: format!("operator && unsupported for {:?}", lt),
                        })
                    }
                },
                BinaryOp::OrOr => match lt {
                    Type::Quad => out.push(IrInstr::QOr {
                        dst,
                        lhs: lr,
                        rhs: rr,
                    }),
                    Type::Bool => out.push(IrInstr::BoolOr {
                        dst,
                        lhs: lr,
                        rhs: rr,
                    }),
                    _ => {
                        return Err(FrontendError {
                            detail: None,
                            pos: 0,
                            message: format!("operator || unsupported for {:?}", lt),
                        })
                    }
                },
                BinaryOp::Implies => {
                    if lt != Type::Quad {
                        return Err(FrontendError {
                            detail: None,
                            pos: 0,
                            message: "operator '->' is allowed only for quad".to_string(),
                        });
                    }
                    out.push(IrInstr::QImpl {
                        dst,
                        lhs: lr,
                        rhs: rr,
                    });
                    return Ok((dst, Type::Quad));
                }
                // SEP-W2: Map and Bytes compare structurally through the rev30
                // `$structural_eq` call; every other family keeps CMP_EQ/CMP_NE.
                BinaryOp::Eq | BinaryOp::Ne if matches!(erased_lt, Type::Bytes | Type::Map(_)) => {
                    let negate = matches!(op, BinaryOp::Ne);
                    let eq = if negate { alloc(next)? } else { dst };
                    out.push(IrInstr::Call {
                        dst: Some(eq),
                        name: "$structural_eq".to_string(),
                        args: vec![lr, rr],
                    });
                    if negate {
                        out.push(IrInstr::BoolNot { dst, src: eq });
                    }
                    return Ok((dst, Type::Bool));
                }
                BinaryOp::Eq => {
                    out.push(IrInstr::CmpEq {
                        dst,
                        lhs: lr,
                        rhs: rr,
                    });
                    return Ok((dst, Type::Bool));
                }
                BinaryOp::Ne => {
                    out.push(IrInstr::CmpNe {
                        dst,
                        lhs: lr,
                        rhs: rr,
                    });
                    return Ok((dst, Type::Bool));
                }
                // SEP-W2 (rev31): bit operations and real-number ordering go
                // through the versioned native call table (`rev31_builtin`).
                BinaryOp::BitAnd
                | BinaryOp::BitOr
                | BinaryOp::BitXor
                | BinaryOp::Shl
                | BinaryOp::Shr => {
                    if !matches!(lt, Type::I32 | Type::U32) {
                        return Err(FrontendError {
                            detail: None,
                            pos: 0,
                            message: format!("bit operators require i32 or u32, got {lt:?}"),
                        });
                    }
                    let name = match op {
                        BinaryOp::BitAnd => "$bit_and",
                        BinaryOp::BitOr => "$bit_or",
                        BinaryOp::BitXor => "$bit_xor",
                        BinaryOp::Shl => "$bit_shl",
                        _ => "$bit_shr",
                    };
                    out.push(IrInstr::Call {
                        dst: Some(dst),
                        name: name.to_string(),
                        args: vec![lr, rr],
                    });
                    return Ok((dst, lt));
                }
                // Measured operands (same unit, checked by the typechecker)
                // order by their carrier: compare on the unit-erased type.
                BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge
                    if matches!(erased_lt, Type::F64 | Type::Fx) =>
                {
                    let (name, lhs, rhs) = match op {
                        BinaryOp::Lt => ("$real_lt", lr, rr),
                        BinaryOp::Le => ("$real_le", lr, rr),
                        BinaryOp::Gt => ("$real_lt", rr, lr),
                        _ => ("$real_le", rr, lr),
                    };
                    out.push(IrInstr::Call {
                        dst: Some(dst),
                        name: name.to_string(),
                        args: vec![lhs, rhs],
                    });
                    return Ok((dst, Type::Bool));
                }
                BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge
                    if erased_lt == Type::U32 && rt.erase_units() == Type::U32 =>
                {
                    // SHF-3A2: unsigned ordering; `>`/`>=` swap operands onto
                    // Lt/Le exactly like the i32 lowering below.
                    match op {
                        BinaryOp::Lt => out.push(IrInstr::CmpU32Lt {
                            dst,
                            lhs: lr,
                            rhs: rr,
                        }),
                        BinaryOp::Le => out.push(IrInstr::CmpU32Le {
                            dst,
                            lhs: lr,
                            rhs: rr,
                        }),
                        BinaryOp::Gt => out.push(IrInstr::CmpU32Lt {
                            dst,
                            lhs: rr,
                            rhs: lr,
                        }),
                        BinaryOp::Ge => out.push(IrInstr::CmpU32Le {
                            dst,
                            lhs: rr,
                            rhs: lr,
                        }),
                        _ => unreachable!("covered relational operator arms"),
                    }
                    return Ok((dst, Type::Bool));
                }
                BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge => {
                    if erased_lt != Type::I32 || rt.erase_units() != Type::I32 {
                        return Err(FrontendError {
                            detail: None,
                            pos: 0,
                            message:
                                "relational lowering currently requires same-family i32 or plain (unmeasured) u32 operands"
                                    .to_string(),
                        });
                    }
                    match op {
                        BinaryOp::Lt => out.push(IrInstr::CmpI32Lt {
                            dst,
                            lhs: lr,
                            rhs: rr,
                        }),
                        BinaryOp::Le => out.push(IrInstr::CmpI32Le {
                            dst,
                            lhs: lr,
                            rhs: rr,
                        }),
                        BinaryOp::Gt => out.push(IrInstr::CmpI32Lt {
                            dst,
                            lhs: rr,
                            rhs: lr,
                        }),
                        BinaryOp::Ge => out.push(IrInstr::CmpI32Le {
                            dst,
                            lhs: rr,
                            rhs: lr,
                        }),
                        _ => unreachable!("covered relational operator arms"),
                    }
                    return Ok((dst, Type::Bool));
                }
                BinaryOp::Add => {
                    if lt == Type::U32 {
                        out.push(IrInstr::AddU32 {
                            dst,
                            lhs: lr,
                            rhs: rr,
                        });
                        return Ok((dst, Type::U32));
                    }
                    if lt == Type::Text && rt == Type::Text {
                        out.push(IrInstr::ConcatText {
                            dst,
                            lhs: lr,
                            rhs: rr,
                        });
                        return Ok((dst, Type::Text));
                    }
                    if lt == Type::I32 {
                        out.push(IrInstr::AddI32 {
                            dst,
                            lhs: lr,
                            rhs: rr,
                        });
                        return Ok((dst, Type::I32));
                    }
                    if lt == Type::Fx {
                        out.push(IrInstr::AddFx {
                            dst,
                            lhs: lr,
                            rhs: rr,
                        });
                        return Ok((dst, Type::Fx));
                    }
                    if matches!(lt.measured_parts(), Some((_, _))) && erased_lt != Type::F64 {
                        return Err(FrontendError {
                            detail: None,
                            pos: 0,
                            message: format!("operator + unsupported for {:?}", lt),
                        });
                    }
                    if erased_lt != Type::F64 {
                        return Err(FrontendError {
                            detail: None,
                            pos: 0,
                            message: format!("operator + unsupported for {:?}", lt),
                        });
                    }
                    out.push(IrInstr::AddF64 {
                        dst,
                        lhs: lr,
                        rhs: rr,
                    });
                    return Ok((dst, lt));
                }
                BinaryOp::Sub => {
                    if lt == Type::U32 {
                        out.push(IrInstr::SubU32 {
                            dst,
                            lhs: lr,
                            rhs: rr,
                        });
                        return Ok((dst, Type::U32));
                    }
                    if lt == Type::I32 {
                        out.push(IrInstr::SubI32 {
                            dst,
                            lhs: lr,
                            rhs: rr,
                        });
                        return Ok((dst, Type::I32));
                    }
                    if lt == Type::Fx {
                        out.push(IrInstr::SubFx {
                            dst,
                            lhs: lr,
                            rhs: rr,
                        });
                        return Ok((dst, Type::Fx));
                    }
                    if matches!(lt.measured_parts(), Some((_, _))) && erased_lt != Type::F64 {
                        return Err(FrontendError {
                            detail: None,
                            pos: 0,
                            message: format!("operator - unsupported for {:?}", lt),
                        });
                    }
                    if erased_lt != Type::F64 {
                        return Err(FrontendError {
                            detail: None,
                            pos: 0,
                            message: format!("operator - unsupported for {:?}", lt),
                        });
                    }
                    out.push(IrInstr::SubF64 {
                        dst,
                        lhs: lr,
                        rhs: rr,
                    });
                    return Ok((dst, lt));
                }
                BinaryOp::Mul => {
                    if lt == Type::U32 {
                        out.push(IrInstr::MulU32 {
                            dst,
                            lhs: lr,
                            rhs: rr,
                        });
                        return Ok((dst, Type::U32));
                    }
                    if lt == Type::I32 {
                        out.push(IrInstr::MulI32 {
                            dst,
                            lhs: lr,
                            rhs: rr,
                        });
                        return Ok((dst, Type::I32));
                    }
                    if lt == Type::Fx {
                        out.push(IrInstr::MulFx {
                            dst,
                            lhs: lr,
                            rhs: rr,
                        });
                        return Ok((dst, Type::Fx));
                    }
                    if lt.measured_parts().is_some() {
                        return Err(FrontendError {
                            detail: None,
                            pos: 0,
                            message:
                                "*, /, % on unit-carrying values are rejected in the first-wave units surface"
                                    .to_string(),
                        });
                    }
                    if lt != Type::F64 {
                        return Err(FrontendError {
                            detail: None,
                            pos: 0,
                            message: format!("operator * unsupported for {:?}", lt),
                        });
                    }
                    out.push(IrInstr::MulF64 {
                        dst,
                        lhs: lr,
                        rhs: rr,
                    });
                    return Ok((dst, Type::F64));
                }
                BinaryOp::Div | BinaryOp::Mod => {
                    if lt == Type::U32 {
                        if *op == BinaryOp::Div {
                            out.push(IrInstr::DivU32 {
                                dst,
                                lhs: lr,
                                rhs: rr,
                            });
                        } else {
                            out.push(IrInstr::ModU32 {
                                dst,
                                lhs: lr,
                                rhs: rr,
                            });
                        }
                        return Ok((dst, Type::U32));
                    }
                    if lt == Type::I32 {
                        if *op == BinaryOp::Div {
                            out.push(IrInstr::DivI32 {
                                dst,
                                lhs: lr,
                                rhs: rr,
                            });
                        } else {
                            out.push(IrInstr::ModI32 {
                                dst,
                                lhs: lr,
                                rhs: rr,
                            });
                        }
                        return Ok((dst, Type::I32));
                    }
                    if lt == Type::Fx && *op == BinaryOp::Div {
                        out.push(IrInstr::DivFx {
                            dst,
                            lhs: lr,
                            rhs: rr,
                        });
                        return Ok((dst, Type::Fx));
                    }
                    if lt.measured_parts().is_some() {
                        return Err(FrontendError {
                            detail: None,
                            pos: 0,
                            message:
                                "*, /, % on unit-carrying values are rejected in the first-wave units surface"
                                    .to_string(),
                        });
                    }
                    if lt != Type::F64 || *op == BinaryOp::Mod {
                        return Err(FrontendError {
                            detail: None,
                            pos: 0,
                            message: format!(
                                "operator {} unsupported for {:?}",
                                if *op == BinaryOp::Div { "/" } else { "%" },
                                lt
                            ),
                        });
                    }
                    out.push(IrInstr::DivF64 {
                        dst,
                        lhs: lr,
                        rhs: rr,
                    });
                    return Ok((dst, Type::F64));
                }
            }
            Ok((dst, lt))
        }
        // S2043 CP05: `if let PAT = v { A } else { B }` lowers exactly as
        // `match v { PAT => { A } _ => { B } }` - the scrutinee is evaluated
        // once, PAT's bindings exist only in A, and B is the explicit
        // default. The type checker already checks `if let` through the same
        // arm-environment helper `match` arms use, so the lowered ownership
        // events agree with it. No new instruction is introduced.
        Expr::IfLet(if_let) => {
            // A bare `_` pattern is irrefutable and binds nothing, for every
            // scrutinee type (the type checker admits any): evaluate the
            // scrutinee once, as `let _ = v;` does, then the THEN block. It
            // must not go through `match` lowering, whose scrutinee-family
            // restriction does not apply to an irrefutable pattern.
            if if_let.pattern == MatchPattern::Wildcard {
                lower_expr(
                    if_let.value,
                    arena,
                    next,
                    out,
                    env,
                    loop_stack,
                    fn_table,
                    record_table,
                    adt_table,
                    ret_ty.clone(),
                    closure_state,
                    ownership_events,
                    lowered_locals,
                )?;
                // #2053: ELSE is never lowered here, but its tail keeps the
                // ownership events the equivalent `match` default records
                // (frame-scoped Borrow v0; Adversarial Review 3). It sees
                // only the enclosing scope, which is fully bound.
                append_record_update_write_events_from_expr(
                    if_let.else_block.tail,
                    arena,
                    ownership_events,
                    lowered_locals,
                )?;
                return lower_value_block_expr(
                    &if_let.then_block,
                    arena,
                    next,
                    out,
                    env,
                    loop_stack,
                    fn_table,
                    record_table,
                    adt_table,
                    expected,
                    ret_ty,
                    closure_state,
                    ownership_events,
                    lowered_locals,
                );
            }
            lower_match_expr(
                &if_let_as_match(if_let),
                arena,
                next,
                out,
                env,
                loop_stack,
                fn_table,
                record_table,
                adt_table,
                expected,
                ret_ty,
                closure_state,
                ownership_events,
                lowered_locals,
            )
        }
    }
}

/// S2043 CP05: `if let P = v { A } else { B }` as `match v { P => { A }
/// _ => { B } }`. The one desugaring both lowering and the ownership prescan
/// use, so an `if let` and its `match` cannot drift apart.
fn if_let_as_match(if_let: &IfLetExpr) -> MatchExpr {
    MatchExpr {
        scrutinee: if_let.value,
        arms: vec![MatchExprArm {
            pat: if_let.pattern.clone(),
            guard: None,
            block: if_let.then_block.clone(),
        }],
        default: Some(if_let.else_block.clone()),
    }
}

fn bind_tuple_items(
    items: &[TuplePatternItem],
    tuple_reg: u16,
    tuple_ty: &Type,
    tuple_path: Option<&SequenceOwnershipPath>,
    arena: &AstArena,
    next: &mut u16,
    out: &mut Vec<IrInstr>,
    ownership_events: &mut Vec<OwnershipPathEvent>,
    lowered_locals: &mut LoweredLocalEnv,
    env: &mut ScopeEnv,
) -> Result<(), FrontendError> {
    let Type::Tuple(item_tys) = tuple_ty else {
        return Err(FrontendError {
            detail: None,
            pos: 0,
            message: "tuple destructuring bind requires tuple value".to_string(),
        });
    };
    if item_tys.len() != items.len() {
        return Err(FrontendError {
            detail: None,
            pos: 0,
            message: format!(
                "tuple destructuring bind arity mismatch: expected {}, got {}",
                items.len(),
                item_tys.len()
            ),
        });
    }
    let is_dynamic_fallback = tuple_path.is_some_and(SequenceOwnershipPath::is_dynamic_fallback);
    let mut emitted_dynamic_root = false;
    for (index, (item, item_ty)) in items.iter().zip(item_tys.iter()).enumerate() {
        let (name, capture) = match item {
            TuplePatternItem::Bind { name, capture } => (*name, *capture),
            TuplePatternItem::Discard => continue,
            TuplePatternItem::QuadLiteral(_) => {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message:
                        "quad literal tuple patterns currently require let-else; plain tuple destructuring bind supports only name/_/ref items"
                            .to_string(),
                })
            }
            TuplePatternItem::Nested(_) => {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message:
                        "nested tuple patterns are not yet supported in plain let bindings; use let-else form"
                            .to_string(),
                })
            }
        };
        let reg = alloc(next)?;
        let index = u16::try_from(index).map_err(|_| FrontendError {
            detail: None,
            pos: 0,
            message: "tuple destructuring bind index exceeds v0 limit".to_string(),
        })?;
        out.push(IrInstr::TupleGet {
            dst: reg,
            src: tuple_reg,
            index,
        });
        env.insert(name, item_ty.clone());
        let activation_site = if capture == sm_front::types::CaptureMode::Borrow
            && tuple_path.is_some()
            && (!is_dynamic_fallback || !emitted_dynamic_root)
        {
            Some(lowered_locals.fresh_activation_site()?)
        } else {
            None
        };
        out.push(IrInstr::StoreVar {
            name: lowered_locals.bind(arena, name)?,
            src: reg,
            activation_site,
            write_site: None,
        });
        if capture == sm_front::types::CaptureMode::Borrow {
            if let Some(tuple_path) = tuple_path {
                if is_dynamic_fallback {
                    if !emitted_dynamic_root {
                        ownership_events.push(OwnershipPathEvent {
                            kind: OwnershipPathEventKind::Borrow,
                            path: tuple_path.as_path().clone(),
                            activation_site,
                            write_site: None,
                        });
                        emitted_dynamic_root = true;
                    }
                } else {
                    ownership_events.push(OwnershipPathEvent {
                        kind: OwnershipPathEventKind::Borrow,
                        path: tuple_path.as_path().tuple_index(index),
                        activation_site,
                        write_site: None,
                    });
                }
            }
        }
    }
    Ok(())
}

fn bind_record_items(
    record_name: SymbolId,
    items: &[RecordPatternItem],
    record_reg: u16,
    record_ty: &Type,
    record_path: Option<&AccessPath>,
    arena: &AstArena,
    next: &mut u16,
    out: &mut Vec<IrInstr>,
    ownership_events: &mut Vec<OwnershipPathEvent>,
    lowered_locals: &mut LoweredLocalEnv,
    env: &mut ScopeEnv,
    record_table: &RecordTable,
    _adt_table: &AdtTable,
) -> Result<(), FrontendError> {
    // SEP-W4: a pattern names the template; the value is its instance.
    let record_name = match record_ty {
        Type::Record(value)
            if sm_front::nominal_generics::nominal_base(arena, *value) == record_name =>
        {
            *value
        }
        _ => record_name,
    };
    if *record_ty != Type::Record(record_name) {
        return Err(FrontendError {
            detail: None,
            pos: 0,
            message: format!(
                "record destructuring bind requires value of type '{}', got {:?}",
                resolve_symbol_name(arena, record_name)?,
                record_ty
            ),
        });
    }
    let record = record_table.get(&record_name).ok_or(FrontendError {
        detail: None,
        pos: 0,
        message: format!(
            "unknown record type '{}' in record destructuring bind",
            resolve_symbol_name(arena, record_name)?
        ),
    })?;
    for item in items {
        let (index, field) = record
            .fields
            .iter()
            .enumerate()
            .find(|(_, field)| field.name == item.field)
            .ok_or(FrontendError {
                detail: None,
                pos: 0,
                message: format!(
                    "record type '{}' has no field named '{}' in destructuring bind",
                    resolve_symbol_name(arena, record_name)?,
                    resolve_symbol_name(arena, item.field)?
                ),
            })?;
        let reg = alloc(next)?;
        let index = u16::try_from(index).map_err(|_| FrontendError {
            detail: None,
            pos: 0,
            message: "record destructuring bind index exceeds v0 limit".to_string(),
        })?;
        out.push(IrInstr::RecordGet {
            dst: reg,
            src: record_reg,
            record_name: resolve_symbol_name(arena, record_name)?.to_string(),
            index,
        });
        match item.target {
            RecordPatternTarget::Bind {
                name: target,
                capture,
            } => {
                env.insert(target, field.ty.clone());
                let activation_site =
                    if capture == sm_front::types::CaptureMode::Borrow && record_path.is_some() {
                        Some(lowered_locals.fresh_activation_site()?)
                    } else {
                        None
                    };
                out.push(IrInstr::StoreVar {
                    name: lowered_locals.bind(arena, target)?,
                    src: reg,
                    activation_site,
                    write_site: None,
                });
                if capture == sm_front::types::CaptureMode::Borrow {
                    if let Some(record_path) = record_path {
                        ownership_events.push(OwnershipPathEvent {
                            kind: OwnershipPathEventKind::Borrow,
                            path: record_path.field(item.field),
                            activation_site,
                            write_site: None,
                        });
                    }
                }
            }
            RecordPatternTarget::Discard => {}
            RecordPatternTarget::QuadLiteral(_) => {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message:
                        "quad literal record field patterns currently require let-else; plain record destructuring bind supports only name/_ items"
                            .to_string(),
                });
            }
        }
    }
    Ok(())
}

fn bind_let_else_record_items(
    record_name: SymbolId,
    items: &[RecordPatternItem],
    record_reg: u16,
    record_ty: &Type,
    record_path: Option<&AccessPath>,
    else_return: Option<ExprId>,
    contract_ensures: &[ExprId],
    contract_result_symbol: Option<SymbolId>,
    contract_invariants: &[ExprId],
    contract_invariant_result_symbol: Option<SymbolId>,
    arena: &AstArena,
    next: &mut u16,
    out: &mut Vec<IrInstr>,
    ownership_events: &mut Vec<OwnershipPathEvent>,
    lowered_locals: &mut LoweredLocalEnv,
    env: &mut ScopeEnv,
    loop_stack: &mut Vec<LoopLoweringFrame>,
    fn_table: &FnTable,
    record_table: &RecordTable,
    adt_table: &AdtTable,
    ret_ty: Type,
    closure_state: &mut ClosureLoweringState,
) -> Result<(), FrontendError> {
    // SEP-W4: a pattern names the template; the value is its instance.
    let record_name = match record_ty {
        Type::Record(value)
            if sm_front::nominal_generics::nominal_base(arena, *value) == record_name =>
        {
            *value
        }
        _ => record_name,
    };
    if *record_ty != Type::Record(record_name) {
        return Err(FrontendError {
            detail: None,
            pos: 0,
            message: format!(
                "record let-else requires value of type '{}', got {:?}",
                resolve_symbol_name(arena, record_name)?,
                record_ty
            ),
        });
    }
    let record = record_table.get(&record_name).ok_or(FrontendError {
        detail: None,
        pos: 0,
        message: format!(
            "unknown record type '{}' in record let-else",
            resolve_symbol_name(arena, record_name)?
        ),
    })?;
    let pattern_id = alloc_loop_expr_id(next);
    let mut deferred_binds = Vec::new();
    let mut saw_refutable_item = false;
    for item in items {
        let (index, field) = record
            .fields
            .iter()
            .enumerate()
            .find(|(_, field)| field.name == item.field)
            .ok_or(FrontendError {
                detail: None,
                pos: 0,
                message: format!(
                    "record type '{}' has no field named '{}' in let-else",
                    resolve_symbol_name(arena, record_name)?,
                    resolve_symbol_name(arena, item.field)?
                ),
            })?;
        let reg = alloc(next)?;
        let index = u16::try_from(index).map_err(|_| FrontendError {
            detail: None,
            pos: 0,
            message: "record let-else index exceeds v0 limit".to_string(),
        })?;
        out.push(IrInstr::RecordGet {
            dst: reg,
            src: record_reg,
            record_name: resolve_symbol_name(arena, record_name)?.to_string(),
            index,
        });
        match item.target {
            RecordPatternTarget::Bind {
                name: target,
                capture,
            } => {
                let activation_site =
                    if capture == sm_front::types::CaptureMode::Borrow && record_path.is_some() {
                        Some(lowered_locals.fresh_activation_site()?)
                    } else {
                        None
                    };
                deferred_binds.push((target, reg, field.ty.clone(), activation_site));
                if capture == sm_front::types::CaptureMode::Borrow {
                    if let Some(record_path) = record_path {
                        ownership_events.push(OwnershipPathEvent {
                            kind: OwnershipPathEventKind::Borrow,
                            path: record_path.field(item.field),
                            activation_site,
                            write_site: None,
                        });
                    }
                }
            }
            RecordPatternTarget::Discard => {}
            RecordPatternTarget::QuadLiteral(pat) => {
                saw_refutable_item = true;
                if field.ty != Type::Quad {
                    return Err(FrontendError {
                        detail: None,
                        pos: 0,
                        message: format!(
                            "record let-else literal pattern requires quad field, got {:?}",
                            field.ty
                        ),
                    });
                }
                let lit_reg = alloc(next)?;
                out.push(IrInstr::LoadQ {
                    dst: lit_reg,
                    val: pat,
                });
                let cmp_reg = alloc(next)?;
                out.push(IrInstr::CmpEq {
                    dst: cmp_reg,
                    lhs: reg,
                    rhs: lit_reg,
                });
                let continue_label = format!("let_else_record_{}_field_{}_ok", pattern_id, index);
                out.push(IrInstr::JmpIf {
                    cond: cmp_reg,
                    label: continue_label.clone(),
                });
                lower_return_payload(
                    else_return,
                    contract_ensures,
                    contract_result_symbol,
                    contract_invariants,
                    contract_invariant_result_symbol,
                    arena,
                    next,
                    out,
                    env,
                    loop_stack,
                    fn_table,
                    record_table,
                    adt_table,
                    ret_ty.clone(),
                    closure_state,
                    ownership_events,
                    lowered_locals,
                )?;
                out.push(IrInstr::Label {
                    name: continue_label,
                });
            }
        }
    }
    if !saw_refutable_item {
        return Err(FrontendError {
            detail: None,
            pos: 0,
            message: "record let-else requires at least one refutable quad literal field pattern"
                .to_string(),
        });
    }
    for (name, reg, item_ty, activation_site) in deferred_binds {
        env.insert(name, item_ty);
        out.push(IrInstr::StoreVar {
            name: lowered_locals.bind(arena, name)?,
            src: reg,
            activation_site,
            write_site: None,
        });
    }
    Ok(())
}

fn assign_tuple_items(
    items: &[Option<SymbolId>],
    tuple_reg: u16,
    tuple_ty: &Type,
    arena: &AstArena,
    next: &mut u16,
    out: &mut Vec<IrInstr>,
    ownership_events: &mut Vec<OwnershipPathEvent>,
    lowered_locals: &mut LoweredLocalEnv,
    env: &ScopeEnv,
) -> Result<(), FrontendError> {
    let Type::Tuple(item_tys) = tuple_ty else {
        return Err(FrontendError {
            detail: None,
            pos: 0,
            message: "tuple destructuring assignment requires tuple value".to_string(),
        });
    };
    if item_tys.len() != items.len() {
        return Err(FrontendError {
            detail: None,
            pos: 0,
            message: format!(
                "tuple destructuring assignment arity mismatch: expected {}, got {}",
                items.len(),
                item_tys.len()
            ),
        });
    }
    for (index, (item, item_ty)) in items.iter().zip(item_tys.iter()).enumerate() {
        let Some(name) = item else {
            continue;
        };
        let target_ty = env.get(*name).ok_or(FrontendError {
            detail: None,
            pos: 0,
            message: format!(
                "unknown tuple assignment target '{}'",
                resolve_symbol_name(arena, *name)?
            ),
        })?;
        if env.is_const(*name)? {
            return Err(FrontendError {
                detail: None,
                pos: 0,
                message: format!(
                    "cannot assign to const binding '{}' in tuple destructuring assignment",
                    resolve_symbol_name(arena, *name)?
                ),
            });
        }
        if target_ty != *item_ty {
            return Err(FrontendError {
                detail: None,
                pos: 0,
                message: format!(
                    "type mismatch in tuple assignment to '{}': {:?} vs {:?}",
                    resolve_symbol_name(arena, *name)?,
                    target_ty,
                    item_ty
                ),
            });
        }
        let reg = alloc(next)?;
        let index = u16::try_from(index).map_err(|_| FrontendError {
            detail: None,
            pos: 0,
            message: "tuple destructuring assignment index exceeds v0 limit".to_string(),
        })?;
        out.push(IrInstr::TupleGet {
            dst: reg,
            src: tuple_reg,
            index,
        });
        // #1891 Checkpoint W2A, producer A: mint one fresh `WriteSiteId` per
        // non-discarded item, attached directly (same `w`) to this exact
        // `StoreVar` and its paired `Write` event - never correlated later
        // by binding/root identity, which item 3 of #1726's own audit
        // already proved insufficient (the same binding may have multiple
        // StoreVars).
        let w = lowered_locals.fresh_write_site()?;
        out.push(IrInstr::StoreVar {
            name: lowered_locals.resolve(arena, *name)?,
            src: reg,
            activation_site: None,
            write_site: Some(w),
        });
        ownership_events.push(OwnershipPathEvent {
            kind: OwnershipPathEventKind::Write,
            path: AccessPath::new(lowered_locals.resolve(arena, *name)?),
            activation_site: None,
            write_site: Some(w),
        });
    }
    Ok(())
}

/// SEP-W3 (GAP-04 loop cost): `static_inclusive` is `Some` when the range
/// operand is a literal `a..b` / `a..=b`; the loop then tests only the one
/// bound that applies instead of branching on the runtime inclusive flag every
/// iteration (5 fewer instructions per exclusive iteration, 3 per inclusive).
/// Same iteration sequence and the same overflow-free stop rule.
fn lower_for_range_stmt_from_reg(
    name: SymbolId,
    range_reg: u16,
    static_inclusive: Option<bool>,
    body: &[StmtId],
    arena: &AstArena,
    ctx: &mut LoweringCtx,
    env: &mut ScopeEnv,
    ret_ty: Type,
    fn_table: &FnTable,
    record_table: &RecordTable,
    adt_table: &AdtTable,
) -> Result<(), FrontendError> {
    let id = ctx.next_if_id();
    let current_name = format!("__for_range_{}_current", id);
    let start_reg = alloc(&mut ctx.next_reg)?;
    let end_reg = alloc(&mut ctx.next_reg)?;
    let inclusive_reg = alloc(&mut ctx.next_reg)?;
    let one_reg = alloc(&mut ctx.next_reg)?;
    let cmp_reg = alloc(&mut ctx.next_reg)?;
    let stop_cmp_reg = alloc(&mut ctx.next_reg)?;
    let stop_reg = alloc(&mut ctx.next_reg)?;

    ctx.instrs.push(IrInstr::TupleGet {
        dst: start_reg,
        src: range_reg,
        index: 0,
    });
    ctx.instrs.push(IrInstr::TupleGet {
        dst: end_reg,
        src: range_reg,
        index: 1,
    });
    if static_inclusive.is_none() {
        ctx.instrs.push(IrInstr::TupleGet {
            dst: inclusive_reg,
            src: range_reg,
            index: 2,
        });
    }
    ctx.instrs.push(IrInstr::LoadI32 {
        dst: one_reg,
        val: 1,
    });
    ctx.instrs.push(IrInstr::StoreVar {
        name: current_name.clone(),
        src: start_reg,
        activation_site: None,
        write_site: None,
    });

    let test_label = format!("for_range_{}_test", id);
    let inclusive_label = format!("for_range_{}_inclusive", id);
    let exclusive_label = format!("for_range_{}_exclusive", id);
    let body_label = format!("for_range_{}_body", id);
    let end_label = format!("for_range_{}_end", id);

    ctx.instrs.push(IrInstr::Label {
        name: test_label.clone(),
    });
    let current_reg = alloc(&mut ctx.next_reg)?;
    ctx.instrs.push(IrInstr::LoadVar {
        dst: current_reg,
        name: current_name.clone(),
    });
    match static_inclusive {
        Some(inclusive) => {
            ctx.instrs.push(if inclusive {
                IrInstr::CmpI32Le {
                    dst: cmp_reg,
                    lhs: current_reg,
                    rhs: end_reg,
                }
            } else {
                IrInstr::CmpI32Lt {
                    dst: cmp_reg,
                    lhs: current_reg,
                    rhs: end_reg,
                }
            });
            ctx.instrs.push(IrInstr::JmpIf {
                cond: cmp_reg,
                label: body_label.clone(),
            });
            ctx.instrs.push(IrInstr::Jmp {
                label: end_label.clone(),
            });
        }
        None => {
            ctx.instrs.push(IrInstr::JmpIf {
                cond: inclusive_reg,
                label: inclusive_label.clone(),
            });
            ctx.instrs.push(IrInstr::Jmp {
                label: exclusive_label.clone(),
            });

            ctx.instrs.push(IrInstr::Label {
                name: inclusive_label,
            });
            ctx.instrs.push(IrInstr::CmpI32Le {
                dst: cmp_reg,
                lhs: current_reg,
                rhs: end_reg,
            });
            ctx.instrs.push(IrInstr::JmpIf {
                cond: cmp_reg,
                label: body_label.clone(),
            });
            ctx.instrs.push(IrInstr::Jmp {
                label: end_label.clone(),
            });

            ctx.instrs.push(IrInstr::Label {
                name: exclusive_label,
            });
            ctx.instrs.push(IrInstr::CmpI32Lt {
                dst: cmp_reg,
                lhs: current_reg,
                rhs: end_reg,
            });
            ctx.instrs.push(IrInstr::JmpIf {
                cond: cmp_reg,
                label: body_label.clone(),
            });
            ctx.instrs.push(IrInstr::Jmp {
                label: end_label.clone(),
            });
        }
    }

    ctx.instrs.push(IrInstr::Label { name: body_label });
    let mut body_env = env.clone();
    body_env.push_scope();
    body_env.insert_const(name, Type::I32);
    ctx.lowered_locals.push_scope();
    let loop_name = ctx.lowered_locals.bind(arena, name)?;
    ctx.instrs.push(IrInstr::StoreVar {
        name: loop_name,
        src: current_reg,
        activation_site: None,
        write_site: None,
    });
    for stmt in body {
        lower_stmt(
            *stmt,
            arena,
            ctx,
            &mut body_env,
            ret_ty.clone(),
            fn_table,
            record_table,
            adt_table,
        )?;
    }
    body_env.pop_scope();
    ctx.lowered_locals.pop_scope();

    let reload_reg = alloc(&mut ctx.next_reg)?;
    let next_reg = alloc(&mut ctx.next_reg)?;
    ctx.instrs.push(IrInstr::LoadVar {
        dst: reload_reg,
        name: current_name.clone(),
    });
    match static_inclusive {
        // Exclusive: `current < end` held at the test, so `current + 1`
        // cannot overflow and the next test stops the loop.
        Some(false) => {}
        Some(true) => {
            ctx.instrs.push(IrInstr::CmpEq {
                dst: stop_cmp_reg,
                lhs: reload_reg,
                rhs: end_reg,
            });
            ctx.instrs.push(IrInstr::JmpIf {
                cond: stop_cmp_reg,
                label: end_label.clone(),
            });
        }
        None => {
            ctx.instrs.push(IrInstr::CmpEq {
                dst: stop_cmp_reg,
                lhs: reload_reg,
                rhs: end_reg,
            });
            ctx.instrs.push(IrInstr::BoolAnd {
                dst: stop_reg,
                lhs: stop_cmp_reg,
                rhs: inclusive_reg,
            });
            ctx.instrs.push(IrInstr::JmpIf {
                cond: stop_reg,
                label: end_label.clone(),
            });
        }
    }
    ctx.instrs.push(IrInstr::AddI32 {
        dst: next_reg,
        lhs: reload_reg,
        rhs: one_reg,
    });
    ctx.instrs.push(IrInstr::StoreVar {
        name: current_name,
        src: next_reg,
        activation_site: None,
        write_site: None,
    });
    ctx.instrs.push(IrInstr::Jmp { label: test_label });
    ctx.instrs.push(IrInstr::Label { name: end_label });
    Ok(())
}

fn lower_for_range_stmt(
    name: SymbolId,
    range: ExprId,
    body: &[StmtId],
    arena: &AstArena,
    ctx: &mut LoweringCtx,
    env: &mut ScopeEnv,
    ret_ty: Type,
    fn_table: &FnTable,
    record_table: &RecordTable,
    adt_table: &AdtTable,
) -> Result<(), FrontendError> {
    let (range_reg, range_ty) = lower_expr_with_expected(
        range,
        arena,
        &mut ctx.next_reg,
        &mut ctx.instrs,
        env,
        &mut ctx.loop_stack,
        fn_table,
        record_table,
        adt_table,
        Some(Type::RangeI32),
        ret_ty.clone(),
        &mut ctx.closure_state,
        &mut ctx.ownership_events,
        &mut ctx.lowered_locals,
    )?;
    if range_ty != Type::RangeI32 {
        return Err(FrontendError {
            detail: None,
            pos: 0,
            message: "for-range currently requires i32 range expression".to_string(),
        });
    }
    let static_inclusive = match arena.expr(range) {
        Expr::Range(range_expr) => Some(range_expr.inclusive),
        _ => None,
    };
    lower_for_range_stmt_from_reg(
        name,
        range_reg,
        static_inclusive,
        body,
        arena,
        ctx,
        env,
        ret_ty,
        fn_table,
        record_table,
        adt_table,
    )
}

fn lower_while_stmt(
    condition: ExprId,
    body: &[StmtId],
    arena: &AstArena,
    ctx: &mut LoweringCtx,
    env: &mut ScopeEnv,
    ret_ty: Type,
    fn_table: &FnTable,
    record_table: &RecordTable,
    adt_table: &AdtTable,
) -> Result<(), FrontendError> {
    append_record_update_write_events_from_expr(
        condition,
        arena,
        &mut ctx.ownership_events,
        &ctx.lowered_locals,
    )?;
    let id = ctx.next_if_id();
    let test_label = format!("while_{}_test", id);
    let body_label = format!("while_{}_body", id);
    let end_label = format!("while_{}_end", id);

    ctx.loop_stack.push(LoopLoweringFrame {
        kind: LoopLoweringFrameKind::Control,
        end_label: end_label.clone(),
        continue_label: test_label.clone(),
        result_name: String::new(),
        result_ty: None,
        expected_ty: None,
    });

    ctx.instrs.push(IrInstr::Label {
        name: test_label.clone(),
    });
    let (cond_reg, cond_ty) = lower_expr(
        condition,
        arena,
        &mut ctx.next_reg,
        &mut ctx.instrs,
        env,
        &mut ctx.loop_stack,
        fn_table,
        record_table,
        adt_table,
        ret_ty.clone(),
        &mut ctx.closure_state,
        &mut ctx.ownership_events,
        &mut ctx.lowered_locals,
    )?;
    if cond_ty != Type::Bool {
        return Err(FrontendError {
            detail: None,
            pos: 0,
            message: "while condition must be bool".to_string(),
        });
    }

    ctx.instrs.push(IrInstr::JmpIf {
        cond: cond_reg,
        label: body_label.clone(),
    });
    ctx.instrs.push(IrInstr::Jmp {
        label: end_label.clone(),
    });

    ctx.instrs.push(IrInstr::Label { name: body_label });
    let mut body_env = env.clone();
    body_env.push_scope();
    ctx.lowered_locals.push_scope();
    for stmt in body {
        lower_stmt(
            *stmt,
            arena,
            ctx,
            &mut body_env,
            ret_ty.clone(),
            fn_table,
            record_table,
            adt_table,
        )?;
    }
    body_env.pop_scope();
    ctx.lowered_locals.pop_scope();
    let _ = ctx.loop_stack.pop().expect("control loop frame must exist");
    ctx.instrs.push(IrInstr::Jmp { label: test_label });
    ctx.instrs.push(IrInstr::Label { name: end_label });
    Ok(())
}

fn lower_statement_loop(
    body: &[StmtId],
    arena: &AstArena,
    ctx: &mut LoweringCtx,
    env: &mut ScopeEnv,
    ret_ty: Type,
    fn_table: &FnTable,
    record_table: &RecordTable,
    adt_table: &AdtTable,
) -> Result<(), FrontendError> {
    let id = ctx.next_if_id();
    let start_label = format!("loop_stmt_{}_start", id);
    let end_label = format!("loop_stmt_{}_end", id);
    ctx.loop_stack.push(LoopLoweringFrame {
        kind: LoopLoweringFrameKind::Control,
        end_label: end_label.clone(),
        continue_label: start_label.clone(),
        result_name: String::new(),
        result_ty: None,
        expected_ty: None,
    });
    ctx.instrs.push(IrInstr::Label {
        name: start_label.clone(),
    });
    let mut body_env = env.clone();
    body_env.push_scope();
    ctx.lowered_locals.push_scope();
    for stmt in body {
        lower_stmt(
            *stmt,
            arena,
            ctx,
            &mut body_env,
            ret_ty.clone(),
            fn_table,
            record_table,
            adt_table,
        )?;
    }
    body_env.pop_scope();
    ctx.lowered_locals.pop_scope();
    let _ = ctx.loop_stack.pop().expect("control loop frame must exist");
    ctx.instrs.push(IrInstr::Jmp { label: start_label });
    ctx.instrs.push(IrInstr::Label { name: end_label });
    Ok(())
}

fn lower_for_each_stmt(
    name: SymbolId,
    iterable: ExprId,
    trait_name: SymbolId,
    body: &[StmtId],
    arena: &AstArena,
    ctx: &mut LoweringCtx,
    env: &mut ScopeEnv,
    ret_ty: Type,
    fn_table: &FnTable,
    record_table: &RecordTable,
    adt_table: &AdtTable,
) -> Result<(), FrontendError> {
    let (iterable_reg, iterable_ty) = lower_expr(
        iterable,
        arena,
        &mut ctx.next_reg,
        &mut ctx.instrs,
        env,
        &mut ctx.loop_stack,
        fn_table,
        record_table,
        adt_table,
        ret_ty.clone(),
        &mut ctx.closure_state,
        &mut ctx.ownership_events,
        &mut ctx.lowered_locals,
    )?;
    if iterable_ty == Type::RangeI32 {
        let static_inclusive = match arena.expr(iterable) {
            Expr::Range(range_expr) => Some(range_expr.inclusive),
            _ => None,
        };
        return lower_for_range_stmt_from_reg(
            name,
            iterable_reg,
            static_inclusive,
            body,
            arena,
            ctx,
            env,
            ret_ty,
            fn_table,
            record_table,
            adt_table,
        );
    }
    if let Type::Sequence(sequence_ty) = &iterable_ty {
        return lower_for_sequence_stmt_from_reg(
            name,
            iterable_reg,
            sequence_ty.item.as_ref().clone(),
            body,
            arena,
            ctx,
            env,
            ret_ty,
            fn_table,
            record_table,
            adt_table,
        );
    }
    if let Some((item_ty, next_fn_name)) =
        resolve_explicit_iterable_loop_contract(&iterable_ty, trait_name, arena, &ctx.impls)?
    {
        return lower_for_explicit_iterable_stmt_from_reg(
            name,
            iterable_reg,
            item_ty,
            &next_fn_name,
            body,
            arena,
            ctx,
            env,
            ret_ty,
            fn_table,
            record_table,
            adt_table,
        );
    }
    Err(FrontendError {
        detail: None,
        pos: 0,
        message: format!(
            "{} (`{}` contract)",
            iterable_for_gap_message(),
            resolve_symbol_name(arena, trait_name)?
        ),
    })
}

fn lower_for_sequence_stmt_from_reg(
    name: SymbolId,
    sequence_reg: u16,
    item_ty: Type,
    body: &[StmtId],
    arena: &AstArena,
    ctx: &mut LoweringCtx,
    env: &mut ScopeEnv,
    ret_ty: Type,
    fn_table: &FnTable,
    record_table: &RecordTable,
    adt_table: &AdtTable,
) -> Result<(), FrontendError> {
    let id = ctx.next_if_id();
    let index_name = format!("__for_each_seq_{}_index", id);

    let zero_reg = alloc(&mut ctx.next_reg)?;
    let one_reg = alloc(&mut ctx.next_reg)?;
    let len_reg = alloc(&mut ctx.next_reg)?;
    let index_reg = alloc(&mut ctx.next_reg)?;
    let cmp_reg = alloc(&mut ctx.next_reg)?;
    let item_reg = alloc(&mut ctx.next_reg)?;
    let next_reg = alloc(&mut ctx.next_reg)?;

    ctx.instrs.push(IrInstr::LoadI32 {
        dst: zero_reg,
        val: 0,
    });
    ctx.instrs.push(IrInstr::LoadI32 {
        dst: one_reg,
        val: 1,
    });
    ctx.instrs.push(IrInstr::StoreVar {
        name: index_name.clone(),
        src: zero_reg,
        activation_site: None,
        write_site: None,
    });
    ctx.instrs.push(IrInstr::SequenceLen {
        dst: len_reg,
        src: sequence_reg,
    });

    let test_label = format!("for_each_seq_{}_test", id);
    let body_label = format!("for_each_seq_{}_body", id);
    let end_label = format!("for_each_seq_{}_end", id);

    ctx.instrs.push(IrInstr::Label {
        name: test_label.clone(),
    });
    ctx.instrs.push(IrInstr::LoadVar {
        dst: index_reg,
        name: index_name.clone(),
    });
    ctx.instrs.push(IrInstr::CmpI32Lt {
        dst: cmp_reg,
        lhs: index_reg,
        rhs: len_reg,
    });
    ctx.instrs.push(IrInstr::JmpIf {
        cond: cmp_reg,
        label: body_label.clone(),
    });
    ctx.instrs.push(IrInstr::Jmp {
        label: end_label.clone(),
    });

    ctx.instrs.push(IrInstr::Label { name: body_label });
    ctx.instrs.push(IrInstr::SequenceGet {
        dst: item_reg,
        src: sequence_reg,
        index: index_reg,
    });
    let mut body_env = env.clone();
    body_env.push_scope();
    body_env.insert_const(name, item_ty);
    ctx.lowered_locals.push_scope();
    let loop_name = ctx.lowered_locals.bind(arena, name)?;
    ctx.instrs.push(IrInstr::StoreVar {
        name: loop_name,
        src: item_reg,
        activation_site: None,
        write_site: None,
    });
    for stmt in body {
        lower_stmt(
            *stmt,
            arena,
            ctx,
            &mut body_env,
            ret_ty.clone(),
            fn_table,
            record_table,
            adt_table,
        )?;
    }
    body_env.pop_scope();
    ctx.lowered_locals.pop_scope();

    ctx.instrs.push(IrInstr::LoadVar {
        dst: index_reg,
        name: index_name.clone(),
    });
    ctx.instrs.push(IrInstr::AddI32 {
        dst: next_reg,
        lhs: index_reg,
        rhs: one_reg,
    });
    ctx.instrs.push(IrInstr::StoreVar {
        name: index_name,
        src: next_reg,
        activation_site: None,
        write_site: None,
    });
    ctx.instrs.push(IrInstr::Jmp { label: test_label });
    ctx.instrs.push(IrInstr::Label { name: end_label });
    Ok(())
}

fn lower_for_explicit_iterable_stmt_from_reg(
    name: SymbolId,
    iterable_reg: u16,
    item_ty: Type,
    next_fn_name: &str,
    body: &[StmtId],
    arena: &AstArena,
    ctx: &mut LoweringCtx,
    env: &mut ScopeEnv,
    ret_ty: Type,
    fn_table: &FnTable,
    record_table: &RecordTable,
    adt_table: &AdtTable,
) -> Result<(), FrontendError> {
    let id = ctx.next_if_id();
    let index_name = format!("__for_each_iter_{}_index", id);

    let zero_reg = alloc(&mut ctx.next_reg)?;
    let one_reg = alloc(&mut ctx.next_reg)?;
    let index_reg = alloc(&mut ctx.next_reg)?;
    let next_opt_reg = alloc(&mut ctx.next_reg)?;
    let tag_reg = alloc(&mut ctx.next_reg)?;
    let has_item_reg = alloc(&mut ctx.next_reg)?;
    let item_reg = alloc(&mut ctx.next_reg)?;
    let next_index_reg = alloc(&mut ctx.next_reg)?;

    ctx.instrs.push(IrInstr::LoadI32 {
        dst: zero_reg,
        val: 0,
    });
    ctx.instrs.push(IrInstr::LoadI32 {
        dst: one_reg,
        val: 1,
    });
    ctx.instrs.push(IrInstr::StoreVar {
        name: index_name.clone(),
        src: zero_reg,
        activation_site: None,
        write_site: None,
    });

    let test_label = format!("for_each_iter_{}_test", id);
    let body_label = format!("for_each_iter_{}_body", id);
    let end_label = format!("for_each_iter_{}_end", id);

    ctx.instrs.push(IrInstr::Label {
        name: test_label.clone(),
    });
    ctx.instrs.push(IrInstr::LoadVar {
        dst: index_reg,
        name: index_name.clone(),
    });
    ctx.instrs.push(IrInstr::Call {
        dst: Some(next_opt_reg),
        name: next_fn_name.to_string(),
        args: vec![iterable_reg, index_reg],
    });
    ctx.instrs.push(IrInstr::AdtTag {
        dst: tag_reg,
        src: next_opt_reg,
        adt_name: "Option".to_string(),
    });
    ctx.instrs.push(IrInstr::CmpEq {
        dst: has_item_reg,
        lhs: tag_reg,
        rhs: one_reg,
    });
    ctx.instrs.push(IrInstr::JmpIf {
        cond: has_item_reg,
        label: body_label.clone(),
    });
    ctx.instrs.push(IrInstr::Jmp {
        label: end_label.clone(),
    });

    ctx.instrs.push(IrInstr::Label { name: body_label });
    ctx.instrs.push(IrInstr::AdtGet {
        dst: item_reg,
        src: next_opt_reg,
        adt_name: "Option".to_string(),
        index: 0,
    });
    let mut body_env = env.clone();
    body_env.push_scope();
    body_env.insert_const(name, item_ty);
    ctx.lowered_locals.push_scope();
    let loop_name = ctx.lowered_locals.bind(arena, name)?;
    ctx.instrs.push(IrInstr::StoreVar {
        name: loop_name,
        src: item_reg,
        activation_site: None,
        write_site: None,
    });
    for stmt in body {
        lower_stmt(
            *stmt,
            arena,
            ctx,
            &mut body_env,
            ret_ty.clone(),
            fn_table,
            record_table,
            adt_table,
        )?;
    }
    body_env.pop_scope();
    ctx.lowered_locals.pop_scope();

    ctx.instrs.push(IrInstr::LoadVar {
        dst: index_reg,
        name: index_name.clone(),
    });
    ctx.instrs.push(IrInstr::AddI32 {
        dst: next_index_reg,
        lhs: index_reg,
        rhs: one_reg,
    });
    ctx.instrs.push(IrInstr::StoreVar {
        name: index_name,
        src: next_index_reg,
        activation_site: None,
        write_site: None,
    });
    ctx.instrs.push(IrInstr::Jmp { label: test_label });
    ctx.instrs.push(IrInstr::Label { name: end_label });
    Ok(())
}

/// SEP-W6-01 P1-C: one tuple level of a let-else (or desugared plain
/// nested) tuple pattern. Emits element extraction and literal checks in
/// source order and defers every binding, with the ownership path of the
/// sub-tuple that holds it, to the caller.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn lower_let_else_tuple_level(
    items: &[TuplePatternItem],
    tuple_reg: u16,
    item_tys: &[Type],
    level_path: Option<SequenceOwnershipPath>,
    prefix: &str,
    pattern_id: u16,
    else_return: Option<ExprId>,
    contract_ensures: &[ExprId],
    contract_result_symbol: Option<SymbolId>,
    contract_invariants: &[ExprId],
    contract_invariant_result_symbol: Option<SymbolId>,
    arena: &AstArena,
    next: &mut u16,
    out: &mut Vec<IrInstr>,
    ownership_events: &mut Vec<OwnershipPathEvent>,
    lowered_locals: &mut LoweredLocalEnv,
    env: &mut ScopeEnv,
    loop_stack: &mut Vec<LoopLoweringFrame>,
    fn_table: &FnTable,
    record_table: &RecordTable,
    adt_table: &AdtTable,
    ret_ty: &Type,
    closure_state: &mut ClosureLoweringState,
    deferred_binds: &mut Vec<(
        SymbolId,
        sm_front::types::CaptureMode,
        u16,
        Type,
        Option<SequenceOwnershipPath>,
        u16,
        Option<ActivationSiteId>,
    )>,
    emitted_dynamic_root: &mut bool,
) -> Result<(), FrontendError> {
    let tuple_path = level_path.as_ref();
    for (index, (item, item_ty)) in items.iter().zip(item_tys.iter()).enumerate() {
        let reg = alloc(next)?;
        let index = u16::try_from(index).map_err(|_| FrontendError {
            detail: None,
            pos: 0,
            message: "let-else tuple destructuring bind index exceeds v0 limit".to_string(),
        })?;
        out.push(IrInstr::TupleGet {
            dst: reg,
            src: tuple_reg,
            index,
        });
        match item {
            TuplePatternItem::Bind { name, capture } => {
                let activation_site = if *capture == sm_front::types::CaptureMode::Borrow
                    && tuple_path.is_some()
                    && (!tuple_path.is_some_and(SequenceOwnershipPath::is_dynamic_fallback)
                        || !*emitted_dynamic_root)
                {
                    Some(lowered_locals.fresh_activation_site()?)
                } else {
                    None
                };
                if activation_site.is_some()
                    && tuple_path.is_some_and(SequenceOwnershipPath::is_dynamic_fallback)
                {
                    *emitted_dynamic_root = true;
                }
                deferred_binds.push((
                    *name,
                    *capture,
                    reg,
                    item_ty.clone(),
                    level_path.clone(),
                    index,
                    activation_site,
                ))
            }
            TuplePatternItem::Discard => {}
            TuplePatternItem::QuadLiteral(pat) => {
                if *item_ty != Type::Quad {
                    return Err(FrontendError {
                        detail: None,
                        pos: 0,
                        message: format!(
                            "let-else tuple literal pattern requires quad element, got {:?}",
                            item_ty
                        ),
                    });
                }
                let lit_reg = alloc(next)?;
                out.push(IrInstr::LoadQ {
                    dst: lit_reg,
                    val: *pat,
                });
                let cmp_reg = alloc(next)?;
                out.push(IrInstr::CmpEq {
                    dst: cmp_reg,
                    lhs: reg,
                    rhs: lit_reg,
                });
                let continue_label = if prefix.is_empty() {
                    format!("let_else_tuple_{}_item_{}_ok", pattern_id, index)
                } else {
                    format!("let_else_tuple_{}_item_{}_{}_ok", pattern_id, prefix, index)
                };
                out.push(IrInstr::JmpIf {
                    cond: cmp_reg,
                    label: continue_label.clone(),
                });
                lower_return_payload(
                    else_return,
                    contract_ensures,
                    contract_result_symbol,
                    contract_invariants,
                    contract_invariant_result_symbol,
                    arena,
                    next,
                    out,
                    env,
                    loop_stack,
                    fn_table,
                    record_table,
                    adt_table,
                    ret_ty.clone(),
                    closure_state,
                    ownership_events,
                    lowered_locals,
                )?;
                out.push(IrInstr::Label {
                    name: continue_label,
                });
            }
            // SEP-W6-01 P1-C: a nested tuple item destructures the typed
            // temporary `reg` holding this element; the RHS itself is never
            // re-evaluated, literal checks keep left-to-right order, and
            // every binding is still deferred until all checks pass.
            TuplePatternItem::Nested(nested) => {
                let Type::Tuple(nested_tys) = item_ty else {
                    return Err(FrontendError {
                        detail: None,
                        pos: 0,
                        message: "let-else tuple destructuring bind requires tuple value"
                            .to_string(),
                    });
                };
                if nested_tys.len() != nested.len() {
                    return Err(FrontendError {
                        detail: None,
                        pos: 0,
                        message: format!(
                            "let-else tuple destructuring bind arity mismatch: expected {}, got {}",
                            nested.len(),
                            nested_tys.len()
                        ),
                    });
                }
                let nested_path = match &level_path {
                    Some(SequenceOwnershipPath::Exact(path)) => {
                        Some(SequenceOwnershipPath::Exact(path.tuple_index(index)))
                    }
                    Some(SequenceOwnershipPath::DynamicFallback(path)) => {
                        Some(SequenceOwnershipPath::DynamicFallback(path.clone()))
                    }
                    None => None,
                };
                let nested_prefix = if prefix.is_empty() {
                    index.to_string()
                } else {
                    format!("{}_{}", prefix, index)
                };
                lower_let_else_tuple_level(
                    nested,
                    reg,
                    nested_tys,
                    nested_path,
                    &nested_prefix,
                    pattern_id,
                    else_return,
                    contract_ensures,
                    contract_result_symbol,
                    contract_invariants,
                    contract_invariant_result_symbol,
                    arena,
                    next,
                    out,
                    ownership_events,
                    lowered_locals,
                    env,
                    loop_stack,
                    fn_table,
                    record_table,
                    adt_table,
                    ret_ty,
                    closure_state,
                    deferred_binds,
                    emitted_dynamic_root,
                )?;
            }
        }
    }

    Ok(())
}

fn bind_let_else_tuple_items(
    items: &[TuplePatternItem],
    tuple_reg: u16,
    tuple_ty: &Type,
    tuple_path: Option<&SequenceOwnershipPath>,
    else_return: Option<ExprId>,
    contract_ensures: &[ExprId],
    contract_result_symbol: Option<SymbolId>,
    contract_invariants: &[ExprId],
    contract_invariant_result_symbol: Option<SymbolId>,
    arena: &AstArena,
    next: &mut u16,
    out: &mut Vec<IrInstr>,
    ownership_events: &mut Vec<OwnershipPathEvent>,
    lowered_locals: &mut LoweredLocalEnv,
    env: &mut ScopeEnv,
    loop_stack: &mut Vec<LoopLoweringFrame>,
    fn_table: &FnTable,
    record_table: &RecordTable,
    adt_table: &AdtTable,
    ret_ty: Type,
    closure_state: &mut ClosureLoweringState,
) -> Result<(), FrontendError> {
    let Type::Tuple(item_tys) = tuple_ty else {
        return Err(FrontendError {
            detail: None,
            pos: 0,
            message: "let-else tuple destructuring bind requires tuple value".to_string(),
        });
    };
    if item_tys.len() != items.len() {
        return Err(FrontendError {
            detail: None,
            pos: 0,
            message: format!(
                "let-else tuple destructuring bind arity mismatch: expected {}, got {}",
                items.len(),
                item_tys.len()
            ),
        });
    }

    let pattern_id = alloc_loop_expr_id(next);
    let mut deferred_binds = Vec::new();
    let mut emitted_dynamic_root = false;
    lower_let_else_tuple_level(
        items,
        tuple_reg,
        item_tys,
        tuple_path.cloned(),
        "",
        pattern_id,
        else_return,
        contract_ensures,
        contract_result_symbol,
        contract_invariants,
        contract_invariant_result_symbol,
        arena,
        next,
        out,
        ownership_events,
        lowered_locals,
        env,
        loop_stack,
        fn_table,
        record_table,
        adt_table,
        &ret_ty,
        closure_state,
        &mut deferred_binds,
        &mut emitted_dynamic_root,
    )?;

    for (name, capture, reg, item_ty, level_path, index, activation_site) in deferred_binds {
        // SEP-W6-01 P1-C: a nested item borrows through its own sub-tuple path.
        let tuple_path = level_path.as_ref();
        env.insert(name, item_ty);
        out.push(IrInstr::StoreVar {
            name: lowered_locals.bind(arena, name)?,
            src: reg,
            activation_site,
            write_site: None,
        });
        if capture == sm_front::types::CaptureMode::Borrow {
            if let Some(tuple_path) = tuple_path {
                if tuple_path.is_dynamic_fallback() {
                    if let Some(activation_site) = activation_site {
                        ownership_events.push(OwnershipPathEvent {
                            kind: OwnershipPathEventKind::Borrow,
                            path: tuple_path.as_path().clone(),
                            activation_site: Some(activation_site),
                            write_site: None,
                        });
                    }
                } else {
                    ownership_events.push(OwnershipPathEvent {
                        kind: OwnershipPathEventKind::Borrow,
                        path: tuple_path.as_path().tuple_index(index),
                        activation_site,
                        write_site: None,
                    });
                }
            }
        }
    }
    Ok(())
}

fn lower_stmt(
    stmt_id: StmtId,
    arena: &AstArena,
    ctx: &mut LoweringCtx,
    env: &mut ScopeEnv,
    ret_ty: Type,
    fn_table: &FnTable,
    record_table: &RecordTable,
    adt_table: &AdtTable,
) -> Result<(), FrontendError> {
    let stmt = arena.stmt(stmt_id);
    match stmt {
        Stmt::Const { name, ty, value } => {
            append_record_update_write_events_from_expr(
                *value,
                arena,
                &mut ctx.ownership_events,
                &ctx.lowered_locals,
            )?;
            let declared_ty = canonical_annotation(
                ty.as_ref(),
                record_table,
                adt_table,
                arena,
                ctx.closure_state.generics.substitution,
            )?;
            let (reg, vty) = lower_expr_with_expected(
                *value,
                arena,
                &mut ctx.next_reg,
                &mut ctx.instrs,
                env,
                &mut ctx.loop_stack,
                fn_table,
                record_table,
                adt_table,
                declared_ty.clone(),
                ret_ty.clone(),
                &mut ctx.closure_state,
                &mut ctx.ownership_events,
                &mut ctx.lowered_locals,
            )?;
            let final_ty = declared_ty.unwrap_or(vty);
            env.insert_const(*name, final_ty);
            ctx.instrs.push(IrInstr::StoreVar {
                name: ctx.lowered_locals.bind(arena, *name)?,
                src: reg,
                activation_site: None,
                write_site: None,
            });
            Ok(())
        }
        Stmt::Let {
            name,
            is_mut,
            ty,
            value,
        } => {
            append_record_update_write_events_from_expr(
                *value,
                arena,
                &mut ctx.ownership_events,
                &ctx.lowered_locals,
            )?;
            let declared_ty = canonical_annotation(
                ty.as_ref(),
                record_table,
                adt_table,
                arena,
                ctx.closure_state.generics.substitution,
            )?;
            let (reg, vty) = lower_expr_with_expected(
                *value,
                arena,
                &mut ctx.next_reg,
                &mut ctx.instrs,
                env,
                &mut ctx.loop_stack,
                fn_table,
                record_table,
                adt_table,
                declared_ty.clone(),
                ret_ty.clone(),
                &mut ctx.closure_state,
                &mut ctx.ownership_events,
                &mut ctx.lowered_locals,
            )?;
            let final_ty = declared_ty.unwrap_or(vty);
            if *is_mut {
                env.insert_mut(*name, final_ty);
            } else {
                env.insert(*name, final_ty);
            }
            ctx.instrs.push(IrInstr::StoreVar {
                name: ctx.lowered_locals.bind(arena, *name)?,
                src: reg,
                activation_site: None,
                write_site: None,
            });
            Ok(())
        }
        Stmt::LetTuple { items, ty, value } => {
            append_record_update_write_events_from_expr(
                *value,
                arena,
                &mut ctx.ownership_events,
                &ctx.lowered_locals,
            )?;
            let sequence_path = sequence_access_path_from_expr(*value, arena, &ctx.lowered_locals)?;
            let declared_ty = canonical_annotation(
                ty.as_ref(),
                record_table,
                adt_table,
                arena,
                ctx.closure_state.generics.substitution,
            )?;
            let (tuple_reg, vty) = lower_expr_with_expected(
                *value,
                arena,
                &mut ctx.next_reg,
                &mut ctx.instrs,
                env,
                &mut ctx.loop_stack,
                fn_table,
                record_table,
                adt_table,
                declared_ty.clone(),
                ret_ty.clone(),
                &mut ctx.closure_state,
                &mut ctx.ownership_events,
                &mut ctx.lowered_locals,
            )?;
            let final_ty = declared_ty.unwrap_or(vty);
            bind_tuple_items(
                items,
                tuple_reg,
                &final_ty,
                sequence_path.as_ref(),
                arena,
                &mut ctx.next_reg,
                &mut ctx.instrs,
                &mut ctx.ownership_events,
                &mut ctx.lowered_locals,
                env,
            )
        }
        Stmt::LetRecord {
            record_name,
            items,
            value,
        } => {
            append_record_update_write_events_from_expr(
                *value,
                arena,
                &mut ctx.ownership_events,
                &ctx.lowered_locals,
            )?;
            let record_path =
                direct_record_access_path_from_expr(*value, arena, &ctx.lowered_locals)?;
            let (record_reg, record_ty) = lower_expr_with_expected(
                *value,
                arena,
                &mut ctx.next_reg,
                &mut ctx.instrs,
                env,
                &mut ctx.loop_stack,
                fn_table,
                record_table,
                adt_table,
                pattern_expected_record(*record_name, record_table, arena),
                ret_ty.clone(),
                &mut ctx.closure_state,
                &mut ctx.ownership_events,
                &mut ctx.lowered_locals,
            )?;
            bind_record_items(
                *record_name,
                items,
                record_reg,
                &record_ty,
                record_path.as_ref(),
                arena,
                &mut ctx.next_reg,
                &mut ctx.instrs,
                &mut ctx.ownership_events,
                &mut ctx.lowered_locals,
                env,
                record_table,
                adt_table,
            )
        }
        Stmt::LetElseRecord {
            record_name,
            items,
            value,
            else_return,
        } => {
            append_record_update_write_events_from_expr(
                *value,
                arena,
                &mut ctx.ownership_events,
                &ctx.lowered_locals,
            )?;
            let record_path =
                direct_record_access_path_from_expr(*value, arena, &ctx.lowered_locals)?;
            let (record_reg, record_ty) = lower_expr_with_expected(
                *value,
                arena,
                &mut ctx.next_reg,
                &mut ctx.instrs,
                env,
                &mut ctx.loop_stack,
                fn_table,
                record_table,
                adt_table,
                pattern_expected_record(*record_name, record_table, arena),
                ret_ty.clone(),
                &mut ctx.closure_state,
                &mut ctx.ownership_events,
                &mut ctx.lowered_locals,
            )?;
            bind_let_else_record_items(
                *record_name,
                items,
                record_reg,
                &record_ty,
                record_path.as_ref(),
                *else_return,
                &ctx.ensures,
                ctx.ensures_result_symbol,
                &ctx.invariants,
                ctx.invariants_result_symbol,
                arena,
                &mut ctx.next_reg,
                &mut ctx.instrs,
                &mut ctx.ownership_events,
                &mut ctx.lowered_locals,
                env,
                &mut ctx.loop_stack,
                fn_table,
                record_table,
                adt_table,
                ret_ty,
                &mut ctx.closure_state,
            )
        }
        Stmt::LetElsePattern {
            pattern,
            value,
            else_return,
        } => {
            // SEP-W6-02: refutable enum let-else. The value is evaluated
            // once; each or-free alternative of the pattern is tested in
            // order and a full match stores its bindings into the enclosing
            // scope; when none matches, the `else return` runs.
            append_record_update_write_events_from_expr(
                *value,
                arena,
                &mut ctx.ownership_events,
                &ctx.lowered_locals,
            )?;
            let (value_reg, value_ty) = lower_expr(
                *value,
                arena,
                &mut ctx.next_reg,
                &mut ctx.instrs,
                env,
                &mut ctx.loop_stack,
                fn_table,
                record_table,
                adt_table,
                ret_ty.clone(),
                &mut ctx.closure_state,
                &mut ctx.ownership_events,
                &mut ctx.lowered_locals,
            )?;
            let id = alloc_match_expr_id(&mut ctx.next_reg);
            let base = format!("let_else_pattern_{}", id);
            let else_label = format!("{}_else", base);
            let ok_label = format!("{}_ok", base);
            reject_oversized_or_expansion(pattern)?;
            let alternatives = nested_or_free_alternatives(pattern);
            let mut label_seq = 0usize;
            // Each alternative's tests jump to its own bind block, placed
            // after the `else return`, so the else payload is lowered with
            // the locals as they were before the pattern's bindings (a name
            // the pattern shadows still means the outer binding there, as
            // the checker's `else_env` has it).
            let mut alternative_binds: Vec<Vec<(SymbolId, u16, Type)>> = Vec::new();
            for (k, alternative) in alternatives.iter().enumerate() {
                if k > 0 {
                    ctx.instrs.push(IrInstr::Label {
                        name: format!("{}_alt_{}", base, k),
                    });
                }
                let fail = if k + 1 < alternatives.len() {
                    format!("{}_alt_{}", base, k + 1)
                } else {
                    else_label.clone()
                };
                let mut binds = Vec::new();
                lower_nested_pattern_tests(
                    alternative,
                    value_reg,
                    &value_ty,
                    &fail,
                    &base,
                    &mut label_seq,
                    &mut binds,
                    &mut ctx.next_reg,
                    &mut ctx.instrs,
                    arena,
                    record_table,
                    adt_table,
                )?;
                ctx.instrs.push(IrInstr::Jmp {
                    label: format!("{}_bind_{}", base, k),
                });
                alternative_binds.push(binds);
            }
            ctx.instrs.push(IrInstr::Label { name: else_label });
            lower_return_payload(
                *else_return,
                &ctx.ensures,
                ctx.ensures_result_symbol,
                &ctx.invariants,
                ctx.invariants_result_symbol,
                arena,
                &mut ctx.next_reg,
                &mut ctx.instrs,
                env,
                &mut ctx.loop_stack,
                fn_table,
                record_table,
                adt_table,
                ret_ty,
                &mut ctx.closure_state,
                &mut ctx.ownership_events,
                &mut ctx.lowered_locals,
            )?;
            let mut keys: Vec<(SymbolId, String, Type)> = Vec::new();
            for (k, binds) in alternative_binds.into_iter().enumerate() {
                ctx.instrs.push(IrInstr::Label {
                    name: format!("{}_bind_{}", base, k),
                });
                if k == 0 {
                    for (name, _, ty) in &binds {
                        keys.push((*name, ctx.lowered_locals.bind(arena, *name)?, ty.clone()));
                    }
                }
                if binds.len() != keys.len() {
                    return Err(FrontendError {
                        detail: None,
                        pos: 0,
                        message: "all or-pattern alternatives must bind the same names with the same capture modes".to_string(),
                    });
                }
                for (name, reg, ty) in binds {
                    let Some((_, key, key_ty)) =
                        keys.iter().find(|(key_name, _, _)| *key_name == name)
                    else {
                        return Err(FrontendError {
                            detail: None,
                            pos: 0,
                            message: "all or-pattern alternatives must bind the same names with the same capture modes".to_string(),
                        });
                    };
                    if *key_ty != ty {
                        return Err(FrontendError {
                            detail: None,
                            pos: 0,
                            message: format!(
                                "or-pattern binding '{}' must have the same type in every alternative",
                                resolve_symbol_name(arena, name)?
                            ),
                        });
                    }
                    ctx.instrs.push(IrInstr::StoreVar {
                        name: key.clone(),
                        src: reg,
                        activation_site: None,
                        write_site: None,
                    });
                }
                ctx.instrs.push(IrInstr::Jmp {
                    label: ok_label.clone(),
                });
            }
            ctx.instrs.push(IrInstr::Label { name: ok_label });
            for (name, _, ty) in keys {
                env.insert(name, ty);
            }
            Ok(())
        }
        Stmt::LetElseTuple {
            items,
            ty,
            value,
            else_return,
        } => {
            append_record_update_write_events_from_expr(
                *value,
                arena,
                &mut ctx.ownership_events,
                &ctx.lowered_locals,
            )?;
            let sequence_path = sequence_access_path_from_expr(*value, arena, &ctx.lowered_locals)?;
            let declared_ty = canonical_annotation(
                ty.as_ref(),
                record_table,
                adt_table,
                arena,
                ctx.closure_state.generics.substitution,
            )?;
            let (tuple_reg, vty) = lower_expr_with_expected(
                *value,
                arena,
                &mut ctx.next_reg,
                &mut ctx.instrs,
                env,
                &mut ctx.loop_stack,
                fn_table,
                record_table,
                adt_table,
                declared_ty.clone(),
                ret_ty.clone(),
                &mut ctx.closure_state,
                &mut ctx.ownership_events,
                &mut ctx.lowered_locals,
            )?;
            let final_ty = declared_ty.unwrap_or(vty);
            bind_let_else_tuple_items(
                items,
                tuple_reg,
                &final_ty,
                sequence_path.as_ref(),
                *else_return,
                &ctx.ensures,
                ctx.ensures_result_symbol,
                &ctx.invariants,
                ctx.invariants_result_symbol,
                arena,
                &mut ctx.next_reg,
                &mut ctx.instrs,
                &mut ctx.ownership_events,
                &mut ctx.lowered_locals,
                env,
                &mut ctx.loop_stack,
                fn_table,
                record_table,
                adt_table,
                ret_ty,
                &mut ctx.closure_state,
            )
        }
        Stmt::Discard { ty, value } => {
            append_record_update_write_events_from_expr(
                *value,
                arena,
                &mut ctx.ownership_events,
                &ctx.lowered_locals,
            )?;
            let declared_ty = canonical_annotation(
                ty.as_ref(),
                record_table,
                adt_table,
                arena,
                ctx.closure_state.generics.substitution,
            )?;
            let _ = lower_expr_with_expected(
                *value,
                arena,
                &mut ctx.next_reg,
                &mut ctx.instrs,
                env,
                &mut ctx.loop_stack,
                fn_table,
                record_table,
                adt_table,
                declared_ty,
                ret_ty.clone(),
                &mut ctx.closure_state,
                &mut ctx.ownership_events,
                &mut ctx.lowered_locals,
            )?;
            Ok(())
        }
        Stmt::Assign { name, value } => {
            let target_ty = env.get(*name).ok_or(FrontendError {
                detail: None,
                pos: 0,
                message: format!(
                    "unknown assignment target '{}'",
                    resolve_symbol_name(arena, *name)?
                ),
            })?;
            if env.is_const(*name)? {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message: format!(
                        "cannot assign to const binding '{}'",
                        resolve_symbol_name(arena, *name)?
                    ),
                });
            }
            append_record_update_write_events_from_expr(
                *value,
                arena,
                &mut ctx.ownership_events,
                &ctx.lowered_locals,
            )?;
            let (reg, _) = lower_expr_with_expected(
                *value,
                arena,
                &mut ctx.next_reg,
                &mut ctx.instrs,
                env,
                &mut ctx.loop_stack,
                fn_table,
                record_table,
                adt_table,
                Some(target_ty),
                ret_ty.clone(),
                &mut ctx.closure_state,
                &mut ctx.ownership_events,
                &mut ctx.lowered_locals,
            )?;
            // #1891 Checkpoint W2A, producer B: mint one fresh `WriteSiteId`
            // per assignment statement, attached directly (same `w`) to this
            // exact `StoreVar` and its paired `Write` event. Repeated
            // assignments to the same binding (`x = 1; x = 2;`) each go
            // through this arm independently, so each gets its own distinct
            // `w` from `fresh_write_site` - binding identity is not
            // execution-site identity (item 5 of the W2A brief).
            let w = ctx.lowered_locals.fresh_write_site()?;
            ctx.instrs.push(IrInstr::StoreVar {
                name: ctx.lowered_locals.resolve(arena, *name)?,
                src: reg,
                activation_site: None,
                write_site: Some(w),
            });
            ctx.ownership_events.push(OwnershipPathEvent {
                kind: OwnershipPathEventKind::Write,
                path: AccessPath::new(ctx.lowered_locals.resolve(arena, *name)?),
                activation_site: None,
                write_site: Some(w),
            });
            Ok(())
        }
        Stmt::AssignTuple { items, value } => {
            append_record_update_write_events_from_expr(
                *value,
                arena,
                &mut ctx.ownership_events,
                &ctx.lowered_locals,
            )?;
            let (tuple_reg, tuple_ty) = lower_expr(
                *value,
                arena,
                &mut ctx.next_reg,
                &mut ctx.instrs,
                env,
                &mut ctx.loop_stack,
                fn_table,
                record_table,
                adt_table,
                ret_ty,
                &mut ctx.closure_state,
                &mut ctx.ownership_events,
                &mut ctx.lowered_locals,
            )?;
            assign_tuple_items(
                items,
                tuple_reg,
                &tuple_ty,
                arena,
                &mut ctx.next_reg,
                &mut ctx.instrs,
                &mut ctx.ownership_events,
                &mut ctx.lowered_locals,
                env,
            )
        }
        Stmt::ForRange { name, range, body } => lower_for_range_stmt(
            *name,
            *range,
            body,
            arena,
            ctx,
            env,
            ret_ty,
            fn_table,
            record_table,
            adt_table,
        ),
        Stmt::While { condition, body } => lower_while_stmt(
            *condition,
            body,
            arena,
            ctx,
            env,
            ret_ty,
            fn_table,
            record_table,
            adt_table,
        ),
        Stmt::Loop { body } => lower_statement_loop(
            body,
            arena,
            ctx,
            env,
            ret_ty,
            fn_table,
            record_table,
            adt_table,
        ),
        Stmt::ForEach {
            name,
            iterable,
            body,
            desugaring,
        } => lower_for_each_stmt(
            *name,
            *iterable,
            desugaring.trait_name,
            body,
            arena,
            ctx,
            env,
            ret_ty,
            fn_table,
            record_table,
            adt_table,
        ),
        Stmt::Break(None) => {
            let frame = ctx.loop_stack.last().ok_or(FrontendError {
                detail: None,
                pos: 0,
                message: "bare break is allowed only inside while or statement loop".to_string(),
            })?;
            if !matches!(frame.kind, LoopLoweringFrameKind::Control) {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message: "bare break is allowed only inside while or statement loop"
                        .to_string(),
                });
            }
            ctx.instrs.push(IrInstr::Jmp {
                label: frame.end_label.clone(),
            });
            Ok(())
        }
        Stmt::Break(Some(value)) => {
            let (expected_break, end_label, result_name, prior_result_ty) = {
                let frame = ctx.loop_stack.last().ok_or(FrontendError {
                    detail: None,
                    pos: 0,
                    message: "break with value is allowed only inside loop expression".to_string(),
                })?;
                if !matches!(frame.kind, LoopLoweringFrameKind::Expression) {
                    return Err(FrontendError {
                        detail: None,
                        pos: 0,
                        message: "break with value is allowed only inside loop expression"
                            .to_string(),
                    });
                }
                (
                    frame.result_ty.clone().or(frame.expected_ty.clone()),
                    frame.end_label.clone(),
                    frame.result_name.clone(),
                    frame.result_ty.clone(),
                )
            };
            append_record_update_write_events_from_expr(
                *value,
                arena,
                &mut ctx.ownership_events,
                &ctx.lowered_locals,
            )?;
            let (reg, break_ty) = lower_expr_with_expected(
                *value,
                arena,
                &mut ctx.next_reg,
                &mut ctx.instrs,
                env,
                &mut ctx.loop_stack,
                fn_table,
                record_table,
                adt_table,
                expected_break,
                ret_ty.clone(),
                &mut ctx.closure_state,
                &mut ctx.ownership_events,
                &mut ctx.lowered_locals,
            )?;
            if let Some(expected_ty) = &prior_result_ty {
                if *expected_ty != break_ty {
                    return Err(FrontendError {
                        detail: None,
                        pos: 0,
                        message: format!(
                            "loop expression break type mismatch in lowering: expected {:?}, got {:?}",
                            expected_ty, break_ty
                        ),
                    });
                }
            } else if let Some(frame) = ctx.loop_stack.last_mut() {
                frame.result_ty = Some(break_ty);
            } else {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message: "break with value is allowed only inside loop expression".to_string(),
                });
            }
            ctx.instrs.push(IrInstr::StoreVar {
                name: result_name,
                src: reg,
                activation_site: None,
                write_site: None,
            });
            ctx.instrs.push(IrInstr::Jmp { label: end_label });
            Ok(())
        }
        Stmt::Continue => {
            let frame = ctx.loop_stack.last().ok_or(FrontendError {
                detail: None,
                pos: 0,
                message: "continue is allowed only inside while or statement loop".to_string(),
            })?;
            if !matches!(frame.kind, LoopLoweringFrameKind::Control) {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message: "continue is allowed only inside while or statement loop".to_string(),
                });
            }
            ctx.instrs.push(IrInstr::Jmp {
                label: frame.continue_label.clone(),
            });
            Ok(())
        }
        Stmt::Guard {
            condition,
            else_return,
        } => {
            append_record_update_write_events_from_expr(
                *condition,
                arena,
                &mut ctx.ownership_events,
                &ctx.lowered_locals,
            )?;
            let (cond_reg, cond_ty) = lower_expr(
                *condition,
                arena,
                &mut ctx.next_reg,
                &mut ctx.instrs,
                env,
                &mut ctx.loop_stack,
                fn_table,
                record_table,
                adt_table,
                ret_ty.clone(),
                &mut ctx.closure_state,
                &mut ctx.ownership_events,
                &mut ctx.lowered_locals,
            )?;
            if cond_ty != Type::Bool {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message: "guard clause condition must be bool".to_string(),
                });
            }

            let id = ctx.next_if_id();
            let continue_label = format!("guard_{}_continue", id);
            ctx.instrs.push(IrInstr::JmpIf {
                cond: cond_reg,
                label: continue_label.clone(),
            });
            lower_return_payload(
                *else_return,
                &ctx.ensures,
                ctx.ensures_result_symbol,
                &ctx.invariants,
                ctx.invariants_result_symbol,
                arena,
                &mut ctx.next_reg,
                &mut ctx.instrs,
                env,
                &mut ctx.loop_stack,
                fn_table,
                record_table,
                adt_table,
                ret_ty.clone(),
                &mut ctx.closure_state,
                &mut ctx.ownership_events,
                &mut ctx.lowered_locals,
            )?;
            ctx.instrs.push(IrInstr::Label {
                name: continue_label,
            });
            Ok(())
        }
        Stmt::Expr(expr) => {
            append_record_update_write_events_from_expr(
                *expr,
                arena,
                &mut ctx.ownership_events,
                &ctx.lowered_locals,
            )?;
            lower_expr_stmt(
                *expr,
                arena,
                ctx,
                env,
                fn_table,
                record_table,
                adt_table,
                ret_ty.clone(),
            )?;
            Ok(())
        }
        Stmt::Return(v) => {
            if let Some(value) = *v {
                append_record_update_write_events_from_expr(
                    value,
                    arena,
                    &mut ctx.ownership_events,
                    &ctx.lowered_locals,
                )?;
            }
            lower_return_payload(
                *v,
                &ctx.ensures,
                ctx.ensures_result_symbol,
                &ctx.invariants,
                ctx.invariants_result_symbol,
                arena,
                &mut ctx.next_reg,
                &mut ctx.instrs,
                env,
                &mut ctx.loop_stack,
                fn_table,
                record_table,
                adt_table,
                ret_ty.clone(),
                &mut ctx.closure_state,
                &mut ctx.ownership_events,
                &mut ctx.lowered_locals,
            )
        }
        Stmt::If {
            condition,
            then_block,
            else_block,
        } => {
            append_record_update_write_events_from_expr(
                *condition,
                arena,
                &mut ctx.ownership_events,
                &ctx.lowered_locals,
            )?;
            let (cond_reg, cond_ty) = lower_expr(
                *condition,
                arena,
                &mut ctx.next_reg,
                &mut ctx.instrs,
                env,
                &mut ctx.loop_stack,
                fn_table,
                record_table,
                adt_table,
                ret_ty.clone(),
                &mut ctx.closure_state,
                &mut ctx.ownership_events,
                &mut ctx.lowered_locals,
            )?;
            if cond_ty != Type::Bool {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message: "if condition must be bool".to_string(),
                });
            }

            let id = ctx.next_if_id();
            let then_label = format!("if_{}_then", id);
            let else_label = format!("if_{}_else", id);
            let end_label = format!("if_{}_end", id);

            ctx.instrs.push(IrInstr::JmpIf {
                cond: cond_reg,
                label: then_label.clone(),
            });
            ctx.instrs.push(IrInstr::Jmp {
                label: else_label.clone(),
            });

            ctx.instrs.push(IrInstr::Label { name: then_label });
            let mut then_env = env.clone();
            then_env.push_scope();
            ctx.lowered_locals.push_scope();
            for s in then_block {
                lower_stmt(
                    *s,
                    arena,
                    ctx,
                    &mut then_env,
                    ret_ty.clone(),
                    fn_table,
                    record_table,
                    adt_table,
                )?;
            }
            then_env.pop_scope();
            ctx.lowered_locals.pop_scope();
            // S2043 CP04: a branch that ended in `Ret` has no edge to the
            // join; the join exists only when some branch falls through.
            let mut join_reached = ctx.jump_to_join_unless_returned(&end_label);

            ctx.instrs.push(IrInstr::Label { name: else_label });
            let mut else_env = env.clone();
            else_env.push_scope();
            ctx.lowered_locals.push_scope();
            for s in else_block {
                lower_stmt(
                    *s,
                    arena,
                    ctx,
                    &mut else_env,
                    ret_ty.clone(),
                    fn_table,
                    record_table,
                    adt_table,
                )?;
            }
            else_env.pop_scope();
            ctx.lowered_locals.pop_scope();
            join_reached |= ctx.jump_to_join_unless_returned(&end_label);

            if join_reached {
                ctx.instrs.push(IrInstr::Label { name: end_label });
            }
            Ok(())
        }
        Stmt::Match {
            scrutinee,
            arms,
            default,
        } => {
            append_record_update_write_events_from_expr(
                *scrutinee,
                arena,
                &mut ctx.ownership_events,
                &ctx.lowered_locals,
            )?;
            // #2056: the arms' `ref` captures borrow the scrutinee, as in the
            // expression form.
            append_match_pattern_borrow_events(
                *scrutinee,
                arms.iter().map(|arm| &arm.pat),
                arena,
                &mut ctx.ownership_events,
                &ctx.lowered_locals,
            )?;
            let (scr_reg, scr_ty) = lower_expr(
                *scrutinee,
                arena,
                &mut ctx.next_reg,
                &mut ctx.instrs,
                env,
                &mut ctx.loop_stack,
                fn_table,
                record_table,
                adt_table,
                ret_ty.clone(),
                &mut ctx.closure_state,
                &mut ctx.ownership_events,
                &mut ctx.lowered_locals,
            )?;
            if !matches!(
                scr_ty,
                Type::Quad
                    | Type::Adt(_)
                    | Type::Option(_)
                    | Type::Result(_, _)
                    | Type::I32
                    | Type::U32
                    // SEP-W6-02: tuple scrutinee.
                    | Type::Tuple(_)
            ) {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message:
                        "match scrutinee must be quad, enum, Option(T), Result(T, E), i32, u32, or tuple"
                            .to_string(),
                });
            }
            let exhaustive_without_default = if default.is_none() {
                match missing_exhaustive_sum_variants(
                    &scr_ty,
                    arms.iter().map(|arm| (&arm.pat, arm.guard)),
                    arena,
                    record_table,
                    adt_table,
                )? {
                    Some((family_label, missing)) if !missing.is_empty() => {
                        return Err(non_exhaustive_match_error(&family_label, &missing, false)?)
                    }
                    Some(_) => true,
                    None => {
                        return Err(FrontendError {
                            detail: None,
                            pos: 0,
                            message: "match requires default arm '_'".to_string(),
                        });
                    }
                }
            } else {
                false
            };

            let mid = ctx.next_if_id();
            let mut join_reached = false;
            let end_label = format!("match_{}_end", mid);
            let default_label = format!("match_{}_default", mid);
            let arm_labels: Vec<String> = (0..arms.len())
                .map(|i| format!("match_{}_arm_{}", mid, i))
                .collect();
            match scr_ty {
                Type::Quad if arms.iter().all(|arm| arm.guard.is_none()) => {
                    for (i, arm) in arms.iter().enumerate() {
                        lower_scalar_match_test(
                            &arm.pat,
                            scr_reg,
                            &scr_ty,
                            &arm_labels[i],
                            &mut ctx.next_reg,
                            &mut ctx.instrs,
                        )?;
                    }
                    ctx.instrs.push(IrInstr::Jmp {
                        label: default_label.clone(),
                    });

                    for (i, arm) in arms.iter().enumerate() {
                        ctx.instrs.push(IrInstr::Label {
                            name: arm_labels[i].clone(),
                        });
                        let mut arm_env = env.clone();
                        arm_env.push_scope();
                        ctx.lowered_locals.push_scope();
                        for s in &arm.block {
                            lower_stmt(
                                *s,
                                arena,
                                ctx,
                                &mut arm_env,
                                ret_ty.clone(),
                                fn_table,
                                record_table,
                                adt_table,
                            )?;
                        }
                        arm_env.pop_scope();
                        ctx.lowered_locals.pop_scope();
                        join_reached |= ctx.jump_to_join_unless_returned(&end_label);
                    }
                }
                Type::Quad => {
                    for (i, arm) in arms.iter().enumerate() {
                        if i > 0 {
                            ctx.instrs.push(IrInstr::Label {
                                name: format!("match_{}_check_{}", mid, i),
                            });
                        }
                        let next_label = if i + 1 < arms.len() {
                            format!("match_{}_check_{}", mid, i + 1)
                        } else {
                            default_label.clone()
                        };

                        lower_scalar_match_test(
                            &arm.pat,
                            scr_reg,
                            &scr_ty,
                            &arm_labels[i],
                            &mut ctx.next_reg,
                            &mut ctx.instrs,
                        )?;
                        ctx.instrs.push(IrInstr::Jmp {
                            label: next_label.clone(),
                        });

                        ctx.instrs.push(IrInstr::Label {
                            name: arm_labels[i].clone(),
                        });
                        let mut arm_env = env.clone();
                        arm_env.push_scope();
                        ctx.lowered_locals.push_scope();
                        // #2056: the guard may name this arm's bindings; prescan it now.
                        if let Some(guard) = arm.guard {
                            append_record_update_write_events_from_expr(
                                guard,
                                arena,
                                &mut ctx.ownership_events,
                                &ctx.lowered_locals,
                            )?;
                        }
                        if let Some(guard_reg) = lower_match_guard(
                            arm.guard,
                            arena,
                            &mut ctx.next_reg,
                            &mut ctx.instrs,
                            &arm_env,
                            &mut ctx.loop_stack,
                            fn_table,
                            record_table,
                            adt_table,
                            ret_ty.clone(),
                            &mut ctx.closure_state,
                            &mut ctx.ownership_events,
                            &mut ctx.lowered_locals,
                        )? {
                            let guarded_body_label = format!("match_{}_body_{}", mid, i);
                            ctx.instrs.push(IrInstr::JmpIf {
                                cond: guard_reg,
                                label: guarded_body_label.clone(),
                            });
                            ctx.instrs.push(IrInstr::Jmp { label: next_label });
                            ctx.instrs.push(IrInstr::Label {
                                name: guarded_body_label,
                            });
                        }
                        for s in &arm.block {
                            lower_stmt(
                                *s,
                                arena,
                                ctx,
                                &mut arm_env,
                                ret_ty.clone(),
                                fn_table,
                                record_table,
                                adt_table,
                            )?;
                        }
                        arm_env.pop_scope();
                        ctx.lowered_locals.pop_scope();
                        join_reached |= ctx.jump_to_join_unless_returned(&end_label);
                    }
                }
                Type::I32 | Type::U32 => {
                    for (i, arm) in arms.iter().enumerate() {
                        if i > 0 {
                            ctx.instrs.push(IrInstr::Label {
                                name: format!("match_{}_check_{}", mid, i),
                            });
                        }
                        let next_label = if i + 1 < arms.len() {
                            format!("match_{}_check_{}", mid, i + 1)
                        } else {
                            default_label.clone()
                        };

                        lower_scalar_match_test(
                            &arm.pat,
                            scr_reg,
                            &scr_ty,
                            &arm_labels[i],
                            &mut ctx.next_reg,
                            &mut ctx.instrs,
                        )?;
                        ctx.instrs.push(IrInstr::Jmp {
                            label: next_label.clone(),
                        });

                        ctx.instrs.push(IrInstr::Label {
                            name: arm_labels[i].clone(),
                        });
                        let mut arm_env = env.clone();
                        arm_env.push_scope();
                        ctx.lowered_locals.push_scope();
                        // #2056: the guard may name this arm's bindings; prescan it now.
                        if let Some(guard) = arm.guard {
                            append_record_update_write_events_from_expr(
                                guard,
                                arena,
                                &mut ctx.ownership_events,
                                &ctx.lowered_locals,
                            )?;
                        }
                        if let Some(guard_reg) = lower_match_guard(
                            arm.guard,
                            arena,
                            &mut ctx.next_reg,
                            &mut ctx.instrs,
                            &arm_env,
                            &mut ctx.loop_stack,
                            fn_table,
                            record_table,
                            adt_table,
                            ret_ty.clone(),
                            &mut ctx.closure_state,
                            &mut ctx.ownership_events,
                            &mut ctx.lowered_locals,
                        )? {
                            let guarded_body_label = format!("match_{}_body_{}", mid, i);
                            ctx.instrs.push(IrInstr::JmpIf {
                                cond: guard_reg,
                                label: guarded_body_label.clone(),
                            });
                            ctx.instrs.push(IrInstr::Jmp { label: next_label });
                            ctx.instrs.push(IrInstr::Label {
                                name: guarded_body_label,
                            });
                        }
                        for s in &arm.block {
                            lower_stmt(
                                *s,
                                arena,
                                ctx,
                                &mut arm_env,
                                ret_ty.clone(),
                                fn_table,
                                record_table,
                                adt_table,
                            )?;
                        }
                        arm_env.pop_scope();
                        ctx.lowered_locals.pop_scope();
                        join_reached |= ctx.jump_to_join_unless_returned(&end_label);
                    }
                }
                Type::Adt(_) | Type::Option(_) | Type::Result(_, _) | Type::Tuple(_) => {
                    // SEP-W6-02: a tuple scrutinee or any nested pattern form takes the
                    // nested lowering; every other match emits exactly the pre-W6-02 code.
                    let nested = matches!(scr_ty, Type::Tuple(_))
                        || arms.iter().any(|arm| arm.pat.is_nested_form());
                    let (scr_tag_reg, resolved_patterns) = if nested {
                        (0, Vec::new())
                    } else {
                        let family = resolve_match_family_for_lowering(&scr_ty, arena, adt_table)?
                            .expect("sum scrutinee family should resolve");
                        let scr_tag_reg = alloc(&mut ctx.next_reg)?;
                        ctx.instrs.push(IrInstr::AdtTag {
                            dst: scr_tag_reg,
                            src: scr_reg,
                            adt_name: family.adt_name.clone(),
                        });
                        let resolved_patterns = arms
                            .iter()
                            .map(|arm| {
                                resolve_sum_match_arm_for_lowering(
                                    &arm.pat,
                                    &scr_ty,
                                    arena,
                                    record_table,
                                    adt_table,
                                )
                            })
                            .collect::<Result<Vec<_>, _>>()?;
                        (scr_tag_reg, resolved_patterns)
                    };

                    for (i, arm) in arms.iter().enumerate() {
                        if i > 0 {
                            ctx.instrs.push(IrInstr::Label {
                                name: format!("match_{}_check_{}", mid, i),
                            });
                        }
                        let next_label = if i + 1 < arms.len() {
                            format!("match_{}_check_{}", mid, i + 1)
                        } else {
                            default_label.clone()
                        };
                        let mut arm_env = if nested {
                            lower_nested_match_arm_entry(
                                &arm.pat,
                                scr_reg,
                                &scr_ty,
                                &arm_labels[i],
                                &next_label,
                                &mut ctx.next_reg,
                                &mut ctx.instrs,
                                env,
                                arena,
                                record_table,
                                adt_table,
                                &mut ctx.lowered_locals,
                            )?
                        } else {
                            lower_sum_match_arm_entry(
                                &resolved_patterns[i],
                                scr_reg,
                                scr_tag_reg,
                                &arm_labels[i],
                                &next_label,
                                &mut ctx.next_reg,
                                &mut ctx.instrs,
                                env,
                                arena,
                                &mut ctx.lowered_locals,
                            )?
                        };
                        // #2056: the guard may name this arm's bindings; prescan it now.
                        if let Some(guard) = arm.guard {
                            append_record_update_write_events_from_expr(
                                guard,
                                arena,
                                &mut ctx.ownership_events,
                                &ctx.lowered_locals,
                            )?;
                        }
                        if let Some(guard_reg) = lower_match_guard(
                            arm.guard,
                            arena,
                            &mut ctx.next_reg,
                            &mut ctx.instrs,
                            &arm_env,
                            &mut ctx.loop_stack,
                            fn_table,
                            record_table,
                            adt_table,
                            ret_ty.clone(),
                            &mut ctx.closure_state,
                            &mut ctx.ownership_events,
                            &mut ctx.lowered_locals,
                        )? {
                            let guarded_body_label = format!("match_{}_body_{}", mid, i);
                            ctx.instrs.push(IrInstr::JmpIf {
                                cond: guard_reg,
                                label: guarded_body_label.clone(),
                            });
                            ctx.instrs.push(IrInstr::Jmp { label: next_label });
                            ctx.instrs.push(IrInstr::Label {
                                name: guarded_body_label,
                            });
                        }
                        for s in &arm.block {
                            lower_stmt(
                                *s,
                                arena,
                                ctx,
                                &mut arm_env,
                                ret_ty.clone(),
                                fn_table,
                                record_table,
                                adt_table,
                            )?;
                        }
                        arm_env.pop_scope();
                        ctx.lowered_locals.pop_scope();
                        join_reached |= ctx.jump_to_join_unless_returned(&end_label);
                    }
                }
                _ => unreachable!("non-matchable scrutinee handled above"),
            }

            // SEP-EVO-W1-D / GAP-06 (S2043 amendment): in a non-unit function,
            // a statically exhaustive unguarded match whose every arm returned
            // keeps its implicit default as a terminal trap and never reaches
            // a join: the trap block closes with a jump to itself, which the
            // trap makes unreachable, so the match counts as returning.
            let terminal_trap = exhaustive_without_default
                && !join_reached
                && ret_ty != Type::Unit
                && arms.iter().all(|arm| arm.guard.is_none());
            ctx.instrs.push(IrInstr::Label {
                name: default_label.clone(),
            });
            if terminal_trap {
                let cond = alloc(&mut ctx.next_reg)?;
                ctx.instrs.push(IrInstr::LoadBool {
                    dst: cond,
                    val: false,
                });
                ctx.instrs.push(IrInstr::Assert {
                    cond,
                    origin: AssertOrigin::MatchFallthrough,
                });
                ctx.instrs.push(IrInstr::Jmp {
                    label: default_label.clone(),
                });
                ctx.terminal_trap_labels.insert(default_label);
                return Ok(());
            }
            if exhaustive_without_default {
                let cond = alloc(&mut ctx.next_reg)?;
                ctx.instrs.push(IrInstr::LoadBool {
                    dst: cond,
                    val: false,
                });
                ctx.instrs.push(IrInstr::Assert {
                    cond,
                    origin: AssertOrigin::MatchFallthrough,
                });
            } else {
                let default = default
                    .as_ref()
                    .expect("non-exhaustive match statement requires explicit default in lowering");
                let mut def_env = env.clone();
                def_env.push_scope();
                ctx.lowered_locals.push_scope();
                for s in default {
                    lower_stmt(
                        *s,
                        arena,
                        ctx,
                        &mut def_env,
                        ret_ty.clone(),
                        fn_table,
                        record_table,
                        adt_table,
                    )?;
                }
                def_env.pop_scope();
                ctx.lowered_locals.pop_scope();
            }
            // The exhaustive-without-default trap path ends in `Assert`, not
            // `Ret`, so it still reaches the join (no artificial return).
            join_reached |= ctx.jump_to_join_unless_returned(&end_label);

            if join_reached {
                ctx.instrs.push(IrInstr::Label { name: end_label });
            }
            Ok(())
        }
    }
}

fn lower_value_block_expr(
    block: &BlockExpr,
    arena: &AstArena,
    next: &mut u16,
    out: &mut Vec<IrInstr>,
    env: &ScopeEnv,
    loop_stack: &mut Vec<LoopLoweringFrame>,
    fn_table: &FnTable,
    record_table: &RecordTable,
    adt_table: &AdtTable,
    expected: Option<Type>,
    ret_ty: Type,
    closure_state: &mut ClosureLoweringState,
    ownership_events: &mut Vec<OwnershipPathEvent>,
    lowered_locals: &mut LoweredLocalEnv,
) -> Result<(u16, Type), FrontendError> {
    let mut block_env = env.clone();
    block_env.push_scope();
    lowered_locals.push_scope();
    for stmt in &block.statements {
        match arena.stmt(*stmt) {
            Stmt::Const { name, ty, value } => {
                // #1709: mirrors `lower_stmt`'s `Stmt::Const` arm - this
                // statement's own value has not been scanned by any
                // enclosing authority (the pre-scan that reaches nested
                // blocks only follows a block's `tail`, never its
                // `statements`), so this call is required, not a duplicate.
                append_record_update_write_events_from_expr(
                    *value,
                    arena,
                    ownership_events,
                    lowered_locals,
                )?;
                let declared_ty = canonical_annotation(
                    ty.as_ref(),
                    record_table,
                    adt_table,
                    arena,
                    closure_state.generics.substitution,
                )?;
                let (reg, vty) = lower_expr_with_expected(
                    *value,
                    arena,
                    next,
                    out,
                    &block_env,
                    loop_stack,
                    fn_table,
                    record_table,
                    adt_table,
                    declared_ty.clone(),
                    ret_ty.clone(),
                    closure_state,
                    ownership_events,
                    lowered_locals,
                )?;
                let final_ty = declared_ty.unwrap_or(vty);
                block_env.insert_const(*name, final_ty);
                out.push(IrInstr::StoreVar {
                    name: lowered_locals.bind(arena, *name)?,
                    src: reg,
                    activation_site: None,
                    write_site: None,
                });
            }
            Stmt::Let {
                name,
                is_mut,
                ty,
                value,
            } => {
                append_record_update_write_events_from_expr(
                    *value,
                    arena,
                    ownership_events,
                    lowered_locals,
                )?;
                let declared_ty = canonical_annotation(
                    ty.as_ref(),
                    record_table,
                    adt_table,
                    arena,
                    closure_state.generics.substitution,
                )?;
                let (reg, vty) = lower_expr_with_expected(
                    *value,
                    arena,
                    next,
                    out,
                    &block_env,
                    loop_stack,
                    fn_table,
                    record_table,
                    adt_table,
                    declared_ty.clone(),
                    ret_ty.clone(),
                    closure_state,
                    ownership_events,
                    lowered_locals,
                )?;
                let final_ty = declared_ty.unwrap_or(vty);
                if *is_mut {
                    block_env.insert_mut(*name, final_ty);
                } else {
                    block_env.insert(*name, final_ty);
                }
                out.push(IrInstr::StoreVar {
                    name: lowered_locals.bind(arena, *name)?,
                    src: reg,
                    activation_site: None,
                    write_site: None,
                });
            }
            Stmt::LetTuple { items, ty, value } => {
                append_record_update_write_events_from_expr(
                    *value,
                    arena,
                    ownership_events,
                    lowered_locals,
                )?;
                // #1709: derive the same canonical `AccessPath` the
                // top-level `lower_stmt` arm derives - previously hardcoded
                // to `None` here, which meant `bind_tuple_items` could never
                // emit a Borrow event for this call site regardless of the
                // sink, since it only pushes when a path is present.
                let sequence_path = sequence_access_path_from_expr(*value, arena, lowered_locals)?;
                let declared_ty = canonical_annotation(
                    ty.as_ref(),
                    record_table,
                    adt_table,
                    arena,
                    closure_state.generics.substitution,
                )?;
                let (tuple_reg, vty) = lower_expr_with_expected(
                    *value,
                    arena,
                    next,
                    out,
                    &block_env,
                    loop_stack,
                    fn_table,
                    record_table,
                    adt_table,
                    declared_ty.clone(),
                    ret_ty.clone(),
                    closure_state,
                    ownership_events,
                    lowered_locals,
                )?;
                let final_ty = declared_ty.unwrap_or(vty);
                bind_tuple_items(
                    items,
                    tuple_reg,
                    &final_ty,
                    sequence_path.as_ref(),
                    arena,
                    next,
                    out,
                    ownership_events,
                    lowered_locals,
                    &mut block_env,
                )?;
            }
            Stmt::LetRecord {
                record_name,
                items,
                value,
            } => {
                append_record_update_write_events_from_expr(
                    *value,
                    arena,
                    ownership_events,
                    lowered_locals,
                )?;
                let record_path =
                    direct_record_access_path_from_expr(*value, arena, lowered_locals)?;
                let (record_reg, record_ty) = lower_expr_with_expected(
                    *value,
                    arena,
                    next,
                    out,
                    &block_env,
                    loop_stack,
                    fn_table,
                    record_table,
                    adt_table,
                    pattern_expected_record(*record_name, record_table, arena),
                    ret_ty.clone(),
                    closure_state,
                    ownership_events,
                    lowered_locals,
                )?;
                bind_record_items(
                    *record_name,
                    items,
                    record_reg,
                    &record_ty,
                    record_path.as_ref(),
                    arena,
                    next,
                    out,
                    ownership_events,
                    lowered_locals,
                    &mut block_env,
                    record_table,
                    adt_table,
                )?;
            }
            Stmt::LetElseRecord { .. } => {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message: "block expression body currently does not allow record let-else"
                        .to_string(),
                });
            }
            Stmt::LetElsePattern { .. } => {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message: "block expression body currently does not allow enum let-else"
                        .to_string(),
                });
            }
            Stmt::Discard { ty, value } => {
                // #1709 corrective (exact-head review of 17e89f63): mirrors
                // `lower_stmt`'s `Stmt::Discard` arm, which prescans before
                // lowering. This nested arm had the correct sink but was
                // never wired to the producer authority itself.
                append_record_update_write_events_from_expr(
                    *value,
                    arena,
                    ownership_events,
                    lowered_locals,
                )?;
                let declared_ty = canonical_annotation(
                    ty.as_ref(),
                    record_table,
                    adt_table,
                    arena,
                    closure_state.generics.substitution,
                )?;
                let _ = lower_expr_with_expected(
                    *value,
                    arena,
                    next,
                    out,
                    &block_env,
                    loop_stack,
                    fn_table,
                    record_table,
                    adt_table,
                    declared_ty,
                    ret_ty.clone(),
                    closure_state,
                    ownership_events,
                    lowered_locals,
                )?;
            }
            Stmt::Expr(expr) => {
                // #1709 corrective: mirrors `lower_stmt`'s `Stmt::Expr` arm.
                append_record_update_write_events_from_expr(
                    *expr,
                    arena,
                    ownership_events,
                    lowered_locals,
                )?;
                lower_expr_stmt_with_parts(
                    *expr,
                    arena,
                    next,
                    out,
                    &block_env,
                    loop_stack,
                    fn_table,
                    record_table,
                    adt_table,
                    ret_ty.clone(),
                    closure_state,
                    ownership_events,
                    lowered_locals,
                )?;
            }
            _ => {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message: "value-producing block currently supports only const-bindings, let-bindings, discard binds, and expression statements before the tail value".to_string(),
                });
            }
        }
    }
    // #2053: the tail is prescanned here, after this block's statements and
    // any enclosing arm's bindings are in scope (the enclosing statement's
    // prescan no longer reaches it).
    append_record_update_write_events_from_expr(
        block.tail,
        arena,
        ownership_events,
        lowered_locals,
    )?;
    let tail = lower_expr_with_expected(
        block.tail,
        arena,
        next,
        out,
        &block_env,
        loop_stack,
        fn_table,
        record_table,
        adt_table,
        expected,
        ret_ty,
        closure_state,
        ownership_events,
        lowered_locals,
    )?;
    block_env.pop_scope();
    lowered_locals.pop_scope();
    Ok(tail)
}

fn lower_adt_ctor_expr(
    expr_id: ExprId,
    ctor_expr: &AdtCtorExpr,
    arena: &AstArena,
    next: &mut u16,
    out: &mut Vec<IrInstr>,
    env: &ScopeEnv,
    loop_stack: &mut Vec<LoopLoweringFrame>,
    fn_table: &FnTable,
    record_table: &RecordTable,
    adt_table: &AdtTable,
    expected: Option<Type>,
    ret_ty: Type,
    closure_state: &mut ClosureLoweringState,
    ownership_events: &mut Vec<OwnershipPathEvent>,
    lowered_locals: &mut LoweredLocalEnv,
) -> Result<(u16, Type), FrontendError> {
    if let Some(lowered) = lower_std_form_ctor_expr(
        ctor_expr,
        arena,
        next,
        out,
        env,
        loop_stack,
        fn_table,
        record_table,
        adt_table,
        expected.clone(),
        ret_ty.clone(),
        closure_state,
        ownership_events,
        lowered_locals,
    )? {
        return Ok(lowered);
    }
    // SEP-W4: a constructor of a generic template builds the resolved instance.
    let adt_name = match closure_state.generics.nominal_type(expr_id) {
        Some(Type::Adt(instance)) => instance,
        _ => ctor_expr.adt_name,
    };
    let adt = adt_table.get(&adt_name).ok_or(FrontendError {
        detail: None,
        pos: 0,
        message: format!(
            "unknown enum type '{}' in constructor lowering",
            resolve_symbol_name(arena, adt_name)?
        ),
    })?;
    let (tag, variant) = adt
        .variants
        .iter()
        .enumerate()
        .find(|(_, variant)| variant.name == ctor_expr.variant_name)
        .ok_or(FrontendError {
            detail: None,
            pos: 0,
            message: format!(
                "enum '{}' has no variant named '{}' in constructor lowering",
                resolve_symbol_name(arena, adt_name)?,
                resolve_symbol_name(arena, ctor_expr.variant_name)?
            ),
        })?;
    if variant.payload.len() != ctor_expr.payload.len() {
        return Err(FrontendError {
            detail: None,
            pos: 0,
            message: format!(
                "enum constructor '{}::{}' expects {} payload items in lowering, got {}",
                resolve_symbol_name(arena, adt_name)?,
                resolve_symbol_name(arena, ctor_expr.variant_name)?,
                variant.payload.len(),
                ctor_expr.payload.len()
            ),
        });
    }

    let mut regs = Vec::with_capacity(ctor_expr.payload.len());
    for (payload_expr, declared_expected) in ctor_expr.payload.iter().zip(variant.payload.iter()) {
        let expected_ty =
            canonicalize_declared_type(declared_expected, record_table, adt_table, arena)?;
        let (reg, actual_ty) = lower_expr_with_expected(
            *payload_expr,
            arena,
            next,
            out,
            env,
            loop_stack,
            fn_table,
            record_table,
            adt_table,
            Some(expected_ty.clone()),
            ret_ty.clone(),
            closure_state,
            ownership_events,
            lowered_locals,
        )?;
        if actual_ty != expected_ty {
            return Err(FrontendError {
                detail: None,
                pos: 0,
                message: format!(
                    "enum constructor '{}::{}' payload type mismatch in lowering: expected {:?}, got {:?}",
                    resolve_symbol_name(arena, adt_name)?,
                    resolve_symbol_name(arena, ctor_expr.variant_name)?,
                    expected_ty,
                    actual_ty
                ),
            });
        }
        regs.push(reg);
    }

    let dst = alloc(next)?;
    out.push(IrInstr::MakeAdt {
        dst,
        adt_name: resolve_symbol_name(arena, adt_name)?.to_string(),
        variant_name: resolve_symbol_name(arena, ctor_expr.variant_name)?.to_string(),
        tag: u16::try_from(tag).map_err(|_| FrontendError {
            detail: None,
            pos: 0,
            message: "enum variant tag exceeds v0 limit".to_string(),
        })?,
        items: regs,
    });
    Ok((dst, Type::Adt(adt_name)))
}

fn lower_std_form_ctor_expr(
    ctor_expr: &AdtCtorExpr,
    arena: &AstArena,
    next: &mut u16,
    out: &mut Vec<IrInstr>,
    env: &ScopeEnv,
    loop_stack: &mut Vec<LoopLoweringFrame>,
    fn_table: &FnTable,
    record_table: &RecordTable,
    adt_table: &AdtTable,
    expected: Option<Type>,
    ret_ty: Type,
    closure_state: &mut ClosureLoweringState,
    ownership_events: &mut Vec<OwnershipPathEvent>,
    lowered_locals: &mut LoweredLocalEnv,
) -> Result<Option<(u16, Type)>, FrontendError> {
    let type_name = resolve_symbol_name(arena, ctor_expr.adt_name)?;
    let variant_name = resolve_symbol_name(arena, ctor_expr.variant_name)?;

    if type_name == "Option" {
        match variant_name {
            "Some" => {
                if ctor_expr.payload.len() != 1 {
                    return Err(FrontendError {
                        detail: None,
                        pos: 0,
                        message: "Option::Some expects exactly one payload item in lowering"
                            .to_string(),
                    });
                }
                let item_expected = match expected.as_ref() {
                    Some(Type::Option(item_ty)) => Some((**item_ty).clone()),
                    _ => None,
                };
                let (item_reg, item_ty) = lower_expr_with_expected(
                    ctor_expr.payload[0],
                    arena,
                    next,
                    out,
                    env,
                    loop_stack,
                    fn_table,
                    record_table,
                    adt_table,
                    item_expected.clone(),
                    ret_ty,
                    closure_state,
                    ownership_events,
                    lowered_locals,
                )?;
                if let Some(expected_item) = item_expected {
                    if item_ty != expected_item {
                        return Err(FrontendError {
                            detail: None,
                            pos: 0,
                            message: format!(
                                "Option::Some payload type mismatch in lowering: expected {:?}, got {:?}",
                                expected_item, item_ty
                            ),
                        });
                    }
                }
                let dst = alloc(next)?;
                out.push(IrInstr::MakeAdt {
                    dst,
                    adt_name: "Option".to_string(),
                    variant_name: "Some".to_string(),
                    tag: 1,
                    items: vec![item_reg],
                });
                return Ok(Some((dst, Type::Option(Box::new(item_ty)))));
            }
            "None" => {
                if !ctor_expr.payload.is_empty() {
                    return Err(FrontendError {
                        detail: None,
                        pos: 0,
                        message: "Option::None does not accept payload items in lowering"
                            .to_string(),
                    });
                }
                let Some(Type::Option(item_ty)) = expected else {
                    return Err(FrontendError {
                        detail: None,
                        pos: 0,
                        message:
                            "Option::None currently requires contextual Option(T) type in v0 lowering"
                                .to_string(),
                    });
                };
                let dst = alloc(next)?;
                out.push(IrInstr::MakeAdt {
                    dst,
                    adt_name: "Option".to_string(),
                    variant_name: "None".to_string(),
                    tag: 0,
                    items: Vec::new(),
                });
                return Ok(Some((dst, Type::Option(item_ty))));
            }
            _ => {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message: format!("Option has no variant named '{}' in lowering", variant_name),
                })
            }
        }
    }

    if type_name == "Result" {
        if ctor_expr.payload.len() != 1 {
            return Err(FrontendError {
                detail: None,
                pos: 0,
                message: format!(
                    "Result::{} expects exactly one payload item in lowering",
                    variant_name
                ),
            });
        }
        let Some(Type::Result(ok_ty, err_ty)) = expected else {
            return Err(FrontendError {
                detail: None,
                pos: 0,
                message: format!(
                    "Result::{} currently requires contextual Result(T, E) type in v0 lowering",
                    variant_name
                ),
            });
        };
        let (payload_expected, tag) = match variant_name {
            "Ok" => ((*ok_ty).clone(), 0),
            "Err" => ((*err_ty).clone(), 1),
            _ => {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message: format!("Result has no variant named '{}' in lowering", variant_name),
                })
            }
        };
        let (payload_reg, payload_ty) = lower_expr_with_expected(
            ctor_expr.payload[0],
            arena,
            next,
            out,
            env,
            loop_stack,
            fn_table,
            record_table,
            adt_table,
            Some(payload_expected.clone()),
            ret_ty,
            closure_state,
            ownership_events,
            lowered_locals,
        )?;
        if payload_ty != payload_expected {
            return Err(FrontendError {
                detail: None,
                pos: 0,
                message: format!(
                    "Result::{} payload type mismatch in lowering: expected {:?}, got {:?}",
                    variant_name, payload_expected, payload_ty
                ),
            });
        }
        let dst = alloc(next)?;
        out.push(IrInstr::MakeAdt {
            dst,
            adt_name: "Result".to_string(),
            variant_name: variant_name.to_string(),
            tag,
            items: vec![payload_reg],
        });
        return Ok(Some((dst, Type::Result(ok_ty, err_ty))));
    }

    Ok(None)
}

#[derive(Debug, Clone)]
struct LoweredAdtMatchBinding {
    name: SymbolId,
    ty: Type,
    index: u16,
}

#[derive(Debug, Clone)]
struct LoweredAdtMatchPattern {
    adt_name: String,
    tag: i32,
    bindings: Vec<LoweredAdtMatchBinding>,
}

#[derive(Debug, Clone)]
struct LoweredMatchFamilyVariant {
    name: String,
    tag: i32,
    payload: Vec<Type>,
}

#[derive(Debug, Clone)]
struct LoweredMatchFamily {
    family_name: String,
    /// SEP-W4: the emitted ADT type: the instance (`Opt<i32>`) whose family
    /// name is its template (`Opt`); equal to `family_name` otherwise.
    adt_name: String,
    display_label: String,
    variants: Vec<LoweredMatchFamilyVariant>,
}

fn expect_quad_match_pattern(pat: &MatchPattern) -> Result<QuadVal, FrontendError> {
    match pat {
        MatchPattern::Quad(pat) => Ok(*pat),
        MatchPattern::Adt(_) => Err(FrontendError {
            detail: None,
            pos: 0,
            message: "enum match pattern requires enum scrutinee in lowering".to_string(),
        }),
        // M9.4 Wave 1: these patterns are typecheck-only in M9.4; lowering is deferred.
        MatchPattern::Wildcard | MatchPattern::Or(_) | MatchPattern::IntRange(_) => {
            Err(FrontendError {
                detail: None,
                pos: 0,
                message: "wildcard/or/range match pattern lowering is not yet implemented in the IR backend".to_string(),
            })
        }
        MatchPattern::Tuple(_) | MatchPattern::Record(_) | MatchPattern::Bind { .. } => {
            Err(FrontendError {
                detail: None,
                pos: 0,
                message: "tuple, record or binding pattern requires a tuple or enum scrutinee in lowering".to_string(),
            })
        }
    }
}

/// A lowered integer match-pattern literal, carrying the scrutinee's own
/// runtime type so callers emit `LoadI32`/`LoadU32` consistently with the
/// scrutinee register's actual runtime type instead of always assuming i32.
enum IntMatchLiteral {
    I32(i32),
    U32(u32),
}

fn expect_int_match_pattern(
    pat: &MatchPattern,
    scrutinee_ty: &Type,
) -> Result<IntMatchLiteral, FrontendError> {
    match pat {
        MatchPattern::IntRange(range) if range.start == range.end && range.inclusive => {
            if matches!(scrutinee_ty, Type::U32) {
                u32::try_from(range.start)
                    .map(IntMatchLiteral::U32)
                    .map_err(|_| FrontendError {
                        detail: None,
                        pos: 0,
                        message: "integer match pattern literal is outside u32 range".to_string(),
                    })
            } else {
                i32::try_from(range.start)
                    .map(IntMatchLiteral::I32)
                    .map_err(|_| FrontendError {
                        detail: None,
                        pos: 0,
                        message: "integer match pattern literal is outside i32 range".to_string(),
                    })
            }
        }
        // Exclusive equal-bound ranges (`5..5`) are semantically empty and must
        // never be treated as the literal `5`; route them to the same
        // deterministic "not yet implemented" rejection as every other range
        // form lowering does not support, rather than silently miscompiling.
        MatchPattern::IntRange(_) => Err(FrontendError {
            detail: None,
            pos: 0,
            message: "integer range match pattern lowering is not yet implemented in the IR backend"
                .to_string(),
        }),
        MatchPattern::Adt(_) => Err(FrontendError {
            detail: None,
            pos: 0,
            message: "enum match pattern requires enum scrutinee in lowering".to_string(),
        }),
        // M9.4 Wave 1: these patterns are typecheck-only in M9.4; lowering is deferred.
        MatchPattern::Wildcard | MatchPattern::Or(_) | MatchPattern::Quad(_) => Err(FrontendError {
            detail: None,
            pos: 0,
            message: "wildcard/or/quad match pattern lowering is not yet implemented in the IR backend".to_string(),
        }),
        MatchPattern::Tuple(_) | MatchPattern::Record(_) | MatchPattern::Bind { .. } => {
            Err(FrontendError {
                detail: None,
                pos: 0,
                message: "tuple, record or binding pattern requires a tuple or enum scrutinee in lowering".to_string(),
            })
        }
    }
}

fn resolve_match_family_for_lowering(
    scrutinee_ty: &Type,
    arena: &AstArena,
    adt_table: &AdtTable,
) -> Result<Option<LoweredMatchFamily>, FrontendError> {
    match scrutinee_ty {
        Type::Adt(adt_name) => {
            let adt = adt_table.get(adt_name).ok_or(FrontendError {
                detail: None,
                pos: 0,
                message: format!(
                    "unknown enum type '{}' in match lowering",
                    resolve_symbol_name(arena, *adt_name)?,
                ),
            })?;
            // SEP-W4: patterns name the template; see the checker.
            let family_name = resolve_symbol_name(
                arena,
                sm_front::nominal_generics::nominal_base(arena, *adt_name),
            )?
            .to_string();
            let mut variants = Vec::new();
            for (tag, variant) in adt.variants.iter().enumerate() {
                variants.push(LoweredMatchFamilyVariant {
                    name: resolve_symbol_name(arena, variant.name)?.to_string(),
                    tag: i32::try_from(tag).map_err(|_| FrontendError {
                        detail: None,
                        pos: 0,
                        message: "enum variant tag exceeds v0 lowering limit".to_string(),
                    })?,
                    payload: variant.payload.clone(),
                });
            }
            Ok(Some(LoweredMatchFamily {
                display_label: format!("enum '{}'", family_name),
                family_name,
                adt_name: resolve_symbol_name(arena, *adt_name)?.to_string(),
                variants,
            }))
        }
        Type::Option(item_ty) => Ok(Some(LoweredMatchFamily {
            family_name: "Option".to_string(),
            adt_name: "Option".to_string(),
            display_label: "Option(T)".to_string(),
            variants: vec![
                LoweredMatchFamilyVariant {
                    name: "None".to_string(),
                    tag: 0,
                    payload: Vec::new(),
                },
                LoweredMatchFamilyVariant {
                    name: "Some".to_string(),
                    tag: 1,
                    payload: vec![(**item_ty).clone()],
                },
            ],
        })),
        Type::Result(ok_ty, err_ty) => Ok(Some(LoweredMatchFamily {
            family_name: "Result".to_string(),
            adt_name: "Result".to_string(),
            display_label: "Result(T, E)".to_string(),
            variants: vec![
                LoweredMatchFamilyVariant {
                    name: "Ok".to_string(),
                    tag: 0,
                    payload: vec![(**ok_ty).clone()],
                },
                LoweredMatchFamilyVariant {
                    name: "Err".to_string(),
                    tag: 1,
                    payload: vec![(**err_ty).clone()],
                },
            ],
        })),
        _ => Ok(None),
    }
}

fn resolve_sum_match_pattern_for_lowering(
    pat: &MatchPattern,
    scrutinee_ty: &Type,
    arena: &AstArena,
    record_table: &RecordTable,
    adt_table: &AdtTable,
) -> Result<LoweredAdtMatchPattern, FrontendError> {
    let MatchPattern::Adt(adt_pat) = pat else {
        let family = resolve_match_family_for_lowering(scrutinee_ty, arena, adt_table)?
            .expect("non-quad match family should resolve");
        return Err(FrontendError {
            detail: None,
            pos: 0,
            message: format!(
                "quad match pattern requires quad scrutinee; {} needs explicit variant patterns in lowering",
                family.display_label,
            ),
        });
    };
    let Some(family) = resolve_match_family_for_lowering(scrutinee_ty, arena, adt_table)? else {
        return Err(FrontendError {
            detail: None,
            pos: 0,
            message: "match scrutinee must be quad, enum, Option(T), or Result(T, E)".to_string(),
        });
    };
    let pattern_family = resolve_symbol_name(arena, adt_pat.adt_name)?.to_string();
    if pattern_family != family.family_name {
        return Err(FrontendError {
            detail: None,
            pos: 0,
            message: format!(
                "match arm pattern type '{}' does not match scrutinee {} in lowering",
                pattern_family, family.display_label,
            ),
        });
    }
    let pattern_variant = resolve_symbol_name(arena, adt_pat.variant_name)?.to_string();
    let variant = family
        .variants
        .iter()
        .find(|variant| variant.name == pattern_variant)
        .ok_or(FrontendError {
            detail: None,
            pos: 0,
            message: format!(
                "{} has no variant named '{}' in match lowering",
                family.display_label, pattern_variant,
            ),
        })?;
    if variant.payload.len() != adt_pat.items.len() {
        return Err(FrontendError {
            detail: None,
            pos: 0,
            message: format!(
                "match pattern '{}::{}' expects {} payload items in lowering, got {}",
                family.family_name,
                pattern_variant,
                variant.payload.len(),
                adt_pat.items.len(),
            ),
        });
    }

    let mut bindings = Vec::new();
    for (index, (item, declared_ty)) in adt_pat.items.iter().zip(variant.payload.iter()).enumerate()
    {
        let payload_ty = canonicalize_declared_type(declared_ty, record_table, adt_table, arena)?;
        if let sm_front::types::AdtPatternItem::Bind { name, .. } = item {
            bindings.push(LoweredAdtMatchBinding {
                name: *name,
                ty: payload_ty,
                index: u16::try_from(index).map_err(|_| FrontendError {
                    detail: None,
                    pos: 0,
                    message: "enum match payload index exceeds v0 limit".to_string(),
                })?,
            });
        }
    }

    Ok(LoweredAdtMatchPattern {
        adt_name: family.adt_name,
        tag: variant.tag,
        bindings,
    })
}

fn lower_adt_match_bindings(
    pattern: &LoweredAdtMatchPattern,
    scr_reg: u16,
    next: &mut u16,
    out: &mut Vec<IrInstr>,
    env: &mut ScopeEnv,
    arena: &AstArena,
    lowered_locals: &mut LoweredLocalEnv,
) -> Result<(), FrontendError> {
    for binding in &pattern.bindings {
        let reg = alloc(next)?;
        out.push(IrInstr::AdtGet {
            dst: reg,
            src: scr_reg,
            adt_name: pattern.adt_name.clone(),
            index: binding.index,
        });
        out.push(IrInstr::StoreVar {
            name: lowered_locals.bind(arena, binding.name)?,
            src: reg,
            activation_site: None,
            write_site: None,
        });
        env.insert(binding.name, binding.ty.clone());
    }
    Ok(())
}

/// SEP-W6-01 P1-A: the alternatives of a match pattern, with nested
/// or-patterns flattened left to right. A pattern that is not an
/// or-pattern is its own single alternative, so callers that iterate this
/// for legacy patterns see exactly the pattern they saw before.
fn match_or_alternatives(pat: &MatchPattern) -> Vec<&MatchPattern> {
    match pat {
        MatchPattern::Or(alternatives) => alternatives
            .iter()
            .flat_map(match_or_alternatives)
            .collect(),
        other => vec![other],
    }
}

/// SEP-W6-01 P1-A/P1-B: emits the dispatch test of one quad or integer
/// match pattern. Control jumps to `target` when the scrutinee matches and
/// falls through otherwise; the scrutinee register is only read, never
/// re-evaluated. A legacy single-literal pattern emits exactly the pre-W6
/// sequence (allocate literal, load it, allocate compare, `CmpEq`,
/// `JmpIf`), so artifacts of legacy programs stay byte-identical. An
/// or-pattern emits one such test per alternative, in source order, all
/// targeting the same arm; a nonempty multi-value integer range emits two
/// signed or unsigned bound compares joined by `BoolAnd`, never computing
/// `hi + 1`.
fn lower_scalar_match_test(
    pat: &MatchPattern,
    scr_reg: u16,
    scr_ty: &Type,
    target: &str,
    next: &mut u16,
    out: &mut Vec<IrInstr>,
) -> Result<(), FrontendError> {
    if let MatchPattern::Or(_) = pat {
        for alternative in match_or_alternatives(pat) {
            if matches!(alternative, MatchPattern::Wildcard) {
                out.push(IrInstr::Jmp {
                    label: target.to_string(),
                });
            } else {
                lower_scalar_match_test(alternative, scr_reg, scr_ty, target, next, out)?;
            }
        }
        return Ok(());
    }
    if matches!(scr_ty, Type::Quad) {
        let lit_reg = alloc(next)?;
        out.push(IrInstr::LoadQ {
            dst: lit_reg,
            val: expect_quad_match_pattern(pat)?,
        });
        let cmp_reg = alloc(next)?;
        out.push(IrInstr::CmpEq {
            dst: cmp_reg,
            lhs: scr_reg,
            rhs: lit_reg,
        });
        out.push(IrInstr::JmpIf {
            cond: cmp_reg,
            label: target.to_string(),
        });
        return Ok(());
    }
    if let MatchPattern::IntRange(range) = pat {
        if !(range.start == range.end && range.inclusive) && matches!(scr_ty, Type::I32 | Type::U32)
        {
            return lower_int_range_match_test(range, scr_reg, scr_ty, target, next, out);
        }
    }
    let lit_reg = alloc(next)?;
    match expect_int_match_pattern(pat, scr_ty)? {
        IntMatchLiteral::I32(val) => out.push(IrInstr::LoadI32 { dst: lit_reg, val }),
        IntMatchLiteral::U32(val) => out.push(IrInstr::LoadU32 { dst: lit_reg, val }),
    }
    let cmp_reg = alloc(next)?;
    out.push(IrInstr::CmpEq {
        dst: cmp_reg,
        lhs: scr_reg,
        rhs: lit_reg,
    });
    out.push(IrInstr::JmpIf {
        cond: cmp_reg,
        label: target.to_string(),
    });
    Ok(())
}

/// SEP-W6-01 P1-B: one integer bound of a multi-value range, checked
/// against the scrutinee's own runtime type with the same diagnostics the
/// singleton literal path uses for an oversized value.
fn int_range_bound_literal(value: i64, scr_ty: &Type) -> Result<IntMatchLiteral, FrontendError> {
    if matches!(scr_ty, Type::U32) {
        u32::try_from(value)
            .map(IntMatchLiteral::U32)
            .map_err(|_| FrontendError {
                detail: None,
                pos: 0,
                message: "integer match pattern literal is outside u32 range".to_string(),
            })
    } else {
        i32::try_from(value)
            .map(IntMatchLiteral::I32)
            .map_err(|_| FrontendError {
                detail: None,
                pos: 0,
                message: "integer match pattern literal is outside i32 range".to_string(),
            })
    }
}

/// SEP-W6-01 P1-B: `lo..=hi` matches `lo <= x && x <= hi`; `lo..hi`
/// matches `lo <= x && x < hi`. Both bounds must fit the scrutinee type
/// and the range must be nonempty; the type checker rejects empty ranges
/// first, and this check keeps lowering fail-closed for any AST that
/// bypasses it.
fn lower_int_range_match_test(
    range: &sm_front::types::IntRangePattern,
    scr_reg: u16,
    scr_ty: &Type,
    target: &str,
    next: &mut u16,
    out: &mut Vec<IrInstr>,
) -> Result<(), FrontendError> {
    let nonempty = if range.inclusive {
        range.start <= range.end
    } else {
        range.start < range.end
    };
    if !nonempty {
        return Err(FrontendError {
            detail: None,
            pos: 0,
            message: format!(
                "integer range match pattern {}{}{} is empty",
                range.start,
                if range.inclusive { "..=" } else { ".." },
                range.end
            ),
        });
    }
    let lo = int_range_bound_literal(range.start, scr_ty)?;
    let hi = int_range_bound_literal(range.end, scr_ty)?;
    let unsigned = matches!(scr_ty, Type::U32);
    let push_literal = |dst: u16, lit: IntMatchLiteral, out: &mut Vec<IrInstr>| match lit {
        IntMatchLiteral::I32(val) => out.push(IrInstr::LoadI32 { dst, val }),
        IntMatchLiteral::U32(val) => out.push(IrInstr::LoadU32 { dst, val }),
    };
    let lo_reg = alloc(next)?;
    push_literal(lo_reg, lo, out);
    let lo_ok = alloc(next)?;
    out.push(if unsigned {
        IrInstr::CmpU32Le {
            dst: lo_ok,
            lhs: lo_reg,
            rhs: scr_reg,
        }
    } else {
        IrInstr::CmpI32Le {
            dst: lo_ok,
            lhs: lo_reg,
            rhs: scr_reg,
        }
    });
    let hi_reg = alloc(next)?;
    push_literal(hi_reg, hi, out);
    let hi_ok = alloc(next)?;
    out.push(match (unsigned, range.inclusive) {
        (true, true) => IrInstr::CmpU32Le {
            dst: hi_ok,
            lhs: scr_reg,
            rhs: hi_reg,
        },
        (true, false) => IrInstr::CmpU32Lt {
            dst: hi_ok,
            lhs: scr_reg,
            rhs: hi_reg,
        },
        (false, true) => IrInstr::CmpI32Le {
            dst: hi_ok,
            lhs: scr_reg,
            rhs: hi_reg,
        },
        (false, false) => IrInstr::CmpI32Lt {
            dst: hi_ok,
            lhs: scr_reg,
            rhs: hi_reg,
        },
    });
    let both = alloc(next)?;
    out.push(IrInstr::BoolAnd {
        dst: both,
        lhs: lo_ok,
        rhs: hi_ok,
    });
    out.push(IrInstr::JmpIf {
        cond: both,
        label: target.to_string(),
    });
    Ok(())
}

/// SEP-W6-01 P1-A: one sum-family match arm resolved for lowering: one
/// entry per or-alternative, `None` for a wildcard alternative. A legacy
/// arm has exactly one `Some` alternative.
#[derive(Debug, Clone)]
struct LoweredSumMatchArm {
    alternatives: Vec<Option<LoweredAdtMatchPattern>>,
}

fn resolve_sum_match_arm_for_lowering(
    pat: &MatchPattern,
    scrutinee_ty: &Type,
    arena: &AstArena,
    record_table: &RecordTable,
    adt_table: &AdtTable,
) -> Result<LoweredSumMatchArm, FrontendError> {
    if !matches!(pat, MatchPattern::Or(_)) {
        return Ok(LoweredSumMatchArm {
            alternatives: vec![Some(resolve_sum_match_pattern_for_lowering(
                pat,
                scrutinee_ty,
                arena,
                record_table,
                adt_table,
            )?)],
        });
    }
    let mut alternatives = Vec::new();
    for alternative in match_or_alternatives(pat) {
        if matches!(alternative, MatchPattern::Wildcard) {
            alternatives.push(None);
        } else {
            alternatives.push(Some(resolve_sum_match_pattern_for_lowering(
                alternative,
                scrutinee_ty,
                arena,
                record_table,
                adt_table,
            )?));
        }
    }
    Ok(LoweredSumMatchArm { alternatives })
}

/// SEP-W6-01 P1-A: emits a sum-family arm's tag dispatch, the arm label,
/// and the arm's bindings, and returns the arm's scope (already pushed on
/// both `env` and `lowered_locals`). A legacy single-alternative arm emits
/// exactly the pre-W6 sequence. An or-arm tests each alternative's tag in
/// source order; the first match wins. With bindings, every alternative
/// stores its own payload slots into the same lowered locals (bound once,
/// in the first alternative's order), then joins the shared guard and body,
/// so the guard and the body are emitted, and run, once.
#[allow(clippy::too_many_arguments)]
fn lower_sum_match_arm_entry(
    arm: &LoweredSumMatchArm,
    scr_reg: u16,
    scr_tag_reg: u16,
    arm_label: &str,
    next_label: &str,
    next: &mut u16,
    out: &mut Vec<IrInstr>,
    env: &ScopeEnv,
    arena: &AstArena,
    lowered_locals: &mut LoweredLocalEnv,
) -> Result<ScopeEnv, FrontendError> {
    if let [Some(single)] = arm.alternatives.as_slice() {
        let expected_tag_reg = alloc(next)?;
        out.push(IrInstr::LoadI32 {
            dst: expected_tag_reg,
            val: single.tag,
        });
        let cmp_reg = alloc(next)?;
        out.push(IrInstr::CmpEq {
            dst: cmp_reg,
            lhs: scr_tag_reg,
            rhs: expected_tag_reg,
        });
        out.push(IrInstr::JmpIf {
            cond: cmp_reg,
            label: arm_label.to_string(),
        });
        out.push(IrInstr::Jmp {
            label: next_label.to_string(),
        });
        out.push(IrInstr::Label {
            name: arm_label.to_string(),
        });
        let mut arm_env = env.clone();
        arm_env.push_scope();
        lowered_locals.push_scope();
        lower_adt_match_bindings(
            single,
            scr_reg,
            next,
            out,
            &mut arm_env,
            arena,
            lowered_locals,
        )?;
        return Ok(arm_env);
    }

    let binds = arm
        .alternatives
        .iter()
        .any(|alt| alt.as_ref().is_some_and(|pat| !pat.bindings.is_empty()));
    let alt_label = |k: usize| format!("{}_alt_{}", arm_label, k);
    for (k, alternative) in arm.alternatives.iter().enumerate() {
        match alternative {
            None if binds => {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message:
                        "all or-pattern alternatives must bind the same names with the same capture modes"
                            .to_string(),
                })
            }
            None => out.push(IrInstr::Jmp {
                label: arm_label.to_string(),
            }),
            Some(pat) => {
                let expected_tag_reg = alloc(next)?;
                out.push(IrInstr::LoadI32 {
                    dst: expected_tag_reg,
                    val: pat.tag,
                });
                let cmp_reg = alloc(next)?;
                out.push(IrInstr::CmpEq {
                    dst: cmp_reg,
                    lhs: scr_tag_reg,
                    rhs: expected_tag_reg,
                });
                out.push(IrInstr::JmpIf {
                    cond: cmp_reg,
                    label: if binds {
                        alt_label(k)
                    } else {
                        arm_label.to_string()
                    },
                });
            }
        }
    }
    out.push(IrInstr::Jmp {
        label: next_label.to_string(),
    });
    let mut arm_env = env.clone();
    arm_env.push_scope();
    lowered_locals.push_scope();
    if binds {
        let first = arm.alternatives[0]
            .as_ref()
            .expect("binding or-pattern has no wildcard alternative");
        let mut keys: Vec<(SymbolId, String, Type)> = Vec::new();
        for binding in &first.bindings {
            keys.push((
                binding.name,
                lowered_locals.bind(arena, binding.name)?,
                binding.ty.clone(),
            ));
        }
        for (k, alternative) in arm.alternatives.iter().enumerate() {
            let pat = alternative
                .as_ref()
                .expect("binding or-pattern has no wildcard alternative");
            if pat.bindings.len() != keys.len() {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message:
                        "all or-pattern alternatives must bind the same names with the same capture modes"
                            .to_string(),
                });
            }
            out.push(IrInstr::Label { name: alt_label(k) });
            for binding in &pat.bindings {
                let Some((_, key, ty)) = keys.iter().find(|(name, _, _)| *name == binding.name)
                else {
                    return Err(FrontendError {
                        detail: None,
                        pos: 0,
                        message:
                            "all or-pattern alternatives must bind the same names with the same capture modes"
                                .to_string(),
                    });
                };
                if *ty != binding.ty {
                    return Err(FrontendError {
                        detail: None,
                        pos: 0,
                        message: format!(
                            "or-pattern binding '{}' must have the same type in every alternative",
                            resolve_symbol_name(arena, binding.name)?
                        ),
                    });
                }
                let reg = alloc(next)?;
                out.push(IrInstr::AdtGet {
                    dst: reg,
                    src: scr_reg,
                    adt_name: pat.adt_name.clone(),
                    index: binding.index,
                });
                out.push(IrInstr::StoreVar {
                    name: key.clone(),
                    src: reg,
                    activation_site: None,
                    write_site: None,
                });
            }
            out.push(IrInstr::Jmp {
                label: arm_label.to_string(),
            });
        }
        for (name, _, ty) in keys {
            arm_env.insert(name, ty);
        }
    }
    out.push(IrInstr::Label {
        name: arm_label.to_string(),
    });
    Ok(arm_env)
}

/// SEP-W6-02: `pat` with every or-pattern, at any depth, expanded into its
/// or-free alternatives, left to right (the first alternative of the first
/// or-pattern varies slowest).
fn nested_or_free_alternatives(pat: &MatchPattern) -> Vec<MatchPattern> {
    use sm_front::types::{AdtPatternItem, RecordMatchPattern};
    fn product(choices: Vec<Vec<MatchPattern>>) -> Vec<Vec<MatchPattern>> {
        let mut acc: Vec<Vec<MatchPattern>> = vec![Vec::new()];
        for options in choices {
            let mut next_acc = Vec::new();
            for prefix in &acc {
                for option in &options {
                    let mut row = prefix.clone();
                    row.push(option.clone());
                    next_acc.push(row);
                }
            }
            acc = next_acc;
        }
        acc
    }
    match pat {
        MatchPattern::Or(alts) => alts.iter().flat_map(nested_or_free_alternatives).collect(),
        MatchPattern::Tuple(items) => {
            product(items.iter().map(nested_or_free_alternatives).collect())
                .into_iter()
                .map(MatchPattern::Tuple)
                .collect()
        }
        MatchPattern::Record(record) => product(
            record
                .fields
                .iter()
                .map(|(_, sub)| nested_or_free_alternatives(sub))
                .collect(),
        )
        .into_iter()
        .map(|subs| {
            MatchPattern::Record(RecordMatchPattern {
                record_name: record.record_name,
                fields: record
                    .fields
                    .iter()
                    .map(|(name, _)| *name)
                    .zip(subs)
                    .collect(),
            })
        })
        .collect(),
        MatchPattern::Adt(adt) => {
            let choices: Vec<Vec<MatchPattern>> = adt
                .items
                .iter()
                .map(|item| match item {
                    AdtPatternItem::Pattern(sub) => nested_or_free_alternatives(sub),
                    // A placeholder carried through the product unchanged.
                    _ => vec![MatchPattern::Wildcard],
                })
                .collect();
            product(choices)
                .into_iter()
                .map(|subs| {
                    let mut out = adt.clone();
                    for (item, sub) in out.items.iter_mut().zip(subs) {
                        if matches!(item, AdtPatternItem::Pattern(_)) {
                            *item = AdtPatternItem::Pattern(Box::new(sub));
                        }
                    }
                    MatchPattern::Adt(out)
                })
                .collect()
        }
        other => vec![other.clone()],
    }
}

/// SEP-W6-02: emits the tests of one or-free nested pattern against the
/// value in `reg` of type `ty`. Control jumps to `fail` as soon as a test
/// fails and falls through when every test passes. Sub-values are read with
/// the existing `AdtTag`/`AdtGet`/`TupleGet`/`RecordGet` instructions, a
/// payload only after its tag test passed; each binding's register and type
/// are appended to `binds`. No new instruction or opcode is used.
#[allow(clippy::too_many_arguments)]
fn lower_nested_pattern_tests(
    pat: &MatchPattern,
    reg: u16,
    ty: &Type,
    fail: &str,
    label_base: &str,
    label_seq: &mut usize,
    binds: &mut Vec<(SymbolId, u16, Type)>,
    next: &mut u16,
    out: &mut Vec<IrInstr>,
    arena: &AstArena,
    record_table: &RecordTable,
    adt_table: &AdtTable,
) -> Result<(), FrontendError> {
    use sm_front::types::AdtPatternItem;
    let fresh_ok = |seq: &mut usize| {
        let label = format!("{}_ok_{}", label_base, *seq);
        *seq += 1;
        label
    };
    match pat {
        MatchPattern::Wildcard => Ok(()),
        MatchPattern::Bind { name, .. } => {
            binds.push((*name, reg, ty.clone()));
            Ok(())
        }
        MatchPattern::Quad(_) | MatchPattern::IntRange(_) => {
            let ok = fresh_ok(label_seq);
            lower_scalar_match_test(pat, reg, ty, &ok, next, out)?;
            out.push(IrInstr::Jmp {
                label: fail.to_string(),
            });
            out.push(IrInstr::Label { name: ok });
            Ok(())
        }
        MatchPattern::Or(_) => Err(FrontendError {
            detail: None,
            pos: 0,
            message: "internal: nested or-pattern must be expanded before lowering its tests"
                .to_string(),
        }),
        MatchPattern::Adt(adt_pat) => {
            let family =
                resolve_match_family_for_lowering(ty, arena, adt_table)?.ok_or(FrontendError {
                    detail: None,
                    pos: 0,
                    message: format!("enum pattern on non-enum value {:?} in lowering", ty),
                })?;
            let pattern_family = resolve_symbol_name(arena, adt_pat.adt_name)?;
            if pattern_family != family.family_name {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message: format!(
                        "match arm pattern type '{}' does not match scrutinee {} in lowering",
                        pattern_family, family.display_label,
                    ),
                });
            }
            let variant_name = resolve_symbol_name(arena, adt_pat.variant_name)?.to_string();
            let variant = family
                .variants
                .iter()
                .find(|variant| variant.name == variant_name)
                .ok_or(FrontendError {
                    detail: None,
                    pos: 0,
                    message: format!(
                        "{} has no variant named '{}' in match lowering",
                        family.display_label, variant_name
                    ),
                })?;
            if variant.payload.len() != adt_pat.items.len() {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message: format!(
                        "match pattern '{}::{}' expects {} payload items in lowering, got {}",
                        family.family_name,
                        variant_name,
                        variant.payload.len(),
                        adt_pat.items.len()
                    ),
                });
            }
            let tag_reg = alloc(next)?;
            out.push(IrInstr::AdtTag {
                dst: tag_reg,
                src: reg,
                adt_name: family.adt_name.clone(),
            });
            let expected_reg = alloc(next)?;
            out.push(IrInstr::LoadI32 {
                dst: expected_reg,
                val: variant.tag,
            });
            let cmp_reg = alloc(next)?;
            out.push(IrInstr::CmpEq {
                dst: cmp_reg,
                lhs: tag_reg,
                rhs: expected_reg,
            });
            let ok = fresh_ok(label_seq);
            out.push(IrInstr::JmpIf {
                cond: cmp_reg,
                label: ok.clone(),
            });
            out.push(IrInstr::Jmp {
                label: fail.to_string(),
            });
            out.push(IrInstr::Label { name: ok });
            for (index, (item, declared_ty)) in
                adt_pat.items.iter().zip(variant.payload.iter()).enumerate()
            {
                if matches!(item, AdtPatternItem::Discard) {
                    continue;
                }
                let payload_ty =
                    canonicalize_declared_type(declared_ty, record_table, adt_table, arena)?;
                let sub_reg = alloc(next)?;
                out.push(IrInstr::AdtGet {
                    dst: sub_reg,
                    src: reg,
                    adt_name: family.adt_name.clone(),
                    index: u16::try_from(index).map_err(|_| FrontendError {
                        detail: None,
                        pos: 0,
                        message: "enum match payload index exceeds v0 limit".to_string(),
                    })?,
                });
                match item {
                    AdtPatternItem::Bind { name, .. } => binds.push((*name, sub_reg, payload_ty)),
                    AdtPatternItem::Pattern(sub) => lower_nested_pattern_tests(
                        sub,
                        sub_reg,
                        &payload_ty,
                        fail,
                        label_base,
                        label_seq,
                        binds,
                        next,
                        out,
                        arena,
                        record_table,
                        adt_table,
                    )?,
                    AdtPatternItem::Discard => unreachable!("skipped above"),
                }
            }
            Ok(())
        }
        MatchPattern::Tuple(items) => {
            let Type::Tuple(item_tys) = ty else {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message: format!("tuple pattern on non-tuple value {:?} in lowering", ty),
                });
            };
            if items.len() != item_tys.len() {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message: format!(
                        "tuple pattern arity mismatch in lowering: pattern has {} items, value has {}",
                        items.len(),
                        item_tys.len()
                    ),
                });
            }
            for (index, (item, item_ty)) in items.iter().zip(item_tys.iter()).enumerate() {
                if matches!(item, MatchPattern::Wildcard) {
                    continue;
                }
                let sub_reg = alloc(next)?;
                out.push(IrInstr::TupleGet {
                    dst: sub_reg,
                    src: reg,
                    index: u16::try_from(index).map_err(|_| FrontendError {
                        detail: None,
                        pos: 0,
                        message: "tuple pattern index exceeds v0 limit".to_string(),
                    })?,
                });
                lower_nested_pattern_tests(
                    item,
                    sub_reg,
                    item_ty,
                    fail,
                    label_base,
                    label_seq,
                    binds,
                    next,
                    out,
                    arena,
                    record_table,
                    adt_table,
                )?;
            }
            Ok(())
        }
        MatchPattern::Record(record_pat) => {
            let record_name = match ty {
                Type::Record(value)
                    if sm_front::nominal_generics::nominal_base(arena, *value)
                        == record_pat.record_name =>
                {
                    *value
                }
                _ => record_pat.record_name,
            };
            if *ty != Type::Record(record_name) {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message: format!(
                        "record pattern '{}' on value of type {:?} in lowering",
                        resolve_symbol_name(arena, record_pat.record_name)?,
                        ty
                    ),
                });
            }
            let record = record_table.get(&record_name).ok_or(FrontendError {
                detail: None,
                pos: 0,
                message: format!(
                    "unknown record type '{}' in pattern lowering",
                    resolve_symbol_name(arena, record_name)?
                ),
            })?;
            for (field_name, sub) in &record_pat.fields {
                let (index, field) = record
                    .fields
                    .iter()
                    .enumerate()
                    .find(|(_, field)| field.name == *field_name)
                    .ok_or(FrontendError {
                        detail: None,
                        pos: 0,
                        message: format!(
                            "record type '{}' has no field named '{}' in pattern lowering",
                            resolve_symbol_name(arena, record_name)?,
                            resolve_symbol_name(arena, *field_name)?
                        ),
                    })?;
                if matches!(sub, MatchPattern::Wildcard) {
                    continue;
                }
                let field_ty =
                    canonicalize_declared_type(&field.ty, record_table, adt_table, arena)?;
                let sub_reg = alloc(next)?;
                out.push(IrInstr::RecordGet {
                    dst: sub_reg,
                    src: reg,
                    record_name: resolve_symbol_name(arena, record_name)?.to_string(),
                    index: u16::try_from(index).map_err(|_| FrontendError {
                        detail: None,
                        pos: 0,
                        message: "record pattern field index exceeds v0 limit".to_string(),
                    })?,
                });
                lower_nested_pattern_tests(
                    sub,
                    sub_reg,
                    &field_ty,
                    fail,
                    label_base,
                    label_seq,
                    binds,
                    next,
                    out,
                    arena,
                    record_table,
                    adt_table,
                )?;
            }
            Ok(())
        }
    }
}

/// SEP-W6-02: the nested-pattern counterpart of `lower_sum_match_arm_entry`,
/// with the same contract: emits the arm's tests (failure jumps to
/// `next_label`), the arm label and the arm's bindings, and returns the
/// arm's scope (already pushed on both `env` and `lowered_locals`).
///
/// The pattern's or-alternatives, at any depth, are expanded into or-free
/// alternatives tested left to right; each tests its sub-values top-down
/// and jumps to the next alternative on the first failed test. Bindings are
/// bound once into shared lowered locals in the first alternative's order;
/// every alternative stores its own captures there and joins the arm label,
/// so the guard and body are emitted, and run, once.
#[allow(clippy::too_many_arguments)]
fn lower_nested_match_arm_entry(
    pat: &MatchPattern,
    scr_reg: u16,
    scr_ty: &Type,
    arm_label: &str,
    next_label: &str,
    next: &mut u16,
    out: &mut Vec<IrInstr>,
    env: &ScopeEnv,
    arena: &AstArena,
    record_table: &RecordTable,
    adt_table: &AdtTable,
    lowered_locals: &mut LoweredLocalEnv,
) -> Result<ScopeEnv, FrontendError> {
    // Same condition as the checker: a flat arm of a match whose other arms
    // are nested also lands here and has no limit.
    if pat.is_nested_form() {
        reject_oversized_or_expansion(pat)?;
    }
    let alternatives = nested_or_free_alternatives(pat);
    let mut arm_env = env.clone();
    arm_env.push_scope();
    lowered_locals.push_scope();
    let mut keys: Vec<(SymbolId, String, Type)> = Vec::new();
    let mut label_seq = 0usize;
    for (k, alternative) in alternatives.iter().enumerate() {
        if k > 0 {
            out.push(IrInstr::Label {
                name: format!("{}_nalt_{}", arm_label, k),
            });
        }
        let fail = if k + 1 < alternatives.len() {
            format!("{}_nalt_{}", arm_label, k + 1)
        } else {
            next_label.to_string()
        };
        let mut binds = Vec::new();
        lower_nested_pattern_tests(
            alternative,
            scr_reg,
            scr_ty,
            &fail,
            arm_label,
            &mut label_seq,
            &mut binds,
            next,
            out,
            arena,
            record_table,
            adt_table,
        )?;
        if k == 0 {
            for (name, _, ty) in &binds {
                keys.push((*name, lowered_locals.bind(arena, *name)?, ty.clone()));
            }
        }
        if binds.len() != keys.len() {
            return Err(FrontendError {
                detail: None,
                pos: 0,
                message:
                    "all or-pattern alternatives must bind the same names with the same capture modes"
                        .to_string(),
            });
        }
        for (name, reg, ty) in binds {
            let Some((_, key, key_ty)) = keys.iter().find(|(key_name, _, _)| *key_name == name)
            else {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message:
                        "all or-pattern alternatives must bind the same names with the same capture modes"
                            .to_string(),
                });
            };
            if *key_ty != ty {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message: format!(
                        "or-pattern binding '{}' must have the same type in every alternative",
                        resolve_symbol_name(arena, name)?
                    ),
                });
            }
            out.push(IrInstr::StoreVar {
                name: key.clone(),
                src: reg,
                activation_site: None,
                write_site: None,
            });
        }
        out.push(IrInstr::Jmp {
            label: arm_label.to_string(),
        });
    }
    out.push(IrInstr::Label {
        name: arm_label.to_string(),
    });
    for (name, _, ty) in keys {
        arm_env.insert(name, ty);
    }
    Ok(arm_env)
}

fn missing_exhaustive_sum_variants<'a>(
    scrutinee_ty: &Type,
    patterns: impl IntoIterator<Item = (&'a MatchPattern, Option<ExprId>)>,
    arena: &AstArena,
    record_table: &RecordTable,
    adt_table: &AdtTable,
) -> Result<Option<(String, Vec<String>)>, FrontendError> {
    let patterns: Vec<(&'a MatchPattern, Option<ExprId>)> = patterns.into_iter().collect();
    // SEP-W6-02: same pattern-matrix analysis as the checker, so lowering
    // stays fail-closed for an expression that bypassed it.
    if matches!(scrutinee_ty, Type::Tuple(_)) || patterns.iter().any(|(p, _)| p.is_nested_form()) {
        return nested_match_exhaustiveness(
            scrutinee_ty,
            &patterns,
            arena,
            record_table,
            adt_table,
        );
    }
    let Some(family) = resolve_match_family_for_lowering(scrutinee_ty, arena, adt_table)? else {
        return Ok(None);
    };

    let mut covered = BTreeSet::new();
    for (pat, guard) in patterns {
        if guard.is_some() {
            continue;
        }
        // SEP-W6-01 P1-A: an unguarded or-arm covers every variant one of
        // its alternatives covers; a wildcard alternative covers them all.
        for alternative in match_or_alternatives(pat) {
            match alternative {
                MatchPattern::Adt(adt_pat) => {
                    if resolve_symbol_name(arena, adt_pat.adt_name)? == family.family_name {
                        covered
                            .insert(resolve_symbol_name(arena, adt_pat.variant_name)?.to_string());
                    }
                }
                MatchPattern::Wildcard if matches!(pat, MatchPattern::Or(_)) => {
                    for variant in &family.variants {
                        covered.insert(variant.name.clone());
                    }
                }
                _ => {}
            }
        }
    }

    Ok(Some((
        family.display_label,
        family
            .variants
            .iter()
            .filter(|variant| !covered.contains(&variant.name))
            .map(|variant| variant.name.clone())
            .collect(),
    )))
}

fn non_exhaustive_match_error(
    family_label: &str,
    missing: &[String],
    expression: bool,
) -> Result<FrontendError, FrontendError> {
    Ok(FrontendError {
        detail: None,
        pos: 0,
        message: format!(
            "non-exhaustive match{} for {}; missing variants: {}",
            if expression { " expression" } else { "" },
            family_label,
            missing.join(", "),
        ),
    })
}

fn lower_impossible_match_trap(
    label: String,
    next: &mut u16,
    out: &mut Vec<IrInstr>,
) -> Result<(), FrontendError> {
    out.push(IrInstr::Label { name: label });
    let cond = alloc(next)?;
    out.push(IrInstr::LoadBool {
        dst: cond,
        val: false,
    });
    out.push(IrInstr::Assert {
        cond,
        origin: AssertOrigin::MatchFallthrough,
    });
    Ok(())
}

fn lower_match_guard(
    guard: Option<ExprId>,
    arena: &AstArena,
    next: &mut u16,
    out: &mut Vec<IrInstr>,
    env: &ScopeEnv,
    loop_stack: &mut Vec<LoopLoweringFrame>,
    fn_table: &FnTable,
    record_table: &RecordTable,
    adt_table: &AdtTable,
    ret_ty: Type,
    closure_state: &mut ClosureLoweringState,
    ownership_events: &mut Vec<OwnershipPathEvent>,
    lowered_locals: &mut LoweredLocalEnv,
) -> Result<Option<u16>, FrontendError> {
    let Some(guard_expr) = guard else {
        return Ok(None);
    };
    let (guard_reg, guard_ty) = lower_expr(
        guard_expr,
        arena,
        next,
        out,
        env,
        loop_stack,
        fn_table,
        record_table,
        adt_table,
        ret_ty,
        closure_state,
        ownership_events,
        lowered_locals,
    )?;
    if guard_ty != Type::Bool {
        return Err(FrontendError {
            detail: None,
            pos: 0,
            message: "match guard condition must be bool".to_string(),
        });
    }
    Ok(Some(guard_reg))
}

fn lower_ensures_clauses(
    contract_ensures: &[ExprId],
    contract_result_symbol: Option<SymbolId>,
    result_value: Option<(u16, Type)>,
    arena: &AstArena,
    next: &mut u16,
    out: &mut Vec<IrInstr>,
    loop_stack: &mut Vec<LoopLoweringFrame>,
    fn_table: &FnTable,
    record_table: &RecordTable,
    adt_table: &AdtTable,
    ret_ty: Type,
    closure_state: &mut ClosureLoweringState,
    ownership_events: &mut Vec<OwnershipPathEvent>,
    lowered_locals: &mut LoweredLocalEnv,
) -> Result<(), FrontendError> {
    if contract_ensures.is_empty() {
        return Ok(());
    }

    let (mut contract_env, body_scopes) = lowered_locals.enter_contract_scope()?;
    if let Some(result_symbol) = contract_result_symbol {
        let (result_reg, result_ty) = result_value.ok_or(FrontendError {
            detail: None,
            pos: 0,
            message: "ensures clause referencing result requires explicit return value".to_string(),
        })?;
        contract_env.insert_const(result_symbol, result_ty);
        // #1724 (FA-04-018): `result` is a synthetic single-use contract
        // slot, not a genuine source declaration - it can never be
        // shadowed (fresh `contract_env` per clause activation, never
        // nested). `bind_raw` keeps this binding's key identical to the
        // literal "result" text the StoreVar below already uses, so any
        // `Expr::Var` reference to it inside the clause resolves correctly.
        lowered_locals.bind_raw(arena, result_symbol)?;
        out.push(IrInstr::StoreVar {
            name: "result".to_string(),
            src: result_reg,
            activation_site: None,
            write_site: None,
        });
    }

    for (clause, condition) in contract_ensures.iter().enumerate() {
        let (cond_reg, cond_ty) = lower_expr(
            *condition,
            arena,
            next,
            out,
            &contract_env,
            loop_stack,
            fn_table,
            record_table,
            adt_table,
            ret_ty.clone(),
            closure_state,
            ownership_events,
            lowered_locals,
        )?;
        if cond_ty != Type::Bool {
            return Err(FrontendError {
                detail: None,
                pos: 0,
                message: format!(
                    "ensures clause condition must be bool in lowering, got {:?}",
                    cond_ty
                ),
            });
        }
        out.push(IrInstr::Assert {
            cond: cond_reg,
            origin: AssertOrigin::Ensures(clause_index(clause)?),
        });
    }

    lowered_locals.scopes = body_scopes;
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ContractInvariantPhase {
    Entry,
    Exit,
}

fn lower_invariant_clauses(
    contract_invariants: &[ExprId],
    contract_result_symbol: Option<SymbolId>,
    result_value: Option<(u16, Type)>,
    phase: ContractInvariantPhase,
    arena: &AstArena,
    next: &mut u16,
    out: &mut Vec<IrInstr>,
    loop_stack: &mut Vec<LoopLoweringFrame>,
    fn_table: &FnTable,
    record_table: &RecordTable,
    adt_table: &AdtTable,
    ret_ty: Type,
    closure_state: &mut ClosureLoweringState,
    ownership_events: &mut Vec<OwnershipPathEvent>,
    lowered_locals: &mut LoweredLocalEnv,
) -> Result<(), FrontendError> {
    if contract_invariants.is_empty() {
        return Ok(());
    }

    let (mut contract_env, body_scopes) = lowered_locals.enter_contract_scope()?;
    if let Some(result_symbol) = contract_result_symbol {
        if let Some((result_reg, result_ty)) = result_value.clone() {
            contract_env.insert_const(result_symbol, result_ty);
            // #1724 (FA-04-018): see the matching comment in
            // `lower_ensures_clauses`.
            lowered_locals.bind_raw(arena, result_symbol)?;
            out.push(IrInstr::StoreVar {
                name: "result".to_string(),
                src: result_reg,
                activation_site: None,
                write_site: None,
            });
        }
    }

    for (clause, condition) in contract_invariants.iter().enumerate() {
        let references_result = contract_clause_references_result(*condition, arena)?;
        if references_result && phase == ContractInvariantPhase::Entry {
            continue;
        }
        if references_result && result_value.is_none() {
            return Err(FrontendError {
                detail: None,
                pos: 0,
                message: "invariant clause referencing result requires explicit return value"
                    .to_string(),
            });
        }
        let (cond_reg, cond_ty) = lower_expr(
            *condition,
            arena,
            next,
            out,
            &contract_env,
            loop_stack,
            fn_table,
            record_table,
            adt_table,
            ret_ty.clone(),
            closure_state,
            ownership_events,
            lowered_locals,
        )?;
        if cond_ty != Type::Bool {
            return Err(FrontendError {
                detail: None,
                pos: 0,
                message: format!(
                    "invariant clause condition must be bool in lowering, got {:?}",
                    cond_ty
                ),
            });
        }
        out.push(IrInstr::Assert {
            cond: cond_reg,
            origin: AssertOrigin::Invariant {
                clause: clause_index(clause)?,
                exit: phase == ContractInvariantPhase::Exit,
            },
        });
    }

    lowered_locals.scopes = body_scopes;
    Ok(())
}

fn lower_return_payload(
    value: Option<ExprId>,
    contract_ensures: &[ExprId],
    contract_result_symbol: Option<SymbolId>,
    contract_invariants: &[ExprId],
    contract_invariant_result_symbol: Option<SymbolId>,
    arena: &AstArena,
    next: &mut u16,
    out: &mut Vec<IrInstr>,
    env: &ScopeEnv,
    loop_stack: &mut Vec<LoopLoweringFrame>,
    fn_table: &FnTable,
    record_table: &RecordTable,
    adt_table: &AdtTable,
    ret_ty: Type,
    closure_state: &mut ClosureLoweringState,
    ownership_events: &mut Vec<OwnershipPathEvent>,
    lowered_locals: &mut LoweredLocalEnv,
) -> Result<(), FrontendError> {
    match value {
        Some(expr_id) => {
            let (reg, ty) = lower_expr_with_expected(
                expr_id,
                arena,
                next,
                out,
                env,
                loop_stack,
                fn_table,
                record_table,
                adt_table,
                Some(ret_ty.clone()),
                ret_ty.clone(),
                closure_state,
                ownership_events,
                lowered_locals,
            )?;
            if ty != ret_ty {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message: format!(
                        "return type mismatch in lowering: expected {:?}, got {:?}",
                        ret_ty, ty
                    ),
                });
            }
            lower_ensures_clauses(
                contract_ensures,
                contract_result_symbol,
                Some((reg, ty.clone())),
                arena,
                next,
                out,
                loop_stack,
                fn_table,
                record_table,
                adt_table,
                ret_ty.clone(),
                closure_state,
                ownership_events,
                lowered_locals,
            )?;
            lower_invariant_clauses(
                contract_invariants,
                contract_invariant_result_symbol,
                Some((reg, ty.clone())),
                ContractInvariantPhase::Exit,
                arena,
                next,
                out,
                loop_stack,
                fn_table,
                record_table,
                adt_table,
                ret_ty.clone(),
                closure_state,
                ownership_events,
                lowered_locals,
            )?;
            out.push(IrInstr::Ret { src: Some(reg) });
            Ok(())
        }
        None => {
            if ret_ty != Type::Unit {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message: format!("return without value in non-unit function ({:?})", ret_ty),
                });
            }
            lower_ensures_clauses(
                contract_ensures,
                contract_result_symbol,
                None,
                arena,
                next,
                out,
                loop_stack,
                fn_table,
                record_table,
                adt_table,
                ret_ty.clone(),
                closure_state,
                ownership_events,
                lowered_locals,
            )?;
            lower_invariant_clauses(
                contract_invariants,
                contract_invariant_result_symbol,
                None,
                ContractInvariantPhase::Exit,
                arena,
                next,
                out,
                loop_stack,
                fn_table,
                record_table,
                adt_table,
                ret_ty.clone(),
                closure_state,
                ownership_events,
                lowered_locals,
            )?;
            out.push(IrInstr::Ret { src: None });
            Ok(())
        }
    }
}

fn lower_loop_expr(
    loop_expr: &LoopExpr,
    arena: &AstArena,
    next: &mut u16,
    out: &mut Vec<IrInstr>,
    env: &ScopeEnv,
    loop_stack: &mut Vec<LoopLoweringFrame>,
    fn_table: &FnTable,
    record_table: &RecordTable,
    adt_table: &AdtTable,
    expected: Option<Type>,
    ret_ty: Type,
    closure_state: &mut ClosureLoweringState,
    ownership_events: &mut Vec<OwnershipPathEvent>,
    lowered_locals: &mut LoweredLocalEnv,
) -> Result<(u16, Type), FrontendError> {
    let id = alloc_loop_expr_id(next);
    let start_label = format!("loop_expr_{}_start", id);
    let end_label = format!("loop_expr_{}_end", id);
    let result_name = format!("__loop_expr_{}_result", id);

    loop_stack.push(LoopLoweringFrame {
        kind: LoopLoweringFrameKind::Expression,
        end_label: end_label.clone(),
        continue_label: start_label.clone(),
        result_name: result_name.clone(),
        result_ty: None,
        expected_ty: expected.clone(),
    });

    out.push(IrInstr::Label {
        name: start_label.clone(),
    });

    let mut body_env = env.clone();
    body_env.push_scope();
    // #1724 corrective (exact-head review): this scope boundary mirrors
    // `body_env`'s own lexical scope, exactly like every other construct in
    // this function's `lower_loop_expr_stmt` (If/Match arms below already
    // pair `push_scope`/`pop_scope` on both `ScopeEnv` and `LoweredLocalEnv`)
    // - without it, a `let` directly in a loop-expression body binds into
    // the enclosing scope frame instead of a fresh one, so it silently
    // overwrites (rather than shadows) a same-spelling outer binding's
    // lowered-local key, and that overwrite survives after the loop
    // expression exits.
    lowered_locals.push_scope();
    for stmt in &loop_expr.body {
        lower_loop_expr_stmt(
            *stmt,
            arena,
            next,
            out,
            &mut body_env,
            loop_stack,
            fn_table,
            record_table,
            adt_table,
            ret_ty.clone(),
            closure_state,
            ownership_events,
            lowered_locals,
        )?;
    }
    body_env.pop_scope();
    lowered_locals.pop_scope();
    out.push(IrInstr::Jmp { label: start_label });
    out.push(IrInstr::Label { name: end_label });

    let frame = loop_stack.pop().expect("loop frame must exist");
    let result_ty = frame.result_ty.ok_or(FrontendError {
        detail: None,
        pos: 0,
        message: "loop expression requires at least one break value".to_string(),
    })?;
    if let Some(expected_ty) = expected {
        if expected_ty != result_ty {
            return Err(FrontendError {
                detail: None,
                pos: 0,
                message: format!(
                    "loop expression result type mismatch in lowering: expected {:?}, got {:?}",
                    expected_ty, result_ty
                ),
            });
        }
    }
    let dst = alloc(next)?;
    out.push(IrInstr::LoadVar {
        dst,
        name: result_name,
    });
    Ok((dst, result_ty))
}

fn lower_loop_expr_stmt(
    stmt_id: StmtId,
    arena: &AstArena,
    next: &mut u16,
    out: &mut Vec<IrInstr>,
    env: &mut ScopeEnv,
    loop_stack: &mut Vec<LoopLoweringFrame>,
    fn_table: &FnTable,
    record_table: &RecordTable,
    adt_table: &AdtTable,
    ret_ty: Type,
    closure_state: &mut ClosureLoweringState,
    ownership_events: &mut Vec<OwnershipPathEvent>,
    lowered_locals: &mut LoweredLocalEnv,
) -> Result<(), FrontendError> {
    match arena.stmt(stmt_id) {
        Stmt::LetElseTuple { .. } | Stmt::LetElseRecord { .. } | Stmt::LetElsePattern { .. } => {
            Err(FrontendError {
                detail: None,
                pos: 0,
                message: "loop expression body currently does not allow let-else".to_string(),
            })
        }
        Stmt::ForRange { .. } => Err(FrontendError {
            detail: None,
            pos: 0,
            message: "loop expression body currently does not allow for-range".to_string(),
        }),
        Stmt::While { .. } => Err(FrontendError {
            detail: None,
            pos: 0,
            message: "loop expression body currently does not allow while statement".to_string(),
        }),
        Stmt::Loop { .. } => Err(FrontendError {
            detail: None,
            pos: 0,
            message: "loop expression body currently does not allow statement loop".to_string(),
        }),
        Stmt::ForEach { .. } => Err(FrontendError {
            detail: None,
            pos: 0,
            message: "loop expression body currently does not allow iterable for-each".to_string(),
        }),
        Stmt::Guard { .. } | Stmt::Return(..) | Stmt::Continue => Err(FrontendError {
            detail: None,
            pos: 0,
            message: "loop expression body currently does not allow guard clause or return"
                .to_string(),
        }),
        Stmt::If {
            condition,
            then_block,
            else_block,
        } => {
            // #1709 corrective: mirrors `lower_stmt`'s `Stmt::If` arm, which
            // prescans `condition` before lowering it. This dedicated
            // loop-expression `If` implementation does not delegate to
            // `lower_stmt` (unlike everything reaching the `_` fallback
            // below), so it needs the same call independently.
            append_record_update_write_events_from_expr(
                *condition,
                arena,
                ownership_events,
                lowered_locals,
            )?;
            let (cond_reg, cond_ty) = lower_expr(
                *condition,
                arena,
                next,
                out,
                env,
                loop_stack,
                fn_table,
                record_table,
                adt_table,
                ret_ty.clone(),
                closure_state,
                ownership_events,
                lowered_locals,
            )?;
            if cond_ty != Type::Bool {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message: "if condition must be bool".to_string(),
                });
            }

            let id = alloc_loop_expr_id(next);
            let then_label = format!("loop_if_{}_then", id);
            let else_label = format!("loop_if_{}_else", id);
            let end_label = format!("loop_if_{}_end", id);

            out.push(IrInstr::JmpIf {
                cond: cond_reg,
                label: then_label.clone(),
            });
            out.push(IrInstr::Jmp {
                label: else_label.clone(),
            });

            out.push(IrInstr::Label { name: then_label });
            let mut then_env = env.clone();
            then_env.push_scope();
            lowered_locals.push_scope();
            for stmt in then_block {
                lower_loop_expr_stmt(
                    *stmt,
                    arena,
                    next,
                    out,
                    &mut then_env,
                    loop_stack,
                    fn_table,
                    record_table,
                    adt_table,
                    ret_ty.clone(),
                    closure_state,
                    ownership_events,
                    lowered_locals,
                )?;
            }
            then_env.pop_scope();
            lowered_locals.pop_scope();
            out.push(IrInstr::Jmp {
                label: end_label.clone(),
            });

            out.push(IrInstr::Label { name: else_label });
            let mut else_env = env.clone();
            else_env.push_scope();
            lowered_locals.push_scope();
            for stmt in else_block {
                lower_loop_expr_stmt(
                    *stmt,
                    arena,
                    next,
                    out,
                    &mut else_env,
                    loop_stack,
                    fn_table,
                    record_table,
                    adt_table,
                    ret_ty.clone(),
                    closure_state,
                    ownership_events,
                    lowered_locals,
                )?;
            }
            else_env.pop_scope();
            lowered_locals.pop_scope();
            out.push(IrInstr::Jmp {
                label: end_label.clone(),
            });

            out.push(IrInstr::Label { name: end_label });
            Ok(())
        }
        Stmt::Match {
            scrutinee,
            arms,
            default,
        } => {
            // #1709 corrective: mirrors `lower_stmt`'s `Stmt::Match` arm,
            // which prescans `scrutinee` before lowering it. This dedicated
            // loop-expression `Match` implementation does not delegate to
            // `lower_stmt`, so it needs the same call independently.
            append_record_update_write_events_from_expr(
                *scrutinee,
                arena,
                ownership_events,
                lowered_locals,
            )?;
            // #2056: the arms' `ref` captures borrow the scrutinee, as in the
            // expression form.
            append_match_pattern_borrow_events(
                *scrutinee,
                arms.iter().map(|arm| &arm.pat),
                arena,
                ownership_events,
                lowered_locals,
            )?;
            let (scr_reg, scr_ty) = lower_expr(
                *scrutinee,
                arena,
                next,
                out,
                env,
                loop_stack,
                fn_table,
                record_table,
                adt_table,
                ret_ty.clone(),
                closure_state,
                ownership_events,
                lowered_locals,
            )?;
            if !matches!(
                scr_ty,
                Type::Quad
                    | Type::Adt(_)
                    | Type::Option(_)
                    | Type::Result(_, _)
                    | Type::I32
                    | Type::U32
                    // SEP-W6-02: tuple scrutinee.
                    | Type::Tuple(_)
            ) {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message:
                        "match scrutinee must be quad, enum, Option(T), Result(T, E), i32, u32, or tuple"
                            .to_string(),
                });
            }
            let exhaustive_without_default = if default.is_none() {
                match missing_exhaustive_sum_variants(
                    &scr_ty,
                    arms.iter().map(|arm| (&arm.pat, arm.guard)),
                    arena,
                    record_table,
                    adt_table,
                )? {
                    Some((family_label, missing)) if !missing.is_empty() => {
                        return Err(non_exhaustive_match_error(&family_label, &missing, false)?)
                    }
                    Some(_) => true,
                    None => {
                        return Err(FrontendError {
                            detail: None,
                            pos: 0,
                            message: "match requires default arm '_'".to_string(),
                        });
                    }
                }
            } else {
                false
            };

            let id = alloc_loop_expr_id(next);
            let end_label = format!("loop_match_{}_end", id);
            let default_label = format!("loop_match_{}_default", id);
            let arm_labels: Vec<String> = (0..arms.len())
                .map(|i| format!("loop_match_{}_arm_{}", id, i))
                .collect();

            match scr_ty {
                Type::Quad => {
                    for (i, arm) in arms.iter().enumerate() {
                        if i > 0 {
                            out.push(IrInstr::Label {
                                name: format!("loop_match_{}_check_{}", id, i),
                            });
                        }
                        let next_label = if i + 1 < arms.len() {
                            format!("loop_match_{}_check_{}", id, i + 1)
                        } else {
                            default_label.clone()
                        };

                        lower_scalar_match_test(
                            &arm.pat,
                            scr_reg,
                            &scr_ty,
                            &arm_labels[i],
                            next,
                            out,
                        )?;
                        out.push(IrInstr::Jmp {
                            label: next_label.clone(),
                        });

                        out.push(IrInstr::Label {
                            name: arm_labels[i].clone(),
                        });
                        let mut arm_env = env.clone();
                        arm_env.push_scope();
                        lowered_locals.push_scope();
                        // #2056: the guard may name this arm's bindings; prescan it now.
                        if let Some(guard) = arm.guard {
                            append_record_update_write_events_from_expr(
                                guard,
                                arena,
                                ownership_events,
                                lowered_locals,
                            )?;
                        }
                        if let Some(guard_reg) = lower_match_guard(
                            arm.guard,
                            arena,
                            next,
                            out,
                            &arm_env,
                            loop_stack,
                            fn_table,
                            record_table,
                            adt_table,
                            ret_ty.clone(),
                            closure_state,
                            ownership_events,
                            lowered_locals,
                        )? {
                            let guarded_body_label = format!("loop_match_{}_body_{}", id, i);
                            out.push(IrInstr::JmpIf {
                                cond: guard_reg,
                                label: guarded_body_label.clone(),
                            });
                            out.push(IrInstr::Jmp { label: next_label });
                            out.push(IrInstr::Label {
                                name: guarded_body_label,
                            });
                        }
                        for stmt in &arm.block {
                            lower_loop_expr_stmt(
                                *stmt,
                                arena,
                                next,
                                out,
                                &mut arm_env,
                                loop_stack,
                                fn_table,
                                record_table,
                                adt_table,
                                ret_ty.clone(),
                                closure_state,
                                ownership_events,
                                lowered_locals,
                            )?;
                        }
                        arm_env.pop_scope();
                        lowered_locals.pop_scope();
                        out.push(IrInstr::Jmp {
                            label: end_label.clone(),
                        });
                    }
                }
                Type::I32 | Type::U32 => {
                    for (i, arm) in arms.iter().enumerate() {
                        if i > 0 {
                            out.push(IrInstr::Label {
                                name: format!("loop_match_{}_check_{}", id, i),
                            });
                        }
                        let next_label = if i + 1 < arms.len() {
                            format!("loop_match_{}_check_{}", id, i + 1)
                        } else {
                            default_label.clone()
                        };

                        lower_scalar_match_test(
                            &arm.pat,
                            scr_reg,
                            &scr_ty,
                            &arm_labels[i],
                            next,
                            out,
                        )?;
                        out.push(IrInstr::Jmp {
                            label: next_label.clone(),
                        });

                        out.push(IrInstr::Label {
                            name: arm_labels[i].clone(),
                        });
                        let mut arm_env = env.clone();
                        arm_env.push_scope();
                        lowered_locals.push_scope();
                        // #2056: the guard may name this arm's bindings; prescan it now.
                        if let Some(guard) = arm.guard {
                            append_record_update_write_events_from_expr(
                                guard,
                                arena,
                                ownership_events,
                                lowered_locals,
                            )?;
                        }
                        if let Some(guard_reg) = lower_match_guard(
                            arm.guard,
                            arena,
                            next,
                            out,
                            &arm_env,
                            loop_stack,
                            fn_table,
                            record_table,
                            adt_table,
                            ret_ty.clone(),
                            closure_state,
                            ownership_events,
                            lowered_locals,
                        )? {
                            let guarded_body_label = format!("loop_match_{}_body_{}", id, i);
                            out.push(IrInstr::JmpIf {
                                cond: guard_reg,
                                label: guarded_body_label.clone(),
                            });
                            out.push(IrInstr::Jmp { label: next_label });
                            out.push(IrInstr::Label {
                                name: guarded_body_label,
                            });
                        }
                        for stmt in &arm.block {
                            lower_loop_expr_stmt(
                                *stmt,
                                arena,
                                next,
                                out,
                                &mut arm_env,
                                loop_stack,
                                fn_table,
                                record_table,
                                adt_table,
                                ret_ty.clone(),
                                closure_state,
                                ownership_events,
                                lowered_locals,
                            )?;
                        }
                        arm_env.pop_scope();
                        lowered_locals.pop_scope();
                        out.push(IrInstr::Jmp {
                            label: end_label.clone(),
                        });
                    }
                }
                Type::Adt(_) | Type::Option(_) | Type::Result(_, _) | Type::Tuple(_) => {
                    // SEP-W6-02: a tuple scrutinee or any nested pattern form takes the
                    // nested lowering; every other match emits exactly the pre-W6-02 code.
                    let nested = matches!(scr_ty, Type::Tuple(_))
                        || arms.iter().any(|arm| arm.pat.is_nested_form());
                    let (scr_tag_reg, resolved_patterns) = if nested {
                        (0, Vec::new())
                    } else {
                        let family = resolve_match_family_for_lowering(&scr_ty, arena, adt_table)?
                            .expect("sum scrutinee family should resolve");
                        let scr_tag_reg = alloc(next)?;
                        out.push(IrInstr::AdtTag {
                            dst: scr_tag_reg,
                            src: scr_reg,
                            adt_name: family.adt_name.clone(),
                        });
                        let resolved_patterns = arms
                            .iter()
                            .map(|arm| {
                                resolve_sum_match_arm_for_lowering(
                                    &arm.pat,
                                    &scr_ty,
                                    arena,
                                    record_table,
                                    adt_table,
                                )
                            })
                            .collect::<Result<Vec<_>, _>>()?;
                        (scr_tag_reg, resolved_patterns)
                    };

                    for (i, arm) in arms.iter().enumerate() {
                        if i > 0 {
                            out.push(IrInstr::Label {
                                name: format!("loop_match_{}_check_{}", id, i),
                            });
                        }
                        let next_label = if i + 1 < arms.len() {
                            format!("loop_match_{}_check_{}", id, i + 1)
                        } else {
                            default_label.clone()
                        };

                        let mut arm_env = if nested {
                            lower_nested_match_arm_entry(
                                &arm.pat,
                                scr_reg,
                                &scr_ty,
                                &arm_labels[i],
                                &next_label,
                                next,
                                out,
                                env,
                                arena,
                                record_table,
                                adt_table,
                                lowered_locals,
                            )?
                        } else {
                            lower_sum_match_arm_entry(
                                &resolved_patterns[i],
                                scr_reg,
                                scr_tag_reg,
                                &arm_labels[i],
                                &next_label,
                                next,
                                out,
                                env,
                                arena,
                                lowered_locals,
                            )?
                        };
                        // #2056: the guard may name this arm's bindings; prescan it now.
                        if let Some(guard) = arm.guard {
                            append_record_update_write_events_from_expr(
                                guard,
                                arena,
                                ownership_events,
                                lowered_locals,
                            )?;
                        }
                        if let Some(guard_reg) = lower_match_guard(
                            arm.guard,
                            arena,
                            next,
                            out,
                            &arm_env,
                            loop_stack,
                            fn_table,
                            record_table,
                            adt_table,
                            ret_ty.clone(),
                            closure_state,
                            ownership_events,
                            lowered_locals,
                        )? {
                            let guarded_body_label = format!("loop_match_{}_body_{}", id, i);
                            out.push(IrInstr::JmpIf {
                                cond: guard_reg,
                                label: guarded_body_label.clone(),
                            });
                            out.push(IrInstr::Jmp { label: next_label });
                            out.push(IrInstr::Label {
                                name: guarded_body_label,
                            });
                        }
                        for stmt in &arm.block {
                            lower_loop_expr_stmt(
                                *stmt,
                                arena,
                                next,
                                out,
                                &mut arm_env,
                                loop_stack,
                                fn_table,
                                record_table,
                                adt_table,
                                ret_ty.clone(),
                                closure_state,
                                ownership_events,
                                lowered_locals,
                            )?;
                        }
                        arm_env.pop_scope();
                        lowered_locals.pop_scope();
                        out.push(IrInstr::Jmp {
                            label: end_label.clone(),
                        });
                    }
                }
                _ => unreachable!("non-matchable scrutinee handled above"),
            }

            out.push(IrInstr::Label {
                name: default_label,
            });
            if exhaustive_without_default {
                let cond = alloc(next)?;
                out.push(IrInstr::LoadBool {
                    dst: cond,
                    val: false,
                });
                out.push(IrInstr::Assert {
                    cond,
                    origin: AssertOrigin::MatchFallthrough,
                });
            } else {
                let default = default
                    .as_ref()
                    .expect("non-exhaustive match statement requires explicit default in lowering");
                let mut def_env = env.clone();
                def_env.push_scope();
                lowered_locals.push_scope();
                for stmt in default {
                    lower_loop_expr_stmt(
                        *stmt,
                        arena,
                        next,
                        out,
                        &mut def_env,
                        loop_stack,
                        fn_table,
                        record_table,
                        adt_table,
                        ret_ty.clone(),
                        closure_state,
                        ownership_events,
                        lowered_locals,
                    )?;
                }
                def_env.pop_scope();
                lowered_locals.pop_scope();
                out.push(IrInstr::Jmp {
                    label: end_label.clone(),
                });
            }
            out.push(IrInstr::Label { name: end_label });
            Ok(())
        }
        _ => {
            // #1709 (FA-04-003): `ownership_events` is moved into `ctx` (not
            // reset to a fresh `Vec::new()`) and moved back out below, on the
            // same `core::mem::take`/restore pattern already used here for
            // `closure_state` - a statement lowered through this fallback can
            // itself generate real ownership events (e.g. a tuple/record
            // destructuring bind), and this is the one function-owned sink
            // for the enclosing loop expression; a fresh temporary here would
            // silently discard them.
            let mut ctx = LoweringCtx {
                next_reg: *next,
                next_label_id: out.len() as u32,
                terminal_trap_labels: BTreeSet::new(),
                loop_stack: loop_stack.clone(),
                closure_state: core::mem::take(closure_state),
                ensures: Vec::new(),
                ensures_result_symbol: None,
                invariants: Vec::new(),
                invariants_result_symbol: None,
                instrs: core::mem::take(out),
                ownership_events: core::mem::take(ownership_events),
                impls: Vec::new(),
                // #1724 (FA-04-018): same reasoning and pattern as
                // `ownership_events` immediately above - a statement
                // lowered through this fallback can introduce or resolve
                // real lexical bindings (e.g. `let x = ...;`), and this is
                // the one function-owned scope stack for the enclosing
                // loop expression; a fresh temporary here would silently
                // lose every binding introduced inside the fallback,
                // making later sibling statements in the same loop body
                // unable to resolve them.
                lowered_locals: core::mem::take(lowered_locals),
            };
            let result = lower_stmt(
                stmt_id,
                arena,
                &mut ctx,
                env,
                ret_ty,
                fn_table,
                record_table,
                adt_table,
            );
            *next = ctx.next_reg;
            *out = ctx.instrs;
            *loop_stack = ctx.loop_stack;
            *closure_state = ctx.closure_state;
            *ownership_events = ctx.ownership_events;
            *lowered_locals = ctx.lowered_locals;
            result
        }
    }
}

fn lower_match_expr(
    match_expr: &MatchExpr,
    arena: &AstArena,
    next: &mut u16,
    out: &mut Vec<IrInstr>,
    env: &ScopeEnv,
    loop_stack: &mut Vec<LoopLoweringFrame>,
    fn_table: &FnTable,
    record_table: &RecordTable,
    adt_table: &AdtTable,
    expected: Option<Type>,
    ret_ty: Type,
    closure_state: &mut ClosureLoweringState,
    ownership_events: &mut Vec<OwnershipPathEvent>,
    lowered_locals: &mut LoweredLocalEnv,
) -> Result<(u16, Type), FrontendError> {
    let (scr_reg, scr_ty) = lower_expr(
        match_expr.scrutinee,
        arena,
        next,
        out,
        env,
        loop_stack,
        fn_table,
        record_table,
        adt_table,
        ret_ty.clone(),
        closure_state,
        ownership_events,
        lowered_locals,
    )?;
    if !matches!(
        scr_ty,
        Type::Quad
            | Type::Adt(_)
            | Type::Option(_)
            | Type::Result(_, _)
            | Type::I32
            | Type::U32
            // SEP-W6-02: tuple scrutinee.
            | Type::Tuple(_)
    ) {
        return Err(FrontendError {
            detail: None,
            pos: 0,
            message: format!(
                "match expression scrutinee must be quad, enum, Option(T), Result(T, E), i32, u32, or tuple. Got: {:?}",
                scr_ty
            ),
        });
    }
    let exhaustive_without_default = if match_expr.default.is_none() {
        match missing_exhaustive_sum_variants(
            &scr_ty,
            match_expr.arms.iter().map(|arm| (&arm.pat, arm.guard)),
            arena,
            record_table,
            adt_table,
        )? {
            Some((family_label, missing)) if !missing.is_empty() => {
                return Err(non_exhaustive_match_error(&family_label, &missing, true)?)
            }
            Some(_) => true,
            None => {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message: "match expression requires default arm '_'".to_string(),
                });
            }
        }
    } else {
        false
    };

    let id = alloc_match_expr_id(next);
    let end_label = format!("match_expr_{}_end", id);
    let default_label = format!("match_expr_{}_default", id);
    let arm_labels: Vec<String> = (0..match_expr.arms.len())
        .map(|i| format!("match_expr_{}_arm_{}", id, i))
        .collect();
    let result_name = format!("__match_expr_{}_result", id);

    let mut result_ty = None;
    match scr_ty {
        Type::Quad => {
            for (i, arm) in match_expr.arms.iter().enumerate() {
                if i > 0 {
                    out.push(IrInstr::Label {
                        name: format!("match_expr_{}_check_{}", id, i),
                    });
                }
                let next_label = if i + 1 < match_expr.arms.len() {
                    format!("match_expr_{}_check_{}", id, i + 1)
                } else {
                    default_label.clone()
                };

                lower_scalar_match_test(&arm.pat, scr_reg, &scr_ty, &arm_labels[i], next, out)?;
                out.push(IrInstr::Jmp {
                    label: next_label.clone(),
                });

                out.push(IrInstr::Label {
                    name: arm_labels[i].clone(),
                });
                let mut arm_env = env.clone();
                arm_env.push_scope();
                lowered_locals.push_scope();
                // #2053: the guard may name this arm's bindings; prescan it now.
                if let Some(guard) = arm.guard {
                    append_record_update_write_events_from_expr(
                        guard,
                        arena,
                        ownership_events,
                        lowered_locals,
                    )?;
                }
                if let Some(guard_reg) = lower_match_guard(
                    arm.guard,
                    arena,
                    next,
                    out,
                    &arm_env,
                    loop_stack,
                    fn_table,
                    record_table,
                    adt_table,
                    ret_ty.clone(),
                    closure_state,
                    ownership_events,
                    lowered_locals,
                )? {
                    let guarded_body_label = format!("match_expr_{}_body_{}", id, i);
                    out.push(IrInstr::JmpIf {
                        cond: guard_reg,
                        label: guarded_body_label.clone(),
                    });
                    out.push(IrInstr::Jmp { label: next_label });
                    out.push(IrInstr::Label {
                        name: guarded_body_label,
                    });
                }
                let (arm_reg, arm_ty) = lower_value_block_expr(
                    &arm.block,
                    arena,
                    next,
                    out,
                    &arm_env,
                    loop_stack,
                    fn_table,
                    record_table,
                    adt_table,
                    expected.clone(),
                    ret_ty.clone(),
                    closure_state,
                    ownership_events,
                    lowered_locals,
                )?;
                arm_env.pop_scope();
                lowered_locals.pop_scope();
                if let Some(ref expected_ty) = result_ty {
                    if *expected_ty != arm_ty {
                        return Err(FrontendError {
                            detail: None,
                            pos: 0,
                            message: format!(
                                "match expression branch type mismatch in lowering: expected {:?}, got {:?}",
                                expected_ty, arm_ty
                            ),
                        });
                    }
                } else {
                    result_ty = Some(arm_ty);
                }
                out.push(IrInstr::StoreVar {
                    name: result_name.clone(),
                    src: arm_reg,
                    activation_site: None,
                    write_site: None,
                });
                out.push(IrInstr::Jmp {
                    label: end_label.clone(),
                });
            }
        }
        Type::I32 | Type::U32 => {
            for (i, arm) in match_expr.arms.iter().enumerate() {
                if i > 0 {
                    out.push(IrInstr::Label {
                        name: format!("match_expr_{}_check_{}", id, i),
                    });
                }
                let next_label = if i + 1 < match_expr.arms.len() {
                    format!("match_expr_{}_check_{}", id, i + 1)
                } else {
                    default_label.clone()
                };

                lower_scalar_match_test(&arm.pat, scr_reg, &scr_ty, &arm_labels[i], next, out)?;
                out.push(IrInstr::Jmp {
                    label: next_label.clone(),
                });

                out.push(IrInstr::Label {
                    name: arm_labels[i].clone(),
                });
                let mut arm_env = env.clone();
                arm_env.push_scope();
                lowered_locals.push_scope();
                // #2053: the guard may name this arm's bindings; prescan it now.
                if let Some(guard) = arm.guard {
                    append_record_update_write_events_from_expr(
                        guard,
                        arena,
                        ownership_events,
                        lowered_locals,
                    )?;
                }
                if let Some(guard_reg) = lower_match_guard(
                    arm.guard,
                    arena,
                    next,
                    out,
                    &arm_env,
                    loop_stack,
                    fn_table,
                    record_table,
                    adt_table,
                    ret_ty.clone(),
                    closure_state,
                    ownership_events,
                    lowered_locals,
                )? {
                    let guarded_body_label = format!("match_expr_{}_body_{}", id, i);
                    out.push(IrInstr::JmpIf {
                        cond: guard_reg,
                        label: guarded_body_label.clone(),
                    });
                    out.push(IrInstr::Jmp { label: next_label });
                    out.push(IrInstr::Label {
                        name: guarded_body_label,
                    });
                }
                let (arm_reg, arm_ty) = lower_value_block_expr(
                    &arm.block,
                    arena,
                    next,
                    out,
                    &arm_env,
                    loop_stack,
                    fn_table,
                    record_table,
                    adt_table,
                    expected.clone(),
                    ret_ty.clone(),
                    closure_state,
                    ownership_events,
                    lowered_locals,
                )?;
                arm_env.pop_scope();
                lowered_locals.pop_scope();
                if let Some(ref expected_ty) = result_ty {
                    if *expected_ty != arm_ty {
                        return Err(FrontendError {
                            detail: None,
                            pos: 0,
                            message: format!(
                                "match expression branch type mismatch in lowering: expected {:?}, got {:?}",
                                expected_ty, arm_ty
                            ),
                        });
                    }
                } else {
                    result_ty = Some(arm_ty);
                }
                out.push(IrInstr::StoreVar {
                    name: result_name.clone(),
                    src: arm_reg,
                    activation_site: None,
                    write_site: None,
                });
                out.push(IrInstr::Jmp {
                    label: end_label.clone(),
                });
            }
        }
        Type::Adt(_) | Type::Option(_) | Type::Result(_, _) | Type::Tuple(_) => {
            // SEP-W6-02: a tuple scrutinee or any nested pattern form takes the
            // nested lowering; every other match emits exactly the pre-W6-02 code.
            let nested = matches!(scr_ty, Type::Tuple(_))
                || match_expr.arms.iter().any(|arm| arm.pat.is_nested_form());
            let (scr_tag_reg, resolved_patterns) = if nested {
                (0, Vec::new())
            } else {
                let family = resolve_match_family_for_lowering(&scr_ty, arena, adt_table)?
                    .expect("sum scrutinee family should resolve");
                let scr_tag_reg = alloc(next)?;
                out.push(IrInstr::AdtTag {
                    dst: scr_tag_reg,
                    src: scr_reg,
                    adt_name: family.adt_name.clone(),
                });
                let resolved_patterns = match_expr
                    .arms
                    .iter()
                    .map(|arm| {
                        resolve_sum_match_arm_for_lowering(
                            &arm.pat,
                            &scr_ty,
                            arena,
                            record_table,
                            adt_table,
                        )
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                (scr_tag_reg, resolved_patterns)
            };

            for (i, arm) in match_expr.arms.iter().enumerate() {
                if i > 0 {
                    out.push(IrInstr::Label {
                        name: format!("match_expr_{}_check_{}", id, i),
                    });
                }
                let next_label = if i + 1 < match_expr.arms.len() {
                    format!("match_expr_{}_check_{}", id, i + 1)
                } else {
                    default_label.clone()
                };

                let mut arm_env = if nested {
                    lower_nested_match_arm_entry(
                        &arm.pat,
                        scr_reg,
                        &scr_ty,
                        &arm_labels[i],
                        &next_label,
                        next,
                        out,
                        env,
                        arena,
                        record_table,
                        adt_table,
                        lowered_locals,
                    )?
                } else {
                    lower_sum_match_arm_entry(
                        &resolved_patterns[i],
                        scr_reg,
                        scr_tag_reg,
                        &arm_labels[i],
                        &next_label,
                        next,
                        out,
                        env,
                        arena,
                        lowered_locals,
                    )?
                };
                // #2053: the guard may name this arm's bindings; prescan it now.
                if let Some(guard) = arm.guard {
                    append_record_update_write_events_from_expr(
                        guard,
                        arena,
                        ownership_events,
                        lowered_locals,
                    )?;
                }
                if let Some(guard_reg) = lower_match_guard(
                    arm.guard,
                    arena,
                    next,
                    out,
                    &arm_env,
                    loop_stack,
                    fn_table,
                    record_table,
                    adt_table,
                    ret_ty.clone(),
                    closure_state,
                    ownership_events,
                    lowered_locals,
                )? {
                    let guarded_body_label = format!("match_expr_{}_body_{}", id, i);
                    out.push(IrInstr::JmpIf {
                        cond: guard_reg,
                        label: guarded_body_label.clone(),
                    });
                    out.push(IrInstr::Jmp { label: next_label });
                    out.push(IrInstr::Label {
                        name: guarded_body_label,
                    });
                }
                let (arm_reg, arm_ty) = lower_value_block_expr(
                    &arm.block,
                    arena,
                    next,
                    out,
                    &arm_env,
                    loop_stack,
                    fn_table,
                    record_table,
                    adt_table,
                    expected.clone(),
                    ret_ty.clone(),
                    closure_state,
                    ownership_events,
                    lowered_locals,
                )?;
                arm_env.pop_scope();
                lowered_locals.pop_scope();
                if let Some(ref expected_ty) = result_ty {
                    if *expected_ty != arm_ty {
                        return Err(FrontendError {
                            detail: None,
                            pos: 0,
                            message: format!(
                                "match expression branch type mismatch in lowering: expected {:?}, got {:?}",
                                expected_ty, arm_ty
                            ),
                        });
                    }
                } else {
                    result_ty = Some(arm_ty);
                }
                out.push(IrInstr::StoreVar {
                    name: result_name.clone(),
                    src: arm_reg,
                    activation_site: None,
                    write_site: None,
                });
                out.push(IrInstr::Jmp {
                    label: end_label.clone(),
                });
            }
        }
        _ => unreachable!("non-matchable scrutinee handled above"),
    }

    if exhaustive_without_default {
        lower_impossible_match_trap(default_label, next, out)?;
    } else {
        let default = match_expr
            .default
            .as_ref()
            .expect("non-exhaustive match expression requires explicit default in lowering");
        out.push(IrInstr::Label {
            name: default_label,
        });
        let (default_reg, default_ty) = lower_value_block_expr(
            default,
            arena,
            next,
            out,
            env,
            loop_stack,
            fn_table,
            record_table,
            adt_table,
            expected,
            ret_ty,
            closure_state,
            ownership_events,
            lowered_locals,
        )?;
        if let Some(ref expected_ty) = result_ty {
            if *expected_ty != default_ty {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message: format!(
                        "match expression branch type mismatch in lowering: expected {:?}, got {:?}",
                        expected_ty, default_ty
                    ),
                });
            }
        } else {
            result_ty = Some(default_ty);
        }
        out.push(IrInstr::StoreVar {
            name: result_name.clone(),
            src: default_reg,
            activation_site: None,
            write_site: None,
        });
        out.push(IrInstr::Jmp {
            label: end_label.clone(),
        });
    }

    out.push(IrInstr::Label { name: end_label });
    let dst = alloc(next)?;
    out.push(IrInstr::LoadVar {
        dst,
        name: result_name,
    });
    Ok((
        dst,
        result_ty.expect("match expression lowering must establish a result type"),
    ))
}

fn lower_expr_stmt(
    expr_id: ExprId,
    arena: &AstArena,
    ctx: &mut LoweringCtx,
    env: &ScopeEnv,
    fn_table: &FnTable,
    record_table: &RecordTable,
    adt_table: &AdtTable,
    ret_ty: Type,
) -> Result<(), FrontendError> {
    lower_expr_stmt_with_parts(
        expr_id,
        arena,
        &mut ctx.next_reg,
        &mut ctx.instrs,
        env,
        &mut ctx.loop_stack,
        fn_table,
        record_table,
        adt_table,
        ret_ty,
        &mut ctx.closure_state,
        &mut ctx.ownership_events,
        &mut ctx.lowered_locals,
    )
}

fn alloc_if_expr_id(next: &mut u16) -> u16 {
    let id = *next;
    *next += 1;
    id
}

fn alloc_match_expr_id(next: &mut u16) -> u16 {
    let id = *next;
    *next += 1;
    id
}

fn alloc_loop_expr_id(next: &mut u16) -> u16 {
    let id = *next;
    *next += 1;
    id
}

fn map_access_instruction(structural_key: bool, scalar_instruction: IrInstr) -> IrInstr {
    if !structural_key {
        return scalar_instruction;
    }
    let (dst, name, args) = match scalar_instruction {
        IrInstr::MapContains { dst, map, key } => (dst, "$map_record_contains", vec![map, key]),
        IrInstr::MapGet {
            dst,
            map,
            key,
            default_val,
        } => (dst, "$map_record_get", vec![map, key, default_val]),
        IrInstr::MapSet { dst, map, key, val } => (dst, "$map_record_set", vec![map, key, val]),
        _ => unreachable!("map_access_instruction receives only Map access instructions"),
    };
    IrInstr::Call {
        dst: Some(dst),
        name: name.to_string(),
        args,
    }
}

fn lower_expr_stmt_with_parts(
    expr_id: ExprId,
    arena: &AstArena,
    next: &mut u16,
    out: &mut Vec<IrInstr>,
    env: &ScopeEnv,
    loop_stack: &mut Vec<LoopLoweringFrame>,
    fn_table: &FnTable,
    record_table: &RecordTable,
    adt_table: &AdtTable,
    ret_ty: Type,
    closure_state: &mut ClosureLoweringState,
    ownership_events: &mut Vec<OwnershipPathEvent>,
    lowered_locals: &mut LoweredLocalEnv,
) -> Result<(), FrontendError> {
    let expr = arena.expr(expr_id);
    if let Expr::Call(name, args) = expr {
        // SEP-W4: statement `panic(..)` / `unwrap(..)` / `expect(..)` share the
        // expression lowering (the value, if any, is discarded).
        if matches!(
            resolve_symbol_name(arena, *name)?,
            "unwrap" | "expect" | "panic"
        ) && !fn_table.contains_key(name)
        {
            lower_expr_with_expected(
                expr_id,
                arena,
                next,
                out,
                env,
                loop_stack,
                fn_table,
                record_table,
                adt_table,
                None,
                ret_ty,
                closure_state,
                ownership_events,
                lowered_locals,
            )?;
            return Ok(());
        }
        if is_builtin_assert_name(*name, arena, fn_table)? {
            if args.iter().any(|a| a.name.is_some()) {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message: "assert builtin takes exactly one positional argument".to_string(),
                });
            }
            if args.len() != 1 {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message: format!("assert builtin expects 1 arg, got {}", args.len()),
                });
            }
            let (cond, cond_ty) = lower_expr_with_expected(
                args[0].value,
                arena,
                next,
                out,
                env,
                loop_stack,
                fn_table,
                record_table,
                adt_table,
                Some(Type::Bool),
                ret_ty,
                closure_state,
                ownership_events,
                lowered_locals,
            )?;
            if cond_ty != Type::Bool {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message: format!("assert builtin requires bool condition, got {:?}", cond_ty),
                });
            }
            out.push(IrInstr::Assert {
                cond,
                origin: AssertOrigin::Assert,
            });
            return Ok(());
        }
        // builtin len(sequence) — allowed as statement (result discarded)
        if resolve_symbol_name(arena, *name)? == "len" {
            if args.len() != 1 || args.iter().any(|a| a.name.is_some()) {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message: "builtin 'len' takes exactly one positional argument".to_string(),
                });
            }
            let (src, arg_ty) = lower_expr_with_expected(
                args[0].value,
                arena,
                next,
                out,
                env,
                loop_stack,
                fn_table,
                record_table,
                adt_table,
                None,
                ret_ty,
                closure_state,
                ownership_events,
                lowered_locals,
            )?;
            return match &arg_ty {
                Type::Sequence(_) => {
                    let dst = alloc(next)?;
                    out.push(IrInstr::SequenceLen { dst, src });
                    Ok(())
                }
                _ => Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message: format!(
                        "builtin 'len' expects a Sequence argument, got {:?}",
                        arg_ty
                    ),
                }),
            };
        }
        // builtin is_empty(sequence) — allowed as statement (result discarded)
        if resolve_symbol_name(arena, *name)? == "is_empty" {
            if args.len() != 1 || args.iter().any(|a| a.name.is_some()) {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message: "builtin 'is_empty' takes exactly one positional argument".to_string(),
                });
            }
            let (src, arg_ty) = lower_expr_with_expected(
                args[0].value,
                arena,
                next,
                out,
                env,
                loop_stack,
                fn_table,
                record_table,
                adt_table,
                None,
                ret_ty,
                closure_state,
                ownership_events,
                lowered_locals,
            )?;
            return match &arg_ty {
                Type::Sequence(_) => {
                    let dst = alloc(next)?;
                    out.push(IrInstr::SequenceIsEmpty { dst, src });
                    Ok(())
                }
                _ => Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message: format!(
                        "builtin 'is_empty' expects a Sequence argument, got {:?}",
                        arg_ty
                    ),
                }),
            };
        }
        // builtin push / prepend — allowed as statement (result discarded, but should be assigned)
        let name_str_stmt = resolve_symbol_name(arena, *name)?;
        if name_str_stmt == "push" || name_str_stmt == "prepend" {
            if args.len() != 2 || args.iter().any(|a| a.name.is_some()) {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message: format!(
                        "builtin '{name_str_stmt}' takes exactly two positional arguments"
                    ),
                });
            }
            let (seq, seq_ty) = lower_expr_with_expected(
                args[0].value,
                arena,
                next,
                out,
                env,
                loop_stack,
                fn_table,
                record_table,
                adt_table,
                None,
                ret_ty.clone(),
                closure_state,
                ownership_events,
                lowered_locals,
            )?;
            let Type::Sequence(seq_type) = &seq_ty else {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message: format!(
                        "builtin '{name_str_stmt}' first argument must be a Sequence, got {:?}",
                        seq_ty
                    ),
                });
            };
            let elem_ty = seq_type.item.as_ref().clone();
            let (val, val_ty) = lower_expr_with_expected(
                args[1].value,
                arena,
                next,
                out,
                env,
                loop_stack,
                fn_table,
                record_table,
                adt_table,
                Some(elem_ty.clone()),
                ret_ty,
                closure_state,
                ownership_events,
                lowered_locals,
            )?;
            if val_ty != elem_ty {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message: format!(
                        "builtin '{name_str_stmt}' second argument type {:?} does not match \
                         sequence element type {:?}",
                        val_ty, elem_ty
                    ),
                });
            }
            let dst = alloc(next)?;
            if name_str_stmt == "push" {
                out.push(IrInstr::SequencePush { dst, seq, val });
            } else {
                out.push(IrInstr::SequencePrepend { dst, seq, val });
            }
            return Ok(());
        }
        // builtin contains(sequence, value) — allowed as statement (result discarded)
        if resolve_symbol_name(arena, *name)? == "contains" {
            if args.len() != 2 || args.iter().any(|a| a.name.is_some()) {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message: "builtin 'contains' takes exactly two positional arguments"
                        .to_string(),
                });
            }
            let (seq, seq_ty) = lower_expr_with_expected(
                args[0].value,
                arena,
                next,
                out,
                env,
                loop_stack,
                fn_table,
                record_table,
                adt_table,
                None,
                ret_ty.clone(),
                closure_state,
                ownership_events,
                lowered_locals,
            )?;
            let Type::Sequence(seq_type) = &seq_ty else {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message: format!(
                        "builtin 'contains' first argument must be a Sequence, got {:?}",
                        seq_ty
                    ),
                });
            };
            let elem_ty = seq_type.item.as_ref().clone();
            let (val, val_ty) = lower_expr_with_expected(
                args[1].value,
                arena,
                next,
                out,
                env,
                loop_stack,
                fn_table,
                record_table,
                adt_table,
                Some(elem_ty.clone()),
                ret_ty,
                closure_state,
                ownership_events,
                lowered_locals,
            )?;
            if val_ty != elem_ty {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message: format!(
                        "builtin 'contains' value type {:?} does not match element type {:?}",
                        val_ty, elem_ty
                    ),
                });
            }
            let dst = alloc(next)?;
            out.push(IrInstr::SequenceContains { dst, seq, val });
            return Ok(());
        }
        // builtin pop(sequence) — allowed as statement (result discarded)
        if resolve_symbol_name(arena, *name)? == "pop" {
            if args.len() != 1 || args.iter().any(|a| a.name.is_some()) {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message: "builtin 'pop' takes exactly one positional argument".to_string(),
                });
            }
            let (src, arg_ty) = lower_expr_with_expected(
                args[0].value,
                arena,
                next,
                out,
                env,
                loop_stack,
                fn_table,
                record_table,
                adt_table,
                None,
                ret_ty,
                closure_state,
                ownership_events,
                lowered_locals,
            )?;
            return match &arg_ty {
                Type::Sequence(_) => {
                    let dst = alloc(next)?;
                    out.push(IrInstr::SequencePop { dst, src });
                    Ok(())
                }
                _ => Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message: format!(
                        "builtin 'pop' expects a Sequence argument, got {:?}",
                        arg_ty
                    ),
                }),
            };
        }
        // builtin map_empty() as statement — rejected; result must be bound to a Map variable
        if resolve_symbol_name(arena, *name)? == "map_empty" {
            return Err(FrontendError {
                detail: None,
                pos: 0,
                message: "map_empty() requires a contextual Map(K, V) type and cannot be \
                          used as a statement; use 'let q: Map(K, V) = map_empty()'"
                    .to_string(),
            });
        }
        if matches!(resolve_symbol_name(arena, *name)?, "map_len" | "map_keys")
            && !fn_table.contains_key(name)
        {
            lower_expr_with_expected(
                expr_id,
                arena,
                next,
                out,
                env,
                loop_stack,
                fn_table,
                record_table,
                adt_table,
                None,
                ret_ty,
                closure_state,
                ownership_events,
                lowered_locals,
            )?;
            return Ok(());
        }
        // builtin map_contains(Map(K,V), K) as statement
        if resolve_symbol_name(arena, *name)? == "map_contains" {
            if args.len() != 2 || args.iter().any(|a| a.name.is_some()) {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message: "builtin 'map_contains' takes exactly two positional arguments"
                        .to_string(),
                });
            }
            let (map_reg, map_ty) = lower_expr_with_expected(
                args[0].value,
                arena,
                next,
                out,
                env,
                loop_stack,
                fn_table,
                record_table,
                adt_table,
                None,
                ret_ty.clone(),
                closure_state,
                ownership_events,
                lowered_locals,
            )?;
            let Type::Map(ref map_type) = map_ty else {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message: format!(
                        "builtin 'map_contains' first argument must be Map, got {:?}",
                        map_ty
                    ),
                });
            };
            let key_ty = map_type.key.as_ref().clone();
            let structural_key = matches!(key_ty, Type::Record(_));
            let (key_reg, _) = lower_expr_with_expected(
                args[1].value,
                arena,
                next,
                out,
                env,
                loop_stack,
                fn_table,
                record_table,
                adt_table,
                Some(key_ty),
                ret_ty,
                closure_state,
                ownership_events,
                lowered_locals,
            )?;
            let dst = alloc(next)?;
            out.push(map_access_instruction(
                structural_key,
                IrInstr::MapContains {
                    dst,
                    map: map_reg,
                    key: key_reg,
                },
            ));
            return Ok(());
        }
        // builtin map_get(Map(K,V), K, V) as statement
        if resolve_symbol_name(arena, *name)? == "map_get" {
            if args.len() != 3 || args.iter().any(|a| a.name.is_some()) {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message: "builtin 'map_get' takes exactly three positional arguments"
                        .to_string(),
                });
            }
            let (map_reg, map_ty) = lower_expr_with_expected(
                args[0].value,
                arena,
                next,
                out,
                env,
                loop_stack,
                fn_table,
                record_table,
                adt_table,
                None,
                ret_ty.clone(),
                closure_state,
                ownership_events,
                lowered_locals,
            )?;
            let Type::Map(ref map_type) = map_ty else {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message: format!(
                        "builtin 'map_get' first argument must be Map, got {:?}",
                        map_ty
                    ),
                });
            };
            let key_ty = map_type.key.as_ref().clone();
            let structural_key = matches!(key_ty, Type::Record(_));
            let val_ty = map_type.val.as_ref().clone();
            let (key_reg, _) = lower_expr_with_expected(
                args[1].value,
                arena,
                next,
                out,
                env,
                loop_stack,
                fn_table,
                record_table,
                adt_table,
                Some(key_ty),
                ret_ty.clone(),
                closure_state,
                ownership_events,
                lowered_locals,
            )?;
            let (default_reg, _) = lower_expr_with_expected(
                args[2].value,
                arena,
                next,
                out,
                env,
                loop_stack,
                fn_table,
                record_table,
                adt_table,
                Some(val_ty),
                ret_ty,
                closure_state,
                ownership_events,
                lowered_locals,
            )?;
            let dst = alloc(next)?;
            out.push(map_access_instruction(
                structural_key,
                IrInstr::MapGet {
                    dst,
                    map: map_reg,
                    key: key_reg,
                    default_val: default_reg,
                },
            ));
            return Ok(());
        }
        // builtin map_set(Map(K,V), K, V) as statement
        if resolve_symbol_name(arena, *name)? == "map_set" {
            if args.len() != 3 || args.iter().any(|a| a.name.is_some()) {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message: "builtin 'map_set' takes exactly three positional arguments"
                        .to_string(),
                });
            }
            let (map_reg, map_ty) = lower_expr_with_expected(
                args[0].value,
                arena,
                next,
                out,
                env,
                loop_stack,
                fn_table,
                record_table,
                adt_table,
                None,
                ret_ty.clone(),
                closure_state,
                ownership_events,
                lowered_locals,
            )?;
            let Type::Map(ref map_type) = map_ty else {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message: format!(
                        "builtin 'map_set' first argument must be Map, got {:?}",
                        map_ty
                    ),
                });
            };
            let key_ty = map_type.key.as_ref().clone();
            let structural_key = matches!(key_ty, Type::Record(_));
            let val_ty = map_type.val.as_ref().clone();
            let (key_reg, _) = lower_expr_with_expected(
                args[1].value,
                arena,
                next,
                out,
                env,
                loop_stack,
                fn_table,
                record_table,
                adt_table,
                Some(key_ty),
                ret_ty.clone(),
                closure_state,
                ownership_events,
                lowered_locals,
            )?;
            let (val_reg, _) = lower_expr_with_expected(
                args[2].value,
                arena,
                next,
                out,
                env,
                loop_stack,
                fn_table,
                record_table,
                adt_table,
                Some(val_ty),
                ret_ty,
                closure_state,
                ownership_events,
                lowered_locals,
            )?;
            let dst = alloc(next)?;
            out.push(map_access_instruction(
                structural_key,
                IrInstr::MapSet {
                    dst,
                    map: map_reg,
                    key: key_reg,
                    val: val_reg,
                },
            ));
            return Ok(());
        }
        // builtin print(msg: text) as statement
        if resolve_symbol_name(arena, *name)? == "print" {
            if args.len() != 1 || args.iter().any(|a| a.name.is_some()) {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message: "builtin 'print' takes exactly one positional argument (msg: text)"
                        .to_string(),
                });
            }
            let (arg_reg, _) = lower_expr(
                args[0].value,
                arena,
                next,
                out,
                env,
                loop_stack,
                fn_table,
                record_table,
                adt_table,
                ret_ty,
                closure_state,
                ownership_events,
                lowered_locals,
            )?;
            out.push(IrInstr::Call {
                dst: None,
                name: "print".to_string(),
                args: vec![arg_reg],
            });
            return Ok(());
        }
        // builtin random_seed(seed: i32) as statement — valid (discards Unit result)
        if resolve_symbol_name(arena, *name)? == "random_seed" {
            if args.len() != 1 || args.iter().any(|a| a.name.is_some()) {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message:
                        "builtin 'random_seed' takes exactly one positional argument (seed: i32)"
                            .to_string(),
                });
            }
            let (seed_reg, _) = lower_expr_with_expected(
                args[0].value,
                arena,
                next,
                out,
                env,
                loop_stack,
                fn_table,
                record_table,
                adt_table,
                Some(Type::I32),
                ret_ty,
                closure_state,
                ownership_events,
                lowered_locals,
            )?;
            let dst = alloc(next)?;
            out.push(IrInstr::RngSeed {
                dst,
                seed: seed_reg,
            });
            return Ok(());
        }
        // builtin random_next_i32(lo, hi) as statement — valid (discards i32 result)
        if resolve_symbol_name(arena, *name)? == "random_next_i32" {
            if args.len() != 2 || args.iter().any(|a| a.name.is_some()) {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message:
                        "builtin 'random_next_i32' takes exactly two positional arguments (lo: i32, hi: i32)"
                            .to_string(),
                });
            }
            let (lo_reg, _) = lower_expr_with_expected(
                args[0].value,
                arena,
                next,
                out,
                env,
                loop_stack,
                fn_table,
                record_table,
                adt_table,
                Some(Type::I32),
                ret_ty.clone(),
                closure_state,
                ownership_events,
                lowered_locals,
            )?;
            let (hi_reg, _) = lower_expr_with_expected(
                args[1].value,
                arena,
                next,
                out,
                env,
                loop_stack,
                fn_table,
                record_table,
                adt_table,
                Some(Type::I32),
                ret_ty,
                closure_state,
                ownership_events,
                lowered_locals,
            )?;
            let dst = alloc(next)?;
            out.push(IrInstr::RngNextI32 {
                dst,
                lo: lo_reg,
                hi: hi_reg,
            });
            return Ok(());
        }
        let name_str = resolve_symbol_name(arena, *name)?;
        if matches!(
            name_str,
            "qtruth_and" | "qtruth_or" | "qtruth_not" | "qtruth_impl"
        ) {
            let expected_arity = if name_str == "qtruth_not" { 1 } else { 2 };
            if args.len() != expected_arity || args.iter().any(|arg| arg.name.is_some()) {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message: format!(
                        "builtin '{name_str}' takes exactly {expected_arity} positional argument{}",
                        if expected_arity == 1 { "" } else { "s" }
                    ),
                });
            }
            let mut regs = Vec::with_capacity(expected_arity);
            for arg in args {
                let (reg, arg_ty) = lower_expr_with_expected(
                    arg.value,
                    arena,
                    next,
                    out,
                    env,
                    loop_stack,
                    fn_table,
                    record_table,
                    adt_table,
                    Some(Type::Quad),
                    ret_ty.clone(),
                    closure_state,
                    ownership_events,
                    lowered_locals,
                )?;
                if arg_ty != Type::Quad {
                    return Err(FrontendError {
                        detail: None,
                        pos: 0,
                        message: format!(
                            "builtin '{name_str}' expects quad arguments, got {:?}",
                            arg_ty
                        ),
                    });
                }
                regs.push(reg);
            }
            let dst = alloc(next)?;
            match name_str {
                "qtruth_and" => out.push(IrInstr::QTruthAnd {
                    dst,
                    lhs: regs[0],
                    rhs: regs[1],
                }),
                "qtruth_or" => out.push(IrInstr::QTruthOr {
                    dst,
                    lhs: regs[0],
                    rhs: regs[1],
                }),
                "qtruth_not" => out.push(IrInstr::QTruthNot { dst, src: regs[0] }),
                "qtruth_impl" => out.push(IrInstr::QTruthImpl {
                    dst,
                    lhs: regs[0],
                    rhs: regs[1],
                }),
                _ => unreachable!("qtruth intrinsic was checked above"),
            }
            return Ok(());
        }
        let sig = if let Some(s) = fn_table.get(name) {
            s.clone()
        } else if let Some(s) = builtin_sig(resolve_symbol_name(arena, *name)?) {
            s
        } else if let Some(Type::Closure(closure_ty)) = env.get(*name) {
            return lower_direct_closure_call_stmt(
                *name,
                args,
                &closure_ty,
                arena,
                next,
                out,
                env,
                loop_stack,
                fn_table,
                record_table,
                adt_table,
                ret_ty,
                closure_state,
                ownership_events,
                lowered_locals,
            );
        } else {
            return Err(FrontendError {
                detail: None,
                pos: 0,
                message: format!("unknown function '{}'", resolve_symbol_name(arena, *name)?),
            });
        };
        let (callee, sig) = closure_state
            .generics
            .call_signature(expr_id, *name, sig, arena)?;
        let ordered_args = reorder_call_args(*name, args, &sig, arena)?;
        // See the call-expression path above (FA-04-016 / #1722): evaluate in
        // source order, assign into declared parameter slots.
        let mut regs: Vec<Option<u16>> = vec![None; ordered_args.slots.len()];
        for &slot in &ordered_args.eval_order {
            let arg = ordered_args.slots[slot];
            let (r, t) = lower_expr_with_expected(
                arg,
                arena,
                next,
                out,
                env,
                loop_stack,
                fn_table,
                record_table,
                adt_table,
                Some(sig.params[slot].clone()),
                ret_ty.clone(),
                closure_state,
                ownership_events,
                lowered_locals,
            )?;
            if t != sig.params[slot] {
                return Err(FrontendError {
                    detail: None,
                    pos: 0,
                    message: format!(
                        "arg {} for '{}' type mismatch",
                        slot,
                        resolve_symbol_name(arena, *name)?
                    ),
                });
            }
            regs[slot] = Some(r);
        }
        let regs: Vec<u16> = regs.into_iter().flatten().collect();
        let dst = if sig.ret == Type::Unit {
            None
        } else {
            Some(alloc(next)?)
        };
        out.push(IrInstr::Call {
            dst,
            name: callee,
            args: regs,
        });
        return Ok(());
    }

    let _ = lower_expr(
        expr_id,
        arena,
        next,
        out,
        env,
        loop_stack,
        fn_table,
        record_table,
        adt_table,
        ret_ty,
        closure_state,
        ownership_events,
        lowered_locals,
    )?;
    Ok(())
}

/// #1724 (FA-04-018): the canonical authority mapping a lexical source
/// binding to its lowered runtime-local key. `SymbolId` is a pure
/// spelling-interned identity (`AstArena::intern_symbol` is a
/// `BTreeMap<String, SymbolId>` keyed only by text - confirmed by direct
/// inspection and empirically: `let x = 1; if true { let x = 2; ... }`
/// gives the outer declaration, the inner declaration, and every use the
/// exact same `SymbolId`) - it is not declaration-unique, so it cannot be
/// used directly as a runtime-local key, and neither can
/// `format!("__local_{}", symbol_id.0)`, since two shadowed declarations
/// can share it. Only this scope stack (deliberately mirroring
/// `ScopeEnv`'s own scope push/pop shape) distinguishes them. Knows as
/// little as possible: scope, source symbol, lowered local key - it
/// duplicates none of `ScopeEnv`'s type/mutability/constness/ownership
/// state. One `LoweredLocalEnv` per `IrFunction`: same-function nested
/// lowering shares it; a lifted closure child gets its own fresh instance,
/// the same as `ownership_events` (#1709) and `local_next`/
/// `local_loop_stack` already do at that exact boundary.
#[derive(Debug, Default)]
struct LoweredLocalEnv {
    scopes: Vec<BTreeMap<SymbolId, String>>,
    next_id: u32,
    next_activation_site: u32,
    /// #1891 Checkpoint W2A: separate monotonic counter from
    /// `next_activation_site` - `WriteSiteId` and `ActivationSiteId` are
    /// different authorities (see `WriteSiteId`'s own doc comment) and must
    /// never share, derive from, or be compared against one another's
    /// numbering.
    next_write_site: u32,
    /// The function's parameters and their keys as bound on entry: the only
    /// names besides `result` that a contract clause can refer to. Recorded
    /// before the body, whose top-level `let`s share the parameters' scope.
    contract_scope: Option<(ScopeEnv, BTreeMap<SymbolId, String>)>,
}

impl LoweredLocalEnv {
    fn new() -> Self {
        Self {
            scopes: vec![BTreeMap::new()],
            next_id: 0,
            next_activation_site: 0,
            next_write_site: 0,
            contract_scope: None,
        }
    }

    /// Makes the function's parameters the only visible names and returns
    /// their environment with the scopes of the body, which the caller puts
    /// back after lowering the clauses.
    #[allow(clippy::type_complexity)]
    fn enter_contract_scope(
        &mut self,
    ) -> Result<(ScopeEnv, Vec<BTreeMap<SymbolId, String>>), FrontendError> {
        let (env, keys) = self.contract_scope.clone().ok_or(FrontendError {
            detail: None,
            pos: 0,
            message: "contract clause lowered outside a function".to_string(),
        })?;
        Ok((env, core::mem::replace(&mut self.scopes, vec![keys])))
    }

    fn fresh_activation_site(&mut self) -> Result<ActivationSiteId, FrontendError> {
        let id = self.next_activation_site;
        self.next_activation_site =
            self.next_activation_site
                .checked_add(1)
                .ok_or(FrontendError {
                    detail: None,
                    pos: 0,
                    message: "activation site id exceeds v0 limit".to_string(),
                })?;
        Ok(ActivationSiteId(id))
    }

    /// #1891 Checkpoint W2A: mints a fresh, function-local `WriteSiteId`.
    /// Every call returns a distinct id - repeated assignments to the same
    /// lowered binding (`x = 1; x = 2;`) must each get their own site,
    /// since binding identity is not execution-site identity (item 5 of the
    /// W2A brief).
    fn fresh_write_site(&mut self) -> Result<WriteSiteId, FrontendError> {
        let id = self.next_write_site;
        self.next_write_site = self.next_write_site.checked_add(1).ok_or(FrontendError {
            detail: None,
            pos: 0,
            message: "write site id exceeds v0 limit".to_string(),
        })?;
        Ok(WriteSiteId(id))
    }

    fn push_scope(&mut self) {
        self.scopes.push(BTreeMap::new());
    }

    fn pop_scope(&mut self) {
        if self.scopes.len() > 1 {
            self.scopes.pop();
        }
    }

    /// Introduces a fresh lexical binding for `symbol` in the current
    /// (innermost) scope, allocating a new, deterministic,
    /// source-unreachable runtime-local key (`is_ascii_alphabetic()` gates
    /// every admitted identifier's first character - confirmed by direct
    /// lexer inspection - so no admitted source identifier can ever begin
    /// with `_`, making the `__sm_local_` prefix collision-safe). Must be
    /// called exactly once per lexical declaration (`let`/`const`/
    /// parameter/pattern binding/loop variable) - never for a use or an
    /// assignment to an already-existing binding.
    fn bind(&mut self, arena: &AstArena, symbol: SymbolId) -> Result<String, FrontendError> {
        let spelling = resolve_symbol_name(arena, symbol)?;
        let id = self.next_id;
        self.next_id += 1;
        let key = format!("__sm_local_{}_{}", id, spelling);
        self.scopes
            .last_mut()
            .expect("LoweredLocalEnv always has at least one scope")
            .insert(symbol, key.clone());
        Ok(key)
    }

    /// Resolves a use (read) or an assignment target (an existing binding,
    /// not a new declaration) to the runtime-local key of the exact
    /// binding currently selected by lexical scope - the innermost scope
    /// that has one. Fails closed: no fallback to the raw source spelling
    /// on a missing mapping (#1724 §16) - that would reintroduce exactly
    /// the identity collapse this authority exists to repair.
    fn resolve(&self, arena: &AstArena, symbol: SymbolId) -> Result<String, FrontendError> {
        for scope in self.scopes.iter().rev() {
            if let Some(key) = scope.get(&symbol) {
                return Ok(key.clone());
            }
        }
        Err(FrontendError {
            detail: None,
            pos: 0,
            message: format!(
                "cannot resolve lexical binding '{}' during lowering",
                resolve_symbol_name(arena, symbol)?
            ),
        })
    }

    /// Seeds a binding using the *exact* source spelling as its own
    /// lowered key, bypassing the mangled/counter-based scheme `bind`
    /// uses. Reserved for `lower_expr_to_ir`'s pre-populated `var_types`
    /// map: those symbols name pre-existing VM frame locals supplied by
    /// the caller under their raw source spelling, not a fresh lexical
    /// declaration this function itself lowers - there is no
    /// corresponding `StoreVar` to mangle, and no possibility of
    /// shadowing in a flat, statement-free `HashMap<SymbolId, Type>`.
    /// Must not be used anywhere lexical scoping/shadowing applies.
    fn bind_raw(&mut self, arena: &AstArena, symbol: SymbolId) -> Result<(), FrontendError> {
        let spelling = resolve_symbol_name(arena, symbol)?.to_string();
        self.scopes
            .last_mut()
            .expect("LoweredLocalEnv always has at least one scope")
            .insert(symbol, spelling);
        Ok(())
    }
}

#[derive(Debug, Default)]
struct PendingLiftedFunc {
    name: String,
    allocated: u16,
    /// #2136: the highest register count the lifted body reached.
    peak: u16,
    instrs: Vec<IrInstr>,
    ownership_events: Vec<OwnershipPathEvent>,
    param_types: Vec<Type>,
}

#[derive(Debug, Default)]
struct ClosureLoweringState<'a> {
    generics: GenericContext<'a>,
    parent_fn_name: String,
    next_closure_id: u32,
    lifted_funcs: Vec<PendingLiftedFunc>,
    /// #2120: `true` only while `lower_function_to_ir_with_tables` re-lowers a
    /// function whose first lowering allocated more registers than
    /// `VERIFIED_LOCAL_REGISTER_BUDGET`. Lives here because this is the one
    /// per-function mutable state threaded through every expression-lowering
    /// call (and moved, never recreated, by the nested statement path).
    reclaim_literal_aggregate_registers: bool,
    reclaim_lifted: BTreeSet<String>,
    /// #2136: number of unsuffixed left literals whose result register is
    /// held while their right operand is lowered. While it is non-zero, the
    /// outermost literal-only aggregate of a re-lowered function (#2120)
    /// forms its result in its first operand register instead of reserving
    /// one before its operands, which gives back the register the held
    /// literal costs at exactly the point where the base reached its peak.
    held_left_literals: Vec<ExprId>,
    /// #2136 route C: high-water mark of the register counter in the
    /// function being lowered (the counter itself falls back at #2120
    /// reclamation points, so its final value is not the emitted peak).
    register_peak: u16,
    /// #2136 route C: left literals whose value is spilled to a named local
    /// slot while their right operand runs (third lowering pass only).
    spill_left_literals: BTreeSet<ExprId>,
    /// #2136: equal constant operands of a literal-only aggregate share a
    /// register (third and fourth lowering passes only).
    share_aggregate_constants: bool,
    /// #2136: lowers an unsuffixed left literal after its right operand, as
    /// `ccb73432` did. Used only to measure whether that order fit the
    /// register budget; the lowering it produces is never emitted.
    base_order_oracle: bool,
    /// #2136: how many more operand registers literal-only aggregates under
    /// held left literals may still share (see `share_constant_operand`).
    share_budget: usize,
    /// #2136 route C: left literals a re-lowering pass found held at a point
    /// whose register peak exceeded the budget, outermost first.
    spill_requests: BTreeSet<ExprId>,
    /// #2136: spilled left literals that could give up their register in no
    /// way (no reload, no free slot name, not a wide literal). A lowering that
    /// reports one is discarded and the function is lowered again without
    /// them in the spill set (see `lower_function_to_ir_with_tables`).
    unspillable_left_literals: BTreeSet<ExprId>,
    /// #2136 route C: number of spilled left literals live at this point;
    /// names the slot so nested spills never share one.
    /// #2136 E: one set per spilled left literal whose right operand is
    /// being lowered: the slot names taken inside that right operand.
    spill_used_names: Vec<BTreeSet<String>>,
    /// #2136 route C: per function, strings the function already holds that
    /// name no local (callee names), reused as spill slot names so a spill
    /// adds no entry to the function's string table where one is available.
    spill_slot_candidates: BTreeMap<String, Vec<String>>,
    /// The candidates of the function being lowered.
    spill_slot_names: Vec<String>,
    /// SEP-W2: impls for static trait-method dispatch at call sites.
    impls: Vec<sm_front::ImplDecl>,
}

#[derive(Debug, Default)]
struct LoweringCtx<'a> {
    next_reg: u16,
    next_label_id: u32,
    /// SEP-EVO-W1-D: labels of terminal implicit-default trap blocks whose
    /// closing self-jump counts as returning (see `ends_with_ret`).
    terminal_trap_labels: BTreeSet<String>,
    loop_stack: Vec<LoopLoweringFrame>,
    closure_state: ClosureLoweringState<'a>,
    ensures: Vec<ExprId>,
    ensures_result_symbol: Option<SymbolId>,
    invariants: Vec<ExprId>,
    invariants_result_symbol: Option<SymbolId>,
    instrs: Vec<IrInstr>,
    ownership_events: Vec<OwnershipPathEvent>,
    impls: Vec<sm_front::ImplDecl>,
    lowered_locals: LoweredLocalEnv,
}

#[derive(Debug, Clone)]
struct LoopLoweringFrame {
    kind: LoopLoweringFrameKind,
    end_label: String,
    continue_label: String,
    result_name: String,
    result_ty: Option<Type>,
    expected_ty: Option<Type>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LoopLoweringFrameKind {
    Expression,
    Control,
}

impl<'a> LoweringCtx<'a> {
    fn new(
        parent_fn_name: String,
        ensures: Vec<ExprId>,
        ensures_result_symbol: Option<SymbolId>,
        invariants: Vec<ExprId>,
        invariants_result_symbol: Option<SymbolId>,
        impl_list: &[sm_front::ImplDecl],
    ) -> Self {
        Self {
            next_reg: 0,
            next_label_id: 0,
            terminal_trap_labels: BTreeSet::new(),
            loop_stack: Vec::new(),
            closure_state: ClosureLoweringState {
                generics: GenericContext::default(),
                parent_fn_name,
                next_closure_id: 0,
                lifted_funcs: Vec::new(),
                reclaim_literal_aggregate_registers: false,
                reclaim_lifted: BTreeSet::new(),
                held_left_literals: Vec::new(),
                register_peak: 0,
                share_aggregate_constants: false,
                base_order_oracle: false,
                share_budget: 0,
                spill_left_literals: BTreeSet::new(),
                spill_requests: BTreeSet::new(),
                unspillable_left_literals: BTreeSet::new(),
                spill_used_names: Vec::new(),
                spill_slot_candidates: BTreeMap::new(),
                spill_slot_names: Vec::new(),
                impls: impl_list.to_vec(),
            },
            ensures,
            ensures_result_symbol,
            invariants,
            invariants_result_symbol,
            instrs: Vec::new(),
            ownership_events: Vec::new(),
            impls: impl_list.to_vec(),
            lowered_locals: LoweredLocalEnv::new(),
        }
    }

    fn next_if_id(&mut self) -> u32 {
        let id = self.next_label_id;
        self.next_label_id += 1;
        id
    }

    fn ends_with_ret(&self) -> bool {
        match self.instrs.last() {
            Some(IrInstr::Ret { .. }) => true,
            // SEP-EVO-W1-D: the self-jump closing a terminal implicit-default
            // trap; control never leaves that block.
            Some(IrInstr::Jmp { label }) => self.terminal_trap_labels.contains(label),
            _ => false,
        }
    }

    /// S2043 CP04: closes a branch of a statement `if`/`match`. A branch
    /// whose lowering ended in `Ret` cannot reach the join, so no jump is
    /// emitted for it; otherwise it jumps to `join`. Returns whether the
    /// join gained a predecessor.
    fn jump_to_join_unless_returned(&mut self, join: &str) -> bool {
        if self.ends_with_ret() {
            return false;
        }
        self.instrs.push(IrInstr::Jmp {
            label: join.to_string(),
        });
        true
    }
}

fn find_contract_result_symbol(
    contract_ensures: &[ExprId],
    arena: &AstArena,
) -> Result<Option<SymbolId>, FrontendError> {
    for condition in contract_ensures {
        if let Some(symbol) = find_named_var_symbol(*condition, arena, "result")? {
            return Ok(Some(symbol));
        }
    }
    Ok(None)
}

fn contract_clause_references_result(
    expr_id: ExprId,
    arena: &AstArena,
) -> Result<bool, FrontendError> {
    Ok(find_named_var_symbol(expr_id, arena, "result")?.is_some())
}

fn find_named_var_symbol(
    expr_id: ExprId,
    arena: &AstArena,
    name: &str,
) -> Result<Option<SymbolId>, FrontendError> {
    match arena.expr(expr_id) {
        Expr::Var(symbol_id) => {
            if resolve_symbol_name(arena, *symbol_id)? == name {
                Ok(Some(*symbol_id))
            } else {
                Ok(None)
            }
        }
        Expr::Tuple(items) => {
            for item in items {
                if let Some(symbol) = find_named_var_symbol(*item, arena, name)? {
                    return Ok(Some(symbol));
                }
            }
            Ok(None)
        }
        Expr::RecordField(field_expr) => find_named_var_symbol(field_expr.base, arena, name),
        Expr::SequenceIndex(index_expr) => {
            if let Some(symbol) = find_named_var_symbol(index_expr.base, arena, name)? {
                return Ok(Some(symbol));
            }
            find_named_var_symbol(index_expr.index, arena, name)
        }
        Expr::Unary(_, inner) => find_named_var_symbol(*inner, arena, name),
        Expr::Binary(lhs, _, rhs) => {
            if let Some(symbol) = find_named_var_symbol(*lhs, arena, name)? {
                return Ok(Some(symbol));
            }
            find_named_var_symbol(*rhs, arena, name)
        }
        _ => Ok(None),
    }
}

// #1725 (FA-04-018/019): both of these resolve their `Expr::Var` root
// through `LoweredLocalEnv`, the same scope-aware authority `StoreVar`/
// `LoadVar` resolve through, so the `AccessPath` they hand back carries the
// exact lowered runtime-local key for the binding *currently* selected by
// lexical scope at this call site - not a raw, scope-blind frontend
// `SymbolId`. `resolve` fails closed (no fallback to raw spelling); that
// failure propagates as `Err` here rather than collapsing to `None`; a
// resolve miss on an already-typechecked `Expr::Var` means a producer bug
// upstream, not a legitimate "no path" case indistinguishable from e.g. a
// numeric literal.
fn sequence_access_path_from_expr(
    expr_id: ExprId,
    arena: &AstArena,
    lowered_locals: &LoweredLocalEnv,
) -> Result<Option<SequenceOwnershipPath>, FrontendError> {
    match arena.expr(expr_id) {
        Expr::Var(name) => Ok(Some(SequenceOwnershipPath::Exact(AccessPath::new(
            lowered_locals.resolve(arena, *name)?,
        )))),
        Expr::SequenceIndex(index_expr) => {
            let Some(base) =
                sequence_access_path_from_expr(index_expr.base, arena, lowered_locals)?
            else {
                return Ok(None);
            };
            let base_path = base.as_path().clone();
            if base.is_dynamic_fallback() {
                return Ok(Some(SequenceOwnershipPath::DynamicFallback(base_path)));
            }
            let Expr::NumericLiteral(NumericLiteral::I32(index)) = arena.expr(index_expr.index)
            else {
                return Ok(Some(SequenceOwnershipPath::DynamicFallback(base_path)));
            };
            if *index < 0 {
                return Ok(Some(SequenceOwnershipPath::DynamicFallback(base_path)));
            }
            let Some(index) = u32::try_from(*index).ok() else {
                return Ok(None);
            };
            Ok(Some(SequenceOwnershipPath::Exact(
                base_path.sequence_index_static(index),
            )))
        }
        _ => Ok(None),
    }
}

fn direct_record_access_path_from_expr(
    expr_id: ExprId,
    arena: &AstArena,
    lowered_locals: &LoweredLocalEnv,
) -> Result<Option<AccessPath>, FrontendError> {
    match arena.expr(expr_id) {
        Expr::Var(name) => Ok(Some(AccessPath::new(lowered_locals.resolve(arena, *name)?))),
        _ => Ok(None),
    }
}

// #1725 (FA-04-019): threads `lowered_locals` (read-only) through this
// producer so `direct_record_access_path_from_expr`/
// `sequence_access_path_from_expr` resolve their `AccessPath` roots through
// the same scope-aware `LoweredLocalEnv` authority `StoreVar`/`LoadVar` do,
// at the exact lowering-walk position this producer is called from (every
// call site already has `lowered_locals` live in scope for the surrounding
// `lower_expr`/`lower_stmt` call, so this mirrors the current scope state
// exactly). Returns `Result` now (was `()`) purely to propagate a resolve
// failure fail-closed instead of a silent fallback.
fn append_record_update_write_events_from_expr(
    expr_id: ExprId,
    arena: &AstArena,
    ownership_events: &mut Vec<OwnershipPathEvent>,
    lowered_locals: &LoweredLocalEnv,
) -> Result<(), FrontendError> {
    match arena.expr(expr_id) {
        Expr::Tuple(items) => {
            for item in items {
                append_record_update_write_events_from_expr(
                    *item,
                    arena,
                    ownership_events,
                    lowered_locals,
                )?;
            }
        }
        Expr::RecordLiteral(record_literal) => {
            for field in &record_literal.fields {
                append_record_update_write_events_from_expr(
                    field.value,
                    arena,
                    ownership_events,
                    lowered_locals,
                )?;
            }
        }
        Expr::RecordField(field_expr) => {
            append_record_update_write_events_from_expr(
                field_expr.base,
                arena,
                ownership_events,
                lowered_locals,
            )?;
        }
        Expr::SequenceLiteral(sequence) => {
            for item in &sequence.items {
                append_record_update_write_events_from_expr(
                    *item,
                    arena,
                    ownership_events,
                    lowered_locals,
                )?;
            }
        }
        Expr::SequenceIndex(index_expr) => {
            append_record_update_write_events_from_expr(
                index_expr.base,
                arena,
                ownership_events,
                lowered_locals,
            )?;
            append_record_update_write_events_from_expr(
                index_expr.index,
                arena,
                ownership_events,
                lowered_locals,
            )?;
        }
        Expr::RecordUpdate(update_expr) => {
            // #1891 Checkpoint W2A: this RecordUpdate's own `Write(Field)`
            // events are no longer produced here. They are minted directly
            // inside `lower_expr_with_expected`'s own `Expr::RecordUpdate`
            // arm, at the exact point that expression's real `MakeRecord`
            // is emitted, so the same `WriteSiteId` can be attached to both
            // without any later, positional, or ordinal correlation (see
            // that arm's own comment for the full proof). This prescan
            // still recurses into `base` and each field's value expression
            // below - unchanged - since either may itself contain a nested
            // RecordUpdate, assignment, or other ownership-event-producing
            // construct this prescan is still the authority for.
            append_record_update_write_events_from_expr(
                update_expr.base,
                arena,
                ownership_events,
                lowered_locals,
            )?;
            for field in &update_expr.fields {
                append_record_update_write_events_from_expr(
                    field.value,
                    arena,
                    ownership_events,
                    lowered_locals,
                )?;
            }
        }
        Expr::Call(_, args) => {
            for arg in args {
                append_record_update_write_events_from_expr(
                    arg.value,
                    arena,
                    ownership_events,
                    lowered_locals,
                )?;
            }
        }
        Expr::Unary(_, inner) => {
            append_record_update_write_events_from_expr(
                *inner,
                arena,
                ownership_events,
                lowered_locals,
            )?;
        }
        Expr::Binary(lhs, _, rhs) => {
            append_record_update_write_events_from_expr(
                *lhs,
                arena,
                ownership_events,
                lowered_locals,
            )?;
            append_record_update_write_events_from_expr(
                *rhs,
                arena,
                ownership_events,
                lowered_locals,
            )?;
        }
        Expr::Range(range) => {
            append_record_update_write_events_from_expr(
                range.start,
                arena,
                ownership_events,
                lowered_locals,
            )?;
            append_record_update_write_events_from_expr(
                range.end,
                arena,
                ownership_events,
                lowered_locals,
            )?;
        }
        // #2053: a value block's tail (and a match arm's guard) is prescanned
        // where it is lowered - `lower_value_block_expr` /
        // `lower_match_expr` - once the bindings it may name (the block's
        // own `let`s, the arm pattern's bindings) exist, never here ahead of
        // them. Only the positions evaluated in the enclosing scope are
        // scanned here: an `if` condition and a match scrutinee.
        Expr::If(if_expr) => {
            append_record_update_write_events_from_expr(
                if_expr.condition,
                arena,
                ownership_events,
                lowered_locals,
            )?;
        }
        Expr::IfLet(if_let_expr) => append_match_record_update_write_events(
            &if_let_as_match(if_let_expr),
            arena,
            ownership_events,
            lowered_locals,
        )?,
        Expr::Block(_) => {}
        Expr::Match(match_expr) => append_match_record_update_write_events(
            match_expr,
            arena,
            ownership_events,
            lowered_locals,
        )?,
        Expr::QuadLiteral(_)
        | Expr::BoolLiteral(_)
        | Expr::TextLiteral(_)
        | Expr::NumericLiteral(_)
        | Expr::Closure(_)
        | Expr::AdtCtor(_)
        | Expr::Var(_)
        | Expr::Loop(_) => {}
    }
    Ok(())
}

/// The `match` arm of [`append_record_update_write_events_from_expr`],
/// shared with `if let` through [`if_let_as_match`] (S2043 CP05): an
/// `if let` records exactly the events of its equivalent `match`.
fn append_match_record_update_write_events(
    match_expr: &MatchExpr,
    arena: &AstArena,
    ownership_events: &mut Vec<OwnershipPathEvent>,
    lowered_locals: &LoweredLocalEnv,
) -> Result<(), FrontendError> {
    append_record_update_write_events_from_expr(
        match_expr.scrutinee,
        arena,
        ownership_events,
        lowered_locals,
    )?;
    append_match_pattern_borrow_events(
        match_expr.scrutinee,
        match_expr.arms.iter().map(|arm| &arm.pat),
        arena,
        ownership_events,
        lowered_locals,
    )
}

/// The `Borrow` events of a match's `ref` pattern captures on its
/// scrutinee, for the expression and the statement form alike (#2056).
/// Resolved in the scope the scrutinee is evaluated in.
fn append_match_pattern_borrow_events<'p>(
    scrutinee: ExprId,
    patterns: impl Iterator<Item = &'p sm_front::types::MatchPattern> + Clone,
    arena: &AstArena,
    ownership_events: &mut Vec<OwnershipPathEvent>,
    lowered_locals: &LoweredLocalEnv,
) -> Result<(), FrontendError> {
    // #1725 corrective: only attempt to resolve the scrutinee's
    // ownership path if some arm's pattern actually needs it (a
    // real Borrow-mode ADT payload capture below). #2053: a match nested
    // in an enclosing arm's tail or guard (`Option::Some(dir) => { match
    // dir { ... } }`) is prescanned only once that arm's bindings exist,
    // so its scrutinee resolves to the arm's own local.
    // SEP-W6-01 P1-A: an or-arm's `ref` captures borrow the scrutinee in
    // every alternative; legacy patterns are their own single alternative.
    let patterns: Vec<&sm_front::types::MatchPattern> =
        patterns.flat_map(match_or_alternatives).collect();
    // SEP-W6-02: nested pattern forms record their own `ref` captures, at
    // their full nested paths; the legacy scan below skips them.
    let nested_patterns: Vec<&sm_front::types::MatchPattern> = patterns
        .iter()
        .copied()
        .filter(|pat| pat.is_nested_form())
        .collect();
    let patterns: Vec<&sm_front::types::MatchPattern> = patterns
        .into_iter()
        .filter(|pat| !pat.is_nested_form())
        .collect();
    let nested_borrowed_dynamic_root = if nested_patterns.is_empty() {
        false
    } else {
        append_nested_pattern_borrow_events(
            scrutinee,
            &nested_patterns,
            arena,
            ownership_events,
            lowered_locals,
        )?
    };
    let any_arm_borrows_adt_payload = patterns.iter().any(|pat| {
                matches!(pat, sm_front::types::MatchPattern::Adt(adt_pat) if adt_pat.items.iter().any(|item| {
                    matches!(
                        item,
                        sm_front::types::AdtPatternItem::Bind {
                            capture: sm_front::types::CaptureMode::Borrow,
                            ..
                        }
                    )
                }))
            });
    let scrutinee_path = if any_arm_borrows_adt_payload {
        sequence_access_path_from_expr(scrutinee, arena, lowered_locals)?
    } else {
        None
    };
    let mut borrowed_dynamic_scrutinee_root = nested_borrowed_dynamic_root;
    for pat in patterns {
        if let sm_front::types::MatchPattern::Adt(adt_pat) = pat {
            if let Some(path) = &scrutinee_path {
                if path.is_dynamic_fallback() {
                    let should_borrow = adt_pat.items.iter().any(|item| {
                        matches!(
                            item,
                            sm_front::types::AdtPatternItem::Bind {
                                capture: sm_front::types::CaptureMode::Borrow,
                                ..
                            }
                        )
                    });
                    if should_borrow && !borrowed_dynamic_scrutinee_root {
                        ownership_events.push(OwnershipPathEvent {
                            kind: OwnershipPathEventKind::Borrow,
                            path: path.as_path().clone(),
                            activation_site: None,
                            write_site: None,
                        });
                        borrowed_dynamic_scrutinee_root = true;
                    }
                } else {
                    for (idx, item) in adt_pat.items.iter().enumerate() {
                        if let sm_front::types::AdtPatternItem::Bind {
                            capture: sm_front::types::CaptureMode::Borrow,
                            ..
                        } = item
                        {
                            ownership_events.push(OwnershipPathEvent {
                                kind: OwnershipPathEventKind::Borrow,
                                path: path.as_path().adt_payload(adt_pat.variant_name, idx as u16),
                                activation_site: None,
                                write_site: None,
                            });
                        }
                    }
                }
            }
        }
        // #2053: guards and arm/default tails are prescanned by
        // `lower_match_expr` / `lower_value_block_expr`, after the arm's
        // bindings exist.
    }
    Ok(())
}

/// SEP-W6-02: the access-path suffixes of every `ref` capture in a nested
/// pattern, relative to the matched value.
fn nested_pattern_borrow_suffixes(
    pat: &sm_front::types::MatchPattern,
    base: &AccessPath,
    out: &mut Vec<AccessPath>,
) -> Result<(), FrontendError> {
    use sm_front::types::{AdtPatternItem, CaptureMode};
    match pat {
        MatchPattern::Bind {
            capture: CaptureMode::Borrow,
            ..
        } => out.push(base.clone()),
        MatchPattern::Bind { .. }
        | MatchPattern::Wildcard
        | MatchPattern::Quad(_)
        | MatchPattern::IntRange(_) => {}
        MatchPattern::Or(alts) => {
            for alt in alts {
                nested_pattern_borrow_suffixes(alt, base, out)?;
            }
        }
        MatchPattern::Tuple(items) => {
            for (index, item) in items.iter().enumerate() {
                let index = u16::try_from(index).map_err(|_| FrontendError {
                    detail: None,
                    pos: 0,
                    message: "tuple pattern index exceeds v0 limit".to_string(),
                })?;
                nested_pattern_borrow_suffixes(item, &base.tuple_index(index), out)?;
            }
        }
        MatchPattern::Record(record) => {
            for (field, sub) in &record.fields {
                nested_pattern_borrow_suffixes(sub, &base.field(*field), out)?;
            }
        }
        MatchPattern::Adt(adt) => {
            for (index, item) in adt.items.iter().enumerate() {
                let index = u16::try_from(index).map_err(|_| FrontendError {
                    detail: None,
                    pos: 0,
                    message: "enum match payload index exceeds v0 limit".to_string(),
                })?;
                let path = base.adt_payload(adt.variant_name, index);
                match item {
                    AdtPatternItem::Bind {
                        capture: CaptureMode::Borrow,
                        ..
                    } => out.push(path),
                    AdtPatternItem::Bind { .. } | AdtPatternItem::Discard => {}
                    AdtPatternItem::Pattern(sub) => {
                        nested_pattern_borrow_suffixes(sub, &path, out)?;
                    }
                }
            }
        }
    }
    Ok(())
}

/// SEP-W6-02: borrow events for the `ref` captures of nested patterns,
/// mirroring the legacy ADT payload rule: an exact scrutinee path borrows
/// each captured sub-path; a dynamic-fallback path borrows its root once.
/// Returns `true` when it borrowed a dynamic-fallback root, so the legacy
/// scan of the same match does not borrow it a second time.
fn append_nested_pattern_borrow_events(
    scrutinee: ExprId,
    patterns: &[&sm_front::types::MatchPattern],
    arena: &AstArena,
    ownership_events: &mut Vec<OwnershipPathEvent>,
    lowered_locals: &LoweredLocalEnv,
) -> Result<bool, FrontendError> {
    let mut any = Vec::new();
    for pat in patterns {
        nested_pattern_borrow_suffixes(pat, &AccessPath::new(String::new()), &mut any)?;
    }
    if any.is_empty() {
        return Ok(false);
    }
    let Some(path) = sequence_access_path_from_expr(scrutinee, arena, lowered_locals)? else {
        return Ok(false);
    };
    if path.is_dynamic_fallback() {
        ownership_events.push(OwnershipPathEvent {
            kind: OwnershipPathEventKind::Borrow,
            path: path.as_path().clone(),
            activation_site: None,
            write_site: None,
        });
        return Ok(true);
    }
    for pat in patterns {
        let mut suffixes = Vec::new();
        nested_pattern_borrow_suffixes(pat, path.as_path(), &mut suffixes)?;
        for full in suffixes {
            ownership_events.push(OwnershipPathEvent {
                kind: OwnershipPathEventKind::Borrow,
                path: full,
                activation_site: None,
                write_site: None,
            });
        }
    }
    Ok(false)
}

#[inline]
/// FA-04-002 / #1708: IR register identities are `u16`. Allocation is
/// checked: once the next identity would not be representable, lowering fails
/// deterministically instead of panicking (debug) or wrapping onto a live
/// register (release). Identities `0..=u16::MAX - 1` are allocatable.
fn alloc(next: &mut u16) -> Result<u16, FrontendError> {
    let out = *next;
    *next = out.checked_add(1).ok_or_else(|| FrontendError {
        detail: None,
        pos: 0,
        message: format!(
            "IR register allocation exhausted: a function needs more than {} registers",
            u16::MAX
        ),
    })?;
    Ok(out)
}

#[cfg(test)]
mod opt_tests {
    use super::*;
    use crate::passes::run_default_opt_passes;
    use sm_format::semcode_decode::{decode_semcode_envelope, DecodedAccessPathComponent};
    use sm_front::parse_program;

    #[test]
    fn optimizer_failure_surfaces_as_internal_ir() {
        // A Write event with no WriteSiteId fails the cleanup pass's entry
        // validation, driving the real O1 pipeline step into its error path.
        let mut funcs = vec![IrFunction {
            name: "main".to_string(),
            instrs: vec![IrInstr::Ret { src: None }],
            ownership_events: vec![OwnershipPathEvent {
                kind: OwnershipPathEventKind::Write,
                path: AccessPath::new("x".to_string()),
                activation_site: None,
                write_site: None,
            }],
            params: vec![],
        }];
        match run_pipeline_opt_passes(&mut funcs) {
            Err(CompilePipelineError::InternalIr(e)) => {
                assert!(
                    e.message.contains("Write event has no WriteSiteId"),
                    "{}",
                    e.message
                )
            }
            other => panic!("expected CompilePipelineError::InternalIr, got {:?}", other),
        }
    }

    #[test]
    fn storage_admission_sequence_and_map_aggregate_storage_lowers() {
        // FA-02-038 / #1861 corrective round: Sequence/Map have no prior
        // normative record-field statement (unlike Tuple/Measured/Option/
        // Result, documented in docs/spec/types.md); this is their sole
        // aggregate-storage lowering evidence.
        let cases = [
            (
                "record Sequence",
                "record R { x: Sequence(i32) } fn main() { let r: R = R { x: [1, 2] }; let s: Sequence(i32) = r.x; let _ = s; return; }",
            ),
            (
                "adt Sequence",
                "enum E { V(Sequence(i32)) } fn main() { let e: E = E::V([1, 2]); match e { E::V(s) => { let _ = s; } } return; }",
            ),
            (
                "record Map",
                "record R { x: Map(i32, i32) } fn main() { let r: R = R { x: map_empty() }; let m: Map(i32, i32) = r.x; let _ = m; return; }",
            ),
            (
                "adt Map",
                "enum E { V(Map(i32, i32)) } fn main() { let e: E = E::V(map_empty()); match e { E::V(m) => { let _ = m; } } return; }",
            ),
        ];
        for (label, src) in cases {
            compile_program_to_ir(src)
                .unwrap_or_else(|e| panic!("{label}: aggregate storage must lower: {e:?}"));
        }
    }

    #[test]
    fn storage_admission_record_closure_field_lowers_to_working_ir() {
        // FA-02-038 / #1861 corrective round: proves the record-closure
        // path lowers to real, composing opcodes (MakeClosure -> MakeRecord
        // -> RecordGet -> ClosureCall), not merely that the frontend admits
        // the declaration. Full VM execution is proven in sm-vm's test
        // suite (crates/sm-vm/src/lib.rs).
        let src = r#"
            record Holder {
                f: Closure(f64 -> f64),
            }

            fn main() {
                let h: Holder = Holder { f: (x => x + 1.0) };
                let g: Closure(f64 -> f64) = h.f;
                let total: f64 = g(2.0);
                return;
            }
        "#;
        let ir = compile_program_to_ir(src).expect("record closure field storage must lower");
        let main = &ir[0];
        assert!(
            main.instrs
                .iter()
                .any(|instr| matches!(instr, IrInstr::MakeClosure { .. })),
            "expected a MakeClosure instruction"
        );
        assert!(
            main.instrs
                .iter()
                .any(|instr| matches!(instr, IrInstr::MakeRecord { .. })),
            "expected the closure to be stored via MakeRecord"
        );
        assert!(
            main.instrs
                .iter()
                .any(|instr| matches!(instr, IrInstr::RecordGet { .. })),
            "expected the closure to be read back out via RecordGet"
        );
        assert!(
            main.instrs
                .iter()
                .any(|instr| matches!(instr, IrInstr::ClosureCall { .. })),
            "expected the extracted closure to be invoked via ClosureCall"
        );
    }

    #[test]
    fn storage_admission_adt_closure_payload_lowers_to_working_ir() {
        let src = r#"
            enum Holder {
                Wrap(Closure(f64 -> f64)),
            }

            fn main() {
                let h: Holder = Holder::Wrap((x => x + 1.0));
                let total: f64 = match h {
                    Holder::Wrap(g) => { g(2.0) }
                };
                return;
            }
        "#;
        let ir = compile_program_to_ir(src).expect("ADT closure payload storage must lower");
        let main = &ir[0];
        assert!(
            main.instrs
                .iter()
                .any(|instr| matches!(instr, IrInstr::MakeClosure { .. })),
            "expected a MakeClosure instruction"
        );
        assert!(
            main.instrs
                .iter()
                .any(|instr| matches!(instr, IrInstr::MakeAdt { .. })),
            "expected the closure to be stored via MakeAdt"
        );
        assert!(
            main.instrs
                .iter()
                .any(|instr| matches!(instr, IrInstr::ClosureCall { .. })),
            "expected the extracted closure to be invoked via ClosureCall"
        );
    }

    fn assert_uninferrable_template(
        result: Result<Vec<IrFunction>, CompilePipelineError>,
        name: &str,
    ) {
        let err = r1f_frontend_error(result);
        assert_eq!(
            err.message,
            format!("generic function '{name}' cannot be specialized because no parameter type constrains its type parameter")
        );
    }

    fn assert_instance(ir: &[IrFunction], name: &str) {
        assert!(ir.iter().any(|function| function.name == name), "{name}");
    }

    #[test]
    fn compile_program_to_ir_rejects_unused_generic_type_param() {
        // Central regression: T never appears in params/return/body types,
        // so the pre-#1717 accidental TypeVar-canonicalization rejection
        // never fired and this function silently lowered as an ordinary
        // IrFunction -- pure type erasure, not partial monomorphisation
        // support.
        let src = r#"
            fn marker<T>(x: i32) -> i32 {
                return x;
            }
            fn main() {
                return;
            }
        "#;
        assert_uninferrable_template(compile_program_to_ir(src), "marker");
    }

    #[test]
    fn compile_program_to_ir_specializes_direct_generic_type_param() {
        let src = r#"
            fn id<T>(x: T) -> T {
                return x;
            }
            fn main() {
                let y: i32 = id(1);
                let _ = y;
                return;
            }
        "#;
        assert_instance(&compile_program_to_ir(src).unwrap(), "__generic::id::i32");
    }

    #[test]
    fn compile_program_to_ir_specializes_nested_generic_type_param() {
        let src = r#"
            fn keep<T>(x: Option(T)) -> Option(T) {
                return x;
            }
            fn main() {
                let _ = keep(Option::Some(1));
                return;
            }
        "#;
        assert_instance(&compile_program_to_ir(src).unwrap(), "__generic::keep::i32");
    }

    #[test]
    fn compile_program_to_ir_emits_only_distinct_requested_instances() {
        let source = r#"
            fn id<T>(x: T) -> T {
                return x;
            }
            fn main() {
                let _ = id(1);
                let _ = id("x");
                let _ = id(2);
                return;
            }
        "#;
        let ir = compile_program_to_ir(source).unwrap();
        assert_eq!(
            ir.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(),
            ["main", "__generic::id::i32", "__generic::id::text"]
        );
        let uncalled = r#"
            fn id<T>(x: T) -> T { return x; }
            fn main() { return; }
        "#;
        let plain = "fn main() { return; }";
        assert_eq!(
            compile_program_to_semcode(uncalled).unwrap(),
            compile_program_to_semcode(plain).unwrap()
        );
    }

    const R1F_CALLER_FIRST: &str = r#"
        fn main() {
            let y: i32 = id(1);
            let _ = y;
            return;
        }
        fn id<T>(x: T) -> T {
            return x;
        }
    "#;
    const R1F_GENERIC_FIRST: &str = r#"
        fn id<T>(x: T) -> T {
            return x;
        }
        fn main() {
            let y: i32 = id(1);
            let _ = y;
            return;
        }
    "#;

    fn r1f_frontend_error(result: Result<Vec<IrFunction>, CompilePipelineError>) -> FrontendError {
        match result.expect_err("this program must be rejected at frontend-owned admission") {
            CompilePipelineError::Frontend(err) => err,
            other => panic!("expected CompilePipelineError::Frontend, got {:?}", other),
        }
    }

    #[test]
    fn r1f_a_generic_declared_after_caller_specializes() {
        assert_instance(
            &compile_program_to_ir(R1F_CALLER_FIRST).unwrap(),
            "__generic::id::i32",
        );
    }

    #[test]
    fn r1f_b_generic_declared_before_caller_specializes() {
        assert_instance(
            &compile_program_to_ir(R1F_GENERIC_FIRST).unwrap(),
            "__generic::id::i32",
        );
    }

    #[test]
    fn r1f_c_declaration_order_does_not_change_the_artifact() {
        assert_eq!(
            compile_program_to_semcode(R1F_CALLER_FIRST).unwrap(),
            compile_program_to_semcode(R1F_GENERIC_FIRST).unwrap()
        );
    }

    #[test]
    fn r1f_d_expression_and_statement_calls_specialize() {
        // Each caller form previously reached a lowering TypeVar re-check
        // (`arg 0 for 'id' has type ..., expected TypeVar(..)` in expression
        // position, `arg 0 for 'sink' type mismatch` in statement position).
        let expression_calls = r#"
            fn main() {
                let a: i32 = first(1, 2);
                let b: bool = first(true, false);
                let _ = a;
                let _ = b;
                return;
            }
            fn first<T>(x: T, y: T) -> T {
                return x;
            }
        "#;
        let expressions = compile_program_to_ir(expression_calls).unwrap();
        assert_instance(&expressions, "__generic::first::i32");
        assert_instance(&expressions, "__generic::first::bool");
        let statement_call = r#"
            fn main() {
                sink(1);
                return;
            }
            fn sink<T>(x: T) {
                return;
            }
        "#;
        let statements = compile_program_to_ir(statement_call).unwrap();
        assert_instance(&statements, "__generic::sink::i32");
        assert!(statements[0].instrs.iter().any(|instr| {
            matches!(instr, IrInstr::Call { dst: None, name, .. } if name == "__generic::sink::i32")
        }));
        assert!(compile_program_to_semcode(R1F_CALLER_FIRST).is_ok());
        assert_instance(
            &compile_program_to_ir_with_options(
                R1F_CALLER_FIRST,
                CompileProfile::Auto,
                OptLevel::O0,
            )
            .unwrap(),
            "__generic::id::i32",
        );
    }

    #[test]
    fn r1f_e_non_generic_program_compiles_unchanged() {
        let src = r#"
            fn helper(x: i32) -> i32 {
                return x + 1;
            }
            fn main() {
                let y: i32 = helper(1);
                let _ = y;
                return;
            }
        "#;
        let ir = compile_program_to_ir(src).expect("non-generic program must still lower");
        let names: Vec<&str> = ir.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, vec!["helper", "main"]);
    }

    #[test]
    fn r1f_f_unused_generic_declared_after_caller_is_rejected() {
        let src = r#"
            fn main() {
                let y: i32 = helper(1);
                let _ = y;
                return;
            }
            fn helper(x: i32) -> i32 {
                return x;
            }
            fn marker<T>(x: i32) -> i32 {
                return x;
            }
        "#;
        assert_uninferrable_template(compile_program_to_ir(src), "marker");
    }

    #[test]
    fn r1f_g_generic_impl_method_preflight_preempts_body_lowering() {
        // Functions are lowered before impl methods, and `f` below has a
        // genuine, source-reachable lowering failure (an oversized integer
        // match literal the type checker admits but the IR backend rejects;
        // SEP-W6-01: the former witness, a multi-value range `1..=3`, now
        // lowers under Foundation Source 1.3). Only
        // the impl-method branch of the program-wide preflight lets the
        // generic method's E0280 win over that body. (S2043 CP04: the former
        // witness, a possible fall-through, is now rejected by the type
        // checker before lowering, so it no longer reaches this precedence.)
        let failing_body = r#"
            trait Show {
                fn show(self: Self) -> i32;
            }
            record P {
                v: i32,
            }
            fn f(x: i32) -> i32 {
                match x {
                    2147483648..=2147483648 => { return 1; }
                    _ => { return 0; }
                }
            }
        "#;
        let generic_method = r#"
            impl Show for P {
                fn show<T>(self: Self) -> i32 {
                    return 1;
                }
            }
        "#;
        let main_fn = r#"
            fn main() {
                return;
            }
        "#;

        // Control: without the generic method, the competing body failure is real.
        let without_generic = format!("{failing_body}{main_fn}");
        assert_eq!(
            r1f_frontend_error(compile_program_to_ir(&without_generic)),
            FrontendError {
                detail: None,
                pos: 0,
                message: "integer match pattern literal is outside i32 range".to_string(),
            }
        );

        // With it, program-level generic admission (E0280) wins, naming the
        // method by its lowered identity. No structured code exists before
        // P1A, so the whole FrontendError is the strongest identity checked.
        let with_generic = format!("{failing_body}{generic_method}{main_fn}");
        assert_eq!(
            r1f_frontend_error(compile_program_to_ir(&with_generic)),
            FrontendError {
                detail: None,
                pos: 0,
                message:
                    "generic function '__impl::Show::P::show' requires a top-level declaration and whole-program executable specialization"
                        .to_string(),
            }
        );
    }

    // P1A0-R1P-D1: each program below passes `type_check_program`; before D1,
    // lowering rejected it by comparing a raw declared `Record(E)` spelling
    // with the canonical `Adt(E)` of the same enum.
    const D1_ENUM: &str = r#"
        enum E {
            A(i32),
            B,
        }
    "#;

    fn d1_lowers(body_and_decls: &str) {
        let src = format!("{D1_ENUM}{body_and_decls}");
        if let Err(err) = compile_program_to_ir(&src) {
            panic!("typechecked program must lower, got {err:?}");
        }
    }

    #[test]
    fn d1_t1_enum_in_typed_sequence_lowers() {
        d1_lowers(
            r#"
            fn main() {
                let s: Sequence(E) = [E::A(1), E::B];
                let nested: Sequence(Sequence(E)) = [[E::B]];
                return;
            }
        "#,
        );
    }

    #[test]
    fn d1_t2_enum_record_field_passed_to_function_lowers() {
        d1_lowers(
            r#"
            record H {
                e: E,
                s: Sequence(E),
            }
            fn takes(e: E) -> i32 {
                return 1;
            }
            fn main() {
                let h: H = H { e: E::B, s: [E::B] };
                let n: i32 = takes(h.e);
                let m: i32 = takes(h.s[0]);
                return;
            }
        "#,
        );
    }

    #[test]
    fn d1_t3_enum_in_option_result_and_tuple_annotations_lowers() {
        d1_lowers(
            r#"
            fn main() {
                let o: Option(E) = Option::Some(E::B);
                let r: Result(E, i32) = Result::Ok(E::B);
                let t: (Sequence(E), i32) = ([E::B], 1);
                let x: E = loop { break E::B; };
                return;
            }
        "#,
        );
    }

    #[test]
    fn d1_t4_closure_with_enum_param_and_result_lowers() {
        d1_lowers(
            r#"
            fn run(f: Closure(i32 -> E)) -> E {
                return f(1);
            }
            fn main() {
                let c: Closure(i32 -> E) = (x => E::B);
                let d: Closure(E -> i32) = (e => 1);
                let n: i32 = d(E::B);
                let v: E = run((x => E::A(x)));
                return;
            }
        "#,
        );
    }

    #[test]
    fn d1_t5_former_r1f_statement_call_without_generics_lowers() {
        // reached `arg 0 for 'takes' type mismatch` (a former R1-F site) with no generic in sight
        d1_lowers(
            r#"
            record H {
                e: E,
            }
            fn takes(e: E) -> i32 {
                return 1;
            }
            fn main() {
                let h: H = H { e: E::B };
                takes(h.e);
                return;
            }
        "#,
        );
    }

    #[test]
    fn d1_t6_enum_record_field_scrutinee_lowers() {
        d1_lowers(
            r#"
            record H {
                e: E,
            }
            fn main() {
                let h: H = H { e: E::B };
                match h.e {
                    E::B => {
                        print("b");
                    }
                    _ => {
                        print("o");
                    }
                }
                let v: i32 = match h.e {
                    E::A(x) => { x }
                    _ => { 0 }
                };
                return;
            }
        "#,
        );
    }

    #[test]
    fn d1_t7_real_record_types_stay_records() {
        let src = format!(
            "{D1_ENUM}{}",
            r#"
            record P {
                v: i32,
            }
            record H {
                p: P,
                e: E,
                ps: Sequence(P),
            }
            fn main() {
                let h: H = H { p: P { v: 1 }, e: E::B, ps: [P { v: 2 }] };
                let n: i32 = h.p.v + h.ps[0].v;
                return;
            }
        "#
        );
        compile_program_to_ir(&src).expect("records lower");
        let mut program = parse_program(&src).expect("parse");
        // intern_symbol returns the id the parser already assigned
        let [h, p, e, f_p, f_e, f_ps] =
            ["H", "P", "E", "p", "e", "ps"].map(|name| program.arena.intern_symbol(name));
        let records = build_record_table(&program).expect("records");
        let adts = build_adt_table(&program).expect("adts");
        let canonical =
            canonicalize_record_field_types(&records, &adts, &program.arena).expect("canonical");
        let field_ty = |name: SymbolId| {
            canonical[&h]
                .fields
                .iter()
                .find(|field| field.name == name)
                .map(|field| field.ty.clone())
                .expect("field")
        };
        assert_eq!(field_ty(f_p), Type::Record(p));
        assert_eq!(field_ty(f_e), Type::Adt(e));
        assert_eq!(
            field_ty(f_ps),
            Type::Sequence(SequenceType {
                family: SequenceCollectionFamily::OrderedSequence,
                item: Box::new(Type::Record(p)),
            })
        );
    }

    #[test]
    fn d1_t8_scalar_annotations_are_unchanged() {
        let program = parse_program("fn main() {\n    return;\n}\n").expect("parse");
        let (records, adts) = (RecordTable::new(), AdtTable::new());
        for ty in [
            Type::I32,
            Type::U32,
            Type::Bool,
            Type::Quad,
            Type::F64,
            Type::Fx,
            Type::Text,
            Type::Unit,
        ] {
            assert_eq!(
                canonical_annotation(Some(&ty), &records, &adts, &program.arena, None)
                    .expect("scalar"),
                Some(ty)
            );
        }
        assert_eq!(
            canonical_annotation(None, &records, &adts, &program.arena, None).expect("none"),
            None
        );
        compile_program_to_ir(
            "fn main() {\n    let a: i32 = 1;\n    let b: bool = a > 0;\n    let c: f64 = 1.5;\n    let t: (i32, bool) = (a, b);\n    return;\n}\n",
        )
        .expect("scalar program lowers");
    }

    // P1A0-R1P-D1: one test per annotated statement arm. Each program reaches
    // exactly that arm with an annotation whose raw spelling (`Record(E)`)
    // differs from its canonical type (`Adt(E)`); reverting only that arm to
    // the raw `ty` makes only its own test fail. (`lower_stmt` Let: d1_t1/d1_t3.)
    #[test]
    fn d1_annotation_lower_stmt_let_tuple_canonical_expected() {
        d1_lowers(
            r#"
            fn main() {
                let (a, b): (Sequence(E), i32) = ([E::B], 1);
                return;
            }
        "#,
        );
    }

    #[test]
    fn d1_annotation_lower_stmt_let_else_tuple_canonical_expected() {
        d1_lowers(
            r#"
            fn main() {
                let (T, s): (quad, Sequence(E)) = (T, [E::B]) else return;
                return;
            }
        "#,
        );
    }

    #[test]
    fn d1_annotation_lower_stmt_discard_canonical_expected() {
        d1_lowers(
            r#"
            fn main() {
                let _: Sequence(E) = [E::B];
                return;
            }
        "#,
        );
    }

    #[test]
    fn d1_annotation_value_block_let_canonical_expected() {
        d1_lowers(
            r#"
            fn main() {
                let n: i32 = {
                    let s: Sequence(E) = [E::B];
                    1
                };
                return;
            }
        "#,
        );
    }

    #[test]
    fn d1_annotation_value_block_let_tuple_canonical_expected() {
        d1_lowers(
            r#"
            fn main() {
                let n: i32 = {
                    let (a, b): (Sequence(E), i32) = ([E::B], 1);
                    b
                };
                return;
            }
        "#,
        );
    }

    #[test]
    fn d1_annotation_value_block_discard_canonical_expected() {
        d1_lowers(
            r#"
            fn main() {
                let n: i32 = {
                    let _: Sequence(E) = [E::B];
                    1
                };
                return;
            }
        "#,
        );
    }

    #[test]
    fn d1_annotation_const_enum_types_lower() {
        // Behaviour guard only. Const initializers admit literals, ranges,
        // tuples, unary/binary operations and earlier const bindings (loop
        // variables are const), none of which compares the nominal part of
        // `expected`, so the two Const arms lower identically with a raw or a
        // canonical annotation: reverting them is an equivalent mutant.
        d1_lowers(
            r#"
            fn g() -> Sequence(E) {
                return [E::B];
            }
            fn main() {
                for x in g() {
                    const k: E = x;
                    const t: (E, i32) = (k, 1);
                    let n: i32 = {
                        const j: E = x;
                        1
                    };
                }
                return;
            }
        "#,
        );
    }

    #[test]
    fn d1_u10_c_record_field_closure_with_enum_lowers() {
        d1_lowers(
            r#"
            record K {
                f: Closure(E -> E),
            }
            fn main() {
                let k: K = K { f: (x => x) };
                let g: Closure(E -> E) = k.f;
                let r: E = g(E::B);
                return;
            }
        "#,
        );
    }

    #[test]
    fn compile_program_to_ir_specializes_generic_to_generic_delegation() {
        let src = r#"
            fn outer<T>(x: T) -> T {
                return id(x);
            }
            fn id<T>(x: T) -> T {
                return x;
            }
            fn main() {
                let y: i32 = outer(1);
                let _ = y;
                return;
            }
        "#;
        let program = parse_program(src).expect("parse");
        sm_front::type_check_program(&program)
            .expect("frontend generic-to-generic delegation must remain admitted (#1648)");
        let ir = compile_program_to_ir(src).unwrap();
        assert_instance(&ir, "__generic::outer::i32");
        assert_instance(&ir, "__generic::id::i32");
    }

    #[test]
    fn compile_program_to_ir_specializes_generic_with_satisfied_trait_bound() {
        let src = r#"
            trait Zeroable {
                fn zero(v: ZeroInt) -> i32;
            }
            record ZeroInt { n: i32 }
            impl Zeroable for ZeroInt {
                fn zero(v: ZeroInt) -> i32 { return 0; }
            }
            fn wrap<T: Zeroable>(x: Option(T)) -> i32 {
                return 0;
            }
            fn main() {
                let v: Option(ZeroInt) = Option::Some(ZeroInt { n: 0 });
                let y: i32 = wrap(v);
                let _ = y;
                return;
            }
        "#;
        let program = parse_program(src).expect("parse");
        sm_front::type_check_program(&program)
            .expect("frontend must admit a bound-satisfied generic call (#1649)");
        assert_instance(
            &compile_program_to_ir(src).unwrap(),
            "__generic::wrap::record(ZeroInt)",
        );
    }

    #[test]
    fn lower_function_to_ir_directly_rejects_generic_function() {
        // Proves the shared owner boundary cannot be bypassed by calling
        // the other public single-function lowering entrypoint directly.
        let src = r#"
            fn id<T>(x: T) -> T {
                return x;
            }
        "#;
        let program = parse_program(src).expect("parse");
        let fn_table = sm_front::build_fn_table(&program).expect("fn table");
        let func = &program.functions[0];
        let err = match lower_function_to_ir(func, &program.arena, &fn_table)
            .expect_err("direct lower_function_to_ir must also reject a generic function")
        {
            CompilePipelineError::Frontend(err) => err,
            other => panic!("expected CompilePipelineError::Frontend, got {:?}", other),
        };
        assert!(
            err.message.contains("id")
                && err.message.contains(
                    "requires a top-level declaration and whole-program executable specialization"
                ),
            "unexpected error: {}",
            err.message
        );
    }

    #[test]
    fn compile_program_to_semcode_rejects_unsupported_instance_before_emission() {
        let src = r#"
            fn id<T>(x: T) -> T { return x; }
            fn main() {
                let _ = id(1.0);
                return;
            }
        "#;
        let err = compile_program_to_semcode(src).unwrap_err();
        assert!(matches!(err, CompilePipelineError::Frontend(err)
            if err.message.contains("invalid executable type argument for generic function 'id'")));
    }

    #[test]
    fn compile_program_to_ir_admits_ordinary_non_generic_functions_with_structural_params() {
        // Positive control: non-generic functions using the same
        // structural families (Option, Sequence, Tuple, Record, ADT) that
        // #1648 qualified for generic inference must remain fully
        // executable -- only functions with a non-empty type_params are
        // affected by this PR.
        let src = r#"
            record Point { x: i32, y: i32 }
            enum Color { Red, Green, Blue }
            fn first(xs: Sequence(i32)) -> i32 {
                return xs[0];
            }
            fn unwrap_opt(x: Option(i32)) -> i32 {
                return 0;
            }
            fn make_pair(a: i32, b: text) -> (i32, text) {
                return (a, b);
            }
            fn make_point(x: i32, y: i32) -> Point {
                return Point { x: x, y: y };
            }
            fn pick_color() -> Color {
                return Color::Red;
            }
            fn main() {
                return;
            }
        "#;
        compile_program_to_ir(src)
            .expect("ordinary non-generic functions over structural families must lower");
    }

    #[test]
    fn compile_program_to_ir_admits_ordinary_non_generic_identity_function() {
        let src = r#"
            fn inc(x: i32) -> i32 {
                return x + 1;
            }
            fn main() {
                let y: i32 = inc(1);
                let _ = y;
                return;
            }
        "#;
        compile_program_to_ir(src).expect("ordinary non-generic function must lower");
    }

    // #1732 (FA-05-002) review follow-up: proves emit_semcode_function's
    // opcode-revision tracking is genuinely mechanical (reads the real byte
    // emit_instr wrote), not a second hand-maintained table - this is what
    // lets emit_semcode's post-loop check catch a future opcode whose
    // Opcode::minimum_semcode_revision() is elevated without a matching
    // header-selection promotion, instead of silently emitting bytes its
    // own verifier would reject.
    #[test]
    fn emit_semcode_function_tracks_max_opcode_revision_for_qtruth() {
        let func = IrFunction {
            name: "main".to_string(),
            instrs: vec![
                IrInstr::LoadI32 { dst: 0, val: 1 },
                IrInstr::QTruthAnd {
                    dst: 1,
                    lhs: 0,
                    rhs: 0,
                },
                IrInstr::Ret { src: None },
            ],
            ownership_events: Vec::new(),
            params: Vec::new(),
        };
        let (_, max_rev, _, _) = emit_semcode_function(&func, false, false, 19).expect("emit");
        assert_eq!(max_rev, 19);
    }

    #[test]
    fn emit_semcode_function_tracks_baseline_revision_without_qtruth() {
        let func = IrFunction {
            name: "main".to_string(),
            instrs: vec![
                IrInstr::LoadI32 { dst: 0, val: 1 },
                IrInstr::Ret { src: None },
            ],
            ownership_events: Vec::new(),
            params: Vec::new(),
        };
        let (_, max_rev, _, _) = emit_semcode_function(&func, false, false, 1).expect("emit");
        assert_eq!(max_rev, 1);
    }

    // #1732 (FA-05-002) review follow-up: opcode_minimum_revision_at must
    // fail closed - never silently skip - if the opcode byte it's asked to
    // read is missing or unrecognized. Both failure modes are unreachable
    // through the public compile/emit API today (emit_instr always writes a
    // real Opcode byte for every non-Label instruction), so these test the
    // pure helper directly with hand-built byte slices rather than trying
    // to force emit_instr to misbehave.
    #[test]
    fn opcode_minimum_revision_at_fails_closed_on_missing_byte() {
        let code: &[u8] = &[];
        let err = opcode_minimum_revision_at(code, 0).expect_err("must fail closed");
        assert!(err.message.contains("no opcode byte"));
    }

    #[test]
    fn opcode_minimum_revision_at_fails_closed_on_unrecognized_byte() {
        // 0x00 is not assigned to any Opcode variant.
        let code: &[u8] = &[0x00];
        let err = opcode_minimum_revision_at(code, 0).expect_err("must fail closed");
        assert!(err.message.contains("unrecognized opcode byte"));
    }

    #[test]
    fn opcode_minimum_revision_at_returns_correct_revision_for_known_opcode() {
        let code: &[u8] = &[Opcode::QTruthAnd.byte(), 0, 0, 0, 0, 0, 0];
        assert_eq!(opcode_minimum_revision_at(code, 0), Ok(19));

        let code: &[u8] = &[Opcode::LoadI32.byte(), 0, 0, 0, 0, 0, 0];
        assert_eq!(opcode_minimum_revision_at(code, 0), Ok(1));
    }

    #[test]
    fn access_path_root_starts_with_empty_component_list() {
        let path = AccessPath::new("__sm_local_7_x".to_string());
        assert_eq!(path.root, "__sm_local_7_x");
        assert!(path.components.is_empty());
    }

    #[test]
    fn access_path_tuple_indices_preserve_append_order() {
        let path = AccessPath::new("__sm_local_3_x".to_string())
            .tuple_index(1)
            .tuple_index(4);
        assert_eq!(path.root, "__sm_local_3_x");
        assert_eq!(
            path.components,
            vec![PathComponent::TupleIndex(1), PathComponent::TupleIndex(4)]
        );
    }

    #[test]
    fn access_path_record_field_can_be_represented() {
        let camera = SymbolId(11);
        let path = AccessPath::new("__sm_local_3_x".to_string()).field(camera);
        assert_eq!(path.root, "__sm_local_3_x");
        assert_eq!(path.components, vec![PathComponent::Field(camera)]);
    }

    #[test]
    fn access_path_sequence_index_static_can_be_represented() {
        let path = AccessPath::new("__sm_local_3_x".to_string())
            .sequence_index_static(2)
            .sequence_index_static(4);
        assert_eq!(path.root, "__sm_local_3_x");
        assert_eq!(
            path.components,
            vec![
                PathComponent::SequenceIndexStatic(2),
                PathComponent::SequenceIndexStatic(4),
            ]
        );
    }

    #[test]
    fn access_path_component_order_is_deterministic() {
        let field = SymbolId(12);
        let left = AccessPath::new("__sm_local_9_x".to_string())
            .tuple_index(0)
            .field(field);
        let right = AccessPath::new("__sm_local_9_x".to_string())
            .tuple_index(0)
            .field(field);
        let different = AccessPath::new("__sm_local_9_x".to_string())
            .field(field)
            .tuple_index(0);
        assert_eq!(left, right);
        assert_ne!(left, different);
    }

    fn lower_single_function_with_program(
        src: &str,
        fn_name: &str,
    ) -> (sm_front::Program, IrFunction) {
        let program = parse_program(src).expect("program should parse");
        let fn_table = build_fn_table(&program).expect("function table should build");
        let record_table = build_record_table(&program).expect("record table should build");
        let adt_table = build_adt_table(&program).expect("adt table should build");
        sm_front::type_check_program(&program).expect("program should type-check");
        let func = program
            .functions
            .iter()
            .find(|func| program.arena.symbol_name(func.name) == fn_name)
            .expect("function should exist");
        let lowered = lower_function_to_ir_with_tables(
            func,
            &program.arena,
            &fn_table,
            &record_table,
            &adt_table,
            &program.impls,
            GenericContext::default(),
        )
        .expect("function should lower");
        (program, lowered.primary)
    }

    // #1725 (FA-04-019): `AccessPath.root` now carries the resolved lowered
    // runtime-local key, not a raw frontend `SymbolId` - these pre-existing
    // tests compared `ownership_events` against a hand-built `AccessPath`
    // whose root was the raw `SymbolId`. Rather than hand-computing the
    // exact `__sm_local_<id>_<spelling>` text (an implementation detail;
    // see the identical rationale on `ssf08_1724_*` above), this looks up
    // the actual key a StoreVar/LoadVar for that source spelling carries in
    // the lowered function - fail-closed on 0 or >1 distinct matches, the
    // same discipline as `LoweredLocalEnv::resolve` itself.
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

    fn lowered_local_key_for(func: &IrFunction, source_name: &str) -> String {
        let matches: BTreeSet<&str> = func
            .instrs
            .iter()
            .filter_map(|instr| match instr {
                IrInstr::StoreVar { name, .. } | IrInstr::LoadVar { name, .. } => {
                    Some(name.as_str())
                }
                _ => None,
            })
            .filter(|name| is_lowered_local_key_for(name, source_name))
            .collect();
        match matches.len() {
            0 => panic!(
                "no lowered local key found for '{source_name}' in function '{}' instrs {:?}",
                func.name, func.instrs
            ),
            1 => matches.into_iter().next().unwrap().to_string(),
            _ => panic!("ambiguous lowered local key for '{source_name}': {matches:?}"),
        }
    }

    fn assert_borrow_event_shapes(func: &IrFunction, expected_paths: &[AccessPath]) {
        assert_eq!(func.ownership_events.len(), expected_paths.len());
        for (event, expected_path) in func.ownership_events.iter().zip(expected_paths) {
            assert_eq!(event.kind, OwnershipPathEventKind::Borrow);
            assert_eq!(&event.path, expected_path);
        }
    }

    fn assert_borrow_activation_sites_match_store_vars(func: &IrFunction) {
        let borrow_sites: Vec<ActivationSiteId> = func
            .ownership_events
            .iter()
            .map(|event| {
                assert_eq!(event.kind, OwnershipPathEventKind::Borrow);
                event
                    .activation_site
                    .expect("Tuple/Record Borrow must carry an activation site")
            })
            .collect();
        let store_sites: Vec<ActivationSiteId> = func
            .instrs
            .iter()
            .filter_map(|instr| match instr {
                IrInstr::StoreVar {
                    activation_site: Some(site),
                    ..
                } => Some(*site),
                _ => None,
            })
            .collect();
        assert_eq!(borrow_sites.len(), store_sites.len());
        for site in &borrow_sites {
            assert_eq!(
                store_sites
                    .iter()
                    .filter(|candidate| *candidate == site)
                    .count(),
                1,
                "Borrow activation site must identify exactly one introduction StoreVar"
            );
        }
        for site in &store_sites {
            assert_eq!(
                borrow_sites
                    .iter()
                    .filter(|candidate| *candidate == site)
                    .count(),
                1,
                "annotated StoreVar must identify exactly one Borrow event"
            );
        }
    }

    // #1726 Checkpoint C, real end-to-end proof (not a synthetic IrModule
    // fixture): the exact counterexample that forced the pivot away from
    // target-symbol activation, compiled through the real production
    // pipeline. `return;` makes the following `let (ref left, _) = pair;`
    // genuinely unreachable, so O1's cleanup pass deletes its introducing
    // StoreVar. Before Checkpoint C this silently left an orphaned Borrow
    // event pointing at a deleted site; now the paired event is removed
    // coherently, and O1 compilation must not be rejected for doing so.
    #[test]
    fn ssf08_1726_checkpoint_c_unreachable_borrow_introduction_removed_coherently() {
        let src = r#"
            fn main() {
                let pair: (i32, i32) = (1, 2);
                return;
                let (ref left, _): (i32, i32) = pair;
            }
        "#;
        let o0 = compile_program_to_ir_with_options(src, CompileProfile::RustLike, OptLevel::O0)
            .expect("O0 compiles");
        let o0_main = o0.iter().find(|f| f.name == "main").expect("main");
        assert_eq!(o0_main.ownership_events.len(), 1);
        assert_borrow_activation_sites_match_store_vars(o0_main);

        let o1 = compile_program_to_ir_with_options(src, CompileProfile::RustLike, OptLevel::O1)
            .expect("O1 must accept the coherent removal, not reject it");
        let o1_main = o1.iter().find(|f| f.name == "main").expect("main");
        assert!(
            o1_main.ownership_events.is_empty(),
            "the unreachable Borrow's paired event must be removed along with its StoreVar, not orphaned: {:?}",
            o1_main.ownership_events
        );
        assert!(
            o1_main.instrs.iter().all(|i| !matches!(
                i,
                IrInstr::StoreVar {
                    activation_site: Some(_),
                    ..
                }
            )),
            "the unreachable annotated StoreVar itself must be gone, though `pair`'s own (reachable) StoreVar legitimately survives: {:?}",
            o1_main.instrs
        );
    }

    /// Returns the exact opcode byte the VM would read at `anchor`, by
    /// decoding a REAL, fully emitted artifact (not a hand-computed offset).
    /// `instr_start_offset` and `code_slice` come from `sm-format`'s own
    /// decoder, the same authority `sm-vm`'s `Frame.pc`/`instr_start`
    /// dispatch already trusts.
    fn opcode_byte_at_anchor(
        decoded_main: &crate::semcode_decode::DecodedFunctionEnvelope,
        anchor: ExecutableAnchor,
    ) -> u8 {
        decoded_main.code_slice[decoded_main.instr_start_offset + anchor.0 as usize]
    }

    // #1726 Checkpoint D1, test 1: exact anchor resolution. The resolved
    // ExecutableAnchor for a real tuple-Borrow program must point at the
    // real, decoded StoreVar opcode byte -- verified against sm-format's own
    // decoder on a fully emitted artifact, not merely at the ActivationSiteId
    // bookkeeping level.
    #[test]
    fn ssf08_1726_checkpoint_d1_activation_site_resolves_to_real_executable_anchor() {
        let src = r#"
            fn main() {
                let pair: (i32, i32) = (1, 2);
                let (ref left, _): (i32, i32) = pair;
                let _ = left;
                return;
            }
        "#;
        let ir = compile_program_to_ir_with_options(src, CompileProfile::RustLike, OptLevel::O0)
            .expect("compiles");
        let main = ir.iter().find(|f| f.name == "main").expect("main");
        let (_, _, resolved, _) =
            emit_semcode_function(main, false, false, 19).expect("emit resolves anchors");
        assert_eq!(resolved.len(), 1);
        let anchor = match resolved[0] {
            BorrowActivationResolved::StoreVarSite(anchor) => anchor,
            other => panic!("expected StoreVarSite, got {other:?}"),
        };

        let bytes = emit_ir_to_semcode(&ir, false).expect("emit full artifact");
        let (_, decoded) = crate::semcode_decode::decode_semcode_envelope(&bytes).expect("decode");
        let decoded_main = decoded.iter().find(|f| f.name == "main").expect("main");
        assert_eq!(
            opcode_byte_at_anchor(decoded_main, anchor),
            Opcode::StoreVar.byte(),
            "ExecutableAnchor must point at the real, decoded StoreVar opcode byte, not a guessed position"
        );
    }

    // Test 2: reassignments remain irrelevant. Only the introduction gets
    // Some(site); the reassignment's own StoreVar is None and never
    // participates in the site->anchor map.
    #[test]
    fn ssf08_1726_checkpoint_d1_reassignment_does_not_affect_activation_site_mapping() {
        let src = r#"
            fn main() {
                let pair: (i32, i32) = (1, 2);
                let (ref left, _): (i32, i32) = pair;
                let _ = left;
                return;
            }
        "#;
        let ir = compile_program_to_ir_with_options(src, CompileProfile::RustLike, OptLevel::O0)
            .expect("compiles");
        let main = ir.iter().find(|f| f.name == "main").expect("main");
        let annotated: Vec<_> = main
            .instrs
            .iter()
            .filter_map(|i| match i {
                IrInstr::StoreVar {
                    name,
                    activation_site,
                    ..
                } => Some((name.as_str(), *activation_site)),
                _ => None,
            })
            .collect();
        let left_stores: Vec<_> = annotated
            .iter()
            .filter(|(name, _)| name.ends_with("_left"))
            .collect();
        // Only bind_tuple_items' single introduction StoreVar(left) exists in
        // this source (no reassignment of `left` itself here — the frozen
        // dual-StoreVar-per-target counterexample lives in
        // `borrow_target_identity_proof.rs`); this test asserts the simpler,
        // directly-relevant fact: the one StoreVar(left) that DOES exist is
        // the annotated introduction, not a bare `None`.
        assert_eq!(left_stores.len(), 1);
        assert!(left_stores[0].1.is_some());
        let (_, _, resolved, _) =
            emit_semcode_function(main, false, false, 19).expect("emit resolves anchors");
        assert_eq!(resolved.len(), 1);
        assert!(matches!(
            resolved[0],
            BorrowActivationResolved::StoreVarSite(_)
        ));
    }

    // Test 3: multiple independent introductions resolve to distinct anchors.
    #[test]
    fn ssf08_1726_checkpoint_d1_distinct_sites_resolve_to_distinct_anchors() {
        let src = r#"
            fn main() {
                let pair: (i32, i32) = (1, 2);
                let (ref a, ref b): (i32, i32) = pair;
                let _ = a;
                let _ = b;
                return;
            }
        "#;
        let ir = compile_program_to_ir_with_options(src, CompileProfile::RustLike, OptLevel::O0)
            .expect("compiles");
        let main = ir.iter().find(|f| f.name == "main").expect("main");
        let (_, _, resolved, _) =
            emit_semcode_function(main, false, false, 19).expect("emit resolves anchors");
        assert_eq!(resolved.len(), 2);
        let anchors: Vec<ExecutableAnchor> = resolved
            .iter()
            .map(|r| match r {
                BorrowActivationResolved::StoreVarSite(a) => *a,
                other => panic!("expected StoreVarSite, got {other:?}"),
            })
            .collect();
        assert_ne!(
            anchors[0], anchors[1],
            "two independent introductions must not collapse onto one anchor"
        );
    }

    // Test 4: shadowing. Two lexically distinct bindings spelled identically
    // in separate, non-overlapping scopes must resolve to distinct anchors,
    // not collapse onto one shared site.
    #[test]
    fn ssf08_1726_checkpoint_d1_shadowed_spelling_resolves_to_distinct_anchors() {
        let src = r#"
            fn main() {
                let p1: (i32, i32) = (1, 2);
                let p2: (i32, i32) = (3, 4);
                if true {
                    let (ref x, _): (i32, i32) = p1;
                    let _ = x;
                }
                if true {
                    let (ref x, _): (i32, i32) = p2;
                    let _ = x;
                }
                return;
            }
        "#;
        let ir = compile_program_to_ir_with_options(src, CompileProfile::RustLike, OptLevel::O0)
            .expect("compiles");
        let main = ir.iter().find(|f| f.name == "main").expect("main");
        let (_, _, resolved, _) =
            emit_semcode_function(main, false, false, 19).expect("emit resolves anchors");
        assert_eq!(resolved.len(), 2);
        let anchors: Vec<ExecutableAnchor> = resolved
            .iter()
            .map(|r| match r {
                BorrowActivationResolved::StoreVarSite(a) => *a,
                other => panic!("expected StoreVarSite, got {other:?}"),
            })
            .collect();
        assert_ne!(
            anchors[0], anchors[1],
            "shadowed same-spelling bindings in separate scopes must not share an anchor"
        );
    }

    // Test 5: static presence is not dynamic activation. A Borrow inside an
    // `if` branch resolves to a real, fixed static anchor in the emitted
    // code regardless of the branch condition's value — D1 only proves the
    // anchor exists in the artifact, never that the VM will visit it at
    // runtime (that is Checkpoint D3's concern).
    #[test]
    fn ssf08_1726_checkpoint_d1_branch_borrow_has_a_static_anchor_independent_of_condition() {
        let src = r#"
            fn main() {
                let pair: (i32, i32) = (1, 2);
                let cond: bool = false;
                if cond {
                    let (ref left, _): (i32, i32) = pair;
                    let _ = left;
                }
                return;
            }
        "#;
        let ir = compile_program_to_ir_with_options(src, CompileProfile::RustLike, OptLevel::O0)
            .expect("compiles");
        let main = ir.iter().find(|f| f.name == "main").expect("main");
        let (_, _, resolved, _) =
            emit_semcode_function(main, false, false, 19).expect("emit resolves anchors");
        assert_eq!(
            resolved.len(),
            1,
            "the branch's Borrow event still resolves to a real static anchor \
             even though `cond` is a compile-time-unknowable-at-D1 false literal"
        );
        assert!(matches!(
            resolved[0],
            BorrowActivationResolved::StoreVarSite(_)
        ));
    }

    // Test 6: the ADT/Option/Result producer stays FrameEntry (D1 does not
    // touch it) and V19-era emission is unaffected.
    #[test]
    fn ssf08_1726_checkpoint_d1_adt_producer_stays_frame_entry() {
        let src = r#"
            fn main() {
                let opt: Option(i32) = Option::Some(1);
                let result: i32 = match opt {
                    Option::Some(ref value) => { value }
                    Option::None => { 0 }
                };
                let _ = result;
                return;
            }
        "#;
        let ir = compile_program_to_ir_with_options(src, CompileProfile::RustLike, OptLevel::O0)
            .expect("compiles");
        let main = ir.iter().find(|f| f.name == "main").expect("main");
        let (_, _, resolved, _) =
            emit_semcode_function(main, false, false, 1).expect("emit resolves anchors");
        assert_eq!(resolved.len(), 1);
        assert!(matches!(resolved[0], BorrowActivationResolved::FrameEntry));
    }

    // #1726 Checkpoint D1.5, code-backed header-revision-floor proof (no new
    // wire feature implemented — proves the EXISTING composition mechanism
    // that a future ownership-anchor floor would plug into).
    //
    // `emit_semcode` (this file, ~line 1296) computes `opcode_driven_magic`
    // via a content-driven if/else-if cascade (has_v18_qtruth_instr down to
    // has_v1_math_instr, falling back to MAGIC0), THEN applies SIG0's floor
    // unconditionally: `if opcode_driven_header.rev < SEMCODE_SIGNATURE_MIN_REVISION
    // { MAGIC19 } else { opcode_driven_magic }`. Because SEMCODE_SIGNATURE_MIN_REVISION
    // (HEADER_V19.rev == 20) exceeds every opcode-driven tier's own rev today
    // (the highest, HEADER_V18, is rev 19), this comparison — a REV NUMBER
    // comparison, not per-feature branching — already IS this codebase's
    // `max(opcode_floor, signature_floor)`, just written as a two-way if/else
    // rather than a literal `.max()` call.
    //
    // This test proves the "baseline" and "SIG0-only" matrix rows are
    // observably IDENTICAL today (SIG0's floor is unconditional, so even the
    // most trivial program is promoted to SEMCOD19): a real, decoded fact,
    // not an assumption.
    //
    // "ownership-only" and "both" rows are NOT tested here — testing them
    // would require implementing the new wire feature, which D1.5 does not
    // authorize. Proof instead: a hypothetical `has_v20_ownership_execution_anchor`
    // predicate, inserted as a new highest-priority `if` branch above
    // `has_v18_qtruth_instr` (mirroring exactly how V1..V18 are each their own
    // branch), would set `opcode_driven_magic = MAGIC20` (rev 21) whenever any
    // function's ownership_events actually carries an execution-anchor Borrow.
    // The existing downstream `if opcode_driven_header.rev < SEMCODE_SIGNATURE_MIN_REVISION`
    // check would then evaluate false (21 is not < 20) and correctly KEEP
    // MAGIC20 — the SIG0-floor logic requires zero changes to compose
    // correctly with a higher third floor, because it compares rev numbers,
    // not feature identities. "Both" (ownership content present) already
    // reduces to "ownership-only" under this scheme, since 21 > 20
    // unconditionally; "ownership-only" and "both" are the same composed
    // outcome by construction, exactly as "baseline" and "SIG0-only" are the
    // same outcome today.
    #[test]
    fn ssf08_1726_checkpoint_d1_5_signature_floor_promotes_even_the_most_trivial_baseline() {
        let src = r#"
            fn main() {
                return;
            }
        "#;
        let bytes = compile_program_to_semcode(src).expect("trivial baseline should emit");
        assert_eq!(
            &bytes[0..8],
            b"SEMCOD22",
            "baseline and SIG0-only rows are observably identical today: SIG0's floor is \
             unconditional, so even a program using no promoting opcode at all is emitted \
             under HEADER_V22 (rev 23, the SSF-09 D2-2 floor), not HEADER_V0"
        );
    }

    // #1726 Checkpoint D2a, real end-to-end proof: a program whose Borrow
    // event resolved a `StoreVarSite` (Checkpoint D1) is promoted to
    // HEADER_V20 (rev 21) and its OWN0 bytes decode back to the exact
    // resolved anchor -- through the REAL compile -> emit -> decode pipeline,
    // not a hand-built fixture.
    #[test]
    fn ssf08_1726_checkpoint_d2a_tuple_borrow_round_trips_through_rev21_wire() {
        let src = r#"
            fn main() {
                let pair: (i32, i32) = (1, 2);
                let (ref left, _): (i32, i32) = pair;
                let _ = left;
                return;
            }
        "#;
        let ir = compile_program_to_ir_with_options(src, CompileProfile::RustLike, OptLevel::O0)
            .expect("compiles");
        let main = ir.iter().find(|f| f.name == "main").expect("main");
        let (_, _, resolved, _) =
            emit_semcode_function(main, false, false, SEMCODE_OWNERSHIP_ANCHOR_MIN_REVISION)
                .expect("emit");
        let anchor = match resolved[0] {
            BorrowActivationResolved::StoreVarSite(anchor) => anchor,
            other => panic!("expected StoreVarSite, got {other:?}"),
        };

        let bytes = emit_ir_to_semcode(&ir, false).expect("emit full artifact");
        assert_eq!(
            &bytes[0..8],
            b"SEMCOD22",
            "a site-backed Borrow event needs HEADER_V20 (rev 21) or newer; SSF-09 D2-2 emits HEADER_V22"
        );
        let (header, decoded) = crate::semcode_decode::decode_semcode_envelope(&bytes)
            .expect("rev21 artifact must decode");
        assert_eq!(header.rev, 23); // SSF-09 D2-2: HEADER_V22 is the emitter floor
        let decoded_main = decoded.iter().find(|f| f.name == "main").expect("main");
        assert_eq!(decoded_main.borrowed_paths.len(), 1);
        assert_eq!(
            decoded_main.borrowed_paths[0].activation,
            Some(crate::semcode_decode::DecodedBorrowActivation::StoreVarSite(anchor.0)),
            "the decoded wire anchor must be the exact same value D1 resolved, not recomputed"
        );
        assert_eq!(
            opcode_byte_at_anchor(decoded_main, anchor),
            Opcode::StoreVar.byte()
        );
    }

    // Mixed artifact: an ADT/Option/Result Borrow (FrameEntry) alongside a
    // Tuple/Record Borrow (StoreVarSite) in the same program. Because header
    // revision is artifact-global, the ADT event's FrameEntry mode must
    // still be explicitly encoded once the artifact carries the rev21 OWN0
    // grammar -- it does not stay in the legacy shape just because its own
    // producer didn't change.
    //
    // #1718 update: this program's `Option::Some(ref value)` arm produces a
    // real `Borrow(AdtPayload)` event (`Option` is represented via the ADT
    // runtime family), so this artifact now also carries
    // `CAP_OWNERSHIP_ADT_BORROW_PATHS` and promotes one revision further, to
    // `HEADER_V21`/`SEMCOD21` (rev22) - purely additive over `HEADER_V20`
    // (same FrameEntry/StoreVarSite OWN0 grammar this test's own name and
    // assertions are about, unchanged). Before #1718, ADT Borrow had no
    // dedicated capability at all, so this same source only ever reached
    // `SEMCOD20`; the magic/rev assertions below were updated for that
    // reason, not because this test's own D2a subject matter changed.
    #[test]
    fn ssf08_1726_checkpoint_d2a_mixed_frame_entry_and_store_var_site_in_one_rev21_artifact() {
        let src = r#"
            fn main() {
                let opt: Option(i32) = Option::Some(1);
                let result: i32 = match opt {
                    Option::Some(ref value) => { value }
                    Option::None => { 0 }
                };
                let pair: (i32, i32) = (1, 2);
                let (ref left, _): (i32, i32) = pair;
                let _ = result;
                let _ = left;
                return;
            }
        "#;
        let ir = compile_program_to_ir_with_options(src, CompileProfile::RustLike, OptLevel::O0)
            .expect("compiles");
        let bytes = emit_ir_to_semcode(&ir, false).expect("emit full artifact");
        assert_eq!(&bytes[0..8], b"SEMCOD22");
        let (_, decoded) = crate::semcode_decode::decode_semcode_envelope(&bytes).expect("decode");
        let decoded_main = decoded.iter().find(|f| f.name == "main").expect("main");
        assert_eq!(decoded_main.borrowed_paths.len(), 2);
        assert_eq!(
            decoded_main.borrowed_paths[0].activation,
            Some(crate::semcode_decode::DecodedBorrowActivation::FrameEntry),
            "the ADT producer's Borrow event must explicitly encode FrameEntry under rev21, \
             not silently keep a legacy shape"
        );
        assert!(matches!(
            decoded_main.borrowed_paths[1].activation,
            Some(crate::semcode_decode::DecodedBorrowActivation::StoreVarSite(_))
        ));
    }

    // #2057: the lifted lambda's prescan resolves its own parameter, so the
    // `ref` capture's single Borrow lives in the lambda's function, rooted at
    // the lambda-local parameter key, and the enclosing frame records none.
    #[test]
    fn s2057_lambda_borrow_is_rooted_in_the_lifted_frame() {
        let src = "fn main() {\n    let pad: i32 = 42;\n    let o: Option(i32) = Option::Some(9);\n    let f: Closure(Option(i32) -> i32) = (o => match o { Option::Some(ref x) => { x } _ => { 0 } });\n    assert(f(Option::Some(5)) == 5);\n    let _ = o;\n    let _ = pad;\n    return;\n}\n";
        for opt in [OptLevel::O0, OptLevel::O1] {
            let ir = compile_program_to_ir_with_options(src, CompileProfile::RustLike, opt)
                .expect("compiles");
            let main = ir.iter().find(|f| f.name == "main").expect("main");
            assert!(
                main.ownership_events.is_empty(),
                "{opt:?}: {:?}",
                main.ownership_events
            );
            let lambda = ir
                .iter()
                .find(|f| f.name.starts_with("__closure"))
                .expect("lifted lambda");
            assert_eq!(
                lambda.ownership_events.len(),
                1,
                "{opt:?}: {:?}",
                lambda.ownership_events
            );
            let event = &lambda.ownership_events[0];
            assert_eq!(event.kind, OwnershipPathEventKind::Borrow);
            assert_eq!(event.path.root, "__sm_local_0_o");
            assert!(matches!(
                event.path.components.as_slice(),
                [PathComponent::AdtPayload { index: 0, .. }]
            ));
            assert_eq!(event.activation_site, None);
        }
    }

    // #2056: a statement-form match records exactly the one Borrow the
    // expression form records for the same `ref` capture, with the same
    // canonical path, at O0 and O1.
    #[test]
    fn s2056_statement_match_borrow_equals_the_expression_form() {
        let stmt = "fn main() {\n    let opt: Option(i32) = Option::Some(7);\n    match opt {\n        Option::Some(ref x) => { assert(x == 7); }\n        _ => {}\n    }\n    return;\n}\n";
        let expr = "fn main() {\n    let opt: Option(i32) = Option::Some(7);\n    let v: i32 = match opt { Option::Some(ref x) => { x } _ => { 0 } };\n    assert(v == 7);\n    return;\n}\n";
        for opt in [OptLevel::O0, OptLevel::O1] {
            let events = |src: &str| {
                compile_program_to_ir_with_options(src, CompileProfile::RustLike, opt)
                    .expect("compiles")
                    .into_iter()
                    .find(|f| f.name == "main")
                    .expect("main")
                    .ownership_events
            };
            let stmt_events = events(stmt);
            assert_eq!(stmt_events.len(), 1, "{opt:?}: {stmt_events:?}");
            assert_eq!(stmt_events[0].kind, OwnershipPathEventKind::Borrow);
            assert_eq!(stmt_events[0].path.root, "__sm_local_0_opt");
            assert!(matches!(
                stmt_events[0].path.components.as_slice(),
                [PathComponent::AdtPayload { index: 0, .. }]
            ));
            assert_eq!(stmt_events[0].activation_site, None);
            assert_eq!(stmt_events, events(expr), "{opt:?}");
        }
    }

    // #2053: a `ref` capture nested in an enclosing arm's tail is prescanned
    // after that arm's bindings exist, so its one Borrow(AdtPayload) event is
    // rooted at the arm's own binding (`inner`), never at the outer value;
    // the `if let` form records the identical events.
    #[test]
    fn s2053_nested_tail_borrow_is_rooted_at_the_arm_binding() {
        let program = |expr: &str| {
            format!(
                "fn main() {{\n    let outer: Option(Option(i32)) = Option::Some(Option::Some(3));\n    let v: i32 = {expr};\n    let _ = v;\n    return;\n}}\n"
            )
        };
        let matched = program("match outer { Option::Some(inner) => { match inner { Option::Some(ref x) => { x } _ => { 0 } } } _ => { 0 } }");
        let if_let = program("if let Option::Some(inner) = outer { match inner { Option::Some(ref x) => { x } _ => { 0 } } } else { 0 }");
        for opt in [OptLevel::O0, OptLevel::O1] {
            let events = |src: &str| {
                compile_program_to_ir_with_options(src, CompileProfile::RustLike, opt)
                    .expect("compiles")
                    .into_iter()
                    .find(|f| f.name == "main")
                    .expect("main")
                    .ownership_events
            };
            let match_events = events(&matched);
            assert_eq!(match_events.len(), 1, "{opt:?}: {match_events:?}");
            let event = &match_events[0];
            assert_eq!(event.kind, OwnershipPathEventKind::Borrow);
            assert!(event.path.root.ends_with("_inner"), "{opt:?}: {event:?}");
            assert!(matches!(
                event.path.components.as_slice(),
                [PathComponent::AdtPayload { index: 0, .. }]
            ));
            assert_eq!(event.activation_site, None);
            assert_eq!(events(&if_let), match_events, "{opt:?}: if let differs");
        }
    }

    // S2043 CP05: `if let P = v { A } else { B }` is `match v { P => { A }
    // _ => { B } }`, including the `Borrow(AdtPayload)` event a `ref`
    // capture records, the OWN0 section and the header it promotes to.
    #[test]
    fn s2043_if_let_ref_capture_records_the_same_ownership_events_as_match() {
        let if_let = r#"
            fn main() {
                let opt: Option(i32) = Option::Some(1);
                let v: i32 = if let Option::Some(ref value) = opt { value } else { 0 };
                let _ = v;
                return;
            }
        "#;
        let matched = r#"
            fn main() {
                let opt: Option(i32) = Option::Some(1);
                let v: i32 = match opt { Option::Some(ref value) => { value } _ => { 0 } };
                let _ = v;
                return;
            }
        "#;
        for opt in [OptLevel::O0, OptLevel::O1] {
            let main_events = |src: &str| {
                let ir = compile_program_to_ir_with_options(src, CompileProfile::RustLike, opt)
                    .expect("compiles");
                let bytes = emit_ir_to_semcode(&ir, false).expect("emit");
                let main = ir.into_iter().find(|f| f.name == "main").expect("main");
                (main.ownership_events, bytes)
            };
            let (if_let_events, if_let_bytes) = main_events(if_let);
            let (match_events, match_bytes) = main_events(matched);
            assert!(
                match_events
                    .iter()
                    .any(|e| e.kind == OwnershipPathEventKind::Borrow
                        && e.path
                            .components
                            .iter()
                            .any(|c| matches!(c, PathComponent::AdtPayload { .. }))),
                "{opt:?}: the match reference must record Borrow(AdtPayload)"
            );
            assert_eq!(if_let_events, match_events, "{opt:?}: ownership events");
            assert_eq!(&if_let_bytes[0..8], &match_bytes[0..8], "{opt:?}: header");
            assert_eq!(if_let_bytes, match_bytes, "{opt:?}: SemCode artifact");
        }
    }

    // #1726 Checkpoint D2b.5 reconciliation (see the design doc's
    // "Deduplicated dynamic-root co-execution proof" section, which this
    // test now locks): does any of the 4 frozen producers' own dynamic-root
    // dedup branch (`bind_tuple_items` / `bind_record_items` /
    // `bind_let_else_tuple_items` / `bind_let_else_record_items`, all of
    // which special-case `SequenceOwnershipPath::is_dynamic_fallback()`
    // under `ref` capture to emit at most one Borrow event/anchor for the
    // whole destructure) ever actually fire for a Borrow event through the
    // currently-admitted frontend? Empirically and structurally: no, for all
    // four shapes.
    //
    // Structural argument, not just four negative witnesses generalized
    // without justification: `SequenceOwnershipPath::DynamicFallback` has
    // exactly one syntactic root cause anywhere in `sm-ir` -- a
    // `Expr::SequenceIndex` link (at any depth) whose index is not a
    // non-negative integer literal (`sequence_access_path_from_expr`'s only
    // two match arms are `Expr::Var` and `Expr::SequenceIndex`; every other
    // expression shape returns `Ok(None)`, never `DynamicFallback`).
    // `sm-front::typecheck::expr_access_path` classifies the identical
    // condition identically (a `SequenceIndex` resolves only for a literal
    // non-negative index; everything else, `None`). `apply_arm_pattern_capture`
    // (`sm-front/src/typecheck.rs`, SSF-08 Lane 1, #1661/#1663 -- a general
    // ownership-capture safety rule that predates and is independent of
    // #1726) rejects a capturing pattern whenever its scrutinee is
    // projection-shaped (`SequenceIndex`/`RecordField`) and
    // `expr_access_path` cannot resolve it. This one function is called for
    // every one of the four producers' own statement forms
    // (`Stmt::LetTuple`, `Stmt::LetRecord`, and their let-else counterparts
    // all call it directly, confirmed by grep, not assumed) - so the single
    // syntactic cause of `DynamicFallback` and the condition this pre-
    // existing gate rejects are the same condition, checked before any of
    // these four lowering functions ever run. There is no second route to
    // `DynamicFallback` this gate could fail to cover.
    //
    // This reconciles, and does not contradict, the earlier
    // `test_deduplicated_first_site_is_required_for_every_later_ref`
    // model-level proof (`tests/borrow_site_design_model.py`): that proof is
    // scoped to lowering-control-flow safety *if* the branch is ever
    // exercised (by any caller, including a hypothetical future one) -- its
    // own text says so explicitly ("This is not made safe by the type
    // checker; the safety obligation is a lowering control-flow property").
    // It never claimed today's frontend admits a program that reaches it;
    // this test is the first direct check of that separate, frontend-
    // admission question, and the design doc's own "the N:1 source case is
    // reachable" line was imprecise on exactly this distinction. The safety
    // proof itself is unaffected and remains the invariant `bind_tuple_items`
    // et al. must preserve if any future frontend change ever makes this
    // path reachable again.
    //
    // Conclusion: the dynamic-fallback dedup branch in all 4 producers is
    // defensive/dead code for Borrow events under today's admitted source
    // surface. There is currently no admitted program that could ever emit
    // two Borrow events (or, since dedup already collapses them, even one
    // Borrow event representing more than one bound name) sharing a dynamic
    // root. D2b's unconditional duplicate-anchor rejection therefore has no
    // live producer counterexample to reconcile against.
    #[test]
    fn ssf08_1726_checkpoint_d2b_dynamic_index_ref_capture_is_rejected_before_any_dedup_branch_runs(
    ) {
        let cases = [
            (
                "plain tuple",
                r#"
                    fn main() {
                        let pairs: Sequence((i32, i32)) = [(1, 2), (3, 4)];
                        let idx: i32 = 0;
                        let (ref a, _): (i32, i32) = pairs[idx];
                        let _ = a;
                        return;
                    }
                "#,
            ),
            (
                "let-else tuple",
                r#"
                    fn main() {
                        let pairs: Sequence((i32, quad)) = [(1, T), (3, F)];
                        let idx: i32 = 0;
                        let (ref a, T): (i32, quad) = pairs[idx] else return;
                        let _ = a;
                        return;
                    }
                "#,
            ),
            (
                "record",
                r#"
                    record R { value: i32, flag: quad, }
                    fn main() {
                        let records: Sequence(R) = [R { value: 1, flag: T }, R { value: 2, flag: F }];
                        let idx: i32 = 0;
                        let R { value: ref a, flag: _ } = records[idx];
                        let _ = a;
                        return;
                    }
                "#,
            ),
            (
                "let-else record",
                r#"
                    record R { value: i32, flag: quad, }
                    fn main() {
                        let records: Sequence(R) = [R { value: 1, flag: T }, R { value: 2, flag: F }];
                        let idx: i32 = 0;
                        let R { value: ref a, flag: T } = records[idx] else return;
                        let _ = a;
                        return;
                    }
                "#,
            ),
        ];
        for (shape, src) in cases {
            let err = match compile_program_to_ir_with_options(
                src,
                CompileProfile::RustLike,
                OptLevel::O0,
            )
            .expect_err(&format!(
                "{shape}: dynamic-index ref capture is expected to be rejected pre-lowering"
            )) {
                CompilePipelineError::Frontend(err) => err,
                other => panic!("expected CompilePipelineError::Frontend, got {:?}", other),
            };
            assert!(
                err.message.contains("not an admitted static path"),
                "{shape}: unexpected rejection reason: {}",
                err.message
            );
        }
    }

    #[test]
    fn lower_block_expression_tail_to_ir() {
        let src = r#"
            fn main() {
                let total: f64 = {
                    let base: f64 = 1.0;
                    base + 2.0
                };
                return;
            }
        "#;

        let ir = compile_program_to_ir(src).expect("block expression should lower");
        let main = &ir[0];
        assert!(main.instrs.iter().any(|instr| matches!(
            instr,
            IrInstr::StoreVar { name, .. } if name.ends_with("_base")
        )));
        assert!(main.instrs.iter().any(|instr| matches!(
            instr,
            IrInstr::StoreVar { name, .. } if name.ends_with("_total")
        )));
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::AddF64 { .. })));
    }

    #[test]
    fn block_expression_rejects_control_statements_in_body() {
        let src = r#"
            fn main() {
                let total: f64 = {
                    if true { return; } else { return; }
                    1.0
                };
                return;
            }
        "#;

        let err = match compile_program_to_ir(src).expect_err("control statements must reject") {
            CompilePipelineError::Frontend(err) => err,
            other => panic!("expected CompilePipelineError::Frontend, got {:?}", other),
        };
        assert!(err.message.contains(
            "value-producing block currently supports only const-bindings, let-bindings, discard binds, and expression statements before the tail value"
        ));
    }

    #[test]
    fn lower_if_expression_to_ir() {
        let src = r#"
            fn main() {
                let total: f64 = if true { 1.0 } else { 2.0 };
                return;
            }
        "#;

        let ir = compile_program_to_ir(src).expect("if expression should lower");
        let main = &ir[0];
        assert!(main.instrs.iter().any(|instr| matches!(
            instr,
            IrInstr::Label { name } if name.starts_with("if_expr_")
        )));
        assert!(main.instrs.iter().any(|instr| matches!(
            instr,
            IrInstr::StoreVar { name, .. } if name.starts_with("__if_expr_")
        )));
        assert!(main.instrs.iter().any(|instr| matches!(
            instr,
            IrInstr::LoadVar { name, .. } if name.starts_with("__if_expr_")
        )));
    }

    #[test]
    fn lowering_if_expression_rejects_branch_type_mismatch() {
        let src = r#"
            fn main() {
                let total: f64 = if true { 1.0 } else { true };
                return;
            }
        "#;

        let err = match compile_program_to_ir(src).expect_err("mismatched branch types must reject")
        {
            CompilePipelineError::Frontend(err) => err,
            other => panic!("expected CompilePipelineError::Frontend, got {:?}", other),
        };
        assert!(err.message.contains("if expression branch type mismatch"));
    }

    #[test]
    fn lower_match_expression_to_ir() {
        let src = r#"
            fn main() {
                let total: f64 = match T {
                    T if true => { 1.0 }
                    _ => { 2.0 }
                };
                return;
            }
        "#;

        let ir = compile_program_to_ir(src).expect("match expression should lower");
        let main = &ir[0];
        assert!(main.instrs.iter().any(|instr| matches!(
            instr,
            IrInstr::Label { name } if name.starts_with("match_expr_")
        )));
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::LoadBool { .. })));
        assert!(main.instrs.iter().any(|instr| matches!(
            instr,
            IrInstr::StoreVar { name, .. } if name.starts_with("__match_expr_")
        )));
        assert!(main.instrs.iter().any(|instr| matches!(
            instr,
            IrInstr::LoadVar { name, .. } if name.starts_with("__match_expr_")
        )));
    }

    #[test]
    fn lower_adt_match_expression_to_tag_and_payload_ir() {
        let src = r#"
            enum Maybe {
                None,
                Some(f64),
            }

            fn main() {
                let total: f64 = match Maybe::Some(1.0) {
                    Maybe::Some(inner) => { inner }
                    _ => { 0.0 }
                };
                let same = total == total;
                if same { return; } else { return; }
            }
        "#;

        let ir = compile_program_to_ir(src).expect("ADT match expression should lower");
        let main = &ir[0];
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::AdtTag { .. })));
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::AdtGet { index: 0, .. })));
    }

    #[test]
    fn lower_exhaustive_adt_match_expression_without_default_to_trap_backstop() {
        let src = r#"
            enum Maybe {
                None,
                Some(f64),
            }

            fn main() {
                let total: f64 = match Maybe::Some(1.0) {
                    Maybe::None => { 0.0 }
                    Maybe::Some(inner) => { inner }
                };
                let same = total == total;
                if same { return; } else { return; }
            }
        "#;

        let ir = compile_program_to_ir(src)
            .expect("exhaustive ADT match expression without default should lower");
        let main = &ir[0];
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::AdtTag { .. })));
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::Assert { .. })));
    }

    // FA-02-007 / #1639, items 8-9: statement-form match lowering must
    // preserve the same presence-vs-absence distinction as the AST -- an
    // explicitly present but empty default (`Some(vec![])`) lowers as a real,
    // reachable (if empty) branch, never collapsed into the "provably
    // unreachable" trap backstop that a genuinely absent default (`None`)
    // over exhaustive arms gets.

    #[test]
    fn lower_statement_match_exhaustive_without_default_to_trap_backstop() {
        // Item 9: a legally exhaustive statement-form match with `None`
        // (no `_` arm at all) must still lower correctly, with the
        // impossible-to-reach default branch backed by an `Assert` trap.
        let src = r#"
            enum Flag { A, B }

            fn main() {
                let f: Flag = Flag::A;
                match f {
                    Flag::A => { }
                    Flag::B => { }
                }
                return;
            }
        "#;

        let ir = compile_program_to_ir(src)
            .expect("exhaustive statement match without default should lower");
        let main = &ir[0];
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::Assert { .. })));
    }

    #[test]
    fn lower_statement_match_present_empty_default_does_not_emit_trap() {
        // Item 8: an explicitly present but empty default (`_ => {}`, i.e.
        // `Some(vec![])`) over non-exhaustive arms must lower successfully
        // as a real branch. It must not be treated as absent and must not
        // be routed through the impossible-match `Assert` trap -- if
        // lowering ever regressed to inferring presence from body
        // emptiness, this case (non-exhaustive arms, so the trap path would
        // otherwise be unreachable) would either wrongly reject with
        // "match requires default arm '_'" or wrongly emit an assert(false).
        let src = r#"
            enum Flag { A, B, C }

            fn main() {
                let f: Flag = Flag::A;
                match f {
                    Flag::A => { }
                    _ => { }
                }
                return;
            }
        "#;

        let ir = compile_program_to_ir(src)
            .expect("non-exhaustive statement match with a present empty default should lower");
        let main = &ir[0];
        assert!(
            !main
                .instrs
                .iter()
                .any(|instr| matches!(instr, IrInstr::Assert { .. })),
            "a present, empty default must not be lowered as the impossible-match trap"
        );
    }

    #[test]
    fn lower_guard_clause_to_ir() {
        let src = r#"
            fn main() {
                guard true else return;
                return;
            }
        "#;

        let ir = compile_program_to_ir(src).expect("guard clause should lower");
        let main = &ir[0];
        assert!(main.instrs.iter().any(|instr| matches!(
            instr,
            IrInstr::JmpIf { label, .. } if label.starts_with("guard_")
        )));
        assert!(
            main.instrs
                .iter()
                .filter(|instr| matches!(instr, IrInstr::Ret { .. }))
                .count()
                >= 2
        );
    }

    #[test]
    fn lower_pipeline_expression_to_ordinary_calls() {
        let src = r#"
            fn inc(x: f64) -> f64 = x + 1.0;
            fn scale(x: f64, factor: f64) -> f64 = x * factor;

            fn main() {
                let total: f64 = 1.0 |> inc() |> scale(3.0);
                let ok = total == total;
                if ok { return; } else { return; }
            }
        "#;

        let ir = compile_program_to_ir(src).expect("pipeline should lower through ordinary calls");
        let main = &ir[2];
        let call_names: Vec<_> = main
            .instrs
            .iter()
            .filter_map(|instr| match instr {
                IrInstr::Call { name, .. } => Some(name.as_str()),
                _ => None,
            })
            .collect();
        assert!(call_names.contains(&"inc"));
        assert!(call_names.contains(&"scale"));
    }

    #[test]
    fn lower_named_arguments_to_ordinary_call_order() {
        let src = r#"
            fn scale(x: f64, factor: f64) -> f64 = x * factor;
            fn main() {
                let total: f64 = scale(factor = 3.0, x = 2.0);
                return;
            }
        "#;

        let ir = compile_program_to_ir(src).expect("named arguments should lower");
        let main = &ir[1];
        let call = main
            .instrs
            .iter()
            .find(|instr| matches!(instr, IrInstr::Call { name, .. } if name == "scale"));
        assert!(call.is_some());
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::LoadF64 { val, .. } if (*val - 2.0).abs() < f64::EPSILON)));
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::LoadF64 { val, .. } if (*val - 3.0).abs() < f64::EPSILON)));
    }

    #[test]
    fn lower_named_arguments_evaluates_in_source_order_not_parameter_order() {
        // FA-04-016 / #1722: `scale(factor = 3.0, x = 2.0)` must evaluate
        // `factor`'s expression (3.0) before `x`'s expression (2.0) because
        // it is written first in source, even though `x` is the declared
        // first parameter. Named-argument slot assignment (x <- 2.0,
        // factor <- 3.0) must not change evaluation order.
        let src = r#"
            fn scale(x: f64, factor: f64) -> f64 = x * factor;
            fn main() {
                let total: f64 = scale(factor = 3.0, x = 2.0);
                return;
            }
        "#;

        let ir = compile_program_to_ir(src).expect("named arguments should lower");
        let main = &ir[1];
        let load_order: Vec<f64> = main
            .instrs
            .iter()
            .filter_map(|instr| match instr {
                IrInstr::LoadF64 { val, .. }
                    if (*val - 2.0).abs() < f64::EPSILON || (*val - 3.0).abs() < f64::EPSILON =>
                {
                    Some(*val)
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            load_order,
            vec![3.0, 2.0],
            "expected source-order evaluation (factor=3.0 loaded before x=2.0), got {:?}",
            load_order
        );
    }

    #[test]
    fn lower_named_arguments_evaluates_in_source_order_for_call_statement() {
        // FA-04-016 / #1722: the call-statement lowering path (a bare,
        // Unit-returning call used as a statement) owns independent
        // lowering logic from the call-expression path and must preserve
        // the same source-order evaluation guarantee.
        let src = r#"
            fn take(x: f64, factor: f64) {
                return;
            }
            fn main() {
                take(factor = 3.0, x = 2.0);
                return;
            }
        "#;

        let ir = compile_program_to_ir(src).expect("named arguments should lower");
        let main = &ir[1];
        let load_order: Vec<f64> = main
            .instrs
            .iter()
            .filter_map(|instr| match instr {
                IrInstr::LoadF64 { val, .. }
                    if (*val - 2.0).abs() < f64::EPSILON || (*val - 3.0).abs() < f64::EPSILON =>
                {
                    Some(*val)
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            load_order,
            vec![3.0, 2.0],
            "expected source-order evaluation (factor=3.0 loaded before x=2.0), got {:?}",
            load_order
        );
    }

    #[test]
    fn lowering_rejects_builtin_named_arguments() {
        let src = r#"
            fn main() {
                let total: f64 = sqrt(x = 4.0);
                return;
            }
        "#;

        let err = match compile_program_to_ir(src).expect_err("builtin named arguments must reject")
        {
            CompilePipelineError::Frontend(err) => err,
            other => panic!("expected CompilePipelineError::Frontend, got {:?}", other),
        };
        assert!(err
            .message
            .contains("named arguments are not supported for builtin 'sqrt'"));
    }

    #[test]
    fn lower_mixed_named_arguments_and_trailing_default_evaluates_in_source_order() {
        // FA-04-016 / #1722: named-argument reordering must still preserve
        // source-order evaluation when combined with a trailing default
        // parameter. `combo(b = 3.0, a = 1.0)` writes `b` before `a`, and
        // `c`'s default (a compiler-synthesized, non-source expression) is
        // evaluated last, after every explicitly written argument.
        let src = r#"
            fn combo(a: f64, b: f64, c: f64 = 9.0) -> f64 = a + b + c;
            fn main() {
                let total: f64 = combo(b = 3.0, a = 1.0);
                return;
            }
        "#;

        let ir = compile_program_to_ir(src).expect("mixed named/default call should lower");
        let main = &ir[1];
        let load_order: Vec<f64> = main
            .instrs
            .iter()
            .filter_map(|instr| match instr {
                IrInstr::LoadF64 { val, .. }
                    if [1.0, 3.0, 9.0]
                        .iter()
                        .any(|expected| (*val - expected).abs() < f64::EPSILON) =>
                {
                    Some(*val)
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            load_order,
            vec![3.0, 1.0, 9.0],
            "expected source-order evaluation (b=3.0, then a=1.0, then c's default=9.0 last), got {:?}",
            load_order
        );
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::Call { name, args, .. } if name == "combo" && args.len() == 3)));
    }

    #[test]
    fn lower_default_parameters_to_ordinary_call_order() {
        let src = r#"
            fn scale(x: f64, factor: f64 = 2.0) -> f64 = x * factor;
            fn main() {
                let total: f64 = scale(3.0);
                return;
            }
        "#;

        let ir = compile_program_to_ir(src).expect("default parameters should lower");
        let main = &ir[1];
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::Call { name, args, .. } if name == "scale" && args.len() == 2)));
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::LoadF64 { val, .. } if (*val - 2.0).abs() < f64::EPSILON)));
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::LoadF64 { val, .. } if (*val - 3.0).abs() < f64::EPSILON)));
    }

    #[test]
    fn lowering_rejects_non_const_safe_default_parameter_initializer() {
        let src = r#"
            fn scale(x: f64, factor: f64 = sqrt(4.0)) -> f64 = x * factor;
            fn main() {
                return;
            }
        "#;

        let err = match compile_program_to_ir(src)
            .expect_err("non-const-safe default parameter must reject")
        {
            CompilePipelineError::Frontend(err) => err,
            other => panic!("expected CompilePipelineError::Frontend, got {:?}", other),
        };
        assert!(err.message.contains("default parameter 'factor'"));
    }

    #[test]
    fn lower_immediate_short_lambda_without_indirect_call_path() {
        let src = r#"
            fn main() {
                let total: f64 = (x => x + 1.0)(2.0);
                return;
            }
        "#;

        let ir = compile_program_to_ir(src).expect("short lambda should lower");
        let main = &ir[0];
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::StoreVar { name, .. } if name.ends_with("_x"))));
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::AddF64 { .. })));
        assert!(!main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::Call { .. })));
    }

    #[test]
    fn lower_pipeline_short_lambda_without_indirect_call_path() {
        let src = r#"
            fn main() {
                let total: f64 = 2.0 |> (x => x + 1.0);
                return;
            }
        "#;

        let ir = compile_program_to_ir(src).expect("pipeline short lambda should lower");
        let main = &ir[0];
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::StoreVar { name, .. } if name.ends_with("_x"))));
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::AddF64 { .. })));
        assert!(!main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::Call { .. })));
    }

    #[test]
    fn lower_const_declaration_to_existing_store_path() {
        let src = r#"
            fn main() {
                const total: f64 = 1.0 + 2.0;
                return;
            }
        "#;

        let ir = compile_program_to_ir(src).expect("const declaration should lower");
        let main = &ir[0];
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::AddF64 { .. })));
        assert!(main.instrs.iter().any(
            |instr| matches!(instr, IrInstr::StoreVar { name, .. } if name.ends_with("_total"))
        ));
    }

    #[test]
    fn lowering_rejects_assignment_to_const_binding() {
        let src = r#"
            fn main() {
                const total: f64 = 1.0;
                total += 2.0;
                return;
            }
        "#;

        let err = match compile_program_to_ir(src).expect_err("assignment to const must reject") {
            CompilePipelineError::Frontend(err) => err,
            other => panic!("expected CompilePipelineError::Frontend, got {:?}", other),
        };
        assert!(err
            .message
            .contains("cannot assign to const binding 'total'"));
    }

    #[test]
    fn lowering_rejects_tuple_assignment_to_const_binding() {
        // #1664 completion: is_const's fail-closed migration (bool -> ?)
        // must not disturb this rejection for the tuple-destructuring
        // assignment call site.
        let src = r#"
            fn pair(flag: bool) -> (i32, bool) = (1, flag);

            fn main() {
                const count: i32 = 0;
                let ready: bool = false;
                (count, ready) = pair(true);
                return;
            }
        "#;

        let err = match compile_program_to_ir(src)
            .expect_err("tuple assignment to const target must reject")
        {
            CompilePipelineError::Frontend(err) => err,
            other => panic!("expected CompilePipelineError::Frontend, got {:?}", other),
        };
        assert!(err
            .message
            .contains("cannot assign to const binding 'count'"));
    }

    #[test]
    fn lowering_succeeds_for_closure_capturing_const_binding() {
        // #1664 completion. What this proves: the closure-capture call
        // site's is_const(*capture)? migration (bool -> Result) does not
        // regress the ordinary case -- a closure capturing a const
        // binding still lowers successfully and emits its lifted helper.
        //
        // What this does NOT prove: that the captured binding was
        // actually inserted into the lifted helper's own environment via
        // lifted_env.insert_const(...) rather than lifted_env.insert(...)
        // -- i.e. this does not independently verify constness
        // preservation *within* the lifted environment.
        //
        // That could not be observed directly without architectural
        // distortion. The only operation whose outcome differs between
        // insert_const and insert is an assignment to the captured name
        // rejecting as const -- and a closure body is a value-producing
        // block (`infer_value_block_type` in
        // crates/sm-front/src/typecheck.rs), which admits only
        // `Stmt::Const | Let | LetTuple | Discard | Expr(_)`; `Stmt::Assign`
        // is categorically not admitted inside any value-producing block,
        // closure bodies included (confirmed by direct inspection, and
        // empirically: `(x => { offset = 2.0; x })` fails to parse with
        // "expected '}' after value-producing block", independent of
        // constness). No admitted source can place a reassignment inside
        // a closure body at all, so no admitted source can make lowering
        // outcome differ based on which of the two `lifted_env` calls
        // fired. Exposing `lifted_env` itself from
        // `lower_closure_literal_expr` for direct inspection would be a
        // production hook added solely for this test, which is exactly
        // what this migration must not do.
        let src = r#"
            fn main() {
                const offset: f64 = 1.0;
                let add: Closure(f64 -> f64) = (x => x + offset);
                let total: f64 = add(2.0);
                return;
            }
        "#;

        let ir = compile_program_to_ir(src)
            .expect("closure capturing a const binding should lower successfully");
        assert!(ir
            .iter()
            .any(|func| func.name.starts_with("__closure_4smain_")));
    }

    #[test]
    fn lower_extended_numeric_literals_to_typed_loads() {
        let src = r#"
            fn main() {
                let hex: i32 = 0xff;
                let unsigned: u32 = 1_000u32;
                let fixed: fx = 1.25fx;
                return;
            }
        "#;

        let ir = compile_program_to_ir(src).expect("extended numeric literals should lower");
        let main = &ir[0];
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::LoadI32 { val, .. } if *val == 255)));
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::LoadU32 { val, .. } if *val == 1000)));
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::LoadFx { val, .. } if *val == 1250)));
    }

    #[test]
    fn plain_fx_arithmetic_lowers_to_fx_ops() {
        let src = r#"
            fn main() {
                let a: fx = 2.0;
                let b: fx = 3.0;
                let sum: fx = a + b;
                let diff: fx = a - b;
                let prod: fx = a * b;
                let quo: fx = a / b;
                let neg: fx = -a;
                return;
            }
        "#;

        let ir = compile_program_to_ir(src).expect("plain fx arithmetic should lower");
        let main = ir.iter().find(|func| func.name == "main").expect("main fn");
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::AddFx { .. })));
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::SubFx { .. })));
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::MulFx { .. })));
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::DivFx { .. })));
    }

    #[test]
    fn text_literals_lower_to_load_text_and_semcod19() {
        let src = r#"
            fn main() {
                let left: text = "alpha";
                let right: text = "alpha";
                assert(left == right);
                return;
            }
        "#;

        let ir = compile_program_to_ir(src).expect("text literals should lower");
        let main = ir.iter().find(|func| func.name == "main").expect("main fn");
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::LoadText { .. })));

        // #1773 (FA-09-005): every compiled artifact now carries a canonical
        // callable-signature record per function, which only a header at or
        // above SEMCODE_SIGNATURE_MIN_REVISION can structurally carry - so
        // SSF-09 D2-2: HEADER_V22 (SEMCOD22/rev23, carrying ADT0) now replaces the
        // SIG0 floor described here. SEMCOD19 is now the floor regardless of which lesser opcodes this
        // program happens to use (was SEMCODE8, text's own promotion floor).
        let bytes = compile_program_to_semcode(src).expect("text semcode should emit");
        assert_eq!(&bytes[0..8], b"SEMCOD22");
    }

    #[test]
    fn sequence_literals_indexing_and_equality_lower_to_semcod19() {
        let src = r#"
            fn head(values: Sequence(i32), index: i32) -> i32 {
                return values[index];
            }

            fn main() {
                let left: Sequence(i32) = [1, 2, 3];
                let right: Sequence(i32) = [1, 2, 3];
                let first: i32 = head(left, 0);
                assert(first == 1);
                assert(left == right);
                return;
            }
        "#;

        let ir = compile_program_to_ir(src).expect("ordered sequence runtime surface should lower");
        let main = ir.iter().find(|func| func.name == "main").expect("main fn");
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::MakeSequence { .. })));
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::CmpEq { .. })));
        let head = ir.iter().find(|func| func.name == "head").expect("head fn");
        assert!(head
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::SequenceGet { .. })));

        // SSF-09 D2-2: HEADER_V22 (SEMCOD22/rev23, carrying ADT0) now replaces the
        // SIG0 floor described here. #1773 (FA-09-005): SEMCOD19 is now the floor for every compiled
        // artifact (was SEMCODE9, sequences' own promotion floor) - see the
        // comment in `text_literals_lower_to_load_text_and_semcod19` above.
        let bytes = compile_program_to_semcode(src).expect("ordered sequence semcode should emit");
        assert_eq!(&bytes[0..8], b"SEMCOD22");
    }

    #[test]
    fn first_class_closures_lower_to_runtime_carrier_and_semcod19() {
        let src = r#"
            fn main() {
                let offset: f64 = 1.0;
                let add: Closure(f64 -> f64) = (x => x + offset);
                let total: f64 = add(2.0);
                assert(total == 3.0);
                return;
            }
        "#;

        let ir = compile_program_to_ir(src).expect("first-class closures should lower");
        let main = ir.iter().find(|func| func.name == "main").expect("main fn");
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::MakeClosure { .. })));
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::ClosureCall { .. })));
        let helper = ir
            .iter()
            .find(|func| func.name.starts_with("__closure_4smain_"))
            .expect("lifted closure helper");
        assert!(helper
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::AddF64 { .. })));

        // SSF-09 D2-2: HEADER_V22 (SEMCOD22/rev23, carrying ADT0) now replaces the
        // SIG0 floor described here. #1773 (FA-09-005): SEMCOD19 is now the floor for every compiled
        // artifact (was SEMCOD10, closures' own promotion floor) - see the
        // comment in `text_literals_lower_to_load_text_and_semcod19` above.
        let bytes = compile_program_to_semcode(src).expect("closure semcode should emit");
        assert_eq!(&bytes[0..8], b"SEMCOD22");
    }

    // #1773 (FA-09-005) permanent regressions: callable-signature contract
    // preservation and the QVec architecture-decision boundary. These
    // promote the original architecture-checkpoint RED reproductions (Cases
    // A-E, posted to issue #1773) to permanent coverage.

    #[test]
    fn callable_signature_preserves_multi_family_parameters_in_declared_order() {
        let src = r#"
            fn describe(count: i32, active: bool, label: text) -> i32 {
                return count;
            }

            fn main() {
                return;
            }
        "#;
        let ir = compile_program_to_ir(src).expect("multi-param function should lower");
        let describe = ir
            .iter()
            .find(|func| func.name == "describe")
            .expect("describe fn");
        assert_eq!(
            describe.params,
            vec![
                CallableValueFamily::I32,
                CallableValueFamily::Bool,
                CallableValueFamily::Text,
            ]
        );
    }

    #[test]
    fn callable_signature_is_empty_for_zero_parameter_function() {
        let src = "fn main() { return; }";
        let ir = compile_program_to_ir(src).expect("zero-param function should lower");
        let main = ir.iter().find(|func| func.name == "main").expect("main fn");
        assert!(main.params.is_empty());
    }

    #[test]
    fn callable_signature_measured_parameter_erases_to_base_family() {
        let src = r#"
            fn scale(amount: f64[meters]) -> f64[meters] {
                return amount;
            }

            fn main() {
                return;
            }
        "#;
        let ir = compile_program_to_ir(src).expect("measured param should lower");
        let scale = ir
            .iter()
            .find(|func| func.name == "scale")
            .expect("scale fn");
        assert_eq!(scale.params, vec![CallableValueFamily::F64]);
    }

    #[test]
    fn callable_signature_option_and_result_parameters_map_to_adt_family() {
        let src = r#"
            fn first(items: Option(i32)) -> i32 {
                return 0;
            }

            fn main() {
                return;
            }
        "#;
        let ir = compile_program_to_ir(src).expect("option param should lower");
        let first = ir
            .iter()
            .find(|func| func.name == "first")
            .expect("first fn");
        assert_eq!(first.params, vec![CallableValueFamily::Adt]);
    }

    #[test]
    fn qvec_callable_parameter_is_a_deterministic_compile_time_rejection_no_semcode_emitted() {
        // #1773 owner decision: qvec is real, parser-writable, typechecking
        // syntax with no corresponding sm-vm::Value variant and no lowering
        // path that ever constructs one. It typechecks fine today (this is
        // Case-equivalent to the original architecture-checkpoint evidence),
        // so this must fail specifically at the new callable-signature
        // boundary inside lowering - not at parse/typecheck - and must never
        // reach SemCode emission.
        // PB-02 / #1641: the dimension is now mandatory at parse time.
        let src = "fn f(x: qvec[8]) -> i32 { return 0; } fn main() { return; }";

        let ir_err = match compile_program_to_ir(src)
            .expect_err("qvec callable parameter must be rejected, not silently lowered")
        {
            CompilePipelineError::Frontend(err) => err,
            other => panic!("expected CompilePipelineError::Frontend, got {:?}", other),
        };
        assert!(
            ir_err.message.contains("qvec"),
            "rejection must name the offending type, got: {}",
            ir_err.message
        );
        assert!(
            ir_err.message.contains("executable"),
            "rejection must explain the executable-family gap, got: {}",
            ir_err.message
        );

        let semcode_err = match compile_program_to_semcode(src)
            .expect_err("no SemCode bytes may be emitted for a qvec callable parameter")
        {
            CompilePipelineError::Frontend(err) => err,
            other => panic!("expected CompilePipelineError::Frontend, got {:?}", other),
        };
        assert!(semcode_err.message.contains("qvec"));
    }

    /// Codex review follow-up on #1773: the SIG0 wire field's `u16` count
    /// alone permits up to 65,535 parameters, but the decoder bounds
    /// acceptance at `MAX_SIGNATURE_PARAMETERS_PER_FUNCTION` (4,096) -
    /// without an equal check on the emit side, a function with
    /// 4,097..=65,535 parameters would emit successfully and then be
    /// unconditionally rejected by every verified execution route
    /// downstream. Built via `emit_ir_to_semcode` directly since no source
    /// program plausibly declares this many parameters.
    #[test]
    fn callable_signature_rejects_parameter_count_over_decoder_limit() {
        let too_many = vec![CallableValueFamily::I32; MAX_SIGNATURE_PARAMETERS_PER_FUNCTION + 1];
        let func = IrFunction {
            name: "main".to_string(),
            instrs: vec![IrInstr::Ret { src: None }],
            ownership_events: Vec::new(),
            params: too_many,
        };
        let err = emit_ir_to_semcode(&[func], false)
            .expect_err("over-limit parameter count must be rejected before emission");
        assert!(
            err.message
                .contains("too many callable-signature parameters"),
            "got: {}",
            err.message
        );
    }

    /// The boundary immediately below the same limit must still emit
    /// successfully - this is a decoder capacity bound, not an
    /// artificially-lowered one.
    #[test]
    fn callable_signature_accepts_parameter_count_at_decoder_limit() {
        let at_limit = vec![CallableValueFamily::I32; MAX_SIGNATURE_PARAMETERS_PER_FUNCTION];
        let func = IrFunction {
            name: "main".to_string(),
            instrs: vec![IrInstr::Ret { src: None }],
            ownership_events: Vec::new(),
            params: at_limit,
        };
        emit_ir_to_semcode(&[func], false).expect("at-limit parameter count must emit");
    }

    #[test]
    fn lower_compound_assignment_to_read_modify_write() {
        let src = r#"
            fn main() {
                let mut total: f64 = 1.0;
                total += 2.0;
                return;
            }
        "#;

        let ir = compile_program_to_ir(src).expect("compound assignment should lower");
        let main = &ir[0];
        assert!(main.instrs.iter().any(
            |instr| matches!(instr, IrInstr::LoadVar { name, .. } if name.ends_with("_total"))
        ));
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::AddF64 { .. })));
        assert!(
            main.instrs
                .iter()
                .filter(|instr| matches!(instr, IrInstr::StoreVar { name, .. } if name.ends_with("_total")))
                .count()
                >= 2
        );
    }

    #[test]
    fn lower_mutable_local_reassignment_to_store_path() {
        let src = r#"
            fn main() {
                let mut score: i32 = 0;
                score = 1;
                return;
            }
        "#;

        let ir = compile_program_to_ir(src).expect("mutable local reassignment should lower");
        let main = &ir[0];
        assert!(
            main.instrs
                .iter()
                .filter(|instr| matches!(instr, IrInstr::StoreVar { name, .. } if name.ends_with("_score")))
                .count()
                >= 2
        );
    }

    #[test]
    fn lower_plain_local_reassignment_to_store_path() {
        let src = r#"
            fn main() {
                let score: i32 = 0;
                score = 1;
                return;
            }
        "#;

        let ir = compile_program_to_ir(src).expect("plain local reassignment should lower");
        let main = &ir[0];
        assert!(
            main.instrs
                .iter()
                .filter(|instr| matches!(instr, IrInstr::StoreVar { name, .. } if name.ends_with("_score")))
                .count()
                >= 2
        );
    }

    #[test]
    fn lower_discard_bind_evaluates_rhs_without_store() {
        let src = r#"
            fn main() {
                let _ = 1.0 + 2.0;
                return;
            }
        "#;

        let ir = compile_program_to_ir(src).expect("discard bind should lower");
        let main = &ir[0];
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::AddF64 { .. })));
        assert!(!main.instrs.iter().any(|instr| matches!(
            instr,
            IrInstr::StoreVar { name, .. } if name == "_"
        )));
    }

    #[test]
    fn lower_assert_statement_to_assert_ir() {
        let src = r#"
            fn main() {
                assert(true);
                return;
            }
        "#;

        let ir = compile_program_to_ir(src).expect("assert statement should lower");
        let main = &ir[0];
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::Assert { .. })));
    }

    #[test]
    fn lower_function_requires_clause_to_entry_asserts() {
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

        let ir = compile_program_to_ir(src).expect("requires clause should lower");
        let decide = ir
            .iter()
            .find(|func| func.name == "decide")
            .expect("decide fn");
        let first_assert = decide
            .instrs
            .iter()
            .position(|instr| matches!(instr, IrInstr::Assert { .. }))
            .expect("requires clause should lower to assert");
        let param_store = decide
            .instrs
            .iter()
            .position(
                |instr| matches!(instr, IrInstr::StoreVar { name, .. } if name.ends_with("_ctx")),
            )
            .expect("parameter store should exist");
        assert!(param_store < first_assert);
        let assert_count = decide
            .instrs
            .iter()
            .filter(|instr| matches!(instr, IrInstr::Assert { .. }))
            .count();
        assert_eq!(assert_count, 2);
    }

    #[test]
    fn lower_function_ensures_clause_to_exit_asserts() {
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

        let ir = compile_program_to_ir(src).expect("ensures clause should lower");
        let decide = ir
            .iter()
            .find(|func| func.name == "decide")
            .expect("decide fn");
        let ret_index = decide
            .instrs
            .iter()
            .position(|instr| matches!(instr, IrInstr::Ret { src: Some(_) }))
            .expect("return should exist");
        let result_store = decide
            .instrs
            .iter()
            .position(|instr| matches!(instr, IrInstr::StoreVar { name, .. } if name == "result"))
            .expect("ensures should store return value into synthetic result binding");
        let assert_positions: Vec<_> = decide
            .instrs
            .iter()
            .enumerate()
            .filter_map(|(idx, instr)| matches!(instr, IrInstr::Assert { .. }).then_some(idx))
            .collect();
        assert_eq!(assert_positions.len(), 2);
        assert!(result_store < assert_positions[0]);
        assert!(assert_positions[0] < ret_index);
        assert!(assert_positions[1] < ret_index);
    }

    #[test]
    fn lower_function_invariant_clauses_to_entry_and_exit_asserts() {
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

        let ir = compile_program_to_ir(src).expect("invariant clauses should lower");
        let keep = ir.iter().find(|func| func.name == "keep").expect("keep fn");
        let ret_index = keep
            .instrs
            .iter()
            .position(|instr| matches!(instr, IrInstr::Ret { src: Some(_) }))
            .expect("return should exist");
        let result_store = keep
            .instrs
            .iter()
            .position(|instr| matches!(instr, IrInstr::StoreVar { name, .. } if name == "result"))
            .expect("exit invariant path should store synthetic result binding");
        let assert_positions: Vec<_> = keep
            .instrs
            .iter()
            .enumerate()
            .filter_map(|(idx, instr)| matches!(instr, IrInstr::Assert { .. }).then_some(idx))
            .collect();
        assert_eq!(assert_positions.len(), 3);
        assert!(assert_positions[0] < result_store);
        assert!(result_store < assert_positions[1]);
        assert!(result_store < assert_positions[2]);
        assert!(assert_positions[2] < ret_index);
    }

    #[test]
    fn lower_tuple_literal_to_make_tuple_ir() {
        let src = r#"
            fn pair(flag: bool) -> (i32, bool) {
                return (1, flag);
            }

            fn main() {
                let pair: (i32, bool) = pair(true);
                assert(pair == (1, true));
                return;
            }
        "#;

        let ir = compile_program_to_ir(src).expect("tuple literal should lower");
        let pair_fn = ir.iter().find(|func| func.name == "pair").expect("pair fn");
        assert!(pair_fn
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::MakeTuple { items, .. } if items.len() == 2)));
    }

    #[test]
    fn lower_tuple_destructuring_bind_to_tuple_get_ir() {
        let src = r#"
            fn pair(flag: bool) -> (i32, bool) = (1, flag);

            fn main() {
                let (count, ready): (i32, bool) = pair(true);
                assert(ready == true);
                return;
            }
        "#;

        let ir = compile_program_to_ir(src).expect("tuple destructuring bind should lower");
        let main = ir.iter().find(|func| func.name == "main").expect("main fn");
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::TupleGet { index: 0, .. })));
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::TupleGet { index: 1, .. })));
    }

    #[test]
    fn lower_adt_match_borrow_capture_records_borrow_path_event() {
        let src = r#"
            enum Maybe {
                None,
                Some(f64),
            }
            fn use_e(e: Maybe) -> f64 {
                let total: f64 = match e {
                    Maybe::Some(ref v) => { 1.0 }
                    _ => { 0.0 }
                };
                return total;
            }
            fn main() { return; }
        "#;

        let (program, func) = lower_single_function_with_program(src, "use_e");

        let adt = program
            .adts
            .iter()
            .find(|adt| program.arena.symbol_name(adt.name) == "Maybe")
            .unwrap();
        let variant = adt
            .variants
            .iter()
            .find(|v| program.arena.symbol_name(v.name) == "Some")
            .unwrap();

        assert_eq!(
            func.ownership_events,
            vec![OwnershipPathEvent {
                kind: OwnershipPathEventKind::Borrow,
                activation_site: None,
                path: AccessPath::new(lowered_local_key_for(&func, "e"))
                    .adt_payload(variant.name, 0),
                write_site: None,
            }]
        );
    }

    #[test]
    fn lower_adt_match_move_capture_does_not_record_borrow_path_event() {
        let src = r#"
            enum Maybe {
                None,
                Some(f64),
            }
            fn use_e(e: Maybe) -> f64 {
                let total: f64 = match e {
                    Maybe::Some(v) => { 1.0 }
                    _ => { 0.0 }
                };
                return total;
            }
            fn main() { return; }
        "#;

        let (_, func) = lower_single_function_with_program(src, "use_e");

        assert_eq!(func.ownership_events, vec![]);
    }

    #[test]
    fn lower_option_ref_emits_borrow_path() {
        let src = r#"
            fn use_opt(opt: Option(f64)) -> f64 {
                let total: f64 = match opt {
                    Option::Some(ref value) => { 1.0 }
                    Option::None => { 0.0 }
                };
                return total;
            }
            fn main() { return; }
        "#;

        let (mut program, func) = lower_single_function_with_program(src, "use_opt");

        let some_name = program.arena.intern_symbol("Some");

        assert_eq!(
            func.ownership_events,
            vec![OwnershipPathEvent {
                kind: OwnershipPathEventKind::Borrow,
                activation_site: None,
                path: AccessPath::new(lowered_local_key_for(&func, "opt"))
                    .adt_payload(some_name, 0),
                write_site: None,
            }]
        );
    }

    #[test]
    fn lower_option_move_does_not_emit_borrow() {
        let src = r#"
            fn use_opt(opt: Option(f64)) -> f64 {
                let total: f64 = match opt {
                    Option::Some(value) => { 1.0 }
                    Option::None => { 0.0 }
                };
                return total;
            }
            fn main() { return; }
        "#;

        let (_, func) = lower_single_function_with_program(src, "use_opt");

        assert_eq!(func.ownership_events, vec![]);
    }

    #[test]
    fn lower_result_ref_emits_borrow_path() {
        let src = r#"
            fn use_result(res: Result(f64, i32)) -> f64 {
                let total: f64 = match res {
                    Result::Ok(ref value) => { 1.0 }
                    Result::Err(err) => { 0.0 }
                };
                return total;
            }
            fn main() { return; }
        "#;

        let (mut program, func) = lower_single_function_with_program(src, "use_result");

        let ok_name = program.arena.intern_symbol("Ok");

        assert_eq!(
            func.ownership_events,
            vec![OwnershipPathEvent {
                kind: OwnershipPathEventKind::Borrow,
                activation_site: None,
                path: AccessPath::new(lowered_local_key_for(&func, "res")).adt_payload(ok_name, 0),
                write_site: None,
            }]
        );
    }

    #[test]
    fn lower_result_err_ref_emits_borrow_path() {
        let src = r#"
            fn use_result(res: Result(f64, i32)) -> f64 {
                let total: f64 = match res {
                    Result::Ok(value) => { 1.0 }
                    Result::Err(ref err) => { 0.0 }
                };
                return total;
            }
            fn main() { return; }
        "#;

        let (mut program, func) = lower_single_function_with_program(src, "use_result");

        let err_name = program.arena.intern_symbol("Err");

        assert_eq!(
            func.ownership_events,
            vec![OwnershipPathEvent {
                kind: OwnershipPathEventKind::Borrow,
                activation_site: None,
                path: AccessPath::new(lowered_local_key_for(&func, "res")).adt_payload(err_name, 0),
                write_site: None,
            }]
        );
    }

    #[test]
    fn lower_tuple_borrow_capture_records_borrow_path_event() {
        let src = r#"
            fn pair() -> (i32, i32) = (1, 2);

            fn main() {
                let pair: (i32, i32) = pair();
                let (ref left, _): (i32, i32) = pair;
                return;
            }
        "#;

        let (_, main) = lower_single_function_with_program(src, "main");
        assert_borrow_event_shapes(
            &main,
            &[AccessPath::new(lowered_local_key_for(&main, "pair")).tuple_index(0)],
        );
        assert_borrow_activation_sites_match_store_vars(&main);
    }

    #[test]
    fn lower_tuple_elements_emit_distinct_ownership_paths() {
        let src = r#"
            fn pair() -> (i32, i32) = (1, 2);

            fn main() {
                let pair: (i32, i32) = pair();
                let (ref left, ref right): (i32, i32) = pair;
                return;
            }
        "#;

        let (_, main) = lower_single_function_with_program(src, "main");
        assert_borrow_event_shapes(
            &main,
            &[
                AccessPath::new(lowered_local_key_for(&main, "pair")).tuple_index(0),
                AccessPath::new(lowered_local_key_for(&main, "pair")).tuple_index(1),
            ],
        );
        assert_borrow_activation_sites_match_store_vars(&main);
    }

    #[test]
    fn lower_tuple_destructuring_assignment_to_tuple_get_ir() {
        let src = r#"
            fn pair(flag: bool) -> (i32, bool) = (1, flag);

            fn main() {
                let count: i32 = 0;
                let ready: bool = false;
                (count, ready) = pair(true);
                return;
            }
        "#;

        let ir = compile_program_to_ir(src).expect("tuple destructuring assignment should lower");
        let main = ir.iter().find(|func| func.name == "main").expect("main fn");
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::TupleGet { index: 0, .. })));
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::TupleGet { index: 1, .. })));
    }

    #[test]
    fn lower_tuple_assignment_records_write_path_events() {
        let src = r#"
            fn pair() -> (i32, bool) = (1, true);

            fn main() {
                let count: i32 = 0;
                let ready: bool = false;
                (count, ready) = pair();
                return;
            }
        "#;

        let (_, main) = lower_single_function_with_program(src, "main");
        // #1891 Checkpoint W2A: producer A mints one fresh `WriteSiteId` per
        // non-discarded item - distinct per item, never `None`.
        assert_eq!(
            main.ownership_events,
            vec![
                OwnershipPathEvent {
                    kind: OwnershipPathEventKind::Write,
                    activation_site: None,
                    path: AccessPath::new(lowered_local_key_for(&main, "count")),
                    write_site: Some(WriteSiteId(0)),
                },
                OwnershipPathEvent {
                    kind: OwnershipPathEventKind::Write,
                    activation_site: None,
                    path: AccessPath::new(lowered_local_key_for(&main, "ready")),
                    write_site: Some(WriteSiteId(1)),
                },
            ]
        );
    }

    #[test]
    fn lower_tuple_let_else_to_tuple_get_and_early_return_ir() {
        let src = r#"
            fn pair() -> (i32, quad) = (1, T);

            fn main() {
                let (count, T): (i32, quad) = pair() else return;
                assert(count == 1);
                return;
            }
        "#;

        let ir = compile_program_to_ir(src).expect("tuple let-else should lower");
        let main = ir.iter().find(|func| func.name == "main").expect("main fn");
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::TupleGet { index: 0, .. })));
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::TupleGet { index: 1, .. })));
        assert!(main.instrs.iter().any(|instr| matches!(
            instr,
            IrInstr::LoadQ {
                val: QuadVal::T,
                ..
            }
        )));
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::CmpEq { .. })));
        assert!(main.instrs.iter().any(|instr| matches!(
            instr,
            IrInstr::JmpIf { label, .. } if label.starts_with("let_else_tuple_")
        )));
        assert!(
            main.instrs
                .iter()
                .filter(|instr| matches!(instr, IrInstr::Ret { .. }))
                .count()
                >= 2
        );
        assert!(main.instrs.iter().any(|instr| matches!(
            instr,
            IrInstr::StoreVar { name, .. } if name.ends_with("_count")
        )));
    }

    #[test]
    fn lower_where_clause_via_existing_block_path() {
        let src = r#"
            fn magnitude_sq(x: f64, y: f64) -> f64 =
                total where
                    xx = x * x,
                    yy = y * y,
                    total = xx + yy;

            fn main() {
                let value: f64 = magnitude_sq(3.0, 4.0);
                return;
            }
        "#;

        let ir = compile_program_to_ir(src).expect("where-clause should lower");
        let func = ir
            .iter()
            .find(|func| func.name == "magnitude_sq")
            .expect("magnitude_sq fn");
        assert!(func.instrs.iter().any(|instr| matches!(
            instr,
            IrInstr::StoreVar { name, .. } if name.ends_with("_xx")
        )));
        assert!(func.instrs.iter().any(|instr| matches!(
            instr,
            IrInstr::StoreVar { name, .. } if name.ends_with("_yy")
        )));
        assert!(func.instrs.iter().any(|instr| matches!(
            instr,
            IrInstr::StoreVar { name, .. } if name.ends_with("_total")
        )));
    }

    #[test]
    fn lower_range_literal_to_hidden_tuple_carrier() {
        let src = r#"
            fn main() {
                let interval = 0..=10;
                return;
            }
        "#;

        let ir = compile_program_to_ir(src).expect("range literal should lower");
        let main = ir.iter().find(|func| func.name == "main").expect("main fn");
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::LoadI32 { val: 0, .. })));
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::LoadI32 { val: 10, .. })));
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::LoadBool { val: true, .. })));
        assert!(main.instrs.iter().any(|instr| matches!(
            instr,
            IrInstr::MakeTuple { items, .. } if items.len() == 3
        )));
        assert!(main.instrs.iter().any(|instr| matches!(
            instr,
            IrInstr::StoreVar { name, .. } if name.ends_with("_interval")
        )));
    }

    #[test]
    fn lower_for_range_to_i32_compare_and_increment_path() {
        let src = r#"
            fn main() {
                for i in 0..=2 {
                    assert(i == i);
                }
                return;
            }
        "#;

        let ir = compile_program_to_ir(src).expect("for-range should lower");
        let main = ir.iter().find(|func| func.name == "main").expect("main fn");
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::CmpI32Le { .. })));
        // SEP-W3: a literal inclusive range tests only its own bound.
        assert!(!main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::CmpI32Lt { .. })));
        assert!(!main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::BoolAnd { .. })));
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::AddI32 { .. })));
        assert!(main.instrs.iter().any(|instr| matches!(
            instr,
            IrInstr::StoreVar { name, .. } if name.ends_with("_i")
        )));
        assert!(main.instrs.iter().any(|instr| matches!(
            instr,
            IrInstr::StoreVar { name, .. } if name.starts_with("__for_range_")
        )));
    }

    #[test]
    fn lower_for_range_through_variable_keeps_existing_execution_path() {
        let src = r#"
            fn main() {
                let window = 0..=2;
                for i in window {
                    assert(i == i);
                }
                return;
            }
        "#;

        let ir = compile_program_to_ir(src).expect("range-valued variable loop should still lower");
        let main = ir.iter().find(|func| func.name == "main").expect("main fn");
        assert!(main.instrs.iter().any(
            |instr| matches!(instr, IrInstr::LoadVar { name, .. } if name.ends_with("_window"))
        ));
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::CmpI32Le { .. })));
        // A runtime range keeps the dynamic inclusive/exclusive dispatch.
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::CmpI32Lt { .. })));
    }

    #[test]
    fn lower_i32_relational_surface_through_existing_cmp_path() {
        let src = r#"
            fn main() {
                let lt: bool = 1 < 2;
                let ge: bool = 3 >= 3;
                assert(lt == true);
                assert(ge == true);
                return;
            }
        "#;

        let ir = compile_program_to_ir(src).expect("i32 relational surface should lower");
        let main = ir.iter().find(|func| func.name == "main").expect("main fn");
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::CmpI32Lt { .. })));
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::CmpI32Le { .. })));
    }

    #[test]
    fn lower_sequence_iterable_loop_to_length_and_index_path() {
        let src = r#"
            fn main() {
                let items: Sequence(i32) = [1, 2, 3];
                for item in items {
                    assert(item == item);
                }
                return;
            }
        "#;

        let ir = compile_program_to_ir(src).expect("Sequence(T) iterable loop should now lower");
        let main = ir.iter().find(|func| func.name == "main").expect("main fn");
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::SequenceLen { .. })));
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::SequenceGet { .. })));
        assert!(main.instrs.iter().any(|instr| matches!(
            instr,
            IrInstr::StoreVar { name, .. } if name.ends_with("_item")
        )));
        assert!(main.instrs.iter().any(|instr| matches!(
            instr,
            IrInstr::StoreVar { name, .. } if name.starts_with("__for_each_seq_")
        )));
    }

    #[test]
    fn compile_program_lowers_explicit_iterable_impl_dispatch() {
        let src = r#"
            trait Iterable {
                fn next(self: Self, index: i32) -> Option(i32);
            }

            record Numbers {
                current: i32,
            }

            impl Iterable for Numbers {
                fn next(self: Self, index: i32) -> Option(i32) {
                    if index == 0 {
                        return Option::Some(0);
                    }
                    if index == 1 {
                        return Option::Some(1);
                    }
                    if index == 2 {
                        return Option::Some(index);
                    }
                    return Option::None;
                }
            }

            fn main() {
                let numbers: Numbers = Numbers { current: 0 };
                for value in numbers {
                    let _ = value;
                }
                return;
            }
        "#;

        let ir = compile_program_to_ir(src).expect("explicit Iterable impl loop should lower");
        let main = ir.iter().find(|func| func.name == "main").expect("main fn");
        assert!(main.instrs.iter().any(|instr| matches!(
            instr,
            IrInstr::Call { name, args, .. } if name == "__impl::Iterable::Numbers::next" && args.len() == 2
        )));
        assert!(main.instrs.iter().any(|instr| matches!(
            instr,
            IrInstr::AdtTag { adt_name, .. } if adt_name == "Option"
        )));
        assert!(main.instrs.iter().any(|instr| matches!(
            instr,
            IrInstr::AdtGet { adt_name, index, .. } if adt_name == "Option" && *index == 0
        )));
    }

    #[test]
    fn compile_program_rejects_explicit_iterable_impl_with_wrong_contract() {
        let src = r#"
            trait Iterable {
                fn next(self: Self) -> Option(i32);
            }

            record Numbers {
                current: i32,
            }

            impl Iterable for Numbers {
                fn next(self: Self) -> Option(i32) {
                    return Option::None;
                }
            }

            fn main() {
                let numbers: Numbers = Numbers { current: 0 };
                for value in numbers {
                    let _ = value;
                }
                return;
            }
        "#;

        let err = match compile_program_to_ir(src)
            .expect_err("wrong executable Iterable contract must reject")
        {
            CompilePipelineError::Frontend(err) => err,
            other => panic!("expected CompilePipelineError::Frontend, got {:?}", other),
        };
        assert!(err
            .message
            .contains("fn next(self: Self, index: i32) -> Option(Item)"));
    }

    #[test]
    fn compile_program_lowers_impl_methods_to_internal_functions() {
        let src = r#"
            trait Iterable {
                fn next(self: Self, index: i32) -> Option(i32);
            }

            record Numbers {
                current: i32,
            }

            impl Iterable for Numbers {
                fn next(self: Self, index: i32) -> Option(i32) {
                    let _ = index;
                    return Option::None;
                }
            }

            fn main() {
                return;
            }
        "#;

        let ir = compile_program_to_ir(src).expect("impl methods should now lower to IR");
        assert!(ir
            .iter()
            .any(|func| func.name == "__impl::Iterable::Numbers::next"));
    }

    #[test]
    fn compile_program_with_top_level_record_declaration_and_ordinary_main() {
        let src = r#"
            record DecisionContext {
                camera: quad,
                quality: f64,
            }

            fn main() {
                return;
            }
        "#;

        let ir = compile_program_to_ir(src)
            .expect("record declaration should not break ordinary lowering");
        assert_eq!(ir.len(), 1);
        assert_eq!(ir[0].name, "main");
    }

    #[test]
    fn lower_record_param_return_and_safe_equality_path() {
        let src = r#"
            record DecisionContext {
                camera: quad,
            }

            fn echo(ctx: DecisionContext) -> DecisionContext {
                return ctx;
            }

            fn main() {
                let left: DecisionContext = DecisionContext { camera: T };
                let right: DecisionContext = echo(left);
                assert(right == right);
                return;
            }
        "#;

        let ir = compile_program_to_ir(src).expect("record params/returns should lower");
        assert!(ir.iter().any(|func| func.name == "echo"));
        let main = ir.iter().find(|func| func.name == "main").expect("main fn");
        assert!(main.instrs.iter().any(|instr| matches!(
            instr,
            IrInstr::Call { name, .. } if name == "echo"
        )));
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::CmpEq { .. })));
    }

    #[test]
    fn lower_record_literal_to_make_record_in_declaration_slot_order() {
        let src = r#"
            record DecisionContext {
                camera: quad,
                quality: f64,
            }

            fn main() {
                let ctx: DecisionContext = DecisionContext { quality: 0.75, camera: T };
                let mirror: DecisionContext = ctx;
                let _ = mirror;
                return;
            }
        "#;

        let ir = compile_program_to_ir(src).expect("record literal should lower");
        let main = ir.iter().find(|func| func.name == "main").expect("main fn");
        assert!(main.instrs.iter().any(|instr| matches!(
            instr,
            IrInstr::MakeRecord { name, items, .. } if name == "DecisionContext" && items.len() == 2
        )));
        assert!(main.instrs.iter().any(|instr| matches!(
            instr,
            IrInstr::StoreVar { name, .. } if name.ends_with("_ctx")
        )));
    }

    #[test]
    fn lower_enum_constructor_to_make_adt_ir() {
        let src = r#"
            enum Maybe {
                None,
                Some(bool),
            }

            fn choose(flag: bool) -> Maybe {
                return Maybe::Some(flag);
            }

            fn main() {
                let value: Maybe = choose(true);
                let fallback: Maybe = Maybe::None;
                let _ = value;
                let _ = fallback;
                return;
            }
        "#;

        let ir = compile_program_to_ir(src).expect("enum constructor should lower");
        let choose = ir
            .iter()
            .find(|func| func.name == "choose")
            .expect("choose fn");
        assert!(choose.instrs.iter().any(|instr| matches!(
            instr,
            IrInstr::MakeAdt { adt_name, variant_name, tag, items, .. }
                if adt_name == "Maybe" && variant_name == "Some" && *tag == 1 && items.len() == 1
        )));
        let main = ir.iter().find(|func| func.name == "main").expect("main fn");
        assert!(main.instrs.iter().any(|instr| matches!(
            instr,
            IrInstr::MakeAdt { adt_name, variant_name, tag, items, .. }
                if adt_name == "Maybe" && variant_name == "None" && *tag == 0 && items.is_empty()
        )));
    }

    #[test]
    fn lower_option_and_result_standard_forms_to_canonical_make_adt_ir() {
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

        let ir = compile_program_to_ir(src).expect("Option/Result standard forms should lower");
        let keep = ir.iter().find(|func| func.name == "keep").expect("keep fn");
        assert!(keep.instrs.iter().any(|instr| matches!(
            instr,
            IrInstr::MakeAdt { adt_name, variant_name, tag, items, .. }
                if adt_name == "Option" && variant_name == "None" && *tag == 0 && items.is_empty()
        )));
        assert!(keep.instrs.iter().any(|instr| matches!(
            instr,
            IrInstr::MakeAdt { adt_name, variant_name, tag, items, .. }
                if adt_name == "Option" && variant_name == "Some" && *tag == 1 && items.len() == 1
        )));
        let settle = ir
            .iter()
            .find(|func| func.name == "settle")
            .expect("settle fn");
        assert!(settle.instrs.iter().any(|instr| matches!(
            instr,
            IrInstr::MakeAdt { adt_name, variant_name, tag, items, .. }
                if adt_name == "Result" && variant_name == "Ok" && *tag == 0 && items.len() == 1
        )));
        assert!(settle.instrs.iter().any(|instr| matches!(
            instr,
            IrInstr::MakeAdt { adt_name, variant_name, tag, items, .. }
                if adt_name == "Result" && variant_name == "Err" && *tag == 1 && items.len() == 1
        )));
    }

    #[test]
    fn lower_option_and_result_match_patterns_to_existing_adt_tag_path() {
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
                let right: quad = settle(Result::Err(S));
                assert(left == true);
                assert(right == S);
                return;
            }
        "#;

        let ir = compile_program_to_ir(src).expect("Option/Result match ergonomics should lower");
        let unwrap = ir
            .iter()
            .find(|func| func.name == "unwrap")
            .expect("unwrap fn");
        assert!(unwrap.instrs.iter().any(|instr| matches!(
            instr,
            IrInstr::AdtTag { adt_name, .. } if adt_name == "Option"
        )));
        assert!(unwrap.instrs.iter().any(|instr| matches!(
            instr,
            IrInstr::AdtGet { adt_name, index, .. } if adt_name == "Option" && *index == 0
        )));
        let settle = ir
            .iter()
            .find(|func| func.name == "settle")
            .expect("settle fn");
        assert!(settle.instrs.iter().any(|instr| matches!(
            instr,
            IrInstr::AdtTag { adt_name, .. } if adt_name == "Result"
        )));
        assert!(settle.instrs.iter().any(|instr| matches!(
            instr,
            IrInstr::AdtGet { adt_name, index, .. } if adt_name == "Result" && *index == 0
        )));
    }

    #[test]
    fn lower_units_of_measure_through_existing_numeric_ir_path() {
        let src = r#"
            record Measurement {
                distance: f64[m],
            }

            fn echo(distance: f64[m], sample: Measurement) -> f64[m] {
                let total: f64[m] = distance + sample.distance;
                let same: bool = total == distance;
                assert(same == false || same == true);
                return total;
            }

            fn main() {
                let sample: Measurement = Measurement { distance: 2.0 };
                let total: f64[m] = echo(3.0, sample);
                let expected: f64[m] = 5.0;
                assert(total == expected);
                return;
            }
        "#;

        let ir = compile_program_to_ir(src).expect("units-of-measure values should lower");
        let echo = ir.iter().find(|func| func.name == "echo").expect("echo fn");
        assert!(echo
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::RecordGet { record_name, index, .. } if record_name == "Measurement" && *index == 0)));
        assert!(echo
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::AddF64 { .. })));
        assert!(echo
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::CmpEq { .. })));

        let main = ir.iter().find(|func| func.name == "main").expect("main fn");
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::LoadF64 { val, .. } if (*val - 2.0).abs() < f64::EPSILON)));
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::LoadF64 { val, .. } if (*val - 3.0).abs() < f64::EPSILON)));
        assert!(!main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::MakeTuple { .. })));
    }

    #[test]
    fn lower_measured_u32_literal_through_existing_integer_carrier() {
        let src = r#"
            fn main() {
                let ticks: u32[ms] = 1_000u32;
                let _ = ticks;
                return;
            }
        "#;

        let ir = compile_program_to_ir(src).expect("measured u32 literal should lower");
        let main = ir.iter().find(|func| func.name == "main").expect("main fn");
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::LoadU32 { val, .. } if *val == 1000)));
    }

    #[test]
    fn lower_record_field_access_to_record_get_slot() {
        let src = r#"
            record DecisionContext {
                camera: quad,
                quality: f64,
            }

            fn main() {
                let ctx: DecisionContext = DecisionContext { quality: 0.75, camera: T };
                let seen: quad = ctx.camera;
                return;
            }
        "#;

        let ir = compile_program_to_ir(src).expect("record field access should lower");
        let main = ir.iter().find(|func| func.name == "main").expect("main fn");
        assert!(main.instrs.iter().any(|instr| matches!(
            instr,
            IrInstr::RecordGet { record_name, index, .. }
                if record_name == "DecisionContext" && *index == 0
        )));
    }

    #[test]
    fn lower_record_copy_with_to_record_get_and_make_record_ir() {
        let src = r#"
            record DecisionContext {
                camera: quad,
                quality: f64,
            }

            fn main() {
                let ctx: DecisionContext = DecisionContext { quality: 0.75, camera: T };
                let patched: DecisionContext = ctx with { quality: 1.0 };
                assert(patched.camera == T);
                return;
            }
        "#;

        let ir = compile_program_to_ir(src).expect("record copy-with should lower");
        let main = ir.iter().find(|func| func.name == "main").expect("main fn");
        assert!(main.instrs.iter().any(|instr| matches!(
            instr,
            IrInstr::RecordGet { record_name, index, .. }
                if record_name == "DecisionContext" && *index == 0
        )));
        assert!(main.instrs.iter().any(|instr| matches!(
            instr,
            IrInstr::MakeRecord { name, items, .. }
                if name == "DecisionContext" && items.len() == 2
        )));
        assert!(main.instrs.iter().any(|instr| matches!(
            instr,
            IrInstr::StoreVar { name, .. } if name.ends_with("_patched")
        )));
    }

    #[test]
    fn lower_record_punning_shorthand_via_existing_record_paths() {
        let src = r#"
            record DecisionContext {
                camera: quad,
                quality: f64,
            }

            fn main() {
                let camera: quad = T;
                let quality: f64 = 0.75;
                let ctx: DecisionContext = DecisionContext { camera, quality };
                let patched: DecisionContext = ctx with { quality };
                assert(patched.camera == T);
                assert(patched.quality == 0.75);
                return;
            }
        "#;

        let ir = compile_program_to_ir(src).expect("record punning shorthand should lower");
        let main = ir.iter().find(|func| func.name == "main").expect("main fn");
        assert!(main.instrs.iter().any(|instr| matches!(
            instr,
            IrInstr::MakeRecord { name, items, .. }
                if name == "DecisionContext" && items.len() == 2
        )));
        assert!(main.instrs.iter().any(|instr| matches!(
            instr,
            IrInstr::RecordGet { record_name, .. }
                if record_name == "DecisionContext"
        )));
    }

    #[test]
    fn lower_record_destructuring_bind_to_record_get_ir() {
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

        let ir = compile_program_to_ir(src).expect("record destructuring bind should lower");
        let main = ir.iter().find(|func| func.name == "main").expect("main fn");
        assert!(main.instrs.iter().any(|instr| matches!(
            instr,
            IrInstr::RecordGet { record_name, index, .. }
                if record_name == "DecisionContext" && *index == 0
        )));
        assert!(main.instrs.iter().any(|instr| matches!(
            instr,
            IrInstr::StoreVar { name, .. } if name.ends_with("_seen_camera")
        )));
    }

    #[test]
    fn lower_record_borrow_capture_records_borrow_path_event() {
        let src = r#"
            record DecisionContext {
                camera: quad,
                quality: f64,
            }

            fn main() {
                let ctx: DecisionContext = DecisionContext { camera: T, quality: 0.75 };
                let DecisionContext { camera: ref seen_camera, quality: _ } = ctx;
                return;
            }
        "#;

        let (program, main) = lower_single_function_with_program(src, "main");
        let camera_field = program.records[0].fields[0].name;
        assert_borrow_event_shapes(
            &main,
            &[AccessPath::new(lowered_local_key_for(&main, "ctx")).field(camera_field)],
        );
        assert_borrow_activation_sites_match_store_vars(&main);
    }

    #[test]
    fn lower_record_copy_with_emits_field_write_events() {
        let src = r#"
            record DecisionContext {
                camera: quad,
                quality: f64,
            }

            fn main() {
                let ctx: DecisionContext = DecisionContext { quality: 0.75, camera: T };
                let patched: DecisionContext = ctx with { quality: 1.0 };
                assert(patched.camera == T);
                return;
            }
        "#;

        let (program, main) = lower_single_function_with_program(src, "main");
        let quality_field = program.records[0].fields[1].name;
        // #1891 Checkpoint W2A: producer C mints one fresh `WriteSiteId` for
        // this RecordUpdate, attached to its own `Write` event(s) and to its
        // exact `MakeRecord` (verified separately below).
        assert_eq!(
            main.ownership_events,
            vec![OwnershipPathEvent {
                kind: OwnershipPathEventKind::Write,
                activation_site: None,
                path: AccessPath::new(lowered_local_key_for(&main, "ctx")).field(quality_field),
                write_site: Some(WriteSiteId(0)),
            }]
        );
        assert!(
            main.instrs.iter().any(|i| matches!(
                i,
                IrInstr::MakeRecord {
                    write_site: Some(WriteSiteId(0)),
                    ..
                }
            )),
            "the RecordUpdate's own MakeRecord must carry the same WriteSiteId \
             as its Write event: {:?}",
            main.instrs
        );
    }

    #[test]
    fn lower_record_borrow_capture_records_distinct_field_paths() {
        let src = r#"
            record DecisionContext {
                camera: quad,
                quality: f64,
            }

            fn main() {
                let ctx: DecisionContext = DecisionContext { camera: T, quality: 0.75 };
                let DecisionContext { camera: ref seen_camera, quality: ref seen_quality } = ctx;
                return;
            }
        "#;

        let (program, main) = lower_single_function_with_program(src, "main");
        let camera_field = program.records[0].fields[0].name;
        let quality_field = program.records[0].fields[1].name;
        assert_borrow_event_shapes(
            &main,
            &[
                AccessPath::new(lowered_local_key_for(&main, "ctx")).field(camera_field),
                AccessPath::new(lowered_local_key_for(&main, "ctx")).field(quality_field),
            ],
        );
        assert_borrow_activation_sites_match_store_vars(&main);
    }

    #[test]
    fn lower_record_copy_with_emits_distinct_field_write_events() {
        let src = r#"
            record DecisionContext {
                camera: quad,
                quality: f64,
            }

            fn main() {
                let ctx: DecisionContext = DecisionContext { camera: T, quality: 0.75 };
                let patched: DecisionContext = ctx with { quality: 1.0, camera: T };
                assert(patched.camera == T);
                return;
            }
        "#;

        let (program, main) = lower_single_function_with_program(src, "main");
        let camera_field = program.records[0].fields[0].name;
        let quality_field = program.records[0].fields[1].name;
        // #1891 Checkpoint W2A: N Write events for ONE RecordUpdate share
        // exactly ONE WriteSiteId - the normative cardinality for producer
        // C (never "duplicate anchor forbidden", which is a Borrow-only
        // rule).
        assert_eq!(
            main.ownership_events,
            vec![
                OwnershipPathEvent {
                    kind: OwnershipPathEventKind::Write,
                    activation_site: None,
                    path: AccessPath::new(lowered_local_key_for(&main, "ctx")).field(quality_field),
                    write_site: Some(WriteSiteId(0)),
                },
                OwnershipPathEvent {
                    kind: OwnershipPathEventKind::Write,
                    activation_site: None,
                    path: AccessPath::new(lowered_local_key_for(&main, "ctx")).field(camera_field),
                    write_site: Some(WriteSiteId(0)),
                },
            ]
        );
        assert!(
            main.instrs.iter().any(|i| matches!(
                i,
                IrInstr::MakeRecord {
                    write_site: Some(WriteSiteId(0)),
                    ..
                }
            )),
            "both Write events must share the same MakeRecord's WriteSiteId: {:?}",
            main.instrs
        );
    }

    // #1891 Checkpoint W2A required tests (item 12). `lower_tuple_assignment_records_write_path_events`
    // above already covers "AssignTuple with two bindings -> two distinct
    // sites"; `lower_record_copy_with_emits_field_write_events` and
    // `lower_record_copy_with_emits_distinct_field_write_events` above
    // already cover "RecordUpdate one/multiple fields -> one MakeRecord,
    // same site". The remaining required cases follow.

    fn write_site_of_store_var(main: &IrFunction, source_name: &str) -> WriteSiteId {
        main.instrs
            .iter()
            .find_map(|i| match i {
                IrInstr::StoreVar {
                    name,
                    write_site: Some(w),
                    ..
                } if is_lowered_local_key_for(name, source_name) => Some(*w),
                _ => None,
            })
            .unwrap_or_else(|| {
                panic!("expected a write-site-annotated StoreVar for '{source_name}'")
            })
    }

    #[test]
    fn w2a_plain_assign_write_site_matches_exact_store_var() {
        let src = r#"
            fn main() {
                let mut x: i32 = 1;
                x = 2;
                return;
            }
        "#;
        let (_, main) = lower_single_function_with_program(src, "main");
        let store_site = write_site_of_store_var(&main, "x");
        assert_eq!(
            main.ownership_events,
            vec![OwnershipPathEvent {
                kind: OwnershipPathEventKind::Write,
                activation_site: None,
                path: AccessPath::new(lowered_local_key_for(&main, "x")),
                write_site: Some(store_site),
            }],
            "the Write event must carry the exact same WriteSiteId as the \
             assignment's own StoreVar, not merely a matching root"
        );
    }

    #[test]
    fn w2a_repeated_assign_to_same_root_gets_distinct_write_sites() {
        let src = r#"
            fn main() {
                let mut x: i32 = 0;
                x = 1;
                x = 2;
                x = 3;
                return;
            }
        "#;
        let (_, main) = lower_single_function_with_program(src, "main");
        let sites: Vec<WriteSiteId> = main
            .instrs
            .iter()
            .filter_map(|i| match i {
                IrInstr::StoreVar {
                    name,
                    write_site: Some(w),
                    ..
                } if is_lowered_local_key_for(name, "x") => Some(*w),
                _ => None,
            })
            .collect();
        assert_eq!(
            sites.len(),
            3,
            "expected one write-annotated StoreVar per assignment"
        );
        let unique: BTreeSet<WriteSiteId> = sites.iter().copied().collect();
        assert_eq!(
            unique.len(),
            3,
            "binding identity is not execution-site identity - each of the three \
             assignments to `x` must get its own distinct WriteSiteId: {sites:?}"
        );
    }

    #[test]
    fn w2a_shadowed_bindings_get_distinct_write_sites() {
        let src = r#"
            fn main() {
                let mut x: i32 = 1;
                x = 9;
                if true {
                    let mut x: i32 = 2;
                    x = 8;
                }
                return;
            }
        "#;
        let (_, main) = lower_single_function_with_program(src, "main");
        let sites: Vec<WriteSiteId> = main
            .instrs
            .iter()
            .filter_map(|i| match i {
                IrInstr::StoreVar {
                    write_site: Some(w),
                    ..
                } => Some(*w),
                _ => None,
            })
            .collect();
        assert_eq!(sites.len(), 2, "one assignment per shadowed scope");
        assert_ne!(
            sites[0], sites[1],
            "shadowed same-spelling bindings' own reassignments must not share a \
             WriteSiteId: {sites:?}"
        );
    }

    #[test]
    fn w2a_record_update_every_field_overridden_still_one_site() {
        let src = r#"
            record R { a: i32, b: i32 }
            fn main() {
                let base: R = R { a: 1, b: 2 };
                let fresh: R = base with { a: 9, b: 8 };
                let _ = fresh;
                return;
            }
        "#;
        let (_, main) = lower_single_function_with_program(src, "main");
        let write_events: Vec<_> = main
            .ownership_events
            .iter()
            .filter(|e| e.kind == OwnershipPathEventKind::Write)
            .collect();
        assert_eq!(write_events.len(), 2, "one event per overridden field");
        let site = write_events[0].write_site.expect("write site");
        assert!(
            write_events.iter().all(|e| e.write_site == Some(site)),
            "every field's Write event must share the one MakeRecord's site: {write_events:?}"
        );
        assert_eq!(
            main.instrs
                .iter()
                .filter(
                    |i| matches!(i, IrInstr::MakeRecord { write_site: Some(w), .. } if *w == site)
                )
                .count(),
            1,
            "still exactly one MakeRecord carrying that site, even with every field overridden"
        );
    }

    #[test]
    fn w2a_nested_record_update_each_occurrence_has_distinct_site() {
        let src = r#"
            record R { a: i32, b: i32 }
            fn main() {
                let base: R = R { a: 1, b: 2 };
                let inner: R = R { a: 5, b: 6 };
                let fresh: R = base with { a: (inner with { b: 9 }).a };
                let _ = fresh;
                return;
            }
        "#;
        let (_, main) = lower_single_function_with_program(src, "main");
        let sites: Vec<WriteSiteId> = main
            .ownership_events
            .iter()
            .filter_map(|e| {
                if e.kind == OwnershipPathEventKind::Write {
                    e.write_site
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(
            sites.len(),
            2,
            "one write event per update (outer, nested inner)"
        );
        assert_ne!(
            sites[0], sites[1],
            "the outer and the nested inner RecordUpdate must not share a site: {sites:?}"
        );
        let make_record_sites: BTreeSet<WriteSiteId> = main
            .instrs
            .iter()
            .filter_map(|i| match i {
                IrInstr::MakeRecord {
                    write_site: Some(w),
                    ..
                } => Some(*w),
                _ => None,
            })
            .collect();
        assert_eq!(
            make_record_sites,
            sites.iter().copied().collect::<BTreeSet<_>>(),
            "each event's site must resolve to its own distinct MakeRecord"
        );
    }

    #[test]
    fn w2a_record_update_in_branch_one_static_site_per_branch() {
        let src = r#"
            record R { a: i32, b: i32 }
            fn main() {
                let base: R = R { a: 1, b: 2 };
                let cond: bool = true;
                let fresh: R = if cond {
                    base with { a: 9 }
                } else {
                    base with { b: 8 }
                };
                let _ = fresh;
                return;
            }
        "#;
        let (_, main) = lower_single_function_with_program(src, "main");
        let sites: Vec<WriteSiteId> = main
            .ownership_events
            .iter()
            .filter_map(|e| {
                if e.kind == OwnershipPathEventKind::Write {
                    e.write_site
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(
            sites.len(),
            2,
            "one static write event per branch's own update"
        );
        assert_ne!(
            sites[0], sites[1],
            "each branch's own update keeps its own site: {sites:?}"
        );
    }

    #[test]
    fn w2a_record_update_in_loop_one_static_site_not_one_per_iteration() {
        let src = r#"
            record R { a: i32, b: i32 }
            fn main() {
                let base: R = R { a: 1, b: 2 };
                let mut i: i32 = 0;
                let mut last: R = base;
                while i < 3 {
                    last = base with { a: i };
                    i = i + 1;
                }
                let _ = last;
                return;
            }
        "#;
        let (_, main) = lower_single_function_with_program(src, "main");
        // Exactly one RecordUpdate Write event exists STATICALLY (the loop
        // body's own `base with { a: i }` is one IR-level occurrence,
        // regardless of how many times it executes at runtime) - identified
        // here by its Field-component path, to isolate it from `last`'s and
        // `i`'s own whole-value producer-B write events in this same
        // function.
        let record_update_events: Vec<_> = main
            .ownership_events
            .iter()
            .filter(|e| {
                e.kind == OwnershipPathEventKind::Write
                    && e.path
                        .components
                        .iter()
                        .any(|c| matches!(c, PathComponent::Field(_)))
            })
            .collect();
        assert_eq!(
            record_update_events.len(),
            1,
            "one static Write event for the loop body's update"
        );
        let site = record_update_events[0].write_site.expect("write site");
        assert_eq!(
            main.instrs
                .iter()
                .filter(
                    |i| matches!(i, IrInstr::MakeRecord { write_site: Some(w), .. } if *w == site)
                )
                .count(),
            1,
            "one static MakeRecord, not one per runtime loop iteration"
        );
    }

    #[test]
    fn w2a_record_update_as_call_argument_direct_correspondence() {
        let src = r#"
            record R { a: i32, b: i32 }
            fn sink(x: R) -> i32 = x.a;
            fn main() {
                let base: R = R { a: 1, b: 2 };
                let out: i32 = sink(base with { a: 9 });
                let _ = out;
                return;
            }
        "#;
        let (_, main) = lower_single_function_with_program(src, "main");
        let write_events: Vec<_> = main
            .ownership_events
            .iter()
            .filter(|e| e.kind == OwnershipPathEventKind::Write)
            .collect();
        assert_eq!(write_events.len(), 1);
        let site = write_events[0].write_site.expect("write site");
        assert_eq!(
            main.instrs
                .iter()
                .filter(
                    |i| matches!(i, IrInstr::MakeRecord { write_site: Some(w), .. } if *w == site)
                )
                .count(),
            1,
            "a RecordUpdate used directly as a call argument still gets its own \
             exact MakeRecord correspondence"
        );
    }

    #[test]
    fn w2a_record_update_site_belongs_to_make_record_not_destination_store_var() {
        // Fresh-binding case: `fresh` is a brand-new introduction, so its own
        // StoreVar carries no write_site at all (it is not a write-effect
        // site by producer A/B's own rules - introductions never are).
        let fresh_src = r#"
            record R { a: i32, b: i32 }
            fn main() {
                let base: R = R { a: 1, b: 2 };
                let fresh: R = base with { a: 9 };
                let _ = fresh;
                return;
            }
        "#;
        let (_, fresh_main) = lower_single_function_with_program(fresh_src, "main");
        assert!(
            !fresh_main.instrs.iter().any(
                |i| matches!(i, IrInstr::StoreVar { name, write_site: Some(_), .. } if is_lowered_local_key_for(name, "fresh"))
            ),
            "the destination binding's own StoreVar must never carry the \
             RecordUpdate's write_site - only its MakeRecord may"
        );

        // Reassignment case: `fresh` already exists, so `fresh = base with
        // {..}` is producer B's own reassignment (its own, separate
        // WriteSiteId) *and* producer C's RecordUpdate (a second, distinct
        // WriteSiteId on the MakeRecord) - two different sites for two
        // different effects at the same statement, never conflated.
        let reassign_src = r#"
            record R { a: i32, b: i32 }
            fn main() {
                let base: R = R { a: 1, b: 2 };
                let mut fresh: R = base;
                fresh = base with { a: 9 };
                let _ = fresh;
                return;
            }
        "#;
        let (_, reassign_main) = lower_single_function_with_program(reassign_src, "main");
        let store_var_site = write_site_of_store_var(&reassign_main, "fresh");
        let make_record_site = reassign_main
            .instrs
            .iter()
            .find_map(|i| match i {
                IrInstr::MakeRecord {
                    write_site: Some(w),
                    ..
                } => Some(*w),
                _ => None,
            })
            .expect("MakeRecord write site");
        assert_ne!(
            store_var_site, make_record_site,
            "the reassignment's own StoreVar site and the RecordUpdate's own \
             MakeRecord site must remain two distinct WriteSiteIds, never merged \
             into one just because they occur in the same statement"
        );
    }

    // #1891 Checkpoint W2C: WriteSiteId -> real emitted ExecutableAnchor.
    // Every test below decodes a REAL, fully emitted artifact (never the IR
    // vector index or a predicted size) via `opcode_byte_at_anchor`, mirroring
    // the #1726 Checkpoint D1 proof technique exactly for the Write side.

    // Item 8.A: plain assignment resolves to the real StoreVar opcode byte.
    #[test]
    fn ssf08_1891_checkpoint_w2c_plain_assign_write_site_resolves_to_real_store_var_opcode() {
        let src = r#"
            fn main() {
                let mut x: i32 = 0;
                x = 5;
                return;
            }
        "#;
        let ir = compile_program_to_ir_with_options(src, CompileProfile::RustLike, OptLevel::O0)
            .expect("compiles");
        let main = ir.iter().find(|f| f.name == "main").expect("main");
        let (_, _, _, resolved_write) =
            emit_semcode_function(main, false, false, 19).expect("emit resolves write anchors");
        assert_eq!(resolved_write.len(), 1);
        let anchor = match resolved_write[0] {
            WriteExecutionResolved::StoreVarSite(anchor) => anchor,
            other => panic!("expected StoreVarSite, got {other:?}"),
        };
        let bytes = emit_ir_to_semcode(&ir, false).expect("emit full artifact");
        let (_, decoded) = crate::semcode_decode::decode_semcode_envelope(&bytes).expect("decode");
        let decoded_main = decoded.iter().find(|f| f.name == "main").expect("main");
        assert_eq!(
            opcode_byte_at_anchor(decoded_main, anchor),
            Opcode::StoreVar.byte(),
            "WriteSiteId's ExecutableAnchor must point at the real, decoded StoreVar opcode byte"
        );
    }

    // Item 8.B: three reassignments to the same root resolve to three
    // distinct, real StoreVar opcode-byte positions.
    #[test]
    fn ssf08_1891_checkpoint_w2c_repeated_assignment_resolves_to_distinct_real_anchors() {
        let src = r#"
            fn main() {
                let mut x: i32 = 0;
                x = 1;
                x = 2;
                x = 3;
                return;
            }
        "#;
        let ir = compile_program_to_ir_with_options(src, CompileProfile::RustLike, OptLevel::O0)
            .expect("compiles");
        let main = ir.iter().find(|f| f.name == "main").expect("main");
        let (_, _, _, resolved_write) =
            emit_semcode_function(main, false, false, 19).expect("emit resolves write anchors");
        assert_eq!(resolved_write.len(), 3);
        let anchors: Vec<ExecutableAnchor> = resolved_write
            .iter()
            .map(|r| match r {
                WriteExecutionResolved::StoreVarSite(anchor) => *anchor,
                other => panic!("expected StoreVarSite, got {other:?}"),
            })
            .collect();
        let unique: BTreeSet<_> = anchors.iter().collect();
        assert_eq!(
            unique.len(),
            3,
            "three distinct reassignments must resolve to three distinct byte-PCs: {anchors:?}"
        );
        let bytes = emit_ir_to_semcode(&ir, false).expect("emit full artifact");
        let (_, decoded) = crate::semcode_decode::decode_semcode_envelope(&bytes).expect("decode");
        let decoded_main = decoded.iter().find(|f| f.name == "main").expect("main");
        for anchor in &anchors {
            assert_eq!(
                opcode_byte_at_anchor(decoded_main, *anchor),
                Opcode::StoreVar.byte()
            );
        }
    }

    // Item 8.C: tuple-destructuring assignment's two write sites resolve to
    // the two corresponding real StoreVar opcode-byte positions.
    #[test]
    fn ssf08_1891_checkpoint_w2c_tuple_assignment_resolves_to_real_store_var_anchors() {
        let src = r#"
            fn pair() -> (i32, bool) = (1, true);

            fn main() {
                let mut count: i32 = 0;
                let mut ready: bool = false;
                (count, ready) = pair();
                return;
            }
        "#;
        let ir = compile_program_to_ir_with_options(src, CompileProfile::RustLike, OptLevel::O0)
            .expect("compiles");
        let main = ir.iter().find(|f| f.name == "main").expect("main");
        let (_, _, _, resolved_write) =
            emit_semcode_function(main, false, false, 19).expect("emit resolves write anchors");
        assert_eq!(resolved_write.len(), 2);
        let bytes = emit_ir_to_semcode(&ir, false).expect("emit full artifact");
        let (_, decoded) = crate::semcode_decode::decode_semcode_envelope(&bytes).expect("decode");
        let decoded_main = decoded.iter().find(|f| f.name == "main").expect("main");
        let anchors: Vec<ExecutableAnchor> = resolved_write
            .iter()
            .map(|r| match r {
                WriteExecutionResolved::StoreVarSite(anchor) => *anchor,
                other => panic!("expected StoreVarSite, got {other:?}"),
            })
            .collect();
        assert_ne!(anchors[0], anchors[1]);
        for anchor in &anchors {
            assert_eq!(
                opcode_byte_at_anchor(decoded_main, *anchor),
                Opcode::StoreVar.byte()
            );
        }
    }

    // Item 8.D: a single-field RecordUpdate's site resolves to the real
    // MakeRecord opcode byte, not the destination binding's StoreVar.
    #[test]
    fn ssf08_1891_checkpoint_w2c_single_field_record_update_resolves_to_real_make_record_opcode() {
        let src = r#"
            record R { a: i32, b: i32 }
            fn main() {
                let base: R = R { a: 1, b: 2 };
                let fresh: R = base with { a: 9 };
                let _ = fresh;
                return;
            }
        "#;
        let ir = compile_program_to_ir_with_options(src, CompileProfile::RustLike, OptLevel::O0)
            .expect("compiles");
        let main = ir.iter().find(|f| f.name == "main").expect("main");
        let (_, _, _, resolved_write) =
            emit_semcode_function(main, false, false, 19).expect("emit resolves write anchors");
        assert_eq!(resolved_write.len(), 1);
        let anchor = match resolved_write[0] {
            WriteExecutionResolved::MakeRecordSite(anchor) => anchor,
            other => panic!("expected MakeRecordSite, got {other:?}"),
        };
        let bytes = emit_ir_to_semcode(&ir, false).expect("emit full artifact");
        let (_, decoded) = crate::semcode_decode::decode_semcode_envelope(&bytes).expect("decode");
        let decoded_main = decoded.iter().find(|f| f.name == "main").expect("main");
        assert_eq!(
            opcode_byte_at_anchor(decoded_main, anchor),
            Opcode::MakeRecord.byte(),
            "the RecordUpdate's WriteSiteId must point at the real MakeRecord opcode byte, \
             never at `fresh`'s own destination StoreVar"
        );
    }

    // Item 8.E: a multi-field RecordUpdate's N=2 Write events share exactly
    // one WriteSiteId, which resolves to exactly one real MakeRecord opcode
    // byte - never one anchor minted per event.
    #[test]
    fn ssf08_1891_checkpoint_w2c_multi_field_record_update_events_share_one_real_anchor() {
        let src = r#"
            record R { a: i32, b: i32 }
            fn main() {
                let base: R = R { a: 1, b: 2 };
                let fresh: R = base with { a: 9, b: 8 };
                let _ = fresh;
                return;
            }
        "#;
        let ir = compile_program_to_ir_with_options(src, CompileProfile::RustLike, OptLevel::O0)
            .expect("compiles");
        let main = ir.iter().find(|f| f.name == "main").expect("main");
        let (_, _, _, resolved_write) =
            emit_semcode_function(main, false, false, 19).expect("emit resolves write anchors");
        assert_eq!(
            resolved_write.len(),
            2,
            "two overridden fields, two Write events"
        );
        assert_eq!(
            resolved_write[0], resolved_write[1],
            "both events sharing the RecordUpdate's site must resolve to the identical anchor"
        );
        let anchor = match resolved_write[0] {
            WriteExecutionResolved::MakeRecordSite(anchor) => anchor,
            other => panic!("expected MakeRecordSite, got {other:?}"),
        };
        let bytes = emit_ir_to_semcode(&ir, false).expect("emit full artifact");
        let (_, decoded) = crate::semcode_decode::decode_semcode_envelope(&bytes).expect("decode");
        let decoded_main = decoded.iter().find(|f| f.name == "main").expect("main");
        assert_eq!(
            opcode_byte_at_anchor(decoded_main, anchor),
            Opcode::MakeRecord.byte()
        );
    }

    // Item 8.F: nested RecordUpdates (outer and inner) resolve to two
    // distinct real MakeRecord opcode-byte positions - one per actual
    // MakeRecord instruction, never conflated because both are "a
    // RecordUpdate".
    #[test]
    fn ssf08_1891_checkpoint_w2c_nested_record_updates_resolve_to_distinct_real_anchors() {
        let src = r#"
            record R { a: i32, b: i32 }
            fn main() {
                let base: R = R { a: 1, b: 2 };
                let inner: R = R { a: 5, b: 6 };
                let fresh: R = base with { a: (inner with { b: 9 }).a };
                let _ = fresh;
                return;
            }
        "#;
        let ir = compile_program_to_ir_with_options(src, CompileProfile::RustLike, OptLevel::O0)
            .expect("compiles");
        let main = ir.iter().find(|f| f.name == "main").expect("main");
        let (_, _, _, resolved_write) =
            emit_semcode_function(main, false, false, 19).expect("emit resolves write anchors");
        assert_eq!(
            resolved_write.len(),
            2,
            "one Write event per RecordUpdate occurrence"
        );
        let anchors: Vec<ExecutableAnchor> = resolved_write
            .iter()
            .map(|r| match r {
                WriteExecutionResolved::MakeRecordSite(anchor) => *anchor,
                other => panic!("expected MakeRecordSite, got {other:?}"),
            })
            .collect();
        assert_ne!(
            anchors[0], anchors[1],
            "the outer and nested inner RecordUpdate must resolve to distinct real MakeRecord anchors: {anchors:?}"
        );
        let bytes = emit_ir_to_semcode(&ir, false).expect("emit full artifact");
        let (_, decoded) = crate::semcode_decode::decode_semcode_envelope(&bytes).expect("decode");
        let decoded_main = decoded.iter().find(|f| f.name == "main").expect("main");
        for anchor in &anchors {
            assert_eq!(
                opcode_byte_at_anchor(decoded_main, *anchor),
                Opcode::MakeRecord.byte()
            );
        }
    }

    // Item 8.G: `fresh = base with { a: 9 };` carries two semantically
    // distinct write sites in one statement - the RecordUpdate's MakeRecord
    // and the reassignment's own StoreVar - which must resolve to two
    // distinct real anchors, never collapsed just because they share a
    // statement.
    #[test]
    fn ssf08_1891_checkpoint_w2c_record_update_reassignment_resolves_distinct_real_anchors() {
        let src = r#"
            record R { a: i32, b: i32 }
            fn main() {
                let base: R = R { a: 1, b: 2 };
                let mut fresh: R = base;
                fresh = base with { a: 9 };
                let _ = fresh;
                return;
            }
        "#;
        let ir = compile_program_to_ir_with_options(src, CompileProfile::RustLike, OptLevel::O0)
            .expect("compiles");
        let main = ir.iter().find(|f| f.name == "main").expect("main");
        let (_, _, _, resolved_write) =
            emit_semcode_function(main, false, false, 19).expect("emit resolves write anchors");
        assert_eq!(
            resolved_write.len(),
            2,
            "one Write(base.a) from the RecordUpdate, one Write(fresh) from the reassignment"
        );
        let make_record_anchor = resolved_write
            .iter()
            .find_map(|r| match r {
                WriteExecutionResolved::MakeRecordSite(a) => Some(*a),
                _ => None,
            })
            .expect("one MakeRecordSite resolution");
        let store_var_anchor = resolved_write
            .iter()
            .find_map(|r| match r {
                WriteExecutionResolved::StoreVarSite(a) => Some(*a),
                _ => None,
            })
            .expect("one StoreVarSite resolution");
        assert_ne!(
            make_record_anchor, store_var_anchor,
            "the RecordUpdate's MakeRecord anchor and the reassignment's own StoreVar anchor must remain distinct"
        );
        let bytes = emit_ir_to_semcode(&ir, false).expect("emit full artifact");
        let (_, decoded) = crate::semcode_decode::decode_semcode_envelope(&bytes).expect("decode");
        let decoded_main = decoded.iter().find(|f| f.name == "main").expect("main");
        assert_eq!(
            opcode_byte_at_anchor(decoded_main, make_record_anchor),
            Opcode::MakeRecord.byte()
        );
        assert_eq!(
            opcode_byte_at_anchor(decoded_main, store_var_anchor),
            Opcode::StoreVar.byte()
        );
    }

    // Item 8.H: two branch arms each assigning the same root resolve to two
    // independent, real, distinct static anchors - even though only one arm
    // ever executes at runtime, both are real emitted instructions at
    // resolution time.
    #[test]
    fn ssf08_1891_checkpoint_w2c_branch_arms_resolve_to_independent_real_anchors() {
        let src = r#"
            fn main() {
                let mut x: i32 = 0;
                let cond: bool = false;
                if cond {
                    x = 1;
                } else {
                    x = 2;
                }
                return;
            }
        "#;
        let ir = compile_program_to_ir_with_options(src, CompileProfile::RustLike, OptLevel::O0)
            .expect("compiles");
        let main = ir.iter().find(|f| f.name == "main").expect("main");
        let (_, _, _, resolved_write) =
            emit_semcode_function(main, false, false, 19).expect("emit resolves write anchors");
        assert_eq!(resolved_write.len(), 2);
        let anchors: Vec<ExecutableAnchor> = resolved_write
            .iter()
            .map(|r| match r {
                WriteExecutionResolved::StoreVarSite(anchor) => *anchor,
                other => panic!("expected StoreVarSite, got {other:?}"),
            })
            .collect();
        assert_ne!(
            anchors[0], anchors[1],
            "each branch's own static write site must remain a distinct real anchor: {anchors:?}"
        );
        let bytes = emit_ir_to_semcode(&ir, false).expect("emit full artifact");
        let (_, decoded) = crate::semcode_decode::decode_semcode_envelope(&bytes).expect("decode");
        let decoded_main = decoded.iter().find(|f| f.name == "main").expect("main");
        for anchor in &anchors {
            assert_eq!(
                opcode_byte_at_anchor(decoded_main, *anchor),
                Opcode::StoreVar.byte()
            );
        }
    }

    // Item 8.I: a loop body's single static write site resolves to exactly
    // one real byte-PC anchor - runtime repetition is irrelevant, since
    // resolution happens once, statically, over the emitted instruction
    // stream, never per dynamic visit.
    #[test]
    fn ssf08_1891_checkpoint_w2c_loop_body_write_site_resolves_to_one_real_anchor() {
        let src = r#"
            fn main() {
                let mut x: i32 = 0;
                loop {
                    x = 1;
                    break;
                }
                return;
            }
        "#;
        let ir = compile_program_to_ir_with_options(src, CompileProfile::RustLike, OptLevel::O0)
            .expect("compiles");
        let main = ir.iter().find(|f| f.name == "main").expect("main");
        let (_, _, _, resolved_write) =
            emit_semcode_function(main, false, false, 19).expect("emit resolves write anchors");
        assert_eq!(resolved_write.len(), 1);
        let anchor = match resolved_write[0] {
            WriteExecutionResolved::StoreVarSite(anchor) => anchor,
            other => panic!("expected StoreVarSite, got {other:?}"),
        };
        let bytes = emit_ir_to_semcode(&ir, false).expect("emit full artifact");
        let (_, decoded) = crate::semcode_decode::decode_semcode_envelope(&bytes).expect("decode");
        let decoded_main = decoded.iter().find(|f| f.name == "main").expect("main");
        assert_eq!(
            opcode_byte_at_anchor(decoded_main, anchor),
            Opcode::StoreVar.byte()
        );
    }

    // Item 8.J: a synthetic StoreVar carrying BOTH an ActivationSiteId and a
    // WriteSiteId resolves both identities to the identical real PC, without
    // either domain conflating or constraining the other (item 6).
    #[test]
    fn ssf08_1891_checkpoint_w2c_dual_role_store_var_resolves_both_ids_to_the_same_real_anchor() {
        let mut main = IrFunction {
            name: "main".to_string(),
            instrs: vec![
                IrInstr::LoadI32 { dst: 0, val: 7 },
                IrInstr::StoreVar {
                    name: "__sm_local_1_x".to_string(),
                    src: 0,
                    activation_site: Some(ActivationSiteId(0)),
                    write_site: Some(WriteSiteId(0)),
                },
                IrInstr::Ret { src: None },
            ],
            ownership_events: vec![
                OwnershipPathEvent {
                    kind: OwnershipPathEventKind::Borrow,
                    path: AccessPath::new("__sm_local_1_x".to_string()),
                    activation_site: Some(ActivationSiteId(0)),
                    write_site: None,
                },
                OwnershipPathEvent {
                    kind: OwnershipPathEventKind::Write,
                    path: AccessPath::new("__sm_local_1_x".to_string()),
                    activation_site: None,
                    write_site: Some(WriteSiteId(0)),
                },
            ],
            params: Vec::new(),
        };
        crate::passes::validate_activation_sites(&main).expect("valid fixture");
        crate::passes::validate_write_sites(&main).expect("valid fixture");
        let (_, _, resolved_borrow, resolved_write) =
            emit_semcode_function(&main, false, false, 19).expect("emit resolves both anchors");
        let borrow_anchor = match resolved_borrow[0] {
            BorrowActivationResolved::StoreVarSite(a) => a,
            other => panic!("expected StoreVarSite, got {other:?}"),
        };
        let write_anchor = match resolved_write[0] {
            WriteExecutionResolved::StoreVarSite(a) => a,
            other => panic!("expected StoreVarSite, got {other:?}"),
        };
        assert_eq!(
            borrow_anchor, write_anchor,
            "the same physical StoreVar must resolve both IDs to the identical PC"
        );
        // Silence the otherwise-unused `mut` now that this fixture is read-only.
        let _ = &mut main;
    }

    // #1891 Checkpoint W2D, item 14: proves the full round trip -
    // IR WriteSiteId -> resolved WriteExecutionResolved -> rev21 wire mode +
    // anchor -> sm-format's decoder -> an identical execution-site class,
    // anchor, and path - for both producer kinds (StoreVar and MakeRecord)
    // in one real emitted artifact.
    #[test]
    fn ssf08_1891_checkpoint_w2d_resolution_and_decoder_agree_on_class_anchor_and_path() {
        let src = r#"
            record R { a: i32, b: i32 }
            fn main() {
                let mut x: i32 = 0;
                x = 5;
                let base: R = R { a: 1, b: 2 };
                let fresh: R = base with { a: 9 };
                let _ = fresh;
                return;
            }
        "#;
        let ir = compile_program_to_ir_with_options(src, CompileProfile::RustLike, OptLevel::O0)
            .expect("compiles");
        let main = ir.iter().find(|f| f.name == "main").expect("main");
        let (_, _, _, resolved_write) =
            emit_semcode_function(main, false, false, 19).expect("emit resolves write anchors");
        assert_eq!(
            resolved_write.len(),
            2,
            "one StoreVar write, one MakeRecord write"
        );

        let bytes = emit_ir_to_semcode(&ir, false).expect("emit full artifact");
        let (_, decoded) = crate::semcode_decode::decode_semcode_envelope(&bytes).expect("decode");
        let decoded_main = decoded.iter().find(|f| f.name == "main").expect("main");
        assert_eq!(decoded_main.write_paths.len(), 2);

        for (resolved, decoded_path) in resolved_write.iter().zip(decoded_main.write_paths.iter()) {
            let (expected_decoded, expected_opcode) = match resolved {
                WriteExecutionResolved::StoreVarSite(anchor) => (
                    crate::semcode_decode::DecodedWriteExecution::StoreVarSite(anchor.0),
                    Opcode::StoreVar,
                ),
                WriteExecutionResolved::MakeRecordSite(anchor) => (
                    crate::semcode_decode::DecodedWriteExecution::MakeRecordSite(anchor.0),
                    Opcode::MakeRecord,
                ),
            };
            assert_eq!(
                decoded_path.write_execution,
                Some(expected_decoded),
                "the decoder must reproduce the exact same execution-site class and anchor \
                 the compiler resolved, for {decoded_path:?}"
            );
            let anchor = match resolved {
                WriteExecutionResolved::StoreVarSite(a)
                | WriteExecutionResolved::MakeRecordSite(a) => *a,
            };
            assert_eq!(
                opcode_byte_at_anchor(decoded_main, anchor),
                expected_opcode.byte(),
                "the decoded anchor must still point at the real opcode byte matching its class"
            );
        }
    }

    #[test]
    fn lower_sequence_index_borrow_records_sequence_index_static_path() {
        let src = r#"
            fn main() {
                let seq: Sequence((i32, i32)) = [(1, 2), (3, 4)];
                let (ref left, ref right): (i32, i32) = seq[0];
                return;
            }
        "#;

        let (_, main) = lower_single_function_with_program(src, "main");
        assert_borrow_event_shapes(
            &main,
            &[
                AccessPath::new(lowered_local_key_for(&main, "seq"))
                    .sequence_index_static(0)
                    .tuple_index(0),
                AccessPath::new(lowered_local_key_for(&main, "seq"))
                    .sequence_index_static(0)
                    .tuple_index(1),
            ],
        );
        assert_borrow_activation_sites_match_store_vars(&main);
    }

    #[test]
    fn lower_sequence_index_borrow_encodes_sequence_index_static_component() {
        let src = r#"
            fn main() {
                let seq: Sequence((i32, i32)) = [(1, 2), (3, 4)];
                let (ref left, ref right): (i32, i32) = seq[0];
                return;
            }
        "#;

        let bytes = compile_program_to_semcode(src).expect("sequence semcode should emit");
        let (_, functions) = decode_semcode_envelope(&bytes).expect("decode sequence semcode");
        let main = functions
            .iter()
            .find(|func| func.name == "main")
            .expect("main fn");
        assert_eq!(main.borrowed_paths.len(), 2);
        let root_symbol_id = main.borrowed_paths[0].root_symbol_id;
        assert_eq!(main.borrowed_paths[1].root_symbol_id, root_symbol_id);
        assert_eq!(
            main.borrowed_paths[0].components,
            vec![
                DecodedAccessPathComponent::SequenceIndexStatic(0),
                DecodedAccessPathComponent::TupleIndex(0),
            ]
        );
        assert_eq!(
            main.borrowed_paths[1].components,
            vec![
                DecodedAccessPathComponent::SequenceIndexStatic(0),
                DecodedAccessPathComponent::TupleIndex(1),
            ]
        );
    }

    #[test]
    fn lower_sequence_indexes_emit_distinct_static_paths() {
        let src = r#"
            fn main() {
                let seq: Sequence((i32, i32)) = [(1, 2), (3, 4)];
                let (ref left0, ref right0): (i32, i32) = seq[0];
                let (ref left1, ref right1): (i32, i32) = seq[1];
                return;
            }
        "#;

        let (_, main) = lower_single_function_with_program(src, "main");
        assert_borrow_event_shapes(
            &main,
            &[
                AccessPath::new(lowered_local_key_for(&main, "seq"))
                    .sequence_index_static(0)
                    .tuple_index(0),
                AccessPath::new(lowered_local_key_for(&main, "seq"))
                    .sequence_index_static(0)
                    .tuple_index(1),
                AccessPath::new(lowered_local_key_for(&main, "seq"))
                    .sequence_index_static(1)
                    .tuple_index(0),
                AccessPath::new(lowered_local_key_for(&main, "seq"))
                    .sequence_index_static(1)
                    .tuple_index(1),
            ],
        );
        assert_borrow_activation_sites_match_store_vars(&main);
    }

    #[test]
    fn lower_record_let_else_to_record_get_and_early_return_ir() {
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

        let ir = compile_program_to_ir(src).expect("record let-else should lower");
        let main = ir.iter().find(|func| func.name == "main").expect("main fn");
        assert!(main.instrs.iter().any(|instr| matches!(
            instr,
            IrInstr::RecordGet { record_name, index, .. }
                if record_name == "DecisionContext" && (*index == 0 || *index == 1)
        )));
        assert!(main.instrs.iter().any(|instr| matches!(
            instr,
            IrInstr::LoadQ {
                val: QuadVal::T,
                ..
            }
        )));
        assert!(main.instrs.iter().any(|instr| matches!(
            instr,
            IrInstr::JmpIf { label, .. } if label.starts_with("let_else_record_")
        )));
        assert!(main.instrs.iter().any(|instr| matches!(
            instr,
            IrInstr::StoreVar { name, .. } if name.ends_with("_score")
        )));
    }

    #[test]
    fn lower_loop_expression_with_break_value_to_labels_and_result_slot() {
        let src = r#"
            fn main() {
                let total: f64 = loop {
                    if true {
                        break 1.0;
                    } else {
                        break 2.0;
                    }
                };
                return;
            }
        "#;

        let ir = compile_program_to_ir(src).expect("loop expression should lower");
        let main = &ir[0];
        assert!(main.instrs.iter().any(|instr| matches!(
            instr,
            IrInstr::Label { name } if name.starts_with("loop_expr_")
        )));
        assert!(main.instrs.iter().any(|instr| matches!(
            instr,
            IrInstr::StoreVar { name, .. } if name.starts_with("__loop_expr_")
        )));
        assert!(main.instrs.iter().any(|instr| matches!(
            instr,
            IrInstr::LoadVar { name, .. } if name.starts_with("__loop_expr_")
        )));
    }

    #[test]
    fn lower_while_statement_to_test_body_and_end_labels() {
        let src = r#"
            fn main() {
                let mut i: i32 = 0;
                while i < 3 {
                    i = i + 1;
                }
                return;
            }
        "#;

        let ir = compile_program_to_ir(src).expect("while statement should lower");
        let main = &ir[0];
        assert!(main.instrs.iter().any(|instr| matches!(
            instr,
            IrInstr::Label { name } if name.starts_with("while_") && name.ends_with("_test")
        )));
        assert!(main.instrs.iter().any(|instr| matches!(
            instr,
            IrInstr::Label { name } if name.starts_with("while_") && name.ends_with("_body")
        )));
        assert!(main.instrs.iter().any(|instr| matches!(
            instr,
            IrInstr::Label { name } if name.starts_with("while_") && name.ends_with("_end")
        )));
    }

    #[test]
    fn lower_statement_loop_with_continue_and_bare_break() {
        let src = r#"
            fn main() {
                let mut i: i32 = 0;
                loop {
                    i = i + 1;
                    if i < 3 {
                        continue;
                    }
                    break;
                }
                return;
            }
        "#;

        let ir = compile_program_to_ir(src).expect("statement loop should lower");
        let main = &ir[0];
        assert!(main.instrs.iter().any(|instr| matches!(
            instr,
            IrInstr::Label { name } if name.starts_with("loop_stmt_") && name.ends_with("_start")
        )));
        assert!(main.instrs.iter().any(|instr| matches!(
            instr,
            IrInstr::Label { name } if name.starts_with("loop_stmt_") && name.ends_with("_end")
        )));
    }

    #[test]
    fn lower_ufcs_method_call_to_ordinary_call_order() {
        let method_src = r#"
            fn scale(value: f64, factor: f64) -> f64 = value * factor;

            fn main() {
                let total: f64 = 2.0.scale(3.0);
                return;
            }
        "#;

        let plain_src = r#"
            fn scale(value: f64, factor: f64) -> f64 = value * factor;

            fn main() {
                let total: f64 = scale(2.0, 3.0);
                return;
            }
        "#;

        let method_ir = compile_program_to_ir(method_src).expect("UFCS method call should lower");
        let plain_ir = compile_program_to_ir(plain_src).expect("plain call should lower");
        let method_main = method_ir
            .iter()
            .find(|func| func.name == "main")
            .expect("main fn");
        let plain_main = plain_ir
            .iter()
            .find(|func| func.name == "main")
            .expect("main fn");
        assert_eq!(method_main.instrs, plain_main.instrs);
    }

    #[test]
    fn lowering_match_expression_rejects_branch_type_mismatch() {
        let src = r#"
            fn main() {
                let total: f64 = match T {
                    T => { 1.0 }
                    _ => { true }
                };
                return;
            }
        "#;

        let err = match compile_program_to_ir(src)
            .expect_err("mismatched match expression branches must reject")
        {
            CompilePipelineError::Frontend(err) => err,
            other => panic!("expected CompilePipelineError::Frontend, got {:?}", other),
        };
        assert!(err
            .message
            .contains("match expression branch type mismatch"));
    }

    #[test]
    fn opt_removes_unreachable_and_noop_jmp() {
        let mut ir = vec![IrFunction {
            name: "main".to_string(),
            instrs: vec![
                IrInstr::Label {
                    name: "entry".to_string(),
                },
                IrInstr::Jmp {
                    label: "l1".to_string(),
                },
                IrInstr::LoadBool { dst: 0, val: true },
                IrInstr::Label {
                    name: "l1".to_string(),
                },
                IrInstr::Ret { src: None },
            ],
            ownership_events: Vec::new(),
            params: Vec::new(),
        }];
        let report = run_default_opt_passes(&mut ir).expect("valid fixture, no activation sites");
        assert!(report.changed);
        assert!(matches!(ir[0].instrs[0], IrInstr::Label { .. }));
        assert!(ir[0]
            .instrs
            .iter()
            .all(|i| !matches!(i, IrInstr::LoadBool { dst: 0, val: true })));
    }

    #[test]
    fn opt_removes_redundant_consecutive_loads() {
        let mut ir = vec![IrFunction {
            name: "main".to_string(),
            instrs: vec![
                IrInstr::LoadI32 { dst: 1, val: 10 },
                IrInstr::LoadI32 { dst: 1, val: 11 },
                IrInstr::Ret { src: Some(1) },
            ],
            ownership_events: Vec::new(),
            params: Vec::new(),
        }];
        let report = run_default_opt_passes(&mut ir).expect("valid fixture, no activation sites");
        assert!(report.changed);
        let loads = ir[0]
            .instrs
            .iter()
            .filter(|i| matches!(i, IrInstr::LoadI32 { dst: 1, .. }))
            .count();
        assert_eq!(loads, 1);
        assert!(matches!(
            ir[0].instrs[0],
            IrInstr::LoadI32 { dst: 1, val: 11 }
        ));
    }

    #[test]
    fn opt_folds_bool_and_f64_constants() {
        let f = IrFunction {
            name: "main".to_string(),
            instrs: vec![
                IrInstr::LoadBool { dst: 0, val: true },
                IrInstr::LoadBool { dst: 1, val: false },
                IrInstr::BoolAnd {
                    dst: 2,
                    lhs: 0,
                    rhs: 1,
                },
                IrInstr::LoadF64 { dst: 3, val: 2.0 },
                IrInstr::LoadF64 { dst: 4, val: 3.0 },
                IrInstr::AddF64 {
                    dst: 5,
                    lhs: 3,
                    rhs: 4,
                },
                IrInstr::Ret { src: Some(5) },
            ],
            ownership_events: Vec::new(),
            params: Vec::new(),
        };
        let mut ir = vec![f];
        let report = crate::passes::run_default_opt_passes(&mut ir)
            .expect("valid fixture, no activation sites");
        assert!(report.changed);
        let f = &ir[0];
        assert!(f
            .instrs
            .iter()
            .any(|i| matches!(i, IrInstr::LoadBool { dst: 2, val: false })));
        assert!(f.instrs.iter().any(|i| matches!(
            i,
            IrInstr::LoadF64 { dst: 5, val } if (*val - 5.0).abs() < f64::EPSILON
        )));
    }

    #[test]
    fn qtruth_instructions_are_distinct_from_legacy_lattice_instructions() {
        assert_ne!(
            IrInstr::QTruthAnd {
                dst: 0,
                lhs: 1,
                rhs: 2,
            },
            IrInstr::QAnd {
                dst: 0,
                lhs: 1,
                rhs: 2,
            }
        );
        assert_ne!(
            IrInstr::QTruthOr {
                dst: 0,
                lhs: 1,
                rhs: 2,
            },
            IrInstr::QOr {
                dst: 0,
                lhs: 1,
                rhs: 2,
            }
        );
        assert_ne!(
            IrInstr::QTruthNot { dst: 0, src: 1 },
            IrInstr::QNot { dst: 0, src: 1 }
        );
        assert_ne!(
            IrInstr::QTruthImpl {
                dst: 0,
                lhs: 1,
                rhs: 2,
            },
            IrInstr::QImpl {
                dst: 0,
                lhs: 1,
                rhs: 2,
            }
        );
    }

    #[test]
    fn qtruth_and_legacy_instructions_encode_to_distinct_opcode_bytes() {
        fn encode(instr: IrInstr) -> Vec<u8> {
            let mut out = Vec::new();
            emit_instr(
                &instr,
                &HashMap::new(),
                &StringInterner::default(),
                &mut out,
            )
            .expect("instruction should encode");
            out
        }

        assert_eq!(
            encode(IrInstr::QTruthAnd {
                dst: 1,
                lhs: 2,
                rhs: 3,
            }),
            vec![Opcode::QTruthAnd.byte(), 1, 0, 2, 0, 3, 0]
        );
        assert_eq!(
            encode(IrInstr::QTruthOr {
                dst: 1,
                lhs: 2,
                rhs: 3,
            }),
            vec![Opcode::QTruthOr.byte(), 1, 0, 2, 0, 3, 0]
        );
        assert_eq!(
            encode(IrInstr::QTruthNot { dst: 1, src: 2 }),
            vec![Opcode::QTruthNot.byte(), 1, 0, 2, 0]
        );
        assert_eq!(
            encode(IrInstr::QTruthImpl {
                dst: 1,
                lhs: 2,
                rhs: 3,
            }),
            vec![Opcode::QTruthImpl.byte(), 1, 0, 2, 0, 3, 0]
        );

        assert_eq!(
            encode(IrInstr::QAnd {
                dst: 1,
                lhs: 2,
                rhs: 3,
            }),
            vec![Opcode::QAnd.byte(), 1, 0, 2, 0, 3, 0]
        );
        assert_eq!(
            encode(IrInstr::QOr {
                dst: 1,
                lhs: 2,
                rhs: 3,
            }),
            vec![Opcode::QOr.byte(), 1, 0, 2, 0, 3, 0]
        );
        assert_eq!(
            encode(IrInstr::QNot { dst: 1, src: 2 }),
            vec![Opcode::QNot.byte(), 1, 0, 2, 0]
        );
        assert_eq!(
            encode(IrInstr::QImpl {
                dst: 1,
                lhs: 2,
                rhs: 3,
            }),
            vec![Opcode::QImpl.byte(), 1, 0, 2, 0, 3, 0]
        );
    }

    #[test]
    fn qtruth_instructions_survive_semcode_envelope_emission() {
        fn assert_opcode_in_envelope(instr: IrInstr, expected_opcode: u8) {
            let semcode = emit_ir_to_semcode(
                &[IrFunction {
                    name: "main".to_string(),
                    instrs: vec![
                        IrInstr::LoadQ {
                            dst: 0,
                            val: QuadVal::N,
                        },
                        IrInstr::LoadQ {
                            dst: 1,
                            val: QuadVal::T,
                        },
                        instr,
                        IrInstr::Ret { src: Some(2) },
                    ],
                    ownership_events: Vec::new(),
                    params: Vec::new(),
                }],
                false,
            )
            .expect("QTruth IR should emit through the SemCode envelope");

            let (_, functions) =
                decode_semcode_envelope(&semcode).expect("SemCode envelope should decode");
            let main = functions
                .iter()
                .find(|function| function.name == "main")
                .expect("main function should be present");
            let instruction_stream = &main.code_slice[main.instr_start_offset..];
            assert_eq!(instruction_stream[8], expected_opcode);
        }

        assert_opcode_in_envelope(
            IrInstr::QTruthAnd {
                dst: 2,
                lhs: 0,
                rhs: 1,
            },
            Opcode::QTruthAnd.byte(),
        );
        assert_opcode_in_envelope(
            IrInstr::QTruthOr {
                dst: 2,
                lhs: 0,
                rhs: 1,
            },
            Opcode::QTruthOr.byte(),
        );
        assert_opcode_in_envelope(
            IrInstr::QTruthNot { dst: 2, src: 0 },
            Opcode::QTruthNot.byte(),
        );
        assert_opcode_in_envelope(
            IrInstr::QTruthImpl {
                dst: 2,
                lhs: 0,
                rhs: 1,
            },
            Opcode::QTruthImpl.byte(),
        );
    }

    #[test]
    fn qtruth_intrinsics_lower_to_explicit_ir_variants() {
        let src = r#"
            fn main() {
                let a: quad = qtruth_and(T, F);
                let b: quad = qtruth_or(T, F);
                let c: quad = qtruth_not(T);
                let d: quad = qtruth_impl(T, F);
                return;
            }
        "#;
        let ir = compile_program_to_ir(src).expect("QTruth intrinsics should lower");
        let main = ir
            .iter()
            .find(|function| function.name == "main")
            .expect("main function should be present");
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::QTruthAnd { .. })));
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::QTruthOr { .. })));
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::QTruthNot { .. })));
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::QTruthImpl { .. })));
    }

    #[test]
    fn legacy_quad_operators_keep_legacy_ir_variants() {
        let src = r#"
            fn main() {
                let a: quad = T && F;
                let b: quad = T || F;
                let c: quad = !T;
                let d: quad = T -> F;
                return;
            }
        "#;
        let ir = compile_program_to_ir(src).expect("legacy quad operators should lower");
        let main = ir
            .iter()
            .find(|function| function.name == "main")
            .expect("main function should be present");
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::QAnd { .. })));
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::QOr { .. })));
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::QNot { .. })));
        assert!(main
            .instrs
            .iter()
            .any(|instr| matches!(instr, IrInstr::QImpl { .. })));
        assert!(main.instrs.iter().all(|instr| {
            !matches!(
                instr,
                IrInstr::QTruthAnd { .. }
                    | IrInstr::QTruthOr { .. }
                    | IrInstr::QTruthNot { .. }
                    | IrInstr::QTruthImpl { .. }
            )
        }));
    }

    #[test]
    fn qtruth_intrinsics_reject_invalid_arguments_arity_and_named_args() {
        let non_quad = r#"
            fn main() {
                let x: quad = qtruth_and(true, T);
                return;
            }
        "#;
        assert!(compile_program_to_ir(non_quad).is_err());

        let wrong_arity = r#"
            fn main() {
                let x: quad = qtruth_not(T, F);
                return;
            }
        "#;
        assert!(compile_program_to_ir(wrong_arity).is_err());

        let named_args = r#"
            fn main() {
                let x: quad = qtruth_and(a: T, b: F);
                return;
            }
        "#;
        assert!(compile_program_to_ir(named_args).is_err());
    }

    // #1709 (FA-04-003): nested value/loop-expression lowering can erase
    // frozen ownership events. Each test below pins one previously-lost
    // event through its specific loss path (§10-13 of the governing spec),
    // asserting exact event *count* (not mere containment) to catch both
    // event loss and event duplication in the same assertion.

    #[test]
    fn ssf08_1709_nested_value_block_tuple_borrow_preserves_ownership_event() {
        // Baseline defect: `lower_value_block_expr`'s `LetTuple` arm passed
        // `&mut Vec::new()` to `bind_tuple_items` *and* hardcoded the
        // source `AccessPath` to `None` - so the Borrow event was both
        // unretained and never generated at this call site. Fixed: this
        // nested `let (ref .., ..)` inside a value-producing block derives
        // the same canonical path `lower_stmt`'s top-level twin derives,
        // and writes into the enclosing function's one retained sink.
        let src = r#"
            fn pair() -> (i32, i32) = (1, 2);

            fn main() {
                let source: (i32, i32) = pair();
                let total: i32 = {
                    let (ref a, b): (i32, i32) = source;
                    a
                };
                return;
            }
        "#;

        let (_, main) = lower_single_function_with_program(src, "main");
        assert_borrow_event_shapes(
            &main,
            &[AccessPath::new(lowered_local_key_for(&main, "source")).tuple_index(0)],
        );
        assert_borrow_activation_sites_match_store_vars(&main);
    }

    // No `ssf08_1709_nested_value_block_record_borrow_preserves_ownership_event`
    // test exists here. `sm-front::typecheck::infer_value_block_type`'s
    // statement whitelist for any value-producing block (closure bodies,
    // if/match arm bodies) is exactly `Const | Let | LetTuple | Discard |
    // Expr(_)` (confirmed by direct inspection) - `LetRecord` is not
    // admitted there at all, so `lower_value_block_expr`'s own `LetRecord`
    // arm (fixed alongside `LetTuple`'s for the same #1709 defect: real
    // `AccessPath` derivation instead of `None`, the real retained sink
    // instead of `&mut Vec::new()`) is currently unreachable through the
    // standard `parse -> typecheck -> lower` pipeline. This mirrors the
    // #1664 closure-capture-constness precedent: the repair is real and
    // architecturally required (the same producer/consumer pair the
    // admitted `LetTuple` case already proves correct), but no admitted
    // source can independently exercise it, and adding one would require
    // widening frontend syntax, which is explicitly out of #1709's scope.
    // The `LetTuple` regression above proves the shared mechanism.

    #[test]
    fn ssf08_1709_nested_value_block_record_update_write_event_preserved() {
        // Baseline defect: `lower_value_block_expr`'s `Stmt::Let` arm never
        // called `append_record_update_write_events_from_expr` at all (its
        // top-level `lower_stmt` twin calls it as the first line of every
        // relevant arm) - so a record-update write nested inside a value
        // block produced zero events regardless of the sink.
        let src = r#"
            record DecisionContext {
                camera: quad,
                quality: f64,
            }

            fn main() {
                let ctx: DecisionContext = DecisionContext { camera: T, quality: 0.75 };
                let total: f64 = {
                    let patched: DecisionContext = ctx with { quality: 1.0 };
                    patched.quality
                };
                return;
            }
        "#;
        // #1891 Checkpoint W2A: the event's own generation has since moved
        // into `lower_expr_with_expected`'s `Expr::RecordUpdate` arm itself
        // (co-located with its exact `MakeRecord`), so it now fires as an
        // unconditional consequence of lowering the value at all - the
        // #1709 bug class this test guards against (a block-processing arm
        // silently dropping the event) is structurally unreachable for this
        // producer today, not merely fixed at this one call site.

        let (program, main) = lower_single_function_with_program(src, "main");
        let quality_field = program.records[0].fields[1].name;
        assert_eq!(
            main.ownership_events,
            vec![OwnershipPathEvent {
                kind: OwnershipPathEventKind::Write,
                activation_site: None,
                path: AccessPath::new(lowered_local_key_for(&main, "ctx")).field(quality_field),
                write_site: Some(WriteSiteId(0)),
            }]
        );
    }

    #[test]
    fn ssf08_1709_loop_expr_fallback_preserves_ownership_event() {
        // Baseline defect: `lower_loop_expr_stmt`'s `_` fallback arm built a
        // temporary `LoweringCtx` with `ownership_events: Vec::new()`,
        // delegated to `lower_stmt`, and copied back every piece of state
        // except `ownership_events` - so a `LetTuple` reaching this
        // fallback (it is not one of the `If`/`Match` special-cased forms)
        // emitted a real Borrow event into a channel that was then
        // silently dropped when the temporary `ctx` went out of scope.
        let src = r#"
            fn pair() -> (i32, i32) = (1, 2);

            fn main() {
                let source: (i32, i32) = pair();
                let total: i32 = loop {
                    let (ref a, _): (i32, i32) = source;
                    break a;
                };
                return;
            }
        "#;

        let (_, main) = lower_single_function_with_program(src, "main");
        assert_borrow_event_shapes(
            &main,
            &[AccessPath::new(lowered_local_key_for(&main, "source")).tuple_index(0)],
        );
        assert_borrow_activation_sites_match_store_vars(&main);
    }

    #[test]
    fn ssf08_1709_lifted_closure_owns_body_ownership_event_not_parent() {
        // #1709 is not solved if the event is merely moved into the parent
        // function (§13/§26): a lifted closure is a new `IrFunction`, hence
        // a new function-owned event sink. The closure body here contains
        // the same ref-capture tuple destructuring as the other #1709
        // regressions; the resulting Borrow event must land on the lifted
        // helper's own `ownership_events`, and must be absent from the
        // parent (`main`) function's event stream.
        let src = r#"
            fn pair() -> (i32, i32) = (1, 2);

            fn main() {
                let source: (i32, i32) = pair();
                let f: Closure(i32 -> i32) = (x => {
                    let (ref a, b): (i32, i32) = source;
                    a + x
                });
                let total: i32 = f(10);
                return;
            }
        "#;

        let program = parse_program(src).expect("program should parse");
        let fn_table = build_fn_table(&program).expect("function table should build");
        let record_table = build_record_table(&program).expect("record table should build");
        let adt_table = build_adt_table(&program).expect("adt table should build");
        sm_front::type_check_program(&program).expect("program should type-check");
        let main_fn = program
            .functions
            .iter()
            .find(|func| program.arena.symbol_name(func.name) == "main")
            .expect("main fn should exist");
        let lowered = lower_function_to_ir_with_tables(
            main_fn,
            &program.arena,
            &fn_table,
            &record_table,
            &adt_table,
            &program.impls,
            GenericContext::default(),
        )
        .expect("main should lower");

        let lifted = lowered
            .lifted
            .iter()
            .find(|func| func.name.starts_with("__closure_4smain_"))
            .expect("closure lowering should produce a lifted helper");
        assert_borrow_event_shapes(
            lifted,
            &[AccessPath::new(lowered_local_key_for(lifted, "source")).tuple_index(0)],
        );
        assert_borrow_activation_sites_match_store_vars(lifted);
        assert!(
            lowered.primary.ownership_events.iter().all(|event| {
                event.kind != OwnershipPathEventKind::Borrow
                    || event.path
                        != AccessPath::new(lowered_local_key_for(lifted, "source")).tuple_index(0)
            }),
            "closure-body-local ownership event must not leak into the parent function"
        );
    }

    // #1709 corrective round (exact-head review of 17e89f63): the sink was
    // correctly threaded everywhere, but several admitted nested roots
    // still never *called* `append_record_update_write_events_from_expr` -
    // the producer authority - even though they had the right place to put
    // its output. These regressions pin each of those roots independently.

    #[test]
    fn ssf08_1709_value_block_discard_write_event_preserved() {
        // `lower_value_block_expr`'s `Stmt::Discard` arm had the sink but
        // never called the producer authority, unlike `lower_stmt`'s twin.
        let src = r#"
            record DecisionContext {
                camera: quad,
                quality: f64,
            }

            fn main() {
                let ctx: DecisionContext = DecisionContext { camera: T, quality: 0.75 };
                let total: f64 = {
                    let _ = ctx with { quality: 1.0 };
                    ctx.quality
                };
                return;
            }
        "#;
        // #1891 Checkpoint W2A: see the record-block twin test above - the
        // event now fires from `lower_expr_with_expected` itself, so this
        // arm's own "did it call the prescan" question no longer applies.

        let (program, main) = lower_single_function_with_program(src, "main");
        let quality_field = program.records[0].fields[1].name;
        assert_eq!(
            main.ownership_events,
            vec![OwnershipPathEvent {
                kind: OwnershipPathEventKind::Write,
                activation_site: None,
                path: AccessPath::new(lowered_local_key_for(&main, "ctx")).field(quality_field),
                write_site: Some(WriteSiteId(0)),
            }]
        );
    }

    #[test]
    fn ssf08_1709_value_block_expr_statement_write_event_preserved() {
        // `lower_value_block_expr`'s `Stmt::Expr` arm had the sink but
        // never called the producer authority, unlike `lower_stmt`'s twin.
        let src = r#"
            record DecisionContext {
                camera: quad,
                quality: f64,
            }

            fn sink(x: DecisionContext) {
                return;
            }

            fn main() {
                let ctx: DecisionContext = DecisionContext { camera: T, quality: 0.75 };
                let total: f64 = {
                    sink(ctx with { quality: 1.0 });
                    ctx.quality
                };
                return;
            }
        "#;
        // #1891 Checkpoint W2A: see the record-block twin test above.

        let (program, main) = lower_single_function_with_program(src, "main");
        let quality_field = program.records[0].fields[1].name;
        assert_eq!(
            main.ownership_events,
            vec![OwnershipPathEvent {
                kind: OwnershipPathEventKind::Write,
                activation_site: None,
                path: AccessPath::new(lowered_local_key_for(&main, "ctx")).field(quality_field),
                write_site: Some(WriteSiteId(0)),
            }]
        );
    }

    #[test]
    fn ssf08_1709_loop_expr_special_if_condition_write_event_preserved() {
        // `lower_loop_expr_stmt`'s dedicated `Stmt::If` arm does not
        // delegate to `lower_stmt` (unlike everything reaching its `_`
        // fallback), so it needs its own call to the producer authority on
        // `condition`, mirroring `lower_stmt`'s `Stmt::If` arm exactly.
        let src = r#"
            record DecisionContext {
                camera: quad,
                quality: f64,
            }

            fn ready(ctx: DecisionContext) -> bool = ctx.camera == T;

            fn main() {
                let ctx: DecisionContext = DecisionContext { camera: T, quality: 0.75 };
                let total: i32 = loop {
                    if ready(ctx with { quality: 1.0 }) {
                        break 1;
                    } else {
                        break 2;
                    }
                };
                return;
            }
        "#;
        // #1891 Checkpoint W2A: see the record-block twin test above.

        let (program, main) = lower_single_function_with_program(src, "main");
        let quality_field = program.records[0].fields[1].name;
        assert_eq!(
            main.ownership_events,
            vec![OwnershipPathEvent {
                kind: OwnershipPathEventKind::Write,
                activation_site: None,
                path: AccessPath::new(lowered_local_key_for(&main, "ctx")).field(quality_field),
                write_site: Some(WriteSiteId(0)),
            }]
        );
    }

    #[test]
    fn ssf08_1709_loop_expr_special_match_scrutinee_write_event_preserved() {
        // `lower_loop_expr_stmt`'s dedicated `Stmt::Match` arm does not
        // delegate to `lower_stmt`, so it needs its own call to the
        // producer authority on `scrutinee`, mirroring `lower_stmt`'s
        // `Stmt::Match` arm exactly.
        let src = r#"
            record DecisionContext {
                camera: quad,
                quality: f64,
            }

            fn tag_of(ctx: DecisionContext) -> i32 = 1;

            fn main() {
                let ctx: DecisionContext = DecisionContext { camera: T, quality: 0.75 };
                let total: i32 = loop {
                    match tag_of(ctx with { quality: 1.0 }) {
                        1 => { break 10; }
                        _ => { break 20; }
                    }
                };
                return;
            }
        "#;
        // #1891 Checkpoint W2A: see the record-block twin test above.

        let (program, main) = lower_single_function_with_program(src, "main");
        let quality_field = program.records[0].fields[1].name;
        assert_eq!(
            main.ownership_events,
            vec![OwnershipPathEvent {
                kind: OwnershipPathEventKind::Write,
                activation_site: None,
                path: AccessPath::new(lowered_local_key_for(&main, "ctx")).field(quality_field),
                write_site: Some(WriteSiteId(0)),
            }]
        );
    }

    #[test]
    fn ssf08_1709_loop_expr_break_value_write_event_preserved() {
        // Canonical `lower_stmt`'s `Stmt::Break(Some(value))` arm itself
        // never called the producer authority on the break payload, unlike
        // its `Stmt::Return(Some(value))` sibling. `break value;` is only
        // ever reachable nested inside a loop expression, so this is
        // squarely within #1709's contour, not a separate top-level defect.
        let src = r#"
            record DecisionContext {
                camera: quad,
                quality: f64,
            }

            fn main() {
                let ctx: DecisionContext = DecisionContext { camera: T, quality: 0.75 };
                let total: DecisionContext = loop {
                    break ctx with { quality: 1.0 };
                };
                return;
            }
        "#;
        // #1891 Checkpoint W2A: see the record-block twin test above.

        let (program, main) = lower_single_function_with_program(src, "main");
        let quality_field = program.records[0].fields[1].name;
        assert_eq!(
            main.ownership_events,
            vec![OwnershipPathEvent {
                kind: OwnershipPathEventKind::Write,
                activation_site: None,
                path: AccessPath::new(lowered_local_key_for(&main, "ctx")).field(quality_field),
                write_site: Some(WriteSiteId(0)),
            }]
        );
    }

    #[test]
    fn w6_02_let_else_pattern_or_binding_type_mismatch_fails_closed() {
        let src = r#"
            enum E {
                A(i32),
                B(quad),
            }

            fn f(e: E) -> i32 {
                let E::A(x) | E::B(x) = e else return 0;
                return 1;
            }

            fn main() {
                return;
            }
        "#;

        let program = parse_program(src).expect("program should parse");
        let fn_table = build_fn_table(&program).expect("function table should build");
        let record_table = build_record_table(&program).expect("record table should build");
        let adt_table = build_adt_table(&program).expect("adt table should build");
        let f_fn = program
            .functions
            .iter()
            .find(|func| program.arena.symbol_name(func.name) == "f")
            .expect("f fn should exist");
        let err = lower_function_to_ir_with_tables(
            f_fn,
            &program.arena,
            &fn_table,
            &record_table,
            &adt_table,
            &program.impls,
            GenericContext::default(),
        )
        .expect_err("unchecked lowering must reject mismatched or-pattern binding types");
        let err_text = format!("{err:?}");
        assert!(
            err_text
                .contains("or-pattern binding 'x' must have the same type in every alternative"),
            "unexpected error: {err_text}"
        );
    }

    /// Lowers `f` of `src` without type-checking the program first.
    fn w6_02_lower_f_unchecked(src: &str) -> Result<(), String> {
        let program = parse_program(src).expect("program should parse");
        let fn_table = build_fn_table(&program).expect("function table should build");
        let record_table = build_record_table(&program).expect("record table should build");
        let adt_table = build_adt_table(&program).expect("adt table should build");
        let f_fn = program
            .functions
            .iter()
            .find(|func| program.arena.symbol_name(func.name) == "f")
            .expect("f fn should exist");
        lower_function_to_ir_with_tables(
            f_fn,
            &program.arena,
            &fn_table,
            &record_table,
            &adt_table,
            &program.impls,
            GenericContext::default(),
        )
        .map(|_| ())
        .map_err(|err| format!("{err:?}"))
    }

    #[test]
    fn w6_02_unchecked_legacy_match_keeps_the_variant_check() {
        let lower = |arms: &str| {
            w6_02_lower_f_unchecked(&format!(
                "enum E {{ A(i32, i32), B }} fn f(e: E) -> i32 {{ match e {{ {arms} }} }} fn main() {{ return; }}"
            ))
            .unwrap_err()
        };
        let legacy = lower("E::A(x, _) => { return x; }");
        assert!(legacy.contains("missing variants: B"), "{legacy}");
        let nested = lower("E::A(x, 0) => { return x; } E::A(x, _) => { return x; }");
        assert!(nested.contains("missing pattern: E::B"), "{nested}");
    }

    #[test]
    fn w6_02_unchecked_record_pattern_names_fail_closed() {
        let source = |arms: &str| {
            format!(
                "record Point {{ x: i32, y: i32 }} record Other {{ x: i32, y: i32 }} \
                 fn f(o: Option(Point)) -> i32 {{ let r: i32 = match o {{ {arms} }}; return r; }} \
                 fn main() {{ return; }}"
            )
        };
        let unknown_field = "record type 'Point' has no field named 'nonexistent'";
        for (arms, fragment) in [
            // Default arm: only the arm's own lowering looks at the pattern.
            (
                "Option::Some(Point { nonexistent: _ }) => { 1 } _ => { 0 }",
                unknown_field,
            ),
            (
                "Option::Some(Point { x: 1, nonexistent: _ }) => { 1 } _ => { 0 }",
                unknown_field,
            ),
            // No default arm: exhaustiveness looks at it first.
            (
                "Option::Some(Point { nonexistent: _ }) => { 1 } Option::None => { 0 }",
                "in record pattern",
            ),
            (
                "Option::Some(Point { nonexistent: 1 }) => { 1 } Option::None => { 0 }",
                "in record pattern",
            ),
            (
                "Option::Some(Other { x: _ }) => { 1 } Option::None => { 0 }",
                "record pattern of another record type",
            ),
        ] {
            let err = w6_02_lower_f_unchecked(&source(arms)).expect_err(arms);
            assert!(err.contains(fragment), "{arms}: {err}");
        }
        w6_02_lower_f_unchecked(&source(
            "Option::Some(Point { x: _, y }) => { y } Option::None => { 0 }",
        ))
        .expect("a wildcard on a declared field stays valid");
    }

    #[test]
    fn w6_02_unchecked_or_expansion_uses_the_checker_limit() {
        let tuple = |item: &str, len: usize| vec![item; len].join(", ");
        let source = |len: usize, body: String| {
            let ty = tuple("i32", len);
            format!("fn f(o: Option(({ty}))) -> i32 {{ {body} }} fn main() {{ return; }}")
        };
        let bodies = |item: &str, len: usize| {
            let pat = tuple(item, len);
            [
                format!("let r: i32 = match o {{ Option::Some(({pat})) => {{ 1 }} _ => {{ 0 }} }}; return r;"),
                format!("let r: i32 = match o {{ Option::Some(({pat})) => {{ 1 }} Option::Some(_) => {{ 2 }} Option::None => {{ 0 }} }}; return r;"),
                format!("match o {{ Option::Some(({pat})) => {{ return 1; }} _ => {{ return 0; }} }}"),
                format!("let Option::Some(({pat})) = o else return 0; return 1;"),
            ]
        };
        for body in bodies("1 | 2", 6) {
            w6_02_lower_f_unchecked(&source(6, body.clone())).expect(&body);
        }
        // 2^7 is just above the limit. 4^16 would exhaust memory if it were
        // expanded before being counted, so it must stay after 2^7.
        for (item, len, count) in [("1 | 2", 7, "128"), ("1 | 2 | 3 | 4", 16, "4294967296")] {
            for body in bodies(item, len) {
                let err = w6_02_lower_f_unchecked(&source(len, body.clone())).expect_err(&body);
                let expected = format!(
                    "nested pattern expands to {count} or-alternatives, more than the limit of 64"
                );
                assert!(err.contains(&expected), "{body}: {err}");
            }
        }
    }

    #[test]
    fn w6_02_oversized_pattern_index_is_rejected_not_truncated() {
        use sm_front::types::{AdtMatchPattern, AdtPatternItem, CaptureMode};
        // The last item sits at index 65536, which `as u16` would turn into 0.
        let last = usize::from(u16::MAX) + 1;
        let name = SymbolId(0);
        let capture = CaptureMode::Borrow;
        let mut tuple = vec![MatchPattern::Wildcard; last];
        tuple.push(MatchPattern::Bind { name, capture });
        let mut payload = vec![AdtPatternItem::Discard; last];
        payload.push(AdtPatternItem::Bind { name, capture });
        let adt = MatchPattern::Adt(AdtMatchPattern {
            adt_name: name,
            variant_name: name,
            items: payload,
        });
        for (pat, fragment) in [
            (
                MatchPattern::Tuple(tuple),
                "tuple pattern index exceeds v0 limit",
            ),
            (adt, "enum match payload index exceeds v0 limit"),
        ] {
            let mut out = Vec::new();
            let err =
                nested_pattern_borrow_suffixes(&pat, &AccessPath::new(String::new()), &mut out)
                    .expect_err(fragment);
            assert!(err.message.contains(fragment), "{}", err.message);
            assert!(out.is_empty(), "no truncated path may be recorded");
        }
    }

    #[test]
    fn ssf08_1709_closure_body_write_event_owned_by_lifted_helper() {
        // `append_record_update_write_events_from_expr` treats
        // `Expr::Closure` as a deliberate leaf, so no enclosing scan ever
        // reaches `closure.body`. `lower_closure_literal_expr` must
        // therefore prescan the body itself, into the child's own sink.
        let src = r#"
            record R {
                x: i32,
            }

            fn main() {
                let r: R = R { x: 1 };
                let f: Closure(i32 -> R) = (n => r with { x: n });
                let total: R = f(5);
                return;
            }
        "#;

        let program = parse_program(src).expect("program should parse");
        let fn_table = build_fn_table(&program).expect("function table should build");
        let record_table = build_record_table(&program).expect("record table should build");
        let adt_table = build_adt_table(&program).expect("adt table should build");
        sm_front::type_check_program(&program).expect("program should type-check");
        let main_fn = program
            .functions
            .iter()
            .find(|func| program.arena.symbol_name(func.name) == "main")
            .expect("main fn should exist");
        let lowered = lower_function_to_ir_with_tables(
            main_fn,
            &program.arena,
            &fn_table,
            &record_table,
            &adt_table,
            &program.impls,
            GenericContext::default(),
        )
        .expect("main should lower");

        let x_field = program.records[0].fields[0].name;
        let lifted = lowered
            .lifted
            .iter()
            .find(|func| func.name.starts_with("__closure_4smain_"))
            .expect("closure lowering should produce a lifted helper");
        // #1891 Checkpoint W2A: the event now fires from
        // `lower_expr_with_expected` itself while lowering the closure
        // body into the lifted helper's own `ownership_events` sink, so
        // correct attribution to the lifted function (not the parent, as
        // the assertion below still proves) no longer depends on a
        // separate prescan step for this producer.
        let expected_event = OwnershipPathEvent {
            kind: OwnershipPathEventKind::Write,
            activation_site: None,
            path: AccessPath::new(lowered_local_key_for(lifted, "r")).field(x_field),
            write_site: Some(WriteSiteId(0)),
        };
        assert_eq!(lifted.ownership_events, vec![expected_event.clone()]);
        assert!(
            !lowered.primary.ownership_events.contains(&expected_event),
            "closure-body-local write event must not leak into the parent function"
        );
    }

    // SSF-08 Lane 2b (#1724 / FA-04-018): IR-structural companion to the
    // VM-behavioral proofs in `tests/lexical_binding_identity_e2e.rs`.
    // Deliberately uses relational assertions (distinctness, adjacency),
    // not the exact generated key text - the mangled format is an
    // implementation detail of `LoweredLocalEnv`, not part of #1724's
    // contract.

    #[test]
    fn ssf08_1724_if_branch_shadow_uses_distinct_lowered_local_keys() {
        let src = r#"
            fn main() {
                let x: i32 = 1;
                if true {
                    let x: i32 = 2;
                    let y: i32 = x;
                    let _ = y;
                }
                let z: i32 = x;
                let _ = z;
                return;
            }
        "#;

        let ir = compile_program_to_ir(src).expect("if-branch shadow should lower");
        let main = &ir[0];

        let outer_x_key = main
            .instrs
            .iter()
            .find_map(|instr| match instr {
                IrInstr::StoreVar { name, .. } => Some(name.clone()),
                _ => None,
            })
            .expect("outer x StoreVar must exist as the function's first StoreVar");

        // The LoadVar immediately preceding the `y` StoreVar must resolve
        // to a *different* key than the outer binding's - the inner `x`.
        let y_store_pos = main
            .instrs
            .iter()
            .position(
                |instr| matches!(instr, IrInstr::StoreVar { name, .. } if name.ends_with("_y")),
            )
            .expect("y StoreVar must exist");
        let inner_x_key = match &main.instrs[y_store_pos - 1] {
            IrInstr::LoadVar { name, .. } => name.clone(),
            other => panic!("expected LoadVar feeding y, got {other:?}"),
        };
        assert_ne!(
            outer_x_key, inner_x_key,
            "outer and inner 'x' must lower to distinct runtime-local keys"
        );

        // The LoadVar immediately preceding the post-if `z` StoreVar must
        // resolve back to the *outer* binding's exact key.
        let z_store_pos = main
            .instrs
            .iter()
            .position(
                |instr| matches!(instr, IrInstr::StoreVar { name, .. } if name.ends_with("_z")),
            )
            .expect("z StoreVar must exist");
        let post_scope_x_key = match &main.instrs[z_store_pos - 1] {
            IrInstr::LoadVar { name, .. } => name.clone(),
            other => panic!("expected LoadVar feeding z, got {other:?}"),
        };
        assert_eq!(
            post_scope_x_key, outer_x_key,
            "use of 'x' after the if block must resolve to the outer binding's exact key"
        );
    }

    #[test]
    fn ssf08_1724_reassignment_reuses_existing_lowered_local_key() {
        let src = r#"
            fn main() {
                let mut x: i32 = 1;
                x = 2;
                return;
            }
        "#;

        let ir = compile_program_to_ir(src).expect("reassignment should lower");
        let main = &ir[0];
        let store_keys: Vec<&str> = main
            .instrs
            .iter()
            .filter_map(|instr| match instr {
                IrInstr::StoreVar { name, .. } => Some(name.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            store_keys.len(),
            2,
            "expected exactly the declaration StoreVar and the reassignment StoreVar, got {store_keys:?}"
        );
        assert_eq!(
            store_keys[0], store_keys[1],
            "reassignment to an existing binding must reuse its exact lowered key, not mint a new one"
        );
    }

    #[test]
    fn ssf08_1724_loop_expression_shadow_uses_distinct_lowered_local_keys_and_restores_outer_after_exit(
    ) {
        // Corrective regression (exact-head review on PR #1889): IR-structural
        // companion to `loop_expression_body_shadow_restores_outer_binding_after_loop_exits`
        // in `tests/lexical_binding_identity_e2e.rs`. `lower_loop_expr` (the
        // value-position `Expr::Loop` path) pushed a `ScopeEnv` scope for its
        // body without a matching `LoweredLocalEnv` scope, so a `let` inside
        // the loop body bound into the enclosing scope frame and overwrote
        // the outer binding's key outright instead of shadowing it.
        let src = r#"
            fn main() {
                let x: i32 = 1;

                let y: i32 = loop {
                    let x: i32 = 2;
                    assert(x == 2);
                    break x;
                };

                assert(y == 2);
                assert(x == 1);
                return;
            }
        "#;

        let ir = compile_program_to_ir(src).expect("loop-expr shadow should lower");
        let main = &ir[0];

        let x_store_keys: Vec<&str> = main
            .instrs
            .iter()
            .filter_map(|instr| match instr {
                IrInstr::StoreVar { name, .. } if name.ends_with("_x") => Some(name.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            x_store_keys.len(),
            2,
            "expected exactly the outer declaration and the loop-body declaration, got {x_store_keys:?}"
        );
        let outer_x_key = x_store_keys[0];
        let inner_loop_x_key = x_store_keys[1];
        assert_ne!(
            outer_x_key, inner_loop_x_key,
            "outer 'x' and the loop-expression body's shadowing 'x' must lower to distinct runtime-local keys"
        );

        // `break x;` must resolve to the *inner* (loop-body) key: the
        // LoadVar immediately preceding the synthetic `__loop_expr_*_result`
        // StoreVar that carries the break value out of the loop.
        let break_store_pos = main
            .instrs
            .iter()
            .position(|instr| {
                matches!(instr, IrInstr::StoreVar { name, .. }
                    if name.starts_with("__loop_expr_") && name.ends_with("_result"))
            })
            .expect("loop-expression result StoreVar must exist");
        let break_value_key = match &main.instrs[break_store_pos - 1] {
            IrInstr::LoadVar { name, .. } => name.as_str(),
            other => panic!("expected LoadVar feeding the loop-expression result, got {other:?}"),
        };
        assert_eq!(
            break_value_key, inner_loop_x_key,
            "'break x' inside the loop body must read the loop-body binding's exact key"
        );

        // After the loop expression exits, the *last* use of 'x' (the final
        // `assert(x == 1);`) must resolve back to the outer binding's exact
        // key, not the loop-body binding's.
        let post_loop_x_key = main
            .instrs
            .iter()
            .rev()
            .find_map(|instr| match instr {
                IrInstr::LoadVar { name, .. } if name.ends_with("_x") => Some(name.as_str()),
                _ => None,
            })
            .expect("a post-loop LoadVar for 'x' must exist");
        assert_eq!(
            post_loop_x_key, outer_x_key,
            "use of 'x' after the loop expression exits must resolve to the outer binding's exact key"
        );
    }

    #[test]
    fn ssf08_1725_nested_match_on_arm_pattern_bound_scrutinee_does_not_fail_closed_when_unneeded() {
        // Corrective regression (#1725 / FA-04-019, found via the real
        // qualification fixture examples/qualification/match_surface/
        // positive_nested_match/src/main.sm): #1709's prescan producer
        // (`append_record_update_write_events_from_expr`) walks the AST
        // strictly ahead of and separately from real lowering, which is
        // what actually calls `LoweredLocalEnv::bind`. When prescan
        // recurses into a match arm's own body and that body's inner match
        // scrutinizes a variable bound by *that same arm's own pattern*
        // (`dir` below, bound by `Option::Some(dir)`), the variable
        // genuinely has no `LoweredLocalEnv` entry yet - real binding only
        // happens later, during that arm's own real lowering. Since this
        // inner match has no Borrow-mode ADT payload capture anywhere, the
        // (never-needed) scrutinee path must never be resolved at all, and
        // lowering must succeed.
        let src = r#"
            enum Direction {
                Up,
                Right,
                Down,
                Left,
            }

            fn describe(opt: Option(Direction)) -> text {
                let out: text = match opt {
                    Option::Some(dir) => {
                        match dir {
                            Direction::Up => { "up" }
                            Direction::Right => { "right" }
                            Direction::Down => { "down" }
                            Direction::Left => { "left" }
                        }
                    }
                    Option::None => { "none" }
                };
                return out;
            }

            fn main() { return; }
        "#;

        let (_, func) = lower_single_function_with_program(src, "describe");
        assert_eq!(
            func.ownership_events,
            vec![],
            "no Borrow-mode ADT payload capture exists anywhere in this program, so no ownership event should be produced"
        );
    }

    // ============================================================
    // #1920 — source authority before IR lowering
    // ============================================================
    //
    // Regression matrix per the Stage 2C brief: explicit RustLike must
    // invoke zero Logos machinery (R1-R4); explicit Logos's existing
    // isolation from RustLike is regression-pinned (B); Auto must obey
    // Decision E's frozen authority law, never collapsing positive Logos
    // evidence + `Err` into "no evidence" (A1-A8).

    fn foundation_profile() -> ParserProfile {
        ParserProfile::foundation_default()
    }

    // Which message a Logos-owned input gets is itself feature-gated (a
    // pre-existing, unchanged distinction - "feature disabled != surface
    // did not claim input" means the *ownership* is always the same, but
    // the *wording* differs based on whether `profile-logos` is compiled
    // in at all).
    fn expected_logos_owned_message() -> &'static str {
        if cfg!(feature = "profile-logos") {
            "Logos input lowers to LogosIrLaw stream; SemCode function IR requires RustLike frontend"
        } else {
            "Logos input detected, but Logos profile is disabled at compile time"
        }
    }

    // --- explicit RustLike (Defect A) ---

    // Requires `profile-rust` (asserts the lowering actually succeeds) -
    // the non-invocation claim itself holds unconditionally (a `profile-rust`-
    // disabled build returns even earlier, before ever reaching the
    // dispatch below), but this test also checks the ok/success case.
    #[cfg(feature = "profile-rust")]
    #[test]
    fn r1_explicit_rustlike_invokes_zero_logos_machinery() {
        reset_authority_probes();
        let src = "fn main() {\n    return;\n}\n";
        let result = compile_program_to_ir_with_options_and_profile(
            src,
            CompileProfile::RustLike,
            OptLevel::O0,
            &foundation_profile(),
        );
        assert!(result.is_ok(), "valid RustLike source must still lower");
        assert_eq!(
            logos_admission_probe_calls(),
            0,
            "explicit RustLike must invoke zero Logos admission machinery"
        );
        // Decision F: structural isolation, not merely equivalent output -
        // explicit RustLike never calls resolve_surface_authority at all,
        // so it never needs RustLike's own admission scan either.
        assert_eq!(
            rustlike_admission_probe_calls(),
            0,
            "explicit RustLike must not classify its own admission either - authority is \
             already explicitly selected, there is nothing to classify"
        );
    }

    #[cfg(feature = "profile-rust")]
    #[test]
    fn r2_explicit_rustlike_valid_program_still_lowers() {
        let src = "fn main() {\n    let x: i32 = 1;\n    return;\n}\n";
        let result = compile_program_to_ir_with_options_and_profile(
            src,
            CompileProfile::RustLike,
            OptLevel::O0,
            &foundation_profile(),
        );
        assert!(
            result.is_ok(),
            "valid RustLike program must lower: {result:?}"
        );
    }

    #[test]
    fn r3_explicit_rustlike_malformed_error_stays_authoritative() {
        let src = "fn main() {\n    return;\n"; // missing closing brace
        let err = match compile_program_to_ir_with_options_and_profile(
            src,
            CompileProfile::RustLike,
            OptLevel::O0,
            &foundation_profile(),
        )
        .expect_err("malformed RustLike source must fail")
        {
            CompilePipelineError::Frontend(err) => err,
            other => panic!("expected CompilePipelineError::Frontend, got {:?}", other),
        };
        assert!(
            !err.message.contains("Logos"),
            "the RustLike error must not be replaced by any Logos-flavored diagnostic, got: {}",
            err.message
        );
    }

    #[test]
    fn r4_logos_looking_input_under_explicit_rustlike_is_never_probed_or_switched() {
        reset_authority_probes();
        // Genuine Logos-exclusive syntax (`Entity` dispatches immediately
        // in the Logos grammar) - explicit RustLike must still own this
        // attempt outright, never probing or switching surface.
        let src = "\nEntity A:\n    state x: quad\n";
        let result = compile_program_to_ir_with_options_and_profile(
            src,
            CompileProfile::RustLike,
            OptLevel::O0,
            &foundation_profile(),
        );
        assert_eq!(
            logos_admission_probe_calls(),
            0,
            "explicit RustLike must not probe Logos even when the input has Logos-exclusive evidence"
        );
        assert_eq!(
            rustlike_admission_probe_calls(),
            0,
            "explicit RustLike must not classify its own admission either"
        );
        assert!(
            result.is_err(),
            "Entity syntax is not valid RustLike, so the RustLike attempt must fail on its own terms"
        );
    }

    // --- explicit Logos (regression pin only - already correct) ---

    #[test]
    fn b_explicit_logos_never_probes_rustlike() {
        reset_authority_probes();
        let src = "fn main() {\n    return;\n}\n"; // ordinary RustLike text
        let _ = compile_program_to_ir_with_options_and_profile(
            src,
            CompileProfile::Logos,
            OptLevel::O0,
            &foundation_profile(),
        );
        assert_eq!(
            rustlike_parse_probe_calls(),
            0,
            "explicit Logos must never invoke RustLike's own parser"
        );
        // Decision F: structural isolation - explicit Logos never routes
        // through resolve_surface_authority, so it never classifies
        // RustLike's admission either.
        assert_eq!(
            rustlike_admission_probe_calls(),
            0,
            "explicit Logos must not classify RustLike's admission either"
        );
    }

    // Only meaningful when `profile-logos` is compiled in - when it is not,
    // explicit Logos short-circuits at the very first feature-gate check
    // instead (a different, pre-existing message, unconditionally, before
    // this function's `logos_owns` logic is ever reached at all).
    #[cfg(feature = "profile-logos")]
    #[test]
    fn b_explicit_logos_always_redirects_to_logos_ir_law_stream() {
        let src = "fn main() {\n    return;\n}\n";
        let err = match compile_program_to_ir_with_options_and_profile(
            src,
            CompileProfile::Logos,
            OptLevel::O0,
            &foundation_profile(),
        )
        .expect_err("explicit Logos never lowers to SemCode function IR")
        {
            CompilePipelineError::Configuration(err) => err,
            other => panic!(
                "expected CompilePipelineError::Configuration, got {:?}",
                other
            ),
        };
        assert_eq!(
            err.message,
            "Logos input lowers to LogosIrLaw stream; SemCode function IR requires RustLike frontend"
        );
    }

    // Decision F: the frozen authority law itself (`GrammarAdmission` ->
    // `SurfaceAuthority` for every table cell) is exhaustively unit-tested
    // in `sm-front`'s own test module now (`crates/sm-front/src/types.rs`),
    // alongside `resolve_surface_authority`'s implementation - `sm-ir` no
    // longer has any local resolver to test directly. What remains
    // sm-ir's own responsibility, and what the "Auto end-to-end" tests
    // below cover, is that this file's *dispatch* on each
    // `SurfaceAuthority` variant is correct: `LogosOwns`/`RustLikeOwns`
    // preserve `Ok`/`Err` exactly (never a substituted message, never a
    // fallback to the other grammar), and `Ambiguous`/`NoSurfaceClaim` are
    // genuinely terminal (never a parser retry).

    // --- Auto end-to-end (real fixtures) ---

    #[cfg(feature = "profile-rust")]
    #[test]
    fn a1_auto_genuine_rustlike_ownership_lowers_normally() {
        let src = "fn main() {\n    let x: i32 = 1;\n    return;\n}\n";
        let result = compile_program_to_ir_with_options_and_profile(
            src,
            CompileProfile::Auto,
            OptLevel::O0,
            &foundation_profile(),
        );
        assert!(
            result.is_ok(),
            "ordinary RustLike input must lower under Auto: {result:?}"
        );
    }

    #[test]
    fn a2_auto_logos_ownership_never_proceeds_through_rustlike_ir() {
        reset_authority_probes();
        let src = "\nEntity A:\n    state x: quad\nLaw \"L\" [priority 1]:\n    When true -> System.recovery()\n";
        let err = match compile_program_to_ir_with_options_and_profile(
            src,
            CompileProfile::Auto,
            OptLevel::O0,
            &foundation_profile(),
        )
        .expect_err("a genuine Logos program must not lower through this RustLike-only IR path")
        {
            CompilePipelineError::Configuration(err) => err,
            other => panic!(
                "expected CompilePipelineError::Configuration, got {:?}",
                other
            ),
        };
        assert_eq!(
            err.message,
            expected_logos_owned_message(),
            "the existing intended redirect message must be preserved exactly"
        );
        assert_eq!(
            rustlike_parse_probe_calls(),
            0,
            "a Logos-owned Auto input must never reach RustLike's own full parse"
        );
    }

    // Blocker 2 (Decision F correction): the previous PR #1929 round
    // preserved *ownership* (Logos wins over RustLike) but replaced the
    // originating `FrontendError` with the generic IR-stream redirect -
    // exactly what `SurfaceAuthority::LogosOwns(Err(e))`'s contract
    // forbids ("return the authoritative e", unconditionally). This test
    // is the direct regression: it must fail against the old
    // `expected_logos_owned_message()` expectation and pass only when the
    // *exact* originating error survives.
    #[test]
    fn a3_auto_positive_logos_evidence_with_parse_failure_stays_owned() {
        // #1920's central regression: genuine positive Logos evidence
        // (`Entity` dispatches immediately - Exclusive) whose own parse
        // then fails (missing ':') must stay Logos-owned - never silently
        // re-attempted as RustLike, even though RustLike's own parse of
        // this exact text produces a genuinely different result.
        let src = "Entity A\n";
        let profile = foundation_profile();

        // Control: the admission really is Exclusive(Err), not NoClaim -
        // and capture the exact originating error to compare against.
        let tokens = lex(src).expect("lex");
        let admission = admit_logos_program_with_profile(src, &tokens, &profile);
        let original_error = match &admission {
            GrammarAdmission::Exclusive(Err(e)) => e.clone(),
            other => panic!("control check: fixture must produce Exclusive(Err), got: {other:?}"),
        };

        // Control: RustLike's own parse of this text is genuinely
        // different (fails on its own, RustLike-shaped terms) - or this
        // fixture would not test what it claims.
        let rustlike_result = parse_program_with_profile(src, &profile);
        assert!(
            rustlike_result.is_err(),
            "control check: RustLike's own parse of this text must also fail, on different terms"
        );
        assert_ne!(
            rustlike_result.unwrap_err(),
            original_error,
            "control check: RustLike's failure must be a genuinely different FrontendError, or \
             this fixture cannot distinguish preservation from substitution"
        );

        reset_authority_probes();
        let err = match compile_program_to_ir_with_options_and_profile(
            src,
            CompileProfile::Auto,
            OptLevel::O0,
            &profile,
        )
        .expect_err("positive Logos evidence + parse failure must stay Logos-owned")
        {
            CompilePipelineError::Frontend(err) => err,
            other => panic!("expected CompilePipelineError::Frontend, got {:?}", other),
        };
        // Blocker 2: the complete FrontendError (pos and message) must
        // survive exactly - not the generic redirect, not a substring
        // match, not a RustLike-shaped error.
        assert_eq!(
            err, original_error,
            "the authoritative originating Logos FrontendError must survive exactly - \
             got: {err:?}, expected: {original_error:?}"
        );
        assert_eq!(
            rustlike_parse_probe_calls(),
            0,
            "the RustLike fallback must never run once Logos owns this input outright"
        );
    }

    #[test]
    fn a4_error_identity_is_never_replaced_by_a_rustlike_shaped_message() {
        // Same fixture as A3, viewed from the error-identity angle: the
        // message that reaches the caller must be the exact originating
        // Logos `FrontendError` - never the generic redirect string
        // (Blocker 2), never a RustLike parse error, a "missing main"
        // error, or any other unrelated lowering error.
        let src = "Entity A\n";
        let profile = foundation_profile();
        let tokens = lex(src).expect("lex");
        let original_error = match admit_logos_program_with_profile(src, &tokens, &profile) {
            GrammarAdmission::Exclusive(Err(e)) => e,
            other => panic!("control check: fixture must produce Exclusive(Err), got: {other:?}"),
        };

        let err = match compile_program_to_ir_with_options_and_profile(
            src,
            CompileProfile::Auto,
            OptLevel::O0,
            &profile,
        )
        .expect_err("must still fail")
        {
            CompilePipelineError::Frontend(err) => err,
            other => panic!("expected CompilePipelineError::Frontend, got {:?}", other),
        };
        assert_eq!(
            err, original_error,
            "must be the exact originating error - not the generic redirect, and not any \
             RustLike-parser-shaped or unrelated lowering error"
        );
        assert_ne!(
            err.message,
            expected_logos_owned_message(),
            "must not be replaced by the generic Logos-detected redirect - this exact \
             assertion is what the pre-Decision-F PR #1929 round incorrectly required"
        );
    }

    #[cfg(feature = "profile-rust")]
    #[test]
    fn a5_executable_helper_import_convention_stays_rustlike_under_auto() {
        // The exact #1919 regression fixture: `Import` is Shared evidence
        // for both grammars (Decision A), so a Logos-admission-only probe
        // would misclassify this as Logos-owned. RustLike's own admission
        // is Exclusive here (real `fn` content), so Decision E gives
        // RustLike outright ownership - this must still lower as ordinary
        // RustLike code under Auto.
        let src = "Import \"helper.sm\"\n\nfn main() {\n    return;\n}\n";
        let profile = foundation_profile();

        let tokens = lex(src).expect("lex");
        let logos = admit_logos_program_with_profile(src, &tokens, &profile);
        let rustlike = admit_program_with_profile(src, &tokens, &profile);
        assert!(
            matches!(logos, GrammarAdmission::Shared(_)),
            "control check: Import alone must be Shared evidence for Logos, got: {logos:?}"
        );
        assert!(
            matches!(rustlike, GrammarAdmission::Exclusive(_)),
            "control check: fn content must make RustLike's own admission Exclusive, got: {rustlike:?}"
        );

        reset_authority_probes();
        let result = compile_program_to_ir_with_options_and_profile(
            src,
            CompileProfile::Auto,
            OptLevel::O0,
            &profile,
        );
        assert!(
            result.is_ok(),
            "the executable-helper-import convention must still lower as RustLike under Auto: {result:?}"
        );
        // Section 7: Decision F's `RustLikeOwns(Ok(program))` already
        // carries the authoritative parsed `Program` - lowering it must
        // never re-invoke the full RustLike parser a second time.
        assert_eq!(
            rustlike_parse_probe_calls(),
            0,
            "RustLikeOwns(Ok(program)) must lower the already-authoritative Program directly, \
             never re-parse the same text via parse_program_with_profile"
        );
    }

    // Section 9 (mandatory): the real, previously-verified fixture where
    // both grammars produce genuine Exclusive(Err) evidence - Decision E's
    // frozen table places this cell at Ambiguous, a terminal classification
    // error, never a fallback winner. This is the direct regression for
    // Blocker 1: the pre-Decision-F PR #1929 round collapsed this exact
    // cell to `false` ("not Logos-owned") and silently proceeded to
    // RustLike's own parser, which happens to fail on its own terms -
    // producing a misleadingly plausible but wrong result that hides the
    // genuine cross-grammar conflict entirely.
    #[test]
    fn a7_real_exclusive_vs_exclusive_fixture_is_terminal_ambiguity_not_rustlike_fallback() {
        let src = "fn main() {\n    return;\n}\n\nEntity A:\n    state x: quad\n";
        let profile = foundation_profile();

        // Control: both grammars really do produce Exclusive(Err) for
        // this exact fixture, and RustLike's own parse of the same text
        // really would produce a plausible, differently-shaped error - or
        // this fixture would not distinguish "ambiguity detected" from
        // "RustLike fallback happened to also fail."
        let tokens = lex(src).expect("lex");
        let logos = admit_logos_program_with_profile(src, &tokens, &profile);
        let rustlike = admit_program_with_profile(src, &tokens, &profile);
        assert!(
            matches!(logos, GrammarAdmission::Exclusive(Err(_))),
            "control check: fixture must produce Logos Exclusive(Err), got: {logos:?}"
        );
        assert!(
            matches!(rustlike, GrammarAdmission::Exclusive(Err(_))),
            "control check: fixture must produce RustLike Exclusive(Err), got: {rustlike:?}"
        );
        let direct_rustlike_error = parse_program_with_profile(src, &profile)
            .expect_err("control check: RustLike's own parse of this text must also fail");

        reset_authority_probes();
        let err = match compile_program_to_ir_with_options_and_profile(
            src,
            CompileProfile::Auto,
            OptLevel::O0,
            &profile,
        )
        .expect_err("a genuine Exclusive/Exclusive conflict must fail")
        {
            CompilePipelineError::Frontend(err) => err,
            other => panic!("expected CompilePipelineError::Frontend, got {:?}", other),
        };
        assert!(
            err.message.contains("AMBIGUOUS"),
            "must be a terminal ambiguity classification error, got: {}",
            err.message
        );
        assert_ne!(
            err, direct_rustlike_error,
            "must not silently be RustLike's own plausible-but-wrong parser error - that is \
             exactly the Blocker 1 defect this regression exists to catch"
        );
        assert_eq!(
            rustlike_parse_probe_calls(),
            0,
            "Ambiguous must never fall through to RustLike's own parser - no evaluation-order \
             winner is picked"
        );
    }

    // A6: the Shared/Shared counterpart of A7 - a bare `Import "a.sm"`
    // (no other top-level content) is Shared evidence for both grammars
    // (Decision A); when both sides admit it successfully
    // (`Shared(Ok)`/`Shared(Ok)`), Decision E Stage 2 calls this a tie,
    // not a Logos project or a RustLike success. The admission-level scan
    // never resolves whether "a.sm" actually exists on disk (that is a
    // later, resolution-time concern this function never reaches), so no
    // filesystem fixture is needed for this cell to be genuine.
    #[test]
    fn a6_real_shared_ok_vs_shared_ok_fixture_is_terminal_ambiguity() {
        let src = "Import \"a.sm\"\n";
        let profile = foundation_profile();

        let tokens = lex(src).expect("lex");
        let logos = admit_logos_program_with_profile(src, &tokens, &profile);
        let rustlike = admit_program_with_profile(src, &tokens, &profile);
        assert!(
            matches!(logos, GrammarAdmission::Shared(Ok(_))),
            "control check: bare Import must be Shared(Ok) evidence for Logos, got: {logos:?}"
        );
        assert!(
            matches!(rustlike, GrammarAdmission::Shared(Ok(_))),
            "control check: bare Import must be Shared(Ok) evidence for RustLike, got: {rustlike:?}"
        );

        reset_authority_probes();
        let err = match compile_program_to_ir_with_options_and_profile(
            src,
            CompileProfile::Auto,
            OptLevel::O0,
            &profile,
        )
        .expect_err("a Shared/Shared tie must surface ambiguity, not silently pick a side")
        {
            CompilePipelineError::Frontend(err) => err,
            other => panic!("expected CompilePipelineError::Frontend, got {:?}", other),
        };
        assert!(
            err.message.contains("AMBIGUOUS"),
            "expected a terminal ambiguity classification error, got: {}",
            err.message
        );
        assert_eq!(
            rustlike_parse_probe_calls(),
            0,
            "Ambiguous must never fall through to RustLike's own parser"
        );
    }

    // Section 11 (Decision F, settled - no longer pending): NoSurfaceClaim
    // is a *terminal* classification outcome, not an invitation to retry
    // either grammar's parser. The pre-Decision-F PR #1929 round only
    // asserted "not Logos" here, which a silent RustLike-parser retry
    // would also satisfy - this strengthened version fails on exactly
    // that regression by requiring the sm-ir-owned NO SURFACE CLAIM
    // diagnostic and a zero RustLike-parse-probe count.
    #[test]
    fn a8_blank_input_is_not_accidentally_treated_as_logos() {
        let src = "// just a comment\n";
        let profile = foundation_profile();

        let tokens = lex(src).expect("lex");
        let logos = admit_logos_program_with_profile(src, &tokens, &profile);
        let rustlike = admit_program_with_profile(src, &tokens, &profile);
        assert!(
            matches!(logos, GrammarAdmission::NoClaim),
            "control check: comment-only input must be Logos NoClaim, got: {logos:?}"
        );
        assert!(
            matches!(rustlike, GrammarAdmission::NoClaim),
            "control check: comment-only input must be RustLike NoClaim, got: {rustlike:?}"
        );

        reset_authority_probes();
        let err = match compile_program_to_ir_with_options_and_profile(
            src,
            CompileProfile::Auto,
            OptLevel::O0,
            &profile,
        )
        .expect_err("blank/comment-only input has no surface claim")
        {
            CompilePipelineError::Frontend(err) => err,
            other => panic!("expected CompilePipelineError::Frontend, got {:?}", other),
        };
        assert!(
            err.message.contains("NO SURFACE CLAIM"),
            "must be the terminal sm-ir-owned no-surface-claim diagnostic, not a RustLike-shaped \
             \"missing main\"/syntax error - got: {}",
            err.message
        );
        assert_eq!(
            rustlike_parse_probe_calls(),
            0,
            "NoSurfaceClaim must never fall through to RustLike's own parser - it is terminal \
             once both grammars are already evaluated, per Decision F"
        );
        assert_ne!(
            err.message,
            expected_logos_owned_message(),
            "blank/comment-only input must never be misrouted through the Logos redirect"
        );
    }

    // Symmetric counterpart of A3/A4 for the RustLike side: a genuine
    // `RustLikeOwns(Err(e))` verdict must survive exactly, with zero Logos
    // fallback - there is nothing in Decision F that privileges one side's
    // authoritative error over the other's.
    #[test]
    fn a9_auto_rustlike_authoritative_error_survives_exactly() {
        let src = "fn main() {\n    return;\n"; // missing closing brace
        let profile = foundation_profile();

        let tokens = lex(src).expect("lex");
        let logos = admit_logos_program_with_profile(src, &tokens, &profile);
        let rustlike = admit_program_with_profile(src, &tokens, &profile);
        assert!(
            matches!(logos, GrammarAdmission::NoClaim),
            "control check: this fixture must be Logos NoClaim (no Logos-exclusive evidence), \
             got: {logos:?}"
        );
        let original_error = match rustlike {
            GrammarAdmission::Exclusive(Err(e)) => e,
            other => panic!(
                "control check: fixture must produce RustLike Exclusive(Err), got: {other:?}"
            ),
        };

        reset_authority_probes();
        let err = match compile_program_to_ir_with_options_and_profile(
            src,
            CompileProfile::Auto,
            OptLevel::O0,
            &profile,
        )
        .expect_err("malformed RustLike-exclusive source must fail")
        {
            CompilePipelineError::Frontend(err) => err,
            other => panic!("expected CompilePipelineError::Frontend, got {:?}", other),
        };
        assert_eq!(
            err, original_error,
            "the authoritative originating RustLike FrontendError must survive exactly - never \
             replaced by a Logos fallback or a generic redirect"
        );
        assert_eq!(
            logos_admission_probe_calls(),
            1,
            "Logos's admission is computed exactly once (per Decision F's \"obtain both \
             admissions, then resolve\" contract) - it must not be probed a second time as a \
             fallback attempt once RustLike's Err is already authoritative"
        );
    }

    // --- feature-gate matrix: "feature disabled != surface did not claim" ---

    #[cfg(not(feature = "profile-logos"))]
    #[test]
    fn feature_gate_auto_positive_logos_evidence_without_profile_logos_feature() {
        let src = "\nEntity A:\n    state x: quad\n";
        let err = match compile_program_to_ir_with_options_and_profile(
            src,
            CompileProfile::Auto,
            OptLevel::O0,
            &foundation_profile(),
        )
        .expect_err("Logos-owned input must still fail when profile-logos is disabled")
        {
            CompilePipelineError::Configuration(err) => err,
            other => panic!(
                "expected CompilePipelineError::Configuration, got {:?}",
                other
            ),
        };
        assert_eq!(
            err.message,
            "Logos input detected, but Logos profile is disabled at compile time",
            "the feature-off message must fire - evidence must still be recognized as Logos-owned, \
             not silently treated as unclaimed and passed through to RustLike"
        );
    }

    #[cfg(not(feature = "profile-rust"))]
    #[test]
    fn feature_gate_rustlike_lowering_disabled_still_correctly_gated() {
        let src = "fn main() {\n    return;\n}\n";
        let err = match compile_program_to_ir_with_options_and_profile(
            src,
            CompileProfile::RustLike,
            OptLevel::O0,
            &foundation_profile(),
        )
        .expect_err("RustLike lowering must be gated off")
        {
            CompilePipelineError::Configuration(err) => err,
            other => panic!(
                "expected CompilePipelineError::Configuration, got {:?}",
                other
            ),
        };
        assert_eq!(
            err.message,
            "RustLike profile is disabled at compile time (enable feature 'profile-rust')"
        );
    }

    fn issue_2120_literal_records(n: usize) -> String {
        let items: Vec<String> = (0..n)
            .map(|i| format!("R {{ a: {i}, b: {}, c: {}, d: {} }}", i + 1, i + 2, i + 3))
            .collect();
        format!(
            "record R {{\n a: i32,\n b: i32,\n c: i32,\n d: i32,\n}}\n\
             fn data() -> Sequence(R) {{\n let xs: Sequence(R) = [{}];\n return xs;\n}}\n\
             fn main() {{\n return;\n}}\n",
            items.join(", ")
        )
    }

    fn issue_2120_data_instrs(src: &str) -> Vec<IrInstr> {
        compile_program_to_ir(src)
            .expect("literal aggregate lowers")
            .into_iter()
            .find(|f| f.name == "data")
            .expect("data fn")
            .instrs
    }

    /// #2120: a function whose first lowering fits the verified-local
    /// register budget is lowered exactly as before - here the pre-#2120
    /// numbering (four loads into r0-r3, `MakeRecord` r4, loads r5-r8,
    /// `MakeRecord` r9, `MakeSequence` r10).
    #[test]
    fn issue_2120_within_budget_literal_aggregate_lowering_is_unchanged() {
        let load = |dst: u16, val: i32| IrInstr::LoadI32 { dst, val };
        let record = |dst: u16, items: Vec<u16>| IrInstr::MakeRecord {
            dst,
            name: "R".to_string(),
            items,
            write_site: None,
        };
        let expected = vec![
            load(0, 0),
            load(1, 1),
            load(2, 2),
            load(3, 3),
            record(4, vec![0, 1, 2, 3]),
            load(5, 1),
            load(6, 2),
            load(7, 3),
            load(8, 4),
            record(9, vec![5, 6, 7, 8]),
            IrInstr::MakeSequence {
                dst: 10,
                items: vec![4, 9],
            },
            IrInstr::StoreVar {
                name: "__sm_local_0_xs".to_string(),
                src: 10,
                activation_site: None,
                write_site: None,
            },
            IrInstr::LoadVar {
                dst: 11,
                name: "__sm_local_0_xs".to_string(),
            },
            IrInstr::Ret { src: Some(11) },
        ];
        assert_eq!(
            issue_2120_data_instrs(&issue_2120_literal_records(2)),
            expected
        );
    }

    /// #2120: the re-lowering threshold is exactly the verified-local budget.
    /// 818 records allocate 4092 registers (r0..=r4091) and keep the original
    /// lowering; 819 records would need r4096, so the function is re-lowered:
    /// each aggregate's destination is reserved before its operands and the
    /// operand registers are reused once it is formed. Instruction kinds,
    /// values and order are identical in both lowerings.
    #[test]
    fn issue_2120_over_budget_literal_aggregate_is_relowered_with_reclaimed_registers() {
        let within = issue_2120_data_instrs(&issue_2120_literal_records(818));
        match within.iter().rev().nth(3) {
            Some(IrInstr::MakeSequence { dst, items }) => {
                assert_eq!(*dst, 4090);
                assert!(items.iter().all(|item| item < dst));
            }
            other => panic!("expected MakeSequence, got {other:?}"),
        }

        let over = issue_2120_data_instrs(&issue_2120_literal_records(819));
        let load = |dst: u16, val: i32| IrInstr::LoadI32 { dst, val };
        assert_eq!(
            over[..10].to_vec(),
            vec![
                load(2, 0),
                load(3, 1),
                load(4, 2),
                load(5, 3),
                IrInstr::MakeRecord {
                    dst: 1,
                    name: "R".to_string(),
                    items: vec![2, 3, 4, 5],
                    write_site: None,
                },
                load(3, 1),
                load(4, 2),
                load(5, 3),
                load(6, 4),
                IrInstr::MakeRecord {
                    dst: 2,
                    name: "R".to_string(),
                    items: vec![3, 4, 5, 6],
                    write_site: None,
                },
            ]
        );
        match over.iter().rev().nth(3) {
            Some(IrInstr::MakeSequence { dst, items }) => {
                assert_eq!(*dst, 0);
                assert_eq!(items, &(1..=819).collect::<Vec<u16>>());
            }
            other => panic!("expected MakeSequence, got {other:?}"),
        }
        // Same instruction kinds and constants, register identities aside.
        let shape = |instrs: &[IrInstr]| -> Vec<String> {
            instrs
                .iter()
                .map(|instr| match instr {
                    IrInstr::LoadI32 { val, .. } => format!("LoadI32 {val}"),
                    IrInstr::MakeRecord { name, items, .. } => {
                        format!("MakeRecord {name} {}", items.len())
                    }
                    IrInstr::MakeSequence { items, .. } => format!("MakeSequence {}", items.len()),
                    other => format!("{:?}", core::mem::discriminant(other)),
                })
                .collect()
        };
        let mut reference = shape(&within);
        let over_shape = shape(&over);
        // The 819-record function is the 818-record one plus one more record.
        reference.truncate(818 * 5);
        assert_eq!(over_shape[..818 * 5].to_vec(), reference);
    }

    /// #2120: register identities used by a literal-only aggregate grow with
    /// the number of simultaneously live items (each item stays live until
    /// `MakeSequence`), not with the total number of constants loaded. 2000
    /// four-field records needed 10,001 registers before #2120.
    #[test]
    fn issue_2120_literal_aggregate_registers_track_live_items_not_constants() {
        let items: Vec<String> = (0..2000)
            .map(|i| format!("R {{ a: {i}, b: 1, c: 2, d: 3 }}"))
            .collect();
        let src = format!(
            "record R {{\n a: i32,\n b: i32,\n c: i32,\n d: i32,\n}}\n\
             fn data() -> Sequence(R) {{\n let xs: Sequence(R) = [{}];\n return xs;\n}}\n\
             fn main() {{\n return;\n}}\n",
            items.join(", ")
        );
        let ir = compile_program_to_ir(&src).expect("large literal aggregate lowers");
        let data = ir.iter().find(|f| f.name == "data").expect("data fn");
        let mut max_reg = 0u16;
        for instr in &data.instrs {
            let regs: Vec<u16> = match instr {
                IrInstr::LoadI32 { dst, .. } => vec![*dst],
                IrInstr::MakeRecord { dst, items, .. } | IrInstr::MakeSequence { dst, items } => {
                    let mut regs = items.clone();
                    regs.push(*dst);
                    regs
                }
                IrInstr::StoreVar { src, .. } => vec![*src],
                IrInstr::LoadVar { dst, .. } => vec![*dst],
                IrInstr::Ret { src } => src.iter().copied().collect(),
                other => panic!("unexpected instruction in literal-only function: {other:?}"),
            };
            max_reg = max_reg.max(regs.into_iter().max().unwrap_or(0));
        }
        // r0 sequence destination, r1..=r2000 live item results, and the last
        // item's four field loads in r2001..=r2004.
        assert_eq!(max_reg, 2004);
    }

    /// #2120: an aggregate with any operand that is not a literal keeps the
    /// pre-#2120 lowering - operands first, destination allocated last, and
    /// no register reclaimed.
    #[test]
    fn issue_2120_non_literal_aggregate_lowering_is_unchanged() {
        let src = r#"
            record R {
                a: i32,
                b: i32,
            }
            fn data(x: i32) -> R {
                let r: R = R { a: x, b: 1 };
                return r;
            }
            fn main() {
                return;
            }
        "#;
        let ir = compile_program_to_ir(src).expect("non-literal record lowers");
        let data = ir.iter().find(|f| f.name == "data").expect("data fn");
        let (dst, items) = data
            .instrs
            .iter()
            .find_map(|instr| match instr {
                IrInstr::MakeRecord { dst, items, .. } => Some((*dst, items.clone())),
                _ => None,
            })
            .expect("MakeRecord");
        assert!(
            items.iter().all(|item| *item < dst),
            "destination must still follow its operands: dst={dst} items={items:?}"
        );
    }

    #[test]
    fn fnd_022_contract_result_in_sequence_index_lowers_successfully() {
        let src = r#"
            fn first(items: Sequence(i32)) -> Sequence(i32)
                ensures(result[0] == items[0])
            {
                return items;
            }
            fn main() {
                return;
            }
        "#;
        compile_program_to_ir(src)
            .expect("contract clause with sequence index on result should lower");
    }

    #[test]
    fn fnd_346_qtruth_statement_call_lowers_to_explicit_instr() {
        let src = r#"
            fn main() {
                qtruth_and(T, F);
                qtruth_or(T, F);
                qtruth_not(T);
                qtruth_impl(T, F);
                return;
            }
        "#;
        let ir = compile_program_to_ir(src).expect("qtruth statement calls should lower");
        let main = ir.iter().find(|f| f.name == "main").expect("main fn");
        assert!(main
            .instrs
            .iter()
            .any(|i| matches!(i, IrInstr::QTruthAnd { .. })));
        assert!(main
            .instrs
            .iter()
            .any(|i| matches!(i, IrInstr::QTruthOr { .. })));
        assert!(main
            .instrs
            .iter()
            .any(|i| matches!(i, IrInstr::QTruthNot { .. })));
        assert!(main
            .instrs
            .iter()
            .any(|i| matches!(i, IrInstr::QTruthImpl { .. })));
        assert!(!main
            .instrs
            .iter()
            .any(|i| matches!(i, IrInstr::Call { name, .. } if name.starts_with("qtruth_"))));
    }
}

#[cfg(test)]
mod pb05_ir_safety_tests {
    use super::*;
    use crate::passes::run_default_opt_passes;
    use sm_format::semcode_decode::{
        decode_semcode_envelope, MAX_DEBUG_SYMBOLS_PER_FUNCTION, MAX_FUNCTIONS,
        MAX_STRINGS_PER_FUNCTION, MAX_STRING_LEN,
    };

    fn func(name: &str, instrs: Vec<IrInstr>) -> IrFunction {
        IrFunction {
            name: name.to_string(),
            instrs,
            ownership_events: Vec::new(),
            params: Vec::new(),
        }
    }

    fn ret() -> IrInstr {
        IrInstr::Ret { src: None }
    }

    // #1708: checked allocation; same behaviour in every build profile.
    #[test]
    fn register_allocation_fails_closed_at_identity_exhaustion() {
        let mut next = u16::MAX - 1;
        assert_eq!(alloc(&mut next).expect("last identity"), u16::MAX - 1);
        let err = alloc(&mut next).expect_err("exhausted");
        assert!(err.message.contains("IR register allocation exhausted"));
        assert_eq!(
            next,
            u16::MAX,
            "a failed allocation does not wrap the counter"
        );
        assert!(alloc(&mut next).is_err(), "stays exhausted, never reuses 0");
        // A real lowering helper propagates the failure.
        let mut next = u16::MAX;
        let mut out = Vec::new();
        let err = lower_impossible_match_trap("L".to_string(), &mut next, &mut out)
            .expect_err("lowering must fail closed");
        assert!(err.message.contains("exhausted"));
    }

    // #1713: closure helper names are injective over parent identities.
    #[test]
    fn closure_helper_names_are_injective() {
        let name = |parent: &str| {
            let mut state = ClosureLoweringState {
                generics: GenericContext::default(),
                parent_fn_name: parent.to_string(),
                next_closure_id: 0,
                lifted_funcs: Vec::new(),
                reclaim_literal_aggregate_registers: false,
                reclaim_lifted: BTreeSet::new(),
                held_left_literals: Vec::new(),
                register_peak: 0,
                share_aggregate_constants: false,
                base_order_oracle: false,
                share_budget: 0,
                spill_left_literals: BTreeSet::new(),
                spill_requests: BTreeSet::new(),
                unspillable_left_literals: BTreeSet::new(),
                spill_used_names: Vec::new(),
                spill_slot_candidates: BTreeMap::new(),
                spill_slot_names: Vec::new(),
                impls: Vec::new(),
            };
            next_closure_function_name(&mut state)
        };
        let parents = [
            "__impl::A::B_C::D",
            "__impl::A_B::C::D",
            "__impl::A::B::C_D",
            "a::b",
            "a_b",
            "a__b",
            "main",
        ];
        let names: std::collections::BTreeSet<String> = parents.iter().map(|p| name(p)).collect();
        assert_eq!(names.len(), parents.len(), "{names:?}");
        assert_eq!(name("main"), "__closure_4smain_0");
        assert_eq!(
            name("__impl::A::B_C::D"),
            name("__impl::A::B_C::D"),
            "deterministic"
        );
    }

    // #1713 defense in depth: no duplicate function names in one artifact.
    #[test]
    fn duplicate_function_names_are_a_producer_error() {
        let err = emit_ir_to_semcode(&[func("f", vec![ret()]), func("f", vec![ret()])], false)
            .expect_err("duplicate");
        assert!(err.message.contains("duplicate function name 'f'"));
    }

    // #1728: producer success implies decoder acceptance for every
    // producer-controlled structural maximum (constants from sm-format).
    #[test]
    fn producer_honours_format_owned_structural_limits() {
        let emit_ok = |funcs: &[IrFunction], dbg: bool| {
            let bytes = emit_ir_to_semcode(funcs, dbg).expect("at limit emits");
            decode_semcode_envelope(&bytes).expect("at limit decodes");
        };
        let fns = |n: usize| -> Vec<IrFunction> {
            (0..n)
                .map(|i| func(&format!("f{i}"), vec![ret()]))
                .collect()
        };
        emit_ok(&fns(MAX_FUNCTIONS), false);
        assert!(emit_ir_to_semcode(&fns(MAX_FUNCTIONS + 1), false).is_err());

        emit_ok(&[func(&"n".repeat(MAX_STRING_LEN), vec![ret()])], false);
        assert!(
            emit_ir_to_semcode(&[func(&"n".repeat(MAX_STRING_LEN + 1), vec![ret()])], false)
                .is_err()
        );

        let texts = |n: usize, len: usize| -> IrFunction {
            let mut instrs: Vec<IrInstr> = (0..n)
                .map(|i| IrInstr::LoadText {
                    dst: 0,
                    val: format!("{i:0>width$}", width = len),
                })
                .collect();
            instrs.push(ret());
            func("main", instrs)
        };
        emit_ok(&[texts(MAX_STRINGS_PER_FUNCTION, 4)], false);
        assert!(emit_ir_to_semcode(&[texts(MAX_STRINGS_PER_FUNCTION + 1, 4)], false).is_err());
        emit_ok(&[texts(1, MAX_STRING_LEN)], false);
        assert!(emit_ir_to_semcode(&[texts(1, MAX_STRING_LEN + 1)], false).is_err());

        let instrs = |n: usize| -> IrFunction {
            let mut v: Vec<IrInstr> = (0..n - 1)
                .map(|_| IrInstr::LoadBool { dst: 0, val: true })
                .collect();
            v.push(ret());
            func("main", v)
        };
        emit_ok(&[instrs(MAX_DEBUG_SYMBOLS_PER_FUNCTION)], true);
        assert!(emit_ir_to_semcode(&[instrs(MAX_DEBUG_SYMBOLS_PER_FUNCTION + 1)], true).is_err());
    }

    fn opt(instrs: Vec<IrInstr>) -> Vec<IrInstr> {
        let mut fs = vec![func("main", instrs)];
        run_default_opt_passes(&mut fs).expect("opt");
        fs.remove(0).instrs
    }

    // #1711: one exhaustive barrier classifier; constant state never crosses
    // a barrier.
    #[test]
    fn crystalfold_clears_constant_state_at_every_barrier() {
        use crate::passes::crystalfold::is_crystalfold_barrier;
        let barriers = [
            IrInstr::GateWrite {
                device_id: 0,
                port: 0,
                src: 9,
            },
            IrInstr::PulseEmit { signal: "s".into() },
            IrInstr::StateUpdate {
                key: "k".into(),
                src: 9,
            },
            IrInstr::EventPost { signal: "s".into() },
            IrInstr::GateRead {
                dst: 9,
                device_id: 0,
                port: 0,
            },
            IrInstr::StateQuery {
                dst: 9,
                key: "k".into(),
            },
            IrInstr::ClockRead { dst: 9 },
            IrInstr::Assert {
                cond: 9,
                origin: AssertOrigin::Synthetic,
            },
        ];
        for barrier in barriers {
            assert!(is_crystalfold_barrier(&barrier), "{barrier:?}");
            let out = opt(vec![
                IrInstr::LoadI32 { dst: 1, val: 5 },
                barrier.clone(),
                IrInstr::AddI32 {
                    dst: 2,
                    lhs: 1,
                    rhs: 1,
                },
                IrInstr::Ret { src: Some(2) },
            ]);
            assert!(
                out.iter().any(|i| matches!(i, IrInstr::AddI32 { .. })),
                "constant folded across {barrier:?}: {out:?}"
            );
        }
        assert!(!is_crystalfold_barrier(&IrInstr::LoadI32 {
            dst: 0,
            val: 1
        }));
    }

    // #1729: one-sided identities/annihilators never erase a runtime check;
    // fully known, well-typed operands still fold.
    #[test]
    fn crystalfold_never_folds_away_an_unproven_operand() {
        let keeps = |op: IrInstr, a: IrInstr, b: IrInstr| {
            let out = opt(vec![a, b, op.clone(), IrInstr::Ret { src: Some(3) }]);
            assert!(
                out.iter()
                    .any(|i| core::mem::discriminant(i) == core::mem::discriminant(&op)),
                "{op:?}: {out:?}"
            );
        };
        let b_false = IrInstr::LoadBool { dst: 1, val: false };
        let b_true = IrInstr::LoadBool { dst: 1, val: true };
        let i32_ = IrInstr::LoadI32 { dst: 2, val: 1 };
        keeps(
            IrInstr::BoolAnd {
                dst: 3,
                lhs: 1,
                rhs: 2,
            },
            b_false.clone(),
            i32_.clone(),
        );
        keeps(
            IrInstr::BoolOr {
                dst: 3,
                lhs: 1,
                rhs: 2,
            },
            b_true.clone(),
            i32_.clone(),
        );
        keeps(
            IrInstr::QAnd {
                dst: 3,
                lhs: 1,
                rhs: 2,
            },
            IrInstr::LoadQ {
                dst: 1,
                val: QuadVal::N,
            },
            i32_.clone(),
        );
        keeps(
            IrInstr::QOr {
                dst: 3,
                lhs: 1,
                rhs: 2,
            },
            IrInstr::LoadQ {
                dst: 1,
                val: QuadVal::S,
            },
            i32_.clone(),
        );
        keeps(
            IrInstr::AddI32 {
                dst: 3,
                lhs: 2,
                rhs: 1,
            },
            IrInstr::LoadI32 { dst: 1, val: 0 },
            IrInstr::LoadBool { dst: 2, val: true },
        );
        // Two-sided, well-typed folds remain.
        let out = opt(vec![
            b_false,
            IrInstr::LoadBool { dst: 2, val: true },
            IrInstr::BoolAnd {
                dst: 3,
                lhs: 1,
                rhs: 2,
            },
            IrInstr::Ret { src: Some(3) },
        ]);
        assert!(
            out.contains(&IrInstr::LoadBool { dst: 3, val: false }),
            "{out:?}"
        );
    }

    // #1723: StructuralCleanup never drops a LoadVar.
    #[test]
    fn structural_cleanup_keeps_every_loadvar() {
        let out = opt(vec![
            IrInstr::LoadVar {
                dst: 1,
                name: "missing".into(),
            },
            IrInstr::LoadVar {
                dst: 1,
                name: "valid".into(),
            },
            IrInstr::Ret { src: Some(1) },
        ]);
        assert_eq!(
            out.iter()
                .filter(|i| matches!(i, IrInstr::LoadVar { .. }))
                .count(),
            2,
            "{out:?}"
        );
    }
}

/// SEP-W4: the portable width code of an integer family (see `rev32_builtin`).
fn int_family_code(ty: &Type) -> u32 {
    match ty {
        Type::I32 => 3,
        Type::U32 => 7,
        Type::Int(kind) => kind.code(),
        _ => 0,
    }
}

/// SEP-W4: `$int_const(code, hi, lo)`, the two's-complement bit pattern of
/// `value` split into u32 halves.
fn emit_int_const(
    kind: IntKind,
    value: i128,
    next: &mut u16,
    out: &mut Vec<IrInstr>,
) -> Result<(u16, Type), FrontendError> {
    if !kind.contains(value) {
        return Err(FrontendError {
            detail: None,
            pos: 0,
            message: format!(
                "integer literal {value} is out of range for {}",
                kind.name()
            ),
        });
    }
    let bits = if kind.is_signed() {
        value as i64 as u64
    } else {
        value as u64
    };
    let mut args = Vec::with_capacity(3);
    for val in [kind.code(), (bits >> 32) as u32, bits as u32] {
        let dst = alloc(next)?;
        out.push(IrInstr::LoadU32 { dst, val });
        args.push(dst);
    }
    let dst = alloc(next)?;
    out.push(IrInstr::Call {
        dst: Some(dst),
        name: "$int_const".to_string(),
        args,
    });
    Ok((dst, Type::Int(kind)))
}

/// #2136: makes the last instruction of a lowered literal write `to` instead
/// of `from`. A literal's result is always written by its last instruction;
/// `false` (nothing changed) for any other shape.
fn redirect_last_dst(instrs: &mut [IrInstr], from: u16, to: u16) -> bool {
    let dst = match instrs.last_mut() {
        Some(
            IrInstr::LoadI32 { dst, .. }
            | IrInstr::LoadU32 { dst, .. }
            | IrInstr::LoadF64 { dst, .. }
            | IrInstr::LoadFx { dst, .. }
            | IrInstr::SubI32 { dst, .. }
            | IrInstr::SubFx { dst, .. }
            | IrInstr::SubF64 { dst, .. }
            | IrInstr::Call { dst: Some(dst), .. },
        ) => dst,
        _ => return false,
    };
    if *dst != from {
        return false;
    }
    *dst = to;
    true
}

#[cfg(test)]
mod issue_2136_eval_order_tests {
    use super::*;
    use sm_front::parse_program;

    /// Lowers `main` without the front-end checker, whose time is exponential
    /// in the depth of a right-nested literal chain on this base.
    fn lower_main(src: &str) -> Vec<IrInstr> {
        let program = parse_program(src).expect("parse");
        let fn_table = build_fn_table(&program).expect("fn table");
        let records = build_record_table(&program).expect("records");
        let adts = build_adt_table(&program).expect("adts");
        let main = program
            .functions
            .iter()
            .find(|func| program.arena.symbol_name(func.name) == "main")
            .expect("main");
        lower_function_to_ir_with_tables(
            main,
            &program.arena,
            &fn_table,
            &records,
            &adts,
            &program.impls,
            GenericContext::default(),
        )
        .expect("lower main")
        .primary
        .instrs
    }

    fn calls(instrs: &[IrInstr]) -> Vec<&str> {
        instrs
            .iter()
            .filter_map(|instr| match instr {
                IrInstr::Call { name, .. } => Some(name.as_str()),
                _ => None,
            })
            .collect()
    }

    /// `1 + (1 + (... + f()))`, 300 levels deep with an i64 peer: lowering
    /// visits each operand once (a second lowering of the right side per
    /// level would be exponential and never finish), the instruction count is
    /// exactly linear, and every literal's `$int_const` precedes the call.
    /// Only the instruction count is linear: each held literal is spliced in
    /// front of its right operand's instructions, which moves them, so the
    /// lowering time grows with depth times size (quadratic in depth here).
    #[test]
    fn deep_left_literal_chain_lowers_once() {
        const DEPTH: usize = 300;
        let mut expr = "f()".to_string();
        for _ in 0..DEPTH {
            expr = format!("1 + ({expr})");
        }
        let src = format!(
            "fn f() -> i64 {{ return 1i64; }}\nfn main() {{ let x = {expr}; let _ = x; return; }}\n"
        );
        let handle = std::thread::Builder::new()
            .stack_size(256 << 20)
            .spawn(move || lower_main(&src))
            .expect("spawn");
        let instrs = handle.join().expect("lowering thread");
        let calls = calls(&instrs);
        let mut expected = vec!["$int_const"; DEPTH];
        expected.push("f");
        expected.extend(vec!["$int_add"; DEPTH]);
        assert_eq!(calls, expected);
        // Per level: three `LOAD_U32` and the `$int_const` call, then the add.
        let loads = instrs
            .iter()
            .filter(|instr| matches!(instr, IrInstr::LoadU32 { .. }))
            .count();
        assert_eq!(loads, 3 * DEPTH);
    }

    /// The literal keeps the register it was given before the right operand
    /// was lowered, and its `$int_const` arguments are fresh registers.
    #[test]
    fn left_literal_register_precedes_the_right_operand() {
        let instrs = lower_main(
            "fn f() -> i64 { return 1i64; }\nfn main() { let x = 7 + f(); let _ = x; return; }\n",
        );
        let pos = |want: &str| {
            instrs
                .iter()
                .position(|instr| matches!(instr, IrInstr::Call { name, .. } if name == want))
                .expect(want)
        };
        let (konst, call, add) = (pos("$int_const"), pos("f"), pos("$int_add"));
        assert!(konst < call && call < add, "{instrs:?}");
        let (IrInstr::Call { dst: Some(lit), .. }, IrInstr::Call { dst: Some(rhs), .. }) =
            (&instrs[konst], &instrs[call])
        else {
            panic!("{instrs:?}");
        };
        assert!(lit < rhs, "literal r{lit} must be allocated before r{rhs}");
        let IrInstr::Call { args, .. } = &instrs[add] else {
            panic!("{instrs:?}");
        };
        assert_eq!(args, &vec![*lit, *rhs]);
    }
}

/// #2136 route E: the shapes a spilled left literal may take, and the slot
/// names that may be reused. Anything else must be refused, never given a
/// new string.
#[cfg(test)]
mod issue_2136_spill_shape_tests {
    use super::*;

    fn wide(floor: u16) -> Vec<IrInstr> {
        let mut instrs: Vec<IrInstr> = (0..3)
            .map(|i| IrInstr::LoadU32 {
                dst: floor + i,
                val: u32::from(i) + 4,
            })
            .collect();
        instrs.push(IrInstr::Call {
            dst: Some(floor + 3),
            name: "$int_const".to_string(),
            args: vec![floor, floor + 1, floor + 2],
        });
        instrs
    }

    #[test]
    fn only_the_lowered_wide_literal_shape_is_replayed() {
        assert!(replayable_wide_literal(&wide(10), 13, 10));
        // Loads below the floor would rewrite a register live across the
        // right operand.
        assert!(!replayable_wide_literal(&wide(10), 13, 11));
        // Any other callee, result register or extra instruction is refused.
        let mut other = wide(10);
        if let Some(IrInstr::Call { name, .. }) = other.last_mut() {
            *name = "$int_neg".to_string();
        }
        assert!(!replayable_wide_literal(&other, 13, 10));
        assert!(!replayable_wide_literal(&wide(10), 12, 10));
        let mut no_dst = wide(10);
        if let Some(IrInstr::Call { dst, .. }) = no_dst.last_mut() {
            *dst = None;
        }
        assert!(!replayable_wide_literal(&no_dst, 13, 10));
        let mut extra = wide(10);
        extra.insert(
            1,
            IrInstr::SubI32 {
                dst: 11,
                lhs: 10,
                rhs: 10,
            },
        );
        assert!(!replayable_wide_literal(&extra, 13, 10));
        let mut far_arg = wide(10);
        if let Some(IrInstr::Call { args, .. }) = far_arg.last_mut() {
            args[0] = 2;
        }
        assert!(!replayable_wide_literal(&far_arg, 13, 10));
        assert!(!replayable_wide_literal(&wide(10)[3..], 13, 10));
        assert!(!replayable_wide_literal(&[], 13, 10));
    }

    fn load(dst: u16, val: u32) -> IrInstr {
        IrInstr::LoadU32 { dst, val }
    }

    fn int_const(dst: u16, args: Vec<u16>) -> IrInstr {
        IrInstr::Call {
            dst: Some(dst),
            name: "$int_const".to_string(),
            args,
        }
    }

    /// Replay is allowed for exactly what `emit_int_const` writes: three
    /// `LoadU32` into `floor`, `floor + 1`, `floor + 2`, then the call on those
    /// registers in that order into `floor + 3 == result`. Each shape below
    /// was accepted by the looser guard of `5f315b5` (review probe); none of
    /// them is produced by the lowering, and none may be replayed.
    #[test]
    fn replay_requires_the_exact_producer_shape() {
        // The producer's own output, for every wide kind, is accepted.
        for kind in IntKind::ALL {
            let mut next = 10;
            let mut out = Vec::new();
            let (result, _) = emit_int_const(kind, 1, &mut next, &mut out).expect("in range");
            assert_eq!(result, 13);
            assert!(replayable_wide_literal(&out, result, 10), "{kind:?}");
        }
        let canonical = vec![
            load(10, 4),
            load(11, 0),
            load(12, 7),
            int_const(13, vec![10, 11, 12]),
        ];
        assert!(replayable_wide_literal(&canonical, 13, 10));
        let malformed: [(&str, Vec<IrInstr>); 7] = [
            (
                "a load removed: the call reads a register nothing wrote",
                vec![load(10, 4), load(12, 7), int_const(13, vec![10, 11, 12])],
            ),
            (
                "one register loaded twice",
                vec![
                    load(10, 4),
                    load(10, 4),
                    load(11, 0),
                    load(12, 7),
                    int_const(13, vec![10, 11, 12]),
                ],
            ),
            (
                "a fourth load",
                vec![
                    load(10, 4),
                    load(11, 0),
                    load(12, 7),
                    load(12, 9),
                    int_const(13, vec![10, 11, 12]),
                ],
            ),
            (
                "another load family",
                vec![
                    IrInstr::LoadI32 { dst: 10, val: 4 },
                    load(11, 0),
                    load(12, 7),
                    int_const(13, vec![10, 11, 12]),
                ],
            ),
            (
                "arguments permuted",
                vec![
                    load(10, 4),
                    load(11, 0),
                    load(12, 7),
                    int_const(13, vec![12, 10, 11]),
                ],
            ),
            (
                "one load and a one-argument call",
                vec![load(12, 7), int_const(13, vec![12])],
            ),
            (
                "the call reads a register no load wrote",
                vec![load(10, 4), load(11, 0), int_const(13, vec![10, 11, 12])],
            ),
        ];
        for (name, instrs) in &malformed {
            assert!(!replayable_wide_literal(instrs, 13, 10), "{name}");
        }
        // Loads out of order, or not starting at the floor.
        let swapped = vec![
            load(11, 0),
            load(10, 4),
            load(12, 7),
            int_const(13, vec![10, 11, 12]),
        ];
        assert!(!replayable_wide_literal(&swapped, 13, 10));
        assert!(!replayable_wide_literal(&canonical, 13, 9));
        // Register arithmetic is checked: no wrap at the top of the range.
        let top = u16::MAX - 2;
        let wrapped = vec![
            load(top, 4),
            load(top + 1, 0),
            load(top + 2, 7),
            int_const(0, vec![top, top + 1, top + 2]),
        ];
        assert!(!replayable_wide_literal(&wrapped, 0, top));
    }

    #[test]
    fn only_i32_constants_are_reloaded() {
        let one = [IrInstr::LoadI32 { dst: 7, val: 5 }];
        assert!(matches!(
            rematerialized_constant(&one, 7),
            Some(IrInstr::LoadI32 { dst: 7, val: 5 })
        ));
        assert!(rematerialized_constant(&one, 8).is_none());
        // `- -5`, folded.
        let negated = [
            IrInstr::LoadI32 { dst: 20, val: 5 },
            IrInstr::LoadI32 { dst: 21, val: 0 },
            IrInstr::SubI32 {
                dst: 22,
                lhs: 21,
                rhs: 20,
            },
            IrInstr::LoadI32 { dst: 23, val: 0 },
            IrInstr::SubI32 {
                dst: 7,
                lhs: 23,
                rhs: 22,
            },
        ];
        assert!(matches!(
            rematerialized_constant(&negated, 7),
            Some(IrInstr::LoadI32 { dst: 7, val: 5 })
        ));
        // An fx negation, a call or a wide literal is not an i32 constant.
        let fx = [
            IrInstr::LoadFx { dst: 20, val: 5 },
            IrInstr::LoadFx { dst: 21, val: 0 },
            IrInstr::SubFx {
                dst: 7,
                lhs: 21,
                rhs: 20,
            },
        ];
        assert!(rematerialized_constant(&fx, 7).is_none());
        assert!(rematerialized_constant(&wide(4), 7).is_none());
        let call = [IrInstr::Call {
            dst: Some(7),
            name: "f".to_string(),
            args: vec![],
        }];
        assert!(rematerialized_constant(&call, 7).is_none());
    }

    fn call(name: &str) -> IrInstr {
        IrInstr::Call {
            dst: Some(0),
            name: name.to_string(),
            args: vec![],
        }
    }

    fn label(name: &str) -> IrInstr {
        IrInstr::Label {
            name: name.to_string(),
        }
    }

    #[test]
    fn slot_names_come_only_from_calls_o1_keeps() {
        let jmp = IrInstr::Jmp {
            label: "B".to_string(),
        };
        let instrs = vec![
            call("live"),
            IrInstr::Ret { src: None },
            call("dead_after_ret"),
            call("both"),
            label("A"),
            call("both"),
            jmp,
            call("dead_after_jmp"),
            label("B"),
            IrInstr::StoreVar {
                name: "local".to_string(),
                src: 0,
                activation_site: None,
                write_site: None,
            },
            call("local"),
            label("C"),
            IrInstr::Ret { src: None },
            label("D"),
            call("after_label"),
        ];
        let function = IrFunction {
            name: "main".to_string(),
            instrs,
            ownership_events: Vec::new(),
            params: Vec::new(),
        };
        assert_eq!(
            spill_slot_candidates(&function),
            vec![
                "after_label".to_string(),
                "both".to_string(),
                "live".to_string()
            ]
        );
    }
}
