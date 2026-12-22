//! SEP-W3 (OWNER continuation 2026-12-13): language expansion wave 3.
//!
//! Generic bodies: type-variable locals, generic Sequence/Map locals,
//! closure-result inference, the built-in `Eq` bound, and the per-instance
//! re-check that makes opaque template checking sound.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

static DIR_COUNTER: AtomicUsize = AtomicUsize::new(0);

fn mk_temp_dir(prefix: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "sm-w3-lang-{}-{}-{}",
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

const TV_LOCALS: &str = r#"fn seq_map<A, B>(xs: Sequence(A), f: Closure(A -> B)) -> Sequence(B) {
    let mut out: Sequence(B) = [];
    for x in xs {
        out = push(out, f(x));
    }
    return out;
}

fn seq_filter<A>(xs: Sequence(A), keep: Closure(A -> bool)) -> Sequence(A) {
    let mut out: Sequence(A) = [];
    for x in xs {
        if keep(x) {
            out = push(out, x);
        }
    }
    return out;
}

fn main() {
    let xs: Sequence(i32) = [1, 2, 3, 4];
    let ys: Sequence(i32) = seq_map(xs, (x => x * 10));
    assert(len(ys) == 4);
    assert(ys[3] == 40);
    let zs: Sequence(i32) = seq_filter(xs, (x => x % 2 == 0));
    assert(len(zs) == 2);
    let ts: Sequence(text) = seq_map(xs, (x => to_text(x)));
    assert(ts[0] == "1");
    print("ok");
}
"#;

const EQ_INTERN: &str = r#"record CK { entity: text, ctx: i32 }

fn seq_contains<T: Eq>(xs: Sequence(T), x: T) -> bool {
    for y in xs {
        if y == x {
            return true;
        }
    }
    return false;
}

fn key_intern<K>(ids: Map(K, i32), key: K) -> (Map(K, i32), i32) {
    let found: i32 = map_get(ids, key, 0 - 1);
    if found >= 0 {
        return (ids, found);
    }
    let id: i32 = map_len(ids);
    let next: Map(K, i32) = map_set(ids, key, id);
    return (next, id);
}

fn main() {
    let xs: Sequence(i32) = [1, 2, 3];
    assert(seq_contains(xs, 2));
    assert(!seq_contains(xs, 9));
    assert(seq_contains(["a", "b"], "b"));
    let mut ids: Map(CK, i32) = map_empty();
    let (ids1, a) = key_intern(ids, CK { entity: "Pump", ctx: 1 });
    let (ids2, b) = key_intern(ids1, CK { entity: "Pump", ctx: 2 });
    let (ids3, c) = key_intern(ids2, CK { entity: "Pump", ctx: 1 });
    assert(a == 0);
    assert(b == 1);
    assert(c == 0);
    assert(map_len(ids3) == 2);
    print("ok");
}
"#;

const STDLIB_HOF: &str = r##"Import "foundation_generic.sm" { seq_map, seq_filter, seq_fold, seq_contains, key_intern }

record CK { entity: text, ctx: i32 }

fn main() {
    let xs: Sequence(i32) = [1, 2, 3, 4];
    let doubled: Sequence(i32) = seq_map(xs, (x => x * 2));
    assert(doubled == [2, 4, 6, 8]);
    let labels: Sequence(text) = seq_map(xs, (x => f"#{x}"));
    assert(labels[3] == "#4");
    assert(seq_filter(xs, (x => x > 2)) == [3, 4]);
    assert(seq_fold(xs, 0, ((acc, x) => acc + x)) == 10);
    assert(seq_contains(labels, "#2"));
    assert(!seq_contains(xs, 7));
    let ids: Map(CK, i32) = map_empty();
    let (ids1, a) = key_intern(ids, CK { entity: "Pump", ctx: 7 });
    let (ids2, b) = key_intern(ids1, CK { entity: "Valve", ctx: 7 });
    let (_, c) = key_intern(ids2, CK { entity: "Pump", ctx: 7 });
    assert(a == 0 && b == 1 && c == 0);
    print("ok");
}
"##;

/// The W3 helpers ship in the foundation package and import selectively.
#[test]
fn foundation_generic_exports_higher_order_helpers_and_key_intern() {
    let dir = mk_temp_dir("stdlib_hof");
    std::fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("stdlib/foundation_collections/src/foundation_generic.sm"),
        dir.join("foundation_generic.sm"),
    )
    .expect("stage module");
    program(&dir, STDLIB_HOF);
    runs(&dir);
}

const METHOD_SC: &str = r#"record Counter { n: i32 }

fn bump(c: Counter, by: i32) -> Counter {
    return Counter { n: c.n + by };
}

fn get(c: Counter) -> i32 {
    return c.n;
}

fn main() {
    let c = Counter { n: 1 };
    assert(c.bump(2).bump(3).get() == 6);
    let xs: Sequence(i32) = [];
    assert(!(len(xs) > 0 and xs[0] == 1));
    assert(len(xs) == 0 or xs[0] == 1);
    print("ok");
}
"#;

const WHILE_LET: &str = r#"fn take_first(xs: Sequence(i32)) -> Option((i32, Sequence(i32))) {
    if len(xs) == 0 {
        return Option::None;
    }
    let mut rest: Sequence(i32) = [];
    let mut i = 1;
    while i < len(xs) {
        rest = push(rest, xs[i]);
        i = i + 1;
    }
    return Option::Some((xs[0], rest));
}

fn main() {
    let mut stack: Sequence(i32) = [1, 2, 3, 4];
    let mut total = 0;
    while let Option::Some(pair) = take_first(stack) {
        let (head, rest) = pair;
        stack = rest;
        if head == 2 {
            continue;
        }
        total = total + head;
    }
    assert(total == 8);
    let and = 1;
    let or = and + 1;
    assert(or == 2);
    print("ok");
}
"#;

/// UFCS method calls chain; `and`/`or` short-circuit (the out-of-bounds
/// read is never evaluated) while `&&` keeps eager evaluation.
#[test]
fn method_calls_and_explicit_short_circuit() {
    let dir = mk_temp_dir("method_sc");
    program(&dir, METHOD_SC);
    runs(&dir);
    rejects(
        "sc_non_bool",
        &METHOD_SC.replace("assert(len(xs) == 0 or xs[0] == 1);", "assert(1 or true);"),
        "condition must be bool",
    );
    // `&&` is unchanged: eager evaluation still reads xs[0] and traps.
    let eager = METHOD_SC.replace("len(xs) > 0 and xs[0] == 1", "len(xs) > 0 && xs[0] == 1");
    let dir = mk_temp_dir("eager");
    program(&dir, &eager);
    let run = smc(&dir, &["run", "main.sm"]);
    assert!(
        !run.status.success(),
        "eager && must still trap: {}",
        text(&run)
    );
}

/// `while let` re-evaluates its scrutinee each iteration; `continue` works;
/// `and`/`or` remain usable as identifiers.
#[test]
fn while_let_loops_until_the_pattern_fails() {
    let dir = mk_temp_dir("while_let");
    program(&dir, WHILE_LET);
    runs(&dir);
    rejects(
        "while_let_no_eq",
        &WHILE_LET.replace(
            "while let Option::Some(pair) = take_first(stack)",
            "while let Option::Some(pair) take_first(stack)",
        ),
        "expected '=' after pattern in while-let",
    );
}

const RANGE_EDGES: &str = r#"fn main() {
    let mut a = 0;
    for i in 2147483640..2147483647 { a = a + 1; }
    assert(a == 7);
    let mut b = 0;
    for i in 2147483640..=2147483647 { b = b + 1; }
    assert(b == 8);
    let mut c = 0;
    for i in 5..5 { c = c + 1; }
    for i in 6..=5 { c = c + 1; }
    assert(c == 0);
    let mut d = 0;
    for i in 3..=3 { d = d + i; }
    assert(d == 3);
    let mut e = 0;
    for i in 0..10 { if i % 2 == 1 { e = e + i; } }
    assert(e == 25);
    let r = 0..4;
    let mut f = 0;
    for i in r { f = f + i; }
    assert(f == 6);
    let mut g = 0;
    let lo = -2147483647 - 1;
    for i in lo..=lo + 2 { g = g + 1; }
    assert(g == 3);
    print("ok");
}
"#;

/// GAP-04: literal ranges lower to a single-bound test; iteration counts at
/// the i32 extremes, empty/singleton ranges and runtime ranges are unchanged.
#[test]
fn literal_range_loops_keep_exact_iteration_semantics() {
    let dir = mk_temp_dir("range_edges");
    program(&dir, RANGE_EDGES);
    runs(&dir);
}

/// `seq_map`/`seq_filter` written in Semantic: `Sequence(B)` locals in a
/// generic body, and `B` bound only by the closure result.
#[test]
fn generic_locals_and_closure_result_inference() {
    let dir = mk_temp_dir("tv_locals");
    program(&dir, TV_LOCALS);
    runs(&dir);
    rejects(
        "tv_foreign",
        &TV_LOCALS.replace(
            "let mut out: Sequence(A) = [];",
            "let mut out: Sequence(Z) = [];",
        ),
        "unknown record type 'Z'",
    );
}

/// `T: Eq` admits `==` on `T`; reusable generic key interning over
/// `Map(K, i32)`; each instance is re-checked with its concrete types.
#[test]
fn eq_bound_and_generic_key_interning() {
    let dir = mk_temp_dir("eq_intern");
    program(&dir, EQ_INTERN);
    runs(&dir);
    rejects(
        "eq_unbounded",
        &EQ_INTERN.replace("fn seq_contains<T: Eq>", "fn seq_contains<T>"),
        "equality is allowed only when the value family already supports stable equality",
    );
    let bad_eq = format!(
        "record R {{ m: Map(i32, i32) }}\n{}",
        EQ_INTERN.replace(
            "assert(seq_contains([\"a\", \"b\"], \"b\"));",
            "let rm: Map(i32, i32) = map_empty();\n    assert(seq_contains([R { m: rm }], R { m: rm }));"
        )
    );
    rejects("eq_unsatisfied", &bad_eq, "does not implement trait 'Eq'");
    let bad_key = EQ_INTERN.replace(
        "fn main() {",
        "fn distinct<K>(xs: Sequence(K)) -> i32 {\n    let mut m: Map(K, bool) = map_empty();\n    for x in xs {\n        m = map_set(m, x, true);\n    }\n    return map_len(m);\n}\n\nfn main() {\n    assert(distinct([[1], [2]]) == 2);",
    );
    rejects(
        "instance_bad_key",
        &bad_key,
        "in generic instance 'distinct",
    );
}
