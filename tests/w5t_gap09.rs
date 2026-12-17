//! SEP-W5T / RO-09-5: reversible typed codec for records and tagged-union
//! schemas, and named structural reflection of schema payloads.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/w5r_meta")
}

fn smc(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_smc"))
        .current_dir(dir)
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

fn run_src(tag: &str, src: &str) -> Output {
    let dir = std::env::temp_dir().join(format!("w5t_gap09_{tag}_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("main.sm"), src).unwrap();
    smc(&dir, &["run", "main.sm"])
}

/// Runs a deliberately heavy limit test under an explicit trusted Step budget.
fn run_heavy(dir: &Path, file: &str) -> Output {
    smc(
        dir,
        &[
            "run",
            file,
            "--profile",
            "pure",
            "--root",
            ".",
            "--envelope",
            "trusted-compiler",
            "--max-steps",
            "20000000",
        ],
    )
}

#[test]
fn codec_input_size_is_bounded() {
    // The program asserts the exact refusal internally (application mode
    // does not echo print), so success means the limit fired.
    let o = run_heavy(&fixtures(), "w5t_codec_oversize.sm");
    assert!(o.status.success(), "{}", text(&o));
}

#[test]
fn codec_round_trips_exactly_and_rejects_malformed_input() {
    let o = smc(&fixtures(), &["run", "w5t_codec.sm"]);
    assert!(o.status.success(), "{}", text(&o));
    let t = text(&o);
    for want in [
        "ok <Msg@3#0:t3:ann<Point@0#0:i3;i-4;>>",
        "ok <Msg@3#0:t0:<Point@0#0:i2147483647;i-2147483648;>>",
        "ok <Msg@3#0:t8:a>b;c:<d<Point@0#0:i0;i0;>>",
        "ok <Msg@3#1:b1;>",
        "ok <Msg@3#1:b0;>",
        "ok <Msg@3#2:i-7;>",
        "ok <Msg@3#3:>",
        "truncated: codec: truncated input at byte 12",
        "empty: codec: truncated input at byte 0",
        "unknown tag: codec: unknown tag 9 for Msg at byte 0",
        "old version: codec: version mismatch for Msg: expected 3, found 2 at byte 5",
        "wrong type: codec: expected a value of type Msg at byte 1",
        "wrong field type: codec: malformed input at byte 9",
        "wrong arity: codec: malformed input at byte 12",
        "trailing: codec: trailing bytes at byte 10",
        "leading zero: codec: non-canonical leading zero at byte 10",
        "minus zero: codec: non-canonical -0 at byte 11",
        "overflow: codec: integer out of range at byte 10",
        "text too long: codec: truncated text at byte 13",
        "bad nested: codec: malformed input at byte 29",
    ] {
        assert!(t.contains(want), "missing {want:?} in {t}");
    }
}

#[test]
fn schema_payloads_reflect_by_name_and_codec_types_render_structurally() {
    let t = text(&smc(&fixtures(), &["run", "w5t_codec.sm"]));
    assert!(
        t.contains("Msg::Move { who: bo, to: <Point@0#0:i1;i2;> }"),
        "{t}"
    );
    assert!(t.contains("field n = 5"), "{t}");
    assert!(!t.contains("opaque"), "{t}");
}

#[test]
fn codec_refuses_types_outside_its_domain() {
    for (tag, src, want) in [
        (
            "not_opted_in",
            "record Secret { k: i32 }\nderive(Codec)\nrecord P { s: Secret }\nfn main() { return; }\n",
            "field 's' has type 'Secret', outside the codec domain",
        ),
        (
            "seq_of_secret",
            "record Secret { k: i32 }\nderive(Codec)\nenum E { A(Sequence(Secret)) }\nfn main() { return; }\n",
            "payload 0 of variant 'A' has type 'Secret', outside the codec domain",
        ),
        (
            "map",
            "derive(Codec)\nrecord P { m: Map(i32, i32) }\nfn main() { return; }\n",
            "field 'm' has type 'Map(i32, i32)', outside the codec domain",
        ),
        (
            "generic_arg_not_opted_in",
            "record Secret { k: i32 }\nderive(Codec)\nrecord Box<T> { v: T }\nderive(Codec)\nrecord P { b: Box<Secret> }\nfn main() { return; }\n",
            "field 'b' has type 'Secret', outside the codec domain",
        ),
        (
            "generic_arity",
            "derive(Codec)\nrecord Box<T> { v: T }\nderive(Codec)\nrecord P { b: Box<i32, i32> }\nfn main() { return; }\n",
            "field 'b' has type 'Box<i32, i32>', outside the codec domain",
        ),
        (
            "closure",
            "derive(Codec)\nrecord P { f: Closure((i32) -> i32) }\nfn main() { return; }\n",
            "outside the codec domain",
        ),
    ] {
        let o = run_src(tag, src);
        assert!(!o.status.success(), "{tag}: {}", text(&o));
        assert!(text(&o).contains(want), "{tag}: {}", text(&o));
    }
}

/// RO-09-5: f64 (exact, canonical, signed zero and NaN), Sequence, nested
/// data and generic instantiations round-trip; non-canonical and malformed
/// input is rejected with a reason (asserted inside the program).
#[test]
fn codec_f64_sequence_and_generic_instantiations_round_trip() {
    let o = run_heavy(&fixtures(), "w5t_codec_typed.sm");
    assert!(o.status.success(), "{}", text(&o));
}

/// Expansion identity: programs inside the original Codec domain, and units
/// programs without transitive conversions, expand byte-for-byte as at
/// 4f36fc5 (goldens produced by that build's `smc expand`).
#[test]
fn codec_and_units_expansion_is_unchanged_for_the_original_domain() {
    for (src, golden) in [
        ("w5t_codec_ident.sm", "w5t_codec_ident.expand.golden"),
        ("w5t_units_conv.sm", "w5t_units_conv.expand.golden"),
    ] {
        let o = smc(&fixtures(), &["expand", src]);
        assert!(o.status.success(), "{}", text(&o));
        let want = std::fs::read_to_string(fixtures().join(golden)).unwrap();
        assert_eq!(
            String::from_utf8_lossy(&o.stdout)
                .replace("\r\n", "\n")
                .trim_end(),
            want.replace("\r\n", "\n").trim_end(),
            "{src}"
        );
    }
}

#[test]
fn codec_nesting_is_bounded() {
    // 66 record types chained by fields: the canonical encoding nests 66 deep,
    // beyond the decoder's limit of 64.
    let mut src = String::new();
    for i in 0..66 {
        src.push_str(&format!("derive(Codec)\nrecord T{i} {{ x: T{} }}\n", i + 1));
    }
    src.push_str("derive(Codec)\nrecord T66 { x: i32 }\n");
    let mut val = "T66 { x: 1 }".to_string();
    for i in (0..66).rev() {
        val = format!("T{i} {{ x: {val} }}");
    }
    src.push_str(&format!(
        "fn main() {{ let s = T0_encode({val}); match T0_decode(s) {{ Result::Ok(v) => {{ assert(false); }} Result::Err(e) => {{ assert(text_find(e, \"codec: nesting deeper than 64\") != Option::None); }} }} match T2_decode(T2_encode(T2 {{ x: T3 {{ x: T4 {{ x: T5 {{ x: T6 {{ x: T7 {{ x: T8 {{ x: T9 {{ x: T10 {{ x: T11 {{ x: T12 {{ x: T13 {{ x: T14 {{ x: T15 {{ x: T16 {{ x: T17 {{ x: T18 {{ x: T19 {{ x: T20 {{ x: T21 {{ x: T22 {{ x: T23 {{ x: T24 {{ x: T25 {{ x: T26 {{ x: T27 {{ x: T28 {{ x: T29 {{ x: T30 {{ x: T31 {{ x: T32 {{ x: T33 {{ x: T34 {{ x: T35 {{ x: T36 {{ x: T37 {{ x: T38 {{ x: T39 {{ x: T40 {{ x: T41 {{ x: T42 {{ x: T43 {{ x: T44 {{ x: T45 {{ x: T46 {{ x: T47 {{ x: T48 {{ x: T49 {{ x: T50 {{ x: T51 {{ x: T52 {{ x: T53 {{ x: T54 {{ x: T55 {{ x: T56 {{ x: T57 {{ x: T58 {{ x: T59 {{ x: T60 {{ x: T61 {{ x: T62 {{ x: T63 {{ x: T64 {{ x: T65 {{ x: T66 {{ x: 1 }} }} }} }} }} }} }} }} }} }} }} }} }} }} }} }} }} }} }} }} }} }} }} }} }} }} }} }} }} }} }} }} }} }} }} }} }} }} }} }} }} }} }} }} }} }} }} }} }} }} }} }} }} }} }} }} }} }} }} }} }} }} }} }} }})) {{ Result::Ok(v) => {{ assert(T2_encode(v) != \"\"); }} Result::Err(e) => {{ assert(false); }} }} return; }}\n"
    ));
    let dir = std::env::temp_dir().join(format!("w5t_gap09_depth_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("main.sm"), &src).unwrap();
    let o = run_heavy(&dir, "main.sm");
    // Asserted inside the program: depth 66 is refused, depth 64 decodes.
    assert!(o.status.success(), "{}", text(&o));
}

// ── RO-09-6: unit algebra on every measured carrier, inference, conversions ──

#[test]
fn units_infer_derived_units_and_convert_with_declared_policies() {
    let o = smc(&fixtures(), &["run", "w5t_units_conv.sm"]);
    assert!(o.status.success(), "{}", text(&o));
    let out = String::from_utf8_lossy(&o.stdout);
    assert_eq!(
        out.lines().collect::<Vec<_>>(),
        [
            "units version(2) { km = 1000 m; mm = 1/1000 m; h = 3600 s; }",
            "7001 m is not a whole km",
            "units ok"
        ]
    );
}

#[test]
fn units_integer_and_fx_algebra_runs_with_each_carrier_contract() {
    let src = "fn main() {
    let n: i32[m] = 7;
    let k: i32[s] = 3;
    let q: i32[m] = (n * k) / k;
    assert(q == n);
    assert(-n + n * 2 == n);
    let u: u32[m] = 9u32;
    let w: u32[m] = 4u32;
    let uu: u32[m] = (u * w) / w;
    assert(uu == u);
    let five: u32[m] = 5u32;
    assert(u - w == five);
    let f: fx[m] = 1.5fx;
    let g: fx[s] = 2.0fx;
    let r: fx[m] = f * g / g;
    assert(r == f);
    assert(-f + f + f == f);
    print(\"ok\");
    return;
}
";
    let o = run_src("units_alg", src);
    assert!(o.status.success(), "{}", text(&o));
}

#[test]
fn units_overflow_follows_the_carrier_policy() {
    // i32 conversion: an exact back-division check refuses a wrapped product.
    let o = run_src(
        "units_ovf_i32",
        "units version(1) { km = 1000 m; }\nfn main() { let n: i32[km] = 3000000; let m = convert_km_to_m_i32(n); return; }\n",
    );
    assert!(
        !o.status.success() && text(&o).contains("assertion failed"),
        "{}",
        text(&o)
    );
    // u32 conversion and measured u32 arithmetic trap natively.
    let o = run_src(
        "units_ovf_u32",
        "units version(1) { km = 1000 m; }\nfn main() { let n: u32[km] = 5000000u32; let m = convert_km_to_m_u32(n); return; }\n",
    );
    assert!(text(&o).contains("ArithmeticOverflow"), "{}", text(&o));
    let o = run_src(
        "units_ovf_u32b",
        "fn main() { let a: u32[m] = 1u32; let b: u32[m] = 2u32; let c = a - b; return; }\n",
    );
    assert!(text(&o).contains("ArithmeticOverflow"), "{}", text(&o));
    // fx conversion traps on overflow.
    let o = run_src(
        "units_ovf_fx",
        "units version(1) { km = 1000 m; }\nfn main() { let n: fx[km] = 2147483.0fx; let m = convert_km_to_m_fx(n); return; }\n",
    );
    assert!(text(&o).contains("ArithmeticOverflow"), "{}", text(&o));
}

#[test]
fn units_reject_incoherent_programs() {
    let cases: &[(&str, &str, &str)] = &[
        (
            "incompat",
            "units version(1) { km = 1000 m; h = 3600 s; }\nfn main() { let t: f64[h] = 1.0; let x = convert_km_to_m(t); return; }\n",
            "expected Measured(F64, km)",
        ),
        (
            "mixed",
            "fn main() { let a: i32[m] = 7; let b: f64[s] = 2.0; let c = a * b; return; }\n",
            "operator type mismatch",
        ),
        (
            "mod",
            "fn main() { let a: i32[m] = 7; let b: i32[m] = 2; let c = a % b; return; }\n",
            "a remainder has no defined unit",
        ),
        (
            "u32neg",
            "fn main() { let a: u32[m] = 7u32; let c = -a; return; }\n",
            "unsupported",
        ),
        (
            "addunits",
            "fn main() { let a: i32[m] = 7; let b: i32[s] = 2; let c = a + b; return; }\n",
            "mismatch",
        ),
        (
            "wrongresult",
            "fn main() { let a: fx[m] = 1.0fx; let b: fx[m] = a * a; return; }\n",
            "m^2",
        ),
        (
            "twice",
            "units version(1) { km = 1000 m; }\nunits version(2) { mi = 1609 m; }\nfn main() { return; }\n",
            "at most one units block",
        ),
        (
            "dup",
            "units version(1) { km = 1000 m; km = 1 m; }\nfn main() { return; }\n",
            "'km' is defined twice",
        ),
        (
            "self",
            "units version(1) { m = 2 m; }\nfn main() { return; }\n",
            "in terms of itself",
        ),
        (
            "zero",
            "units version(1) { km = 0 m; }\nfn main() { return; }\n",
            "a factor must be an integer",
        ),
        (
            "huge",
            "units version(1) { km = 1000000001 m; }\nfn main() { return; }\n",
            "a factor must be an integer",
        ),
        (
            "malformed",
            "units version(1) { km = 1000; }\nfn main() { return; }\n",
            "units: expected",
        ),
        (
            "badversion",
            "units version(x) { km = 1000 m; }\nfn main() { return; }\n",
            "units version must be a u32",
        ),
        (
            "nofx",
            "units version(1) { yd = 9144/10000 m; }\nfn main() { let a: fx[yd] = 1.0fx; let b = convert_yd_to_m_fx(a); return; }\n",
            "convert_yd_to_m_fx",
        ),
        (
            "noint",
            "units version(1) { mm = 1/1000 m; }\nfn main() { let a: i32[mm] = 1; let b = convert_mm_to_m_i32(a); return; }\n",
            "convert_mm_to_m_i32",
        ),
    ];
    for (tag, src, want) in cases {
        let o = run_src(&format!("units_bad_{tag}"), src);
        assert!(!o.status.success(), "{tag} must be rejected: {}", text(&o));
        assert!(text(&o).contains(want), "{tag}: {}", text(&o));
    }
}

/// RO-09-6: conversions compose transitively and exactly along definition
/// chains (one rounding for f64, exact integer factors for i32/u32); only
/// pairs the program names are generated, and a program's own function of
/// the same name wins.
#[test]
fn units_transitive_chains_compose_exactly() {
    let src = "units version(3) { hm = 100 m; km = 10 hm; cm = 1/100 m; }
fn main() {
    let a: i32[km] = 3;
    let b = convert_km_to_m_i32(a);
    let three_k: i32[m] = 3000;
    assert(b == three_k);
    let c = convert_km_to_cm_i32(a);
    let cc: i32[cm] = 300000;
    assert(c == cc);
    let f: f64[km] = 1.5;
    let g = convert_km_to_cm(f);
    let gg: f64[cm] = 150000.0;
    assert(g == gg);
    // One rounding: the f64 factor is the correctly rounded 1/100000, so
    // 1 cm converts to exactly the literal 0.00001 km.
    let one: f64[cm] = 1.0;
    let k = convert_cm_to_km(one);
    let kk: f64[km] = 0.00001;
    assert(k == kk);
    print(units_table());
    return;
}
";
    let o = run_src("units_chain", src);
    assert!(o.status.success(), "{}", text(&o));
    // The canonical table lists only the declared definitions.
    assert!(
        text(&o).contains("units version(3) { hm = 100 m; km = 10 hm; cm = 1/100 m; }"),
        "{}",
        text(&o)
    );
    let own = "units version(1) { km = 1000 m; cm = 1/100 m; }
fn convert_km_to_cm(x: f64[km]) -> f64[cm] { let k: f64[cm/km] = 7.0; return x * k; }
fn main() { let a: f64[km] = 1.0; let b = convert_km_to_cm(a); let w: f64[cm] = 7.0; assert(b == w); return; }
";
    let o = run_src("units_chain_own", own);
    assert!(o.status.success(), "{}", text(&o));
}

#[test]
fn units_chains_reject_cycles_dimensions_and_inexact_factors() {
    let cases: &[(&str, &str, &str)] = &[
        (
            "cycle",
            "units version(1) { a = 2 b; b = 3 c; c = 5 a; }\nfn main() { return; }\n",
            "units: cycle",
        ),
        (
            "dimension",
            "units version(1) { km = 1000 m; h = 3600 s; }\nfn main() { let x: f64[km] = 1.0; let y = convert_km_to_h(x); return; }\n",
            "different base units",
        ),
        (
            "inexact",
            "units version(1) { a = 1000000000 b; b = 1000000000 c; c = 1000000000 d; }\nfn main() { let x: f64[a] = 1.0; let y = convert_a_to_d(x); return; }\n",
            "beyond 2^53",
        ),
        (
            "range",
            "units version(1) { a = 1000000 b; b = 10000 c; }\nfn main() { let x: f64[a] = 1.0; let y = convert_a_to_c(x); return; }\n",
            "outside [1e-9, 1e9]",
        ),
        (
            "unnamed",
            "units version(1) { hm = 100 m; km = 10 hm; }\nfn main() { let x: i32[m] = 1; let y = convert_m_to_km_i32(x); return; }\n",
            "convert_m_to_km_i32",
        ),
    ];
    for (tag, src, want) in cases {
        let o = run_src(&format!("units_chain_bad_{tag}"), src);
        assert!(!o.status.success(), "{tag} must be rejected: {}", text(&o));
        assert!(text(&o).contains(want), "{tag}: {}", text(&o));
    }
}

// ── RO-09-1/3/4: located checker diagnostics; structural reflection ──

fn check_src(tag: &str, file: &str, src: &str) -> String {
    let dir = std::env::temp_dir().join(format!("w5t_gap09_{tag}_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(file), src).unwrap();
    text(&smc(&dir, &["check", file]))
}

#[test]
fn checker_diagnostics_are_located_at_the_offending_construct() {
    // Each case: source, expected "line:col" (the statement or expression
    // that is wrong; never the previous line's end, never unlocated).
    let cases: &[(&str, &str, &str)] = &[
        ("assert", "fn main() {\n    let a: i32 = 1;\n    assert(a + 1);\n    return;\n}\n", "at line 3:5"),
        ("print", "fn main() {\n    print(42);\n    return;\n}\n", "at line 2:5"),
        ("printcrlf", "fn main() {\r\n    print(42);\r\n    return;\r\n}\r\n", "at line 2:5"),
        ("cmp", "fn main() {\n    let c: bool = 1 < true;\n    return;\n}\n", "at line 2:19"),
        ("cont", "fn main() {\n    continue;\n}\n", "at line 2:5"),
        ("ret", "fn f() -> i32 {\n    return true;\n}\nfn main() { return; }\n", "at line 2:"),
        ("unit", "fn main() {\n    let a: i32[m] = 7;\n    let b: i32[m] = 2;\n    let c = a % b;\n    return;\n}\n", "at line 4:"),
    ];
    for (tag, src, want) in cases {
        let t = check_src(&format!("loc_{tag}"), "main.sm", src);
        assert!(t.contains(want), "{tag}: {t}");
        assert!(!t.contains("location unavailable"), "{tag}: {t}");
    }
    // An error inside an imported helper module is located in that module.
    let dir = std::env::temp_dir().join(format!("w5t_gap09_loc_import_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("lib.sm"),
        "fn score(x: i32) -> i32 {\n    let a: i32 = 1;\n    assert(a + 1);\n    return x;\n}\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("main.sm"),
        "Import \"lib.sm\"\n\nfn main() {\n    let q: i32 = score(1);\n    return;\n}\n",
    )
    .unwrap();
    let t = text(&smc(&dir, &["check", "main.sm"]));
    assert!(t.contains("at line 3:5 in lib.sm"), "{t}");
    // A whole-program property has no single location and says so.
    let t = check_src("loc_nomain", "main.sm", "fn helper() { return; }\n");
    assert!(
        t.contains("program must define fn main()") && t.contains("location unavailable"),
        "{t}"
    );
}

#[test]
fn reflection_renders_composites_structurally_and_withholds_with_a_reason() {
    let src = "record Secret { key: i32 }
derive(Reflect) record Inner { a: i32 }
derive(Reflect) record Outer { xs: Sequence(i32), ys: Sequence(Inner), o: Option(Sequence(i32)), n: Option(i32), q: Option(Secret), s: Secret }
derive(Reflect) record Bag<T> { items: Sequence(T), first: Option(T) }
fn main() {
    let o = Outer { xs: [1, 2], ys: [Inner { a: 3 }], o: Option::Some([5, 6]), n: Option::None, q: Option::Some(Secret { key: 99 }), s: Secret { key: 1234 } };
    let want: text = \"Outer { xs: [1, 2], ys: [Inner { a: 3 }], o: Some([5, 6]), n: None, q: <opaque Option(Secret): no Show, Reflect or Codec>, s: <opaque Secret: no Show, Reflect or Codec> }\";
    assert(reflected_text(Outer_reflect(o)) == want);
    let b = Bag { items: [true, false], first: Option::Some(true) };
    assert(reflected_text(Bag_reflect(b, (x => if x { \"Y\" } else { \"N\" }))) == \"Bag { items: [Y, N], first: Some(Y) }\");
    return;
}
";
    let o = run_src("refl_composite", src);
    assert!(o.status.success(), "{}", text(&o));
}

// ── S12 GAP-09 hardening: RO-09-1/2/3/5/6 defect & edge-case regressions ──

#[test]
fn ro09_1_unused_derive_macro_no_panic_non_line1_nofn_and_fallback() {
    // 1. Unused `derive_macro` whose transformer has a type error must produce
    //    a normal compile diagnostic (never panic in `expand_user_derives`).
    let unused_err = "derive_macro Unused = bad_xf;
fn bad_xf(item: DeriveItem) -> text {
    return 123;
}
fn main() { return; }
";
    let t = check_src("unused_derive_err", "main.sm", unused_err);
    assert!(
        !t.contains("panicked")
            && (t.contains("return") || t.contains("type") || t.contains("E0201")),
        "{t}"
    );
    assert!(
        t.contains("at line 3:"),
        "expected real transformer line 3: {t}"
    );

    // 2. Unused `derive_macro` with a valid transformer compiles cleanly.
    let unused_ok = "derive_macro Unused = ok_xf;
fn ok_xf(item: DeriveItem) -> text {
    return \"\";
}
fn main() { return; }
";
    let o = run_src("unused_derive_ok", unused_ok);
    assert!(o.status.success(), "{}", text(&o));

    // 3. `derive_macro` on line 4 whose transformer is not a function must point
    //    at line 4 (never fabricated pos 0 / line 1).
    let non_line1_nofn = "// line 1
// line 2
record Placeholder { x: i32 }
derive_macro Bad = not_a_fn;
fn main() { return; }
";
    let t = check_src("non_line1_nofn", "main.sm", non_line1_nofn);
    assert!(
        t.contains("derive_macro transformer 'not_a_fn' is not a function"),
        "{t}"
    );
    let want_pos = non_line1_nofn.find("derive_macro").unwrap();
    assert!(want_pos > 0);
    assert!(
        t.contains(&format!("at {want_pos}:")) || t.contains("at line 4:1"),
        "expected exact decl position (byte {want_pos} / line 4:1), not pos 0: {t}"
    );

    // 4. Unlocated checker failure inside generated derive code hits the
    //    truthful fallback ("generated position unavailable") without inventing
    //    a line inside the generated text.
    let fallback_src = "derive_macro DupFn = make_dup;
fn make_dup(item: DeriveItem) -> text {
    return \"fn collide() -> i32 { return 1; }\";
}
fn collide() -> i32 { return 0; }
derive(DupFn) record Sample { a: i32 }
fn main() { return; }
";
    let t = check_src("derive_unlocated_fallback", "main.sm", fallback_src);
    assert!(
        t.contains("derive(DupFn) for 'Sample'") && t.contains("duplicate function"),
        "{t}"
    );
    assert!(
        t.contains("generated position unavailable") && !t.contains("generated line "),
        "{t}"
    );
}

#[test]
fn ro09_2_v1_macro_canonical_export_round_trips_and_macro_rules_field_hygiene() {
    // 1. v1 `macro` canonical `smc expand` output must have no `#mK` leaks,
    //    preserve collision-free hygiene, compile/run identically, and be a
    //    fixed point under re-expansion.
    let dir = std::env::temp_dir().join(format!("w5t_gap09_v1_canon_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = "macro twice(x) { let t = x; t + t }
fn main() {
    let t: i32 = 5;
    let t__h1: i32 = 100;
    let r: i32 = twice!(t + 1);
    assert(r == 12);
    assert(t__h1 == 100);
    return;
}
";
    std::fs::write(dir.join("orig.sm"), src).unwrap();
    let r_orig = smc(&dir, &["run", "orig.sm"]);
    assert!(r_orig.status.success(), "{}", text(&r_orig));

    let exp1 = smc(&dir, &["expand", "orig.sm"]);
    assert!(exp1.status.success(), "{}", text(&exp1));
    let out1 = String::from_utf8_lossy(&exp1.stdout).to_string();
    assert!(
        !out1.contains('#'),
        "canonical v1 macro export leaked '#': {out1}"
    );
    assert!(
        out1.contains("t__h1_1"),
        "expected collision-avoiding alpha rename: {out1}"
    );

    let body1: String = out1
        .lines()
        .filter(|l| !l.starts_with("// expansion sha256:"))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(dir.join("roundtrip.sm"), format!("{body1}\n")).unwrap();
    let r_rt = smc(&dir, &["run", "roundtrip.sm"]);
    assert!(
        r_rt.status.success(),
        "roundtrip failed:\n{body1}\n{}",
        text(&r_rt)
    );

    let exp2 = smc(&dir, &["expand", "roundtrip.sm"]);
    assert!(exp2.status.success(), "{}", text(&exp2));
    let out2 = String::from_utf8_lossy(&exp2.stdout).to_string();
    assert_eq!(out1, out2, "canonical expansion must be a fixed point");

    // `--debug` retains the `#m` hygiene marks.
    let dbg = smc(&dir, &["expand", "orig.sm", "--debug"]);
    assert!(dbg.status.success(), "{}", text(&dbg));
    assert!(String::from_utf8_lossy(&dbg.stdout).contains("#m1"));

    // 2. `macro_rules!` local binding must not rename `.field` accesses or
    //    record-literal field names matching the local name.
    let field_hygiene = "record Pt { v: i32 }
macro_rules! bump_v {
    ($p:expr) => { let v: i32 = $p.v + 1; let q = Pt { v: v }; q.v };
}
fn main() {
    let p = Pt { v: 41 };
    let ans: i32 = bump_v!(p);
    assert(ans == 42);
    return;
}
";
    let o = run_src("rules_field_hygiene", field_hygiene);
    assert!(o.status.success(), "{}", text(&o));

    // 3. `macro_rules!` local closure binding invoked via `f(...)` must keep
    //    hygiene and invoke the local closure, never a same-named caller `fn f`.
    let closure_hygiene = "fn f(x: i32) -> i32 { return x + 1000; }
macro_rules! apply_local {
    ($v:expr) => { let f: Closure(i32 -> i32) = (a => a + 1); f($v) };
}
fn main() {
    let ans: i32 = apply_local!(41);
    assert(ans == 42);
    assert(f(1) == 1001);
    return;
}
";
    let o = run_src("rules_closure_hygiene", closure_hygiene);
    assert!(o.status.success(), "{}", text(&o));
}

#[test]
fn ro09_3_derive_macro_decl_negatives_and_1mib_bound() {
    // 1. Malformed `derive_macro` syntax.
    let t = check_src(
        "dm_syntax",
        "main.sm",
        "derive_macro Broken;\nfn main() { return; }\n",
    );
    assert!(
        t.contains("expected 'derive_macro Name = transformer;'"),
        "{t}"
    );

    // 2. Built-in derive redeclaration.
    let t = check_src(
        "dm_builtin",
        "main.sm",
        "derive_macro Show = f;\nfn f(i: DeriveItem) -> text { return \"\"; }\nfn main() { return; }\n",
    );
    assert!(t.contains("'Show' is a built-in derive"), "{t}");

    // 3. Duplicate `derive_macro`.
    let t = check_src(
        "dm_dup",
        "main.sm",
        "derive_macro X = f;\nderive_macro X = f;\nfn f(i: DeriveItem) -> text { return \"\"; }\nfn main() { return; }\n",
    );
    assert!(t.contains("derive_macro 'X' is declared twice"), "{t}");

    // 4. `MAX_DERIVED_BYTES` (1 MiB) bound enforced cleanly without blowing
    //    the VM Step quota or 1022-byte literal cap: double a 1000-byte string
    //    5 times (~32 KiB, ~62k Steps < 100k limit) across 34 uses (> 1 MiB).
    let chunk = format!("// {}", "a".repeat(997));
    let mut oversize = format!(
        "derive_macro Huge = make_huge;\n\
fn make_huge(item: DeriveItem) -> text {{\n\
    let mut s: text = \"{chunk}\";\n\
    let mut i: i32 = 0;\n\
    while i < 5 {{\n\
        s = s + s;\n\
        i = i + 1;\n\
    }}\n\
    return s;\n\
}}\n"
    );
    for k in 0..34 {
        oversize.push_str(&format!("derive(Huge) record R{k} {{ x: i32 }}\n"));
    }
    oversize.push_str("fn main() { return; }\n");
    let t = check_src("dm_1mib", "main.sm", &oversize);
    assert!(
        t.contains("generated code exceeds the 1 MiB bound"),
        "expected exact 1 MiB bound error, got: {t}"
    );
}

#[test]
fn ro09_5_codec_f64_byte_offsets_nested_generic_and_edge_negatives() {
    // 1. `f64` decoder errors carry exact outer-string byte offsets, plus
    //    `malformed bool` (`b2;`), non-char-boundary UTF-8 text (`t1:é`),
    //    and direct nested generic codec calls (`Box__Seq__i32`, `Box__Box__i32`).
    let src = "derive(Codec) record FVal { x: f64 }
derive(Codec) record BVal { b: bool, t: text }
derive(Codec) record Box<T> { v: T }
fn assert_err_eq(r: Result(FVal, text), want: text) {
    match r {
        Result::Ok(_) => { assert(false); }
        Result::Err(m) => {
            assert(m == want);
        }
    }
    return;
}
fn main() {
    // Header `<FVal@0#0:` is 10 bytes, `f` is at byte 10, f64 body starts at byte 11.
    assert_err_eq(FVal_decode(\"<FVal@0#0:f*0000000000000p0;>\"), \"codec: malformed f64 sign at byte 11\");
    assert_err_eq(FVal_decode(\"<FVal@0#0:f+00Z0000000000p0;>\"), \"codec: malformed f64 digit at byte 14\");
    assert_err_eq(FVal_decode(\"<FVal@0#0:f+0000000000000x0;>\"), \"codec: malformed f64 exponent at byte 25\");
    assert_err_eq(FVal_decode(\"<FVal@0#0:f+0000000000000p;>\"), \"codec: expected a digit at byte 26\");
    assert_err_eq(FVal_decode(\"<FVal@0#0:f+0000000000000p9999;>\"), \"codec: f64 exponent out of range at byte 26\");

    // Malformed bool (`b2;`) carries byte offset (`<BVal@0#0:` is 10 bytes, `b` at 10, `2` at 11).
    match BVal_decode(\"<BVal@0#0:b2;t0:>\") {
        Result::Ok(_) => { assert(false); }
        Result::Err(m) => {
            assert(m == \"codec: malformed bool at byte 11\");
        }
    }

    // UTF-8 non-character-boundary text length (`é` is 2 bytes, length 1 splits it).
    match BVal_decode(\"<BVal@0#0:b1;t1:é>\") {
        Result::Ok(_) => { assert(false); }
        Result::Err(m) => {
            assert(m == \"codec: text length does not end on a character boundary at byte 16\");
        }
    }

    // Direct nested generic codec instantiations (`Box__Seq__i32` & `Box__Box__i32`).
    let bs = Box { v: [10, 20, 30] };
    let es = Box__Seq__i32_encode(bs);
    match Box__Seq__i32_decode(es) {
        Result::Ok(d) => { assert(Box__Seq__i32_encode(d) == es); }
        Result::Err(_) => { assert(false); }
    }
    let bb = Box { v: Box { v: 77 } };
    let eb = Box__Box__i32_encode(bb);
    match Box__Box__i32_decode(eb) {
        Result::Ok(d) => { assert(d.v.v == 77); assert(Box__Box__i32_encode(d) == eb); }
        Result::Err(_) => { assert(false); }
    }
    return;
}
";
    let o = run_src("codec_f64_nested_utf8", src);
    assert!(o.status.success(), "{}", text(&o));

    // 2. Sequence nesting exceeding `CODEC_MAX_DEPTH` (64) is rejected cleanly.
    let seq_depth_src = "derive(Codec) record Node { xs: Sequence(Node) }
fn main() {
    let mut s: text = \"<Node@0#0:s0:>\";
    let mut i: i32 = 0;
    while i < 34 {
        s = \"<Node@0#0:s1:\" + s + \">\";
        i = i + 1;
    }
    match Node_decode(s) {
        Result::Ok(_) => { assert(false); }
        Result::Err(m) => {
            print(m);
        }
    }
    return;
}
";
    let o = run_src("codec_seq_depth", seq_depth_src);
    let out = text(&o);
    assert!(
        o.status.success() && out.contains("nesting deeper than 64") && out.contains("at byte "),
        "{out}"
    );
}

#[test]
fn ro09_6_measured_ordering_all_carriers_exponent_overflow_and_inference_bound() {
    // 1. Live measured ordering tests across i32[m], f64[m] (incl. NaN), and fx[m].
    let order_src = "fn main() {
    let a: i32[m] = -3;
    let b: i32[m] = 5;
    assert(a < b);
    assert(a <= b);
    assert(b > a);
    assert(b >= a);
    assert(!(b < a));

    let fa: f64[m] = 1.5;
    let fb: f64[m] = 2.5;
    let zero: f64 = 0.0;
    let fnan: f64[m] = fa * (zero / zero);
    assert(fa < fb);
    assert(fa <= fb);
    assert(fb > fa);
    assert(fb >= fa);
    assert(!(fnan < fb));
    assert(!(fnan <= fb));
    assert(!(fnan > fb));
    assert(!(fnan >= fb));
    assert(!(fa < fnan));

    let xa: fx[m] = 1.250fx;
    let xb: fx[m] = 2.500fx;
    assert(xa < xb);
    assert(xa <= xb);
    assert(xb > xa);
    assert(xb >= xa);
    assert(!(xb < xa));
    return;
}
";
    let o = run_src("units_order_all_carriers", order_src);
    assert!(o.status.success(), "{}", text(&o));

    // 2. Unit exponent overflow in multiplication (`measured_product`) and parsing
    //    (`i32::MIN`) must be compile errors (never silent saturation or panic).
    let mul_overflow = "fn main() {
    let a: f64[m^2000000000] = 2.0;
    let b: f64[m^2000000000] = 3.0;
    let c = a * b;
    return;
}
";
    let t = check_src("units_mul_overflow", "main.sm", mul_overflow);
    assert!(
        t.contains("unit exponent overflow") && !t.contains("panicked"),
        "{t}"
    );

    let min_exp = "fn main() {
    let a: f64[m^-2147483648] = 1.0;
    return;
}
";
    let t = check_src("units_min_exp", "main.sm", min_exp);
    assert!(
        t.contains("unit exponent overflow") && !t.contains("panicked"),
        "{t}"
    );

    // 3. `MAX_INFERRED_UNITS` (256) bound enforced cleanly.
    let mut chain = String::from("fn main() {\n    let v0: f64[m] = 1.0;\n");
    for k in 1..=258 {
        chain.push_str(&format!("    let v{k} = v{} * v0;\n", k - 1));
    }
    chain.push_str("    return;\n}\n");
    let t = check_src("units_infer_bound", "main.sm", &chain);
    assert!(
        t.contains("could not be inferred within the unit-inference bound"),
        "{t}"
    );
}
