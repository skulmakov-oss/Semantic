//! SEP-EVO-W1-D / GAP-06: everyday source ergonomics.
//!
//! - nominal equality-safe enum `==`/`!=` (see also tests/ssf09_d4_eq_raw.rs);
//! - S2043 amendment: a statically exhaustive, unguarded statement `match`
//!   without `_` whose every arm returns counts as returning; its implicit
//!   default stays a terminal trap; guarded, non-exhaustive and fallthrough
//!   matches are still rejected by check and compile alike;
//! - contextual `Option::None`, `[]`, `map_empty()` as the right operand of
//!   `==`/`!=` and as the `map_get`/`map_set` value argument;
//! - one trailing comma in parameter and argument lists.
//!
//! Every positive program runs check -> compile -> verify -> run at O0 and O1.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

static DIR_COUNTER: AtomicUsize = AtomicUsize::new(0);

fn mk_temp_dir(prefix: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "sm-w1-gap06-{}-{}-{}",
        prefix,
        std::process::id(),
        DIR_COUNTER.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("root")).expect("mkdir");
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

/// check -> compile -> verify -> run at O0 and O1; the program's asserts decide.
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
        let run = smc(
            &dir,
            &["run-smc", &artifact, "--profile", "pure", "--root", "root"],
        );
        assert!(run.status.success(), "{name} {opt}: run: {}", text(&run));
    }
}

/// check and compile both reject; the diagnostic mentions `fragment`.
fn rejects(name: &str, src: &str, fragment: &str) {
    let dir = mk_temp_dir(name);
    std::fs::write(dir.join("input.sm"), src).expect("write");
    let check = smc(&dir, &["check", "input.sm"]);
    assert!(!check.status.success(), "{name}: check must reject");
    assert!(text(&check).contains(fragment), "{name}: {}", text(&check));
    let compile = smc(&dir, &["compile", "input.sm", "-o", "bad.smc"]);
    assert!(!compile.status.success(), "{name}: compile must reject");
    assert!(
        text(&compile).contains(fragment),
        "{name}: {}",
        text(&compile)
    );
    assert!(!dir.join("bad.smc").exists(), "{name}");
}

/// Compiles, then the run traps (non-zero exit) at O0 and O1.
fn traps(name: &str, src: &str) {
    let dir = mk_temp_dir(name);
    std::fs::write(dir.join("input.sm"), src).expect("write");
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
        let run = smc(
            &dir,
            &["run-smc", &artifact, "--profile", "pure", "--root", "root"],
        );
        assert!(
            !run.status.success(),
            "{name} {opt}: must trap: {}",
            text(&run)
        );
    }
}

const COLOR: &str = "enum Color {\n    Red,\n    Green,\n    Rgb(i32, i32, i32),\n}\n";

#[test]
fn enum_equality_compares_variant_and_payload() {
    runs(
        "enum_eq",
        &format!(
            "{COLOR}fn main() {{\n    let a: Color = Color::Rgb(1, 2, 3);\n    let b: Color = Color::Rgb(1, 2, 3);\n    let c: Color = Color::Rgb(1, 2, 4);\n    assert(a == b);\n    assert(a != c);\n    assert(a != Color::Red);\n    assert(Color::Red == Color::Red);\n    assert(Color::Red != Color::Green);\n    let xs: Sequence(Color) = [Color::Red, Color::Green];\n    assert(contains(xs, Color::Green));\n    return;\n}}\n"
        ),
    );
}

const EXHAUSTIVE_OPTION: &str = "fn describe(o: Option(i32)) -> i32 {
    match o {
        Option::Some(v) => { return v; }
        Option::None => { return 0; }
    }
}

fn main() {
    assert(describe(Option::Some(7)) == 7);
    assert(describe(Option::None) == 0);
    return;
}
";

#[test]
fn exhaustive_unguarded_all_returning_matches_count_as_returning() {
    runs("s2043_option", EXHAUSTIVE_OPTION);
    runs(
        "s2043_enum",
        &format!(
            "{COLOR}fn code(c: Color) -> i32 {{\n    match c {{\n        Color::Red => {{ return 1; }}\n        Color::Green => {{ return 2; }}\n        Color::Rgb(r, g, b) => {{ return r + g + b; }}\n    }}\n}}\nfn main() {{\n    assert(code(Color::Red) == 1);\n    assert(code(Color::Rgb(1, 2, 3)) == 6);\n    return;\n}}\n"
        ),
    );
    runs(
        "s2043_result_nested_if",
        "fn pick(r: Result(i32, i32), flip: bool) -> i32 {\n    if flip {\n        match r {\n            Result::Ok(v) => { return v; }\n            Result::Err(e) => { return 0 - e; }\n        }\n    } else {\n        return 100;\n    }\n}\nfn main() {\n    assert(pick(Result::Ok(5), true) == 5);\n    assert(pick(Result::Err(5), true) == 0 - 5);\n    assert(pick(Result::Ok(5), false) == 100);\n    return;\n}\n",
    );
}

#[test]
fn guarded_nonexhaustive_and_fallthrough_matches_are_still_rejected() {
    rejects(
        "s2043_guarded",
        "fn f(o: Option(i32)) -> i32 {\n    match o {\n        Option::Some(v) if v > 0 => { return v; }\n        Option::Some(v) => { return 0 - v; }\n        Option::None => { return 0; }\n    }\n}\nfn main() {\n    assert(f(Option::Some(1)) == 1);\n    return;\n}\n",
        "may exit without returning",
    );
    rejects(
        "s2043_fallthrough",
        "fn f(o: Option(i32)) -> i32 {\n    match o {\n        Option::Some(v) => { return v; }\n        Option::None => { let z: i32 = 0; let _ = z; }\n    }\n}\nfn main() {\n    assert(f(Option::Some(1)) == 1);\n    return;\n}\n",
        "may exit without returning",
    );
    rejects(
        "s2043_nonexhaustive",
        &format!(
            "{COLOR}fn code(c: Color) -> i32 {{\n    match c {{\n        Color::Red => {{ return 1; }}\n        Color::Green => {{ return 2; }}\n    }}\n}}\nfn main() {{\n    assert(code(Color::Red) == 1);\n    return;\n}}\n"
        ),
        "non-exhaustive match",
    );
}

#[test]
fn unit_functions_keep_the_trap_then_join_shape() {
    // A unit function with the same match shape is not affected by the
    // amendment and keeps running exactly as before.
    runs(
        "s2043_unit",
        "fn note(o: Option(i32)) {\n    match o {\n        Option::Some(v) => { assert(v > 0); return; }\n        Option::None => { return; }\n    }\n}\nfn main() {\n    note(Option::Some(1));\n    note(Option::None);\n    return;\n}\n",
    );
}

#[test]
fn contextual_none_and_empty_operands() {
    runs(
        "contextual",
        "fn main() {\n    let o: Option(i32) = Option::Some(3);\n    let n: Option(i32) = Option::None;\n    assert(o != Option::None);\n    assert(n == Option::None);\n    let xs: Sequence(i32) = [];\n    assert(xs == []);\n    let ys: Sequence(i32) = [1];\n    assert(ys != []);\n    let m: Map(i32, Sequence(i32)) = map_empty();\n    let m2: Map(i32, Sequence(i32)) = map_set(m, 1, []);\n    assert(len(map_get(m2, 2, [])) == 0);\n    assert(map_get(m2, 1, [9]) == []);\n    return;\n}\n",
    );
    // The contextual operand must be on the right: the left operand is
    // evaluated first and supplies the type.
    let dir = mk_temp_dir("contextual_left");
    std::fs::write(
        dir.join("input.sm"),
        "fn main() {\n    let o: Option(i32) = Option::None;\n    assert(Option::None == o);\n    return;\n}\n",
    )
    .expect("write");
    let check = smc(&dir, &["check", "input.sm"]);
    assert!(!check.status.success(), "{}", text(&check));
}

#[test]
fn trailing_commas_in_parameter_and_argument_lists() {
    runs(
        "trailing_commas",
        "fn add(\n    a: i32,\n    b: i32,\n) -> i32 {\n    return a + b;\n}\nfn main() {\n    assert(add(\n        1,\n        2,\n    ) == 3);\n    return;\n}\n",
    );
    rejects(
        "double_trailing_comma",
        "fn add(a: i32, b: i32,,) -> i32 {\n    return a + b;\n}\nfn main() {\n    return;\n}\n",
        "E0",
    );
}

#[test]
fn exhaustive_match_trap_default_is_never_reached_but_stays_terminal() {
    // The implicit default only runs for an impossible value; the program
    // proves both arms run and that an ordinary assert failure still traps.
    runs("terminal_default", EXHAUSTIVE_OPTION);
    traps(
        "assert_still_traps",
        "fn describe(o: Option(i32)) -> i32 {\n    match o {\n        Option::Some(v) => { return v; }\n        Option::None => { return 0; }\n    }\n}\nfn main() {\n    assert(describe(Option::None) == 1);\n    return;\n}\n",
    );
}
