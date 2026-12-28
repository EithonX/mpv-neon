import os
from pathlib import Path
import sys
import tempfile
import time
import unittest

from stress_suite import Case, LANES, MAX_SEED, make_plan, run_case, seed_for, write_report


class StressRunnerTests(unittest.TestCase):
    def test_plan_is_bounded_and_seeded(self):
        p = Path("/fixture")
        for level in ("quick", "stress", "soak"):
            first = make_plan(level, MAX_SEED, set(LANES), p, p, p, "lua", "python")
            second = make_plan(level, MAX_SEED, set(LANES), p, p, p, "lua", "python")
            self.assertEqual(first, second)
            self.assertEqual(len(first), len({case.name for case in first}))
            self.assertEqual({case.lane for case in first}, set(LANES))
            self.assertTrue(all(case.timeout > 0 for case in first))
            self.assertEqual(sum(case.lane == "lifecycle" for case in first), 1)
            self.assertTrue(1 <= seed_for(MAX_SEED, 3) <= MAX_SEED)
        subset = make_plan("quick", 42, {"core"}, p, p, p, "lua", "python")
        self.assertEqual(len(subset), 1)
        self.assertEqual(subset[0].env["NEON_CORE_STRESS_SEED"], "42")

    def test_subprocess_status_and_logs(self):
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            for name, code, expected in [
                ("pass", "print('proof')", "passed"),
                ("fail", "print('repro');raise SystemExit(7)", "failed"),
                ("timeout", "import time;time.sleep(20)", "timeout"),
            ]:
                case = Case("test", name, [sys.executable, "-c", code], {}, 0.2 if name == "timeout" else 5)
                result = run_case(case, os.environ.copy(), root, time.monotonic() + 10)
                self.assertEqual(result["status"], expected)
                self.assertTrue((root / result["log"]).is_file())
                if name == "fail":
                    self.assertEqual(result["returncode"], 7)
                    self.assertIn("repro", (root / result["log"]).read_text())
            if os.name == "posix":
                child = run_case(Case("test", "leak", [sys.executable, "-c",
                    "import subprocess,sys;subprocess.Popen([sys.executable,'-c','import time;time.sleep(20)'])"],
                    {"STRESS_REPLAY":"yes"}, 5), os.environ.copy(), root, time.monotonic()+10)
                self.assertEqual(child["status"], "failed")
                self.assertIn("descendant", child["reason"])
                self.assertEqual(child["environment_overrides"],{"STRESS_REPLAY":"yes"})
            expired = run_case(Case("test", "late", [sys.executable, "-c", "raise SystemExit(2)"], {}, 5),
                               os.environ.copy(), root, time.monotonic() - 1)
            self.assertEqual(expired["status"], "not_run")
            write_report(root / "report.json", {"status":"failed"})
            self.assertIn('"status": "failed"', (root / "report.json").read_text())
            self.assertFalse((root / "report.tmp").exists())


if __name__ == "__main__":
    unittest.main()
