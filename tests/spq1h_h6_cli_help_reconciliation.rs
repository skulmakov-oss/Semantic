//! SPQ-1H H6 (WP-P3-01B): CLI help text reconciliation and flag parity tests.

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new() -> Self {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("spq1h-h6-cli-help-{}-{seq}", std::process::id()));
        std::fs::create_dir_all(path.join("root")).expect("create temp dir + root");
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

#[test]
fn smc_help_advertises_verified_run_run_smc_and_hub_session_flags() {
    for flag in ["--help", "-h", "help"] {
        let out = Command::new(env!("CARGO_BIN_EXE_smc"))
            .arg(flag)
            .output()
            .expect("launch smc help");
        assert!(out.status.success(), "smc {flag} must succeed");
        let stdout = String::from_utf8(out.stdout).expect("utf8 help");
        for expected in [
            "smc run <input.sm|project-root> --profile <pure|cli-read-only|cli-file-transform> --root <directory> [--duration-ms <u32>] [--envelope <verified-local|trusted-compiler>] [--max-steps <N>] [--max-frames <N>] [--max-calls <N>] [--cost-model <legacy-v1|calibrated-v2|calibrated-v3|calibrated-v4-effects>] [--metrics json] [-- <application-args...>]",
            "smc run-smc <input.smc>",
            "smc run-smc <input.smc> --expect-sha256 <sha256:hex> --profile <pure|cli-read-only|cli-file-transform> --root <directory> [--duration-ms <u32>] [--envelope <verified-local|trusted-compiler>] [--max-steps <N>] [--max-frames <N>] [--max-calls <N>] [--cost-model <legacy-v1|calibrated-v2|calibrated-v3|calibrated-v4-effects>] [--metrics json] [-- <application-args...>]",
            "smc 7hell <input.sm> [--json]",
            "smc hub session --requests <file> [--out <file>] [--max-requests <n>] [--session-id <id>]",
        ] {
            assert!(
                stdout.contains(expected),
                "smc {flag} missing expected usage line:\n  {expected}\nactual:\n{stdout}"
            );
        }
        for unimplemented in ["smc doctor", "smc profile show"] {
            assert!(
                !stdout.contains(unimplemented),
                "smc {flag} must not advertise unimplemented command '{unimplemented}'"
            );
        }
    }
}

#[test]
fn advertised_run_and_run_smc_flag_combinations_work_and_invalid_flags_fail_closed() {
    let tmp = TempDir::new();
    let src = tmp.path.join("hello.sm");
    let art = tmp.path.join("hello.smc");
    std::fs::write(
        &src,
        "fn main() {\n    let arg = args_read(0u32);\n    stdout_write(arg);\n}\n",
    )
    .expect("write source");

    let compile = Command::new(env!("CARGO_BIN_EXE_smc"))
        .args([
            "compile",
            src.to_str().unwrap(),
            "-o",
            art.to_str().unwrap(),
        ])
        .output()
        .expect("compile");
    assert!(
        compile.status.success(),
        "compile failed: {}",
        String::from_utf8_lossy(&compile.stderr)
    );

    let hash_out = Command::new(env!("CARGO_BIN_EXE_smc"))
        .args(["artifact", "hash", art.to_str().unwrap()])
        .output()
        .expect("hash");
    assert!(hash_out.status.success());
    let hash = String::from_utf8(hash_out.stdout)
        .expect("utf8 hash")
        .trim()
        .to_string();
    assert!(hash.starts_with("sha256:"));

    // Supported full advertised combination on `run-smc`.
    let run_smc = Command::new(env!("CARGO_BIN_EXE_smc"))
        .args([
            "run-smc",
            art.to_str().unwrap(),
            "--expect-sha256",
            &hash,
            "--profile",
            "cli-read-only",
            "--root",
            tmp.path.join("root").to_str().unwrap(),
            "--duration-ms",
            "1000",
            "--envelope",
            "trusted-compiler",
            "--max-steps",
            "50000",
            "--max-frames",
            "64",
            "--max-calls",
            "1000",
            "--metrics",
            "json",
            "--",
            "ok",
        ])
        .output()
        .expect("run-smc full flags");
    assert!(
        run_smc.status.success(),
        "run-smc with advertised flags failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run_smc.stdout),
        String::from_utf8_lossy(&run_smc.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&run_smc.stdout), "ok");
    let metrics_stderr = String::from_utf8_lossy(&run_smc.stderr);
    assert!(
        metrics_stderr.contains("\"steps\""),
        "expected JSON metrics on stderr, got: {metrics_stderr}"
    );

    // Supported full advertised combination on `run`.
    let run_src = Command::new(env!("CARGO_BIN_EXE_smc"))
        .args([
            "run",
            src.to_str().unwrap(),
            "--profile",
            "cli-read-only",
            "--root",
            tmp.path.join("root").to_str().unwrap(),
            "--envelope",
            "trusted-compiler",
            "--max-steps",
            "50000",
            "--metrics",
            "json",
            "--",
            "ok",
        ])
        .output()
        .expect("run full flags");
    assert!(
        run_src.status.success(),
        "run with advertised flags failed: {}",
        String::from_utf8_lossy(&run_src.stderr)
    );

    // Invalid flag rejection remains fail-closed.
    let bad_flag = Command::new(env!("CARGO_BIN_EXE_smc"))
        .args([
            "run-smc",
            art.to_str().unwrap(),
            "--expect-sha256",
            &hash,
            "--profile",
            "pure",
            "--root",
            tmp.path.join("root").to_str().unwrap(),
            "--nonexistent-option",
        ])
        .output()
        .expect("run-smc bad flag");
    assert!(!bad_flag.status.success(), "unknown flag must fail closed");

    // Quota flag without trusted-compiler envelope remains fail-closed.
    let bad_envelope = Command::new(env!("CARGO_BIN_EXE_smc"))
        .args([
            "run-smc",
            art.to_str().unwrap(),
            "--expect-sha256",
            &hash,
            "--profile",
            "pure",
            "--root",
            tmp.path.join("root").to_str().unwrap(),
            "--max-steps",
            "50000",
        ])
        .output()
        .expect("run-smc missing trusted-compiler");
    assert!(!bad_envelope.status.success());
    assert!(String::from_utf8_lossy(&bad_envelope.stderr)
        .contains("--max-steps requires --envelope trusted-compiler"));

    // Advertised `7hell` command parses and prints its exact usage on missing input.
    let seven_hell = Command::new(env!("CARGO_BIN_EXE_smc"))
        .arg("7hell")
        .output()
        .expect("7hell usage");
    assert!(!seven_hell.status.success());
    assert!(String::from_utf8_lossy(&seven_hell.stderr)
        .contains("usage: smc 7hell <input.sm> [--json]"));

    // Unimplemented command remains rejected.
    let unimpl = Command::new(env!("CARGO_BIN_EXE_smc"))
        .arg("doctor")
        .output()
        .expect("unknown command doctor");
    assert!(!unimpl.status.success());
    assert!(String::from_utf8_lossy(&unimpl.stderr).contains("unknown command 'doctor'"));
}
