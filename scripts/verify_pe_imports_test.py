import struct
import tempfile
import unittest
from pathlib import Path

from verify_pe_exports import redistributable_imports


def image(dll: bytes, *, delayed: bool = False) -> bytes:
    data = bytearray(0x400)
    data[:2] = b"MZ"
    struct.pack_into("<I", data, 0x3C, 0x80)
    data[0x80:0x84] = b"PE\0\0"
    struct.pack_into("<H", data, 0x86, 1)
    struct.pack_into("<H", data, 0x94, 240)
    opt = 0x98
    struct.pack_into("<H", data, opt, 0x20B)
    struct.pack_into("<I", data, opt + 108, 16)
    struct.pack_into("<IIII", data, opt + 240 + 8, 0x200, 0x1000, 0x200, 0x200)
    index, size, name = (13, 32, 4) if delayed else (1, 20, 12)
    struct.pack_into("<II", data, opt + 112 + index * 8, 0x1000, size * 2)
    if delayed:
        struct.pack_into("<I", data, 0x200, 1)
    struct.pack_into("<I", data, 0x200 + name, 0x1080)
    data[0x280:0x280 + len(dll)] = dll
    return bytes(data)


class RuntimeImports(unittest.TestCase):
    def test_windows_system_libraries_are_allowed_but_vcruntime_is_not(self):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / "fixture.exe"
            for delayed in (False, True):
                path.write_bytes(image(b"KERNEL32.dll", delayed=delayed))
                self.assertEqual(redistributable_imports(path), set())
                path.write_bytes(image(b"VCRUNTIME140.dll", delayed=delayed))
                self.assertEqual(redistributable_imports(path), {"vcruntime140.dll"})

    def test_malformed_import_table_is_rejected(self):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / "fixture.exe"
            data = bytearray(image(b"VCRUNTIME140.dll"))
            struct.pack_into("<I", data, 0x20C, 0xF000)
            path.write_bytes(data)
            with self.assertRaises(ValueError):
                redistributable_imports(path)


if __name__ == "__main__":
    unittest.main()
