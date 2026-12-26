"""Inspect the actual release archives without unpacking them."""
import io
import stat
import sys
import tarfile
import tempfile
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


def check_binary(data, magic, machine):
    if not data.startswith(magic) or len(data) < 4096:
        raise ValueError("Missing native header")
    if magic == b"MZ":
        off = int.from_bytes(data[60:64], "little")
        if data[off:off+4] != b"PE\0\0":
            raise ValueError("Missing PE header")
        off += 4
    else:
        off = 18 if magic.startswith(b"\x7f") else 4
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
            check_binary(stream.read(65536), magic, machine)
            while stream.read(65536):
                pass

    if path.suffix == ".zip":
        with zipfile.ZipFile(path) as archive:
            for item in archive.infolist():
                mode = item.external_attr >> 16
                if stat.S_ISLNK(mode):
                    raise ValueError("Linked member")
                if item.is_dir() and item.filename in ("ui/", "ui/neon_ui/"):
                    continue
                with archive.open(item) as stream:
                    inspect(item.filename, item.file_size, mode, stream)
    else:
        with tarfile.open(path, "r:gz") as archive:
            for item in archive:
                if item.isdir() and item.name.removeprefix("./") in (".", "ui", "ui/neon_ui"):
                    continue
                if not item.isfile():
                    raise ValueError(f"Invalid member: {item.name}")
                with archive.extractfile(item) as stream:
                    inspect(item.name, item.size, item.mode, stream)
    if required:
        raise ValueError(f"Missing members: {sorted(required)}")


def self_test():
    with tempfile.TemporaryDirectory() as tmp:
        for name, (manager, plugin, magic, machine) in TARGETS.items():
            path = Path(tmp) / name
            binary = bytearray(4096)
            binary[:len(magic)] = magic
            if magic == b"MZ":
                binary[60] = 128
                binary[128:132] = b"PE\0\0"
                offset = 132
            else:
                offset = 18 if magic.startswith(b"\x7f") else 4
            binary[offset:offset+len(machine)] = machine
            entries = {k: (ROOT / k).read_bytes() for k in DATA}
            entries.update({manager: binary, plugin: binary})
            for failure in ("", "machine", "missing", "content", "path"):
                files = dict(entries)
                if failure == "machine":
                    files[plugin] = bytearray(binary)
                    files[plugin][offset] ^= 1
                if failure == "missing":
                    del files["ui/neon_ui/neon_i18n.lua"]
                if failure == "content":
                    files["manifest.json"] = b"{}"
                if failure == "path":
                    files["../outside"] = b"unexpected"
                if name.endswith(".zip"):
                    with zipfile.ZipFile(path, "w") as archive:
                        for key, value in files.items():
                            archive.writestr(key, value)
                else:
                    with tarfile.open(path, "w:gz") as archive:
                        for key, value in files.items():
                            item = tarfile.TarInfo("./" + key)
                            item.size, item.mode = len(value), 0o755
                            archive.addfile(item, io.BytesIO(value))
                try:
                    verify(path)
                except ValueError:
                    if not failure:
                        raise
                else:
                    if failure:
                        raise AssertionError(f"Accepted {failure} in {name}")
    print("Release archive checks passed")


if __name__ == "__main__":
    if sys.argv[1:] == ["--test"]:
        self_test()
    else:
        for target in TARGETS:
            verify(Path(sys.argv[1]) / target)
            print("Verified", target)
