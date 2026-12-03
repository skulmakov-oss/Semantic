//! SPQ-1H H5 (WP-P3-01A): Documentation reconciliation guard for
//! `docs/spec/index.md` and `stdlib/foundation_collections/ACCEPTED_API.md`.

use std::path::Path;

#[test]
fn docs_spec_index_lists_existing_specs_and_no_stale_shf_deferrals() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let index_path = root.join("docs/spec/index.md");
    let content = std::fs::read_to_string(&index_path).expect("read docs/spec/index.md");

    for required in [
        "compiler_text_v0.md",
        "compiler_u32_v0.md",
        "compiler_bytes_v0.md",
        "compiler_endian_v0.md",
        "compiler_map_observation_v0.md",
        "compiler_structural_map_keys_v0.md",
        "controlled_application_boundary_v0.md",
        "cli.md",
        "quad_logic_frame_v1.md",
        "evr0_proof_section_v0.md",
    ] {
        assert!(
            content.contains(required),
            "docs/spec/index.md must list {required}"
        );
        assert!(
            root.join("docs/spec").join(required).is_file(),
            "docs/spec/{required} must exist on disk"
        );
    }

    assert!(
        !content.contains("SHF-1C lexer-probe\n  qualification on its PR branch")
            && !content.contains("SHF-1C lexer-probe qualification on its PR branch"),
        "docs/spec/index.md still has stale SHF-1C PR-branch status"
    );
    assert!(
        !content.contains("SHF-2B endian helpers and SHF-2C binary filesystem remain deferred"),
        "docs/spec/index.md still marks landed SHF-2B as deferred"
    );
}

#[test]
fn foundation_accepted_api_matches_real_src_layout_and_has_no_stale_lib_paths() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let pkg_dir = root.join("stdlib/foundation_collections");
    let accepted =
        std::fs::read_to_string(pkg_dir.join("ACCEPTED_API.md")).expect("read ACCEPTED_API.md");

    assert!(
        !accepted.contains("`lib/foundation_") && !accepted.contains(" lib/foundation_"),
        "ACCEPTED_API.md must not reference stale lib/foundation_* paths"
    );
    assert!(
        !accepted.contains("Import \"../lib/"),
        "ACCEPTED_API.md must not show stale ../lib/ import path"
    );

    for module in [
        "src/foundation_generic.sm",
        "src/foundation_sets.sm",
        "src/foundation_text.sm",
        "src/foundation_identity.sm",
        "src/p2_seq_replace.sm",
        "src/p2_map_adapters.sm",
        "src/foundation_text_maps.sm",
        "src/foundation_planes.sm",
        "src/foundation_graph.sm",
        "src/foundation_observe.sm",
        "src/main.sm",
    ] {
        assert!(
            accepted.contains(module),
            "ACCEPTED_API.md must document {module}"
        );
        assert!(
            pkg_dir.join(module).is_file(),
            "stdlib/foundation_collections/{module} must exist on disk"
        );
    }
}
