"""Test the sync branch dispatch safety gates without GitHub credentials."""
import base64
import hashlib
import unittest
from unittest.mock import patch

from dispatch_upstream_sync import DispatchError, REF, dispatch_command, verified_head
from sync_upstream import (
    GitHubRedirect, HASH_CHUNK_BYTES, MAX_PAYLOAD_BYTES, MAX_RUNTIME_BYTES,
    SyncError, asset_url_matches, bounded_chunks, pin_is_valid, sha256_url,
    substitute_version, transition_requires_review, verified_release_asset_digest,
)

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

    def test_release_asset_digest_requires_matching_api_metadata_and_bytes(self):
        url = "https://github.com/owner/project/releases/download/v1.2.3/tool.zip"
        asset = {"name": "tool.zip", "browser_download_url": url,
                 "digest": "sha256:" + DIGEST, "state": "uploaded"}
        release = {"assets": [asset]}
        self.assertEqual(verified_release_asset_digest(release, url, {(url, MAX_PAYLOAD_BYTES): DIGEST}), DIGEST)
        for changed in (
            dict(asset, digest=None),
            dict(asset, state="starter"),
            dict(asset, browser_download_url=url + ".different"),
            dict(asset, digest="sha256:" + "0" * 64),
        ):
            with self.assertRaises(SyncError):
                verified_release_asset_digest({"assets": [changed]}, url, {(url, MAX_PAYLOAD_BYTES): DIGEST})
        with self.assertRaises(SyncError):
            verified_release_asset_digest({"assets": [asset, asset]}, url, {(url, MAX_PAYLOAD_BYTES): DIGEST})
        with self.assertRaises(SyncError):
            verified_release_asset_digest(release, url, {(url, MAX_PAYLOAD_BYTES): "0" * 64})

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


class ChunkResponse:
    def __init__(self, size, declared=None):
        self.remaining = size
        self.headers = {} if declared is None else {"Content-Length": str(declared)}
        self.reads = []

    def __enter__(self):
        return self

    def __exit__(self, *_):
        pass

    def read(self, size):
        self.reads.append(size)
        count = min(size, self.remaining)
        self.remaining -= count
        return b"x" * count


class UpstreamHashTest(unittest.TestCase):
    url = "https://github.com/owner/project/releases/download/v1/runtime.7z"

    def test_runtime_stream_over_asset_cap_with_separate_cache_entries(self):
        size = MAX_PAYLOAD_BYTES + HASH_CHUNK_BYTES
        runtime = ChunkResponse(size, size)
        asset = ChunkResponse(size, size)
        expected = hashlib.sha256()
        for _ in range(size // HASH_CHUNK_BYTES):
            expected.update(b"x" * HASH_CHUNK_BYTES)
        cache = {}
        with patch("sync_upstream.http_open", side_effect=[runtime, asset]) as opener:
            self.assertEqual(sha256_url(self.url, cache, MAX_RUNTIME_BYTES), expected.hexdigest())
            self.assertEqual(sha256_url(self.url, cache, MAX_RUNTIME_BYTES), expected.hexdigest())
            with self.assertRaisesRegex(SyncError, "oversized"):
                sha256_url(self.url, cache)
            self.assertEqual(opener.call_count, 2)
        self.assertEqual(runtime.remaining, 0)
        self.assertLessEqual(max(runtime.reads), HASH_CHUNK_BYTES)
        self.assertFalse(asset.reads)

    def test_size_bound_even_without_content_length(self):
        response = ChunkResponse(11)
        with patch("sync_upstream.http_open", return_value=response):
            with self.assertRaisesRegex(SyncError, "size cap"):
                list(bounded_chunks(self.url, 10))
        self.assertEqual(response.reads, [11])

    def test_incomplete_empty_and_malformed_responses_never_cache(self):
        for size, declared, error in ((5, 8, "incomplete"), (0, None, "empty"), (4, "bad", "invalid")):
            cache = {}
            with self.subTest(size=size, declared=declared), patch(
                "sync_upstream.http_open", return_value=ChunkResponse(size, declared)
            ):
                with self.assertRaisesRegex(SyncError, error):
                    sha256_url(self.url, cache)
                self.assertFalse(cache)


if __name__ == "__main__":
    unittest.main()
