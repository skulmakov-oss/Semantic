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
    program(
        &dir,
        "record Box<T> {\n    val: T,\n}\n\nfn main() {\n    return;\n}\n",
    );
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
    std::fs::write(
        dir.join("pair.sm"),
        r#"record Pair<A, B> { first: A, second: B }

enum Opt<T> { Some(T), None }

fn swap<A, B>(p: Pair<A, B>) -> Pair<B, A> {
    return Pair { first: p.second, second: p.first };
}
"#,
    )
    .expect("write");
    program(
        &dir,
        r#"Import "pair.sm"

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
"#,
    );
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
        &format!(
            "{pair}fn main() {{ let p: Pair<i32> = Pair {{ first: 1, second: 2 }}; return; }}\n"
        ),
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

// ---- SEP-W4 Priority 2: statement if-let, unwrap/expect/panic ----

const ERGONOMICS: &str = r#"fn first_even(xs: Sequence(i32)) -> Option(i32) {
    for x in xs {
        if x % 2 == 0 { return Option::Some(x); }
    }
    return Option::None;
}

fn main() {
    let o: Option(i32) = Option::Some(3);
    let mut hits = 0;
    if let Option::Some(v) = o { hits = hits + v; }
    let o2: Option(i32) = Option::Some(4);
    if let Option::None = o2 { hits = 100; }
    let r: Result(i32, text) = Result::Ok(9);
    let none: Option(i32) = Option::None;
    if let Option::Some(v) = none {
        hits = v;
    } else if let Result::Ok(w) = r {
        hits = hits + w;
    } else {
        hits = 0;
    }
    assert(hits == 12);
    assert(first_even([1, 3, 4, 6]).expect("has even") == 4);
    let res: Result(u64, text) = Result::Ok(7u64);
    assert(res.unwrap() + 1 == 8u64);
    if hits == 13 { panic("unreachable"); }
    return;
}
"#;

#[test]
fn w4_statement_if_let_and_unwrap_expect_panic() {
    let dir = mk_temp_dir("ergonomics");
    program(&dir, ERGONOMICS);
    runs(&dir);
    // A user-defined `unwrap` shadows the builtin (call and method syntax).
    let dir = mk_temp_dir("unwrap_shadow");
    program(
        &dir,
        "fn unwrap(x: i32) -> i32 { return x * 10; }\nfn main() { assert(unwrap(5) == 50); let y = 4; assert(y.unwrap() == 40); return; }\n",
    );
    runs(&dir);
    for (name, body) in [
        (
            "unwrap_none",
            "let o: Option(i32) = Option::None; let v = o.unwrap();",
        ),
        (
            "unwrap_err",
            "let r: Result(i32, text) = Result::Err(\"e\"); let v = r.unwrap();",
        ),
        (
            "expect_none",
            "let o: Option(i32) = Option::None; let v = o.expect(\"boom\");",
        ),
        ("panic", "panic(\"bad state\");"),
    ] {
        let dir = mk_temp_dir(name);
        program(&dir, &format!("fn main() {{ {body} return; }}\n"));
        let compile = smc(&dir, &["compile", "main.sm", "-o", "t.smc"]);
        assert!(compile.status.success(), "{name}: {}", text(&compile));
        let run = smc(&dir, &["run-smc", "t.smc"]);
        assert!(!run.status.success(), "{name} must trap");
        assert!(
            text(&run).contains("assertion failed"),
            "{name}: {}",
            text(&run)
        );
    }
    rejects(
        "unwrap_scalar",
        "fn main() { let a = 5; let b = a.unwrap(); return; }\n",
        "requires an Option(T) or Result(T, E)",
    );
    rejects(
        "expect_msg",
        "fn main() { let o: Option(i32) = Option::Some(1); let b = o.expect(5); return; }\n",
        "message must be text",
    );
    rejects(
        "panic_arity",
        "fn main() { panic(); return; }\n",
        "takes exactly 1 positional argument",
    );
}

// ---- SEP-W4 Priority 2: i8/i16/i64/u8/u16/u64 and checked conversions ----

const INT_WIDTHS: &str = r#"record Acc { total: u64, count: u16 }

enum Reading { Small(u8), Big(i64) }

record Pair<A, B> { a: A, b: B }

fn add_all(xs: Sequence(u8)) -> u64 {
    let mut total = 0u64;
    for x in xs {
        total = total + (x as u64);
    }
    return total;
}

fn fib(n: u16) -> u64 {
    let mut a = 0u64;
    let mut b = 1u64;
    let mut i = 0u16;
    while i < n {
        let t = a + b;
        a = b;
        b = t;
        i = i + 1;
    }
    return a;
}

fn weight(r: Reading) -> i64 {
    match r {
        Reading::Small(v) => { return v as i64; }
        Reading::Big(v) => { return v; }
    }
    return 0;
}

fn main() {
    let a: i64 = 5000000000;
    let c = a * 3 + 1;
    assert(to_text(c) == "15000000001");
    assert(c / 7 % 5 == 3);
    assert(-c == -15000000001);
    assert(1 < c);
    let d: u8 = 200;
    assert(d + 55 == 255u8);
    let f: i8 = -128;
    assert(f == -128i8);
    let h: u64 = 18446744073709551615;
    assert(to_text(h) == "18446744073709551615");
    assert(h >> 60 == 15);
    let s: i16 = -32768;
    assert(s >> 15 == -1);
    assert((0xF0u8 & 0x3Cu8) | 1u8 == 49u8);
    assert(~0u16 == 65535u16);
    assert(0x7Fi8 ^ 1i8 == 126i8);
    assert(1u64 << 63 == 9223372036854775808u64);
    let x = 300;
    assert(x as u16 == 300u16);
    assert(x as i64 * 1000000000 == 300000000000i64);
    let none: Option(u8) = x as? u8;
    assert(none == Option::None);
    assert(200 as? u8 == Option::Some(200u8));
    assert((-1i64) as? u64 == Option::None);
    assert(65535u16 as i32 == 65535);
    assert(add_all([250, 5, 1]) == 256);
    assert(fib(90) == 2880067194370816120);
    assert(Acc { total: 7, count: 2 } == Acc { total: 7u64, count: 2u16 });
    assert(weight(Reading::Small(9)) + weight(Reading::Big(-10000000000)) == -9999999991);
    let p = Pair { a: 1i64, b: 2u8 };
    let q: Pair<i64, u8> = Pair { a: 1, b: 2 };
    assert(p == q);
    let (m, n): (i16, u64) = (-5, 5);
    assert(to_text(m) + " " + to_text(n) == "-5 5");
    return;
}
"#;

#[test]
fn w4_integer_widths_arithmetic_bits_conversions_and_storage() {
    let dir = mk_temp_dir("ints");
    program(&dir, INT_WIDTHS);
    let artifact = runs(&dir);
    assert_eq!(&artifact[..8], b"SEMCOD31");
    // Programs without the new families keep their previous header.
    program(
        &dir,
        "fn main() { let a = 1u32 + 2u32; assert(a == 3u32); return; }\n",
    );
    assert_ne!(&runs(&dir)[..8], b"SEMCOD31");
}

#[test]
fn w4_integer_width_traps_are_deterministic() {
    for (name, body, trap) in [
        (
            "u8_add",
            "let a: u8 = 255; let b = a + 1;",
            "ArithmeticOverflow",
        ),
        (
            "i64_add",
            "let a = 9223372036854775807i64; let b = a + 1;",
            "ArithmeticOverflow",
        ),
        (
            "u16_sub",
            "let a = 0u16; let b = a - 1;",
            "ArithmeticOverflow",
        ),
        (
            "u64_mul",
            "let a = 18446744073709551615u64; let b = a * 2;",
            "ArithmeticOverflow",
        ),
        (
            "div0",
            "let a = 5i64; let z = 0i64; let b = a / z;",
            "DivisionByZero",
        ),
        (
            "shl_width",
            "let a = 1u64; let b = a << 64;",
            "ArithmeticOverflow",
        ),
        (
            "as_range",
            "let a = 300; let b = a as u8;",
            "ArithmeticOverflow",
        ),
        (
            "as_sign",
            "let a = -1i64; let b = a as u64;",
            "ArithmeticOverflow",
        ),
        (
            "neg_min",
            "let a = -128i8; let b = -a;",
            "ArithmeticOverflow",
        ),
        (
            "i64_div_min",
            "let a = -9223372036854775808i64; let b = a / -1;",
            "ArithmeticOverflow",
        ),
    ] {
        let dir = mk_temp_dir(name);
        program(&dir, &format!("fn main() {{ {body} return; }}\n"));
        let compile = smc(&dir, &["compile", "main.sm", "-o", "t.smc"]);
        assert!(compile.status.success(), "{name}: {}", text(&compile));
        let run = smc(&dir, &["run-smc", "t.smc"]);
        assert!(!run.status.success(), "{name} must trap");
        assert!(text(&run).contains(trap), "{name}: {}", text(&run));
    }
}

#[test]
fn w4_integer_width_negatives() {
    for (name, body, fragment) in [
        ("range", "let a: u8 = 256;", "out of range for u8"),
        ("suffix_range", "let a = 200i8;", "out of range for i8"),
        ("unsuffixed_big", "let a = 5000000000;", "does not fit i32"),
        (
            "mixed",
            "let a = 1i64; let b: i32 = 2; let c = a + b;",
            "same admitted family",
        ),
        (
            "mixed_cmp",
            "let a = 1u8; let b = 1u16; let c = a < b;",
            "cannot compare",
        ),
        (
            "mixed_bits",
            "let a = 1u8 << 1u16;",
            "same plain integer family",
        ),
        ("neg_unsigned", "let a = 1u16; let b = -a;", "unsupported"),
        (
            "as_text",
            "let t = \"x\"; let a = t as i64;",
            "converts only between integer types",
        ),
        (
            "as_float",
            "let a = 1.5 as i64;",
            "converts only between integer types",
        ),
    ] {
        rejects(name, &format!("fn main() {{ {body} return; }}\n"), fragment);
    }
}
