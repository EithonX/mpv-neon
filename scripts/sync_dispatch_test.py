"""Test the sync branch dispatch safety gates without GitHub credentials."""
import base64
import hashlib
import unittest

from dispatch_upstream_sync import DispatchError, REF, verified_head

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
