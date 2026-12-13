//! SEP-W5 / GAP-07: static contract verification, checked against the VM.
//!
//! The VM is an independent oracle for the prover's semantics: every Proved
//! call-site clause must run without a contract trap, every Refuted one must
//! trap, and a counterexample of a universal law must make the law's own
//! `ensures` trap at run time. Certificates are re-verified and forged ones
//! rejected.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

static N: AtomicUsize = AtomicUsize::new(0);

fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "w5c_{tag}_{}_{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    fs::create_dir_all(&d).unwrap();
    d
}

fn smc(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_smc"))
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

fn write(dir: &Path, name: &str, src: &str) -> String {
    let p = dir.join(name);
    fs::write(&p, src).unwrap();
    p.to_str().unwrap().to_string()
}

fn obligations(path: &str) -> Vec<serde_json::Value> {
    let o = smc(&["contracts", path, "--json"]);
    assert!(o.status.success(), "{}", text(&o));
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).expect("json");
    assert_eq!(v["runtime_checks"], "unchanged");
    v["obligations"].as_array().unwrap().clone()
}

/// Deterministic generator (no external crates).
struct Lcg(u64);
impl Lcg {
    fn next(&mut self, n: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 33) % n
    }
}

fn gen_int(r: &mut Lcg, depth: u32) -> String {
    const LITS: [&str; 9] = [
        "0",
        "1",
        "2",
        "-3",
        "7",
        "100",
        "46341",
        "2147483647",
        "(-2147483647 - 1)",
    ];
    if depth == 0 || r.next(3) == 0 {
        return LITS[r.next(LITS.len() as u64) as usize].to_string();
    }
    const OPS: [&str; 7] = ["+", "-", "*", "/", "%", "&", "^"];
    format!(
        "({} {} {})",
        gen_int(r, depth - 1),
        OPS[r.next(OPS.len() as u64) as usize],
        gen_int(r, depth - 1)
    )
}

/// Differential test: the prover's verdict for a random constant `requires`
/// agrees with what the VM does when the call is executed.
#[test]
fn prover_verdicts_agree_with_vm_execution() {
    let dir = tmp("diff");
    let mut r = Lcg(0x5eed);
    let (mut proved, mut refuted, mut unknown) = (0, 0, 0);
    for case in 0..120 {
        const CMP: [&str; 4] = ["<", "==", ">=", "!="];
        let clause = format!(
            "{} {} {}",
            gen_int(&mut r, 2),
            CMP[r.next(4) as usize],
            gen_int(&mut r, 2)
        );
        let src = format!(
            "fn guarded(a: i32) -> i32 requires({clause}) {{ return a; }}\nfn main() {{ let x = guarded(0); print(\"ran\"); return; }}\n"
        );
        let path = write(&dir, &format!("c{case}.sm"), &src);
        let obs = obligations(&path);
        assert_eq!(obs.len(), 1, "{src}");
        let verdict = obs[0]["verdict"].as_str().unwrap().to_string();
        let run = smc(&["run", &path]);
        let out = text(&run);
        match verdict.as_str() {
            "proved" => {
                proved += 1;
                assert!(
                    run.status.success() && out.contains("ran"),
                    "proved but VM failed: {clause}\n{out}"
                );
            }
            "refuted" => {
                refuted += 1;
                assert!(
                    !run.status.success() && out.contains("assertion failed"),
                    "refuted but VM: {clause}\n{out}"
                );
            }
            _ => {
                unknown += 1;
                // Unknown here only arises from traps (overflow/div0): the VM must trap too.
                assert!(
                    obs[0]["detail"].as_str().unwrap().contains("trap"),
                    "{clause}: {}",
                    obs[0]["detail"]
                );
                assert!(
                    !run.status.success(),
                    "prover saw a trap, VM ran: {clause}\n{out}"
                );
            }
        }
    }
    assert!(
        proved > 10 && refuted > 10 && unknown > 5,
        "coverage {proved}/{refuted}/{unknown}"
    );
}

const LAWS: &str = r#"fn mn(x: i32, y: i32) -> i32 { if x < y { return x; } return y; }
fn mx(x: i32, y: i32) -> i32 { if x > y { return x; } return y; }
fn nc(x: i32, y: i32) -> i32 { return (x + 2 * y) % 3; }
fn law_and_comm(x: i32, y: i32) -> bool requires(x >= 0 && x < 3 && y >= 0 && y < 3) ensures(result) { return mn(x, y) == mn(y, x); }
fn law_distrib(x: i32, y: i32, z: i32) -> bool requires(x >= 0 && x < 4 && y >= 0 && y < 4 && z >= 0 && z < 4) ensures(result) { return mn(x, mx(y, z)) == mx(mn(x, y), mn(x, z)); }
fn law_nc_comm(x: i32, y: i32) -> bool requires(x >= 0 && x < 3 && y >= 0 && y < 3) ensures(result) { return nc(x, y) == nc(y, x); }
fn main() {
    if false { let dead = law_nc_comm(0, 9); }
    print("laws");
    return;
}
"#;

#[test]
fn finite_laws_are_proved_exhaustively_and_counterexamples_trap_in_the_vm() {
    let dir = tmp("laws");
    let path = write(&dir, "laws.sm", LAWS);
    let obs = obligations(&path);
    let find = |callee: &str, kind: &str| {
        obs.iter()
            .find(|o| o["callee"] == callee && o["kind"] == kind)
            .unwrap_or_else(|| panic!("{callee} {kind}"))
            .clone()
    };
    assert_eq!(find("law_and_comm", "fn-ensures")["verdict"], "proved");
    assert_eq!(find("law_distrib", "fn-ensures")["verdict"], "proved");
    let nc = find("law_nc_comm", "fn-ensures");
    assert_eq!(nc["verdict"], "refuted");
    assert!(nc["detail"].as_str().unwrap().contains("x=1, y=0"));
    // The dead call site is refuted *if reached*; the program is still admitted and runs.
    assert_eq!(find("law_nc_comm", "call-requires")["verdict"], "refuted");
    let run = smc(&["run", &path]);
    assert!(
        run.status.success() && text(&run).contains("laws"),
        "{}",
        text(&run)
    );

    // VM oracle: every point of the proved domains passes the run-time ensures,
    // and the counterexample makes the run-time ensures trap.
    let exhaustive = LAWS.replace(
        "    if false { let dead = law_nc_comm(0, 9); }",
        "    for x in 0..4 { for y in 0..4 { for z in 0..4 { let d = law_distrib(x, y, z); if x < 3 && y < 3 { let c = law_and_comm(x, y); } } } }",
    );
    let p2 = write(&dir, "exhaustive.sm", &exhaustive);
    let run = smc(&["run", &p2]);
    assert!(run.status.success(), "{}", text(&run));
    let cex = LAWS.replace(
        "    if false { let dead = law_nc_comm(0, 9); }",
        "    let c = law_nc_comm(1, 0);",
    );
    let p3 = write(&dir, "cex.sm", &cex);
    let run = smc(&["run", &p3]);
    assert!(
        !run.status.success() && text(&run).contains("assertion failed"),
        "{}",
        text(&run)
    );
}

#[test]
fn certificates_reproduce_and_forgeries_are_rejected() {
    let dir = tmp("cert");
    let path = write(&dir, "laws.sm", LAWS);
    let cert = dir.join("laws.proof");
    let cert_s = cert.to_str().unwrap();
    assert!(smc(&["contracts", &path, "--cert", cert_s])
        .status
        .success());
    let ok = smc(&["contracts-verify", &path, cert_s]);
    assert!(ok.status.success(), "{}", text(&ok));
    assert!(
        text(&ok).contains("certificate VALID: 5 obligation(s)"),
        "{}",
        text(&ok)
    );

    let body = fs::read_to_string(&cert).unwrap();
    // 1. flipped verdict, digest left stale -> digest mismatch
    let p = write(
        &dir,
        "t1.proof",
        &body.replacen("\trefuted\t", "\tproved\t", 1),
    );
    assert!(text(&smc(&["contracts-verify", &path, &p])).contains("digest mismatch"));
    // 2. forged verdict with a re-computed digest -> does not reproduce
    let forged = body.replacen("\trefuted\t", "\tproved\t", 1);
    let forged_body = &forged[..forged.rfind("digest ").unwrap()];
    let digest = sha256_hex(forged_body.as_bytes());
    let p = write(
        &dir,
        "t2.proof",
        &format!("{forged_body}digest sha256:{digest}\n"),
    );
    let out = text(&smc(&["contracts-verify", &path, &p]));
    assert!(out.contains("do not reproduce"), "{out}");
    // 3. certificate for a different source
    let other = write(&dir, "other.sm", &LAWS.replace("% 3", "% 3 + 0"));
    assert!(text(&smc(&["contracts-verify", &other, cert_s])).contains("different source"));
    // 4. truncated
    let p = write(&dir, "t4.proof", &body[..body.len() / 2]);
    assert!(!smc(&["contracts-verify", &path, &p]).status.success());
}

#[test]
fn deny_refuted_is_opt_in_and_compilation_is_unaffected() {
    let dir = tmp("deny");
    let path = write(&dir, "laws.sm", LAWS);
    assert!(smc(&["contracts", &path]).status.success());
    let deny = smc(&["contracts", &path, "--deny", "refuted"]);
    assert!(!deny.status.success());
    assert!(text(&deny).contains("refuted"));
    let out = dir.join("laws.smc");
    assert!(smc(&["compile", &path, "-o", out.to_str().unwrap()])
        .status
        .success());
}

/// Minimal SHA-256 for forging certificates in the test (FIPS 180-4).
fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let mut m = data.to_vec();
    let bits = (data.len() as u64) * 8;
    m.push(0x80);
    while m.len() % 64 != 56 {
        m.push(0);
    }
    m.extend_from_slice(&bits.to_be_bytes());
    for chunk in m.chunks(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes(chunk[i * 4..i * 4 + 4].try_into().unwrap());
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let mut v = h;
        for i in 0..64 {
            let s1 = v[4].rotate_right(6) ^ v[4].rotate_right(11) ^ v[4].rotate_right(25);
            let ch = (v[4] & v[5]) ^ (!v[4] & v[6]);
            let t1 = v[7]
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = v[0].rotate_right(2) ^ v[0].rotate_right(13) ^ v[0].rotate_right(22);
            let maj = (v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]);
            let t2 = s0.wrapping_add(maj);
            v = [
                t1.wrapping_add(t2),
                v[0],
                v[1],
                v[2],
                v[3].wrapping_add(t1),
                v[4],
                v[5],
                v[6],
            ];
        }
        for (a, b) in h.iter_mut().zip(v) {
            *a = a.wrapping_add(b);
        }
    }
    h.iter().map(|x| format!("{x:08x}")).collect()
}
