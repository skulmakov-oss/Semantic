# Semantic Core Spec Bundle

Status: draft v0

This directory is the canonical specification bundle for the current core
execution contract.

The versioned Stable Foundation source-language candidate is the narrower
[`foundation_source_profile_v1.md`](foundation_source_profile_v1.md) overlay.
Its bounded Standard Library v0 companion is
[`foundation_stdlib_v0.md`](foundation_stdlib_v0.md).
Component specs below describe current implementation and draft contracts; they
do not widen that selected public contour by implication.

Current documents in this bundle:

- `foundation_source_profile_v1.md` - versioned Stable Foundation Rust-like
  source contract candidate and explicit experimental/deferred boundary
- `foundation_source_profile_v1_3.md` - SEP-W6-01 additive successor candidate
  to Foundation Source 1.2 (or-pattern arms, nonempty `i32`/`u32` range arms,
  nested tuple `let`), extended by SEP-W6-02 (nested enum, record and tuple
  patterns, tuple scrutinees, enum let-else); pending OWNER acceptance, live
  identifier unchanged
- `foundation_stdlib_v0.md` - versioned language-owned Standard Library v0
  family index, deterministic semantics, and deferred APIs
- `compiler_text_v0.md` - SHF-1 compiler-grade UTF-8 byte-inspection text contract
  (`semantic.compiler.text/0.1`); SHF-1A contract, SHF-1B implementation, and
  SHF-1C lexer-probe qualification landed on `main`; not in `v1.2.0`
- `compiler_u32_v0.md` - SHF-3A deterministic plain-`u32` arithmetic and ordering contract
  (`semantic.compiler.u32/0.1`); contract and implementation landed and qualified on `main`,
  not in `v1.2.0`
- `compiler_bytes_v0.md` - SHF-2A byte value domain and persistent `Bytes` buffer model contract
  (`semantic.compiler.bytes/0.1`); SHF-2A1 contract and SHF-2A2 implementation/qualification
  landed on `main`; not in `v1.2.0`; SHF-2C binary filesystem remains deferred
- `compiler_endian_v0.md` - SHF-2B deterministic fixed-width little-endian helpers
  (`semantic.compiler.endian/0.1`); landed and qualified on `main`; not in `v1.2.0`
- `compiler_map_observation_v0.md` - native Map cardinality and deterministic key enumeration
  (`map_len`, `map_keys`, `SEMCOD27`); landed on `main`; not in `v1.2.0`
- `compiler_structural_map_keys_v0.md` - nominal flat-record structural Map keys (`SEMCOD28`);
  landed on `main`; not in `v1.2.0`
- `controlled_application_boundary_v0.md` - verifier-first host application boundary
  (`semantic.foundation.application/0.1`); Foundation candidate, not published stable
- `cli.md` - current public `smc`/`svm` CLI surface and contract-sensitive command boundaries
- `project_model_v0.md` - canonical manifest/layout, discovery, project command,
  path-containment, and identity boundary
- `package_baseline_v0.md` - local-only dependency graph, deterministic
  fingerprints/provenance record, root containment, and capability-request boundary
- `syntax.md` - canonical Rust-like source syntax contract
- `types.md` - source-level type contract and current type-family limits
- `source_semantics.md` - source-level execution and binding semantics
- `quad_logic_frame_v1.md` - canonical four-valued (`N`/`F`/`T`/`S`) quad logic frame specification
- `branch_condition_quad_rule.md` - quad branch-condition admission and execution rule
- `diagnostics.md` - source-facing parse, policy, type, and module diagnostics
- `diagnostics_machine_schema_v1.md` - versioned machine-readable diagnostics schema (`smc check --format json`)
- `language_surface_v1.md` - versioned machine-readable language surface (`smc language describe --format json`): per-feature release maturity and pipeline-stage status, checked against the running pipeline
- `editor_lsp_baseline.md` - `smc lsp` language-server baseline, formatter contract, and documented editor path
- `modules.md` - module, import, and re-export contract
- `logos.md` - declarative Logos source-surface contract (non-executable profile boundary)
- `source_style.md` - Semantic Canonical Source Style v0: presentation, layout,
  and formatter contract for both source surfaces
- `ir.md` - intermediate representation contract
- `semcode.md` - SemCode binary contract and compatibility rules
- `evr0_proof_section_v0.md` - Q3.10 EVR0 proof section (`SEMCOD26` structural-only evidence revision; non-executable)
- `portable_math_profile_draft_v0.md` - portable math profile draft boundary
- `profile.md` - `ParserProfile` policy contract
- `verifier.md` - SemCode admission verification contract
- `vm.md` - Semantic VM public execution contract
- `runtime_ownership.md` - frozen tuple + direct record-field runtime ownership contract
- `quotas.md` - runtime quota taxonomy and enforcement contract
- `abi.md` - PROMETHEUS host ABI boundary contract
- `capabilities.md` - capability manifest and denial contract
- `capabilities/capability_reference_lookup_contract.md` - capability-reference exact-match lookup contract for `CapabilityRef`
- `gates.md` - gate registry and binding contract
- `runtime.md` - runtime orchestration session contract
- `state.md` - semantic state model and invariants
- `rules.md` - deterministic rule and agenda contract
- `audit.md` - audit trail and replay metadata contract
- `ui_contract_map.md` - POST-UI Semantic UI contract sketch and ownership map
- `ui_abi_capability_admission.md` - POST-UI ABI/capability admission checklist for future UI operations
- `ui_verifier_admission_metadata.md` - POST-UI verifier-visible metadata plan for future UI operation admission
- `ui/README.md` - POST-UI UI runtime effect path boundary subbundle
- `ui/host_runtime_effect_path_boundary.md` - canonical UI host runtime effect path boundary contract
- `ui/ui_effect_envelope_v0.md` - canonical UI effect envelope v0 contract
- `ui/ui_capability_taxonomy.md` - canonical UI capability taxonomy contract
- `ui/ui_event_envelope_model.md` - canonical deterministic UI event envelope model
- `ui/ui_frame_lifecycle_contract.md` - canonical UI frame lifecycle contract
- `ui/ui_draw_command_batch_contract.md` - canonical minimal draw command batch contract
- `ui/ui_runtime_adapter_boundary.md` - canonical UI runtime adapter boundary contract
- `ui/reference_value_contract.md` - canonical reference value contract and prom-refs boundary
- `ui/ui_runtime_implementation_checkpoint.md` - UI runtime implementation checkpoint after I50-I63
- `ui/local_runtime_skeleton_api_map.md` - local UI runtime skeleton API map for Workbench and future runtime orchestration
- `ui/local_runtime_command_result_envelope.md` - local runtime command/result envelope for Workbench to runtime exchange
- `ui/local_runtime_event_stream_contract.md` - local runtime event stream contract for Workbench and local runtime progress reporting
- `../architecture/ui_native_backend_boundary.md` - native facade transcript boundary and ownership split
- `../architecture/ui_renderer_admission_boundary.md` - renderer admission boundary before implementation
- `../architecture/ui_visual_design_doctrine.md` - Semantic UI visual design doctrine before renderer implementation
- `../architecture/ui_visual_token_system_boundary.md` - Semantic UI visual token system boundary before implementation
- `../architecture/ui_layout_primitive_boundary.md` - Semantic UI layout primitive boundary before implementation
- `../architecture/ui_component_admission_boundary.md` - Semantic UI component admission boundary before implementation
- `../architecture/ui_interaction_input_semantic_boundary.md` - Semantic UI interaction and input semantic boundary before implementation
- `../architecture/ui_focus_selection_semantic_boundary.md` - Semantic UI focus and selection semantic boundary before implementation
- `../architecture/ui_semantic_action_boundary.md` - Semantic UI action boundary before implementation
- `../architecture/ui_effect_request_capability_boundary.md` - Semantic UI effect request and UI capability boundary before implementation
- `../architecture/ui_trace_audit_visual_boundary.md` - Semantic UI trace and audit visual boundary before implementation
- `../architecture/ui_error_denial_quarantine_visual_boundary.md` - Semantic UI error, denial, and quarantine visual boundary before implementation
- `../architecture/ui_recovery_rollback_visual_boundary.md` - Semantic UI recovery and rollback visual boundary before implementation
- `../architecture/ui_renderer_transcript_presentation_boundary.md` - Semantic UI renderer transcript and presentation status boundary before implementation
- `../architecture/ui_workbench_consumption_boundary.md` - Workbench UI consumption boundary before implementation
- `../architecture/ui_simulation_snapshot_boundary.md` - Semantic UI simulation and snapshot boundary before implementation
- `../architecture/ui_boundary_index.md` - canonical Semantic UI boundary index
- `../architecture/ui_implementation_gate.md` - Semantic UI implementation gate before code phase

Adjacent source-surface documents also remain relevant:

- `docs/LANGUAGE.md`

Later PRs may extend this bundle further with richer module, package, CLI,
versioning, and release-facing validation specifications.

Contract precedence:

1. `foundation_source_profile_v1.md` and `foundation_stdlib_v0.md` select the
   versioned public stable-candidate source and library contours; the remaining
   `docs/spec/*` files define their referenced component behavior and current
   implementation contracts.
2. Code must implement that contract.
3. Architecture and roadmap documents constrain ownership and sequencing around
   that contract.

Blocking rule:

- any public change to SemCode admission, VM execution, quota semantics, or
  `ParserProfile` policy must update the relevant file in this directory in the
  same change series.
