//! SPQ-1H H4 (WP-DIAG-01 / F-SPQ-03): Entry-point diagnostic anchoring.

use sm_front::diagnostic_authority::FrontendDiagnostic;
use sm_front::lexer::lex_tokens;
use sm_front::{parse_program, type_check_program};
use sm_profile::ParserProfile;
use sm_sema::check_source_with_profile;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempSource {
    dir: PathBuf,
    file: PathBuf,
}

impl TempSource {
    fn new(src: &str) -> Self {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("spq1h-h4-diag-{}-{seq}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let file = dir.join("case.sm");
        std::fs::write(&file, src).expect("write temp source");
        Self { dir, file }
    }
}

impl Drop for TempSource {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn assert_invalid_main_anchored(src: &str, expected_line: u32, expected_col: u32) {
    let expected_offset = src
        .rfind("main")
        .expect("test fixture must contain 'main' token");
    let program = parse_program(src).expect("fixture must parse");
    let err = type_check_program(&program).expect_err("invalid main signature must fail");
    assert_eq!(err.message, "main must have signature fn main()");
    assert_eq!(
        err.pos, expected_offset,
        "FrontendError.pos must match exact UTF-8 byte offset of 'main'"
    );
    let detail = err
        .detail
        .as_ref()
        .expect("invalid main must carry structured producer anchor detail");
    assert_eq!(detail.items.len(), 1);
    assert_eq!(detail.items[0].code, "E0201");
    assert_eq!(detail.items[0].pos, expected_offset);

    let tokens = lex_tokens(src).expect("lex source");
    let frontend = FrontendDiagnostic::from_type_check_error_in(src, &tokens, &err);
    assert_eq!(frontend.code, "E0201");
    let range = frontend
        .range
        .clone()
        .expect("anchored invalid main must produce proven token range");
    assert_eq!(range, expected_offset..expected_offset + "main".len());
    assert_eq!(&src[range], "main");

    let sema_err = check_source_with_profile(src, &ParserProfile::foundation_default())
        .expect_err("sema check must fail for invalid main");
    assert_eq!(sema_err.diag.code, "E0201");
    assert_eq!(sema_err.diag.mark.line, expected_line);
    assert_eq!(sema_err.diag.mark.col, expected_col);
    assert!(
        !sema_err.diag.rendered.contains("(location unavailable)"),
        "anchored invalid main must not render as location unavailable:\n{}",
        sema_err.diag.rendered
    );
    assert!(
        sema_err
            .diag
            .rendered
            .contains(&format!("line {expected_line}, col {expected_col}"))
            || sema_err
                .diag
                .rendered
                .contains(&format!("{expected_line}:{expected_col}")),
        "rendered diagnostic must include real line/col ({expected_line}:{expected_col}):\n{}",
        sema_err.diag.rendered
    );
}

#[test]
fn invalid_main_return_type_is_anchored_to_main_declaration() {
    let src = "fn main() -> i32 {\n    return 1;\n}\n";
    assert_invalid_main_anchored(src, 1, 4);
}

#[test]
fn invalid_main_arguments_are_anchored_to_main_declaration() {
    let src = "fn main(x: i32) {\n    return;\n}\n";
    assert_invalid_main_anchored(src, 1, 4);
}

#[test]
fn invalid_main_after_other_declarations_never_points_to_line_one() {
    let src = concat!(
        "record Pair { a: i32, b: i32 }\n",
        "\n",
        "fn helper(v: i32) -> i32 {\n",
        "    return v + 1;\n",
        "}\n",
        "\n",
        "fn main() -> i32 {\n",
        "    return helper(1);\n",
        "}\n",
    );
    assert_invalid_main_anchored(src, 7, 4);
}

#[test]
fn invalid_main_multiline_signature_anchors_to_main_token() {
    let src = concat!(
        "fn helper() -> i32 { return 0; }\n",
        "fn\n",
        "    main(\n",
        "        x: i32\n",
        "    ) -> i32 {\n",
        "    return x;\n",
        "}\n",
    );
    assert_invalid_main_anchored(src, 3, 5);
}

#[test]
fn invalid_main_after_multibyte_utf8_has_exact_byte_offset_and_cli_json_span() {
    let src = concat!(
        "// Привет мир — 日本語コメント\n",
        "fn greet() -> text {\n",
        "    return \"héllo 🚀\";\n",
        "}\n",
        "fn main() -> i32 {\n",
        "    return 0;\n",
        "}\n",
    );
    assert_invalid_main_anchored(src, 5, 4);

    let expected_start = src.find("fn main").expect("fn main") + 3;
    let expected_end = expected_start + 4;
    let tmp = TempSource::new(src);

    let human = Command::new(env!("CARGO_BIN_EXE_smc"))
        .args(["check", tmp.file.to_str().unwrap(), "--format", "human"])
        .output()
        .expect("run smc check human");
    assert!(!human.status.success());
    let human_combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&human.stdout),
        String::from_utf8_lossy(&human.stderr)
    );
    assert!(human_combined.contains("E0201"), "{human_combined}");
    assert!(
        human_combined.contains("main must have signature fn main()"),
        "{human_combined}"
    );
    assert!(
        !human_combined.contains("(location unavailable)"),
        "{human_combined}"
    );
    assert!(
        human_combined.contains("5:4") || human_combined.contains("line 5, col 4"),
        "expected line 5 col 4 in human output:\n{human_combined}"
    );

    let json_out = Command::new(env!("CARGO_BIN_EXE_smc"))
        .args(["check", tmp.file.to_str().unwrap(), "--format", "json"])
        .output()
        .expect("run smc check json");
    assert!(!json_out.status.success());
    let json_text = String::from_utf8(json_out.stdout).expect("utf8 json stdout");
    let parsed: serde_json::Value =
        serde_json::from_str(&json_text).expect("valid diagnostic json");
    let diags = parsed["diagnostics"].as_array().expect("diagnostics array");
    assert_eq!(diags.len(), 1);
    assert_eq!(diags[0]["code"], "E0201");
    assert_eq!(diags[0]["message"], "main must have signature fn main()");
    let range = &diags[0]["range"];
    assert_eq!(range["start"]["offset"], expected_start as u64);
    assert_eq!(range["end"]["offset"], expected_end as u64);
    assert_eq!(range["start"]["line"], 5);
    assert_eq!(range["start"]["column"], 4);
    assert_eq!(range["end"]["line"], 5);
    assert_eq!(range["end"]["column"], 8);
}

#[test]
fn missing_main_in_library_module_preserves_truthful_absent_span() {
    let src = concat!(
        "fn add(a: i32, b: i32) -> i32 {\n",
        "    return a + b;\n",
        "}\n",
    );
    let program = parse_program(src).expect("library module parses");
    let err = type_check_program(&program).expect_err("missing main must fail");
    assert_eq!(err.message, "program must define fn main()");
    assert!(
        err.detail.is_none(),
        "missing main has no declaration site and must not synthesize an anchor detail"
    );

    let tokens = lex_tokens(src).expect("lex source");
    let frontend = FrontendDiagnostic::from_type_check_error_in(src, &tokens, &err);
    assert_eq!(frontend.code, "E0201");
    assert_eq!(
        frontend.range, None,
        "missing main must not invent a 1:1 range"
    );

    let sema_err = check_source_with_profile(src, &ParserProfile::foundation_default())
        .expect_err("sema check fails for missing main");
    assert_eq!(sema_err.diag.code, "E0201");
    assert_eq!(sema_err.diag.mark.line, 0);
    assert_eq!(sema_err.diag.mark.col, 0);
    assert!(
        sema_err.diag.rendered.contains("(location unavailable)"),
        "missing main must render location unavailable instead of 1:1:\n{}",
        sema_err.diag.rendered
    );

    let tmp = TempSource::new(src);
    let json_out = Command::new(env!("CARGO_BIN_EXE_smc"))
        .args(["check", tmp.file.to_str().unwrap(), "--format", "json"])
        .output()
        .expect("run smc check json for missing main");
    assert!(!json_out.status.success());
    let json_text = String::from_utf8(json_out.stdout).expect("utf8 json stdout");
    let parsed: serde_json::Value =
        serde_json::from_str(&json_text).expect("valid diagnostic json");
    let diags = parsed["diagnostics"].as_array().expect("diagnostics array");
    assert_eq!(diags.len(), 1);
    assert_eq!(diags[0]["code"], "E0201");
    assert_eq!(diags[0]["message"], "program must define fn main()");
    assert!(
        diags[0]["range"].is_null(),
        "missing main JSON range must be null, got: {}",
        diags[0]["range"]
    );
}

#[test]
fn empty_source_file_fails_without_inventing_main_span() {
    let tmp = TempSource::new("");
    let json_out = Command::new(env!("CARGO_BIN_EXE_smc"))
        .args(["check", tmp.file.to_str().unwrap(), "--format", "json"])
        .output()
        .expect("run smc check json for empty source");
    assert!(!json_out.status.success());
    let json_text = String::from_utf8(json_out.stdout).expect("utf8 json stdout");
    let parsed: serde_json::Value =
        serde_json::from_str(&json_text).expect("valid diagnostic json");
    let diags = parsed["diagnostics"].as_array().expect("diagnostics array");
    assert!(!diags.is_empty());
    assert!(
        diags[0]["range"].is_null(),
        "empty source must not invent a source range: {}",
        diags[0]
    );
}

#[test]
fn valid_main_and_unrelated_type_error_regressions_preserved() {
    let valid = "fn helper() -> i32 { return 1; }\nfn main() {\n    let x: i32 = helper();\n    print(to_text(x));\n}\n";
    check_source_with_profile(valid, &ParserProfile::foundation_default())
        .expect("valid main passes");

    let bad_body = "fn main() {\n    let x: i32 = \"nope\";\n}\n";
    let err = check_source_with_profile(bad_body, &ParserProfile::foundation_default())
        .expect_err("type mismatch in body fails");
    assert_eq!(err.diag.code, "E0201");
}
