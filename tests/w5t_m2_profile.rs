//! SEP-W5 M2: explicit per-package opt-in profile (`semantic.toml` `[profile]`).
//!
//! Acceptance tests M2-1..M2-6 from the S9 G4-6 preparation, plus adversarial
//! cases. Precedence is CLI > manifest > default (O0 + legacy-v1). A profile
//! selects only among already-supported options and never an execution
//! envelope, so calibrated-v2/v3 still require `--envelope trusted-compiler`.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const PROGRAM: &str = "fn main() {
    let mut m: Map(i32, i32) = map_empty();
    for i in 0..50 { m = map_set(m, i, i * 2); }
    let mut s = 0;
    for i in 0..50 { s = s + map_get(m, i, 0) + map_get(m, i, 0); }
    assert(s == 4900);
    print(to_text(s));
    return;
}
";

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

/// A fresh package directory with `semantic.toml` = header + `profile`.
fn package(tag: &str, profile: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("w5t_m2_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/main.sm"), PROGRAM).unwrap();
    set_profile(&dir, profile);
    dir
}

fn set_profile(dir: &Path, profile: &str) {
    std::fs::write(
        dir.join("semantic.toml"),
        format!("[package]\nname = \"m2demo\"\n{profile}"),
    )
    .unwrap();
}

/// Compiles the package into `<dir>/out/<name>.smc`; returns (bytes, provenance JSON).
fn compile(dir: &Path, name: &str, extra: &[&str]) -> (Vec<u8>, serde_json::Value) {
    std::fs::create_dir_all(dir.join("out")).unwrap();
    let out = dir.join("out").join(format!("{name}.smc"));
    let mut args = vec![".", "-o", out.to_str().unwrap()];
    args.extend_from_slice(extra);
    let mut full = vec!["compile"];
    full.extend(args);
    let o = smc(dir, &full);
    assert!(o.status.success(), "compile {name}: {}", text(&o));
    let bytes = std::fs::read(&out).unwrap();
    let prov = std::fs::read_dir(dir.join("out"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| {
            let n = p.file_name().unwrap().to_string_lossy().to_string();
            n.starts_with(name) && n.ends_with("provenance.json")
        })
        .expect("companion provenance");
    let prov = serde_json::from_str(&std::fs::read_to_string(prov).unwrap()).unwrap();
    (bytes, prov)
}

fn sha(bytes: &[u8]) -> String {
    sm_format::sha256::sha256_prefixed_hex(bytes)
}

fn metrics(o: &Output) -> serde_json::Value {
    let line = String::from_utf8_lossy(&o.stderr)
        .lines()
        .rfind(|l| l.contains("semantic.run.metrics"))
        .map(str::to_string)
        .unwrap_or_else(|| panic!("no metrics: {}", text(o)));
    serde_json::from_str(&line).unwrap()
}

fn run_pkg(dir: &Path, extra: &[&str]) -> Output {
    let mut args = vec!["run", ".", "--profile", "pure", "--root", "."];
    args.extend_from_slice(extra);
    args.extend_from_slice(&["--metrics", "json"]);
    smc(dir, &args)
}

fn run_artifact(dir: &Path, name: &str, bytes: &[u8], extra: &[&str]) -> Output {
    let art = dir.join("out").join(format!("{name}.smc"));
    let digest = sha(bytes);
    let mut args = vec![
        "run-smc",
        art.to_str().unwrap(),
        "--expect-sha256",
        digest.as_str(),
        "--profile",
        "pure",
        "--root",
        ".",
    ];
    args.extend_from_slice(extra);
    args.extend_from_slice(&["--metrics", "json"]);
    smc(dir, &args)
}

#[test]
fn m2_1_a_package_without_profile_is_unchanged() {
    let dir = package("m21", "");
    let (plain, prov) = compile(&dir, "plain", &[]);
    let (o0, _) = compile(&dir, "o0", &["--opt-level", "O0"]);
    assert_eq!(plain, o0, "default must stay O0");
    assert!(prov.get("profile").is_none(), "no profile key: {prov}");
    let o = run_pkg(&dir, &[]);
    assert!(o.status.success(), "{}", text(&o));
    assert_eq!(metrics(&o)["cost_model"], "legacy-v1");
}

#[test]
fn m2_2_manifest_o1_equals_the_cli_flag_and_is_recorded() {
    let base = package("m22b", "");
    let (cli_o1, _) = compile(&base, "cli", &["--opt-level", "O1"]);
    let (o0, _) = compile(&base, "o0", &[]);
    assert_ne!(cli_o1, o0, "the program must be one that O1 changes");
    let dir = package("m22", "[profile]\nopt = \"O1\"\n");
    let (bytes, prov) = compile(&dir, "m", &[]);
    assert_eq!(bytes, cli_o1);
    let p = &prov["profile"];
    assert_eq!(p["id"], "O1+legacy-v1", "{prov}");
    assert_eq!(p["opt_source"], "manifest");
    assert_eq!(p["cost_model_source"], "default");
    // smc run of the project also executes the O1 code: same output, fewer Steps.
    let a = run_pkg(&base, &[]);
    let b = run_pkg(&dir, &[]);
    assert!(
        a.status.success() && b.status.success(),
        "{}{}",
        text(&a),
        text(&b)
    );
    assert_eq!(a.stdout, b.stdout);
    let (sa, sb) = (
        metrics(&a)["counters"]["steps"].as_u64().unwrap(),
        metrics(&b)["counters"]["steps"].as_u64().unwrap(),
    );
    assert!(sb < sa, "O1 {sb} vs O0 {sa}");
}

#[test]
fn m2_3_a_calibrated_profile_still_needs_the_trusted_envelope() {
    let dir = package("m23", "[profile]\ncost_model = \"calibrated-v3\"\n");
    let o = run_pkg(&dir, &[]);
    assert!(!o.status.success());
    assert!(
        text(&o).contains("cost model 'calibrated-v3' selected by semantic.toml [profile] requires --envelope trusted-compiler"),
        "{}",
        text(&o)
    );
    let o = run_pkg(&dir, &["--envelope", "trusted-compiler"]);
    assert!(o.status.success(), "{}", text(&o));
    assert_eq!(metrics(&o)["cost_model"], "calibrated-v3");
    // The stored artifact carries the profile; run-smc applies the same gate.
    let (bytes, prov) = compile(&dir, "v3", &[]);
    assert_eq!(prov["profile"]["id"], "O0+calibrated-v3");
    let o = run_artifact(&dir, "v3", &bytes, &[]);
    assert!(
        text(&o).contains(
            "selected by the artifact's recorded profile requires --envelope trusted-compiler"
        ),
        "{}",
        text(&o)
    );
    let o = run_artifact(&dir, "v3", &bytes, &["--envelope", "trusted-compiler"]);
    assert!(o.status.success(), "{}", text(&o));
    assert_eq!(metrics(&o)["cost_model"], "calibrated-v3");
}

#[test]
fn m2_4_cli_beats_manifest_beats_default() {
    let dir = package(
        "m24",
        "[profile]\nopt = \"O1\"\ncost_model = \"calibrated-v3\"\n",
    );
    let base = package("m24b", "");
    let (o0, _) = compile(&base, "o0", &[]);
    // CLI opt over manifest opt.
    let (bytes, prov) = compile(&dir, "cli", &["--opt-level", "O0"]);
    assert_eq!(bytes, o0);
    assert_eq!(prov["profile"]["id"], "O0+calibrated-v3");
    assert_eq!(prov["profile"]["opt_source"], "cli");
    assert_eq!(prov["profile"]["cost_model_source"], "manifest");
    // CLI cost model over manifest cost model: no envelope needed for legacy-v1.
    let o = run_pkg(&dir, &["--cost-model", "legacy-v1"]);
    assert!(o.status.success(), "{}", text(&o));
    assert_eq!(metrics(&o)["cost_model"], "legacy-v1");
    // Manifest over default.
    let o = run_pkg(&dir, &["--envelope", "trusted-compiler"]);
    assert_eq!(metrics(&o)["cost_model"], "calibrated-v3");
}

#[test]
fn m2_5_invalid_profiles_are_manifest_errors() {
    for (table, want) in [
        (
            "fast = \"yes\"",
            "unsupported semantic.toml profile field 'fast'",
        ),
        (
            "envelope = \"trusted-compiler\"",
            "unsupported semantic.toml profile field 'envelope'",
        ),
        (
            "max_steps = \"999999\"",
            "unsupported semantic.toml profile field 'max_steps'",
        ),
        ("opt = \"O3\"", "unknown profile.opt 'O3'"),
        (
            "cost_model = \"calibrated-v9\"",
            "unknown profile.cost_model 'calibrated-v9'",
        ),
        ("opt = O1", "profile.opt must be a double-quoted string"),
        (
            "opt = \"O1\"\nopt = \"O0\"",
            "duplicate profile field 'opt'",
        ),
    ] {
        let dir = package("m25", &format!("[profile]\n{table}\n"));
        let out = dir.join("x.smc");
        let o = smc(&dir, &["compile", ".", "-o", out.to_str().unwrap()]);
        assert!(!o.status.success(), "{table}: {}", text(&o));
        assert!(text(&o).contains(want), "{table}: {}", text(&o));
        assert!(!out.exists(), "{table}: no artifact");
        let o = run_pkg(&dir, &["--envelope", "trusted-compiler"]);
        assert!(
            !o.status.success() && text(&o).contains(want),
            "{table}: {}",
            text(&o)
        );
    }
}

#[test]
fn m2_6_removing_the_table_rolls_back_exactly() {
    let dir = package("m26", "");
    let (before, prov_before) = compile(&dir, "a", &[]);
    set_profile(
        &dir,
        "[profile]\nopt = \"O1\"\ncost_model = \"calibrated-v3\"\n",
    );
    let (during, _) = compile(&dir, "b", &[]);
    assert_ne!(during, before);
    set_profile(&dir, "");
    let (after, mut prov_after) = compile(&dir, "a", &[]);
    assert_eq!(after, before);
    // Identical provenance as well (same manifest bytes, no profile record).
    prov_after["producer"] = prov_before["producer"].clone();
    assert_eq!(prov_after, prov_before);
}

#[test]
fn m2_7_profiles_cannot_grant_trust_or_rebind_artifacts() {
    let dir = package("m27", "[profile]\ncost_model = \"calibrated-v3\"\n");
    let (v3, _) = compile(&dir, "v3", &[]);
    // A conflicting --cost-model is an artifact/profile mismatch, even when trusted.
    let o = run_artifact(
        &dir,
        "v3",
        &v3,
        &[
            "--envelope",
            "trusted-compiler",
            "--cost-model",
            "legacy-v1",
        ],
    );
    assert!(!o.status.success());
    assert!(
        text(&o).contains("artifact/profile mismatch: the artifact was compiled for cost model 'calibrated-v3', not 'legacy-v1'"),
        "{}",
        text(&o)
    );
    // A profile-bearing provenance copied onto other bytes is refused, not ignored.
    let plain = package("m27p", "");
    // O1 so the victim bytes differ from the v3 artifact's bytes.
    let (other, _) = compile(&plain, "x", &["--opt-level", "O1"]);
    assert_ne!(other, v3);
    let prov_v3 = std::fs::read_dir(dir.join("out"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.to_string_lossy().ends_with("provenance.json"))
        .unwrap();
    let prov_x = std::fs::read_dir(plain.join("out"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.to_string_lossy().ends_with("provenance.json"))
        .unwrap();
    std::fs::copy(&prov_v3, &prov_x).unwrap();
    let o = run_artifact(&plain, "x", &other, &["--envelope", "trusted-compiler"]);
    assert!(!o.status.success());
    assert!(
        text(&o).contains("artifact/profile mismatch"),
        "{}",
        text(&o)
    );
    // Existing packages are untouched: a sibling package without a table still
    // compiles to the O0 bytes and runs legacy-v1 without any envelope.
    let o = run_pkg(&plain, &[]);
    assert!(o.status.success(), "{}", text(&o));
    assert_eq!(metrics(&o)["cost_model"], "legacy-v1");
}
