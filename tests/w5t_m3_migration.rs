//! SEP-W5T / G4-8: `smc migrate profile` applies the explicit M2 opt-in and
//! rolls it back to the exact previous manifest bytes (and so the exact
//! previous artifact); the M3 default flip stays closed.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const PROGRAM: &str = "fn main() {
    let mut m: Map(i32, i32) = map_empty();
    for i in 0..20 { m = map_set(m, i, i); }
    assert(map_get(m, 3, 0) == 3);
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

fn package(tag: &str, manifest: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("w5t_m3_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/main.sm"), PROGRAM).unwrap();
    std::fs::write(dir.join("semantic.toml"), manifest).unwrap();
    dir
}

fn manifest(dir: &Path) -> Vec<u8> {
    std::fs::read(dir.join("semantic.toml")).unwrap()
}

fn artifact(dir: &Path, name: &str) -> Vec<u8> {
    let out = dir.join(format!("{name}.smc"));
    let o = smc(dir, &["compile", ".", "-o", out.to_str().unwrap()]);
    assert!(o.status.success(), "{}", text(&o));
    std::fs::read(out).unwrap()
}

#[test]
fn m3_1_apply_then_rollback_restores_exact_bytes() {
    // A manifest without a trailing newline exercises the block boundary.
    let dir = package("rt", "[package]\nname = \"m3demo\"");
    let (m0, a0) = (manifest(&dir), artifact(&dir, "a0"));
    let o = smc(
        &dir,
        &[
            "migrate",
            "profile",
            ".",
            "--to",
            "O1+calibrated-v3",
            "--apply",
        ],
    );
    assert!(o.status.success(), "{}", text(&o));
    assert!(
        text(&o).contains("M3 default flip is closed"),
        "{}",
        text(&o)
    );
    assert!(text(&o).contains("trusted-compiler"), "{}", text(&o));
    assert_ne!(manifest(&dir), m0);
    assert_ne!(
        artifact(&dir, "a1"),
        a0,
        "the O1 profile must change the artifact"
    );
    let o = smc(&dir, &["migrate", "profile", ".", "--rollback"]);
    assert!(o.status.success(), "{}", text(&o));
    assert_eq!(manifest(&dir), m0, "rollback restores the manifest bytes");
    assert_eq!(artifact(&dir, "a2"), a0, "rollback restores the artifact");
}

#[test]
fn m3_2_preview_changes_nothing_and_default_flip_is_refused() {
    let dir = package("pv", "[package]\nname = \"m3demo\"\n");
    let m0 = manifest(&dir);
    let o = smc(&dir, &["migrate", "profile", ".", "--to", "O1+legacy-v1"]);
    assert!(o.status.success(), "{}", text(&o));
    assert!(text(&o).contains("preview"), "{}", text(&o));
    assert_eq!(manifest(&dir), m0);
    let o = smc(&dir, &["migrate", "profile", ".", "--default"]);
    assert!(!o.status.success());
    assert!(
        text(&o).contains("M3 default flip is closed"),
        "{}",
        text(&o)
    );
    assert_eq!(manifest(&dir), m0);
}

#[test]
fn m3_3_refuses_to_overwrite_or_guess() {
    // Existing profile: no second table.
    let dir = package(
        "ex",
        "[package]\nname = \"m3demo\"\n[profile]\nopt = \"O1\"\n",
    );
    let m0 = manifest(&dir);
    let o = smc(
        &dir,
        &[
            "migrate",
            "profile",
            ".",
            "--to",
            "O1+calibrated-v3",
            "--apply",
        ],
    );
    assert!(
        !o.status.success() && text(&o).contains("already has a [profile]"),
        "{}",
        text(&o)
    );
    // A hand-written table is not rolled back by guesswork.
    let o = smc(&dir, &["migrate", "profile", ".", "--rollback"]);
    assert!(
        !o.status.success() && text(&o).contains("remove it by hand"),
        "{}",
        text(&o)
    );
    assert_eq!(manifest(&dir), m0);
    // Nothing to roll back; invalid targets.
    let dir = package("bad", "[package]\nname = \"m3demo\"\n");
    for args in [
        &["migrate", "profile", ".", "--rollback"][..],
        &["migrate", "profile", ".", "--to", "O2+legacy-v1", "--apply"][..],
        &[
            "migrate",
            "profile",
            ".",
            "--to",
            "O1+calibrated-v4",
            "--apply",
        ][..],
        &["migrate", "profile", ".", "--apply"][..],
        &["migrate", "profile", ".", "--apply", "--rollback"][..],
    ] {
        let o = smc(&dir, args);
        assert!(!o.status.success(), "{args:?}: {}", text(&o));
    }
    assert_eq!(manifest(&dir), b"[package]\nname = \"m3demo\"\n".to_vec());
}

#[test]
fn m3_4_a_migrated_calibrated_package_still_needs_the_trusted_envelope() {
    let dir = package("env", "[package]\nname = \"m3demo\"\n");
    let o = smc(
        &dir,
        &[
            "migrate",
            "profile",
            ".",
            "--to",
            "O0+calibrated-v3",
            "--apply",
        ],
    );
    assert!(o.status.success(), "{}", text(&o));
    // The default observation run never silently ignores a declared profile.
    let o = smc(&dir, &["run", "."]);
    assert!(
        !o.status.success() && text(&o).contains("selects O0+calibrated-v3"),
        "observation run ignored the profile: {}",
        text(&o)
    );
    // Application mode: still gated by the trusted-compiler envelope.
    let o = smc(&dir, &["run", ".", "--profile", "pure", "--root", "."]);
    assert!(
        !o.status.success() && text(&o).contains("requires --envelope trusted-compiler"),
        "admission widened by migration: {}",
        text(&o)
    );
    let o = smc(
        &dir,
        &[
            "run",
            ".",
            "--profile",
            "pure",
            "--root",
            ".",
            "--envelope",
            "trusted-compiler",
        ],
    );
    assert!(o.status.success(), "{}", text(&o));
    // After rollback the observation run works again, unchanged.
    let o = smc(&dir, &["migrate", "profile", ".", "--rollback"]);
    assert!(o.status.success(), "{}", text(&o));
    let o = smc(&dir, &["run", "."]);
    assert!(o.status.success(), "{}", text(&o));
}
