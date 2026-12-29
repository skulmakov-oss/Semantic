//! Refs #2136: a binary expression evaluates its left operand before its right
//! operand (`docs/spec/source_semantics.md`, "Deterministic Evaluation Order"),
//! also when the left operand is an unsuffixed integer literal that adopts its
//! peer's integer family (SEP-W4).
//!
//! A literal has no side effect of its own. The order is observable through
//! the Steps quota (a right operand that traps does so one literal load later
//! or earlier) and through the instruction order of the artifact; nothing else
//! about it is observable, and these tests claim nothing else.
//!
//! The references need no old compiler:
//! - every case is compared with the same program whose left literal carries
//!   the peer's suffix (`1i64 + f()`, `1i32 + f()`): a suffixed literal is not
//!   retyped by its peer, so it is lowered left first. Both programs must have
//!   the same outcome and Steps at the unbounded limit and at the limits on
//!   either side of the last step, and the same instruction stream once
//!   register numbers are erased;
//! - the reproducer's outcome at every Steps limit and its i32 instruction
//!   order are pinned directly.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

static DIR_COUNTER: AtomicUsize = AtomicUsize::new(0);

const OPTS: [&str; 2] = ["O0", "O1"];

struct Scratch(PathBuf);

/// Case names hold operators such as `<<`, `/` or `|`, which Windows refuses
/// in a path and `/` would turn into a parent directory, so only ASCII
/// letters and digits are kept.
fn scratch_dir_name(label: &str) -> String {
    let label: String = label
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    format!(
        "sm-issue-2136-{}-{}-{}",
        label,
        std::process::id(),
        DIR_COUNTER.fetch_add(1, Ordering::SeqCst)
    )
}

impl Scratch {
    fn new(name: &str) -> Scratch {
        let dir = std::env::temp_dir().join(scratch_dir_name(name));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("root")).expect("create scratch");
        Scratch(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn smc(cwd: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_smc"))
        .current_dir(cwd)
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

/// A compiled and verified artifact.
struct Artifact {
    scratch: Scratch,
    hash: String,
}

/// check -> compile -> verify; panics with the diagnostic on any failure.
fn build(src: &str, opt: &str, label: &str) -> Artifact {
    let scratch = Scratch::new(label);
    let dir = &scratch.0;
    std::fs::write(dir.join("main.sm"), src).expect("write source");
    let check = smc(dir, &["check", "main.sm"]);
    assert!(check.status.success(), "{label} check: {}", text(&check));
    let compile = smc(
        dir,
        &["compile", "main.sm", "-o", "out.smc", "--opt-level", opt],
    );
    assert!(
        compile.status.success(),
        "{label} {opt} compile: {}",
        text(&compile)
    );
    let verify = smc(dir, &["verify", "out.smc"]);
    assert!(
        verify.status.success(),
        "{label} {opt} verify: {}",
        text(&verify)
    );
    let hash = smc(dir, &["artifact", "hash", "out.smc"]);
    assert!(hash.status.success(), "{label} hash: {}", text(&hash));
    let hash = String::from_utf8_lossy(&hash.stdout).trim().to_string();
    Artifact { scratch, hash }
}

#[derive(Debug, PartialEq, Eq)]
struct Outcome {
    /// `ok`, `trap`, `quota_exceeded`, ... from the run metrics.
    outcome: String,
    /// The run's error line, empty on success.
    error: String,
    steps: u64,
    /// Calls and peak frames from the run metrics.
    calls: u64,
    peak_frames: u64,
}

fn run(art: &Artifact, max_steps: Option<u64>) -> Outcome {
    let limit = max_steps.map(|n| n.to_string());
    let mut args = vec![
        "run-smc",
        "out.smc",
        "--expect-sha256",
        art.hash.as_str(),
        "--profile",
        "pure",
        "--root",
        "root",
        "--envelope",
        "trusted-compiler",
        "--metrics",
        "json",
    ];
    if let Some(limit) = limit.as_deref() {
        args.extend_from_slice(&["--max-steps", limit]);
    }
    let out = smc(&art.scratch.0, &args);
    let stderr = String::from_utf8_lossy(&out.stderr).replace("\r\n", "\n");
    let line = stderr
        .lines()
        .rev()
        .find(|l| l.starts_with("{\"schema\":\"semantic.run.metrics/0.1\""))
        .unwrap_or_else(|| panic!("no metrics line: {stderr}"));
    let metrics: serde_json::Value = serde_json::from_str(line).expect("metrics json");
    let outcome = metrics["outcome"].as_str().unwrap_or("").to_string();
    assert_eq!(
        out.status.success(),
        outcome == "ok",
        "exit status disagrees with outcome: {stderr}"
    );
    Outcome {
        outcome,
        error: metrics["error"].as_str().unwrap_or("").to_string(),
        steps: metrics["counters"]["steps"].as_u64().expect("steps"),
        calls: metrics["counters"]["calls"].as_u64().expect("calls"),
        peak_frames: metrics["counters"]["peak_frames"]
            .as_u64()
            .expect("peak_frames"),
    }
}

/// The artifact's disassembly.
fn disasm(art: &Artifact) -> String {
    let out = smc(&art.scratch.0, &["disasm", "out.smc"]);
    assert!(out.status.success(), "disasm: {}", text(&out));
    String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n")
}

/// The disassembly with every register number erased (`r12` -> `r`) and each
/// function's byte size dropped from its header: the compiler names some
/// internal locals (`__if_expr_<n>_result`) after the register counter, so a
/// different register numbering can change the size of the name, not the
/// instructions or their offsets, which stay compared.
fn shape(listing: &str) -> String {
    let listing = listing
        .lines()
        .map(|line| match (line.find(": code="), line.find(" bytes,")) {
            (Some(start), Some(end)) if line.starts_with("fn ") && start < end => {
                format!("{}: code=_{}", &line[..start], &line[end..])
            }
            _ => line.to_string(),
        })
        .collect::<Vec<_>>()
        .join("\n");
    let mut out = String::with_capacity(listing.len());
    let mut chars = listing.chars().peekable();
    let mut prev_alnum = false;
    while let Some(c) = chars.next() {
        if c == 'r' && !prev_alnum && chars.peek().is_some_and(|d| d.is_ascii_digit()) {
            out.push('r');
            while chars.peek().is_some_and(|d| d.is_ascii_digit()) {
                chars.next();
            }
            prev_alnum = true;
            continue;
        }
        prev_alnum = c.is_ascii_alphanumeric() || c == '_';
        out.push(c);
    }
    out
}

/// The listing of one function, from its header line to the next header.
fn function_listing(listing: &str, name: &str) -> String {
    let header = format!("fn {name}: ");
    let mut lines = listing.lines().skip_while(|l| !l.starts_with(&header));
    let mut out = String::new();
    if let Some(first) = lines.next() {
        out.push_str(first);
        out.push('\n');
        for line in lines.take_while(|l| !l.starts_with("fn ")) {
            out.push_str(line);
            out.push('\n');
        }
    }
    assert!(!out.is_empty(), "no function {name} in:\n{listing}");
    out
}

/// The highest register each function of a disassembly references, in
/// listing order (`None` for a function that references none).
fn highest_registers(listing: &str) -> Vec<(String, Option<usize>)> {
    let mut out: Vec<(String, Option<usize>)> = Vec::new();
    for line in listing.lines() {
        if let Some(rest) = line.strip_prefix("fn ") {
            let name = rest.split(':').next().unwrap_or_default().to_string();
            out.push((name, None));
            continue;
        }
        let Some((_, highest)) = out.last_mut() else {
            continue;
        };
        for tok in line.split(|c: char| !c.is_ascii_alphanumeric()) {
            if let Some(n) = tok.strip_prefix('r').and_then(|d| d.parse::<usize>().ok()) {
                *highest = Some(highest.map_or(n, |h: usize| h.max(n)));
            }
        }
    }
    out
}

/// `subject` (unsuffixed left literal) and `reference` (the same program with
/// the left literal suffixed) behave the same at O0 and O1: same outcome and
/// Steps without a limit, at the last step and one step before it, the
/// same instruction stream up to register numbers, and the same number of
/// registers in every function. Returns the O0 outcome.
fn same_as_reference(label: &str, subject: &str, reference: &str) -> Outcome {
    let mut first = None;
    for opt in OPTS {
        let a = build(subject, opt, label);
        let b = build(reference, opt, label);
        let oa = run(&a, None);
        let ob = run(&b, None);
        assert_eq!(oa, ob, "{label} {opt}: outcome differs from the reference");
        for limit in [oa.steps.saturating_sub(1), oa.steps] {
            if limit == 0 {
                continue;
            }
            assert_eq!(
                run(&a, Some(limit)),
                run(&b, Some(limit)),
                "{label} {opt}: outcome at --max-steps {limit} differs from the reference"
            );
        }
        let (da, db) = (disasm(&a), disasm(&b));
        assert_eq!(
            shape(&da),
            shape(&db),
            "{label} {opt}: instruction order differs from the reference\nsubject:\n{da}\nreference:\n{db}"
        );
        assert_eq!(
            highest_registers(&da),
            highest_registers(&db),
            "{label} {opt}: register count differs from the reference\nsubject:\n{da}\nreference:\n{db}"
        );
        if first.is_none() {
            first = Some(oa);
        }
    }
    first.expect("O0 outcome")
}

const WIDTHS: [&str; 7] = ["i32", "i8", "i16", "i64", "u8", "u16", "u64"];

const REPRODUCER: &str = "fn div(a: i32, b: i32) -> i32 { return a / b; }
fn main() { let zero = 0; let x = 1 + div(1, zero); let _ = x; return; }
";

/// The reproducer from #2136 at every Steps limit up to completion and two
/// past it. Left first means the literal load precedes the call, so the trap
/// in `div` is reached at step 11 at O0 (as with a suffixed `1i32`) and the
/// limits 1..=10 end in a Steps quota.
#[test]
fn reproducer_outcome_at_every_steps_limit() {
    let reference = REPRODUCER.replace("let x = 1 +", "let x = 1i32 +");
    let mut table = Vec::new();
    for opt in OPTS {
        let a = build(REPRODUCER, opt, "repro");
        let b = build(&reference, opt, "repro_ref");
        let full = run(&a, None);
        assert_eq!(full.outcome, "trap", "{opt}: {full:?}");
        assert_eq!(full.error, "runtime trap: DivisionByZero", "{opt}");
        assert_eq!(full, run(&b, None), "{opt}");
        for limit in 1..=full.steps + 2 {
            let got = run(&a, Some(limit));
            assert_eq!(got, run(&b, Some(limit)), "{opt} --max-steps {limit}");
            if limit < full.steps {
                assert_eq!(got.outcome, "quota_exceeded", "{opt} {limit}");
                assert_eq!(
                    got.error,
                    format!("quota exceeded: Steps limit={limit} used={}", limit + 1),
                    "{opt} {limit}"
                );
            } else {
                assert_eq!(got, full, "{opt} --max-steps {limit}");
            }
        }
        table.push((opt, full.steps));
    }
    assert_eq!(table, [("O0", 11), ("O1", 8)], "{table:?}");
}

/// The reproducer's `main` at O0, instruction for instruction: the left
/// literal (`r1`) is loaded before the call's arguments and the call.
#[test]
fn reproducer_instruction_order_is_pinned() {
    let art = build(REPRODUCER, "O0", "repro_disasm");
    let listing = disasm(&art);
    assert_eq!(
        function_listing(&listing, "main"),
        "fn main: code=116 bytes, strings=3, debug=0
  0000: LOAD_I32 r0, 0
  0007: STORE_VAR s0, r0
  000c: LOAD_I32 r1, 1
  0013: LOAD_I32 r2, 1
  001a: LOAD_VAR r3, s0
  001f: CALL dst?1 r4 fn#1 argc=2
  002b: ADD_I32 r5, r1, r4
  0032: STORE_VAR s2, r5
  0037: LOAD_VAR r6, s2
  003c: RET
",
        "{listing}"
    );
}

/// Every integer width, a trapping and a returning right operand.
#[test]
fn every_width_matches_the_suffixed_reference() {
    for w in WIDTHS {
        let prelude = format!(
            "fn d(a: {w}, b: {w}) -> {w} {{ return a / b; }}\nfn f() -> {w} {{ return 2{w}; }}\n"
        );
        for (name, body) in [
            (
                "trap",
                format!("let z: {w} = 0{w}; let x = L + d(1{w}, z); let _ = x;"),
            ),
            ("value", "let x = L + f(); assert(x == 3W);".replace('W', w)),
        ] {
            let main = |lit: &str| {
                format!(
                    "{prelude}fn main() {{ {} return; }}\n",
                    body.replace('L', lit)
                )
            };
            let outcome =
                same_as_reference(&format!("{w}_{name}"), &main("1"), &main(&format!("1{w}")));
            let expected = if name == "trap" { "trap" } else { "ok" };
            assert_eq!(outcome.outcome, expected, "{w} {name}: {outcome:?}");
        }
    }
}

/// `1 + u32_value` is still rejected: an unsuffixed literal is i32 and does
/// not adopt u32.
#[test]
fn u32_peer_is_still_rejected() {
    let scratch = Scratch::new("u32");
    std::fs::write(
        scratch.0.join("main.sm"),
        "fn f() -> u32 { return 2u32; }\nfn main() { let x = 1 + f(); let _ = x; return; }\n",
    )
    .expect("write");
    for cmd in [
        vec!["check", "main.sm"],
        vec!["compile", "main.sm", "-o", "bad.smc"],
    ] {
        let out = smc(&scratch.0, &cmd);
        assert!(!out.status.success(), "{}: must reject", cmd[0]);
        assert!(
            text(&out).contains(
                "arithmetic operands must belong to the same admitted family; got I32 and U32"
            ),
            "{}: {}",
            cmd[0],
            text(&out)
        );
    }
    assert!(!scratch.0.join("bad.smc").exists());
}

/// Every binary operator the integer families accept, including `>`/`>=`,
/// whose wide-integer lowering swaps the arguments of `$int_lt`/`$int_le`.
#[test]
fn every_operator_matches_the_suffixed_reference() {
    let ops = [
        "+", "-", "*", "/", "%", "&", "|", "^", "<<", ">>", "<", "<=", ">", ">=", "==", "!=",
    ];
    for w in ["i32", "i64", "u8"] {
        for op in ops {
            // The right operand traps, so its Steps expose the order.
            let main = |lit: &str| {
                format!(
                    "fn d(a: {w}, b: {w}) -> {w} {{ return a / b; }}\n\
                     fn main() {{ let z: {w} = 0{w}; let x = {lit} {op} d(1{w}, z); let _ = x; return; }}\n"
                )
            };
            same_as_reference(&format!("{w}_op_{op}"), &main("1"), &main(&format!("1{w}")));
            // A right operand that returns, so the operator itself runs.
            let main = |lit: &str| {
                format!(
                    "fn f() -> {w} {{ return 1{w}; }}\n\
                     fn main() {{ let x = {lit} {op} f(); let _ = x; return; }}\n"
                )
            };
            same_as_reference(
                &format!("{w}_op_{op}_value"),
                &main("3"),
                &main(&format!("3{w}")),
            );
        }
    }
}

/// Left literal forms: plain, negated, `+`, hexadecimal, outside i32 with a
/// wide peer, and the minimum and maximum of each family. The i32 minimum has
/// no literal spelling (`-2147483648` and `-2147483648i32` are both rejected
/// by the front end), so the i32 maximum stands alone.
#[test]
fn literal_forms_match_the_suffixed_reference() {
    let mut cases: Vec<(&str, String)> = vec![
        ("i32", "-5".into()),
        ("i32", "+5".into()),
        ("i32", "0x10".into()),
        ("i32", "2147483647".into()),
        ("i64", "-5".into()),
        ("i64", "+5".into()),
        ("i64", "- -5".into()),
        ("i64", "0x10".into()),
        ("i64", "5000000000".into()),
        ("i64", "-5000000000".into()),
        ("u64", "5000000000".into()),
    ];
    for (w, lo, hi) in [
        ("i8", "-128", "127"),
        ("i16", "-32768", "32767"),
        ("i64", "-9223372036854775808", "9223372036854775807"),
        ("u8", "0", "255"),
        ("u16", "0", "65535"),
        ("u64", "0", "18446744073709551615"),
    ] {
        cases.push((w, lo.into()));
        cases.push((w, hi.into()));
    }
    for (w, lit) in cases {
        let main = |l: &str| {
            format!(
                "fn d(a: {w}, b: {w}) -> {w} {{ return a / b; }}\n\
                 fn main() {{ let z: {w} = 0{w}; let x = {l} == d(1{w}, z); let _ = x; return; }}\n"
            )
        };
        // `- -5` suffixes the innermost literal.
        let suffixed = format!("{lit}{w}");
        let outcome = same_as_reference(&format!("{w}_lit_{lit}"), &main(&lit), &main(&suffixed));
        assert_eq!(outcome.error, "runtime trap: DivisionByZero", "{w} {lit}");
    }
}

/// Right operands that trap in different ways.
#[test]
fn trapping_right_operands_match_the_suffixed_reference() {
    for (name, prelude, rhs, error) in [
        (
            "div_zero",
            "fn d(a: i64, b: i64) -> i64 { return a / b; }",
            "d(1i64, 0i64)",
            "runtime trap: DivisionByZero",
        ),
        (
            "overflow",
            "fn f(a: i8) -> i8 { return a + 127i8; }",
            "f(1i8)",
            "runtime trap: ArithmeticOverflow",
        ),
        (
            "failed_as",
            "fn f(a: i32) -> i8 { return a as i8; }",
            "f(300)",
            "runtime trap: ArithmeticOverflow",
        ),
        (
            "assert_in_call",
            "fn f() -> i64 { assert(false); return 2i64; }",
            "f()",
            "assertion failed",
        ),
        (
            "i32_div_zero_in_call",
            "fn f(a: i32) -> i32 { return 1 / (a - a); }",
            "f(7)",
            "runtime trap: DivisionByZero",
        ),
    ] {
        let w = if prelude.contains("-> i8") {
            "i8"
        } else if prelude.contains("-> i32") {
            "i32"
        } else {
            "i64"
        };
        let main = |lit: &str| {
            format!("{prelude}\nfn main() {{ let x = {lit} + {rhs}; let _ = x; return; }}\n")
        };
        let outcome = same_as_reference(name, &main("1"), &main(&format!("1{w}")));
        assert_eq!(outcome.error, error, "{name}");
    }
}

/// Right operands of different shapes, each one trapping.
#[test]
fn right_operand_shapes_match_the_suffixed_reference() {
    let prelude = "fn d(a: i64, b: i64) -> i64 { return a / b; }\n\
                   fn spin(n: i64) -> i64 { let mut i = 0i64; while i < n { i = i + 1i64; } return i / (n - n); }\n";
    for (name, setup, rhs) in [
        ("call", "", "d(1i64, z)"),
        ("nested", "", "(2 + d(1i64, z))"),
        ("nested_deep", "", "(2 + (3 * (4 - d(1i64, z))))"),
        ("if", "let c = true;", "if c { d(1i64, z) } else { 3i64 }"),
        (
            "match",
            "let c = 1;",
            "match c { 1 => { d(1i64, z) } _ => { 3i64 } }",
        ),
        ("block", "", "{ let t = d(1i64, z); t }"),
        ("loop_in_called_fn", "", "spin(3i64)"),
        (
            "closure_body",
            "let g: Closure(i64 -> i64) = (v => v / z);",
            "g(1i64)",
        ),
    ] {
        let main = |lit: &str| {
            format!(
                "{prelude}fn main() {{ let z: i64 = 0i64; {setup} let x = {lit} + {rhs}; let _ = x; return; }}\n"
            )
        };
        let outcome = same_as_reference(name, &main("1"), &main("1i64"));
        assert_eq!(outcome.error, "runtime trap: DivisionByZero", "{name}");
    }
}

/// A left literal in a contract clause (`requires` and `ensures`). An
/// `ensures` clause cannot pass `result` to a call on this base (both forms
/// fail to compile with "unknown variable 'result'"), so the `ensures` case
/// reads `result` directly and is compared by instruction order.
#[test]
fn contract_clauses_match_the_suffixed_reference() {
    for (name, clause, arg) in [
        ("requires", "requires(1 < d(a, 0i64))", "5i64"),
        ("ensures", "ensures(1 + result > 6i64)", "5i64"),
        ("requires_fails", "requires(1 < a)", "0i64"),
    ] {
        let main = |lit: &str| {
            let clause = clause.replacen('1', lit, 1);
            format!(
                "fn d(a: i64, b: i64) -> i64 {{ return a / b; }}\n\
                 fn f(a: i64) -> i64 {clause} {{ return a; }}\n\
                 fn main() {{ let x = f({arg}); let _ = x; return; }}\n"
            )
        };
        let outcome = same_as_reference(name, &main("1"), &main("1i64"));
        assert_eq!(outcome.outcome, "trap", "{name}: {outcome:?}");
    }
}

/// Control: two calls, each observable. This path already lowered left
/// first; the left call's trap wins and both results combine in order.
#[test]
fn two_calls_evaluate_left_first() {
    let src = "fn d(a: i64, b: i64) -> i64 { return a / b; }
fn ok(a: i64) -> i64 { assert(a == 1i64); return a; }
fn main() { let x = d(1i64, 0i64) + ok(2i64); let _ = x; return; }
";
    for opt in OPTS {
        let got = run(&build(src, opt, "two_calls"), None);
        assert_eq!(got.error, "runtime trap: DivisionByZero", "{opt}: {got:?}");
    }
    let src = "fn f() -> i64 { return 40i64; }
fn g() -> i64 { return 2i64; }
fn main() { let x = f() - g(); assert(x == 38i64); return; }
";
    for opt in OPTS {
        let got = run(&build(src, opt, "two_calls_value"), None);
        assert_eq!(got.outcome, "ok", "{opt}: {got:?}");
    }
}

/// Unchanged paths: a literal on the right, two literals, and measured
/// operands keep lowering in source order.
#[test]
fn unaffected_forms_keep_source_order() {
    for (name, subject, reference) in [
        (
            "literal_right",
            "fn d(a: i64, b: i64) -> i64 { return a / b; }\nfn main() { let x = d(1i64, 0i64) + 1; let _ = x; return; }\n",
            "fn d(a: i64, b: i64) -> i64 { return a / b; }\nfn main() { let x = d(1i64, 0i64) + 1i64; let _ = x; return; }\n",
        ),
        (
            "two_literals",
            "fn main() { let x = 1 + 2; assert(x == 3); return; }\n",
            "fn main() { let x = 1i32 + 2i32; assert(x == 3); return; }\n",
        ),
        (
            "measured_i32_factor",
            "fn d(a: i32[m], b: i32) -> i32[m] { return a / b; }\nfn main() { let m: i32[m] = 3; let x = 2 * d(m, 0); let _ = x; return; }\n",
            "fn d(a: i32[m], b: i32) -> i32[m] { return a / b; }\nfn main() { let m: i32[m] = 3; let x = 2i32 * d(m, 0); let _ = x; return; }\n",
        ),
    ] {
        same_as_reference(name, subject, reference);
    }
}

/// #2120 relowering: a function over the verified-local register budget is
/// lowered again with reclaimed literal-aggregate registers, which moves the
/// register counter back after each literal-only aggregate. The left literal's
/// result register must survive the right operand `s3([1, 2, 3])`, whose
/// aggregate registers are reclaimed.
///
/// `big` holds `RECORDS` four-field literal records: the first lowering needs
/// five registers per record (`RECORDS * 5` > the budget), so the function
/// compiles only through the second lowering. Its highest register is pinned
/// below the budget to prove that this is the lowering taken.
#[test]
fn relowered_function_keeps_the_left_literal() {
    const BUDGET: usize = 4096;
    const RECORDS: usize = 900;
    const { assert!(RECORDS * 5 > BUDGET) };
    let big: Vec<String> = (0..RECORDS)
        .map(|i| format!("R {{ a: {i}, b: 1, c: 2, d: 3 }}"))
        .collect();
    for (name, lit, expected) in [
        ("plain", "7", "13i64"),
        ("negated", "-7", "-1i64"),
        ("outside_i32", "5000000000", "5000000006i64"),
    ] {
        let src = format!(
            "record R {{ a: i32, b: i32, c: i32, d: i32 }}
fn s3(xs: Sequence(i64)) -> i64 {{ return xs[0] + xs[1] + xs[2]; }}
fn main() {{
    let big: Sequence(R) = [{}];
    assert(len(big) == {RECORDS});
    let x = {lit} + s3([1, 2, 3]);
    assert(x == {expected});
    return;
}}
",
            big.join(", ")
        );
        let reference = src.replace(&format!("let x = {lit} +"), &format!("let x = {lit}i64 +"));
        for opt in OPTS {
            let art = build(&src, opt, &format!("relower_{name}"));
            let got = run(&art, Some(1_000_000));
            assert_eq!(got.outcome, "ok", "{name} {opt}: {got:?}");
            let listing = disasm(&art);
            let main = function_listing(&listing, "main");
            let highest = highest_registers(&main)[0].1.expect("registers");
            // Without reclamation the records alone would reach r{RECORDS * 5};
            // every one of them is still built.
            assert!(
                highest < BUDGET,
                "{name} {opt}: r{highest} - not the reclaimed lowering"
            );
            assert_eq!(main.matches("MAKE_RECORD").count(), RECORDS, "{name} {opt}");
            let refart = build(&reference, opt, &format!("relower_{name}_ref"));
            assert_eq!(got, run(&refart, Some(1_000_000)), "{name} {opt}");
            assert_eq!(
                shape(&main),
                shape(&function_listing(&disasm(&refart), "main")),
                "{name} {opt}"
            );
        }
    }
}

/// A right-nested chain matches its suffixed reference and its instruction
/// count grows linearly with depth. The depth stays small because `smc check`
/// itself takes time exponential in the depth of such a chain on this base
/// (a separate front-end issue, reported with #2136); lowering alone is shown
/// linear at depth 300 by the unit test `deep_left_literal_chain_lowers_once`
/// in `crates/sm-ir/src/legacy_lowering.rs`, which bypasses the checker.
#[test]
fn nested_chain_matches_reference_and_is_linear() {
    let chain = |depth: usize, lit: &str| {
        let mut expr = "f()".to_string();
        for _ in 0..depth {
            expr = format!("{lit} + ({expr})");
        }
        format!(
            "fn f() -> i64 {{ return 1i64; }}\nfn main() {{ let x = {expr}; assert(x == {}i64); return; }}\n",
            depth + 1
        )
    };
    same_as_reference("chain_12", &chain(12, "1"), &chain(12, "1i64"));
    let size = |depth: usize| {
        let art = build(&chain(depth, "1"), "O0", "chain_size");
        function_listing(&disasm(&art), "main").lines().count()
    };
    let (a, b, c) = (size(4), size(8), size(12));
    assert_eq!(b - a, c - b, "instruction count is not linear: {a} {b} {c}");
}

/// `let _ = <lit> + f();` repeated `n` times, with `f() -> i64`. Statement
/// temporaries are not reclaimed (only literal aggregates are, #2120), so the
/// function's highest register grows with `n`.
fn repeated(lit: &str, n: usize) -> String {
    format!(
        "fn f() -> i64 {{ return 1i64; }}\nfn main() {{\n{}    return;\n}}\n",
        format!("    let _ = {lit} + f();\n").repeat(n)
    )
}

/// The verified-local register budget boundary is the base's for every
/// number of unary signs: six registers per statement (the literal's four,
/// the call result and the sum), so 682 statements reach r4091 and pass,
/// and 683 need r4097 and fail exactly as on the base and as the suffixed
/// form does. Before R1, `-5` failed from 513 statements and `- -5` from 410.
#[test]
fn register_budget_boundary_matches_the_base() {
    for lit in ["5", "-5", "- -5", "- - -5", "-5i64", "- -5i64"] {
        for opt in OPTS {
            let art = build(&repeated(lit, 682), opt, "budget_682");
            assert_eq!(
                highest_registers(&disasm(&art)),
                [("f".to_string(), Some(3)), ("main".to_string(), Some(4091))],
                "{lit} {opt}"
            );
            let got = run(&art, Some(1_000_000));
            assert_eq!(
                (got.outcome.as_str(), got.steps),
                ("ok", 7503),
                "{lit} {opt}"
            );
            let scratch = Scratch::new("budget_683");
            std::fs::write(scratch.0.join("main.sm"), repeated(lit, 683)).expect("write");
            let out = smc(
                &scratch.0,
                &["compile", "main.sm", "-o", "bad.smc", "--opt-level", opt],
            );
            assert!(!out.status.success(), "{lit} {opt}: 683 must fail");
            assert!(
                text(&out).contains(
                    "function 'main': function references register r4097, exceeding the register budget of 4096; requires 4098 register slots"
                ),
                "{lit} {opt}: {}",
                text(&out)
            );
            assert!(!scratch.0.join("bad.smc").exists(), "{lit} {opt}");
        }
    }
}

/// Register parity with the suffixed form, one statement, wide and i32 peers.
#[test]
fn register_count_matches_the_suffixed_form() {
    let wide = [
        "5",
        "+5",
        "-5",
        "- -5",
        "- - -5",
        "5000000000",
        "-5000000000",
    ];
    for lit in wide {
        let main = |l: &str| {
            format!(
                "fn f() -> i64 {{ return 1i64; }}\nfn main() {{ let _ = {l} + f(); return; }}\n"
            )
        };
        same_as_reference(
            &format!("parity_i64_{lit}"),
            &main(lit),
            &main(&format!("{lit}i64")),
        );
        let art = build(&main(lit), "O0", "parity_pin");
        assert_eq!(
            highest_registers(&function_listing(&disasm(&art), "main")),
            [("main".to_string(), Some(5))],
            "{lit}: four literal registers, the call and the sum"
        );
    }
    for lit in ["5", "+5", "-5", "- -5", "- - -5"] {
        let main = |l: &str| {
            format!("fn f() -> i32 {{ return 1; }}\nfn main() {{ let _ = {l} + f(); return; }}\n")
        };
        same_as_reference(
            &format!("parity_i32_{lit}"),
            &main(lit),
            &main(&format!("{lit}i32")),
        );
    }
}

/// Repeated unary signs on the left of a block, `if`, `match` and a `loop`
/// expression with `if`/`match` inside, two statements in a row each.
#[test]
fn negated_literals_before_control_flow_match_the_reference() {
    let shapes = [
        ("block", "{ let t = f(); t }"),
        ("if", "if c { f() } else { 2i64 }"),
        ("match", "match n { 0 => { f() } _ => { 3i64 } }"),
        (
            "loop",
            "loop { if n > 2 { break f(); } match n { 7 => { n = 0; } _ => { n = n + 1; } } }",
        ),
    ];
    for lit in ["- -5", "- - - -5"] {
        for (name, rhs) in shapes {
            let main = |l: &str| {
                format!(
                    "fn f() -> i64 {{ return 1i64; }}\n\
                     fn main() {{ let c = true; let mut n = 0; \
                     let a = {l} + {rhs}; n = 0; let b = {l} + {rhs}; \
                     assert(a == b); return; }}\n"
                )
            };
            let outcome = same_as_reference(
                &format!("signs_{name}_{lit}"),
                &main(lit),
                &main(&format!("{lit}i64")),
            );
            assert_eq!(outcome.outcome, "ok", "{name} {lit}: {outcome:?}");
        }
    }
}

/// Typing is unchanged: out-of-range literals, mixed families and an
/// out-of-i32 literal without an integer peer are rejected as before.
#[test]
fn negative_typing_is_unchanged() {
    for (name, src, fragment) in [
        (
            "out_of_range",
            "fn f() -> i8 { return 2i8; }\nfn main() { let x = 300 + f(); let _ = x; return; }\n",
            "integer literal 300 is out of range for i8 (-128..=127)",
        ),
        (
            "out_of_range_negative",
            "fn f() -> u8 { return 2u8; }\nfn main() { let x = -1 + f(); let _ = x; return; }\n",
            "out of range for u8",
        ),
        (
            "mixed_families",
            "fn f() -> i64 { return 2i64; }\nfn g() -> i8 { return 1i8; }\nfn main() { let x = g() + f(); let _ = x; return; }\n",
            "arithmetic operands must belong to the same admitted family; got Int(I8) and Int(I64)",
        ),
        (
            "outside_i32_no_context",
            "fn f() -> i32 { return 2; }\nfn main() { let x = 5000000000 + f(); let _ = x; return; }\n",
            "integer literal 5000000000 does not fit i32; give it an integer type",
        ),
        (
            "fx_peer",
            "fn f() -> fx { return 2.0fx; }\nfn main() { let x = 1 + f(); let _ = x; return; }\n",
            "got I32 and Fx (implicit conversions are not supported)",
        ),
    ] {
        let scratch = Scratch::new(name);
        std::fs::write(scratch.0.join("main.sm"), src).expect("write");
        for cmd in [
            vec!["check", "main.sm"],
            vec!["compile", "main.sm", "-o", "bad.smc"],
        ] {
            let out = smc(&scratch.0, &cmd);
            assert!(!out.status.success(), "{name} {}: must reject", cmd[0]);
            assert!(
                text(&out).contains(fragment),
                "{name} {}: {}",
                cmd[0],
                text(&out)
            );
        }
        assert!(!scratch.0.join("bad.smc").exists(), "{name}");
    }
}

/// A compile that is expected to fail: its exit status and diagnostic.
fn compile_outcome(src: &str, opt: &str, label: &str) -> (bool, String) {
    let scratch = Scratch::new(label);
    let dir = &scratch.0;
    std::fs::write(dir.join("main.sm"), src).expect("write source");
    let out = smc(
        dir,
        &["compile", "main.sm", "-o", "out.smc", "--opt-level", opt],
    );
    (out.status.success(), text(&out))
}

/// The `strings=` count `artifact inspect` reports for one function.
fn function_strings(art: &Artifact, name: &str) -> usize {
    let out = smc(&art.scratch.0, &["artifact", "inspect", "out.smc"]);
    assert!(out.status.success(), "inspect: {}", text(&out));
    let listing = text(&out);
    let prefix = format!("- fn {name} (");
    let line = listing
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with(&prefix))
        .unwrap_or_else(|| panic!("no fn {name} in {listing}"));
    let at = line.find("strings=").expect("strings field") + "strings=".len();
    line[at..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect::<String>()
        .parse()
        .expect("strings count")
}

const SEQ_F: &str = "fn f(xs: Sequence(i32)) -> i32 { return xs[LAST]; }\n";

/// `k` items: `k - 1` zeros, then 7.
fn zeros(k: usize) -> String {
    let mut items = vec!["0".to_string(); k - 1];
    items.push("7".to_string());
    items.join(", ")
}

/// `k` pairwise distinct items, none equal to a left literal of the tests.
fn distinct(k: usize) -> String {
    let mut items: Vec<String> = (0..k - 1).map(|i| (10 + i).to_string()).collect();
    items.push("7".to_string());
    items.join(", ")
}

fn held_literal_program(expr: &str, expect: &str, items: &str, k: usize, lets: usize) -> String {
    let lets: String = (0..lets)
        .map(|i| format!("    let v{i}: i32 = {i};\n"))
        .collect();
    format!(
        "{}fn main() {{\n{lets}    let x = {};\n    assert(x == {expect});\n    return;\n}}\n",
        SEQ_F.replace("LAST", &(k - 1).to_string()),
        expr.replace("ITEMS", items)
    )
}

/// The last step and the step before it: the outcome at the unbounded limit,
/// and a Steps quota one step earlier.
fn assert_steps_threshold(art: &Artifact, label: &str, steps: u64, outcome: &str) {
    let free = run(art, None);
    assert_eq!(
        (free.outcome.as_str(), free.steps),
        (outcome, steps),
        "{label}"
    );
    assert_eq!(run(art, Some(steps)).outcome, outcome, "{label} at {steps}");
    assert_eq!(
        run(art, Some(steps - 1)).outcome,
        "quota_exceeded",
        "{label} at {}",
        steps - 1
    );
}

/// The register budget edge with held left literals over duplicate items:
/// `ccb73432` accepts K = 4095 and rejects 4096, and so does this lowering,
/// with the base's Steps exactly (pinned from `ccb73432`) and no added
/// string. The literals are still loaded before their right operand.
#[test]
fn budget_edge_with_held_literals_keeps_the_base_steps() {
    // (expression, value, ccb73432 Steps at K = 4095 for O0 and O1)
    let cases = [
        ("1 + f([ITEMS])", "8", [8205u64, 8204]),
        ("1 + (2 + f([ITEMS]))", "10", [8207, 8206]),
        ("1 + (2 + (3 + f([ITEMS])))", "13", [8209, 8208]),
        ("1 + (2 + (3 + (4 + f([ITEMS]))))", "17", [8211, 8210]),
    ];
    for (expr, value, base_steps) in cases {
        for (opt, steps) in OPTS.iter().zip(base_steps) {
            let label = format!("edge_{value}");
            let src = held_literal_program(expr, value, &zeros(4095), 4095, 0);
            let art = build(&src, opt, &label);
            assert_steps_threshold(&art, &format!("{label} {opt}"), steps, "ok");
            assert_eq!(function_strings(&art, "main"), 2, "{label} {opt} strings");
            let listing = disasm(&art);
            let main = function_listing(&listing, "main");
            assert!(!main.contains("STORE_VAR") || main.matches("STORE_VAR").count() == 1);
            let src = held_literal_program(expr, value, &zeros(4096), 4096, 0);
            let (ok, diagnostic) = compile_outcome(&src, opt, &format!("{label}_4096"));
            assert!(!ok, "{label} {opt} K=4096 must stay rejected");
            assert!(
                diagnostic.contains("exceeding the register budget of 4096"),
                "{label} {opt}: {diagnostic}"
            );
        }
    }
}

/// The two shapes that ran out of strings with a spill slot: three held
/// literals with the function at 256 strings, and a right operand with no
/// call at 256 strings. Both are accepted at the base's K with its Steps.
#[test]
fn string_limit_edge_adds_no_string() {
    // 254 named locals + `x` + `f` = 256 strings; base K = 3841.
    let triple = held_literal_program("1 + (2 + (3 + f([ITEMS])))", "13", &zeros(3841), 3841, 254);
    // 255 named locals + `x` = 256 strings, no call; base K = 3840.
    let no_call_items = zeros(3840);
    let lets: String = (0..255)
        .map(|i| format!("    let v{i}: i32 = {i};\n"))
        .collect();
    let no_call = format!(
        "fn main() {{\n{lets}    let x = 1 + (2 + [{no_call_items}][3839]);\n    assert(x == 10);\n    return;\n}}\n"
    );
    for (label, src, base_steps) in [
        ("triple_256", triple, [8209u64, 8208]),
        ("no_call_256", no_call, [8203, 8203]),
    ] {
        for (opt, steps) in OPTS.iter().zip(base_steps) {
            let art = build(&src, opt, label);
            assert_eq!(function_strings(&art, "main"), 256, "{label} {opt}");
            assert_steps_threshold(&art, &format!("{label} {opt}"), steps, "ok");
        }
    }
}

/// A right operand that traps before the aggregate: the two left literals
/// are now loaded first, so the trap comes two Steps later than on
/// `ccb73432` (10 and 7 Steps there). That is the order correction itself;
/// nothing else is added at the budget edge.
#[test]
fn trap_before_the_aggregate_at_the_budget_edge() {
    let k = 4091;
    let src = format!(
        "fn d(a: i32, b: i32) -> i32 {{ return a / b; }}\n\
         fn f2(a: i32, xs: Sequence(i32)) -> i32 {{ return a + xs[{}]; }}\n\
         fn main() {{\n    let zero: i32 = 0;\n    let x = 1 + (2 + f2(d(1, zero), [{}]));\n    let _ = x;\n    return;\n}}\n",
        k - 1,
        zeros(k)
    );
    for (opt, steps) in OPTS.iter().zip([12u64, 9]) {
        let art = build(&src, opt, "trap_edge");
        assert_steps_threshold(&art, &format!("trap_edge {opt}"), steps, "trap");
        let free = run(&art, None);
        assert_eq!(free.error, "runtime trap: DivisionByZero");
        // `ccb73432` traps with 1 call and 2 frames as well.
        assert_eq!((free.calls, free.peak_frames), (1, 2), "trap_edge {opt}");
    }
}

/// The lower bound: with K pairwise distinct items, none equal to a held
/// literal, the K items and the held literals are all live when the sequence
/// is formed, so with the base's instructions it needs K + held registers
/// (4096 + 1 at K = 4095 for two literals). Keeping K = 4095 costs one more
/// instruction per literal beyond the first: the constant is loaded again
/// after the right operand. Pinned against `ccb73432` (8207/8206, 8209/8208).
#[test]
fn distinct_items_pay_one_step_per_extra_held_literal() {
    let cases = [
        ("1 + (2 + f([ITEMS]))", "10", [8207u64, 8206], 1u64),
        ("1 + (2 + (3 + f([ITEMS])))", "13", [8209, 8208], 2),
    ];
    for (expr, value, base_steps, extra) in cases {
        for (opt, base) in OPTS.iter().zip(base_steps) {
            let label = format!("distinct_{value}");
            let src = held_literal_program(expr, value, &distinct(4095), 4095, 0);
            let art = build(&src, opt, &label);
            assert_steps_threshold(&art, &format!("{label} {opt}"), base + extra, "ok");
            assert_eq!(function_strings(&art, "main"), 2, "{label} {opt}");
        }
    }
}

/// A wide literal cannot be loaded again in one instruction, so it waits in
/// a local slot named after a callee the function already calls: one store
/// and one load, no new string. A user local spelled like that callee is a
/// different slot and keeps its value. `ccb73432` accepts this program up to
/// K = 4091 with 8227/8226 Steps and 3 stores.
#[test]
fn spill_slot_never_touches_a_user_local() {
    let k = 4091;
    let src = format!(
        "fn g(xs: Sequence(i32)) -> i64 {{ if xs[{}] == 7 {{ return 7i64; }} return 0i64; }}\n\
         fn main() {{\n    let g_local: i64 = 5i64;\n    let x = 1 + (2 + g([{}]));\n    assert(x == 10i64);\n    assert(g_local == 5i64);\n    return;\n}}\n",
        k - 1,
        distinct(k)
    );
    for (opt, base) in OPTS.iter().zip([8227u64, 8226]) {
        let art = build(&src, opt, "wide_slot");
        assert_steps_threshold(&art, &format!("wide_slot {opt}"), base + 2, "ok");
        assert_eq!(function_strings(&art, "main"), 5, "wide_slot {opt}");
        let listing = disasm(&art);
        let main = function_listing(&listing, "main");
        assert_eq!(main.matches("STORE_VAR").count(), 3, "wide_slot {opt}");
    }
    let src = src
        .replace(&format!("xs[{}]", k - 1), &format!("xs[{k}]"))
        .replace(
            &format!("[{}]", distinct(k)),
            &format!("[{}]", distinct(k + 1)),
        );
    for opt in OPTS {
        let (ok, _) = compile_outcome(&src, opt, "wide_slot_4092");
        assert!(!ok, "wide_slot {opt} K=4092 must stay rejected");
    }
}

/// Scratch directories are created directly in the temporary directory and
/// removed with it, whatever the case label holds.
#[test]
fn scratch_directory_names_are_portable() {
    for label in [
        "i32_op_<<",
        "u8_op_/",
        "i64_op_|",
        "a:b*c?\"d<e>f\\g",
        "con",
        "..",
    ] {
        let name = scratch_dir_name(label);
        assert!(
            name.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'),
            "{label} -> {name}"
        );
        let scratch = Scratch::new(label);
        let path = scratch.0.clone();
        assert_eq!(
            path.parent(),
            Some(std::env::temp_dir().as_path()),
            "{label}"
        );
        assert!(path.join("root").is_dir());
        drop(scratch);
        assert!(!path.exists(), "{label} left {path:?}");
    }
}

/// #2136 E: a function at 256 strings whose held wide literals need more
/// slots than it has free callee names. `ccb73432` accepts each form up to
/// `base_k` with exactly 256 strings in `main`; route D rejected 13 of these
/// 20 forms at `base_k` with 257 strings. Each form: 253 (no call) or 252
/// (call) named i32 locals, `pads` statements `let _ = 0;`, and
/// `1 + (2 + (... + inner))` with `depth` unsuffixed literals over i64.
fn w256_program(
    depth: usize,
    call: bool,
    pads: usize,
    k: usize,
    lits: &[&str],
    expect: &str,
) -> String {
    let lets_n = if call { 252 } else { 253 };
    let mut src = String::new();
    if call {
        src.push_str(&format!(
            "fn g(xs: Sequence(i32)) -> i64 {{ if xs[{}] == 7 {{ return 7i64; }} return 0i64; }}\n",
            k - 1
        ));
    }
    src.push_str("fn main() {\n");
    for i in 0..lets_n {
        src.push_str(&format!("    let v{i}: i32 = {i};\n"));
    }
    for _ in 0..pads {
        src.push_str("    let _ = 0;\n");
    }
    let mut expr = if call {
        format!("g([{}])", distinct(k))
    } else {
        let mut items: Vec<String> = (0..k - 1).map(|i| format!("{}i64", 10 + i)).collect();
        items.push("7i64".to_string());
        format!("[{}][{}]", items.join(", "), k - 1)
    };
    assert_eq!(lits.len(), depth);
    for lit in lits.iter().rev() {
        expr = format!("{lit} + ({expr})");
    }
    src.push_str(&format!(
        "    let x = {expr};\n    assert(x == {expect});\n    return;\n}}\n"
    ));
    src
}

/// (depth, call, pads, ccb73432 K, Steps at K for O0 and O1 with this
/// lowering). `ccb73432` Steps at the same K, for comparison: no call
/// 5338 5339 5340 5336 / 5343 5344 5345 5341 / 5348 5349 5350 5346 (O0 = O1);
/// call d5 8238/8237 8237/8236 8236/8235 8235/8234, d6 8243/8242 8242/8241
/// 8241/8240 8240/8239. The difference is 2 per slot (store, load) and 4 per
/// replayed wide literal (three `LOAD_U32` and the `$int_const` call).
const W256_FORMS: [(usize, bool, usize, usize, [u64; 2]); 20] = [
    (4, false, 0, 960, [5340, 5340]),
    (4, false, 1, 960, [5343, 5343]),
    (4, false, 2, 960, [5348, 5348]),
    (4, false, 3, 959, [5336, 5336]),
    (5, false, 0, 960, [5347, 5347]),
    (5, false, 1, 960, [5352, 5352]),
    (5, false, 2, 960, [5357, 5357]),
    (5, false, 3, 959, [5343, 5343]),
    (6, false, 0, 960, [5356, 5356]),
    (6, false, 1, 960, [5361, 5361]),
    (6, false, 2, 960, [5366, 5366]),
    (6, false, 3, 959, [5350, 5350]),
    (5, true, 0, 3843, [8248, 8247]),
    (5, true, 1, 3842, [8247, 8246]),
    (5, true, 2, 3841, [8246, 8245]),
    (5, true, 3, 3840, [8245, 8244]),
    (6, true, 0, 3843, [8257, 8256]),
    (6, true, 1, 3842, [8256, 8255]),
    (6, true, 2, 3841, [8255, 8254]),
    (6, true, 3, 3840, [8254, 8253]),
];

const W256_LITS: [&str; 6] = ["1", "2", "3", "4", "5", "6"];

fn w256_expect(depth: usize) -> String {
    format!("{}i64", (1..=depth).sum::<usize>() + 7)
}

/// Every W256 form is accepted at the base's K with 256 strings in `main`,
/// computes its value, and is rejected at K + 1 like the base.
#[test]
fn wide_literals_at_256_strings_keep_the_base_boundary() {
    for (depth, call, pads, base_k, steps) in W256_FORMS {
        let label = format!(
            "w256_d{depth}_{}_p{pads}",
            if call { "call" } else { "nocall" }
        );
        let lits = &W256_LITS[..depth];
        let expect = w256_expect(depth);
        for opt in OPTS {
            let src = w256_program(depth, call, pads, base_k, lits, &expect);
            let (ok, diagnostic) = compile_outcome(&src, opt, &label);
            assert!(
                ok,
                "{label} {opt} K={base_k} must be accepted: {diagnostic}"
            );
            let art = build(&src, opt, &label);
            assert_eq!(function_strings(&art, "main"), 256, "{label} {opt}");
            assert_steps_threshold(
                &art,
                &format!("{label} {opt}"),
                steps[usize::from(opt == "O1")],
                "ok",
            );
            let src = w256_program(depth, call, pads, base_k + 1, lits, &expect);
            let (ok, _) = compile_outcome(&src, opt, &format!("{label}_k1"));
            assert!(!ok, "{label} {opt} K={} must stay rejected", base_k + 1);
        }
    }
}

/// A no-call W256 shape (253 named locals, two `let _ = 0;`) with other
/// literals and item widths: the replayed `$int_const` reproduces the exact
/// bit pattern, extrema and negative values included (the program asserts
/// the sum). Accepted at the base's K = 960 with 256 strings; the base runs
/// 5340 Steps (5348 for six literals), this lowering 8 more.
#[test]
fn replayed_wide_literals_keep_value_sign_and_width() {
    let cases: [(&str, &[&str], &str, &str, u64); 7] = [
        (
            "i64",
            &["9223372036854775807", "-9223372036854775808", "-1", "3"],
            "8i64",
            "distinct",
            5348,
        ),
        (
            "i64",
            &["-9223372036854775807", "-1", "-2", "-3"],
            "-9223372036854775806i64",
            "distinct",
            5348,
        ),
        (
            "i64",
            &[
                "9223372036854775807",
                "-9223372036854775808",
                "-1",
                "3",
                "-4",
                "5",
            ],
            "9i64",
            "distinct",
            5356,
        ),
        (
            "u64",
            &["18446744073709551600", "1", "2", "3"],
            "18446744073709551613u64",
            "zeros",
            5348,
        ),
        ("i8", &["1", "2", "3", "4"], "17i8", "zeros", 5348),
        (
            "i16",
            &["-32768", "1", "2", "3"],
            "-32755i16",
            "zeros",
            5348,
        ),
        ("i64", &["1", "2", "3", "4"], "17i64", "mixed", 5348),
    ];
    for (i, (suf, lits, expect, mode, steps)) in cases.into_iter().enumerate() {
        let pads = if lits.len() == 6 { 0 } else { 2 };
        for k in [960usize, 961] {
            let mut items: Vec<String> = (0..k - 1)
                .map(|j| match mode {
                    "distinct" => format!("{}{suf}", 10 + j),
                    "zeros" => format!("0{suf}"),
                    _ if j % 2 == 1 => format!("0{suf}"),
                    _ => format!("{}{suf}", 10 + j),
                })
                .collect();
            items.push(format!("7{suf}"));
            let mut expr = format!("[{}][{}]", items.join(", "), k - 1);
            for lit in lits.iter().rev() {
                expr = format!("{lit} + ({expr})");
            }
            let mut src = String::from("fn main() {\n");
            for v in 0..253 {
                src.push_str(&format!("    let v{v}: i32 = {v};\n"));
            }
            for _ in 0..pads {
                src.push_str("    let _ = 0;\n");
            }
            src.push_str(&format!(
                "    let x = {expr};\n    assert(x == {expect});\n    return;\n}}\n"
            ));
            for opt in OPTS {
                let label = format!("replay_value_{i}");
                if k == 961 {
                    let (ok, _) = compile_outcome(&src, opt, &label);
                    assert!(!ok, "{label} {opt} K=961 must stay rejected");
                    continue;
                }
                let art = build(&src, opt, &label);
                assert_eq!(function_strings(&art, "main"), 256, "{label} {opt}");
                assert_steps_threshold(&art, &format!("{label} {opt}"), steps, "ok");
            }
        }
    }
}

/// A right operand that traps with replayed and slotted wide literals held:
/// the five literals are evaluated before the call (20 Steps, plus 3 slot
/// stores), nothing after the trap runs, and Calls and Frames are those of
/// the base (1 call, 2 frames). `ccb73432` traps after 8210/8208 Steps.
#[test]
fn trap_with_replayed_wide_literals_held() {
    let k = 3843;
    let mut src = format!(
        "fn g(xs: Sequence(i32)) -> i64 {{ let z: i64 = 0i64; if xs[{}] == 7 {{ return 7i64 / z; }} return 0i64; }}\nfn main() {{\n",
        k - 1
    );
    for v in 0..252 {
        src.push_str(&format!("    let v{v}: i32 = {v};\n"));
    }
    src.push_str(&format!(
        "    let x = 1 + (2 + (3 + (4 + (5 + (g([{}]))))));\n    let _ = x;\n    return;\n}}\n",
        distinct(k)
    ));
    for (opt, steps) in OPTS.iter().zip([8233u64, 8231]) {
        let art = build(&src, opt, "replay_trap");
        assert_eq!(function_strings(&art, "main"), 256, "replay_trap {opt}");
        assert_steps_threshold(&art, &format!("replay_trap {opt}"), steps, "trap");
        let free = run(&art, None);
        assert_eq!(free.error, "runtime trap: DivisionByZero");
        assert_eq!((free.calls, free.peak_frames), (1, 2), "replay_trap {opt}");
    }
}

/// #2136 E correction: a callee that is called only in code O1 deletes (after
/// a `return` or `break` up to the next label) leaves the string table at
/// O1, so its name must never become a slot. Each program holds a wide-literal
/// chain over an i64 sequence with the function at the base's string count;
/// `dead_call_program` is the generator, `DEAD_CALL_CASES` the expected
/// outcome at the base's K - 1, K and K + 1 (pinned from `ccb73432`: accepted
/// with that many strings in the function and those Steps, or rejected with
/// the base's register diagnostic), and this lowering's Steps.
fn dead_call_program(variant: &str, s: usize, depth: usize, pads: usize, k: usize) -> String {
    let mut items: Vec<String> = (0..k - 1).map(|i| format!("{}i64", 10 + i)).collect();
    items.push("7i64".to_string());
    let mut e = format!("[{}][{}]", items.join(", "), k - 1);
    for v in (1..=depth).rev() {
        e = format!("{v} + ({e})");
    }
    let x = format!("{}i64", (1..=depth).sum::<usize>() + 7);
    let lets: String = (0..s)
        .map(|i| format!("    let v{i}: i32 = {i};\n"))
        .collect();
    let pad: String = (0..pads).map(|_| "    let _ = 0;\n").collect();
    let g = "fn g() -> i32 {\n    return 1;\n}\n";
    let dead = "    if false {\n        return;\n        let _ = g();\n    }\n";
    let tail = format!("    let x = {e};\n    assert(x == {x});\n    return;\n}}\n");
    match variant {
        "dead_true" => format!(
            "{g}fn main() {{\n{lets}{pad}{}{tail}",
            dead.replace("if false", "if true")
        ),
        "dead" => format!("{g}fn main() {{\n{lets}{pad}{dead}{tail}"),
        "live_dead" => format!("{g}fn main() {{\n{lets}{pad}{dead}    let _ = g();\n{tail}"),
        "multi" => format!(
            "{g}fn h() -> i32 {{\n    return 2;\n}}\nfn main() {{\n{lets}{pad}    if false {{\n        return;\n        let _ = g();\n        let _ = h();\n        let _ = g();\n    }}\n    let _ = h();\n{tail}"
        ),
        "nested" => format!(
            "{g}fn main() {{\n{lets}{pad}    if false {{\n        if true {{\n            return;\n            let _ = g();\n        }}\n    }}\n{tail}"
        ),
        "loop" => format!(
            "{g}fn main() {{\n{lets}{pad}{dead}    let mut i: i32 = 0;\n    while i < 2 {{\n        let x = {e};\n        assert(x == {x});\n        i = i + 1;\n    }}\n    return;\n}}\n"
        ),
        "closure" => format!(
            "{g}fn main() {{\n{lets}{pad}{dead}    let c: Closure(i32 -> i32) = (y => g() + y);\n    assert(c(0) == 1);\n{tail}"
        ),
        "early" => format!(
            "{g}fn h(c: bool) -> i64 {{\n{lets}{pad}    if c {{\n        return 0i64;\n        let _ = g();\n    }}\n    let x = {e};\n    return x;\n}}\nfn main() {{\n    assert(h(false) == {x});\n    return;\n}}\n"
        ),
        "recursion" => format!(
            "{g}fn r(n: i32) -> i64 {{\n{lets}{pad}    if n > 0 {{\n        return r(n - 1);\n        let _ = g();\n    }}\n    let x = {e};\n    return x;\n}}\nfn main() {{\n    assert(r(1) == {x});\n    return;\n}}\n"
        ),
        "shadow" => format!(
            "{g}fn main() {{\n{lets}{pad}{dead}    let g: i32 = 5;\n    let x = {e};\n    assert(x == {x});\n    assert(g == 5);\n    return;\n}}\n"
        ),
        other => panic!("unknown variant {other}"),
    }
}

/// An expected outcome: accepted with (strings in the literal's function,
/// `ccb73432` Steps, Steps here), or rejected with the base's diagnostic.
#[derive(Clone, Copy, Debug)]
enum P {
    Ok(usize, u64, u64),
    Rej(&'static str),
}

/// (variant, named locals, literals, pads, opt, `ccb73432` K, outcome at
/// K - 1, K, K + 1). Route E (d960014b) rejected 54 of these points that the
/// base accepts (257 strings), added one string at `dead_true` 252/4/1 O1,
/// and gave the string-limit diagnostic where the base gives the register one.
/// One dead-call case: see `DEAD_CALL_CASES`.
type DeadCallCase = (
    &'static str,
    usize,
    usize,
    usize,
    &'static str,
    usize,
    [P; 3],
);

#[rustfmt::skip]
static DEAD_CALL_CASES: [DeadCallCase; 117] = [
    ("closure", 251, 4, 0, "O1", 959, [P::Ok(256, 5340, 5340), P::Ok(256, 5345, 5353), P::Rej("register r4099, exceeding")]),
    ("closure", 251, 4, 1, "O1", 958, [P::Ok(256, 5336, 5336), P::Ok(256, 5341, 5341), P::Rej("register r4096, exceeding")]),
    ("closure", 251, 4, 2, "O1", 958, [P::Ok(256, 5337, 5337), P::Ok(256, 5342, 5344), P::Rej("register r4097, exceeding")]),
    ("closure", 251, 4, 3, "O1", 958, [P::Ok(256, 5338, 5338), P::Ok(256, 5343, 5347), P::Rej("register r4098, exceeding")]),
    ("closure", 251, 5, 0, "O1", 959, [P::Ok(256, 5345, 5345), P::Ok(256, 5350, 5362), P::Rej("register r4099, exceeding")]),
    ("closure", 251, 5, 1, "O1", 958, [P::Ok(256, 5341, 5341), P::Ok(256, 5346, 5348), P::Rej("register r4096, exceeding")]),
    ("closure", 251, 5, 2, "O1", 958, [P::Ok(256, 5342, 5342), P::Ok(256, 5347, 5351), P::Rej("register r4097, exceeding")]),
    ("closure", 251, 5, 3, "O1", 958, [P::Ok(256, 5343, 5343), P::Ok(256, 5348, 5356), P::Rej("register r4098, exceeding")]),
    ("closure", 251, 6, 0, "O1", 959, [P::Ok(256, 5350, 5352), P::Ok(256, 5355, 5371), P::Rej("register r4099, exceeding")]),
    ("closure", 251, 6, 1, "O1", 958, [P::Ok(256, 5346, 5346), P::Ok(256, 5351, 5355), P::Rej("register r4096, exceeding")]),
    ("closure", 251, 6, 2, "O1", 958, [P::Ok(256, 5347, 5347), P::Ok(256, 5352, 5360), P::Rej("register r4097, exceeding")]),
    ("closure", 251, 6, 3, "O1", 958, [P::Ok(256, 5348, 5348), P::Ok(256, 5353, 5365), P::Rej("register r4098, exceeding")]),
    ("dead", 253, 4, 0, "O1", 960, [P::Ok(256, 5336, 5336), P::Ok(256, 5341, 5349), P::Rej("register r4099, exceeding")]),
    ("dead", 253, 4, 1, "O1", 959, [P::Ok(256, 5332, 5332), P::Ok(256, 5337, 5337), P::Rej("register r4096, exceeding")]),
    ("dead", 253, 4, 2, "O1", 959, [P::Ok(256, 5333, 5333), P::Ok(256, 5338, 5340), P::Rej("register r4097, exceeding")]),
    ("dead", 253, 4, 3, "O1", 959, [P::Ok(256, 5334, 5334), P::Ok(256, 5339, 5343), P::Rej("register r4098, exceeding")]),
    ("dead", 253, 5, 0, "O1", 960, [P::Ok(256, 5341, 5341), P::Ok(256, 5346, 5358), P::Rej("register r4099, exceeding")]),
    ("dead", 253, 5, 1, "O1", 959, [P::Ok(256, 5337, 5337), P::Ok(256, 5342, 5344), P::Rej("register r4096, exceeding")]),
    ("dead", 253, 5, 2, "O1", 959, [P::Ok(256, 5338, 5338), P::Ok(256, 5343, 5347), P::Rej("register r4097, exceeding")]),
    ("dead", 253, 5, 3, "O1", 959, [P::Ok(256, 5339, 5339), P::Ok(256, 5344, 5352), P::Rej("register r4098, exceeding")]),
    ("dead", 253, 6, 0, "O1", 960, [P::Ok(256, 5346, 5348), P::Ok(256, 5351, 5367), P::Rej("register r4099, exceeding")]),
    ("dead", 253, 6, 1, "O1", 959, [P::Ok(256, 5342, 5342), P::Ok(256, 5347, 5351), P::Rej("register r4096, exceeding")]),
    ("dead", 253, 6, 2, "O1", 959, [P::Ok(256, 5343, 5343), P::Ok(256, 5348, 5356), P::Rej("register r4097, exceeding")]),
    ("dead", 253, 6, 3, "O1", 959, [P::Ok(256, 5344, 5344), P::Ok(256, 5349, 5361), P::Rej("register r4098, exceeding")]),
    ("dead_true", 252, 4, 1, "O1", 960, [P::Ok(255, 508, 508), P::Ok(255, 508, 508), P::Rej("register r4099, exceeding")]),
    ("dead_true", 253, 4, 0, "O1", 960, [P::Ok(256, 509, 509), P::Ok(256, 509, 509), P::Rej("register r4099, exceeding")]),
    ("dead_true", 253, 4, 1, "O1", 959, [P::Ok(256, 510, 510), P::Ok(256, 510, 510), P::Rej("register r4096, exceeding")]),
    ("dead_true", 253, 4, 2, "O1", 959, [P::Ok(256, 511, 511), P::Ok(256, 511, 511), P::Rej("register r4097, exceeding")]),
    ("dead_true", 253, 4, 3, "O1", 959, [P::Ok(256, 512, 512), P::Ok(256, 512, 512), P::Rej("register r4098, exceeding")]),
    ("dead_true", 253, 5, 0, "O1", 960, [P::Ok(256, 509, 509), P::Ok(256, 509, 509), P::Rej("register r4099, exceeding")]),
    ("dead_true", 253, 5, 1, "O1", 959, [P::Ok(256, 510, 510), P::Ok(256, 510, 510), P::Rej("register r4096, exceeding")]),
    ("dead_true", 253, 5, 2, "O1", 959, [P::Ok(256, 511, 511), P::Ok(256, 511, 511), P::Rej("register r4097, exceeding")]),
    ("dead_true", 253, 5, 3, "O1", 959, [P::Ok(256, 512, 512), P::Ok(256, 512, 512), P::Rej("register r4098, exceeding")]),
    ("dead_true", 253, 6, 0, "O1", 960, [P::Ok(256, 509, 509), P::Ok(256, 509, 509), P::Rej("register r4099, exceeding")]),
    ("dead_true", 253, 6, 1, "O1", 959, [P::Ok(256, 510, 510), P::Ok(256, 510, 510), P::Rej("register r4096, exceeding")]),
    ("dead_true", 253, 6, 2, "O1", 959, [P::Ok(256, 511, 511), P::Ok(256, 511, 511), P::Rej("register r4097, exceeding")]),
    ("dead_true", 253, 6, 3, "O1", 959, [P::Ok(256, 512, 512), P::Ok(256, 512, 512), P::Rej("register r4098, exceeding")]),
    ("early", 252, 4, 0, "O1", 959, [P::Ok(256, 5332, 5332), P::Ok(256, 5337, 5345), P::Rej("register r4099, exceeding")]),
    ("early", 252, 4, 1, "O1", 958, [P::Ok(256, 5328, 5328), P::Ok(256, 5333, 5333), P::Rej("register r4096, exceeding")]),
    ("early", 252, 4, 2, "O1", 958, [P::Ok(256, 5329, 5329), P::Ok(256, 5334, 5336), P::Rej("register r4097, exceeding")]),
    ("early", 252, 4, 3, "O1", 958, [P::Ok(256, 5330, 5330), P::Ok(256, 5335, 5339), P::Rej("register r4098, exceeding")]),
    ("early", 252, 5, 0, "O1", 959, [P::Ok(256, 5337, 5337), P::Ok(256, 5342, 5354), P::Rej("register r4099, exceeding")]),
    ("early", 252, 5, 1, "O1", 958, [P::Ok(256, 5333, 5333), P::Ok(256, 5338, 5340), P::Rej("register r4096, exceeding")]),
    ("early", 252, 5, 2, "O1", 958, [P::Ok(256, 5334, 5334), P::Ok(256, 5339, 5343), P::Rej("register r4097, exceeding")]),
    ("early", 252, 5, 3, "O1", 958, [P::Ok(256, 5335, 5335), P::Ok(256, 5340, 5348), P::Rej("register r4098, exceeding")]),
    ("early", 252, 6, 0, "O1", 959, [P::Ok(256, 5342, 5344), P::Ok(256, 5347, 5363), P::Rej("register r4099, exceeding")]),
    ("early", 252, 6, 1, "O1", 958, [P::Ok(256, 5338, 5338), P::Ok(256, 5343, 5347), P::Rej("register r4096, exceeding")]),
    ("early", 252, 6, 2, "O1", 958, [P::Ok(256, 5339, 5339), P::Ok(256, 5344, 5352), P::Rej("register r4097, exceeding")]),
    ("early", 252, 6, 3, "O1", 958, [P::Ok(256, 5340, 5340), P::Ok(256, 5345, 5357), P::Rej("register r4098, exceeding")]),
    ("live_dead", 252, 4, 0, "O0", 960, [P::Ok(256, 5338, 5338), P::Ok(256, 5343, 5349), P::Rej("register r4099, exceeding")]),
    ("live_dead", 252, 4, 0, "O1", 960, [P::Ok(256, 5337, 5337), P::Ok(256, 5342, 5348), P::Rej("register r4099, exceeding")]),
    ("live_dead", 252, 4, 1, "O0", 959, [P::Ok(256, 5334, 5334), P::Ok(256, 5339, 5339), P::Rej("register r4096, exceeding")]),
    ("live_dead", 252, 4, 1, "O1", 959, [P::Ok(256, 5333, 5333), P::Ok(256, 5338, 5338), P::Rej("register r4096, exceeding")]),
    ("live_dead", 252, 4, 2, "O0", 959, [P::Ok(256, 5335, 5335), P::Ok(256, 5340, 5342), P::Rej("register r4097, exceeding")]),
    ("live_dead", 252, 4, 2, "O1", 959, [P::Ok(256, 5334, 5334), P::Ok(256, 5339, 5341), P::Rej("register r4097, exceeding")]),
    ("live_dead", 252, 4, 3, "O0", 959, [P::Ok(256, 5336, 5336), P::Ok(256, 5341, 5345), P::Rej("register r4098, exceeding")]),
    ("live_dead", 252, 4, 3, "O1", 959, [P::Ok(256, 5335, 5335), P::Ok(256, 5340, 5344), P::Rej("register r4098, exceeding")]),
    ("loop", 252, 4, 0, "O1", 959, [P::Ok(256, 10175, 10175), P::Ok(256, 10185, 10193), P::Rej("register r4098, exceeding")]),
    ("loop", 252, 4, 1, "O1", 959, [P::Ok(256, 10176, 10176), P::Ok(256, 10186, 10202), P::Rej("register r4099, exceeding")]),
    ("loop", 252, 4, 2, "O1", 958, [P::Ok(256, 10167, 10167), P::Ok(256, 10177, 10177), P::Rej("register r4096, exceeding")]),
    ("loop", 252, 4, 3, "O1", 958, [P::Ok(256, 10168, 10168), P::Ok(256, 10178, 10182), P::Rej("register r4097, exceeding")]),
    ("loop", 252, 5, 0, "O1", 959, [P::Ok(256, 10185, 10185), P::Ok(256, 10195, 10211), P::Rej("register r4098, exceeding")]),
    ("loop", 252, 5, 1, "O1", 959, [P::Ok(256, 10186, 10186), P::Ok(256, 10196, 10220), P::Rej("register r4099, exceeding")]),
    ("loop", 252, 5, 2, "O1", 958, [P::Ok(256, 10177, 10177), P::Ok(256, 10187, 10191), P::Rej("register r4096, exceeding")]),
    ("loop", 252, 5, 3, "O1", 958, [P::Ok(256, 10178, 10178), P::Ok(256, 10188, 10196), P::Rej("register r4097, exceeding")]),
    ("loop", 252, 6, 0, "O1", 959, [P::Ok(256, 10195, 10195), P::Ok(256, 10205, 10229), P::Rej("register r4098, exceeding")]),
    ("loop", 252, 6, 1, "O1", 959, [P::Ok(256, 10196, 10200), P::Ok(256, 10206, 10238), P::Rej("register r4099, exceeding")]),
    ("loop", 252, 6, 2, "O1", 958, [P::Ok(256, 10187, 10187), P::Ok(256, 10197, 10205), P::Rej("register r4096, exceeding")]),
    ("loop", 252, 6, 3, "O1", 958, [P::Ok(256, 10188, 10188), P::Ok(256, 10198, 10214), P::Rej("register r4097, exceeding")]),
    ("multi", 252, 4, 0, "O1", 959, [P::Ok(256, 5332, 5332), P::Ok(256, 5337, 5339), P::Rej("register r4097, exceeding")]),
    ("multi", 252, 4, 1, "O1", 959, [P::Ok(256, 5333, 5333), P::Ok(256, 5338, 5342), P::Rej("register r4098, exceeding")]),
    ("multi", 252, 4, 2, "O1", 959, [P::Ok(256, 5334, 5334), P::Ok(256, 5339, 5345), P::Rej("register r4099, exceeding")]),
    ("multi", 252, 4, 3, "O1", 958, [P::Ok(256, 5330, 5330), P::Ok(256, 5335, 5335), P::Rej("register r4096, exceeding")]),
    ("multi", 252, 5, 0, "O1", 959, [P::Ok(256, 5337, 5337), P::Ok(256, 5342, 5346), P::Rej("register r4097, exceeding")]),
    ("multi", 252, 5, 1, "O1", 959, [P::Ok(256, 5338, 5338), P::Ok(256, 5343, 5349), P::Rej("register r4098, exceeding")]),
    ("multi", 252, 5, 2, "O1", 959, [P::Ok(256, 5339, 5339), P::Ok(256, 5344, 5354), P::Rej("register r4099, exceeding")]),
    ("multi", 252, 5, 3, "O1", 958, [P::Ok(256, 5335, 5335), P::Ok(256, 5340, 5342), P::Rej("register r4096, exceeding")]),
    ("multi", 252, 6, 0, "O1", 959, [P::Ok(256, 5342, 5342), P::Ok(256, 5347, 5353), P::Rej("register r4097, exceeding")]),
    ("multi", 252, 6, 1, "O1", 959, [P::Ok(256, 5343, 5343), P::Ok(256, 5348, 5358), P::Rej("register r4098, exceeding")]),
    ("multi", 252, 6, 2, "O1", 959, [P::Ok(256, 5344, 5346), P::Ok(256, 5349, 5363), P::Rej("register r4099, exceeding")]),
    ("multi", 252, 6, 3, "O1", 958, [P::Ok(256, 5340, 5340), P::Ok(256, 5345, 5349), P::Rej("register r4096, exceeding")]),
    ("nested", 253, 4, 0, "O1", 959, [P::Ok(256, 5331, 5331), P::Ok(256, 5336, 5336), P::Rej("register r4096, exceeding")]),
    ("nested", 253, 4, 1, "O1", 959, [P::Ok(256, 5332, 5332), P::Ok(256, 5337, 5339), P::Rej("register r4097, exceeding")]),
    ("nested", 253, 4, 2, "O1", 959, [P::Ok(256, 5333, 5333), P::Ok(256, 5338, 5342), P::Rej("register r4098, exceeding")]),
    ("nested", 253, 4, 3, "O1", 959, [P::Ok(256, 5334, 5334), P::Ok(256, 5339, 5347), P::Rej("register r4099, exceeding")]),
    ("nested", 253, 5, 0, "O1", 959, [P::Ok(256, 5336, 5336), P::Ok(256, 5341, 5343), P::Rej("register r4096, exceeding")]),
    ("nested", 253, 5, 1, "O1", 959, [P::Ok(256, 5337, 5337), P::Ok(256, 5342, 5346), P::Rej("register r4097, exceeding")]),
    ("nested", 253, 5, 2, "O1", 959, [P::Ok(256, 5338, 5338), P::Ok(256, 5343, 5351), P::Rej("register r4098, exceeding")]),
    ("nested", 253, 5, 3, "O1", 959, [P::Ok(256, 5339, 5339), P::Ok(256, 5344, 5356), P::Rej("register r4099, exceeding")]),
    ("nested", 253, 6, 0, "O1", 959, [P::Ok(256, 5341, 5341), P::Ok(256, 5346, 5350), P::Rej("register r4096, exceeding")]),
    ("nested", 253, 6, 1, "O1", 959, [P::Ok(256, 5342, 5342), P::Ok(256, 5347, 5355), P::Rej("register r4097, exceeding")]),
    ("nested", 253, 6, 2, "O1", 959, [P::Ok(256, 5343, 5343), P::Ok(256, 5348, 5360), P::Rej("register r4098, exceeding")]),
    ("nested", 253, 6, 3, "O1", 959, [P::Ok(256, 5344, 5346), P::Ok(256, 5349, 5365), P::Rej("register r4099, exceeding")]),
    ("recursion", 251, 4, 0, "O1", 958, [P::Ok(256, 5837, 5837), P::Ok(256, 5842, 5842), P::Rej("register r4096, exceeding")]),
    ("recursion", 251, 4, 1, "O1", 958, [P::Ok(256, 5839, 5839), P::Ok(256, 5844, 5846), P::Rej("register r4097, exceeding")]),
    ("recursion", 251, 4, 2, "O1", 958, [P::Ok(256, 5841, 5841), P::Ok(256, 5846, 5850), P::Rej("register r4098, exceeding")]),
    ("recursion", 251, 4, 3, "O1", 958, [P::Ok(256, 5843, 5843), P::Ok(256, 5848, 5854), P::Rej("register r4099, exceeding")]),
    ("recursion", 251, 5, 0, "O1", 958, [P::Ok(256, 5842, 5842), P::Ok(256, 5847, 5849), P::Rej("register r4096, exceeding")]),
    ("recursion", 251, 5, 1, "O1", 958, [P::Ok(256, 5844, 5844), P::Ok(256, 5849, 5853), P::Rej("register r4097, exceeding")]),
    ("recursion", 251, 5, 2, "O1", 958, [P::Ok(256, 5846, 5846), P::Ok(256, 5851, 5857), P::Rej("register r4098, exceeding")]),
    ("recursion", 251, 5, 3, "O1", 958, [P::Ok(256, 5848, 5848), P::Ok(256, 5853, 5863), P::Rej("register r4099, exceeding")]),
    ("recursion", 251, 6, 0, "O1", 958, [P::Ok(256, 5847, 5847), P::Ok(256, 5852, 5856), P::Rej("register r4096, exceeding")]),
    ("recursion", 251, 6, 1, "O1", 958, [P::Ok(256, 5849, 5849), P::Ok(256, 5854, 5860), P::Rej("register r4097, exceeding")]),
    ("recursion", 251, 6, 2, "O1", 958, [P::Ok(256, 5851, 5851), P::Ok(256, 5856, 5866), P::Rej("register r4098, exceeding")]),
    ("recursion", 251, 6, 3, "O1", 958, [P::Ok(256, 5853, 5855), P::Ok(256, 5858, 5872), P::Rej("register r4099, exceeding")]),
    ("shadow", 252, 4, 0, "O1", 960, [P::Ok(256, 5340, 5340), P::Ok(256, 5345, 5353), P::Rej("register r4099, exceeding")]),
    ("shadow", 252, 4, 1, "O1", 959, [P::Ok(256, 5336, 5336), P::Ok(256, 5341, 5341), P::Rej("register r4096, exceeding")]),
    ("shadow", 252, 4, 2, "O1", 959, [P::Ok(256, 5337, 5337), P::Ok(256, 5342, 5344), P::Rej("register r4097, exceeding")]),
    ("shadow", 252, 4, 3, "O1", 959, [P::Ok(256, 5338, 5338), P::Ok(256, 5343, 5347), P::Rej("register r4098, exceeding")]),
    ("shadow", 252, 5, 0, "O1", 960, [P::Ok(256, 5345, 5345), P::Ok(256, 5350, 5362), P::Rej("register r4099, exceeding")]),
    ("shadow", 252, 5, 1, "O1", 959, [P::Ok(256, 5341, 5341), P::Ok(256, 5346, 5348), P::Rej("register r4096, exceeding")]),
    ("shadow", 252, 5, 2, "O1", 959, [P::Ok(256, 5342, 5342), P::Ok(256, 5347, 5351), P::Rej("register r4097, exceeding")]),
    ("shadow", 252, 5, 3, "O1", 959, [P::Ok(256, 5343, 5343), P::Ok(256, 5348, 5356), P::Rej("register r4098, exceeding")]),
    ("shadow", 252, 6, 0, "O1", 960, [P::Ok(256, 5350, 5352), P::Ok(256, 5355, 5371), P::Rej("register r4099, exceeding")]),
    ("shadow", 252, 6, 1, "O1", 959, [P::Ok(256, 5346, 5346), P::Ok(256, 5351, 5355), P::Rej("register r4096, exceeding")]),
    ("shadow", 252, 6, 2, "O1", 959, [P::Ok(256, 5347, 5347), P::Ok(256, 5352, 5360), P::Rej("register r4097, exceeding")]),
    ("shadow", 252, 6, 3, "O1", 959, [P::Ok(256, 5348, 5348), P::Ok(256, 5353, 5365), P::Rej("register r4098, exceeding")]),
];

#[test]
fn names_of_calls_o1_deletes_are_never_slots() {
    for &(variant, s, depth, pads, opt, base_k, expected) in DEAD_CALL_CASES.iter() {
        let function = match variant {
            "early" => "h",
            "recursion" => "r",
            _ => "main",
        };
        for (k, want) in [base_k - 1, base_k, base_k + 1].into_iter().zip(expected) {
            let label = format!("deadcall_{variant}_{s}_{depth}_{pads}_{k}");
            let src = dead_call_program(variant, s, depth, pads, k);
            match want {
                P::Ok(strings, base_steps, steps) => {
                    let art = build(&src, opt, &label);
                    assert_eq!(function_strings(&art, function), strings, "{label} {opt}");
                    // Only the approved costs: a slot (store + load), a
                    // replayed wide literal (four instructions), per run.
                    assert!(steps >= base_steps, "{label} {opt}");
                    assert_steps_threshold(&art, &format!("{label} {opt}"), steps, "ok");
                }
                P::Rej(fragment) => {
                    let (ok, diagnostic) = compile_outcome(&src, opt, &label);
                    assert!(!ok, "{label} {opt} must stay rejected");
                    assert!(diagnostic.contains(fragment), "{label} {opt}: {diagnostic}");
                }
            }
        }
    }
}

/// A block right operand whose result register is the first one its
/// aggregate writes: a held constant cannot be loaded first into that
/// register (O1 would merge the two loads). With no free name it is loaded
/// first into another free register and reloaded after the block (+1 per
/// constant); it never gets a new slot name and never fails internally. The
/// base's K + 1 diagnostic is kept. (named locals, literals, items, pads,
/// `ccb73432` K, its Steps, Steps here at O0 and O1.)
#[test]
fn block_right_operand_reloads_a_constant_without_a_name() {
    let cases: [(usize, usize, &str, usize, usize, u64, u64); 4] = [
        (0, 2, "distinct", 0, 4095, 8202, 8203),
        (0, 4, "distinct", 1, 4094, 8205, 8208),
        (254, 3, "distinct", 0, 3841, 8204, 8206),
        (0, 3, "zeros", 0, 4095, 8204, 8204),
    ];
    for (s, depth, mode, pads, base_k, base_steps, steps) in cases {
        for k in [base_k, base_k + 1] {
            let mut items: Vec<String> = (0..k - 1)
                .map(|i| {
                    if mode == "zeros" {
                        "0".to_string()
                    } else {
                        (10 + i).to_string()
                    }
                })
                .collect();
            items.push("7".to_string());
            let mut e = format!(
                "{{\n        let _ = [{}];\n        3\n    }}",
                items.join(", ")
            );
            for v in (1..=depth).rev() {
                e = format!("{v} + ({e})");
            }
            let lets: String = (0..s)
                .map(|i| format!("    let v{i}: i32 = {i};\n"))
                .collect();
            let pad: String = (0..pads).map(|_| "    let _ = 0;\n").collect();
            let src = format!(
                "fn main() {{\n{lets}{pad}    let x = {e};\n    assert(x == {});\n    return;\n}}\n",
                (1..=depth).sum::<usize>() + 3
            );
            for opt in OPTS {
                let label = format!("block_rhs_{s}_{depth}_{mode}_{pads}_{k}");
                if k == base_k {
                    let art = build(&src, opt, &label);
                    assert_eq!(function_strings(&art, "main"), s + 1, "{label} {opt}");
                    assert!(steps >= base_steps);
                    assert_steps_threshold(&art, &format!("{label} {opt}"), steps, "ok");
                } else {
                    let (ok, diagnostic) = compile_outcome(&src, opt, &label);
                    assert!(!ok, "{label} {opt} must stay rejected");
                    assert!(
                        diagnostic.contains("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots"),
                        "{label} {opt}: {diagnostic}"
                    );
                }
            }
        }
    }
}

/// #2136 share budget (review 2026-12-28): literal-only aggregates under held
/// left literals may let equal constant operands share a register, at most
/// `held - 1` of them live at once. Route E spent that budget in an earlier
/// inner aggregate whose operand registers are reclaimed before the next
/// sibling is lowered, so the peak-setting sibling got fewer shares than the
/// base order needed and peaked one or two registers higher: `2f689472`
/// rejects 46 points of the families below that `ccb73432` accepts. The
/// budget is now given back when an aggregate's operand registers are
/// reclaimed. `aggregate_program` is the generator; `SHARE_CASES` pins, at the
/// base's K - 1, K and K + 1, the base's outcome (accepted with that many
/// strings in `main` and those Steps, or rejected with the base's register
/// diagnostic) and the Steps here. The variant `suffixed` (`1i32 + ...`) is
/// not a control: a suffixed left literal takes the same held-literal path.
fn aggregate_program(fam: &str, var: &str, depth: usize, k: usize) -> String {
    let fill = |n: usize| -> Vec<String> { (0..n).map(|i| (100 + i).to_string()).collect() };
    let strs = |xs: &[&str]| -> Vec<String> { xs.iter().map(|x| x.to_string()).collect() };
    let join = |xs: &[String]| xs.join(", ");
    let sfx = if var == "suffixed" { "i32" } else { "" };
    let wrap = |call: String, sfx: &str| {
        let mut e = call;
        for v in (1..=depth).rev() {
            e = format!("{v}{sfx} + ({e})");
        }
        e
    };
    let want = (1..=depth).sum::<usize>() + 7;
    let main = |e: String, sfx: &str| {
        format!("fn main() {{\n    assert({e} == {want}{sfx});\n    return;\n}}\n")
    };
    let seq2 = |idx: usize| {
        format!(
            "fn fs(xs: Sequence(Sequence(i32))) -> i32 {{\n    let ys = xs[{idx}];\n    return ys[{}];\n}}\n\n",
            k - 1
        )
    };
    // The big operand: three head items, distinct fill, then 7.
    let big = |head: &[&str]| -> Vec<String> {
        let mut v = strs(head);
        v.extend(fill(k - 4));
        v.push("7".to_string());
        v
    };
    let dup_head: &[&str] = &["0", "9", "0"];
    match fam {
        "S2" => {
            let (first, second) = match var {
                "nodup" => (strs(&["0", "9", "8"]), big(&["10", "11", "12"])),
                "lastdup" => (strs(&["0", "9", "8"]), big(dup_head)),
                _ => (strs(dup_head), big(dup_head)),
            };
            let call = format!("fs([[{}], [{}]])", join(&first), join(&second));
            format!("{}{}", seq2(1), main(wrap(call, sfx), sfx))
        }
        "rec2" => {
            let (a, b) = if var == "dup" {
                (strs(dup_head), big(dup_head))
            } else {
                (strs(&["0", "9", "8"]), big(&["10", "11", "12"]))
            };
            format!(
                "record P {{\n    a: Sequence(i32),\n    b: Sequence(i32),\n}}\n\nfn fs(p: P) -> i32 {{\n    let ys = p.b;\n    return ys[{}];\n}}\n\n{}",
                k - 1,
                main(wrap(format!("fs(P {{ a: [{}], b: [{}] }})", join(&a), join(&b)), ""), "")
            )
        }
        "seqrec" => {
            let mut items: Vec<String> = if var == "dup" {
                vec!["Q { a: 0, b: 9 }".to_string(); k - 1]
            } else {
                (0..k - 1)
                    .map(|i| format!("Q {{ a: {}, b: {} }}", 100 + 2 * i, 101 + 2 * i))
                    .collect()
            };
            items.push(
                if var == "dup" {
                    "Q { a: 0, b: 7 }"
                } else {
                    "Q { a: 8, b: 7 }"
                }
                .to_string(),
            );
            format!(
                "record Q {{\n    a: i32,\n    b: i32,\n}}\n\nfn fs(xs: Sequence(Q)) -> i32 {{\n    let q = xs[{}];\n    return q.b;\n}}\n\n{}",
                k - 1,
                main(wrap(format!("fs([{}])", join(&items)), ""), "")
            )
        }
        "nest3" => {
            let (a, b, c) = if var == "dup" {
                (strs(dup_head), strs(dup_head), big(dup_head))
            } else {
                (
                    strs(&["0", "9", "8"]),
                    strs(&["20", "21", "22"]),
                    big(&["10", "11", "12"]),
                )
            };
            format!(
                "fn fs(xs: Sequence(Sequence(Sequence(i32)))) -> i32 {{\n    let ys = xs[1];\n    let zs = ys[1];\n    return zs[{}];\n}}\n\n{}",
                k - 1,
                main(
                    wrap(format!("fs([[[{}]], [[{}], [{}]]])", join(&a), join(&b), join(&c)), ""),
                    ""
                )
            )
        }
        "mixrec" => {
            let (x, y, z, a) = if var == "distinct" {
                ("1", "2", "3", strs(&["0", "9", "8"]))
            } else {
                ("0", "0", "0", strs(dup_head))
            };
            let head: &[&str] = if var == "distinct" {
                &["10", "11", "12"]
            } else {
                dup_head
            };
            let s = |xs: Vec<String>| -> Vec<String> {
                xs.into_iter().map(|x| format!("{x}{sfx}")).collect()
            };
            let call = format!(
                "fs(M {{ x: {x}{sfx}, a: [{}], y: {y}{sfx}, b: [{}], z: {z}{sfx} }})",
                join(&s(a)),
                join(&s(big(head)))
            );
            format!(
                "record M {{\n    x: i32,\n    a: Sequence(i32),\n    y: i32,\n    b: Sequence(i32),\n    z: i32,\n}}\n\nfn fs(m: M) -> i32 {{\n    let ys = m.b;\n    return ys[{}];\n}}\n\n{}",
                k - 1,
                main(wrap(call, sfx), sfx)
            )
        }
        "recseq" => {
            let (qa, qb, head) = if var == "distinct" {
                ("1", "2", &["10", "11", "12"][..])
            } else {
                ("0", "0", dup_head)
            };
            format!(
                "record Q {{\n    a: i32,\n    b: i32,\n}}\n\nrecord R {{\n    q: Q,\n    s: Sequence(i32),\n}}\n\nfn fs(r: R) -> i32 {{\n    let ys = r.s;\n    return ys[{}];\n}}\n\n{}",
                k - 1,
                main(
                    wrap(format!("fs(R {{ q: Q {{ a: {qa}, b: {qb} }}, s: [{}] }})", join(&big(head))), ""),
                    ""
                )
            )
        }
        "empty" => {
            if var == "empty_first" {
                let call = format!("fs([[], [{}]])", join(&big(dup_head)));
                format!("{}{}", seq2(1), main(wrap(call, ""), ""))
            } else {
                let call = format!("fs([[0, 0], [], [{}]])", join(&big(dup_head)));
                format!("{}{}", seq2(2), main(wrap(call, ""), ""))
            }
        }
        "deepmix" => {
            let (a, head) = if var == "distinct" {
                (strs(&["0", "9", "8"]), &["10", "11", "12"][..])
            } else {
                (strs(dup_head), dup_head)
            };
            let call = format!(
                "fs([P {{ a: [{}], b: [0] }}, P {{ a: [{}], b: [{}] }}])",
                join(&a),
                join(&a),
                join(&big(head))
            );
            format!(
                "record P {{\n    a: Sequence(i32),\n    b: Sequence(i32),\n}}\n\nfn fs(ps: Sequence(P)) -> i32 {{\n    let p = ps[1];\n    let ys = p.b;\n    return ys[{}];\n}}\n\n{}",
                k - 1,
                main(wrap(call, ""), "")
            )
        }
        other => panic!("unknown family {other}"),
    }
}

/// FNV-1a 64 of a generated program, pinned in `SHARE_CASES` so the tests
/// compile exactly the programs that were measured against `ccb73432`.
fn fnv1a64(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// An aggregate whose operand registers are reclaimed reserves its result
/// register before its operands, so the result is never one of them. The one
/// exception is by design: the outermost literal-only aggregate under held
/// left literals is formed in place, its result written into its lowest
/// operand register, the one evaluated first (the VM reads every operand
/// before it writes the result; `2f689472` and earlier routes do the same).
/// That operand need not be listed first (a record written in reverse of its
/// declaration order lists it last) and may repeat (shared constants). So a
/// result register may equal the lowest operand register and no other.
fn assert_no_result_alias(listing: &str, label: &str) {
    for (line, dst, items) in aggregate_lines(listing) {
        if items.contains(&dst) {
            let lowest = *items.iter().min().expect("operands");
            assert_eq!(
                dst, lowest,
                "{label}: result register aliases an operand that is not the lowest: {line}"
            );
        }
    }
}

/// Every `MAKE_SEQUENCE` / `MAKE_RECORD` line with its result register and
/// operand registers, in listing order.
fn aggregate_lines(listing: &str) -> Vec<(String, u32, Vec<u32>)> {
    let mut out = Vec::new();
    for line in listing.lines() {
        let line = line.trim();
        let Some(at) = line
            .find("MAKE_SEQUENCE r")
            .or_else(|| line.find("MAKE_RECORD r"))
        else {
            continue;
        };
        let rest = &line[at..];
        let dst: u32 = rest[rest.find(" r").expect("dst") + 2..]
            .chars()
            .take_while(char::is_ascii_digit)
            .collect::<String>()
            .parse()
            .expect("dst register");
        let items: Vec<u32> = rest[rest.find('[').expect("items")..]
            .trim_matches(|c| c == '[' || c == ']')
            .split(", ")
            .filter(|r| !r.is_empty())
            .map(|r| r.trim_start_matches('r').parse().expect("operand register"))
            .collect();
        out.push((line.to_string(), dst, items));
    }
    out
}

type ShareCase = (
    &'static str,
    &'static str,
    usize,
    &'static str,
    usize,
    u64,
    [P; 3],
);

fn check_share_cases(cases: &[ShareCase]) {
    for &(fam, var, depth, opt, base_k, fnv, ref expected) in cases {
        assert_eq!(
            fnv1a64(&aggregate_program(fam, var, depth, base_k)),
            fnv,
            "{fam} {var} {depth}: generator differs from the measured program"
        );
        for (k, want) in [base_k - 1, base_k, base_k + 1].into_iter().zip(expected) {
            let label = format!("share_{fam}_{var}_{depth}_{k}");
            let src = aggregate_program(fam, var, depth, k);
            match *want {
                P::Ok(strings, base_steps, steps) => {
                    let art = build(&src, opt, &label);
                    assert_eq!(function_strings(&art, "main"), strings, "{label} {opt}");
                    // Sharing changes register numbers only; the extra Steps
                    // are the approved constant reloads (one each).
                    assert!(
                        steps >= base_steps && steps - base_steps <= depth as u64,
                        "{label} {opt}"
                    );
                    assert_steps_threshold(&art, &format!("{label} {opt}"), steps, "ok");
                    let free = run(&art, None);
                    assert_eq!((free.calls, free.peak_frames), (1, 2), "{label} {opt}");
                    assert_no_result_alias(&disasm(&art), &format!("{label} {opt}"));
                }
                P::Rej(fragment) => {
                    let (ok, diagnostic) = compile_outcome(&src, opt, &label);
                    assert!(!ok, "{label} {opt} must stay rejected");
                    assert!(diagnostic.contains(fragment), "{label} {opt}: {diagnostic}");
                }
            }
        }
    }
}

#[test]
fn share_budget_sequence_of_two_sequences_matches_the_base() {
    check_share_cases(&SHARE_CASES[..SHARE_S2_END]);
}

#[test]
fn share_budget_records_and_nested_sequences_match_the_base() {
    check_share_cases(&SHARE_CASES[SHARE_S2_END..SHARE_EXT_END]);
}

#[test]
fn share_budget_mixed_aggregates_match_the_base() {
    check_share_cases(&SHARE_CASES[SHARE_EXT_END..]);
}

/// A user local spelled exactly like the callee (`g`, not `g_local`): the
/// local is lowered under its own slot name, so the spill slot named after
/// the callee never touches it. `ccb73432` accepts K = 4091 (8227/8226 Steps,
/// 5 strings in `main`, 2 stores) and rejects K = 4092.
#[test]
fn spill_slot_never_touches_a_user_local_named_like_the_callee() {
    let program = |k: usize| {
        format!(
            "fn g(xs: Sequence(i32)) -> i64 {{ if xs[{}] == 7 {{ return 7i64; }} return 0i64; }}\n\
             fn main() {{\n    let g: i64 = 5i64;\n    let x = 1 + (2 + g([{}]));\n    assert(x == 10i64);\n    assert(g == 5i64);\n    return;\n}}\n",
            k - 1,
            distinct(k)
        )
    };
    for (opt, base) in OPTS.iter().zip([8227u64, 8226]) {
        let art = build(&program(4091), opt, "local_g");
        assert_eq!(function_strings(&art, "main"), 5, "local_g {opt}");
        assert_steps_threshold(&art, &format!("local_g {opt}"), base + 2, "ok");
        let free = run(&art, None);
        assert_eq!((free.calls, free.peak_frames), (1, 2), "local_g {opt}");
        let (ok, diagnostic) = compile_outcome(&program(4092), opt, "local_g_4092");
        assert!(!ok, "local_g {opt} K=4092 must stay rejected");
        assert!(
            diagnostic.contains("register r4096, exceeding the register budget of 4096; requires 4097 register slots"),
            "local_g {opt}: {diagnostic}"
        );
    }
}

/// (family, variant, depth, opt, `ccb73432` K, FNV-1a 64 of the program at
/// that K, outcome at K - 1, K, K + 1: accepted with that many strings in
/// `main`, the base's Steps and the Steps here, or rejected with the base's
/// register diagnostic). `2f689472` rejects 46 of the accepted points.
const SHARE_S2_END: usize = 40;
const SHARE_EXT_END: usize = 100;
#[rustfmt::skip]
static SHARE_CASES: [ShareCase; 190] = [
    ("S2", "dup", 1, "O0", 4093, 0xc70a1daa4a523b4a, [P::Ok(1, 8211, 8211), P::Ok(1, 8213, 8213), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("S2", "dup", 1, "O1", 4093, 0xc70a1daa4a523b4a, [P::Ok(1, 8209, 8209), P::Ok(1, 8211, 8211), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("S2", "dup", 2, "O0", 4093, 0xd3a42d657247f9f1, [P::Ok(1, 8213, 8213), P::Ok(1, 8215, 8215), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("S2", "dup", 2, "O1", 4093, 0xd3a42d657247f9f1, [P::Ok(1, 8211, 8211), P::Ok(1, 8213, 8213), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("S2", "dup", 3, "O0", 4093, 0x2b311c8252a20097, [P::Ok(1, 8215, 8215), P::Ok(1, 8217, 8218), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("S2", "dup", 3, "O1", 4093, 0x2b311c8252a20097, [P::Ok(1, 8213, 8213), P::Ok(1, 8215, 8216), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("S2", "dup", 4, "O0", 4093, 0x6795a08f7f724f2d, [P::Ok(1, 8217, 8218), P::Ok(1, 8219, 8221), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("S2", "dup", 4, "O1", 4093, 0x6795a08f7f724f2d, [P::Ok(1, 8215, 8216), P::Ok(1, 8217, 8219), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("S2", "dup", 5, "O0", 4093, 0x56725f3f621cb692, [P::Ok(1, 8219, 8221), P::Ok(1, 8221, 8224), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("S2", "dup", 5, "O1", 4093, 0x56725f3f621cb692, [P::Ok(1, 8217, 8219), P::Ok(1, 8219, 8222), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("S2", "lastdup", 1, "O0", 4093, 0x3c2d3337cfcc1ac2, [P::Ok(1, 8211, 8211), P::Ok(1, 8213, 8213), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("S2", "lastdup", 1, "O1", 4093, 0x3c2d3337cfcc1ac2, [P::Ok(1, 8209, 8209), P::Ok(1, 8211, 8211), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("S2", "lastdup", 2, "O0", 4093, 0xbfcd780b7718ac59, [P::Ok(1, 8213, 8213), P::Ok(1, 8215, 8215), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("S2", "lastdup", 2, "O1", 4093, 0xbfcd780b7718ac59, [P::Ok(1, 8211, 8211), P::Ok(1, 8213, 8213), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("S2", "lastdup", 3, "O0", 4093, 0xfb6dbed2899bfb6f, [P::Ok(1, 8215, 8215), P::Ok(1, 8217, 8218), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("S2", "lastdup", 3, "O1", 4093, 0xfb6dbed2899bfb6f, [P::Ok(1, 8213, 8213), P::Ok(1, 8215, 8216), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("S2", "lastdup", 4, "O0", 4093, 0x91062a3722e4d6f5, [P::Ok(1, 8217, 8218), P::Ok(1, 8219, 8221), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("S2", "lastdup", 4, "O1", 4093, 0x91062a3722e4d6f5, [P::Ok(1, 8215, 8216), P::Ok(1, 8217, 8219), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("S2", "lastdup", 5, "O0", 4093, 0x528f19c42b34edba, [P::Ok(1, 8219, 8221), P::Ok(1, 8221, 8224), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("S2", "lastdup", 5, "O1", 4093, 0x528f19c42b34edba, [P::Ok(1, 8217, 8219), P::Ok(1, 8219, 8222), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("S2", "nodup", 1, "O0", 4093, 0x87343f113cddae17, [P::Ok(1, 8211, 8211), P::Ok(1, 8213, 8213), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("S2", "nodup", 1, "O1", 4093, 0x87343f113cddae17, [P::Ok(1, 8209, 8209), P::Ok(1, 8211, 8211), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("S2", "nodup", 2, "O0", 4093, 0x9a98ef2d58fd6be6, [P::Ok(1, 8213, 8213), P::Ok(1, 8215, 8216), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("S2", "nodup", 2, "O1", 4093, 0x9a98ef2d58fd6be6, [P::Ok(1, 8211, 8211), P::Ok(1, 8213, 8214), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("S2", "nodup", 3, "O0", 4093, 0x5a5c80c1012efa52, [P::Ok(1, 8215, 8216), P::Ok(1, 8217, 8219), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("S2", "nodup", 3, "O1", 4093, 0x5a5c80c1012efa52, [P::Ok(1, 8213, 8214), P::Ok(1, 8215, 8217), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("S2", "nodup", 4, "O0", 4093, 0xcdda98cb11895c08, [P::Ok(1, 8217, 8219), P::Ok(1, 8219, 8222), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("S2", "nodup", 4, "O1", 4093, 0xcdda98cb11895c08, [P::Ok(1, 8215, 8217), P::Ok(1, 8217, 8220), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("S2", "nodup", 5, "O0", 4093, 0x769d8c073290639d, [P::Ok(1, 8219, 8222), P::Ok(1, 8221, 8225), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("S2", "nodup", 5, "O1", 4093, 0x769d8c073290639d, [P::Ok(1, 8217, 8220), P::Ok(1, 8219, 8223), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("S2", "suffixed", 1, "O0", 4093, 0xa08da2d289b73896, [P::Ok(1, 8211, 8211), P::Ok(1, 8213, 8213), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("S2", "suffixed", 1, "O1", 4093, 0xa08da2d289b73896, [P::Ok(1, 8209, 8209), P::Ok(1, 8211, 8211), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("S2", "suffixed", 2, "O0", 4093, 0x071ea586dac6b007, [P::Ok(1, 8213, 8213), P::Ok(1, 8215, 8215), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("S2", "suffixed", 2, "O1", 4093, 0x071ea586dac6b007, [P::Ok(1, 8211, 8211), P::Ok(1, 8213, 8213), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("S2", "suffixed", 3, "O0", 4093, 0x2337070e6892c1a5, [P::Ok(1, 8215, 8215), P::Ok(1, 8217, 8218), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("S2", "suffixed", 3, "O1", 4093, 0x2337070e6892c1a5, [P::Ok(1, 8213, 8213), P::Ok(1, 8215, 8216), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("S2", "suffixed", 4, "O0", 4093, 0x09facb6d60251efd, [P::Ok(1, 8217, 8218), P::Ok(1, 8219, 8221), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("S2", "suffixed", 4, "O1", 4093, 0x09facb6d60251efd, [P::Ok(1, 8215, 8216), P::Ok(1, 8217, 8219), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("S2", "suffixed", 5, "O0", 4093, 0xb78791d15de834f2, [P::Ok(1, 8219, 8221), P::Ok(1, 8221, 8224), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("S2", "suffixed", 5, "O1", 4093, 0xb78791d15de834f2, [P::Ok(1, 8217, 8219), P::Ok(1, 8219, 8222), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("nest3", "dup", 1, "O0", 4091, 0x700581065d9b1404, [P::Ok(1, 8223, 8223), P::Ok(1, 8225, 8225), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("nest3", "dup", 1, "O1", 4091, 0x700581065d9b1404, [P::Ok(1, 8220, 8220), P::Ok(1, 8222, 8222), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("nest3", "dup", 2, "O0", 4091, 0x4aa718ccb7c1c271, [P::Ok(1, 8225, 8225), P::Ok(1, 8227, 8227), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("nest3", "dup", 2, "O1", 4091, 0x4aa718ccb7c1c271, [P::Ok(1, 8222, 8222), P::Ok(1, 8224, 8224), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("nest3", "dup", 3, "O0", 4091, 0x9cf6a182d9419e4b, [P::Ok(1, 8227, 8227), P::Ok(1, 8229, 8230), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("nest3", "dup", 3, "O1", 4091, 0x9cf6a182d9419e4b, [P::Ok(1, 8224, 8224), P::Ok(1, 8226, 8227), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("nest3", "dup", 4, "O0", 4091, 0x0cd01f7b3a42fbab, [P::Ok(1, 8229, 8230), P::Ok(1, 8231, 8233), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("nest3", "dup", 4, "O1", 4091, 0x0cd01f7b3a42fbab, [P::Ok(1, 8226, 8227), P::Ok(1, 8228, 8230), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("nest3", "dup", 5, "O0", 4091, 0x0580ac55cfd4ca60, [P::Ok(1, 8231, 8233), P::Ok(1, 8233, 8236), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("nest3", "dup", 5, "O1", 4091, 0x0580ac55cfd4ca60, [P::Ok(1, 8228, 8230), P::Ok(1, 8230, 8233), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("nest3", "nodup", 1, "O0", 4091, 0x34086f80f7ca5a61, [P::Ok(1, 8223, 8223), P::Ok(1, 8225, 8225), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("nest3", "nodup", 1, "O1", 4091, 0x34086f80f7ca5a61, [P::Ok(1, 8220, 8220), P::Ok(1, 8222, 8222), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("nest3", "nodup", 2, "O0", 4091, 0xa8195dd2a7e8de14, [P::Ok(1, 8225, 8225), P::Ok(1, 8227, 8228), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("nest3", "nodup", 2, "O1", 4091, 0xa8195dd2a7e8de14, [P::Ok(1, 8222, 8222), P::Ok(1, 8224, 8225), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("nest3", "nodup", 3, "O0", 4091, 0xacbccd65d656af54, [P::Ok(1, 8227, 8228), P::Ok(1, 8229, 8231), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("nest3", "nodup", 3, "O1", 4091, 0xacbccd65d656af54, [P::Ok(1, 8224, 8225), P::Ok(1, 8226, 8228), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("nest3", "nodup", 4, "O0", 4091, 0x7d1d8d566e72a40e, [P::Ok(1, 8229, 8231), P::Ok(1, 8231, 8234), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("nest3", "nodup", 4, "O1", 4091, 0x7d1d8d566e72a40e, [P::Ok(1, 8226, 8228), P::Ok(1, 8228, 8231), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("nest3", "nodup", 5, "O0", 4091, 0x2eca0d762cd1416b, [P::Ok(1, 8231, 8234), P::Ok(1, 8233, 8237), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("nest3", "nodup", 5, "O1", 4091, 0x2eca0d762cd1416b, [P::Ok(1, 8228, 8231), P::Ok(1, 8230, 8234), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("rec2", "dup", 1, "O0", 4093, 0x8185791487e72702, [P::Ok(2, 8208, 8208), P::Ok(2, 8210, 8210), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("rec2", "dup", 1, "O1", 4093, 0x8185791487e72702, [P::Ok(2, 8206, 8206), P::Ok(2, 8208, 8208), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("rec2", "dup", 2, "O0", 4093, 0x8162c5128171084f, [P::Ok(2, 8210, 8210), P::Ok(2, 8212, 8212), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("rec2", "dup", 2, "O1", 4093, 0x8162c5128171084f, [P::Ok(2, 8208, 8208), P::Ok(2, 8210, 8210), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("rec2", "dup", 3, "O0", 4093, 0xa1900861ecac4be3, [P::Ok(2, 8212, 8212), P::Ok(2, 8214, 8215), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("rec2", "dup", 3, "O1", 4093, 0xa1900861ecac4be3, [P::Ok(2, 8210, 8210), P::Ok(2, 8212, 8213), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("rec2", "dup", 4, "O0", 4093, 0xfafcac2012179253, [P::Ok(2, 8214, 8215), P::Ok(2, 8216, 8218), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("rec2", "dup", 4, "O1", 4093, 0xfafcac2012179253, [P::Ok(2, 8212, 8213), P::Ok(2, 8214, 8216), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("rec2", "dup", 5, "O0", 4093, 0x4db2222a63246a2e, [P::Ok(2, 8216, 8218), P::Ok(2, 8218, 8221), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("rec2", "dup", 5, "O1", 4093, 0x4db2222a63246a2e, [P::Ok(2, 8214, 8216), P::Ok(2, 8216, 8219), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("rec2", "nodup", 1, "O0", 4093, 0xef5a6c713b425195, [P::Ok(2, 8208, 8208), P::Ok(2, 8210, 8210), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("rec2", "nodup", 1, "O1", 4093, 0xef5a6c713b425195, [P::Ok(2, 8206, 8206), P::Ok(2, 8208, 8208), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("rec2", "nodup", 2, "O0", 4093, 0xa65b86097dfe7bca, [P::Ok(2, 8210, 8210), P::Ok(2, 8212, 8213), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("rec2", "nodup", 2, "O1", 4093, 0xa65b86097dfe7bca, [P::Ok(2, 8208, 8208), P::Ok(2, 8210, 8211), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("rec2", "nodup", 3, "O0", 4093, 0x57463f4b787fef44, [P::Ok(2, 8212, 8213), P::Ok(2, 8214, 8216), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("rec2", "nodup", 3, "O1", 4093, 0x57463f4b787fef44, [P::Ok(2, 8210, 8211), P::Ok(2, 8212, 8214), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("rec2", "nodup", 4, "O0", 4093, 0xcc62f7074ed5c908, [P::Ok(2, 8214, 8216), P::Ok(2, 8216, 8219), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("rec2", "nodup", 4, "O1", 4093, 0xcc62f7074ed5c908, [P::Ok(2, 8212, 8214), P::Ok(2, 8214, 8217), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("rec2", "nodup", 5, "O0", 4093, 0x484c638e9da4da83, [P::Ok(2, 8216, 8219), P::Ok(2, 8218, 8222), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("rec2", "nodup", 5, "O1", 4093, 0x484c638e9da4da83, [P::Ok(2, 8214, 8217), P::Ok(2, 8216, 8220), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("seqrec", "dup", 1, "O0", 4093, 0xf996c4ca3b5896ba, [P::Ok(2, 16384, 16384), P::Ok(2, 16388, 16388), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("seqrec", "dup", 1, "O1", 4093, 0xf996c4ca3b5896ba, [P::Ok(2, 16382, 16382), P::Ok(2, 16386, 16386), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("seqrec", "dup", 2, "O0", 4093, 0x91e43a324b16885d, [P::Ok(2, 16386, 16386), P::Ok(2, 16390, 16391), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("seqrec", "dup", 2, "O1", 4093, 0x91e43a324b16885d, [P::Ok(2, 16384, 16384), P::Ok(2, 16388, 16389), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("seqrec", "dup", 3, "O0", 4093, 0x134f2f785a7b2981, [P::Ok(2, 16388, 16389), P::Ok(2, 16392, 16394), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("seqrec", "dup", 3, "O1", 4093, 0x134f2f785a7b2981, [P::Ok(2, 16386, 16387), P::Ok(2, 16390, 16392), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("seqrec", "dup", 4, "O0", 4093, 0xb0baf569f5334b73, [P::Ok(2, 16390, 16392), P::Ok(2, 16394, 16397), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("seqrec", "dup", 4, "O1", 4093, 0xb0baf569f5334b73, [P::Ok(2, 16388, 16390), P::Ok(2, 16392, 16395), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("seqrec", "dup", 5, "O0", 4093, 0x74e627999173788e, [P::Ok(2, 16392, 16395), P::Ok(2, 16396, 16400), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("seqrec", "dup", 5, "O1", 4093, 0x74e627999173788e, [P::Ok(2, 16390, 16393), P::Ok(2, 16394, 16398), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("seqrec", "nodup", 1, "O0", 4093, 0x13d1c1d6f5a17c1a, [P::Ok(2, 16384, 16384), P::Ok(2, 16388, 16388), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("seqrec", "nodup", 1, "O1", 4093, 0x13d1c1d6f5a17c1a, [P::Ok(2, 16382, 16382), P::Ok(2, 16386, 16386), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("seqrec", "nodup", 2, "O0", 4093, 0xe4db4f052296b419, [P::Ok(2, 16386, 16386), P::Ok(2, 16390, 16391), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("seqrec", "nodup", 2, "O1", 4093, 0xe4db4f052296b419, [P::Ok(2, 16384, 16384), P::Ok(2, 16388, 16389), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("seqrec", "nodup", 3, "O0", 4093, 0x4141e0b5de608d7d, [P::Ok(2, 16388, 16389), P::Ok(2, 16392, 16394), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("seqrec", "nodup", 3, "O1", 4093, 0x4141e0b5de608d7d, [P::Ok(2, 16386, 16387), P::Ok(2, 16390, 16392), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("seqrec", "nodup", 4, "O0", 4093, 0x86c949464bf07bf3, [P::Ok(2, 16390, 16392), P::Ok(2, 16394, 16397), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("seqrec", "nodup", 4, "O1", 4093, 0x86c949464bf07bf3, [P::Ok(2, 16388, 16390), P::Ok(2, 16392, 16395), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("seqrec", "nodup", 5, "O0", 4093, 0xcafdfa0a89a19fee, [P::Ok(2, 16392, 16395), P::Ok(2, 16396, 16400), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("seqrec", "nodup", 5, "O1", 4093, 0xcafdfa0a89a19fee, [P::Ok(2, 16390, 16393), P::Ok(2, 16394, 16398), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("deepmix", "distinct", 1, "O0", 4091, 0xcf2435eafde547da, [P::Ok(2, 8222, 8222), P::Ok(2, 8224, 8224), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("deepmix", "distinct", 1, "O1", 4091, 0xcf2435eafde547da, [P::Ok(2, 8219, 8219), P::Ok(2, 8221, 8221), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("deepmix", "distinct", 2, "O0", 4091, 0xa8ad95bce99e7731, [P::Ok(2, 8224, 8224), P::Ok(2, 8226, 8227), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("deepmix", "distinct", 2, "O1", 4091, 0xa8ad95bce99e7731, [P::Ok(2, 8221, 8221), P::Ok(2, 8223, 8224), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("deepmix", "distinct", 3, "O0", 4091, 0x6968da228e5ad7a5, [P::Ok(2, 8226, 8227), P::Ok(2, 8228, 8230), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("deepmix", "distinct", 3, "O1", 4091, 0x6968da228e5ad7a5, [P::Ok(2, 8223, 8224), P::Ok(2, 8225, 8227), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("deepmix", "distinct", 4, "O0", 4091, 0xa1e6a6220e990b83, [P::Ok(2, 8228, 8230), P::Ok(2, 8230, 8233), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("deepmix", "distinct", 4, "O1", 4091, 0xa1e6a6220e990b83, [P::Ok(2, 8225, 8227), P::Ok(2, 8227, 8230), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("deepmix", "distinct", 5, "O0", 4091, 0x126639d49e4fa616, [P::Ok(2, 8230, 8233), P::Ok(2, 8232, 8236), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("deepmix", "distinct", 5, "O1", 4091, 0x126639d49e4fa616, [P::Ok(2, 8227, 8230), P::Ok(2, 8229, 8233), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("deepmix", "dup", 1, "O0", 4091, 0xd7d4e7fcd6601cfd, [P::Ok(2, 8222, 8222), P::Ok(2, 8224, 8224), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("deepmix", "dup", 1, "O1", 4091, 0xd7d4e7fcd6601cfd, [P::Ok(2, 8219, 8219), P::Ok(2, 8221, 8221), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("deepmix", "dup", 2, "O0", 4091, 0xd06f8aaf7bb10df0, [P::Ok(2, 8224, 8224), P::Ok(2, 8226, 8226), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("deepmix", "dup", 2, "O1", 4091, 0xd06f8aaf7bb10df0, [P::Ok(2, 8221, 8221), P::Ok(2, 8223, 8223), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("deepmix", "dup", 3, "O0", 4091, 0x15b6de9efdc00f52, [P::Ok(2, 8226, 8226), P::Ok(2, 8228, 8229), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("deepmix", "dup", 3, "O1", 4091, 0x15b6de9efdc00f52, [P::Ok(2, 8223, 8223), P::Ok(2, 8225, 8226), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("deepmix", "dup", 4, "O0", 4091, 0x910eb4cd0cc5ce08, [P::Ok(2, 8228, 8229), P::Ok(2, 8230, 8232), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("deepmix", "dup", 4, "O1", 4091, 0x910eb4cd0cc5ce08, [P::Ok(2, 8225, 8226), P::Ok(2, 8227, 8229), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("deepmix", "dup", 5, "O0", 4091, 0xbe4e49e495af7d8b, [P::Ok(2, 8230, 8232), P::Ok(2, 8232, 8235), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("deepmix", "dup", 5, "O1", 4091, 0xbe4e49e495af7d8b, [P::Ok(2, 8227, 8229), P::Ok(2, 8229, 8232), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("empty", "empty_first", 1, "O0", 4093, 0xac52435a8be8fbbf, [P::Ok(1, 8205, 8205), P::Ok(1, 8207, 8207), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("empty", "empty_first", 1, "O1", 4093, 0xac52435a8be8fbbf, [P::Ok(1, 8203, 8203), P::Ok(1, 8205, 8205), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("empty", "empty_first", 2, "O0", 4093, 0xc6fede4ec402eaba, [P::Ok(1, 8207, 8207), P::Ok(1, 8209, 8209), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("empty", "empty_first", 2, "O1", 4093, 0xc6fede4ec402eaba, [P::Ok(1, 8205, 8205), P::Ok(1, 8207, 8207), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("empty", "empty_first", 3, "O0", 4093, 0x1ef7505a0cc8043e, [P::Ok(1, 8209, 8209), P::Ok(1, 8211, 8212), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("empty", "empty_first", 3, "O1", 4093, 0x1ef7505a0cc8043e, [P::Ok(1, 8207, 8207), P::Ok(1, 8209, 8210), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("empty", "empty_first", 4, "O0", 4093, 0xe68d6842e09de4a0, [P::Ok(1, 8211, 8212), P::Ok(1, 8213, 8215), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("empty", "empty_first", 4, "O1", 4093, 0xe68d6842e09de4a0, [P::Ok(1, 8209, 8210), P::Ok(1, 8211, 8213), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("empty", "empty_first", 5, "O0", 4093, 0xb575301e288259f5, [P::Ok(1, 8213, 8215), P::Ok(1, 8215, 8218), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("empty", "empty_first", 5, "O1", 4093, 0xb575301e288259f5, [P::Ok(1, 8211, 8213), P::Ok(1, 8213, 8216), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("empty", "empty_mid", 1, "O0", 4092, 0xaf0d249226801a20, [P::Ok(1, 8209, 8209), P::Ok(1, 8211, 8211), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("empty", "empty_mid", 1, "O1", 4092, 0xaf0d249226801a20, [P::Ok(1, 8207, 8207), P::Ok(1, 8209, 8209), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("empty", "empty_mid", 2, "O0", 4092, 0x2421975cd0416139, [P::Ok(1, 8211, 8211), P::Ok(1, 8213, 8213), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("empty", "empty_mid", 2, "O1", 4092, 0x2421975cd0416139, [P::Ok(1, 8209, 8209), P::Ok(1, 8211, 8211), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("empty", "empty_mid", 3, "O0", 4092, 0xaf25b8aac7350513, [P::Ok(1, 8213, 8213), P::Ok(1, 8215, 8216), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("empty", "empty_mid", 3, "O1", 4092, 0xaf25b8aac7350513, [P::Ok(1, 8211, 8211), P::Ok(1, 8213, 8214), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("empty", "empty_mid", 4, "O0", 4092, 0xb659ee6630ef29af, [P::Ok(1, 8215, 8216), P::Ok(1, 8217, 8219), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("empty", "empty_mid", 4, "O1", 4092, 0xb659ee6630ef29af, [P::Ok(1, 8213, 8214), P::Ok(1, 8215, 8217), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("empty", "empty_mid", 5, "O0", 4092, 0xa70c6630b8317b64, [P::Ok(1, 8217, 8219), P::Ok(1, 8219, 8222), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("empty", "empty_mid", 5, "O1", 4092, 0xa70c6630b8317b64, [P::Ok(1, 8215, 8217), P::Ok(1, 8217, 8220), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("mixrec", "distinct", 1, "O0", 4091, 0x4a3cbba60b1098d5, [P::Ok(2, 8207, 8207), P::Ok(2, 8209, 8209), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("mixrec", "distinct", 1, "O1", 4091, 0x4a3cbba60b1098d5, [P::Ok(2, 8205, 8205), P::Ok(2, 8207, 8207), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("mixrec", "distinct", 2, "O0", 4091, 0x8923c21d8f26b374, [P::Ok(2, 8209, 8209), P::Ok(2, 8211, 8212), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("mixrec", "distinct", 2, "O1", 4091, 0x8923c21d8f26b374, [P::Ok(2, 8207, 8207), P::Ok(2, 8209, 8210), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("mixrec", "distinct", 3, "O0", 4091, 0x4224de422f801b08, [P::Ok(2, 8211, 8212), P::Ok(2, 8213, 8215), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("mixrec", "distinct", 3, "O1", 4091, 0x4224de422f801b08, [P::Ok(2, 8209, 8210), P::Ok(2, 8211, 8213), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("mixrec", "distinct", 4, "O0", 4091, 0x376e0a438ecfa072, [P::Ok(2, 8213, 8215), P::Ok(2, 8215, 8218), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("mixrec", "distinct", 4, "O1", 4091, 0x376e0a438ecfa072, [P::Ok(2, 8211, 8213), P::Ok(2, 8213, 8216), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("mixrec", "distinct", 5, "O0", 4091, 0xbc6ea427db852ce7, [P::Ok(2, 8215, 8218), P::Ok(2, 8217, 8221), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("mixrec", "distinct", 5, "O1", 4091, 0xbc6ea427db852ce7, [P::Ok(2, 8213, 8216), P::Ok(2, 8215, 8219), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("mixrec", "dup", 1, "O0", 4091, 0x4ca88a401f7a13ac, [P::Ok(2, 8207, 8207), P::Ok(2, 8209, 8209), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("mixrec", "dup", 1, "O1", 4091, 0x4ca88a401f7a13ac, [P::Ok(2, 8205, 8205), P::Ok(2, 8207, 8207), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("mixrec", "dup", 2, "O0", 4091, 0x70761809c0f3533b, [P::Ok(2, 8209, 8209), P::Ok(2, 8211, 8211), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("mixrec", "dup", 2, "O1", 4091, 0x70761809c0f3533b, [P::Ok(2, 8207, 8207), P::Ok(2, 8209, 8209), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("mixrec", "dup", 3, "O0", 4091, 0x97e3adcae4afa239, [P::Ok(2, 8211, 8211), P::Ok(2, 8213, 8213), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("mixrec", "dup", 3, "O1", 4091, 0x97e3adcae4afa239, [P::Ok(2, 8209, 8209), P::Ok(2, 8211, 8211), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("mixrec", "dup", 4, "O0", 4091, 0x78e38fa1b06fc043, [P::Ok(2, 8213, 8213), P::Ok(2, 8215, 8216), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("mixrec", "dup", 4, "O1", 4091, 0x78e38fa1b06fc043, [P::Ok(2, 8211, 8211), P::Ok(2, 8213, 8214), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("mixrec", "dup", 5, "O0", 4091, 0x76536bb76032b888, [P::Ok(2, 8215, 8216), P::Ok(2, 8217, 8219), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("mixrec", "dup", 5, "O1", 4091, 0x76536bb76032b888, [P::Ok(2, 8213, 8214), P::Ok(2, 8215, 8217), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("mixrec", "suffixed", 1, "O0", 4091, 0xeff628bbb6938638, [P::Ok(2, 8207, 8207), P::Ok(2, 8209, 8209), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("mixrec", "suffixed", 1, "O1", 4091, 0xeff628bbb6938638, [P::Ok(2, 8205, 8205), P::Ok(2, 8207, 8207), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("mixrec", "suffixed", 2, "O0", 4091, 0x5e1edce3a59d9937, [P::Ok(2, 8209, 8209), P::Ok(2, 8211, 8211), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("mixrec", "suffixed", 2, "O1", 4091, 0x5e1edce3a59d9937, [P::Ok(2, 8207, 8207), P::Ok(2, 8209, 8209), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("mixrec", "suffixed", 3, "O0", 4091, 0x67259508be2972b5, [P::Ok(2, 8211, 8211), P::Ok(2, 8213, 8213), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("mixrec", "suffixed", 3, "O1", 4091, 0x67259508be2972b5, [P::Ok(2, 8209, 8209), P::Ok(2, 8211, 8211), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("mixrec", "suffixed", 4, "O0", 4091, 0x55196b02dcdbd157, [P::Ok(2, 8213, 8213), P::Ok(2, 8215, 8216), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("mixrec", "suffixed", 4, "O1", 4091, 0x55196b02dcdbd157, [P::Ok(2, 8211, 8211), P::Ok(2, 8213, 8214), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("mixrec", "suffixed", 5, "O0", 4091, 0xf2fa5ba8597b16d8, [P::Ok(2, 8215, 8216), P::Ok(2, 8217, 8219), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("mixrec", "suffixed", 5, "O1", 4091, 0xf2fa5ba8597b16d8, [P::Ok(2, 8213, 8214), P::Ok(2, 8215, 8217), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("recseq", "distinct", 1, "O0", 4093, 0x17678084e3905d90, [P::Ok(3, 8204, 8204), P::Ok(3, 8206, 8206), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("recseq", "distinct", 1, "O1", 4093, 0x17678084e3905d90, [P::Ok(3, 8202, 8202), P::Ok(3, 8204, 8204), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("recseq", "distinct", 2, "O0", 4093, 0x3572736312d3d6f9, [P::Ok(3, 8206, 8206), P::Ok(3, 8208, 8209), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("recseq", "distinct", 2, "O1", 4093, 0x3572736312d3d6f9, [P::Ok(3, 8204, 8204), P::Ok(3, 8206, 8207), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("recseq", "distinct", 3, "O0", 4093, 0xfa825144effccd69, [P::Ok(3, 8208, 8209), P::Ok(3, 8210, 8212), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("recseq", "distinct", 3, "O1", 4093, 0xfa825144effccd69, [P::Ok(3, 8206, 8207), P::Ok(3, 8208, 8210), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("recseq", "distinct", 4, "O0", 4093, 0xc4546c3ef3f7b0ad, [P::Ok(3, 8210, 8212), P::Ok(3, 8212, 8215), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("recseq", "distinct", 4, "O1", 4093, 0xc4546c3ef3f7b0ad, [P::Ok(3, 8208, 8210), P::Ok(3, 8210, 8213), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("recseq", "distinct", 5, "O0", 4093, 0xcf682193db61ac70, [P::Ok(3, 8212, 8215), P::Ok(3, 8214, 8218), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("recseq", "distinct", 5, "O1", 4093, 0xcf682193db61ac70, [P::Ok(3, 8210, 8213), P::Ok(3, 8212, 8216), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("recseq", "dup", 1, "O0", 4093, 0xa2b27b0916c47efa, [P::Ok(3, 8204, 8204), P::Ok(3, 8206, 8206), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("recseq", "dup", 1, "O1", 4093, 0xa2b27b0916c47efa, [P::Ok(3, 8202, 8202), P::Ok(3, 8204, 8204), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("recseq", "dup", 2, "O0", 4093, 0xe61cd963579e3ff1, [P::Ok(3, 8206, 8206), P::Ok(3, 8208, 8208), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("recseq", "dup", 2, "O1", 4093, 0xe61cd963579e3ff1, [P::Ok(3, 8204, 8204), P::Ok(3, 8206, 8206), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("recseq", "dup", 3, "O0", 4093, 0xded2c97fb3256f2d, [P::Ok(3, 8208, 8208), P::Ok(3, 8210, 8211), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("recseq", "dup", 3, "O1", 4093, 0xded2c97fb3256f2d, [P::Ok(3, 8206, 8206), P::Ok(3, 8208, 8209), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("recseq", "dup", 4, "O0", 4093, 0xea667b6724721137, [P::Ok(3, 8210, 8211), P::Ok(3, 8212, 8214), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("recseq", "dup", 4, "O1", 4093, 0xea667b6724721137, [P::Ok(3, 8208, 8209), P::Ok(3, 8210, 8212), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("recseq", "dup", 5, "O0", 4093, 0xf0abc103ab9009c6, [P::Ok(3, 8212, 8214), P::Ok(3, 8214, 8217), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
    ("recseq", "dup", 5, "O1", 4093, 0xf0abc103ab9009c6, [P::Ok(3, 8210, 8212), P::Ok(3, 8212, 8215), P::Rej("function references register r4096, exceeding the register budget of 4096; requires 4097 register slots")]),
];

// ---------------------------------------------------------------------------
// Review 2026-12-28 (P1, P2b): a held left literal over a one-register block.
//
// `1 + { 2 }` in a function with no call: the literal is held in `lr` and the
// block's first instruction loads into `lr` too, so the spilled literal can
// neither be reloaded (its register is overwritten), take a slot (no callee
// name) nor be replayed (not a wide literal). `5f315b5` stopped there with an
// internal error. Such a literal is now lowered held: the function is lowered
// again from scratch without it in the spill set. All expectations below are
// pinned from `ccb73432` (base) on these exact sources (FNV-1a 64 of all the
// sources of a test is pinned too). `1i32 + { 2 }` is not a control: a
// suffixed left literal takes the same held path and failed the same way.
// The controls are `1 + 2i32` (no block), `{ 2 } + 1` (no held literal) and
// `1 + { 2i64 }` (a wide literal, which replays).
// ---------------------------------------------------------------------------

/// `prelude` (lines indented by four), then `n` pads and `stmt`, either live
/// or under `if false`.
fn block_program(prelude: &str, dead: bool, n: usize, stmt: &str) -> String {
    if dead {
        let pads = "        let _ = 0;\n".repeat(n);
        format!(
            "fn main() {{\n{prelude}    if false {{\n        return;\n{pads}        {stmt}\n    }}\n    return;\n}}\n"
        )
    } else {
        let pads = "    let _ = 0;\n".repeat(n);
        format!("fn main() {{\n{prelude}{pads}    {stmt}\n    return;\n}}\n")
    }
}

/// The base's register diagnostic for `main` at register `r`.
fn assert_base_register_refusal(src: &str, opt: &str, label: &str, r: u32) {
    let (ok, diagnostic) = compile_outcome(src, opt, label);
    assert!(!ok, "{label} {opt} must be rejected");
    assert!(
        diagnostic.contains(
            "compiled artifact exceeds the verified-local register budget of 4096 registers per function"
        ),
        "{label} {opt}: {diagnostic}"
    );
    let line = format!(
        "function 'main': function references register r{r}, exceeding the register budget of 4096; requires {} register slots",
        r + 1
    );
    assert!(diagnostic.contains(&line), "{label} {opt}: {diagnostic}");
    assert!(
        !diagnostic.contains("internal"),
        "{label} {opt}: {diagnostic}"
    );
}

const BLOCK_STMTS: [&str; 3] = [
    "let _ = 1 + { 2 };",
    "let _ = 1 + { 2i32 };",
    "let _ = 1i32 + { 2 };",
];

/// The 34 points where `5f315b5` gave the internal error and the base gives
/// its register diagnostic: live at N = 4095..4098 (O0 and O1), r = N + 2;
/// dead at O0, N = 4094..4098, r = N + 3.
#[test]
fn held_literal_over_one_register_block_refuses_like_the_base() {
    let mut points = Vec::new();
    for stmt in BLOCK_STMTS {
        for opt in OPTS {
            for n in 4095..=4098u32 {
                points.push((stmt, false, opt, n, n + 2));
            }
        }
    }
    for stmt in &BLOCK_STMTS[..2] {
        for n in 4094..=4098u32 {
            points.push((*stmt, true, "O0", n, n + 3));
        }
    }
    assert_eq!(points.len(), 34);
    let sources: String = points
        .iter()
        .map(|&(stmt, dead, _, n, _)| block_program("", dead, n as usize, stmt))
        .collect();
    assert_eq!(fnv1a64(&sources), 0x596f_fd83_379a_634b);
    for (stmt, dead, opt, n, r) in points {
        let src = block_program("", dead, n as usize, stmt);
        assert_base_register_refusal(&src, opt, &format!("p1_refuse_{dead}_{n}"), r);
    }
}

/// The 10 points where the base admits the dead block at O1 (O1 removes it)
/// and `5f315b5` gave the internal error: 4 Steps, no call, one frame.
#[test]
fn dead_one_register_block_is_admitted_at_o1_like_the_base() {
    let points: Vec<(&str, usize)> = BLOCK_STMTS[..2]
        .iter()
        .flat_map(|stmt| (4094..=4098).map(move |n| (*stmt, n)))
        .collect();
    let sources: String = points
        .iter()
        .map(|&(stmt, n)| block_program("", true, n, stmt))
        .collect();
    assert_eq!(fnv1a64(&sources), 0xc4d5_5499_b0a4_f7a3);
    for (stmt, n) in points {
        let label = format!("p1_dead_{n}");
        let art = build(&block_program("", true, n, stmt), "O1", &label);
        assert_steps_threshold(&art, &label, 4, "ok");
        let free = run(&art, None);
        assert_eq!((free.calls, free.peak_frames), (0, 1), "{label}");
    }
}

/// Live, non-commutative expressions before a dead `1 + { 2 }` that needs
/// the second lowering. At O1 the base accepts and the values are checked by
/// `assert` (a wrong value or a swapped operand order traps), the right
/// expected value passes, the wrong one traps at the base's step; at O0 the
/// base's register diagnostic. `5f315b5` gave the internal error at all of
/// these points except the shift, which needs no second lowering here and is
/// kept as a value check.
#[test]
fn live_values_beside_a_relowered_dead_block_match_the_base() {
    // (prelude, outcome, error, O1 Steps, O0 register at N = 4092, at 4094)
    let cases: [(&str, &str, &str, u64, [u32; 2]); 9] = [
        (
            "    assert(100 - { 2 } == 98);\n",
            "ok",
            "",
            10,
            [4100, 4102],
        ),
        (
            "    assert(100 - { 2 } == -98);\n",
            "trap",
            "assertion failed",
            8,
            [4102, 4104],
        ),
        (
            "    assert(100 / { 2 } == 50);\n",
            "ok",
            "",
            10,
            [4100, 4102],
        ),
        (
            "    assert(100 / { 2 } == 0);\n",
            "trap",
            "assertion failed",
            6,
            [4100, 4102],
        ),
        (
            "    assert((1 << { 2 }) == 4);\n",
            "ok",
            "",
            10,
            [4100, 4102],
        ),
        (
            "    assert((1 << { 2 }) == 2);\n",
            "trap",
            "assertion failed",
            6,
            [4100, 4102],
        ),
        ("    assert(1 < { 2 });\n", "ok", "", 8, [4098, 4100]),
        (
            "    assert(2 < { 1 });\n",
            "trap",
            "assertion failed",
            4,
            [4098, 4100],
        ),
        (
            "    let z: i32 = 0;\n    let _ = 100 / { z };\n",
            "trap",
            "runtime trap: DivisionByZero",
            4,
            [4099, 4101],
        ),
    ];
    let stmt = "let _ = 1 + { 2 };";
    let sources: String = cases
        .iter()
        .flat_map(|c| [4092, 4094].map(|n| block_program(c.0, true, n, stmt)))
        .collect();
    assert_eq!(fnv1a64(&sources), 0xc587_4182_d942_afbb);
    for (i, (prelude, outcome, error, steps, regs)) in cases.into_iter().enumerate() {
        for (n, r) in [4092, 4094].into_iter().zip(regs) {
            let label = format!("p1_values_{i}_{n}");
            let src = block_program(prelude, true, n, stmt);
            let art = build(&src, "O1", &label);
            assert_steps_threshold(&art, &label, steps, outcome);
            let free = run(&art, None);
            assert_eq!(
                (free.error.as_str(), free.calls, free.peak_frames),
                (error, 0, 1),
                "{label}"
            );
            assert_base_register_refusal(&src, "O0", &label, r);
        }
    }
}

/// (statement, accepted N, outcome, error, Steps O0 and O1, refused N and r).
type EdgeCase = (
    &'static str,
    usize,
    &'static str,
    &'static str,
    [u64; 2],
    [(usize, u32); 2],
);

/// The same non-commutative operators live at the register edge: the base's
/// last accepted N with its Steps (the `assert` checks the value), the next
/// N with the base's diagnostic, and N = 4095, where `5f315b5` gave the
/// internal error for all but the shift.
#[test]
fn non_commutative_values_at_the_live_register_edge_match_the_base() {
    // (statement, accepted N, outcome, error, Steps O0, O1, refused N and r)
    let cases: [EdgeCase; 5] = [
        (
            "assert(100 - { 2 } == 98);",
            4091,
            "ok",
            "",
            [4098, 4098],
            [(4092, 4096), (4095, 4099)],
        ),
        (
            "assert(100 / { 2 } == 50);",
            4091,
            "ok",
            "",
            [4098, 4098],
            [(4092, 4096), (4095, 4099)],
        ),
        (
            "assert((1 << { 2 }) == 4);",
            4091,
            "ok",
            "",
            [4098, 4098],
            [(4092, 4096), (4095, 4099)],
        ),
        (
            "assert(1 < { 2 });",
            4093,
            "ok",
            "",
            [4098, 4098],
            [(4094, 4096), (4095, 4097)],
        ),
        (
            "let z: i32 = 0;\n    let _ = 100 / { z };",
            4092,
            "trap",
            "runtime trap: DivisionByZero",
            [4097, 4096],
            [(4093, 4096), (4095, 4098)],
        ),
    ];
    let sources: String = cases
        .iter()
        .flat_map(|c| [c.1, c.5[0].0, c.5[1].0].map(|n| block_program("", false, n, c.0)))
        .collect();
    assert_eq!(fnv1a64(&sources), 0x015a_e92a_49dd_e920);
    for (i, (stmt, n, outcome, error, steps, refused)) in cases.into_iter().enumerate() {
        for (opt, steps) in OPTS.iter().zip(steps) {
            let label = format!("p1_edge_{i}");
            let art = build(&block_program("", false, n, stmt), opt, &label);
            assert_steps_threshold(&art, &format!("{label} {opt}"), steps, outcome);
            let free = run(&art, None);
            assert_eq!(
                (free.error.as_str(), free.calls, free.peak_frames),
                (error, 0, 1),
                "{label} {opt}"
            );
            for (n, r) in refused {
                let src = block_program("", false, n, stmt);
                assert_base_register_refusal(&src, opt, &format!("{label}_{n}"), r);
            }
        }
    }
}

/// Controls that never needed the second lowering keep the base's edge.
#[test]
fn block_controls_keep_the_base_edge() {
    // (statement, accepted N, Steps at O0 and O1, refused N, r)
    let cases: [(&str, usize, u64, usize, u32); 3] = [
        ("let _ = 1 + 2i32;", 4093, 4097, 4094, 4096),
        ("assert({ 2 } + 1 == 3);", 4091, 4098, 4092, 4096),
        ("assert(1 + { 2i64 } == 3i64);", 4082, 4098, 4083, 4096),
    ];
    let wide_dead = block_program("", true, 4098, cases[2].0);
    let sources: String = cases
        .iter()
        .flat_map(|c| [c.1, c.3].map(|n| block_program("", false, n, c.0)))
        .chain(std::iter::once(wide_dead.clone()))
        .collect();
    assert_eq!(fnv1a64(&sources), 0x795b_c034_5a30_dc36);
    for (i, (stmt, n, steps, refused, r)) in cases.into_iter().enumerate() {
        for opt in OPTS {
            let label = format!("p1_control_{i}");
            let art = build(&block_program("", false, n, stmt), opt, &label);
            assert_steps_threshold(&art, &format!("{label} {opt}"), steps, "ok");
            let src = block_program("", false, refused, stmt);
            assert_base_register_refusal(&src, opt, &label, r);
        }
    }
    let art = build(&wide_dead, "O1", "p1_control_wide_dead");
    assert_steps_threshold(&art, "p1_control_wide_dead", 4, "ok");
}

/// `1 + (2 + fs(AGG))`, the aggregate formed in place under the held
/// literals: records whose fields are written in reverse of their declaration
/// order (`recrev`, `recrev3`) and a sequence whose repeated constants share
/// the result register (`seqrep`). Same generator as the review harness.
fn alias_program(fam: &str, var: &str, k: usize) -> String {
    let fill: Vec<String> = (0..k - 4).map(|i| (100 + i).to_string()).collect();
    let dup = var == "dup";
    let (decl, fs, val, call) = match fam {
        "recrev" => {
            let head = if dup {
                ["0", "0", "0"]
            } else {
                ["10", "11", "12"]
            };
            let mut xs: Vec<String> = head.iter().map(|x| x.to_string()).collect();
            xs.extend(fill);
            xs.push("7".to_string());
            let (x, y) = if dup { (0, 0) } else { (5, 4) };
            let h: Vec<i64> = head.iter().map(|v| v.parse().expect("int")).collect();
            (
                "record R {\n    s: Sequence(i32),\n    x: i32,\n    y: i32,\n}\n\n".to_string(),
                format!(
                    "fn fs(r: R) -> i32 {{\n    let ys = r.s;\n    return ys[0] + ys[1] * 3 + ys[2] * 5 + ys[{}] * 7 + r.x * 11 + r.y * 13;\n}}\n\n",
                    k - 1
                ),
                h[0] + h[1] * 3 + h[2] * 5 + 49 + x * 11 + y * 13,
                format!("fs(R {{ y: {y}, x: {x}, s: [{}] }})", xs.join(", ")),
            )
        }
        "recrev3" => {
            let (x, y, z) = if dup { (0, 0, 0) } else { (5, 4, 3) };
            let mut xs: Vec<String> = ["10", "11", "12"].iter().map(|x| x.to_string()).collect();
            xs.extend(fill);
            xs.push("7".to_string());
            (
                "record Tr {\n    x: i32,\n    y: i32,\n    z: i32,\n}\n\n".to_string(),
                format!(
                    "fn fs(t: Tr, s: Sequence(i32)) -> i32 {{\n    return t.x * 11 + t.y * 13 + t.z * 17 + s[{}];\n}}\n\n",
                    k - 1
                ),
                x * 11 + y * 13 + z * 17 + 7,
                format!("fs(Tr {{ z: {z}, y: {y}, x: {x} }}, [{}])", xs.join(", ")),
            )
        }
        "seqrep" => {
            let head = if dup {
                ["0", "9", "0", "0"]
            } else {
                ["8", "9", "10", "11"]
            };
            let mut xs: Vec<String> = head.iter().map(|x| x.to_string()).collect();
            xs.extend(fill.into_iter().take(k - 5));
            xs.push("7".to_string());
            let h: Vec<i64> = head.iter().map(|v| v.parse().expect("int")).collect();
            (
                String::new(),
                format!(
                    "fn fs(s: Sequence(i32)) -> i32 {{\n    return s[0] + s[1] * 3 + s[2] * 5 + s[3] * 7 + s[{}] * 11;\n}}\n\n",
                    k - 1
                ),
                h[0] + h[1] * 3 + h[2] * 5 + h[3] * 7 + 77,
                format!("fs([{}])", xs.join(", ")),
            )
        }
        _ => unreachable!("family {fam}"),
    };
    format!(
        "{decl}{fs}fn main() {{\n    assert(1 + (2 + ({call})) == {});\n    return;\n}}\n",
        val + 3
    )
}

/// (family, variant, base K, Steps at K for O0 and O1, reversed, repeated).
type AliasCase = (&'static str, &'static str, usize, [u64; 2], bool, bool);

/// An aggregate's result register may be one of its operands only when the
/// aggregate is formed in place, and then only its lowest operand register,
/// wherever that operand stands (a record written in reverse declaration
/// order lists it last) and however often it repeats (shared constants).
/// Values are checked by the weighted sums in `fs`; Steps are pinned (the
/// base's, plus the owner-approved reload for distinct literals); K + 1 gets
/// the base's register diagnostic.
#[test]
fn in_place_aggregates_alias_only_their_lowest_operand() {
    // (family, variant, base K, Steps at K for O0 and O1, reversed, repeated)
    let cases: [AliasCase; 4] = [
        ("recrev", "dup", 4092, [8233, 8226], true, false),
        ("recrev", "distinct", 4092, [8234, 8227], true, false),
        ("recrev3", "dup", 4094, [8224, 8220], true, false),
        ("seqrep", "dup", 4095, [8229, 8224], false, true),
    ];
    let sources: String = cases
        .iter()
        .flat_map(|c| [c.2, c.2 + 1].map(|k| alias_program(c.0, c.1, k)))
        .collect();
    assert_eq!(fnv1a64(&sources), 0x320b_fa0c_b2b9_6579);
    for (fam, var, k, steps, reversed, repeated) in cases {
        for (opt, steps) in OPTS.iter().zip(steps) {
            let label = format!("alias_{fam}_{var}");
            let art = build(&alias_program(fam, var, k), opt, &label);
            assert_steps_threshold(&art, &format!("{label} {opt}"), steps, "ok");
            let listing = disasm(&art);
            assert_no_result_alias(&listing, &format!("{label} {opt}"));
            let aliased: Vec<_> = aggregate_lines(&listing)
                .into_iter()
                .filter(|(_, dst, items)| items.contains(dst))
                .collect();
            assert!(!aliased.is_empty(), "{label} {opt}: no in-place aggregate");
            if reversed {
                assert!(
                    aliased
                        .iter()
                        .any(|(_, dst, items)| items.first() != Some(dst)),
                    "{label} {opt}: lowest operand is not listed first"
                );
            }
            if repeated {
                assert!(
                    aliased.iter().any(|(_, dst, items)| items
                        .iter()
                        .filter(|r| *r == dst)
                        .count()
                        > 1),
                    "{label} {opt}: result register is not repeated"
                );
            }
            let src = alias_program(fam, var, k + 1);
            assert_base_register_refusal(&src, opt, &format!("{label}_k1"), 4096);
        }
    }
}
