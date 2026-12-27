"""Test the sync branch dispatch safety gates without GitHub credentials."""
import base64
import hashlib
import unittest

from dispatch_upstream_sync import DispatchError, REF, dispatch_command, verified_head
from sync_upstream import SyncError, substitute_version

BASE = "a" * 40
HEAD = "b" * 40
CONTENTS = b'{"schema_version":1}\n'
DIGEST = hashlib.sha256(CONTENTS).hexdigest()


def api_fixture(*, parent=BASE, files=("manifest.json",), contents=CONTENTS,
                status="ahead", second_head=HEAD, encoding="base64"):
    heads = iter((HEAD, second_head))

    def api(path):
        if path == REF:
            return {"object": {"sha": next(heads)}}
        if path == f"compare/{BASE}...{HEAD}":
            return {"merge_base_commit": {"sha": parent}, "status": status,
                    "files": [{"filename": name} for name in files]}
        if path == f"contents/manifest.json?ref={HEAD}":
            return {"type": "file", "encoding": encoding, "size": len(contents),
                    "content": base64.b64encode(contents).decode()}
        raise AssertionError(path)
    return api


class DispatchGuardTest(unittest.TestCase):
    def test_dispatch_carries_verified_revision(self):
        command = dispatch_command("fixture/repo", HEAD)
        self.assertEqual(command[-2:], ["--field", f"expected_sha={HEAD}"])
        with self.assertRaises(DispatchError):
            dispatch_command("fixture/repo", "chore/upstream-sync")

    def test_version_replacement_is_exact_and_single_pass(self):
        self.assertEqual(
            substitute_version("https://github.com/example/project/releases/download/v1.6.2/project-1.6.2.zip", "v1.6.2", "v1.6.20"),
            "https://github.com/example/project/releases/download/v1.6.20/project-1.6.20.zip",
        )
        self.assertEqual(
            substitute_version("https://raw.githubusercontent.com/example/v1.2/v1.2/file.lua", "v1.2", "v1.20"),
            "https://raw.githubusercontent.com/example/v1.2/v1.20/file.lua",
        )
        with self.assertRaises(SyncError):
            substitute_version("https://github.com/example/project/releases/download/v1.6.20/file.zip", "v1.6.2", "v2")
        with self.assertRaises(SyncError):
            substitute_version("https://github.com/example/project/releases/download/v1/file.zip", "v1", "../bad")

    def test_verified_candidate(self):
        self.assertEqual(verified_head(api_fixture(), BASE, DIGEST), HEAD)

    def test_foreign_base(self):
        with self.assertRaisesRegex(DispatchError, "not based"):
            verified_head(api_fixture(parent="c" * 40), BASE, DIGEST)

    def test_stale_branch(self):
        with self.assertRaisesRegex(DispatchError, "not based"):
            verified_head(api_fixture(status="behind"), BASE, DIGEST)

    def test_unrelated_changes(self):
        with self.assertRaisesRegex(DispatchError, "changes files"):
            verified_head(api_fixture(files=("manifest.json", "src/main.rs")), BASE, DIGEST)

    def test_changed_contents(self):
        with self.assertRaisesRegex(DispatchError, "differs"):
            verified_head(api_fixture(contents=b"other"), BASE, DIGEST)

    def test_branch_moved(self):
        with self.assertRaisesRegex(DispatchError, "moved"):
            verified_head(api_fixture(second_head="d" * 40), BASE, DIGEST)

    def test_wrong_encoding(self):
        with self.assertRaisesRegex(DispatchError, "bounded regular file"):
            verified_head(api_fixture(encoding="none"), BASE, DIGEST)


if __name__ == "__main__":
    unittest.main()
