//! SEP-W6-01 Pattern Completion P1 (Foundation Source 1.3 successor).
//!
//! Executable evidence for the three P1 surfaces, all lowered onto the
//! existing instruction set (no new opcode, SemCode revision, verifier rule,
//! VM behavior or cost-model change):
//!
//! * P1-A: OR-pattern match arms over quad, enum, Option, Result, i32, u32;
//!   bindings must agree in name, type and capture mode; scrutinee once,
//!   guard once per reached arm, body once.
//! * P1-B: nonempty `lo..hi` / `lo..=hi` integer ranges for i32/u32 with
//!   signed/unsigned compares and no `hi + 1`; `5..5` and `5..=4` stay
//!   negative.
//! * P1-C: nested tuple destructuring in plain `let` through typed
//!   temporaries; the right-hand side is evaluated once.
//!
//! Fixtures live under `tests/fixtures/w6_01/`.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static DIR_COUNTER: AtomicUsize = AtomicUsize::new(0);

fn mk_temp_dir(prefix: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "{}_{}_{}_{}",
        prefix,
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos(),
        DIR_COUNTER.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&dir).expect("mkdir");
    dir
}

fn fixture(name: &str) -> String {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/w6_01")
        .join(name)
        .to_str()
        .unwrap()
        .to_string()
}

fn smc(args: &[&str]) -> (i32, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_smc"))
        .args(args)
        .output()
        .expect("run smc");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// check, then compile twice (byte determinism), verify and run at O0 and O1.
/// Returns the O0 run stdout; asserts O0 and O1 stdout agree.
fn run_everywhere(dir: &Path, name: &str, path: &str) -> String {
    let (code, stdout, stderr) = smc(&["check", path, "--format", "json"]);
    assert_eq!(code, 0, "{name}: check: {stdout}{stderr}");
    let mut first = None;
    for level in ["O0", "O1"] {
        let a = dir.join(format!("{name}.{level}.a.smc"));
        let b = dir.join(format!("{name}.{level}.b.smc"));
        for out in [&a, &b] {
            let out = out.to_str().unwrap();
            let (code, stdout, stderr) = smc(&["compile", path, "-o", out, "--opt-level", level]);
            assert_eq!(code, 0, "{name} {level}: compile: {stdout}{stderr}");
        }
        assert_eq!(
            std::fs::read(&a).expect("read a"),
            std::fs::read(&b).expect("read b"),
            "{name} {level}: compile is not deterministic"
        );
        let a = a.to_str().unwrap();
        let (code, stdout, stderr) = smc(&["verify", a]);
        assert_eq!(code, 0, "{name} {level}: verify: {stdout}{stderr}");
        let (code, stdout, stderr) = smc(&["run-smc", a]);
        assert_eq!(code, 0, "{name} {level}: run: {stdout}{stderr}");
        match &first {
            None => first = Some(stdout),
            Some(o0) => assert_eq!(o0, &stdout, "{name}: O0/O1 output differs"),
        }
    }
    first.unwrap()
}

fn run_fixture(dir: &Path, file: &str) -> String {
    run_everywhere(dir, file.trim_end_matches(".sm"), &fixture(file))
}

fn assert_check_rejects(dir: &Path, file: &str, fragment: &str) {
    let path = fixture(&format!("neg/{file}"));
    let (code, stdout, stderr) = smc(&["check", &path, "--format", "json"]);
    assert_eq!(code, 1, "{file}: check must reject: {stdout}{stderr}");
    assert!(
        stdout.contains(fragment),
        "{file}: expected {fragment:?} in {stdout}"
    );
    let out = dir.join(format!("{file}.smc"));
    let (code, stdout, stderr) = smc(&["compile", &path, "-o", out.to_str().unwrap()]);
    assert_eq!(code, 1, "{file}: compile must reject: {stdout}{stderr}");
    assert!(!out.exists(), "{file}: no artifact");
}

fn assert_compile_rejects(dir: &Path, file: &str, fragment: &str) {
    let path = fixture(&format!("neg/{file}"));
    let (code, stdout, stderr) = smc(&["check", &path, "--format", "json"]);
    assert_eq!(
        code, 0,
        "{file}: check passes, rejection is at lowering: {stdout}{stderr}"
    );
    let out = dir.join(format!("{file}.smc"));
    let (code, stdout, stderr) = smc(&["compile", &path, "-o", out.to_str().unwrap()]);
    assert_eq!(code, 1, "{file}: compile must reject: {stdout}{stderr}");
    assert!(
        format!("{stdout}{stderr}").contains(fragment),
        "{file}: expected {fragment:?} in {stdout}{stderr}"
    );
    assert!(!out.exists(), "{file}: no artifact");
}

#[test]
fn w6_01_or_patterns_run_at_o0_and_o1_on_every_site_and_family() {
    let dir = mk_temp_dir("w6_01_or");
    for file in [
        "or_all_sites.sm",
        "or_bind_payload.sm",
        "or_bind_move.sm",
        "or_bind_ref.sm",
    ] {
        run_fixture(&dir, file);
    }
}

#[test]
fn w6_01_or_pattern_evaluates_scrutinee_and_guard_exactly_once() {
    let dir = mk_temp_dir("w6_01_once");
    let out = run_fixture(&dir, "or_guard_once.sm");
    assert_eq!(out.matches("eval").count(), 1, "scrutinee once: {out}");
    assert_eq!(out.matches("guard").count(), 1, "guard once: {out}");
}

#[test]
fn w6_01_or_pattern_bindings_and_guards_work_in_statement_and_loop_forms() {
    let dir = mk_temp_dir("w6_01_or_forms");
    let out = run_fixture(&dir, "or_guard_forms.sm");
    let lines: Vec<&str> = out.lines().collect();
    // One guard evaluation for the quad or-arm and one for the i32 or-arm.
    assert_eq!(lines, ["quad", "guard", "int", "guard"], "{out}");
}

#[test]
fn w6_01_or_and_range_arms_match_the_split_arm_oracle() {
    let dir = mk_temp_dir("w6_01_oracle");
    let or_out = run_fixture(&dir, "oracle_or.sm");
    let split_out = run_fixture(&dir, "oracle_split.sm");
    assert_eq!(or_out, split_out, "OR/range arms must equal split arms");
    let lines: Vec<&str> = or_out.lines().collect();
    assert_eq!(
        lines,
        [
            "1", "1", "1", "2", "2", "2", "3", "3", "3", "3", "1", "3", "10", "7", "8", "4", "7",
            "0"
        ]
    );
}

#[test]
fn w6_01_integer_ranges_respect_signed_unsigned_boundaries() {
    let dir = mk_temp_dir("w6_01_range");
    run_fixture(&dir, "range_bounds.sm");
    run_fixture(&dir, "range_forms.sm");
}

#[test]
fn w6_01_nested_tuple_let_binds_through_temporaries_and_evaluates_rhs_once() {
    let dir = mk_temp_dir("w6_01_nested");
    let out = run_fixture(&dir, "nested_let_rhs_once.sm");
    assert_eq!(out.matches("rhs").count(), 1, "rhs once: {out}");
    for file in [
        "nested_let_move.sm",
        "nested_let_ref.sm",
        "nested_let_else_literal.sm",
    ] {
        run_fixture(&dir, file);
    }
}

#[test]
fn w6_01_negative_matrix_rejects_at_the_frozen_phase() {
    let dir = mk_temp_dir("w6_01_neg");
    let check_rejects: &[(&str, &str)] = &[
        ("empty_excl.sm", "integer range match pattern 5..5 is empty"),
        (
            "reversed_incl.sm",
            "int range pattern start (5) must be <= end (4)",
        ),
        (
            "reversed_excl.sm",
            "int range pattern start (6) must be <= end (5)",
        ),
        ("negative_bound.sm", "expected match pattern"),
        (
            "suffixed_bound.sm",
            "range pattern bound does not accept a type suffix",
        ),
        (
            "range_on_quad.sm",
            "integer match pattern requires i32 or u32 scrutinee",
        ),
        (
            "range_on_enum.sm",
            "integer match pattern requires i32 or u32 scrutinee",
        ),
        (
            "or_type_mismatch.sm",
            "or-pattern binding 'v' must have the same type",
        ),
        (
            "or_name_mismatch.sm",
            "all or-pattern alternatives must bind the same names",
        ),
        (
            "or_missing_binding.sm",
            "all or-pattern alternatives must bind the same names",
        ),
        (
            "or_capture_mismatch.sm",
            "all or-pattern alternatives must bind the same names",
        ),
        ("or_nonexhaustive.sm", "missing variants: Z"),
        ("or_guarded_not_exhaustive.sm", "missing variants: X, Y"),
        ("or_quad_no_default.sm", "requires default arm '_'"),
        ("or_i32_no_default.sm", "requires default arm '_'"),
        (
            "or_mixed_family.sm",
            "quad match pattern requires quad scrutinee",
        ),
        (
            "nested_plain_literal.sm",
            "quad literal tuple patterns currently require let-else",
        ),
        ("nested_arity.sm", "tuple pattern arity mismatch"),
        (
            "nested_not_tuple.sm",
            "tuple pattern requires tuple scrutinee",
        ),
        ("nested_scope_leak.sm", "unknown variable 'a'"),
        (
            "nested_dup_name.sm",
            "tuple destructuring pattern cannot repeat 'a'",
        ),
        (
            "flat_dup.sm",
            "tuple destructuring pattern cannot repeat 'a'",
        ),
        ("nested_move_reuse.sm", "use of partially moved value"),
        ("or_move_reuse.sm", "use of partially moved value"),
        (
            "or_bind_wildcard.sm",
            "all or-pattern alternatives must bind the same names",
        ),
        (
            "nested_let_value_block.sm",
            "value-producing block does not yet support nested tuple let destructuring",
        ),
        (
            "nested_let_loop_expr.sm",
            "loop expression body currently does not allow let-else or nested tuple let destructuring",
        ),
    ];
    for (file, fragment) in check_rejects {
        assert_check_rejects(&dir, file, fragment);
    }
    let compile_rejects: &[(&str, &str)] = &[
        (
            "oversized_hi_i32.sm",
            "integer match pattern literal is outside i32 range",
        ),
        (
            "oversized_excl_hi_i32.sm",
            "integer match pattern literal is outside i32 range",
        ),
        (
            "oversized_hi_u32.sm",
            "integer match pattern literal is outside u32 range",
        ),
    ];
    for (file, fragment) in compile_rejects {
        assert_compile_rejects(&dir, file, fragment);
    }
}

/// Legacy programs keep their exact SemCode: fingerprints pinned from the
/// cca75ee3 baseline compiler (`smc hash-smc`), O0 and O1.
#[test]
fn w6_01_legacy_match_programs_keep_baseline_semcode_fingerprints() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let pinned: &[(&str, &str, &str)] = &[
        (
            "tests/fixtures/pcc_sequence_ownership/positive_sequence_ownership.sm",
            "0c965205a7b4f280",
            "3ae4bc2b162d1566",
        ),
        (
            "examples/qualification/match_surface/positive_enum_exhaustive_match/src/main.sm",
            "123a590c4525032c",
            "26127b777d75d85a",
        ),
        (
            "examples/qualification/match_surface/positive_exhaustive_enum_match_inside_value_producing_loop/src/main.sm",
            "d877d41d51024734",
            "2d8186f1f86253ee",
        ),
        (
            "examples/qualification/match_surface/positive_i32_plain_literal_match/src/main.sm",
            "91e09e70238847a2",
            "79b393adcb16f8e8",
        ),
        (
            "examples/qualification/match_surface/positive_i32_singleton_range_match/src/main.sm",
            "e60435ab3902580d",
            "131403b4d7a6d3a5",
        ),
        (
            "examples/qualification/match_surface/positive_int_match_inside_value_producing_loop/src/main.sm",
            "3256262d7dde0fc3",
            "b396205716290ec5",
        ),
        (
            "examples/qualification/match_surface/positive_match_guard_bool/src/main.sm",
            "7c4643ad4afced5a",
            "ea44e538d7461cfd",
        ),
        (
            "examples/qualification/match_surface/positive_nested_match/src/main.sm",
            "b4950db50dd1e729",
            "ce4666bb887da039",
        ),
        (
            "examples/qualification/match_surface/positive_option_result_match/src/main.sm",
            "fc157477eb251403",
            "5b87360ff0eb22ac",
        ),
        (
            "examples/qualification/match_surface/positive_scalar_literal_match_selection/src/main.sm",
            "5477d187908c7935",
            "087e5a0be0e199b5",
        ),
        (
            "examples/qualification/match_surface/positive_u32_match_full_domain/src/main.sm",
            "cc9e1f4643461bed",
            "60f41526030a857b",
        ),
    ];
    for (rel, o0, o1) in pinned {
        let path = root.join(rel);
        let path = path.to_str().unwrap();
        for (level, want) in [("O0", o0), ("O1", o1)] {
            let (code, stdout, stderr) = smc(&["hash-smc", path, "--opt-level", level]);
            assert_eq!(code, 0, "{rel} {level}: hash-smc: {stdout}{stderr}");
            assert_eq!(stdout.trim(), *want, "{rel} {level}: SemCode changed");
        }
    }
}
