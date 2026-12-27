//! SAPA-DAIX (#2136): all 78 original study probes, pinned byte for byte.
//!
//! Files under `tests/fixtures/sapa_daix/`:
//! - the probes, checked raw (CRLF included) against `ORIGINAL_MANIFEST.sha256`;
//! - `expected.json`: one row per probe with its expected result and `source`;
//! - `reference_study.json`: stdout the original study observed;
//! - `reference_s12.json`: compile results and outcomes of SEP-W5 S12;
//! - `derived.json`: stdout worked out from the probe source, with the reason,
//!   before it was compared with the compiler.
//!
//! `expected.json` alone proves nothing: every row must agree with S12, and
//! `study` and `derived` rows must also equal their own file. `snapshot` marks
//! a result nothing independent confirms; `why` gives the reason. S12 recorded
//! neither the stderr text of failing runs nor the position of compile errors,
//! so those parts of `expected.json` are snapshots in every row.
//!
//! Every compiling probe is verified and run at O0 and O1. Its output is taken
//! twice: from the CLI, which stops at the default 100,000 Steps
//! (`over_default_steps` names the levels that hit that limit), and from the
//! verified in-process route with the S12 limit.
//!
//! Probes written as negatives for a gap that has since been closed now
//! compile (`*_neg_*` / `*_negative`). They keep their names and their bytes.
//!
//! Nothing is compiled or run before `admit` has accepted the whole fixture:
//! `observe` takes a `Probe`, only an admitted fixture hands one out, and `smc`
//! compiles a copy written from the admitted bytes, not the files on disk. This
//! holds for a single filtered test as well.

use serde_json::Value;
use sm_format::sha256::sha256_hex;
use sm_runtime_core::{ExecutionConfig, ExecutionContext, RuntimeQuotas};
use sm_verify::verify_semcode_token_with_quotas;
use sm_vm::run_verified_entry_semcode_collecting_hello_observations_with_config;
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

/// The sealed inputs. A probe cannot be swapped together with its manifest line,
/// nor a derived output together with its expected row.
const PINNED: [(&str, &str); 4] = [
    (
        "ORIGINAL_MANIFEST.sha256",
        "25aedf6754664545bcd5167444cb2b48e43c4eb69416b7786ca10a38ba4ad0dc",
    ),
    (
        "reference_s12.json",
        "e08327bc06c9c67258a0af5811360e1ceefad28bad47d72b05fc8fb9c36b1a0a",
    ),
    (
        "reference_study.json",
        "a859cbd454f8f49936bfb01cc84e9adc4019a9bfff500ae9a03c7d28d0da58b9",
    ),
    (
        "derived.json",
        "dbaa2e18fbbdc4a76442c2ce8818a8e6082341576c26a6fa04b13b0513174b0f",
    ),
];

/// The Step limit of the SEP-W5 S12 differential: every probe reaches its own outcome.
const S12_STEPS: u64 = 5_000_000;
const METRICS: &str = "{\"schema\":\"semantic.run.metrics/0.1\"";
const NO_FILE_HOST: &str = "ABI FsRead failure [Unavailable]: \
    host boundary does not provide this application operation";
const PRIV_ESCALATION: &str = "A07/A07_neg_priv_escalation.sm";

type Check = Result<(), String>;

fn ensure(ok: bool, message: impl FnOnce() -> String) -> Check {
    if ok {
        Ok(())
    } else {
        Err(message())
    }
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sapa_daix")
}

fn read(name: &str) -> String {
    std::fs::read_to_string(root().join(name)).unwrap()
}

fn rows() -> Vec<Value> {
    serde_json::from_str(&read("expected.json")).unwrap()
}

fn row(probe: &str) -> Value {
    rows().into_iter().find(|r| r["probe"] == probe).unwrap()
}

fn lines(text: &str) -> Vec<String> {
    text.lines().map(str::to_string).collect()
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .unwrap_or_else(|| panic!("not a list: {value}"))
        .iter()
        .map(|line| line.as_str().unwrap().to_string())
        .collect()
}

fn probe_id(row: &Value) -> &str {
    row["probe"].as_str().unwrap_or("")
}

// ---- Inventory: which probes exist, and their bytes ----

/// A probe ID is a relative path below the fixture root: plain names joined by
/// `/`. This rules out absolute paths, drive letters, `\`, `.` and `..`.
fn safe_id(id: &str) -> bool {
    let plain = |part: &str| {
        !part.is_empty()
            && part.bytes().any(|b| b != b'.')
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'.')
    };
    id.ends_with(".sm") && id.split('/').all(plain)
}

/// Every `.sm` file below `dir`, with its raw bytes. Links are not followed.
fn probes_on_disk(dir: &Path, prefix: &str, out: &mut BTreeMap<String, Vec<u8>>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let id = format!("{prefix}{}", entry.file_name().to_str().unwrap());
        let kind = entry.file_type().unwrap();
        assert!(!kind.is_symlink(), "{id}: links are not allowed");
        if kind.is_dir() {
            probes_on_disk(&entry.path(), &format!("{id}/"), out);
        } else if id.ends_with(".sm") {
            out.insert(id, std::fs::read(entry.path()).unwrap());
        }
    }
}

fn disk() -> BTreeMap<String, Vec<u8>> {
    let mut files = BTreeMap::new();
    probes_on_disk(&root(), "", &mut files);
    files
}

fn unique(what: &str, ids: Vec<String>) -> Result<BTreeSet<String>, String> {
    let mut set = BTreeSet::new();
    for id in ids {
        ensure(safe_id(&id), || format!("{what}: bad probe path '{id}'"))?;
        ensure(set.insert(id.clone()), || {
            format!("{what}: '{id}' is listed twice")
        })?;
    }
    ensure(set.len() == 78, || {
        format!("{what}: {} probes, expected 78", set.len())
    })?;
    Ok(set)
}

/// The manifest, the expected rows and the files on disk name the same 78
/// probes, and every file has the raw bytes of the manifest.
fn check_inventory(manifest: &str, rows: &[Value], files: &BTreeMap<String, Vec<u8>>) -> Check {
    let mut hashes = Vec::new();
    for line in manifest.lines() {
        let entry = line.split_once("  probes/");
        let (hash, id) = entry.ok_or_else(|| format!("manifest: bad line '{line}'"))?;
        hashes.push((id.to_string(), hash.to_string()));
    }
    let ids = |list: &[(String, String)]| list.iter().map(|(id, _)| id.clone()).collect();
    let listed = unique("manifest", ids(&hashes))?;
    let expected = unique(
        "expected.json",
        rows.iter().map(|r| probe_id(r).to_string()).collect(),
    )?;
    let found = unique("disk", files.keys().cloned().collect())?;
    for (what, set) in [("expected.json", &expected), ("disk", &found)] {
        let diff: Vec<_> = listed.symmetric_difference(set).collect();
        ensure(diff.is_empty(), || {
            format!("{what} and manifest differ: {diff:?}")
        })?;
    }
    for (id, hash) in &hashes {
        ensure(sha256_hex(&files[id]) == *hash, || {
            format!("{id}: bytes differ from the original")
        })?;
    }
    Ok(())
}

fn check_pinned(name: &str, bytes: &[u8]) -> Check {
    let (_, want) = PINNED.iter().find(|(pinned, _)| *pinned == name).unwrap();
    ensure(sha256_hex(bytes) == *want, || {
        format!("{name}: sealed file changed")
    })
}

// ---- Expectations: every row against the references ----

struct References {
    study: Value,
    s12: Value,
    derived: Value,
}

fn check_row_source(row: &Value, refs: &References) -> Check {
    let id = probe_id(row);
    let fields = row.as_object().ok_or("a row must be an object")?;
    for field in fields.keys() {
        let known = [
            "probe",
            "source",
            "why",
            "compile_error",
            "outcome",
            "stdout",
            "stderr",
            "over_default_steps",
        ];
        ensure(known.contains(&field.as_str()), || {
            format!("{id}: unknown field '{field}'")
        })?;
    }

    // S12 recorded every probe, so every row must agree with it.
    let s12 = refs.s12.as_array().ok_or("S12 rows")?;
    let mut recorded = s12.iter().filter(|r| r["probe"] == id);
    let s12 = recorded.next().ok_or_else(|| format!("{id}: not in S12"))?;
    ensure(recorded.next().is_none(), || format!("{id}: twice in S12"))?;
    let error = row["compile_error"].as_str();
    ensure(s12["compiles"] == error.is_none(), || {
        format!("{id}: compile result differs from S12")
    })?;
    if let Some(error) = error {
        // The row also pins the position: `at <offset>: <S12 text>`.
        let text = error
            .strip_prefix("at ")
            .and_then(|e| e.split_once(": "))
            .map(|(_, text)| text);
        ensure(text.is_some() && text == s12["error"].as_str(), || {
            format!("{id}: compile error differs from S12")
        })?;
    } else {
        for level in ["outcome_O0", "outcome_O1"] {
            ensure(
                row["outcome"].is_string() && row["outcome"] == s12[level],
                || format!("{id}: {level} differs from S12"),
            )?;
        }
    }

    // S12 did not record output, so a printed result needs another source.
    let ok = row["outcome"] == "ok";
    ensure(ok == row["stdout"].is_array(), || {
        format!("{id}: exactly the successful rows have stdout")
    })?;
    ensure((error.is_none() && !ok) == row["stderr"].is_array(), || {
        format!("{id}: exactly the failing runs have stderr")
    })?;
    let why = |value: &Value| value["why"].as_str().is_some_and(|w| !w.trim().is_empty());
    let source = row["source"].as_str().unwrap_or("");
    for (name, output) in [
        ("study", &refs.study[id]),
        ("derived", &refs.derived[id]["stdout"]),
    ] {
        // Also stops a row from hiding a disagreement behind a weaker source.
        ensure((source == name) == !output.is_null(), || {
            format!("{id}: source '{source}', but {name} says otherwise")
        })?;
        ensure(source != name || row["stdout"] == *output, || {
            format!("{id}: stdout differs from {name}")
        })?;
    }
    match source {
        "study" => Ok(()),
        "derived" => ensure(why(&refs.derived[id]), || format!("{id}: no derivation")),
        "s12" => ensure(!ok && (error.is_some() || why(row)), || {
            format!("{id}: S12 does not cover this result")
        }),
        "snapshot" => ensure(why(row), || format!("{id}: a snapshot needs a reason")),
        other => Err(format!("{id}: unknown source '{other}'")),
    }
}

/// Every row against its source, and no reference result left unused.
fn check_sources(rows: &[Value], refs: &References) -> Check {
    for row in rows {
        check_row_source(row, refs)?;
    }
    let s12 = refs.s12.as_array().map_or(0, Vec::len);
    ensure(s12 == 78, || format!("S12 has {s12} rows"))?;
    for (file, source) in [(&refs.study, "study"), (&refs.derived, "derived")] {
        let used = rows.iter().filter(|row| row["source"] == source).count();
        let listed = file.as_object().map_or(0, |entries| entries.len());
        ensure(listed == used, || {
            format!("{source}: {listed} results, {used} used")
        })?;
    }
    Ok(())
}

// ---- Admission: the whole fixture is checked before anything runs ----

/// Everything the checks read, exactly as it is on disk.
#[derive(Clone)]
struct Inputs {
    pinned: BTreeMap<&'static str, Vec<u8>>,
    rows: Vec<Value>,
    files: BTreeMap<String, Vec<u8>>,
}

fn inputs() -> Inputs {
    Inputs {
        pinned: PINNED
            .iter()
            .map(|(name, _)| (*name, std::fs::read(root().join(name)).unwrap()))
            .collect(),
        rows: rows(),
        files: disk(),
    }
}

struct Admitted {
    rows: Vec<Value>,
    files: BTreeMap<String, Vec<u8>>,
    refs: References,
}

/// A probe of an admitted fixture: the only thing `observe` accepts.
struct Probe<'a> {
    row: &'a Value,
    files: &'a BTreeMap<String, Vec<u8>>,
}

/// Sealed files, exact inventory, paths, raw hashes and sources, in that order.
fn admit(inputs: &Inputs) -> Result<Admitted, String> {
    for (name, bytes) in &inputs.pinned {
        check_pinned(name, bytes)?;
    }
    let manifest = std::str::from_utf8(&inputs.pinned["ORIGINAL_MANIFEST.sha256"]);
    check_inventory(
        manifest.map_err(|e| e.to_string())?,
        &inputs.rows,
        &inputs.files,
    )?;
    let json = |name: &str| -> Result<Value, String> {
        serde_json::from_slice(&inputs.pinned[name]).map_err(|e| format!("{name}: {e}"))
    };
    let refs = References {
        study: json("reference_study.json")?["stdout"].take(),
        s12: json("reference_s12.json")?["rows"].take(),
        derived: json("derived.json")?,
    };
    check_sources(&inputs.rows, &refs)?;
    Ok(Admitted {
        rows: inputs.rows.clone(),
        files: inputs.files.clone(),
        refs,
    })
}

impl Admitted {
    fn probe(&self, id: &str) -> Result<Probe<'_>, String> {
        let row = self.rows.iter().find(|row| probe_id(row) == id);
        row.map(|row| Probe {
            row,
            files: &self.files,
        })
        .ok_or_else(|| format!("'{id}' is not an admitted probe"))
    }
}

/// The fixture on disk. Panics, in every test that needs it, if it is not admitted.
fn admitted() -> &'static Admitted {
    static ADMITTED: OnceLock<Admitted> = OnceLock::new();
    ADMITTED.get_or_init(|| admit(&inputs()).unwrap())
}

// ---- Execution ----

thread_local! {
    /// How often this thread has started `smc`.
    static SMC_CALLS: Cell<usize> = const { Cell::new(0) };
}

/// Output of one `smc` call. `code` is `None` when a signal ended it.
#[derive(Clone, Debug)]
struct Ran {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

impl Ran {
    fn ok(&self) -> bool {
        self.code == Some(0)
    }

    fn failed(&self) -> bool {
        self.code.is_some_and(|code| code != 0)
    }
}

/// What one compiled probe did at one level.
#[derive(Clone, Debug)]
struct Observed {
    verify: Ran,
    /// Application mode: outcome and capability decisions under `pure`.
    app: Ran,
    /// Plain mode: what the program prints, under the default quota.
    plain: Ran,
    /// The verified in-process route: what the program prints, or its error.
    printed: Result<Vec<String>, String>,
}

fn smc(dir: &Path, args: &[&str]) -> Ran {
    SMC_CALLS.set(SMC_CALLS.get() + 1);
    let out = Command::new(env!("CARGO_BIN_EXE_smc"))
        .args(args)
        .current_dir(dir)
        .output()
        .expect("smc");
    Ran {
        code: out.status.code(),
        stdout: String::from_utf8(out.stdout).expect("UTF-8 stdout"),
        stderr: String::from_utf8(out.stderr).expect("UTF-8 stderr"),
    }
}

/// Runs verified SemCode in process, past the default Step quota.
fn printed(bytes: &[u8]) -> Result<Vec<String>, String> {
    let config = ExecutionConfig {
        quotas: RuntimeQuotas::trusted_compiler(Some(S12_STEPS), None).unwrap(),
        ..ExecutionConfig::for_context(ExecutionContext::VerifiedLocal)
    };
    let verified =
        verify_semcode_token_with_quotas(bytes, config.quotas).map_err(|e| e.to_string())?;
    let entry = verified
        .require_entry("main")
        .map_err(|e| format!("{e:?}"))?;
    run_verified_entry_semcode_collecting_hello_observations_with_config(&entry, config)
        .map(|events| events.into_iter().map(|event| event.text).collect())
        .map_err(|e| e.to_string())
}

/// Compiles one probe at one level. `Err` holds the failed compiler run.
fn observe(probe: &Probe, opt: &str, tag: &str) -> Result<Observed, Ran> {
    let id = probe_id(probe.row);
    let (folder, name) = id.rsplit_once('/').unwrap();
    let work = std::env::temp_dir().join(format!(
        "sapa_daix_{}_{tag}_{}_{opt}",
        std::process::id(),
        id.replace('/', "_")
    ));
    let dir = work.as_path();
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(dir).unwrap();
    // The probe and the files it may import, from the admitted bytes.
    for (other, bytes) in probe.files {
        if let Some((_, file)) = other.rsplit_once('/').filter(|(f, _)| *f == folder) {
            std::fs::write(dir.join(file), bytes).unwrap();
        }
    }
    let art = dir.join("probe.smc");
    let file = art.to_str().unwrap();
    let compiled = smc(dir, &["compile", name, "-o", file, "--opt-level", opt]);
    if !compiled.ok() {
        assert!(!art.exists(), "{id} {opt}: a failed build left an artifact");
        std::fs::remove_dir_all(dir).unwrap();
        return Err(compiled);
    }

    let bytes = std::fs::read(&art).unwrap();
    let sha = format!("sha256:{}", sha256_hex(&bytes));
    let steps = S12_STEPS.to_string();
    let verify = smc(dir, &["verify", file]);
    // Nothing runs before verification has succeeded.
    assert!(verify.ok(), "{id} {opt}: verify: {verify:?}");
    let mut args = vec!["run-smc", file, "--expect-sha256", &sha];
    args.extend(["--profile", "pure", "--root", dir.to_str().unwrap()]);
    args.extend(["--envelope", "trusted-compiler", "--max-steps", &steps]);
    args.extend(["--metrics", "json"]);
    let observed = Observed {
        verify,
        app: smc(dir, &args),
        plain: smc(dir, &["run-smc", file]),
        printed: printed(&bytes),
    };
    std::fs::remove_dir_all(dir).unwrap();
    Ok(observed)
}

fn check_compile_error(row: &Value, ran: &Ran) -> Check {
    let id = probe_id(row);
    let error = row["compile_error"]
        .as_str()
        .ok_or_else(|| format!("{id}: must compile: {ran:?}"))?;
    let name = id.rsplit('/').next().unwrap();
    ensure(
        ran.failed()
            && ran.stdout.is_empty()
            && ran.stderr.lines().next() == Some(&format!("source entry '{name}': {error}")),
        || format!("{id}: wrong compile error: {ran:?}"),
    )
}

/// Compares one level of a compiled probe with its row; returns its Steps.
fn check_run(row: &Value, opt: &str, seen: &Observed) -> Result<u64, String> {
    let at = format!("{} {opt}", probe_id(row));
    ensure(row["compile_error"].is_null(), || {
        format!("{at}: must not compile")
    })?;
    ensure(seen.verify.ok(), || format!("{at}: verify failed"))?;

    // Application mode prints nothing on stdout; stderr holds one metrics line
    // plus the diagnostics.
    let app = &seen.app;
    ensure(app.stdout.is_empty(), || {
        format!("{at}: application stdout: {}", app.stdout)
    })?;
    let (metrics, stderr): (Vec<_>, Vec<_>) = lines(&app.stderr)
        .into_iter()
        .partition(|line| line.starts_with(METRICS));
    ensure(metrics.len() == 1, || {
        format!("{at}: {} metrics lines on stderr", metrics.len())
    })?;
    let metrics: Value = serde_json::from_str(&metrics[0]).map_err(|e| e.to_string())?;
    ensure(metrics["outcome"] == row["outcome"], || {
        format!("{at}: outcome {}", metrics["outcome"])
    })?;

    if row["outcome"] == "ok" {
        let want = strings(&row["stdout"]);
        ensure(app.ok(), || format!("{at}: exit {:?}", app.code))?;
        ensure(stderr.is_empty(), || format!("{at}: stderr {stderr:?}"))?;
        ensure(seen.printed.as_ref() == Ok(&want), || {
            format!("{at}: printed {:?}", seen.printed)
        })?;
        let plain = &seen.plain;
        let over = row["over_default_steps"]
            .as_array()
            .is_some_and(|levels| levels.iter().any(|level| level == opt));
        if over {
            ensure(plain.failed(), || {
                format!("{at}: quota overrun with exit {:?}", plain.code)
            })?;
            let err = lines(&plain.stderr);
            ensure(
                plain.stdout.is_empty()
                    && err.len() == 1
                    && err[0].starts_with("quota exceeded: Steps limit=100000 "),
                || format!("{at}: wrong quota overrun: {plain:?}"),
            )?;
        } else {
            ensure(plain.ok(), || format!("{at}: plain exit {:?}", plain.code))?;
            ensure(lines(&plain.stdout) == want, || {
                format!("{at}: stdout {:?}", plain.stdout)
            })?;
            ensure(plain.stderr.is_empty(), || {
                format!("{at}: plain stderr {:?}", plain.stderr)
            })?;
        }
    } else {
        ensure(app.failed(), || {
            format!("{at}: {} with exit {:?}", row["outcome"], app.code)
        })?;
        ensure(stderr == strings(&row["stderr"]), || {
            format!("{at}: stderr {stderr:?}")
        })?;
        // The other two routes fail for the same reason. They have no capability
        // profile, so there the host does not offer the file read at all.
        let mut cause = stderr.last().cloned().unwrap_or_default();
        if row["outcome"] == "capability_denied" {
            cause = NO_FILE_HOST.to_string();
        }
        ensure(seen.printed.as_ref() == Err(&cause), || {
            format!("{at}: in process: {:?}", seen.printed)
        })?;
        ensure(seen.plain.failed() && seen.plain.stdout.is_empty(), || {
            format!("{at}: plain run: {:?}", seen.plain)
        })?;
        // Plain mode stops at its own, lower Step limit.
        if cause == "quota exceeded: Steps limit=5000000 used=5000001" {
            cause = "quota exceeded: Steps limit=100000 used=100001".to_string();
        }
        ensure(lines(&seen.plain.stderr) == [cause], || {
            format!("{at}: plain stderr: {:?}", seen.plain.stderr)
        })?;
    }
    metrics["counters"]["steps"]
        .as_u64()
        .ok_or_else(|| format!("{at}: no Steps"))
}

/// `pure` refuses the file read: one denial receipt, no bytes, no output.
fn check_denial(app: &Ran) -> Check {
    let receipts: Vec<_> = app
        .stderr
        .lines()
        .filter(|line| line.starts_with("schema=semantic.foundation.application.audit/0.1 "))
        .collect();
    ensure(receipts.len() == 1, || format!("receipts: {receipts:?}"))?;
    let fields: Vec<_> = receipts[0].split(' ').collect();
    for want in ["capability=fs.read", "decision=deny", "bytes=0"] {
        ensure(fields.contains(&want), || {
            format!("no {want}: {}", receipts[0])
        })?;
    }
    let outcome = app
        .stderr
        .lines()
        .find(|line| line.starts_with(METRICS))
        .and_then(|line| serde_json::from_str::<Value>(line).ok())
        .map(|metrics| metrics["outcome"].clone());
    ensure(outcome == Some("capability_denied".into()), || {
        format!("denial outcome {outcome:?}")
    })?;
    ensure(app.failed(), || format!("denial with exit {:?}", app.code))?;
    ensure(app.stdout.is_empty(), || "denial with stdout".to_string())
}

// ---- The witnesses ----

#[test]
fn all_78_probes_and_their_expectations_are_admitted() {
    assert_eq!(admitted().rows.len(), 78);
}

#[test]
fn every_probe_keeps_its_recorded_result_at_o0_and_o1() {
    let fixture = admitted();
    std::thread::scope(|scope| {
        for chunk in fixture.rows.chunks(fixture.rows.len().div_ceil(4)) {
            scope.spawn(move || {
                for row in chunk {
                    let id = probe_id(row);
                    let probe = fixture.probe(id).unwrap();
                    let steps = ["O0", "O1"].map(|opt| match observe(&probe, opt, "all") {
                        Ok(seen) => Some(check_run(row, opt, &seen).unwrap()),
                        Err(ran) => {
                            check_compile_error(row, &ran).unwrap();
                            None
                        }
                    });
                    assert!(steps[1] <= steps[0], "{id}: more Steps at O1: {steps:?}");
                }
            });
        }
    });
}

#[test]
fn pure_profile_denies_the_file_read() {
    let probe = admitted().probe(PRIV_ESCALATION).unwrap();
    for opt in ["O0", "O1"] {
        let seen = observe(&probe, opt, "deny").unwrap();
        check_denial(&seen.app).unwrap();

        let mut leaked = seen.app.clone();
        leaked.stderr = leaked.stderr.replace("bytes=0", "bytes=6");
        assert!(check_denial(&leaked).unwrap_err().contains("no bytes=0"));
        let mut allowed = seen.app.clone();
        allowed.stderr = allowed.stderr.replace("decision=deny", "decision=allow");
        assert!(check_denial(&allowed).unwrap_err().contains("no decision"));
        let mut exit0 = seen.app.clone();
        exit0.code = Some(0);
        assert!(check_denial(&exit0).unwrap_err().contains("with exit"));
        let mut output = seen.app;
        output.stdout = "secret\n".into();
        assert!(check_denial(&output).unwrap_err().contains("with stdout"));
    }
}

// ---- Negative tests: the checks above must notice each of these ----

/// The error of a check that must fail, which has to name the right cause.
fn rejected<T: std::fmt::Debug>(result: Result<T, String>, cause: &str) {
    let error = result.expect_err(cause);
    assert!(error.contains(cause), "expected '{cause}', got '{error}'");
}

/// The route of every execution: admission, probe lookup, then `smc`.
fn admit_and_observe(inputs: &Inputs, id: &str) -> Result<(), String> {
    let fixture = admit(inputs)?;
    let _ = observe(&fixture.probe(id)?, "O0", "gate");
    Ok(())
}

#[test]
fn nothing_runs_unless_the_whole_fixture_is_admitted() {
    let good = inputs();
    let id = "A02/A02_main.sm";
    let derived = "A05/A05_main.sm";
    let refused = |inputs: &Inputs, id: &str, cause: &str| {
        let before = SMC_CALLS.get();
        rejected(admit_and_observe(inputs, id), cause);
        assert_eq!(SMC_CALLS.get(), before, "smc was started: {cause}");
    };
    let at = |id: &str| good.rows.iter().position(|r| probe_id(r) == id).unwrap();

    // An unsafe or swapped ID, asked for by that ID and by a good one.
    for (bad, cause) in [
        ("../w5r_gap04/A01_core.sm", "bad probe path"),
        ("C:/A02/A02_main.sm", "bad probe path"),
        ("A02/other.sm", "expected.json and"),
        (derived, "listed twice"),
    ] {
        let mut inputs = good.clone();
        inputs.rows[at(id)]["probe"] = bad.into();
        refused(&inputs, bad, cause);
        refused(&inputs, "A09/A09_div_zero.sm", cause);
    }
    // Two IDs exchanged: the set is unchanged, the expectations are not.
    let mut inputs = good.clone();
    inputs.rows[at(id)]["probe"] = derived.into();
    inputs.rows[at(derived)]["probe"] = id.into();
    refused(&inputs, id, "says otherwise");

    // Changed bytes of another probe stop this one too.
    let mut inputs = good.clone();
    inputs.files.get_mut(derived).unwrap()[0] ^= 1;
    refused(&inputs, id, "bytes differ");

    // A derived output changed together with its row: the rows still agree.
    let mut inputs = good.clone();
    let mut forged: Value = serde_json::from_slice(&inputs.pinned["derived.json"]).unwrap();
    forged[derived]["stdout"][0] = "forged".into();
    inputs.rows[at(derived)]["stdout"][0] = "forged".into();
    let refs = References {
        study: admitted().refs.study.clone(),
        s12: admitted().refs.s12.clone(),
        derived: forged.clone(),
    };
    assert_eq!(check_sources(&inputs.rows, &refs), Ok(()));
    let bytes = serde_json::to_vec(&forged).unwrap();
    inputs.pinned.insert("derived.json", bytes);
    refused(&inputs, derived, "derived.json: sealed file changed");

    // An admitted fixture still hands out only its own probes.
    refused(&good, "../w5r_gap04/A01_core.sm", "not an admitted probe");

    // `smc` compiles the admitted bytes, whatever the disk holds by then.
    let mut fixture = admit(&good).unwrap();
    let broken = b"not a program".to_vec();
    fixture.files.insert(id.to_string(), broken);
    assert!(observe(&fixture.probe(id).unwrap(), "O0", "bytes").is_err());

    // Control: the same route does start `smc` for an admitted probe.
    let before = SMC_CALLS.get();
    admit_and_observe(&good, id).unwrap();
    assert!(SMC_CALLS.get() > before);
}

#[test]
fn changed_probe_bytes_are_rejected() {
    let (manifest, rows, original) = (read("ORIGINAL_MANIFEST.sha256"), rows(), disk());
    let id = "A02/A02_main.sm";

    let mut files = original.clone();
    files.get_mut(id).unwrap()[0] ^= 1;
    rejected(check_inventory(&manifest, &rows, &files), "bytes differ");

    // Line endings count: dropping CR is a change.
    let mut files = original.clone();
    files.get_mut(id).unwrap().retain(|b| *b != b'\r');
    assert_ne!(files[id], original[id]);
    rejected(check_inventory(&manifest, &rows, &files), "bytes differ");
}

#[test]
fn replaced_or_duplicated_rows_are_rejected_even_with_a_matching_hash() {
    let (manifest, good, files) = (read("ORIGINAL_MANIFEST.sha256"), rows(), disk());

    // Still 78 rows and lines, each hash still matching its own file.
    let mut twice = good.clone();
    twice[1] = twice[0].clone();
    rejected(check_inventory(&manifest, &twice, &files), "listed twice");
    let mut listed: Vec<&str> = manifest.lines().collect();
    listed[1] = listed[0];
    let doubled = listed.join("\n");
    rejected(check_inventory(&doubled, &good, &files), "listed twice");

    // One probe replaced everywhere by a new file with a correct hash.
    let old = probe_id(&good[0]).to_string();
    let mut swapped = files.clone();
    let bytes = swapped.remove(&old).unwrap();
    swapped.insert("A01/other.sm".into(), bytes);
    rejected(check_inventory(&manifest, &good, &swapped), "disk and");
    let mut renamed = good.clone();
    renamed[0]["probe"] = "A01/other.sm".into();
    rejected(
        check_inventory(&manifest, &renamed, &files),
        "expected.json and",
    );

    // New bytes with a manifest line to match: the sealed manifest notices.
    let mut forged = files.clone();
    forged.insert(old.clone(), b"fn main() { return; }".to_vec());
    let forged_manifest = manifest.replace(&sha256_hex(&files[&old]), &sha256_hex(&forged[&old]));
    assert_eq!(check_inventory(&forged_manifest, &good, &forged), Ok(()));
    rejected(
        check_pinned("ORIGINAL_MANIFEST.sha256", forged_manifest.as_bytes()),
        "sealed file changed",
    );

    // A row cannot point at a file other than its own ID.
    let mut redirected = good[0].clone();
    redirected["file"] = "w5r_gap04/A01_core.sm".into();
    rejected(
        check_row_source(&redirected, &admitted().refs),
        "unknown field 'file'",
    );
}

#[test]
fn paths_outside_the_fixture_root_are_rejected() {
    let (manifest, good, files) = (read("ORIGINAL_MANIFEST.sha256"), rows(), disk());
    for path in [
        "../w5r_gap04/A01_core.sm",
        "A01/../A01/A01_core.sm",
        "A01/..",
        "./A01/A01_core.sm",
        "/A01/A01_core.sm",
        "//host/A01_core.sm",
        "C:/A01/A01_core.sm",
        "C:A01_core.sm",
        "A01\\A01_core.sm",
        "..\\A01_core.sm",
        "",
    ] {
        let mut rows = good.clone();
        rows[0]["probe"] = path.into();
        rejected(check_inventory(&manifest, &rows, &files), "bad probe path");
        let listed = manifest.replacen("probes/A01/A01_core.sm", &format!("probes/{path}"), 1);
        assert_ne!(listed, manifest);
        rejected(check_inventory(&listed, &good, &files), "bad probe path");
    }
}

#[test]
fn expectations_that_leave_their_source_are_rejected() {
    let refs = &admitted().refs;
    let edit = |id: &str, field: &str, value: Value| {
        let mut changed = row(id);
        changed[field] = value;
        check_row_source(&changed, refs)
    };
    let study = "A02/A02_main.sm";
    let derived = "A05/A05_main.sm";
    let trap = "A09/A09_div_zero.sm";
    let refused = "A09/A09_quad_if_neg.sm";
    let other = serde_json::json!(["other"]);
    rejected(edit(study, "stdout", other.clone()), "differs from study");
    rejected(edit(derived, "stdout", other), "differs from derived");
    rejected(edit(trap, "outcome", "runtime_error".into()), "from S12");
    rejected(
        edit(refused, "compile_error", "at 32: other".into()),
        "from S12",
    );
    // Calling a row a snapshot does not release it from its reference.
    rejected(edit(study, "source", "snapshot".into()), "study says");
    rejected(edit(derived, "source", "snapshot".into()), "derived says");
    rejected(
        edit("A01/A01_main.sm", "why", Value::Null),
        "needs a reason",
    );
}

#[test]
fn wrong_results_are_rejected() {
    let id = "A05/A05_main.sm"; // over the default quota at both levels
    let expected = row(id);
    let good = observe(&admitted().probe(id).unwrap(), "O0", "neg").unwrap();
    check_run(&expected, "O0", &good).unwrap();
    let check = |change: &dyn Fn(&mut Observed)| {
        let mut seen = good.clone();
        change(&mut seen);
        check_run(&expected, "O0", &seen)
    };

    // Wrong outcome, on either side.
    let ok = "\"outcome\":\"ok\"";
    assert!(good.app.stderr.contains(ok));
    rejected(
        check(&|s| s.app.stderr = s.app.stderr.replace(ok, "\"outcome\":\"trap\"")),
        "outcome \"trap\"",
    );
    let mut trap = expected.clone();
    trap["outcome"] = "trap".into();
    rejected(check_run(&trap, "O0", &good), "outcome \"ok\"");
    rejected(check(&|s| s.app.code = Some(1)), "exit Some(1)");
    rejected(check(&|s| s.verify.code = Some(1)), "verify failed");

    // Wrong output, even where the CLI cannot show it.
    rejected(
        check(&|s| s.printed.as_mut().unwrap()[0].push('x')),
        "printed",
    );

    // A quota receipt needs a failing exit code; a killed process has none.
    rejected(
        check(&|s| s.plain.code = Some(0)),
        "quota overrun with exit",
    );
    rejected(check(&|s| s.plain.code = None), "quota overrun with exit");
    rejected(
        check(&|s| s.plain.stderr = s.plain.stderr.replace("Steps", "Calls")),
        "wrong quota overrun",
    );

    // The metrics line belongs to stderr.
    rejected(
        check(&|s| s.app.stdout = std::mem::take(&mut s.app.stderr)),
        "application stdout",
    );
    rejected(
        check(&|s| s.app.stderr.push_str("extra\n")),
        "stderr [\"extra\"]",
    );
}

#[test]
fn wrong_stdout_and_quota_receipts_with_exit_0_are_rejected() {
    let printing = "A02/A02_main.sm";
    let good = observe(&admitted().probe(printing).unwrap(), "O1", "neg").unwrap();
    check_run(&row(printing), "O1", &good).unwrap();
    let mut seen = good.clone();
    seen.plain.stdout.push_str("extra\n");
    rejected(check_run(&row(printing), "O1", &seen), "stdout");
    // The right text on the wrong stream is wrong too.
    let mut seen = good;
    seen.plain.stderr = std::mem::take(&mut seen.plain.stdout);
    rejected(check_run(&row(printing), "O1", &seen), "stdout");

    // A failing probe must fail for the recorded reason on every route.
    let trap = "A09/A09_div_zero.sm";
    let good = observe(&admitted().probe(trap).unwrap(), "O1", "neg").unwrap();
    check_run(&row(trap), "O1", &good).unwrap();
    let mut seen = good.clone();
    seen.printed = Err("other".into());
    rejected(check_run(&row(trap), "O1", &seen), "in process");
    let mut seen = good;
    seen.plain.stderr = "other\n".into();
    rejected(check_run(&row(trap), "O1", &seen), "plain stderr");

    let quota = "A09/A09_quota_steps.sm";
    let mut seen = observe(&admitted().probe(quota).unwrap(), "O1", "neg").unwrap();
    check_run(&row(quota), "O1", &seen).unwrap();
    seen.app.code = Some(0);
    rejected(
        check_run(&row(quota), "O1", &seen),
        "\"quota_exceeded\" with exit Some(0)",
    );

    let refused = "A09/A09_quad_if_neg.sm";
    let mut ran = observe(&admitted().probe(refused).unwrap(), "O0", "neg").unwrap_err();
    check_compile_error(&row(refused), &ran).unwrap();
    ran.code = Some(0);
    rejected(
        check_compile_error(&row(refused), &ran),
        "wrong compile error",
    );
}
