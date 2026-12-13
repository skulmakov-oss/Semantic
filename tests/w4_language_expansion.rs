//! SEP-W4 (OWNER continuation 2026-12-13): language expansion wave 4.
//!
//! Generic nominal types: applied type syntax `Name<T, ..>`, generic records
//! and enums materialized as distinct concrete instances, inference from
//! expected types and member values, generic functions over generic types,
//! equality/bounds, nested applications and cross-module use.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

static DIR_COUNTER: AtomicUsize = AtomicUsize::new(0);

fn mk_temp_dir(prefix: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "sm-w4-lang-{}-{}-{}",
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

/// check -> compile -> verify -> run at O0 and O1; returns the O0 artifact.
fn runs(dir: &Path) -> Vec<u8> {
    let check = smc(dir, &["check", "main.sm"]);
    assert!(check.status.success(), "check: {}", text(&check));
    for opt in ["O0", "O1"] {
        let artifact = format!("out_{opt}.smc");
        let compile = smc(
            dir,
            &["compile", "main.sm", "-o", &artifact, "--opt-level", opt],
        );
        assert!(
            compile.status.success(),
            "{opt} compile: {}",
            text(&compile)
        );
        let verify = smc(dir, &["verify", &artifact]);
        assert!(verify.status.success(), "{opt} verify: {}", text(&verify));
        let run = smc(dir, &["run-smc", &artifact]);
        assert!(run.status.success(), "{opt} run: {}", text(&run));
    }
    std::fs::read(dir.join("out_O0.smc")).expect("artifact")
}

fn rejects(name: &str, src: &str, fragment: &str) {
    let dir = mk_temp_dir(name);
    std::fs::write(dir.join("main.sm"), src).expect("write");
    for cmd in [
        vec!["check", "main.sm"],
        vec!["compile", "main.sm", "-o", "bad.smc"],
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

fn program(dir: &Path, src: &str) {
    std::fs::write(dir.join("main.sm"), src).expect("write");
}


const GENERIC_BASICS: &str = r#"record Pair<A, B> { first: A, second: B }

enum Opt<T> { Some(T), None }

fn swap<A, B>(p: Pair<A, B>) -> Pair<B, A> {
    return Pair { first: p.second, second: p.first };
}

fn unwrap_or<T>(o: Opt<T>, d: T) -> T {
    match o {
        Opt::Some(v) => { return v; }
        Opt::None => { return d; }
    }
    return d;
}

fn main() {
    let p: Pair<i32, text> = Pair { first: 1, second: "x" };
    let q = swap(p);
    assert(q.first == "x");
    assert(q.second == 1);
    let o: Opt<i32> = Opt::Some(5);
    assert(unwrap_or(o, 0) == 5);
    let n: Opt<i32> = Opt::None;
    assert(unwrap_or(n, 7) == 7);
    let b = Pair { first: true, second: 2 };
    assert(b.first);
    print("ok");
}
"#;

const GENERIC_BREADTH: &str = r#"record Pair<A, B> { first: A, second: B }
record Wrap<T> { v: T }
enum Tree<T> { Leaf(T), Two(T, T) }

fn mk<A>(x: A) -> Wrap<A> {
    return Wrap { v: x };
}

fn same<T: Eq>(a: T, b: T) -> bool {
    return a == b;
}

fn main() {
    let nested: Wrap<Pair<i32, text>> = Wrap { v: Pair { first: 4, second: "n" } };
    assert(nested.v.first == 4);
    let w = mk(3);
    assert(w.v == 3);
    let wt = mk("s");
    assert(wt.v == "s");
    let a: Pair<i32, i32> = Pair { first: 1, second: 2 };
    let b: Pair<i32, i32> = Pair { first: 1, second: 2 };
    assert(a == b);
    assert(same(a, b));
    let c = a with { second: 9 };
    assert(c.second == 9);
    let t: Tree<text> = Tree::Two("x", "y");
    match t {
        Tree::Leaf(v) => { assert(false); }
        Tree::Two(l, r) => { assert(l == "x"); }
    }
    let xs: Sequence(Wrap<i32>) = [mk(1), mk(2)];
    assert(xs[1].v == 2);
    print("ok");
}
"#;

const GENERIC_PATTERNS_AND_KEYS: &str = r#"record Pair<A, B> { first: A, second: B }

fn main() {
    let p: Pair<i32, text> = Pair { first: 1, second: "x" };
    let Pair { first, second } = p;
    assert(first == 1);
    let m: Map(Pair<i32, i32>, text) = map_empty();
    let m2 = map_set(m, Pair { first: 1, second: 2 }, "a");
    assert(map_len(m2) == 1);
    print("ok");
}
"#;

/// P03c (GAP-05 witness): a generic record declaration is admitted, and its
/// instances are usable values.
#[test]
fn p03c_generic_record_declaration_is_admitted() {
    let dir = mk_temp_dir("p03c");
    program(&dir, "record Box<T> {\n    val: T,\n}\n\nfn main() {\n    return;\n}\n");
    runs(&dir);
}

#[test]
fn generic_records_and_enums_run_with_generic_functions() {
    let dir = mk_temp_dir("generic_basics");
    program(&dir, GENERIC_BASICS);
    runs(&dir);
}

/// Nested applications (`>>` closer), an instance only inference reveals
/// (`mk(3)` builds `Wrap<i32>`, never spelled), `T: Eq` on an instance,
/// structural equality, copy-with, enum match, sequences of instances.
#[test]
fn generic_breadth_nested_inferred_and_bounded_instances() {
    let dir = mk_temp_dir("generic_breadth");
    program(&dir, GENERIC_BREADTH);
    runs(&dir);
}

#[test]
fn generic_instances_destructure_and_key_maps() {
    let dir = mk_temp_dir("generic_patterns");
    program(&dir, GENERIC_PATTERNS_AND_KEYS);
    runs(&dir);
}

#[test]
fn generic_types_cross_module_boundaries() {
    let dir = mk_temp_dir("generic_xmod");
    std::fs::write(dir.join("pair.sm"), r#"record Pair<A, B> { first: A, second: B }

enum Opt<T> { Some(T), None }

fn swap<A, B>(p: Pair<A, B>) -> Pair<B, A> {
    return Pair { first: p.second, second: p.first };
}
"#).expect("write");
    program(&dir, r#"Import "pair.sm"

fn first_or<T>(o: Opt<T>, d: T) -> T {
    match o {
        Opt::Some(v) => { return v; }
        Opt::None => { return d; }
    }
    return d;
}

fn main() {
    let p: Pair<i32, text> = Pair { first: 7, second: "k" };
    let q = swap(p);
    assert(q.second == 7);
    let o: Opt<Pair<text, i32>> = Opt::Some(q);
    let n: Opt<Pair<text, i32>> = Opt::None;
    assert(first_or(o, q).first == "k");
    assert(first_or(n, Pair { first: "d", second: 0 }).first == "d");
    print("ok");
}
"#);
    runs(&dir);
}

#[test]
fn generic_type_negatives_are_precise() {
    let pair = "record Pair<A, B> { first: A, second: B }\n";
    rejects(
        "bare_template",
        &format!("{pair}fn main() {{ let p: Pair = Pair {{ first: 1, second: 2 }}; return; }}\n"),
        "generic type 'Pair' requires type arguments",
    );
    rejects(
        "arity",
        &format!("{pair}fn main() {{ let p: Pair<i32> = Pair {{ first: 1, second: 2 }}; return; }}\n"),
        "generic type 'Pair' expects 2 type argument(s), got 1",
    );
    rejects(
        "distinct_instances",
        &format!("{pair}fn main() {{\n    let a: Pair<i32, text> = Pair {{ first: 1, second: \"x\" }};\n    let b: Pair<i32, i32> = a;\n    return;\n}}\n"),
        "type mismatch in let 'b'",
    );
    rejects(
        "field_mismatch",
        &format!("{pair}fn main() {{ let p: Pair<i32, text> = Pair {{ first: \"no\", second: \"x\" }}; return; }}\n"),
        "record field 'Pair<i32,text>.first'",
    );
    rejects(
        "recursive_layout",
        "record L<T> { v: T, next: L<T> }\nfn main() { return; }\n",
        "recursive field graph involving 'L<?T>'",
    );
    rejects(
        "growing_layout",
        "record Wrap<T> { v: T }\nrecord G<T> { v: T, g: Option(G<Wrap<T>>) }\nfn main() { return; }\n",
        "generic type instantiation exceeds 256 nominal instances",
    );
    rejects(
        "uninferable",
        "enum Opt<T> { Some(T), None }\nfn main() { let o = Opt::None; return; }\n",
        "cannot infer type argument 'T' of generic enum 'Opt'",
    );
    rejects(
        "not_generic",
        "record Counter { n: i32 }\nfn main() { let c: Counter<i32> = Counter { n: 1 }; return; }\n",
        "type 'Counter' is not generic and takes no type arguments",
    );
    rejects(
        "unknown_generic",
        "fn main() { let c: Foo<i32> = 1; return; }\n",
        "unknown generic type 'Foo'",
    );
}
