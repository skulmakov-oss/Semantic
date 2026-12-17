//! SEP-W5R / GAP-07: contract calculus scp-2 on the original witnesses.
//!
//! Obligations are the ASSERT sites of the compiled artifact; verdicts come
//! from the VM. Certificates bind source, artifact and execution profile and
//! are re-checked by an independent checker, which must reject forged, stale,
//! incomplete or re-profiled certificates.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

static N: AtomicUsize = AtomicUsize::new(0);

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/w5r_scp2")
}

/// A private copy of the fixtures (certificates are written next to them).
fn work() -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "w5r_scp2_{}_{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    fs::create_dir_all(&d).unwrap();
    for e in fs::read_dir(fixtures()).unwrap() {
        let e = e.unwrap();
        fs::copy(e.path(), d.join(e.file_name())).unwrap();
    }
    d
}

fn smc(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_smc"))
        .current_dir(dir)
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

fn findings(dir: &Path, input: &str, extra: &[&str]) -> serde_json::Value {
    let mut args = vec!["contracts", input, "--calculus", "scp-2", "--json"];
    args.extend_from_slice(extra);
    let o = smc(dir, &args);
    assert!(o.status.success(), "{}", text(&o));
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).expect("json");
    assert_eq!(v["schema"], "semantic.contracts.v2");
    assert_eq!(v["runtime_checks"], "unchanged");
    v
}

fn of<'a>(v: &'a serde_json::Value, scope: &str, verdict: &str) -> Vec<&'a serde_json::Value> {
    v["findings"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["scope"] == scope && f["verdict"] == verdict)
        .collect()
}

fn certify(dir: &Path, input: &str, cert: &str, extra: &[&str]) -> String {
    let mut args = vec!["contracts", input, "--calculus", "scp-2", "--cert", cert];
    args.extend_from_slice(extra);
    let o = smc(dir, &args);
    assert!(o.status.success(), "{}", text(&o));
    fs::read_to_string(dir.join(cert)).unwrap()
}

fn verify(dir: &Path, input: &str, cert: &str) -> Output {
    smc(dir, &["contracts-verify", input, cert])
}

/// Re-seals an edited certificate body so only the semantic checks can reject it.
fn reseal(cert: &str, edit: impl Fn(&str) -> String) -> String {
    let body: String = cert
        .lines()
        .filter(|l| !l.starts_with("digest "))
        .map(|l| format!("{l}\n"))
        .collect();
    let body = edit(&body);
    let digest = sm_format::sha256::sha256_prefixed_hex(body.as_bytes());
    format!("{body}digest {digest}\n")
}

#[test]
fn original_a01_witnesses_are_decided_without_rewriting() {
    let d = work();
    // The false law: the original assert is refuted at its own site.
    let v = findings(&d, "A01_neg_false_law.sm", &[]);
    let refuted = of(&v, "program", "refuted");
    assert_eq!(refuted.len(), 1, "{v}");
    assert_eq!(refuted[0]["kind"], "assert");
    assert_eq!(of(&v, "program", "unknown").len(), 0);
    // Closure composition: proved.
    let v = findings(&d, "A01_counterexample_closure_compose.sm", &[]);
    assert_eq!(of(&v, "program", "proved").len(), 1);
    // A01_main needs 124 446 Steps: unknown under the 100k profile ...
    let v = findings(&d, "A01_main.sm", &[]);
    let unknown = of(&v, "program", "unknown");
    assert_eq!(unknown.len(), 17, "{v}");
    assert!(unknown
        .iter()
        .all(|f| f["detail"].as_str().unwrap().starts_with("limit-quota")));
    // ... and every site is decided under an explicit 200k profile.
    let v = findings(&d, "A01_main.sm", &["--max-steps", "200000"]);
    assert_eq!(of(&v, "program", "proved").len(), 17, "{v}");
    assert_eq!(
        of(&v, "program", "refuted").len() + of(&v, "program", "unknown").len(),
        0
    );
    let laws = of(&v, "program", "proved")
        .into_iter()
        .filter(|f| f["kind"] == "assert" && f["detail"].as_str().unwrap().starts_with("holds"))
        .count();
    assert_eq!(laws, 7, "the seven law asserts are executed and hold");
}

#[test]
fn program_scope_follows_the_unique_execution() {
    let d = work();
    let v = findings(&d, "input.sm", &[]);
    let u = of(&v, "program", "unknown");
    assert_eq!(u.len(), 1);
    assert!(u[0]["detail"]
        .as_str()
        .unwrap()
        .starts_with("input-dependent"));
    let v = findings(&d, "trap_first.sm", &[]);
    let p = of(&v, "program", "proved");
    assert_eq!(p.len(), 1);
    assert!(p[0]["detail"].as_str().unwrap().contains("DivisionByZero"));
    let v = findings(&d, "P06b_contracts_violation_trap.sm", &[]);
    assert_eq!(of(&v, "program", "refuted")[0]["kind"], "requires");
}

#[test]
fn function_scope_enumerates_admissible_points_only() {
    let d = work();
    let v = findings(&d, "enum_ok.sm", &[]);
    assert!(!of(&v, "fn nand", "proved").is_empty());
    assert!(of(&v, "fn nand", "refuted").is_empty());
    let v = findings(&d, "enum_bad.sm", &[]);
    let r = of(&v, "fn imp", "refuted");
    assert_eq!(r.len(), 1, "{v}");
    assert_eq!(r[0]["witness"], "(S, 0)");
    assert_eq!(r[0]["kind"], "ensures");
    // The function's own precondition is not an obligation of its scope.
    assert!(v["findings"]
        .as_array()
        .unwrap()
        .iter()
        .all(|f| !(f["scope"] == "fn imp" && f["kind"] == "requires")));
    // The counterexample really fails in the VM: the same call traps.
    fs::write(
        d.join("replay.sm"),
        fs::read_to_string(d.join("enum_bad.sm"))
            .unwrap()
            .replace("assert(imp(T, 1) == 1)", "let _ = imp(S, 0)"),
    )
    .unwrap();
    let o = smc(&d, &["run", "replay.sm"]);
    assert!(
        !o.status.success() && text(&o).contains("assert"),
        "{}",
        text(&o)
    );
    // Unbounded i32 parameters are not enumerable: method sym-sat decides
    // P06a's ensures, which is false under i32 wrap (VM-replayed witness).
    let v = findings(&d, "P06a_contracts_ok.sm", &[]);
    let r = of(&v, "fn bounded_add", "refuted");
    assert_eq!(r.len(), 1, "{v}");
    assert_eq!(r[0]["method"], "sym-sat");
    assert_eq!(r[0]["kind"], "ensures");
    assert!(of(&v, "fn bounded_add", "unknown").is_empty());
}

#[test]
fn symbolic_proofs_travel_in_a_checked_side_file() {
    let d = work();
    let v = findings(&d, "sym.sm", &[]);
    assert!(of(&v, "fn clamp", "unknown").is_empty(), "{v}");
    assert!(of(&v, "fn clamp", "refuted").is_empty(), "{v}");
    assert!(!of(&v, "fn clamp", "proved").is_empty(), "{v}");
    assert_eq!(
        of(&v, "fn absdiff", "refuted").len(),
        2,
        "both subtractions wrap: {v}"
    );
    let pick = of(&v, "fn pick", "refuted");
    assert_eq!(pick.len(), 1, "{v}");
    assert_eq!(pick[0]["witness"], "(Some(-2147483648))");
    assert!(!of(&v, "fn pick", "proved").is_empty());

    let cert = certify(&d, "sym.sm", "sym.proof", &[]);
    let o = verify(&d, "sym.sm", "sym.proof");
    assert!(o.status.success(), "{}", text(&o));
    let rup = fs::read_to_string(d.join("sym.proof.rup")).unwrap();
    assert!(rup.contains("scope fn clamp\n") && rup.contains("unsat "));

    // The side file is bound by hash: removing it is rejected ...
    fs::remove_file(d.join("sym.proof.rup")).unwrap();
    let o = verify(&d, "sym.sm", "sym.proof");
    assert!(
        !o.status.success() && text(&o).contains("proof side file"),
        "{}",
        text(&o)
    );

    // ... and a side file whose lemmas are gutted, re-bound by a resealed
    // certificate, fails the RUP check itself.
    let mut gutted = String::new();
    let mut skip = 0usize;
    for l in rup.lines() {
        if skip > 0 {
            skip -= 1;
            continue;
        }
        if let Some(n) = l.strip_prefix("unsat ") {
            skip = n.parse().unwrap();
            gutted.push_str("unsat 0\n");
        } else {
            gutted.push_str(l);
            gutted.push('\n');
        }
    }
    assert_ne!(gutted, rup);
    fs::write(d.join("sym.proof.rup"), &gutted).unwrap();
    let h = sm_format::sha256::sha256_prefixed_hex(gutted.as_bytes());
    let forged = reseal(&cert, |b| {
        b.lines()
            .map(|l| {
                if l.starts_with("proofs ") {
                    format!("proofs {h}\n")
                } else {
                    format!("{l}\n")
                }
            })
            .collect()
    });
    fs::write(d.join("sym.proof"), forged).unwrap();
    let o = verify(&d, "sym.sm", "sym.proof");
    assert!(
        !o.status.success() && text(&o).contains("RUP"),
        "{}",
        text(&o)
    );

    // A refutation re-labelled as proved is rejected against honest proofs.
    fs::write(d.join("sym.proof.rup"), &rup).unwrap();
    let forged = reseal(&cert, |b| {
        b.lines()
            .map(|l| {
                if l.starts_with("p\tfn pick\t") && l.contains("\trefuted\t") {
                    let c: Vec<&str> = l.split('\t').collect();
                    format!("p\t{}\t{}\tproved\tsym-sat\t-\tforged\n", c[1], c[2])
                } else {
                    format!("{l}\n")
                }
            })
            .collect()
    });
    assert_ne!(forged, cert);
    fs::write(d.join("sym.proof"), forged).unwrap();
    let o = verify(&d, "sym.sm", "sym.proof");
    assert!(!o.status.success(), "{}", text(&o));
}

#[test]
fn certificates_bind_source_artifact_and_profile() {
    let d = work();
    let cert = certify(&d, "A01_main.sm", "a01.proof", &["--max-steps", "200000"]);
    assert!(cert.starts_with("SEMANTIC-CONTRACT-PROOF/2\ncalculus scp-2\n"));
    let o = verify(&d, "A01_main.sm", "a01.proof");
    assert!(o.status.success(), "{}", text(&o));
    assert!(text(&o).contains("18 proved and 1 refuted"));

    let rejected = |name: &str, body: String, why: &str| {
        // Keep the honest proof side file, so only the edited claim is wrong.
        fs::copy(d.join("a01.proof.rup"), d.join(format!("{name}.rup"))).unwrap();
        fs::write(d.join(name), body).unwrap();
        let o = verify(&d, "A01_main.sm", name);
        assert!(!o.status.success(), "{name} accepted");
        assert!(text(&o).contains(why), "{name}: {}", text(&o));
    };
    // Same claims under the default 100k profile: the run stops before the
    // laws, so "proved" does not re-check.
    rejected(
        "profile.proof",
        reseal(&cert, |b| b.replace("max_steps=200000", "max_steps=100000")),
        "does not re-check",
    );
    // A forged refutation of a law that holds.
    let forged = reseal(&cert, |b| {
        let mut done = false;
        b.lines()
            .map(|l| {
                if !done
                    && l.starts_with("p\tprogram\t")
                    && l.contains("\tproved\t")
                    && l.contains("holds")
                {
                    done = true;
                    format!("{}\n", l.replacen("\tproved\t", "\trefuted\t", 1))
                } else {
                    format!("{l}\n")
                }
            })
            .collect()
    });
    rejected("forged.proof", forged, "does not re-check");
    // A site dropped from the listing.
    let dropped = reseal(&cert, |b| {
        let mut skipped = false;
        b.lines()
            .filter(|l| {
                if !skipped && l.starts_with("s\t") {
                    skipped = true;
                    return false;
                }
                true
            })
            .map(|l| format!("{l}\n"))
            .collect()
    });
    rejected("dropped.proof", dropped, "REJECTED");
    // Tampering without resealing, a different opt level, an unknown profile.
    rejected(
        "tamper.proof",
        cert.replace("proved", "refuted"),
        "digest mismatch",
    );
    rejected(
        "opt.proof",
        reseal(&cert, |b| b.replace(" opt=O0", " opt=O1")),
        "certified artifact",
    );
    rejected(
        "ctx.proof",
        reseal(&cert, |b| b.replace("max_calls=", "max_calls=1")),
        "unsupported execution profile",
    );
    // The certificate is for this source only.
    let other = d.join("A01_main.sm");
    fs::write(&other, fs::read_to_string(&other).unwrap() + "\n").unwrap();
    let o = verify(&d, "A01_main.sm", "a01.proof");
    assert!(text(&o).contains("different source"), "{}", text(&o));
}

#[test]
fn function_scope_refutations_are_rechecked_with_their_witness() {
    let d = work();
    let cert = certify(&d, "enum_bad.sm", "bad.proof", &[]);
    assert!(verify(&d, "enum_bad.sm", "bad.proof").status.success());
    let moved = reseal(&cert, |b| b.replace("\t(S, 0)\t", "\t(S, 1)\t"));
    fs::write(d.join("moved.proof"), moved).unwrap();
    let o = verify(&d, "enum_bad.sm", "moved.proof");
    assert!(text(&o).contains("does not re-check"), "{}", text(&o));
    let flipped = reseal(&cert, |b| {
        b.lines()
            .map(|l| {
                if l.starts_with("p\tfn imp\t") && l.contains("\trefuted\t") {
                    format!("{}\n", l.replacen("\trefuted\t", "\tproved\t", 1))
                } else {
                    format!("{l}\n")
                }
            })
            .collect()
    });
    fs::write(d.join("flipped.proof"), flipped).unwrap();
    let o = verify(&d, "enum_bad.sm", "flipped.proof");
    assert!(text(&o).contains("does not re-check"), "{}", text(&o));
}

#[test]
fn certified_artifact_is_the_published_artifact() {
    let d = work();
    let cert = certify(&d, "A01_main.sm", "id.proof", &[]);
    let o = smc(&d, &["compile", "A01_main.sm", "-o", "a01.smc"]);
    assert!(o.status.success(), "{}", text(&o));
    let sha = sm_format::sha256::sha256_prefixed_hex(&fs::read(d.join("a01.smc")).unwrap());
    assert!(cert.contains(&format!("artifact {sha} opt=O0")), "{cert}");
}

#[test]
fn contracts_run_elides_only_under_a_valid_certificate() {
    let d = work();
    certify(&d, "A01_main.sm", "a01.proof", &["--max-steps", "200000"]);
    let o = smc(
        &d,
        &[
            "contracts-run",
            "A01_main.sm",
            "a01.proof",
            "--check-equivalence",
        ],
    );
    let t = text(&o);
    assert!(o.status.success(), "{t}");
    assert!(
        t.contains("semantic.assert-elision/1: 17 of 17 sites authorized"),
        "{t}"
    );
    assert!(t.contains("equivalence checked: identical result"), "{t}");
    assert!(!t.contains(" 0 executions elided"), "{t}");
    // A tampered certificate authorizes nothing: the run is refused.
    let cert = fs::read_to_string(d.join("a01.proof")).unwrap();
    fs::write(d.join("a01.proof"), cert.replace("proved", "PROVED")).unwrap();
    let o = smc(&d, &["contracts-run", "A01_main.sm", "a01.proof"]);
    assert!(
        !o.status.success() && text(&o).contains("REJECTED"),
        "{}",
        text(&o)
    );
}

// ---- SEP-W5S / RO-07-2: cost model in the certified profile ----

#[test]
fn original_a01_is_decided_at_o1_within_the_default_quota() {
    let d = work();
    let args = ["--opt-level", "O1", "--max-steps", "100000"];
    let v = findings(&d, "A01_main.sm", &args);
    assert_eq!(v["summary"]["proved"], 18, "{v}");
    assert_eq!(v["summary"]["refuted"], 1, "{v}");
    assert!(of(&v, "program", "unknown").is_empty(), "{v}");
    assert!(of(&v, "program", "refuted").is_empty(), "{v}");
    let cert = certify(&d, "A01_main.sm", "o1.proof", &args);
    assert!(cert.contains(" max_steps=100000 "), "{cert}");
    assert!(cert.contains(" cost_model=legacy-v1"), "{cert}");
    let o = verify(&d, "A01_main.sm", "o1.proof");
    assert!(o.status.success(), "{}", text(&o));
    let o = smc(
        &d,
        &[
            "contracts-run",
            "A01_main.sm",
            "o1.proof",
            "--check-equivalence",
        ],
    );
    let t = text(&o);
    assert!(o.status.success(), "{t}");
    assert!(t.contains("17 of 17 sites authorized"), "{t}");
    assert!(t.contains("equivalence checked: identical result"), "{t}");
}

#[test]
fn cost_model_is_bound_into_the_certificate() {
    let d = work();
    let args = ["--opt-level", "O1", "--cost-model", "calibrated-v3"];
    let cert = certify(&d, "A01_main.sm", "v3.proof", &args);
    assert!(cert.contains(" cost_model=calibrated-v3"), "{cert}");
    let o = verify(&d, "A01_main.sm", "v3.proof");
    assert!(o.status.success(), "{}", text(&o));
    // Re-labelling the cost model is caught: the claims are re-checked under it.
    fs::copy(d.join("v3.proof.rup"), d.join("relabel.proof.rup")).unwrap();
    fs::write(
        d.join("relabel.proof"),
        reseal(&cert, |b| {
            b.replace("cost_model=calibrated-v3", "cost_model=bogus")
        }),
    )
    .unwrap();
    let o = verify(&d, "A01_main.sm", "relabel.proof");
    assert!(!o.status.success(), "relabelled cost model accepted");
    // Unknown models and scp-1 are refused, never defaulted.
    let o = smc(
        &d,
        &[
            "contracts",
            "A01_main.sm",
            "--calculus",
            "scp-2",
            "--cost-model",
            "bogus",
        ],
    );
    assert!(!o.status.success() && text(&o).contains("unknown cost model 'bogus'"));
    let o = smc(
        &d,
        &["contracts", "A01_main.sm", "--cost-model", "legacy-v1"],
    );
    assert!(!o.status.success() && text(&o).contains("require --calculus scp-2"));
}

// ---- SEP-W5S / RO-07-1: sym-abs (length/havoc abstraction) ----

#[test]
fn sym_abs_never_proves_a_reachable_failure() {
    let d = work();
    let v = findings(&d, "w5s_abs_adversarial.sm", &[]);
    for f in v["findings"].as_array().unwrap() {
        let scope = f["scope"].as_str().unwrap();
        if scope.starts_with("fn bad_") {
            assert_ne!(f["verdict"], "proved", "unsound: {f}");
        }
    }
    let ok = of(&v, "fn ok_element", "proved");
    assert_eq!(ok.len(), 1, "{v}");
    assert_eq!(ok[0]["method"], "sym-abs");
    let cert = certify(&d, "w5s_abs_adversarial.sm", "abs.proof", &[]);
    let o = verify(&d, "w5s_abs_adversarial.sm", "abs.proof");
    assert!(o.status.success(), "{}", text(&o));
    // An abstract proof relabelled as an exact one does not re-check.
    fs::copy(d.join("abs.proof.rup"), d.join("exact.proof.rup")).unwrap();
    fs::write(
        d.join("exact.proof"),
        reseal(&cert, |b| b.replace("\tsym-abs\t", "\tsym-sat\t")),
    )
    .unwrap();
    let o = verify(&d, "w5s_abs_adversarial.sm", "exact.proof");
    assert!(
        !o.status.success(),
        "relabelled method accepted: {}",
        text(&o)
    );
}

// ---- SEP-W5S / RO-07-5: eval-enum elision needs hidden-state independence ----

#[test]
fn eval_enum_authorizes_elision_only_without_hidden_state() {
    let d = work();
    // 20 Steps: the program run decides nothing, so only fn-scope proofs can
    // authorize. Both functions are proved by eval-enum; only the pure one
    // authorizes (noisy_pick reads the PRNG).
    let args = ["--max-steps", "20"];
    let v = findings(&d, "w5s_enum_elision.sm", &args);
    assert_eq!(of(&v, "fn pure_pick", "proved")[0]["method"], "eval-enum");
    assert_eq!(of(&v, "fn noisy_pick", "proved")[0]["method"], "eval-enum");
    let run = |d: &Path, input: &str| {
        certify(d, input, "e.proof", &args);
        let o = smc(
            d,
            &["contracts-run", input, "e.proof", "--check-equivalence"],
        );
        // The quota stops the run (non-zero exit); equivalence is still checked.
        text(&o)
    };
    let t = run(&d, "w5s_enum_elision.sm");
    assert!(t.contains("1 of 3 sites authorized"), "{t}");
    assert!(t.contains("equivalence checked: identical result"), "{t}");
    // The same program without the PRNG read: both proofs now authorize.
    let src = fs::read_to_string(d.join("w5s_enum_elision.sm")).unwrap();
    fs::write(d.join("pure.sm"), src.replace("random_next_i32(0, 9)", "7")).unwrap();
    let t = run(&d, "pure.sm");
    assert!(t.contains("2 of 3 sites authorized"), "{t}");
}

// ---- SEP-W5S / RO-07-3: non-linear identities ----

#[test]
fn nonlinear_laws_are_decided_without_raising_budgets() {
    let d = work();
    let v = findings(&d, "w5s_nonlinear.sm", &[]);
    for f in v["findings"].as_array().unwrap() {
        let scope = f["scope"].as_str().unwrap();
        if scope.starts_with("fn law_") {
            assert_eq!(f["verdict"], "proved", "{f}");
        } else if scope.starts_with("fn bad_") && f["kind"] == "ensures" {
            assert_eq!(f["verdict"], "refuted", "{f}");
        }
    }
    let cert = certify(&d, "w5s_nonlinear.sm", "nl.proof", &[]);
    assert!(cert.contains("\tedge-grid\t"), "{cert}");
    let o = verify(&d, "w5s_nonlinear.sm", "nl.proof");
    assert!(o.status.success(), "{}", text(&o));
    // An edge-grid line may only refute: relabelled as a proof it is rejected.
    fs::copy(d.join("nl.proof.rup"), d.join("grid.proof.rup")).unwrap();
    let forged = reseal(&cert, |b| {
        b.lines()
            .map(|l| {
                if l.contains("\tedge-grid\t") {
                    format!("{}\n", l.replacen("\trefuted\t", "\tproved\t", 1))
                } else {
                    format!("{l}\n")
                }
            })
            .collect()
    });
    fs::write(d.join("grid.proof"), forged).unwrap();
    let o = verify(&d, "w5s_nonlinear.sm", "grid.proof");
    assert!(!o.status.success(), "edge-grid proof accepted");
}

// ---- SEP-W5S / RO-07-4: wide integers, fx, f64, closures ----

#[test]
fn wide_fx_float_and_closure_claims_are_exact_or_honest() {
    let d = work();
    let v = findings(&d, "w5s_wide.sm", &[]);
    let verdict = |scope: &str| {
        let f: Vec<_> = v["findings"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|f| f["scope"] == scope)
            .collect();
        assert_eq!(f.len(), 1, "{scope}: {v}");
        (
            f[0]["verdict"].as_str().unwrap().to_string(),
            f[0]["method"].as_str().unwrap().to_string(),
        )
    };
    for s in ["fn w_i64_sum", "fn w_u64_divmod", "fn w_i64_shift"] {
        assert_eq!(verdict(s), ("proved".into(), "sym-sat".into()), "{s}");
    }
    assert_eq!(verdict("fn w_u8_inc").0, "proved");
    for s in ["fn bad_i16_mul", "fn bad_u16_cast", "fn bad_fx_half"] {
        assert_eq!(verdict(s).0, "refuted", "{s}");
    }
    // SEP-W5T / RO-07-4: binary64 is bit-precise: NaN + 1.0 is a NaN, which is not
    // equal to itself, so the claim is refuted by a NaN the VM replays.
    assert_eq!(
        verdict("fn f_nan_breaks_reflexivity"),
        ("refuted".into(), "sym-sat".into())
    );
    assert_eq!(
        verdict("fn f_independent"),
        ("proved".into(), "sym-sat".into())
    );
    assert_eq!(verdict("fn cl_param"), ("proved".into(), "sym-abs".into()));
    let detail = |scope: &str| {
        v["findings"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["scope"] == scope && f["method"] != "eval-closed")
            .map(|f| f["detail"].as_str().unwrap().to_string())
            .unwrap()
    };
    assert!(detail("fn f_nan_breaks_reflexivity").contains("cause: f64 NaN"));
    assert!(detail("fn bad_fx_half").contains("cause: fx rounding"));
    certify(&d, "w5s_wide.sm", "wide.proof", &[]);
    let o = verify(&d, "w5s_wide.sm", "wide.proof");
    assert!(o.status.success(), "{}", text(&o));
}

// ---- SEP-W5T / RO-07-4: IEEE 754 binary64 and counterexample causes ----

#[test]
fn binary64_claims_are_bit_precise_and_counterexamples_say_why() {
    let d = work();
    let v = findings(&d, "w5t_ieee.sm", &[]);
    let get = |scope: &str| {
        let f: Vec<_> = v["findings"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|f| f["scope"] == scope)
            .collect();
        assert_eq!(f.len(), 1, "{scope}: {v}");
        (
            f[0]["verdict"].as_str().unwrap().to_string(),
            f[0]["witness"].as_str().unwrap_or("").to_string(),
            f[0]["detail"].as_str().unwrap().to_string(),
        )
    };
    for s in [
        "fn zero_sum_is_positive",
        "fn double_two_ways",
        "fn trichotomy",
        "fn grows",
        "fn sqrt_nonneg",
        "fn sqrt_zero",
    ] {
        let (verdict, _, detail) = get(s);
        assert_eq!(verdict, "proved", "{s}: {detail}");
        assert!(detail.contains("bit-precise, RUP-checked"), "{s}: {detail}");
    }
    // Each refutation is replayed in the VM and names its cause.
    for (s, witness, cause) in [
        ("fn bad_zero_product_sign", Some("(-0.0)"), "f64 infinity"),
        (
            "fn bad_trichotomy",
            None,
            "f64 NaN operand (unordered comparison)",
        ),
        ("fn bad_positive_half", Some("(5e-324)"), "f64 rounding"),
        ("fn bad_round_trip", None, "f64 rounding"),
        ("fn bad_wrap", Some("(2147483647)"), "i32 wrap-around"),
        ("fn bad_sqrt_nonneg", None, "f64 NaN"),
        ("fn bad_sqrt_square", None, "f64 rounding"),
    ] {
        let (verdict, w, detail) = get(s);
        assert_eq!(verdict, "refuted", "{s}: {detail}");
        assert!(detail.contains("replayed in the VM"), "{s}: {detail}");
        assert!(detail.contains(&format!("cause: {cause}")), "{s}: {detail}");
        if let Some(witness) = witness {
            assert_eq!(w, witness, "{s}");
        }
    }
    // Host libm has no proof semantics: never proved, never refuted by guess.
    let (verdict, _, detail) = get("fn host_sin");
    assert_eq!(verdict, "unknown", "{detail}");
    // RO-07-4: ring normalization over Z/2^32 decides wrapping distributivity
    // (it was Unknown on the conflict budget before).
    let (verdict, _, detail) = get("fn distrib");
    assert_eq!(verdict, "proved", "{detail}");
    assert!(detail.contains("RUP-checked"), "{detail}");
    certify(&d, "w5t_ieee.sm", "ieee.proof", &[]);
    let o = verify(&d, "w5t_ieee.sm", "ieee.proof");
    assert!(o.status.success(), "{}", text(&o));
    // A forged witness (a non-failing value) is rejected by the checker.
    let cert = fs::read_to_string(d.join("ieee.proof")).unwrap();
    let forged = reseal(&cert, |b| b.replacen("5e-324", "1.0", 1));
    assert_ne!(forged, cert);
    fs::write(d.join("forged.proof"), forged).unwrap();
    let o = verify(&d, "w5t_ieee.sm", "forged.proof");
    assert!(!o.status.success(), "forged f64 witness accepted");
}

/// A program function named `sqrt` wins over the builtin (as in the VM): the
/// exact builtin encoding must not be applied to it.
#[test]
fn program_sqrt_shadows_the_builtin_encoding() {
    let d = work();
    let v = findings(&d, "w5t_sqrt_shadow.sm", &[]);
    let f: Vec<_> = v["findings"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["scope"] == "fn uses_own_sqrt")
        .collect();
    assert_eq!(f.len(), 1, "{v}");
    assert_eq!(f[0]["verdict"], "proved", "{v}");
}

// ---- SEP-W5T / RO-07-1: helper summaries and counterexample synthesis ----

#[test]
fn summaries_and_synthesized_counterexamples_stay_sound() {
    let d = work();
    let v = findings(&d, "w5t_ro07_1.sm", &[]);
    let get = |scope: &str, kind: &str| {
        let f: Vec<_> = v["findings"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|f| f["scope"] == scope && f["kind"] == kind)
            .collect();
        assert_eq!(f.len(), 1, "{scope} {kind}: {v}");
        (
            f[0]["verdict"].as_str().unwrap().to_string(),
            f[0]["method"].as_str().unwrap().to_string(),
            f[0]["witness"].as_str().unwrap_or("").to_string(),
            f[0]["detail"].as_str().unwrap().to_string(),
        )
    };
    // A pure recursive helper is summarized by its return type: an
    // exhaustive match on its result is proved...
    let (verdict, method, _, _) = get("fn classify", "match-fallthrough");
    assert_eq!((verdict.as_str(), method.as_str()), ("proved", "sym-sum"));
    // ...but a law about its value is not: the summary admits a failure, and
    // the candidate synthesized from it fails in the VM.
    let (verdict, method, w, detail) = get("fn bad_positive_count", "ensures");
    assert_eq!(
        (verdict.as_str(), method.as_str(), w.as_str()),
        ("refuted", "sym-sum", "([])")
    );
    assert!(detail.contains("bounded synthesis") && detail.contains("replayed in the VM"));
    // A stateful helper (PRNG) is never summarized.
    let (verdict, method, _, detail) = get("fn noisy_caller", "ensures");
    assert_eq!(verdict, "unknown", "{detail}");
    assert_ne!(method, "sym-sum");
    // A collection counterexample is constructed and VM-validated.
    let (verdict, _, w, _) = get("fn vertices", "assert");
    assert_eq!((verdict.as_str(), w.as_str()), ("refuted", "(Poly([]))"));
    // RO-07-1b: the loop-carried fact the havoc lost (n == index) is now a
    // checked candidate invariant, so the former spurious failure is proved.
    let (verdict, method, _, detail) = get("fn spurious", "assert");
    assert_eq!(
        (verdict.as_str(), method.as_str()),
        ("proved", "sym-inv"),
        "{detail}"
    );
    assert!(detail.contains("checked candidate invariants"), "{detail}");
    // The certificate re-checks the summaries (re-explored under sym-sum) and
    // replays the synthesized witnesses; a forged witness is rejected.
    let cert = certify(&d, "w5t_ro07_1.sm", "r1.proof", &[]);
    let o = verify(&d, "w5t_ro07_1.sm", "r1.proof");
    assert!(o.status.success(), "{}", text(&o));
    let forged = reseal(&cert, |b| b.replacen("Poly([])", "Poly([1])", 1));
    assert_ne!(forged, cert);
    fs::write(d.join("forged.proof"), forged).unwrap();
    let o = verify(&d, "w5t_ro07_1.sm", "forged.proof");
    assert!(!o.status.success(), "forged collection witness accepted");
    // Relabelling a sym-sum proof as sym-abs makes the checker re-explore
    // without summaries, which does not reproduce the proof.
    let relabeled = reseal(&cert, |b| b.replace("\tsym-sum\t", "\tsym-abs\t"));
    assert_ne!(relabeled, cert);
    fs::write(d.join("relabeled.proof"), relabeled).unwrap();
    let o = verify(&d, "w5t_ro07_1.sm", "relabeled.proof");
    assert!(!o.status.success(), "sym-sum proof accepted as sym-abs");
}

// ---- SEP-W5T / RO-07-1b/c: checked loop invariants, bounded search ----

#[test]
fn checked_loop_invariants_and_bounded_search_stay_sound() {
    let d = work();
    let v = findings(&d, "w5t_ro07_1b.sm", &[]);
    let get = |scope: &str| {
        let f: Vec<_> = v["findings"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|f| f["scope"] == scope && f["kind"] == "assert")
            .collect();
        assert_eq!(f.len(), 1, "{scope}: {v}");
        (
            f[0]["verdict"].as_str().unwrap().to_string(),
            f[0]["method"].as_str().unwrap().to_string(),
            f[0]["witness"].as_str().unwrap_or("").to_string(),
            f[0]["detail"].as_str().unwrap().to_string(),
        )
    };
    // Loop-carried facts proved with checked, inductive candidates.
    for scope in ["fn counted", "fn nested"] {
        let (verdict, method, _, detail) = get(scope);
        assert_eq!(
            (verdict.as_str(), method.as_str()),
            ("proved", "sym-inv"),
            "{scope}: {detail}"
        );
    }
    // A fact true at entry but not preserved is never assumed: refuted by a
    // VM-replayed candidate.
    let (verdict, _, w, _) = get("fn entry_only");
    assert_eq!((verdict.as_str(), w.as_str()), ("refuted", "([0])"));
    // S12 P2: modular 32-bit affine relation (d == 2 * i) is now proved by
    // checked affine loop invariants (`sym-inv-aff`).
    let (verdict, method, _, detail) = get("fn doubled");
    assert_eq!(
        (verdict.as_str(), method.as_str()),
        ("proved", "sym-inv-aff"),
        "{detail}"
    );
    assert!(
        detail.contains("checked modular affine invariants"),
        "{detail}"
    );
    // Non-default elements and a map with an entry, found by the bounded
    // search and replayed in the VM.
    let (verdict, _, w, detail) = get("fn nonneg");
    assert_eq!(
        (verdict.as_str(), w.as_str()),
        ("refuted", "([-1])"),
        "{detail}"
    );
    assert!(detail.contains("bounded candidate search"), "{detail}");
    let (verdict, _, w, _) = get("fn lookup");
    assert_eq!((verdict.as_str(), w.as_str()), ("refuted", "({0: 0})"));
    // The certificate re-checks every invariant query (re-explored under
    // sym-inv) and replays the witnesses.
    let cert = certify(&d, "w5t_ro07_1b.sm", "r1b.proof", &[]);
    let o = verify(&d, "w5t_ro07_1b.sm", "r1b.proof");
    assert!(o.status.success(), "{}", text(&o));
    // A sym-inv proof relabelled sym-abs is re-explored without invariants
    // and does not re-check; a forged map witness does not fail in the VM.
    let relabeled = reseal(&cert, |b| b.replace("\tsym-inv\t", "\tsym-abs\t"));
    assert_ne!(relabeled, cert);
    fs::write(d.join("relabeled.proof"), relabeled).unwrap();
    let o = verify(&d, "w5t_ro07_1b.sm", "relabeled.proof");
    assert!(!o.status.success(), "sym-inv proof accepted as sym-abs");
    let forged = reseal(&cert, |b| b.replacen("{0: 0}", "{0: 5}", 1));
    assert_ne!(forged, cert);
    fs::write(d.join("forged.proof"), forged).unwrap();
    let o = verify(&d, "w5t_ro07_1b.sm", "forged.proof");
    assert!(!o.status.success(), "forged map witness accepted");
}

// ---- SEP-W5 S11 / RO-07-1: helper ensures reuse (sym-ens) ----

#[test]
fn proved_helper_contracts_are_reused_soundly() {
    let d = work();
    let v = findings(&d, "w5t_s11_ens.sm", &[]);
    let get = |scope: &str| {
        let f: Vec<_> = v["findings"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|f| f["scope"] == scope && f["kind"] == "assert")
            .collect();
        assert_eq!(f.len(), 1, "{scope}: {v}");
        (
            f[0]["verdict"].as_str().unwrap().to_string(),
            f[0]["method"].as_str().unwrap().to_string(),
            f[0]["detail"].as_str().unwrap().to_string(),
        )
    };
    // The callers' asserts follow from the helpers' proved contracts (with
    // and without requires; half's by exhaustive enumeration).
    for scope in ["fn total", "fn pre_trap"] {
        let (verdict, method, detail) = get(scope);
        assert_eq!(
            (verdict.as_str(), method.as_str()),
            ("proved", "sym-ens"),
            "{scope}: {detail}"
        );
    }
    // More than the contract says, a false contract and a reassigned
    // parameter: never proved.
    assert_eq!(get("fn bad_weak").0, "refuted");
    assert_eq!(get("fn bad_subst").0, "refuted");
    let (verdict, _, detail) = get("fn bad_false");
    assert_eq!(verdict, "unknown", "{detail}");
    for f in v["findings"].as_array().unwrap() {
        let scope = f["scope"].as_str().unwrap();
        assert!(
            !(scope.starts_with("fn bad_") && f["verdict"] == "proved" && f["kind"] == "assert"),
            "{f}"
        );
    }
    let cert = certify(&d, "w5t_s11_ens.sm", "ens.proof", &[]);
    let o = verify(&d, "w5t_s11_ens.sm", "ens.proof");
    assert!(o.status.success(), "{}", text(&o));
    // The checker derives the reusable contracts from the certificate: with
    // bucket's ensures claims withdrawn, total's sym-ens claim does not
    // re-check; nor does a sym-ens proof relabelled sym-sum.
    let withdrawn = reseal(&cert, |b| {
        b.lines()
            .map(|l| {
                if l.starts_with("p\tfn bucket\t") {
                    l.replacen("\tproved\tsym-sat\t", "\tunknown\tsym-sat\t", 1)
                } else {
                    l.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
            + "\n"
    });
    assert_ne!(withdrawn, cert);
    fs::write(d.join("withdrawn.proof"), withdrawn).unwrap();
    let o = verify(&d, "w5t_s11_ens.sm", "withdrawn.proof");
    assert!(
        !o.status.success(),
        "sym-ens accepted without the helper's proof"
    );
    let relabeled = reseal(&cert, |b| b.replace("\tsym-ens\t", "\tsym-sum\t"));
    assert_ne!(relabeled, cert);
    fs::write(d.join("relabeled_ens.proof"), relabeled).unwrap();
    let o = verify(&d, "w5t_s11_ens.sm", "relabeled_ens.proof");
    assert!(!o.status.success(), "sym-ens proof accepted as sym-sum");
}

// ---- SEP-W5 S11 / RO-07-1: closure witnesses from the program's lambdas ----

#[test]
fn closure_witnesses_use_typed_program_lambdas() {
    let d = work();
    let v = findings(&d, "w5t_s11_closure.sm", &[]);
    let get = |scope: &str| {
        let f: Vec<_> = v["findings"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|f| f["scope"] == scope && f["kind"] == "assert")
            .collect();
        assert_eq!(f.len(), 1, "{scope}: {v}");
        (
            f[0]["verdict"].as_str().unwrap().to_string(),
            f[0]["witness"].as_str().unwrap_or("").to_string(),
            f[0]["detail"].as_str().unwrap().to_string(),
        )
    };
    // A program lambda as the closure argument, and a captured value the
    // failure needs; both replayed in the VM.
    let (verdict, w, _) = get("fn apply");
    assert_eq!(
        (verdict.as_str(), w.as_str()),
        ("refuted", "(closure __closure_4smain_0(7), 0)")
    );
    let (verdict, w, _) = get("fn at_zero");
    assert_eq!(
        (verdict.as_str(), w.as_str()),
        ("refuted", "(closure __closure_4smain_0(64))")
    );
    // No program lambda of the exact type. Use an admitted construction.
    let (verdict, w, _) = get("fn pred");
    assert_eq!(verdict, "refuted");
    assert!(w.starts_with("construct-v1|") && w.ends_with(", 3)"), "{w}");
    let cert = certify(&d, "w5t_s11_closure.sm", "cl.proof", &[]);
    let o = verify(&d, "w5t_s11_closure.sm", "cl.proof");
    assert!(o.status.success(), "{}", text(&o));
    // Forged: an unknown lambda, a capture that does not fail, and a lambda
    // of another closure type.
    for (name, forged) in [
        (
            "fake.proof",
            reseal(&cert, |b| {
                b.replace(
                    "closure __closure_4smain_0(64)",
                    "closure __closure_9fake_0(64)",
                )
            }),
        ),
        (
            "capture.proof",
            reseal(&cert, |b| {
                b.replace(
                    "closure __closure_4smain_0(64)",
                    "closure __closure_4smain_0(63)",
                )
            }),
        ),
        (
            "typed.proof",
            reseal(&cert, |b| {
                b.lines()
                    .map(|l| {
                        if l.starts_with("p\tfn pred\t") && l.contains("\tconstruct-v1\t") {
                            let c: Vec<&str> = l.split('\t').collect();
                            format!(
                                "p\tfn pred\t{}\trefuted\tsym-abs\t(closure __closure_4smain_0(0), 3)\tforged",
                                c[2]
                            )
                        } else {
                            l.to_string()
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
                    + "\n"
            }),
        ),
    ] {
        assert_ne!(forged, cert, "{name}");
        fs::write(d.join(name), forged).unwrap();
        let o = verify(&d, "w5t_s11_closure.sm", name);
        assert!(!o.status.success(), "{name} accepted");
    }
}

#[test]
fn constructive_closures_replay_only_canonical_admitted_failures() {
    let d = work();
    let src = "w5u_construct.sm";
    for opts in [
        &[][..],
        &["--opt-level", "O1", "--cost-model", "calibrated-v3"],
    ] {
        let cert = certify(&d, src, "c.proof", opts);
        assert_eq!(cert, certify(&d, src, "repeat.proof", opts));
        let o = verify(&d, src, "c.proof");
        assert!(o.status.success(), "{}", text(&o));
        let o = smc(
            &d,
            &["contracts-run", src, "c.proof", "--check-equivalence"],
        );
        assert!(
            o.status.success() && text(&o).contains("equivalence checked: identical result"),
            "{}",
            text(&o)
        );
        assert!(!cert
            .lines()
            .any(|l| l.starts_with("p\tprogram\t") && l.contains("construct-v1")));
        for name in [
            "varying",
            "affine",
            "paired",
            "many",
            "captured",
            "constrained",
        ] {
            assert!(
                cert.lines()
                    .any(|l| l.starts_with(&format!("p\tfn {name}\t"))
                        && l.contains("\trefuted\tconstruct-v1\tconstruct-v1|")),
                "{cert}"
            );
        }
        assert!(
            cert.lines()
                .any(|l| l.starts_with("p\tfn repeated\t") && l.contains("\tunknown\t")),
            "{cert}"
        );
        assert!(
            cert.lines()
                .any(|l| l.starts_with("p\tfn unavailable\t") && l.contains("\tunknown\t")),
            "{cert}"
        );
        assert!(
            cert.lines()
                .any(|l| l.starts_with("p\tfn excluded\t") && !l.contains("\trefuted\t")),
            "{cert}"
        );
        assert!(
            cert.lines()
                .any(|l| l.starts_with("p\tfn impossible\t") && !l.contains("\trefuted\t")),
            "{cert}"
        );
        let line = cert
            .lines()
            .find(|l| l.starts_with("p\tfn varying\t"))
            .unwrap();
        let witness = line.split('\t').nth(5).unwrap();
        let fields: Vec<_> = witness.split('|').collect();
        let swap = cert
            .lines()
            .find(|l| l.starts_with("p\tfn constrained\t") && l.contains("construct-v1"))
            .unwrap()
            .split('\t')
            .nth(5)
            .unwrap();
        for edited in [
            format!("{line}\n{line}"),
            line.replace(witness, swap),
            line.replace("\trefuted\t", "\tproved\t"),
            line.replace("\trefuted\t", "\tunknown\t"),
            line.replace("\tconstruct-v1\t", "\tsym-abs\t"),
            line.replace("fn varying", "fn repeated"),
            line.replace(witness, &witness.replace(fields[1], "sha256:0")),
            line.replace(
                witness,
                &witness.replace(&format!("|{}|{}|", fields[3], fields[4]), "|0|0|"),
            ),
            line.replace(witness, &witness.replacen('|', "|18446744073709551616|", 1)),
            line.replace(witness, &witness.replace("closure ", "closure impostor")),
            line.replace(witness, &witness.replace("(7)", "(6)")),
            line.replace(witness, &format!("{witness}|fn fake() {{ return; }}")),
        ] {
            assert_ne!(line, edited);
            let forged = reseal(&cert, |s| s.replace(line, &edited));
            fs::write(d.join("c.proof"), forged).unwrap();
            let o = verify(&d, src, "c.proof");
            assert!(!o.status.success(), "accepted {edited}");
        }
    }
    let tiny = findings(&d, src, &["--max-steps", "1"]);
    assert_eq!(of(&tiny, "fn varying", "unknown").len(), 1, "{tiny}");
    // Forged construct-v1 claim under --max-steps 1 must be rejected.
    let tiny_cert = certify(&d, src, "tiny.proof", &["--max-steps", "1"]);
    let full_cert = certify(&d, src, "full.proof", &[]);
    let full_varying = full_cert
        .lines()
        .find(|l| l.starts_with("p\tfn varying\t"))
        .unwrap();
    let tiny_varying = tiny_cert
        .lines()
        .find(|l| l.starts_with("p\tfn varying\t"))
        .unwrap();
    let forged_tiny = reseal(&tiny_cert, |s| s.replace(tiny_varying, full_varying));
    fs::write(d.join("tiny_forged.proof"), forged_tiny).unwrap();
    fs::copy(d.join("tiny.proof.rup"), d.join("tiny_forged.proof.rup")).unwrap();
    let o = verify(&d, src, "tiny_forged.proof");
    assert!(
        !o.status.success(),
        "accepted construct-v1 under max-steps=1"
    );
}

#[test]
fn checker_rejects_forged_own_requires_foreign_summarized_and_malformed_rup() {
    let d = work();
    let src = "s12_soundness_repro.sm";
    fs::write(
        d.join(src),
        r#"
fn leaf(x: i32) -> i32
    requires(x != 999)
{
    assert(x > 0);
    return x;
}

fn mid(x: i32) -> i32 {
    if x > 0 {
        return mid(x - 1);
    }
    assert(x == 0);
    return leaf(x);
}

fn top(x: i32) -> i32
    requires(x > 0)
{
    let a = leaf(1);
    let b = mid(x);
    assert(x > 0);
    return a + b;
}

fn evil(y: i32) -> i32 {
    assert(y == 0);
    return y;
}

fn finite_req(b: bool) -> bool
    requires(b)
{
    assert(b);
    return b;
}

fn main() { return; }
"#,
    )
    .unwrap();
    let cert = certify(&d, src, "orig.proof", &[]);
    let orig_rup = fs::read_to_string(d.join("orig.proof.rup")).unwrap();
    let o = verify(&d, src, "orig.proof");
    assert!(o.status.success(), "{}", text(&o));

    let site_of = |fn_name: &str, kind: &str| -> usize {
        cert.lines()
            .filter(|l| l.starts_with("s\t"))
            .map(|l| l.split('\t').collect::<Vec<_>>())
            .find(|c| c[2] == fn_name && c[4] == kind)
            .unwrap()[1]
            .parse()
            .unwrap()
    };
    let top_req = site_of("top", "requires");
    let top_assert = site_of("top", "assert");
    let mid_assert = site_of("mid", "assert");
    let leaf_assert = site_of("leaf", "assert");
    let evil_assert = site_of("evil", "assert");
    let finite_req_site = site_of("finite_req", "requires");

    // `top` must genuinely use `sym-sum` (because `mid` is recursive), and
    // must NEVER credit `leaf`'s assert as proved under `fn top`.
    let top_claim = cert
        .lines()
        .find(|l| l.starts_with(&format!("p\tfn top\t{top_assert}\tproved\t")))
        .unwrap_or_else(|| panic!("expected proved top assert in:\n{cert}"));
    let top_method = top_claim.split('\t').nth(4).unwrap();
    assert_eq!(top_method, "sym-sum", "{cert}");
    assert!(
        !cert
            .lines()
            .any(|l| l.starts_with(&format!("p\tfn top\t{leaf_assert}\tproved\t"))),
        "prover credited transitively summarized foreign site:\n{cert}"
    );
    assert!(
        cert.lines()
            .any(|l| l.starts_with("p\tfn finite_req\t") && l.contains("\tproved\teval-enum\t")),
        "expected eval-enum proof for finite_req:\n{cert}"
    );

    let reseal_with_rup = |body_edit: &dyn Fn(&str) -> String, rup: &str| {
        let rup_hash = sm_format::sha256::sha256_prefixed_hex(rup.as_bytes());
        reseal(&cert, |b| {
            let replaced: String = b
                .lines()
                .map(|l| {
                    if l.starts_with("proofs ") {
                        format!("proofs {rup_hash}\n")
                    } else {
                        format!("{l}\n")
                    }
                })
                .collect();
            body_edit(&replaced)
        })
    };

    let drop_top_site = |b: &str, idx: usize| -> String {
        let prefix = format!("p\tfn top\t{idx}\t");
        b.lines()
            .filter(|l| !l.starts_with(&prefix))
            .map(|l| format!("{l}\n"))
            .collect()
    };

    let dup_rup = format!("{orig_rup}scope fn top\nsat\nend\n");
    let trail_rup = orig_rup.replacen("\nend\n", "\ngarbage trailing record\nend\n", 1);
    let huge_rup = orig_rup.replacen("unsat ", "unsat 999999999999999999\n# ", 1);

    let cases: Vec<(&str, String, String, &str)> = vec![
        (
            "own_requires_proved_sym",
            reseal_with_rup(
                &|b| format!("{b}p\tfn top\t{top_req}\tproved\t{top_method}\t-\tforged_req\n"),
                &orig_rup,
            ),
            orig_rup.clone(),
            "does not re-check",
        ),
        (
            "own_requires_proved_enum",
            reseal_with_rup(
                &|b| {
                    format!(
                        "{b}p\tfn finite_req\t{finite_req_site}\tproved\teval-enum\t-\tforged_enum_req\n"
                    )
                },
                &orig_rup,
            ),
            orig_rup.clone(),
            "does not re-check",
        ),
        (
            "unvisited_foreign_proved",
            reseal_with_rup(
                &|b| format!("{b}p\tfn top\t{evil_assert}\tproved\t{top_method}\t-\tforged_evil\n"),
                &orig_rup,
            ),
            orig_rup.clone(),
            "does not re-check",
        ),
        (
            "direct_summarized_foreign_proved",
            reseal_with_rup(
                &|b| {
                    let base = drop_top_site(b, mid_assert);
                    format!(
                        "{base}p\tfn top\t{mid_assert}\tproved\tsym-sum\t-\tforged_direct_sum\n"
                    )
                },
                &orig_rup,
            ),
            orig_rup.clone(),
            "does not re-check",
        ),
        (
            "transitive_summarized_foreign_proved",
            reseal_with_rup(
                &|b| {
                    let base = drop_top_site(b, leaf_assert);
                    format!(
                        "{base}p\tfn top\t{leaf_assert}\tproved\tsym-sum\t-\tforged_trans_sum\n"
                    )
                },
                &orig_rup,
            ),
            orig_rup.clone(),
            "does not re-check",
        ),
        (
            "duplicate_symbolic_claim",
            reseal_with_rup(&|b| format!("{b}{top_claim}\n"), &orig_rup),
            orig_rup.clone(),
            "duplicate claim",
        ),
        (
            "duplicate_scope_section_rup",
            reseal_with_rup(&|b| b.to_string(), &dup_rup),
            dup_rup,
            "no proofs for scope",
        ),
        (
            "trailing_rup_records",
            reseal_with_rup(&|b| b.to_string(), &trail_rup),
            trail_rup,
            "trailing proof records",
        ),
        (
            "untrusted_huge_rup_len",
            reseal_with_rup(&|b| b.to_string(), &huge_rup),
            huge_rup,
            "exceeds bound",
        ),
    ];

    for (name, bad_cert, bad_rup, expected_msg) in cases {
        fs::write(d.join(format!("{name}.proof")), bad_cert).unwrap();
        fs::write(d.join(format!("{name}.proof.rup")), bad_rup).unwrap();
        let o = verify(&d, src, &format!("{name}.proof"));
        let out = text(&o);
        assert!(
            !o.status.success() && out.contains(expected_msg),
            "soundness forgery '{name}' not rejected with '{expected_msg}': {out}"
        );
    }
}

#[test]
fn p2_affine_invariants_late_witnesses_sqrt_monotone_and_induction() {
    let d = work();
    let src = "s12_p2_suite.sm";
    fs::write(
        d.join(src),
        r#"
// 1. Modular 32-bit affine loop invariants (`sym-inv-aff`).
fn doubled(xs: Sequence(i32)) -> i32 {
    let mut i = 0;
    let mut d = 0;
    for x in xs {
        i = i + 1;
        d = d + 2;
    }
    assert(d == 2 * i);
    return d;
}

fn shifted(xs: Sequence(i32)) -> i32 {
    let mut i = 0;
    let mut j = 5;
    for x in xs {
        i = i + 1;
        j = j + 1;
    }
    assert(j == i + 5);
    return j;
}

// Honest nonlinear limit: stays unknown (not falsely proved).
fn quadratic(xs: Sequence(i32)) -> i32 {
    let mut i = 0;
    let mut s = 0;
    for x in xs {
        s = s + 2 * i + 1;
        i = i + 1;
    }
    assert(s == i * i);
    return s;
}

// 2. Late threshold bug (only fails at k == 6, literal 5 + 1): refuted via VM replay.
fn bad_late(k: i32) -> i32 {
    let mut a = 0;
    let mut b = 0;
    while b < k {
        if b == 5 {
            a = a + 7;
        }
        b = b + 1;
    }
    assert(a <= b);
    return a;
}

// 3. Sound IEEE-754 sqrt monotonicity + negative controls.
fn sqrt_monotone(a: f64, b: f64) -> bool
    requires(a >= 0.0 && a <= b)
    ensures(result)
{
    return sqrt(a) <= sqrt(b);
}

fn bad_sqrt_monotone_neg(a: f64, b: f64) -> bool
    requires(a <= b)
    ensures(result)
{
    return sqrt(a) <= sqrt(b);
}

// 4. Well-founded recursive contract induction (`sym-ind`) + negative controls.
// Truly unbounded (`n < 2147483647` > 2^20 domain cap) exercises `sym-ind`.
fn rec_count(n: i32) -> i32
    requires(n >= 0 && n < 2147483647)
    ensures(result >= 0 && result <= n)
{
    if n == 0 {
        return 0;
    }
    let r = rec_count(n - 1);
    return r + 1;
}

fn bad_rec_nondec(n: i32) -> i32
    ensures(result == 42)
{
    return bad_rec_nondec(n);
}

fn bad_rec_no_lower(n: i32) -> i32
    ensures(result >= 0)
{
    if n == 0 {
        return 0;
    }
    return bad_rec_no_lower(n - 1);
}

fn bad_rec_step(n: i32) -> i32
    requires(n >= 0 && n < 2147483647)
    ensures(result >= 0)
{
    if n == 0 {
        return 0;
    }
    return bad_rec_step(n - 1) - 1;
}

fn bad_rec_partial_ensures(n: i32) -> i32
    requires(n >= 0 && n < 2147483647)
    ensures(result >= 0)
    ensures(result >= 10)
{
    if n == 0 {
        return 0;
    }
    return bad_rec_partial_ensures(n - 1) - 1;
}

fn rec_helper(x: i32) -> i32 {
    assert(x >= 0);
    return x;
}

// Shallow self-recursion with a foreign callee site: `sym-sat` runs first and
// proves BOTH own ensures and the foreign helper site without `sym-ind`
// hijacking it (R3 F1 regression guard).
fn rec_shallow_with_helper(n: i32) -> i32
    requires(n >= 0 && n < 2147483647)
    ensures(result >= 0)
{
    let y = rec_helper(n);
    if n == 1 {
        return rec_shallow_with_helper(0);
    }
    return y;
}

fn main() { return; }
"#,
    )
    .unwrap();

    let v = findings(&d, src, &[]);
    let all_of = |scope: &str| -> Vec<&serde_json::Value> {
        v["findings"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|f| f["scope"] == scope)
            .collect()
    };
    let one = |scope: &str| {
        let rows = all_of(scope);
        assert_eq!(rows.len(), 1, "{scope}: {v}");
        (
            rows[0]["verdict"].as_str().unwrap().to_string(),
            rows[0]["method"].as_str().unwrap().to_string(),
            rows[0]["witness"].as_str().unwrap_or("").to_string(),
        )
    };

    assert_eq!(
        one("fn doubled"),
        ("proved".into(), "sym-inv-aff".into(), String::new())
    );
    assert_eq!(
        one("fn shifted"),
        ("proved".into(), "sym-inv-aff".into(), String::new())
    );
    assert_eq!(one("fn quadratic").0, "unknown");
    assert_eq!(one("fn bad_late").0, "refuted");
    assert_eq!(one("fn bad_late").2, "(6)");
    assert_eq!(
        one("fn sqrt_monotone"),
        ("proved".into(), "sym-sat".into(), String::new())
    );
    assert_eq!(one("fn bad_sqrt_monotone_neg").0, "refuted");
    let rec_rows = all_of("fn rec_count");
    assert_eq!(rec_rows.len(), 2, "rec_count has 2 return ensures: {v}");
    for row in rec_rows {
        assert_eq!(row["verdict"], "proved", "{row}");
        assert_eq!(row["method"], "sym-ind", "{row}");
    }
    assert_eq!(one("fn bad_rec_nondec").0, "unknown");
    let nolow = all_of("fn bad_rec_no_lower");
    assert!(
        nolow.iter().any(|r| r["verdict"] == "unknown"),
        "recursive branch without lower bound must stay unknown: {nolow:?}"
    );
    let step_rows = all_of("fn bad_rec_step");
    assert!(
        step_rows.iter().any(|r| r["verdict"] == "refuted"),
        "bad_rec_step inductive branch must be refuted: {step_rows:?}"
    );
    let partial_rows = all_of("fn bad_rec_partial_ensures");
    assert!(
        partial_rows.iter().any(|r| r["verdict"] == "refuted"),
        "bad_rec_partial_ensures must refute failing ensures: {partial_rows:?}"
    );
    assert!(
        partial_rows.iter().all(|r| r["verdict"] != "proved"),
        "simultaneous sym-ind must never prove any ensures when another fails: {partial_rows:?}"
    );

    // R3 F1 regression guard: shallow self-recursion with foreign callee site
    // must be proved by exact `sym-sat` for BOTH own ensures and foreign helper.
    let shallow_rows = all_of("fn rec_shallow_with_helper");
    assert!(
        shallow_rows.len() >= 2
            && shallow_rows
                .iter()
                .all(|r| r["verdict"] == "proved" && r["method"] == "sym-sat")
            && shallow_rows.iter().any(|r| r["function"] == "rec_helper"),
        "sym-sat must prove shallow recursion and foreign callee: {shallow_rows:?}"
    );

    let cert = certify(&d, src, "p2.proof", &[]);
    let o = verify(&d, src, "p2.proof");
    assert!(o.status.success(), "{}", text(&o));

    // Relabelling `sym-inv-aff` -> `sym-inv` or `sym-ind` -> `sym-abs` must be rejected.
    fs::copy(d.join("p2.proof.rup"), d.join("relabel_aff.proof.rup")).unwrap();
    fs::write(
        d.join("relabel_aff.proof"),
        reseal(&cert, |b| b.replace("\tsym-inv-aff\t", "\tsym-inv\t")),
    )
    .unwrap();
    assert!(!verify(&d, src, "relabel_aff.proof").status.success());

    fs::copy(d.join("p2.proof.rup"), d.join("relabel_ind.proof.rup")).unwrap();
    fs::write(
        d.join("relabel_ind.proof"),
        reseal(&cert, |b| b.replace("\tsym-ind\t", "\tsym-abs\t")),
    )
    .unwrap();
    assert!(!verify(&d, src, "relabel_ind.proof").status.success());

    // R3 F6 negative `sym-ind` forgery vectors:
    // (1) Forging `sym-ind` on a non-recursive function (`doubled`) -> rejected.
    fs::copy(d.join("p2.proof.rup"), d.join("forge_ind_nonrec.proof.rup")).unwrap();
    fs::write(
        d.join("forge_ind_nonrec.proof"),
        reseal(&cert, |b| {
            b.replacen("\tproved\tsym-inv-aff\t", "\tproved\tsym-ind\t", 1)
        }),
    )
    .unwrap();
    assert!(!verify(&d, src, "forge_ind_nonrec.proof").status.success());

    // (2) Forging `sym-ind` claiming one `ensures` proved on `bad_rec_partial_ensures` -> rejected.
    let partial_site: usize = cert
        .lines()
        .find_map(|l| {
            let c: Vec<_> = l.split('\t').collect();
            (c.first() == Some(&"s")
                && c.get(2) == Some(&"bad_rec_partial_ensures")
                && c.get(4) == Some(&"ensures"))
            .then(|| c[1].parse().ok())
            .flatten()
        })
        .expect("bad_rec_partial_ensures ensures site");
    fs::copy(
        d.join("p2.proof.rup"),
        d.join("forge_ind_partial.proof.rup"),
    )
    .unwrap();
    fs::write(
        d.join("forge_ind_partial.proof"),
        reseal(&cert, |b| {
            b.lines()
                .map(|l| {
                    if l.starts_with(&format!("p\tfn bad_rec_partial_ensures\t{partial_site}\tunknown\t")) {
                        format!("p\tfn bad_rec_partial_ensures\t{partial_site}\tproved\tsym-ind\t-\tforged\n")
                    } else {
                        format!("{l}\n")
                    }
                })
                .collect()
        }),
    )
    .unwrap();
    assert!(!verify(&d, src, "forge_ind_partial.proof").status.success());

    // (3) Forging `sym-ind` claiming a foreign callee site (`rec_helper`) proved in `fn rec_count` -> rejected.
    let helper_site: usize = cert
        .lines()
        .find_map(|l| {
            let c: Vec<_> = l.split('\t').collect();
            (c.first() == Some(&"s") && c.get(2) == Some(&"rec_helper"))
                .then(|| c[1].parse().ok())
                .flatten()
        })
        .expect("rec_helper site");
    fs::copy(
        d.join("p2.proof.rup"),
        d.join("forge_ind_foreign.proof.rup"),
    )
    .unwrap();
    fs::write(
        d.join("forge_ind_foreign.proof"),
        reseal(&cert, |b| {
            format!("{b}p\tfn rec_count\t{helper_site}\tproved\tsym-ind\t-\tforged_foreign\n")
        }),
    )
    .unwrap();
    assert!(!verify(&d, src, "forge_ind_foreign.proof").status.success());

    // User-defined `sqrt` shadowing must NEVER inherit builtin monotonicity.
    let shadow_src = "s12_p2_shadow_sqrt.sm";
    fs::write(
        d.join(shadow_src),
        r#"
fn sqrt(x: f64) -> f64 {
    return 0.0 - x;
}
fn shadowed_sqrt_not_monotone(a: f64, b: f64) -> bool
    requires(a >= 0.0 && a <= b)
    ensures(result)
{
    return sqrt(a) <= sqrt(b);
}
fn main() { return; }
"#,
    )
    .unwrap();
    let sv = findings(&d, shadow_src, &[]);
    let srows: Vec<_> = sv["findings"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["scope"] == "fn shadowed_sqrt_not_monotone")
        .collect();
    assert_eq!(srows.len(), 1, "{sv}");
    assert_eq!(srows[0]["verdict"], "refuted", "{sv}");

    // Negative IEEE-754 rounding-tie controls (strict monotonicity & converse
    // must NEVER be proved; run once in findings to keep test runtime bounded).
    let neg_sqrt_src = "s12_p2_neg_sqrt.sm";
    fs::write(
        d.join(neg_sqrt_src),
        r#"
fn bad_sqrt_strict(a: f64, b: f64) -> bool
    requires(a >= 0.0 && a < b)
    ensures(result)
{
    return sqrt(a) < sqrt(b);
}
fn bad_sqrt_converse(a: f64, b: f64) -> bool
    requires(a >= 0.0 && b >= 0.0 && sqrt(a) <= sqrt(b))
    ensures(result)
{
    return a <= b;
}
fn main() { return; }
"#,
    )
    .unwrap();
    let nv = findings(&d, neg_sqrt_src, &[]);
    for scope in ["fn bad_sqrt_strict", "fn bad_sqrt_converse"] {
        let rows: Vec<_> = nv["findings"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|f| f["scope"] == scope)
            .collect();
        assert_eq!(rows.len(), 1, "{scope}: {nv}");
        assert_ne!(rows[0]["verdict"], "proved", "{scope}: {nv}");
    }
}
