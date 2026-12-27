"""Build and verify the release archives and their publication receipt."""
import gzip
import hashlib
import io
import json
import os
import re
import shutil
import stat
import struct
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


def executable_region(regions, address, size=1):
    return any(lo <= address and address + size <= hi for lo, hi in regions)


def check_identity(data, identity, regions):
    if identity is None:
        return
    if not re.fullmatch(r"v[0-9]+\.[0-9]+\.[0-9]+(?:-beta\.[0-9]+)? \([0-9a-f]{40}\)", identity):
        raise ValueError("Invalid expected build identity")
    encoded = identity.encode("ascii")
    offset = data.find(encoded)
    if offset < 0 or data.find(encoded, offset + 1) >= 0 or not executable_region(regions, offset, len(encoded)):
        raise ValueError("Manager build identity must occur exactly once in mapped nonwritable binary contents")


LINUX_PLUGIN_EXPORTS = {
    "mpv_open_cplugin",
    "pfn_mpv_hook_add",
    "pfn_mpv_hook_continue",
    "pfn_mpv_stream_cb_add_ro",
}


def check_elf_exports(data, loads, dynamic, shoff, shentsize, shnum):
    def mapped(vaddr, size, flags=None, file_backed=True):
        matches = [
            offset + vaddr - va for va, offset, filesz, memsz, perms in loads
            if va <= vaddr and vaddr + size <= va + (filesz if file_backed else memsz)
            and (flags is None or perms & 7 == flags)
        ]
        if len(matches) != 1:
            raise ValueError("Unmapped or ambiguous ELF address")
        return matches[0]

    if len(dynamic) != 1:
        raise ValueError("Missing or duplicate ELF dynamic table")
    va, offset, size = dynamic[0]
    if size % 16 or mapped(va, size) != offset:
        raise ValueError("Invalid ELF dynamic table")
    tags = {}
    for index in range(offset, offset + size, 16):
        tag, value = struct.unpack_from("<qQ", data, index)
        if tag == 0:
            break
        if tag in (5, 6, 10, 11):
            if tag in tags:
                raise ValueError("Duplicate ELF symbol table metadata")
            tags[tag] = value
    else:
        raise ValueError("Unterminated ELF dynamic table")
    if tags.keys() != {5, 6, 10, 11} or tags[11] != 24 or not tags[10]:
        raise ValueError("Missing ELF dynamic symbol/string table")
    if shentsize != 64 or not 1 <= shnum <= 4096 or shoff < 64 or shoff + shnum * 64 > len(data):
        raise ValueError("Invalid ELF section header table")
    sections = [struct.unpack_from("<IIQQQQIIQQ", data, shoff + i * 64) for i in range(shnum)]
    symbols = [section for section in sections if section[1] == 11]
    if len(symbols) != 1:
        raise ValueError("Missing or duplicate ELF dynamic symbol section")
    _, _, flags, address, symoff, symsize, link, _, _, entsize = symbols[0]
    if (
        not flags & 2 or address != tags[6] or entsize != 24 or symsize % 24
        or not 1 <= symsize // 24 <= 1_000_000 or mapped(address, symsize) != symoff
        or not 0 < link < shnum
    ):
        raise ValueError("Invalid ELF dynamic symbol section")
    _, kind, flags, address, stroff, strsize, *_ = sections[link]
    if (
        kind != 3 or not flags & 2 or address != tags[5] or strsize != tags[10]
        or mapped(address, strsize) != stroff
    ):
        raise ValueError("Invalid ELF dynamic string section")
    exports = set()
    for offset in range(symoff, symoff + symsize, 24):
        name_offset, info, visibility, section, value, size = struct.unpack_from("<IBBHQQ", data, offset)
        if name_offset >= strsize:
            raise ValueError("Invalid ELF symbol name")
        start = stroff + name_offset
        end = data.index(b"\0", start, stroff + strsize)
        name = data[start:end].decode("ascii", errors="replace")
        if name not in LINUX_PLUGIN_EXPORTS:
            continue
        if name in exports or info >> 4 != 1 or visibility & 3 != 0 or not 0 < section < shnum or not value:
            raise ValueError(f"Invalid or duplicate ELF plugin export {name}")
        if name == "mpv_open_cplugin":
            if info & 15 != 2 or not size:
                raise ValueError(f"Invalid ELF function export {name}")
            mapped(value, size, 5)
        else:
            if info & 15 != 1 or size != 8 or value % 8:
                raise ValueError(f"Invalid ELF pointer export {name}")
            mapped(value, size, 6, file_backed=False)
        exports.add(name)
    if exports != LINUX_PLUGIN_EXPORTS:
        raise ValueError(f"Missing ELF plugin exports: {sorted(LINUX_PLUGIN_EXPORTS - exports)}")


def check_elf(data, library, identity=None):
    if len(data) < 64:
        raise ValueError("Truncated ELF header")
    kind, _, version, entry, phoff, shoff, _, ehsize, phentsize, phnum, shentsize, shnum, _ = struct.unpack_from(
        "<HHIQQQIHHHHHH", data, 16
    )
    if kind not in ((3,) if library else (2, 3)) or version != 1 or data[6] != 1:
        raise ValueError("Wrong ELF executable type or version")
    if ehsize != 64 or phentsize != 56 or not 1 <= phnum <= 1024 or phoff < ehsize or phoff + phnum * phentsize > len(data):
        raise ValueError("Invalid ELF program header table")
    executable = []
    dynamic = []
    loads = []
    readonly = []
    for i in range(phnum):
        kind, flags, offset, vaddr, _, filesz, memsz, _ = struct.unpack_from(
            "<IIQQQQQQ", data, phoff + i * phentsize
        )
        if offset + filesz > len(data):
            raise ValueError("ELF segment exceeds binary")
        if kind == 1:
            if filesz > memsz or flags & 3 == 3:
                raise ValueError("Invalid or writable executable ELF load segment")
            loads.append((vaddr, offset, filesz, memsz, flags))
            if flags & 1 and filesz:
                executable.append((vaddr, vaddr + filesz))
            if flags & 4 and not flags & 2:
                readonly.append((offset, offset + filesz))
        elif kind == 2 and filesz >= 16:
            dynamic.append((vaddr, offset, filesz))
    if not executable or (library and not dynamic) or (not library and not executable_region(executable, entry)):
        raise ValueError("ELF binary lacks executable code or required entry/dynamic segment")
    if library:
        check_elf_exports(data, loads, dynamic, shoff, shentsize, shnum)
    check_identity(data, identity, readonly)


def check_pe(data, library, identity=None):
    pe = int.from_bytes(data[60:64], "little")
    if not 64 <= pe <= len(data) - 26 or data[pe:pe + 4] != b"PE\0\0":
        raise ValueError("Missing PE header")
    coff = pe + 4
    sections = struct.unpack_from("<H", data, coff + 2)[0]
    opt_size, flags = struct.unpack_from("<HH", data, coff + 16)
    opt = coff + 20
    if not flags & 0x0002 or bool(flags & 0x2000) != library or opt_size < 112 or data[opt:opt + 2] != b"\x0b\x02":
        raise ValueError("Wrong PE executable type")
    table = opt + opt_size
    if not 1 <= sections <= 96 or table + sections * 40 > len(data):
        raise ValueError("Invalid PE section table")
    entry = struct.unpack_from("<I", data, opt + 16)[0]
    executable = []
    readonly = []
    for i in range(sections):
        section = table + i * 40
        _, rva, raw_size, raw_offset = struct.unpack_from("<IIII", data, section + 8)
        characteristics = struct.unpack_from("<I", data, section + 36)[0]
        if raw_size and raw_offset + raw_size > len(data):
            raise ValueError("PE section exceeds binary")
        if characteristics & 0x40000000 and not characteristics & 0x80000000:
            readonly.append((raw_offset, raw_offset + raw_size))
        if characteristics & 0x20000000:
            if characteristics & 0x80000000:
                raise ValueError("Writable executable PE section")
            if raw_size:
                executable.append((rva, rva + raw_size))
    if not executable or (not library or entry) and not executable_region(executable, entry):
        raise ValueError("PE binary lacks executable code or entry")
    check_identity(data, identity, readonly)
    return coff


MACOS_DEPLOYMENT = 11 << 16
MACOS_PLUGIN_EXPORTS = {
    "_mpv_open_cplugin",
    "_pfn_mpv_hook_add",
    "_pfn_mpv_hook_continue",
    "_pfn_mpv_stream_cb_add_ro",
}


def check_macho(data, library, identity=None):

    if len(data) < 32:
        raise ValueError("Truncated Mach-O header")
    kind, ncmds, sizeofcmds = struct.unpack_from("<III", data, 12)
    if kind != (6 if library else 2) or not 1 <= ncmds <= 4096 or 32 + sizeofcmds > len(data):
        raise ValueError("Wrong Mach-O type or load command table")
    pos = 32
    end = 32 + sizeofcmds
    executable = []
    readonly = []
    entry = None
    dylib = False
    minimum = None
    imports = []
    loader = False

    def command_string(offset, command_size, minimum_size):
        if command_size < minimum_size:
            raise ValueError("Truncated Mach-O path command")
        string_offset = struct.unpack_from("<I", data, offset + 8)[0]
        if not minimum_size <= string_offset < command_size:
            raise ValueError("Invalid Mach-O path offset")
        start = offset + string_offset
        end = data.index(b"\0", start, offset + command_size)
        return data[start:end].decode("utf-8")

    for _ in range(ncmds):
        if pos + 8 > end:
            raise ValueError("Truncated Mach-O load command")
        cmd, size = struct.unpack_from("<II", data, pos)
        if size < 8 or size % 8 or pos + size > end:
            raise ValueError("Invalid Mach-O load command size")
        if cmd == 0x19:
            if size < 72:
                raise ValueError("Truncated Mach-O segment")
            _, vm_size, file_off, file_size, _, initial, nsects, _ = struct.unpack_from("<QQQQIIII", data, pos + 24)
            if size != 72 + nsects * 80 or file_off + file_size > len(data) or file_size > vm_size or initial & 6 == 6:
                raise ValueError("Invalid or writable executable Mach-O segment")
            if initial & 1 and not initial & 2:
                readonly.append((file_off, file_off + file_size))
            if initial & 4 and file_size:
                executable.append((file_off, file_off + file_size))
        elif cmd == 0x80000028:
            if size != 24:
                raise ValueError("Invalid Mach-O entry command")
            entry = struct.unpack_from("<Q", data, pos + 8)[0]
        elif cmd == 0xD:
            command_string(pos, size, 24)
            dylib = True
        elif cmd == 0x32:
            if size < 24 or minimum is not None:
                raise ValueError("Invalid or duplicate Mach-O build version")
            platform, minos, sdk, tools = struct.unpack_from("<IIII", data, pos + 8)
            if platform != 1 or size != 24 + tools * 8 or not 0 < minos <= sdk:
                raise ValueError("Invalid macOS deployment metadata")
            minimum = minos
        elif cmd == 0x24:
            if size != 16 or minimum is not None:
                raise ValueError("Invalid or duplicate Mach-O minimum version")
            minimum, sdk = struct.unpack_from("<II", data, pos + 8)
            if not 0 < minimum <= sdk:
                raise ValueError("Invalid macOS deployment metadata")
        elif cmd in (0xC, 0x80000018, 0x8000001F, 0x20, 0x80000023, 0x8000001C):
            if cmd == 0x8000001C:
                raise ValueError("Unexpected Mach-O runtime search path")
            path = command_string(pos, size, 24)
            if not (
                path.startswith(("/usr/lib/", "/System/Library/Frameworks/"))
                and all(part not in ("", ".", "..") for part in path.split("/")[1:])
            ):
                raise ValueError(f"Non-system Mach-O dylib dependency: {path}")
            imports.append(path)
        elif cmd == 0xE:
            if command_string(pos, size, 12) != "/usr/lib/dyld":
                raise ValueError("Unexpected Mach-O dynamic linker")
            loader = True
        pos += size
    if pos != end or not executable or (library and not dylib) or (not library and (entry is None or not executable_region(executable, entry) or not loader)):
        raise ValueError("Mach-O binary lacks executable code or required entry/dylib command")
    if minimum is None or not imports:
        raise ValueError("Mach-O lacks macOS deployment version or system dylib imports")
    check_identity(data, identity, readonly)
    return minimum, imports


def check_binary(data, magic, machine, library, identity=None):
    if not data.startswith(magic) or len(data) < 4096:
        raise ValueError("Missing native header")
    if magic == b"MZ":
        off = check_pe(data, library, identity)
    elif magic.startswith(b"\x7f"):
        off = 18
        check_elf(data, library, identity)
    else:
        off = 4
        minimum, _ = check_macho(data, library, identity)
        if minimum != MACOS_DEPLOYMENT:
            raise ValueError(f"Mach-O deployment target is {minimum >> 16}.{(minimum >> 8) & 255}.{minimum & 255}; expected 11.0.0")
    if data[off:off + len(machine)] != machine:
        raise ValueError("Wrong architecture")

def verify(path, expected_build=None):
    if expected_build is None:
        expected_build = os.environ.get("NEON_BUILD_VERSION")
    manager, plugin, magic, machine = TARGETS[path.name]
    required = set(DATA + [manager, plugin])

    def inspect(name, size, mode, stream):
        name = name.removeprefix("./")
        if name not in required or not 0 < size <= 128 * 1024 * 1024:
            raise ValueError(f"Unexpected, duplicate or oversized member: {name}")
        required.remove(name)
        expected_mode = 0o644 if name in DATA or path.suffix == ".zip" else 0o755
        if stat.S_IMODE(mode) != expected_mode:
            raise ValueError(f"Unexpected member permissions: {name}")
        if name in DATA:
            if stream.read() != (ROOT / name).read_bytes():
                raise ValueError(f"Source mismatch: {name}")
        else:
            data = stream.read(size + 1)
            if len(data) != size:
                raise ValueError(f"Truncated binary: {name}")
            check_binary(data, magic, machine, name == plugin, expected_build if name == manager else None)

    dirs = set()
    if path.suffix == ".zip":
        with zipfile.ZipFile(path) as archive:
            for item in archive.infolist():
                mode = item.external_attr >> 16
                if item.is_dir() and item.filename in ("ui/", "ui/neon_ui/"):
                    if item.filename in dirs or item.file_size or stat.S_IFMT(mode) != stat.S_IFDIR or stat.S_IMODE(mode) != 0o755:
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
                    if name in dirs or item.size or stat.S_IMODE(item.mode) != 0o755:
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
        check_binary((binaries / name).read_bytes(), b"\x7fELF\x02\x01", b">\x00", name != "neon")
        info = subprocess.check_output(["readelf", "--version-info", str(binaries / name)], text=True)
        version = glibc_requirement(info)
        print(f"{name}: glibc {'.'.join(map(str, version))}")


def verify_macos_symbols(output):
    exports = {}
    for line in output.splitlines():
        match = re.fullmatch(r"([0-9a-fA-F]+) \(([^,]+),([^,]+)\) external (\S+)", line.strip())
        if not match:
            continue
        address, segment, section, name = match.groups()
        if name not in MACOS_PLUGIN_EXPORTS:
            continue
        if name in exports:
            raise ValueError(f"Duplicate macOS plugin export {name}")
        address = int(address, 16)
        if name == "_mpv_open_cplugin":
            valid = address != 0 and segment == "__TEXT" and section == "__text"
        else:
            valid = address != 0 and address % 8 == 0 and segment in ("__DATA", "__DATA_DIRTY")
        if not valid:
            raise ValueError(f"Invalid macOS plugin export {name}")
        exports[name] = address
    missing = MACOS_PLUGIN_EXPORTS - exports.keys()
    if missing:
        raise ValueError(f"Missing macOS plugin exports: {sorted(missing)}")


def verify_macos_abi(binaries):
    for name in ("neon", "libneon.dylib"):
        data = (binaries / name).read_bytes()
        machine = data[4:8]
        if machine not in (b"\x07\x00\x00\x01", b"\x0c\x00\x00\x01"):
            raise ValueError("Unexpected macOS architecture")
        check_binary(data, b"\xcf\xfa\xed\xfe", machine, name != "neon")
        print(f"{name}: macOS 11.0 deployment, system-only imports")
    symbols = subprocess.check_output(["nm", "-gmU", str(binaries / "libneon.dylib")], text=True)
    verify_macos_symbols(symbols)
    print("Verified macOS cplugin entry and writable pointer exports")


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


def plan_tag(version, tags, releases, channel, requested, head, tag_commits=None):
    tag_commits = tag_commits or {}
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
                if any(
                    name.startswith(base + "-beta.")
                    and TAG.fullmatch(name)
                    and release.get("draft") is False
                    and tag_commits.get(name, release.get("target_commitish")) == head
                    for name, release in known.items()
                ):
                    raise ValueError("This commit already has a published beta. Specify a new exact beta tag only for an intentional rebuild.")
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
                    struct.pack_into("<I", binary, 60, 128)
                    binary[128:132] = b"PE\0\0"
                    offset = 132
                    struct.pack_into("<H", binary, offset + 2, 1)
                    struct.pack_into("<HH", binary, offset + 16, 240, 0x2002 if library else 0x0002)
                    opt = offset + 20
                    struct.pack_into("<H", binary, opt, 0x20B)
                    struct.pack_into("<I", binary, opt + 16, 0x1000)
                    sec = opt + 240
                    struct.pack_into("<IIII", binary, sec + 8, 512, 0x1000, 512, 1024)
                    struct.pack_into("<I", binary, sec + 36, 0x60000020)
                    binary[1024] = 0xC3
                elif magic.startswith(b"\x7f"):
                    offset = 18
                    binary[6] = 1
                    struct.pack_into("<HHIQQQIHHHHHH", binary, 16, 3 if library else 2,
                                     0, 1, 0x400200, 64, 2048 if library else 0, 0, 64, 56,
                                     3 if library else 1, 64 if library else 0, 5 if library else 0, 0)
                    struct.pack_into("<IIQQQQQQ", binary, 64, 1, 5, 0, 0x400000,
                                     0x400000, 1024 if library else 4096,
                                     1024 if library else 4096, 4096)
                    if library:
                        struct.pack_into("<IIQQQQQQ", binary, 120, 1, 6, 1024, 0x401000,
                                         0x401000, 512, 1024, 1024)
                        struct.pack_into("<IIQQQQQQ", binary, 176, 2, 6, 1024, 0x401000,
                                         0x401000, 80, 80, 8)
                        strings = bytearray(b"\0")
                        for index, export in enumerate(sorted(LINUX_PLUGIN_EXPORTS), 1):
                            name_offset = len(strings)
                            strings.extend(export.encode("ascii") + b"\0")
                            function = export == "mpv_open_cplugin"
                            struct.pack_into("<IBBHQQ", binary, 600 + index * 24,
                                             name_offset, 0x12 if function else 0x11, 0,
                                             3 if function else 4,
                                             0x400200 if function else 0x401200 + 8 * index,
                                             1 if function else 8)
                        binary[768:768 + len(strings)] = strings
                        for index, (tag, value) in enumerate(((6, 0x400258), (5, 0x400300), (10, len(strings)), (11, 24), (0, 0))):
                            struct.pack_into("<qQ", binary, 1024 + index * 16, tag, value)
                        for index, section in enumerate((
                            (0, 0, 0, 0, 0, 0, 0, 0, 0, 0),
                            (0, 11, 2, 0x400258, 600, 120, 2, 1, 8, 24),
                            (0, 3, 2, 0x400300, 768, len(strings), 0, 0, 1, 0),
                            (0, 1, 6, 0x400200, 512, 1, 0, 0, 1, 0),
                            (0, 8, 3, 0x401200, 1536, 64, 0, 0, 8, 0),
                        )):
                            struct.pack_into("<IIQQQQIIQQ", binary, 2048 + 64 * index, *section)
                    binary[512] = 0xC3
                else:
                    offset = 4

                    def path_command(cmd, name, header_size=24):
                        name = name.encode() + b"\0"
                        size = (header_size + len(name) + 7) // 8 * 8
                        result = bytearray(size)
                        struct.pack_into("<III", result, 0, cmd, size, header_size)
                        result[header_size:header_size + len(name)] = name
                        return result

                    commands = [
                        struct.pack("<II16sQQQQIIII", 0x19, 72, b"__TEXT", 0x100000000,
                                    4096, 0, 4096, 5, 5, 0, 0),
                        struct.pack("<IIIIII", 0x32, 24, 1, MACOS_DEPLOYMENT, 26 << 16, 0),
                        path_command(0xC, "/usr/lib/libSystem.B.dylib"),
                    ]
                    if library:
                        commands.append(path_command(0xD, "@rpath/libneon.dylib"))
                    else:
                        commands.extend([
                            struct.pack("<IIQQ", 0x80000028, 24, 1024, 0),
                            path_command(0xE, "/usr/lib/dyld", 12),
                        ])
                    commands_data = b"".join(commands)
                    struct.pack_into("<III", binary, 12, 6 if library else 2, len(commands), len(commands_data))
                    binary[32:32 + len(commands_data)] = commands_data
                    binary[1024] = 0xC3
                binary[offset:offset+len(machine)] = machine
                return binary, offset

            executable, offset = fixture_binary(False)
            library, _ = fixture_binary(True)
            if magic.startswith(b"\x7f"):
                for wrong in ("missing", "undefined", "duplicate", "wrong-kind", "wrong-segment", "unlinked-table"):
                    bad = bytearray(library)
                    first = 600 + 24
                    if wrong == "missing":
                        start = bad.index(b"mpv_open_cplugin\0")
                        bad[start] ^= 1
                    elif wrong == "undefined":
                        struct.pack_into("<H", bad, first + 6, 0)
                    elif wrong == "duplicate":
                        bad[first + 24:first + 48] = bad[first:first + 24]
                    elif wrong == "wrong-kind":
                        bad[first + 4] = 0x11
                    elif wrong == "wrong-segment":
                        struct.pack_into("<Q", bad, first + 8, 0x401200)
                    else:
                        struct.pack_into("<Q", bad, 1024 + 8, 0x400260)
                    try:
                        check_binary(bad, magic, machine, True)
                    except ValueError:
                        pass
                    else:
                        raise AssertionError(f"Accepted invalid ELF export {wrong}")
            if magic == b"\xcf\xfa\xed\xfe":
                for wrong in ("deployment", "non-system import"):
                    bad = bytearray(library)
                    if wrong == "deployment":
                        struct.pack_into("<I", bad, 32 + 72 + 12, 15 << 16)
                    else:
                        start = bad.index(b"/usr/lib/libSystem.B.dylib")
                        bad[start:start + len(b"/usr/lib/libSystem.B.dylib")] = b"/opt/local/libSystem.dylib" + b"\0"
                    try:
                        check_binary(bad, magic, machine, True)
                    except ValueError:
                        pass
                    else:
                        raise AssertionError(f"Accepted wrong Mach-O {wrong}")
            entries = {k: (ROOT / k).read_bytes() for k in DATA}
            entries.update({manager: executable, plugin: library})
            for failure in ("", "machine", "type", "missing", "content", "path", "special", "mode-data", "mode-binary", "header-only", "truncated"):
                files = dict(entries)
                if failure == "machine":
                    files[plugin] = bytearray(library)
                    files[plugin][offset] ^= 1
                if failure == "type":
                    files[plugin] = executable
                if failure == "header-only":
                    header = bytearray(4096)
                    header[:len(magic)] = magic
                    header[offset:offset + len(machine)] = machine
                    if magic == b"MZ":
                        struct.pack_into("<I", header, 60, 128)
                        header[128:132] = b"PE\0\0"
                        struct.pack_into("<H", header, offset + 18, 0x2002)
                        struct.pack_into("<H", header, offset + 20, 0x20B)
                    elif magic.startswith(b"\x7f"):
                        struct.pack_into("<H", header, 16, 3)
                    else:
                        struct.pack_into("<I", header, 12, 6)
                    files[plugin] = header
                if failure == "truncated":
                    files[plugin] = library[:2048]
                if failure == "missing":
                    del files["ui/neon_ui/neon_i18n.lua"]
                if failure == "content":
                    files["manifest.json"] = b"{}"
                if failure == "path":
                    files["../outside"] = b"unexpected"
                if name.endswith(".zip"):
                    with zipfile.ZipFile(path, "w") as archive:
                        for key, value in files.items():
                            info = zipfile.ZipInfo(key)
                            info.create_system = 3
                            mode = 0o777 if failure == "mode-data" and key == "manifest.json" else 0o644
                            if failure == "mode-binary" and key == manager:
                                mode = 0o755
                            kind = stat.S_IFIFO if failure == "special" and key == plugin else stat.S_IFREG
                            info.external_attr = (kind | mode) << 16
                            archive.writestr(info, value)
                else:
                    with tarfile.open(path, "w:gz") as archive:
                        for key, value in files.items():
                            item = tarfile.TarInfo("./" + key)
                            item.size = len(value)
                            item.mode = 0o755 if key in (manager, plugin) else 0o644
                            if failure == "mode-data" and key == "manifest.json":
                                item.mode = 0o777
                            if failure == "mode-binary" and key == manager:
                                item.mode = 0o644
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
            try:
                verify(path, "v0.1.0-beta.11 (" + "a" * 40 + ")")
            except ValueError:
                pass
            else:
                raise AssertionError("Accepted package without expected build identity")
            identity = "v0.1.0-beta.11 (" + "a" * 40 + ")"
            encoded = identity.encode("ascii")
            for bad in (executable + encoded, executable + encoded * 2):
                (binaries / manager).write_bytes(bad)
                package(path, binaries)
                try:
                    verify(path, identity)
                except ValueError:
                    pass
                else:
                    raise AssertionError("Accepted appended or duplicate manager identity")
            identified = bytearray(executable)
            identified[1200:1200 + len(encoded)] = encoded
            (binaries / manager).write_bytes(identified)
            package(path, binaries)
            verify(path, identity)
            duplicate = identified + encoded
            try:
                check_binary(duplicate, magic, machine, False, identity)
            except ValueError:
                pass
            else:
                raise AssertionError("Accepted duplicate mapped manager identity")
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
    same_commit = [{"tag_name": "v0.1.0-beta.10", "draft": False, "target_commitish": "main"}]
    commits = {"v0.1.0-beta.10": head}
    try:
        plan_tag("0.1.0", list(commits), same_commit, "beta", "", head, commits)
    except ValueError:
        pass
    else:
        raise AssertionError("Automatically planned a duplicate beta for the same commit")
    assert plan_tag("0.1.0", list(commits), same_commit, "beta", "v0.1.0-beta.11", head, commits) == "v0.1.0-beta.11"
    assert plan_tag("0.1.0", list(commits), same_commit, "stable", "", head, commits) == "v0.1.0"
    symbols = "0000000000001000 (__TEXT,__text) external _mpv_open_cplugin\n" + "\n".join(
        f"{0x2000 + 8 * i:016x} (__DATA,__common) external {name}"
        for i, name in enumerate(sorted(MACOS_PLUGIN_EXPORTS - {"_mpv_open_cplugin"}))
    )
    verify_macos_symbols(symbols)
    for wrong in (symbols.replace("0000000000001000", "0000000000000000"),
                  symbols.replace("(__DATA,__common)", "(__TEXT,__text)"),
                  symbols.replace("_pfn_mpv_hook_add", "_missing_hook")):
        try:
            verify_macos_symbols(wrong)
        except ValueError:
            pass
        else:
            raise AssertionError("Accepted invalid macOS export")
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
        releases = json.load(sys.stdin)
        tag_commits = {
            release["tag_name"]: subprocess.check_output(
                ["git", "rev-parse", f"refs/tags/{release['tag_name']}^{{commit}}"], text=True
            ).strip()
            for release in releases
            if release.get("tag_name") in tags and TAG.fullmatch(release["tag_name"])
        }
        print(plan_tag(version, tags, releases, sys.argv[2], sys.argv[3], head, tag_commits))
    elif len(sys.argv) == 3 and sys.argv[1] == "--linux-abi":
        verify_linux_abi(Path(sys.argv[2]))
    elif len(sys.argv) == 3 and sys.argv[1] == "--macos-abi":
        verify_macos_abi(Path(sys.argv[2]))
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
