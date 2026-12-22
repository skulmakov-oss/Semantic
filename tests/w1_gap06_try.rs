//! SEP-EVO-W1-D / HOLD-1: bounded Option/Result '?' propagation.
//!
//! `let [mut] v [: T] = e?;` as a direct statement of a statement block in a
//! function returning Option(_) or Result(_, E); desugared by the parser onto
//! an exhaustive match whose failure arm returns None / Err(e). No new AST
//! node, IR instruction or opcode.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

static DIR_COUNTER: AtomicUsize = AtomicUsize::new(0);

fn mk_temp_dir(prefix: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "sm-w1-try-{}-{}-{}",
        prefix,
        std::process::id(),
        DIR_COUNTER.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir");
    dir
}

fn smc(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_smc"))
        .current_dir(dir)
        .args(args)
        .output()
        .expect("run smc")
}

fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
    .replace("\r\n", "\n")
}

fn runs(name: &str, src: &str) {
    let dir = mk_temp_dir(name);
    std::fs::write(dir.join("input.sm"), src).expect("write");
    let check = smc(&dir, &["check", "input.sm"]);
    assert!(check.status.success(), "{name}: check: {}", text(&check));
    for opt in ["O0", "O1"] {
        let artifact = format!("out_{opt}.smc");
        let compile = smc(
            &dir,
            &["compile", "input.sm", "-o", &artifact, "--opt-level", opt],
        );
        assert!(
            compile.status.success(),
            "{name} {opt}: compile: {}",
            text(&compile)
        );
        let verify = smc(&dir, &["verify", &artifact]);
        assert!(
            verify.status.success(),
            "{name} {opt}: verify: {}",
            text(&verify)
        );
        let run = smc(&dir, &["run-smc", &artifact]);
        assert!(run.status.success(), "{name} {opt}: run: {}", text(&run));
    }
}

fn rejects(name: &str, src: &str, fragment: &str) {
    let dir = mk_temp_dir(name);
    std::fs::write(dir.join("input.sm"), src).expect("write");
    for cmd in [
        vec!["check", "input.sm"],
        vec!["compile", "input.sm", "-o", "bad.smc"],
    ] {
        let out = smc(&dir, &cmd);
        assert!(!out.status.success(), "{name} {}: must reject", cmd[0]);
        assert!(
            text(&out).contains(fragment),
            "{name} {}: {}",
            cmd[0],
            text(&out)
        );
    }
    assert!(!dir.join("bad.smc").exists(), "{name}");
}

#[test]
fn option_propagation_returns_none_early_and_binds_the_payload() {
    runs(
        "option",
        "fn half(x: i32) -> Option(i32) {\n    if x % 2 == 0 {\n        return Option::Some(x / 2);\n    }\n    return Option::None;\n}\nfn quarter(x: i32) -> Option(i32) {\n    let h = half(x)?;\n    let q: i32 = half(h)?;\n    return Option::Some(q);\n}\nfn is_some_eq(o: Option(i32), want: i32) -> bool {\n    match o {\n        Option::Some(v) => { return v == want; }\n        Option::None => { return false; }\n    }\n}\nfn is_none(o: Option(i32)) -> bool {\n    match o {\n        Option::Some(v) => { return false; }\n        Option::None => { return true; }\n    }\n}\nfn main() {\n    assert(is_some_eq(quarter(8), 2));\n    assert(is_none(quarter(6)));\n    assert(is_none(quarter(7)));\n    return;\n}\n",
    );
}

#[test]
fn result_propagation_returns_the_same_error() {
    runs(
        "result",
        "fn check_pos(x: i32) -> Result(i32, text) {\n    if x > 0 {\n        return Result::Ok(x);\n    }\n    return Result::Err(\"not positive\");\n}\nfn sum2(a: i32, b: i32) -> Result(i32, text) {\n    let x = check_pos(a)?;\n    let mut y = check_pos(b)?;\n    y = y + x;\n    return Result::Ok(y);\n}\nfn err_is(r: Result(i32, text), want: text) -> bool {\n    match r {\n        Result::Ok(v) => { return false; }\n        Result::Err(e) => { return e == want; }\n    }\n}\nfn ok_is(r: Result(i32, text), want: i32) -> bool {\n    match r {\n        Result::Ok(v) => { return v == want; }\n        Result::Err(e) => { return false; }\n    }\n}\nfn main() {\n    assert(ok_is(sum2(2, 3), 5));\n    assert(err_is(sum2(0 - 1, 3), \"not positive\"));\n    assert(err_is(sum2(1, 0), \"not positive\"));\n    return;\n}\n",
    );
}

#[test]
fn propagation_inside_a_nested_statement_block_keeps_fallthrough() {
    // The continuation is the rest of the 'if' block only; after it the
    // function continues normally.
    runs(
        "nested",
        "fn pick(o: Option(i32), use_it: bool) -> Option(i32) {\n    let mut total: i32 = 1;\n    if use_it {\n        let v = o?;\n        total = total + v;\n    }\n    return Option::Some(total);\n}\nfn some_is(o: Option(i32), want: i32) -> bool {\n    match o {\n        Option::Some(v) => { return v == want; }\n        Option::None => { return false; }\n    }\n}\nfn main() {\n    assert(some_is(pick(Option::Some(4), true), 5));\n    assert(some_is(pick(Option::None, false), 1));\n    assert(!some_is(pick(Option::None, true), 1));\n    return;\n}\n",
    );
}

#[test]
fn out_of_bounds_uses_are_rejected() {
    rejects(
        "unit_fn",
        "fn f(o: Option(i32)) {\n    let v = o?;\n    return;\n}\nfn main() {\n    return;\n}\n",
        "requires the enclosing function to return Option(T) or Result(T, E)",
    );
    rejects(
        "value_block",
        "fn f(o: Option(i32)) -> Option(i32) {\n    let x: i32 = {\n        let v = o?;\n        v\n    };\n    return Option::Some(x);\n}\nfn main() {\n    return;\n}\n",
        "admitted only as the whole initializer",
    );
    rejects(
        "expression_position",
        "fn f(o: Option(i32)) -> Option(i32) {\n    let x: i32 = 1 + o?;\n    return Option::Some(x);\n}\nfn main() {\n    return;\n}\n",
        "it never applies to an operator expression",
    );
    // Family mismatch: a Result operand in an Option function.
    let dir = mk_temp_dir("family");
    std::fs::write(
        dir.join("input.sm"),
        "fn f(r: Result(i32, text)) -> Option(i32) {\n    let v = r?;\n    return Option::Some(v);\n}\nfn main() {\n    return;\n}\n",
    )
    .expect("write");
    assert!(!smc(&dir, &["check", "input.sm"]).status.success());
    // Error-type mismatch: E must be identical.
    let dir = mk_temp_dir("err_type");
    std::fs::write(
        dir.join("input.sm"),
        "fn f(r: Result(i32, i32)) -> Result(i32, text) {\n    let v = r?;\n    return Result::Ok(v);\n}\nfn main() {\n    return;\n}\n",
    )
    .expect("write");
    assert!(!smc(&dir, &["check", "input.sm"]).status.success());
}
