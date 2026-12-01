//! Integration tests for the production `stdlib/foundation_collections` package (#2119).
//!
//! Verifies:
//! 1. Package manifest (`Semantic.package`, `semantic.toml`, `LICENSE`) and zero
//!    references to `tests/fixtures/` inside `stdlib/foundation_collections/`.
//! 2. Real external consumer package importing `foundation_collections::foundation_observe.sm`
//!    through `smc package inspect`, `smc check`, `smc compile` (`O0` and `O1`),
//!    standalone `smc verify`, and SHA-256-bound `smc run-smc` (`forward`, `reverse`, `limited`).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn smc_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_smc"))
}

fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "semantic_issue_2119_stdlib_pkg_{}_{}_{}",
        label,
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn collect_sm_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).expect("read_dir") {
        let path = entry.expect("entry").path();
        if path.is_dir() {
            collect_sm_files(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("sm") {
            out.push(path);
        }
    }
}

#[test]
fn production_stdlib_package_has_clean_manifests_and_zero_fixture_dependencies() {
    let pkg = repo_root().join("stdlib").join("foundation_collections");
    for required in [
        "Semantic.package",
        "semantic.toml",
        "LICENSE",
        "README.md",
        "ACCEPTED_API.md",
        "src/main.sm",
        "src/foundation_generic.sm",
        "src/foundation_sets.sm",
        "src/foundation_text.sm",
        "src/foundation_identity.sm",
        "src/foundation_planes.sm",
        "src/foundation_graph.sm",
        "src/foundation_observe.sm",
        "src/foundation_text_maps.sm",
        "src/p2_map_adapters.sm",
        "src/p2_seq_replace.sm",
    ] {
        assert!(pkg.join(required).is_file(), "missing {required}");
    }

    let mut sm_files = Vec::new();
    collect_sm_files(&pkg.join("src"), &mut sm_files);
    assert!(sm_files.len() >= 11);
    for file in sm_files {
        let src = fs::read_to_string(&file).expect("read .sm");
        assert!(
            !src.contains("tests/fixtures") && !src.contains("issue_2119_"),
            "{} must not depend on test fixtures",
            file.display()
        );
    }

    // Verify package inspect succeeds on the production package itself.
    let out = Command::new(smc_bin())
        .args(["package", "inspect"])
        .arg(&pkg)
        .output()
        .expect("smc package inspect");
    assert!(
        out.status.success(),
        "package inspect failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn external_consumer_compiles_verifies_and_executes_stdlib_package_o0_and_o1() {
    let root = temp_dir("consumer");
    let consumer = root.join("consumer");
    let src_dir = consumer.join("src");
    let vm_root = root.join("vm_root");
    fs::create_dir_all(&src_dir).expect("mkdir src");
    fs::create_dir_all(&vm_root).expect("mkdir vm_root");

    let stdlib_pkg = repo_root()
        .join("stdlib")
        .join("foundation_collections")
        .canonicalize()
        .expect("canonicalize stdlib pkg");
    let stdlib_rel = stdlib_pkg
        .to_string_lossy()
        .trim_start_matches(r"\\?\")
        .replace('\\', "/");

    // Create a local junction/copy or relative path? Semantic.package requires relative paths
    // for local dependencies, so place a symlink/copy? Even cleaner: copy stdlib/foundation_collections
    // into root/foundation_collections OR compute relative path from consumer to repo stdlib!
    // Copying into sibling dir mirrors the exact layout while staying inside temp_dir on any drive.
    let sibling_pkg = root.join("foundation_collections");
    copy_dir_all(
        &repo_root().join("stdlib").join("foundation_collections"),
        &sibling_pkg,
    );
    let _ = stdlib_rel;

    fs::write(
        consumer.join("Semantic.package"),
        "format 1\npackage foundation_consumer\nmanifest_dir .\nmodule_root src\ndep foundation foundation_collections ../foundation_collections\n",
    )
    .expect("write Semantic.package");
    fs::write(
        src_dir.join("main.sm"),
        r#"Import "foundation::foundation_observe.sm"

fn demo_graph() -> FoundationGraph {
    let a = KeyV1 { scope: "plant", subject: "line/1", predicate: "é", epoch: 0 };
    let b = KeyV1 { scope: "plant", subject: "line/1", predicate: "é", epoch: 0 };
    let c = KeyV1 { scope: "", subject: "line:2", predicate: "state", epoch: -1 };
    let d = KeyV1 { scope: "", subject: "isolated", predicate: "state", epoch: 0 };
    return FoundationGraph {
        nodes: [b, d, a, c],
        seeds: [
            FoundationSeed { key: a, state: S, origin: 7 },
            FoundationSeed { key: a, state: T, origin: 3 },
            FoundationSeed { key: b, state: F, origin: 11 },
        ],
        edges: [
            FoundationEdge { source: a, target: b, rule: 1 },
            FoundationEdge { source: b, target: c, rule: 2 },
        ],
    };
}

fn main() {
    let mode = args_read(0u32);
    let g = demo_graph();
    if mode == "reverse" {
        stdout_write(fl_graph_output(fl_graph_reverse(g), 16));
    } else if mode == "limited" {
        stdout_write(fl_graph_output(g, 1));
    } else {
        assert(mode == "forward");
        stdout_write(fl_graph_output(g, 16));
    }
}
"#,
    )
    .expect("write main.sm");

    let inspect = Command::new(smc_bin())
        .args(["package", "inspect"])
        .arg(&consumer)
        .output()
        .expect("package inspect");
    assert!(
        inspect.status.success(),
        "consumer package inspect failed: {}",
        String::from_utf8_lossy(&inspect.stderr)
    );

    let check = Command::new(smc_bin())
        .args(["check"])
        .arg(&consumer)
        .output()
        .expect("smc check");
    assert!(
        check.status.success(),
        "consumer check failed: {}",
        String::from_utf8_lossy(&check.stderr)
    );

    let expected_f1 = "F1 3 0:8:isolated5:state0=N:-:- 0:6:line:25:state-1=T:-,7:- 5:plant6:line/13:e\u{0301}0=S:-,7:-,3,7,11 5:plant6:line/12:\u{00e9}0=S:-,3,7:-,7 |scopes -,0:,5:plant |predicates 3:e\u{0301}=1 5:state=2 2:\u{00e9}=1 |states N=1 T=1 S=2";

    for opt in ["O0", "O1"] {
        let art = root.join(format!("consumer_{opt}.smc"));
        let compile = Command::new(smc_bin())
            .args(["compile"])
            .arg(&consumer)
            .args(["-o"])
            .arg(&art)
            .args(["--opt-level", opt])
            .output()
            .expect("smc compile");
        assert!(
            compile.status.success(),
            "compile {opt} failed: {}",
            String::from_utf8_lossy(&compile.stderr)
        );

        let verify = Command::new(smc_bin())
            .args(["verify"])
            .arg(&art)
            .output()
            .expect("smc verify");
        assert!(
            verify.status.success(),
            "verify {opt} failed: {}",
            String::from_utf8_lossy(&verify.stderr)
        );

        let hash_out = Command::new(smc_bin())
            .args(["artifact", "hash"])
            .arg(&art)
            .output()
            .expect("smc artifact hash");
        assert!(hash_out.status.success());
        let sha_token = String::from_utf8_lossy(&hash_out.stdout).trim().to_string();
        assert!(sha_token.starts_with("sha256:"));

        for (mode, expected) in [
            ("forward", expected_f1),
            ("reverse", expected_f1),
            ("limited", "F1 UNKNOWN"),
        ] {
            let run = Command::new(smc_bin())
                .args(["run-smc"])
                .arg(&art)
                .args([
                    "--expect-sha256",
                    &sha_token,
                    "--profile",
                    "cli-read-only",
                    "--root",
                ])
                .arg(&vm_root)
                .args(["--envelope", "trusted-compiler", "--", mode])
                .output()
                .expect("smc run-smc");
            assert!(
                run.status.success(),
                "run-smc {opt}/{mode} failed: {}",
                String::from_utf8_lossy(&run.stderr)
            );
            assert_eq!(
                String::from_utf8_lossy(&run.stdout),
                expected,
                "output mismatch on {opt}/{mode}"
            );
        }
    }

    let _ = fs::remove_dir_all(&root);
}

fn copy_dir_all(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).expect("mkdir dst");
    for entry in fs::read_dir(src).expect("read_dir") {
        let entry = entry.expect("entry");
        let ty = entry.file_type().expect("file_type");
        let dst_path = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_all(&entry.path(), &dst_path);
        } else {
            fs::copy(entry.path(), dst_path).expect("copy");
        }
    }
}
