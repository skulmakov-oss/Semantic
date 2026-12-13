//! SEP-W2 (OWNER language expansion GO 2026-12-13): native Map removal and
//! structural Map/Bytes equality, SemCode rev30 (`SEMCOD29`).
//!
//! - `map_remove` on scalar and nominal-record keys, persistence of the source
//!   value, a missing key, and a user function that shadows the builtin;
//! - `==` / `!=` on Bytes and Map (nested maps included) at O0 and O1;
//! - negatives: malformed key/arity/receiver, Bytes inside a record;
//! - versioning: a rev30 artifact relabelled as rev28 fails verification
//!   with a capability violation instead of executing.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

static DIR_COUNTER: AtomicUsize = AtomicUsize::new(0);

fn mk_temp_dir(prefix: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "sm-w2-collections-{}-{}-{}",
        prefix,
        std::process::id(),
        DIR_COUNTER.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("root")).expect("mkdir");
    dir
}

fn smc(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_smc"))
        .current_dir(dir)
        .args(args)
        .output()
        .expect("run smc")
}

fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
    .replace("\r\n", "\n")
}

fn stage(dir: &Path, module: &str) {
    let src = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("stdlib/foundation_collections/src")
        .join(module);
    std::fs::copy(src, dir.join(module)).expect("stage module");
}

/// check -> compile -> verify -> run at O0 and O1; returns the O0 artifact.
fn runs(dir: &Path) -> Vec<u8> {
    let check = smc(dir, &["check", "main.sm"]);
    assert!(check.status.success(), "check: {}", text(&check));
    for opt in ["O0", "O1"] {
        let artifact = format!("out_{opt}.smc");
        let compile = smc(
            dir,
            &["compile", "main.sm", "-o", &artifact, "--opt-level", opt],
        );
        assert!(
            compile.status.success(),
            "{opt} compile: {}",
            text(&compile)
        );
        let verify = smc(dir, &["verify", &artifact]);
        assert!(verify.status.success(), "{opt} verify: {}", text(&verify));
        let run = smc(dir, &["run-smc", &artifact]);
        assert!(run.status.success(), "{opt} run: {}", text(&run));
    }
    std::fs::read(dir.join("out_O0.smc")).expect("artifact")
}

fn rejects(name: &str, src: &str, fragment: &str) {
    let dir = mk_temp_dir(name);
    std::fs::write(dir.join("main.sm"), src).expect("write");
    for cmd in [
        vec!["check", "main.sm"],
        vec!["compile", "main.sm", "-o", "bad.smc"],
    ] {
        let out = smc(&dir, &cmd);
        assert!(!out.status.success(), "{name} {}: must reject", cmd[0]);
        assert!(
            text(&out).contains(fragment),
            "{name} {}: {}",
            cmd[0],
            text(&out)
        );
    }
    assert!(!dir.join("bad.smc").exists(), "{name}");
}

fn program(dir: &Path, src: &str) {
    std::fs::write(dir.join("main.sm"), src).expect("write");
}

const POSITIVE: &str = r#"record P { x: i32, y: i32 }

fn map_of_maps(v: i32) -> Map(text, Map(i32, text)) {
    let inner: Map(i32, text) = map_empty();
    let outer: Map(text, Map(i32, text)) = map_empty();
    return map_set(outer, "k", map_set(inner, v, "v"));
}

fn main() {
    let empty: Map(i32, text) = map_empty();
    let m1 = map_set(map_set(map_set(empty, 1, "a"), 2, "b"), 3, "c");
    let m2 = map_remove(m1, 2);
    assert(map_len(m2) == 2);
    assert(map_len(m1) == 3);
    assert(!map_contains(m2, 2));
    assert(map_contains(m1, 2));
    assert(map_remove(m2, 99) == m2);
    assert(m1 != m2);
    assert(map_remove(map_remove(m2, 1), 3) == empty);
    assert(map_set(empty, 1, "a") != map_set(empty, 1, "b"));
    assert(map_set(m2, 2, "b") == m1);
    assert(map_of_maps(1) == map_of_maps(1));
    assert(map_of_maps(1) != map_of_maps(2));
    let pe: Map(P, i32) = map_empty();
    let pm = map_set(map_set(pe, P { x: 1, y: 2 }, 10), P { x: 3, y: 4 }, 20);
    let pm2 = map_remove(pm, P { x: 1, y: 2 });
    assert(map_len(pm2) == 1);
    assert(map_get(pm2, P { x: 3, y: 4 }, 0) == 20);
    assert(map_get(pm, P { x: 1, y: 2 }, 0) == 10);
    let b0 = bytes_empty();
    assert(b0 == bytes_empty());
    let b1 = bytes_extend(b0, write_u32_le(7u32));
    assert(b1 != b0);
    assert(b1 == write_u32_le(7u32));
    assert(b1 != write_u32_le(8u32));
    print("ok");
}
"#;

#[test]
fn map_remove_and_structural_equality_run_at_o0_and_o1() {
    let dir = mk_temp_dir("positive");
    program(&dir, POSITIVE);
    let artifact = runs(&dir);
    assert_eq!(&artifact[..8], b"SEMCOD29", "rev30 header is selected");
}

#[test]
fn programs_without_rev30_calls_keep_their_header() {
    let dir = mk_temp_dir("floor");
    program(
        &dir,
        "fn main() {\n    let m: Map(i32, i32) = map_empty();\n    assert(map_len(map_set(m, 1, 2)) == 1);\n    return;\n}\n",
    );
    let artifact = runs(&dir);
    assert_eq!(&artifact[..8], b"SEMCOD27");
}

#[test]
fn a_user_map_remove_function_shadows_the_builtin() {
    let dir = mk_temp_dir("shadow");
    program(
        &dir,
        "fn map_remove(m: Map(i32, i32), k: i32) -> Map(i32, i32) {\n    return map_set(m, k, 0);\n}\nfn main() {\n    let m: Map(i32, i32) = map_empty();\n    assert(map_get(map_remove(m, 5), 5, 9) == 0);\n    return;\n}\n",
    );
    let artifact = runs(&dir);
    assert_ne!(&artifact[..8], b"SEMCOD29");
}

#[test]
fn malformed_rev30_uses_stay_rejected() {
    rejects(
        "key",
        "fn main() {\n    let m: Map(i32, i32) = map_empty();\n    let n = map_remove(m, true);\n    return;\n}\n",
        "builtin 'map_remove' key type",
    );
    rejects(
        "arity",
        "fn main() {\n    let m: Map(i32, i32) = map_empty();\n    let n = map_remove(m);\n    return;\n}\n",
        "exactly two positional arguments",
    );
    rejects(
        "not_map",
        "fn main() {\n    let n = map_remove(1, 2);\n    return;\n}\n",
        "first argument must be Map",
    );
    rejects(
        "bytes_in_record",
        "record R { b: Bytes }\nfn main() {\n    let r = R { b: bytes_empty() };\n    assert(r == r);\n    return;\n}\n",
        "record equality is allowed only",
    );
    rejects(
        "bytes_vs_text",
        "fn main() {\n    assert(bytes_empty() == \"\");\n    return;\n}\n",
        "cannot compare",
    );
}

#[test]
fn a_rev30_artifact_relabelled_as_rev28_is_refused_by_the_verifier() {
    let dir = mk_temp_dir("downgrade");
    program(
        &dir,
        "fn main() {\n    let m: Map(i32, i32) = map_empty();\n    assert(map_len(map_remove(map_set(m, 1, 2), 1)) == 0);\n    return;\n}\n",
    );
    let mut artifact = runs(&dir);
    assert_eq!(&artifact[..8], b"SEMCOD29");
    artifact[..8].copy_from_slice(b"SEMCOD28");
    std::fs::write(dir.join("old.smc"), &artifact).expect("write");
    let verify = smc(&dir, &["verify", "old.smc"]);
    assert!(!verify.status.success(), "{}", text(&verify));
    assert!(
        text(&verify).contains("map_remove") && text(&verify).contains("capability"),
        "{}",
        text(&verify)
    );
    let run = smc(&dir, &["run-smc", "old.smc"]);
    assert!(!run.status.success(), "{}", text(&run));
}
