"""Compile the 78 SAPA-DAIX probes at O0 with two smc binaries and compare the artifacts.

Revision R4 (2026-12-29). R1 (at 2e92143b) failed closed on missing and empty artifacts but still
copied every file of the fixture directory, so a stale `*.smc` left next to a probe was taken for
the compiler's output, and it ran a copy of smc without its file suffix; R2 (659e5e49) fixed that.
R3 treats every Windows reparse point (junction, mount point) like a symbolic link, deletes its
temporary directories without following either, and makes `verdict` reject malformed records.
R4 records an operating-system error while a probe is prepared, or while its artifact is read, as
that probe's error (`error:setup_<type>`, `error:artifact_io_<type>`); R3 (e7bf9167) let it end the
whole run without a report.
The revision at 2724c01e (git blob b8885130) produced the frozen o0_identity.json; it is not
rewritten.

Usage:
    python3 -I o0_identity.py <repo_root> <baseline_smc> <candidate_smc> <out_json>

Inputs. tests/fixtures/sapa_daix must hold exactly the 78 probes listed in
ORIGINAL_MANIFEST.sha256 and expected.json (both pinned below), plus only the metadata files in
META_FILES. Any other file, any symbolic link or reparse point (in the fixture root, the path from
the repository to it, or anywhere inside) and any non-regular file is rejected. Every probe's
bytes are checked against the manifest before the run and again after it.

Compiling. Each probe is compiled once per binary in a fresh temporary directory that holds only
the pinned files of the probe's own directory (its imports are same-directory files), written
from the verified bytes. The output name is new for every compile and must not exist before it.
smc is run from its own path, never copied, and without a shell. A compile counts as successful
only with exit status 0 and a fresh, regular, non-empty, unlinked artifact inside that directory,
with the copied inputs unchanged afterwards. The compiler path itself may be a link; it is identified
by the SHA-256 of the file it resolves to, taken before and after the run.

Exit status: 0 when every probe has a verdict, the verdicts add up to 78 and none is an error;
1 when the run finished with an error verdict; 2 on bad arguments or inputs (code in brackets).
Exit 0 says only that the tool ran cleanly. It is not a qualification result, and a probe that
fails on both sides is reported as not compiling, never as identical.
"""
import hashlib
import json
import os
import re
import secrets
import stat
import subprocess
import sys
import tempfile
from pathlib import Path, PurePosixPath

SCRIPT_REVISION = "R4"
PROBES = 78
PINNED = {
    "ORIGINAL_MANIFEST.sha256": "25aedf6754664545bcd5167444cb2b48e43c4eb69416b7786ca10a38ba4ad0dc",
    "expected.json": "bae445909df23c34009f5d7214fd3cda054432ba967341ae53d3427e7987c703",
}
META_FILES = frozenset({"ORIGINAL_MANIFEST.sha256", "expected.json", ".gitattributes", "derived.json",
                        "reference_s12.json", "reference_study.json"})
FIXTURE = Path("tests/fixtures/sapa_daix")
TIMEOUT = 300
MANIFEST_LINE = re.compile(r"([0-9a-f]{64})  probes/(.+)")
HEX64 = re.compile(r"[0-9a-f]{64}")
FILE_ATTRIBUTE_REPARSE_POINT = 0x400


def lstat(path):
    """os.lstat, looked up at call time (tests replace it to imitate Windows metadata)."""
    return os.lstat(path)


def is_link(st) -> bool:
    """A symbolic link, or any Windows reparse point such as a directory junction."""
    return (stat.S_ISLNK(st.st_mode)
            or bool(getattr(st, "st_file_attributes", 0) & FILE_ATTRIBUTE_REPARSE_POINT)
            or bool(getattr(st, "st_reparse_tag", 0)))


def remove_tree(path):
    """Delete path. A link or reparse point is removed itself, never followed."""
    st = lstat(path)
    if is_link(st):
        try:
            os.unlink(path)
        except OSError:
            os.rmdir(path)
        return
    if stat.S_ISDIR(st.st_mode):
        for name in os.listdir(path):
            remove_tree(os.path.join(path, name))
        os.rmdir(path)
    else:
        os.unlink(path)


class InputError(Exception):
    """The inputs failed verification; nothing was compared. `code` names the check."""

    def __init__(self, code, message):
        super().__init__(f"[{code}] {message}")
        self.code = code


def sha(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def safe_id(pid) -> bool:
    """A relative path of plain names joined by '/', ending in '.sm' (as tests/sapa_daix_witnesses.rs)."""
    def plain(part):
        return (part != "" and any(c != "." for c in part)
                and all(c.isascii() and (c.isalnum() or c in "_.") for c in part))
    return isinstance(pid, str) and pid.endswith(".sm") and all(plain(p) for p in pid.split("/"))


def check_ids(what, ids):
    seen, folded = set(), set()
    for pid in ids:
        if not safe_id(pid):
            raise InputError("E_PATH", f"{what}: unsafe probe path {pid!r}")
        if pid in seen:
            raise InputError("E_DUP", f"{what}: {pid!r} listed twice")
        if pid.casefold() in folded:
            raise InputError("E_DUP", f"{what}: {pid!r} differs from another probe only by case")
        seen.add(pid)
        folded.add(pid.casefold())
    if len(seen) != PROBES:
        raise InputError("E_COUNT", f"{what}: {len(seen)} probes, expected {PROBES}")
    return seen


def read_regular(root: Path, rel: str) -> bytes:
    """Bytes of root/rel, which must be a regular file reached without any link."""
    path, st = root, None
    for part in PurePosixPath(rel).parts:
        path = path / part
        try:
            st = lstat(path)
        except FileNotFoundError:
            raise InputError("E_MISSING", f"{rel}: missing") from None
        except OSError as e:
            raise InputError("E_IO", f"{rel}: {e.strerror}") from None
        if is_link(st):
            raise InputError("E_LINK", f"{rel}: link not allowed (symbolic link or reparse point)")
    if st is None or not stat.S_ISREG(st.st_mode):
        raise InputError("E_TYPE", f"{rel}: not a regular file")
    try:
        return path.read_bytes()
    except OSError as e:
        raise InputError("E_IO", f"{rel}: {e.strerror}") from None


def parse_manifest(data: bytes):
    try:
        text = data.decode("utf-8")
    except UnicodeDecodeError:
        raise InputError("E_MANIFEST", "ORIGINAL_MANIFEST.sha256 is not UTF-8") from None
    if "\r" in text or not text.endswith("\n"):
        raise InputError("E_MANIFEST", "ORIGINAL_MANIFEST.sha256 must use LF and end with a newline")
    out = []
    for line in text[:-1].split("\n"):
        m = MANIFEST_LINE.fullmatch(line)
        if not m:
            raise InputError("E_MANIFEST", f"bad manifest line {line!r}")
        out.append((m.group(2), m.group(1)))
    return out


def parse_expected(data: bytes):
    try:
        rows = json.loads(data.decode("utf-8"))
    except (UnicodeDecodeError, ValueError):
        raise InputError("E_JSON", "expected.json is not valid UTF-8 JSON") from None
    if not isinstance(rows, list) or not all(isinstance(r, dict) and isinstance(r.get("probe"), str)
                                             for r in rows):
        raise InputError("E_SHAPE", "expected.json must be a list of objects with a string 'probe'")
    return [r["probe"] for r in rows]


def inventory(root: Path):
    """Every file under root as a '/'-joined relative path. Links and special files are rejected."""
    found = set()
    for dirpath, dirnames, filenames in os.walk(root, followlinks=False):
        for name in dirnames + filenames:
            p = Path(dirpath) / name
            rel = p.relative_to(root).as_posix()
            st = lstat(p)
            if is_link(st):
                raise InputError("E_LINK", f"disk: link not allowed (symbolic link or reparse point): {rel}")
            if name in filenames:
                if not stat.S_ISREG(st.st_mode):
                    raise InputError("E_TYPE", f"disk: not a regular file: {rel}")
                found.add(rel)
    return found


def load_fixture(root: Path, pinned=PINNED):
    """Verify the fixture and return {probe ID: bytes} in manifest order."""
    root = Path(root)
    try:
        st = lstat(root)
    except OSError:
        raise InputError("E_ROOT", f"fixture root {root} is missing") from None
    if is_link(st):
        raise InputError("E_LINK", f"fixture root {root} is a link or reparse point")
    root = root.resolve()
    if not root.is_dir():
        raise InputError("E_ROOT", f"fixture root {root} is not a directory")
    lists = {}
    for name, want in pinned.items():
        data = read_regular(root, name)
        if sha(data) != want:
            raise InputError("E_PIN", f"{name}: SHA-256 {sha(data)} is not the pinned {want}")
        lists[name] = data
    hashes = parse_manifest(lists["ORIGINAL_MANIFEST.sha256"])
    listed = check_ids("manifest", [pid for pid, _ in hashes])
    expected = check_ids("expected.json", parse_expected(lists["expected.json"]))
    if expected != listed:
        raise InputError("E_LIST", f"expected.json and manifest differ: {sorted(expected ^ listed)}")
    disk = inventory(root)
    extra = sorted(disk - listed - META_FILES)
    if extra:
        raise InputError("E_EXTRA", f"files not in the manifest: {extra}")
    missing = sorted(listed - disk)
    if missing:
        raise InputError("E_MISSING", f"probes missing on disk: {missing}")
    files = {}
    for pid, h in hashes:
        data = read_regular(root, pid)
        if sha(data) != h:
            raise InputError("E_BYTES", f"{pid}: bytes differ from the original")
        files[pid] = data
    return files


def verify_fixture(root: Path, pinned=PINNED):
    """Return the 78 probe IDs, in manifest order, after checking pins, inventory, bytes and paths."""
    return list(load_fixture(root, pinned))


def command(smc):
    """argv prefix for smc: a path to the executable itself, or a ready argv list (tests)."""
    if isinstance(smc, (list, tuple)):
        if not smc or not all(isinstance(a, (str, os.PathLike)) for a in smc):
            raise InputError("E_SMC", "compiler command must be a non-empty list of strings")
        return [os.fspath(a) for a in smc]
    if not isinstance(smc, (str, os.PathLike)):
        raise InputError("E_SMC", f"compiler must be a path, not {type(smc).__name__}")
    p = Path(smc)
    if not p.is_file():
        raise InputError("E_SMC", f"compiler {p} is not a file")
    return [str(p.resolve())]


def command_sha(smc) -> str:
    """SHA-256 of the executable, or of every existing file named in a command list."""
    h = hashlib.sha256()
    for a in command(smc):
        if os.path.isfile(a):
            h.update(Path(a).read_bytes())
    return h.hexdigest()


def plain_name(name) -> bool:
    return (isinstance(name, str) and name not in ("", ".", "..") and "/" not in name and "\\" not in name
            and ":" not in name and "\0" not in name)


def check_artifact(workdir: Path, out_name: str):
    """(status, bytes) for an artifact that must be a fresh regular file directly inside workdir."""
    out = workdir / out_name
    try:
        st = lstat(out)
    except FileNotFoundError:
        return "error:missing_artifact", None
    if stat.S_ISLNK(st.st_mode):
        return "error:symlink_artifact", None
    if is_link(st):
        return "error:reparse_artifact", None
    if not stat.S_ISREG(st.st_mode):
        return "error:not_regular_artifact", None
    if st.st_nlink != 1:
        return "error:linked_artifact", None
    if Path(os.path.realpath(out)).parent != Path(os.path.realpath(workdir)):
        return "error:outside_artifact", None
    with open(out, "rb") as f:
        fst = os.fstat(f.fileno())
        if (fst.st_ino, fst.st_dev) != (st.st_ino, st.st_dev):
            return "error:replaced_artifact", None
        data = f.read()
    if not data:
        return "error:empty_artifact", None
    return "ok", data


def compile_one(smc, workdir: Path, src_name: str, out_name: str):
    """One O0 compile in workdir. Status: ok, fail (exit 1, no artifact) or error:<reason>."""
    if not plain_name(src_name) or not plain_name(out_name):
        raise InputError("E_PATH", f"compile_one takes plain file names: {src_name!r}, {out_name!r}")
    workdir = Path(workdir)
    rec = {"status": None, "exit": None, "artifact_sha256": None, "artifact_bytes": None, "stderr_head": ""}
    if os.path.lexists(workdir / out_name):
        rec["status"] = "error:preexisting_artifact"
        return rec
    argv = command(smc) + ["compile", src_name, "-o", out_name, "--opt-level", "O0"]
    try:
        r = subprocess.run(argv, cwd=workdir, capture_output=True, timeout=TIMEOUT, shell=False)
    except subprocess.TimeoutExpired:
        rec["status"] = "error:timeout"
        return rec
    except OSError as e:
        rec["status"] = f"error:launch_{type(e).__name__}"
        return rec
    rec["exit"] = r.returncode
    rec["stderr_head"] = r.stderr.decode("utf-8", "replace")[:200]
    if r.returncode < 0:
        rec["status"] = f"error:signal_{-r.returncode}"
    elif r.returncode == 1:
        rec["status"] = "error:artifact_on_failure" if os.path.lexists(workdir / out_name) else "fail"
    elif r.returncode != 0:
        rec["status"] = f"error:exit_{r.returncode}"
    else:
        try:
            status, data = check_artifact(workdir, out_name)
        except OSError as e:
            status, data = f"error:artifact_io_{type(e).__name__}", None
        rec["status"] = status
        if data is not None:
            rec.update(artifact_sha256=sha(data), artifact_bytes=len(data))
    return rec


def compile_isolated(smc, files, pid: str, label: str):
    """Compile one probe in a fresh directory holding only the pinned files of its own directory."""
    rec = {"status": "error:setup", "exit": None, "artifact_sha256": None, "artifact_bytes": None,
           "stderr_head": ""}
    try:
        work = Path(tempfile.mkdtemp(prefix=f"o0_{label}_"))
    except OSError as e:
        rec["status"] = f"error:setup_{type(e).__name__}"
        return rec
    try:
        pdir = PurePosixPath(pid).parent
        inputs = {rel: data for rel, data in files.items() if PurePosixPath(rel).parent == pdir}
        try:
            for rel, data in inputs.items():
                dest = work.joinpath(*PurePosixPath(rel).parts)
                dest.parent.mkdir(parents=True, exist_ok=True)
                with open(dest, "xb") as f:
                    f.write(data)
        except OSError as e:
            rec["status"] = f"error:setup_{type(e).__name__}"
            return rec
        src = work.joinpath(*PurePosixPath(pid).parts)
        out_name = f"{src.stem}.{label}.{secrets.token_hex(8)}.O0.smc"
        rec = compile_one(smc, src.parent, src.name, out_name)
        for rel, data in inputs.items():
            try:
                same = read_regular(work, rel) == data
            except InputError:
                same = False
            if not same:
                rec.update(status="error:input_mutated", artifact_sha256=None, artifact_bytes=None)
                break
    finally:
        try:
            remove_tree(work)
        except OSError:
            rec.update(status="error:cleanup_failed", artifact_sha256=None, artifact_bytes=None)
    return rec


def compile_all(smc, fixture: Path, probes, label: str, pinned=PINNED):
    """Compile each listed probe in isolation. The fixture is verified first and every input copied
    from the verified bytes, so nothing outside the manifest reaches the compiler."""
    files = load_fixture(fixture, pinned)
    unknown = [p for p in probes if p not in files]
    if unknown:
        raise InputError("E_LIST", f"unknown probes: {unknown}")
    command(smc)
    return {pid: compile_isolated(smc, files, pid, label) for pid in probes}


def valid_record(r) -> bool:
    """A compile record as compile_one makes it: ok with exit 0 and a real hash and size, fail with
    exit 1 and neither, or error:<reason>. Anything else is malformed."""
    if not isinstance(r, dict) or not isinstance(r.get("status"), str):
        return False
    status, code = r["status"], r.get("exit")
    digest, size = r.get("artifact_sha256"), r.get("artifact_bytes")
    if status == "ok":
        return (type(code) is int and code == 0 and isinstance(digest, str)
                and HEX64.fullmatch(digest) is not None and type(size) is int and size > 0)
    if status == "fail":
        return type(code) is int and code == 1 and digest is None and size is None
    return status.startswith("error:") and len(status) > len("error:")


def verdict(b, c):
    if not valid_record(b) or not valid_record(c):
        return "error"
    if b["status"].startswith("error") or c["status"].startswith("error"):
        return "error"
    if b["status"] == "ok" and c["status"] == "ok":
        if b["artifact_sha256"] == c["artifact_sha256"]:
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
        b = base_res.get(pid) if isinstance(base_res, dict) else None
        c = cand_res.get(pid) if isinstance(cand_res, dict) else None
        v = verdict(b, c)
        rows.append({"probe": pid, "baseline": b, "candidate": c, "verdict": v})
        counts[v] = counts.get(v, 0) + 1
    return rows, counts


def check_fixture_path(repo: Path):
    """No link or reparse point on the path from the repository to the fixture root."""
    path = Path(repo)
    for part in FIXTURE.parts:
        path = path / part
        try:
            st = lstat(path)
        except OSError:
            raise InputError("E_ROOT", f"{path} is missing") from None
        if is_link(st):
            raise InputError("E_LINK", f"{path} is a link or reparse point")


def run(repo: Path, base_smc, cand_smc, pinned=PINNED, compile_fn=compile_all):
    fixture = Path(repo) / FIXTURE
    check_fixture_path(repo)
    probes = verify_fixture(fixture, pinned)
    before = (command_sha(base_smc), command_sha(cand_smc))
    b = compile_fn(base_smc, fixture, probes, "base")
    c = compile_fn(cand_smc, fixture, probes, "cand")
    if verify_fixture(fixture, pinned) != probes:
        raise InputError("E_MUTATED", "the fixture changed during the run")
    if (command_sha(base_smc), command_sha(cand_smc)) != before:
        raise InputError("E_SMC", "a compiler binary changed during the run")
    rows, counts = compare(b, c, probes)
    ok = len(rows) == PROBES and sum(counts.values()) == PROBES and "error" not in counts
    return {"script_revision": SCRIPT_REVISION, "baseline_smc_sha256": before[0],
            "candidate_smc_sha256": before[1], "probes": len(probes), "counts": counts, "ok": ok,
            "ok_means": "every probe has a verdict and no tool error; not a qualification result",
            "rows": rows}


def main(argv):
    if len(argv) != 5:
        print("usage: o0_identity.py <repo_root> <baseline_smc> <candidate_smc> <out_json> [E_ARGS]",
              file=sys.stderr)
        return 2
    repo, base_smc, cand_smc, out = (Path(a) for a in argv[1:5])
    try:
        if os.path.lexists(out):
            raise InputError("E_OUT", f"{out} exists; the output is never overwritten")
        result = run(repo, base_smc, cand_smc)
        with open(out, "x", encoding="utf-8") as f:
            f.write(json.dumps(result, indent=2) + "\n")
    except InputError as e:
        print(f"input verification failed: {e}", file=sys.stderr)
        return 2
    except OSError as e:
        print(f"input verification failed: [E_IO] {e.strerror}: {e.filename}", file=sys.stderr)
        return 2
    print(json.dumps(result["counts"]))
    return 0 if result["ok"] else 1


if __name__ == "__main__":
    sys.exit(main(sys.argv))
