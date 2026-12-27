"""Build and verify the release archives and their publication receipt."""
import gzip
import hashlib
import io
import json
import os
import re
import shutil
import stat
import subprocess
import sys
import tarfile
import tempfile
import tomllib
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
TARGETS = {
    "neon-x86_64-unknown-linux-gnu.tar.gz": ("neon", "libneon.so", b"\x7fELF\x02\x01", b">\x00"),
    "neon-x86_64-pc-windows-msvc.zip": ("neon.exe", "neon.dll", b"MZ", b"d\x86"),
    "neon-x86_64-apple-darwin.tar.gz": ("neon", "libneon.dylib", b"\xcf\xfa\xed\xfe", b"\x07\x00\x00\x01"),
    "neon-aarch64-apple-darwin.tar.gz": ("neon", "libneon.dylib", b"\xcf\xfa\xed\xfe", b"\x0c\x00\x00\x01"),
}
DATA = ["manifest.json", "LICENSE", "THIRD_PARTY_NOTICES.txt"] + sorted(
    p.relative_to(ROOT).as_posix() for p in (ROOT / "ui/neon_ui").glob("*.lua")
)


def check_binary(data, magic, machine, library):
    if not data.startswith(magic) or len(data) < 4096:
        raise ValueError("Missing native header")
    if magic == b"MZ":
        off = int.from_bytes(data[60:64], "little")
        if not 64 <= off <= len(data) - 26 or data[off:off+4] != b"PE\0\0":
            raise ValueError("Missing PE header")
        off += 4
        flags = int.from_bytes(data[off+18:off+20], "little")
        if not flags & 0x0002 or bool(flags & 0x2000) != library or data[off+20:off+22] != b"\x0b\x02":
            raise ValueError("Wrong PE executable type")
    elif magic.startswith(b"\x7f"):
        off = 18
        kind = int.from_bytes(data[16:18], "little")
        if kind not in ((3,) if library else (2, 3)):
            raise ValueError("Wrong ELF executable type")
    else:
        off = 4
        kind = int.from_bytes(data[12:16], "little")
        if kind != (6 if library else 2):
            raise ValueError("Wrong Mach-O executable type")
    if data[off:off+len(machine)] != machine:
        raise ValueError("Wrong architecture")


def verify(path):
    manager, plugin, magic, machine = TARGETS[path.name]
    required = set(DATA + [manager, plugin])

    def inspect(name, size, mode, stream):
        name = name.removeprefix("./")
        if name not in required or not 0 < size <= 128 * 1024 * 1024:
            raise ValueError(f"Unexpected, duplicate or oversized member: {name}")
        required.remove(name)
        if name in DATA:
            if stream.read() != (ROOT / name).read_bytes():
                raise ValueError(f"Source mismatch: {name}")
        else:
            if name == "neon" and not mode & 0o111:
                raise ValueError("Manager lacks execute permission")
            check_binary(stream.read(65536), magic, machine, name == plugin)
            while stream.read(65536):
                pass

    dirs = set()
    if path.suffix == ".zip":
        with zipfile.ZipFile(path) as archive:
            for item in archive.infolist():
                mode = item.external_attr >> 16
                if item.is_dir() and item.filename in ("ui/", "ui/neon_ui/"):
                    if item.filename in dirs or item.file_size or stat.S_IFMT(mode) not in (0, stat.S_IFDIR):
                        raise ValueError(f"Invalid directory: {item.filename}")
                    dirs.add(item.filename)
                    continue
                if stat.S_IFMT(mode) not in (0, stat.S_IFREG):
                    raise ValueError(f"Invalid member type: {item.filename}")
                with archive.open(item) as stream:
                    inspect(item.filename, item.file_size, mode, stream)
    else:
        with tarfile.open(path, "r:gz") as archive:
            for item in archive:
                name = item.name.removeprefix("./")
                if item.isdir() and name in (".", "ui", "ui/neon_ui"):
                    if name in dirs or item.size:
                        raise ValueError(f"Invalid directory: {name}")
                    dirs.add(name)
                    continue
                if not item.isfile():
                    raise ValueError(f"Invalid member: {item.name}")
                with archive.extractfile(item) as stream:
                    inspect(item.name, item.size, item.mode, stream)
    if required:
        raise ValueError(f"Missing members: {sorted(required)}")


def glibc_requirement(version_info):
    versions = [
        (int(major), int(minor), int(patch or "0"))
        for major, minor, patch in re.findall(r"\bGLIBC_([0-9]+)\.([0-9]+)(?:\.([0-9]+))?\b", version_info)
    ]
    if not versions or "GLIBC_PRIVATE" in version_info:
        raise ValueError("Missing or private glibc ABI requirement")
    highest = max(versions)
    if highest > (2, 39, 0):
        raise ValueError(f"Requires glibc {'.'.join(map(str, highest))}; Linux release ceiling is 2.39")
    return highest


def verify_linux_abi(binaries):
    for name in ("neon", "libneon.so"):
        info = subprocess.check_output(["readelf", "--version-info", str(binaries / name)], text=True)
        version = glibc_requirement(info)
        print(f"{name}: glibc {'.'.join(map(str, version))}")


def package(path, binaries):
    manager, plugin, _, _ = TARGETS[path.name]
    entries = {name: ROOT / name for name in DATA}
    entries.update({name: binaries / name for name in (manager, plugin)})
    for source in entries.values():
        info = source.lstat()
        if not stat.S_ISREG(info.st_mode) or not 0 < info.st_size <= 128 * 1024 * 1024:
            raise ValueError(f"Invalid release input: {source}")
    path.parent.mkdir(parents=True, exist_ok=True)
    try:
        if path.suffix == ".zip":
            with zipfile.ZipFile(path, "w", compression=zipfile.ZIP_DEFLATED) as archive:
                for name, source in sorted(entries.items()):
                    info = zipfile.ZipInfo(name, (1980, 1, 1, 0, 0, 0))
                    info.create_system = 3
                    info.external_attr = (stat.S_IFREG | 0o644) << 16
                    info.compress_type = zipfile.ZIP_DEFLATED
                    with source.open("rb") as data, archive.open(info, "w") as output:
                        shutil.copyfileobj(data, output)
        else:
            with path.open("wb") as raw, gzip.GzipFile(filename="", mode="wb", fileobj=raw, mtime=0) as compressed, tarfile.open(fileobj=compressed, mode="w", format=tarfile.USTAR_FORMAT) as archive:
                for name, source in sorted(entries.items()):
                    info = tarfile.TarInfo(name)
                    info.size = source.stat().st_size
                    info.mode = 0o755 if name in (manager, plugin) else 0o644
                    with source.open("rb") as data:
                        archive.addfile(info, data)
        verify(path)
    except Exception:
        path.unlink(missing_ok=True)
        raise


def file_digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def verify_uploaded(release, directory, tag, prerelease, draft):
    if (release.get("tag_name") != tag or release.get("draft") is not draft
            or release.get("prerelease") is not prerelease):
        raise ValueError("Release metadata changed")
    expected = set(TARGETS) | {"SHA256SUMS.txt"}
    assets = release.get("assets")
    if not isinstance(assets, list) or len(assets) != len(expected):
        raise ValueError("Release asset set changed")
    for asset in assets:
        name = asset.get("name")
        if name not in expected:
            raise ValueError(f"Unexpected or duplicate release asset: {name}")
        expected.remove(name)
        source = directory / name
        if (asset.get("state") != "uploaded" or asset.get("size") != source.stat().st_size
                or asset.get("digest") != "sha256:" + file_digest(source)):
            raise ValueError(f"Uploaded asset does not match candidate: {name}")


VERSION = r"(0|[1-9][0-9]{0,8})\.(0|[1-9][0-9]{0,8})\.(0|[1-9][0-9]{0,8})"
TAG = re.compile(r"v" + VERSION + r"(?:-beta\.([1-9][0-9]{0,8}))?")


def plan_tag(version, tags, releases, channel, requested, head):
    if not re.fullmatch(VERSION, version) or channel not in ("beta", "stable"):
        raise ValueError("Invalid workspace version or release channel")
    base = "v" + version
    known = {item["tag_name"]: item for item in releases}
    if len(known) != len(releases):
        raise ValueError("Duplicate release tag in API response")
    for item in releases:
        if not isinstance(item.get("tag_name"), str) or not isinstance(item.get("draft"), bool):
            raise ValueError("Invalid release API response")
    if channel == "beta":
        if base in tags or (base in known and not known[base]["draft"]):
            raise ValueError("The stable version is already tagged; bump the workspace version before another beta")
        if not requested:
            numbers = [
                int(match[4]) for name in set(tags) | set(known)
                if (match := TAG.fullmatch(name)) and match[4] and name.startswith(base + "-beta.")
            ]
            latest = max(numbers, default=0)
            draft_tag = f"{base}-beta.{latest}"
            draft = known.get(draft_tag, {})
            if draft.get("draft") is True and draft.get("target_commitish") == head:
                requested = draft_tag
            else:
                requested = f"{base}-beta.{latest + 1}"
    else:
        requested = requested or base
        current = tuple(map(int, version.split(".")))
        for name, release in known.items():
            match = TAG.fullmatch(name)
            if match and match[4] is None and not release["draft"] and tuple(map(int, match.groups()[:3])) >= current:
                raise ValueError("A stable release at this or a newer version is already published")
    match = TAG.fullmatch(requested)
    if not match or requested.split("-")[0] != base or (match[4] is not None) != (channel == "beta"):
        raise ValueError(f"Release tag {requested} does not match {version} / {channel}")
    existing = known.get(requested)
    if existing and not existing["draft"]:
        raise ValueError(f"Release {requested} is already published. Choose a new tag.")
    if existing and requested not in tags and existing.get("target_commitish") != head:
        raise ValueError(f"Draft {requested} targets a different revision. Choose a new beta or review the draft.")
    return requested


def self_test():
    with tempfile.TemporaryDirectory() as tmp:
        for name, (manager, plugin, magic, machine) in TARGETS.items():
            path = Path(tmp) / name
            def fixture_binary(library):
                binary = bytearray(4096)
                binary[:len(magic)] = magic
                if magic == b"MZ":
                    binary[60] = 128
                    binary[128:132] = b"PE\0\0"
                    offset = 132
                    binary[offset+18:offset+20] = (0x2002 if library else 0x0002).to_bytes(2, "little")
                    binary[offset+20:offset+22] = b"\x0b\x02"
                elif magic.startswith(b"\x7f"):
                    offset = 18
                    binary[16:18] = (3 if library else 2).to_bytes(2, "little")
                else:
                    offset = 4
                    binary[12:16] = (6 if library else 2).to_bytes(4, "little")
                binary[offset:offset+len(machine)] = machine
                return binary, offset

            executable, offset = fixture_binary(False)
            library, _ = fixture_binary(True)
            entries = {k: (ROOT / k).read_bytes() for k in DATA}
            entries.update({manager: executable, plugin: library})
            for failure in ("", "machine", "type", "missing", "content", "path", "special"):
                files = dict(entries)
                if failure == "machine":
                    files[plugin] = bytearray(library)
                    files[plugin][offset] ^= 1
                if failure == "type":
                    files[plugin] = executable
                if failure == "missing":
                    del files["ui/neon_ui/neon_i18n.lua"]
                if failure == "content":
                    files["manifest.json"] = b"{}"
                if failure == "path":
                    files["../outside"] = b"unexpected"
                if name.endswith(".zip"):
                    with zipfile.ZipFile(path, "w") as archive:
                        for key, value in files.items():
                            if failure == "special" and key == plugin:
                                info = zipfile.ZipInfo(key)
                                info.create_system = 3
                                info.external_attr = (stat.S_IFIFO | 0o644) << 16
                                archive.writestr(info, value)
                            else:
                                archive.writestr(key, value)
                else:
                    with tarfile.open(path, "w:gz") as archive:
                        for key, value in files.items():
                            item = tarfile.TarInfo("./" + key)
                            item.size, item.mode = len(value), 0o755
                            if failure == "special" and key == plugin:
                                item.type = tarfile.FIFOTYPE
                                item.size = 0
                            archive.addfile(item, io.BytesIO(value))
                try:
                    verify(path)
                except ValueError:
                    if not failure:
                        raise
                else:
                    if failure:
                        raise AssertionError(f"Accepted {failure} in {name}")
            binaries = Path(tmp) / "binaries"
            binaries.mkdir(exist_ok=True)
            (binaries / manager).write_bytes(executable)
            (binaries / plugin).write_bytes(library)
            package(path, binaries)
            first = file_digest(path)
            os.utime(binaries / manager, (1730000000, 1730000000))
            package(path, binaries)
            assert file_digest(path) == first, f"Non-deterministic archive {name}"
        directory = Path(tmp)
        (directory / "SHA256SUMS.txt").write_text("fixture")
        release = {
            "tag_name": "v0.1.0-beta.11", "draft": True, "prerelease": True,
            "assets": [
                {"name": name, "state": "uploaded", "size": (directory / name).stat().st_size,
                 "digest": "sha256:" + file_digest(directory / name)}
                for name in (*TARGETS, "SHA256SUMS.txt")
            ],
        }
        verify_uploaded(release, directory, "v0.1.0-beta.11", True, True)
        for field, value in (("digest", "sha256:" + "0" * 64), ("size", 1), ("state", "starter"), ("name", "unexpected.zip")):
            bad = json.loads(json.dumps(release))
            bad["assets"][0][field] = value
            try:
                verify_uploaded(bad, directory, "v0.1.0-beta.11", True, True)
            except ValueError:
                pass
            else:
                raise AssertionError(f"Accepted wrong uploaded asset {field}")
    head = "a" * 40
    old = "b" * 40
    releases = [
        {"tag_name": "v0.1.0-beta.9", "draft": False, "target_commitish": old},
        {"tag_name": "v0.1.0-beta.11", "draft": True, "target_commitish": old},
    ]
    assert plan_tag("0.1.0", ["v0.1.0-beta.10"], releases, "beta", "", head) == "v0.1.0-beta.12"
    assert plan_tag("0.1.0", ["v0.1.0-beta.10"], releases, "beta", "", old) == "v0.1.0-beta.11"
    assert plan_tag("0.1.0", [], [], "stable", "", head) == "v0.1.0"
    for version, tags, releases_, channel, requested in [
        ("0.1.0", ["v0.1.0"], [], "beta", ""),
        ("0.1.0", [], releases, "beta", "v0.1.0-beta.9"),
        ("0.1.0", [], releases, "beta", "v0.1.0-beta.11"),
        ("0.1.0", [], [], "stable", "v0.1.0-beta.1"),
        ("0.1.0", [], [], "beta", "v0.01.0-beta.1"),
        ("0.1.0", [], [{"tag_name":"v0.2.0","draft":False}], "stable", ""),
    ]:
        try:
            plan_tag(version, tags, releases_, channel, requested, head)
        except ValueError:
            pass
        else:
            raise AssertionError(f"Accepted invalid release plan: {requested}")
    assert glibc_requirement("GLIBC_2.2.5 GLIBC_2.9 GLIBC_2.39") == (2, 39, 0)
    for info in ("GLIBC_2.40", "GLIBC_2.39.1", "GLIBC_PRIVATE GLIBC_2.39", ""):
        try:
            glibc_requirement(info)
        except ValueError:
            pass
        else:
            raise AssertionError(f"Accepted unsupported glibc requirement {info}")
    print("Release planning, packaging, archive, ABI and upload checks passed")


if __name__ == "__main__":
    if sys.argv[1:] == ["--test"]:
        self_test()
    elif len(sys.argv) == 4 and sys.argv[1] == "--plan":
        version = tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]["package"]["version"]
        head = subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip()
        tags = subprocess.check_output(["git", "tag", "--list"], text=True).splitlines()
        print(plan_tag(version, tags, json.load(sys.stdin), sys.argv[2], sys.argv[3], head))
    elif len(sys.argv) == 3 and sys.argv[1] == "--linux-abi":
        verify_linux_abi(Path(sys.argv[2]))
    elif len(sys.argv) == 4 and sys.argv[1] == "--package":
        package(Path(sys.argv[2]), Path(sys.argv[3]))
    elif len(sys.argv) == 6 and sys.argv[1] == "--uploaded":
        if sys.argv[4] not in ("true", "false") or sys.argv[5] not in ("true", "false"):
            raise SystemExit("Expected boolean release metadata")
        verify_uploaded(json.load(sys.stdin), Path(sys.argv[2]), sys.argv[3], sys.argv[4] == "true", sys.argv[5] == "true")
        print("Verified uploaded release assets")
    else:
        for target in TARGETS:
            verify(Path(sys.argv[1]) / target)
            print("Verified", target)
