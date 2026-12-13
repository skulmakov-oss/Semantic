//! SEP-W5 / GAP-04: versioned cost model (`docs/spec/cost_model_v2.md`).
//! Legacy accounting stays the default; calibrated-v2 is admitted only
//! explicitly, is reported in the metrics, and still enforces every quota.

use std::fs;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

static N: AtomicUsize = AtomicUsize::new(0);

/// The SAPA-DAIX A10_ctx_c256 witness, verbatim.
const A10_C256: &str = "record CK { entity: text, ctx: i32 }
fn main() {
    let c: i32 = 256;
    let mut m: Map(CK, quad) = map_empty();
    for i in 0..c {
        m = map_set(m, CK { entity: \"Pump\", ctx: i }, if i % 2 == 0 { T } else { F });
    }
    assert(map_len(m) == c);
    let mut tcnt: i32 = 0;
    for i in 0..c {
        if map_get(m, CK { entity: \"Pump\", ctx: i }, N) == T { tcnt = tcnt + 1; }
    }
    assert(tcnt == c / 2);
    return;
}
";

const SCALAR: &str = "fn main() {
    let mut m: Map(i32, i32) = map_empty();
    let mut s: Sequence(i32) = [];
    for i in 0..200 { m = map_set(m, i, i * 2); s = push(s, i); }
    let mut t = 0;
    for i in 0..200 { t = t + map_get(m, i, 0) + s[i]; }
    print(to_text(t));
    return;
}
";

const RECORD_OUT: &str = "record K { name: text, n: i32 }
fn main() {
    let mut m: Map(K, i32) = map_empty();
    for i in 0..100 { m = map_set(m, K { name: \"key\", n: i % 37 }, i); }
    let mut t = 0;
    for i in 0..40 { t = t + map_get(m, K { name: \"key\", n: i }, 1000); }
    print(to_text(map_len(m)) + \" \" + to_text(t));
    return;
}
";

fn dir_with(src: &str) -> (String, String) {
    let d = std::env::temp_dir().join(format!(
        "w5cm_{}_{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    fs::create_dir_all(&d).unwrap();
    let p = d.join("main.sm");
    fs::write(&p, src).unwrap();
    (
        p.to_str().unwrap().to_string(),
        d.to_str().unwrap().to_string(),
    )
}

fn smc(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_smc"))
        .args(args)
        .output()
        .expect("smc")
}

struct Run {
    ok: bool,
    stdout: String,
    stderr: String,
    metrics: serde_json::Value,
}

fn run(src: &str, extra: &[&str]) -> Run {
    let (path, root) = dir_with(src);
    let mut args = vec![
        "run",
        path.as_str(),
        "--profile",
        "pure",
        "--root",
        root.as_str(),
        "--metrics",
        "json",
    ];
    args.extend_from_slice(extra);
    let o = smc(&args);
    let stderr = String::from_utf8_lossy(&o.stderr).to_string();
    let line = stderr
        .lines()
        .rev()
        .find(|l| l.starts_with("{\"schema\":\"semantic.run.metrics/0.1\""))
        .unwrap_or_else(|| panic!("no metrics line: {stderr}"))
        .to_string();
    Run {
        ok: o.status.success(),
        stdout: String::from_utf8_lossy(&o.stdout).to_string(),
        stderr,
        metrics: serde_json::from_str(&line).unwrap(),
    }
}

fn steps(r: &Run) -> u64 {
    r.metrics["counters"]["steps"].as_u64().unwrap()
}

const V2: [&str; 4] = [
    "--envelope",
    "trusted-compiler",
    "--cost-model",
    "calibrated-v2",
];

#[test]
fn legacy_accounting_is_the_default_and_unchanged() {
    // Same Steps as the sealed S6 runtime measured for this witness, and the
    // default 100k quota still rejects it.
    let r = run(
        A10_C256,
        &["--envelope", "trusted-compiler", "--max-steps", "1000000"],
    );
    assert!(r.ok, "{}", r.stderr);
    assert_eq!(r.metrics["cost_model"], "legacy-v1");
    assert_eq!(steps(&r), 113_982);
    let r = run(A10_C256, &[]);
    assert!(!r.ok);
    assert_eq!(r.metrics["cost_model"], "legacy-v1");
    assert_eq!(r.metrics["outcome"], "quota_exceeded");
    let explicit = run(A10_C256, &["--cost-model", "legacy-v1"]);
    assert_eq!(explicit.metrics["outcome"], "quota_exceeded");
}

#[test]
fn calibrated_v2_is_explicit_reported_and_semantics_preserving() {
    let r = run(A10_C256, &V2);
    assert!(r.ok, "{}", r.stderr);
    assert_eq!(r.metrics["cost_model"], "calibrated-v2");
    assert_eq!(
        r.metrics["effective_quotas"]["max_steps"], 100_000,
        "no quota was raised"
    );
    assert!(steps(&r) < 113_982 / 4, "{}", steps(&r));

    // differential: identical observable behaviour; Steps differ only for
    // structural Map access.
    for (src, structural) in [(SCALAR, false), (RECORD_OUT, true)] {
        let a = run(src, &["--envelope", "trusted-compiler"]);
        let b = run(src, &V2);
        assert!(a.ok && b.ok, "{}{}", a.stderr, b.stderr);
        assert_eq!(a.stdout, b.stdout);
        if structural {
            assert!(steps(&b) < steps(&a), "{} vs {}", steps(&b), steps(&a));
        } else {
            assert_eq!(steps(&a), steps(&b));
        }
    }
}

#[test]
fn calibrated_v2_still_enforces_quotas_exactly() {
    let exact = steps(&run(A10_C256, &V2));
    let limit = exact.to_string();
    let under = (exact - 1).to_string();
    let at = run(A10_C256, &[&V2[..], &["--max-steps", &limit]].concat());
    assert!(at.ok, "{}", at.stderr);
    let below = run(A10_C256, &[&V2[..], &["--max-steps", &under]].concat());
    assert!(!below.ok);
    assert_eq!(below.metrics["outcome"], "quota_exceeded");
    assert_eq!(below.metrics["quota_exceeded"]["kind"], "Steps");
    // the legacy model is not silently applied the v2 discount
    let legacy = run(
        A10_C256,
        &["--envelope", "trusted-compiler", "--max-steps", &limit],
    );
    assert_eq!(legacy.metrics["outcome"], "quota_exceeded");
}

#[test]
fn cost_model_admission_errors() {
    let (path, root) = dir_with(A10_C256);
    let base = [
        "run",
        path.as_str(),
        "--profile",
        "pure",
        "--root",
        root.as_str(),
    ];
    let err = |extra: &[&str]| {
        let o = smc(&[&base[..], extra].concat());
        assert!(!o.status.success());
        String::from_utf8_lossy(&o.stderr).to_string()
    };
    assert!(
        err(&["--cost-model", "calibrated-v2"]).contains("requires --envelope trusted-compiler")
    );
    assert!(err(&["--cost-model", "v3"]).contains("unknown cost model 'v3'"));
    assert!(err(&[
        "--envelope",
        "trusted-compiler",
        "--cost-model",
        "legacy-v1",
        "--cost-model",
        "calibrated-v2"
    ])
    .contains("duplicate run option '--cost-model'"));
}
