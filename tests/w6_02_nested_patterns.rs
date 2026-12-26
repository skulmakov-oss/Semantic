//! SEP-W6-02 nested and tuple patterns (Foundation Source 1.3 candidate,
//! OWNER decision D4 option B: same candidate as W6-01).
//!
//! Executable evidence, lowered onto the existing instruction set (no new
//! opcode, SemCode revision, verifier rule, VM behavior or cost-model change):
//!
//! * nested enum patterns (`Option::Some(Option::Some(x))`, `Result::Ok(Option::Some(x))`);
//! * record patterns inside enum payloads;
//! * tuple scrutinees and tuple patterns in `match`;
//! * refutable enum let-else (`let Option::Some(v) = o else return d;`);
//! * literals, ranges and or-patterns inside payloads;
//! * exhaustiveness over nested patterns (pattern-matrix usefulness).
//!
//! Fixtures live under `tests/fixtures/w6_02/`.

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
        .join("tests/fixtures/w6_02")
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

#[test]
fn w6_02_nested_enum_patterns_run_at_o0_and_o1() {
    let dir = mk_temp_dir("w6_02_nested");
    let out = run_fixture(&dir, "nested_option.sm");
    assert_eq!(out.lines().collect::<Vec<_>>(), ["41", "-1", "-2"], "{out}");
    let out = run_fixture(&dir, "nested_result_option.sm");
    assert_eq!(
        out.lines().collect::<Vec<_>>(),
        ["40", "3", "0", "107"],
        "{out}"
    );
    let out = run_fixture(&dir, "generic_enum.sm");
    assert_eq!(out.lines().collect::<Vec<_>>(), ["12", "-1", "0"], "{out}");
}

#[test]
fn w6_02_record_fields_count_toward_exhaustiveness() {
    let dir = mk_temp_dir("w6_02_exhaustive_record");
    let out = run_fixture(&dir, "exhaustive_record.sm");
    assert_eq!(
        out.lines().collect::<Vec<_>>(),
        ["7", "-1", "-2", "0"],
        "{out}"
    );
}

#[test]
fn w6_02_tuple_scrutinee_and_tuple_patterns_run() {
    let dir = mk_temp_dir("w6_02_tuple");
    let out = run_fixture(&dir, "tuple_scrutinee.sm");
    assert_eq!(
        out.lines().collect::<Vec<_>>(),
        ["0", "5", "15", "102", "109"],
        "{out}"
    );
}

#[test]
fn w6_02_literals_ranges_and_or_inside_payloads_run() {
    let dir = mk_temp_dir("w6_02_payload");
    let out = run_fixture(&dir, "payload_literals.sm");
    assert_eq!(
        out.lines().collect::<Vec<_>>(),
        ["1", "2", "3", "4", "1", "2", "3", "0"],
        "{out}"
    );
}

/// An or-pattern inside an or-alternative captures its name once per inner
/// alternative; that is still one binding of the name.
#[test]
fn w6_02_or_pattern_inside_an_or_alternative_runs() {
    let dir = mk_temp_dir("w6_02_or_in_or");
    let out = run_fixture(&dir, "or_inside_or.sm");
    assert_eq!(
        out.lines().collect::<Vec<_>>(),
        ["1", "2", "3", "-1", "40", "50", "-2", "607", "809", "-3", "1001", "1002", "-4"],
        "{out}"
    );
}

/// The or-expansion limit is for nested patterns: a flat arm may list more
/// alternatives, also when another arm of the same match is nested.
#[test]
fn w6_02_flat_or_arm_beside_a_nested_arm_is_not_limited() {
    let dir = mk_temp_dir("w6_02_flat_or");
    let variants: Vec<String> = (0..65).map(|i| format!("V{i}")).collect();
    let arm: Vec<String> = variants.iter().map(|v| format!("E::{v}")).collect();
    let source = format!(
        "enum E {{ {}, Nest(Option(i32)) }}\n\
         fn f(e: E) -> i32 {{\n\
             let r: i32 = match e {{\n\
                 E::Nest(Option::Some(x)) => {{ x }}\n\
                 {} => {{ 1 }}\n\
                 _ => {{ 2 }}\n\
             }};\n\
             return r;\n\
         }}\n\
         fn main() {{\n\
             print(to_text(f(E::Nest(Option::Some(9)))));\n\
             print(to_text(f(E::V0)));\n\
             print(to_text(f(E::V64)));\n\
             print(to_text(f(E::Nest(Option::None))));\n\
             return;\n\
         }}\n",
        variants.join(", "),
        arm.join(" | ")
    );
    let path = dir.join("flat_or.sm");
    std::fs::write(&path, source).expect("write source");
    let out = run_everywhere(&dir, "flat_or", path.to_str().unwrap());
    assert_eq!(
        out.lines().collect::<Vec<_>>(),
        ["9", "1", "1", "2"],
        "{out}"
    );
}

#[test]
fn w6_02_record_pattern_inside_enum_payload_runs() {
    let dir = mk_temp_dir("w6_02_record");
    let out = run_fixture(&dir, "record_in_payload.sm");
    assert_eq!(
        out.lines().collect::<Vec<_>>(),
        ["9", "5", "5", "0"],
        "{out}"
    );
}

#[test]
fn w6_02_enum_let_else_binds_into_the_enclosing_scope() {
    let dir = mk_temp_dir("w6_02_let_else");
    let out = run_fixture(&dir, "let_else_enum.sm");
    assert_eq!(
        out.lines().collect::<Vec<_>>(),
        ["5", "9", "3", "-1", "-1"],
        "{out}"
    );
}

#[test]
fn w6_02_enum_let_else_else_payload_sees_the_outer_binding_it_shadows() {
    // R2 finding 1: the `else return` must be lowered with the scope as it
    // was before the pattern's bindings, as the checker types it.
    let dir = mk_temp_dir("w6_02_let_else_shadow");
    let out = run_fixture(&dir, "let_else_shadow.sm");
    assert_eq!(out.lines().collect::<Vec<_>>(), ["3", "7"], "{out}");
    let out = run_fixture(&dir, "let_else_shadow_loop.sm");
    assert_eq!(out.lines().collect::<Vec<_>>(), ["100"], "{out}");
}

#[test]
fn w6_02_enum_let_else_forms_or_record_tuple_loop_and_u32_payloads() {
    let dir = mk_temp_dir("w6_02_let_else_forms");
    let out = run_fixture(&dir, "let_else_forms.sm");
    assert_eq!(
        out.lines().collect::<Vec<_>>(),
        ["4", "8", "-1", "5", "-9", "-9", "5", "0", "3", "1", "1", "2", "3"],
        "{out}"
    );
}

#[test]
fn w6_02_nested_patterns_work_at_every_match_site() {
    let dir = mk_temp_dir("w6_02_sites");
    let out = run_fixture(&dir, "all_sites.sm");
    assert_eq!(
        out.lines().collect::<Vec<_>>(),
        ["3", "-1", "-2", "8", "0", "6", "0", "40", "5", "4", "9"],
        "{out}"
    );
}

#[test]
fn w6_02_nested_ref_captures_borrow_and_do_not_move() {
    let dir = mk_temp_dir("w6_02_ref");
    let out = run_fixture(&dir, "nested_ref.sm");
    assert_eq!(
        out.lines().collect::<Vec<_>>(),
        ["hello", "hello", "none", "none", "y", "x", "z"],
        "{out}"
    );
}

#[test]
fn w6_02_exhaustive_nested_matches_need_no_default() {
    let dir = mk_temp_dir("w6_02_exhaustive");
    let out = run_fixture(&dir, "exhaustive_no_default.sm");
    assert_eq!(
        out.lines().collect::<Vec<_>>(),
        ["1", "2", "3", "4", "5", "0", "0", "-2"],
        "{out}"
    );
}

#[test]
fn w6_02_guard_runs_once_per_arm_and_false_guard_moves_to_next_arm() {
    let dir = mk_temp_dir("w6_02_guard");
    let out = run_fixture(&dir, "guard_once.sm");
    // f: one guard, arm taken. g(None, Some(4)): second alternative binds 4,
    // one guard, arm taken. g(Some(-1), Some(4)): the first alternative binds
    // -1, its guard is false, control moves to the next arm (P1-A rule 4).
    assert_eq!(
        out.lines().collect::<Vec<_>>(),
        ["guard", "1", "guard", "4", "guard", "0"],
        "{out}"
    );
}

#[test]
fn w6_02_nested_match_equals_the_hand_split_oracle() {
    let dir = mk_temp_dir("w6_02_oracle");
    let out = run_fixture(&dir, "oracle_nested.sm");
    assert!(!out.contains("MISMATCH"), "{out}");
    assert_eq!(
        out.lines().collect::<Vec<_>>(),
        ["1", "2", "3", "4", "5", "6", "6", "7", "8"],
        "{out}"
    );
}

#[test]
fn w6_02_negative_matrix_rejects_at_typecheck() {
    let dir = mk_temp_dir("w6_02_neg");
    let check_rejects: &[(&str, &str)] = &[
        (
            "nonexhaustive_nested.sm",
            "missing pattern: Option::Some(Option::None)",
        ),
        (
            "guarded_not_exhaustive.sm",
            "missing pattern: Option::Some(Option::None)",
        ),
        (
            "nonexhaustive_tuple.sm",
            "non-exhaustive match for tuple of 2 items; missing pattern: (N, N)",
        ),
        (
            "nonexhaustive_record.sm",
            "non-exhaustive match for enum 'Shape'; missing pattern: Shape::Dot(Point { x: _, y: _ })",
        ),
        (
            "or_blowup.sm",
            "nested pattern expands to 65536 or-alternatives, more than the limit of 64",
        ),
        ("tuple_arity.sm", "tuple pattern arity mismatch"),
        (
            "tuple_one_item.sm",
            "tuple pattern requires at least two items",
        ),
        (
            "tuple_pattern_on_enum.sm",
            "tuple pattern requires tuple value",
        ),
        ("duplicate_binding.sm", "pattern binds 'x' more than once"),
        (
            "or_binding_mismatch.sm",
            "all or-pattern alternatives must bind the same names",
        ),
        (
            "or_flat_repeated_binding.sm",
            "all or-pattern alternatives must bind the same names",
        ),
        (
            "payload_type_mismatch.sm",
            "quad match pattern requires quad scrutinee",
        ),
        (
            "record_unknown_field.sm",
            "record type 'Point' has no field named 'z' in record pattern",
        ),
        ("record_scrutinee.sm", "expected '::' in enum match pattern"),
        (
            "bool_scrutinee.sm",
            "match expression is allowed only for quad, enum, Option(T), Result(T, E), i32, u32, or tuple scrutinee",
        ),
        (
            "let_enum_without_else.sm",
            "enum pattern let is refutable and requires let-else",
        ),
        (
            "let_else_ref.sm",
            "enum let-else does not yet support `ref` captures",
        ),
        ("let_else_non_enum.sm", "enum let-else requires an enum"),
        ("nested_move_reuse.sm", "use of partially moved value"),
        (
            "let_else_same_name_move.sm",
            "use of partially moved value",
        ),
        ("nested_ref_then_move.sm", "cannot move from borrowed path"),
    ];
    for (file, fragment) in check_rejects {
        assert_check_rejects(&dir, file, fragment);
    }
}

/// The message of the parse error `source` must produce.
fn parse_error(source: &str) -> String {
    sm_front::parse_program(source)
        .expect_err("source must not parse")
        .message
}

#[test]
fn w6_02_let_else_diagnostic_example_compiles_and_runs() {
    let message = parse_error(
        "fn f(value: Option(i32)) { let Option::Some(v) = value; return; } fn main() { return; }",
    );
    assert!(message.starts_with("enum pattern let is refutable and requires let-else"));
    let example = message
        .split('`')
        .nth(1)
        .unwrap_or_else(|| panic!("no example in {message:?}"));
    // The suggested statement is pasted unchanged into a program.
    let source = format!(
        "fn show(value: Option(i32)) {{\n    {example}\n    print(to_text(v));\n    return;\n}}\n\
         fn main() {{\n    show(Option::Some(7));\n    show(Option::None);\n    return;\n}}\n"
    );
    let dir = mk_temp_dir("w6_02_let_else_example");
    let path = dir.join("example.sm");
    std::fs::write(&path, source).expect("write example");
    let out = run_everywhere(&dir, "example", path.to_str().unwrap());
    assert_eq!(out.lines().collect::<Vec<_>>(), ["7"]);
}

#[test]
fn w6_02_sub_pattern_diagnostic_lists_only_accepted_forms() {
    let slot = |form: &str| {
        format!("fn main() {{ match o {{ Option::Some({form}) => {{}} _ => {{}} }} return; }}")
    };
    let message = parse_error(&slot(".."));
    let forms: Vec<&str> = message
        .strip_prefix("expected sub-pattern: ")
        .unwrap_or_else(|| panic!("unexpected message {message:?}"))
        .split(" | ")
        .collect();
    assert!(forms.len() >= 9, "{forms:?}");
    for form in forms {
        // `int` stands for a literal; every other form is source text as is.
        let source = slot(&form.replace("int", "1"));
        if let Err(err) = sm_front::parse_program(&source) {
            panic!("suggested form {form:?} does not parse: {}", err.message);
        }
    }
    // The hint changed, not the grammar: rest patterns stay rejected.
    for form in ["E::A(..)", "P { .. }", "P { x, .. }", "(x, ..)"] {
        assert!(sm_front::parse_program(&slot(form)).is_err(), "{form}");
    }
}

/// The arm patterns in `body`: of statement matches, of `let` match
/// expressions and of the matches in the body of a `let` loop expression.
fn arm_patterns<'a>(
    program: &'a sm_front::Program,
    body: &[sm_front::StmtId],
    out: &mut Vec<&'a sm_front::types::MatchPattern>,
) {
    for stmt in body {
        match program.arena.stmt(*stmt) {
            sm_front::Stmt::Match { arms, .. } => out.extend(arms.iter().map(|arm| &arm.pat)),
            sm_front::Stmt::Let { value, .. } => match program.arena.expr(*value) {
                sm_front::Expr::Match(expr) => out.extend(expr.arms.iter().map(|arm| &arm.pat)),
                sm_front::Expr::Loop(expr) => arm_patterns(program, &expr.body, out),
                _ => {}
            },
            _ => {}
        }
    }
}

/// One match over `E` at each lowering site; `SLOT` is the second payload slot.
const LEGACY_SITES: &str = r#"
enum E { A(i32, i32), B }
fn stmt_site(e: E) -> i32 {
    match e {
        E::A(x, SLOT) => { return x; }
        E::B => { return 1; }
        _ => { return 2; }
    }
}
fn expr_site(e: E) -> i32 {
    let r: i32 = match e {
        E::A(x, SLOT) => { x }
        E::B => { 1 }
        _ => { 2 }
    };
    return r;
}
fn loop_site(e: E) -> i32 {
    let r: i32 = loop {
        match e {
            E::A(x, SLOT) => { break x; }
            E::B => { break 1; }
            _ => { break 2; }
        }
    };
    return r;
}
fn main() {
    print(to_text(stmt_site(E::A(5, 0))));
    print(to_text(stmt_site(E::B)));
    print(to_text(expr_site(E::A(6, 0))));
    print(to_text(expr_site(E::B)));
    print(to_text(loop_site(E::A(7, 0))));
    print(to_text(loop_site(E::B)));
    return;
}
"#;
const LEGACY_SITE_NAMES: [&str; 3] = ["stmt_site", "expr_site", "loop_site"];

#[test]
fn w6_02_legacy_patterns_parse_to_the_pre_w6_02_tree() {
    use sm_front::types::{AdtPatternItem, CaptureMode, MatchPattern};
    let source = LEGACY_SITES.replace("SLOT", "_");
    let program = sm_front::parse_program(&source).expect("parse");
    for site in LEGACY_SITE_NAMES {
        let func = program
            .functions
            .iter()
            .find(|f| program.arena.symbol_name(f.name) == site)
            .expect(site);
        let mut patterns = Vec::new();
        arm_patterns(&program, &func.body, &mut patterns);
        let [MatchPattern::Adt(a), MatchPattern::Adt(b)] = patterns.as_slice() else {
            panic!("{site}: expected two enum arms, got {patterns:?}");
        };
        assert!(
            matches!(
                a.items.as_slice(),
                [
                    AdtPatternItem::Bind { name, capture: CaptureMode::Move },
                    AdtPatternItem::Discard
                ] if program.arena.symbol_name(*name) == "x"
            ),
            "{site}: {a:?}"
        );
        assert!(b.items.is_empty(), "{site}: {b:?}");
        assert!(patterns.iter().all(|pat| !pat.is_nested_form()), "{site}");
    }
}

#[test]
fn w6_02_legacy_patterns_keep_the_legacy_checker() {
    let check = |body: &str| {
        sm_ir::compile_program_to_ir(&format!(
            "enum E {{ A(i32, i32), B }} enum O {{ A(Option(i32), i32), B }}\n{body}\nfn main() {{ return; }}"
        ))
        .map(|_| ())
        .map_err(|err| format!("{err:?}"))
    };
    // Each legacy program sits next to a nested one that the W6-02 checker
    // answers differently, so taking the wrong path changes the result.
    let legacy =
        check("fn f(e: E) -> i32 { match e { E::A(x, _) => { return x; } } }").unwrap_err();
    assert!(legacy.contains("missing variants: B"), "{legacy}");
    let nested = check(
        "fn f(e: E) -> i32 { match e { E::A(x, 0) => { return x; } E::A(x, _) => { return x; } } }",
    )
    .unwrap_err();
    assert!(nested.contains("missing pattern: E::B"), "{nested}");

    check("fn f(e: E) -> i32 { match e { E::A(x, x) => { return x; } E::B => { return 0; } } }")
        .expect("a repeated name in a flat payload keeps its 1.2 behavior");
    let nested = check(
        "fn f(o: O) -> i32 { match o { O::A(Option::Some(x), x) => { return x; } _ => { return 0; } } }",
    )
    .unwrap_err();
    assert!(
        nested.contains("pattern binds 'x' more than once"),
        "{nested}"
    );
}

#[test]
fn w6_02_legacy_patterns_keep_the_legacy_lowering() {
    // Legacy lowering reads the scrutinee's tag once, before the first arm;
    // nested lowering reads it again in every arm that tests a variant.
    let tag_reads = |slot: &str| {
        let ir = sm_ir::compile_program_to_ir(&LEGACY_SITES.replace("SLOT", slot)).expect("lower");
        LEGACY_SITE_NAMES.map(|site| {
            let func = ir.iter().find(|f| f.name == site).expect(site);
            func.instrs
                .iter()
                .filter(|instr| matches!(instr, sm_ir::IrInstr::AdtTag { .. }))
                .count()
        })
    };
    assert_eq!(tag_reads("_"), [1, 1, 1], "legacy arms");
    assert_eq!(tag_reads("0"), [2, 2, 2], "nested control");

    let dir = mk_temp_dir("w6_02_legacy_sites");
    let path = dir.join("legacy_sites.sm");
    std::fs::write(&path, LEGACY_SITES.replace("SLOT", "_")).expect("write");
    let out = run_everywhere(&dir, "legacy_sites", path.to_str().unwrap());
    assert_eq!(
        out.lines().collect::<Vec<_>>(),
        ["5", "1", "6", "1", "7", "1"]
    );
}

#[test]
fn w6_02_let_else_may_reuse_the_value_name() {
    let dir = mk_temp_dir("w6_02_let_else_same_name");
    let out = run_fixture(&dir, "let_else_same_name.sm");
    assert_eq!(
        out.lines().collect::<Vec<_>>(),
        ["7", "-1", "8", "-1"],
        "{out}"
    );
}

/// `lower_expr_to_ir` does not type-check its input, so lowering must reject
/// these itself instead of relying on the checker having run.
#[test]
fn w6_02_unchecked_lowering_fails_closed() {
    let lower = |src: &str| {
        let program = sm_front::parse_program(src).expect("parse");
        let f = &program.functions[0];
        let vars = f.params.iter().cloned().collect();
        let sm_front::Stmt::Let { value, .. } = program.arena.stmt(f.body[0]) else {
            panic!("fixture must start with a let: {src}");
        };
        sm_ir::lower_expr_to_ir(*value, &program.arena, &vars, &Default::default())
            .map(|_| ())
            .map_err(|err| format!("{err:?}"))
    };
    let source = |param: &str, arms: &str| {
        format!(
            "fn f(o: {param}) -> i32 {{ let r: i32 = match o {{ {arms} }}; return r; }} \
             enum E {{ Some(i32) }} fn main() {{ return; }}"
        )
    };
    for (param, arms, fragment) in [
        (
            "Option(i32)",
            "Option::Some(1) => { 1 }",
            "non-exhaustive match",
        ),
        (
            "(i32, i32)",
            "(0, y) => { y }",
            "non-exhaustive match for tuple of 2 items",
        ),
        (
            "Option(i32)",
            "E::Some(1) => { 1 } _ => { 0 }",
            "match arm pattern type 'E' does not match scrutinee Option(T)",
        ),
        (
            "(i32, i32)",
            "(a, b, 7) => { a } _ => { 0 }",
            "tuple pattern arity mismatch",
        ),
        (
            "(i32, i32)",
            "(a, b, c) => { a }",
            "tuple pattern arity mismatch",
        ),
    ] {
        let err = lower(&source(param, arms)).expect_err(arms);
        assert!(err.contains(fragment), "{arms}: {err}");
    }
    for (param, arms) in [
        ("(i32, i32)", "(0, y) => { y } (x, _) => { x }"),
        (
            "Option(i32)",
            "Option::Some(1) => { 1 } Option::Some(x) => { x } Option::None => { 0 }",
        ),
    ] {
        lower(&source(param, arms)).expect(arms);
    }
}
