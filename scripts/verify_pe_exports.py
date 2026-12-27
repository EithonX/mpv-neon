#!/usr/bin/env python3
"""Verify the Windows cplugin exports and self-contained runtime imports."""

from __future__ import annotations

import struct
import sys
from pathlib import Path

REQUIRED_EXPORTS = (
    "mpv_open_cplugin",
    "pfn_mpv_hook_add",
    "pfn_mpv_hook_continue",
    "pfn_mpv_stream_cb_add_ro",
    "pfn_mpv_client_api_version",
    "pfn_mpv_client_name",
    "pfn_mpv_wait_event",
    "pfn_mpv_wakeup",
    "pfn_mpv_request_event",
    "pfn_mpv_request_log_messages",
    "pfn_mpv_command",
    "pfn_mpv_command_string",
    "pfn_mpv_command_node",
    "pfn_mpv_set_property",
    "pfn_mpv_set_property_string",
    "pfn_mpv_get_property",
    "pfn_mpv_get_property_string",
    "pfn_mpv_observe_property",
    "pfn_mpv_unobserve_property",
    "pfn_mpv_free",
    "pfn_mpv_free_node_contents",
    "pfn_mpv_error_string",
)


def parse_pe_exports(dll_path: Path) -> set[str]:
    data = dll_path.read_bytes()
    if data[:2] != b"MZ" or len(data) < 64:
        raise ValueError("Invalid DOS header")
    pe_off = struct.unpack_from("<I", data, 0x3C)[0]
    if not 64 <= pe_off <= len(data) - 24 or data[pe_off:pe_off + 4] != b"PE\0\0":
        raise ValueError("Invalid PE header")
    num_sec = struct.unpack_from("<H", data, pe_off + 6)[0]
    opt_sz = struct.unpack_from("<H", data, pe_off + 20)[0]
    opt_off = pe_off + 24
    magic = struct.unpack_from("<H", data, opt_off)[0]
    if magic != 0x20B or opt_sz < 120 or not 1 <= num_sec <= 96:
        raise ValueError("Invalid PE64 optional header")
    exp_dir_off = opt_off + 112
    exp_rva, exp_sz = struct.unpack_from("<II", data, exp_dir_off)
    if struct.unpack_from("<I", data, exp_dir_off - 4)[0] < 1 or not exp_rva or exp_sz < 40:
        raise ValueError("No PE export directory")
    sec_off = opt_off + opt_sz
    if sec_off + num_sec * 40 > len(data):
        raise ValueError("Truncated PE section table")
    sections = []
    for i in range(num_sec):
        o = sec_off + i * 40
        vsize, vaddr, rsize, rptr = struct.unpack_from("<IIII", data, o + 8)
        flags = struct.unpack_from("<I", data, o + 36)[0]
        if rsize and rptr + rsize > len(data):
            raise ValueError("PE section exceeds binary")
        sections.append((vaddr, max(vsize, rsize), rsize, rptr, flags))

    def locate(rva: int, size: int) -> tuple[int, int]:
        for va, _, raw_size, raw, _ in sections:
            if va <= rva and rva + size <= va + raw_size:
                return raw + rva - va, raw + raw_size
        raise ValueError(f"Unmapped or unbacked RVA {rva:#x}")

    ed, _ = locate(exp_rva, exp_sz)
    num_functions, num_names, functions, names_rva, ordinals = struct.unpack_from("<IIIII", data, ed + 20)
    if not 1 <= num_names <= num_functions <= 100_000:
        raise ValueError("Invalid PE export counts")
    addresses, _ = locate(functions, num_functions * 4)
    indices, _ = locate(ordinals, num_names * 2)
    names_off, _ = locate(names_rva, num_names * 4)
    exports: set[str] = set()
    for i in range(num_names):
        nrva = struct.unpack_from("<I", data, names_off + i * 4)[0]
        noff, end = locate(nrva, 1)
        stop = data.index(b"\0", noff, end)
        name = data[noff:stop].decode("ascii")
        if name in exports:
            raise ValueError(f"Duplicate export {name}")
        index = struct.unpack_from("<H", data, indices + 2 * i)[0]
        if index >= num_functions:
            raise ValueError(f"Invalid export ordinal for {name}")
        address = struct.unpack_from("<I", data, addresses + 4 * index)[0]
        if name == "mpv_open_cplugin" or name.startswith("pfn_mpv_"):
            if not address or exp_rva <= address < exp_rva + exp_sz:
                raise ValueError(f"Missing or forwarded export {name}")
            if name == "mpv_open_cplugin":
                if not any(va <= address < va + raw_size and flags & 0x20000000 and not flags & 0x80000000
                           for va, _, raw_size, _, flags in sections):
                    raise ValueError(f"{name} is not file-backed executable code")
            elif address % 8 or not any(va <= address and address + 8 <= va + span and flags & 0x80000000 and not flags & 0x20000000
                                       for va, span, _, _, flags in sections):
                raise ValueError(f"{name} is not aligned writable non-executable storage")
        exports.add(name)
    return exports


def imported_dlls(path: Path) -> set[str]:
    data = path.read_bytes()
    if data[:2] != b"MZ":
        raise ValueError("Invalid DOS header")
    pe_off = struct.unpack_from("<I", data, 0x3C)[0]
    if data[pe_off : pe_off + 4] != b"PE\0\0":
        raise ValueError("Invalid PE header")
    num_sec = struct.unpack_from("<H", data, pe_off + 6)[0]
    opt_sz = struct.unpack_from("<H", data, pe_off + 20)[0]
    opt_off = pe_off + 24
    magic = struct.unpack_from("<H", data, opt_off)[0]
    if magic not in (0x10B, 0x20B):
        raise ValueError("Invalid PE optional header")
    directory_off = opt_off + (112 if magic == 0x20B else 96)
    directory_count = struct.unpack_from("<I", data, directory_off - 4)[0]
    sections = []
    for i in range(num_sec):
        o = opt_off + opt_sz + i * 40
        _, vaddr, rsize, rptr = struct.unpack_from("<IIII", data, o + 8)
        if rptr + rsize > len(data):
            raise ValueError("Truncated PE section")
        sections.append((vaddr, rsize, rptr))

    def locate(rva: int, size: int) -> tuple[int, int]:
        for va, sz, rp in sections:
            if va <= rva and rva + size <= va + sz:
                return (rp + rva - va, rp + sz)
        raise ValueError(f"Unmapped import RVA {rva:#x}")

    names = set()
    # IMAGE_DIRECTORY_ENTRY_IMPORT and IMAGE_DIRECTORY_ENTRY_DELAY_IMPORT.
    for index, descriptor_size, name_offset in [(1, 20, 12), (13, 32, 4)]:
        if index >= directory_count:
            continue
        entry = directory_off + index * 8
        if entry + 8 > opt_off + opt_sz:
            raise ValueError("Truncated PE data directory")
        rva, size = struct.unpack_from("<II", data, entry)
        if not rva and not size:
            continue
        off, _ = locate(rva, size)
        for position in range(off, off + size - descriptor_size + 1, descriptor_size):
            record = data[position : position + descriptor_size]
            if not any(record):
                break
            if index == 13 and struct.unpack_from("<I", record)[0] != 1:
                raise ValueError("Unsupported delay-import address format")
            name_rva = struct.unpack_from("<I", record, name_offset)[0]
            start, end = locate(name_rva, 1)
            stop = data.index(b"\0", start, end)
            names.add(data[start:stop].decode("ascii").lower())
        else:
            raise ValueError("Unterminated PE import table")
    return names


def redistributable_imports(path: Path) -> set[str]:
    return {
        name
        for name in imported_dlls(path)
        if name.startswith(("vcruntime", "msvcp", "concrt", "vcomp", "msvcr"))
        and name != "msvcrt.dll"
    }


def main() -> int:
    if len(sys.argv) != 3:
        print("usage: verify_pe_exports.py <path-to-neon.dll> <path-to-neon.exe>", file=sys.stderr)
        return 2

    dll_path = Path(sys.argv[1])
    for binary in (dll_path, Path(sys.argv[2])):
        imports = redistributable_imports(binary)
        if imports:
            print(f"error: {binary} imports unbundled Visual C++ runtime: {', '.join(sorted(imports))}", file=sys.stderr)
            return 1
    exports = parse_pe_exports(dll_path)
    missing = [name for name in REQUIRED_EXPORTS if name not in exports]
    if missing:
        print(f"error: missing DLL exports in {dll_path}: {', '.join(missing)}", file=sys.stderr)
        return 1

    print(
        f"Verified {len(exports)} DLL exports in {dll_path.name} "
        f"(all {len(REQUIRED_EXPORTS)} required cplugin symbols present)."
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
