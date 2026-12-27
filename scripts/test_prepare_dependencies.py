import hashlib
import http.client
import io
from pathlib import Path
import tarfile
import stat
import tempfile
import unittest
from types import SimpleNamespace
from unittest.mock import patch

import prepare_dependencies as prep
from audit_dependencies import vendor_digest


def crate_archive(files):
    output = io.BytesIO()
    with tarfile.open(fileobj=output, mode="w:gz") as archive:
        for name, data in files.items():
            member = tarfile.TarInfo(name)
            member.size = len(data)
            archive.addfile(member, io.BytesIO(data))
    return output.getvalue()


class PrepareDependencies(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.data = crate_archive({f"{prep.ARCHIVE_NAME}/sample": b"before\n"})
        self.archive = self.root / "sample.crate"
        self.archive.write_bytes(self.data)
        (self.root / "patches").mkdir()
        self.diff = self.root / "patches/zbus-5.19.0.patch"
        self.diff.write_bytes(b"diff --git a/sample b/sample\n--- a/sample\n+++ b/sample\n"
                              b"@@ -1 +1 @@\n-before\n+after\n")
        reviewed = self.root / "reviewed"
        reviewed.mkdir()
        (reviewed / "sample").write_bytes(b"after\n")
        for name, value in (("UPSTREAM_SHA", hashlib.sha256(self.data).hexdigest()),
                            ("VENDOR_SHA", vendor_digest(reviewed))):
            mock = patch.object(prep, name, value)
            mock.start()
            self.addCleanup(mock.stop)

    def test_prepare_verify_and_refuse_tampered_tree(self):
        prep.prepare(self.root, self.archive)
        target = self.root / prep.VENDOR / "sample"
        self.assertEqual(target.read_bytes(), b"after\n")
        with patch.object(prep, "download", side_effect=AssertionError("unexpected network")):
            prep.prepare(self.root)
            target.write_bytes(b"tampered\n")
            with self.assertRaises(ValueError):
                prep.prepare(self.root)

    def test_archive_and_patch_fail_closed(self):
        target = self.root / prep.VENDOR
        self.archive.write_bytes(b"corrupted")
        with self.assertRaises(ValueError):
            prep.prepare(self.root, self.archive)
        self.assertFalse(target.exists())
        self.archive.write_bytes(self.data)
        self.diff.write_bytes(self.diff.read_bytes().replace(b"+after", b"+wrong"))
        with self.assertRaises(ValueError):
            prep.prepare(self.root, self.archive)
        self.assertFalse(target.exists())
        self.assertEqual(list(target.parent.iterdir()), [])

    def test_path_traversal_refused(self):
        payload = crate_archive({f"{prep.ARCHIVE_NAME}/../outside": b"bad"})
        with patch.object(prep, "UPSTREAM_SHA", hashlib.sha256(payload).hexdigest()):
            with self.assertRaises(ValueError):
                prep.unpack(payload, self.root)
        self.assertFalse((self.root / "outside").exists())

    def test_prepare_rejects_linked_parent_before_fetching(self):
        target = self.root / prep.VENDOR
        target.parent.mkdir()
        original = type(target).lstat

        def reparse_stat(path, *args, **kwargs):
            info = original(path, *args, **kwargs)
            if path == target.parent:
                return SimpleNamespace(st_mode=info.st_mode, st_file_attributes=stat.FILE_ATTRIBUTE_REPARSE_POINT)
            return info

        with patch.object(type(target), "lstat", reparse_stat), \
                patch.object(prep, "download", side_effect=AssertionError("unexpected network")):
            with self.assertRaisesRegex(ValueError, "Linked vendor path"):
                prep.prepare(self.root)
        self.assertFalse(target.exists())

    def test_download_retries_incomplete_response(self):
        class Response(io.BytesIO):
            def __init__(self, data, length):
                super().__init__(data)
                self.headers = {"Content-Length": str(length)}

        with patch.object(prep.urllib.request, "build_opener") as opener, \
                patch.object(prep.time, "sleep") as sleep:
            opener.return_value.open.side_effect = [
                Response(b"ab", 3), Response(b"abc", 3),
            ]
            self.assertEqual(prep.download(), b"abc")
            sleep.assert_called_once_with(1)

            opener.return_value.open.side_effect = [
                Response(b"x", 2), Response(b"x", 2), Response(b"x", 2),
            ]
            with self.assertRaises(http.client.IncompleteRead):
                prep.download()

    def test_download_rejects_oversized_response(self):
        response = io.BytesIO(b"")
        response.headers = {"Content-Length": str(prep.MAX_ARCHIVE + 1)}
        with patch.object(prep.urllib.request, "build_opener") as opener:
            opener.return_value.open.return_value = response
            with self.assertRaisesRegex(ValueError, "oversized"):
                prep.download()
            opener.return_value.open.assert_called_once()

    def test_download_uses_pinned_archive(self):
        with patch.object(prep, "download", return_value=self.data) as download:
            prep.prepare(self.root)
            download.assert_called_once_with()


if __name__ == "__main__":
    unittest.main()
