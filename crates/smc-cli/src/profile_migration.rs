//! SEP-W5T / G4-8: `smc migrate profile` — per-package migration to an M2
//! `[profile]` and its exact rollback, with the M3 default flip closed.
//!
//! The migration only writes the explicit, already-admitted M2 opt-in into
//! one package's `semantic.toml`; it never changes a default, an envelope or
//! an admission rule. Apply appends one canonical block; rollback removes it
//! only when it is still byte-identical, so the manifest (and with it every
//! artifact identity) returns to its exact previous bytes. Anything else
//! (a hand-edited table, an existing profile) is refused, never rewritten.

use std::fs;
use std::path::Path;

use crate::package_manifest::{parse_semantic_toml_manifest, SEMANTIC_TOML_FILE_NAME};

/// Why a default flip is refused. Each condition is an external gate this
/// tool cannot satisfy or record by itself.
pub(crate) const M3_GATE_CLOSED: &str = "M3 default flip is closed: defaults stay O0 + legacy-v1. Opening it needs (1) M1: the cost-model calibration reproduced on an independent second host and admitted by OWNER, (2) one release cycle after M2 with no output or trap regressions on the corpus and a published Step-delta table, and (3) explicit OWNER approval. Use 'smc migrate profile <root> --to <opt>+<cost-model> --apply' to opt one package in explicitly.";

const USAGE: &str = "usage: smc migrate profile <project-root> [--to <O0|O1>+<legacy-v1|calibrated-v2|calibrated-v3|calibrated-v4-effects>] [--apply | --rollback | --default]";

/// The block `--apply` appends. Rollback recognises exactly these bytes.
fn block(opt: &str, model: &str) -> String {
    format!("\n[profile]\nopt = \"{opt}\"\ncost_model = \"{model}\"\n")
}

fn parse_target(to: &str) -> Result<(&str, &str), String> {
    let (opt, model) = to
        .split_once('+')
        .ok_or_else(|| format!("invalid --to '{to}'; expected <O0|O1>+<cost-model>"))?;
    if !matches!(opt, "O0" | "O1") {
        return Err(format!("invalid opt level '{opt}'; expected O0 or O1"));
    }
    if sm_runtime_core::CostModel::parse(model).is_none() {
        return Err(format!(
            "unknown cost model '{model}'; expected legacy-v1, calibrated-v2, calibrated-v3 or calibrated-v4-effects"
        ));
    }
    Ok((opt, model))
}

/// The canonical block at the end of `source`, if any.
fn applied_block(source: &str) -> Option<String> {
    for opt in ["O0", "O1"] {
        for model in [
            "legacy-v1",
            "calibrated-v2",
            "calibrated-v3",
            "calibrated-v4-effects",
        ] {
            let b = block(opt, model);
            if source.ends_with(&b) {
                return Some(b);
            }
        }
    }
    None
}

fn write_checked(path: &Path, content: &str, want_profile: bool) -> Result<(), String> {
    let parsed = parse_semantic_toml_manifest(path, content)
        .map_err(|e| format!("refusing to write an invalid manifest: {e}"))?;
    if parsed.profile.is_some() != want_profile {
        return Err("internal: migrated manifest has an unexpected [profile] state".into());
    }
    let tmp = path.with_extension("toml.migrate-tmp");
    fs::write(&tmp, content).map_err(|e| format!("{}: {e}", tmp.display()))?;
    fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))
}

pub(crate) fn cmd_migrate_profile(args: &[String]) -> Result<(), String> {
    let (mut root, mut to, mut action) = (None, None, "preview");
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--to" => to = Some(it.next().ok_or(USAGE)?.as_str()),
            "--apply" | "--rollback" | "--default" if action == "preview" => action = a.as_str(),
            "--apply" | "--rollback" | "--default" => {
                return Err(format!(
                    "only one of --apply, --rollback, --default\n{USAGE}"
                ))
            }
            "--help" | "-h" => {
                println!("{USAGE}");
                return Ok(());
            }
            f if f.starts_with('-') => return Err(format!("unknown flag '{f}'\n{USAGE}")),
            p if root.is_none() => root = Some(p),
            p => return Err(format!("unexpected argument '{p}'\n{USAGE}")),
        }
    }
    if action == "--default" {
        return Err(M3_GATE_CLOSED.to_string());
    }
    let root = Path::new(root.ok_or(USAGE)?);
    let path = root.join(SEMANTIC_TOML_FILE_NAME);
    let source = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let current = parse_semantic_toml_manifest(&path, &source)
        .map_err(|e| format!("{}: {e}", path.display()))?
        .profile;
    match action {
        "--rollback" => {
            if current.is_none() {
                return Err("nothing to roll back: the package has no [profile] table".into());
            }
            let b = applied_block(&source).ok_or(
                "the [profile] table was not written by 'smc migrate profile --apply' (or was edited); remove it by hand to roll back",
            )?;
            write_checked(&path, &source[..source.len() - b.len()], false)?;
            println!("rolled back: removed [profile]; the package uses the defaults (O0 + legacy-v1) and its previous manifest bytes");
            Ok(())
        }
        _ => {
            let to = to.ok_or_else(|| format!("missing --to\n{USAGE}"))?;
            let (opt, model) = parse_target(to)?;
            let b = block(opt, model);
            let trusted = model != "legacy-v1";
            if action == "--apply" {
                if current.is_some() {
                    return Err(
                        "the package already has a [profile] table; roll it back first".into(),
                    );
                }
                write_checked(&path, &format!("{source}{b}"), true)?;
                println!("applied profile {opt}+{model}; roll back with 'smc migrate profile {} --rollback'", root.display());
            } else {
                println!(
                    "preview (no file is changed): append to {}:{b}",
                    path.display()
                );
            }
            if trusted {
                println!("note: {model} still runs only with --envelope trusted-compiler (M1 is not admitted)");
            }
            println!("{M3_GATE_CLOSED}");
            Ok(())
        }
    }
}
