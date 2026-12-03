//! End-to-end candidate import and stored-artifact contract.

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static RUN_DIR_SEQ: AtomicU64 = AtomicU64::new(0);
const DEFAULT_MAX_ATTEMPTS: usize = 64;

struct RunDirectory {
    path: PathBuf,
    base: PathBuf,
    owned: bool,
}

impl RunDirectory {
    fn current_timestamp_nanos() -> u128 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock")
            .as_nanos()
    }

    fn new() -> Self {
        Self::create_in(
            std::env::temp_dir(),
            Self::current_timestamp_nanos,
            DEFAULT_MAX_ATTEMPTS,
        )
        .expect("create isolated test directory")
    }

    fn create_in<F>(base: PathBuf, mut now_nanos: F, max_attempts: usize) -> io::Result<Self>
    where
        F: FnMut() -> u128,
    {
        let pid = std::process::id();
        Self::create_in_with_name(
            base,
            move |attempt| {
                let seq = RUN_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
                let nanos = now_nanos();
                format!("foundation-2119-{pid}-{nanos}-{seq}-{attempt}")
            },
            max_attempts,
        )
    }

    fn create_in_with_name<F>(
        base: PathBuf,
        mut next_name: F,
        max_attempts: usize,
    ) -> io::Result<Self>
    where
        F: FnMut(usize) -> String,
    {
        if max_attempts == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "max_attempts must be at least 1",
            ));
        }

        for attempt in 0..max_attempts {
            let dir = base.join(next_name(attempt));
            match std::fs::create_dir(&dir) {
                Ok(()) => {
                    if let Err(err) = std::fs::create_dir(dir.join("root")) {
                        let _ = std::fs::remove_dir_all(&dir);
                        return Err(err);
                    }
                    return Ok(Self {
                        path: dir,
                        base,
                        owned: true,
                    });
                }
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(err) => return Err(err),
            }
        }

        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!(
                "failed to allocate unique test directory in {} after {max_attempts} attempts",
                base.display()
            ),
        ))
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for RunDirectory {
    fn drop(&mut self) {
        if !self.owned {
            return;
        }
        if let (Ok(dir), Ok(root)) = (self.path.canonicalize(), self.base.canonicalize()) {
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
    let dir = scratch.path();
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
    let out = smc(
        scratch.path(),
        &["check", path.to_str().unwrap(), "--no-cache"],
    );
    assert!(!out.status.success());
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(error.contains("E0201"), "{error}");
}

#[test]
fn run_directory_retries_on_deterministic_collision_and_preserves_existing() {
    let parent = RunDirectory::new();
    let existing_0 = parent.path().join("slot-0");
    let existing_1 = parent.path().join("slot-1");
    std::fs::create_dir(&existing_0).expect("create colliding slot-0");
    std::fs::create_dir(&existing_1).expect("create colliding slot-1");
    std::fs::write(existing_0.join("sentinel.txt"), b"keep-0").expect("write sentinel 0");
    std::fs::write(existing_1.join("sentinel.txt"), b"keep-1").expect("write sentinel 1");

    let mut attempts = Vec::new();
    let allocated_path = {
        let allocated = RunDirectory::create_in_with_name(
            parent.path().to_path_buf(),
            |attempt| {
                attempts.push(attempt);
                format!("slot-{attempt}")
            },
            4,
        )
        .expect("retry past pre-existing collisions");
        assert_eq!(attempts, vec![0, 1, 2]);
        assert_eq!(allocated.path(), parent.path().join("slot-2"));
        assert!(allocated.path().join("root").is_dir());
        allocated.path().to_path_buf()
    };

    assert!(!allocated_path.exists(), "owned directory cleaned on drop");
    assert_eq!(
        std::fs::read(existing_0.join("sentinel.txt")).expect("existing slot-0 preserved"),
        b"keep-0"
    );
    assert_eq!(
        std::fs::read(existing_1.join("sentinel.txt")).expect("existing slot-1 preserved"),
        b"keep-1"
    );
}

#[test]
fn run_directory_constant_timestamp_allocates_distinct_paths() {
    let parent = RunDirectory::new();
    let mut dirs = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for _ in 0..16 {
        let dir = RunDirectory::create_in(
            parent.path().to_path_buf(),
            || 1_700_000_000_000_000_000,
            DEFAULT_MAX_ATTEMPTS,
        )
        .expect("allocate with constant timestamp");
        assert!(dir.path().join("root").is_dir());
        assert!(
            seen.insert(dir.path().to_path_buf()),
            "duplicate path allocated: {}",
            dir.path().display()
        );
        dirs.push(dir);
    }

    let paths: Vec<PathBuf> = dirs.iter().map(|d| d.path().to_path_buf()).collect();
    drop(dirs);
    for path in paths {
        assert!(!path.exists(), "owned dir still exists: {}", path.display());
    }
}

#[test]
fn run_directory_parallel_threads_allocate_unique_isolated_paths() {
    let parent = RunDirectory::new();
    let base = parent.path().to_path_buf();
    let thread_count = 32usize;
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(thread_count));

    let handles: Vec<_> = (0..thread_count)
        .map(|_| {
            let base = base.clone();
            let barrier = std::sync::Arc::clone(&barrier);
            std::thread::spawn(move || {
                barrier.wait();
                let dir = RunDirectory::create_in(base, || 42, DEFAULT_MAX_ATTEMPTS)
                    .expect("parallel allocation must succeed");
                assert!(dir.path().join("root").is_dir());
                let path = dir.path().to_path_buf();
                drop(dir);
                path
            })
        })
        .collect();

    let mut unique = std::collections::HashSet::new();
    for handle in handles {
        let path = handle.join().expect("worker thread panicked");
        assert!(
            unique.insert(path.clone()),
            "parallel collision produced duplicate path: {}",
            path.display()
        );
        assert!(
            !path.exists(),
            "parallel owned directory was not cleaned up: {}",
            path.display()
        );
    }
    assert_eq!(unique.len(), thread_count);
}

#[test]
fn run_directory_bounded_retry_exhaustion_returns_already_exists() {
    let parent = RunDirectory::new();
    for attempt in 0..4 {
        let slot = parent.path().join(format!("exhaust-{attempt}"));
        std::fs::create_dir(&slot).expect("create colliding dir");
        std::fs::write(slot.join("marker.txt"), format!("m{attempt}")).expect("write marker");
    }

    let mut attempts = 0usize;
    let err = RunDirectory::create_in_with_name(
        parent.path().to_path_buf(),
        |attempt| {
            attempts += 1;
            format!("exhaust-{attempt}")
        },
        4,
    )
    .err()
    .expect("exhausted retries must fail");

    assert_eq!(attempts, 4);
    assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
    for attempt in 0..4 {
        let marker = parent
            .path()
            .join(format!("exhaust-{attempt}"))
            .join("marker.txt");
        assert_eq!(
            std::fs::read_to_string(&marker).expect("existing dir untouched"),
            format!("m{attempt}")
        );
    }
}

#[test]
fn run_directory_propagates_non_collision_error_without_retrying() {
    let parent = RunDirectory::new();
    let missing_base = parent.path().join("nonexistent-parent");
    let mut attempts = 0usize;
    let err = RunDirectory::create_in_with_name(
        missing_base,
        |attempt| {
            attempts += 1;
            format!("candidate-{attempt}")
        },
        8,
    )
    .err()
    .expect("missing parent must fail immediately");

    assert_eq!(attempts, 1, "non-collision errors must not be retried");
    assert_eq!(err.kind(), io::ErrorKind::NotFound);
}

#[test]
fn run_directory_drop_respects_ownership_flag_and_preserves_preexisting() {
    let parent = RunDirectory::new();
    let preexisting = parent.path().join("preexisting");
    std::fs::create_dir(&preexisting).expect("create preexisting dir");
    std::fs::write(preexisting.join("keep.txt"), b"intact").expect("write sentinel");

    {
        let unowned = RunDirectory {
            path: preexisting.clone(),
            base: parent.path().to_path_buf(),
            owned: false,
        };
        assert_eq!(unowned.path(), preexisting.as_path());
    }

    assert!(
        preexisting.is_dir(),
        "unowned directory must never be removed on drop"
    );
    assert_eq!(
        std::fs::read(preexisting.join("keep.txt")).expect("sentinel intact"),
        b"intact"
    );
}
