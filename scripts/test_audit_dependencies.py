import copy
import hashlib
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import audit_dependencies as audit


class AuditGate(unittest.TestCase):
    def setUp(self):
        self.manifest = {"patch": {"crates-io": {"zbus": {"path": audit.VENDOR}}}}
        self.lock = "version = 4\n"
        for name in sorted(audit.WORKSPACE | {"zbus", "example"}):
            ver = audit.VERSION if name == "zbus" else "0.1.0"
            self.lock += f'\n[[package]]\nname = "{name}"\nversion = "{ver}"\n'
            if name == "example":
                self.lock += f'source = "{audit.REGISTRY}"\nchecksum = "{"a"*64}"\n'
        self.finding = {
            "advisory": {"id": audit.ADVISORY, "package": "zbus"},
            "versions": {"patched": [">=6.9.0"], "unaffected": []},
            "affected": None,
            "package": {"name": "zbus", "version": audit.VERSION,
                        "source": audit.REGISTRY, "checksum": audit.UPSTREAM_SHA},
        }
        self.report = {
            "database": {"advisory-count": 1695, "last-updated": "2026-12-27T12:38:24Z", "last-commit": "a"*40},
            "lockfile": {"dependency-count": 5},
            "settings": {"ignore": [], "target_arch": [], "target_os": [], "severity": None,
                         "informational_warnings": ["unmaintained", "unsound", "notice"]},
            "vulnerabilities": {"found": True, "count": 1, "list": [self.finding]},
            "warnings": {},
        }
        reviewed = {key: self.finding[key] for key in ("advisory", "versions", "affected")}
        self.review_sha = hashlib.sha256(json.dumps(reviewed, sort_keys=True, separators=(",", ":")).encode()).hexdigest()

    def test_lock_projection(self):
        projected, count = audit.registry_lock(self.lock, self.manifest)
        self.assertEqual(count, 5)
        self.assertIn(f'checksum = "{audit.UPSTREAM_SHA}"', projected)
        self.assertNotIn(audit.UPSTREAM_SHA, self.lock)
        for bad in (
            self.lock.replace('name = "example"', 'name = "zbus"'),
            self.lock + '\n[[package]]\nname = "local-extra"\nversion = "0.1.0"\n',
            self.lock.replace(audit.REGISTRY, "git+https://example.com/repo"),
            self.lock.replace(audit.VERSION, "5.20.0"),
            self.lock.replace('checksum = "' + "a"*64 + '"\n', ""),
        ):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                audit.registry_lock(bad, self.manifest)
        for manifest in ({}, {**self.manifest, "replace": {}},
                         {"patch": {"crates-io": {"zbus": {"path": "other"}}}}):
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

    def test_vendor_paths_and_bytes(self):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work) / "vendor"
            root.mkdir()
            path = root / "file"
            path.write_text("reviewed")
            expected = audit.vendor_digest(root)
            path.write_text("tampered")
            self.assertNotEqual(audit.vendor_digest(root), expected)
            path.write_text("reviewed")
            path.rename(root / "renamed")
            self.assertNotEqual(audit.vendor_digest(root), expected)
            (root / "renamed").rename(path)
            self.assertEqual(audit.vendor_digest(root), expected)
            (root / "extra").write_text("added")
            self.assertNotEqual(audit.vendor_digest(root), expected)
            (root / "linked").symlink_to(path)
            with self.assertRaises(ValueError):
                audit.vendor_digest(root)

    def test_report_disposition(self):
        with patch.object(audit, "ADVISORY_SHA", self.review_sha):
            audit.check_report(self.report, 1, 5)
            for code in (0, 2, -9):
                with self.subTest(code=code), self.assertRaises(ValueError):
                    audit.check_report(self.report, code, 5)
            bad_reports = []
            for branch, key, value in (
                ("database", "last-commit", None),
                ("lockfile", "dependency-count", 4),
                ("settings", "ignore", [audit.ADVISORY]),
                ("settings", "target_os", ["linux"]),
                ("settings", "severity", "high"),
                ("settings", "informational_warnings", []),
                ("vulnerabilities", "count", 0),
                ("vulnerabilities", "list", [self.finding, self.finding]),
            ):
                bad = copy.deepcopy(self.report)
                bad[branch][key] = value
                bad_reports.append(bad)
            for branch, key, value in (
                ("advisory", "id", "RUSTSEC-2027-0001"),
                ("advisory", "title", "Changed scope"),
                ("versions", "patched", [">=7.0"]),
                ("package", "name", "other"),
                ("package", "source", None),
                ("package", "checksum", "b"*64),
            ):
                bad = copy.deepcopy(self.report)
                bad["vulnerabilities"]["list"][0][branch][key] = value
                bad_reports.append(bad)
            bad = copy.deepcopy(self.report)
            bad["warnings"]["unsound"] = [{"package": {"name": "zbus"}}]
            bad_reports.append(bad)
            for bad in bad_reports:
                with self.subTest(bad=bad), self.assertRaises((ValueError, TypeError)):
                    audit.check_report(bad, 1, 5)
            with self.assertRaises(KeyError):
                audit.check_report({}, 1, 5)


if __name__ == "__main__":
    unittest.main()
