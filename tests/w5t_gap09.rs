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
            "generic",
            "derive(Codec)\nrecord Box<T> { v: T }\nfn main() { return; }\n",
            "derive(Codec) for 'Box': Codec does not support generic types",
        ),
        (
            "float",
            "derive(Codec)\nrecord P { x: f64 }\nfn main() { return; }\n",
            "field 'x' has type 'f64', outside the codec domain",
        ),
        (
            "not_opted_in",
            "record Secret { k: i32 }\nderive(Codec)\nrecord P { s: Secret }\nfn main() { return; }\n",
            "field 's' has type 'Secret', outside the codec domain",
        ),
        (
            "seq",
            "derive(Codec)\nenum E { A(Sequence(i32)) }\nfn main() { return; }\n",
            "payload 0 of variant 'A' has type 'Sequence(i32)', outside the codec domain",
        ),
    ] {
        let o = run_src(tag, src);
        assert!(!o.status.success(), "{tag}: {}", text(&o));
        assert!(text(&o).contains(want), "{tag}: {}", text(&o));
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
