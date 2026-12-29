"""Operand order under quotas: compile the programs in programs/ with several smc binaries and run
every artifact on one VM under swept Steps, Frames and Calls quotas.

Usage:
    python3 -I a09_order.py <vm_smc> <out_json> <label>=<compiler_smc> [<label>=<compiler_smc> ...]

Each program is compiled at O0 and O1 by every compiler. Every artifact runs on <vm_smc> with
`run-smc --profile pure --envelope trusted-compiler --expect-sha256 ...` and one of
--max-steps N (1..200), --max-frames N (1..8) or --max-calls N (1..8), the other quotas left at the
envelope defaults, and once with no quota flag. The first line of stderr is classified as
quota:<kind>, trap:<name>, ok or other. Each sweep is stored as runs [outcome, first N, last N].
Exit status: 0 when every compile and every run produced a classified outcome, 1 otherwise.
"""
import hashlib
import json
import re
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
SWEEPS = {"--max-steps": range(1, 201), "--max-frames": range(1, 9), "--max-calls": range(1, 9)}
TIMEOUT = 60


def sha_file(p: Path) -> str:
    return hashlib.sha256(p.read_bytes()).hexdigest()


def classify(r) -> str:
    if r.returncode == 0:
        return "ok"
    line = (r.stderr.decode("utf-8", "replace").strip().splitlines() or [""])[0]
    m = re.match(r"quota exceeded: (\w+) limit=", line)
    if m:
        return f"quota:{m.group(1)}"
    m = re.match(r"runtime trap: (\w+)", line)
    if m:
        return f"trap:{m.group(1)}"
    return "other:" + line[:80]


def runs(vm: Path, art: Path, root: Path):
    h = sha_file(art)
    base = [str(vm), "run-smc", str(art), "--expect-sha256", f"sha256:{h}", "--profile", "pure",
            "--root", str(root), "--envelope", "trusted-compiler"]
    out = {"default": [classify(subprocess.run(base, capture_output=True, timeout=TIMEOUT))]}
    for flag, values in SWEEPS.items():
        seq = []
        for n in values:
            r = subprocess.run(base + [flag, str(n)], capture_output=True, timeout=TIMEOUT)
            seq.append(classify(r))
        out[flag] = seq
    return out


def rle(seq, start):
    """[[outcome, first_n, last_n], ...] for runs of equal outcomes."""
    out = []
    for i, o in enumerate(seq, start):
        if out and out[-1][0] == o:
            out[-1][2] = i
        else:
            out.append([o, i, i])
    return out


def first_not_quota(seq, start):
    for i, o in enumerate(seq):
        if not o.startswith("quota:"):
            return {"from": start + i, "outcome": o}
    return None


def main(argv):
    vm, out = Path(argv[1]).resolve(), Path(argv[2])
    compilers = [(lab, str(Path(p).resolve())) for lab, p in (a.split("=", 1) for a in argv[3:])]
    programs = sorted((HERE / "programs").glob("*.sm"))
    result = {"vm_smc_sha256": sha_file(vm),
              "compilers": {lab: sha_file(Path(p)) for lab, p in compilers},
              "programs": {p.name: sha_file(p) for p in programs}, "rows": []}
    ok = True
    with tempfile.TemporaryDirectory(prefix="a09_") as tmp:
        tmp = Path(tmp)
        root = tmp / "root"
        root.mkdir()
        for p in programs:
            (tmp / p.name).write_bytes(p.read_bytes())
            for lab, smc in compilers:
                for opt in ("O0", "O1"):
                    name = f"{p.stem}.{lab}.{opt}.smc"
                    c = subprocess.run([smc, "compile", p.name, "-o", name, "--opt-level", opt], cwd=tmp,
                                       capture_output=True, timeout=TIMEOUT)
                    art = tmp / name
                    row = {"program": p.name, "compiler": lab, "opt": opt, "compile_exit": c.returncode}
                    if c.returncode != 0 or not art.is_file() or art.stat().st_size == 0:
                        row["error"] = c.stderr.decode("utf-8", "replace")[:200]
                        ok = False
                    else:
                        row["artifact_sha256"] = sha_file(art)
                        row["runs"] = runs(vm, art, root)
                        row["threshold"] = {f: first_not_quota(row["runs"][f], SWEEPS[f].start) for f in SWEEPS}
                        if any(o.startswith("other:") for s in row["runs"].values() for o in s):
                            ok = False
                        row["runs"] = {f: (s if f == "default" else rle(s, SWEEPS[f].start))
                                       for f, s in row["runs"].items()}
                    result["rows"].append(row)
    result["ok"] = ok
    out.write_text(json.dumps(result, indent=1) + "\n", encoding="utf-8")
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main(sys.argv))
