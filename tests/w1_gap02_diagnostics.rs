//! SEP-EVO-W1-B / GAP-02: truthful diagnostics for programs a learner hits
//! first.
//!
//! - B1: call argument, arity and closure-invocation failures carry the callee
//!   identifier as their proven anchor (JSON range, canonical human and legacy
//!   text agree); unknown-function and return-type failures stay unlocated.
//! - B2: nominal types (records, enums) are named in E0201 type mismatches,
//!   never shown as `SymbolId(n)`.
//! - B3: an imported helper that fails to parse keeps E0009 with null source
//!   and range, and its text names the helper line and Unicode-scalar column.
//! - B4: sequence index traps report the index and the sequence length within
//!   the existing runtime error class; the stable needle is unchanged.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static DIR_COUNTER: AtomicUsize = AtomicUsize::new(0);

fn mk_temp_dir(prefix: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "sm-w1-gap02-{}-{}-{}",
        prefix,
        std::process::id(),
        DIR_COUNTER.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("root")).expect("mkdir");
    dir
}

fn smc_in(dir: &Path, args: &[&str]) -> (i32, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_smc"))
        .current_dir(dir)
        .args(args)
        .output()
        .expect("run smc");
    (
        out.status.code().unwrap_or(-1),
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
        .replace("\r\n", "\n"),
    )
}

fn json_report(dir: &Path, file: &str) -> serde_json::Value {
    let out = Command::new(env!("CARGO_BIN_EXE_smc"))
        .current_dir(dir)
        .args(["check", file, "--format", "json"])
        .output()
        .expect("run smc");
    assert_eq!(out.status.code(), Some(1));
    serde_json::from_slice(&out.stdout).expect("json report")
}

/// 1-based line and byte column, the convention of the legacy renderer.
fn line_col(src: &str, offset: usize) -> (usize, usize) {
    let before = &src[..offset];
    let line = before.matches('\n').count() + 1;
    let col = offset - before.rfind('\n').map(|i| i + 1).unwrap_or(0) + 1;
    (line, col)
}

struct Anchored {
    name: &'static str,
    src: &'static str,
    /// the anchored callee token and its byte offset marker: the callee is the
    /// last occurrence of `token(` in `src`.
    token: &'static str,
    fragment: &'static str,
}

const ANCHORED: &[Anchored] = &[
    Anchored {
        name: "arg_type",
        src: "fn inc(x: i32) -> i32 {\n    return x + 1;\n}\nfn main() {\n    let y: i32 = inc(true);\n    let _ = y;\n    return;\n}\n",
        token: "inc",
        fragment: "arg 0 for 'inc' has type Bool, expected I32",
    },
    Anchored {
        name: "arity",
        src: "fn inc(x: i32) -> i32 {\n    return x + 1;\n}\nfn main() {\n    let y: i32 = inc(1, 2);\n    let _ = y;\n    return;\n}\n",
        token: "inc",
        fragment: "inc",
    },
    Anchored {
        name: "closure_arity",
        src: "fn main() {\n    let f: Closure(i32 -> i32) = (x => x + 1);\n    let y: i32 = f(1, 2);\n    let _ = y;\n    return;\n}\n",
        token: "f",
        fragment: "one positional argument per closure parameter",
    },
    Anchored {
        name: "closure_arg_type",
        src: "fn main() {\n    let f: Closure(i32 -> i32) = (x => x + 1);\n    let y: i32 = f(true);\n    let _ = y;\n    return;\n}\n",
        token: "f",
        fragment: "closure argument for 'f'",
    },
    Anchored {
        name: "unicode_before_call",
        src: "fn inc(x: i32) -> i32 {\n    return x + 1;\n}\nfn main() {\n    let s: text = \"\u{e9}\u{1f642}\";\n    let _ = s;\n    let y: i32 = inc(true);\n    let _ = y;\n    return;\n}\n",
        token: "inc",
        fragment: "arg 0 for 'inc'",
    },
];

#[test]
fn call_failures_are_anchored_at_the_callee_identifier() {
    for case in ANCHORED {
        let dir = mk_temp_dir(case.name);
        std::fs::write(dir.join("input.sm"), case.src).expect("write");
        let start = case
            .src
            .rfind(&format!("{}(", case.token))
            .unwrap_or_else(|| panic!("{}: callee not found", case.name));
        let end = start + case.token.len();
        let (line, col) = line_col(case.src, start);

        let report = json_report(&dir, "input.sm");
        let diag = &report["diagnostics"][0];
        assert_eq!(diag["code"], "E0201", "{}: {report}", case.name);
        assert_eq!(
            diag["range"]["start"]["offset"].as_u64(),
            Some(start as u64),
            "{}: {report}",
            case.name
        );
        assert_eq!(
            diag["range"]["end"]["offset"].as_u64(),
            Some(end as u64),
            "{}: {report}",
            case.name
        );

        let (code, legacy) = smc_in(
            &dir,
            &["check", "input.sm", "--no-cache", "--color", "never"],
        );
        assert_eq!(code, 1, "{}", case.name);
        assert!(legacy.contains(case.fragment), "{}: {legacy}", case.name);
        assert!(
            legacy.contains(&format!("at line {line}:{col}")),
            "{}: expected at line {line}:{col}: {legacy}",
            case.name
        );
        assert!(!legacy.contains("location unavailable"), "{}", case.name);

        // compile agrees on the rejection and on the proven offset.
        let (code, compile) = smc_in(&dir, &["compile", "input.sm", "-o", "out.smc"]);
        assert_ne!(code, 0, "{}", case.name);
        assert!(
            compile.contains(&format!("at {start}:")),
            "{}: {compile}",
            case.name
        );
        assert!(!dir.join("out.smc").exists(), "{}", case.name);
    }
}

#[test]
fn errors_inside_call_arguments_keep_their_own_location() {
    // The operator failure inside the argument is not the call's failure, so it
    // must not borrow the callee anchor.
    let dir = mk_temp_dir("nested");
    let src = "fn inc(x: i32) -> i32 {\n    return x + 1;\n}\nfn main() {\n    let y: i32 = inc(1 + true);\n    let _ = y;\n    return;\n}\n";
    std::fs::write(dir.join("input.sm"), src).expect("write");
    let report = json_report(&dir, "input.sm");
    let diag = &report["diagnostics"][0];
    // SEP-W5T / RO-09-1: located at the argument expression itself.
    assert_eq!(
        diag["range"]["start"]["offset"].as_u64(),
        Some(src.find("1 + true").unwrap() as u64),
        "{report}"
    );
}

#[test]
fn nominal_types_are_named_in_type_mismatches() {
    let cases = [
        (
            "record_let",
            "record Point { x: i32 }\nrecord Size { w: i32 }\nfn main() {\n    let p: Point = Size { w: 1 };\n    let _ = p;\n    return;\n}\n",
            "Record(Point) vs Record(Size)",
        ),
        (
            "enum_arg",
            "enum Color { Red, Blue }\nenum Shape { Dot }\nfn paint(c: Color) -> i32 {\n    return 1;\n}\nfn main() {\n    let y: i32 = paint(Shape::Dot);\n    let _ = y;\n    return;\n}\n",
            "has type Adt(Shape), expected Adt(Color)",
        ),
        (
            "record_return",
            "record Point { x: i32 }\nfn make() -> Point {\n    return 1;\n}\nfn main() {\n    let p: Point = make();\n    let _ = p;\n    return;\n}\n",
            "return type mismatch: expected Record(Point), got I32",
        ),
    ];
    for (name, src, fragment) in cases {
        let dir = mk_temp_dir(name);
        std::fs::write(dir.join("input.sm"), src).expect("write");
        let (code, legacy) = smc_in(
            &dir,
            &["check", "input.sm", "--no-cache", "--color", "never"],
        );
        assert_eq!(code, 1, "{name}");
        assert!(legacy.contains(fragment), "{name}: {legacy}");
        assert!(!legacy.contains("SymbolId("), "{name}: {legacy}");
    }
}

#[test]
fn scalar_type_mismatch_text_is_unchanged() {
    let dir = mk_temp_dir("scalar");
    let src = "fn main() {\n    let x: i32 = 1u32;\n    let _ = x;\n    return;\n}\n";
    std::fs::write(dir.join("input.sm"), src).expect("write");
    let (_, legacy) = smc_in(
        &dir,
        &["check", "input.sm", "--no-cache", "--color", "never"],
    );
    assert!(
        legacy.contains("type mismatch in let 'x': I32 vs U32"),
        "{legacy}"
    );
}

#[test]
fn imported_helper_parse_failure_names_helper_line_and_scalar_column() {
    let dir = mk_temp_dir("e0009");
    std::fs::write(
        dir.join("main.sm"),
        "Import \"helper.sm\"\nfn main() {\n    let x: i32 = helper();\n    let _ = x;\n    return;\n}\n",
    )
    .expect("write main");
    // Line 2: two non-ASCII scalars precede the malformed token; its byte
    // column is 24 but its Unicode-scalar column is 18.
    std::fs::write(
        dir.join("helper.sm"),
        "fn helper() -> i32 {\n    let s: text = \"\u{e9}\u{1f642}\"; @\n    return 1;\n}\n",
    )
    .expect("write helper");

    let report = json_report(&dir, "main.sm");
    let diag = &report["diagnostics"][0];
    assert_eq!(diag["code"], "E0009", "{report}");
    assert!(diag["source"].is_null(), "{report}");
    assert!(diag["range"].is_null(), "{report}");

    let (code, legacy) = smc_in(
        &dir,
        &["check", "main.sm", "--no-cache", "--color", "never"],
    );
    assert_eq!(code, 1);
    assert!(legacy.contains("helper.sm:2:"), "{legacy}");
    let helper = std::fs::read_to_string(dir.join("helper.sm")).expect("read");
    let at = helper.find('@').expect("marker");
    let line_start = helper[..at].rfind('\n').map(|i| i + 1).unwrap_or(0);
    let scalar_col = helper[line_start..at].chars().count() + 1;
    assert!(
        legacy.contains(&format!("helper.sm:2:{scalar_col})")),
        "expected scalar column {scalar_col}: {legacy}"
    );
}

fn run_trap(name: &str, src: &str) -> String {
    let dir = mk_temp_dir(name);
    std::fs::write(dir.join("input.sm"), src).expect("write");
    let (code, out) = smc_in(&dir, &["compile", "input.sm", "-o", "out.smc"]);
    assert_eq!(code, 0, "{name}: {out}");
    let (code, out) = smc_in(&dir, &["run-smc", "out.smc"]);
    assert_ne!(code, 0, "{name}: trap expected: {out}");
    out
}

#[test]
fn sequence_index_traps_report_index_and_length() {
    let out = run_trap(
        "oob",
        "fn main() {\n    let s: Sequence(i32) = [1, 2, 3];\n    let i: i32 = 3;\n    let v: i32 = s[i];\n    let _ = v;\n    return;\n}\n",
    );
    assert!(
        out.contains("SEQUENCE_GET index out of bounds: 3 (length 3)"),
        "{out}"
    );

    let out = run_trap(
        "negative",
        "fn main() {\n    let s: Sequence(i32) = [1, 2, 3];\n    let i: i32 = 0 - 1;\n    let v: i32 = s[i];\n    let _ = v;\n    return;\n}\n",
    );
    assert!(
        out.contains("SEQUENCE_GET index must be non-negative: -1 (length 3)"),
        "{out}"
    );
}

/// SEP-EVO-W1-G / GAP-02: the original SAPA-DAIX B08 bug1 and bug2 witnesses
/// (and sibling quad-condition sites) carry the condition / scrutinee token as
/// their proven range. A condition with no parser anchor stays unlocated.
#[test]
fn b08_condition_and_exhaustiveness_failures_are_located() {
    // (name, source, anchored token, its 0-based occurrence, fragment)
    let cases: &[(&str, &str, &str, usize, &str)] = &[
        (
            "b08_bug1_if_quad",
            "fn main() {\n    let sensor: quad = S;\n    if sensor { print(\"ON\"); }\n    return;\n}\n",
            "sensor",
            1,
            "if condition must be bool; explicit compare is required for quad",
        ),
        (
            "b08_bug2_missing_arm",
            "enum Mode { Idle, Run, Fault }\nfn code(m: Mode) -> i32 {\n    match m {\n        Mode::Idle => { return 0; }\n        Mode::Run => { return 1; }\n    }\n}\nfn main() { let _ = code(Mode::Fault); return; }\n",
            "m",
            // occurrences of "m" as a whole token: the parameter, then the scrutinee.
            1,
            "non-exhaustive match for enum 'Mode'; missing variants: Fault",
        ),
        (
            "while_quad",
            "fn main() {\n    let q: quad = T;\n    while q {\n        return;\n    }\n    return;\n}\n",
            "q",
            1,
            "while condition must be bool",
        ),
        (
            "match_expression_missing_arm",
            "enum Mode { Idle, Run }\nfn code(m: Mode) -> i32 {\n    let v: i32 = match m {\n        Mode::Idle => { 0 }\n    };\n    return v;\n}\nfn main() { let _ = code(Mode::Run); return; }\n",
            "m",
            1,
            "non-exhaustive match expression for enum 'Mode'",
        ),
    ];
    for &(name, src, token, nth, fragment) in cases {
        let dir = mk_temp_dir(name);
        std::fs::write(dir.join("input.sm"), src).expect("write");
        let start = whole_token_offsets(src, token)
            .get(nth)
            .copied()
            .unwrap_or_else(|| panic!("{name}: token not found"));
        let (line, col) = line_col(src, start);

        let report = json_report(&dir, "input.sm");
        let diag = &report["diagnostics"][0];
        assert_eq!(diag["code"], "E0201", "{name}: {report}");
        assert!(
            diag["message"].as_str().unwrap_or("").contains(fragment),
            "{name}: {report}"
        );
        assert_eq!(
            diag["range"]["start"]["offset"].as_u64(),
            Some(start as u64),
            "{name}: {report}"
        );
        assert_eq!(
            diag["range"]["end"]["offset"].as_u64(),
            Some((start + token.len()) as u64),
            "{name}: {report}"
        );

        let (code, legacy) = smc_in(
            &dir,
            &["check", "input.sm", "--no-cache", "--color", "never"],
        );
        assert_eq!(code, 1, "{name}");
        assert!(
            legacy.contains(&format!("at line {line}:{col}")),
            "{name}: expected at line {line}:{col}: {legacy}"
        );

        let (code, compile) = smc_in(&dir, &["compile", "input.sm", "-o", "out.smc"]);
        assert_ne!(code, 0, "{name}");
        assert!(
            compile.contains(&format!("at {start}:")),
            "{name}: {compile}"
        );
        assert!(!dir.join("out.smc").exists(), "{name}");
    }

    // SEP-W5T / RO-09-1: a literal condition is located at the literal
    // (pinned by the 7hell type_invalid snapshot).
    let dir = mk_temp_dir("literal_condition");
    let src = "fn main() {\n    if 1 {\n        return;\n    }\n}\n";
    std::fs::write(dir.join("input.sm"), src).expect("write");
    let report = json_report(&dir, "input.sm");
    assert_eq!(
        report["diagnostics"][0]["range"]["start"]["offset"].as_u64(),
        Some(src.find("1 {").unwrap() as u64),
        "{report}"
    );
}

/// Byte offsets of `token` where it is not part of a longer identifier.
fn whole_token_offsets(src: &str, token: &str) -> Vec<usize> {
    let ident = |c: char| c.is_ascii_alphanumeric() || c == '_';
    src.match_indices(token)
        .map(|(i, _)| i)
        .filter(|&i| {
            !src[..i].chars().next_back().is_some_and(ident)
                && !src[i + token.len()..].chars().next().is_some_and(ident)
        })
        .collect()
}

/// SEP-EVO-W1-G / GAP-02: every type-check failure names nominal types, not
/// only the B2 sites (one choke point at the type-check entry).
#[test]
fn nominal_types_are_named_in_every_type_check_failure() {
    let cases = [
        (
            "contains_enum",
            "enum Mode { Idle, Run }\nfn main() {\n    let xs: Sequence(Mode) = [Mode::Idle];\n    assert(contains(xs, Mode::Run));\n    return;\n}\n",
            "element type Adt(Mode)",
        ),
        (
            "map_get_default",
            "record P { x: i32 }\nfn main() {\n    let mut m: Map(i32, P) = map_empty();\n    let v = map_get(m, 1, 0);\n    let _ = v;\n    return;\n}\n",
            "Record(P)",
        ),
    ];
    for (name, src, fragment) in cases {
        let dir = mk_temp_dir(name);
        std::fs::write(dir.join("input.sm"), src).expect("write");
        let report = json_report(&dir, "input.sm");
        let message = report["diagnostics"][0]["message"].as_str().unwrap_or("");
        assert!(message.contains(fragment), "{name}: {report}");
        assert!(!message.contains("SymbolId("), "{name}: {report}");
    }
}
