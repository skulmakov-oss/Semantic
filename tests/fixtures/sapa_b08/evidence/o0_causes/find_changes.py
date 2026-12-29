"""Find the commits at which the O0 artifacts of chosen probes change, along a first-parent range.

Usage:
    python3 -I find_changes.py <repo> <worktree> <from_commit> <to_commit> <probes_file> <out_json>

For each commit it builds `cargo build --locked --release --bin smc` in <worktree> (checked out at
that commit), compiles each probe in a fresh copy of tests/fixtures/sapa_daix (taken from <repo>,
verified by o0_identity.verify_fixture) at O0, and records the artifact SHA-256. Intervals whose
end vectors differ are split until each change sits on one commit. A change that reverts inside an
interval is not seen; that limit is stated with the results.
"""
import json
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "o0_identity"))
import o0_identity as o0  # noqa: E402


def git(repo, *a):
    return subprocess.run(["git", "-C", str(repo), *a], capture_output=True, check=True, text=True).stdout


def main(argv):
    repo, wt, frm, to, probes_file, out = Path(argv[1]), Path(argv[2]), argv[3], argv[4], Path(argv[5]), Path(argv[6])
    probes = [l.strip() for l in probes_file.read_text().splitlines() if l.strip()]
    fixture = repo / "tests/fixtures/sapa_daix"
    all_ids = o0.verify_fixture(fixture)
    missing = [p for p in probes if p not in all_ids]
    if missing:
        raise SystemExit(f"unknown probes: {missing}")
    commits = [git(repo, "rev-parse", frm).strip()] + git(repo, "rev-list", "--first-parent", "--reverse",
                                                           f"{frm}..{to}").split()
    cache = {}
    log = []

    def vec(i):
        c = commits[i]
        if c in cache:
            return cache[c]
        git(wt, "checkout", "-q", "--detach", c)
        b = subprocess.run(["cargo", "build", "--locked", "--release", "--bin", "smc"], cwd=wt,
                           capture_output=True)
        if b.returncode != 0:
            raise SystemExit(f"build failed at {c}: {b.stderr.decode()[-2000:]}")
        smc = wt / "target/release/smc"
        res = o0.compile_all(smc, fixture, probes, "x")
        v = {}
        for p in probes:
            r = res[p]
            if r["status"].startswith("error"):
                raise SystemExit(f"{p} at {c}: {r['status']}")
            v[p] = r["artifact_sha256"] if r["status"] == "ok" else "FAIL"
        cache[c] = {"index": i, "commit": c, "smc_sha256": o0.sha(smc.read_bytes()), "artifacts": v}
        log.append(c)
        print(f"built {i:3d} {c[:8]} distinct={len(set(v.values()))}", flush=True)
        return cache[c]

    changes = []

    def split(a, b):
        va, vb = vec(a)["artifacts"], vec(b)["artifacts"]
        diff = [p for p in probes if va[p] != vb[p]]
        if not diff:
            return
        if b == a + 1:
            changes.append({"commit": commits[b], "parent": commits[a], "index": b, "probes": diff})
            return
        m = (a + b) // 2
        split(a, m)
        split(m, b)

    split(0, len(commits) - 1)
    out.write_text(json.dumps({"from": commits[0], "to": commits[-1], "first_parent_commits": len(commits) - 1,
                               "probes": probes, "changes": changes,
                               "built": [cache[c] for c in log]}, indent=2) + "\n", encoding="utf-8")
    for ch in changes:
        print(ch["commit"][:8], len(ch["probes"]), ch["probes"])


if __name__ == "__main__":
    main(sys.argv)
