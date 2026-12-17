#![allow(clippy::len_without_is_empty)]
#![cfg_attr(not(feature = "std"), no_std)]

#[cfg(any(feature = "alloc", feature = "std"))]
extern crate alloc;

#[cfg(any(feature = "alloc", feature = "std"))]
use alloc::collections::BTreeMap;
#[cfg(any(feature = "alloc", feature = "std"))]
use alloc::string::{String, ToString};
#[cfg(any(feature = "alloc", feature = "std"))]
use alloc::vec::Vec;

#[cfg(any(feature = "alloc", feature = "std"))]
pub mod hello_observation_sink;

#[cfg(any(feature = "alloc", feature = "std"))]
#[derive(Debug, Clone, PartialEq)]
pub struct RecordCarrier<T> {
    pub type_name: String,
    pub slots: Vec<T>,
}

#[cfg(any(feature = "alloc", feature = "std"))]
#[derive(Debug, Clone, PartialEq)]
pub struct AdtCarrier<T> {
    pub type_name: String,
    pub variant_name: String,
    pub tag: u16,
    pub payload: Vec<T>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SymbolId(pub u32);

impl SymbolId {
    pub const fn new(raw: u32) -> Self {
        Self(raw)
    }

    pub const fn raw(self) -> u32 {
        self.0
    }
}

#[cfg(any(feature = "alloc", feature = "std"))]
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AccessPath {
    pub root: SymbolId,
    pub components: Vec<PathComponent>,
}

#[cfg(any(feature = "alloc", feature = "std"))]
impl AccessPath {
    pub fn new(root: SymbolId) -> Self {
        Self {
            root,
            components: Vec::new(),
        }
    }

    pub fn tuple_index(&self, index: u16) -> Self {
        let mut components = self.components.clone();
        components.push(PathComponent::TupleIndex(index));
        Self {
            root: self.root,
            components,
        }
    }

    pub fn sequence_index_static(&self, index: u32) -> Self {
        let mut components = self.components.clone();
        components.push(PathComponent::SequenceIndexStatic(index));
        Self {
            root: self.root,
            components,
        }
    }

    pub fn field(&self, name: SymbolId) -> Self {
        let mut components = self.components.clone();
        components.push(PathComponent::Field(name));
        Self {
            root: self.root,
            components,
        }
    }

    pub fn adt_payload(&self, variant: SymbolId, index: u16) -> Self {
        let mut components = self.components.clone();
        components.push(PathComponent::AdtPayload { variant, index });
        Self {
            root: self.root,
            components,
        }
    }
}

/// #1725 (FA-04-019) follow-up finding, verified by direct inspection of
/// every consumer in `sm-vm`: `Field`'s and `AdtPayload::variant`'s
/// `SymbolId` are used *exclusively* as opaque, root-gated equality keys
/// inside `access_paths_overlap` (`lhs.components == rhs.components` after
/// `lhs.root == rhs.root` already holds) - unlike `AccessPath.root`
/// pre-#1725, they are never resolved through `RuntimeSymbolTable`/
/// `vm.symbols`, never used as an index into any table, and never
/// displayed. Because the overlap check is root-gated first, a field or
/// variant spelling colliding with an unrelated one on a *different* root
/// (e.g. two distinct record types both declaring a `value` field) can
/// never produce a false conflict - only same-root component paths are
/// ever compared, and within one root's own record/ADT type every field or
/// variant spelling is unique by construction. This is a materially
/// different, already-sound property from root identity, which #1725
/// repairs because roots *are* resolved through a table. See
/// `field_symbol_collision_across_unrelated_record_types_does_not_false_conflict`
/// in `tests/own0_root_identity_e2e.rs` for the proof.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum PathComponent {
    TupleIndex(u16),
    Field(SymbolId),
    AdtPayload { variant: SymbolId, index: u16 },
    SequenceIndexStatic(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecutionContext {
    PureCompute,
    VerifiedLocal,
    RuleExecution,
    KernelBound,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuotaKind {
    Steps,
    Calls,
    StackDepth,
    Frames,
    Registers,
    SymbolTable,
    EffectCalls,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuotaExceeded {
    pub kind: QuotaKind,
    pub limit: usize,
    pub used: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeTrap {
    AssertionFailed,
    BorrowWriteConflict,
    DivisionByZero,
    ArithmeticOverflow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RuntimeQuotas {
    pub max_steps: usize,
    pub max_calls: usize,
    pub max_stack_depth: usize,
    pub max_frames: usize,
    pub max_registers: usize,
    pub max_symbol_table: usize,
    pub max_effect_calls: usize,
    /// Per-function debug-symbol-table admission limit, enforced by
    /// `sm-verify::verify_function_code` against `env.debug_symbols.len()`.
    /// Not a `QuotaKind` member: never charged by `sm-vm`, never surfaces
    /// as `RuntimeError::QuotaExceeded`. Kept on `RuntimeQuotas` only for
    /// compatibility with existing per-profile admission plumbing (#1760).
    pub max_debug_symbols_per_function: usize,
}

impl RuntimeQuotas {
    pub const fn verified_local() -> Self {
        Self {
            max_steps: 100_000,
            max_calls: 16_384,
            max_stack_depth: 256,
            max_frames: 256,
            max_registers: 4_096,
            max_symbol_table: 16_384,
            max_effect_calls: 1_024,
            max_debug_symbols_per_function: 8_192,
        }
    }

    pub const fn pure_compute() -> Self {
        Self {
            max_steps: 100_000,
            max_calls: 16_384,
            max_stack_depth: 256,
            max_frames: 256,
            max_registers: 4_096,
            max_symbol_table: 16_384,
            max_effect_calls: 0,
            max_debug_symbols_per_function: 4_096,
        }
    }

    pub const fn kernel_bound() -> Self {
        Self {
            max_steps: 250_000,
            max_calls: 32_768,
            max_stack_depth: 256,
            max_frames: 256,
            max_registers: 8_192,
            max_symbol_table: 16_384,
            max_effect_calls: 4_096,
            max_debug_symbols_per_function: 16_384,
        }
    }

    pub fn exceed(self, kind: QuotaKind, used: usize) -> Option<QuotaExceeded> {
        let limit = match kind {
            QuotaKind::Steps => self.max_steps,
            QuotaKind::Calls => self.max_calls,
            QuotaKind::StackDepth => self.max_stack_depth,
            QuotaKind::Frames => self.max_frames,
            QuotaKind::Registers => self.max_registers,
            QuotaKind::SymbolTable => self.max_symbol_table,
            QuotaKind::EffectCalls => self.max_effect_calls,
        };
        (used > limit).then_some(QuotaExceeded { kind, limit, used })
    }
}

impl Default for RuntimeQuotas {
    fn default() -> Self {
        Self::verified_local()
    }
}

/// SHF-R (#2030): upper bound for an explicit `max_steps` override in the
/// opt-in `trusted-compiler` envelope. Experimental contract candidate for
/// explicitly selected local execution; it bounds instruction count only,
/// not heap usage or wall-clock time (see `docs/spec/quotas.md`).
pub const TRUSTED_COMPILER_MAX_STEPS: u64 = 200_000_000;

/// SHF-R (#2030): upper bound for an explicit `max_frames` override in the
/// opt-in `trusted-compiler` envelope. `max_stack_depth` follows the frame
/// override.
pub const TRUSTED_COMPILER_MAX_FRAMES: u64 = 1_024;

/// P3 experimental explicit Calls ceiling; also bounded by effective Steps.
/// This is a count bound, not a heap or wall-clock bound.
pub const TRUSTED_COMPILER_MAX_CALLS: u64 = 200_000_000;

/// Separate from `QuotaOverrideError` to preserve existing exhaustive matches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallsOverrideError {
    OutOfRange { value: u64 },
    ExceedsSteps { value: u64, max_steps: usize },
}

/// A rejected `trusted-compiler` quota override. Carries the offending
/// value so callers can render a deterministic diagnostic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuotaOverrideError {
    StepsOutOfRange { value: u64 },
    FramesOutOfRange { value: u64 },
}

impl RuntimeQuotas {
    /// Applies an explicit P3 Calls override to an already selected envelope.
    /// Only Calls changes. The CLI restricts this to `trusted-compiler`;
    /// this method grants no capabilities or caller authentication.
    pub fn with_trusted_compiler_calls(mut self, value: u64) -> Result<Self, CallsOverrideError> {
        if value == 0 || value > TRUSTED_COMPILER_MAX_CALLS {
            return Err(CallsOverrideError::OutOfRange { value });
        }
        if value > self.max_steps as u64 {
            return Err(CallsOverrideError::ExceedsSteps {
                value,
                max_steps: self.max_steps,
            });
        }
        self.max_calls = value as usize;
        Ok(self)
    }

    /// SHF-R (#2030): the `trusted-compiler` envelope.
    ///
    /// Starts from `verified_local()` and applies only the explicit
    /// overrides: `max_steps`, and `max_frames` together with
    /// `max_stack_depth`. With no overrides the result equals
    /// `verified_local()` exactly. Every other field - in particular
    /// `max_calls`, `max_effect_calls` and the admission-relevant
    /// `max_registers` / `max_symbol_table` /
    /// `max_debug_symbols_per_function` - is never changed, so verifier
    /// admission of the same bytes is identical under this envelope.
    pub fn trusted_compiler(
        max_steps: Option<u64>,
        max_frames: Option<u64>,
    ) -> Result<Self, QuotaOverrideError> {
        let mut quotas = Self::verified_local();
        if let Some(value) = max_steps {
            if value == 0 || value > TRUSTED_COMPILER_MAX_STEPS {
                return Err(QuotaOverrideError::StepsOutOfRange { value });
            }
            quotas.max_steps = value as usize;
        }
        if let Some(value) = max_frames {
            if value == 0 || value > TRUSTED_COMPILER_MAX_FRAMES {
                return Err(QuotaOverrideError::FramesOutOfRange { value });
            }
            quotas.max_frames = value as usize;
            quotas.max_stack_depth = value as usize;
        }
        Ok(quotas)
    }
}

/// SEP-W5 / S12-04 (G4-5b): deterministic host-effect latency classes for
/// `CostModel::CalibratedV4Effects`. Every admitted application host builtin
/// belongs to exactly one class; Step charges depend only on the class and
/// deterministic byte payload length (never on host clock or OS timing).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostEffectClass {
    /// `args_read`, `stdin_read_text`, `time_duration_ms`, `stdout_write`.
    InMemory,
    /// `stderr_write`.
    Stderr,
    /// `path_inspect`.
    PathInspect,
    /// `fs_read_text`.
    FsRead,
    /// `fs_write_text`.
    FsWrite,
}

/// SEP-W5 / GAP-04: versioned Step accounting (`docs/spec/cost_model_v2.md`).
/// The legacy model is the default and a run selects another one only
/// explicitly (`--envelope trusted-compiler`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CostModel {
    /// `size * (height + 2)` Steps per structural Map access: one Step per
    /// encoded key byte per comparison (SemCode runtimes up to SEP-W4).
    #[default]
    LegacyV1,
    /// `(height + 2) * (2 + ceil(size / 64))` Steps: two Steps per comparison
    /// plus one per started 64-byte key word, calibrated against measured host
    /// work (conservative on typical and adversarial keys).
    CalibratedV2,
    /// SEP-W5R / GAP-04: `calibrated-v2` plus a charge for scalar-keyed Map
    /// access, which every earlier model charged as a single instruction:
    /// `(height + 2) * ceil(max(key_bytes, 1) / 64)` extra Steps per access
    /// (one per comparison per started 64-byte key word).
    CalibratedV3,
    /// SEP-W5 / S12-04 (G4-5b): `calibrated-v3` plus deterministic per-class
    /// Step weights and per-4KiB payload scaling for the 8 admitted
    /// application host effects. Local opt-in only (never default).
    CalibratedV4Effects,
}

impl CostModel {
    pub const fn name(self) -> &'static str {
        match self {
            CostModel::LegacyV1 => "legacy-v1",
            CostModel::CalibratedV2 => "calibrated-v2",
            CostModel::CalibratedV3 => "calibrated-v3",
            CostModel::CalibratedV4Effects => "calibrated-v4-effects",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "legacy-v1" => Some(CostModel::LegacyV1),
            "calibrated-v2" => Some(CostModel::CalibratedV2),
            "calibrated-v3" => Some(CostModel::CalibratedV3),
            "calibrated-v4-effects" => Some(CostModel::CalibratedV4Effects),
            _ => None,
        }
    }

    /// Steps charged for one structural Map access with an encoded key of
    /// `key_bytes` bytes on a tree of height `height`.
    pub const fn structural_map_access(self, key_bytes: usize, height: usize) -> usize {
        let comparisons = height.saturating_add(2);
        match self {
            CostModel::LegacyV1 => key_bytes.saturating_mul(comparisons),
            CostModel::CalibratedV2 | CostModel::CalibratedV3 | CostModel::CalibratedV4Effects => {
                comparisons.saturating_mul(2 + key_bytes.div_ceil(64))
            }
        }
    }

    /// Extra Steps for one scalar-keyed Map access (contains/get/set/remove)
    /// beyond the instruction's own Step. Zero before `calibrated-v3`.
    pub const fn scalar_map_access(self, key_bytes: usize, height: usize) -> usize {
        match self {
            CostModel::LegacyV1 | CostModel::CalibratedV2 => 0,
            CostModel::CalibratedV3 | CostModel::CalibratedV4Effects => {
                let words = if key_bytes == 0 {
                    1
                } else {
                    key_bytes.div_ceil(64)
                };
                height.saturating_add(2).saturating_mul(words)
            }
        }
    }

    /// Base extra Steps for one admitted application host effect beyond the
    /// VM's instruction Steps. Zero for `legacy-v1`, `calibrated-v2`, and
    /// `calibrated-v3`.
    const fn host_effect_base_steps(self, class: HostEffectClass) -> usize {
        match self {
            CostModel::LegacyV1 | CostModel::CalibratedV2 | CostModel::CalibratedV3 => 0,
            CostModel::CalibratedV4Effects => match class {
                HostEffectClass::InMemory => 260,
                HostEffectClass::Stderr => 480,
                HostEffectClass::PathInspect => 2_200,
                HostEffectClass::FsRead => 3_200,
                HostEffectClass::FsWrite => 5_200,
            },
        }
    }

    /// Deterministic payload-scaling extra Steps beyond the first 4 KiB
    /// (`payload_bytes <= 4096` adds 0; each additional started 4 KiB adds a
    /// class-specific constant). Zero for `legacy-v1`, `calibrated-v2`, and
    /// `calibrated-v3`.
    pub const fn host_effect_payload_steps(
        self,
        class: HostEffectClass,
        payload_bytes: usize,
    ) -> usize {
        match self {
            CostModel::LegacyV1 | CostModel::CalibratedV2 | CostModel::CalibratedV3 => 0,
            CostModel::CalibratedV4Effects => {
                if payload_bytes <= 4_096 {
                    return 0;
                }
                let extra_chunks = (payload_bytes - 1) / 4_096;
                let per_4k = match class {
                    HostEffectClass::InMemory | HostEffectClass::Stderr => 8,
                    HostEffectClass::PathInspect => 16,
                    HostEffectClass::FsRead | HostEffectClass::FsWrite => 128,
                };
                extra_chunks.saturating_mul(per_4k)
            }
        }
    }

    /// Total extra Steps for one admitted application host effect with known
    /// `payload_bytes` (base + payload scaling, saturating).
    pub const fn host_effect_steps(self, class: HostEffectClass, payload_bytes: usize) -> usize {
        self.host_effect_base_steps(class)
            .saturating_add(self.host_effect_payload_steps(class, payload_bytes))
    }
}

#[cfg(test)]
mod cost_model_tests {
    use super::{CostModel, HostEffectClass};

    #[test]
    fn host_effect_charge_exists_only_in_v4_effects_and_saturates() {
        let all_classes = [
            HostEffectClass::InMemory,
            HostEffectClass::Stderr,
            HostEffectClass::PathInspect,
            HostEffectClass::FsRead,
            HostEffectClass::FsWrite,
        ];
        for model in [
            CostModel::LegacyV1,
            CostModel::CalibratedV2,
            CostModel::CalibratedV3,
        ] {
            for class in all_classes {
                assert_eq!(model.host_effect_base_steps(class), 0);
                assert_eq!(model.host_effect_payload_steps(class, 0), 0);
                assert_eq!(model.host_effect_payload_steps(class, 16_384), 0);
                assert_eq!(model.host_effect_steps(class, usize::MAX), 0);
            }
        }
        let v4 = CostModel::CalibratedV4Effects;
        assert_eq!(CostModel::parse("calibrated-v4-effects"), Some(v4));
        assert_eq!(v4.name(), "calibrated-v4-effects");
        assert_eq!(CostModel::default(), CostModel::LegacyV1);
        // Inherits v3 structural and scalar Map charges verbatim.
        assert_eq!(
            v4.structural_map_access(20, 8),
            CostModel::CalibratedV3.structural_map_access(20, 8)
        );
        assert_eq!(
            v4.scalar_map_access(2005, 14),
            CostModel::CalibratedV3.scalar_map_access(2005, 14)
        );
        // Exact base weights and 4 KiB boundary.
        assert_eq!(v4.host_effect_steps(HostEffectClass::InMemory, 0), 260);
        assert_eq!(v4.host_effect_steps(HostEffectClass::InMemory, 4_096), 260);
        assert_eq!(v4.host_effect_steps(HostEffectClass::InMemory, 4_097), 268);
        assert_eq!(v4.host_effect_steps(HostEffectClass::Stderr, 4_096), 480);
        assert_eq!(v4.host_effect_steps(HostEffectClass::Stderr, 4_097), 488);
        assert_eq!(
            v4.host_effect_steps(HostEffectClass::PathInspect, 4_096),
            2_200
        );
        assert_eq!(
            v4.host_effect_steps(HostEffectClass::PathInspect, 4_097),
            2_216
        );
        assert_eq!(v4.host_effect_steps(HostEffectClass::FsRead, 4_096), 3_200);
        assert_eq!(v4.host_effect_steps(HostEffectClass::FsRead, 4_097), 3_328);
        assert_eq!(v4.host_effect_steps(HostEffectClass::FsWrite, 4_096), 5_200);
        assert_eq!(v4.host_effect_steps(HostEffectClass::FsWrite, 4_097), 5_328);
        assert_eq!(
            v4.host_effect_steps(HostEffectClass::FsWrite, 16_384),
            5_200 + 3 * 128
        );
        // Saturating arithmetic at usize::MAX never wraps or panics.
        for class in all_classes {
            assert!(v4.host_effect_steps(class, usize::MAX) >= v4.host_effect_base_steps(class));
        }
    }

    #[test]
    fn scalar_map_charge_exists_only_from_v3() {
        assert_eq!(CostModel::LegacyV1.scalar_map_access(5, 10), 0);
        assert_eq!(CostModel::CalibratedV2.scalar_map_access(5, 10), 0);
        assert_eq!(CostModel::CalibratedV3.scalar_map_access(5, 10), 12);
        assert_eq!(CostModel::CalibratedV3.scalar_map_access(0, 0), 2);
        assert_eq!(CostModel::CalibratedV3.scalar_map_access(2005, 14), 16 * 32);
        assert_eq!(
            CostModel::CalibratedV3.scalar_map_access(usize::MAX, usize::MAX),
            usize::MAX
        );
        assert_eq!(CostModel::CalibratedV3.structural_map_access(20, 8), 30);
        assert_eq!(
            CostModel::parse("calibrated-v3"),
            Some(CostModel::CalibratedV3)
        );
    }

    #[test]
    fn structural_map_charges_per_version() {
        // CK { entity: "Pump", ctx: i } encodes to 20 bytes; height 8.
        assert_eq!(CostModel::LegacyV1.structural_map_access(20, 8), 200);
        assert_eq!(CostModel::CalibratedV2.structural_map_access(20, 8), 30);
        // a key word boundary: 64 bytes is one word, 65 is two
        assert_eq!(CostModel::CalibratedV2.structural_map_access(64, 0), 6);
        assert_eq!(CostModel::CalibratedV2.structural_map_access(65, 0), 8);
        // the maximal 16 KiB key
        assert_eq!(
            CostModel::LegacyV1.structural_map_access(16_384, 10),
            196_608
        );
        assert_eq!(
            CostModel::CalibratedV2.structural_map_access(16_384, 10),
            3_096
        );
        // saturating, never wrapping
        assert_eq!(
            CostModel::LegacyV1.structural_map_access(usize::MAX, 3),
            usize::MAX
        );
        assert_eq!(
            CostModel::CalibratedV2.structural_map_access(usize::MAX, usize::MAX),
            usize::MAX
        );
        assert_eq!(CostModel::default(), CostModel::LegacyV1);
        for m in [CostModel::LegacyV1, CostModel::CalibratedV2] {
            assert_eq!(CostModel::parse(m.name()), Some(m));
        }
        assert_eq!(CostModel::parse("v2"), None);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExecutionConfig {
    pub context: ExecutionContext,
    pub quotas: RuntimeQuotas,
    pub cost_model: CostModel,
}

impl ExecutionConfig {
    pub const fn new(context: ExecutionContext, quotas: RuntimeQuotas) -> Self {
        Self {
            context,
            quotas,
            cost_model: CostModel::LegacyV1,
        }
    }

    /// The same configuration under an explicitly selected cost model.
    pub const fn with_cost_model(self, cost_model: CostModel) -> Self {
        Self { cost_model, ..self }
    }

    pub const fn for_context(context: ExecutionContext) -> Self {
        let quotas = match context {
            ExecutionContext::PureCompute => RuntimeQuotas::pure_compute(),
            ExecutionContext::VerifiedLocal | ExecutionContext::RuleExecution => {
                RuntimeQuotas::verified_local()
            }
            ExecutionContext::KernelBound => RuntimeQuotas::kernel_bound(),
        };
        Self::new(context, quotas)
    }
}

#[cfg(any(feature = "alloc", feature = "std"))]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RuntimeSymbolTable {
    ordered: Vec<String>,
    index: BTreeMap<String, SymbolId>,
}

#[cfg(any(feature = "alloc", feature = "std"))]
impl RuntimeSymbolTable {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn intern(&mut self, name: &str) -> SymbolId {
        if let Some(id) = self.index.get(name) {
            return *id;
        }
        let id = SymbolId(self.ordered.len() as u32);
        self.ordered.push(name.to_string());
        self.index.insert(name.to_string(), id);
        id
    }

    pub fn resolve(&self, id: SymbolId) -> Option<&str> {
        self.ordered.get(id.0 as usize).map(|name| name.as_str())
    }

    pub fn len(&self) -> usize {
        self.ordered.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ordered.is_empty()
    }
}

#[cfg(any(feature = "alloc", feature = "std"))]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DebugNameMap {
    names: Vec<String>,
}

#[cfg(any(feature = "alloc", feature = "std"))]
impl DebugNameMap {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, name: &str) -> SymbolId {
        let id = SymbolId(self.names.len() as u32);
        self.names.push(name.to_string());
        id
    }

    pub fn resolve(&self, id: SymbolId) -> Option<&str> {
        self.names.get(id.0 as usize).map(|name| name.as_str())
    }

    pub fn len(&self) -> usize {
        self.names.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn access_path_root_starts_with_empty_component_list() {
        let path = AccessPath::new(SymbolId(7));
        assert_eq!(path.root, SymbolId(7));
        assert!(path.components.is_empty());
    }

    #[test]
    fn access_path_tuple_indices_preserve_append_order() {
        let path = AccessPath::new(SymbolId(3)).tuple_index(1).tuple_index(4);
        assert_eq!(path.root, SymbolId(3));
        assert_eq!(
            path.components,
            vec![PathComponent::TupleIndex(1), PathComponent::TupleIndex(4)]
        );
    }

    #[test]
    fn access_path_record_field_can_be_represented() {
        let camera = SymbolId(11);
        let path = AccessPath::new(SymbolId(3)).field(camera);
        assert_eq!(path.root, SymbolId(3));
        assert_eq!(path.components, vec![PathComponent::Field(camera)]);
    }

    #[test]
    fn access_path_component_order_is_deterministic() {
        let field = SymbolId(12);
        let left = AccessPath::new(SymbolId(9)).tuple_index(0).field(field);
        let right = AccessPath::new(SymbolId(9)).tuple_index(0).field(field);
        let different = AccessPath::new(SymbolId(9)).field(field).tuple_index(0);
        assert_eq!(left, right);
        assert_ne!(left, different);

        let adt = AccessPath::new(SymbolId(9)).adt_payload(SymbolId(42), 0);
        let adt_diff_idx = AccessPath::new(SymbolId(9)).adt_payload(SymbolId(42), 1);
        let adt_diff_var = AccessPath::new(SymbolId(9)).adt_payload(SymbolId(43), 0);
        assert_eq!(
            adt,
            AccessPath::new(SymbolId(9)).adt_payload(SymbolId(42), 0)
        );
        assert_ne!(adt, adt_diff_idx);
        assert_ne!(adt, adt_diff_var);
        assert_ne!(adt, left);

        let sequence = AccessPath::new(SymbolId(9)).sequence_index_static(2);
        let same_sequence = AccessPath::new(SymbolId(9)).sequence_index_static(2);
        let different_sequence = AccessPath::new(SymbolId(9)).sequence_index_static(4);
        assert_eq!(sequence, same_sequence);
        assert_ne!(sequence, different_sequence);
        assert_ne!(sequence, left);
    }

    #[test]
    fn runtime_symbol_table_assigns_deterministic_ids() {
        let mut table = RuntimeSymbolTable::new();
        let alpha = table.intern("alpha");
        let beta = table.intern("beta");
        let alpha_again = table.intern("alpha");

        assert_eq!(alpha, SymbolId(0));
        assert_eq!(beta, SymbolId(1));
        assert_eq!(alpha_again, alpha);
        assert_eq!(table.resolve(beta), Some("beta"));
    }

    #[test]
    fn debug_name_map_is_append_only_and_stable() {
        let mut names = DebugNameMap::new();
        let first = names.push("main");
        let second = names.push("helper");

        assert_eq!(first, SymbolId(0));
        assert_eq!(second, SymbolId(1));
        assert_eq!(names.resolve(first), Some("main"));
        assert_eq!(names.len(), 2);
    }

    #[test]
    fn verified_local_quotas_keep_stack_depth_at_contract_value() {
        let quotas = RuntimeQuotas::verified_local();
        assert_eq!(quotas.max_stack_depth, 256);
        assert_eq!(quotas.max_effect_calls, 1_024);
    }

    /// #1761 (FA-08-003): removing `max_const_pool`/`QuotaKind::ConstPool`
    /// must not change any surviving quota value in any baseline profile.
    /// Pins every remaining field of all three profiles to its exact
    /// pre-removal value, so an accidental baseline change hiding inside
    /// this removal would fail loudly here rather than pass silently.
    #[test]
    fn removing_const_pool_leaves_every_surviving_baseline_value_unchanged() {
        let verified_local = RuntimeQuotas::verified_local();
        assert_eq!(verified_local.max_steps, 100_000);
        assert_eq!(verified_local.max_calls, 16_384);
        assert_eq!(verified_local.max_stack_depth, 256);
        assert_eq!(verified_local.max_frames, 256);
        assert_eq!(verified_local.max_registers, 4_096);
        assert_eq!(verified_local.max_symbol_table, 16_384);
        assert_eq!(verified_local.max_effect_calls, 1_024);
        assert_eq!(verified_local.max_debug_symbols_per_function, 8_192);

        let pure_compute = RuntimeQuotas::pure_compute();
        assert_eq!(pure_compute.max_steps, 100_000);
        assert_eq!(pure_compute.max_calls, 16_384);
        assert_eq!(pure_compute.max_stack_depth, 256);
        assert_eq!(pure_compute.max_frames, 256);
        assert_eq!(pure_compute.max_registers, 4_096);
        assert_eq!(pure_compute.max_symbol_table, 16_384);
        assert_eq!(pure_compute.max_effect_calls, 0);
        assert_eq!(pure_compute.max_debug_symbols_per_function, 4_096);

        let kernel_bound = RuntimeQuotas::kernel_bound();
        assert_eq!(kernel_bound.max_steps, 250_000);
        assert_eq!(kernel_bound.max_calls, 32_768);
        assert_eq!(kernel_bound.max_stack_depth, 256);
        assert_eq!(kernel_bound.max_frames, 256);
        assert_eq!(kernel_bound.max_registers, 8_192);
        assert_eq!(kernel_bound.max_symbol_table, 16_384);
        assert_eq!(kernel_bound.max_effect_calls, 4_096);
        assert_eq!(kernel_bound.max_debug_symbols_per_function, 16_384);
    }

    #[test]
    fn quota_exceed_reports_precise_limit_and_usage() {
        let quotas = RuntimeQuotas::pure_compute();
        let exceed = quotas
            .exceed(QuotaKind::EffectCalls, 1)
            .expect("must exceed");

        assert_eq!(
            exceed,
            QuotaExceeded {
                kind: QuotaKind::EffectCalls,
                limit: 0,
                used: 1,
            }
        );
    }

    #[test]
    fn execution_config_uses_context_defaults() {
        let config = ExecutionConfig::for_context(ExecutionContext::KernelBound);
        assert_eq!(config.context, ExecutionContext::KernelBound);
        assert_eq!(config.quotas.max_effect_calls, 4_096);
    }

    #[test]
    fn trusted_compiler_without_overrides_is_exactly_verified_local() {
        assert_eq!(
            RuntimeQuotas::trusted_compiler(None, None),
            Ok(RuntimeQuotas::verified_local())
        );
    }

    #[test]
    fn p3_calls_changes_only_calls_and_preserves_existing_api() {
        let constructor: fn(Option<u64>, Option<u64>) -> Result<RuntimeQuotas, QuotaOverrideError> =
            RuntimeQuotas::trusted_compiler;
        let original = constructor(Some(TRUSTED_COMPILER_MAX_STEPS), Some(1024)).unwrap();
        for value in [1, 16_384, TRUSTED_COMPILER_MAX_CALLS] {
            assert_eq!(
                original.with_trusted_compiler_calls(value),
                Ok(RuntimeQuotas {
                    max_calls: value as usize,
                    ..original
                })
            );
        }
        // The existing public error enum remains exhaustively matchable.
        let field = match constructor(Some(0), None).unwrap_err() {
            QuotaOverrideError::StepsOutOfRange { .. } => "steps",
            QuotaOverrideError::FramesOutOfRange { .. } => "frames",
        };
        assert_eq!(field, "steps");
    }

    #[test]
    fn p3_calls_range_and_effective_steps_are_checked() {
        let quotas = RuntimeQuotas::trusted_compiler(None, None).unwrap();
        for value in [0, TRUSTED_COMPILER_MAX_CALLS + 1, u64::MAX] {
            assert_eq!(
                quotas.with_trusted_compiler_calls(value),
                Err(CallsOverrideError::OutOfRange { value })
            );
        }
        assert_eq!(
            quotas.with_trusted_compiler_calls(100001),
            Err(CallsOverrideError::ExceedsSteps {
                value: 100001,
                max_steps: 100000
            })
        );
        assert_eq!(
            quotas
                .with_trusted_compiler_calls(100000)
                .unwrap()
                .max_calls,
            100000
        );
        assert_eq!(
            RuntimeQuotas::trusted_compiler(Some(1), None)
                .unwrap()
                .max_calls,
            16384
        );
    }

    #[test]
    fn trusted_compiler_steps_override_changes_only_steps() {
        let quotas = RuntimeQuotas::trusted_compiler(Some(TRUSTED_COMPILER_MAX_STEPS), None)
            .expect("maximum is admitted");
        let expected = RuntimeQuotas {
            max_steps: 200_000_000,
            ..RuntimeQuotas::verified_local()
        };
        assert_eq!(quotas, expected);
        // max_calls is never coupled to max_steps (SHF-R contract v2.1).
        assert_eq!(quotas.max_calls, 16_384);
    }

    #[test]
    fn trusted_compiler_frames_override_couples_stack_depth_only() {
        let quotas = RuntimeQuotas::trusted_compiler(None, Some(TRUSTED_COMPILER_MAX_FRAMES))
            .expect("maximum is admitted");
        let expected = RuntimeQuotas {
            max_frames: 1_024,
            max_stack_depth: 1_024,
            ..RuntimeQuotas::verified_local()
        };
        assert_eq!(quotas, expected);
    }

    #[test]
    fn trusted_compiler_admits_values_below_the_default() {
        let quotas = RuntimeQuotas::trusted_compiler(Some(1), Some(1)).expect("1 is admitted");
        assert_eq!(quotas.max_steps, 1);
        assert_eq!(quotas.max_frames, 1);
        assert_eq!(quotas.max_stack_depth, 1);
    }

    #[test]
    fn trusted_compiler_rejects_zero_and_values_past_the_maximum() {
        for value in [0, TRUSTED_COMPILER_MAX_STEPS + 1, u64::MAX] {
            assert_eq!(
                RuntimeQuotas::trusted_compiler(Some(value), None),
                Err(QuotaOverrideError::StepsOutOfRange { value })
            );
        }
        for value in [0, TRUSTED_COMPILER_MAX_FRAMES + 1, u64::MAX] {
            assert_eq!(
                RuntimeQuotas::trusted_compiler(None, Some(value)),
                Err(QuotaOverrideError::FramesOutOfRange { value })
            );
        }
    }
}
