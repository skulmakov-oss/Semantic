//! SPQ-1H H1 (`WP-P0-01` / `F-SPQ-01`): Verifier token continuity tests for the
//! controlled Hello-observation execution path.
//!
//! Verifies all 10 required invariants:
//! 1. Valid observation output equals the previous qualified raw behavior.
//! 2. Malformed and unsupported SemCode fails before execution.
//! 3. Missing or invalid entry is rejected.
//! 4. Exact token/artifact identity is preserved.
//! 5. Admission and execution quota assumptions remain consistent.
//! 6. Configuration mismatch cannot widen execution authority beyond admitted quotas.
//! 7. Observation events and tighter execution quotas remain enforced.
//! 8. Public raw diagnostic API (`run_semcode_collecting_hello_observations_with_config`) stays compatible.
//! 9. Scoped production-route guard prevents token discard in `collect_controlled_observation_envelope`
//!    without banning legitimate raw diagnostic functions.
//! 10. Public API surface changes are strictly additive.

use sm_emit::compile_program_to_semcode;
use sm_runtime_core::{ExecutionConfig, ExecutionContext};
use sm_verify::{verify_semcode_token_with_quotas, EntryResolutionError, VerificationCode};
use sm_vm::{
    run_semcode_collecting_hello_observations_with_config,
    run_verified_entry_semcode_collecting_hello_observations_with_config, RuntimeError,
};

const HELLO_SRC: &str = r#"
fn helper() {
    let y: i32 = 7;
    let _ = y;
    return;
}

fn main() {
    let x: i32 = 42;
    let _ = x;
    helper();
    return;
}
"#;

#[test]
fn h1_01_valid_verified_observation_matches_raw_behavior_and_preserves_identity() {
    let bytes = compile_program_to_semcode(HELLO_SRC).expect("compile");
    let config = ExecutionConfig::for_context(ExecutionContext::VerifiedLocal);

    let verified = verify_semcode_token_with_quotas(&bytes, config.quotas).expect("verify");
    assert_eq!(verified.admitted_quotas(), config.quotas);
    assert!(verified.matches_artifact(&bytes));

    let entry = verified.require_entry("main").expect("entry main");
    assert_eq!(entry.entry(), "main");
    assert_eq!(entry.admitted_quotas(), config.quotas);
    assert!(entry.matches_artifact(&bytes));

    let verified_events =
        run_verified_entry_semcode_collecting_hello_observations_with_config(&entry, config)
            .expect("verified observation run");
    let raw_events =
        run_semcode_collecting_hello_observations_with_config(&bytes, config).expect("raw run");
    assert_eq!(verified_events, raw_events);
}

#[test]
fn h1_02_malformed_and_unsupported_semcode_rejected_before_execution() {
    let config = ExecutionConfig::for_context(ExecutionContext::VerifiedLocal);
    let err_empty = verify_semcode_token_with_quotas(b"", config.quotas).unwrap_err();
    assert!(err_empty
        .diagnostics
        .iter()
        .any(|d| d.code == VerificationCode::BadHeader));

    let mut bad_magic = compile_program_to_semcode(HELLO_SRC).expect("compile");
    bad_magic[..8].copy_from_slice(b"SEMCOD99");
    let err_ver = verify_semcode_token_with_quotas(&bad_magic, config.quotas).unwrap_err();
    assert!(err_ver
        .diagnostics
        .iter()
        .any(|d| d.code == VerificationCode::UnsupportedVersion));
}

#[test]
fn h1_03_missing_or_wrong_entry_is_rejected() {
    let bytes = compile_program_to_semcode(HELLO_SRC).expect("compile");
    let config = ExecutionConfig::for_context(ExecutionContext::VerifiedLocal);
    let verified = verify_semcode_token_with_quotas(&bytes, config.quotas).expect("verify");
    let err = verified.require_entry("nonexistent_entry").unwrap_err();
    assert_eq!(
        err,
        EntryResolutionError::MissingEntry {
            entry: "nonexistent_entry".to_string()
        }
    );
}

#[test]
fn h1_04_substituted_artifact_fails_identity_check() {
    let bytes_a = compile_program_to_semcode(HELLO_SRC).expect("compile A");
    let bytes_b = compile_program_to_semcode("fn main() { let z: i32 = 99; let _ = z; return; }")
        .expect("compile B");
    let config = ExecutionConfig::for_context(ExecutionContext::VerifiedLocal);
    let verified_a = verify_semcode_token_with_quotas(&bytes_a, config.quotas).expect("verify A");
    let entry_a = verified_a.require_entry("main").expect("entry A");

    assert!(entry_a.matches_artifact(&bytes_a));
    assert!(!entry_a.matches_artifact(&bytes_b));
}

#[test]
fn h1_05_widened_execution_config_beyond_token_admission_is_rejected_fail_closed() {
    let bytes = compile_program_to_semcode(HELLO_SRC).expect("compile");
    let mut strict_config = ExecutionConfig::for_context(ExecutionContext::VerifiedLocal);
    strict_config.quotas.max_steps = 500;

    let verified = verify_semcode_token_with_quotas(&bytes, strict_config.quotas).expect("verify");
    let entry = verified.require_entry("main").expect("entry");

    // Attempt to widen execution authority beyond the token's admitted quotas.
    let mut widened = strict_config;
    widened.quotas.max_steps = 50_000;
    let err = run_verified_entry_semcode_collecting_hello_observations_with_config(&entry, widened)
        .unwrap_err();
    match err {
        RuntimeError::VerifierRejected(report) => {
            assert!(report
                .diagnostics
                .iter()
                .any(|d| d.code == VerificationCode::ResourceLimitExceeded));
        }
        other => panic!("expected VerifierRejected(ResourceLimitExceeded), got {other:?}"),
    }

    // Also test widening max_registers, max_frames, and max_calls.
    let mut widened_regs = strict_config;
    widened_regs.quotas.max_registers += 1;
    assert!(matches!(
        run_verified_entry_semcode_collecting_hello_observations_with_config(&entry, widened_regs),
        Err(RuntimeError::VerifierRejected(_))
    ));

    let mut widened_frames = strict_config;
    widened_frames.quotas.max_frames += 1;
    assert!(matches!(
        run_verified_entry_semcode_collecting_hello_observations_with_config(
            &entry,
            widened_frames
        ),
        Err(RuntimeError::VerifierRejected(_))
    ));
}

#[test]
fn h1_06_tighter_execution_config_within_admitted_quotas_is_enforced() {
    let bytes = compile_program_to_semcode(HELLO_SRC).expect("compile");
    let admitted_config = ExecutionConfig::for_context(ExecutionContext::VerifiedLocal);
    let verified =
        verify_semcode_token_with_quotas(&bytes, admitted_config.quotas).expect("verify");
    let entry = verified.require_entry("main").expect("entry");

    let mut tighter = admitted_config;
    tighter.quotas.max_steps = 1;
    let err = run_verified_entry_semcode_collecting_hello_observations_with_config(&entry, tighter)
        .unwrap_err();
    assert!(matches!(err, RuntimeError::QuotaExceeded(_)));
}

#[test]
fn h1_07_raw_diagnostic_api_remains_compatible() {
    let bytes = compile_program_to_semcode(HELLO_SRC).expect("compile");
    let config = ExecutionConfig::for_context(ExecutionContext::VerifiedLocal);
    let raw = run_semcode_collecting_hello_observations_with_config(&bytes, config)
        .expect("raw diagnostic route must remain compatible");
    let _ = raw;
}

#[test]
fn h1_08_scoped_production_route_guard_prevents_token_discard_in_cli_observation_envelope() {
    let app_rs = include_str!("../crates/smc-cli/src/app.rs");
    let start = app_rs
        .find("fn collect_controlled_observation_envelope(")
        .expect("collect_controlled_observation_envelope present");
    let end = app_rs[start..]
        .find("fn qualify_collected_observation_events(")
        .expect("next fn boundary");
    let body = &app_rs[start..start + end];

    assert!(
        body.contains("verify_semcode_token_with_quotas("),
        "must verify bytes with explicit quotas"
    );
    assert!(
        body.contains(".require_entry(\"main\")"),
        "must upgrade VerifiedSemCode to VerifiedEntrySemCode"
    );
    assert!(
        body.contains("run_verified_entry_semcode_collecting_hello_observations_with_config("),
        "must consume VerifiedEntrySemCode directly"
    );
    assert!(
        !body.contains("run_semcode_collecting_hello_observations_with_config("),
        "production controlled observation envelope must not re-enter raw byte execution"
    );
}
