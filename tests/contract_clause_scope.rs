//! A parameter named by `ensures` or an exit `invariant` is the parameter
//! itself, at its value on exit: a body local that shadows it, or that is
//! named `result`, never changes the clause. The run and both provers must
//! give every clause that one meaning.

use std::path::{Path, PathBuf};
use std::process::Command;

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("clause_scope_{name}_{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        Self(dir)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn smc(dir: &Path, args: &[&str]) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_smc"))
        .current_dir(dir)
        .args(args)
        .output()
        .expect("smc");
    let text = [out.stdout, out.stderr].concat();
    (
        out.status.success(),
        String::from_utf8_lossy(&text).trim().to_string(),
    )
}

/// The printed value, or `Err` with the message of the run-time trap.
fn run(dir: &Path, name: &str, src: &str) -> Result<String, String> {
    std::fs::write(dir.join("p.sm"), src).expect("write");
    let [o0, o1] = ["O0", "O1"].map(|level| {
        let (ok, text) = smc(
            dir,
            &["compile", "p.sm", "-o", "p.smc", "--opt-level", level],
        );
        assert!(ok, "{name} {level}: compile: {text}");
        let (ok, text) = smc(dir, &["verify", "p.smc"]);
        assert!(ok, "{name} {level}: verify: {text}");
        match smc(dir, &["run-smc", "p.smc"]) {
            (true, text) => Ok(text),
            (false, text) => Err(text),
        }
    });
    assert_eq!(o0, o1, "{name}: O0 and O1 differ");
    o0
}

/// Verdicts of the lines of `smc contracts` that contain `clause`.
fn verdicts(dir: &Path, calculus: &str, clause: &str) -> Vec<String> {
    let (ok, text) = smc(dir, &["contracts", "p.sm", "--calculus", calculus]);
    assert!(ok, "{calculus}: {text}");
    text.lines()
        .filter(|line| line.contains(clause))
        .map(|line| {
            ["proved", "refuted", "unknown"]
                .into_iter()
                .find(|verdict| line.contains(&format!(": {verdict} ")))
                .unwrap_or_else(|| panic!("no verdict: {line}"))
                .to_string()
        })
        .collect()
}

const TRAP: Result<&str, &str> = Err("assertion failed");

#[test]
fn the_run_and_both_provers_agree_on_every_clause() {
    let dir = Dir::new("agree");
    let ens = "requires(x >= 0 && x <= 1) ensures(result == x)";
    let inv = "requires(x >= 0 && x <= 1) invariant(x >= 0)";
    for (name, clause, body, expected) in [
        (
            "shadowed, violated",
            ens,
            "let x: i32 = 999; return 999;",
            TRAP,
        ),
        (
            "renamed, violated",
            ens,
            "let y: i32 = 999; return 999;",
            TRAP,
        ),
        (
            "shadowed, holds",
            ens,
            "let y: i32 = x; let x: i32 = 999; return y;",
            Ok("0"),
        ),
        (
            "shadowed in a block",
            ens,
            "if true { let x: i32 = 999; return 999; } return x;",
            TRAP,
        ),
        (
            "reassigned, violated",
            ens,
            "x = x + 10; return x - 10;",
            TRAP,
        ),
        ("reassigned, holds", ens, "x = 999; return 999;", Ok("999")),
        (
            "local named result",
            ens,
            "let result: i32 = x; guard x < 0 else return result; return 7;",
            Ok("0"),
        ),
        (
            "invariant, shadowed",
            inv,
            "let x: i32 = 0 - 1; return 5;",
            Ok("5"),
        ),
        ("invariant, reassigned", inv, "x = 0 - 1; return 5;", TRAP),
    ] {
        let src = format!(
            "fn f(x: i32) -> i32 {clause} {{ {body} }}\nfn main() {{ print(to_text(f(0))); return; }}\n"
        );
        let ran = run(&dir.0, name, &src);
        assert_eq!(ran.as_deref().map_err(String::as_str), expected, "{name}");
        let (scp1, scp2) = if clause == ens {
            ("-ensures", " ensures#0")
        } else {
            ("-invariant-exit", " invariant-exit#0")
        };
        let want = if expected.is_ok() {
            "proved"
        } else {
            "refuted"
        };
        // One finding for the call from `main`, one for `f` over its domain.
        assert_eq!(verdicts(&dir.0, "scp-1", scp1), [want; 2], "{name}: scp-1");
        // One finding per scope and `return`; an unreached `return` is proved.
        let found = verdicts(&dir.0, "scp-2", scp2);
        assert!(found.len() >= 2, "{name}: scp-2: {found:?}");
        assert!(!found.contains(&"unknown".to_string()), "{name}: scp-2");
        let refuted = found.contains(&"refuted".to_string());
        assert_eq!(refuted, expected.is_err(), "{name}: scp-2: {found:?}");
    }
}

/// Shapes outside the `scp-1` fragment.
#[test]
fn clauses_ignore_body_names_on_every_exit_path() {
    let dir = Dir::new("paths");
    let main = |call: &str| format!("fn main() {{ print(to_text({call})); return; }}\n");
    for (name, src, expected) in [
        (
            "match arm",
            "fn f(x: i32, o: Option(i32)) -> i32 ensures(result == x) { match o { Option::Some(x) => { return x; } Option::None => { return x; } } }\n".to_string()
                + &main("f(1, Option::Some(999))"),
            TRAP,
        ),
        (
            "let-else",
            "fn f(x: i32, q: (i32, quad)) -> i32 ensures(result == x) { let (x, T) = q else return x; return x; }\n".to_string()
                + &main("f(1, (999, T))"),
            TRAP,
        ),
        (
            "shadow of another type",
            "fn f(x: i32) -> i32 ensures(result == x) { let x: text = \"a\"; return 1; }\n".to_string()
                + &main("f(1)"),
            Ok("1"),
        ),
        (
            "result after a guard",
            "fn f(x: i32) -> i32 ensures(result >= 0) { let mut result: i32 = 10; guard x > 0 else return 0; result = result + 1; return result; }\n".to_string()
                + &main("f(1)"),
            Ok("11"),
        ),
        (
            "result after a guard, invariant",
            "fn f(x: i32) -> i32 invariant(result >= 0) { let result: i32 = 10; guard x > 0 else return 0; return result; }\n".to_string()
                + &main("f(1)"),
            Ok("10"),
        ),
        (
            "result captured by a closure",
            "fn apply(g: Closure(f64 -> f64), v: f64) -> f64 { return g(v); }\nfn f(x: i32) -> f64 ensures(result >= 0.0) { let result: f64 = 10.0; guard x > 0 else return 0.0; let h: Closure(f64 -> f64) = (v => v + result); return apply(h, 1.0); }\n".to_string()
                + &main("f(1)"),
            Ok("11"),
        ),
        (
            "implicit unit exit",
            "fn f(x: i32) invariant(x >= 0) { let x: i32 = 0 - 1; }\nfn main() { f(1); print(\"done\"); return; }\n".to_string(),
            Ok("done"),
        ),
        (
            "impl method",
            "trait Tr { fn m(s: Self, x: i32) -> i32; }\nrecord R { v: i32 }\nimpl Tr for R { fn m(s: R, x: i32) -> i32 ensures(result == x) { let x: i32 = 999; return 999; } }\nfn main() { let r: R = R { v: 0 }; print(to_text(r.m(0))); return; }\n".to_string(),
            TRAP,
        ),
        (
            "generic function",
            "fn f<A>(a: A, x: i32) -> i32 ensures(result == x) { let x: i32 = 999; return 999; }\n".to_string()
                + &main("f(true, 0)"),
            TRAP,
        ),
    ] {
        let ran = run(&dir.0, name, &src);
        assert_eq!(ran.as_deref().map_err(String::as_str), expected, "{name}");
    }
}
