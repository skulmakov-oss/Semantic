"""Disassemble the O0 artifacts of chosen probes before and after one commit and diff them.

Revision R6 (2026-12-29). The revision at e33ca51c (git blob 6d6d2179) produced the frozen disasm/
and is the one listed in SHA256SUMS.txt; see ../tools_r4/ERRATUM.md and ../tools_r6/ERRATUM.md.

Usage:
    python3 -I disasm_diff.py <repo> <disasm_smc> <out_dir> <label> <parent_smc> <commit_smc> <probes_file>

The probes come from tests/fixtures/sapa_daix in <repo>, verified by o0_identity.verify_fixture and
compiled at O0 in one fresh copy by each binary. Every artifact is disassembled with <disasm_smc>.
For each probe the unified diff goes to <out_dir>/<label>/<probe with '/' as '__'>.diff, and
<out_dir>/<label>/summary.json records both artifact hashes, the diff size and the opcode multiset
removed and added (opcode = first word after the offset in a disassembly line).
A probe that failed on a side has no diff; its summary entry gives the status of each side, a
compile status of o0_identity.compile_one or error:disasm_<reason> (exit_<code>, timeout,
launch_<type>, not_utf8, empty). Every probe has a summary entry.
Exit status: 0 when every probe compiled and disassembled on both sides, 1 otherwise, 2 on bad
inputs or when <out_dir>/<label> exists (results are never overwritten).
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

TIMEOUT = 60
OP = re.compile(r"^\s+[0-9a-f]{4}: (\S+)")


def disasm(smc: Path, art: Path):
    """(status, lines); lines is None unless status is ok."""
    try:
        r = subprocess.run([str(smc), "disasm", str(art)], capture_output=True, timeout=TIMEOUT)
    except subprocess.TimeoutExpired:
        return "error:disasm_timeout", None
    except OSError as e:
        return f"error:disasm_launch_{type(e).__name__}", None
    if r.returncode != 0:
        return f"error:disasm_exit_{r.returncode}", None
    try:
        text = r.stdout.decode("utf-8").replace("\r\n", "\n")
    except UnicodeDecodeError:
        return "error:disasm_not_utf8", None
    if not text.strip():
        return "error:disasm_empty", None
    return "ok", text.splitlines(keepends=True)


def side(smc, dis: Path, src: Path, label: str):
    """(status, artifact SHA-256, disassembly) of one probe with one binary."""
    name = f"{src.stem}.{label}.O0.smc"
    try:
        rec = o0.compile_one(smc, src.parent, src.name, name)
    except o0.InputError as e:
        return f"error:input_{e.code}", None, None
    if rec["status"] != "ok":
        return rec["status"], None, None
    status, lines = disasm(dis, src.parent / name)
    return status, rec["artifact_sha256"], lines


def ops(lines):
    return Counter(m.group(1) for line in lines if (m := OP.match(line)))


def read_probes(path: Path):
    """The non-blank lines of a UTF-8 file, stripped."""
    try:
        text = path.read_text(encoding="utf-8")
    except OSError as e:
        raise o0.InputError("E_PROBES_READ", f"{path}: {type(e).__name__}") from e
    except UnicodeDecodeError as e:
        raise o0.InputError("E_PROBES_UTF8", f"{path}: not UTF-8 at byte {e.start}") from e
    return [line.strip() for line in text.splitlines() if line.strip()]


def main(argv):
    repo, dis, out_dir, label, parent, commit, probes_file = (
        Path(argv[1]), Path(argv[2]).resolve(), Path(argv[3]), argv[4], Path(argv[5]).resolve(),
        Path(argv[6]).resolve(), Path(argv[7]))
    fixture = repo / "tests/fixtures/sapa_daix"
    dest = out_dir / label
    try:
        probes = read_probes(probes_file)
        unknown = sorted(set(probes) - set(o0.verify_fixture(fixture)))
        if unknown or not probes or len(set(probes)) != len(probes):
            raise o0.InputError("E_LIST", f"no probes, a repeated probe or unknown probes: {unknown}")
        dest.mkdir(parents=True)
    except (o0.InputError, OSError) as e:
        print(f"input verification failed: {e}", file=sys.stderr)
        return 2
    summary, ok = {}, True
    with tempfile.TemporaryDirectory(prefix="dis_") as tmp:
        tmp = Path(tmp)
        shutil.copytree(fixture, tmp / "fx", symlinks=True)
        for probe in probes:
            src = tmp / "fx" / probe
            (st_a, sha_a, text_a), (st_b, sha_b, text_b) = (
                side(smc, dis, src, name) for name, smc in (("parent", parent), ("commit", commit)))
            if st_a != "ok" or st_b != "ok":
                summary[probe] = {"parent": st_a, "commit": st_b}
                ok = False
                continue
            diff = list(difflib.unified_diff(text_a, text_b, "parent", "commit", n=2))
            (dest / (probe.replace("/", "__") + ".diff")).write_text("".join(diff), encoding="utf-8",
                                                                          newline="\n")
            a, b = ops(text_a), ops(text_b)
            summary[probe] = {"parent_sha256": sha_a, "commit_sha256": sha_b, "diff_lines": len(diff),
                              "removed": dict(sorted((a - b).items())), "added": dict(sorted((b - a).items()))}
        # Written before the temporary directory is removed: a failed removal must not lose the report.
        (dest / "summary.json").write_text(json.dumps(summary, indent=1) + "\n", encoding="utf-8", newline="\n")
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main(sys.argv))
