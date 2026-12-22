//! SEP-EVO-W1-A / GAP-01: a closure literal that *calls* an enclosing closure
//! binding (higher-order composition) must lower exactly as the type checker
//! admits it. Before the fix, `smc check` accepted the original A01
//! program while `smc compile` failed with "unknown function 'f'".
//!
//! Covers: the original A01 reproducer (O0 and O1), deterministic emission,
//! nested capture chains, mixed explicit/implicit captures, a record-held
//! closure, unchanged top-level function calls inside closures, and
//! check/compile agreement on the rejection of invalid callees, arity and
//! argument types. No new opcode: the fix reuses MakeClosure/ClosureCall.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Scratch {
        let dir = std::env::temp_dir().join(format!("sm-w1-gap01-{}-{}", name, std::process::id()));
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

/// check -> compile -> verify -> run-smc (pure profile); returns the artifact bytes.
fn check_compile_verify_run(scratch: &Scratch, src: &str, opt: &str) -> Vec<u8> {
    std::fs::write(scratch.path("input.sm"), src).expect("write source");
    let dir = &scratch.0;
    assert_ok(&smc(dir, &["check", "input.sm"]), "check");
    let out_name = format!("out_{opt}.smc");
    assert_ok(
        &smc(
            dir,
            &["compile", "input.sm", "-o", &out_name, "--opt-level", opt],
        ),
        "compile",
    );
    assert_ok(&smc(dir, &["verify", &out_name]), "verify");
    let hash = smc(dir, &["artifact", "hash", &out_name]);
    assert_ok(&hash, "hash");
    let hash = text(&hash.stdout);
    let run = smc(
        dir,
        &[
            "run-smc",
            &out_name,
            "--expect-sha256",
            hash.trim(),
            "--profile",
            "pure",
            "--root",
            "root",
        ],
    );
    assert_ok(&run, "run");
    std::fs::read(scratch.path(&out_name)).expect("read artifact")
}

/// Both phases must reject the program (check == compile), and compile must
/// leave no artifact behind.
fn assert_check_and_compile_reject(scratch: &Scratch, src: &str, fragment: &str) {
    std::fs::write(scratch.path("input.sm"), src).expect("write source");
    let dir = &scratch.0;
    let check = smc(dir, &["check", "input.sm"]);
    assert!(
        !check.status.success(),
        "check must reject:\nstdout: {}\nstderr: {}",
        text(&check.stdout),
        text(&check.stderr)
    );
    let check_text = format!("{}{}", text(&check.stdout), text(&check.stderr));
    assert!(
        check_text.contains(fragment),
        "check diagnostic must mention {fragment:?}: {check_text}"
    );
    let compile = smc(dir, &["compile", "input.sm", "-o", "bad.smc"]);
    assert!(
        !compile.status.success(),
        "compile must reject what check rejects:\nstdout: {}\nstderr: {}",
        text(&compile.stdout),
        text(&compile.stderr)
    );
    assert!(
        !scratch.path("bad.smc").exists(),
        "a rejected compile must not publish an artifact"
    );
}

const A01_ORIGINAL: &str =
    "fn compose(f: Closure(i32 -> i32), g: Closure(i32 -> i32)) -> Closure(i32 -> i32) {
    let h: Closure(i32 -> i32) = (x => f(g(x)));
    return h;
}

fn main() {
    let inc: Closure(i32 -> i32) = (x => x + 1);
    let dbl: Closure(i32 -> i32) = (x => x * 2);
    let c: Closure(i32 -> i32) = compose(inc, dbl);
    assert(c(5) == 11);
    return;
}
";

#[test]
fn a01_original_compose_checks_compiles_verifies_and_runs_at_o0_and_o1() {
    let scratch = Scratch::new("a01");
    check_compile_verify_run(&scratch, A01_ORIGINAL, "O0");
    check_compile_verify_run(&scratch, A01_ORIGINAL, "O1");
}

#[test]
fn a01_emission_is_deterministic_per_opt_level() {
    for opt in ["O0", "O1"] {
        let first =
            check_compile_verify_run(&Scratch::new(&format!("det1-{opt}")), A01_ORIGINAL, opt);
        let second =
            check_compile_verify_run(&Scratch::new(&format!("det2-{opt}")), A01_ORIGINAL, opt);
        assert_eq!(
            first, second,
            "{opt}: recompiling must emit identical bytes"
        );
    }
}

#[test]
fn nested_capture_chain_and_reversed_composition_agree_at_o0_and_o1() {
    let src = "fn compose(f: Closure(i32 -> i32), g: Closure(i32 -> i32)) -> Closure(i32 -> i32) {
    let h: Closure(i32 -> i32) = (x => f(g(x)));
    return h;
}

fn main() {
    let n: i32 = 3;
    let add_n: Closure(i32 -> i32) = (x => x + n);
    let twice: Closure(i32 -> i32) = (x => add_n(add_n(x)));
    assert(twice(1) == 7);
    let dbl: Closure(i32 -> i32) = (x => x * 2);
    let a: Closure(i32 -> i32) = compose(twice, dbl);
    let b: Closure(i32 -> i32) = compose(dbl, twice);
    assert(a(5) == 16);
    assert(b(5) == 22);
    let c: Closure(i32 -> i32) = compose(a, b);
    assert(c(1) == 34);
    return;
}
";
    let scratch = Scratch::new("nested");
    check_compile_verify_run(&scratch, src, "O0");
    check_compile_verify_run(&scratch, src, "O1");
}

#[test]
fn explicit_value_capture_and_implicit_callee_capture_combine() {
    let src = "fn main() {
    let k: i32 = 10;
    let f: Closure(i32 -> i32) = (x => x * 2);
    let h: Closure(i32 -> i32) = (x => f(x) + k);
    assert(h(4) == 18);
    let cond: Closure(i32 -> i32) = (x => if x > 0 { f(x) } else { k });
    assert(cond(3) == 6);
    assert(cond(0 - 1) == 10);
    return;
}
";
    let scratch = Scratch::new("mixed");
    check_compile_verify_run(&scratch, src, "O0");
    check_compile_verify_run(&scratch, src, "O1");
}

#[test]
fn record_held_closure_composes_through_a_local_binding() {
    let src = "record Holder {
    f: Closure(i32 -> i32),
}

fn main() {
    let h: Holder = Holder { f: (x => x + 1) };
    let g: Closure(i32 -> i32) = h.f;
    let w: Closure(i32 -> i32) = (x => g(g(x)) * 3);
    assert(w(1) == 9);
    return;
}
";
    let scratch = Scratch::new("record");
    check_compile_verify_run(&scratch, src, "O0");
    check_compile_verify_run(&scratch, src, "O1");
}

#[test]
fn top_level_function_calls_inside_closures_are_unchanged() {
    let src = "fn inc1(x: i32) -> i32 {
    return x + 1;
}

fn main() {
    let h: Closure(i32 -> i32) = (x => inc1(x) * 2);
    assert(h(4) == 10);
    return;
}
";
    let scratch = Scratch::new("toplevel");
    check_compile_verify_run(&scratch, src, "O0");
    check_compile_verify_run(&scratch, src, "O1");
}

#[test]
fn calling_a_captured_non_closure_value_is_rejected_by_check_and_compile() {
    let src = "fn main() {
    let f: i32 = 3;
    let h: Closure(i32 -> i32) = (x => f(x));
    assert(h(1) == 1);
    return;
}
";
    assert_check_and_compile_reject(&Scratch::new("noncallable"), src, "f");
}

#[test]
fn captured_closure_arity_mismatch_is_rejected_by_check_and_compile() {
    let src = "fn main() {
    let f: Closure(i32 -> i32) = (x => x + 1);
    let h: Closure(i32 -> i32) = (x => f(x, 1));
    assert(h(1) == 2);
    return;
}
";
    assert_check_and_compile_reject(&Scratch::new("arity"), src, "f");
}

#[test]
fn captured_closure_argument_type_mismatch_is_rejected_by_check_and_compile() {
    let src = "fn main() {
    let f: Closure(i32 -> i32) = (x => x + 1);
    let h: Closure(i32 -> i32) = (x => f(true));
    assert(h(1) == 2);
    return;
}
";
    assert_check_and_compile_reject(&Scratch::new("argtype"), src, "E0201");
}
