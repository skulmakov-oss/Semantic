"""Do the clean-run tests of ../tools_r4/test_a09_disasm.py notice a wrong value under unchanged keys?

Run: python3 -I -B -m unittest discover -s tests/fixtures/sapa_b08/evidence/tools_r6 -p 'test_*.py' -v

The real a09_order.py makes one report per test with the fake compiler and VM. The report is then
changed in one place and the test itself is run on it: it must fail and name the row. SAPA_TOOLS_DIR
selects another evidence directory, whose own tools_r4/test_a09_disasm.py is then examined.
"""
import copy
import importlib.util
import json
import os
import unittest
from pathlib import Path
from unittest import mock

HERE = Path(__file__).resolve().parent
TOOLS = Path(os.environ.get("SAPA_TOOLS_DIR", HERE.parent)).resolve()
spec = importlib.util.spec_from_file_location("r4_tests", TOOLS / "tools_r4" / "test_a09_disasm.py")
r4 = importlib.util.module_from_spec(spec)
spec.loader.exec_module(r4)

SAME = "test_clean_run_keeps_the_frozen_row_shape"  # every row has the thresholds 3 and 3
APART = "test_rows_with_different_quotas_are_not_mixed_up"  # every row has its own pair
REAL_LOAD = r4.load
REPORTS = {}


def run_on(name, change):
    """Result of one R4 test on the tool's own report after change(rows)."""
    def load(*parts):
        module = REAL_LOAD(*parts)
        real_main = module.main

        def main(argv):
            out = Path(argv[2])
            if name not in REPORTS:
                code = real_main(argv)
                REPORTS[name] = code, json.loads(out.read_text(encoding="utf-8"))
            code, report = copy.deepcopy(REPORTS[name])
            change(report["rows"])
            out.write_text(json.dumps(report), encoding="utf-8")
            return code
        module.main = main
        return module
    result = unittest.TestResult()
    with mock.patch.object(r4, "load", load):
        r4.A09(name).run(result)
    return result


class RowChecks(unittest.TestCase):
    def setUp(self):
        if not hasattr(r4.A09, APART) and "other_row" in self._testMethodName:
            self.fail("this revision has no test whose rows differ in their quotas")

    def rejected(self, name, change):
        """change(row, other row) for each of the 8 rows in turn."""
        for i in range(8):
            key = []

            def one(rows):
                before = copy.deepcopy(rows[i])
                key.append((before["program"], before["compiler"], before["opt"]))
                change(rows[i], rows[(i + 3) % 8])
                self.assertNotEqual(rows[i], before, "the change changed nothing")
                self.assertEqual(list(rows[i]), list(before), "the keys changed")
            with self.subTest(row=i):
                result = run_on(name, one)
                self.assertEqual((len(result.failures), result.errors), (1, []), "the wrong value was not noticed")
                self.assertIn(str(key[0]), result.failures[0][1], "noticed, but the row is not named")

    def test_unchanged_reports_pass(self):
        for name in (SAME, APART):
            with self.subTest(name):
                if not hasattr(r4.A09, name):
                    self.skipTest("not in this revision")
                result = run_on(name, lambda rows: None)
                self.assertEqual((result.testsRun, result.failures, result.errors), (1, [], []))

    def test_wrong_step_threshold(self):
        self.rejected(SAME, lambda row, _: row["threshold"]["--max-steps"].update({"from": 4}))

    def test_wrong_frame_threshold(self):
        self.rejected(SAME, lambda row, _: row["threshold"]["--max-frames"].update({"from": 2}))

    def test_wrong_threshold_outcome(self):
        self.rejected(SAME, lambda row, _: row["threshold"]["--max-frames"].update(outcome="quota:Frames"))

    def test_artifact_hash_of_a_different_program(self):
        self.rejected(SAME, lambda row, other: row.update(artifact_sha256=other["artifact_sha256"]))

    def test_wrong_compile_exit(self):
        self.rejected(SAME, lambda row, _: row.update(compile_exit=1))

    def test_wrong_run_boundary(self):
        self.rejected(SAME, lambda row, _: row["runs"].update(
            {"--max-steps": [["quota:Steps", 1, 3], ["trap:DivisionByZero", 4, 5]]}))

    def test_step_threshold_of_other_row(self):
        self.rejected(APART, lambda row, other: row["threshold"].update(
            {"--max-steps": other["threshold"]["--max-steps"]}))

    def test_frame_threshold_of_other_row(self):
        self.rejected(APART, lambda row, other: row["threshold"].update(
            {"--max-frames": other["threshold"]["--max-frames"]}))

    def test_runs_of_other_row(self):
        self.rejected(APART, lambda row, other: row.update(runs=other["runs"]))


if __name__ == "__main__":
    unittest.main()
