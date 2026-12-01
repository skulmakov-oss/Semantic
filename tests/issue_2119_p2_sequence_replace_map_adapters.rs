//! #2119 P2 candidate: checked persistent Sequence replacement and Map
//! adapters with an explicit canonical inventory, as source-level library
//! modules (`tests/fixtures/issue_2119_p2/lib`) imported by local path.
//!
//! Every program here runs the real `smc` route (check, compile, verify,
//! run). Expected outputs come from the written contract (exact strings) or
//! from independent Rust models of the same operations.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const LIB: &[&str] = &["p2_seq_replace.sm", "p2_map_adapters.sm"];

fn fixture(rel: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/issue_2119_p2")
        .join(rel)
}

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Scratch {
        let dir = std::env::temp_dir().join(format!("sm-2119-p2-{}-{}", name, std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("root")).expect("create scratch");
        for lib in LIB {
            std::fs::copy(fixture(&format!("lib/{lib}")), dir.join(lib)).expect("copy library");
        }
        Scratch(dir)
    }

    fn write(&self, name: &str, text: &str) {
        std::fs::write(self.0.join(name), text).expect("write source");
    }

    fn add_program(&self, program: &str) {
        std::fs::copy(
            fixture(&format!("programs/{program}")),
            self.0.join(program),
        )
        .expect("copy program");
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn smc(cwd: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_smc"))
        .current_dir(cwd)
        .args(args)
        .output()
        .expect("run smc")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).replace("\r\n", "\n")
}

fn ok(out: &Output, what: &str) {
    assert!(
        out.status.success(),
        "{what} failed:\nstdout: {}\nstderr: {}",
        text(&out.stdout),
        text(&out.stderr)
    );
}

const TRUSTED: &[&str] = &[
    "--envelope",
    "trusted-compiler",
    "--max-steps",
    "50000000",
    "--max-calls",
    "10000000",
];

/// check -> compile -> verify -> run; returns stdout of the run.
fn run_program(scratch: &Scratch, main: &str, run_flags: &[&str]) -> String {
    let dir = &scratch.0;
    ok(&smc(dir, &["check", main]), "check");
    ok(&smc(dir, &["compile", main, "-o", "out.smc"]), "compile");
    ok(&smc(dir, &["verify", "out.smc"]), "verify");
    let mut args = vec!["run", main, "--profile", "cli-read-only", "--root", "root"];
    args.extend_from_slice(run_flags);
    args.extend_from_slice(&["--", "L"]);
    let out = smc(dir, &args);
    ok(&out, "run");
    text(&out.stdout)
}

/// Writes `p2_tape.sm`: the tape as small literal chunks re-assembled with
/// `push`, so no single generated function approaches the register budget.
fn write_tape(scratch: &Scratch, tape: &[i32]) {
    let mut src = String::new();
    let chunks: Vec<&[i32]> = if tape.is_empty() {
        vec![&[]]
    } else {
        tape.chunks(400).collect()
    };
    for (k, chunk) in chunks.iter().enumerate() {
        let items: Vec<String> = chunk.iter().map(|v| v.to_string()).collect();
        src.push_str(&format!(
            "fn p2_tape_{k}() -> Sequence(i32) {{\n    let xs: Sequence(i32) = [{}];\n    return xs;\n}}\n\n",
            items.join(", ")
        ));
    }
    src.push_str(
        "fn p2_tape() -> Sequence(i32) {\n    let mut out: Sequence(i32) = p2_tape_0();\n",
    );
    for k in 1..chunks.len() {
        src.push_str(&format!(
            "    for x in p2_tape_{k}() {{\n        out = push(out, x);\n    }}\n"
        ));
    }
    src.push_str("    return out;\n}\n");
    scratch.write("p2_tape.sm", &src);
}

/// Deterministic xorshift64* generator (independent of the guest).
struct Gen(u64);

impl Gen {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, n: u64) -> i32 {
        (self.next() % n) as i32
    }
}

#[test]
fn sequence_replace_contract_cases() {
    let scratch = Scratch::new("seq-contract");
    scratch.add_program("seq_replace_contract.sm");
    let out = run_program(&scratch, "seq_replace_contract.sm", &[]);
    assert_eq!(
        out,
        "L none none none none [7,4,5] [3,4,9] [3,4,5] same=true [8,4,5] [7,4,5] old=[3,4,5] \
         [1,9] none [false,false] none ['a','z','c'] ['a','',''] [NFTN] none [NFTS] \
         [[1],[]] [[1],[2,3]] [{[7]|[8]},{[]|[2]}] [{[1]|[]},{[]|[2]}] kept=true none"
    );
}

#[test]
fn map_adapter_contract_cases() {
    let scratch = Scratch::new("map-contract");
    scratch.add_program("map_adapter_contract.sm");
    let out = run_program(&scratch, "map_adapter_contract.sm", &[]);
    assert_eq!(
        out,
        "L ii:0[]none some(0) none fallback=true [-2,9]some(7) old=[9]some(0)none \
         eq=truetruefalsefalsetruefalse same=true2 again=true2 wf=true order=truetrue[-2,9] \
         bad=falsefalsefalsefalse hidden=truetrue it:some('')none[-5,1]some('x')some('')falsetrue \
         iq:some(N)nonesome(S)[2,5]false qi:[NFTS]some(0)nonetruefalse4"
    );
}

fn map_tape(seed: u64, ops: usize, span: i32) -> Vec<i32> {
    let mut g = Gen(seed);
    let mut tape = Vec::new();
    let mut snaps = 0i32;
    for _ in 0..ops {
        let r = g.below(100);
        let k = g.below((2 * span + 1) as u64) - span;
        let v = g.below(7) - 3;
        match r {
            0..=44 => tape.extend([0, k, v]),
            45..=64 => tape.extend([1, k, 0]),
            65..=71 => {
                tape.extend([2, 0, 0]);
                snaps += 1;
            }
            72..=81 if snaps > 0 => tape.extend([3, g.below(snaps as u64), k]),
            82..=89 if snaps > 0 => tape.extend([4, g.below(snaps as u64), 0]),
            90..=94 => tape.extend([5, 0, 0]),
            _ if snaps > 0 => tape.extend([6, g.below(snaps as u64), g.below(snaps as u64)]),
            _ => tape.extend([1, k, 0]),
        }
    }
    tape
}

fn map_model(tape: &[i32]) -> String {
    let show =
        |m: &BTreeMap<i32, i32>, k: i32| m.get(&k).map_or("-".to_string(), |v| v.to_string());
    let mut cur: BTreeMap<i32, i32> = BTreeMap::new();
    let mut snaps: Vec<BTreeMap<i32, i32>> = Vec::new();
    let mut out = String::from("L");
    for op in tape.chunks(3) {
        let (a, b) = (op[1], op[2]);
        match op[0] {
            0 => {
                cur.insert(a, b);
            }
            1 => out += &format!(" g{}", show(&cur, a)),
            2 => snaps.push(cur.clone()),
            3 => out += &format!(" s{}", show(&snaps[a as usize], b)),
            4 => out += &format!(" e{}", cur == snaps[a as usize]),
            5 => {
                out += &format!(" k{}", cur.len());
                for k in cur.keys() {
                    out += &format!(",{k}");
                }
            }
            _ => out += &format!(" q{}", snaps[a as usize] == snaps[b as usize]),
        }
    }
    out
}

/// Model-based replay: random put/get/snapshot/equal/keys sequences on the
/// i32 adapter, dense (few keys, many overwrites) and sparse key spaces.
#[test]
fn map_adapter_matches_independent_model() {
    for (seed, ops, span) in [(11u64, 300usize, 3i32), (12, 300, 40), (13, 250, 1000)] {
        let tape = map_tape(seed, ops, span);
        let scratch = Scratch::new(&format!("map-model-{seed}"));
        scratch.add_program("map_model_ii.sm");
        write_tape(&scratch, &tape);
        let out = run_program(&scratch, "map_model_ii.sm", TRUSTED);
        assert_eq!(out, map_model(&tape), "seed {seed}");
    }
}

fn replace_tape(seed: u64, n: usize, ops: usize) -> Vec<i32> {
    let mut g = Gen(seed);
    let mut tape = vec![n as i32];
    tape.extend((0..n).map(|_| g.below(2001) - 1000));
    let mut versions = 1i32;
    for _ in 0..ops {
        let base = g.below(versions as u64);
        let at = g.below(n as u64 + 4) - 2;
        let x = g.below(2001) - 1000;
        tape.extend([base, at, x]);
        if at >= 0 && (at as usize) < n {
            versions += 1;
        }
    }
    tape
}

fn digest(s: &[i32]) -> i32 {
    s.iter()
        .fold(s.len() as i32, |h, v| (h * 31 + v + 1000) % 1_000_003)
}

fn replace_model(tape: &[i32]) -> String {
    let n = tape[0] as usize;
    let mut versions = vec![tape[1..1 + n].to_vec()];
    let mut out = String::from("L");
    for op in tape[1 + n..].chunks(3) {
        let (base, at, x) = (op[0] as usize, op[1], op[2]);
        let s = &versions[base];
        if at < 0 || at as usize >= s.len() {
            out += " n";
            continue;
        }
        let mut t = s.clone();
        t[at as usize] = x;
        out += &format!(" {}", digest(&t));
        versions.push(t);
    }
    out += " |";
    for v in &versions {
        out += &format!(" {}", digest(v));
    }
    out
}

/// Model-based replay: random replacements from random earlier versions,
/// including negative and past-the-end indexes; every version is re-hashed
/// at the end, so any loss of an old value is visible.
#[test]
fn sequence_replace_matches_independent_model() {
    for (seed, n, ops) in [(21u64, 1usize, 80usize), (22, 8, 150), (23, 40, 150)] {
        let tape = replace_tape(seed, n, ops);
        let scratch = Scratch::new(&format!("replace-model-{seed}"));
        scratch.add_program("replace_model_i32.sm");
        write_tape(&scratch, &tape);
        let out = run_program(&scratch, "replace_model_i32.sm", TRUSTED);
        assert_eq!(out, replace_model(&tape), "seed {seed}");
    }
}

fn check_rejects(name: &str, src: &str, fragment: &str) {
    let scratch = Scratch::new(name);
    scratch.write("main.sm", src);
    let out = smc(&scratch.0, &["check", "main.sm"]);
    let all = text(&out.stdout) + &text(&out.stderr);
    assert!(!out.status.success(), "{name}: check unexpectedly passed");
    assert!(
        all.contains("E0201") && all.contains(fragment),
        "{name}: {all}"
    );
}

/// Wrong element, key and result types are rejected before any artifact.
#[test]
fn wrong_types_are_rejected_at_check() {
    check_rejects(
        "wrong-value",
        "Import \"p2_seq_replace.sm\"\n\nfn main() {\n    let s: Sequence(i32) = [1];\n    let r: Option(Sequence(i32)) = p2_replace_i32(s, 0, \"x\");\n    return;\n}\n",
        "arg 2 for 'p2_replace_i32' has type Text, expected I32",
    );
    check_rejects(
        "wrong-key",
        "Import \"p2_map_adapters.sm\"\n\nfn main() {\n    let m: P2IntIntMap = p2_ii_put(p2_ii_empty(), \"k\", 1);\n    return;\n}\n",
        "arg 1 for 'p2_ii_put' has type Text, expected I32",
    );
    check_rejects(
        "option-as-value",
        "Import \"p2_map_adapters.sm\"\n\nfn main() {\n    let v: i32 = p2_ii_get_present(p2_ii_empty(), 1);\n    return;\n}\n",
        "I32 vs Option(I32)",
    );
}

/// The library does not change the unchecked builtin index: out of range is
/// still a runtime failure with no output.
#[test]
fn unchecked_builtin_index_behaviour_is_unchanged() {
    let scratch = Scratch::new("unchecked");
    scratch.write(
        "main.sm",
        "fn main() {\n    let label: text = args_read(0u32);\n    let s: Sequence(i32) = [3, 4, 5];\n    let x: i32 = s[3];\n    stdout_write(label + to_text(x));\n    return;\n}\n",
    );
    ok(&smc(&scratch.0, &["check", "main.sm"]), "check");
    let out = smc(
        &scratch.0,
        &[
            "run",
            "main.sm",
            "--profile",
            "cli-read-only",
            "--root",
            "root",
            "--",
            "L",
        ],
    );
    assert!(!out.status.success());
    assert!(text(&out.stdout).is_empty());
    assert!(
        text(&out.stderr).contains("SEQUENCE_GET index out of bounds: 3"),
        "{}",
        text(&out.stderr)
    );
}

fn rebuild_program(len: usize) -> String {
    format!(
        "Import \"p2_seq_replace.sm\"\n\nfn main() {{\n    let label: text = args_read(0u32);\n    let mut s: Sequence(i32) = [];\n    \
         for i in 0..{len} {{\n        s = push(s, i);\n    }}\n    \
         match p2_replace_i32(s, {len} - 1, 7) {{\n        Option::Some(t) => {{\n            \
         stdout_write(label + \" \" + to_text(t[{len} - 1]) + \" \" + to_text(s[{len} - 1]));\n        }}\n        \
         Option::None => {{\n            stdout_write(label + \" none\");\n        }}\n    }}\n    return;\n}}\n"
    )
}

/// Replacement rebuilds the Sequence (O(len) VM steps). Under the default
/// verified-local step quota a 2,000-element build+replace completes; 3,000
/// elements exhaust the quota with no output, and the same program completes
/// under an explicit trusted-compiler step budget.
#[test]
fn rebuild_cost_hits_the_default_step_quota_deterministically() {
    let small = Scratch::new("quota-2000");
    small.write("main.sm", &rebuild_program(2000));
    assert_eq!(run_program(&small, "main.sm", &[]), "L 7 1999");

    let large = Scratch::new("quota-3000");
    large.write("main.sm", &rebuild_program(3000));
    ok(&smc(&large.0, &["check", "main.sm"]), "check");
    let out = smc(
        &large.0,
        &[
            "run",
            "main.sm",
            "--profile",
            "cli-read-only",
            "--root",
            "root",
            "--",
            "L",
        ],
    );
    assert!(!out.status.success());
    assert!(text(&out.stdout).is_empty());
    assert!(
        text(&out.stderr).contains("quota exceeded: Steps limit=100000"),
        "{}",
        text(&out.stderr)
    );
    assert_eq!(run_program(&large, "main.sm", TRUSTED), "L 7 2999");
}
