"""Headless regression for the native Settings stress launch diagnostics."""
import subprocess
import sys
import unittest

from settings_stress import ManagerOutput, wait_window


class ManagerOutputTest(unittest.TestCase):
    def test_large_early_exit_output_is_drained_and_bounded(self):
        process = subprocess.Popen(
            [
                sys.executable,
                "-c",
                "import sys; "
                "sys.stdout.write('x' * 200_000 + 'stdout marker'); "
                "sys.stderr.write('y' * 200_000 + 'stderr marker'); "
                "sys.exit(41)",
            ],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        )
        output = ManagerOutput(process)
        try:
            stdout, stderr, incomplete = output.wait(timeout=5)
            self.assertEqual(process.returncode, 41)
            self.assertFalse(incomplete)
            self.assertEqual(len(stdout.encode()), 4096)
            self.assertEqual(len(stderr.encode()), 4096)
            self.assertTrue(stdout.endswith("stdout marker"))
            self.assertTrue(stderr.endswith("stderr marker"))
            with self.assertRaisesRegex(RuntimeError, "exited before opening.*code 41"):
                wait_window(process)
        finally:
            if process.poll() is None:
                process.kill()
            output.wait(timeout=3)


if __name__ == "__main__":
    unittest.main()
