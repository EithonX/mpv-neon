"""Materialize the reviewed zbus backport without tracking upstream source."""
import argparse
import hashlib
import http.client
import io
from pathlib import Path, PurePosixPath
import subprocess
import tarfile
import tempfile
import time
import urllib.error
import urllib.request

from audit_dependencies import ROOT, UPSTREAM_SHA, VENDOR, VENDOR_SHA, require_directory, vendor_digest

ARCHIVE_NAME = "zbus-5.19.0"
URL = f"https://static.crates.io/crates/zbus/{ARCHIVE_NAME}.crate"
MAX_ARCHIVE = 1024 * 1024
MAX_EXPANDED = 4 * 1024 * 1024


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        raise ValueError("Unexpected crate download redirect")


def download():
    req = urllib.request.Request(URL, headers={"User-Agent": "Neon-dependency-preparation",
                                               "Cache-Control": "no-cache"})
    opener = urllib.request.build_opener(NoRedirect())
    for attempt in range(3):
        try:
            with opener.open(req, timeout=30) as response:
                declared = response.headers.get("Content-Length")
                if declared is not None and (not declared.isdecimal() or int(declared) > MAX_ARCHIVE):
                    raise ValueError("Invalid or oversized crate response")
                data = response.read(MAX_ARCHIVE + 1)
                if declared is not None and len(data) != int(declared):
                    raise http.client.IncompleteRead(data, int(declared) - len(data))
                return data
        except urllib.error.HTTPError as error:
            if error.code not in {429, 500, 502, 503, 504} or attempt == 2:
                raise
        except (urllib.error.URLError, TimeoutError, ConnectionError, http.client.IncompleteRead):
            if attempt == 2:
                raise
        time.sleep(2 ** attempt)
    raise AssertionError("unreachable")


def unpack(data, work):
    if len(data) > MAX_ARCHIVE or hashlib.sha256(data).hexdigest() != UPSTREAM_SHA:
        raise ValueError("zbus archive checksum mismatch")
    total = 0
    names = set()
    with tarfile.open(fileobj=io.BytesIO(data), mode="r:gz") as archive:
        for member in archive:
            path = PurePosixPath(member.name)
            if (not path.parts or path.parts[0] != ARCHIVE_NAME or path.is_absolute()
                    or any(p in {"..", "."} or "\\" in p or ":" in p for p in path.parts)
                    or member.name in names or not (member.isfile() or member.isdir())):
                raise ValueError(f"Unsafe archive member: {member.name}")
            names.add(member.name)
            target = work.joinpath(*path.parts)
            if member.isdir():
                target.mkdir(parents=True, exist_ok=True)
                continue
            total += member.size
            if total > MAX_EXPANDED:
                raise ValueError("Oversized expanded zbus archive")
            target.parent.mkdir(parents=True, exist_ok=True)
            with archive.extractfile(member) as source, target.open("xb") as output:
                output.write(source.read())


def verify(path):
    actual = vendor_digest(path)
    if actual != VENDOR_SHA:
        raise ValueError(f"Backport differs from reviewed source: {path} "
                         f"(expected {VENDOR_SHA}, got {actual})")


def prepare(root=ROOT, archive=None):
    target = root / VENDOR
    target.parent.mkdir(exist_ok=True)
    require_directory(target.parent)
    try:
        target.lstat()
    except FileNotFoundError:
        pass
    else:
        verify(target)
        return
    if archive is None:
        data = download()
    else:
        with archive.open("rb") as source:
            data = source.read(MAX_ARCHIVE + 1)
    with tempfile.TemporaryDirectory(prefix=".zbus-", dir=target.parent) as directory:
        work = Path(directory)
        unpack(data, work)
        extracted = work / ARCHIVE_NAME
        patch = root / "patches/zbus-5.19.0.patch"
        subprocess.run(
            ["git", "-c", "core.autocrlf=false", "-c", "core.eol=lf", "apply", "--no-index", "--binary",
             "--whitespace=nowarn", f"--directory={extracted.relative_to(root).as_posix()}",
             str(patch)], cwd=root, check=True,
        )
        verify(extracted)
        try:
            extracted.rename(target)
        except OSError:
            # Another preparation may have won the race; trust only verified bytes.
            verify(target)
        verify(target)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--archive", type=Path, help="Use a local copy of the pinned .crate")
    args = parser.parse_args()
    try:
        prepare(archive=args.archive)
    except (OSError, ValueError, http.client.HTTPException, tarfile.TarError, subprocess.CalledProcessError) as error:
        raise SystemExit(f"Dependency preparation failed: {error}") from error
    print("Reviewed zbus backport ready.")


if __name__ == "__main__":
    main()
