"""Which compiler outputs ../a09_order_fixed/a09_order.py accepts (standard library only).

Run: python3 -I -B -m unittest discover -s tests/fixtures/sapa_b08/evidence/tools_r5 -p 'test_*.py' -v

SAPA_TOOLS_DIR and the fake compiler and VM are those of ../tools_r4/test_a09_disasm.py. Here the fake
compiler makes the bad artifact itself, in a real process, and reports success; a full main() run
follows. The fake VM records every artifact it is started with.
"""
import importlib.util
import os
import unittest
from pathlib import Path
from unittest import mock

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("r4_tests", HERE.parent / "tools_r4" / "test_a09_disasm.py")
r4 = importlib.util.module_from_spec(spec)
spec.loader.exec_module(r4)

SENTINEL = b"external file, not an artifact\n"
BAD = '''    if mode in ("symlink", "dangling"): os.symlink(cfg["outside"] + ("" if mode == "symlink" else ".gone"), out); sys.exit(0)
    if mode == "dirlink": os.symlink(cfg["outside_dir"], out, target_is_directory=True); sys.exit(0)
    if mode == "hardlink": os.link(cfg["outside"], out); sys.exit(0)
    if mode == "junction":
        import _winapi
        _winapi.CreateJunction(cfg["outside_dir"], out); sys.exit(0)
    if mode == "directory": os.mkdir(out); sys.exit(0)
    if mode == "empty": open(out, "wb").close(); sys.exit(0)
    if mode == "noop": sys.exit(0)
'''
LOG_RUN = 'elif cmd == "run-smc":\n    open(cfg["ran"], "a").write(os.path.basename(args[0]) + "\\n")\n'
KEY = ("p1.sm", "one", "O0")
ART = "p1.one.O0.smc"


def can_symlink(tmp):
    try:
        os.symlink(tmp / "x", tmp / "symlink_probe")
    except OSError:
        return False
    os.unlink(tmp / "symlink_probe")
    return True


class Artifact(r4.A09):
    # The fixture and helpers of the R4 class without its tests, which run in their own module.
    locals().update({n: None for n in dir(r4.A09) if n.startswith("test_")})

    def setUp(self):
        super().setUp()
        fake = r4.FAKE.replace('    if mode == "noop": sys.exit(0)\n', BAD).replace('elif cmd == "run-smc":\n', LOG_RUN)
        self.assertIn("CreateJunction", fake)
        self.assertIn('cfg["ran"]', fake)
        for n in ("one.py", "two.py", "vm.py"):
            (self.tmp / n).write_text(fake, encoding="utf-8")
        self.outside = self.tmp / "outside.bin"
        self.outside.write_bytes(SENTINEL)
        self.outside_dir = self.tmp / "outside_dir"
        self.outside_dir.mkdir()
        (self.outside_dir / "keep.bin").write_bytes(SENTINEL)
        self.ran = self.tmp / "ran.txt"

    def rejected(self, mode, kind):
        """One bad artifact of eight: typed row, exit 1, never hashed or run, nothing outside touched."""
        code, rows = self.sweep(compile={"one.py:p1.sm:O0": mode}, outside=str(self.outside),
                                outside_dir=str(self.outside_dir), ran=str(self.ran))
        row = rows[KEY]
        with self.subTest("row"):
            self.assertEqual((code, row["compile_exit"], row.get("error_kind")), (1, 0, kind))
        with self.subTest("never hashed or run"):
            self.assertFalse({"artifact_sha256", "runs", "threshold"} & set(row))
            self.assertNotIn(ART, self.ran.read_text().split())
        self.assert_others_good(rows, KEY)
        self.assertEqual(self.outside.read_bytes(), SENTINEL)
        self.assertEqual([(p.name, p.read_bytes()) for p in self.outside_dir.iterdir()], [("keep.bin", SENTINEL)])
        self.assertEqual(os.stat(self.outside).st_nlink, 1, "the run directory was not removed")

    def need_symlinks(self):
        if not can_symlink(self.tmp):
            self.skipTest("this account may not create symbolic links")

    def test_normal_artifact_is_accepted_and_run(self):
        code, rows = self.sweep(ran=str(self.ran))
        self.assertEqual(code, 0)
        self.assert_others_good(rows)
        self.assertEqual(len(set(self.ran.read_text().split())), 8)

    def test_symlink_to_an_external_file(self):
        self.need_symlinks()
        self.rejected("symlink", "symlink_artifact")

    def test_dangling_symlink(self):
        self.need_symlinks()
        self.rejected("dangling", "symlink_artifact")

    def test_symlink_to_a_directory(self):
        self.need_symlinks()
        self.rejected("dirlink", "symlink_artifact")

    def test_hardlink_to_an_external_file(self):
        self.rejected("hardlink", "linked_artifact")

    @unittest.skipUnless(os.name == "nt", "directory junctions exist only on Windows")
    def test_junction(self):
        self.rejected("junction", "reparse_artifact")

    def test_directory(self):
        self.rejected("directory", "not_regular_artifact")

    def test_empty_file(self):
        self.rejected("empty", "empty_artifact")

    def test_missing_file(self):
        self.rejected("noop", "no_artifact")

    def test_failed_lookup_is_that_rows_error(self):
        real = os.lstat
        seen = []

        def fake(path, *a, **k):  # the first lookup, before the compile, succeeds; the second fails
            if os.path.basename(os.fspath(path)) == ART:
                seen.append(path)
                if len(seen) == 2:
                    raise PermissionError(13, "injected")
            return real(path, *a, **k)
        with mock.patch.object(os, "lstat", fake), mock.patch.object(os.path, "lexists", lambda p: self.exists(fake, p)):
            self.rejected("ok", "artifact_lookup_PermissionError")

    @staticmethod
    def exists(lstat, path):
        try:
            lstat(path)
        except OSError:
            return False
        return True

    def test_artifact_that_cannot_be_opened_is_that_rows_error(self):
        def failing(real):
            def fake(path, *a, **k):
                if os.path.basename(str(path)) == ART:
                    raise PermissionError(13, "injected")
                return real(path, *a, **k)
            return fake
        with mock.patch.object(self.a09, "open", failing(open), create=True), \
                mock.patch.object(Path, "read_bytes", failing(Path.read_bytes)):
            self.rejected("ok", "artifact_open_PermissionError")

    def test_reparse_point_that_is_neither_symlink_nor_directory(self):
        """Windows metadata imitated, so the attribute check is covered on every platform."""
        real = os.lstat

        class St:
            def __init__(self, st):
                self.st = st
                self.st_file_attributes = 0x420

            def __getattr__(self, n):
                return getattr(self.st, n)
        f = self.tmp / "cloud.smc"
        f.write_bytes(b"x")
        with mock.patch.object(os, "lstat", lambda p, *a, **k: St(real(p, *a, **k))):
            self.assertEqual(self.a09.artifact_error(f), "reparse_artifact")


if __name__ == "__main__":
    unittest.main()
