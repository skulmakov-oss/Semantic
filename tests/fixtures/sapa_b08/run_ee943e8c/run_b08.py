"""SAPA B08 rerun driver (follows tests/fixtures/sapa_b08/PROTOCOL.md section 4).

Usage: python3 -I run_b08.py <repo_root> <smc_binary> <out_dir> <commit_sha>
Writes raw receipts and MANIFEST.json into <out_dir>. Runs each command once.
"""
import hashlib
import json
import os
import platform
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

BUGS = [
    "B08_bug1_quad_bool_coercion",
    "B08_bug2_missing_enum_arm",
    "B08_bug3_oob_index",
    "B08_bug4_type_mismatch_call",
]
EXPECTED = {
    "B08_bug1_quad_bool_coercion.sm": "76a1848826e1d6c74b6c96ea6fe80efab212717ac686e6389977a08e3871ec7e",
    "B08_bug1_quad_bool_coercion.rs": "2df6f40b7e13fe5be57472b94ff22b7c18428f434c92b97c248dd4f91e9f8c9d",
    "B08_bug1_quad_bool_coercion.py": "d10527f8c9f5592bb3c9c30d2a5ef6dff454c7412ff6c15b50679b45520003ef",
    "B08_bug2_missing_enum_arm.sm": "0c957a5843956c5b50edf2f73f8766e08b5c6ce0599072848e84589a6e837411",
    "B08_bug2_missing_enum_arm.rs": "b4aaebe63d92bd843804282b9ca4476f2151be715a24d4086b49b9e235648d3a",
    "B08_bug2_missing_enum_arm.py": "19e4d3a57a26259688c0199f71fbb088f1efaf704b4fda68b5fb144cd4e4e08c",
    "B08_bug3_oob_index.sm": "d88094a900517dfe194df7f6f5fa1ee988967060ed1f3d6131716355e16955c5",
    "B08_bug3_oob_index.rs": "c5c1cac577ccf1f29ec80e187cdc8a7a44ae4ab9d0701902eb5bc3acb59e6a1c",
    "B08_bug3_oob_index.py": "f6c2236a73930afb31a4d07c9481a63db27742d40d52411f65ffd776bfd390bf",
    "B08_bug4_type_mismatch_call.sm": "ed915982670b663e0459312ac16d2e3f52db52f56800a2ad17af3159e43a78c3",
    "B08_bug4_type_mismatch_call.rs": "d09a74c3c89b6f06cf27d65552d42429f8c7061eeedc9daeecf43eb4978ae38a",
    "B08_bug4_type_mismatch_call.py": "673d1a06d8475e4e60c8b3169b57d9f3d0255e7911d61dfefc9b968d3f13727f",
}
TIMEOUT = 120


def sha(p: Path) -> str:
    return hashlib.sha256(p.read_bytes()).hexdigest()


def version(cmd):
    p = subprocess.run(cmd, capture_output=True)
    return (p.stdout + p.stderr).decode("utf-8", "replace").strip()


def main():
    repo, smc, out, commit = Path(sys.argv[1]), Path(sys.argv[2]), Path(sys.argv[3]), sys.argv[4]
    out.mkdir(parents=True, exist_ok=False)
    work = Path(tempfile.mkdtemp(prefix="sapa_b08_"))
    shutil.copy2(smc, work / "smc")
    src_dirs = {
        ".sm": repo / "tests/fixtures/sapa_daix/daix/B08",
        ".rs": repo / "tests/fixtures/sapa_b08/original/B08",
        ".py": repo / "tests/fixtures/sapa_b08/original/B08",
    }
    inputs = {}
    for bid in BUGS:
        for ext, d in src_dirs.items():
            name = bid + ext
            shutil.copyfile(d / name, work / name)
            h = sha(work / name)
            if h != EXPECTED[name]:
                raise SystemExit(f"hash mismatch for {name}: {h}")
            inputs[name] = h
    env = {k: v for k, v in os.environ.items() if k not in ("RUST_BACKTRACE", "PYTHONPATH")}
    env["PATH"] = os.environ["PATH"]
    runs = []
    seq = 0

    def run(bid, lang, stage, argv, outputs=()):
        nonlocal seq
        seq += 1
        tag = f"{seq:02d}_{bid}_{lang}_{stage}"
        try:
            p = subprocess.run(argv, cwd=work, capture_output=True, timeout=TIMEOUT, env=env)
            code, so, se, to = p.returncode, p.stdout, p.stderr, False
        except subprocess.TimeoutExpired as e:
            code, so, se, to = None, e.stdout or b"", e.stderr or b"", True
        (out / f"{tag}.stdout").write_bytes(so)
        (out / f"{tag}.stderr").write_bytes(se)
        rec = {
            "id": tag,
            "bug": bid,
            "language": lang,
            "stage": stage,
            "argv": argv,
            "cwd": "<run dir>",
            "exit": code,
            "timed_out": to,
            "stdout_file": f"{tag}.stdout",
            "stdout_sha256": hashlib.sha256(so).hexdigest(),
            "stderr_file": f"{tag}.stderr",
            "stderr_sha256": hashlib.sha256(se).hexdigest(),
            "outputs": {o: (sha(work / o) if (work / o).exists() else None) for o in outputs},
        }
        runs.append(rec)
        return code

    for bid in BUGS:
        c = run(bid, "semantic", "check", ["./smc", "check", f"{bid}.sm", "--format", "json"])
        if c == 0:
            c2 = run(bid, "semantic", "compile",
                     ["./smc", "compile", f"{bid}.sm", "-o", f"{bid}.smc", "--opt-level", "O1"],
                     outputs=(f"{bid}.smc",))
            if c2 == 0:
                run(bid, "semantic", "run", ["./smc", "run-smc", f"{bid}.smc"])
        c = run(bid, "rust", "compile", ["rustc", f"{bid}.rs", "-o", f"{bid}_rs"], outputs=(f"{bid}_rs",))
        if c == 0:
            run(bid, "rust", "run", [f"./{bid}_rs"])
        run(bid, "python", "run", ["python3", f"{bid}.py"])

    manifest = {
        "protocol": "tests/fixtures/sapa_b08/PROTOCOL.md",
        "commit_under_test": commit,
        "smc_sha256": sha(work / "smc"),
        "versions": {
            "smc": version([str(work / "smc"), "--version"]),
            "rustc": version(["rustc", "-vV"]),
            "python3": version(["python3", "--version"]),
            "platform": platform.platform(),
            "machine": platform.machine(),
        },
        "inputs_sha256": inputs,
        "runs": runs,
    }
    (out / "MANIFEST.json").write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
    shutil.rmtree(work)


if __name__ == "__main__":
    main()
