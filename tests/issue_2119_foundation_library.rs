//! End-to-end candidate import and stored-artifact contract.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

struct RunDirectory(PathBuf);

impl RunDirectory {
    fn new() -> Self {
        let suffix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock")
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("foundation-2119-{}-{suffix}", std::process::id()));
        std::fs::create_dir(&dir).expect("create isolated test directory");
        std::fs::create_dir(dir.join("root")).expect("create application root");
        Self(dir)
    }
}

impl Drop for RunDirectory {
    fn drop(&mut self) {
        if let (Ok(dir), Ok(root)) = (self.0.canonicalize(), std::env::temp_dir().canonicalize()) {
            if dir.parent() == Some(root.as_path()) {
                let _ = std::fs::remove_dir_all(dir);
            }
        }
    }
}

fn source(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/issue_2119_foundation/programs")
        .join(name)
}

fn smc(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_smc"))
        .current_dir(dir)
        .args(args)
        .output()
        .expect("launch smc")
}

fn passed(out: Output) -> Vec<u8> {
    assert!(
        out.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    out.stdout
}

#[test]
fn foundation_demo_resolves_imports_and_matches_canonical_provenance() {
    let scratch = RunDirectory::new();
    let dir = &scratch.0;
    let path = source("foundation_demo.sm");
    let input = path.to_str().expect("source path");
    passed(smc(dir, &["check", input, "--no-cache"]));
    passed(smc(dir, &["compile", input, "-o", "demo.smc"]));
    passed(smc(dir, &["verify", "demo.smc"]));
    let hash = passed(smc(dir, &["artifact", "hash", "demo.smc"]));
    let hash = std::str::from_utf8(&hash).expect("hash").trim();
    assert!(hash.starts_with("sha256:"));
    let run = |mode| {
        passed(smc(
            dir,
            &[
                "run-smc",
                "demo.smc",
                "--expect-sha256",
                hash,
                "--profile",
                "cli-read-only",
                "--root",
                "root",
                "--",
                mode,
            ],
        ))
    };
    let expected = concat!(
        "F1 3 0:8:isolated5:state0=N:-:- 0:6:line:25:state-1=T:-,7:-",
        " 5:plant6:line/13:e\u{301}0=S:-,7:-,3,7,11",
        " 5:plant6:line/12:\u{e9}0=S:-,3,7:-,7",
        " |scopes -,0:,5:plant |predicates 3:e\u{301}=1 5:state=2 2:\u{e9}=1",
        " |states N=1 T=1 S=2",
    );
    assert_eq!(run("forward"), expected.as_bytes());
    assert_eq!(run("reverse"), expected.as_bytes());
    assert_eq!(run("limited"), b"F1 UNKNOWN");
}

#[test]
fn foundation_i32_set_rejects_a_text_member() {
    let scratch = RunDirectory::new();
    let path = source("wrong_member.sm");
    let out = smc(&scratch.0, &["check", path.to_str().unwrap(), "--no-cache"]);
    assert!(!out.status.success());
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(error.contains("E0201"), "{error}");
}
