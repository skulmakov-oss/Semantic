"""Compile every one of the 78 SAPA-DAIX probes at O0 with a baseline and a candidate smc and compare bytes.

Usage: python3 -I o0_identity.py <repo_root> <baseline_smc> <candidate_smc> <out_json>
"""
import hashlib
import json
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

repo, base_smc, cand_smc, out = Path(sys.argv[1]), Path(sys.argv[2]), Path(sys.argv[3]), Path(sys.argv[4])
fixture = repo / "tests/fixtures/sapa_daix"
rows = json.loads((fixture / "expected.json").read_text(encoding="utf-8"))
probes = [r["probe"] for r in rows]


def sha(b):
    return hashlib.sha256(b).hexdigest()


def compile_all(smc, label):
    work = Path(tempfile.mkdtemp(prefix=f"o0_{label}_"))
    shutil.copytree(fixture, work / "fx")
    shutil.copy2(smc, work / "smc")
    res = {}
    for p in probes:
        src = work / "fx" / p
        dst = src.with_suffix(f".{label}.O0.smc")
        r = subprocess.run([str(work / "smc"), "compile", src.name, "-o", dst.name, "--opt-level", "O0"],
                           cwd=src.parent, capture_output=True, timeout=300)
        res[p] = {
            "exit": r.returncode,
            "artifact_sha256": sha(dst.read_bytes()) if r.returncode == 0 and dst.exists() else None,
            "artifact_bytes": dst.stat().st_size if r.returncode == 0 and dst.exists() else None,
            "stderr_head": r.stderr.decode("utf-8", "replace")[:200],
        }
    shutil.rmtree(work)
    return res


b = compile_all(base_smc, "base")
c = compile_all(cand_smc, "cand")
summary = {"baseline_smc_sha256": sha(base_smc.read_bytes()), "candidate_smc_sha256": sha(cand_smc.read_bytes()),
           "probes": len(probes), "rows": []}
for p in probes:
    row = {"probe": p, "baseline": b[p], "candidate": c[p]}
    if b[p]["exit"] == 0:
        row["verdict"] = ("identical" if c[p]["artifact_sha256"] == b[p]["artifact_sha256"]
                          else ("candidate_fails" if c[p]["exit"] != 0 else "differs"))
    else:
        row["verdict"] = "baseline_does_not_compile" + ("; candidate_compiles" if c[p]["exit"] == 0 else "")
    summary["rows"].append(row)
cnt = {}
for r in summary["rows"]:
    cnt[r["verdict"]] = cnt.get(r["verdict"], 0) + 1
summary["counts"] = cnt
out.write_text(json.dumps(summary, indent=2) + "\n", encoding="utf-8")
print(json.dumps(cnt))
