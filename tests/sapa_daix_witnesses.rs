//! SAPA-DAIX (#2136): all 78 original study probes, pinned verbatim.
//!
//! `tests/fixtures/sapa_daix/expected.json` holds one row per probe: its
//! SHA-256, then either the compile diagnostic or the run outcome with the
//! observable output. Every compiling probe runs at O0 and O1 and must agree.
//! `over_default_steps` names the levels that exceed the default Step quota;
//! their output is not observable, so only the outcome is compared there.
//! Ten probes already live in older fixture directories (`file`) and are
//! reused from there.
//!
//! Probes written as negatives for a gap that has since been closed now
//! compile (`*_neg_*` / `*_negative`). They keep their names and their bytes.

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

fn rows() -> Vec<Value> {
    let text = std::fs::read_to_string(fixtures().join("sapa_daix/expected.json")).unwrap();
    serde_json::from_str(&text).unwrap()
}

fn source(row: &Value) -> PathBuf {
    match row["file"].as_str() {
        Some(file) => fixtures().join(file),
        None => fixtures()
            .join("sapa_daix")
            .join(row["probe"].as_str().unwrap()),
    }
}

fn smc(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_smc"))
        .args(args)
        .current_dir(dir)
        .output()
        .expect("smc")
}

fn lines(bytes: &[u8]) -> Vec<String> {
    String::from_utf8_lossy(bytes)
        .lines()
        .map(str::to_string)
        .collect()
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .unwrap()
        .iter()
        .map(|line| line.as_str().unwrap().to_string())
        .collect()
}

/// Runs one probe at one level; returns its Steps when it compiles.
fn check(row: &Value, opt: &str) -> Option<u64> {
    let probe = row["probe"].as_str().unwrap();
    let path = source(row);
    let dir = path.parent().unwrap();
    let name = path.file_name().unwrap().to_str().unwrap();
    let art = std::env::temp_dir().join(format!(
        "sapa_daix_{}_{}_{opt}.smc",
        std::process::id(),
        probe.replace('/', "_")
    ));
    let art = art.to_str().unwrap();

    let o = smc(dir, &["compile", name, "-o", art, "--opt-level", opt]);
    if let Some(error) = row["compile_error"].as_str() {
        assert!(!o.status.success(), "{probe} {opt}: must not compile");
        let err = String::from_utf8_lossy(&o.stderr);
        assert!(err.contains(error), "{probe} {opt}: {err}");
        return None;
    }
    assert!(o.status.success(), "{probe} {opt}: {o:?}");

    // Application mode: outcome and capability decisions under `pure`.
    let bytes = std::fs::read(art).unwrap();
    let sha = sm_format::sha256::sha256_prefixed_hex(&bytes);
    let mut args = vec!["run-smc", art, "--expect-sha256", &sha];
    args.extend(["--profile", "pure", "--root", dir.to_str().unwrap()]);
    // The limit of the SEP-W5 S12 differential: every probe reaches its own outcome.
    args.extend(["--envelope", "trusted-compiler", "--max-steps", "5000000"]);
    args.extend(["--metrics", "json"]);
    let app = smc(dir, &args);
    let (metrics, stderr): (Vec<_>, Vec<_>) = lines(&app.stderr)
        .into_iter()
        .chain(lines(&app.stdout))
        .partition(|line| line.starts_with("{\"schema\":\"semantic.run.metrics/0.1\""));
    assert_eq!(metrics.len(), 1, "{probe} {opt}: {app:?}");
    let metrics: Value = serde_json::from_str(&metrics[0]).unwrap();
    assert_eq!(metrics["outcome"], row["outcome"], "{probe} {opt}");

    if row["outcome"] == "ok" {
        assert!(app.status.success(), "{probe} {opt}: {app:?}");
        // Plain mode shows what the program prints, under the default quota.
        let plain = smc(dir, &["run-smc", art]);
        let over = row["over_default_steps"]
            .as_array()
            .is_some_and(|levels| levels.iter().any(|level| level == opt));
        if over {
            let err = String::from_utf8_lossy(&plain.stderr);
            assert!(
                err.starts_with("quota exceeded: Steps limit=100000 "),
                "{probe} {opt}: {plain:?}"
            );
        } else {
            assert!(plain.status.success(), "{probe} {opt}: {plain:?}");
            assert_eq!(
                lines(&plain.stdout),
                strings(&row["stdout"]),
                "{probe} {opt}"
            );
        }
    } else {
        assert!(!app.status.success(), "{probe} {opt}: {app:?}");
        assert_eq!(stderr, strings(&row["stderr"]), "{probe} {opt}");
    }
    let _ = std::fs::remove_file(art);
    Some(metrics["counters"]["steps"].as_u64().unwrap())
}

#[test]
fn all_78_probes_are_present_and_verbatim() {
    let rows = rows();
    assert_eq!(rows.len(), 78);
    let mut listed = Vec::new();
    for row in &rows {
        let path = source(row);
        let bytes = std::fs::read(&path).unwrap();
        // Hash without CR: line endings of the reused fixtures follow the checkout.
        let lf: Vec<u8> = bytes.into_iter().filter(|b| *b != b'\r').collect();
        assert_eq!(
            sm_format::sha256::sha256_prefixed_hex(&lf),
            format!("sha256:{}", row["sha256"].as_str().unwrap()),
            "{}",
            row["probe"]
        );
        listed.push(path);
    }
    listed.sort();
    listed.dedup();
    assert_eq!(listed.len(), 78, "each probe is listed once");
}

#[test]
fn every_probe_keeps_its_recorded_result_at_o0_and_o1() {
    let rows = rows();
    std::thread::scope(|scope| {
        for chunk in rows.chunks(rows.len().div_ceil(4)) {
            scope.spawn(move || {
                for row in chunk {
                    let o0 = check(row, "O0");
                    let o1 = check(row, "O1");
                    assert!(o1 <= o0, "{}: O1 {o1:?} > O0 {o0:?}", row["probe"]);
                }
            });
        }
    });
}
