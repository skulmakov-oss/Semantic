//! NRF-6B: generic records and enums (one type parameter, monomorphised).
mod support {
    pub mod cli_artifact_support;
}

use std::path::Path;
use std::process::{Command, Output};
use support::cli_artifact_support::{temp_semcode_artifact, temp_source_file};

const SCOPE: &str = "nrf6b-generic-nominals";

fn smc(cwd: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_smc"))
        .current_dir(cwd)
        .args(args)
        .output()
        .expect("run smc")
}

fn ok(output: Output) -> Vec<u8> {
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

/// Checks, compiles (twice, byte-identical), verifies and runs a program at
/// O0 and O1, and requires identical run output at both levels.
fn run_program(source: &str) {
    let input = temp_source_file(SCOPE, "program.sm", source);
    let source = input.cli_arg();
    let mut outputs = Vec::new();
    for opt in ["O0", "O1"] {
        let artifact = temp_semcode_artifact(SCOPE, opt);
        let workdir = artifact.root_dir();
        std::fs::create_dir_all(workdir).expect("create working directory");
        let file = artifact.cli_arg();
        ok(smc(workdir, &["check", &source, "--no-cache"]));
        ok(smc(
            workdir,
            &["compile", &source, "-o", &file, "--opt-level", opt],
        ));
        let bytes = std::fs::read(artifact.path()).expect("emitted artifact");
        ok(smc(
            workdir,
            &["compile", &source, "-o", &file, "--opt-level", opt],
        ));
        assert_eq!(std::fs::read(artifact.path()).unwrap(), bytes);
        ok(smc(workdir, &["verify", &file]));
        let hash = String::from_utf8(ok(smc(workdir, &["artifact", "hash", &file]))).unwrap();
        outputs.push(ok(smc(
            workdir,
            &[
                "run-smc",
                &file,
                "--expect-sha256",
                hash.trim(),
                "--profile",
                "cli-read-only",
                "--root",
                ".",
            ],
        )));
    }
    assert_eq!(outputs[0], outputs[1], "O0 and O1 runs must agree");
}

fn diagnostics(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).to_string() + &String::from_utf8_lossy(&output.stdout)
}

/// Compilation fails at O0 and O1 with `diagnostic` and writes no artifact.
fn reject_compile(source: &str, diagnostic: &str) {
    let input = temp_source_file(SCOPE, "rejected.sm", source);
    let source = input.cli_arg();
    for opt in ["O0", "O1"] {
        let artifact = temp_semcode_artifact(SCOPE, opt);
        let dir = artifact.root_dir();
        std::fs::create_dir_all(dir).unwrap();
        let run = smc(
            dir,
            &[
                "compile",
                &source,
                "-o",
                &artifact.cli_arg(),
                "--opt-level",
                opt,
            ],
        );
        assert!(!run.status.success(), "compile unexpectedly succeeded");
        let message = diagnostics(&run);
        assert!(message.contains(diagnostic), "{message}");
        assert!(
            !artifact.path().exists(),
            "a rejected program wrote an artifact"
        );
    }
}

/// Type checking and compilation both reject with `diagnostic`.
fn reject(source: &str, diagnostic: &str) {
    let input = temp_source_file(SCOPE, "rejected-check.sm", source);
    let check = smc(
        Path::new(env!("CARGO_MANIFEST_DIR")),
        &["check", &input.cli_arg(), "--no-cache"],
    );
    assert!(
        !check.status.success(),
        "type checking unexpectedly succeeded"
    );
    let message = diagnostics(&check);
    assert!(message.contains(diagnostic), "{message}");
    reject_compile(source, diagnostic);
}

fn semcode(source: &str, opt: sm_ir::OptLevel) -> Vec<u8> {
    sm_ir::compile_program_to_semcode_with_options(source, sm_ir::CompileProfile::RustLike, opt)
        .unwrap_or_else(|error| panic!("{error:?}\n{source}"))
}

const BOX: &str = "record Box<T> { value: T, }\n";
const PAIR: &str = "record Pair<T> { left: T, right: T, }\n";
const MAYBE: &str = "enum Maybe<T> { Some(T), None, }\n";

#[test]
fn generic_records_construct_read_copy_destructure_transport_and_compare() {
    run_program(&format!(
        "{BOX}{PAIR}
fn unbox(b: Box(i32)) -> i32 {{ return b.value; }}
fn wrap(x: i32) -> Box(i32) {{ return Box {{ value: x }}; }}
fn main() {{
    let b: Box(i32) = Box {{ value: 7 }};
    assert(b.value == 7);
    let t = Box {{ value: \"seven\" }};
    assert(t.value == \"seven\");
    let c: Box(i32) = b with {{ value: 8 }};
    assert(c.value == 8);
    assert(b.value == 7);
    assert(b != c);
    assert(Box {{ value: 3 }} == Box {{ value: 3 }});
    let Box {{ value: v }} = c;
    assert(v == 8);
    assert(unbox(wrap(9)) == 9);
    let n: Box(Pair(i32)) = Box {{ value: Pair {{ left: 1, right: 2 }} }};
    assert(n.value.left == 1 && n.value.right == 2);
    let items: Sequence(Box(text)) = [Box {{ value: \"a\" }}, Box {{ value: \"b\" }}];
    assert(len(items) == 2);
    assert(items[1].value == \"b\");
    let flags = Pair {{ left: true, right: false }};
    assert(flags.left && !flags.right);
    return;
}}
"
    ));
}

#[test]
fn generic_enums_construct_and_match_exhaustively() {
    run_program(&format!(
        "{MAYBE}{BOX}
fn or_zero(m: Maybe(i32)) -> i32 {{
    return match m {{
        Maybe::Some(x) => {{ x }}
        Maybe::None => {{ 0 }}
    }};
}}
fn main() {{
    let a: Maybe(i32) = Maybe::Some(4);
    let n: Maybe(i32) = Maybe::None;
    assert(or_zero(a) == 4);
    assert(or_zero(n) == 0);
    let w = Maybe::Some(\"w\");
    assert(match w {{
        Maybe::Some(s) => {{ s == \"w\" }}
        Maybe::None => {{ false }}
    }});
    let boxed: Maybe(Box(i32)) = Maybe::Some(Box {{ value: 5 }});
    match boxed {{
        Maybe::Some(inner) => {{ assert(inner.value == 5); }}
        Maybe::None => {{ assert(false); }}
    }}
    let nested: Box(Maybe(bool)) = Box {{ value: Maybe::None }};
    assert(match nested.value {{
        Maybe::Some(_) => {{ false }}
        Maybe::None => {{ true }}
    }});
    return;
}}
"
    ));
}

#[test]
fn generic_functions_specialize_over_applied_nominals() {
    run_program(&format!(
        "{BOX}{MAYBE}
record Set<T> {{ items: Sequence(T), }}

fn get<T>(b: Box(T)) -> T {{ return b.value; }}
fn boxed<T>(x: T) -> Box(T) {{ return Box {{ value: x }}; }}
fn unwrap_or<T>(m: Maybe(T), fallback: T) -> T {{
    return match m {{
        Maybe::Some(x) => {{ x }}
        Maybe::None => {{ fallback }}
    }};
}}
fn empty_like<T>(items: Sequence(T)) -> Sequence(T) {{ return []; }}
fn set_insert<T>(set: Set(T), value: T, before: Closure((T, T) -> bool)) -> Set(T) {{
    let items = set.items;
    let mut out = empty_like(items);
    let mut placed: bool = false;
    for item in items {{
        if !placed {{
            if before((value, item)) {{
                out = push(out, value);
                placed = true;
            }} else {{
                if !before((item, value)) {{ placed = true; }}
            }}
        }}
        out = push(out, item);
    }}
    if !placed {{ out = push(out, value); }}
    return Set {{ items: out }};
}}
fn set_contains<T>(set: Set(T), value: T, before: Closure((T, T) -> bool)) -> bool {{
    for item in set.items {{
        if !before((item, value)) && !before((value, item)) {{ return true; }}
    }}
    return false;
}}
fn int_before(p: (i32, i32)) -> bool {{
    let (a, b) = p;
    return a < b;
}}

fn main() {{
    assert(get(Box {{ value: 3 }}) == 3);
    assert(get(Box {{ value: \"g\" }}) == \"g\");
    assert(get(boxed(true)));
    assert(get(get(boxed(boxed(11)))) == 11);
    let none: Maybe(u32) = Maybe::None;
    let six: u32 = 6u32;
    assert(unwrap_or(none, six) == six);
    assert(unwrap_or(Maybe::Some(2), 9) == 2);
    let before: Closure((i32, i32) -> bool) = (p => int_before(p));
    let empty: Set(i32) = Set {{ items: [] }};
    let s = set_insert(set_insert(set_insert(empty, 5, before), 2, before), 5, before);
    assert(len(s.items) == 2);
    assert(s.items[0] == 2 && s.items[1] == 5);
    assert(set_contains(s, 5, before));
    assert(!set_contains(s, 3, before));
    return;
}}
"
    ));
}

#[test]
fn ownership_moves_through_generic_records_and_enums() {
    run_program(&format!(
        "{BOX}{MAYBE}
fn main() {{
    let words: Sequence(text) = [\"owned\"];
    let b = Box {{ value: words }};
    let m: Maybe(Box(Sequence(text))) = Maybe::Some(b);
    match m {{
        Maybe::Some(inner) => {{ assert(inner.value[0] == \"owned\"); }}
        Maybe::None => {{ assert(false); }}
    }}
    let c: Box(i32) = Box {{ value: 1 }};
    let Box {{ value: ref seen }} = c;
    assert(seen == 1);
    assert(c.value == 1);
    return;
}}
"
    ));
    // A destructuring move is tracked exactly as for a non-generic record.
    let moved = "fn main() { let b: Box(i32) = Box { value: 1 }; let Box { value: v } = b; assert(v == 1); assert(b == b); return; }";
    reject(&format!("{BOX}{moved}"), "use of partially moved value");
}

#[test]
fn records_and_enums_admit_at_most_one_type_parameter() {
    reject(
        "record Pair<T, U> { a: T, b: U, } fn main() { return; }",
        "generic record 'Pair' declares 2 type parameters; first-wave generic definitions admit at most one",
    );
    reject(
        "enum Either<T, U> { Left(T), Right(U), } fn main() { return; }",
        "generic enum 'Either' declares 2 type parameters; first-wave generic definitions admit at most one",
    );
}

#[test]
fn type_parameter_must_constrain_a_field_or_payload() {
    reject(
        "record Tag<T> { id: i32, } fn main() { return; }",
        "generic record 'Tag' cannot be specialized because no field type constrains its type parameter",
    );
    reject(
        "enum Flag<T> { On, Off(i32), } fn main() { return; }",
        "generic enum 'Flag' cannot be specialized because no payload type constrains its type parameter",
    );
}

#[test]
fn type_arguments_follow_the_executable_generic_family_and_bounds() {
    reject(
        &format!("{BOX}fn main() {{ let b = Box {{ value: 1.0 }}; return; }}"),
        "invalid type argument for generic type 'Box'",
    );
    reject(
        &format!("{BOX}fn f(b: Box(Map(i32, i32))) -> i32 {{ return 0; }} fn main() {{ return; }}"),
        "invalid type argument for generic type 'Box'",
    );
    let deep = |n: usize| format!("{}i32{}", "Option(".repeat(n), ")".repeat(n));
    run_program(&format!(
        "{BOX}fn f(b: Box({})) -> i32 {{ return 0; }} fn main() {{ return; }}",
        deep(7)
    ));
    reject(
        &format!(
            "{BOX}fn f(b: Box({})) -> i32 {{ return 0; }} fn main() {{ return; }}",
            deep(8)
        ),
        "invalid type argument for generic type 'Box': type depth exceeds 8",
    );
    let wide = format!("({}i32)", "i32, ".repeat(64));
    reject(
        &format!("{BOX}fn f(b: Box({wide})) -> i32 {{ return 0; }} fn main() {{ return; }}"),
        "invalid type argument for generic type 'Box': type size exceeds 64 nodes",
    );
}

#[test]
fn recursive_generic_types_reject() {
    reject(
        "record List<T> { head: T, tail: Option(List(T)), } fn main() { return; }",
        "recursive generic type 'List' is not supported",
    );
    reject(
        "enum Tree<T> { Leaf(T), Node(Sequence(Tree(T))), } fn main() { return; }",
        "recursive generic type 'Tree' is not supported",
    );
    reject(
        &format!("{BOX}record Ring<T> {{ next: Box(Ring(T)), }} fn main() {{ return; }}"),
        "recursive generic type 'Ring' is not supported",
    );
}

#[test]
fn type_applications_require_a_declared_generic_nominal_and_one_argument() {
    reject(
        "record R { v: i32, } fn f(r: R(i32)) -> i32 { return 0; } fn main() { return; }",
        "type 'R' is not a generic record or enum and takes no type argument",
    );
    reject(
        "fn f(r: Nope(i32)) -> i32 { return 0; } fn main() { return; }",
        "unknown generic type 'Nope'",
    );
    reject(
        &format!("{BOX}fn f(b: Box(i32, bool)) -> i32 {{ return 0; }} fn main() {{ return; }}"),
        "generic type 'Box' takes exactly one type argument, got 2",
    );
    reject(
        &format!("{BOX}fn f(b: Box) -> i32 {{ return 0; }} fn main() {{ return; }}"),
        "generic type 'Box' requires one type argument",
    );
    reject(
        &format!("{MAYBE}fn main() {{ let m = Maybe::None; return; }}"),
        "cannot infer type argument for generic record/enum 'Maybe'; annotate the expected type",
    );
    reject(
        &format!("{BOX}fn main() {{ let b: Box(i32) = Box {{ value: true }}; return; }}"),
        "record field 'Box.value'",
    );
}

fn boxed_instances(count: usize) -> String {
    use std::fmt::Write;
    let mut source = String::from(BOX);
    for i in 0..count {
        writeln!(source, "record R{i} {{ value: i32, }}").unwrap();
    }
    source.push_str("fn main() {\n");
    for i in 0..count {
        writeln!(source, "    let _ = Box {{ value: R{i} {{ value: 0 }} }};").unwrap();
    }
    source.push_str("    return;\n}\n");
    source
}

#[test]
fn nominal_instance_limit_is_deterministic_and_fails_closed() {
    semcode(&boxed_instances(64), sm_ir::OptLevel::O0);
    reject_compile(
        &boxed_instances(65),
        "generic nominal instance limit of 64 exceeded",
    );
}

#[test]
fn generic_nominal_map_keys_reject() {
    reject(
        &format!("{BOX}fn main() {{ let m: Map(Box(i32), i32) = map_empty(); return; }}"),
        "generic nominal types are not admitted as Map keys",
    );
}

#[test]
fn equality_requires_stable_field_equality() {
    reject(
        &format!(
            "{BOX}{MAYBE}fn main() {{ let a: Box(Maybe(i32)) = Box {{ value: Maybe::None }}; assert(a == a); return; }}"
        ),
        "record equality is allowed only when every field type already supports stable equality",
    );
}

const ORDERED: [&str; 4] = [
    "record Box<T> { value: T, }\n",
    "enum Maybe<T> { Some(T), None, }\n",
    "fn get<T>(b: Box(T)) -> T { return b.value; }\n",
    "fn main() {\n    let b: Box(i32) = Box { value: 1 };\n    let m: Maybe(Box(text)) = Maybe::Some(Box { value: \"m\" });\n    assert(get(b) == 1);\n    assert(match m {\n        Maybe::Some(x) => { get(x) == \"m\" }\n        Maybe::None => { false }\n    });\n    return;\n}\n",
];

#[test]
fn compilation_is_deterministic_across_runs_and_declaration_order() {
    for opt in [sm_ir::OptLevel::O0, sm_ir::OptLevel::O1] {
        let source = ORDERED.concat();
        let bytes = semcode(&source, opt);
        assert_eq!(bytes, semcode(&source, opt));
        let permuted = [ORDERED[3], ORDERED[2], ORDERED[1], ORDERED[0]].concat();
        assert_eq!(bytes, semcode(&permuted, opt));
    }
}

#[test]
fn semcode_format_matches_a_hand_monomorphised_twin() {
    let generic = format!(
        "{BOX}{MAYBE}fn main() {{
    let b: Box(i32) = Box {{ value: 1 }};
    let m: Maybe(i32) = Maybe::Some(b.value);
    assert(match m {{
        Maybe::Some(x) => {{ x == 1 }}
        Maybe::None => {{ false }}
    }});
    return;
}}
"
    );
    let instances = ["__generic::Box::i32", "__generic::Maybe::i32"];
    // Same-length twin names that sort like the instance names.
    let twins: Vec<String> = instances
        .iter()
        .map(|name| format!("Z{}", "z".repeat(name.len() - 1)))
        .collect();
    let (twin_box, twin_maybe) = (&twins[0], &twins[1]);
    let twin = format!(
        "record {twin_box} {{ value: i32, }}
enum {twin_maybe} {{ Some(i32), None, }}
fn main() {{
    let b: {twin_box} = {twin_box} {{ value: 1 }};
    let m: {twin_maybe} = {twin_maybe}::Some(b.value);
    assert(match m {{
        {twin_maybe}::Some(x) => {{ x == 1 }}
        {twin_maybe}::None => {{ false }}
    }});
    return;
}}
"
    );
    for opt in [sm_ir::OptLevel::O0, sm_ir::OptLevel::O1] {
        let mut generic_bytes = semcode(&generic, opt);
        let twin_bytes = semcode(&twin, opt);
        let plain = semcode("fn main() { return; }", opt);
        assert_eq!(
            generic_bytes[..8],
            twin_bytes[..8],
            "header magic and revision"
        );
        assert_eq!(generic_bytes[..8], plain[..8], "header magic and revision");
        for (instance, twin_name) in instances.iter().zip(&twins) {
            let mut replaced = 0;
            while let Some(at) = generic_bytes
                .windows(instance.len())
                .position(|window| window == instance.as_bytes())
            {
                generic_bytes[at..at + instance.len()].copy_from_slice(twin_name.as_bytes());
                replaced += 1;
            }
            assert!(replaced > 0, "instance name {instance} is emitted");
        }
        assert_eq!(
            generic_bytes, twin_bytes,
            "SemCode differs only in nominal names"
        );
    }
}
