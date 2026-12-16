#!/usr/bin/env python3
"""Verifies that neon.dll exports mpv_open_cplugin and all 11 pfn_mpv_* symbols."""

from __future__ import annotations

import struct
import sys
from pathlib import Path

REQUIRED_EXPORTS = (
    "mpv_open_cplugin",
    "pfn_mpv_wait_event",
    "pfn_mpv_wakeup",
    "pfn_mpv_command",
    "pfn_mpv_command_string",
    "pfn_mpv_command_node",
    "pfn_mpv_set_property_string",
    "pfn_mpv_get_property_string",
    "pfn_mpv_get_property",
    "pfn_mpv_observe_property",
    "pfn_mpv_free",
    "pfn_mpv_free_node_contents",
)


def parse_pe_exports(dll_path: Path) -> set[str]:
    data = dll_path.read_bytes()
    pe_off = struct.unpack_from("<I", data, 0x3C)[0]
    if data[pe_off : pe_off + 4] != b"PE\0\0":
        raise ValueError("Invalid PE header")

    num_sec = struct.unpack_from("<H", data, pe_off + 6)[0]
    opt_sz = struct.unpack_from("<H", data, pe_off + 20)[0]
    opt_off = pe_off + 24
    magic = struct.unpack_from("<H", data, opt_off)[0]
    exp_dir_off = opt_off + (112 if magic == 0x20B else 96)
    exp_rva, _exp_sz = struct.unpack_from("<II", data, exp_dir_off)
    if exp_rva == 0:
        raise ValueError("No PE export directory")

    sec_off = opt_off + opt_sz
    sections: list[tuple[int, int, int]] = []
    for i in range(num_sec):
        o = sec_off + i * 40
        vsize, vaddr, rsize, rptr = struct.unpack_from("<IIII", data, o + 8)
        sections.append((vaddr, max(vsize, rsize), rptr))

    def rva_to_off(rva: int) -> int:
        for va, sz, rp in sections:
            if va <= rva < va + sz:
                return rp + (rva - va)
        raise ValueError(f"Unmapped RVA {rva:#x}")

    ed = rva_to_off(exp_rva)
    num_names = struct.unpack_from("<I", data, ed + 24)[0]
    names_rva = struct.unpack_from("<I", data, ed + 32)[0]
    names_off = rva_to_off(names_rva)

    exports: set[str] = set()
    for i in range(num_names):
        nrva = struct.unpack_from("<I", data, names_off + i * 4)[0]
        noff = rva_to_off(nrva)
        end = data.index(b"\0", noff)
        exports.add(data[noff:end].decode("ascii", "ignore"))
    return exports


def main() -> int:
    if len(sys.argv) != 2:
        print("usage: verify_pe_exports.py <path-to-neon.dll>", file=sys.stderr)
        return 2

    dll_path = Path(sys.argv[1])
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
