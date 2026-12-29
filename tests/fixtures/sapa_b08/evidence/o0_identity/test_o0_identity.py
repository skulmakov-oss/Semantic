"""Negative and positive tests for o0_identity.py (standard library only, fake compiler, no Rust build).

Run: python3 -I -m unittest discover -s tests/fixtures/sapa_b08/evidence/o0_identity -p 'test_*.py' -v

The fake compiler is a Python script started as [sys.executable, "-I", fake.py], so the same tests
run on Linux and Windows. Tests that need a feature the platform lacks (POSIX signals, symbolic
links without privilege) are skipped with the reason printed; each has a platform-neutral
counterpart that always runs.
"""
import hashlib
import json
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import o0_identity as o0  # noqa: E402

REPO = HERE.parents[4]

FAKE = r'''
import hashlib, json, os, signal, sys, time
cfg = json.loads(os.environ.get("FAKE_CONFIG", "{}"))
src = sys.argv[sys.argv.index("compile") + 1]
out = sys.argv[sys.argv.index("-o") + 1]
mode = cfg.get("by_src", {}).get(src, cfg.get("mode", "ok:A"))
if cfg.get("log"):
    listing = sorted(os.path.relpath(os.path.join(d, n), os.path.join(os.getcwd(), ".."))
                     .replace(os.sep, "/") for d, _, fs in os.walk(os.path.join(os.getcwd(), "..")) for n in fs)
    with open(cfg["log"], "a", encoding="utf-8") as f:
        f.write(json.dumps({"argv": sys.argv[1:], "cwd": os.getcwd(), "out_existed": os.path.lexists(out),
                            "listing": listing}) + "\n")
def write(data):
    with open(out, "wb") as f:
        f.write(data)
if mode.startswith("ok:"):
    write(mode[3:].encode()); sys.exit(0)
if mode == "srcsha":
    data = open(src, "rb").read()
    if b"fn main" not in data:
        sys.exit(1)
    write(hashlib.sha256(data).hexdigest().encode()); sys.exit(0)
if mode == "noop": sys.exit(0)
if mode == "empty": write(b""); sys.exit(0)
if mode == "exit1": sys.exit(1)
if mode == "exit1_art": write(b"half"); sys.exit(1)
if mode == "exit2": sys.exit(2)
if mode == "exit255": sys.exit(255)
if mode == "sleep": time.sleep(30); sys.exit(0)
if mode == "sigkill": os.kill(os.getpid(), signal.SIGKILL)
if mode == "abort": os.abort()
if mode == "symlink_out": os.symlink(os.path.abspath(sys.argv[0]), out); sys.exit(0)
if mode == "hardlink_out": os.link(src, out); sys.exit(0)
if mode == "dir_out": os.mkdir(out); sys.exit(0)
if mode == "mutate_self":
    with open(src, "ab") as f: f.write(b"//x")
    write(b"A"); sys.exit(0)
if mode == "mutate_sibling":
    for n in os.listdir("."):
        if n.endswith(".sm") and n != src:
            with open(n, "ab") as f: f.write(b"//x")
    write(b"A"); sys.exit(0)
if mode == "plant":
    for d in ("..", os.path.join("..", "G1"), os.path.join("..", "..")):
        os.makedirs(d, exist_ok=True)
        for n in ("p10.sm", "p10.base.O0.smc", "p10.cand.O0.smc"):
            with open(os.path.join(d, n), "wb") as f: f.write(b"planted")
    write(b"A"); sys.exit(0)
if mode == "mutate_fixture":
    p = cfg["fixture_file"]
    with open(p, "ab") as f: f.write(b"//x")
    write(b"A"); sys.exit(0)
if mode == "mutate_compiler":
    with open(sys.argv[0], "a") as f: f.write("\n# changed\n")
    write(b"A"); sys.exit(0)
sys.exit(3)
'''


def sha(b):
    return hashlib.sha256(b).hexdigest()


def can_symlink(tmp: Path) -> bool:
    try:
        os.symlink(tmp / "nowhere", tmp / "probe_link")
    except (OSError, NotImplementedError):
        return False
    os.unlink(tmp / "probe_link")
    return True


def old_verdict(b, c):
    """The verdict logic of the revision at 2724c01e, kept here to show the defect."""
    if b["exit"] == 0:
        return ("identical" if c["artifact_sha256"] == b["artifact_sha256"]
                else ("candidate_fails" if c["exit"] != 0 else "differs"))
    return "baseline_does_not_compile" + ("; candidate_compiles" if c["exit"] == 0 else "")


class Fake:
    """A fake compiler and a working directory with one source file."""

    def __init__(self):
        self.dir = Path(tempfile.mkdtemp(prefix="o0_fake_"))
        self.script = self.dir / "fake_smc.py"
        self.script.write_text(FAKE, encoding="utf-8")
        self.cmd = [sys.executable, "-I", str(self.script)]
        self.work = self.dir / "work"
        self.work.mkdir()
        (self.work / "p.sm").write_text("fn main() { return; }\n")
        self.log = self.dir / "log.jsonl"

    def config(self, **cfg):
        os.environ["FAKE_CONFIG"] = json.dumps(cfg)

    def compile(self, mode, out="p.out", **cfg):
        self.config(mode=mode, **cfg)
        try:
            return o0.compile_one(self.cmd, self.work, "p.sm", out)
        finally:
            del os.environ["FAKE_CONFIG"]

    def calls(self):
        if not self.log.exists():
            return []
        return [json.loads(line) for line in self.log.read_text(encoding="utf-8").splitlines()]

    def close(self):
        shutil.rmtree(self.dir, ignore_errors=True)


class CompileAndVerdict(unittest.TestCase):
    """The 19 tests of R1 (10 here, 9 in Inventory), kept with their intent."""

    def setUp(self):
        self.f = Fake()

    def tearDown(self):
        self.f.close()

    def pair(self, bmode, cmode):
        b = self.f.compile(bmode, "b.out")
        c = self.f.compile(cmode, "c.out")
        return b, c

    def test_both_exit_0_without_artifact_is_error_and_old_logic_said_identical(self):
        b, c = self.pair("noop", "noop")
        self.assertEqual(b["status"], "error:missing_artifact")
        self.assertEqual(o0.verdict(b, c), "error")
        self.assertEqual(old_verdict(b, c), "identical")

    def test_baseline_without_artifact_and_candidate_exit_1_is_error_and_old_logic_said_identical(self):
        b, c = self.pair("noop", "exit1")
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
        self.assertEqual(o0.verdict(r, self.f.compile("ok:A", "a2.out")), "error")

    @unittest.skipUnless(hasattr(signal, "SIGKILL"), "no POSIX SIGKILL on this platform; "
                         "test_abnormal_termination_is_error covers it")
    def test_signal_is_error(self):
        r = self.f.compile("sigkill")
        self.assertEqual(r["status"], f"error:signal_{int(signal.SIGKILL)}")

    def test_exit_code_other_than_0_or_1_is_error(self):
        r = self.f.compile("exit2")
        self.assertEqual(r["status"], "error:exit_2")
        self.assertEqual(o0.verdict(self.f.compile("ok:A", "a2.out"), r), "error")

    def test_identical_positive(self):
        b, c = self.pair("ok:A", "ok:A")
        self.assertEqual(o0.verdict(b, c), "identical")

    def test_differs_positive(self):
        b, c = self.pair("ok:A", "ok:B")
        self.assertEqual(o0.verdict(b, c), "differs")


class CompileOneBoundary(unittest.TestCase):
    """compile_one against a real child process that misbehaves."""

    def setUp(self):
        self.f = Fake()

    def tearDown(self):
        self.f.close()

    def test_preexisting_regular_output_is_error_and_compiler_not_run(self):
        (self.f.work / "p.out").write_bytes(b"stale artifact from an earlier run")
        r = self.f.compile("noop", log=str(self.f.log))
        self.assertEqual(r["status"], "error:preexisting_artifact")
        self.assertEqual(self.f.calls(), [])

    def test_preexisting_hardlink_output_is_error(self):
        os.link(self.f.work / "p.sm", self.f.work / "p.out")
        self.assertEqual(self.f.compile("noop")["status"], "error:preexisting_artifact")

    def test_preexisting_symlink_output_is_error(self):
        if not can_symlink(self.f.dir):
            self.skipTest("symbolic links need privilege on this platform")
        os.symlink(self.f.script, self.f.work / "p.out")
        self.assertEqual(self.f.compile("noop")["status"], "error:preexisting_artifact")

    def test_noop_with_stale_outputs_never_identical(self):
        (self.f.work / "b.out").write_bytes(b"same stale bytes")
        (self.f.work / "c.out").write_bytes(b"same stale bytes")
        b, c = self.f.compile("noop", "b.out"), self.f.compile("noop", "c.out")
        self.assertNotEqual(o0.verdict(b, c), "identical")
        self.assertEqual(o0.verdict(b, c), "error")

    def test_exit_1_with_artifact_is_error(self):
        self.assertEqual(self.f.compile("exit1_art")["status"], "error:artifact_on_failure")

    def test_exit_255_is_error(self):
        self.assertEqual(self.f.compile("exit255")["status"], "error:exit_255")

    def test_abnormal_termination_is_error(self):
        r = self.f.compile("abort")
        self.assertTrue(r["status"].startswith(("error:signal_", "error:exit_")), r)
        self.assertEqual(r["artifact_sha256"], None)

    def test_symlink_artifact_is_error(self):
        if not can_symlink(self.f.dir):
            self.skipTest("symbolic links need privilege on this platform")
        self.assertEqual(self.f.compile("symlink_out")["status"], "error:symlink_artifact")

    def test_hardlink_artifact_to_input_is_error(self):
        self.assertEqual(self.f.compile("hardlink_out")["status"], "error:linked_artifact")

    def test_directory_artifact_is_error(self):
        self.assertEqual(self.f.compile("dir_out")["status"], "error:not_regular_artifact")

    def test_launch_failure_is_error(self):
        r = o0.compile_one([str(self.f.dir / "no_such_compiler.exe")], self.f.work, "p.sm", "p.out")
        self.assertTrue(r["status"].startswith("error:launch_"), r)

    def test_unsafe_names_are_input_errors(self):
        for bad in ("../p.out", "sub/p.out", "sub\\p.out", "C:p.out", "", "..", "."):
            with self.assertRaises(o0.InputError, msg=bad):
                o0.compile_one(self.f.cmd, self.f.work, "p.sm", bad)

    def test_bad_compiler_types_are_input_errors(self):
        for bad in ([], [1, 2], 3, None, self.f.dir / "missing_smc"):
            with self.assertRaises(o0.InputError, msg=repr(bad)):
                o0.command(bad)

    def test_compiler_is_run_from_its_own_path_with_suffix(self):
        exe = self.f.dir / "smc.exe"
        exe.write_bytes(b"not really a compiler")
        self.assertEqual(o0.command(exe), [str(exe.resolve())])
        self.assertTrue(o0.command(exe)[0].endswith("smc.exe"))
        r = o0.compile_one(Path(sys.executable), self.f.work, "p.sm", "p.out")
        self.assertEqual(r["status"], "error:exit_2")

    def test_arguments_are_passed_without_a_shell(self):
        name = "a b;$(echo x)&|.sm"
        (self.f.work / name).write_text("fn main() { return; }\n")
        self.f.config(mode="ok:A", log=str(self.f.log))
        try:
            r = o0.compile_one(self.f.cmd, self.f.work, name, "q.out")
        finally:
            del os.environ["FAKE_CONFIG"]
        self.assertEqual(r["status"], "ok")
        self.assertEqual(self.f.calls()[0]["argv"][:2], ["compile", name])


def write_fixture(root: Path, ids, contents=None, meta=True):
    for pid in ids:
        p = root / pid
        p.parent.mkdir(parents=True, exist_ok=True)
        body = (contents or {}).get(pid, f"fn main() {{ return; }} // {pid}\r\n")
        p.write_bytes(body.encode() if isinstance(body, str) else body)
    write_lists(root, ids, ids)
    if meta:
        (root / "derived.json").write_text("{}")


def write_lists(root: Path, manifest_ids, expected_ids):
    lines = [f"{sha((root / i).read_bytes()) if (root / i).is_file() else '0' * 64}  probes/{i}"
             for i in manifest_ids]
    (root / "ORIGINAL_MANIFEST.sha256").write_text("\n".join(lines) + "\n", newline="\n")
    (root / "expected.json").write_text(json.dumps([{"probe": i} for i in expected_ids]))


def pins_of(root: Path):
    return {n: sha((root / n).read_bytes()) for n in ("ORIGINAL_MANIFEST.sha256", "expected.json")}


class Inventory(unittest.TestCase):
    """A synthetic 78-probe fixture with its own manifest, expected.json and pins."""

    def setUp(self):
        self.root = Path(tempfile.mkdtemp(prefix="o0_fx_"))
        self.ids = [f"G{i // 10}/p{i:02d}.sm" for i in range(78)]
        write_fixture(self.root, self.ids)

    def tearDown(self):
        shutil.rmtree(self.root, ignore_errors=True)

    def write_meta(self, manifest_ids, expected_ids):
        write_lists(self.root, manifest_ids, expected_ids)

    def pins(self):
        return pins_of(self.root)

    def assertCode(self, code, pins=None):
        with self.assertRaises(o0.InputError) as cm:
            o0.verify_fixture(self.root, pins or self.pins())
        self.assertEqual(cm.exception.code, code, str(cm.exception))
        return cm.exception

    def test_valid_fixture_passes(self):
        self.assertEqual(len(o0.verify_fixture(self.root, self.pins())), 78)

    def test_changed_pin_is_rejected(self):
        pins = self.pins()
        pins["expected.json"] = "0" * 64
        self.assertCode("E_PIN", pins)

    def test_missing_probe_id_is_rejected(self):
        self.write_meta(self.ids[:-1], self.ids[:-1])
        self.assertIn("77 probes", str(self.assertCode("E_COUNT")))

    def test_extra_probe_on_disk_is_rejected(self):
        (self.root / "G0" / "extra.sm").write_bytes(b"fn main() { return; }\n")
        self.assertIn("G0/extra.sm", str(self.assertCode("E_EXTRA")))

    def test_duplicate_probe_id_is_rejected(self):
        self.write_meta(self.ids[:-1] + [self.ids[0]], self.ids)
        self.assertIn("listed twice", str(self.assertCode("E_DUP")))

    def test_changed_probe_byte_is_rejected(self):
        p = self.root / self.ids[5]
        data = bytearray(p.read_bytes())
        data[0] ^= 1
        p.write_bytes(bytes(data))
        self.assertIn("bytes differ", str(self.assertCode("E_BYTES")))

    def test_unsafe_paths_are_rejected(self):
        for bad in ("../x.sm", "/abs.sm", "C:/x.sm", "a\\b.sm", "./x.sm", "G0//x.sm"):
            ids = self.ids[:-1] + [bad]
            self.write_meta(ids, ids)
            self.assertIn("unsafe probe path", str(self.assertCode("E_PATH")), bad)

    def test_symlink_is_rejected(self):
        if not can_symlink(self.root):
            self.skipTest("symbolic links need privilege on this platform")
        os.symlink(self.root / self.ids[0], self.root / "G0" / "link.sm")
        self.assertIn("link not allowed", str(self.assertCode("E_LINK")))

    def test_run_fails_closed_and_counts_add_up(self):
        repo = Path(tempfile.mkdtemp(prefix="o0_repo_"))
        shutil.copytree(self.root, repo / o0.FIXTURE)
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

    # R2: input shape, aliases and inventory

    def test_stale_artifacts_next_to_a_probe_are_rejected(self):
        for n in ("p00.base.O0.smc", "p00.cand.O0.smc"):
            (self.root / "G0" / n).write_bytes(b"26 bytes of stale artifact")
        self.assertIn("p00.base.O0.smc", str(self.assertCode("E_EXTRA")))

    def test_case_alias_is_rejected(self):
        ids = self.ids[:-1] + ["G0/P00.sm"]
        self.write_meta(ids, ids)
        self.assertIn("only by case", str(self.assertCode("E_DUP")))

    def test_manifest_shape_is_checked(self):
        good = (self.root / "ORIGINAL_MANIFEST.sha256").read_bytes()
        for bad in (good.replace(b"\n", b"\r\n"), good[:-1], good + b"\n", good.upper(),
                    good.replace(b"  probes/", b"  ", 1), b"\xff" + good):
            (self.root / "ORIGINAL_MANIFEST.sha256").write_bytes(bad)
            self.assertCode("E_MANIFEST")

    def test_expected_json_shape_is_checked(self):
        for bad, code in ((b"{not json", "E_JSON"), (b"\xff", "E_JSON"), (b'{"probe": "x"}', "E_SHAPE"),
                          (b"[1, 2]", "E_SHAPE"), (b'[{"probe": 3}]', "E_SHAPE"), (b"null", "E_SHAPE")):
            (self.root / "expected.json").write_bytes(bad)
            self.assertCode(code)

    def test_missing_or_non_regular_list_file_is_rejected(self):
        pins = self.pins()
        (self.root / "expected.json").unlink()
        self.assertCode("E_MISSING", pins)
        (self.root / "expected.json").mkdir()
        self.assertCode("E_TYPE", pins)

    def test_missing_root_is_rejected(self):
        with self.assertRaises(o0.InputError) as cm:
            o0.verify_fixture(self.root / "nope", self.pins())
        self.assertEqual(cm.exception.code, "E_ROOT")

    def test_linked_directory_is_rejected(self):
        if not can_symlink(self.root):
            self.skipTest("symbolic links need privilege on this platform")
        os.symlink(self.root / "G1", self.root / "G9", target_is_directory=True)
        self.assertCode("E_LINK")


class IsolatedRun(unittest.TestCase):
    """compile_all and run with a real fake-compiler process on a synthetic 78-probe repository.

    Directories G0..G7 hold 10 probes each (G7 holds 8); in each, p?0 imports its neighbour p?1."""

    def setUp(self):
        self.f = Fake()
        self.repo = self.f.dir / "repo"
        self.fx = self.repo / o0.FIXTURE
        self.ids = [f"G{i // 10}/p{i:02d}.sm" for i in range(78)]
        contents = {pid: f'Import "p{i + 1:02d}.sm"\nfn main() {{ return; }} // {pid}\n'
                    if i % 10 == 0 else f"fn main() {{ return; }} // {pid}\n" for i, pid in enumerate(self.ids)}
        write_fixture(self.fx, self.ids, contents)
        self.pins = pins_of(self.fx)

    def tearDown(self):
        self.f.close()

    def run_fake(self, base_cfg, cand_cfg=None):
        """run() with one config per side, the config passed through the environment."""
        cand_cfg = cand_cfg or base_cfg

        def compile_fn(smc, fixture, probes, label):
            os.environ["FAKE_CONFIG"] = json.dumps(base_cfg if label == "base" else cand_cfg)
            try:
                return o0.compile_all(smc, fixture, probes, label, self.pins)
            finally:
                del os.environ["FAKE_CONFIG"]
        return o0.run(self.repo, self.f.cmd, self.f.cmd, self.pins, compile_fn)

    def test_stale_files_are_rejected_before_any_compile(self):
        for n in ("p00.base.O0.smc", "p00.cand.O0.smc"):
            (self.fx / "G0" / n).write_bytes(b"26 bytes of stale artifact")
        with self.assertRaises(o0.InputError) as cm:
            self.run_fake({"mode": "noop", "log": str(self.f.log)})
        self.assertEqual(cm.exception.code, "E_EXTRA")
        self.assertEqual(self.f.calls(), [])

    def test_noop_compiler_gives_78_errors_never_identical(self):
        out = self.run_fake({"mode": "noop"})
        self.assertEqual(out["counts"], {"error": 78})
        self.assertFalse(out["ok"])

    def test_each_compile_sees_only_its_directory_pinned_files(self):
        out = self.run_fake({"mode": "srcsha", "log": str(self.f.log)})
        self.assertEqual(out["counts"], {"identical": 78})
        calls = self.f.calls()
        self.assertEqual(len(calls), 156)
        for call in calls:
            src = call["argv"][1]
            group = next(pid.split("/")[0] for pid in self.ids if pid.endswith("/" + src))
            want = sorted(f"{group}/{pid.split('/')[1]}" for pid in self.ids if pid.startswith(group + "/"))
            self.assertEqual(call["listing"], want, src)

    def test_output_paths_are_fresh_and_unique(self):
        self.run_fake({"mode": "ok:A", "log": str(self.f.log)})
        calls = self.f.calls()
        self.assertEqual(len(calls), 156)
        self.assertFalse(any(c["out_existed"] for c in calls))
        self.assertEqual(len({(c["cwd"], c["argv"][3]) for c in calls}), 156)
        self.assertEqual(len({c["cwd"] for c in calls}), 156)
        self.assertFalse(any(Path(c["cwd"]).exists() for c in calls))

    def test_mutating_a_neighbour_affects_only_that_compile(self):
        cfg = {"mode": "srcsha", "by_src": {"p00.sm": "mutate_sibling"}}
        out = self.run_fake(cfg)
        bad = [r for r in out["rows"] if r["verdict"] != "identical"]
        self.assertEqual([r["probe"] for r in bad], ["G0/p00.sm"])
        self.assertEqual(bad[0]["baseline"]["status"], "error:input_mutated")
        self.assertEqual(out["counts"], {"error": 1, "identical": 77})
        self.assertFalse(out["ok"])

    def test_mutating_its_own_source_is_error(self):
        out = self.run_fake({"mode": "srcsha", "by_src": {"p05.sm": "mutate_self"}})
        self.assertEqual(out["counts"], {"error": 1, "identical": 77})

    def test_planted_files_do_not_reach_later_compiles(self):
        out = self.run_fake({"mode": "srcsha", "by_src": {"p00.sm": "plant"}, "log": str(self.f.log)})
        self.assertEqual(out["counts"], {"identical": 78})
        later = [c for c in self.f.calls() if c["argv"][1] == "p10.sm"]
        self.assertEqual(len(later), 2)
        for c in later:
            self.assertNotIn("G1/p10.base.O0.smc", c["listing"])
            self.assertEqual(c["listing"], sorted(f"G1/p{i}.sm" for i in range(10, 20)))

    def test_fixture_changed_during_run_is_input_error(self):
        cfg = {"mode": "srcsha", "by_src": {"p03.sm": "mutate_fixture"},
               "fixture_file": str(self.fx / "G0" / "p04.sm")}
        with self.assertRaises(o0.InputError) as cm:
            self.run_fake(cfg)
        self.assertIn(cm.exception.code, ("E_BYTES", "E_MUTATED"))

    def test_compiler_changed_during_run_is_input_error(self):
        with self.assertRaises(o0.InputError) as cm:
            self.run_fake({"mode": "srcsha", "by_src": {"p77.sm": "mutate_compiler"}})
        self.assertEqual(cm.exception.code, "E_SMC")

    def test_both_sides_failing_is_not_identical(self):
        out = self.run_fake({"mode": "exit1"})
        self.assertEqual(out["counts"], {"baseline_does_not_compile": 78})
        self.assertNotIn("identical", out["counts"])

    def test_unknown_probe_is_input_error(self):
        with self.assertRaises(o0.InputError):
            o0.compile_all(self.f.cmd, self.fx, ["G0/zz.sm"], "x", self.pins)


class RealFixture(unittest.TestCase):
    """The exact 78 pinned probes of tests/fixtures/sapa_daix with the fake compiler on both sides."""

    def setUp(self):
        self.f = Fake()
        self.fx = REPO / o0.FIXTURE

    def tearDown(self):
        self.f.close()

    def test_full_78_probe_fake_run(self):
        files = o0.load_fixture(self.fx)
        before = {p: sha(b) for p, b in files.items()}
        mains = sum(1 for b in files.values() if b"fn main" in b)
        os.environ["FAKE_CONFIG"] = json.dumps({"mode": "srcsha"})
        try:
            out = o0.run(REPO, self.f.cmd, self.f.cmd)
        finally:
            del os.environ["FAKE_CONFIG"]
        self.assertEqual(out["probes"], 78)
        self.assertEqual(sum(out["counts"].values()), 78)
        self.assertEqual(out["counts"].get("identical"), mains)
        self.assertEqual(out["counts"].get("baseline_does_not_compile"), 78 - mains)
        self.assertTrue(out["ok"])
        self.assertEqual(out["script_revision"], "R2")
        self.assertEqual({p: sha(b) for p, b in o0.load_fixture(self.fx).items()}, before)


class Cli(unittest.TestCase):
    """The command line, run as a child process: coded errors, exit 2, no traceback."""

    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="o0_cli_"))

    def tearDown(self):
        shutil.rmtree(self.tmp, ignore_errors=True)

    def cli(self, *args):
        r = subprocess.run([sys.executable, "-I", str(HERE / "o0_identity.py"), *map(str, args)],
                           capture_output=True, text=True, timeout=600)
        self.assertNotIn("Traceback", r.stderr)
        return r

    def test_wrong_arguments(self):
        for args in ((), ("a",), ("a", "b", "c", "d", "e")):
            r = self.cli(*args)
            self.assertEqual(r.returncode, 2)
            self.assertIn("E_ARGS", r.stderr)

    def test_existing_output_is_never_overwritten(self):
        out = self.tmp / "out.json"
        out.write_text("frozen")
        r = self.cli(REPO, sys.executable, sys.executable, out)
        self.assertEqual((r.returncode, out.read_text()), (2, "frozen"))
        self.assertIn("E_OUT", r.stderr)

    def test_missing_repository(self):
        r = self.cli(self.tmp / "nope", sys.executable, sys.executable, self.tmp / "o.json")
        self.assertEqual(r.returncode, 2)
        self.assertIn("E_ROOT", r.stderr)

    def test_compiler_not_a_file(self):
        r = self.cli(REPO, self.tmp / "no_smc", sys.executable, self.tmp / "o.json")
        self.assertEqual(r.returncode, 2)
        self.assertIn("E_SMC", r.stderr)

    def test_wrong_pins_in_repository(self):
        repo = self.tmp / "repo"
        write_fixture(repo / o0.FIXTURE, [f"G{i // 10}/p{i:02d}.sm" for i in range(78)])
        r = self.cli(repo, sys.executable, sys.executable, self.tmp / "o.json")
        self.assertEqual(r.returncode, 2)
        self.assertIn("E_PIN", r.stderr)
        self.assertFalse((self.tmp / "o.json").exists())

    def test_real_fixture_with_an_executable_that_is_not_smc(self):
        out = self.tmp / "o.json"
        r = self.cli(REPO, sys.executable, sys.executable, out)
        self.assertEqual(r.returncode, 1, r.stderr)
        result = json.loads(out.read_text(encoding="utf-8"))
        self.assertEqual(result["counts"], {"error": 78})
        self.assertFalse(result["ok"])


if __name__ == "__main__":
    unittest.main()
