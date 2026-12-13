//! SEP-W2 (OWNER language expansion GO 2026-12-13): native Map removal and
//! structural Map/Bytes equality, SemCode rev30 (`SEMCOD29`).
//!
//! - `map_remove` on scalar and nominal-record keys, persistence of the source
//!   value, a missing key, and a user function that shadows the builtin;
//! - `==` / `!=` on Bytes and Map (nested maps included) at O0 and O1;
//! - negatives: malformed key/arity/receiver, Bytes inside a record;
//! - versioning: a rev30 artifact relabelled as rev28 fails verification
//!   with a capability violation instead of executing.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

static DIR_COUNTER: AtomicUsize = AtomicUsize::new(0);

fn mk_temp_dir(prefix: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "sm-w2-lang-{}-{}-{}",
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

fn stage(dir: &Path, module: &str) {
    let src = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("stdlib/foundation_collections/src")
        .join(module);
    std::fs::copy(src, dir.join(module)).expect("stage module");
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

const POSITIVE: &str = r#"record P { x: i32, y: i32 }

fn map_of_maps(v: i32) -> Map(text, Map(i32, text)) {
    let inner: Map(i32, text) = map_empty();
    let outer: Map(text, Map(i32, text)) = map_empty();
    return map_set(outer, "k", map_set(inner, v, "v"));
}

fn main() {
    let empty: Map(i32, text) = map_empty();
    let m1 = map_set(map_set(map_set(empty, 1, "a"), 2, "b"), 3, "c");
    let m2 = map_remove(m1, 2);
    assert(map_len(m2) == 2);
    assert(map_len(m1) == 3);
    assert(!map_contains(m2, 2));
    assert(map_contains(m1, 2));
    assert(map_remove(m2, 99) == m2);
    assert(m1 != m2);
    assert(map_remove(map_remove(m2, 1), 3) == empty);
    assert(map_set(empty, 1, "a") != map_set(empty, 1, "b"));
    assert(map_set(m2, 2, "b") == m1);
    assert(map_of_maps(1) == map_of_maps(1));
    assert(map_of_maps(1) != map_of_maps(2));
    let pe: Map(P, i32) = map_empty();
    let pm = map_set(map_set(pe, P { x: 1, y: 2 }, 10), P { x: 3, y: 4 }, 20);
    let pm2 = map_remove(pm, P { x: 1, y: 2 });
    assert(map_len(pm2) == 1);
    assert(map_get(pm2, P { x: 3, y: 4 }, 0) == 20);
    assert(map_get(pm, P { x: 1, y: 2 }, 0) == 10);
    let b0 = bytes_empty();
    assert(b0 == bytes_empty());
    let b1 = bytes_extend(b0, write_u32_le(7u32));
    assert(b1 != b0);
    assert(b1 == write_u32_le(7u32));
    assert(b1 != write_u32_le(8u32));
    print("ok");
}
"#;

#[test]
fn map_remove_and_structural_equality_run_at_o0_and_o1() {
    let dir = mk_temp_dir("positive");
    program(&dir, POSITIVE);
    let artifact = runs(&dir);
    assert_eq!(&artifact[..8], b"SEMCOD29", "rev30 header is selected");
}

#[test]
fn programs_without_rev30_calls_keep_their_header() {
    let dir = mk_temp_dir("floor");
    program(
        &dir,
        "fn main() {\n    let m: Map(i32, i32) = map_empty();\n    assert(map_len(map_set(m, 1, 2)) == 1);\n    return;\n}\n",
    );
    let artifact = runs(&dir);
    assert_eq!(&artifact[..8], b"SEMCOD27");
}

#[test]
fn a_user_map_remove_function_shadows_the_builtin() {
    let dir = mk_temp_dir("shadow");
    program(
        &dir,
        "fn map_remove(m: Map(i32, i32), k: i32) -> Map(i32, i32) {\n    return map_set(m, k, 0);\n}\nfn main() {\n    let m: Map(i32, i32) = map_empty();\n    assert(map_get(map_remove(m, 5), 5, 9) == 0);\n    return;\n}\n",
    );
    let artifact = runs(&dir);
    assert_ne!(&artifact[..8], b"SEMCOD29");
}

#[test]
fn malformed_rev30_uses_stay_rejected() {
    rejects(
        "key",
        "fn main() {\n    let m: Map(i32, i32) = map_empty();\n    let n = map_remove(m, true);\n    return;\n}\n",
        "builtin 'map_remove' key type",
    );
    rejects(
        "arity",
        "fn main() {\n    let m: Map(i32, i32) = map_empty();\n    let n = map_remove(m);\n    return;\n}\n",
        "exactly two positional arguments",
    );
    rejects(
        "not_map",
        "fn main() {\n    let n = map_remove(1, 2);\n    return;\n}\n",
        "first argument must be Map",
    );
    rejects(
        "bytes_in_record",
        "record R { b: Bytes }\nfn main() {\n    let r = R { b: bytes_empty() };\n    assert(r == r);\n    return;\n}\n",
        "record equality is allowed only",
    );
    rejects(
        "bytes_vs_text",
        "fn main() {\n    assert(bytes_empty() == \"\");\n    return;\n}\n",
        "cannot compare",
    );
}

const CLOSURES: &str = r#"fn apply2(f: Closure(i32, i32 -> i32), a: i32, b: i32) -> i32 {
    return f(a, b);
}

fn main() {
    let offset = 100;
    let add: Closure(i32, i32 -> i32) = ((a, b) => a + b + offset);
    assert(add(1, 2) == 103);
    assert(apply2(add, 3, 4) == 107);
    assert(apply2(((x, y) => x * y), 6, 7) == 42);
    let pick: Closure(i32, text, bool -> text) = ((n, s, flag) => if flag { s } else { to_text(n) });
    assert(pick(5, "five", true) == "five");
    assert(pick(5, "five", false) == "5");
    assert(((a, b) => a - b)(10, 4) == 6);
    print("ok");
}
"#;

/// SEP-W2: multi-parameter closures (tuple-parameter desugar, no format change).
#[test]
fn multi_parameter_closures_capture_pass_and_call() {
    let dir = mk_temp_dir("closures");
    program(&dir, CLOSURES);
    let artifact = runs(&dir);
    assert_ne!(&artifact[..8], b"SEMCOD29", "closures need no rev30 call");
    rejects(
        "closure_arity",
        "fn main() {\n    let f: Closure(i32, i32 -> i32) = ((a, b) => a + b);\n    let y: i32 = f(1);\n    return;\n}\n",
        "closure argument for 'f'",
    );
    rejects(
        "closure_arg_type",
        "fn main() {\n    let f: Closure(i32, i32 -> i32) = ((a, b) => a + b);\n    let y: i32 = f(1, true);\n    return;\n}\n",
        "closure argument for 'f'",
    );
}

const CONTRACTS: &str = r#"fn is_sorted(xs: Sequence(i32)) -> bool {
    let mut i = 1;
    while i < len(xs) {
        if xs[i - 1] > xs[i] {
            return false;
        }
        i = i + 1;
    }
    return true;
}

fn head(xs: Sequence(i32)) -> i32 requires(len(xs) > 0 && is_sorted(xs)) ensures(result <= xs[len(xs) - 1]) {
    return xs[0];
}

fn main() {
    assert(head([1, 2, 3]) == 1);
    print("ok");
}
"#;

/// SEP-W2 / GAP-07: pure helper calls in contract clauses, checked at run time.
#[test]
fn contracts_call_pure_helpers_and_fail_deterministically() {
    let dir = mk_temp_dir("contracts");
    program(&dir, CONTRACTS);
    runs(&dir);
    let bad = mk_temp_dir("contracts_violation");
    program(
        &bad,
        &CONTRACTS.replace("head([1, 2, 3])", "head([3, 2, 1])"),
    );
    let out = smc(&bad, &["run", "main.sm"]);
    assert!(!out.status.success(), "{}", text(&out));
    rejects(
        "contract_effect",
        "fn noisy(x: i32) -> bool {\n    print(\"x\");\n    return true;\n}\nfn f(x: i32) -> i32 requires(noisy(x)) {\n    return x;\n}\nfn main() {\n    assert(f(1) == 1);\n    return;\n}\n",
        "may call only pure functions; 'noisy'",
    );
}

const BITS: &str = r#"fn main() {
    let a = 12;
    let b = 10;
    assert((a & b) == 8);
    assert((a | b) == 14);
    assert((a ^ b) == 6);
    assert(~0 == -1);
    assert((1 << 4) == 16);
    assert((-16 >> 2) == -4);
    let u = 4294967295u32;
    assert((u >> 28u32) == 15u32);
    assert((u & 255u32) == 255u32);
    assert(~0u32 == u);
    assert(a & 4 == 4);
    assert(1 + 2 << 1 == 6);
    assert(1.5 < 2.0);
    assert(2.0 >= 2.0);
    assert(!(2.5 <= 2.0));
    print("ok");
}
"#;

/// SEP-W2 (rev31): integer bit operators with Rust precedence, f64/fx ordering.
#[test]
fn bit_operators_and_real_ordering_run_at_rev31() {
    let dir = mk_temp_dir("bits");
    program(&dir, BITS);
    let artifact = runs(&dir);
    assert_eq!(&artifact[..8], b"SEMCOD30");
    rejects(
        "bits_mixed",
        "fn main() {\n    let x = 1 & 1u32;\n    return;\n}\n",
        "bit operators require two operands of the same plain integer family",
    );
    rejects(
        "bits_bool",
        "fn main() {\n    let x = true & false;\n    return;\n}\n",
        "bit operators require",
    );
    rejects(
        "bitnot_f64",
        "fn main() {\n    let x = ~1.0;\n    return;\n}\n",
        "operator ~ requires i32 or u32",
    );
    let trap = mk_temp_dir("shift_trap");
    program(
        &trap,
        "fn amount() -> i32 = 32;\nfn main() {\n    let x = 1 << amount();\n    return;\n}\n",
    );
    let out = smc(&trap, &["run", "main.sm"]);
    assert!(!out.status.success(), "{}", text(&out));
}

const TRAITS: &str = r#"record Circle { r: i32 }
record Square { side: i32 }
enum Shape { Dot, Line(i32) }

trait Area {
    fn area(self: Self) -> i32;
    fn scaled(self: Self, k: i32) -> i32;
}

impl Area for Circle {
    fn area(self: Self) -> i32 { return 3 * self.r * self.r; }
    fn scaled(self: Self, k: i32) -> i32 { return k * area(self); }
}

impl Area for Square {
    fn area(self: Self) -> i32 { return self.side * self.side; }
    fn scaled(self: Self, k: i32) -> i32 { return k * self.side * self.side; }
}

impl Area for Shape {
    fn area(self: Self) -> i32 {
        match self {
            Shape::Dot => { return 0; }
            Shape::Line(n) => { return n; }
        }
        return 0;
    }
    fn scaled(self: Self, k: i32) -> i32 { return k * area(self); }
}

fn doubled<T: Area>(x: T) -> i32 {
    return 2 * area(x);
}

fn main() {
    assert(doubled(Circle { r: 1 }) == 6);
    assert(doubled(Square { side: 4 }) == 32);
    let c = Circle { r: 2 };
    let s = Square { side: 3 };
    assert(area(c) == 12);
    assert(area(s) == 9);
    assert(scaled(c, 2) == 24);
    assert(scaled(s, 2) == 18);
    assert(area(Shape::Line(7)) == 7);
    assert(scaled(Shape::Dot, 5) == 0);
    print("ok");
}
"#;

/// SEP-W2: static trait-method dispatch on records, enums and bounded type
/// parameters (monomorphized), no format change.
#[test]
fn trait_methods_dispatch_statically() {
    let dir = mk_temp_dir("traits");
    program(&dir, TRAITS);
    runs(&dir);
    let no_impl = TRAITS.replace("assert(area(c) == 12);", "assert(area(3) == 12);");
    rejects(
        "trait_no_impl",
        &no_impl,
        "no impl defines trait method 'area'",
    );
    let unbound = TRAITS.replace("fn doubled<T: Area>(x: T)", "fn doubled<T>(x: T)");
    rejects(
        "trait_unbound",
        &unbound,
        "has no trait bound providing method 'area'",
    );
    let arity = TRAITS.replace("assert(scaled(c, 2) == 24);", "assert(scaled(c) == 24);");
    rejects("trait_arity", &arity, "takes 2 positional arguments");
}

const FSTRINGS: &str = r#"fn main() {
    let x: i32 = 42;
    let ok: bool = true;
    let r: f64 = 1.5;
    let name: text = "sem";
    let s: text = f"x={x}, ok={ok}, r={r}, n={name}, sum={x + 1} {{lit}}";
    print(s);
    assert(s == "x=42, ok=true, r=1.5, n=sem, sum=43 {lit}");
    assert(f"" == "");
    assert(f"{x}" == "42");
    assert(to_text(0.1 + 0.2) == "0.30000000000000004");
    print("ok");
}
"#;

/// SEP-W2: `f"..{expr}.."` interpolation (lexer desugaring to text
/// concatenation of `to_text`) and `to_text(f64)`; plain strings keep `{}`
/// literal.
#[test]
fn fstrings_interpolate_and_to_text_formats_f64() {
    let dir = mk_temp_dir("fstrings");
    program(&dir, FSTRINGS);
    runs(&dir);
    let plain = FSTRINGS.replace(
        "assert(f\"{x}\" == \"42\");",
        "assert(text_len(\"{x}\") == 3u32);",
    );
    let dir = mk_temp_dir("fstrings_plain");
    program(&dir, &plain);
    runs(&dir);
    rejects(
        "fstring_unmatched",
        &FSTRINGS.replace("f\"{x}\"", "f\"x}\""),
        "unmatched '}' in f-string",
    );
    rejects(
        "fstring_open",
        &FSTRINGS.replace("f\"{x}\"", "f\"{x\""),
        "unterminated '{' in f-string",
    );
    rejects(
        "fstring_empty",
        &FSTRINGS.replace("f\"{x}\"", "f\"{}\""),
        "empty '{}' in f-string",
    );
}

const HOF: &str = r#"fn seq_fold<A, B>(xs: Sequence(A), init: B, f: Closure(B, A -> B)) -> B {
    let mut acc = init;
    for x in xs {
        acc = f(acc, x);
    }
    return acc;
}

fn seq_count<A>(xs: Sequence(A), keep: Closure(A -> bool)) -> i32 {
    let mut n = 0;
    for x in xs {
        if keep(x) {
            n = n + 1;
        }
    }
    return n;
}

fn main() {
    let xs: Sequence(i32) = [1, 2, 3, 4];
    assert(seq_fold(xs, 0, ((a, b) => a + b)) == 10);
    assert(seq_fold(xs, 1, ((a, b) => a * b)) == 24);
    assert(seq_count(xs, (x => x > 2)) == 2);
    let words: Sequence(text) = ["a", "bb"];
    assert(seq_fold(words, "", ((acc, w) => acc + w)) == "abb");
    print("ok");
}
"#;

/// SEP-W2: generic higher-order functions take inline closure literals; the
/// closure is typed after the other arguments bind the type variables.
#[test]
fn generic_higher_order_functions_accept_inline_closures() {
    let dir = mk_temp_dir("hof");
    program(&dir, HOF);
    runs(&dir);
    rejects(
        "hof_mismatch",
        &HOF.replace("((a, b) => a * b)) == 24", "((a, b) => a > b)) == 24"),
        "type mismatch in first-class closure body",
    );
}

#[test]
fn a_rev30_artifact_relabelled_as_rev28_is_refused_by_the_verifier() {
    let dir = mk_temp_dir("downgrade");
    program(
        &dir,
        "fn main() {\n    let m: Map(i32, i32) = map_empty();\n    assert(map_len(map_remove(map_set(m, 1, 2), 1)) == 0);\n    return;\n}\n",
    );
    let mut artifact = runs(&dir);
    assert_eq!(&artifact[..8], b"SEMCOD29");
    artifact[..8].copy_from_slice(b"SEMCOD28");
    std::fs::write(dir.join("old.smc"), &artifact).expect("write");
    let verify = smc(&dir, &["verify", "old.smc"]);
    assert!(!verify.status.success(), "{}", text(&verify));
    assert!(
        text(&verify).contains("map_remove") && text(&verify).contains("capability"),
        "{}",
        text(&verify)
    );
    let run = smc(&dir, &["run-smc", "old.smc"]);
    assert!(!run.status.success(), "{}", text(&run));
}
