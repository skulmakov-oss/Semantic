//! Issue #2045 Curator Obligation #3: For-loop control-transfer semantics
//! across all 7 required nesting combinations, comparing parser admission,
//! normative contract (`docs/spec/source_semantics.md`), frontend loop-target
//! attribution, ownership-state transfer, IR/SemCode lowering, and O0/O1
//! runtime execution.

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

fn write_case(dir: &Path, name: &str, src: &str) -> String {
    let p = dir.join(format!("{name}.sm"));
    fs::write(&p, src).expect("write case");
    p.to_str().unwrap().to_string()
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

fn assert_admits_and_runs_o0_o1(dir: &Path, name: &str, src: &str) {
    let path = write_case(dir, name, src);
    let (cc, cs, ce) = smc(&["check", &path, "--no-cache", "--color", "never"]);
    assert_eq!(cc, 0, "{name}: expected check pass, got: {cs}{ce}");
    for opt in ["O0", "O1"] {
        let out = dir.join(format!("{name}.{opt}.smc"));
        let out_s = out.to_str().unwrap();
        let (c, s, e) = smc(&["compile", &path, "--opt-level", opt, "-o", out_s]);
        assert_eq!(c, 0, "{name} ({opt}): compile failed: {s}{e}");
        let (v, vs, ve) = smc(&["verify", out_s]);
        assert_eq!(v, 0, "{name} ({opt}): verify failed: {vs}{ve}");
        let (r, rs, re) = smc(&["run-smc", out_s]);
        assert_eq!(r, 0, "{name} ({opt}): run-smc failed: {rs}{re}");
    }
}

fn assert_rejects_with(dir: &Path, name: &str, src: &str, expected_fragment: &str) {
    let path = write_case(dir, name, src);
    let (cc, cs, ce) = smc(&["check", &path, "--no-cache", "--color", "never"]);
    let combined = format!("{cs}{ce}");
    assert_eq!(cc, 1, "{name}: expected check rejection, got: {combined}");
    assert!(
        combined.contains(expected_fragment),
        "{name}: expected {expected_fragment:?} in: {combined}"
    );
    let out = dir.join(format!("{name}.smc"));
    let (c, s, e) = smc(&["compile", &path, "-o", out.to_str().unwrap()]);
    assert_eq!(c, 1, "{name}: compile must also reject: {s}{e}");
}

#[test]
fn standalone_for_range_and_for_each_reject_break_and_continue() {
    let dir = mk_temp_dir("issue_2045_for_standalone");
    assert_rejects_with(
        &dir,
        "standalone_for_range_break",
        "fn main() {\n    for i in 0..3 {\n        let _ = i;\n        break;\n    }\n    return;\n}\n",
        "bare break is allowed only inside while or statement loop",
    );
    assert_rejects_with(
        &dir,
        "standalone_for_range_continue",
        "fn main() {\n    for i in 0..3 {\n        let _ = i;\n        continue;\n    }\n    return;\n}\n",
        "continue is allowed only inside while or statement loop",
    );
    assert_rejects_with(
        &dir,
        "standalone_for_each_break",
        "fn main() {\n    let xs: Sequence(i32) = [1, 2, 3];\n    for x in xs {\n        let _ = x;\n        break;\n    }\n    return;\n}\n",
        "bare break is allowed only inside while or statement loop",
    );
    assert_rejects_with(
        &dir,
        "standalone_for_each_continue",
        "fn main() {\n    let xs: Sequence(i32) = [1, 2, 3];\n    for x in xs {\n        let _ = x;\n        continue;\n    }\n    return;\n}\n",
        "continue is allowed only inside while or statement loop",
    );
}

#[test]
fn for_nested_inside_expression_loop_is_rejected() {
    let dir = mk_temp_dir("issue_2045_for_in_expr_loop");
    assert_rejects_with(
        &dir,
        "for_range_in_expr_loop",
        "fn main() {\n    let v: i32 = loop {\n        for i in 0..2 {\n            let _ = i;\n        }\n        break 1;\n    };\n    let _ = v;\n    return;\n}\n",
        "loop expression body currently does not allow for-range",
    );
    assert_rejects_with(
        &dir,
        "for_each_in_expr_loop",
        "fn main() {\n    let xs: Sequence(i32) = [1, 2];\n    let v: i32 = loop {\n        for x in xs {\n            let _ = x;\n        }\n        break 1;\n    };\n    let _ = v;\n    return;\n}\n",
        "loop expression body currently does not allow iterable for-each",
    );
}

#[test]
fn for_range_nested_inside_while_transparent_control_transfer_and_ownership() {
    let dir = mk_temp_dir("issue_2045_for_range_in_while");

    // 1. Runtime proof: `break` inside `for-range` targets the enclosing `while`,
    //    and safe reinitialization before `break` is admitted & executes cleanly at O0/O1.
    assert_admits_and_runs_o0_o1(
        &dir,
        "for_range_in_while_break_after_reinit",
        r#"fn main() {
    let mut t: (i32, i32) = (1, 2);
    let mut outer_runs: i32 = 0;
    while outer_runs < 5 {
        outer_runs = outer_runs + 1;
        let (a, b) = t;
        t = (a + 1, b);
        for k in 0..3 {
            let _ = k;
            if outer_runs == 2 {
                break;
            }
        }
    }
    let (fa, fb) = t;
    assert(outer_runs == 2);
    assert(fa == 3);
    assert(fb == 2);
    return;
}
"#,
    );

    // 2. Runtime proof: `continue` inside `for-range` jumps to enclosing `while` header.
    assert_admits_and_runs_o0_o1(
        &dir,
        "for_range_in_while_continue_after_reinit",
        r#"fn main() {
    let mut t: (i32, i32) = (1, 2);
    let mut i: i32 = 0;
    let mut after_for_runs: i32 = 0;
    while i < 3 {
        i = i + 1;
        let (a, b) = t;
        t = (a + 1, b);
        for k in 0..2 {
            let _ = k;
            if i == 2 {
                continue;
            }
        }
        after_for_runs = after_for_runs + 1;
    }
    let (fa, fb) = t;
    assert(after_for_runs == 2);
    assert(fa == 4);
    assert(fb == 2);
    return;
}
"#,
    );

    // 3. Negative ownership: `break` inside nested `for-range` bypasses outer reinit -> MUST REJECT!
    assert_rejects_with(
        &dir,
        "for_range_in_while_break_bypasses_reinit",
        r#"fn main() {
    let mut t: (i32, i32) = (1, 2);
    let mut i: i32 = 0;
    while i < 2 {
        let (a, b) = t;
        for k in 0..2 {
            let _ = k;
            if i == 0 {
                break;
            }
        }
        t = (a + 1, b);
        i = i + 1;
    }
    let (c, d) = t;
    let _ = c;
    let _ = d;
    return;
}
"#,
        "moved",
    );

    // 4. Negative ownership: `continue` inside nested `for-range` bypasses outer reinit -> MUST REJECT!
    assert_rejects_with(
        &dir,
        "for_range_in_while_continue_bypasses_reinit",
        r#"fn main() {
    let mut t: (i32, i32) = (1, 2);
    let mut i: i32 = 0;
    while i < 2 {
        let (a, b) = t;
        for k in 0..2 {
            let _ = k;
            if i == 0 {
                i = i + 1;
                continue;
            }
        }
        t = (a + 1, b);
        i = i + 1;
    }
    return;
}
"#,
        "moved",
    );
}

#[test]
fn for_each_nested_inside_while_transparent_control_transfer_and_ownership() {
    let dir = mk_temp_dir("issue_2045_for_each_in_while");

    assert_admits_and_runs_o0_o1(
        &dir,
        "for_each_in_while_break_after_reinit",
        r#"fn main() {
    let xs: Sequence(i32) = [10, 20];
    let mut t: (i32, i32) = (1, 2);
    let mut i: i32 = 0;
    while i < 4 {
        i = i + 1;
        let (a, b) = t;
        t = (a + 1, b);
        for x in xs {
            if x == 10 && i == 2 {
                break;
            }
        }
    }
    let (fa, fb) = t;
    assert(i == 2);
    assert(fa == 3);
    assert(fb == 2);
    return;
}
"#,
    );

    assert_rejects_with(
        &dir,
        "for_each_in_while_break_bypasses_reinit",
        r#"fn main() {
    let xs: Sequence(i32) = [10, 20];
    let mut t: (i32, i32) = (1, 2);
    let mut i: i32 = 0;
    while i < 2 {
        let (a, b) = t;
        for x in xs {
            if x == 10 {
                break;
            }
        }
        t = (a + 1, b);
        i = i + 1;
    }
    let (c, d) = t;
    let _ = c;
    let _ = d;
    return;
}
"#,
        "moved",
    );

    assert_rejects_with(
        &dir,
        "for_each_in_while_continue_bypasses_reinit",
        r#"fn main() {
    let xs: Sequence(i32) = [10, 20];
    let mut t: (i32, i32) = (1, 2);
    let mut i: i32 = 0;
    while i < 2 {
        let (a, b) = t;
        for x in xs {
            if x == 10 {
                i = i + 1;
                continue;
            }
        }
        t = (a + 1, b);
        i = i + 1;
    }
    return;
}
"#,
        "moved",
    );
}

#[test]
fn for_nested_inside_statement_loop_transparent_control_transfer_and_ownership() {
    let dir = mk_temp_dir("issue_2045_for_in_stmt_loop");

    assert_admits_and_runs_o0_o1(
        &dir,
        "for_in_stmt_loop_break_after_reinit",
        r#"fn main() {
    let mut t: (i32, i32) = (1, 2);
    let (a, b) = t;
    loop {
        t = (a + 4, b + 1);
        for k in 0..2 {
            let _ = k;
            break;
        }
        break;
    }
    let (fa, fb) = t;
    assert(fa == 5);
    assert(fb == 3);
    return;
}
"#,
    );

    assert_rejects_with(
        &dir,
        "for_in_stmt_loop_break_bypasses_reinit",
        r#"fn main() {
    let mut t: (i32, i32) = (1, 2);
    let (a, b) = t;
    loop {
        for k in 0..2 {
            if k == 0 {
                break;
            }
        }
        t = (a + 1, b);
        break;
    }
    let (c, d) = t;
    let _ = c;
    let _ = d;
    return;
}
"#,
        "moved",
    );
}

#[test]
fn while_nested_inside_for_owns_its_own_break_and_continue() {
    let dir = mk_temp_dir("issue_2045_while_in_for");

    assert_admits_and_runs_o0_o1(
        &dir,
        "while_in_for_break_targets_inner_while_only",
        r#"fn main() {
    let mut t: (i32, i32) = (1, 2);
    let mut outer_count: i32 = 0;
    for k in 0..3 {
        let _ = k;
        outer_count = outer_count + 1;
        let mut j: i32 = 0;
        while j < 5 {
            let (a, b) = t;
            t = (a + 1, b);
            j = j + 1;
            break;
        }
    }
    let (fa, fb) = t;
    assert(outer_count == 3);
    assert(fa == 4);
    assert(fb == 2);
    return;
}
"#,
    );

    assert_rejects_with(
        &dir,
        "while_in_for_inner_break_bypasses_reinit",
        r#"fn main() {
    let mut t: (i32, i32) = (1, 2);
    for k in 0..3 {
        let _ = k;
        let mut j: i32 = 0;
        while j < 2 {
            let (a, b) = t;
            if j == 0 {
                break;
            }
            t = (a + 1, b);
            j = j + 1;
        }
    }
    let (c, d) = t;
    let _ = c;
    let _ = d;
    return;
}
"#,
        "moved",
    );
}
