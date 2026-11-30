//! #2120: `smc compile` must not emit artifacts that `smc verify` rejects for
//! exceeding the verified-local register budget, and literal-only aggregate
//! lowering must reuse registers once the aggregate has been formed.
//!
//! Covers: the minimized reproducer, the original SEC-02Q QG04/QG12 programs,
//! the last legal / first illegal register under the real allocation, high live
//! pressure versus sequential temporary pressure, nested records/sequences
//! (O0 and O1), calls/effects inside aggregate operands, and the absence of any
//! artifact when compilation fails closed.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const VERIFIED_LOCAL_REGISTER_BUDGET: usize = 4096;

fn repo_path(rel: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(rel)
}

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Scratch {
        let dir =
            std::env::temp_dir().join(format!("sm-issue-2120-{}-{}", name, std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("root")).expect("create scratch");
        Scratch(dir)
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.0.join(rel)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn smc(cwd: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_smc"))
        .current_dir(cwd)
        .args(args)
        .output()
        .expect("run smc")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).replace("\r\n", "\n")
}

fn assert_ok(out: &Output, what: &str) {
    assert!(
        out.status.success(),
        "{what} failed:\nstdout: {}\nstderr: {}",
        text(&out.stdout),
        text(&out.stderr)
    );
}

/// check -> compile -> verify -> run (cli-read-only), returning run stdout.
fn build_verify_run(scratch: &Scratch, src: &str, opt: &str, label: &str) -> String {
    build_verify_run_with(scratch, src, opt, label, &[])
}

/// As `build_verify_run`, with extra `smc run` flags (envelope and quotas).
fn build_verify_run_with(
    scratch: &Scratch,
    src: &str,
    opt: &str,
    label: &str,
    run_flags: &[&str],
) -> String {
    std::fs::write(scratch.path("input.sm"), src).expect("write source");
    let dir = &scratch.0;
    assert_ok(&smc(dir, &["check", "input.sm"]), "check");
    assert_ok(
        &smc(
            dir,
            &["compile", "input.sm", "-o", "out.smc", "--opt-level", opt],
        ),
        "compile",
    );
    assert_ok(&smc(dir, &["verify", "out.smc"]), "verify");
    let mut args = vec![
        "run",
        "input.sm",
        "--profile",
        "cli-read-only",
        "--root",
        "root",
    ];
    args.extend_from_slice(run_flags);
    args.extend_from_slice(&["--", label]);
    let run = smc(dir, &args);
    assert_ok(&run, "run");
    text(&run.stdout)
}

/// The compile must fail closed: non-zero exit, actionable message, and no
/// artifact or provenance companion left behind.
fn assert_compile_fails_closed(scratch: &Scratch, src: &str) -> String {
    std::fs::write(scratch.path("input.sm"), src).expect("write source");
    let dir = &scratch.0;
    assert_ok(&smc(dir, &["check", "input.sm"]), "check");
    let out = smc(dir, &["compile", "input.sm", "-o", "out.smc"]);
    let stderr = text(&out.stderr) + &text(&out.stdout);
    assert!(
        !out.status.success(),
        "compile unexpectedly succeeded: {stderr}"
    );
    assert!(
        stderr.contains(&format!(
            "exceeds the verified-local register budget of {VERIFIED_LOCAL_REGISTER_BUDGET} registers"
        )),
        "missing budget diagnostic: {stderr}"
    );
    assert!(stderr.contains("no artifact was written"), "{stderr}");
    let leftovers: Vec<_> = std::fs::read_dir(dir)
        .expect("read scratch")
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("out.smc"))
        .collect();
    assert!(
        leftovers.is_empty(),
        "artifact files left behind: {leftovers:?}"
    );
    stderr
}

fn literal_records(n: usize) -> String {
    let items: Vec<String> = (0..n)
        .map(|i| format!("R {{ a: {}, b: {}, c: {}, d: {} }}", i, i + 1, i + 2, i + 3))
        .collect();
    format!(
        "record R {{\n    a: i32,\n    b: i32,\n    c: i32,\n    d: i32,\n}}\n\n\
         fn data() -> Sequence(R) {{\n    let xs: Sequence(R) = [{}];\n    return xs;\n}}\n\n\
         fn main() {{\n    let label: text = args_read(0u32);\n    let xs: Sequence(R) = data();\n    \
         let last: R = xs[{}];\n    stdout_write(label + \" \" + to_text(len(xs)) + \" \" + to_text(last.d));\n    return;\n}}\n",
        items.join(", "),
        n - 1
    )
}

fn parameter_items(k: usize) -> String {
    format!(
        "fn data(x: i32) -> Sequence(i32) {{\n    let xs: Sequence(i32) = [{}];\n    return xs;\n}}\n\n\
         fn main() {{\n    let label: text = args_read(0u32);\n    let xs: Sequence(i32) = data(7);\n    \
         stdout_write(label + \" \" + to_text(len(xs)) + \" \" + to_text(xs[{}]));\n    return;\n}}\n",
        vec!["x"; k].join(", "),
        k - 1
    )
}

/// Minimized reproducer: 819 four-field records referenced r4096 before #2120
/// (818 was the last count that verified).
#[test]
fn minimized_literal_aggregate_reproducer_now_compiles_verifies_and_runs() {
    let scratch = Scratch::new("min819");
    let out = build_verify_run(&scratch, &literal_records(819), "O0", "m");
    assert_eq!(out, "m 819 821");
}

/// High live pressure: 5000 items are simultaneously live until the sequence
/// is formed, so the function genuinely needs more than 4096 registers. The
/// compile fails closed instead of emitting an unverifiable artifact.
#[test]
fn high_live_pressure_fails_closed_without_an_artifact() {
    let scratch = Scratch::new("live5000");
    let msg = assert_compile_fails_closed(&scratch, &literal_records(5000));
    assert!(msg.contains("function 'data'"), "{msg}");
}

/// Last legal / first illegal register under the real allocation: K items
/// that read a parameter are not literal-only, so every item result is live
/// and allocated in order. K = 4093 tops out at r4095; K = 4094 needs r4096.
#[test]
fn non_literal_aggregate_last_legal_and_first_illegal_register() {
    let legal = Scratch::new("k4093");
    assert_eq!(
        build_verify_run(&legal, &parameter_items(4093), "O0", "k"),
        "k 4093 7"
    );
    let illegal = Scratch::new("k4094");
    let msg = assert_compile_fails_closed(&illegal, &parameter_items(4094));
    assert!(msg.contains("r4096"), "{msg}");
}

/// Sequential temporary pressure: one live local, but statement temporaries
/// are not reused (only literal-only aggregate operands are). The function
/// still fails closed rather than emitting an artifact the verifier rejects.
#[test]
fn sequential_temporary_pressure_fails_closed_without_an_artifact() {
    let mut body = String::from("    let mut acc: i32 = 0;\n");
    for i in 0..2000 {
        body.push_str(&format!("    acc = acc + {i};\n"));
    }
    let src = format!(
        "fn work() -> i32 {{\n{body}    return acc;\n}}\n\n\
         fn main() {{\n    let label: text = args_read(0u32);\n    stdout_write(label + to_text(work()));\n    return;\n}}\n"
    );
    let scratch = Scratch::new("sequential");
    let msg = assert_compile_fails_closed(&scratch, &src);
    assert!(msg.contains("function 'work'"), "{msg}");
}

/// Nested records and sequences: 400 outer records, each holding a sequence
/// of two inner records with three-item sequences. Without reclamation this
/// needed far more than 4096 registers. Checked at O0 and O1.
#[test]
fn nested_literal_records_and_sequences_compile_verify_and_run_at_o0_and_o1() {
    let outers: Vec<String> = (0..400)
        .map(|i| {
            format!(
                "Outer {{ name: \"o\", flag: S, inner: [Inner {{ k: {i}, tags: [1, 2, 3] }}, Inner {{ k: {}, tags: [4, 5, {}] }}] }}",
                i + 1,
                i + 6
            )
        })
        .collect();
    let src = format!(
        "record Inner {{\n    k: i32,\n    tags: Sequence(i32),\n}}\n\n\
         record Outer {{\n    name: text,\n    flag: quad,\n    inner: Sequence(Inner),\n}}\n\n\
         fn data() -> Sequence(Outer) {{\n    let xs: Sequence(Outer) = [{}];\n    return xs;\n}}\n\n\
         fn main() {{\n    let label: text = args_read(0u32);\n    let xs: Sequence(Outer) = data();\n    \
         let last: Outer = xs[399];\n    let inner: Inner = last.inner[1];\n    \
         stdout_write(label + \" \" + last.name + \" \" + to_text(last.flag) + \" \" + to_text(inner.k) + \" \" + to_text(inner.tags[2]));\n    return;\n}}\n",
        outers.join(", ")
    );
    for opt in ["O0", "O1"] {
        let scratch = Scratch::new(&format!("nested-{opt}"));
        assert_eq!(build_verify_run(&scratch, &src, opt, "n"), "n o S 400 405");
    }
}

/// Calls and effects inside aggregate operands keep their order and values;
/// such aggregates are not literal-only and keep the pre-#2120 lowering, while
/// a literal-only record next to them is still reclaimed.
#[test]
fn calls_and_effects_inside_aggregate_operands_keep_order() {
    let src = "record P {\n    a: i32,\n    b: i32,\n}\n\n\
        fn note(i: i32) -> i32 {\n    stdout_write(to_text(i) + \";\");\n    return i * 10;\n}\n\n\
        fn main() {\n    let label: text = args_read(0u32);\n    stdout_write(label + \"|\");\n    \
        let xs: Sequence(i32) = [note(1), 2, note(3)];\n    let p: P = P { a: note(4), b: 5 };\n    \
        let q: P = P { a: 6, b: 7 };\n    \
        stdout_write(\"|\" + to_text(xs[0]) + \",\" + to_text(xs[1]) + \",\" + to_text(xs[2]) + \",\" + to_text(p.a) + \",\" + to_text(p.b) + \",\" + to_text(q.a + q.b));\n    return;\n}\n";
    let scratch = Scratch::new("effects");
    assert_eq!(
        build_verify_run(&scratch, src, "O0", "e"),
        "e|1;3;4;|10,2,30,40,5,13"
    );
}

/// The original SEC-02Q programs (unchunked, as generated) now compile,
/// verify and run, and print exactly what the same frozen solver printed for
/// the same graphs through an independent chunked route.
#[test]
fn original_sec02q_qg04_and_qg12_programs_compile_verify_and_run() {
    for (name, label) in [("qg04", "Q04"), ("qg12", "Q12")] {
        let src = std::fs::read_to_string(repo_path(&format!(
            "tests/fixtures/issue_2120/sec02q_{name}.sm"
        )))
        .expect("read fixture");
        let expected = std::fs::read_to_string(repo_path(&format!(
            "tests/fixtures/issue_2120/sec02q_{name}.expected.txt"
        )))
        .expect("read expected");
        let scratch = Scratch::new(name);
        let run_flags = [
            "--envelope",
            "trusted-compiler",
            "--max-steps",
            "20000000",
            "--max-calls",
            "1000000",
        ];
        assert_eq!(
            build_verify_run_with(&scratch, &src, "O0", label, &run_flags),
            expected.trim_end()
        );
    }
}
