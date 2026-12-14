//! SEP-W5 / GAP-09: deterministic metaprogramming, observed through `smc`.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

static N: AtomicUsize = AtomicUsize::new(0);

fn write(src: &str) -> String {
    let d = std::env::temp_dir().join(format!(
        "w5m_{}_{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    fs::create_dir_all(&d).unwrap();
    let p: PathBuf = d.join("main.sm");
    fs::write(&p, src).unwrap();
    p.to_str().unwrap().to_string()
}

fn smc(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_smc"))
        .args(args)
        .output()
        .expect("smc")
}

fn run(src: &str) -> (bool, String) {
    let o = smc(&["run", &write(src)]);
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    (o.status.success(), text.replace("\r\n", "\n"))
}

fn ok(src: &str) -> String {
    let (good, out) = run(src);
    assert!(good, "expected success:\n{src}\n---\n{out}");
    out
}

fn rejected(src: &str, needle: &str) -> String {
    let (good, out) = run(src);
    assert!(
        !good && out.contains(needle),
        "expected rejection containing {needle:?}:\n{src}\n---\n{out}"
    );
    out
}

#[test]
fn consts_are_evaluated_at_compile_time_and_scope_normally() {
    let out = ok("const LIMIT: i32 = 10 * 10;
const HALF: i32 = half(LIMIT);
const ON: bool = LIMIT > 50 && HALF == 50;
const SMALL: u8 = 200;
fn half(x: i32) -> i32 { return x / 2; }
fn main() {
    print(to_text(LIMIT) + \" \" + to_text(HALF) + \" \" + to_text(ON) + \" \" + to_text(SMALL));
    let LIMIT = 7;
    print(to_text(LIMIT));
    return;
}
");
    assert_eq!(out, "100 50 true 200\n7\n");
}

#[test]
fn const_evaluation_is_bounded_effect_free_and_typed() {
    rejected(
        "const BAD: i32 = 1 / 0;\nfn main() { print(to_text(BAD)); return; }\n",
        "evaluation traps",
    );
    rejected(
        "const BAD: i32 = noisy();\nfn noisy() -> i32 { print(\"effect\"); return 1; }\nfn main() { print(to_text(BAD)); return; }\n",
        // SEP-W5R: consts outside the v1 fragment are evaluated by the VM; the
        // effect is still rejected, now with the VM's precise reason.
        "observable effect (print)",
    );
    rejected(
        "const BAD: i32 = spin();\nfn spin() -> i32 { while true { } return 0; }\nfn main() { print(to_text(BAD)); return; }\n",
        // SEP-W5R: bounded by the VM Step quota instead of the v1 fuel.
        "QuotaExceeded",
    );
    rejected(
        "const BIG: u8 = 300;\nfn main() { print(to_text(BIG)); return; }\n",
        "not evaluable",
    );
    rejected(
        "const UNTYPED = 3;\nfn main() { return; }\n",
        "needs a type annotation",
    );
    rejected("const LATE: i32 = EARLY;\nconst EARLY: i32 = 1;\nfn main() { print(to_text(LATE)); return; }\n", "unbound name");
    rejected(
        "const TWICE: i32 = 1;\nconst TWICE: i32 = 2;\nfn main() { return; }\n",
        "declared twice",
    );
}

#[test]
fn derives_generate_show_eq_and_schema_carriers() {
    let out = ok("derive(Show, Eq, Schema) record P { x: i32, name: text, ok: bool }
derive(Show, Eq, Schema) enum Shape { Circle(i32), Rect(i32, i32), Empty }
derive(Show, Eq, Schema) record Pair<T> { a: T, b: T }
derive(Show) record Wrap { p: P, s: Shape }
fn main() {
    let p = P { x: 1, name: \"n\", ok: true };
    print(P_show(p));
    print(to_text(P_eq(p, P { x: 1, name: \"n\", ok: false })));
    print(Shape_show(Shape::Rect(2, 3)) + \" \" + Shape_show(Shape::Empty));
    print(to_text(Shape_eq(Shape::Circle(1), Shape::Circle(1))) + to_text(Shape_eq(Shape::Circle(1), Shape::Empty)) + to_text(Shape_tag(Shape::Empty)));
    let q = Pair { a: 4, b: 5 };
    print(Pair_show(q, (v => to_text(v))));
    print(to_text(Pair_eq(q, Pair { a: 4, b: 5 }, (t => { let (l, r) = t; l == r }))));
    print(P_schema() + \" | \" + Shape_schema() + \" | \" + Pair_schema());
    print(to_text(len(P_fields())) + \" \" + Shape_variants()[1]);
    print(Wrap_show(Wrap { p: p, s: Shape::Circle(9) }));
    return;
}
");
    assert_eq!(
        out,
        "P { x: 1, name: n, ok: true }\nfalse\nRect(2, 3) Empty\ntruefalse2\nPair { a: 4, b: 5 }\ntrue\n\
record P { x: i32, name: text, ok: bool } | enum Shape { Circle(i32), Rect(i32, i32), Empty } | record Pair<T> { a: T, b: T }\n\
3 Rect\nWrap { p: P { x: 1, name: n, ok: true }, s: Circle(9) }\n"
    );
    rejected(
        "derive(Show) record Q { s: Sequence(i32) }\nfn main() { return; }\n",
        "has no Show",
    );
    rejected(
        "derive(Clone) record Q { a: i32 }\nfn main() { return; }\n",
        // SEP-W5R / GAP-09 R9.6: Reflect joined the built-in derives.
        "only Show, Eq, Schema, Reflect and Codec",
    );
    rejected(
        "derive(Show) fn f() { return; }\nfn main() { return; }\n",
        "must precede a record or enum",
    );
    // a user function named `derive` is not a derive form
    assert_eq!(ok("fn derive(x: i32) -> i32 { return x; }\nfn main() { print(to_text(derive(3))); return; }\n"), "3\n");
}

#[test]
fn macros_are_hygienic_and_evaluate_arguments_once() {
    let out = ok("macro sq(a) { a * a }
macro swap_sum(x, y) { let t = x; let u = y; t * 10 + u }
macro bump(v) { v + 1 }
fn tick(n: i32) -> i32 { print(\"tick\"); return n; }
fn main() {
    let t = 3;
    let u = 4;
    print(to_text(sq!(t + 1)));
    print(to_text(swap_sum!(u, t)));
    print(to_text(sq!(bump!(bump!(1)))));
    print(to_text(sq!(tick(5))));
    return;
}
");
    // (t+1)^2 = 16 (no precedence capture); swap_sum's own t/u do not capture the
    // caller's (4*10+3); nesting; tick runs once although `a` occurs twice.
    assert_eq!(out, "16\n43\n9\ntick\n25\n");
    // a template cannot reach the caller's locals
    rejected(
        "macro leak(a) { a + hidden }\nfn main() { let hidden = 1; print(to_text(leak!(2))); return; }\n",
        "unknown variable 'hidden#m1'",
    );
    rejected(
        "macro r(a) { r!(a) }\nfn main() { let x = r!(1); return; }\n",
        "expansion limit",
    );
    rejected(
        "macro m(a) { a }\nfn main() { let x = m!(1, 2); return; }\n",
        "takes 1 argument(s), got 2",
    );
    rejected(
        "fn main() { let x = nope!(1); return; }\n",
        "unknown macro 'nope'",
    );
    rejected(
        "macro m(a) { a }\nmacro m(b) { b }\nfn main() { return; }\n",
        "defined twice",
    );
}

#[test]
fn diagnostics_inside_expansions_point_at_the_invocation() {
    // the template's syntax error is reported at the `bad!` call (line 2, col 21)
    let src = "macro bad(a) { a + * 2 }\nfn main() { let x = bad!(1); return; }\n";
    let o = smc(&["check", &write(src)]);
    let out = format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    assert!(!o.status.success() && out.contains("line 2:21"), "{out}");
}

#[test]
fn expansion_is_reproducible_and_rust_macros_stay_rejected() {
    let src = "derive(Show, Eq, Schema) record P { x: i32 }\nmacro sq(a) { a * a }\nfn main() { let z = sq!(sq!(2)); return; }\n";
    let p = write(src);
    let a = smc(&["expand", &p]);
    let b = smc(&["expand", &p]);
    assert!(a.status.success());
    assert_eq!(a.stdout, b.stdout);
    let text = String::from_utf8_lossy(&a.stdout);
    assert!(text.contains("// expansion sha256:"), "{text}");
    assert!(text.contains("fn P_show ( v : P ) -> text"), "{text}");
    // SEP-W5R / GAP-09 R9.3/R9.7: `macro_rules!` and record-shaped schemas as
    // types are now admitted (tests/w5r_meta.rs); a malformed rule is still
    // rejected.
    rejected(
        "macro_rules! m { () }\nfn main() { return; }\n",
        "expected '=> { template }'",
    );
    // SEP-W5S / RO-09-5: a tagged-union schema is now a nominal enum type;
    // a variant it does not declare is still rejected.
    rejected("schema WireMsg { A { id: i32 } }\nfn handle(m: WireMsg) -> i32 { return 0; }\nfn main() { let m = WireMsg::B(1); return; }\n", "enum 'WireMsg' has no variant named 'B'");
}
