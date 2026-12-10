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
    assert!(order_preserving(&[
        ("Option", "Option"),
        ("Result", "Result"),
        (instances[0], twin_box),
        (instances[1], twin_maybe),
    ]));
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

// ---------------------------------------------------------------------------
// NRF-6B review round 2 (Codex R1 findings B1-B3, M1-M4, m1).
// ---------------------------------------------------------------------------

fn decl_only(decls: &str) -> String {
    format!("{BOX}{MAYBE}{decls}fn main() {{ return; }}\n")
}

#[test]
fn b1_concrete_cycles_through_generic_instances_reject() {
    // Each composite the review named: Option, Sequence, Map values, Result,
    // closure parameter and return, and a nested applied argument.
    for member in [
        "Option(Box(R))",
        "Sequence(Box(R))",
        "Map(i32, Box(R))",
        "Result(Box(R), i32)",
        "Result(i32, Box(R))",
        "Closure(Box(R) -> i32)",
        "Closure(i32 -> Box(R))",
        "Option(Box(Maybe(R)))",
        "Option(Box(Option(R)))",
    ] {
        reject(
            &decl_only(&format!("record R {{ next: {member}, }}\n")),
            "recursive generic type 'Box' is not supported",
        );
    }
    // Without an indirection the declaration walk already owns the cycle.
    reject(
        &decl_only("record R { next: Box(Maybe(R)), }\n"),
        "recursive field graph involving 'R'",
    );
    reject(
        &decl_only("enum E { A(Option(Box(Holder))), B, }\nrecord Holder { e: E, }\n"),
        "recursive generic type 'Box' is not supported",
    );
    // A cycle closing through two declarations and a generic enum instance.
    reject(
        &decl_only("record R { s: Option(Link), }\nrecord Link { m: Sequence(Maybe(R)), }\n"),
        "recursive generic type 'Maybe' is not supported",
    );
}

#[test]
fn b1_finite_concrete_nesting_is_admitted() {
    run_program(&format!(
        "{BOX}{MAYBE}
record Leaf {{ n: i32, }}
record Holder {{ b: Option(Box(Leaf)), }}
fn main() {{
    let b: Box(Box(i32)) = Box {{ value: Box {{ value: 1 }} }};
    assert(b.value.value == 1);
    let m: Maybe(Maybe(Box(i32))) = Maybe::Some(Maybe::None);
    assert(match m {{
        Maybe::Some(_) => {{ true }}
        Maybe::None => {{ false }}
    }});
    let h = Holder {{ b: Option::Some(Box {{ value: Leaf {{ n: 2 }} }}) }};
    let _ = h;
    return;
}}
"
    ));
}

#[test]
fn b2_substituted_members_of_every_variant_are_revalidated() {
    // An unused variant's substituted payload introduces a generic Map key.
    reject(
        &format!(
            "enum Dict<T> {{ Items(Map(T, i32)), Empty, }}\n{BOX}fn main() {{ let d: Dict(Box(i32)) = Dict::Empty; return; }}\n"
        ),
        "generic nominal types are not admitted as Map keys",
    );
    let deep = |n: usize| format!("{}i32{}", "Option(".repeat(n), ")".repeat(n));
    // The argument itself is within depth 8, the substituted Box argument is not.
    // (Depth 6 now overflows the complete substituted member, see round 3.)
    reject(
        &format!(
            "{BOX}enum E<T> {{ Deep(Box(Option(T))), Empty, }}\nfn main() {{ let e: E({}) = E::Empty; return; }}\n",
            deep(7)
        ),
        "invalid type argument for generic type 'Box': type depth exceeds 8",
    );
    run_program(&format!(
        "{BOX}enum E<T> {{ Deep(Box(Option(T))), Empty, }}\nfn main() {{ let e: E({}) = E::Empty; let _ = e; return; }}\n",
        deep(5)
    ));
    // The same checks apply to a generic function's specialization.
    reject(
        &format!(
            "{BOX}fn g<T>(x: T) -> Box(Option(T)) {{ return Box {{ value: Option::Some(x) }}; }}\nfn main() {{ let v: {} = Option::None; let b = g(v); let _ = b; return; }}\n",
            deep(7)
        ),
        "invalid type argument for generic type 'Box': type depth exceeds 8",
    );
    reject(
        &format!(
            "enum Dict<T> {{ Items(Map(T, i32)), Empty, }}\n{BOX}fn none<T>(x: T) -> Dict(T) {{ return Dict::Empty; }}\nfn main() {{ let d = none(Box {{ value: 1 }}); let _ = d; return; }}\n"
        ),
        "generic nominal types are not admitted as Map keys",
    );
}

/// `count` distinct records and one item per record built by \`item(i)\`.
fn many(count: usize, decls: &str, item: impl Fn(usize) -> String, body: &str) -> String {
    use std::fmt::Write;
    let mut source = format!("{BOX}{PAIR}{decls}");
    for i in 0..count {
        writeln!(source, "record R{i} {{ value: i32, }}").unwrap();
        writeln!(source, "{}", item(i)).unwrap();
    }
    writeln!(source, "fn main() {{\n{body}    return;\n}}").unwrap();
    source
}

const LIMIT: &str = "generic nominal instance limit of 64 exceeded";

#[test]
fn b3_signature_only_instances_count_toward_the_limit() {
    let sig = |i: usize| format!("fn take{i}(b: Box(R{i})) -> i32 {{ return 0; }}");
    semcode(&many(64, "", sig, ""), sm_ir::OptLevel::O0);
    reject(&many(65, "", sig, ""), LIMIT);
}

#[test]
fn b3_nested_arguments_and_substituted_members_count_transitively() {
    // Box(Pair(Ri)) is two instances.
    let nested = |i: usize| format!("fn take{i}(b: Box(Pair(R{i}))) -> i32 {{ return 0; }}");
    semcode(&many(32, "", nested, ""), sm_ir::OptLevel::O0);
    reject(&many(33, "", nested, ""), LIMIT);
    // Wrap(Ri) has the substituted member Box(Ri).
    let wrap = "record Wrap<T> { inner: Box(T), }\n";
    let member = |i: usize| format!("fn take{i}(w: Wrap(R{i})) -> i32 {{ return 0; }}");
    semcode(&many(32, wrap, member, ""), sm_ir::OptLevel::O0);
    reject(&many(33, wrap, member, ""), LIMIT);
}

#[test]
fn b3_instances_in_specialized_bodies_count() {
    let template =
        "fn mk<T>(x: T, y: T) -> i32 { let b = Box { value: Pair { left: x, right: y } }; let _ = b; return 0; }\n";
    let body = |count: usize| {
        (0..count)
            .map(|i| format!("    let _ = mk(R{i} {{ value: 0 }}, R{i} {{ value: 1 }});\n"))
            .collect::<String>()
    };
    let none = |_: usize| String::new();
    semcode(&many(32, template, none, &body(32)), sm_ir::OptLevel::O0);
    reject(&many(33, template, none, &body(33)), LIMIT);
}

#[test]
fn m1_constructor_inference_does_not_depend_on_member_order() {
    run_program(&format!(
        "{MAYBE}
record Bucket<T> {{ items: Sequence(T), sample: T, }}
record Tekcub<T> {{ sample: T, items: Sequence(T), }}
fn main() {{
    let b = Bucket {{ items: [], sample: 1 }};
    assert(b.sample == 1 && len(b.items) == 0);
    let c = Bucket {{ sample: 2, items: [] }};
    assert(c.sample == 2);
    let d = Tekcub {{ items: [], sample: true }};
    assert(d.sample);
    let e = Bucket {{ items: [Maybe::None], sample: Maybe::Some(3) }};
    assert(len(e.items) == 1);
    return;
}}
"
    ));
    reject(
        &format!("{MAYBE}record Two<T> {{ a: Maybe(T), b: Sequence(T), }}\nfn main() {{ let t = Two {{ a: Maybe::None, b: [] }}; return; }}\n"),
        "cannot infer type argument for generic record/enum 'Two'; annotate the expected type",
    );
}

#[test]
fn m1_generic_call_inference_does_not_depend_on_argument_order() {
    run_program(&format!(
        "{MAYBE}
fn pick<T>(x: T, m: Maybe(T)) -> T {{
    return match m {{
        Maybe::Some(y) => {{ y }}
        Maybe::None => {{ x }}
    }};
}}
fn kcip<T>(m: Maybe(T), x: T) -> T {{
    return match m {{
        Maybe::Some(y) => {{ y }}
        Maybe::None => {{ x }}
    }};
}}
fn main() {{
    assert(pick(1, Maybe::None) == 1);
    assert(kcip(Maybe::None, 2) == 2);
    assert(pick(1, Maybe::Some(5)) == 5);
    assert(pick(\"a\", Maybe::None) == \"a\");
    return;
}}
"
    ));
}

#[test]
fn m2_trait_self_substitution_recurses_through_applied_types() {
    run_program(&format!(
        "{BOX}
trait Wrap {{ fn wrap(self: Self) -> Box(Self); }}
record R {{ n: i32, }}
impl Wrap for R {{ fn wrap(self: Self) -> Box(Self) {{ return Box {{ value: self }}; }} }}
fn main() {{ return; }}
"
    ));
    reject(
        &format!(
            "{BOX}
trait Wrap {{ fn wrap(self: Self) -> Box(Self); }}
record R {{ n: i32, }}
record Other {{ n: i32, }}
impl Wrap for R {{ fn wrap(self: Self) -> Box(Other) {{ return Box {{ value: Other {{ n: 1 }} }}; }} }}
fn main() {{ return; }}
"
        ),
        "impl method 'wrap' has return type",
    );
}

#[test]
fn m2_local_annotations_carry_the_template_parameter() {
    run_program(&format!(
        "{BOX}{MAYBE}
fn rebox<T>(x: T) -> T {{
    let b: Box(T) = Box {{ value: x }};
    let m: Maybe(Box(T)) = Maybe::Some(b);
    return match m {{
        Maybe::Some(inner) => {{ inner.value }}
        Maybe::None => {{ x }}
    }};
}}
fn main() {{
    assert(rebox(3) == 3);
    assert(rebox(\"t\") == \"t\");
    return;
}}
"
    ));
}

const NOMINALS: [&str; 5] = [
    "record Box<T> { value: T, }\n",
    "record Pair<T> { left: T, right: T, }\n",
    "enum Maybe<T> { Some(T), None, }\n",
    "record Plain { n: i32, }\n",
    "enum Shade { Light, Dark(i32), }\n",
];

const FUNCTIONS: &str = "fn get<T>(b: Box(T)) -> T { return b.value; }
fn swap<T>(p: Pair(T)) -> Pair(T) { return Pair { left: p.right, right: p.left }; }
fn or_else<T>(m: Maybe(T), d: T) -> T {
    return match m {
        Maybe::Some(x) => { x }
        Maybe::None => { d }
    };
}
fn plain_n(p: Plain) -> i32 { return p.n; }
fn shade_n(s: Shade) -> i32 {
    return match s {
        Shade::Light => { 0 }
        Shade::Dark(n) => { n }
    };
}
fn main() {
    assert(get(Box { value: 1 }) == 1);
    assert(get(Box { value: \"g\" }) == \"g\");
    assert(plain_n(get(Box { value: Plain { n: 4 } })) == 4);
    assert(swap(Pair { left: 1, right: 2 }).left == 2);
    assert(swap(Pair { left: true, right: false }).left == false);
    assert(or_else(Maybe::Some(7), 0) == 7);
    let fallback: Box(i32) = Box { value: 9 };
    assert(get(or_else(Maybe::None, fallback)) == 9);
    assert(shade_n(Shade::Dark(3)) == 3);
    return;
}
";

#[test]
fn m3_nominal_declaration_order_does_not_change_bytes() {
    let order = |indices: [usize; 5]| -> String { indices.iter().map(|i| NOMINALS[*i]).collect() };
    let permutations = [
        [4, 3, 2, 1, 0],
        [2, 0, 4, 1, 3],
        [3, 4, 0, 2, 1],
        [1, 2, 3, 4, 0],
    ];
    for opt in [sm_ir::OptLevel::O0, sm_ir::OptLevel::O1] {
        let source = format!("{}{FUNCTIONS}", order([0, 1, 2, 3, 4]));
        let bytes = semcode(&source, opt);
        assert_eq!(bytes, semcode(&source, opt));
        for permutation in permutations {
            let permuted = format!("{}{FUNCTIONS}", order(permutation));
            assert_eq!(bytes, semcode(&permuted, opt), "{permutation:?}");
            // Nominal declarations after the functions, function order kept.
            let trailing = format!("{FUNCTIONS}{}", order(permutation));
            assert_eq!(bytes, semcode(&trailing, opt), "trailing {permutation:?}");
        }
    }
    run_program(&format!("{}{FUNCTIONS}", order([0, 1, 2, 3, 4])));
}

#[test]
fn m4_split_ir_route_rejects_generic_enums_explicitly() {
    let source =
        format!("{MAYBE}fn main() {{ let m: Maybe(i32) = Maybe::Some(1); let _ = m; return; }}\n");
    let program = sm_front::parse_program(&source).expect("parse");
    let error = sm_ir::adt_descriptor_table(&program)
        .expect_err("the split route has no descriptors for generic enum instances");
    assert!(
        matches!(error, sm_ir::CompilePipelineError::Frontend(_)),
        "{error:?}"
    );
    assert!(
        error.to_string().contains(
            "generic enum 'Maybe' has no ADT descriptor of its own; compile from source to describe its instances"
        ),
        "{error}"
    );
    // The full source route keeps describing the instances it lowers.
    semcode(&source, sm_ir::OptLevel::O0);
    run_program(&source);
    // Non-generic programs keep the split route.
    let plain = sm_front::parse_program("enum E { A, B(i32), } fn main() { return; }").unwrap();
    sm_ir::adt_descriptor_table(&plain).expect("non-generic enums keep the split route");
    let records_only = sm_front::parse_program(&format!("{BOX}fn main() {{ return; }}")).unwrap();
    sm_ir::adt_descriptor_table(&records_only).expect("generic records have no ADT descriptor");
}

#[test]
fn m1_minor_zero_argument_application_and_profile_text() {
    reject(
        &format!("{BOX}fn f(b: Box()) -> i32 {{ return 0; }} fn main() {{ return; }}"),
        "generic type 'Box' takes exactly one type argument, got 0",
    );
    let profile = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/spec/foundation_source_profile_v1.md"),
    )
    .expect("profile");
    let profile = profile.split_whitespace().collect::<Vec<_>>().join(" ");
    for diagnostic in [
        "cannot infer type argument for generic record/enum 'Name'; annotate the expected type",
        "generic type 'Box' takes exactly one type argument, got 2",
        "generic type 'Box' takes exactly one type argument, got 0",
        "generic nominal instance limit of 64 exceeded",
        "generic nominal types are not admitted as Map keys",
        "recursive generic type 'Box' is not supported",
    ] {
        assert!(
            profile.contains(diagnostic),
            "profile is missing {diagnostic:?}"
        );
    }
    assert!(!profile.contains("generic record 'Name'; annotate"));
}

#[test]
fn generic_enum_scrutinee_use_after_payload_move_rejects() {
    reject(
        &format!(
            "{MAYBE}fn main() {{
    let words: Sequence(text) = [\"a\"];
    let m: Maybe(Sequence(text)) = Maybe::Some(words);
    match m {{
        Maybe::Some(w) => {{ assert(len(w) == 1); }}
        Maybe::None => {{ }}
    }}
    let again = m;
    let _ = again;
    return;
}}
"
        ),
        "use of partially moved value",
    );
}

// ---------------------------------------------------------------------------
// NRF-6B review round 3 (Codex R2 findings B1-B3, M1, N-a, N-b, N-c).
// ---------------------------------------------------------------------------

#[test]
fn r3_b1_cycles_found_after_an_ordinary_path_completes_reject() {
    // A.first completes B before A.second reaches B again through Box(B).
    for fields in [
        "first: Option(B), second: Option(Box(B)),",
        "second: Option(Box(B)), first: Option(B),",
    ] {
        reject(
            &decl_only(&format!(
                "record A {{ {fields} }}\nrecord B {{ back: Option(A), }}\n"
            )),
            "recursive generic type 'Box' is not supported",
        );
    }
    // Ordinary-only cycles through an indirection keep their admission.
    semcode(
        &decl_only("record A { first: Option(B), }\nrecord B { back: Option(A), }\n"),
        sm_ir::OptLevel::O0,
    );
}

fn deep_option(n: usize) -> String {
    format!("{}i32{}", "Option(".repeat(n), ")".repeat(n))
}

/// A full binary Result tree of `depth` levels: 2^depth - 1 nodes.
fn result_tree(depth: usize) -> String {
    if depth == 1 {
        "i32".to_string()
    } else {
        let child = result_tree(depth - 1);
        format!("Result({child}, {child})")
    }
}

#[test]
fn r3_b2_complete_substituted_members_are_measured() {
    const DEEP: &str = "enum E<T> { Deep(Option(T)), Empty, }\n";
    const WIDE: &str = "enum W<T> { Wide((T, T)), Empty, }\n";
    const DEPTH: &str =
        "invalid substituted member type for generic type 'E': type depth exceeds 8";
    const SIZE: &str =
        "invalid substituted member type for generic type 'W': type size exceeds 64 nodes";
    // The argument has depth 8; the unused Deep payload has depth 9.
    reject(
        &format!(
            "{DEEP}fn main() {{ let e: E({}) = E::Empty; let _ = e; return; }}\n",
            deep_option(7)
        ),
        DEPTH,
    );
    run_program(&format!(
        "{DEEP}fn main() {{ let e: E({}) = E::Empty; let _ = e; return; }}\n",
        deep_option(6)
    ));
    // The argument has 63 nodes; the unused Wide payload has 127.
    reject(
        &format!(
            "{WIDE}fn take(w: W({})) -> i32 {{ return 0; }}\nfn main() {{ return; }}\n",
            result_tree(6)
        ),
        SIZE,
    );
    semcode(
        &format!(
            "{WIDE}fn take(w: W({})) -> i32 {{ return 0; }}\nfn main() {{ return; }}\n",
            result_tree(5)
        ),
        sm_ir::OptLevel::O0,
    );
    // The same measurement applies through function specialization.
    reject(
        &format!(
            "{DEEP}fn g<T>(x: T) -> E(T) {{ return E::Empty; }}\nfn k(v: {}) -> i32 {{ let e = g(v); let _ = e; return 0; }}\nfn main() {{ return; }}\n",
            deep_option(7)
        ),
        DEPTH,
    );
    reject(
        &format!(
            "{WIDE}fn h<T>(x: T) -> W(T) {{ return W::Empty; }}\nfn k(v: {}) -> i32 {{ let w = h(v); let _ = w; return 0; }}\nfn main() {{ return; }}\n",
            result_tree(6)
        ),
        SIZE,
    );
}

/// `schema` schema fields, `traits` trait method signatures and `fns`
/// function signatures, each naming a distinct Box(Ri) instance.
fn mixed_roots(schema: usize, traits: usize, fns: usize) -> String {
    use std::fmt::Write;
    let total = schema + traits + fns;
    let mut source = BOX.to_string();
    for i in 0..total {
        writeln!(source, "record R{i} {{ value: i32, }}").unwrap();
    }
    if schema > 0 {
        source.push_str("schema Doc {\n");
        for i in 0..schema {
            writeln!(source, "    x{i}: Box(R{i}),").unwrap();
        }
        source.push_str("}\n");
    }
    if traits > 0 {
        source.push_str("trait Tr {\n");
        for i in schema..schema + traits {
            writeln!(source, "    fn m{i}(self: Self, b: Box(R{i})) -> i32;").unwrap();
        }
        source.push_str("}\n");
    }
    for i in schema + traits..total {
        writeln!(source, "fn take{i}(b: Box(R{i})) -> i32 {{ return 0; }}").unwrap();
    }
    source.push_str("fn main() {\n    return;\n}\n");
    source
}

#[test]
fn r3_b3_schema_fields_and_trait_signatures_count_toward_the_limit() {
    semcode(&mixed_roots(64, 0, 0), sm_ir::OptLevel::O0);
    reject(&mixed_roots(65, 0, 0), LIMIT);
    semcode(&mixed_roots(0, 64, 0), sm_ir::OptLevel::O0);
    reject(&mixed_roots(0, 65, 0), LIMIT);
    semcode(&mixed_roots(30, 20, 14), sm_ir::OptLevel::O0);
    reject(&mixed_roots(30, 20, 15), LIMIT);
    reject(&mixed_roots(1, 1, 63), LIMIT);
}

#[test]
fn r3_m1_tuple_and_closure_literals_defer_their_contextual_children() {
    run_program(&format!(
        "{MAYBE}
record R<T> {{ pair: (Maybe(T), T), sample: T, }}
fn first<T>(p: (Maybe(T), T)) -> T {{
    let (m, x) = p;
    return match m {{
        Maybe::Some(y) => {{ y }}
        Maybe::None => {{ x }}
    }};
}}
fn main() {{
    let r = R {{ pair: (Maybe::None, 1), sample: 1 }};
    assert(r.sample == 1);
    let q = R {{ sample: 2, pair: (Maybe::Some(3), 4) }};
    assert(q.sample == 2);
    assert(first((Maybe::None, 3)) == 3);
    return;
}}
"
    ));
    // Codex R4: `apply` names no applied generic nominal, so the closure
    // literal keeps its baseline (f9db74b6) rejection without context.
    reject(
        "fn apply<T>(x: T, f: Closure(i32 -> i32)) -> T { assert(f(1) == 2); return x; }\nfn main() { assert(apply(true, (n => n + 1))); return; }\n",
        "closure literals currently require contextual Closure(T -> U) type in M8.4 Wave 2",
    );
}

#[test]
fn r3_na_schema_field_applications_are_canonicalized() {
    for (decls, field, diagnostic) in [
        ("", "Nope(i32)", "unknown generic type 'Nope'"),
        (
            "record P { n: i32, }\n",
            "P(i32)",
            "type 'P' is not a generic record or enum and takes no type argument",
        ),
        (
            BOX,
            "Map(Box(i32), i32)",
            "generic nominal types are not admitted as Map keys",
        ),
    ] {
        reject(
            &format!("{decls}schema Doc {{ x: {field}, }}\nfn main() {{ return; }}\n"),
            diagnostic,
        );
        reject(
            &format!("{decls}schema Doc {{ V {{ x: {field}, }}, }}\nfn main() {{ return; }}\n"),
            diagnostic,
        );
    }
}

#[test]
fn r3_nb_signature_only_enum_instance_matches_a_hand_monomorphised_twin() {
    let generic =
        format!("{MAYBE}fn take(x: Maybe(i32)) -> i32 {{ return 0; }}\nfn main() {{ return; }}\n");
    let instance = "__generic::Maybe::i32";
    let twin_name = format!("Z{}", "z".repeat(instance.len() - 1));
    assert!(order_preserving(&[
        ("Option", "Option"),
        ("Result", "Result"),
        (instance, &twin_name),
    ]));
    let twin = format!(
        "enum {twin_name} {{ Some(i32), None, }}\nfn take(x: {twin_name}) -> i32 {{ return 0; }}\nfn main() {{ return; }}\n"
    );
    for opt in [sm_ir::OptLevel::O0, sm_ir::OptLevel::O1] {
        let mut generic_bytes = semcode(&generic, opt);
        let twin_bytes = semcode(&twin, opt);
        let mut replaced = 0;
        while let Some(at) = generic_bytes
            .windows(instance.len())
            .position(|window| window == instance.as_bytes())
        {
            generic_bytes[at..at + instance.len()].copy_from_slice(twin_name.as_bytes());
            replaced += 1;
        }
        assert!(replaced > 0, "the signature-only instance is described");
        assert_eq!(
            generic_bytes, twin_bytes,
            "SemCode differs only in nominal names"
        );
    }
}

#[test]
fn r3_nc_plain_template_parameter_local_annotations_stay_rejected() {
    const P6: &str = "type variable 'T' is not admitted in the executable type-check path yet";
    reject(
        "fn f<T>(x: T) -> T { let y: T = x; return y; }\nfn main() { assert(f(1) == 1); return; }\n",
        P6,
    );
    reject(
        "fn f<T>(x: T) -> i32 { let s: Sequence(T) = [x]; return 0; }\nfn main() { assert(f(1) == 0); return; }\n",
        P6,
    );
}

// ---------------------------------------------------------------------------
// NRF-6B review round 4 (Codex R3 findings).
// ---------------------------------------------------------------------------

/// `count` trait methods, each mixing `Self` with a distinct concrete Box(Ri).
fn mixed_self_signatures(count: usize) -> String {
    use std::fmt::Write;
    let mut source = BOX.to_string();
    for i in 0..count {
        writeln!(source, "record R{i} {{ value: i32, }}").unwrap();
    }
    source.push_str("trait Tr {\n");
    for i in 0..count {
        writeln!(
            source,
            "    fn m{i}(self: Self, x: (Self, Box(R{i}))) -> i32;"
        )
        .unwrap();
    }
    source.push_str("}\nfn main() {\n    return;\n}\n");
    source
}

/// `count` uncalled templates, each mixing `T` with a distinct concrete Box(Ri).
fn uncalled_templates(count: usize) -> String {
    use std::fmt::Write;
    let mut source = BOX.to_string();
    for i in 0..count {
        writeln!(source, "record R{i} {{ value: i32, }}").unwrap();
    }
    for i in 0..count {
        writeln!(
            source,
            "fn g{i}<T>(x: (T, Box(R{i}))) -> i32 {{ return 0; }}"
        )
        .unwrap();
    }
    source.push_str("fn main() {\n    return;\n}\n");
    source
}

#[test]
fn r4_b_concrete_subtrees_of_mixed_signatures_are_admitted() {
    const DEEP: &str = "enum E<T> { Deep(Option(T)), Empty, }\n";
    const DEPTH: &str =
        "invalid substituted member type for generic type 'E': type depth exceeds 8";
    semcode(&mixed_self_signatures(64), sm_ir::OptLevel::O0);
    reject(&mixed_self_signatures(65), LIMIT);
    semcode(&uncalled_templates(64), sm_ir::OptLevel::O0);
    reject(&uncalled_templates(65), LIMIT);
    let in_trait = |n: usize| {
        format!(
            "{DEEP}trait Tr {{ fn m(self: Self, x: (Self, E({}))) -> i32; }}\nfn main() {{ return; }}\n",
            deep_option(n)
        )
    };
    reject(&in_trait(7), DEPTH);
    semcode(&in_trait(6), sm_ir::OptLevel::O0);
    let in_template = |n: usize| {
        format!(
            "{DEEP}fn g<T>(x: (T, E({}))) -> i32 {{ return 0; }}\nfn main() {{ return; }}\n",
            deep_option(n)
        )
    };
    reject(&in_template(7), DEPTH);
    semcode(&in_template(6), sm_ir::OptLevel::O0);
}

#[test]
fn r4_m1_constraints_gather_through_option_and_sequence_items() {
    run_program(&format!(
        "{MAYBE}
record R<T> {{ wrapped: Option(Maybe(T)), sample: T, }}
record L<T> {{ items: Sequence((Maybe(T), T)), tag: bool, }}
fn main() {{
    let a = R {{ wrapped: Option::Some(Maybe::None), sample: 1 }};
    assert(a.sample == 1);
    let b = R {{ sample: 2, wrapped: Option::Some(Maybe::None) }};
    assert(b.sample == 2);
    let c = L {{ items: [(Maybe::None, 3)], tag: true }};
    assert(len(c.items) == 1 && c.tag);
    let d = L {{ tag: false, items: [(Maybe::None, 4)] }};
    assert(len(d.items) == 1 && !d.tag);
    return;
}}
"
    ));
}

#[test]
fn r4_m1_constraints_gather_through_result_and_generic_enum_constructors() {
    run_program(&format!(
        "{MAYBE}
record W<T> {{ ok: Result((Maybe(T), T), bool), tag: bool, }}
record V<T> {{ inner: Maybe((Maybe(T), T)), tag: bool, }}
fn main() {{
    let a = W {{ ok: Result::Ok((Maybe::None, 5)), tag: true }};
    assert(a.tag);
    let b = W {{ tag: false, ok: Result::Ok((Maybe::None, 6)) }};
    assert(!b.tag);
    let c = V {{ inner: Maybe::Some((Maybe::None, 7)), tag: true }};
    assert(c.tag);
    let d = V {{ tag: false, inner: Maybe::Some((Maybe::None, 8)) }};
    assert(!d.tag);
    return;
}}
"
    ));
}

/// The whole-program and the single-function frontend APIs both reject
/// `source` with `diagnostic`.
fn both_apis_reject(source: &str, diagnostic: &str) {
    let program = sm_front::parse_program(source).expect("parse");
    let whole = sm_front::type_check_program(&program).expect_err("type_check_program admitted it");
    assert!(whole.message.contains(diagnostic), "{}", whole.message);
    let single =
        sm_front::type_check_function(&program).expect_err("type_check_function admitted it");
    assert!(single.message.contains(diagnostic), "{}", single.message);
}

#[test]
fn r4_single_function_api_runs_the_same_instance_admission() {
    both_apis_reject(&mixed_roots(65, 0, 0), LIMIT);
    both_apis_reject(
        &decl_only("record A { first: Option(B), second: Option(Box(B)), }\nrecord B { back: Option(A), }\n"),
        "recursive generic type 'Box' is not supported",
    );
    let admitted = sm_front::parse_program(&mixed_roots(64, 0, 0)).expect("parse");
    sm_front::type_check_program(&admitted).expect("64 instances, whole program");
    sm_front::type_check_function(&admitted).expect("64 instances, single function");
}

/// Control (Codex R3): a 2000-declaration ordinary chain with a generic
/// instance at its far end is admitted on a 256 KiB stack, so neither the
/// graph construction nor the cycle check recurses per declaration.
#[test]
fn r4_long_ordinary_chain_admits_on_a_small_stack() {
    use std::fmt::Write;
    const CHAIN: usize = 2000;
    let mut source = BOX.to_string();
    for i in 0..CHAIN {
        writeln!(source, "record R{i} {{ next: Option(R{}), }}", i + 1).unwrap();
    }
    writeln!(source, "record R{CHAIN} {{ far: Box(i32), }}").unwrap();
    source.push_str("fn main() {\n    return;\n}\n");
    let program = sm_front::parse_program(&source).expect("parse");
    let checked = std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(move || sm_front::type_check_program(&program).map_err(|e| e.message))
        .expect("spawn")
        .join()
        .expect("type checking completes on a small stack");
    assert_eq!(checked, Ok(()));
}

/// Every name pair compares the same way before and after renaming, so each
/// renamed descriptor keeps its position in the name-sorted ADT0 table.
fn order_preserving(renames: &[(&str, &str)]) -> bool {
    renames.iter().all(|(a, a_twin)| {
        renames.iter().all(|(b, b_twin)| {
            a.as_bytes().cmp(b.as_bytes()) == a_twin.as_bytes().cmp(b_twin.as_bytes())
        })
    })
}

/// Codex R3: raw byte equivalence with a hand-monomorphised twin is stated
/// under an order-preserving rename (pending OWNER ratification). ADT0 sorts
/// descriptors by name bytes and the wire order is unchanged, so an
/// equal-length twin name that sorts before the built-in Option and Result
/// (where the instance name sorts after them) moves its descriptor.
#[test]
fn r4_byte_twins_require_an_order_preserving_rename() {
    let instance = "__generic::Maybe::i32";
    let kept = format!("Z{}", "z".repeat(instance.len() - 1));
    let moved = format!("A{}", "a".repeat(instance.len() - 1));
    let builtins = [("Option", "Option"), ("Result", "Result")];
    assert!(order_preserving(&[
        builtins[0],
        builtins[1],
        (instance, &kept)
    ]));
    assert!(!order_preserving(&[
        builtins[0],
        builtins[1],
        (instance, &moved)
    ]));
    let generic =
        format!("{MAYBE}fn take(x: Maybe(i32)) -> i32 {{ return 0; }}\nfn main() {{ return; }}\n");
    let twin = |name: &str| {
        format!("enum {name} {{ Some(i32), None, }}\nfn take(x: {name}) -> i32 {{ return 0; }}\nfn main() {{ return; }}\n")
    };
    let first = |bytes: &[u8], name: &str| {
        bytes
            .windows(name.len())
            .position(|window| window == name.as_bytes())
            .expect("name is emitted")
    };
    for opt in [sm_ir::OptLevel::O0, sm_ir::OptLevel::O1] {
        let generic_bytes = semcode(&generic, opt);
        for (name, equal) in [(&kept, true), (&moved, false)] {
            let mut renamed = generic_bytes.clone();
            while let Some(at) = renamed
                .windows(instance.len())
                .position(|window| window == instance.as_bytes())
            {
                renamed[at..at + instance.len()].copy_from_slice(name.as_bytes());
            }
            let twin_bytes = semcode(&twin(name), opt);
            assert_eq!(renamed.len(), twin_bytes.len());
            assert_eq!(renamed == twin_bytes, equal, "twin {name}");
            // The first occurrence is the ADT0 descriptor name.
            assert_eq!(
                first(&renamed, name) == first(&twin_bytes, name),
                equal,
                "twin {name}"
            );
        }
    }
}

/// Codex R3 minor: the doc-hidden helper keeps its call-only map; the checked
/// constructions and the admitted instances come from a separate helper.
#[test]
fn r4_generic_calls_helper_keeps_its_call_only_contract() {
    let program = sm_front::parse_program(&format!(
        "{BOX}fn id<T>(x: T) -> T {{ return x; }}\nfn main() {{ let b = Box {{ value: id(1) }}; assert(b.value == 1); return; }}\n"
    ))
    .expect("parse");
    let calls: std::collections::BTreeMap<_, sm_front::InferredGenericCall> =
        sm_front::type_check_program_with_generic_calls(&program).expect("check");
    assert_eq!(calls.len(), 1, "only the call to id is a generic call");
    let (sites, instances) =
        sm_front::InferredGenericCall::check_program_with_instances(&program).expect("check");
    assert_eq!(sites.len(), 2, "the call and the Box construction");
    assert_eq!(instances.len(), 1, "Box(i32)");
}

// ---------------------------------------------------------------------------
// NRF-6B review round 5 (Codex R4 findings).
// ---------------------------------------------------------------------------

/// An unused generic record (or enum) whose members hold `count` concrete Box(Ri).
fn unused_holder(count: usize, record: bool) -> String {
    use std::fmt::Write;
    let mut source = BOX.to_string();
    for i in 0..count {
        writeln!(source, "record R{i} {{ value: i32, }}").unwrap();
    }
    // A declaration takes at most 65 members, so the Box(Ri) come in pairs.
    let pair = |j: usize| {
        (2 * j..count.min(2 * j + 2))
            .map(|i| format!("Box(R{i})"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    if record {
        source.push_str("record Holding<T> {\n    sample: T,\n");
        for j in 0..count.div_ceil(2) {
            let items = pair(j);
            let ty = if items.contains(',') {
                format!("({items})")
            } else {
                items
            };
            writeln!(source, "    f{j}: {ty},").unwrap();
        }
    } else {
        source.push_str("enum Holding<T> {\n    Sample(T),\n");
        for j in 0..count.div_ceil(2) {
            writeln!(source, "    V{j}({}),", pair(j)).unwrap();
        }
    }
    source.push_str("}\nfn main() {\n    return;\n}\n");
    source
}

#[test]
fn r5_b_concrete_members_of_unused_generic_declarations_are_admitted() {
    const DEEP: &str = "enum E<T> { Deep(Option(T)), Empty, }\n";
    const DEPTH: &str =
        "invalid substituted member type for generic type 'E': type depth exceeds 8";
    for record in [true, false] {
        semcode(&unused_holder(64, record), sm_ir::OptLevel::O0);
        reject(&unused_holder(65, record), LIMIT);
    }
    let in_record = |n: usize| {
        format!(
            "{DEEP}record Holding<T> {{ sample: T, e: E({}), }}\nfn main() {{ return; }}\n",
            deep_option(n)
        )
    };
    reject(&in_record(7), DEPTH);
    semcode(&in_record(6), sm_ir::OptLevel::O0);
    let in_enum = |n: usize| {
        format!(
            "{DEEP}enum Holding<T> {{ Sample(T), Inner(E({})), }}\nfn main() {{ return; }}\n",
            deep_option(n)
        )
    };
    reject(&in_enum(7), DEPTH);
    semcode(&in_enum(6), sm_ir::OptLevel::O0);
}

/// Control (Codex R4): a generic declaration at the front of a
/// 2000-declaration ordinary chain is admitted on a 256 KiB stack too, so
/// the declaration reachability walk does not recurse per declaration.
#[test]
fn r5_generic_declaration_at_the_front_of_a_long_chain_admits_on_a_small_stack() {
    use std::fmt::Write;
    const CHAIN: usize = 2000;
    let mut source = BOX.to_string();
    source.push_str("record Start<T> { value: T, next: Option(R0), }\n");
    for i in 0..CHAIN {
        writeln!(source, "record R{i} {{ next: Option(R{}), }}", i + 1).unwrap();
    }
    writeln!(source, "record R{CHAIN} {{ far: Box(i32), }}").unwrap();
    source.push_str("fn main() {\n    return;\n}\n");
    let program = sm_front::parse_program(&source).expect("parse");
    let checked = std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(move || sm_front::type_check_program(&program).map_err(|e| e.message))
        .expect("spawn")
        .join()
        .expect("type checking completes on a small stack");
    assert_eq!(checked, Ok(()));
}

#[test]
fn r5_m1_constraints_gather_through_nested_record_literals() {
    run_program(&format!(
        "{MAYBE}
record Inner<U> {{ wrapped: Option(Maybe(U)), }}
record Outer<T> {{ nested: Inner(T), sample: T, }}
record Tin<U> {{ pair: (U, Maybe(U)), }}
record Tout<T> {{ nested: Tin(T), }}
fn main() {{
    let a = Outer {{ nested: Inner {{ wrapped: Option::Some(Maybe::None) }}, sample: 1 }};
    assert(a.sample == 1);
    let b = Outer {{ sample: 2, nested: Inner {{ wrapped: Option::Some(Maybe::None) }} }};
    assert(b.sample == 2);
    let c = Tout {{ nested: Tin {{ pair: (3, Maybe::None) }} }};
    let (n, m) = c.nested.pair;
    assert(n == 3);
    let _ = m;
    return;
}}
"
    ));
}

/// One top-level main and a conforming impl method whose body annotates
/// `count` distinct Box(Ri) locals.
fn impl_method_annotations(count: usize) -> String {
    use std::fmt::Write;
    let mut source = BOX.to_string();
    for i in 0..count {
        writeln!(source, "record R{i} {{ value: i32, }}").unwrap();
    }
    source.push_str("record Host { n: i32, }\ntrait Tr { fn m(self: Self) -> i32; }\n");
    source.push_str("impl Tr for Host {\n    fn m(self: Self) -> i32 {\n");
    for i in 0..count {
        writeln!(
            source,
            "        let b{i}: Box(R{i}) = Box {{ value: R{i} {{ value: 0 }} }};\n        let _ = b{i};"
        )
        .unwrap();
    }
    source.push_str("        return self.n;\n    }\n}\nfn main() {\n    return;\n}\n");
    source
}

#[test]
fn r5_single_function_api_collects_impl_method_roots() {
    both_apis_reject(&impl_method_annotations(65), LIMIT);
    let admitted = sm_front::parse_program(&impl_method_annotations(64)).expect("parse");
    sm_front::type_check_program(&admitted).expect("64 instances, whole program");
    sm_front::type_check_function(&admitted).expect("64 instances, single function");
}

/// Codex R4: a generic call with no applied generic nominal keeps its
/// baseline (f9db74b6) admission; an argument typed only by its expected
/// type still rejects there.
#[test]
fn r5_pure_p6_calls_keep_baseline_admission() {
    const EMPTY: &str =
        "empty ordered sequence literal currently requires contextual Sequence(type) in M8.3 Wave 2";
    let source = "fn pick<T>(sample: T, xs: Sequence(T)) -> T { return sample; }\nfn main() { assert(pick(1, []) == 1); return; }\n";
    reject(source, EMPTY);
    let program = sm_front::parse_program(source).expect("parse");
    let error = sm_front::type_check_program(&program).expect_err("pick(1, []) was admitted");
    assert_eq!(error.message, EMPTY);
}

/// `count` records R0..R{count - 1}, each linking to the next only through a
/// direct application `Box(R{i + 1})`, ending in a scalar record; with
/// `equality`, a function also compares two R0 values.
fn direct_application_chain(count: usize, equality: bool) -> String {
    use std::fmt::Write;
    let mut source = BOX.to_string();
    for i in 0..count {
        writeln!(source, "record R{i} {{ next: Box(R{}), }}", i + 1).unwrap();
    }
    writeln!(source, "record R{count} {{ value: i32, }}").unwrap();
    if equality {
        source.push_str("fn same(a: R0, b: R0) -> bool {\n    return a == b;\n}\n");
    }
    source.push_str("fn main() {\n    return;\n}\n");
    source
}

/// Codex R5 BLOCKER: a 2000-declaration chain of direct applications reaches
/// the instance limit on a 256 KiB stack, so neither the declaration cycle
/// walk nor the equality walk recurses per declaration before the cap.
#[test]
fn r6_direct_application_chain_reaches_the_limit_on_a_small_stack() {
    for equality in [false, true] {
        let program =
            sm_front::parse_program(&direct_application_chain(2000, equality)).expect("parse");
        let checked = std::thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(move || sm_front::type_check_program(&program).map_err(|e| e.message))
            .expect("spawn")
            .join()
            .expect("type checking completes on a small stack");
        assert_eq!(checked, Err(LIMIT.to_string()), "equality: {equality}");
    }
    // Control: a short chain is admitted, comparison included.
    semcode(&direct_application_chain(8, true), sm_ir::OptLevel::O0);
}

/// `count` config schema fields, each naming a distinct Box(Ri) instance; no
/// function is declared.
fn schema_only_roots(count: usize) -> String {
    use std::fmt::Write;
    let mut source = BOX.to_string();
    for i in 0..count {
        writeln!(source, "record R{i} {{ value: i32, }}").unwrap();
    }
    source.push_str("config schema Doc {\n");
    for i in 0..count {
        writeln!(source, "    x{i}: Box(R{i}),").unwrap();
    }
    source.push_str("}\n");
    source
}

/// Codex R5 MAJOR: the config contract builder runs the declaration-root
/// instance admission before it returns validation plans.
#[test]
fn r6_config_contract_build_runs_the_instance_admission() {
    const DEEP: &str = "enum E<T> { Deep(Option(T)), Empty, }\n";
    const DEPTH: &str =
        "invalid substituted member type for generic type 'E': type depth exceeds 8";
    smc_cli::build_config_contract(&schema_only_roots(64)).expect("64 instances build");
    let error = smc_cli::build_config_contract(&schema_only_roots(65))
        .map(|_| ())
        .expect_err("65 instances built a contract");
    assert!(error.message.contains(LIMIT), "{}", error.message);
    // The argument has depth 8; the unused Deep payload has depth 9.
    let deep = |n: usize| {
        format!(
            "{DEEP}config schema Doc {{\n    e: E({}),\n}}\n",
            deep_option(n)
        )
    };
    smc_cli::build_config_contract(&deep(6)).expect("depth 8 member builds");
    let error = smc_cli::build_config_contract(&deep(7))
        .map(|_| ())
        .expect_err("depth 9 member built");
    assert!(error.message.contains(DEPTH), "{}", error.message);
}

/// Codex R5 MAJOR: a nested generic record literal in an opaque `T` slot is
/// checked once a sibling binds `T`, in either field order.
#[test]
fn r6_m1_opaque_slot_defers_contextual_wrapper_constructors() {
    run_program(&format!(
        "{MAYBE}
record Inner<U> {{ wrapped: Option(Maybe(U)), }}
record Outer<T> {{ nested: T, sample: T, }}
fn main() {{
    let typed: Inner(i32) = Inner {{ wrapped: Option::None }};
    let a = Outer {{ nested: Inner {{ wrapped: Option::Some(Maybe::None) }}, sample: typed }};
    let _ = a;
    let typed2: Inner(i32) = Inner {{ wrapped: Option::None }};
    let b = Outer {{ sample: typed2, nested: Inner {{ wrapped: Option::Some(Maybe::None) }} }};
    let _ = b;
    return;
}}
"
    ));
}

/// Codex R5 MAJOR: without generic nominal declarations the single-function
/// API keeps its f9db74b6 behaviour and does not check impl bodies.
#[test]
fn r6_single_function_api_keeps_the_baseline_without_generic_nominals() {
    let source = "record Host { n: i32, }
trait Tr { fn m(self: Self) -> i32; }
impl Tr for Host {
    fn m(self: Self) -> i32 {
        return missing;
    }
}
fn main() {
    return;
}
";
    let program = sm_front::parse_program(source).expect("parse");
    sm_front::type_check_function(&program).expect("the impl body is not checked here");
    sm_front::type_check_program(&program).expect_err("the whole program checks the impl body");
}

/// `count` records R0..R{count - 1}, each with two fields of type
/// `Box(R{i + 1})`, ending in a scalar record, and a function comparing two
/// R0 values: the members share every subtree, so an unshared equality walk
/// is exponential in `count`.
fn shared_member_chain(count: usize) -> String {
    use std::fmt::Write;
    let mut source = BOX.to_string();
    for i in 0..count {
        writeln!(
            source,
            "record R{i} {{ left: Box(R{n}), right: Box(R{n}), }}",
            n = i + 1
        )
        .unwrap();
    }
    writeln!(source, "record R{count} {{ value: i32, }}").unwrap();
    source.push_str("fn same(a: R0, b: R0) -> bool {\n    return a == b;\n}\n");
    source.push_str("fn main() {\n    return;\n}\n");
    source
}

/// Codex R6 BLOCKER: equality over shared members finishes quickly on both
/// sides of the instance limit; 65 instances give the limit diagnostic.
#[test]
fn r7_equality_over_shared_members_is_not_exponential() {
    for (count, expected) in [(64, Ok(())), (65, Err(LIMIT.to_string()))] {
        let program = sm_front::parse_program(&shared_member_chain(count)).expect("parse");
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = sender.send(sm_front::type_check_program(&program).map_err(|e| e.message));
        });
        let checked = receiver
            .recv_timeout(std::time::Duration::from_secs(30))
            .unwrap_or_else(|_| panic!("type checking {count} instances did not finish in 30 s"));
        assert_eq!(checked, expected, "count: {count}");
    }
}

/// Codex R6 MAJOR: a template type that acquires an applied Map key only
/// through substitution is rejected by the frontend and by compilation alike.
#[test]
fn r7_substituted_signature_map_key_rejects_on_every_route() {
    const MAP_KEY: &str = "generic nominal types are not admitted as Map keys";
    let source = format!(
        "{BOX}fn leaf<T>(x: T) -> Option(Map(T, i32)) {{
    return Option::None;
}}
fn relay<T>(x: T) -> i32 {{
    let _ = leaf(x);
    return 0;
}}
fn main() {{
    let b: Box(i32) = Box {{ value: 1 }};
    assert(relay(b) == 0);
    return;
}}
"
    );
    let program = sm_front::parse_program(&source).expect("parse");
    let error = sm_front::type_check_program(&program).expect_err("type_check_program admitted it");
    assert!(error.message.contains(MAP_KEY), "{}", error.message);
    reject(&source, MAP_KEY);
}

/// Codex R6 MAJOR: a bare `T` slot is checked in context when another slot of
/// the call names an applied generic nominal, in both parameter orders.
#[test]
fn r7_m1_applied_slot_gives_context_to_bare_slots() {
    for signature in [
        "fn pick<T>(x: T, witness: Box(T)) -> T { return x; }",
        "fn pick<T>(witness: Box(T), x: T) -> T { return x; }",
    ] {
        let call = if signature.contains("(x: T") {
            "pick(Maybe::None, witness)"
        } else {
            "pick(witness, Maybe::None)"
        };
        run_program(&format!(
            "{BOX}{MAYBE}{signature}
fn main() {{
    let witness: Box(Maybe(i32)) = Box {{ value: Maybe::Some(1) }};
    let picked = {call};
    let _ = picked;
    return;
}}
"
        ));
    }
}

/// Codex R6 MAJOR: a sequence literal in an opaque `T` slot whose first item
/// needs context is checked once a sibling binds `T`, in either field order.
#[test]
fn r7_m1_opaque_slot_sequence_follows_first_item_inference() {
    run_program(&format!(
        "{MAYBE}
record Outer<T> {{ nested: T, sample: T, }}
fn main() {{
    let sample: Sequence(Maybe(i32)) = [Maybe::Some(2)];
    let a = Outer {{ nested: [Maybe::None, Maybe::Some(1)], sample: sample }};
    let _ = a;
    let sample2: Sequence(Maybe(i32)) = [Maybe::Some(2)];
    let b = Outer {{ sample: sample2, nested: [Maybe::None, Maybe::Some(1)] }};
    let _ = b;
    return;
}}
"
    ));
}

/// `count` generic functions, each passing a pair of its argument to the
/// next, so the substituted type argument doubles at every step; with
/// `nominal`, the program also declares and uses a generic record.
fn doubling_chain(count: usize, nominal: bool) -> String {
    use std::fmt::Write;
    let mut source = if nominal {
        BOX.to_string()
    } else {
        String::new()
    };
    for i in 0..count {
        writeln!(
            source,
            "fn f{i}<T>(x: T) -> i32 {{ return f{}((x, x)); }}",
            i + 1
        )
        .unwrap();
    }
    writeln!(source, "fn f{count}<T>(x: T) -> i32 {{ return 0; }}").unwrap();
    source.push_str("fn main() {\n");
    if nominal {
        source.push_str("    let b: Box(i32) = Box { value: 1 };\n    let _ = b;\n");
    }
    source.push_str("    assert(f0(1) == 0);\n    return;\n}\n");
    source
}

/// Codex R6 audit: instance admission does not substitute exponentially large
/// type arguments before the limits run; an argument the lowering planner
/// rejects is not expanded further, and type checking keeps its baseline
/// (f9db74b6) result.
#[test]
fn r7_instance_admission_does_not_expand_oversized_type_arguments() {
    for nominal in [false, true] {
        let program = sm_front::parse_program(&doubling_chain(40, nominal)).expect("parse");
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = sender.send(sm_front::type_check_program(&program).map_err(|e| e.message));
        });
        let checked = receiver
            .recv_timeout(std::time::Duration::from_secs(30))
            .unwrap_or_else(|_| {
                panic!("type checking did not finish in 30 s (nominal: {nominal})")
            });
        assert_eq!(checked, Ok(()), "nominal: {nominal}");
    }
    reject_compile(
        &doubling_chain(40, true),
        "invalid executable type argument for generic function 'f6': type size exceeds 64 nodes",
    );
}

/// Codex R7 BLOCKER: `G0<T>` .. `G{count-1}<T>`, each with the member
/// `G{i+1}((T, T))`, ending in `G{count}<T> { value: T }`, so every member
/// doubles the type argument; then `items` and an empty `main`.
fn doubling_members(count: usize, items: &str) -> String {
    use std::fmt::Write;
    let mut source = String::new();
    for i in 0..count {
        writeln!(source, "record G{i}<T> {{ next: G{}((T, T)), }}", i + 1).unwrap();
    }
    writeln!(source, "record G{count}<T> {{ value: T, }}").unwrap();
    source.push_str(items);
    source.push_str("fn main() {\n    return;\n}\n");
    source
}

/// Type checks `source` on a thread and requires a result within 30 s.
fn check_promptly(source: String, what: &str) -> Result<(), String> {
    let program = sm_front::parse_program(&source).expect("parse");
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = sender.send(sm_front::type_check_program(&program).map_err(|e| e.message));
    });
    receiver
        .recv_timeout(std::time::Duration::from_secs(30))
        .unwrap_or_else(|_| panic!("type checking {what} did not finish in 30 s"))
}

const G6_ARGUMENT: &str = "invalid type argument for generic type 'G6': type size exceeds 64 nodes";

/// `count` chained field reads starting at `a`.
fn nexts(count: usize) -> String {
    format!("a{}", ".next".repeat(count))
}

/// Codex R7 BLOCKER: equality over a chain of distinct doubling identities
/// rejects promptly at the first oversized argument (`G6`); the chain that
/// stops just under the limit (`G5`, 63 argument nodes) is admitted.
#[test]
fn r8_equality_does_not_expand_oversized_identities() {
    let same = "fn same(a: G0(i32), b: G0(i32)) -> bool {\n    return a == b;\n}\n";
    assert_eq!(check_promptly(doubling_members(5, same), "G0..G5"), Ok(()));
    for count in [6, 30] {
        let checked = check_promptly(doubling_members(count, same), "the equality chain");
        assert_eq!(checked, Err(G6_ARGUMENT.to_string()), "count: {count}");
    }
}

/// Codex R7 BLOCKER: field access reaches the same choke point.
#[test]
fn r8_field_access_does_not_expand_oversized_identities() {
    let deep = |count: usize| {
        format!(
            "fn deep(a: G0(i32)) -> bool {{\n    let x = {};\n    let _ = x;\n    return true;\n}}\n",
            nexts(count)
        )
    };
    assert_eq!(
        check_promptly(doubling_members(5, &deep(5)), "G0..G5"),
        Ok(())
    );
    let checked = check_promptly(doubling_members(30, &deep(30)), "the field chain");
    assert_eq!(checked, Err(G6_ARGUMENT.to_string()));
}

/// Codex R7 BLOCKER: a generic function body and its call site reach the same
/// choke point.
#[test]
fn r8_generic_calls_do_not_expand_oversized_identities() {
    let dig = |count: usize| {
        format!(
            "fn dig<T>(a: G0(T)) -> bool {{\n    let x = {};\n    let _ = x;\n    return true;\n}}\nfn use_dig(a: G0(i32)) -> bool {{\n    return dig(a);\n}}\n",
            nexts(count)
        )
    };
    assert_eq!(
        check_promptly(doubling_members(5, &dig(5)), "G0..G5"),
        Ok(())
    );
    let checked = check_promptly(doubling_members(30, &dig(30)), "the generic chain");
    assert_eq!(checked, Err(G6_ARGUMENT.to_string()));
}

/// Codex R7 MAJOR: a nested constructor in an opaque `T` slot infers its own
/// parameter when a sibling inside it supplies the constraint, as a record
/// literal and as a generic enum constructor.
#[test]
fn r8_m1_nested_constructor_in_opaque_slot_infers_itself() {
    run_program(&format!(
        "{MAYBE}record Inner<T> {{ pair: (Maybe(T), T), }}
enum Wrap<T> {{ Both((Maybe(T), T)), Empty, }}
record Outer<T> {{ nested: T, }}
fn main() {{
    let value = Outer {{ nested: Inner {{ pair: (Maybe::None, 1) }} }};
    let typed: Outer(Inner(i32)) = value;
    let _ = typed;
    let wrapped = Outer {{ nested: Wrap::Both((Maybe::None, 1)) }};
    let typed_wrap: Outer(Wrap(i32)) = wrapped;
    let _ = typed_wrap;
    return;
}}
"
    ));
}

/// Codex R7 MAJOR negative control: a nested literal whose members are all
/// contextual still leaves the outer argument unresolved.
#[test]
fn r8_m1_unresolved_nested_constructor_rejects() {
    reject(
        &format!(
            "{MAYBE}record Inner<T> {{ pair: (Maybe(T), Maybe(T)), }}
record Outer<T> {{ nested: T, }}
fn main() {{
    let value = Outer {{ nested: Inner {{ pair: (Maybe::None, Maybe::None) }} }};
    let _ = value;
    return;
}}
"
        ),
        "cannot infer type argument for generic record/enum",
    );
}

/// Codex R8 MAJOR: in an opaque `T` slot, a nested literal that supplies its
/// parameter only through a matching applied record literal (or a matching
/// generic enum constructor) still types itself, at any depth: the constraint
/// classifier and the gatherer decompose members through one routine.
#[test]
fn r9_m1_matching_applied_literal_in_opaque_slot_infers_itself() {
    run_program(&format!(
        "{MAYBE}record Child<T> {{ value: T, }}
record Inner<T> {{ child: Child((Maybe(T), T)), }}
record Deep<T> {{ inner: Inner(T), }}
enum Wrap<T> {{ Both((Maybe(T), T)), Empty, }}
record Holder<T> {{ wrap: Wrap(T), }}
record Outer<T> {{ nested: T, }}
fn main() {{
    let x = Outer {{
        nested: Inner {{ child: Child {{ value: (Maybe::None, 1) }} }},
    }};
    let typed: Outer(Inner(i32)) = x;
    let _ = typed;
    let deeper = Outer {{
        nested: Deep {{ inner: Inner {{ child: Child {{ value: (Maybe::None, 1) }} }} }},
    }};
    let typed_deeper: Outer(Deep(i32)) = deeper;
    let _ = typed_deeper;
    let held = Outer {{ nested: Holder {{ wrap: Wrap::Both((Maybe::None, 1)) }} }};
    let typed_held: Outer(Holder(i32)) = held;
    let _ = typed_held;
    return;
}}
"
    ));
}

/// Codex R8 MAJOR negative control: through the same matching record layers,
/// an all-contextual innermost literal leaves the outer argument unresolved.
#[test]
fn r9_m1_all_contextual_matching_literal_rejects() {
    reject(
        &format!(
            "{MAYBE}record Child<T> {{ value: T, }}
record Inner<T> {{ child: Child((Maybe(T), Maybe(T))), }}
record Outer<T> {{ nested: T, }}
fn main() {{
    let x = Outer {{
        nested: Inner {{ child: Child {{ value: (Maybe::None, Maybe::None) }} }},
    }};
    let _ = x;
    return;
}}
"
        ),
        "cannot infer type argument for generic record/enum",
    );
}

/// Codex R8 MAJOR: applied type syntax in a trait or impl signature is
/// resolved by the single-function API too, with no generic nominal declared:
/// an unknown base and an ordinary record base reject on both APIs.
#[test]
fn r9_single_function_api_resolves_applied_signature_syntax() {
    let main = "fn main() {\n    return;\n}\n";
    both_apis_reject(
        &format!("trait Tr {{ fn m(self: Self, x: Missing(i32)) -> i32; }}\n{main}"),
        "unknown generic type 'Missing'",
    );
    both_apis_reject(
        &format!(
            "record Plain {{ n: i32, }}\ntrait Tr {{ fn m(self: Self, x: Plain(i32)) -> i32; }}\n{main}"
        ),
        "type 'Plain' is not a generic record or enum",
    );
    both_apis_reject(
        &format!(
            "record Host {{ n: i32, }}
trait Tr {{ fn m(self: Self) -> i32; }}
impl Tr for Host {{
    fn m(self: Self) -> i32 {{
        let x: Missing(i32) = missing;
        return 0;
    }}
}}
{main}"
        ),
        "Missing",
    );
}

/// Codex R9 BLOCKER: the single-function API admits inferred instances. The
/// selected function writes no applied type, yet its literals infer them.
#[test]
fn r10_single_function_api_admits_inferred_instances() {
    both_apis_reject(&boxed_instances(65), LIMIT);
    let admitted = sm_front::parse_program(&boxed_instances(64)).expect("parse");
    sm_front::type_check_program(&admitted).expect("64 inferred instances, whole program");
    sm_front::type_check_function(&admitted).expect("64 inferred instances, single function");
    // The inferred argument has depth 8; the unused Deep payload has depth 9.
    const E: &str = "enum E<T> { Value(T), Deep(Option(T)), }\n";
    let value = |n: usize| {
        format!(
            "{E}fn main() {{ let e = E::Value({}1{}); let _ = e; return; }}\n",
            "Option::Some(".repeat(n),
            ")".repeat(n)
        )
    };
    both_apis_reject(
        &value(7),
        "invalid substituted member type for generic type 'E': type depth exceeds 8",
    );
    let control = sm_front::parse_program(&value(6)).expect("parse");
    sm_front::type_check_program(&control).expect("depth 7 argument, whole program");
    sm_front::type_check_function(&control).expect("depth 7 argument, single function");
}

/// `count` schema fields of role `role`, each naming a distinct Box(Ri).
fn role_schema_roots(role: &str, count: usize) -> String {
    schema_only_roots(count).replace("config schema", &format!("{role} schema"))
}

fn deep_role_schema(role: &str, depth: usize) -> String {
    format!(
        "enum E<T> {{ Deep(Option(T)), Empty, }}\n{role} schema Doc {{\n    e: E({}),\n}}\n",
        deep_option(depth)
    )
}

const DEEP_E: &str = "invalid substituted member type for generic type 'E': type depth exceeds 8";

/// Codex R9 MAJOR: the API contract generator admits the instance graph.
#[test]
fn r10_api_contract_build_runs_the_instance_admission() {
    for role in ["api", "wire"] {
        smc_cli::build_generated_api_contract(&role_schema_roots(role, 64))
            .expect("64 instances build");
        let error = smc_cli::build_generated_api_contract(&role_schema_roots(role, 65))
            .map(|_| ())
            .expect_err("65 instances built an API contract");
        assert!(error.message.contains(LIMIT), "{}", error.message);
        // The argument has depth 8; the unused Deep payload has depth 9.
        smc_cli::build_generated_api_contract(&deep_role_schema(role, 6))
            .expect("depth 8 member builds");
        let error = smc_cli::build_generated_api_contract(&deep_role_schema(role, 7))
            .map(|_| ())
            .expect_err("depth 9 member built an API contract");
        assert!(error.message.contains(DEEP_E), "{}", error.message);
    }
}

/// Codex R9 MAJOR: the wire contract generator admits the instance graph.
#[test]
fn r10_wire_contract_build_runs_the_instance_admission() {
    smc_cli::build_generated_wire_contract(&role_schema_roots("wire", 64))
        .expect("64 instances build");
    let error = smc_cli::build_generated_wire_contract(&role_schema_roots("wire", 65))
        .map(|_| ())
        .expect_err("65 instances built a wire contract");
    assert!(error.message.contains(LIMIT), "{}", error.message);
    smc_cli::build_generated_wire_contract(&deep_role_schema("wire", 6))
        .expect("depth 8 member builds");
    let error = smc_cli::build_generated_wire_contract(&deep_role_schema("wire", 7))
        .map(|_| ())
        .expect_err("depth 9 member built a wire contract");
    assert!(error.message.contains(DEEP_E), "{}", error.message);
}

fn versioned(prefix: &str, decl: &str, schema: &str, version: u32) -> String {
    format!("{prefix}{decl}api schema Doc version({version}) {{\n{schema}}}\nfn main() {{\n    return;\n}}\n")
}

/// Codex R9 MAJOR: schema compatibility compares nominal names across the two
/// arenas, never raw symbol ids, for fields that hold a generic nominal
/// instance; plain fields keep the f9db74b6 comparison (Codex R11 MAJOR 2).
#[test]
fn r10_schema_compatibility_compares_nominal_names_across_arenas() {
    use smc_cli::{
        classify_record_schema_compatibility, classify_tagged_union_schema_compatibility,
        SchemaCompatibilityKind,
    };
    let record = |previous: String, next: String| {
        classify_record_schema_compatibility(&previous, &next, "Doc")
            .expect("classify")
            .compatibility
    };
    let generic = |name: &str| format!("record {name}<T> {{ value: T, }}\n");
    let plain = |name: &str| format!("record {name} {{ n: i32, }}\n");
    const PAD: &str = "record Pad { n: i32, }\n";
    // A rename at the same intern slot is a change.
    assert_eq!(
        record(
            versioned("", &generic("Box"), "    x: Box(i32),\n", 1),
            versioned("", &generic("Jar"), "    x: Jar(i32),\n", 2),
        ),
        SchemaCompatibilityKind::Breaking
    );
    // Codex R11 MAJOR 2: fields without an applied nominal keep the f9db74b6
    // raw comparison. This pins pre-existing baseline behaviour (a rename at
    // the same intern slot compares equal), recorded for the OWNER as out of
    // NRF-6B scope.
    assert_eq!(
        record(
            versioned("", &plain("Rec"), "    x: Rec,\n", 1),
            versioned("", &plain("Doc2"), "    x: Doc2,\n", 2),
        ),
        SchemaCompatibilityKind::Equivalent
    );
    // An unchanged name whose intern slot moves is equivalent.
    assert_eq!(
        record(
            versioned("", &generic("Box"), "    x: Box(i32),\n", 1),
            versioned(PAD, &generic("Box"), "    x: Box(i32),\n", 2),
        ),
        SchemaCompatibilityKind::Equivalent
    );
    // Codex R11 MAJOR 2: a plain field keeps the f9db74b6 raw comparison, so
    // its moved intern slot is reported as a change (pre-existing baseline
    // behaviour, recorded for the OWNER as out of NRF-6B scope).
    assert_eq!(
        record(
            versioned("", &plain("Rec"), "    x: Rec,\n", 1),
            versioned(PAD, &plain("Rec"), "    x: Rec,\n", 2),
        ),
        SchemaCompatibilityKind::Breaking
    );
    // The same holds for tagged-union fields.
    let union = |previous: String, next: String| {
        classify_tagged_union_schema_compatibility(&previous, &next, "Doc")
            .expect("classify")
            .compatibility
    };
    assert_eq!(
        union(
            versioned(
                "",
                &generic("Box"),
                "    V {\n        x: Box(i32),\n    },\n",
                1
            ),
            versioned(
                "",
                &generic("Jar"),
                "    V {\n        x: Jar(i32),\n    },\n",
                2
            ),
        ),
        SchemaCompatibilityKind::Breaking
    );
    assert_eq!(
        union(
            versioned(
                "",
                &generic("Box"),
                "    V {\n        x: Box(i32),\n    },\n",
                1
            ),
            versioned(
                PAD,
                &generic("Box"),
                "    V {\n        x: Box(i32),\n    },\n",
                2
            ),
        ),
        SchemaCompatibilityKind::Equivalent
    );
    // Codex R11 MAJOR 2: the baseline raw comparison for plain fields
    // (pre-existing, OWNER-recorded, out of NRF-6B scope).
    assert_eq!(
        union(
            versioned("", &plain("Rec"), "    V {\n        x: Rec,\n    },\n", 1),
            versioned("", &plain("Doc2"), "    V {\n        x: Doc2,\n    },\n", 2),
        ),
        SchemaCompatibilityKind::Equivalent
    );
}

/// Codex R16 MAJOR 2: an applied base is resolved against its own version's
/// declarations, so a same-name generic record that becomes an enum is a
/// breaking change for record-shaped and tagged-union schemas alike. This
/// matches f9db74b6 for a plain nested nominal (pinned here): a kind change
/// is breaking (the canonical type changes from Record to Adt), while a
/// change of the nested declaration's shape is not inspected.
#[test]
fn r17_schema_compatibility_resolves_applied_kind_per_version() {
    use smc_cli::{
        classify_record_schema_compatibility, classify_tagged_union_schema_compatibility,
        SchemaCompatibilityKind,
    };
    const GENERIC_RECORD: &str = "record Box<T> { value: T, }\n";
    const GENERIC_ENUM: &str = "enum Box<T> { Value(T), Empty, }\n";
    const GENERIC_WIDER: &str = "record Box<T> { value: T, extra: i32, }\n";
    const PLAIN_RECORD: &str = "record Inner { n: i32, }\n";
    const PLAIN_ENUM: &str = "enum Inner { A, B, }\n";
    const PLAIN_WIDER: &str = "record Inner { n: i32, m: i32, }\n";
    let both = |previous: &str, next: &str, field: &str| {
        let record = classify_record_schema_compatibility(
            &versioned("", previous, &format!("    x: {field},\n"), 1),
            &versioned("", next, &format!("    x: {field},\n"), 2),
            "Doc",
        )
        .expect("classify record schema")
        .compatibility;
        let union = classify_tagged_union_schema_compatibility(
            &versioned(
                "",
                previous,
                &format!("    V {{\n        x: {field},\n    }},\n"),
                1,
            ),
            &versioned(
                "",
                next,
                &format!("    V {{\n        x: {field},\n    }},\n"),
                2,
            ),
            "Doc",
        )
        .expect("classify tagged-union schema")
        .compatibility;
        [record, union]
    };
    use SchemaCompatibilityKind::{Breaking, Equivalent};
    // Baseline f9db74b6 treatment of a plain nested nominal.
    assert_eq!(both(PLAIN_RECORD, PLAIN_ENUM, "Inner"), [Breaking; 2]);
    assert_eq!(both(PLAIN_ENUM, PLAIN_RECORD, "Inner"), [Breaking; 2]);
    assert_eq!(both(PLAIN_RECORD, PLAIN_WIDER, "Inner"), [Equivalent; 2]);
    // The generic path agrees.
    assert_eq!(
        both(GENERIC_RECORD, GENERIC_ENUM, "Box(i32)"),
        [Breaking; 2]
    );
    assert_eq!(
        both(GENERIC_ENUM, GENERIC_RECORD, "Box(i32)"),
        [Breaking; 2]
    );
    assert_eq!(
        both(GENERIC_RECORD, GENERIC_WIDER, "Box(i32)"),
        [Equivalent; 2]
    );
    assert_eq!(
        both(GENERIC_ENUM, GENERIC_ENUM, "Box(i32)"),
        [Equivalent; 2]
    );
    assert_eq!(
        both(GENERIC_RECORD, GENERIC_RECORD, "Box(i32)"),
        [Equivalent; 2]
    );
    // So does a kind change of a nested applied argument.
    assert_eq!(
        both(
            &format!("{GENERIC_RECORD}record Jar<T> {{ value: T, }}\n"),
            &format!("{GENERIC_RECORD}enum Jar<T> {{ Value(T), Empty, }}\n"),
            "Box(Jar(i32))"
        ),
        [Breaking; 2]
    );
}

/// Audit (round 10): schema compatibility admits the instance graph of both
/// versions before it reports on them.
#[test]
fn r10_schema_compatibility_runs_the_instance_admission() {
    let roots = |count: usize, version: u32| {
        role_schema_roots("api", count).replace(
            "api schema Doc",
            &format!("api schema Doc version({version})"),
        )
    };
    smc_cli::classify_record_schema_compatibility(&roots(64, 1), &roots(64, 2), "Doc")
        .expect("64 instances classify");
    let error = smc_cli::classify_record_schema_compatibility(&roots(65, 1), &roots(64, 2), "Doc")
        .map(|_| ())
        .expect_err("65 instances classified");
    assert!(error.message.contains(LIMIT), "{}", error.message);
    let error = smc_cli::classify_record_schema_compatibility(&roots(64, 1), &roots(65, 2), "Doc")
        .map(|_| ())
        .expect_err("65 instances classified");
    assert!(error.message.contains(LIMIT), "{}", error.message);
}

/// The non-generic re-export witness of Codex R10 MAJOR 1: a source with no
/// generic declaration and no applied syntax.
fn reexport_wire_schema(version: u32) -> String {
    format!("Import pub \"helper.sm\" {{ Foo }}\nwire schema Doc version({version}) {{\n    x: i32,\n}}\n")
}

/// Codex R10 MAJOR 1: the schema tools keep their f9db74b6 admission for a
/// source with no generic nominal declaration and no applied type syntax.
#[test]
fn r11_schema_tools_keep_the_baseline_path_for_non_generic_inputs() {
    let api = smc_cli::build_generated_api_contract(&reexport_wire_schema(1))
        .expect("the API generator accepts the non-generic re-export");
    assert_eq!(api.schemas.len(), 1);
    smc_cli::build_generated_wire_contract(&reexport_wire_schema(1))
        .expect("the wire generator accepts the non-generic re-export");
    let report = smc_cli::classify_record_schema_compatibility(
        &reexport_wire_schema(1),
        &reexport_wire_schema(2),
        "Doc",
    )
    .expect("the versioning classifier accepts the non-generic re-export");
    assert_eq!(
        report.compatibility,
        smc_cli::SchemaCompatibilityKind::Equivalent
    );
}

/// The contract builders that run the declaration-only instance admission
/// for a schema of role `role`.
fn contract_builders(role: &str, source: &str) -> Vec<Result<(), String>> {
    let versioned = |version: u32| {
        source.replace(
            &format!("{role} schema Doc {{"),
            &format!("{role} schema Doc version({version}) {{"),
        )
    };
    match role {
        "config" => vec![smc_cli::build_config_contract(source)
            .map(|_| ())
            .map_err(|error| error.message)],
        _ => vec![
            smc_cli::build_generated_api_contract(source)
                .map(|_| ())
                .map_err(|error| error.message),
            smc_cli::build_generated_wire_contract(source)
                .map(|_| ())
                .map_err(|error| error.message),
            smc_cli::classify_record_schema_compatibility(&versioned(1), &versioned(2), "Doc")
                .map(|_| ())
                .map_err(|error| error.message),
        ],
    }
}

/// `schemas` schema fields Box(R0)..Box(R{schemas-1}) plus one function
/// signature naming Box(R{schemas}), in an ordinary or an uncalled generic
/// function.
fn schema_and_signature_roots(role: &str, schemas: usize, template: bool) -> String {
    let extra = if template {
        format!("fn extra<T>(x: Box(R{schemas}), y: T) {{ return; }}\n")
    } else {
        format!("fn extra(x: Box(R{schemas})) {{ return; }}\n")
    };
    format!(
        "{}record R{schemas} {{ value: i32, }}\n{extra}",
        role_schema_roots(role, schemas)
    )
}

/// Codex R10 MAJOR 2: the declaration-only admission is seeded from the
/// canonical function signatures, of uncalled templates too.
#[test]
fn r11_contract_admission_counts_function_signature_instances() {
    for role in ["api", "wire", "config"] {
        for template in [false, true] {
            for result in contract_builders(role, &schema_and_signature_roots(role, 63, template)) {
                result.expect("63 schema + 1 signature instances build");
            }
            for result in contract_builders(role, &schema_and_signature_roots(role, 64, template)) {
                let message = result.expect_err("64 schema + 1 signature instances built");
                assert!(message.contains(LIMIT), "{message}");
            }
        }
        // A signature-only enum instance whose unused Deep payload has depth 9.
        let signature_only = |depth: usize| {
            format!(
                "enum E<T> {{ Deep(Option(T)), Empty, }}\nfn take(e: E({})) {{ return; }}\n{role} schema Doc {{\n    x: i32,\n}}\n",
                deep_option(depth)
            )
        };
        for result in contract_builders(role, &signature_only(6)) {
            result.expect("depth 8 signature member builds");
        }
        for result in contract_builders(role, &signature_only(7)) {
            let message = result.expect_err("depth 9 signature member built");
            assert!(message.contains(DEEP_E), "{message}");
        }
    }
}

const WHOLE_PROGRAM: &str = "requires whole-program admission";

/// The Codex R10 MAJOR 3 witness: `make` returns E(A), A being seven Option
/// layers around i32; the unused Deep payload has depth 9.
fn applied_return_witness(depth: usize) -> String {
    format!(
        "enum E<T> {{ Deep(Option(T)), Empty, }}\nfn make() -> E({}) {{ return E::Empty; }}\nfn main() {{\n    let _ = make();\n    return;\n}}\n",
        deep_option(depth)
    )
}

/// The table-only entry points on `main` of `source`.
fn table_only(source: &str) -> (Result<(), String>, Result<(), String>) {
    let program = sm_front::parse_program(source).expect("parse");
    let table = sm_front::build_fn_table(&program).expect("function table");
    let main = program
        .functions
        .iter()
        .find(|function| program.arena.symbol_name(function.name) == "main")
        .expect("main");
    (
        sm_front::type_check_function_with_table(main, &program.arena, &table)
            .map_err(|error| error.message),
        sm_ir::lower_function_to_ir(main, &program.arena, &table)
            .map(|_| ())
            .map_err(|error| format!("{error:?}")),
    )
}

/// Codex R10 MAJOR 3: the table-only boundary rejects a consumed signature
/// holding an applied generic nominal type and points at whole-program
/// admission; non-generic functions keep their baseline result.
#[test]
fn r11_table_only_boundary_rejects_consumed_applied_signatures() {
    for depth in [6, 7] {
        let (checked, lowered) = table_only(&applied_return_witness(depth));
        for message in [checked.expect_err("checked"), lowered.expect_err("lowered")] {
            assert!(message.contains(WHOLE_PROGRAM), "{message}");
            assert!(message.contains("'E(...)'"), "{message}");
        }
    }
    let program = sm_front::parse_program(&applied_return_witness(7)).expect("parse");
    let whole = sm_front::type_check_program(&program).expect_err("whole program admitted it");
    assert!(whole.message.contains(DEEP_E), "{}", whole.message);
    let error = sm_ir::compile_program_to_semcode(&applied_return_witness(7))
        .expect_err("compiled the depth 9 payload");
    assert!(format!("{error:?}").contains(DEEP_E), "{error:?}");
    // Control: a non-generic callee keeps the table-only route.
    let (checked, lowered) = table_only(
        "fn one(x: i32) -> i32 {\n    return x;\n}\nfn main() {\n    let _ = one(1);\n    return;\n}\n",
    );
    checked.expect("non-generic table-only check");
    lowered.expect("non-generic table-only lowering");
}

/// The Codex R11 MAJOR 1 witness: `member` holds a match that moves the
/// payload of `m`; `after` runs once the construction is complete.
fn moving_match(member: &str, after: &str) -> String {
    let matched =
        "match m {\n        Maybe::Some(w) => { len(w) }\n        Maybe::None => { 0 }\n    }";
    format!(
        "{BOX}{MAYBE}fn get<T>(b: Box(T)) -> T {{ return b.value; }}\nfn main() {{\n    let m: Maybe(Sequence(text)) = Maybe::Some([\"a\"]);\n    {}\n{after}    return;\n}}\n",
        member.replace("MATCH", matched)
    )
}

const INFERRED_MOVE: &str = "let b = Box { value: MATCH };\n    assert(b.value == 1);";
const ANNOTATED_MOVE: &str = "let b: Box(i32) = Box { value: MATCH };\n    assert(b.value == 1);";
const CONTEXTUAL_MOVE: &str = "let v = get(Box { value: MATCH });\n    assert(v == 1);";
const REUSE_M: &str =
    "    match m {\n        Maybe::Some(z) => { assert(len(z) == 1); }\n        Maybe::None => { assert(false); }\n    }\n";

/// Codex R11 MAJOR 1: constraint gathering commits no ownership effect, so a
/// member that moves an enum payload in a match is checked once, whether the
/// instance is inferred, annotated or bound by a generic call; reusing the
/// moved value after the construction still rejects.
#[test]
fn r12_constraint_gathering_commits_no_ownership_effects() {
    for member in [INFERRED_MOVE, ANNOTATED_MOVE, CONTEXTUAL_MOVE] {
        run_program(&moving_match(member, ""));
        reject(&moving_match(member, REUSE_M), "moved value");
    }
}

/// The Codex R12 MAJOR 1 witness: `p` is moved, `RESET` reassigns it and
/// `REUSE` then destructures it again.
fn reset_then_reuse(construct: &str) -> String {
    format!(
        "{BOX}record R<T> {{ reset: i32, value: T, }}\nrecord D<T> {{ reset: T, value: T, }}\nfn get<T>(r: R(T)) -> T {{ return r.value; }}\nfn take<T>(reset: i32, b: Box(T)) -> T {{ return b.value; }}\nfn pair<T>(reset: Box(T), value: T) -> T {{ return value; }}\nfn main() {{\n    let mut p: (i32, i32) = (1, 2);\n    let (old_a, old_b) = p;\n    let _ = old_a + old_b;\n    {}\n    return;\n}}\n",
        construct
            .replace("RESET", "loop { p = (3, 4); break 0; }")
            .replace("REUSE", "loop { let (a, b) = p; break a + b; }")
    )
}

/// Codex R12 MAJOR 1: constraint gathering walks every member in source
/// order, a member with no type parameter included, so the ownership effect
/// of an earlier member reaches a later one; the inferred, annotated and
/// call forms agree, and a use after a move without the reset still rejects.
#[test]
fn r13_gathering_carries_concrete_member_effects_in_source_order() {
    for construct in [
        "let r = R { reset: RESET, value: REUSE };\n    assert(r.value == 7);",
        "let r: R(i32) = R { reset: RESET, value: REUSE };\n    assert(r.value == 7);",
        "let v = get(R { reset: RESET, value: REUSE });\n    assert(v == 7);",
        "let v = take(RESET, Box { value: REUSE });\n    assert(v == 7);",
    ] {
        run_program(&reset_then_reuse(construct));
        reject(
            &reset_then_reuse(&construct.replace("RESET", "0")),
            "moved value",
        );
    }
}

/// Codex R12 MAJOR 1, adversarial: `reset` is typed only by its context, so
/// gathering defers it without its ownership effect; the later `value`
/// member that binds `T` must not be rejected for that, and the ordered pass
/// still rejects a real use after a move.
#[test]
fn r13_deferred_members_do_not_hide_later_constraints() {
    const AFTER: &str = "\n    let (s, items) = d;\n    assert(s == 7 && len(items) == 1);";
    for construct in [
        "let full = D { reset: (RESET, []), value: (REUSE, [1]) };\n    let d = full.value;",
        "let full: D((i32, Sequence(i32))) = D { reset: (RESET, []), value: (REUSE, [1]) };\n    let d = full.value;",
        "let d = pair(Box { value: (RESET, []) }, (REUSE, [1]));",
    ] {
        let construct = format!("{construct}{AFTER}");
        run_program(&reset_then_reuse(&construct));
        reject(&reset_then_reuse(&construct.replace("RESET", "0")), "moved value");
    }
}

/// `schemas` schema fields Box(R0)..Box(R{schemas-1}) plus `Host`, whose
/// conforming impl signature returns Box(Host).
fn schema_and_impl_roots(role: &str, schemas: usize) -> String {
    format!(
        "{}record Host {{ n: i32, }}\ntrait Wrap {{ fn wrap(self: Self) -> Box(Self); }}\nimpl Wrap for Host {{ fn wrap(self: Self) -> Box(Self) {{ return Box {{ value: self }}; }} }}\n",
        role_schema_roots(role, schemas)
    )
}

/// Codex R12 MAJOR 2: the declaration-only admission is seeded from the
/// concrete impl method signatures, `Self` being the impl target, and checks
/// the substituted members of an instance reachable only through one.
#[test]
fn r13_contract_admission_counts_impl_signature_instances() {
    for role in ["api", "wire", "config"] {
        for result in contract_builders(role, &schema_and_impl_roots(role, 63)) {
            result.expect("63 schema + 1 impl signature instances build");
        }
        for result in contract_builders(role, &schema_and_impl_roots(role, 64)) {
            let message = result.expect_err("64 schema + 1 impl signature instances built");
            assert!(message.contains(LIMIT), "{message}");
        }
        // E(Option^n(Host)) only in the impl signature; with n = 7 its unused
        // Deep payload has depth 9.
        let impl_only = |n: usize| {
            let wrapped = format!("{}Self{}", "Option(".repeat(n), ")".repeat(n));
            format!(
                "enum E<T> {{ Deep(Option(T)), Empty, }}\nrecord Host {{ n: i32, }}\ntrait Mk {{ fn mk(self: Self) -> E({wrapped}); }}\nimpl Mk for Host {{ fn mk(self: Self) -> E({wrapped}) {{ return E::Empty; }} }}\n{role} schema Doc {{\n    x: i32,\n}}\n"
            )
        };
        for result in contract_builders(role, &impl_only(6)) {
            result.expect("depth 8 impl signature member builds");
        }
        for result in contract_builders(role, &impl_only(7)) {
            let message = result.expect_err("depth 9 impl signature member built");
            assert!(message.contains(DEEP_E), "{message}");
        }
    }
}

/// `depth` levels of `wrap`, each `PREV` replaced by the level below, the
/// innermost by `0`, as the value of an `i32` local.
fn nested_levels(depth: usize, wrap: &str) -> String {
    let mut expr = "0".to_string();
    for _ in 0..depth {
        expr = wrap.replace("PREV", &expr);
    }
    format!(
        "{BOX}record R<T> {{ fixed: i32, value: T, }}\nfn unbox<T>(b: Box(T), fixed: i32) -> T {{ return b.value; }}\nfn keep<T>(b: Box(T), fixed: i32) -> i32 {{ return fixed; }}\nfn main() {{\n    let x: i32 = {expr};\n    assert(x == 0);\n    return;\n}}\n"
    )
}

/// Type checks `source` on a thread and returns how long it took, or `None`
/// past 30 s.
fn check_time(source: String) -> Option<std::time::Duration> {
    let program = sm_front::parse_program(&source).expect("parse");
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let start = std::time::Instant::now();
        let result = sm_front::type_check_program(&program).map_err(|e| e.message);
        let _ = sender.send((result, start.elapsed()));
    });
    let (result, elapsed) = receiver
        .recv_timeout(std::time::Duration::from_secs(30))
        .ok()?;
    result.expect("nested program type checks");
    Some(elapsed)
}

/// Codex R13 MAJOR 1: a construction or generic call whose argument is
/// inferred checks a nested inferred construction or call once speculatively
/// (constraint gathering) and once for real; speculative checking of a nested
/// one is a single pass, so the work grows at most quadratically with the
/// nesting depth -- through a concrete member or slot and through a
/// parameter-typed one -- instead of doubling per level.
#[test]
fn r14_nested_inferred_constructions_check_in_polynomial_time() {
    for wrap in [
        "(R { fixed: PREV, value: true }).fixed",
        "(R { fixed: 1, value: PREV }).value",
        "keep(Box { value: true }, PREV)",
        "unbox(Box { value: PREV }, 1)",
    ] {
        let mut times = Vec::new();
        for depth in [8, 16, 32, 64] {
            let elapsed = check_time(nested_levels(depth, wrap))
                .unwrap_or_else(|| panic!("depth {depth} of {wrap} did not type check in 30 s"));
            times.push(elapsed);
        }
        // Quadratic growth is 4x per doubling; allow 16x for timing noise.
        let floor = std::time::Duration::from_secs(2);
        assert!(
            times[3] <= floor.max(times[2] * 16),
            "{wrap}: depth 8/16/32/64 took {times:?}"
        );
    }
    run_program(&nested_levels(8, "(R { fixed: PREV, value: true }).fixed"));
}

/// Codex R13 MAJOR 2: on the generic call path both passes visit the
/// arguments in source evaluation order (as lowering evaluates them), not in
/// parameter order: a named argument that reads `p` before a later named
/// argument restores it rejects, the reverse order runs.
#[test]
fn r14_generic_call_named_arguments_check_in_source_order() {
    reject(
        &reset_then_reuse(
            "let v = take(b = Box { value: REUSE }, reset = RESET);\n    assert(v == 7);",
        ),
        "moved value",
    );
    run_program(&reset_then_reuse(
        "let v = take(reset = RESET, b = Box { value: REUSE });\n    assert(v == 7);",
    ));
}

/// Pre-existing defect of the baseline (f9db74b6), recorded for the OWNER and
/// pinned here unchanged: ordinary and pure-P6 calls check their arguments in
/// parameter order while lowering evaluates them in source order, so a named
/// argument that reads the moved `p` before a later named argument restores
/// it is admitted, and at run time reads the old value (1 + 2). NRF-6B keeps
/// these paths at the baseline in a program with no generic nominal
/// declaration; with one, every call checks in source order (Codex R17
/// class rule, round 18).
#[test]
fn r14_baseline_calls_keep_parameter_order_checking() {
    for decl in [
        "fn take(reset: i32, v: i32) -> i32 { return v; }",
        "fn take<T>(reset: i32, v: T) -> T { return v; }",
    ] {
        run_program(&format!(
            "{decl}\nfn main() {{\n    let mut p: (i32, i32) = (1, 2);\n    let (old_a, old_b) = p;\n    let _ = old_a + old_b;\n    let v = take(v = loop {{ let (a, b) = p; break a + b; }}, reset = loop {{ p = (3, 4); break 0; }});\n    assert(v == 3);\n    return;\n}}\n"
        ));
    }
}

/// Codex R16 MAJOR 1: a NON-generic call whose signature (a parameter or the
/// return type) mentions an applied generic nominal also checks its
/// arguments in source evaluation order, as lowering evaluates them -- for a
/// direct call, a UFCS method call (receiver first) and a return-only
/// signature: a named argument that reads the moved `p` before a later
/// named argument restores it rejects, the reverse order runs.
#[test]
fn r17_non_generic_applied_signature_calls_check_in_source_order() {
    let program = |call: &str| {
        format!(
            "{BOX}fn take(reset: i32, v: Box(i32)) -> i32 {{ return v.value; }}\nfn peek(z: i32, reset: i32, v: Box(i32)) -> i32 {{ return z + v.value; }}\nfn wrap(reset: i32, v: i32) -> Box(i32) {{ return Box {{ value: v }}; }}\nfn main() {{\n    let mut p: (i32, i32) = (1, 2);\n    let (old_a, old_b) = p;\n    let _ = old_a + old_b;\n    let z = 0;\n    let v = {};\n    assert(v == 7);\n    return;\n}}\n",
            call.replace("RESET", "loop { p = (3, 4); break 0; }")
                .replace("REUSE", "loop { let (a, b) = p; break a + b; }")
        )
    };
    for (rejected, admitted) in [
        (
            "take(v = Box { value: REUSE }, reset = RESET)",
            "take(reset = RESET, v = Box { value: REUSE })",
        ),
        (
            "z.peek(v = Box { value: REUSE }, reset = RESET)",
            "z.peek(reset = RESET, v = Box { value: REUSE })",
        ),
        (
            "wrap(v = REUSE, reset = RESET).value",
            "wrap(reset = RESET, v = REUSE).value",
        ),
    ] {
        reject(&program(rejected), "moved value");
        run_program(&program(admitted));
    }
}

/// `schemas` schema roots plus `Host` (a record, or an enum), whose impl
/// method takes `Box(Self)` only as a parameter.
fn schema_and_impl_param_roots(role: &str, schemas: usize, host: &str) -> String {
    format!(
        "{}{host}\ntrait Peek {{ fn peek(self: Self, b: Box(Self)) -> i32; }}\nimpl Peek for Host {{ fn peek(self: Self, b: Box(Self)) -> i32 {{ return 1; }} }}\n",
        role_schema_roots(role, schemas)
    )
}

/// Codex R13 MINOR: an instance reachable only through an impl method
/// parameter counts and is checked: with a record impl target at the 64/65
/// boundary and at member depth 8/9; with an enum impl target `Self` is
/// canonicalized to the enum, which is not an executable type argument, so
/// every builder rejects `Box(Self)` (as a record it would build).
#[test]
fn r14_contract_admission_counts_impl_parameter_instances() {
    const RECORD_HOST: &str = "record Host { n: i32, }";
    const ENUM_HOST: &str = "enum Host { A, B, }";
    const BOX_ARGUMENT: &str = "invalid type argument for generic type 'Box'";
    for role in ["api", "wire", "config"] {
        for result in contract_builders(role, &schema_and_impl_param_roots(role, 63, RECORD_HOST)) {
            result.expect("63 schema + 1 impl parameter instances build");
        }
        for result in contract_builders(role, &schema_and_impl_param_roots(role, 64, RECORD_HOST)) {
            let message = result.expect_err("64 schema + 1 impl parameter instances built");
            assert!(message.contains(LIMIT), "{message}");
        }
        for result in contract_builders(role, &schema_and_impl_param_roots(role, 1, ENUM_HOST)) {
            let message = result.expect_err("Box(Self) of an enum impl target built");
            assert!(message.contains(BOX_ARGUMENT), "{message}");
        }
        // E(Option^n(Host)) only in an impl parameter; with n = 7 its
        // unused Deep payload has depth 9.
        let param_only = |n: usize| {
            let wrapped = format!("{}Self{}", "Option(".repeat(n), ")".repeat(n));
            format!(
                "enum E<T> {{ Deep(Option(T)), Empty, }}\n{RECORD_HOST}\ntrait Mk {{ fn mk(self: Self, e: E({wrapped})) -> i32; }}\nimpl Mk for Host {{ fn mk(self: Self, e: E({wrapped})) -> i32 {{ return 1; }} }}\n{role} schema Doc {{\n    x: i32,\n}}\n"
            )
        };
        for result in contract_builders(role, &param_only(6)) {
            result.expect("depth 8 impl parameter member builds");
        }
        for result in contract_builders(role, &param_only(7)) {
            let message = result.expect_err("depth 9 impl parameter member built");
            assert!(message.contains(DEEP_E), "{message}");
        }
    }
    reject(
        &format!("{BOX}{ENUM_HOST}\ntrait Peek {{ fn peek(self: Self, b: Box(Self)) -> i32; }}\nimpl Peek for Host {{ fn peek(self: Self, b: Box(Self)) -> i32 {{ return 1; }} }}\nfn main() {{\n    return;\n}}\n"),
        BOX_ARGUMENT,
    );
}

/// The Codex R14 MAJOR A1 witness: `p` is moved; the first member restores
/// it inside a nested construction in a loop, the second then destructures it
/// again.
fn loop_reset_witness(reset: &str) -> String {
    format!(
        "record Pair<T> {{ first: T, second: T, }}\nrecord R<T> {{ fixed: i32, value: T, }}\nfn main() {{\n    let mut p: (i32, i32) = (1, 2);\n    let (old_a, old_b) = p;\n    let _ = old_a + old_b;\n    let pr = Pair {{ first: loop {{ let inner = R {{ fixed: loop {{ {reset}break 0; }}, value: true }}; break inner.fixed; }}, second: loop {{ let (a, b) = p; break a + b; }} }};\n    assert(pr.first == 0 && pr.second == 7);\n    return;\n}}\n"
    )
}

/// Codex R14 MAJOR A1: constraint gathering is type-only (no ownership
/// check on its snapshot, across loop and branch joins too), so a reset made
/// inside a nested construction in a loop cannot be lost before the checking
/// pass; that pass alone rejects the use after a move once the reset is gone.
#[test]
fn r15_type_only_gathering_admits_a_reset_in_a_nested_loop_construction() {
    run_program(&loop_reset_witness("p = (3, 4); "));
    reject(&loop_reset_witness(""), "moved value");
}

/// Codex R14 MINOR: a wrong concrete member and a use after a move deep in
/// nested inferred constructions still reject (gathering checks neither).
#[test]
fn r15_nested_constructions_reject_deep_type_and_ownership_errors() {
    reject(
        &format!(
            "{BOX}record R<T> {{ fixed: i32, value: T, }}\nfn main() {{\n    let x = (Box {{ value: (R {{ fixed: 1, value: (Box {{ value: (R {{ fixed: true, value: 3 }}).value }}).value }}).value }}).value;\n    assert(x == 3);\n    return;\n}}\n"
        ),
        "type mismatch in record field 'R.fixed'",
    );
    reject(
        &reset_then_reuse(
            "let x = (Box { value: (R { reset: 1, value: (Box { value: (R { reset: 2, value: REUSE }).value }).value }).value }).value;\n    assert(x == 3);",
        ),
        "moved value",
    );
}

/// Codex R14 MAJOR B: a generic call whose signature mentions an applied
/// generic nominal only in its return type also checks its arguments in
/// source evaluation order.
#[test]
fn r15_return_only_applied_calls_check_named_arguments_in_source_order() {
    let program = |call: &str| {
        format!(
            "{BOX}fn take<T>(reset: i32, v: T) -> Box(T) {{ return Box {{ value: v }}; }}\nfn main() {{\n    let mut p: (i32, i32) = (1, 2);\n    let (old_a, old_b) = p;\n    let _ = old_a + old_b;\n    let b = {};\n    assert(b.value == 7);\n    return;\n}}\n",
            call.replace("RESET", "loop { p = (3, 4); break 0; }")
                .replace("REUSE", "loop { let (a, b) = p; break a + b; }")
        )
    };
    reject(&program("take(v = REUSE, reset = RESET)"), "moved value");
    run_program(&program("take(reset = RESET, v = REUSE)"));
}

/// Codex R14 MINOR: mixed positional/named and UFCS generic calls with a
/// contextual closure argument check in source evaluation order.
#[test]
fn r15_mixed_and_ufcs_calls_with_a_contextual_closure_check_in_source_order() {
    let program = |call: &str| {
        format!(
            "{BOX}fn take<T>(b: Box(T), reset: i32, v: i32, f: Closure(T -> T)) -> T {{ return f(b.value); }}\nfn main() {{\n    let mut p: (i32, i32) = (1, 2);\n    let (old_a, old_b) = p;\n    let _ = old_a + old_b;\n    let bx = Box {{ value: 5 }};\n    let v = {};\n    assert(v == 7);\n    return;\n}}\n",
            call.replace("RESET", "loop { p = (3, 4); break 0; }")
                .replace("REUSE", "loop { let (a, b) = p; break a + b; }")
        )
    };
    for (read_first, reset_first) in [
        (
            "take(bx, v = REUSE, f = (n => n + 2), reset = RESET)",
            "take(bx, reset = RESET, f = (n => n + 2), v = REUSE)",
        ),
        (
            "bx.take(f = (n => n + 2), v = REUSE, reset = RESET)",
            "bx.take(reset = RESET, v = REUSE, f = (n => n + 2))",
        ),
    ] {
        reject(&program(read_first), "moved value");
        run_program(&program(reset_first));
    }
}

/// Deterministic inference visits of type checking `source`.
fn inference_visits(source: &str) -> usize {
    let program = sm_front::parse_program(source).expect("parse");
    sm_front::InferredGenericCall::count_inference_visits(&program)
        .unwrap_or_else(|error| panic!("{}\n{source}", error.message))
}

/// Codex R14 MAJOR A2 and MINOR: speculative constraint gathering visits
/// every nested construct once, nested pure-P6 calls included, so the
/// deterministic visit count grows at most quadratically (at most 4x per
/// doubling) with the nesting depth on mixed shapes.
#[test]
fn r15_nested_inference_visits_grow_at_most_quadratically() {
    for wrap in [
        "(R { fixed: PREV, value: true }).fixed",
        "(R { fixed: 1, value: PREV }).value",
        "keep(Box { value: true }, PREV)",
        "unbox(Box { value: PREV }, 1)",
        "unbox(Box { value: (R { fixed: id(1), value: PREV }).value }, 1)",
        "keep(Box { value: (R { fixed: PREV, value: id(true) }).fixed }, 1)",
        "(Box { value: (R { fixed: PREV, value: id(Box { value: true }) }).fixed }).value",
    ] {
        let counts: Vec<usize> = [8, 16, 32, 64]
            .iter()
            .map(|&depth| inference_visits(&format!("{ID}{}", nested_levels(depth, wrap))))
            .collect();
        for pair in counts.windows(2) {
            assert!(
                pair[1] <= 4 * pair[0],
                "{wrap}: depth 8/16/32/64 visits {counts:?}"
            );
        }
    }
}

const ID: &str = "fn id<T>(x: T) -> T { return x; }\n";

/// Codex R14 MAJOR A2: in the R14 chain, a speculative Box visits its nested
/// pure-P6 call in one pass. Codex R17 class rule (round 18): in a program
/// that declares a generic nominal, a pure-P6 call also gathers its
/// constraints in isolation, so both the R14 chain and the bare pure-P6
/// chain `id(id(..))` grow at most quadratically (at most 4x per doubling).
#[test]
fn r15_r14_chain_costs_a_constant_factor_over_pure_p6_nesting() {
    for wrap in ["(Box { value: id(PREV) }).value", "id(PREV)"] {
        let counts: Vec<usize> = [8, 16, 32, 64]
            .iter()
            .map(|&depth| inference_visits(&format!("{ID}{}", nested_levels(depth, wrap))))
            .collect();
        for pair in counts.windows(2) {
            assert!(
                pair[1] <= 4 * pair[0],
                "{wrap}: depth 8/16/32/64 visits {counts:?}"
            );
        }
    }
    run_program(&format!(
        "{ID}{}",
        nested_levels(8, "(Box { value: id(PREV) }).value")
    ));
}

// ---------------------------------------------------------------------------
// NRF-6B review round 16 (Codex R15 findings).
// ---------------------------------------------------------------------------

const TAKE: &str = "fn take<T>(v: T) -> Box(T) { return Box { value: v }; }\n";

/// A program whose `p` is available once and whose `take` (an applied
/// generic nominal in its return type only) receives `call`; `after` runs
/// next.
fn return_only_consume(call: &str, after: &str) -> String {
    format!(
        "{BOX}{TAKE}fn main() {{\n    let p: (i32, i32) = (3, 4);\n    let b = {};\n    {after}\n    assert(b.value == 7);\n    return;\n}}\n",
        call.replace("REUSE", "loop { let (a, b) = p; break a + b; }")
    )
}

/// Codex R15 MAJOR: a generic call whose applied generic nominal appears only
/// in its return type gathers its constraints in isolation too, so an
/// argument that consumes an available value once is checked once.
#[test]
fn r16_return_only_applied_call_consumes_an_available_value_once() {
    run_program(&return_only_consume("take(REUSE)", ""));
    reject(
        &return_only_consume("take(REUSE)", "let (c, d) = p;\n    assert(c + d == 7);"),
        "moved value",
    );
}

/// Codex R15 MAJOR: a chain of return-only applied calls is visited a
/// quadratic number of times.
#[test]
fn r16_return_only_chain_visits_grow_at_most_quadratically() {
    let counts: Vec<usize> = [8, 16, 32, 64]
        .iter()
        .map(|&depth| {
            inference_visits(&format!(
                "{TAKE}{}",
                nested_levels(depth, "take(PREV).value")
            ))
        })
        .collect();
    for pair in counts.windows(2) {
        assert!(pair[1] <= 4 * pair[0], "depth 8/16/32/64 visits {counts:?}");
    }
    run_program(&format!("{TAKE}{}", nested_levels(16, "take(PREV).value")));
}

/// Codex R15 MINOR: constraint gathering leaves no trace in the discovery
/// order of the admitted instances. `A(bool)` initialises the fixed field,
/// which gathering skips, before `B(i32)` initialises the inferred one; the
/// instances come back in source (checking pass) order.
#[test]
fn r16_gathering_does_not_reorder_admitted_instances() {
    let program = sm_front::parse_program(
        "record A<T> { n: i32, flag: T, }\nrecord B<T> { value: T, }\nrecord Outer<T> { fixed: i32, value: T, }\nfn main() {\n    let o = Outer { fixed: (A { n: 1, flag: true }).n, value: B { value: 2 } };\n    assert(o.fixed == 1 && o.value.value == 2);\n    return;\n}\n",
    )
    .expect("parse");
    let (_, instances) =
        sm_front::InferredGenericCall::check_program_with_instances(&program).expect("check");
    let names: Vec<&str> = instances
        .iter()
        .filter_map(|instance| match instance {
            sm_front::Type::Applied(base, _) => Some(program.arena.symbol_name(*base)),
            _ => None,
        })
        .filter(|name| ["A", "B"].contains(name))
        .collect();
    assert_eq!(names, ["A", "B"], "instances {instances:?}");
}

const CALL_LIMIT: &str = "generic call analysis exceeds 16384 inference visits";

/// Codex R15 MINOR: the bare pure-P6 chain against the baseline generic-call
/// check limit (16,384). In a program with no generic nominal declaration it
/// keeps the baseline two live passes, 2^d - 1 generic-call checks: depth 14
/// is the largest admitted. Codex R17 class rule (round 18): with a generic
/// nominal declared, the R14 mixed chain and the bare chain gather in
/// isolation, so both stay far below the limit at depth 64.
#[test]
fn r16_generic_call_budget_boundaries_of_the_mixed_and_bare_chains() {
    let check = |depth: usize, wrap: &str| {
        let source = format!("{ID}{}", nested_levels(depth, wrap));
        sm_front::type_check_program(&sm_front::parse_program(&source).expect("parse"))
            .map_err(|error| error.message)
    };
    for wrap in ["(Box { value: id(PREV) }).value", "id(PREV)"] {
        check(64, wrap).unwrap_or_else(|error| panic!("{wrap} at 64: {error}"));
    }
    let baseline = |depth: usize| {
        let mut expr = "0".to_string();
        for _ in 0..depth {
            expr = format!("id({expr})");
        }
        let source = format!(
            "{ID}fn main() {{\n    let x: i32 = {expr};\n    assert(x == 0);\n    return;\n}}\n"
        );
        sm_front::type_check_program(&sm_front::parse_program(&source).expect("parse"))
            .map_err(|error| error.message)
    };
    baseline(14).unwrap_or_else(|error| panic!("bare chain at 14: {error}"));
    assert_eq!(
        baseline(15),
        Err(CALL_LIMIT.to_string()),
        "bare chain at 15"
    );
}

// ---------------------------------------------------------------------------
// NRF-6B review round 18 (Codex R17 findings).
// ---------------------------------------------------------------------------

/// `decls` then a `main` whose `p` is moved; `RESET` reassigns it and
/// `REUSE` destructures it again inside `call`, whose value must be 7.
fn moved_then_call(decls: &str, call: &str) -> String {
    format!(
        "{decls}fn main() {{\n    let mut p: (i32, i32) = (1, 2);\n    let (old_a, old_b) = p;\n    let _ = old_a + old_b;\n    let z = 0;\n    let v = {};\n    assert(v == 7);\n    return;\n}}\n",
        call.replace("RESET", "loop { p = (3, 4); break 0; }")
            .replace("REUSE", "loop { let (a, b) = p; break a + b; }")
    )
}

/// Codex R17 MAJOR witness: `take`'s declared signature mentions no applied
/// nominal, but the program declares a generic record, so the call checks
/// its arguments in source evaluation order: reading `p` before the later
/// named argument restores it rejects, the reverse order runs.
#[test]
fn r18_inferred_applied_specialization_checks_in_source_order() {
    let decls = format!("{BOX}fn take<T>(reset: i32, v: T) -> T {{ return v; }}\n");
    reject(
        &moved_then_call(
            &decls,
            "take(v = Box { value: REUSE }, reset = RESET).value",
        ),
        "moved value",
    );
    run_program(&moved_then_call(
        &decls,
        "take(reset = RESET, v = Box { value: REUSE }).value",
    ));
}

const PLAIN_CALLS: &str = "fn take<T>(reset: i32, v: T) -> T { return v; }\nfn plain(reset: i32, v: i32) -> i32 { return v; }\nfn peek(z: i32, reset: i32, v: i32) -> i32 { return z + v; }\n";

/// Each call of `PLAIN_CALLS` reading `p` first, and restoring it first.
const PLAIN_CALL_ORDERS: [(&str, &str); 3] = [
    (
        "take(v = REUSE, reset = RESET)",
        "take(reset = RESET, v = REUSE)",
    ),
    (
        "plain(v = REUSE, reset = RESET)",
        "plain(reset = RESET, v = REUSE)",
    ),
    (
        "z.peek(v = REUSE, reset = RESET)",
        "z.peek(reset = RESET, v = REUSE)",
    ),
];

/// Codex R17 coordinator rule: in a program that declares a generic record or
/// enum, EVERY call -- pure-P6 generic, plain and UFCS -- checks its
/// arguments in source evaluation order.
#[test]
fn r18_every_call_checks_in_source_order_when_generic_nominals_are_declared() {
    for decl in [BOX, MAYBE] {
        let decls = format!("{decl}{PLAIN_CALLS}");
        for (read_first, reset_first) in PLAIN_CALL_ORDERS {
            reject(&moved_then_call(&decls, read_first), "moved value");
            run_program(&moved_then_call(&decls, reset_first));
        }
    }
}

/// The same calls in a program with NO generic nominal declaration keep the
/// baseline (f9db74b6) parameter-order checking in both orders (the
/// pre-existing defect stays recorded for the OWNER): the read-first order is
/// admitted and reads the old value (1 + 2) at run time.
#[test]
fn r18_programs_without_generic_nominals_keep_baseline_call_order() {
    for (read_first, reset_first) in PLAIN_CALL_ORDERS {
        run_program(&moved_then_call(PLAIN_CALLS, read_first).replace("v == 7", "v == 3"));
        run_program(&moved_then_call(PLAIN_CALLS, reset_first));
    }
}

/// Codex R17 rule: a pure-P6 generic call in a program that declares a
/// generic nominal gathers its constraints in isolation, so an argument that
/// consumes an available value is checked once; a later use still rejects.
#[test]
fn r18_pure_p6_call_consumes_an_available_value_once() {
    let program = |after: &str| {
        format!(
            "{BOX}{ID}fn main() {{\n    let p: (i32, i32) = (3, 4);\n    let v = id(loop {{ let (a, b) = p; break a + b; }});\n    {after}\n    assert(v == 7);\n    return;\n}}\n"
        )
    };
    run_program(&program(""));
    reject(
        &program("let (c, d) = p;\n    assert(c + d == 7);"),
        "moved value",
    );
}

/// Codex R17 MINOR: a typed tuple destructuring in a template follows the
/// plain binding's annotation rule: the template parameter inside an applied
/// nominal is admitted, a bare `T` stays rejected.
#[test]
fn r18_typed_tuple_destructuring_carries_the_template_parameter() {
    run_program(&format!(
        "{BOX}fn unbox<T>(x: Box(T)) -> T {{ let (b, n): (Box(T), i32) = (x, 0); let _ = n; return b.value; }}\nfn main() {{\n    assert(unbox(Box {{ value: 5 }}) == 5);\n    assert(unbox(Box {{ value: true }}));\n    return;\n}}\n"
    ));
    reject(
        &format!(
            "{BOX}fn first<T>(x: T) -> T {{ let (a, n): (T, i32) = (x, 0); let _ = n; return a; }}\nfn main() {{ assert(first(1) == 1); return; }}\n"
        ),
        "type variable 'T' is not admitted in the executable type-check path yet",
    );
}

// ---------------------------------------------------------------------------
// NRF-6B review round 19 (Codex R18 findings).
// ---------------------------------------------------------------------------

const BOX_U: &str = "record Box<U> { value: U, }\n";
const P6_U: &str = "type variable 'U' is not admitted in the executable type-check path yet";

/// Codex R18 MINOR M1: a typed `let-else` tuple and a nested typed tuple
/// binding (parsed as `LetElseTuple` without `else`) follow the plain
/// binding's annotation rule: the template parameter inside an applied
/// nominal is admitted, a bare `U` stays rejected. The existing pattern and
/// return checks are kept (a nested binding without `else` still checks an
/// implicit `return;`, so the probes return unit).
#[test]
fn r19_let_else_and_nested_typed_tuples_carry_the_template_parameter() {
    run_program(&format!(
        "{BOX_U}fn probe<U>(x: Box(U)) {{\n    let (T, b): (quad, Box(U)) = (T, x) else return;\n    let _ = b.value;\n    return;\n}}\nfn main() {{\n    probe(Box {{ value: 5 }});\n    probe(Box {{ value: true }});\n    return;\n}}\n"
    ));
    reject(
        "fn probe<U>(x: U) {\n    let (T, b): (quad, U) = (T, x) else return;\n    return;\n}\nfn main() { probe(1); return; }\n",
        P6_U,
    );
    reject(
        "fn nested<U>(x: U) {\n    let ((c, n), k): ((U, i32), i32) = ((x, 0), 1);\n    assert(n + k == 1);\n    return;\n}\nfn main() { nested(1); return; }\n",
        P6_U,
    );
}

/// The nested typed tuple binding of Codex R18 M1 is admitted by the type
/// checker in a template. It cannot run: the IR backend has not lowered a
/// nested tuple pattern since f9db74b6 (M9.4 Wave 1 deferral), and its
/// concrete twin rejects compilation with the same diagnostic.
#[test]
fn r19_nested_typed_tuple_in_a_template_checks_like_its_concrete_twin() {
    const NESTED_LOWERING: &str = "nested tuple lowering is not yet implemented in the IR backend";
    for source in [
        format!("{BOX_U}fn nested<U>(x: Box(U)) {{\n    let ((c, n), k): ((Box(U), i32), i32) = ((x, 0), 1);\n    assert(n + k == 1);\n    let _ = c.value;\n    return;\n}}\nfn main() {{\n    nested(Box {{ value: 5 }});\n    nested(Box {{ value: true }});\n    return;\n}}\n"),
        "fn nested(x: i32) {\n    let ((c, n), k): ((i32, i32), i32) = ((x, 0), 1);\n    assert(c + n + k == 6);\n    return;\n}\nfn main() { nested(5); return; }\n".to_string(),
    ] {
        let input = temp_source_file(SCOPE, "nested.sm", &source);
        ok(smc(
            Path::new(env!("CARGO_MANIFEST_DIR")),
            &["check", &input.cli_arg(), "--no-cache"],
        ));
        reject_compile(&source, NESTED_LOWERING);
    }
}

/// Codex R18 MINOR M2: a typed discard follows the plain binding's
/// annotation rule; its right-hand side keeps its single contextual check.
#[test]
fn r19_typed_discard_carries_the_template_parameter() {
    run_program(&format!(
        "{BOX_U}fn drop_box<U>(v: U, x: Box(U)) {{\n    let _: Box(U) = x;\n    let _: Box(U) = Box {{ value: v }};\n    return;\n}}\nfn main() {{\n    drop_box(5, Box {{ value: 6 }});\n    drop_box(true, Box {{ value: false }});\n    return;\n}}\n"
    ));
    reject(
        "fn drop_it<U>(x: U) {\n    let _: U = x;\n    return;\n}\nfn main() { drop_it(1); return; }\n",
        P6_U,
    );
}

/// The Codex R18 M3 witness: a wire schema and an unresolved application in
/// a function body that no schema tool checks. At f9db74b6 the type parser
/// rejected `Missing(i32)` (a parse error).
const UNDECLARED_APPLICATION: &str =
    "wire schema Doc version(1) { x: i32, } fn ignored() { let x: Missing(i32) = 0; return; }";

/// The api and wire generators and the versioning classifier on `source`
/// (version 1) and its version-2 twin.
fn wire_tools(source: &str) -> Vec<Result<(), String>> {
    vec![
        smc_cli::build_generated_api_contract(source)
            .map(|_| ())
            .map_err(|error| error.message),
        smc_cli::build_generated_wire_contract(source)
            .map(|_| ())
            .map_err(|error| error.message),
        smc_cli::classify_record_schema_compatibility(
            source,
            &source.replace("version(1)", "version(2)"),
            "Doc",
        )
        .map(|_| ())
        .map_err(|error| error.message),
    ]
}

/// Codex R18 MINOR M3 (b): declaration-only admission validates that every
/// written type application, in a function body annotation too, names a
/// declared generic record or enum, without checking any body.
#[test]
fn r19_schema_tools_reject_undeclared_applications_in_bodies() {
    let config = UNDECLARED_APPLICATION.replace("wire schema Doc version(1)", "config schema Doc");
    let non_generic = UNDECLARED_APPLICATION.replace(
        "fn ignored() { let x: Missing(i32) = 0;",
        "record R { v: i32, } fn ignored() { let x: R(i32) = R { v: 0 };",
    );
    for (outcome, diagnostic) in wire_tools(UNDECLARED_APPLICATION)
        .into_iter()
        .chain(contract_builders("config", &config))
        .map(|outcome| (outcome, "unknown generic type 'Missing'"))
        .chain(wire_tools(&non_generic).into_iter().map(|outcome| {
            (
                outcome,
                "type 'R' is not a generic record or enum and takes no type argument",
            )
        }))
    {
        let error = outcome.expect_err("an undeclared application was admitted");
        assert!(error.contains(diagnostic), "{error}");
    }
    // Control: an application naming a declared generic record is admitted,
    // and the body is still not checked (its value mismatches the annotation).
    let declared = UNDECLARED_APPLICATION.replace(
        "fn ignored() { let x: Missing(i32) = 0;",
        "record Box<T> { value: T, } fn ignored() { let x: Box(i32) = 0;",
    );
    for outcome in wire_tools(&declared).into_iter().chain(contract_builders(
        "config",
        &declared.replace("wire schema Doc version(1)", "config schema Doc"),
    )) {
        outcome.expect("a declared generic application was rejected");
    }
}

/// Codex R18 MINOR M3 (a): source-order call checking is keyed on generic
/// record or enum DECLARATIONS only. Applied syntax with no generic
/// declaration keeps the baseline parameter-order checking, so the call
/// below passes and the unresolved application is what rejects.
#[test]
fn r19_ordered_calls_are_keyed_on_generic_declarations_only() {
    let (read_first, _) = PLAIN_CALL_ORDERS[1];
    let source = moved_then_call(PLAIN_CALLS, read_first).replace(
        "    return;\n}\n",
        "    let q: Missing(i32) = 0;\n    return;\n}\n",
    );
    reject(&source, "unknown generic type 'Missing'");
}
/// Codex R19 MINOR: a typed let-else tuple checks its initializer against the
/// resolved annotation when it mentions an applied generic nominal, as plain
/// typed let, tuple and discard bindings do, so a payload-free constructor
/// takes its type argument from the annotation.
const MAYBE_U: &str = "enum Maybe<U> { Some(U), None, }\n";

#[test]
fn r20_typed_let_else_tuple_checks_its_initializer_against_the_annotation() {
    for init in ["Maybe::None", "Maybe::Some(x)"] {
        run_program(&format!(
            "{MAYBE_U}fn probe<U>(x: U) {{\n    let (T, m): (quad, Maybe(U)) = (T, {init}) else return;\n    let _ = m;\n    return;\n}}\nfn main() {{\n    probe(1);\n    return;\n}}\n"
        ));
    }
    // Control: an initializer that does not match the annotation is rejected.
    reject(
        &format!(
            "{MAYBE_U}fn probe<U>(x: U) {{\n    let (T, m): (quad, Maybe(U)) = (T, Maybe::Some(true)) else return;\n    let _ = m;\n    return;\n}}\nfn main() {{\n    probe(1);\n    return;\n}}\n"
        ),
        "type mismatch in enum constructor 'Maybe::Some' payload",
    );
}

/// Codex R20 MINOR (baseline precedence): a non-generic record literal checks
/// each field name and its initializer together, in source order, as
/// f9db74b6 does, so an earlier field's type error precedes a later unknown
/// field.
#[test]
fn r21_non_generic_record_literal_checks_fields_in_source_order() {
    let source = |fields: &str| {
        format!("record R {{ x: i32, }}\n\nfn main() {{\n    let _ = R {{ {fields} }};\n    return;\n}}\n")
    };
    reject(
        &source("x: true, extra: 1"),
        "type mismatch in record field 'R.x': I32 vs Bool",
    );
    // Control: an unknown field written first is still reported first.
    reject(
        &source("extra: 1, x: true"),
        "record literal 'R' has no field named 'extra'",
    );
}

/// Codex R20 MINOR: an `if` expression, a `match` expression and a block
/// check their value tails against an expected type that mentions an applied
/// generic nominal, so a payload-free constructor in a tail takes its type
/// argument from the annotation.
const MAYBE_T: &str = "enum Maybe<T> { Some(T), None, }\n";

#[test]
fn r21_branch_tails_take_an_applied_expected_type() {
    for body in [
        "let (T, m): (quad, Maybe(i32)) =\n        (T, if true { Maybe::None } else { Maybe::Some(1) }) else return;",
        "let m: Maybe(i32) = if true { Maybe::None } else { Maybe::Some(1) };",
        "let m: Maybe(i32) = { Maybe::None };",
        "let s: Maybe(i32) = Maybe::Some(1);\n    let m: Maybe(i32) = match s {\n        Maybe::None => { Maybe::None }\n        Maybe::Some(x) => { Maybe::Some(x) }\n    };",
    ] {
        run_program(&format!(
            "{MAYBE_T}\nfn main() {{\n    {body}\n    let _ = m;\n    return;\n}}\n"
        ));
    }
    // Control: a branch tail that does not match the annotation is rejected.
    reject(
        &format!(
            "{MAYBE_T}\nfn main() {{\n    let m: Maybe(i32) = if true {{ Maybe::None }} else {{ Maybe::Some(true) }};\n    let _ = m;\n    return;\n}}\n"
        ),
        "type mismatch in enum constructor 'Maybe::Some' payload",
    );
}
