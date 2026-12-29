"""Disassemble the O0 artifacts of chosen probes before and after one commit and diff them.

Usage:
    python3 -I disasm_diff.py <repo> <disasm_smc> <out_dir> <label> <parent_smc> <commit_smc> <probes_file>

The probes come from tests/fixtures/sapa_daix in <repo>, verified by o0_identity.verify_fixture and
compiled at O0 in one fresh copy by each binary. Every artifact is disassembled with <disasm_smc>.
For each probe the unified diff goes to <out_dir>/<label>/<probe with '/' as '__'>.diff, and
<out_dir>/<label>/summary.json records both artifact hashes, the diff size and the opcode multiset
removed and added (opcode = first word after the offset in a disassembly line).
Exit status: 0 when every probe compiled on both sides, 1 otherwise.
"""
import difflib
import json
import re
import shutil
import subprocess
import sys
import tempfile
from collections import Counter
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "o0_identity"))
import o0_identity as o0  # noqa: E402

OP = re.compile(r"^\s+[0-9a-f]{4}: (\S+)")


def disasm(smc: Path, art: Path):
    r = subprocess.run([str(smc), "disasm", str(art)], capture_output=True, check=True, text=True)
    return r.stdout.splitlines(keepends=True)


def ops(lines):
    return Counter(m.group(1) for line in lines if (m := OP.match(line)))


def main(argv):
    repo, dis, out_dir, label, parent, commit, probes_file = (
        Path(argv[1]), Path(argv[2]).resolve(), Path(argv[3]), argv[4], Path(argv[5]).resolve(),
        Path(argv[6]).resolve(), Path(argv[7]))
    probes = [line.strip() for line in probes_file.read_text().splitlines() if line.strip()]
    fixture = repo / "tests/fixtures/sapa_daix"
    o0.verify_fixture(fixture)
    dest = out_dir / label
    dest.mkdir(parents=True, exist_ok=True)
    summary, ok = {}, True
    with tempfile.TemporaryDirectory(prefix="dis_") as tmp:
        tmp = Path(tmp)
        shutil.copytree(fixture, tmp / "fx", symlinks=True)
        for probe in probes:
            src = tmp / "fx" / probe
            rows, text = {}, {}
            for side, smc in (("parent", parent), ("commit", commit)):
                name = f"{src.stem}.{side}.O0.smc"
                rows[side] = o0.compile_one(smc, src.parent, src.name, name)
                if rows[side]["status"] == "ok":
                    text[side] = disasm(dis, src.parent / name)
            if len(text) != 2:
                summary[probe] = {s: rows[s]["status"] for s in rows}
                ok = False
                continue
            diff = list(difflib.unified_diff(text["parent"], text["commit"], "parent", "commit", n=2))
            (dest / (probe.replace("/", "__") + ".diff")).write_text("".join(diff), encoding="utf-8")
            a, b = ops(text["parent"]), ops(text["commit"])
            summary[probe] = {"parent_sha256": rows["parent"]["artifact_sha256"],
                              "commit_sha256": rows["commit"]["artifact_sha256"], "diff_lines": len(diff),
                              "removed": dict(sorted((a - b).items())), "added": dict(sorted((b - a).items()))}
    (dest / "summary.json").write_text(json.dumps(summary, indent=1) + "\n", encoding="utf-8")
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main(sys.argv))
