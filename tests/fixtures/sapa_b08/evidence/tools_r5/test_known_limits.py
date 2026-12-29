"""Small synthetic witnesses for review findings that are recorded, not fixed (standard library, git).

A pass means that the described behaviour is really there; see ERRATUM.md for what follows from it.
Nothing here runs a compiler, a VM or the B08 experiment, and frozen files are only read.
"""
import importlib.util
import io
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path
from unittest import mock

HERE = Path(__file__).resolve().parent
B08 = HERE.parents[1]
REPO = HERE.parents[4]
RUNNER = B08 / "run_ee943e8c" / "run_b08.py"


def load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


presence_tests = load("r4_presence_tests", HERE.parent / "tools_r4" / "test_presence.py")


class PresenceIsLineMembership(unittest.TestCase):
    """Finding 10: a line counts as present when the same trimmed line is anywhere in the file."""

    def measured(self, base, commit, target):
        repo = presence_tests.Repo()
        self.addCleanup(repo.close)
        a = repo.commit([], {"f.rs": base})
        b = repo.commit([a], {"f.rs": commit})
        c = repo.commit([b], {"f.rs": target})
        code, rows, err = repo.presence(a, b, c)
        self.assertEqual((code, len(rows)), (0, 1), err)
        return rows[0]["present"], rows[0]["sig_added"]

    BASE = "fn first() {\n    check_limits(state);\n}\n"
    CALL = "    check_limits(state);\n"

    def test_control_reverted_unique_line_is_not_present(self):
        self.assertEqual(self.measured(self.BASE, self.BASE + "let unique_line = 1;\n", self.BASE), (0, 1))

    def test_reverted_line_counts_when_the_same_text_was_there_before(self):
        self.assertEqual(self.measured(self.BASE, self.BASE + self.CALL, self.BASE), (1, 1))

    def test_three_added_copies_count_as_three_when_one_is_left(self):
        self.assertEqual(self.measured("start of the file\n", "start of the file\n" + 3 * self.CALL,
                                       "start of the file\n" + self.CALL), (3, 3))

    def test_line_moved_into_another_function_counts(self):
        self.assertEqual(self.measured("fn first() {\n}\nfn second() {\n}\n",
                                       "fn first() {\n" + self.CALL + "}\nfn second() {\n}\n",
                                       "fn first() {\n}\nfn second() {\n" + self.CALL + "}\n"), (1, 1))


class Runner(unittest.TestCase):
    """Findings 14 and 15: the frozen run_b08.py, loaded unchanged, with every child process replaced."""

    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="r5_limits_"))
        self.addCleanup(shutil.rmtree, self.tmp, True)
        self.runner = load("run_b08", RUNNER)
        self.repo = self.tmp / "repo"
        for d in ("sapa_daix/daix/B08", "sapa_b08/original/B08"):
            shutil.copytree(REPO / "tests/fixtures" / d, self.repo / "tests/fixtures" / d)
        (self.tmp / "smc").write_bytes(b"not a compiler")
        (self.tmp / "temp").mkdir()
        self.calls = []

    def run_main(self, out):
        def fake(argv, **k):
            self.calls.append((argv, k.get("env")))
            return subprocess.CompletedProcess(argv, 1, b"", b"")
        argv = ["run_b08.py", str(self.repo), str(self.tmp / "smc"), str(out), "0" * 40]
        with mock.patch.object(sys, "argv", argv), mock.patch.object(tempfile, "tempdir", str(self.tmp / "temp")), \
                mock.patch.object(self.runner.subprocess, "run", fake), \
                mock.patch.object(self.runner.platform, "platform", lambda: "synthetic"):
            self.runner.main()

    def test_python_child_inherits_variables_that_are_not_recorded(self):
        with mock.patch.dict(os.environ, {"PYTHONOPTIMIZE": "2", "PYTHONPATH": "dropped", "RUST_BACKTRACE": "1"}):
            self.run_main(self.tmp / "out")
        env = [e for a, e in self.calls if a[0] == "python3" and a[1].endswith(".py")]
        self.assertEqual(len(env), 4)
        for e in env:
            self.assertEqual((e.get("PYTHONOPTIMIZE"), "PYTHONPATH" in e, "RUST_BACKTRACE" in e), ("2", False, False))
        self.assertNotIn("PYTHONOPTIMIZE", (self.tmp / "out" / "MANIFEST.json").read_text(encoding="utf-8"))

        # What such a variable does to a synthetic child, and that -I shuts it out.
        code = "import sys; print(sys.flags.optimize)"
        got = [subprocess.run([sys.executable, *flag, "-c", code], env=env[0], capture_output=True, check=True)
               .stdout.split() for flag in ([], ["-I"])]
        self.assertEqual(got, [[b"2"], [b"0"]])

    def test_frozen_manifest_records_no_environment(self):
        manifest = json.loads((RUNNER.parent / "MANIFEST.json").read_text(encoding="utf-8"))
        self.assertFalse([k for d in (manifest, *manifest["runs"]) for k in d if "env" in k.lower()])

    def test_rejected_input_leaves_the_output_directory_and_blocks_a_retry(self):
        bad = self.repo / "tests/fixtures/sapa_b08/original/B08/B08_bug1_quad_bool_coercion.rs"
        good = bad.read_bytes()
        bad.write_bytes(good + b"// changed\n")
        out = self.tmp / "out"
        with self.assertRaisesRegex(SystemExit, "hash mismatch"):
            self.run_main(out)
        self.assertEqual((list(out.iterdir()), self.calls), ([], []))
        self.assertEqual(len(list((self.tmp / "temp").iterdir())), 1)  # its scratch directory is left too
        bad.write_bytes(good)
        with self.assertRaises(FileExistsError):
            self.run_main(out)
        self.run_main(self.tmp / "other")  # a new path works
        self.assertTrue((self.tmp / "other" / "MANIFEST.json").is_file())


class SeededDefects(unittest.TestCase):
    """Findings 1, 13 and 16: the reported defect is the one the benchmark planted."""

    def test_fixtures_are_the_text_the_study_lists_as_seeded_bugs(self):
        source = (B08 / "original" / "run_daix_benchmarks.py").read_text(encoding="utf-8")
        start = source.index("SEEDED_BUGS = {")
        scope = {}
        exec(source[start:source.index("\n}\n", start) + 3], scope)
        bugs = scope["SEEDED_BUGS"]
        self.assertEqual(bugs["B08_bug1_quad_bool_coercion"]["desc"],
                         "Using 4-valued quad/state directly in if condition")
        self.assertEqual(bugs["B08_bug2_missing_enum_arm"]["desc"], "Omitted enum variant in match / dispatch")
        for bug, ext, key in (("B08_bug2_missing_enum_arm", "rs", "rust"), ("B08_bug2_missing_enum_arm", "py", "python"),
                              ("B08_bug1_quad_bool_coercion", "py", "python")):
            text = (B08 / "original" / "B08" / f"{bug}.{ext}").read_text(encoding="utf-8")
            self.assertEqual(text, bugs[bug][key])

    def python(self, bug, replace=("", "")):
        code = (B08 / "original" / "B08" / f"{bug}.py").read_text(encoding="utf-8").replace(*replace)
        out = io.StringIO()
        with redirect_stdout(out), redirect_stderr(io.StringIO()):
            exec(compile(code, bug, "exec"), {"__name__": "seeded"})
        return out.getvalue()

    def test_python_fixtures_show_the_silent_escape_that_was_recorded(self):
        self.assertEqual(self.python("B08_bug2_missing_enum_arm"), "None\n")
        self.assertEqual(self.python("B08_bug1_quad_bool_coercion"), "ON_SILENT_BUG\n")
        # Finding 16 names Quad.N; the fixture uses Quad.S. Every member of a plain Enum is true, 0 included.
        self.assertEqual(self.python("B08_bug1_quad_bool_coercion", ("sensor = Quad.S", "sensor = Quad.N")),
                         "ON_SILENT_BUG\n")


if __name__ == "__main__":
    unittest.main()
