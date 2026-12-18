//! SEP-W5R / GAP-04: the original A01 (Q8), A05 and A10_ctx_c256 witnesses
//! (verbatim SAPA-DAIX probe files) run within the default 100 000-Step quota
//! in the qualified profile: O1 artifact (available-value elimination) and,
//! for Map work, the calibrated-v3 model. No quota is raised; legacy O0
//! accounting is unchanged.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/w5r_gap04")
}

fn smc(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_smc"))
        .args(args)
        .current_dir(dir())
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

fn compile(src: &str, opt: &str) -> (String, String) {
    let out =
        std::env::temp_dir().join(format!("w5r_gap04_{}_{src}_{opt}.smc", std::process::id()));
    let out = out.to_str().unwrap().to_string();
    let o = smc(&["compile", src, "-o", &out, "--opt-level", opt]);
    assert!(o.status.success(), "{}", text(&o));
    let bytes = std::fs::read(&out).unwrap();
    let sha = sm_format::sha256::sha256_prefixed_hex(&bytes);
    (out, sha)
}

/// Application-mode run with the default quotas; returns (outcome, steps).
fn run(art: &(String, String), extra: &[&str]) -> (String, u64) {
    let root = dir();
    let root = root.to_str().unwrap();
    let mut args = vec![
        "run-smc",
        &art.0,
        "--expect-sha256",
        &art.1,
        "--profile",
        "pure",
        "--root",
        root,
        "--metrics",
        "json",
    ];
    args.extend_from_slice(extra);
    let o = smc(&args);
    let all = text(&o);
    let line = all
        .lines()
        .rev()
        .find(|l| l.starts_with("{\"schema\":\"semantic.run.metrics/0.1\""))
        .unwrap_or_else(|| panic!("no metrics: {all}"));
    let m: serde_json::Value = serde_json::from_str(line).unwrap();
    assert_eq!(m["effective_quotas"]["max_steps"], 100_000, "{line}");
    (
        m["outcome"].as_str().unwrap().to_string(),
        m["counters"]["steps"].as_u64().unwrap(),
    )
}

const V3: [&str; 4] = [
    "--envelope",
    "trusted-compiler",
    "--cost-model",
    "calibrated-v3",
];

#[test]
fn a01_q8_fits_the_default_quota_at_o1_with_identical_output() {
    let o1 = compile("A01_main.sm", "O1");
    assert_eq!(run(&o1, &[]), ("ok".to_string(), 76_332));
    let o = smc(&["run-smc", &o1.0]);
    assert!(o.status.success(), "{}", text(&o));
    assert_eq!(
        String::from_utf8_lossy(&o.stdout).lines().collect::<Vec<_>>(),
        [
            "Q2:cl=true,ac=true,oc=true,aa=true,oa=true,ai=true,oi=true,di=true,aid=1,oid=0",
            "Q3:cl=true,ac=true,oc=true,aa=true,oa=true,ai=true,oi=true,di=true,aid=2,oid=0",
            "Q4:cl=true,ac=true,oc=true,aa=true,oa=true,ai=true,oi=true,di=true,aid=2,oid=1",
            "Q6:cl=true,ac=true,oc=true,aa=true,oa=true,ai=true,oi=true,di=true,aid=5,oid=0",
            "Q8:cl=true,ac=true,oc=true,aa=true,oa=true,ai=true,oi=true,di=true,aid=5,oid=2",
            "NC3:cl=true,ac=false,oc=true,aa=false,oa=true,ai=false,oi=true,di=false,aid=None,oid=0",
            "Q8_DES=2",
        ]
    );
    // Legacy O0 accounting is unchanged: the same witness still exceeds.
    let o0 = compile("A01_main.sm", "O0");
    assert_eq!(run(&o0, &[]).0, "quota_exceeded");
}

#[test]
fn a05_and_a10_fit_the_default_quota_under_o1_and_calibrated_v3() {
    let a05 = compile("A05_main.sm", "O1");
    assert_eq!(run(&a05, &V3), ("ok".to_string(), 91_158));
    let a10 = compile("A10_ctx_c256.sm", "O1");
    assert_eq!(run(&a10, &V3), ("ok".to_string(), 25_385));
    // Without the admitted model both still exceed (no silent change).
    assert_eq!(run(&a05, &[]).0, "quota_exceeded");
    assert_eq!(run(&a10, &[]).0, "quota_exceeded");
}
