"""How ../o0_causes/disasm_diff.py treats its probes file (standard library only).

SAPA_TOOLS_DIR and the fake compiler and disassembler are those of ../tools_r4/test_a09_disasm.py.
"""
import contextlib
import importlib.util
import io
import subprocess
import sys
import unittest
from pathlib import Path
from unittest import mock

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("r4_tests", HERE.parent / "tools_r4" / "test_a09_disasm.py")
r4 = importlib.util.module_from_spec(spec)
spec.loader.exec_module(r4)


class ProbesFile(r4.DisasmDiff):
    # The fixture and helpers of the R4 class without its tests, which run in their own module.
    locals().update({n: None for n in dir(r4.DisasmDiff) if n.startswith("test_")})

    def setUp(self):
        super().setUp()
        self.file = self.tmp / "probes.txt"
        self.started = []
        run = subprocess.run  # the wrapper of ToolCase
        p = mock.patch.object(subprocess, "run", lambda argv, *a, **k: self.started.append(argv) or run(argv, *a, **k))
        p.start()
        self.addCleanup(p.stop)

    def argv(self):
        return ["dd", r4.REPO, self.tmp / "vm.py", self.out, "x", self.tmp / "one.py", self.tmp / "two.py", self.file]

    def refused(self, code):
        """Exit 2 with a typed message; no output directory, no process started."""
        err = io.StringIO()
        try:
            with contextlib.redirect_stderr(err):
                status = self.call(self.dd, self.argv(), {})
        except Exception as e:  # what a user sees as a traceback
            self.fail(f"uncaught {type(e).__name__}")
        self.assertEqual((status, self.started, self.out.exists()), (2, [], False))
        self.assertIn(f"input verification failed: [{code}] ", err.getvalue())

    def test_missing_file(self):
        self.refused("E_PROBES_READ")

    def test_directory_instead_of_a_file(self):
        self.file.mkdir()
        self.refused("E_PROBES_READ")

    def test_file_without_read_permission(self):
        self.file.write_text(self.PROBES[0])
        real = Path.read_text

        def denied(path, *a, **k):
            if path == self.file:
                raise PermissionError(13, "Permission denied", str(path))
            return real(path, *a, **k)
        with mock.patch.object(Path, "read_text", denied):
            self.refused("E_PROBES_READ")

    def test_bytes_that_are_not_utf8(self):
        good = self.PROBES[0].encode() + b"\n"
        for name, data in (("stray byte", good + b"\x98\n"), ("cut sequence", good + b"\xd0"),
                           ("UTF-16", good.decode().encode("utf-16"))):
            with self.subTest(name):
                self.file.write_bytes(data)
                self.refused("E_PROBES_UTF8")

    def test_unknown_probe_keeps_its_code(self):
        for data in ("A01/nothing.sm\n", "A01/\u0416.sm\n", "\n \n"):
            with self.subTest(data=data):
                self.file.write_bytes(data.encode("utf-8"))
                self.refused("E_LIST")

    def test_existing_results_stay(self):
        (self.out / "x").mkdir(parents=True)
        (self.out / "x" / "summary.json").write_text("old")
        with contextlib.redirect_stderr(io.StringIO()):
            self.assertEqual(self.call(self.dd, self.argv(), {}), 2)
        self.assertEqual([(p.name, p.read_text()) for p in (self.out / "x").iterdir()], [("summary.json", "old")])

    def test_real_process_gives_exit_2_and_no_traceback(self):
        r = r4.REAL_RUN([sys.executable, "-I", "-B", r4.TOOLS / "o0_causes" / "disasm_diff.py", *self.argv()[1:]],
                        capture_output=True, timeout=120)
        self.assertNotIn(b"Traceback", r.stderr)
        self.assertEqual((r.returncode, self.out.exists()), (2, False))
        self.assertIn(b"[E_PROBES_READ]", r.stderr)

    def test_valid_files_are_read_as_before(self):
        text = "\n".join(self.PROBES)
        for i, data in enumerate((text + "\n", text, text.replace("\n", "\r\n") + "\r\n",
                                  "\n  " + text.replace("\n", " \n\n\t") + "\n\n")):
            with self.subTest(i):
                self.file.write_bytes(data.encode())
                self.out = self.tmp / f"out{i}"
                self.assertEqual(self.call(self.dd, self.argv(), {}), 0)
                s = self.summary()
                self.assertEqual(list(s), self.PROBES)
                for p in self.PROBES:
                    self.assert_good(p, s[p])


if __name__ == "__main__":
    unittest.main()
