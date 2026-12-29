"""Tests of ../a09_order_fixed/a09_order.py and ../o0_causes/disasm_diff.py (standard library only).

SAPA_TOOLS_DIR as in test_presence.py. The compiler, the VM and the disassembler are one Python
script, started as a real process: subprocess.run is wrapped only to put the interpreter in front of
a path that ends in .py, so time limits and exit codes are real.
"""
import hashlib
import importlib.util
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

HERE = Path(__file__).resolve().parent
TOOLS = Path(os.environ.get("SAPA_TOOLS_DIR", HERE.parent)).resolve()
REPO = HERE.parents[4]
LIMIT = 4  # seconds; a hanging fake sleeps far longer

FAKE = r'''
import json, os, sys, time
cfg = json.loads(os.environ["FAKE_CONFIG"])
cmd, args = sys.argv[1], sys.argv[2:]
me = os.path.basename(sys.argv[0])
def hang():
    time.sleep(cfg.get("sleep", 30))
if cmd == "compile":
    src, out = args[0], args[args.index("-o") + 1]
    mode = cfg.get("compile", {}).get(f"{me}:{src}:{args[-1]}", "ok")
    if mode == "plant":
        for n in cfg["plant"]:
            open(n, "wb").write(b"STALE")
    if mode == "partial_hang":
        open(out, "wb").write(b"HALF"); hang()
    if mode == "noop": sys.exit(0)
    if mode == "fail": sys.stderr.write("error: no"); sys.exit(1)
    open(out, "wb").write(f"{me} {src} {args[-1]}".encode())
elif cmd == "run-smc":
    art = os.path.basename(args[0])
    flags = dict(zip(args[-2::2], args[-1::2])) if args[-2].startswith("--max") else {"default": "0"}
    (flag, n), = flags.items()
    if f"{art}:{flag}:{n}" in cfg.get("run_hang", []): hang()
    if flag != "default" and int(n) < cfg.get("need", {}).get(f"{art}:{flag}", 3):
        sys.stderr.write(f"quota exceeded: {flag[6:].title()} limit={n} used=9\n"); sys.exit(1)
    sys.stderr.write("runtime trap: DivisionByZero\n"); sys.exit(1)
elif cmd == "disasm":
    mode = cfg.get("disasm", {}).get(os.path.basename(args[0]), "ok")
    text = f"  0000: LOAD_{'A' if '.parent.' in args[0] else 'B'}\n  0004: RET \u0416\n"
    if mode == "hang": hang()
    if mode == "empty": sys.exit(0)
    if mode == "not_utf8": sys.stdout.buffer.write(b"  0000: \xff\xfe\n"); sys.exit(0)
    sys.stdout.buffer.write(text.encode("utf-8"))
    if mode == "exit3": sys.exit(3)
'''


def load(name, *parts):
    spec = importlib.util.spec_from_file_location(name, TOOLS.joinpath(*parts))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


REAL_RUN = subprocess.run


def run_py(argv, *a, **k):
    if str(argv[0]).endswith(".py"):
        argv = [sys.executable, "-I", *argv]
    return REAL_RUN(argv, *a, **k)


class ToolCase(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="r4_tools_"))
        self.addCleanup(shutil.rmtree, self.tmp, True)
        for n in ("one.py", "two.py", "vm.py"):
            (self.tmp / n).write_text(FAKE, encoding="utf-8")
        p = mock.patch.object(subprocess, "run", run_py)
        p.start()
        self.addCleanup(p.stop)

    def call(self, module, argv, cfg):
        with mock.patch.dict(os.environ, {"FAKE_CONFIG": json.dumps(cfg)}), \
                mock.patch.object(module, "TIMEOUT", LIMIT, create=True):
            return module.main([str(a) for a in argv])


class A09(ToolCase):
    def setUp(self):
        super().setUp()
        self.a09 = load("a09_order", "a09_order_fixed", "a09_order.py")
        (self.tmp / "programs").mkdir()
        for n in ("p1.sm", "p2.sm"):
            (self.tmp / "programs" / n).write_text(n)
        for attr, value in (("HERE", self.tmp),
                            ("SWEEPS", {"--max-steps": range(1, 6), "--max-frames": range(1, 4)})):
            p = mock.patch.object(self.a09, attr, value)
            p.start()
            self.addCleanup(p.stop)
        self.out = self.tmp / "a09.json"

    def sweep(self, vm="vm.py", one="one.py", **cfg):
        code = self.call(self.a09, ["a09", self.tmp / vm, self.out, f"one={self.tmp / one}",
                                    f"two={self.tmp / 'two.py'}"], cfg)
        self.assertTrue(self.out.is_file(), "no report")
        report = json.loads(self.out.read_text(encoding="utf-8"))
        self.assertEqual([(r["program"], r["compiler"], r["opt"]) for r in report["rows"]],
                         [(p, c, o) for p in ("p1.sm", "p2.sm") for c in ("one", "two") for o in ("O0", "O1")])
        self.assertEqual(report["ok"], code == 0)
        return code, {(r["program"], r["compiler"], r["opt"]): r for r in report["rows"]}

    GOOD = {"default": ["trap:DivisionByZero"],
            "--max-steps": [["quota:Steps", 1, 2], ["trap:DivisionByZero", 3, 5]],
            "--max-frames": [["quota:Frames", 1, 2], ["trap:DivisionByZero", 3, 3]]}

    @staticmethod
    def expected_row(key, steps=3, frames=3):
        """The whole row that FAKE must give, from its rules and not from the tool: the artifact is
        b"<compiler script> <source> <level>", and a quota below steps or frames is exceeded."""
        program, compiler, opt = key
        trap = "trap:DivisionByZero"
        return {"program": program, "compiler": compiler, "opt": opt, "compile_exit": 0,
                "artifact_sha256": hashlib.sha256(f"{compiler}.py {program} {opt}".encode()).hexdigest(),
                "runs": {"default": [trap],
                         "--max-steps": [["quota:Steps", 1, steps - 1], [trap, steps, 5]],
                         "--max-frames": [["quota:Frames", 1, frames - 1], [trap, frames, 3]]},
                "threshold": {"--max-steps": {"from": steps, "outcome": trap},
                              "--max-frames": {"from": frames, "outcome": trap}}}

    def assert_others_good(self, rows, *bad):
        for key, row in rows.items():
            if key not in bad:
                self.assertEqual((row["compile_exit"], row["runs"]), (0, self.GOOD), key)
                self.assertEqual(row, self.expected_row(key), key)

    def test_clean_run_keeps_the_frozen_row_shape(self):
        code, rows = self.sweep()
        self.assertEqual(code, 0)
        self.assert_others_good(rows)
        frozen = json.loads((HERE.parent / "a09_order_fixed" / "a09.json").read_text(encoding="utf-8"))
        self.assertEqual({tuple(r) for r in rows.values()}, {tuple(r) for r in frozen["rows"]})
        self.assertEqual(rows["p1.sm", "one", "O0"]["threshold"]["--max-steps"],
                         {"from": 3, "outcome": "trap:DivisionByZero"})

    def test_rows_with_different_quotas_are_not_mixed_up(self):
        keys = [(p, c, o) for p in ("p1.sm", "p2.sm") for c in ("one", "two") for o in ("O0", "O1")]
        need = dict(zip(keys, ((s, f) for s in (2, 3, 4, 5) for f in (2, 3)), strict=True))
        code, rows = self.sweep(need={f"{p[:-3]}.{c}.{o}.smc:{flag}": n for (p, c, o), pair in need.items()
                                      for flag, n in zip(("--max-steps", "--max-frames"), pair)})
        self.assertEqual(code, 0)
        for key in keys:
            self.assertEqual(rows[key], self.expected_row(key, *need[key]), key)

    def test_hanging_run_is_a_typed_error_and_keeps_every_row(self):
        code, rows = self.sweep(run_hang=["p1.one.O0.smc:--max-steps:2"])
        row = rows["p1.sm", "one", "O0"]
        self.assertEqual(code, 1)
        self.assertEqual(row["runs"]["--max-steps"], [["quota:Steps", 1, 1], ["error:timeout", 2, 2],
                                                      ["trap:DivisionByZero", 3, 5]])
        self.assertEqual(row["threshold"]["--max-steps"], {"from": None, "outcome": "error:timeout"})
        self.assertEqual(row["threshold"]["--max-frames"], {"from": 3, "outcome": "trap:DivisionByZero"})
        self.assert_others_good(rows, ("p1.sm", "one", "O0"))

    def test_hanging_run_after_the_threshold_keeps_the_threshold(self):
        code, rows = self.sweep(run_hang=["p2.two.O1.smc:--max-steps:5"])
        row = rows["p2.sm", "two", "O1"]
        self.assertEqual((code, row["runs"]["--max-steps"][-1]), (1, ["error:timeout", 5, 5]))
        self.assertEqual(row["threshold"]["--max-steps"], {"from": 3, "outcome": "trap:DivisionByZero"})

    def test_hanging_run_without_a_quota(self):
        code, rows = self.sweep(run_hang=["p1.two.O1.smc:default:0"])
        self.assertEqual((code, rows["p1.sm", "two", "O1"]["runs"]["default"]), (1, ["error:timeout"]))
        self.assert_others_good(rows, ("p1.sm", "two", "O1"))

    def test_hanging_compile_is_a_typed_error_and_its_partial_artifact_is_not_used(self):
        code, rows = self.sweep(compile={"one.py:p1.sm:O0": "partial_hang"})
        row = rows["p1.sm", "one", "O0"]
        self.assertEqual((code, row["compile_exit"], row["error_kind"]), (1, None, "compile_timeout"))
        self.assertFalse({"artifact_sha256", "runs", "threshold"} & set(row))
        self.assert_others_good(rows, ("p1.sm", "one", "O0"))

    def test_stale_artifact_is_not_used(self):
        code, rows = self.sweep(compile={"one.py:p1.sm:O0": "plant", "two.py:p1.sm:O0": "noop"},
                                plant=["p1.two.O0.smc"])
        row = rows["p1.sm", "two", "O0"]
        self.assertEqual((code, row.get("error_kind"), "runs" in row), (1, "preexisting_artifact", False))
        self.assert_others_good(rows, ("p1.sm", "two", "O0"))

    def test_failed_compile_and_missing_artifact_have_different_kinds(self):
        code, rows = self.sweep(compile={"one.py:p1.sm:O0": "fail", "one.py:p1.sm:O1": "noop"})
        self.assertEqual([(rows["p1.sm", "one", o]["compile_exit"], rows["p1.sm", "one", o].get("error_kind"))
                          for o in ("O0", "O1")], [(1, "compile_failed"), (0, "no_artifact")])
        self.assertEqual(code, 1)

    def test_compiler_or_vm_that_cannot_start_keeps_every_row(self):
        (self.tmp / "broken.exe").write_text("not a program")
        code, rows = self.sweep(one="broken.exe")
        self.assertEqual(code, 1)
        for key, row in rows.items():
            if key[1] == "one":
                self.assertRegex(row["error_kind"], r"^compile_launch_\w+Error$")
        self.assert_others_good(rows, *(k for k in rows if k[1] == "one"))
        code, rows = self.sweep(vm="broken.exe")
        self.assertEqual(code, 1)
        for row in rows.values():
            self.assertRegex(row["runs"]["default"][0], r"^error:launch_\w+Error$")


class DisasmDiff(ToolCase):
    PROBES = ["A01/A01_main.sm", "A02/A02_main.sm", "A05/A05_main.sm"]

    def setUp(self):
        super().setUp()
        self.dd = load("disasm_diff", "o0_causes", "disasm_diff.py")
        self.out = self.tmp / "out"

    def diff(self, probes=PROBES, **cfg):
        (self.tmp / "probes.txt").write_text("".join(p + "\n" for p in probes))
        return self.call(self.dd, ["dd", REPO, self.tmp / "vm.py", self.out, "x", self.tmp / "one.py",
                                   self.tmp / "two.py", self.tmp / "probes.txt"], cfg)

    def summary(self):
        path = self.out / "x" / "summary.json"
        self.assertTrue(path.is_file(), "no summary")
        return json.loads(path.read_text(encoding="utf-8"))

    def assert_good(self, probe, entry):
        self.assertEqual((entry["removed"], entry["added"], len(entry["parent_sha256"]), len(entry["commit_sha256"])),
                         ({"LOAD_A": 1}, {"LOAD_B": 1}, 64, 64), probe)
        text = (self.out / "x" / (probe.replace("/", "__") + ".diff")).read_bytes()
        self.assertIn("\u0416".encode("utf-8"), text)
        self.assertNotIn(b"\r", text)

    def test_clean_run(self):
        self.assertEqual(self.diff(), 0)
        s = self.summary()
        self.assertEqual(sorted(s), self.PROBES)
        for p in self.PROBES:
            self.assert_good(p, s[p])

    def one_bad(self, artifact, mode, status, **cfg):
        self.assertEqual(self.diff(disasm={artifact: mode}, **cfg), 1)
        s = self.summary()
        self.assertEqual(sorted(s), self.PROBES)
        side = "parent" if ".parent." in artifact else "commit"
        self.assertEqual(s["A02/A02_main.sm"], {"parent": "ok", "commit": "ok", side: status})
        self.assertFalse((self.out / "x" / "A02__A02_main.sm.diff").exists())
        for p in (self.PROBES[0], self.PROBES[2]):
            self.assert_good(p, s[p])

    def test_nonzero_exit(self):
        self.one_bad("A02_main.commit.O0.smc", "exit3", "error:disasm_exit_3")

    def test_hang(self):
        self.one_bad("A02_main.parent.O0.smc", "hang", "error:disasm_timeout", sleep=LIMIT + 4)

    def test_empty_output(self):
        self.one_bad("A02_main.parent.O0.smc", "empty", "error:disasm_empty")

    def test_output_that_is_not_utf8(self):
        self.one_bad("A02_main.commit.O0.smc", "not_utf8", "error:disasm_not_utf8")

    def test_compile_failure_keeps_its_status(self):
        self.assertEqual(self.diff(compile={"two.py:A02_main.sm:O0": "fail"}), 1)
        self.assertEqual(self.summary()["A02/A02_main.sm"], {"parent": "ok", "commit": "fail"})

    def test_existing_results_are_never_overwritten(self):
        (self.out / "x").mkdir(parents=True)
        (self.out / "x" / "summary.json").write_text("old")
        self.assertEqual(self.diff(), 2)
        self.assertEqual((self.out / "x" / "summary.json").read_text(), "old")

    def test_empty_repeated_or_unknown_probe_list_is_refused(self):
        for probes in ([], self.PROBES[:1] * 2, ["A01/nothing.sm"]):
            with self.subTest(probes=probes):
                self.assertEqual(self.diff(probes), 2)
                self.assertFalse(self.out.exists())


if __name__ == "__main__":
    unittest.main()
