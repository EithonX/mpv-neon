"""Test the sync branch dispatch safety gates without GitHub credentials."""
import base64
import hashlib
import unittest

from dispatch_upstream_sync import DispatchError, REF, dispatch_command, verified_head
from sync_upstream import GitHubRedirect, SyncError, asset_url_matches, pin_is_valid, substitute_version, transition_requires_review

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

    def test_runtime_pins_require_exact_github_repo_and_version(self):
        pin = {"version": "v1.2.3", "url": "https://github.com/owner/repo/releases/download/v1.2.3/tool.exe", "sha256": "a" * 64}
        self.assertTrue(pin_is_valid(pin, "owner/repo"))
        self.assertFalse(pin_is_valid(pin, "owner/foreign"))
        for url in (
            "https://evil.example/owner/repo/releases/download/v1.2.3/tool.exe",
            "https://github.com/owner/repo/releases/download/v1.2.30/tool.exe",
            "https://github.com/owner/repo/releases/download/v1.2.3/tool.exe?x=1",
            "https://github.com/owner/repo/releases/download/v1.2.3/../tool.exe",
        ):
            self.assertFalse(pin_is_valid(dict(pin, url=url)), url)
        with self.assertRaises(SyncError):
            GitHubRedirect().redirect_request(None, None, 302, "", {}, "https://evil.example/tool.exe")

    def test_assets_match_declared_repository_and_ref(self):
        asset = {"repo": "owner/project", "version": "v1.2.3", "url": "https://raw.githubusercontent.com/owner/project/v1.2.3/script.lua"}
        self.assertTrue(asset_url_matches(asset))
        self.assertFalse(asset_url_matches(dict(asset, url="https://raw.githubusercontent.com/owner/foreign/v1.2.3/script.lua")))
        self.assertFalse(asset_url_matches(dict(asset, url="https://raw.githubusercontent.com/owner/project/v1.2.30/script.lua")))

    def test_downgrades_and_unknown_versions_fail_closed(self):
        for old, new in (("v1.10", "v1.9"), ("2026-12-26-abcd", "2026-12-25-abcd"), ("release-a", "release-b")):
            with self.assertRaises(SyncError):
                transition_requires_review(old, new)
        self.assertTrue(transition_requires_review("v0.3.3", "v0.4.0"))
        self.assertTrue(transition_requires_review("v1.2.3", "v2.0.0"))
        self.assertTrue(transition_requires_review("2026-12-26-abcd", "2026-12-26-bbbb"))
        self.assertFalse(transition_requires_review("v1.2.3", "v1.2.4"))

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
