//! Issue #2045: Ownership soundness across loop reinitialization, abrupt
//! control flow (`break` / `continue` / `return`), zero-iteration loops,
//! borrow preservation (R0002), and truthful ownership diagnostics.

use std::fs;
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
    fs::create_dir_all(&dir).expect("mkdir");
    dir
}

fn fixture_path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("issue_2045")
        .join(name)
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

const POSITIVE_FIXTURES: &[&str] = &[
    "f01_exact_2045.sm",
    "f01_observable_final_tuple.sm",
    "f02_straight_line_reinit.sm",
    "f07_reassign_both_branches.sm",
    "f10_break_after_reinit.sm",
    "f11_continue_after_reinit.sm",
    "f14_early_return_in_loop_sound.sm",
    "f15_nested_inner_break_outer_reinit.sm",
    "f17_loop_stmt_reinit_before_break.sm",
    "f20_for_range_move_reinit_sound.sm",
    "f21_record_move_reinit_in_loop.sm",
    "f25_assign_tuple_reinit_sound.sm",
];

/// Negative fixtures paired with the exact identifier token expected to carry
/// the proven source anchor of the ownership diagnostic.
const NEGATIVE_FIXTURES: &[(&str, &str)] = &[
    ("f03_repeated_destruct_no_reinit.sm", "t"),
    ("f04_valid_rhs_reads_moved.sm", "t"),
    ("f05_zero_iteration_while_false.sm", "t"),
    ("f06_reassign_one_branch_only.sm", "t"),
    ("f08_continue_bypasses_reinit.sm", "t"),
    ("f09_break_bypasses_reinit_post_use.sm", "t"),
    ("f12_dead_reinit_after_break.sm", "t"),
    ("f13_dead_reinit_after_continue.sm", "t"),
    ("f16_nested_inner_move_break_outer_use.sm", "t"),
    ("f18_loop_stmt_conditional_break_bypass.sm", "t"),
    ("f19_for_range_zero_iter_preserve_move.sm", "t"),
    ("f22_record_while_cond_reads_moved.sm", "p"),
    ("f23_borrow_preserved_across_reinit.sm", "pair"),
    ("f24_shadowed_inner_reinit_preserves_outer_move.sm", "t"),
];

#[test]
fn positive_fixtures_check_compile_o0_o1_verify_and_run_deterministically() {
    let dir = mk_temp_dir("issue_2045_pos");
    for name in POSITIVE_FIXTURES {
        let src = fixture_path(name);
        let src_str = src.to_str().expect("utf8 path");

        let (code, stdout, stderr) = smc(&["check", src_str, "--no-cache", "--color", "never"]);
        assert_eq!(
            code, 0,
            "positive fixture {name} must pass `smc check`: {stdout}{stderr}"
        );

        for opt in ["O0", "O1"] {
            let out_a = dir.join(format!("{name}.{opt}.a.smc"));
            let out_b = dir.join(format!("{name}.{opt}.b.smc"));
            let out_a_str = out_a.to_str().unwrap();
            let out_b_str = out_b.to_str().unwrap();

            let (c1, s1, e1) = smc(&["compile", src_str, "--opt-level", opt, "-o", out_a_str]);
            assert_eq!(
                c1, 0,
                "positive fixture {name} {opt} compile failed: {s1}{e1}"
            );
            let (c2, s2, e2) = smc(&["compile", src_str, "--opt-level", opt, "-o", out_b_str]);
            assert_eq!(
                c2, 0,
                "positive fixture {name} {opt} repeat compile failed: {s2}{e2}"
            );

            let bytes_a = fs::read(&out_a).expect("read artifact a");
            let bytes_b = fs::read(&out_b).expect("read artifact b");
            assert_eq!(
                bytes_a, bytes_b,
                "positive fixture {name} {opt} must produce byte-identical artifacts"
            );

            let (vc, vs, ve) = smc(&["verify", out_a_str]);
            assert_eq!(
                vc, 0,
                "positive fixture {name} {opt} verify failed: {vs}{ve}"
            );

            let (rc, rs, re) = smc(&["run-smc", out_a_str]);
            assert_eq!(
                rc, 0,
                "positive fixture {name} {opt} run-smc failed: {rs}{re}"
            );
        }
    }
}

#[test]
fn negative_fixtures_reject_with_anchored_ownership_diagnostics_and_preserve_existing_smc() {
    let dir = mk_temp_dir("issue_2045_neg");
    let seed_src = dir.join("seed_valid.sm");
    fs::write(&seed_src, "fn main() {\n    return;\n}\n").expect("write seed");
    let seed_smc = dir.join("preserved.smc");
    let (sc, ss, se) = smc(&[
        "compile",
        seed_src.to_str().unwrap(),
        "-o",
        seed_smc.to_str().unwrap(),
    ]);
    assert_eq!(sc, 0, "seed compile failed: {ss}{se}");
    let seed_bytes = fs::read(&seed_smc).expect("read seed smc");

    for &(name, expected_token) in NEGATIVE_FIXTURES {
        let src_path = fixture_path(name);
        let src_str = src_path.to_str().expect("utf8 path");
        let src_text = fs::read_to_string(&src_path).expect("read fixture");

        // 1. Legacy human check output: must reject, carry proven location, and
        //    emit ownership-relevant help (never generic type-conversion help).
        let (code, stdout, stderr) = smc(&["check", src_str, "--no-cache", "--color", "never"]);
        let legacy = format!("{stdout}{stderr}");
        assert_eq!(
            code, 1,
            "negative fixture {name} MUST be rejected by `smc check`: {legacy}"
        );
        assert!(
            legacy.contains("Error [E0201]:"),
            "{name}: expected E0201: {legacy}"
        );
        assert!(
            legacy.contains("moved") || legacy.contains("borrowed"),
            "{name}: expected ownership diagnostic message: {legacy}"
        );
        assert!(
            !legacy.contains("location unavailable"),
            "{name}: ownership diagnostic must carry a proven source location: {legacy}"
        );
        assert!(
            legacy.contains("at line "),
            "{name}: legacy output must show line:col location: {legacy}"
        );
        assert!(
            !legacy.contains("Check type compatibility and explicit conversions"),
            "{name}: ownership error must NOT emit unrelated type-conversion help: {legacy}"
        );
        assert!(
            legacy.contains("help:"),
            "{name}: ownership error should emit ownership-relevant help: {legacy}"
        );

        // 2. Canonical JSON: proven non-null byte range pointing at expected_token.
        let (jcode, jout, jerr) = smc(&["check", src_str, "--format", "json"]);
        assert_eq!(jcode, 1, "{name}: json check must reject: {jout}{jerr}");
        let report: serde_json::Value =
            serde_json::from_str(&jout).unwrap_or_else(|e| panic!("{name}: bad json {e}: {jout}"));
        let diag = &report["diagnostics"][0];
        assert_eq!(diag["code"], "E0201", "{name}: {report}");
        let start = diag["range"]["start"]["offset"]
            .as_u64()
            .unwrap_or_else(|| panic!("{name}: expected proven start offset in {report}"))
            as usize;
        let end = diag["range"]["end"]["offset"]
            .as_u64()
            .unwrap_or_else(|| panic!("{name}: expected proven end offset in {report}"))
            as usize;
        assert_eq!(
            &src_text[start..end],
            expected_token,
            "{name}: anchored slice {:?} did not match token {:?}",
            &src_text[start..end],
            expected_token
        );

        // 3. Compile must also reject AND preserve pre-existing valid .smc bytes.
        let (cc, cs, ce) = smc(&["compile", src_str, "-o", seed_smc.to_str().unwrap()]);
        assert_eq!(
            cc, 1,
            "negative fixture {name} MUST be rejected by `smc compile`: {cs}{ce}"
        );
        assert_eq!(
            fs::read(&seed_smc).expect("re-read preserved smc"),
            seed_bytes,
            "{name}: failed compile must not overwrite pre-existing valid .smc"
        );
    }
}

#[test]
fn ref_borrow_overlapping_write_still_traps_r0002_at_runtime() {
    let dir = mk_temp_dir("issue_2045_r0002");
    let src = fixture_path("f26_r0002_ref_borrow_overlapping_write_trap.sm");
    let src_str = src.to_str().unwrap();

    let (code, stdout, stderr) = smc(&["check", src_str, "--no-cache", "--color", "never"]);
    assert_eq!(
        code, 0,
        "Position A + R0002 contract admits check before runtime trap: {stdout}{stderr}"
    );

    for opt in ["O0", "O1"] {
        let out = dir.join(format!("r0002.{opt}.smc"));
        let out_str = out.to_str().unwrap();
        let (cc, cs, ce) = smc(&["compile", src_str, "--opt-level", opt, "-o", out_str]);
        assert_eq!(cc, 0, "compile {opt} failed: {cs}{ce}");
        let (vc, vs, ve) = smc(&["verify", out_str]);
        assert_eq!(vc, 0, "verify {opt} failed: {vs}{ve}");
        let (rc, rs, re) = smc(&["run-smc", out_str]);
        let combined = format!("{rs}{re}");
        assert_ne!(
            rc, 0,
            "overlapping write to ref-borrowed tuple must trap at runtime ({opt}): {combined}"
        );
        assert!(
            combined.contains("R0002")
                || combined.contains("BorrowWriteConflict")
                || combined.contains("write path overlaps active borrow"),
            "expected R0002 BorrowWriteConflict trap ({opt}), got: {combined}"
        );
    }
}

#[test]
fn non_ownership_e0201_type_mismatch_retains_type_compatibility_help() {
    let dir = mk_temp_dir("issue_2045_type_help");
    let src = dir.join("type_mismatch.sm");
    fs::write(
        &src,
        "fn main() {\n    let x: i32 = true;\n    let _ = x;\n    return;\n}\n",
    )
    .expect("write");
    let (code, stdout, stderr) = smc(&[
        "check",
        src.to_str().unwrap(),
        "--no-cache",
        "--color",
        "never",
    ]);
    let combined = format!("{stdout}{stderr}");
    assert_eq!(code, 1, "{combined}");
    assert!(
        combined.contains("help: Check type compatibility and explicit conversions."),
        "ordinary E0201 type mismatch must preserve its existing help line: {combined}"
    );
}
