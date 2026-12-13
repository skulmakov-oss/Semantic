//! SEP-W5R / GAP-09: residual metaprogramming capabilities.
//!
//! R9.4 text and aggregate consts are staged: evaluated once in the VM at
//! compile time (no host, no observable effect, quota-bounded) and replaced by
//! a literal. R9.5 consts may appear in contract clauses.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/w5r_meta")
}

fn smc(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_smc"))
        .current_dir(fixtures())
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

fn compile_error(file: &str) -> String {
    let o = smc(&["run", file]);
    assert!(!o.status.success(), "{file} compiled: {}", text(&o));
    text(&o)
}

#[test]
fn text_and_aggregate_consts_are_evaluated_at_compile_time() {
    let o = smc(&["run", "consts_ok.sm"]);
    assert!(o.status.success(), "{}", text(&o));
    assert!(text(&o).contains("hello"));
    // The artifact holds the value, not the computation.
    let out = std::env::temp_dir().join(format!("w5r_meta_{}.smc", std::process::id()));
    let o = smc(&["compile", "consts_ok.sm", "-o", out.to_str().unwrap()]);
    assert!(o.status.success(), "{}", text(&o));
    let d = text(&smc(&["disasm", out.to_str().unwrap()]));
    let body = d.split("fn const#GREETING").nth(1).unwrap();
    let body = body.split("fn ").next().unwrap();
    assert!(body.contains("LOAD_TEXT r0, \"hello\""), "{body}");
    assert!(!body.contains("CALL"), "{body}");
    // Deterministic: the same bytes every time.
    let first = std::fs::read(&out).unwrap();
    let o = smc(&["compile", "consts_ok.sm", "-o", out.to_str().unwrap()]);
    assert!(o.status.success());
    assert_eq!(std::fs::read(&out).unwrap(), first);
}

#[test]
fn const_evaluation_is_pure_total_and_bounded() {
    assert!(compile_error("const_print.sm").contains("observable effect (print)"));
    assert!(compile_error("const_trap.sm").contains("evaluation traps: DivisionByZero"));
    let e = compile_error("const_loop.sm");
    assert!(e.contains("QuotaExceeded") && e.contains("Steps"), "{e}");
    assert!(compile_error("const_forward.sm").contains("unbound name 'FIRST'"));
    assert!(compile_error("const_self.sm").contains("unbound name 'SELF'"));
}

#[test]
fn consts_in_contract_clauses_and_lexical_shadowing() {
    // consts_ok.sm uses LIMIT and ORIGIN.x in requires/ensures.
    let o = smc(&["run", "consts_ok.sm"]);
    assert!(o.status.success(), "{}", text(&o));
    // A parameter shadows a const of the same name (staged and literal paths).
    let o = smc(&["run", "const_shadow.sm"]);
    assert!(o.status.success(), "{}", text(&o));
    assert!(text(&o).starts_with("param\nglobal"), "{}", text(&o));
    let o = smc(&["run", "scalar_shadow.sm"]);
    assert!(
        o.status.success(),
        "S7 bound the const over the parameter: {}",
        text(&o)
    );
}
