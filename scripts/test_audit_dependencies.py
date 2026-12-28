import copy
from pathlib import Path
import tempfile
import unittest

import audit_dependencies as audit


class AuditGate(unittest.TestCase):
    def setUp(self):
        self.manifest = {}
        self.lock = "version = 4\n"
        for name in sorted(audit.WORKSPACE | {"zbus", "example"}):
            self.lock += f'\n[[package]]\nname = "{name}"\nversion = "0.1.0"\n'
            if name not in audit.WORKSPACE:
                self.lock += f'source = "{audit.REGISTRY}"\nchecksum = "{"a"*64}"\n'
        self.report = {
            "database": {"advisory-count": 1695, "last-updated": "2026-12-27T12:38:24Z", "last-commit": "a"*40},
            "lockfile": {"dependency-count": 5},
            "settings": {"ignore": [], "target_arch": [], "target_os": [], "severity": None,
                         "informational_warnings": ["unmaintained", "unsound", "notice"]},
            "vulnerabilities": {"found": False, "count": 0, "list": []},
            "warnings": {},
        }

    def test_actual_registry_lock(self):
        self.assertEqual(audit.registry_lock(self.lock, self.manifest), 5)
        for bad in (
            self.lock + '\n[[package]]\nname = "local-extra"\nversion = "0.1.0"\n',
            self.lock.replace(audit.REGISTRY, "git+https://example.com/repo"),
            self.lock.replace('checksum = "' + "a"*64 + '"\n', ""),
            self.lock.replace(f'source = "{audit.REGISTRY}"\n', ""),
        ):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                audit.registry_lock(bad, self.manifest)
        for manifest in ({"replace": {}}, {"patch": {"crates-io": {"zbus": {"path": "other"}}}}):
            with self.subTest(manifest=manifest), self.assertRaises(ValueError):
                audit.registry_lock(self.lock, manifest)

    def test_source_replacement(self):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            audit.check_cargo_config(root)
            (root / ".cargo").mkdir()
            config = root / ".cargo/config.toml"
            config.write_text('[build]\njobs = 2\n')
            audit.check_cargo_config(root)
            for content in ('paths = ["local"]', '[source.crates-io]\nreplace-with = "local"',
                            '[patch.crates-io.zbus]\npath = "other"'):
                config.write_text(content)
                with self.subTest(content=content), self.assertRaises(ValueError):
                    audit.check_cargo_config(root)

    def test_report_disposition(self):
        audit.check_report(self.report, 0, 5)
        for code in (1, 2, -9):
            with self.subTest(code=code), self.assertRaises(ValueError):
                audit.check_report(self.report, code, 5)
        for branch, key, value in (
            ("database", "last-commit", None),
            ("lockfile", "dependency-count", 4),
            ("settings", "ignore", ["RUSTSEC-2026-0724"]),
            ("settings", "target_arch", ["x86_64"]),
            ("settings", "target_os", ["linux"]),
            ("settings", "severity", "high"),
            ("settings", "informational_warnings", []),
            ("vulnerabilities", "count", 1),
            ("vulnerabilities", "found", True),
            ("vulnerabilities", "list", [{"advisory": {"id": "RUSTSEC-2026-0724"}}]),
            ("warnings", "unsound", [{"package": {"name": "zbus"}}]),
        ):
            bad = copy.deepcopy(self.report)
            bad[branch][key] = value
            with self.subTest(bad=bad), self.assertRaises((ValueError, TypeError)):
                audit.check_report(bad, 0, 5)
        with self.assertRaises(KeyError):
            audit.check_report({}, 0, 5)


if __name__ == "__main__":
    unittest.main()
