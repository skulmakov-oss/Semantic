"""Negative and positive tests for o0_identity.py (standard library only, fake compiler, no Rust build).

Run: python3 -I -m unittest discover -s tests/fixtures/sapa_b08/evidence/o0_identity -p 'test_*.py' -v
"""
import hashlib
import json
import os
import shutil
import stat
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import o0_identity as o0  # noqa: E402

FAKE = r'''#!/usr/bin/env python3
import os, signal, sys, time
mode = os.environ.get("FAKE_MODE", "ok:A")
out = sys.argv[sys.argv.index("-o") + 1]
if mode.startswith("ok:"):
    open(out, "wb").write(mode[3:].encode()); sys.exit(0)
if mode == "ok_nofile": sys.exit(0)
if mode == "empty": open(out, "wb").close(); sys.exit(0)
if mode == "exit1": sys.exit(1)
if mode == "exit2": sys.exit(2)
if mode == "sleep": time.sleep(5); sys.exit(0)
if mode == "signal": os.kill(os.getpid(), signal.SIGKILL)
sys.exit(3)
'''


def old_verdict(b, c):
    """The verdict logic of the revision at 2724c01e, kept here to show the defect."""
    if b["exit"] == 0:
        return ("identical" if c["artifact_sha256"] == b["artifact_sha256"]
                else ("candidate_fails" if c["exit"] != 0 else "differs"))
    return "baseline_does_not_compile" + ("; candidate_compiles" if c["exit"] == 0 else "")


class Fake:
    def __init__(self):
        self.dir = Path(tempfile.mkdtemp(prefix="o0_fake_"))
        self.smc = self.dir / "smc"
        self.smc.write_text(FAKE)
        self.smc.chmod(self.smc.stat().st_mode | stat.S_IEXEC)
        (self.dir / "p.sm").write_text("fn main() { return; }\n")

    def compile(self, mode, out="p.out"):
        os.environ["FAKE_MODE"] = mode
        try:
            return o0.compile_one(self.smc, self.dir, "p.sm", out)
        finally:
            del os.environ["FAKE_MODE"]

    def close(self):
        shutil.rmtree(self.dir)


class CompileAndVerdict(unittest.TestCase):
    def setUp(self):
        self.f = Fake()

    def tearDown(self):
        self.f.close()

    def pair(self, bmode, cmode):
        b = self.f.compile(bmode, "b.out")
        c = self.f.compile(cmode, "c.out")
        return b, c

    def test_both_exit_0_without_artifact_is_error_and_old_logic_said_identical(self):
        b, c = self.pair("ok_nofile", "ok_nofile")
        self.assertEqual(b["status"], "error:missing_artifact")
        self.assertEqual(o0.verdict(b, c), "error")
        self.assertEqual(old_verdict(b, c), "identical")

    def test_baseline_without_artifact_and_candidate_exit_1_is_error_and_old_logic_said_identical(self):
        b, c = self.pair("ok_nofile", "exit1")
        self.assertEqual(c["status"], "fail")
        self.assertEqual(o0.verdict(b, c), "error")
        self.assertEqual(old_verdict(b, c), "identical")

    def test_empty_artifact_on_baseline_side_is_error(self):
        b, c = self.pair("empty", "ok:A")
        self.assertEqual(b["status"], "error:empty_artifact")
        self.assertEqual(o0.verdict(b, c), "error")

    def test_empty_artifact_on_candidate_side_is_error(self):
        b, c = self.pair("ok:A", "empty")
        self.assertEqual(c["status"], "error:empty_artifact")
        self.assertEqual(o0.verdict(b, c), "error")

    def test_valid_baseline_and_failed_candidate_is_never_identical(self):
        b, c = self.pair("ok:A", "exit1")
        self.assertEqual(o0.verdict(b, c), "candidate_fails")

    def test_timeout_is_error(self):
        saved = o0.TIMEOUT
        o0.TIMEOUT = 1
        try:
            r = self.f.compile("sleep")
        finally:
            o0.TIMEOUT = saved
        self.assertEqual(r["status"], "error:timeout")
        self.assertEqual(o0.verdict(r, self.f.compile("ok:A")), "error")

    def test_signal_is_error(self):
        r = self.f.compile("signal")
        self.assertTrue(r["status"].startswith("error:signal_"), r)

    def test_exit_code_other_than_0_or_1_is_error(self):
        r = self.f.compile("exit2")
        self.assertEqual(r["status"], "error:exit_2")
        self.assertEqual(o0.verdict(self.f.compile("ok:A"), r), "error")

    def test_identical_positive(self):
        b, c = self.pair("ok:A", "ok:A")
        self.assertEqual(o0.verdict(b, c), "identical")

    def test_differs_positive(self):
        b, c = self.pair("ok:A", "ok:B")
        self.assertEqual(o0.verdict(b, c), "differs")


def sha(b):
    return hashlib.sha256(b).hexdigest()


class Inventory(unittest.TestCase):
    """A synthetic 78-probe fixture with its own manifest, expected.json and pins."""

    def setUp(self):
        self.root = Path(tempfile.mkdtemp(prefix="o0_fx_"))
        self.ids = [f"G{i // 10}/p{i:02d}.sm" for i in range(78)]
        for pid in self.ids:
            p = self.root / pid
            p.parent.mkdir(parents=True, exist_ok=True)
            p.write_bytes(f"fn main() {{ return; }} // {pid}\r\n".encode())
        self.write_meta(self.ids, self.ids)

    def tearDown(self):
        shutil.rmtree(self.root)

    def write_meta(self, manifest_ids, expected_ids):
        lines = [f"{sha((self.root / i).read_bytes()) if (self.root / i).exists() else '0' * 64}  probes/{i}"
                 for i in manifest_ids]
        (self.root / "ORIGINAL_MANIFEST.sha256").write_text("\n".join(lines) + "\n")
        (self.root / "expected.json").write_text(json.dumps([{"probe": i} for i in expected_ids]))

    def pins(self):
        return {n: sha((self.root / n).read_bytes()) for n in ("ORIGINAL_MANIFEST.sha256", "expected.json")}

    def test_valid_fixture_passes(self):
        self.assertEqual(len(o0.verify_fixture(self.root, self.pins())), 78)

    def test_changed_pin_is_rejected(self):
        pins = self.pins()
        pins["expected.json"] = "0" * 64
        with self.assertRaises(o0.InputError):
            o0.verify_fixture(self.root, pins)

    def test_missing_probe_id_is_rejected(self):
        self.write_meta(self.ids[:-1], self.ids[:-1])
        with self.assertRaisesRegex(o0.InputError, "77 probes"):
            o0.verify_fixture(self.root, self.pins())

    def test_extra_probe_on_disk_is_rejected(self):
        (self.root / "G0" / "extra.sm").write_bytes(b"fn main() { return; }\n")
        with self.assertRaisesRegex(o0.InputError, "79 probes"):
            o0.verify_fixture(self.root, self.pins())

    def test_duplicate_probe_id_is_rejected(self):
        dup = self.ids[:-1] + [self.ids[0]]
        self.write_meta(dup, self.ids)
        with self.assertRaisesRegex(o0.InputError, "listed twice"):
            o0.verify_fixture(self.root, self.pins())

    def test_changed_probe_byte_is_rejected(self):
        p = self.root / self.ids[5]
        data = bytearray(p.read_bytes())
        data[0] ^= 1
        p.write_bytes(bytes(data))
        with self.assertRaisesRegex(o0.InputError, "bytes differ"):
            o0.verify_fixture(self.root, self.pins())

    def test_unsafe_paths_are_rejected(self):
        for bad in ("../x.sm", "/abs.sm", "C:/x.sm", "a\\b.sm", "./x.sm", "G0//x.sm"):
            ids = self.ids[:-1] + [bad]
            self.write_meta(ids, ids)
            with self.assertRaisesRegex(o0.InputError, "unsafe probe path", msg=bad):
                o0.verify_fixture(self.root, self.pins())

    def test_symlink_is_rejected(self):
        os.symlink(self.root / self.ids[0], self.root / "G0" / "link.sm")
        with self.assertRaisesRegex(o0.InputError, "link not allowed"):
            o0.verify_fixture(self.root, self.pins())

    def test_run_fails_closed_and_counts_add_up(self):
        repo = self.root.parent / (self.root.name + "_repo")
        (repo / "tests/fixtures").mkdir(parents=True)
        os.symlink(self.root, repo / "tests/fixtures/sapa_daix")
        smc = repo / "smc"
        smc.write_bytes(b"x")

        def fake_compile(_smc, _fx, probes, label):
            res = {p: {"status": "ok", "exit": 0, "artifact_sha256": "a" * 64, "artifact_bytes": 1}
                   for p in probes}
            if label == "cand":
                res[probes[0]] = {"status": "error:missing_artifact", "exit": 0,
                                  "artifact_sha256": None, "artifact_bytes": None}
            return res
        try:
            out = o0.run(repo, smc, smc, self.pins(), fake_compile)
        finally:
            shutil.rmtree(repo)
        self.assertEqual(sum(out["counts"].values()), 78)
        self.assertEqual(out["counts"].get("error"), 1)
        self.assertFalse(out["ok"])


if __name__ == "__main__":
    unittest.main()
