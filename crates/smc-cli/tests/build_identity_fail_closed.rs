//! Exercises `build.rs`'s own identity-construction logic directly. A build
//! script is a separate compilation unit that `cargo test` never runs, so
//! this file pulls its source in verbatim via `#[path]` (no duplication) and
//! calls its `pub(crate)` helpers with synthetic inputs - proving the
//! fail-closed properties required by the PR #1616 compiler-identity repair:
//! same input -> same identity, checkout-path independence, no silent
//! omission on I/O failure, and no lossy/absolute-path fallback on the
//! identity's path labels.

#[path = "../build.rs"]
#[allow(dead_code)]
mod build_script;

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

fn mk_temp_dir(prefix: &str) -> PathBuf {
    let base = std::env::temp_dir().join(format!(
        "{}_{}_{}",
        prefix,
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));
    fs::create_dir_all(&base).expect("mkdir");
    base
}

// --- 8.1-equivalent: same lossless identity for identical input ---

#[test]
fn hash_file_is_deterministic_for_identical_content_and_path() {
    let dir = mk_temp_dir("build_identity_same");
    fs::write(dir.join("a.rs"), b"fn main() {}").expect("write");

    let mut h1 = 0u64;
    build_script::hash_file(&dir, &dir.join("a.rs"), &mut h1).expect("hash 1");
    let mut h2 = 0u64;
    build_script::hash_file(&dir, &dir.join("a.rs"), &mut h2).expect("hash 2");

    assert_eq!(h1, h2, "identical path + content must hash identically");
}

#[test]
fn hash_file_changes_when_content_changes() {
    let dir = mk_temp_dir("build_identity_content_change");
    fs::write(dir.join("a.rs"), b"fn main() {}").expect("write");
    let mut h1 = 0u64;
    build_script::hash_file(&dir, &dir.join("a.rs"), &mut h1).expect("hash 1");

    fs::write(dir.join("a.rs"), b"fn main() { loop {} }").expect("rewrite");
    let mut h2 = 0u64;
    build_script::hash_file(&dir, &dir.join("a.rs"), &mut h2).expect("hash 2");

    assert_ne!(h1, h2, "changed content must change the identity");
}

#[test]
fn mix_labeled_disambiguates_boundary_shifts_between_label_and_content() {
    // Before length-prefixing, mix_labeled just concatenated label bytes
    // then content bytes with no separator, so label "ab" + content "cd"
    // hashed identically to label "abc" + content "d" - both reduce to
    // fnv1a64(b"abcd"). That's a real collision between two different
    // (path, file-content) pairs, reported by review as reachable via a
    // file whose content happens to start with more path-like bytes.
    let mut h_split_early = 0u64;
    build_script::mix_labeled(&mut h_split_early, "ab", b"cd");
    let mut h_split_late = 0u64;
    build_script::mix_labeled(&mut h_split_late, "abc", b"d");

    assert_ne!(
        h_split_early, h_split_late,
        "a label/content boundary shift must not produce the same hash"
    );
}

// --- checkout-path independence ---

#[test]
fn hash_dir_is_independent_of_the_absolute_checkout_directory() {
    let root_a = mk_temp_dir("build_identity_root_a");
    let root_b = mk_temp_dir("build_identity_root_b");
    for root in [&root_a, &root_b] {
        fs::create_dir_all(root.join("crate_x/src/nested")).expect("mkdir");
        fs::write(root.join("crate_x/src/lib.rs"), b"pub fn f() {}").expect("write");
        fs::write(root.join("crate_x/src/nested/m.rs"), b"pub fn g() {}").expect("write");
    }

    let mut h_a = 0u64;
    build_script::hash_dir(&root_a, &root_a.join("crate_x/src"), &mut h_a).expect("hash a");
    let mut h_b = 0u64;
    build_script::hash_dir(&root_b, &root_b.join("crate_x/src"), &mut h_b).expect("hash b");

    assert_eq!(
        h_a, h_b,
        "identical relative source tree under two different absolute roots must hash identically"
    );
}

// --- path identity policy: root escape, UTF-8, backslash folding ---

#[test]
fn repository_relative_identity_path_rejects_a_path_outside_its_root() {
    let root = mk_temp_dir("build_identity_root_escape");
    let outside = mk_temp_dir("build_identity_outside");
    let file = outside.join("x.rs");
    fs::write(&file, b"x").expect("write");

    let result = build_script::repository_relative_identity_path(&root, &file);
    assert!(
        result.is_err(),
        "a path outside the identity root must fail closed, not fall back to the absolute path"
    );
}

#[test]
#[cfg(unix)]
fn repository_relative_identity_path_folds_backslash_only_on_windows() {
    use std::path::Path;

    let root = Path::new("/repo");
    let real_subdir = Path::new("/repo/a/b.rs");
    let literal_backslash_name = Path::new("/repo/a\\b.rs");

    let via_subdir =
        build_script::repository_relative_identity_path(root, real_subdir).expect("subdir path");
    let via_literal_backslash =
        build_script::repository_relative_identity_path(root, literal_backslash_name)
            .expect("literal-backslash path");

    assert_eq!(via_subdir, "a/b.rs");
    assert_eq!(
        via_literal_backslash, "a\\b.rs",
        "on Unix a literal backslash in a filename is an ordinary byte, not a separator"
    );
    assert_ne!(
        via_subdir, via_literal_backslash,
        "a real subdirectory and a single file with a literal backslash in its name must not collide"
    );
}

#[test]
#[cfg(unix)]
fn repository_relative_identity_path_rejects_non_utf8_paths() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    let root = Path::new("/repo");
    let non_utf8 =
        Path::new("/repo").join(OsStr::from_bytes(&[0x66, 0xFF, 0xFE, 0x2E, 0x72, 0x73]));

    let result = build_script::repository_relative_identity_path(root, &non_utf8);
    assert!(
        result.is_err(),
        "a non-UTF-8 identity path must fail closed, not fall back to a lossy rendering"
    );
}

// --- I/O failure -> build failure, never silent omission ---

#[test]
fn hash_file_fails_closed_when_the_selected_file_is_unreadable() {
    let dir = mk_temp_dir("build_identity_missing_file");
    let missing = dir.join("does_not_exist.rs");

    let mut hash = 0u64;
    let result = build_script::hash_file(&dir, &missing, &mut hash);
    assert!(
        result.is_err(),
        "an unreadable selected identity file must fail the build, not hash nothing"
    );
}

#[test]
fn hash_dir_fails_closed_when_the_expected_source_directory_is_missing() {
    let dir = mk_temp_dir("build_identity_missing_src");
    let missing_src = dir.join("src");

    let mut hash = 0u64;
    let result = build_script::hash_dir(&dir, &missing_src, &mut hash);
    assert!(
        result.is_err(),
        "an unreadable expected source directory must fail the build, not contribute nothing"
    );
}

#[test]
fn read_lock_file_fails_closed_when_cargo_lock_is_missing() {
    let dir = mk_temp_dir("build_identity_missing_lock");
    let missing_lock = dir.join("Cargo.lock");

    let result = build_script::read_lock_file(&missing_lock);
    assert!(
        result.is_err(),
        "a missing/unreadable Cargo.lock must fail the build, not be treated as an empty graph"
    );
}

// --- Cargo.lock parsing and dependency-closure completeness ---

#[test]
fn parse_cargo_lock_handles_trailing_commas_on_every_dependency_entry() {
    let text = r#"
# This file is automatically @generated by Cargo.
version = 4

[[package]]
name = "smc-cli"
version = "0.1.0"
dependencies = [
 "sm-ir",
 "serde",
]

[[package]]
name = "sm-ir"
version = "0.1.0"
dependencies = [
 "sm-format",
]

[[package]]
name = "sm-format"
version = "0.1.0"

[[package]]
name = "serde"
version = "1.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
"#;

    let graph = build_script::parse_cargo_lock(text).expect("parse");
    assert_eq!(graph.len(), 4);
    assert!(graph["smc-cli"].is_local);
    assert!(graph["sm-ir"].is_local);
    assert!(graph["sm-format"].is_local);
    assert!(!graph["serde"].is_local);
    assert_eq!(graph["smc-cli"].dependencies, vec!["sm-ir", "serde"]);
}

#[test]
fn parse_cargo_lock_rejects_a_package_block_with_no_name() {
    let text = "[[package]]\nversion = \"0.1.0\"\n";
    let result = build_script::parse_cargo_lock(text);
    assert!(
        result.is_err(),
        "a [[package]] block with no name = ... line must fail closed, not be silently skipped"
    );
}

fn local(deps: &[&str]) -> build_script::LockPackage {
    build_script::LockPackage {
        is_local: true,
        dependencies: deps.iter().map(|s| s.to_string()).collect(),
    }
}

fn external() -> build_script::LockPackage {
    build_script::LockPackage {
        is_local: false,
        dependencies: Vec::new(),
    }
}

#[test]
fn discover_local_dependency_closure_includes_every_reachable_local_crate() {
    let mut graph: BTreeMap<String, build_script::LockPackage> = BTreeMap::new();
    graph.insert("smc-cli".to_string(), local(&["sm-ir", "serde"]));
    graph.insert("sm-ir".to_string(), local(&["sm-format"]));
    graph.insert("sm-format".to_string(), local(&[]));
    graph.insert("serde".to_string(), external());

    let closure = build_script::discover_local_dependency_closure(&graph, "smc-cli")
        .expect("closure discovery");

    // A newly introduced local compiler crate (sm-format, reachable only
    // transitively through sm-ir) must not be silently excluded.
    assert!(closure.contains("smc-cli"));
    assert!(closure.contains("sm-ir"));
    assert!(closure.contains("sm-format"));
    assert!(
        !closure.contains("serde"),
        "external dependencies are not part of the per-crate source closure"
    );
}

#[test]
fn discover_local_dependency_closure_fails_closed_on_a_dangling_dependency_reference() {
    let mut graph: BTreeMap<String, build_script::LockPackage> = BTreeMap::new();
    graph.insert("smc-cli".to_string(), local(&["sm-ghost"]));
    // "sm-ghost" is referenced but has no [[package]] entry of its own.

    let result = build_script::discover_local_dependency_closure(&graph, "smc-cli");
    assert!(
        result.is_err(),
        "a dependency name with no matching package entry must fail the build, not be treated as absent"
    );
}

#[test]
fn discover_local_dependency_closure_fails_closed_when_entry_crate_is_missing() {
    let graph: BTreeMap<String, build_script::LockPackage> = BTreeMap::new();
    let result = build_script::discover_local_dependency_closure(&graph, "smc-cli");
    assert!(result.is_err());
}

// --- PE-01: the workspace-root package (the shipped `smc` binary) is part of
// the source identity; scopes stay separate (C14 provenance checkpoint) ---

/// A miniature workspace: root package `semantic_language` (owning
/// `src/bin/smc.rs`) depending on local `smc-cli`, plus an external crate.
fn fixture_workspace(prefix: &str) -> PathBuf {
    let ws = mk_temp_dir(prefix);
    fs::create_dir_all(ws.join("src/bin")).expect("mkdir");
    fs::create_dir_all(ws.join("crates/smc-cli/src")).expect("mkdir");
    fs::create_dir_all(ws.join("tests")).expect("mkdir");
    fs::write(
        ws.join("Cargo.toml"),
        b"[package]\nname = \"semantic_language\"\n",
    )
    .expect("w");
    fs::write(ws.join("src/lib.rs"), b"pub fn lib() {}").expect("w");
    fs::write(ws.join("src/bin/smc.rs"), b"fn main() { /* 7hell */ }").expect("w");
    fs::write(ws.join("tests/it.rs"), b"#[test] fn t() {}").expect("w");
    fs::write(
        ws.join("crates/smc-cli/Cargo.toml"),
        b"[package]\nname = \"smc-cli\"\n",
    )
    .expect("w");
    fs::write(ws.join("crates/smc-cli/src/lib.rs"), b"pub fn cli() {}").expect("w");
    fs::write(
        ws.join("Cargo.lock"),
        b"version = 4\n\n[[package]]\nname = \"semantic_language\"\nversion = \"0.1.0\"\ndependencies = [\n \"serde\",\n \"smc-cli\",\n]\n\n[[package]]\nname = \"smc-cli\"\nversion = \"0.1.0\"\n\n[[package]]\nname = \"serde\"\nversion = \"1.0.0\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\n",
    )
    .expect("w");
    ws
}

fn fixture_identity(ws: &std::path::Path) -> u64 {
    build_script::source_identity(
        ws,
        &ws.join("crates"),
        build_script::IDENTITY_ENTRY_PACKAGES,
    )
    .expect("source identity")
}

#[test]
fn pe01_root_package_binary_source_changes_the_identity() {
    let ws = fixture_workspace("pe01_root_bin");
    let before = fixture_identity(&ws);
    assert_eq!(before, fixture_identity(&ws), "same inputs, same identity");
    fs::write(
        ws.join("src/bin/smc.rs"),
        b"fn main() { /* 7hell changed */ }",
    )
    .expect("w");
    assert_ne!(
        before,
        fixture_identity(&ws),
        "src/bin/smc.rs is identity input"
    );
}

#[test]
fn pe01_root_manifest_and_new_root_source_change_the_identity() {
    let ws = fixture_workspace("pe01_root_manifest");
    let before = fixture_identity(&ws);
    fs::write(
        ws.join("Cargo.toml"),
        b"[package]\nname = \"semantic_language\"\n[features]\nx = []\n",
    )
    .expect("w");
    let after_manifest = fixture_identity(&ws);
    assert_ne!(before, after_manifest, "root Cargo.toml is identity input");
    fs::write(ws.join("src/bin/extra.rs"), b"fn main() {}").expect("w");
    assert_ne!(
        after_manifest,
        fixture_identity(&ws),
        "an added root bin is identity input"
    );
}

#[test]
fn pe01_out_of_scope_inputs_do_not_change_source_identity() {
    let ws = fixture_workspace("pe01_scope");
    let before = fixture_identity(&ws);
    // Integration tests, non-.rs files and external-dependency resolution
    // (Cargo.lock versions) are not source identity.
    fs::write(ws.join("tests/it.rs"), b"#[test] fn t2() {}").expect("w");
    fs::write(ws.join("src/notes.md"), b"doc").expect("w");
    let lock = fs::read_to_string(ws.join("Cargo.lock")).expect("lock");
    fs::write(ws.join("Cargo.lock"), lock.replace("1.0.0", "1.0.1")).expect("w");
    assert_eq!(before, fixture_identity(&ws));
}

#[test]
fn pe01_identity_is_checkout_path_independent_and_label_domain_separated() {
    let a = fixture_workspace("pe01_path_a");
    let b = fixture_workspace("pe01_path_b");
    assert_eq!(fixture_identity(&a), fixture_identity(&b));
    // Root-package labels cannot alias crates/ labels.
    let mut root_label = 0u64;
    build_script::hash_file_labeled(
        (&a, build_script::ROOT_PACKAGE_LABEL),
        &a.join("src/lib.rs"),
        &mut root_label,
    )
    .expect("root label");
    let mut crate_label = 0u64;
    build_script::hash_file(&a, &a.join("src/lib.rs"), &mut crate_label).expect("crate label");
    assert_ne!(root_label, crate_label);
}

#[test]
fn pe01_missing_root_package_source_fails_closed() {
    let ws = fixture_workspace("pe01_missing");
    fs::remove_dir_all(ws.join("src")).expect("rm");
    assert!(build_script::source_identity(
        &ws,
        &ws.join("crates"),
        build_script::IDENTITY_ENTRY_PACKAGES
    )
    .is_err());
}

// --- PE-03: one git tree, one source identity, whatever the checkout EOL ---

fn crlf(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for &b in bytes {
        if b == b'\n' {
            out.push(b'\r');
        }
        out.push(b);
    }
    out
}

/// Rewrites every .rs file and every Cargo.toml in the fixture with CRLF line
/// endings, as a native Windows \`* text=auto\` checkout does.
fn convert_checkout_to_crlf(dir: &std::path::Path) {
    for entry in fs::read_dir(dir).expect("read_dir") {
        let path = entry.expect("entry").path();
        if path.is_dir() {
            convert_checkout_to_crlf(&path);
        } else if path.extension().is_some_and(|e| e == "rs" || e == "toml") {
            let bytes = fs::read(&path).expect("read");
            fs::write(&path, crlf(&bytes)).expect("write");
        }
    }
}

#[test]
fn pe03_lf_and_crlf_checkouts_of_one_tree_share_the_source_identity() {
    let lf = fixture_workspace("pe03_lf");
    let crlf_ws = fixture_workspace("pe03_crlf");
    fs::write(
        lf.join("crates/smc-cli/src/lib.rs"),
        b"pub fn cli() {\n    let s = r\"a\nb\";\n}\n",
    )
    .expect("w");
    fs::write(
        crlf_ws.join("crates/smc-cli/src/lib.rs"),
        b"pub fn cli() {\n    let s = r\"a\nb\";\n}\n",
    )
    .expect("w");
    convert_checkout_to_crlf(&crlf_ws);
    assert_ne!(
        fs::read(lf.join("crates/smc-cli/src/lib.rs")).expect("r"),
        fs::read(crlf_ws.join("crates/smc-cli/src/lib.rs")).expect("r"),
        "fixture must really differ in raw bytes"
    );
    assert_eq!(fixture_identity(&lf), fixture_identity(&crlf_ws));
}

#[test]
fn pe03_meaningful_byte_changes_still_change_the_identity() {
    let path = std::path::Path::new("x.rs");
    let id = |b: &[u8]| build_script::identity_content(path, b.to_vec());
    // CR LF folds to LF exactly as rustc does; nothing else is folded.
    assert_eq!(id(b"a\r\nb"), id(b"a\nb"));
    assert_ne!(id(b"a\rb"), id(b"a\nb"), "a lone CR is a real byte");
    assert_ne!(id(b"a\r\r\nb"), id(b"a\nb"));
    assert_ne!(id(b"a\nb"), id(b"a\n\nb"));
    assert_ne!(id(b"a \nb"), id(b"a\nb"));
    // Non-Rust, non-manifest inputs are never normalized.
    let other = std::path::Path::new("x.md");
    assert_eq!(
        build_script::identity_content(other, b"a\r\nb".to_vec()),
        b"a\r\nb".to_vec()
    );
    // End to end: a content change in a CRLF checkout changes the identity.
    let ws = fixture_workspace("pe03_change");
    convert_checkout_to_crlf(&ws);
    let before = fixture_identity(&ws);
    fs::write(
        ws.join("src/bin/smc.rs"),
        b"fn main() { /* changed */ }\r\n",
    )
    .expect("w");
    assert_ne!(before, fixture_identity(&ws));
}

#[test]
fn pe03_manifest_with_multiline_strings_is_hashed_raw() {
    let manifest = std::path::Path::new("Cargo.toml");
    let text = b"[package]\nname = \"x\"\ndescription = \"\"\"\nline\n\"\"\"\n";
    assert_ne!(
        build_script::identity_content(manifest, text.to_vec()),
        build_script::identity_content(manifest, crlf(text)),
        "CRLF inside a TOML multi-line string may be content: never folded"
    );
    let plain = b"[package]\nname = \"x\"\n";
    assert_eq!(
        build_script::identity_content(manifest, plain.to_vec()),
        build_script::identity_content(manifest, crlf(plain))
    );
}

#[test]
fn pe03_lf_checkout_identity_is_unchanged_by_the_normalization() {
    // For LF input the folded content is the raw content, so the hashes of
    // existing LF (git-blob) checkouts do not move.
    let ws = fixture_workspace("pe03_unchanged");
    let mut raw = 0xcbf2_9ce4_8422_2325u64;
    for (label, rel) in [
        ("<workspace-root>/Cargo.toml", "Cargo.toml"),
        ("<workspace-root>/src/bin/smc.rs", "src/bin/smc.rs"),
        ("<workspace-root>/src/lib.rs", "src/lib.rs"),
        ("smc-cli/Cargo.toml", "crates/smc-cli/Cargo.toml"),
        ("smc-cli/src/lib.rs", "crates/smc-cli/src/lib.rs"),
    ] {
        build_script::mix_labeled(&mut raw, label, &fs::read(ws.join(rel)).expect("r"));
    }
    assert_eq!(fixture_identity(&ws), raw);
}
