//! SSF-09 C1A P1A0-R1P-D4: record equality classifies each declared field
//! type through `canonicalize_declared_type` (a named enum is `Adt`, never the
//! parser's raw `Record` spelling), recursively through containers and nested
//! records; genuine records stay records at every depth.
//!
//! SEP-EVO-W1-D / GAP-06 (OWNER GO, nominal equality-safe enum `==`/`!=`)
//! amends the earlier verdicts: an enum whose every variant payload supports
//! stable equality now supports it too, so direct enum equality and records or
//! containers holding such enums are admitted and execute. Enum- or
//! record-bearing values with a Map/closure/Bytes component stay rejected by
//! their owning policy, never by the false "unknown record type" cause.

use sm_emit::compile_program_to_semcode;
use sm_front::{parse_program, type_check_program};
use sm_ir::{compile_program_to_ir, CompilePipelineError};
use sm_runtime_core::RuntimeTrap;
use sm_verify::verify_semcode;
use sm_vm::{run_verified_semcode, RuntimeError};

const E: &str = "enum E {\n    A(i32),\n    B,\n}\n";
const INNER: &str = "record Inner {\n    v: i32,\n}\n";

const RECORD_POLICY: &str =
    "record equality is allowed only when every field type already supports stable equality";
const FAMILY_POLICY: &str =
    "equality is allowed only when the value family already supports stable equality";
const FALSE_CAUSE: &str = "record equality subset references unknown record type";

fn with_main(decls: &str, body: &str) -> String {
    format!("{decls}fn main() {{\n{body}\n    return;\n}}\n")
}

/// `decls` + `record R { <field> }`, comparing one `R` value with itself.
fn record_eq(decls: &str, field: &str, init: &str, op: &str) -> String {
    with_main(
        &format!("{decls}record R {{\n    {field},\n}}\n"),
        &format!("    let x: R = R {{ {init} }};\n    let b: bool = x {op} x;"),
    )
}

/// The program parses and is rejected by the frontend, with the same message
/// from typecheck and from the compile pipeline; returns the message.
fn rejected(src: &str) -> String {
    let program = parse_program(src).expect("negative witnesses must parse");
    let tc = type_check_program(&program).expect_err("typecheck must reject");
    match compile_program_to_ir(src).expect_err("the pipeline must reject") {
        CompilePipelineError::Frontend(err) => assert_eq!(err.message, tc.message),
        other => panic!("expected a frontend error, got {other:?}"),
    }
    tc.message
}

/// Rejected by the owning record-equality policy, never by the false
/// unknown-record cause.
fn record_policy(src: &str) {
    let message = rejected(src);
    assert!(!message.contains(FALSE_CAUSE), "{message}");
    assert_eq!(message, RECORD_POLICY);
}

/// Parse, typecheck, lower, emit, verify and run; the program's own `assert`s
/// check the equality result.
fn runs(src: &str) {
    let program = parse_program(src).expect("parse");
    if let Err(err) = type_check_program(&program) {
        panic!("valid program must typecheck, got {}", err.message);
    }
    compile_program_to_ir(src).expect("valid program must lower");
    let bytes = compile_program_to_semcode(src).expect("valid program must emit");
    verify_semcode(&bytes).expect("emitted program must verify");
    run_verified_semcode(&bytes).expect("verified execution");
}

fn traps_on_assert(src: &str) {
    let bytes = compile_program_to_semcode(src).expect("valid program must emit");
    let err = run_verified_semcode(&bytes).expect_err("the assertion must fail");
    assert!(
        matches!(err, RuntimeError::Trap(RuntimeTrap::AssertionFailed)),
        "{err:?}"
    );
}

// A. Direct EQ-RAW (amended by SEP-EVO-W1-D: equality-safe enum fields)

#[test]
fn d4_a1_enum_field_record_eq_runs() {
    runs(&record_eq(E, "e: E", "e: E::B", "=="));
}

#[test]
fn d4_a2_enum_field_record_ne_runs() {
    runs(&record_eq(E, "e: E", "e: E::B", "!="));
}

#[test]
fn d4_a3_payloadless_enum_field_record_eq_runs() {
    let k = "enum K {\n    P,\n    Q,\n}\n";
    runs(&record_eq(k, "k: K", "k: K::P", "=="));
}

// B. Field-order independence

#[test]
fn d4_b1_enum_and_map_fields_reject_the_same_in_either_order() {
    let enum_first = with_main(
        &format!("{E}record R {{\n    e: E,\n    m: Map(i32, i32),\n}}\n"),
        "    let x: R = R { e: E::B, m: map_empty() };\n    let b: bool = x == x;",
    );
    let map_first = with_main(
        &format!("{E}record R {{\n    m: Map(i32, i32),\n    e: E,\n}}\n"),
        "    let x: R = R { m: map_empty(), e: E::B };\n    let b: bool = x == x;",
    );
    record_policy(&enum_first);
    record_policy(&map_first);
}

#[test]
fn d4_b2_enum_and_scalar_fields_run_the_same_in_either_order() {
    let enum_first = with_main(
        &format!("{E}record R {{\n    e: E,\n    n: i32,\n}}\n"),
        "    let x: R = R { e: E::B, n: 1 };\n    let b: bool = x == x;",
    );
    let scalar_first = with_main(
        &format!("{E}record R {{\n    n: i32,\n    e: E,\n}}\n"),
        "    let x: R = R { n: 1, e: E::B };\n    let b: bool = x == x;",
    );
    runs(&enum_first);
    runs(&scalar_first);
}

// C. Recursive canonicalization

#[test]
fn d4_c1_sequence_of_enum_field() {
    runs(&record_eq(E, "s: Sequence(E)", "s: [E::B]", "=="));
}

#[test]
fn d4_c2_option_of_enum_field() {
    runs(&record_eq(E, "o: Option(E)", "o: Option::Some(E::B)", "=="));
}

#[test]
fn d4_c3_tuple_with_enum_field() {
    runs(&record_eq(E, "t: (i32, E)", "t: (1, E::B)", "=="));
}

#[test]
fn d4_c4_result_with_enum_field() {
    runs(&record_eq(
        E,
        "r: Result(E, i32)",
        "r: Result::Ok(E::B)",
        "==",
    ));
}

#[test]
fn d4_c5_nested_containers_of_enum_field() {
    runs(&record_eq(
        E,
        "s: Sequence(Sequence(E))",
        "s: [[E::B]]",
        "==",
    ));
    runs(&record_eq(
        E,
        "o: Option(Sequence(E))",
        "o: Option::None",
        "==",
    ));
}

#[test]
fn d4_c6_nested_record_with_enum_field() {
    let decls = format!("{E}record Holder {{\n    e: E,\n}}\n");
    runs(&record_eq(
        &decls,
        "h: Holder",
        "h: Holder { e: E::B }",
        "==",
    ));
    runs(&record_eq(
        &decls,
        "s: Sequence(Holder)",
        "s: [Holder { e: E::B }]",
        "==",
    ));
}

#[test]
fn d4_c7_map_and_closure_enum_fields_are_unchanged() {
    record_policy(&record_eq(E, "m: Map(i32, E)", "m: map_empty()", "=="));
    record_policy(&record_eq(E, "g: Closure(E -> i32)", "g: (v => 1)", "=="));
}

// D. Genuine-record preservation

#[test]
fn d4_d1_nested_genuine_record_equality_runs() {
    let decls = format!("{INNER}record Outer {{\n    inner: Inner,\n}}\n");
    let same = "    let x: Outer = Outer { inner: Inner { v: 1 } };\n    let y: Outer = Outer { inner: Inner { v: 1 } };\n";
    let other = "    let x: Outer = Outer { inner: Inner { v: 1 } };\n    let y: Outer = Outer { inner: Inner { v: 2 } };\n";
    runs(&with_main(&decls, &format!("{same}    assert(x == y);")));
    runs(&with_main(&decls, &format!("{other}    assert(x != y);")));
    traps_on_assert(&with_main(&decls, &format!("{other}    assert(x == y);")));
}

#[test]
fn d4_d2_three_level_genuine_record_equality_runs() {
    let decls = format!(
        "{INNER}record Mid {{\n    inner: Inner,\n}}\nrecord Outer {{\n    mid: Mid,\n}}\n"
    );
    let x = "    let x: Outer = Outer { mid: Mid { inner: Inner { v: 1 } } };\n";
    runs(&with_main(&decls, &format!("{x}    assert(x == x);")));
}

/// `record Outer { <field> }` holding genuine `Inner` values inside a
/// container; `x` and `y` differ only inside the container.
fn genuine_in_container(field: &str, same: &str, other: &str) {
    let decls = format!("{INNER}record Outer {{\n    {field},\n}}\n");
    let pair = |a: &str, b: &str| {
        format!("    let x: Outer = Outer {{ {a} }};\n    let y: Outer = Outer {{ {b} }};\n")
    };
    runs(&with_main(
        &decls,
        &format!("{}    assert(x == y);", pair(same, same)),
    ));
    runs(&with_main(
        &decls,
        &format!("{}    assert(x != y);", pair(same, other)),
    ));
}

#[test]
fn d4_d3_sequence_of_genuine_record_equality_runs() {
    genuine_in_container(
        "s: Sequence(Inner)",
        "s: [Inner { v: 1 }]",
        "s: [Inner { v: 2 }]",
    );
}

#[test]
fn d4_d4_option_of_genuine_record_equality_runs() {
    genuine_in_container(
        "o: Option(Inner)",
        "o: Option::Some(Inner { v: 1 })",
        "o: Option::Some(Inner { v: 2 })",
    );
}

#[test]
fn d4_d5_tuple_with_genuine_record_equality_runs() {
    genuine_in_container(
        "t: (i32, Inner)",
        "t: (1, Inner { v: 1 })",
        "t: (1, Inner { v: 2 })",
    );
}

#[test]
fn d4_d6_nested_containers_of_genuine_record_equality_runs() {
    genuine_in_container(
        "s: Sequence(Option(Inner))",
        "s: [Option::Some(Inner { v: 1 })]",
        "s: [Option::Some(Inner { v: 2 })]",
    );
}

#[test]
fn d4_d7_genuine_record_with_unsupported_field_stays_rejected() {
    let decls = "record Inner {\n    m: Map(i32, i32),\n}\n";
    record_policy(&record_eq(
        decls,
        "inner: Inner",
        "inner: Inner { m: map_empty() }",
        "==",
    ));
}

// E. Direct enum equality (amended by SEP-EVO-W1-D)

#[test]
fn d4_e1_direct_enum_equality_is_variant_and_payload_equality() {
    runs(&with_main(
        E,
        "    let a: E = E::A(1);\n    let b: E = E::A(1);\n    let c: E = E::A(2);\n    let d: E = E::B;\n    assert(a == b);\n    assert(!(a != b));\n    assert(a != c);\n    assert(a != d);\n    assert(d == E::B);",
    ));
    traps_on_assert(&with_main(
        E,
        "    let a: E = E::A(1);\n    let c: E = E::A(2);\n    assert(a == c);",
    ));
}

#[test]
fn d4_e2_enum_field_read_equality_runs() {
    runs(&with_main(
        &format!("{E}record R {{\n    e: E,\n}}\n"),
        "    let x: R = R { e: E::B };\n    assert(x.e == x.e);",
    ));
}

#[test]
fn d4_e3_payloadless_enum_equality_runs() {
    runs(&with_main(
        "enum K {\n    P,\n    Q,\n}\n",
        "    let a: K = K::P;\n    assert(a == K::P);\n    assert(a != K::Q);",
    ));
}

#[test]
fn d4_e4_enum_with_unsupported_payload_stays_rejected() {
    for payload in ["Map(i32, i32)", "Closure(i32 -> i32)", "Bytes"] {
        let src = with_main(
            &format!("enum U {{\n    V({payload}),\n    W,\n}}\n"),
            "    let a: U = U::W;\n    let b: bool = a == a;",
        );
        assert_eq!(rejected(&src), FAMILY_POLICY, "{payload}");
    }
}
