//! A pattern that binds the scrutinee's own name must record its capture on
//! the scrutinee, not on the binding it introduces.
//!
//! Recording it on the new binding was wrong twice: the arm could not use its
//! own fresh name, and the outer value stayed readable after a partial move.

use std::path::PathBuf;
use std::process::Command;

fn smc(args: &[&str]) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_smc"))
        .args(args)
        .output()
        .expect("run smc");
    (
        out.status.success(),
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
    )
}

fn write_source(name: &str, src: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "pattern_capture_shadowing_{}_{name}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("mkdir");
    let path = dir.join("main.sm");
    std::fs::write(&path, src).expect("write source");
    path
}

fn assert_runs(name: &str, src: &str, expected: &[&str]) {
    let path = write_source(name, src);
    for level in ["O0", "O1"] {
        let artifact = path.with_file_name(format!("{level}.smc"));
        let artifact = artifact.to_str().unwrap();
        let (ok, out) = smc(&[
            "compile",
            path.to_str().unwrap(),
            "-o",
            artifact,
            "--opt-level",
            level,
        ]);
        assert!(ok, "{name} {level}: compile: {out}");
        let (ok, out) = smc(&["verify", artifact]);
        assert!(ok, "{name} {level}: verify: {out}");
        let (ok, out) = smc(&["run-smc", artifact]);
        assert!(ok, "{name} {level}: run: {out}");
        assert_eq!(
            out.split_whitespace().collect::<Vec<_>>(),
            expected,
            "{name} {level}"
        );
    }
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

fn assert_moved(name: &str, src: &str) {
    let path = write_source(name, src);
    let (ok, out) = smc(&["check", path.to_str().unwrap()]);
    assert!(!ok, "{name}: use after move must be rejected: {out}");
    assert!(out.contains("moved value"), "{name}: unexpected: {out}");
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

#[test]
fn match_and_if_let_arms_may_reuse_the_scrutinee_name() {
    assert_runs(
        "arms",
        r#"
        enum P { Two(i32, i32), Nil }
        fn expr(o: Option(i32)) -> i32 {
            let r: i32 = match o { Option::Some(o) => { o * 2 } Option::None => { 0 } };
            return r;
        }
        fn stmt(o: Option(i32)) -> i32 {
            match o { Option::Some(o) => { return o * 3; } Option::None => { return 0; } }
        }
        fn iflet(o: Option(i32)) -> i32 {
            let r: i32 = if let Option::Some(o) = o { o * 4 } else { 0 };
            return r;
        }
        fn guarded(o: P) -> i32 {
            let r: i32 = match o {
                P::Two(o, b) if o > 5 => { o * 100 + b }
                P::Two(a, o) => { a * 10 + o }
                P::Nil => { 0 }
            };
            return r;
        }
        fn main() {
            print(to_text(expr(Option::Some(3))));
            print(to_text(stmt(Option::Some(3))));
            print(to_text(iflet(Option::Some(3))));
            print(to_text(guarded(P::Two(7, 2))));
            print(to_text(guarded(P::Two(3, 1))));
            return;
        }
        "#,
        &["6", "9", "12", "702", "31"],
    );
}

#[test]
fn destructuring_let_may_reuse_the_source_name() {
    assert_runs(
        "lets",
        r#"
        record R { a: i32, b: i32 }
        record Q { a: i32, k: quad }
        fn first(o: (i32, i32)) -> i32 { let (o, b) = o; return o * 10 + b; }
        fn last(o: (i32, i32)) -> i32 { let (a, o) = o; return a * 10 + o; }
        fn rec(o: R) -> i32 { let R { a: o, b: b } = o; return o * 10 + b; }
        fn tuple_else(o: (i32, quad)) -> i32 { let (o, T) = o else return 0; return o; }
        fn rec_else(o: Q) -> i32 { let Q { a: o, k: T } = o else return 0; return o; }
        fn main() {
            print(to_text(first((3, 1))));
            print(to_text(last((3, 1))));
            print(to_text(rec(R { a: 3, b: 1 })));
            print(to_text(tuple_else((3, T))));
            print(to_text(tuple_else((3, F))));
            print(to_text(rec_else(Q { a: 5, k: T })));
            print(to_text(rec_else(Q { a: 5, k: F })));
            return;
        }
        "#,
        &["31", "31", "31", "3", "0", "5", "0"],
    );
}

#[test]
fn shadowed_capture_restricts_only_the_captured_path() {
    assert_runs(
        "sibling",
        r#"
        record R { a: Option(i32), b: i32 }
        fn f(r: R) -> i32 {
            let x: i32 = match r.a { Option::Some(r) => { r * 10 } Option::None => { 0 } };
            return x + r.b;
        }
        fn main() { print(to_text(f(R { a: Option::Some(3), b: 1 }))); return; }
        "#,
        &["31"],
    );
}

#[test]
fn outer_value_is_moved_after_a_shadowing_capture() {
    // Each of these is rejected when the pattern uses any other name; reusing
    // the scrutinee's name must not make the use after move acceptable.
    assert_moved(
        "match_expr",
        r#"
        fn f(o: Option(i32)) -> i32 {
            let r: i32 = match o { Option::Some(o) => { 1 } Option::None => { 0 } };
            let s: i32 = match o { Option::Some(y) => { y } Option::None => { 0 } };
            return r + s;
        }
        fn main() { print(to_text(f(Option::Some(3)))); return; }
        "#,
    );
    assert_moved(
        "nested_let",
        r#"
        fn f(o: (i32, i32)) -> i32 {
            if true { let (o, b) = o; }
            let (c, d) = o;
            return c + d;
        }
        fn main() { print(to_text(f((3, 1)))); return; }
        "#,
    );
}
