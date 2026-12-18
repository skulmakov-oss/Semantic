mod support {
    pub mod cli_artifact_support;
}

use std::path::Path;
use std::process::{Command, Output};
use support::cli_artifact_support::{source_fixture, temp_semcode_artifact, temp_source_file};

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

fn run_verified_fixture(name: &str) {
    let source = source_fixture(format!("tests/fixtures/issue_2119_p6/{name}")).cli_arg();
    for opt in ["O0", "O1"] {
        let artifact = temp_semcode_artifact("issue-2119-p6", opt);
        let workdir = artifact.root_dir();
        std::fs::create_dir_all(workdir).expect("create working directory");
        let file = artifact.cli_arg();
        ok(smc(workdir, &["check", &source]));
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
        ok(smc(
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
        ));
    }
}

#[test]
fn one_algorithm_executes_with_multiple_concrete_types() {
    run_verified_fixture("instances.sm");
}

#[test]
fn collection_algorithms_compose_across_selected_module_imports() {
    run_verified_fixture("collection_consumer.sm");
}

fn reject_without_artifact(source: &str, diagnostic: &str) {
    let input = temp_source_file("issue-2119-p6", "rejected.sm", source);
    let source = input.cli_arg();
    for opt in ["O0", "O1"] {
        let artifact = temp_semcode_artifact("issue-2119-p6", opt);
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
        let message = String::from_utf8_lossy(&run.stderr).to_string()
            + &String::from_utf8_lossy(&run.stdout);
        assert!(message.contains(diagnostic), "{message}");
        assert!(!std::fs::read_dir(dir).unwrap().any(|entry| {
            entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("out.smc")
        }));
    }
}

#[test]
fn invalid_instantiations_and_missing_operations_fail_closed() {
    for (source, diagnostic) in [
        (
            "fn id<T>(x: T) -> T { return x; } fn main() { let _ = id(1.0); return; }",
            "invalid executable type argument for generic function 'id'",
        ),
        (
            "fn id<T>(x: T) -> T { return x; } fn main() { let m: Map(i32, i32) = map_empty(); let _ = id(m); return; }",
            "invalid executable type argument for generic function 'id'",
        ),
        (
            "fn eq<T>(a: T, b: T) -> bool { return a == b; } fn main() { return; }",
            "equality is allowed only when the value family already supports stable equality",
        ),
        (
            "fn less<T>(a: T, b: T) -> bool { return a < b; } fn main() { return; }",
            "relational",
        ),
        (
            // SEP-W3: a template body may use its type parameter as a Map key
            // (each instance is re-checked); a non-key argument still fails.
            "fn get<T>(key: T) -> i32 { let m: Map(T, i32) = map_empty(); return map_get(m, key, 0); } fn main() { let _ = get([1]); return; }",
            "in generic instance 'get<Sequence(",
        ),
        (
            "fn same<T>(a: T, b: T) -> T { return a; } fn main() { let _ = same(1, true); return; }",
            "conflicting generic constraints",
        ),
        (
            "trait Flag { fn check(self: Self) -> bool; } fn flag<T: Flag>(x: T) -> T { return x; } fn main() { let _ = flag(1); return; }",
            "does not implement trait 'Flag' required by 'flag'",
        ),
    ] {
        let input = temp_source_file("issue-2119-p6", "rejected-check.sm", source);
        let check = smc(Path::new(env!("CARGO_MANIFEST_DIR")), &["check", &input.cli_arg(), "--no-cache"]);
        assert!(!check.status.success(), "type checking unexpectedly succeeded");
        let message = String::from_utf8_lossy(&check.stderr).to_string()
            + &String::from_utf8_lossy(&check.stdout);
        assert!(message.contains(diagnostic), "{message}");
        reject_without_artifact(source, diagnostic);
    }
}

#[test]
fn reached_recursive_template_dependencies_fail_closed() {
    for templates in [
        "fn a<T>(x: T) -> i32 { return a(x); }",
        "fn a<T>(x: T) -> i32 { return b(x); } fn b<U>(x: U) -> i32 { return a(x); }",
        "fn a<T>(x: T) -> i32 { return a([x]); }",
    ] {
        reject_without_artifact(
            &format!("{templates} fn main() {{ let _ = a(1); return; }}"),
            "recursive executable generic expansion through 'a' is not supported",
        );
    }
}

fn nominal_instances(instances: usize, statements_per_instance: usize) -> String {
    use std::fmt::Write;
    let mut source = String::new();
    for i in 0..instances {
        writeln!(source, "record R{i} {{ value: i32, }}").unwrap();
    }
    source.push_str("fn id<T>(x: T) -> T {");
    for _ in 0..statements_per_instance {
        source.push_str("let _ = x;");
    }
    source.push_str("return x; } fn main() {");
    for i in 0..instances {
        writeln!(source, "let _ = id(R{i} {{ value: 0 }});").unwrap();
    }
    source.push_str("return; }");
    source
}

#[test]
fn specialization_caps_are_deterministic_and_fail_closed() {
    let ir = sm_ir::compile_program_to_ir(&nominal_instances(64, 0)).unwrap();
    let names: Vec<&str> = ir
        .iter()
        .filter(|function| function.name.starts_with("__generic::"))
        .map(|function| function.name.as_str())
        .collect();
    assert_eq!(names.len(), 64);
    assert_eq!(names[0], "__generic::id::record(R0)");
    assert_eq!(names[63], "__generic::id::record(R63)");
    reject_without_artifact(
        &nominal_instances(65, 0),
        "executable generic specialization limit of 64 instances exceeded",
    );
    reject_without_artifact(
        &nominal_instances(64, 1024),
        "executable generic specialization exceeds 65536 generated IR instructions",
    );

    let make_source = |value: String| {
        format!("fn id<T>(x: T) -> T {{ return x; }} fn main() {{ let _ = id({value}); return; }}")
    };
    let nested = |n| format!("{}1{}", "[".repeat(n), "]".repeat(n));
    sm_ir::compile_program_to_ir(&make_source(nested(7))).unwrap();
    reject_without_artifact(&make_source(nested(8)), "type depth exceeds 8");
    let nested_calls = format!("{}1{}", "id(".repeat(15), ")".repeat(15));
    reject_without_artifact(
        &make_source(nested_calls),
        "generic call analysis exceeds 16384 inference visits",
    );
    let wide_tuple = format!("({}1)", "1,".repeat(64));
    reject_without_artifact(&make_source(wide_tuple), "type size exceeds 64 nodes");

    let growth = "fn duplicate<T>(x: T) -> (T, T) { return (x, x); }";
    let mut source = format!("{growth} fn main() {{ let a0 = 1; ");
    for i in 1..9 {
        source.push_str(&format!("let a{i} = duplicate(a{});", i - 1));
    }
    source.push_str("return; }");
    reject_without_artifact(&source, "type size exceeds 64 nodes");
}
