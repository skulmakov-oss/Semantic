"""Compile the 78 SAPA-DAIX probes at O0 with two smc binaries and compare the artifacts.

Revision R1 (fail-closed). The revision at 2724c01e (git blob b8885130) produced
o0_identity.json; it compared hashes before checking that an artifact existed.

Usage:
    python3 -I o0_identity.py <repo_root> <baseline_smc> <candidate_smc> <out_json>

Exit status: 0 only when the inputs verify, every probe has a verdict, the verdict
counts add up to 78 and no verdict is an error. Anything else exits non-zero.
"""
import hashlib
import json
import os
import shutil
import stat
import subprocess
import sys
import tempfile
from pathlib import Path

PROBES = 78
PINNED = {
    "ORIGINAL_MANIFEST.sha256": "25aedf6754664545bcd5167444cb2b48e43c4eb69416b7786ca10a38ba4ad0dc",
    "expected.json": "bae445909df23c34009f5d7214fd3cda054432ba967341ae53d3427e7987c703",
}
TIMEOUT = 300


class InputError(Exception):
    """The fixture failed verification; nothing was compiled."""


def sha(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def safe_id(pid: str) -> bool:
    """A relative path of plain names joined by '/', ending in '.sm' (as tests/sapa_daix_witnesses.rs)."""
    def plain(part):
        return (part != "" and any(c != "." for c in part)
                and all(c.isascii() and (c.isalnum() or c in "_.") for c in part))
    return pid.endswith(".sm") and all(plain(p) for p in pid.split("/"))


def unique(what, ids):
    seen = set()
    for pid in ids:
        if not safe_id(pid):
            raise InputError(f"{what}: unsafe probe path {pid!r}")
        if pid in seen:
            raise InputError(f"{what}: {pid!r} listed twice")
        seen.add(pid)
    if len(seen) != PROBES:
        raise InputError(f"{what}: {len(seen)} probes, expected {PROBES}")
    return seen


def probes_on_disk(root: Path):
    found = {}
    for dirpath, dirnames, filenames in os.walk(root, followlinks=False):
        for name in dirnames + filenames:
            p = Path(dirpath) / name
            if p.is_symlink():
                raise InputError(f"disk: link not allowed: {p.relative_to(root).as_posix()}")
        for name in filenames:
            if name.endswith(".sm"):
                p = Path(dirpath) / name
                found[p.relative_to(root).as_posix()] = p
    return found


def verify_fixture(root: Path, pinned=PINNED):
    """Return the 78 probe IDs after checking pins, inventory, bytes and paths."""
    root = root.resolve()
    for name, want in pinned.items():
        got = sha((root / name).read_bytes())
        if got != want:
            raise InputError(f"{name}: SHA-256 {got} is not the pinned {want}")
    hashes = []
    for line in (root / "ORIGINAL_MANIFEST.sha256").read_text(encoding="utf-8").splitlines():
        h, sep, rest = line.partition("  probes/")
        if not sep or len(h) != 64:
            raise InputError(f"manifest: bad line {line!r}")
        hashes.append((rest, h))
    listed = unique("manifest", [i for i, _ in hashes])
    rows = json.loads((root / "expected.json").read_text(encoding="utf-8"))
    expected = unique("expected.json", [r.get("probe", "") for r in rows])
    disk = probes_on_disk(root)
    found = unique("disk", list(disk))
    for what, s in (("expected.json", expected), ("disk", found)):
        if s != listed:
            raise InputError(f"{what} and manifest differ: {sorted(s ^ listed)}")
    for pid, h in hashes:
        p = (root / pid).resolve()
        if root not in p.parents:
            raise InputError(f"{pid}: resolves outside the fixture root")
        if not stat.S_ISREG(os.lstat(root / pid).st_mode):
            raise InputError(f"{pid}: not a regular file")
        if sha(p.read_bytes()) != h:
            raise InputError(f"{pid}: bytes differ from the original")
    return [pid for pid, _ in hashes]


def compile_one(smc: Path, workdir: Path, src_name: str, out_name: str):
    """One O0 compile. Status: ok, fail (exit 1) or error:<reason>."""
    out = workdir / out_name
    try:
        r = subprocess.run([str(smc), "compile", src_name, "-o", out_name, "--opt-level", "O0"],
                           cwd=workdir, capture_output=True, timeout=TIMEOUT)
    except subprocess.TimeoutExpired:
        return {"status": "error:timeout", "exit": None, "artifact_sha256": None, "artifact_bytes": None,
                "stderr_head": ""}
    rec = {"exit": r.returncode, "artifact_sha256": None, "artifact_bytes": None,
           "stderr_head": r.stderr.decode("utf-8", "replace")[:200]}
    if r.returncode < 0:
        rec["status"] = f"error:signal_{-r.returncode}"
    elif r.returncode == 1:
        rec["status"] = "fail"
    elif r.returncode != 0:
        rec["status"] = f"error:exit_{r.returncode}"
    elif not out.exists() or out.is_symlink() or not out.is_file():
        rec["status"] = "error:missing_artifact"
    else:
        data = out.read_bytes()
        if not data:
            rec["status"] = "error:empty_artifact"
        else:
            rec.update(status="ok", artifact_sha256=sha(data), artifact_bytes=len(data))
    return rec


def compile_all(smc: Path, fixture: Path, probes, label: str):
    work = Path(tempfile.mkdtemp(prefix=f"o0_{label}_"))
    try:
        shutil.copytree(fixture, work / "fx", symlinks=True)
        local = work / "smc"
        shutil.copy2(smc, local)
        res = {}
        for pid in probes:
            src = work / "fx" / pid
            res[pid] = compile_one(local, src.parent, src.name, f"{src.stem}.{label}.O0.smc")
        return res
    finally:
        shutil.rmtree(work)


def verdict(b, c):
    if b["status"].startswith("error") or c["status"].startswith("error"):
        return "error"
    if b["status"] == "ok" and c["status"] == "ok":
        if b["artifact_sha256"] and b["artifact_sha256"] == c["artifact_sha256"]:
            return "identical"
        return "differs"
    if b["status"] == "ok":
        return "candidate_fails"
    if c["status"] == "ok":
        return "baseline_does_not_compile; candidate_compiles"
    return "baseline_does_not_compile"


def compare(base_res, cand_res, probes):
    rows, counts = [], {}
    for pid in probes:
        v = verdict(base_res[pid], cand_res[pid])
        rows.append({"probe": pid, "baseline": base_res[pid], "candidate": cand_res[pid], "verdict": v})
        counts[v] = counts.get(v, 0) + 1
    return rows, counts


def run(repo: Path, base_smc: Path, cand_smc: Path, pinned=PINNED, compile_fn=compile_all):
    fixture = repo / "tests/fixtures/sapa_daix"
    probes = verify_fixture(fixture, pinned)
    b = compile_fn(base_smc, fixture, probes, "base")
    c = compile_fn(cand_smc, fixture, probes, "cand")
    rows, counts = compare(b, c, probes)
    ok = sum(counts.values()) == PROBES and "error" not in counts
    return {"script_revision": "R1", "baseline_smc_sha256": sha(base_smc.read_bytes()),
            "candidate_smc_sha256": sha(cand_smc.read_bytes()), "probes": len(probes),
            "counts": counts, "ok": ok, "rows": rows}


def main(argv):
    repo, base_smc, cand_smc, out = (Path(a) for a in argv[1:5])
    try:
        result = run(repo, base_smc, cand_smc)
    except InputError as e:
        print(f"input verification failed: {e}", file=sys.stderr)
        return 2
    out.write_text(json.dumps(result, indent=2) + "\n", encoding="utf-8")
    print(json.dumps(result["counts"]))
    return 0 if result["ok"] else 1


if __name__ == "__main__":
    sys.exit(main(sys.argv))
