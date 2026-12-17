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

const V3: [&str; 4] = [
    "--envelope",
    "trusted-compiler",
    "--cost-model",
    "calibrated-v3",
];

/// SEP-W5R / GAP-04: calibrated-v3 = calibrated-v2 + a charge for scalar-keyed
/// Map access (previously one Step). Semantics and record-key charges are
/// unchanged; quotas stay exact.
#[test]
fn calibrated_v3_charges_scalar_maps_and_keeps_everything_else() {
    let v1 = run(SCALAR, &["--envelope", "trusted-compiler"]);
    let v2 = run(SCALAR, &V2);
    let v3 = run(SCALAR, &V3);
    assert!(v1.ok && v2.ok && v3.ok, "{}", v3.stderr);
    assert_eq!(steps(&v1), steps(&v2), "v2 never charged scalar maps");
    assert!(steps(&v3) > steps(&v2), "v3 charges scalar Map access");
    assert_eq!(v3.metrics["cost_model"], "calibrated-v3");
    assert_eq!(v1.stdout, v3.stdout);
    // Record-keyed charges are those of v2.
    let r2 = run(A10_C256, &V2);
    let r3 = run(A10_C256, &V3);
    assert_eq!(steps(&r2), steps(&r3));
    // Exact quota boundary under v3.
    let n = steps(&v3).to_string();
    let less = (steps(&v3) - 1).to_string();
    let mut at = V3.to_vec();
    at.extend(["--max-steps", n.as_str()]);
    assert!(run(SCALAR, &at).ok);
    let mut below = V3.to_vec();
    below.extend(["--max-steps", less.as_str()]);
    assert!(!run(SCALAR, &below).ok);
}

const V4: [&str; 4] = [
    "--envelope",
    "trusted-compiler",
    "--cost-model",
    "calibrated-v4-effects",
];

fn run_app(
    src: &str,
    profile: &str,
    extra: &[&str],
    stdin_data: &str,
    app_args: &[&str],
) -> (Run, String) {
    use std::io::Write;
    use std::process::Stdio;
    let (path, root) = dir_with(src);
    let mut args = vec![
        "run",
        path.as_str(),
        "--profile",
        profile,
        "--root",
        root.as_str(),
        "--metrics",
        "json",
    ];
    args.extend_from_slice(extra);
    if !app_args.is_empty() {
        args.push("--");
        args.extend_from_slice(app_args);
    }
    let mut child = Command::new(env!("CARGO_BIN_EXE_smc"))
        .args(&args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn smc");
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(stdin_data.as_bytes()).expect("write stdin");
    }
    let o = child.wait_with_output().expect("wait smc");
    let stderr = String::from_utf8_lossy(&o.stderr).to_string();
    let line = stderr
        .lines()
        .rev()
        .find(|l| l.starts_with("{\"schema\":\"semantic.run.metrics/0.1\""))
        .unwrap_or_else(|| panic!("no metrics line: {stderr}"))
        .to_string();
    (
        Run {
            ok: o.status.success(),
            stdout: String::from_utf8_lossy(&o.stdout).to_string(),
            stderr,
            metrics: serde_json::from_str(&line).unwrap(),
        },
        root,
    )
}

#[test]
fn calibrated_v4_effects_admission_and_pure_v3_invariance() {
    let (path, root) = dir_with(SCALAR);
    let o = smc(&[
        "run",
        path.as_str(),
        "--profile",
        "pure",
        "--root",
        root.as_str(),
        "--cost-model",
        "calibrated-v4-effects",
    ]);
    assert!(!o.status.success());
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(
        err.contains("--cost-model calibrated-v4-effects requires --envelope trusted-compiler"),
        "{err}"
    );
    // Pure workloads without host effects match calibrated-v3 Steps exactly.
    let s3 = run(SCALAR, &V3);
    let s4 = run(SCALAR, &V4);
    assert!(s3.ok && s4.ok, "{}", s4.stderr);
    assert_eq!(s4.metrics["cost_model"], "calibrated-v4-effects");
    assert_eq!(s4.metrics["effective_quotas"]["max_steps"], 100_000);
    assert_eq!(s4.metrics["effective_quotas"]["max_effect_calls"], 1_024);
    assert_eq!(steps(&s3), steps(&s4));
    assert_eq!(s3.stdout, s4.stdout);
    let a3 = run(A10_C256, &V3);
    let a4 = run(A10_C256, &V4);
    assert!(a3.ok && a4.ok);
    assert_eq!(steps(&a3), steps(&a4));
}

#[test]
fn calibrated_v4_effects_charges_all_8_admitted_effects_deterministically() {
    let src = "fn main() {
    let a = args_read(0u32);
    let s = stdin_read_text();
    let t = time_duration_ms();
    let e = path_inspect(\"in.txt\");
    let c = fs_read_text(\"in.txt\");
    stdout_write(a + \":\" + s + \":\" + c);
    stderr_write(\"err\");
    fs_write_text(\"out.txt\", c);
    assert(e);
    assert(t >= 0u32);
    return;
}
";
    let run_with_input = |extra: &[&str]| {
        let (path, root) = dir_with(src);
        fs::write(std::path::Path::new(&root).join("in.txt"), "hello").unwrap();
        use std::io::Write;
        use std::process::Stdio;
        let mut args = vec![
            "run",
            path.as_str(),
            "--profile",
            "cli-file-transform",
            "--root",
            root.as_str(),
            "--duration-ms",
            "5",
            "--metrics",
            "json",
        ];
        args.extend_from_slice(extra);
        args.extend(["--", "arg0"]);
        let mut child = Command::new(env!("CARGO_BIN_EXE_smc"))
            .args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(b"std").unwrap();
        let o = child.wait_with_output().unwrap();
        let stderr = String::from_utf8_lossy(&o.stderr).to_string();
        let line = stderr
            .lines()
            .rev()
            .find(|l| l.starts_with("{\"schema\":\"semantic.run.metrics/0.1\""))
            .unwrap_or_else(|| panic!("no metrics line: {stderr}"))
            .to_string();
        let written = fs::read_to_string(std::path::Path::new(&root).join("out.txt")).unwrap();
        (
            Run {
                ok: o.status.success(),
                stdout: String::from_utf8_lossy(&o.stdout).to_string(),
                stderr,
                metrics: serde_json::from_str(&line).unwrap(),
            },
            written,
        )
    };

    let (r1, w1) = run_with_input(&["--envelope", "trusted-compiler"]);
    let (r2, w2) = run_with_input(&V2);
    let (r3, w3) = run_with_input(&V3);
    let (r4, w4) = run_with_input(&V4);
    assert!(r1.ok && r2.ok && r3.ok && r4.ok, "{}", r4.stderr);
    assert_eq!(r1.stdout, "arg0:std:hello");
    assert_eq!(r4.stdout, r1.stdout);
    assert_eq!(w1, "hello");
    assert_eq!(w2, w1);
    assert_eq!(w3, w1);
    assert_eq!(w4, w1);
    // v1/v2/v3 are 100% invariant on all 8 host effects.
    assert_eq!(steps(&r1), steps(&r2));
    assert_eq!(steps(&r2), steps(&r3));
    // Exact deterministic delta under calibrated-v4-effects:
    // 4 * InMemory(260) + Stderr(480) + PathInspect(2200) + FsRead(3200) + FsWrite(5200) = 12120.
    assert_eq!(
        steps(&r4) - steps(&r3),
        4 * 260 + 480 + 2_200 + 3_200 + 5_200
    );
    assert_eq!(r4.metrics["counters"]["effect_calls"], 8);
}

#[test]
fn calibrated_v4_effects_payload_scaling_and_step_exhaustion_blocks_fs_write() {
    let src = "fn main() {
    let c = fs_read_text(\"big.txt\");
    fs_write_text(\"out.txt\", c);
    return;
}
";
    let run_big = |payload_len: usize, extra: &[&str]| {
        let (path, root) = dir_with(src);
        let data = "a".repeat(payload_len);
        fs::write(std::path::Path::new(&root).join("big.txt"), &data).unwrap();
        let mut args = vec![
            "run",
            path.as_str(),
            "--profile",
            "cli-file-transform",
            "--root",
            root.as_str(),
            "--duration-ms",
            "5",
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
        (
            Run {
                ok: o.status.success(),
                stdout: String::from_utf8_lossy(&o.stdout).to_string(),
                stderr,
                metrics: serde_json::from_str(&line).unwrap(),
            },
            root,
        )
    };

    // 100 bytes (<= 4096): 0 payload surcharge.
    let (s_small, _) = run_big(100, &V4);
    assert!(s_small.ok, "{}", s_small.stderr);
    // 9000 bytes: fs_read_text response 9000 -> 2 chunks * 128 = +256;
    // fs_write_text request 7 ("out.txt") + 9000 = 9007 -> 2 chunks * 128 = +256; total +512 Steps.
    let (s_large, _) = run_big(9_000, &V4);
    assert!(s_large.ok, "{}", s_large.stderr);
    assert_eq!(steps(&s_large) - steps(&s_small), 256 + 256);

    // Exact quota boundary: `exact` passes; `exact - 2` (before `return;` and
    // before `fs_write_text` finishes charging) fails BEFORE `fs_write_text`
    // executes, leaving `out.txt` absent on disk!
    let exact = steps(&s_large);
    let exact_str = exact.to_string();
    let under_write_str = (exact - 2).to_string();
    let mut at = V4.to_vec();
    at.extend(["--max-steps", exact_str.as_str()]);
    let (r_at, root_at) = run_big(9_000, &at);
    assert!(r_at.ok, "{}", r_at.stderr);
    assert!(std::path::Path::new(&root_at).join("out.txt").exists());

    let mut under = V4.to_vec();
    under.extend(["--max-steps", under_write_str.as_str()]);
    let (r_under, root_under) = run_big(9_000, &under);
    assert!(!r_under.ok);
    assert_eq!(r_under.metrics["outcome"], "quota_exceeded");
    assert_eq!(r_under.metrics["quota_exceeded"]["kind"], "Steps");
    assert!(
        !std::path::Path::new(&root_under).join("out.txt").exists(),
        "Step exhaustion must block fs_write_text before disk I/O"
    );
}

#[test]
fn calibrated_v4_effects_denial_vs_refusal_and_independent_effect_calls_quota() {
    // 1. Manifest capability denial (pure profile calling fs_read_text):
    //    rejected BEFORE effect charging -> ZERO effect Steps charged.
    let read_src = "fn main() { let _ = fs_read_text(\"missing.txt\"); return; }\n";
    let (d3, _) = run_app(read_src, "pure", &V3, "", &[]);
    let (d4, _) = run_app(read_src, "pure", &V4, "", &[]);
    assert!(!d3.ok && !d4.ok);
    assert_eq!(steps(&d3), steps(&d4));
    assert_eq!(d4.metrics["counters"]["effect_calls"], 0);

    // 2. Host-adapter refusal (cli-read-only reading absent file):
    //    capability admitted, base FsRead Steps (3200) + 1 effect call charged.
    let (f3, _) = run_app(read_src, "cli-read-only", &V3, "", &[]);
    let (f4, _) = run_app(read_src, "cli-read-only", &V4, "", &[]);
    assert!(!f3.ok && !f4.ok);
    assert_eq!(steps(&f4) - steps(&f3), 3_200);
    assert_eq!(f4.metrics["counters"]["effect_calls"], 1);

    // 3. Independent `EffectCalls` quota (1024) remains enforced even when Steps
    //    budget is raised well above 1025 * 271.
    let loop_src = "fn main() {
    let mut i: i32 = 0;
    while i < 1025 {
        let _ = args_read(0u32);
        i = i + 1;
    }
    return;
}
";
    let mut high_steps = V4.to_vec();
    high_steps.extend(["--max-steps", "500000"]);
    let (q, _) = run_app(loop_src, "cli-read-only", &high_steps, "", &["x"]);
    assert!(!q.ok);
    assert_eq!(q.metrics["outcome"], "quota_exceeded");
    assert_eq!(q.metrics["quota_exceeded"]["kind"], "EffectCalls");
    assert_eq!(q.metrics["quota_exceeded"]["limit"], 1_024);

    // 4. Write-before-observation (`InvalidInput`): rejected BEFORE effect
    //    Step charging -> 0 extra effect Steps vs v3 and 0 effect_calls.
    let write_no_obs = "fn main() { stdout_write(\"hi\"); return; }\n";
    let (o3, _) = run_app(write_no_obs, "cli-read-only", &V3, "", &[]);
    let (o4, _) = run_app(write_no_obs, "cli-read-only", &V4, "", &[]);
    assert!(!o3.ok && !o4.ok);
    assert_eq!(steps(&o3), steps(&o4));
    assert_eq!(o4.metrics["counters"]["effect_calls"], 0);

    // 5. Read-response payload Step exhaustion: fs_read_text("big.txt") (9000 B)
    //    fits base FsRead (3200) inside max_steps, but +256 response payload
    //    Steps cross max_steps and halt with QuotaExceeded { kind: Steps }.
    let read_big_src = "fn main() { let _ = fs_read_text(\"big.txt\"); return; }\n";
    let run_read_big = |extra: &[&str]| {
        let (path, root) = dir_with(read_big_src);
        fs::write(
            std::path::Path::new(&root).join("big.txt"),
            "a".repeat(9_000),
        )
        .unwrap();
        let mut args = vec![
            "run",
            path.as_str(),
            "--profile",
            "cli-read-only",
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
    };
    let full_read = run_read_big(&V4);
    assert!(full_read.ok, "{}", full_read.stderr);
    // Subtract 100 from exact full steps so base 3200 fits but +256 payload exceeds max_steps.
    let mid_limit = (steps(&full_read) - 100).to_string();
    let mut mid_args = V4.to_vec();
    mid_args.extend(["--max-steps", mid_limit.as_str()]);
    let resp_exhausted = run_read_big(&mid_args);
    assert!(!resp_exhausted.ok);
    assert_eq!(resp_exhausted.metrics["outcome"], "quota_exceeded");
    assert_eq!(resp_exhausted.metrics["quota_exceeded"]["kind"], "Steps");
    assert_eq!(resp_exhausted.metrics["counters"]["effect_calls"], 1);
}

#[test]
fn calibrated_v4_effects_m2_profile_and_m3_migration_roundtrip() {
    let dir = std::env::temp_dir().join(format!(
        "w5cm_m2v4_{}_{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    fs::create_dir_all(dir.join("src")).unwrap();
    let orig_toml = "[package]\nname = \"v4demo\"\n\n[project]\nentry = \"src/main.sm\"\n";
    let toml_path = dir.join("semantic.toml");
    fs::write(&toml_path, orig_toml).unwrap();
    fs::write(dir.join("src/main.sm"), "fn main() { return; }\n").unwrap();
    let dir_s = dir.to_str().unwrap();

    // Apply M2 profile via `smc migrate profile` -> writes [profile] with calibrated-v4-effects.
    let apply = smc(&[
        "migrate",
        "profile",
        dir_s,
        "--to",
        "O0+calibrated-v4-effects",
        "--apply",
    ]);
    assert!(
        apply.status.success(),
        "{}",
        String::from_utf8_lossy(&apply.stderr)
    );
    let after_apply = fs::read_to_string(&toml_path).unwrap();
    assert!(after_apply.contains("cost_model = \"calibrated-v4-effects\""));

    // Controlled observation `smc run <project-root>` refuses non-legacy-v1 manifest [profile].
    let obs = smc(&["run", dir_s]);
    assert!(!obs.status.success());

    // Application run without `--envelope trusted-compiler` refuses manifest-selected v4-effects.
    let no_env = smc(&["run", dir_s, "--profile", "pure", "--root", dir_s]);
    assert!(!no_env.status.success());
    assert!(
        String::from_utf8_lossy(&no_env.stderr).contains("requires --envelope trusted-compiler")
    );

    // Application run WITH `--envelope trusted-compiler` succeeds and reports calibrated-v4-effects.
    let ok_run = smc(&[
        "run",
        dir_s,
        "--profile",
        "pure",
        "--root",
        dir_s,
        "--envelope",
        "trusted-compiler",
        "--metrics",
        "json",
    ]);
    assert!(
        ok_run.status.success(),
        "{}",
        String::from_utf8_lossy(&ok_run.stderr)
    );
    assert!(String::from_utf8_lossy(&ok_run.stderr)
        .contains("\"cost_model\":\"calibrated-v4-effects\""));

    // Rollback restores original `semantic.toml` byte-for-byte.
    let rb = smc(&["migrate", "profile", dir_s, "--rollback"]);
    assert!(
        rb.status.success(),
        "{}",
        String::from_utf8_lossy(&rb.stderr)
    );
    assert_eq!(fs::read_to_string(&toml_path).unwrap(), orig_toml);
}
