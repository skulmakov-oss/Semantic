//! Real CLI regressions for application file-object admission.
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static NEXT: AtomicU64 = AtomicU64::new(0);
struct Scratch {
    outer: PathBuf,
    root: PathBuf,
}
impl Scratch {
    fn new() -> Self {
        // macOS caps Unix socket paths at 104 bytes and its per-user TMPDIR is long.
        let base = if cfg!(target_os = "macos") {
            PathBuf::from("/tmp")
        } else {
            std::env::temp_dir()
        };
        let outer = base.join(format!(
            "semantic-file-object-{}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("clock")
                .as_nanos(),
            NEXT.fetch_add(1, Ordering::Relaxed),
        ));
        fs::create_dir(&outer).expect("unique fixture directory");
        let root = outer.join("root");
        fs::create_dir(&root).expect("fixture root");
        Self { outer, root }
    }
    fn source(&self, source: &str) -> PathBuf {
        let path = self.outer.join("main.sm");
        fs::write(&path, source).expect("source");
        path
    }
    fn run(&self, source: &Path, profile: &str, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_smc"))
            .arg("run")
            .arg(source)
            .args(["--profile", profile, "--root"])
            .arg(&self.root)
            .args(["--duration-ms", "0", "--metrics", "json", "--"])
            .args(args)
            .output()
            .expect("execute real smc")
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        // Only this test's uniquely allocated directory is removed.
        let _ = fs::remove_dir_all(&self.outer);
    }
}

const READ: &str = r#"
fn main() {
    let name: text = args_read(0u32);
    let payload: text = fs_read_text(name);
    stdout_write(payload);
}
"#;
const WRITE: &str = r#"
fn main() {
    let name: text = args_read(0u32);
    fs_write_text(name, "new");
}
"#;

fn assert_denied(output: &Output, capability: &str, reason: &str) {
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(output.stdout.is_empty(), "denied operation leaked stdout");
    assert!(stderr.contains(reason), "{stderr}");
    assert!(
        stderr.contains(&format!("capability={capability} decision=deny")),
        "{stderr}"
    );
    assert!(
        !stderr.contains(&format!("capability={capability} decision=allow")),
        "{stderr}"
    );
    let metrics = stderr
        .lines()
        .find_map(|line| {
            let value: serde_json::Value = serde_json::from_str(line).ok()?;
            (value["schema"] == "semantic.run.metrics/0.1").then_some(value)
        })
        .expect("run metrics");
    assert_eq!(metrics["phase_reached"], "execute");
    assert_eq!(metrics["outcome"], "runtime_error");
}

#[test]
fn external_hardlink_read_and_write_are_denied_before_content_access() {
    let scratch = Scratch::new();
    let outside = scratch.outer.join("outside.txt");
    fs::write(&outside, "outside-sentinel").expect("outside fixture");
    let alias = scratch.root.join("alias.txt");
    fs::hard_link(&outside, &alias).expect("hardlink fixture is required");
    let read = scratch.source(READ);
    assert_denied(
        &scratch.run(&read, "cli-read-only", &["alias.txt"]),
        "fs.read",
        "exactly one hard link",
    );
    let write = scratch.source(WRITE);
    assert_denied(
        &scratch.run(&write, "cli-file-transform", &["alias.txt"]),
        "fs.write",
        "exactly one hard link",
    );
    assert_eq!(
        fs::read(&outside).expect("outside after denial"),
        b"outside-sentinel"
    );
    assert_eq!(
        fs::read(&alias).expect("alias after denial"),
        b"outside-sentinel"
    );
}

#[test]
fn internal_hardlink_aliases_are_also_denied_and_removing_alias_restores_access() {
    let scratch = Scratch::new();
    let original = scratch.root.join("original.txt");
    let alias = scratch.root.join("alias.txt");
    fs::write(&original, "inside-sentinel").expect("fixture");
    fs::hard_link(&original, &alias).expect("hardlink fixture is required");
    let read = scratch.source(READ);
    for name in ["original.txt", "alias.txt"] {
        assert_denied(
            &scratch.run(&read, "cli-read-only", &[name]),
            "fs.read",
            "exactly one hard link",
        );
    }
    fs::remove_file(alias).expect("remove fixture alias");
    let output = scratch.run(&read, "cli-read-only", &["original.txt"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, b"inside-sentinel");
}

#[test]
fn regular_file_read_overwrite_and_exclusive_creation_remain_supported() {
    let scratch = Scratch::new();
    let nested = scratch.root.join("nested");
    fs::create_dir(&nested).expect("nested directory");
    let existing = nested.join("existing.txt");
    fs::write(&existing, "a longer existing payload").expect("fixture");
    let read = scratch.source(READ);
    let result = scratch.run(&read, "cli-read-only", &["nested/existing.txt"]);
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(result.stdout, b"a longer existing payload");
    let write = scratch.source(WRITE);
    for name in ["nested/existing.txt", "nested/new.txt"] {
        let result = scratch.run(&write, "cli-file-transform", &[name]);
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(fs::read(scratch.root.join(name)).expect("output"), b"new");
        assert!(
            String::from_utf8_lossy(&result.stderr).contains("capability=fs.write decision=allow")
        );
    }
    assert_denied(
        &scratch.run(&write, "cli-file-transform", &["nested"]),
        "fs.write",
        "regular non-reparse file",
    );
    assert_denied(
        &scratch.run(&write, "cli-file-transform", &["../outside.txt"]),
        "fs.write",
        "parent traversal",
    );
    assert!(!scratch.outer.join("outside.txt").exists());
    let result = scratch.run(&write, "cli-file-transform", &["missing/output.txt"]);
    assert_eq!(result.status.code(), Some(1));
    assert!(!scratch.root.join("missing").exists());
}

#[cfg(unix)]
#[test]
fn symlink_and_special_file_paths_are_denied() {
    use std::os::unix::fs::symlink;
    use std::os::unix::net::UnixListener;
    let scratch = Scratch::new();
    let outside = scratch.outer.join("outside.txt");
    fs::write(&outside, "outside-sentinel").expect("fixture");
    symlink(&outside, scratch.root.join("link.txt")).expect("symlink fixture");
    let _socket = UnixListener::bind(scratch.root.join("socket")).expect("socket fixture");
    let read = scratch.source(READ);
    for (name, reason) in [
        ("link.txt", "symlink and reparse-point"),
        ("socket", "regular non-reparse file"),
    ] {
        assert_denied(
            &scratch.run(&read, "cli-read-only", &[name]),
            "fs.read",
            reason,
        );
    }
    let write = scratch.source(WRITE);
    for (name, reason) in [
        ("link.txt", "symlink and reparse-point"),
        ("socket", "regular non-reparse file"),
    ] {
        assert_denied(
            &scratch.run(&write, "cli-file-transform", &[name]),
            "fs.write",
            reason,
        );
    }
    assert_eq!(fs::read(outside).expect("outside"), b"outside-sentinel");
}

#[cfg(windows)]
#[test]
fn alternate_data_stream_names_are_denied() {
    let scratch = Scratch::new();
    let file = scratch.root.join("file.txt");
    fs::write(&file, "ordinary payload").expect("fixture");
    let read = scratch.source(READ);
    assert_denied(
        &scratch.run(&read, "cli-read-only", &["file.txt:stream"]),
        "fs.read",
        "alternate data streams",
    );
    let write = scratch.source(WRITE);
    assert_denied(
        &scratch.run(&write, "cli-file-transform", &["file.txt:stream"]),
        "fs.write",
        "alternate data streams",
    );
    assert_eq!(
        fs::read(file).expect("ordinary contents"),
        b"ordinary payload"
    );
}
