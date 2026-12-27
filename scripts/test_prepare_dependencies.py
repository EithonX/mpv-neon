import hashlib
import io
from pathlib import Path
import tarfile
import tempfile
import unittest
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

    def test_download_uses_pinned_archive(self):
        with patch.object(prep, "download", return_value=self.data) as download:
            prep.prepare(self.root)
            download.assert_called_once_with()


if __name__ == "__main__":
    unittest.main()
