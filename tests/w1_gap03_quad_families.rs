//! SEP-EVO-W1-C / GAP-03: explicitly named quad families and the opt-in
//! W0260 quad-family lint.
//!
//! - every binary helper is checked on all 16 operand pairs and every unary
//!   helper/predicate on all 4 values, against plane formulas computed here,
//!   at O0 and O1 through check -> compile -> verify -> run;
//! - the frozen operators (`&&`, `||`, `!`, `->`, `qtruth_*`) are re-asserted
//!   against the same formulas, so a helper can never drift from them;
//! - W0260 is emitted only by `smc lint --quad-families`, once per quad
//!   `&&`/`||` and (SEP-EVO-W1-G) per quad `->` and `qtruth_impl` call,
//!   never for bool operands or the other `qtruth_*` calls; plain
//!   `smc lint` and `smc check` are unchanged.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

static DIR_COUNTER: AtomicUsize = AtomicUsize::new(0);

fn mk_temp_dir(prefix: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "sm-w1-gap03-{}-{}-{}",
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

fn assert_ok(out: &Output, what: &str) {
    assert!(out.status.success(), "{what} failed: {}", text(out));
}

const QUADS: [(&str, (bool, bool)); 4] = [
    ("N", (false, false)),
    ("F", (false, true)),
    ("T", (true, false)),
    ("S", (true, true)),
];

fn name_of(planes: (bool, bool)) -> &'static str {
    QUADS.iter().find(|(_, p)| *p == planes).expect("quad").0
}

type Binary = fn((bool, bool), (bool, bool)) -> (bool, bool);
type Unary = fn((bool, bool)) -> (bool, bool);
type Predicate = fn((bool, bool)) -> bool;

const MEET: Binary = |a, b| (a.0 & b.0, a.1 & b.1);
const JOIN: Binary = |a, b| (a.0 | b.0, a.1 | b.1);
const TRUTH_AND: Binary = |a, b| (a.0 & b.0, a.1 | b.1);
const TRUTH_OR: Binary = |a, b| (a.0 | b.0, a.1 & b.1);
const IMPLIES: Binary = |a, b| (a.1 | b.0, a.0 | b.1);
// not(a) or b over the truth map: T -> T == T, F -> F == T.
const MATERIAL: Binary = |a, b| (a.1 | b.0, a.0 & b.1);
const SWAP: Unary = |a| (a.1, a.0);

/// The oracle program: one assertion per helper/operator row.
fn oracle_program() -> String {
    let binaries: [(&str, Binary); 11] = [
        ("fl_quad_know_meet({a}, {b})", MEET),
        ("fl_quad_know_join({a}, {b})", JOIN),
        ("fl_quad_truth_and({a}, {b})", TRUTH_AND),
        ("fl_quad_truth_or({a}, {b})", TRUTH_OR),
        ("fl_quad_truth_impl({a}, {b})", IMPLIES),
        ("fl_quad_truth_material_impl({a}, {b})", MATERIAL),
        // frozen operator and builtin tables
        ("(qa && qb)", MEET),
        ("(qa || qb)", JOIN),
        ("(qa -> qb)", IMPLIES),
        ("qtruth_and({a}, {b})", TRUTH_AND),
        ("qtruth_impl({a}, {b})", IMPLIES),
    ];
    let unaries: [(&str, Unary); 3] = [
        ("fl_quad_truth_not({a})", SWAP),
        ("qtruth_not({a})", SWAP),
        ("!qa", SWAP),
    ];
    let predicates: [(&str, Predicate); 7] = [
        ("fl_quad_has_truth({a})", |a| a.0),
        ("fl_quad_has_falsity({a})", |a| a.1),
        ("fl_quad_has_evidence({a})", |a| a.0 | a.1),
        ("fl_quad_is_conflict({a})", |a| a.0 & a.1),
        ("fl_quad_is_determinate({a})", |a| a.0 ^ a.1),
        ("fl_quad_lp_in_domain({a})", |a| a.0 | a.1),
        ("fl_quad_lp_designated({a})", |a| a.0),
    ];
    let mut body = String::new();
    for (a, pa) in QUADS {
        for (b, pb) in QUADS {
            body.push_str(&format!(
                "    if true {{\n        let qa: quad = {a};\n        let qb: quad = {b};\n"
            ));
            for (form, f) in binaries {
                let call = form.replace("{a}", "qa").replace("{b}", "qb");
                body.push_str(&format!(
                    "        assert({call} == {});\n",
                    name_of(f(pa, pb))
                ));
            }
            body.push_str("        let _ = qb;\n    }\n");
        }
        body.push_str(&format!("    if true {{\n        let qa: quad = {a};\n"));
        for (form, f) in unaries {
            let call = form.replace("{a}", "qa");
            body.push_str(&format!("        assert({call} == {});\n", name_of(f(pa))));
        }
        for (form, f) in predicates {
            let call = form.replace("{a}", "qa");
            body.push_str(&format!("        assert({call} == {});\n", f(pa)));
        }
        body.push_str(
            "        assert(fl_quad_from_evidence(fl_quad_has_truth(qa), fl_quad_has_falsity(qa)) == qa);\n    }\n",
        );
    }
    for (t, f) in [(false, false), (false, true), (true, false), (true, true)] {
        body.push_str(&format!(
            "    assert(fl_quad_from_evidence({t}, {f}) == {});\n",
            name_of((t, f))
        ));
    }
    format!("Import \"foundation_quad.sm\"\n\nfn main() {{\n{body}    return;\n}}\n")
}

fn stage_quad_module(dir: &Path) {
    let module = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("stdlib/foundation_collections/src/foundation_quad.sm");
    std::fs::copy(module, dir.join("foundation_quad.sm")).expect("stage foundation_quad.sm");
}

#[test]
fn every_helper_and_frozen_operator_matches_the_plane_oracle_at_o0_and_o1() {
    let dir = mk_temp_dir("oracle");
    stage_quad_module(&dir);
    std::fs::write(dir.join("main.sm"), oracle_program()).expect("write main");
    assert_ok(&smc(&dir, &["check", "main.sm"]), "check");
    for opt in ["O0", "O1"] {
        let artifact = format!("out_{opt}.smc");
        assert_ok(
            &smc(
                &dir,
                &["compile", "main.sm", "-o", &artifact, "--opt-level", opt],
            ),
            "compile",
        );
        assert_ok(&smc(&dir, &["verify", &artifact]), "verify");
        let run = smc(&dir, &["run-smc", &artifact]);
        assert_ok(&run, &format!("run {opt}"));
    }
}

const LINT_SAMPLE: &str = "fn main() {
    let a: quad = T;
    let b: quad = F;
    let meet: quad = a && b;
    let join: quad = a || b;
    let flag: bool = true && false;
    let either: bool = flag || true;
    let imp: quad = a -> b;
    let truth: quad = qtruth_and(a, b);
    let ti: quad = qtruth_impl(a, b);
    let _ = ti;
    let _ = meet;
    let _ = join;
    let _ = either;
    let _ = imp;
    let _ = truth;
    return;
}
";

#[test]
fn quad_family_lint_is_opt_in_and_names_each_quad_lattice_operator() {
    let dir = mk_temp_dir("lint");
    std::fs::write(dir.join("input.sm"), LINT_SAMPLE).expect("write");

    // Default surfaces are unchanged.
    let check = smc(&dir, &["check", "input.sm", "--no-cache"]);
    assert_ok(&check, "check");
    assert!(!text(&check).contains("W0260"), "{}", text(&check));
    let plain = smc(&dir, &["lint", "input.sm", "--no-cache"]);
    assert_ok(&plain, "plain lint");
    assert!(text(&plain).contains("lint passed: no warnings"));
    assert!(!text(&plain).contains("W0260"));

    // Opt-in: exactly the quad &&, ||, -> and qtruth_impl sites, at their tokens.
    let lint = smc(&dir, &["lint", "input.sm", "--quad-families"]);
    let out = text(&lint);
    assert!(
        !lint.status.success(),
        "lint denies warnings by default: {out}"
    );
    // The deny-policy summary repeats the denied lines; count the report only.
    let report = out.split("lint failed by deny policy").next().unwrap_or("");
    let warnings: Vec<&str> = report
        .lines()
        .filter(|l| l.starts_with("Warning [W0260]"))
        .collect();
    assert_eq!(warnings.len(), 4, "{out}");
    assert!(
        warnings[0].contains("quad '&&'") && warnings[0].ends_with("at line 4:24"),
        "{out}"
    );
    assert!(
        warnings[1].contains("quad '||'") && warnings[1].ends_with("at line 5:24"),
        "{out}"
    );
    assert!(
        warnings[2].contains("quad '->'")
            && warnings[2].contains("qtruth_or(qtruth_not(a), b)")
            && warnings[2].ends_with("at line 8:23"),
        "{out}"
    );
    assert!(
        warnings[3].contains("quad qtruth_impl") && warnings[3].ends_with("at line 10:20"),
        "{out}"
    );

    // A deny policy for another code leaves W0260 advisory.
    let advisory = smc(
        &dir,
        &["lint", "input.sm", "--quad-families", "--deny", "W0253"],
    );
    assert_ok(&advisory, "advisory lint");
    assert!(text(&advisory).contains("W0260"));
}

#[test]
fn quad_family_lint_skips_roots_with_imports_with_a_note() {
    let dir = mk_temp_dir("lint-imports");
    stage_quad_module(&dir);
    std::fs::write(
        dir.join("main.sm"),
        "Import \"foundation_quad.sm\"\n\nfn main() {\n    let q: quad = fl_quad_know_meet(T, F);\n    let _ = q;\n    return;\n}\n",
    )
    .expect("write");
    let lint = smc(&dir, &["lint", "main.sm", "--quad-families"]);
    let out = text(&lint);
    assert_ok(&lint, "lint");
    assert!(
        out.contains("note: W0260 quad-family lint skipped"),
        "{out}"
    );
}

#[test]
fn w0260_is_catalogued_and_explainable() {
    let dir = mk_temp_dir("explain");
    let explain = smc(&dir, &["explain", "W0260"]);
    assert_ok(&explain, "explain");
    assert!(text(&explain).contains("quad"), "{}", text(&explain));
}
