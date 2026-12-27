"""Test the sync branch dispatch safety gates without GitHub credentials."""
import base64
import hashlib
from http.server import BaseHTTPRequestHandler, HTTPServer
import io
import json
import os
from pathlib import Path
import ssl
import tempfile
from threading import Thread
import unittest
import urllib.error
import urllib.request
from urllib.parse import urlsplit
import zipfile
from unittest.mock import call, patch

from dispatch_upstream_sync import DispatchError, REF, dispatch_command, verified_head
from settings_smoke import settings_fonts
from sync_upstream import (
    GitHubRedirect, HASH_CHUNK_BYTES, MAX_PAYLOAD_BYTES, MAX_RUNTIME_BYTES,
    FIXTURE_ATTEMPTS, fetch_pinned, http_get, raw_contents_api,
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


class FixtureResponseHandler(BaseHTTPRequestHandler):
    def do_GET(self):
        responses = self.server.responses[self.path]
        index = self.server.requests.count(self.path)
        self.server.requests.append(self.path)
        self.server.cache_controls.append(self.headers.get("Cache-Control"))
        self.server.accepts.append(self.headers.get("Accept"))
        if self.path in self.server.require_revalidation and self.headers.get("Cache-Control") != "no-cache":
            status, headers, data = 503, {}, b"Cached transient failure"
        else:
            status, headers, data = responses[min(index, len(responses) - 1)]
        self.send_response(status)
        for name, value in headers.items():
            self.send_header(name, str(value))
        self.end_headers()
        self.wfile.write(data)

    def log_message(self, *_):
        pass


class PinnedFixtureTest(unittest.TestCase):
    def setUp(self):
        self.server = HTTPServer(("127.0.0.1", 0), FixtureResponseHandler)
        self.server.responses = {}
        self.server.requests = []
        self.server.cache_controls = []
        self.server.accepts = []
        self.server.urls = []
        self.server.require_revalidation = set()
        thread = Thread(target=self.server.serve_forever, args=(.01,), daemon=True)
        thread.start()
        self.addCleanup(self.server.server_close)
        self.addCleanup(thread.join, 2)
        self.addCleanup(self.server.shutdown)

        # Route the real HTTP request through loopback without relaxing the
        # production GitHub HTTPS/redirect policy.
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        server = self.server

        class FixtureOpener:
            def open(self, request, timeout):
                server.urls.append(request.full_url)
                local = urllib.request.Request(
                    f"http://127.0.0.1:{server.server_port}{urlsplit(request.full_url).path}",
                    headers=dict(request.header_items()))
                return opener.open(local, timeout=timeout)

        self.enterContext(patch("sync_upstream.urllib.request.build_opener", return_value=FixtureOpener()))
        self.sleep = self.enterContext(patch("sync_upstream.time.sleep"))

    def asset(self, path, data=CONTENTS):
        return {"id": path.lstrip("/"), "url": "https://raw.githubusercontent.com" + path,
                "sha256": hashlib.sha256(data).hexdigest()}

    def test_transient_status_then_verified_bytes(self):
        self.server.responses["/fixture"] = [
            (503, {}, b"Unavailable"),
            (429, {"Retry-After": "3"}, b"Rate limited"),
            (200, {"Content-Length": len(CONTENTS)}, CONTENTS),
        ]
        self.assertEqual(fetch_pinned(self.asset("/fixture")), CONTENTS)
        self.assertEqual(self.server.requests, ["/fixture"] * 3)
        self.assertEqual(self.server.cache_controls, ["no-cache"] * 3)
        self.assertEqual(self.sleep.call_args_list, [call(1), call(3)])

    def test_fixture_revalidation_avoids_cached_transient_failure(self):
        self.server.responses["/cached"] = [(200, {}, CONTENTS)]
        self.server.require_revalidation.add("/cached")
        with self.assertRaisesRegex(SyncError, "503"):
            http_get(self.asset("/cached")["url"])
        self.assertEqual(fetch_pinned(self.asset("/cached")), CONTENTS)
        self.assertEqual(self.server.requests, ["/cached", "/cached"])
        self.assertEqual(self.server.cache_controls, [None, "no-cache"])
        self.sleep.assert_not_called()

    def test_exhausted_status_and_long_retry_after_fail_closed(self):
        self.server.responses["/fixture"] = [(503, {}, b"Unavailable")]
        with self.assertRaisesRegex(SyncError, "503"):
            fetch_pinned(self.asset("/fixture"))
        self.assertEqual(self.server.requests, ["/fixture"] * FIXTURE_ATTEMPTS)
        self.assertEqual(self.sleep.call_args_list, [call(1), call(2), call(4)])
        self.sleep.reset_mock()
        self.server.responses["/slow"] = [(429, {"Retry-After": "31"}, b"Rate limited")]
        with self.assertRaisesRegex(SyncError, "retry delay"):
            fetch_pinned(self.asset("/slow"))
        self.assertEqual(self.server.requests.count("/slow"), 1)
        self.sleep.assert_not_called()

    def test_integrity_and_permanent_errors_are_not_retried(self):
        for path, response, error, limit in (
            ("/wrong", (200, {}, b"wrong"), "checksum mismatch", 1024),
            ("/missing", (404, {}, b"missing"), "404", 1024),
            ("/denied", (403, {}, b"denied"), "403", 1024),
            ("/unsupported", (501, {}, b"unsupported"), "501", 1024),
            ("/declared", (200, {"Content-Length": "invalid"}, b"x"), "invalid", 5),
            ("/oversized", (200, {"Content-Length": 6}, b"abcdef"), "oversized", 5),
            ("/unannounced", (200, {}, b"abcdef"), "size cap", 5),
            ("/empty", (200, {"Content-Length": 0}, b""), "empty", 1024),
        ):
            with self.subTest(path=path):
                self.server.responses[path] = [response, (200, {}, CONTENTS)]
                with self.assertRaisesRegex(SyncError, error):
                    fetch_pinned(self.asset(path), limit)
                self.assertEqual(self.server.requests.count(path), 1)
        self.sleep.assert_not_called()

    def test_short_transport_body_retries_whole_fixture(self):
        self.server.responses["/fixture"] = [
            (200, {"Content-Length": len(CONTENTS)}, CONTENTS[:-1]),
            (200, {"Content-Length": len(CONTENTS)}, CONTENTS),
        ]
        self.assertEqual(fetch_pinned(self.asset("/fixture")), CONTENTS)
        self.assertEqual(self.server.requests, ["/fixture"] * 2)
        self.sleep.assert_called_once_with(1)

    def test_tls_verification_failure_is_not_retried(self):
        with patch("sync_upstream.urllib.request.build_opener") as opener:
            opener.return_value.open.side_effect = urllib.error.URLError(
                ssl.SSLCertVerificationError(1, "certificate rejected"))
            with self.assertRaisesRegex(SyncError, "certificate rejected"):
                fetch_pinned(self.asset("/fixture"))
            opener.assert_called_once()
        self.sleep.assert_not_called()

    def test_raw_cdn_exhaustion_uses_same_pinned_contents_api(self):
        path = "/owner/project/v1/sub/fixture.lua"
        api_path = "/repos/owner/project/contents/sub/fixture.lua"
        asset = dict(self.asset(path), repo="owner/project", version="v1")
        self.server.responses[path] = [(503, {}, b"Backend.max_conn reached")]
        self.server.responses[api_path] = [(200, {}, CONTENTS)]
        self.assertEqual(fetch_pinned(asset), CONTENTS)
        self.assertEqual(self.server.requests, [path] * FIXTURE_ATTEMPTS + [api_path])
        self.assertEqual(self.server.urls[-1], "https://api.github.com" + api_path + "?ref=v1")
        self.assertEqual(self.server.accepts[-1], "application/vnd.github.raw+json")

    def test_contents_api_is_not_a_checksum_or_permanent_error_fallback(self):
        path = "/owner/project/v1/fixture.lua"
        api_path = "/repos/owner/project/contents/fixture.lua"
        asset = dict(self.asset(path), repo="owner/project", version="v1")
        for status, data, error in ((200, b"wrong", "checksum mismatch"), (404, b"missing", "404")):
            with self.subTest(status=status):
                self.server.requests.clear()
                self.server.responses[path] = [(status, {}, data)]
                with self.assertRaisesRegex(SyncError, error):
                    fetch_pinned(asset)
                self.assertEqual(self.server.requests, [path])
        self.server.responses[path] = [(503, {}, b"unavailable")]
        self.server.responses[api_path] = [(200, {}, b"not the pinned file")]
        self.server.requests.clear()
        with self.assertRaisesRegex(SyncError, "checksum mismatch"):
            fetch_pinned(asset)
        self.assertEqual(self.server.requests, [path] * FIXTURE_ATTEMPTS + [api_path])
        self.assertIsNone(raw_contents_api(dict(asset, repo="other/project")))
        self.assertIsNone(raw_contents_api(dict(asset, version="other")))
        self.assertIsNone(raw_contents_api(dict(asset, url=asset["url"] + "?foo=bar")))

    def test_verified_fixture_cache_survives_outage_and_revalidates_bytes(self):
        path = "/fixture"
        asset = self.asset(path)
        self.server.responses[path] = [(200, {}, CONTENTS)]
        with tempfile.TemporaryDirectory() as temporary:
            cache = Path(temporary) / "fixture-cache"
            cached = cache / asset["sha256"]
            self.assertEqual(fetch_pinned(asset, 1024, cache_dir=cache), CONTENTS)
            self.assertEqual(cached.read_bytes(), CONTENTS)
            self.server.responses[path] = [(503, {}, b"outage")]
            self.assertEqual(fetch_pinned(asset, 1024, cache_dir=cache), CONTENTS)
            self.assertEqual(self.server.requests, [path])
            cached.write_bytes(b"tampered")
            self.server.responses[path] = [(200, {}, CONTENTS)]
            self.assertEqual(fetch_pinned(asset, 1024, cache_dir=cache), CONTENTS)
            self.assertEqual(cached.read_bytes(), CONTENTS)
            self.assertEqual(self.server.requests, [path, path])
            with self.assertRaisesRegex(SyncError, "size cap"):
                fetch_pinned(asset, len(CONTENTS) - 1, cache_dir=cache)
            self.assertEqual(cached.read_bytes(), CONTENTS)
            self.assertEqual(list(cache.iterdir()), [cached])

    def test_settings_font_entrypoint_reuses_verified_archives(self):
        names = ("inter_regular", "inter_medium", "inter_semibold",
                 "jetbrains_mono_regular", "jetbrains_mono_medium")
        archive = io.BytesIO()
        with zipfile.ZipFile(archive, "w") as fonts:
            for name in names:
                fonts.writestr(name + ".ttf", name.encode())
        data = archive.getvalue()
        self.server.responses["/fonts.zip"] = [(503, {}, b"Unavailable"), (200, {}, data)]
        assets = [dict(self.asset("/fonts.zip", data), id=name,
                       archive_member=name + ".ttf", dest="fonts/" + name + ".ttf")
                  for name in names]
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            (root / "manifest.json").write_text(json.dumps({"assets": assets}), encoding="utf-8")
            cwd = Path.cwd()
            try:
                os.chdir(root)
                font_paths = settings_fonts(root / "fixtures", include_icons=False)
            finally:
                os.chdir(cwd)
            self.assertEqual(len(font_paths), len(names))
            for name in names:
                self.assertEqual((root / "fixtures" / "fonts" / (name + ".ttf")).read_bytes(),
                                 name.encode())
        self.assertEqual(self.server.requests, ["/fonts.zip"] * 2)


if __name__ == "__main__":
    unittest.main()
