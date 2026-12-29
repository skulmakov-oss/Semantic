"""Tests of ../o0_identity/o0_identity.py: operating-system errors around one probe (standard library only).

They add to ../o0_identity/test_o0_identity.py. SAPA_TOOLS_DIR as in test_presence.py.
The compiler is replaced by a function, so a run over all 78 probes of the real fixture is quick.
"""
import errno
import json
import os
import shutil
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

HERE = Path(__file__).resolve().parent
TOOLS = Path(os.environ.get("SAPA_TOOLS_DIR", HERE.parent)).resolve()
REPO = HERE.parents[4]
sys.path.insert(0, str(TOOLS / "o0_identity"))
import o0_identity as o0  # noqa: E402

BAD = "A01/A01_main.sm"
OK = {"status": "ok", "exit": 0, "artifact_sha256": "a" * 64, "artifact_bytes": 1, "stderr_head": ""}


class FullDisk:
    def __init__(self, f):
        self.f = f

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.f.close()

    def write(self, data):
        self.f.write(data[:1])
        raise OSError(errno.ENOSPC, "No space left on device")


class OneProbeFails(unittest.TestCase):
    """One probe hits an error on the candidate side; the report must hold all 78 and exit 1."""

    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="o0_setup_test_"))
        self.addCleanup(shutil.rmtree, self.tmp, True)
        self.work = self.tmp / "work"
        self.work.mkdir()
        (self.work / "not ours.txt").write_text("keep")
        p = mock.patch.object(tempfile, "tempdir", str(self.work))
        p.start()
        self.addCleanup(p.stop)

    def check(self, status, *patches):
        out = self.tmp / "out.json"
        with mock.patch.object(o0, "compile_one", lambda *a: dict(OK)):
            for p in patches:
                p.start()
            try:
                code = o0.main(["o0", str(REPO), sys.executable, sys.executable, str(out)])
            finally:
                for p in patches:
                    p.stop()
        self.assertTrue(out.is_file(), "no report")
        report = json.loads(out.read_text(encoding="utf-8"))
        self.assertEqual((code, report["ok"], len(report["rows"])), (1, False, 78))
        self.assertEqual(report["counts"], {"error": 1, "identical": 77})
        row, = (r for r in report["rows"] if r["verdict"] == "error")
        self.assertEqual((row["probe"], row["baseline"]["status"]), (BAD, "ok"))
        self.assertEqual(row["candidate"], {"status": status, "exit": None, "artifact_sha256": None,
                                            "artifact_bytes": None, "stderr_head": ""})
        self.assertEqual([p.name for p in self.work.iterdir()], ["not ours.txt"])

    @staticmethod
    def is_bad(path):
        p = Path(path).as_posix()
        return "/o0_cand_" in p and p.endswith("/" + BAD)

    def test_open_failure(self):
        def fake(path, *a, **k):
            if self.is_bad(path):
                raise PermissionError(errno.EACCES, "denied", str(path))
            return open(path, *a, **k)
        self.check("error:setup_PermissionError", mock.patch.object(o0, "open", fake, create=True),
                   self.only_bad_probe())

    def test_write_failure(self):
        def fake(path, *a, **k):
            f = open(path, *a, **k)
            return FullDisk(f) if self.is_bad(path) else f
        self.check("error:setup_OSError", mock.patch.object(o0, "open", fake, create=True), self.only_bad_probe())

    def test_mkdir_failure(self):
        real, state = Path.mkdir, self

        def fake(path, *a, **k):
            if state.current == ("cand", BAD) and "o0_cand_" in str(path):
                raise PermissionError(errno.EACCES, "denied", str(path))
            return real(path, *a, **k)
        self.check("error:setup_PermissionError", mock.patch.object(Path, "mkdir", fake), self.track())

    def test_mkdtemp_failure(self):
        real, state = tempfile.mkdtemp, self

        def fake(*a, **k):
            if state.current == ("cand", BAD):
                raise FileNotFoundError(errno.ENOENT, "no temporary directory")
            return real(*a, **k)
        self.check("error:setup_FileNotFoundError", mock.patch.object(tempfile, "mkdtemp", fake), self.track())

    current = None

    def track(self):
        """Record which probe compile_isolated is working on."""
        real = o0.compile_isolated

        def tracked(smc, files, pid, label):
            self.current = (label, pid)
            return real(smc, files, pid, label)
        return mock.patch.object(o0, "compile_isolated", tracked)

    def only_bad_probe(self):
        """Give every other probe of BAD's directory its inputs without BAD, so that one probe fails."""
        real = o0.compile_isolated

        def narrowed(smc, files, pid, label):
            if pid != BAD:
                files = {k: v for k, v in files.items() if k != BAD}
            return real(smc, files, pid, label)
        return mock.patch.object(o0, "compile_isolated", narrowed)


class RealErrors(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="o0_setup_test_"))
        self.addCleanup(shutil.rmtree, self.tmp, True)

    def test_missing_temporary_directory(self):
        with mock.patch.object(tempfile, "tempdir", str(self.tmp / "missing")):
            rec = o0.compile_isolated([sys.executable], {"G/p.sm": b"x"}, "G/p.sm", "x")
        self.assertEqual((rec["status"], rec["artifact_sha256"]), ("error:setup_FileNotFoundError", None))
        self.assertEqual(o0.verdict(rec, dict(OK)), "error")

    def test_two_inputs_with_one_file_name(self):
        """A path of one input is the directory of another: a real mkdir or open error."""
        with mock.patch.object(tempfile, "tempdir", str(self.tmp)):
            rec = o0.compile_isolated([sys.executable], {"G/p.sm": b"x", "G/./p.sm/": b"y"}, "G/p.sm", "x")
        self.assertEqual(rec["status"], "error:setup_FileExistsError")
        self.assertEqual(list(self.tmp.iterdir()), [])

    def test_artifact_read_failure_is_that_probes_error(self):
        script = self.tmp / "smc.py"
        script.write_text("import sys\nopen(sys.argv[4], 'wb').write(b'A')\n")
        (self.tmp / "p.sm").write_text("x")
        real = open

        def fake(path, *a, **k):
            if str(path).endswith("p.out"):
                raise PermissionError(errno.EACCES, "denied", str(path))
            return real(path, *a, **k)
        with mock.patch.object(o0, "open", fake, create=True):
            rec = o0.compile_one([sys.executable, "-I", str(script)], self.tmp, "p.sm", "p.out")
        self.assertEqual((rec["status"], rec["exit"], rec["artifact_sha256"]),
                         ("error:artifact_io_PermissionError", 0, None))


if __name__ == "__main__":
    unittest.main()
