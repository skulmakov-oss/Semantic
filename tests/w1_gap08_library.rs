//! SEP-EVO-W1-E / GAP-08: pure library utilities and two-parameter generics.
//!
//! - strict `fl_parse_u32`/`fl_parse_i32` against a Rust oracle over boundary,
//!   sign, whitespace, separator, empty and overflow inputs (never traps);
//! - `fl_text_join`/`fl_text_split` round trip;
//! - typed `fl_seq_map<A, B>`/`fl_seq_filter<T>`/`fl_seq_fold<T, A>`;
//! - E2: two type parameters admitted and monomorphized deterministically;
//!   three parameters, duplicate names and bounds on two parameters rejected
//!   by check and compile alike.
//! - SEP-EVO-W1-G: pure `fl_bytes_equal` against slice equality and
//!   `fl_text_format` against a placeholder oracle.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

static DIR_COUNTER: AtomicUsize = AtomicUsize::new(0);

fn mk_temp_dir(prefix: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "sm-w1-gap08-{}-{}-{}",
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

fn source_text_literal(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

const HELPERS: &str = "fn u_is(o: Option(u32), want: u32) -> bool {\n    match o {\n        Option::Some(v) => { return v == want; }\n        Option::None => { return false; }\n    }\n    return false;\n}\nfn i_is(o: Option(i32), want: i32) -> bool {\n    match o {\n        Option::Some(v) => { return v == want; }\n        Option::None => { return false; }\n    }\n    return false;\n}\nfn u_none(o: Option(u32)) -> bool {\n    match o {\n        Option::Some(v) => { return false; }\n        Option::None => { return true; }\n    }\n    return true;\n}\nfn i_none(o: Option(i32)) -> bool {\n    match o {\n        Option::Some(v) => { return false; }\n        Option::None => { return true; }\n    }\n    return true;\n}\n";

const PARSE_CASES: &[&str] = &[
    "0",
    "7",
    "00",
    "007",
    "42",
    "65535",
    "2147483647",
    "2147483648",
    "4294967295",
    "4294967296",
    "99999999999",
    "-0",
    "-1",
    "-2147483648",
    "-2147483649",
    "-",
    "",
    "+1",
    " 1",
    "1 ",
    "1_000",
    "1,000",
    "12a",
    "a12",
    "--1",
    "1-",
    "0x10",
    "\u{0663}",
];

#[test]
fn strict_parsers_match_the_oracle_and_never_trap() {
    let dir = mk_temp_dir("parse");
    stage(&dir, "foundation_text_parse.sm");
    let mut body = String::new();
    for case in PARSE_CASES {
        let lit = source_text_literal(case);
        let strict_digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
        let u = if strict_digits(case) {
            case.parse::<u32>().ok()
        } else {
            None
        };
        let i = {
            let digits = case.strip_prefix('-').unwrap_or(case);
            if strict_digits(digits) {
                case.parse::<i32>().ok()
            } else {
                None
            }
        };
        body.push_str(&match u {
            Some(v) => format!("    assert(u_is(fl_parse_u32({lit}), {v}u32));\n"),
            None => format!("    assert(u_none(fl_parse_u32({lit})));\n"),
        });
        body.push_str(&match i {
            Some(v) if v < 0 => format!(
                "    assert(i_is(fl_parse_i32({lit}), 0 - {}));\n",
                // -2147483648 has no positive i32 spelling
                if v == i32::MIN {
                    "2147483647 - 1".to_string()
                } else {
                    (-(v as i64)).to_string()
                }
            ),
            Some(v) => format!("    assert(i_is(fl_parse_i32({lit}), {v}));\n"),
            None => format!("    assert(i_none(fl_parse_i32({lit})));\n"),
        });
    }
    std::fs::write(
        dir.join("main.sm"),
        format!(
            "Import \"foundation_text_parse.sm\"\n\n{HELPERS}fn main() {{\n{body}    return;\n}}\n"
        ),
    )
    .expect("write");
    runs(&dir);
}

#[test]
fn join_inverts_split() {
    let dir = mk_temp_dir("split");
    stage(&dir, "foundation_text_parse.sm");
    std::fs::write(
        dir.join("main.sm"),
        "Import \"foundation_text_parse.sm\"\n\nfn main() {\n    let parts: Sequence(text) = fl_text_split(\"a,b,,c\", \",\");\n    assert(len(parts) == 4);\n    assert(parts[0] == \"a\" && parts[2] == \"\" && parts[3] == \"c\");\n    assert(fl_text_join(parts, \",\") == \"a,b,,c\");\n    assert(fl_text_split(\"abc\", \"\") == [\"abc\"]);\n    assert(fl_text_split(\"\", \",\") == [\"\"]);\n    assert(fl_text_split(\"x--y--\", \"--\") == [\"x\", \"y\", \"\"]);\n    let none: Sequence(text) = [\"x\"];\n    assert(fl_text_join(none, \"-\") == \"x\");\n    assert(fl_text_split(\"\u{e9}|\u{1f642}\", \"|\") == [\"\u{e9}\", \"\u{1f642}\"]);\n    return;\n}\n",
    )
    .expect("write");
    runs(&dir);
}

const SEQ_MAIN: &str = "Import \"foundation_seq.sm\"\nImport \"foundation_text_parse.sm\"\n\nfn pair_first<T, U>(p: (T, U)) -> T {\n    let (a, b) = p;\n    return a;\n}\n\nfn swap<T, U>(p: (T, U)) -> (U, T) {\n    let (a, b) = p;\n    return (b, a);\n}\n\nfn add_step(p: (i32, i32)) -> i32 {\n    let (acc, x) = p;\n    return acc + x;\n}\n\nfn count_step(p: (u32, text)) -> u32 {\n    let (acc, s) = p;\n    return acc + text_len(s);\n}\n\nfn parsed_or_zero(s: text) -> u32 {\n    match fl_parse_u32(s) {\n        Option::Some(v) => { return v; }\n        Option::None => { return 0u32; }\n    }\n    return 0u32;\n}\n\nfn main() {\n    let xs: Sequence(i32) = [1, 2, 3, 4];\n    let label: Closure(i32 -> text) = (x => to_text(x));\n    assert(fl_seq_map(xs, label) == [\"1\", \"2\", \"3\", \"4\"]);\n    let even: Closure(i32 -> bool) = (x => x % 2 == 0);\n    assert(fl_seq_filter(xs, even) == [2, 4]);\n    let add: Closure((i32, i32) -> i32) = (p => add_step(p));\n    assert(fl_seq_fold(xs, 0, add) == 10);\n    let count: Closure((u32, text) -> u32) = (p => count_step(p));\n    assert(fl_seq_fold([\"ab\", \"c\"], 0u32, count) == 3u32);\n    let parse: Closure(text -> u32) = (s => parsed_or_zero(s));\n    assert(fl_seq_map([\"12\", \"x\"], parse) == [12u32, 0u32]);\n    assert(pair_first((7, \"seven\")) == 7);\n    assert(pair_first((\"seven\", 7)) == \"seven\");\n    assert(swap((1, true)) == (true, 1));\n    return;\n}\n";

#[test]
fn typed_combinators_and_two_parameter_generics_run_deterministically() {
    let first = {
        let dir = mk_temp_dir("seq1");
        stage(&dir, "foundation_seq.sm");
        stage(&dir, "foundation_text_parse.sm");
        std::fs::write(dir.join("main.sm"), SEQ_MAIN).expect("write");
        runs(&dir)
    };
    let second = {
        let dir = mk_temp_dir("seq2");
        stage(&dir, "foundation_seq.sm");
        stage(&dir, "foundation_text_parse.sm");
        std::fs::write(dir.join("main.sm"), SEQ_MAIN).expect("write");
        runs(&dir)
    };
    assert_eq!(
        first, second,
        "monomorphized emission must be deterministic"
    );
}

#[test]
fn generic_arity_and_bound_limits_are_enforced() {
    rejects(
        "three_params",
        "fn t<A, B, C>(a: A, b: B, c: C) -> A {\n    return a;\n}\nfn main() {\n    return;\n}\n",
        "at most two",
    );
    rejects(
        "duplicate_param",
        "fn d<T, T>(a: T) -> T {\n    return a;\n}\nfn main() {\n    return;\n}\n",
        "more than once",
    );
    rejects(
        "unconstrained_second",
        "fn u<T, U>(a: T) -> T {\n    return a;\n}\nfn main() {\n    let x: i32 = u(1);\n    let _ = x;\n    return;\n}\n",
        "U",
    );
}


/// SEP-EVO-W1-G / GAP-08 (E3): pure `fl_bytes_equal` agrees with Rust slice
/// equality on every ordered pair of a boundary corpus (empty, prefix,
/// extension, last-octet difference, 0 and 255 octets).
#[test]
fn bytes_equal_matches_slice_equality() {
    let corpus: &[&[u8]] = &[
        &[],
        &[0],
        &[1],
        &[255],
        &[1, 2],
        &[1, 2, 3],
        &[1, 2, 4],
        &[2, 1],
        &[0, 0],
        &[255, 0, 255],
    ];
    let lit = |b: &[u8]| {
        b.iter().fold("bytes_empty()".to_string(), |acc, x| {
            format!("pushed({acc}, {x}u32)")
        })
    };
    let mut body = String::new();
    for a in corpus {
        for b in corpus {
            let want = if a == b { "" } else { "!" };
            body.push_str(&format!(
                "    assert({want}fl_bytes_equal({}, {}));\n",
                lit(a),
                lit(b)
            ));
        }
    }
    let dir = mk_temp_dir("bytes-equal");
    stage(&dir, "foundation_bytes.sm");
    std::fs::write(
        dir.join("main.sm"),
        format!(
            "Import \"foundation_bytes.sm\"\n\nfn pushed(b: Bytes, v: u32) -> Bytes {{\n    match bytes_push(b, v) {{\n        Option::Some(n) => {{ return n; }}\n        Option::None => {{ return b; }}\n    }}\n}}\n\nfn main() {{\n{body}    return;\n}}\n"
        ),
    )
    .expect("write");
    runs(&dir);
}

/// SEP-EVO-W1-G / GAP-08: `fl_text_format` against a Rust oracle, including
/// count mismatches (None), adjacent and edge placeholders, lone braces and
/// args that themselves contain "{}".
#[test]
fn text_format_matches_the_oracle() {
    fn oracle(template: &str, args: &[&str]) -> Option<String> {
        let parts: Vec<&str> = template.split("{}").collect();
        if parts.len() != args.len() + 1 {
            return None;
        }
        let mut out = parts[0].to_string();
        for (i, arg) in args.iter().enumerate() {
            out.push_str(arg);
            out.push_str(parts[i + 1]);
        }
        Some(out)
    }
    let cases: &[(&str, &[&str])] = &[
        ("", &[]),
        ("plain", &[]),
        ("{}", &["x"]),
        ("a{}b{}c", &["1", "22"]),
        ("{}{}", &["p", "q"]),
        ("{}-", &[""]),
        ("x{}", &["{}"]),
        ("{ } {{}} }{", &["m"]),
        ("a{}b", &[]),
        ("ab", &["extra"]),
        ("{}{}{}", &["1", "2"]),
        ("\u{e9}{}\u{1f642}", &["\u{3b1}"]),
    ];
    let mut body = String::new();
    for (i, (template, args)) in cases.iter().enumerate() {
        let seq = args
            .iter()
            .map(|a| source_text_literal(a))
            .collect::<Vec<_>>()
            .join(", ");
        body.push_str(&format!(
            "    let a{i}: Sequence(text) = [{seq}];\n    let r{i} = fl_text_format({}, a{i});\n",
            source_text_literal(template)
        ));
        match oracle(template, args) {
            Some(want) => body.push_str(&format!(
                "    assert(t_is(r{i}, {}));\n",
                source_text_literal(&want)
            )),
            None => body.push_str(&format!("    assert(t_none(r{i}));\n")),
        }
    }
    let dir = mk_temp_dir("format");
    stage(&dir, "foundation_text_parse.sm");
    std::fs::write(
        dir.join("main.sm"),
        format!(
            "Import \"foundation_text_parse.sm\"\n\nfn t_is(o: Option(text), want: text) -> bool {{\n    match o {{\n        Option::Some(v) => {{ return v == want; }}\n        Option::None => {{ return false; }}\n    }}\n}}\nfn t_none(o: Option(text)) -> bool {{\n    match o {{\n        Option::Some(v) => {{ return false; }}\n        Option::None => {{ return true; }}\n    }}\n}}\n\nfn main() {{\n{body}    return;\n}}\n"
        ),
    )
    .expect("write");
    runs(&dir);
}
