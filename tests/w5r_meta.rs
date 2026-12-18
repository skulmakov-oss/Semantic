//! SEP-W5R / GAP-09: residual metaprogramming capabilities.
//!
//! R9.4 text and aggregate consts are staged: evaluated once in the VM at
//! compile time (no host, no observable effect, quota-bounded) and replaced by
//! a literal. R9.5 consts may appear in contract clauses.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/w5r_meta")
}

fn smc(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_smc"))
        .current_dir(fixtures())
        .args(args)
        .output()
        .expect("smc")
}

fn text(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

fn compile_error(file: &str) -> String {
    let o = smc(&["run", file]);
    assert!(!o.status.success(), "{file} compiled: {}", text(&o));
    text(&o)
}

#[test]
fn text_and_aggregate_consts_are_evaluated_at_compile_time() {
    let o = smc(&["run", "consts_ok.sm"]);
    assert!(o.status.success(), "{}", text(&o));
    assert!(text(&o).contains("hello"));
    // The artifact holds the value, not the computation.
    let out = std::env::temp_dir().join(format!("w5r_meta_{}.smc", std::process::id()));
    let o = smc(&["compile", "consts_ok.sm", "-o", out.to_str().unwrap()]);
    assert!(o.status.success(), "{}", text(&o));
    let d = text(&smc(&["disasm", out.to_str().unwrap()]));
    let body = d.split("fn const#GREETING").nth(1).unwrap();
    let body = body.split("fn ").next().unwrap();
    assert!(body.contains("LOAD_TEXT r0, \"hello\""), "{body}");
    assert!(!body.contains("CALL"), "{body}");
    // Deterministic: the same bytes every time.
    let first = std::fs::read(&out).unwrap();
    let o = smc(&["compile", "consts_ok.sm", "-o", out.to_str().unwrap()]);
    assert!(o.status.success());
    assert_eq!(std::fs::read(&out).unwrap(), first);
}

#[test]
fn const_evaluation_is_pure_total_and_bounded() {
    assert!(compile_error("const_print.sm").contains("observable effect (print)"));
    assert!(compile_error("const_trap.sm").contains("evaluation traps: DivisionByZero"));
    let e = compile_error("const_loop.sm");
    assert!(e.contains("QuotaExceeded") && e.contains("Steps"), "{e}");
    assert!(compile_error("const_forward.sm").contains("unbound name 'FIRST'"));
    assert!(compile_error("const_self.sm").contains("unbound name 'SELF'"));
}

#[test]
fn consts_in_contract_clauses_and_lexical_shadowing() {
    // consts_ok.sm uses LIMIT and ORIGIN.x in requires/ensures.
    let o = smc(&["run", "consts_ok.sm"]);
    assert!(o.status.success(), "{}", text(&o));
    // A parameter shadows a const of the same name (staged and literal paths).
    let o = smc(&["run", "const_shadow.sm"]);
    assert!(o.status.success(), "{}", text(&o));
    assert!(text(&o).starts_with("param\nglobal"), "{}", text(&o));
    let o = smc(&["run", "scalar_shadow.sm"]);
    assert!(
        o.status.success(),
        "S7 bound the const over the parameter: {}",
        text(&o)
    );
}

/// GAP-09 R9.1/R9.2: user derives are Semantic functions over the typed
/// `DeriveItem` carrier, run at compile time in the bounded VM.
#[test]
fn user_derives_run_typed_pure_bounded_transformers() {
    let o = smc(&["run", "derive_ok.sm"]);
    assert!(o.status.success(), "{}", text(&o));
    assert!(text(&o).starts_with("Pt { x: 3, y: 4 }"), "{}", text(&o));
    // Generated code is visible, and expansion is deterministic.
    let a = smc(&["expand", "derive_ok.sm"]);
    let b = smc(&["expand", "derive_ok.sm"]);
    assert!(a.status.success(), "{}", text(&a));
    assert_eq!(text(&a), text(&b));
    assert!(text(&a).contains("fn Pt_get_x ( v : Pt ) -> i32"));
    assert!(text(&a).contains("fn Color_count ( ) -> i32 {\n    return 3 ;"));
    for (fixture, want) in [
        ("derive_effect.sm", "observable effect (print)"),
        ("derive_loop.sm", "QuotaExceeded"),
        ("derive_badcode.sm", "return type mismatch"),
        ("derive_collision.sm", "duplicate function 'R_get_a'"),
        ("derive_nofn.sm", "transformer 'nowhere' is not a function"),
        ("derive_nested.sm", "may not declare derive_macro"),
    ] {
        let o = smc(&["run", fixture]);
        assert!(!o.status.success(), "{fixture} must fail");
        assert!(text(&o).contains(want), "{fixture}: {}", text(&o));
    }
}

/// GAP-09 R9.3: `macro_rules!` with ordered arms, fragments, repetitions,
/// recursion, hygiene and item position; every limit is a compile error.
#[test]
fn macro_rules_arms_repetitions_hygiene_and_items() {
    let o = smc(&["run", "rules_ok.sm"]);
    assert!(o.status.success(), "{}", text(&o));
    assert!(
        text(&o).starts_with("P2 { x: 1, y: 2 }\nTag { id: 7 }"),
        "{}",
        text(&o)
    );
    // Deterministic artifact.
    let dir = std::env::temp_dir().join(format!("w5r_rules_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (a, b) = (dir.join("a.smc"), dir.join("b.smc"));
    for out in [&a, &b] {
        let o = smc(&["compile", "rules_ok.sm", "-o", out.to_str().unwrap()]);
        assert!(o.status.success(), "{}", text(&o));
    }
    assert_eq!(std::fs::read(&a).unwrap(), std::fs::read(&b).unwrap());
    let _ = std::fs::remove_dir_all(&dir);
    for (fixture, want) in [
        ("rules_nomatch.sm", "no rule matches this invocation"),
        (
            "rules_recursive.sm",
            "macro expansion limit (4096) exceeded",
        ),
        ("rules_mismatch.sm", "repetition length mismatch"),
        ("rules_badfrag.sm", "needs a fragment"),
        ("rules_defines.sm", "may not define macro_rules!"),
        ("rules_ambiguous.sm", "matching exceeds 100000 steps"),
    ] {
        let o = smc(&["run", fixture]);
        assert!(!o.status.success(), "{fixture} must fail");
        assert!(text(&o).contains(want), "{fixture}: {}", text(&o));
    }
}

/// GAP-09 R9.7: a record-shaped schema is the nominal record type of its name.
#[test]
fn record_schemas_are_nominal_record_types() {
    let o = smc(&["run", "schema_type.sm"]);
    assert!(o.status.success(), "{}", text(&o));
    assert!(text(&o).starts_with("x"), "{}", text(&o));
    {
        let (fixture, want) = (
            "schema_missing_field.sm",
            "record literal 'WireMsg' is missing field 'tag'",
        );
        let o = smc(&["run", fixture]);
        assert!(!o.status.success(), "{fixture} must fail");
        assert!(text(&o).contains(want), "{fixture}: {}", text(&o));
    }
}

/// GAP-09 R9.6: runtime reflection over admitted (`derive(Reflect)`) types.
#[test]
fn runtime_reflection_is_admitted_typed_and_ordinary_code() {
    let o = smc(&["run", "reflect_ok.sm"]);
    assert!(o.status.success(), "{}", text(&o));
    assert_eq!(
        text(&o).lines().take(6).collect::<Vec<_>>(),
        [
            "Pt/record/: x=1 y=2",
            "Shape/enum/Dot:",
            "Shape/enum/Seg: 0=Pt { x: 1, y: 2 } 1=Pt { x: 3, y: 4 }",
            "Shape/enum/Named: 0=n",
            "field y = 2",
            "no field z",
        ]
    );
    // SEP-W5S / RO-09-4: a member without Show and a generic type are now
    // reflected (see structural_reflection_needs_no_show_and_hides_unadmitted_data).
    for fixture in ["reflect_noshow.sm", "reflect_generic.sm"] {
        let o = smc(&["run", fixture]);
        assert!(o.status.success(), "{fixture}: {}", text(&o));
    }
    {
        let (fixture, want) = ("reflect_unadmitted.sm", "unknown function 'Pt_reflect'");
        let o = smc(&["run", fixture]);
        assert!(!o.status.success(), "{fixture} must fail");
        assert!(text(&o).contains(want), "{fixture}: {}", text(&o));
    }
}

// ---- SEP-W5S / RO-09-1: derive diagnostics carry provenance ----

/// Every failure inside or of a user derive names the invocation (its source
/// line:col), the item, the transformer and, for generated code, the exact
/// generated line/column; none is reported at position 0.
#[test]
fn derive_diagnostics_carry_invocation_stack_and_exact_ranges() {
    for (file, why, generated) in [
        (
            "w5s_derive_type_error.sm",
            "return type mismatch",
            Some("generated line 1, column 25"),
        ),
        (
            "w5s_derive_parse_error.sm",
            "expected ';'",
            Some("generated line 1, column 37"),
        ),
        (
            "w5s_derive_nested_macro.sm",
            "return type mismatch",
            Some("generated line 1, column 34"),
        ),
        ("w5s_derive_trap.sm", "DivisionByZero", None),
    ] {
        let t = compile_error(file);
        assert!(t.contains(why), "{file}: {t}");
        assert!(t.contains("expansion: derive("), "{file}: {t}");
        assert!(t.contains("-> transformer '"), "{file}: {t}");
        assert!(!t.contains("at 0:"), "{file}: {t}");
        if let Some(g) = generated {
            assert!(t.contains(g), "{file}: {t}");
        }
        // The canonical (JSON) diagnostic has the invocation's exact range.
        let o = smc(&["check", file, "--format", "json"]);
        let v: serde_json::Value = serde_json::from_slice(&o.stdout).expect("json");
        let d = &v["diagnostics"][0];
        assert!(d["message"].as_str().unwrap().contains(why), "{file}: {d}");
        let line = d["range"]["start"]["line"].as_u64().expect("a range");
        let src = std::fs::read_to_string(fixtures().join(file)).unwrap();
        assert!(
            src.lines()
                .nth(line as usize - 1)
                .unwrap()
                .starts_with("derive("),
            "{file}: {d}"
        );
    }
    // Plain user code: SEP-W5T / RO-09-1 locates the checker error at the
    // offending statement (the parser anchors every statement/expression).
    let t = text(&smc(&["check", "w5s_user_type_error.sm"]));
    assert!(
        t.contains("return type mismatch") && t.contains("at line 2:5"),
        "{t}"
    );
}

// ---- SEP-W5S / RO-09-2: canonical reparsable expansion ----

/// `smc expand` emits canonical source: hygiene marks are alpha-renamed to
/// fresh identifiers (`name__hK[_N]`, never an identifier the program
/// already uses), the export re-parses and runs with the same observable
/// output, and re-expanding it is a fixed point. `--debug` keeps the marks.
#[test]
fn canonical_expansion_round_trips_and_re_expansion_is_a_fixed_point() {
    let body = |o: &Output| {
        assert!(o.status.success(), "{}", text(o));
        let s = String::from_utf8_lossy(&o.stdout).into_owned();
        let cut = s.rfind("// expansion sha256:").expect("hash line");
        s[..cut].to_string()
    };
    let dir = std::env::temp_dir().join(format!("w5s_ro92_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for file in [
        "rules_ok.sm",
        "derive_ok.sm",
        "consts_ok.sm",
        "w5s_hygiene_collision.sm",
    ] {
        let canonical = body(&smc(&["expand", file]));
        assert!(!canonical.contains('#'), "{file}: {canonical}");
        assert!(!canonical.contains("macro_rules!") && !canonical.contains("derive_macro"));
        let out = dir.join(file);
        std::fs::write(&out, &canonical).unwrap();
        let out = out.to_str().unwrap();
        let (a, b) = (smc(&["run", file]), smc(&["run", out]));
        assert!(
            a.status.success() && b.status.success(),
            "{file}: {}",
            text(&b)
        );
        assert_eq!(a.stdout, b.stdout, "{file}");
        assert_eq!(body(&smc(&["expand", out])), canonical, "{file}");
    }
    // The debug view is distinct and shows the expansion-numbered marks.
    let debug = body(&smc(&["expand", "w5s_hygiene_collision.sm", "--debug"]));
    assert!(debug.contains("t#r1"), "{debug}");
    let canonical = body(&smc(&["expand", "w5s_hygiene_collision.sm"]));
    // User names are untouched; renames skip every taken name.
    for taken in [
        "let t__h0 = 1",
        "let t__h1 = 2",
        "let t__h1_1 = 3",
        "let t__h2 = 4",
    ] {
        assert_eq!(canonical.matches(taken).count(), 1, "{canonical}");
    }
    assert!(canonical.contains("let t__h1_2 = 100"), "{canonical}");
    assert!(canonical.contains("t__h1 + t__h3"), "{canonical}");
}

// ---- SEP-W5S / RO-09-3: structured typed carriers ----

/// Every field type and variant payload reaches a transformer as a preorder
/// node list (kind, name, arity): primitives, generic parameters, nominal
/// types, built-in constructors, tuples, closures and measured units, nested.
/// The transformer validates the forest property and each exact shape; a
/// shape mismatch is a located derive failure, not silent text.
#[test]
fn derive_carriers_are_structured_preorder_type_trees() {
    let o = smc(&["run", "w5s_derive_tree.sm"]);
    assert!(o.status.success(), "{}", text(&o));
    assert_eq!(
        String::from_utf8_lossy(&o.stdout)
            .lines()
            .collect::<Vec<_>>(),
        ["17", "2"]
    );
    // The carrier is deterministic: the same expansion every time.
    assert_eq!(
        smc(&["expand", "w5s_derive_tree.sm"]).stdout,
        smc(&["expand", "w5s_derive_tree.sm"]).stdout
    );
    // A wrong expectation about a carrier fails the derive at its invocation.
    let src = std::fs::read_to_string(fixtures().join("w5s_derive_tree.sm"))
        .unwrap()
        // A git worktree with core.autocrlf checks fixtures out as CRLF.
        .replace("\r\n", "\n");
    let bad = src.replace(
        "\"c= ctor:Option/1 named:Pair/0\"",
        "\"c= ctor:Option/1 prim:Pair/0\"",
    );
    assert_ne!(src, bad);
    let p = std::env::temp_dir().join(format!("w5s_ro93_{}.sm", std::process::id()));
    std::fs::write(&p, bad).unwrap();
    let t = text(&smc(&["run", p.to_str().unwrap()]));
    assert!(
        t.contains("expansion: derive(Shape) at") && t.contains("transformer 'shape_of'"),
        "{t}"
    );
}

/// Regression (found during RO-09-3): a trailing comma after the last member
/// is valid declaration syntax and derives accept it.
#[test]
fn derives_accept_a_trailing_member_comma() {
    let o = smc(&["run", "w5s_derive_trailing_comma.sm"]);
    assert!(o.status.success(), "{}", text(&o));
    assert!(text(&o).contains("Q { a: 1, b: 2 }"), "{}", text(&o));
}

// ---- SEP-W5S / RO-09-4: reflection without Show; generics; admission ----

/// Reflection is structural: a member whose type derives `Reflect` (no
/// `Show`) is rendered through its own carrier, generic types take one
/// rendering closure per parameter, and `types` carries each member's
/// declared type. A member whose type admitted neither `Show` nor `Reflect`
/// is `<opaque T: reason>`: its data never leaves through reflection.
/// SEP-W5T / RO-09-4: `Sequence(T)`/`Option(T)` of a renderable `T` render
/// structurally (`xs: [1, 2]`).
#[test]
fn structural_reflection_needs_no_show_and_hides_unadmitted_data() {
    let o = smc(&["run", "w5s_reflect_structural.sm"]);
    assert!(o.status.success(), "{}", text(&o));
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    assert_eq!(
        out.lines().collect::<Vec<_>>(),
        [
            "Outer { i: Inner { a: 7 }, s: <opaque Secret: no Show, Reflect or Codec>, xs: [1, 2] }",
            "Outer: i=Inner s=Secret xs=Sequence(i32)",
            "Box { v: yes, n: 3 }",
            "Tree::Node { 0: Inner { a: 1 }, 1: <opaque Secret: no Show, Reflect or Codec> }",
            "s = <opaque Secret: no Show, Reflect or Codec>",
        ]
    );
    assert!(!out.contains("1234") && !out.contains("99"), "{out}");
}

// ---- SEP-W5S / RO-09-5: tagged-union schemas are types ----

fn run_src(tag: &str, src: &str) -> Output {
    let p = std::env::temp_dir().join(format!("w5s_{tag}_{}.sm", std::process::id()));
    std::fs::write(&p, src).unwrap();
    smc(&["run", p.to_str().unwrap()])
}

/// A tagged-union schema is the nominal enum of the same name: one variant
/// per schema variant, payload = its fields in declaration order. Matches are
/// exhaustiveness-checked, payloads type-checked, identity is nominal, the
/// derives (Show = canonical encoding, Eq, Schema, Reflect) apply, and
/// versions are classified by the schema compatibility API.
#[test]
fn tagged_union_schemas_are_nominal_checked_exhaustive_and_versioned() {
    let o = smc(&["run", "schema_union_type.sm"]);
    assert!(o.status.success(), "{}", text(&o));
    let o = smc(&["run", "w5s_schema_union.sm"]);
    assert!(o.status.success(), "{}", text(&o));
    assert_eq!(
        String::from_utf8_lossy(&o.stdout)
            .lines()
            .collect::<Vec<_>>(),
        [
            "Click(1, 2) tag=0",
            "Key(4) tag=1",
            "Quit tag=2",
            "43",
            "enum Event { Click(i32, i32), Key(i32), Quit }",
            "Event::Click { x: 5, y: 6 }",
        ]
    );
    let src = std::fs::read_to_string(fixtures().join("w5s_schema_union.sm"))
        .unwrap()
        // A git worktree with core.autocrlf checks fixtures out as CRLF.
        .replace("\r\n", "\n");
    for (tag, bad, want) in [
        (
            "nonexh",
            src.replace("        Event::Quit => { return 0; }\n", ""),
            "non-exhaustive match for enum 'Event'; missing variants: Quit",
        ),
        (
            "payload",
            src.replace("Event::Key(4), Event::Quit]", "Event::Key(true), Event::Quit]"),
            "payload item 0: I32 vs Bool",
        ),
        (
            "arity",
            src.replace("[Event::Click(1, 2)", "[Event::Click(1)"),
            "expects 2 payload items, got 1",
        ),
        (
            "nominal",
            src.replace(
                "fn main() {",
                "enum Other { Click(i32, i32), Key(i32), Quit }\nfn main() {\n    let o: Event = Other::Key(1);",
            ),
            "Adt(Event) vs Adt(Other)",
        ),
    ] {
        assert_ne!(bad, src, "{tag}");
        let o = run_src(tag, &bad);
        assert!(!o.status.success() && text(&o).contains(want), "{tag}: {}", text(&o));
    }
    // Versioned compatibility of the same schema.
    let v1 = "wire schema Event version(1) { Click { x: i32 }, Quit {} }\nfn main() { return; }\n";
    let added = v1
        .replace("version(1)", "version(2)")
        .replace("Quit {} }", "Quit {}, Key { code: i32 } }");
    let changed = v1
        .replace("version(1)", "version(2)")
        .replace("Click { x: i32 }", "Click { x: bool }");
    use smc_cli::{
        classify_tagged_union_schema_compatibility as classify, SchemaCompatibilityKind as K,
    };
    assert_eq!(
        classify(v1, &added, "Event").unwrap().compatibility,
        K::Additive
    );
    assert_eq!(
        classify(v1, &changed, "Event").unwrap().compatibility,
        K::Breaking
    );
    assert!(
        classify(&added, v1, "Event").is_err(),
        "versions must increase"
    );
}

// ---- SEP-W5S / RO-09-6: compound units, minimal dimension algebra ----

/// Measured f64 `*`/`/` combine canonical unit exponents (`f64[m/s]`,
/// `f64[kg*m/s^2]`, `f64[m*s^-1]` = `f64[m/s]`); a plain f64 factor scales;
/// a dimensionless result is plain f64; conversions are explicit factors
/// (`f64[km] * f64[m/km]`). Mixed-unit +/-, %, i32 unit algebra, unnamed
/// result units, dimensionless and malformed annotations are rejected.
#[test]
fn compound_units_follow_a_minimal_dimension_algebra() {
    let o = smc(&["run", "w5s_units_ok.sm"]);
    assert!(o.status.success(), "{}", text(&o));
    // SEP-W5T / RO-09-6: the unnamed intermediate unit m*s is inferred.
    // Measured i32 follows the same algebra (i32[m] / i32[s] is i32[m/s]).
    for ok in ["w5s_units_unnamed.sm", "w5s_units_i32.sm"] {
        let u = smc(&["run", ok]);
        assert!(u.status.success(), "{ok}: {}", text(&u));
    }
    assert_eq!(
        String::from_utf8_lossy(&o.stdout)
            .lines()
            .collect::<Vec<_>>(),
        ["30", "3"]
    );
    for (file, want) in [
        ("w5s_units_bad_add.sm", "operator type mismatch"),
        ("w5s_units_mod.sm", "a remainder has no defined unit"),
        ("w5s_units_dimless.sm", "unit 'm/m' is dimensionless"),
        ("w5s_units_malformed.sm", "malformed exponent in unit 'm^x'"),
    ] {
        let t = compile_error(file);
        assert!(t.contains(want), "{file}: {t}");
    }
    // The canonical unit text is order-independent.
    let src = "fn f(a: f64[s^-1*m]) -> f64[m/s] { return a; }\nfn main() { return; }\n";
    let o = run_src("unit_canon", src);
    assert!(o.status.success(), "{}", text(&o));
}
