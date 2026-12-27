import struct
import tempfile
import unittest
from pathlib import Path

from verify_pe_exports import parse_pe_exports


def image():
    data = bytearray(0x800)
    data[:2] = b"MZ"
    struct.pack_into("<I", data, 0x3C, 0x80)
    data[0x80:0x84] = b"PE\0\0"
    struct.pack_into("<H", data, 0x86, 3)
    struct.pack_into("<H", data, 0x94, 240)
    opt = 0x98
    struct.pack_into("<H", data, opt, 0x20B)
    struct.pack_into("<I", data, opt + 108, 16)
    struct.pack_into("<II", data, opt + 112, 0x2000, 0x100)
    table = opt + 240
    for index, (rva, raw, flags) in enumerate([
        (0x1000, 0x400, 0x60000020),
        (0x2000, 0x500, 0x40000040),
        (0x3000, 0x600, 0xC0000040),
    ]):
        struct.pack_into("<IIII", data, table + index * 40 + 8, 0x100, rva, 0x100, raw)
        struct.pack_into("<I", data, table + index * 40 + 36, flags)
    struct.pack_into("<IIIII", data, 0x500 + 20, 2, 2, 0x2030, 0x2038, 0x2040)
    struct.pack_into("<II", data, 0x530, 0x1000, 0x3000)
    struct.pack_into("<II", data, 0x538, 0x2050, 0x2070)
    struct.pack_into("<HH", data, 0x540, 0, 1)
    data[0x550:0x550 + len(b"mpv_open_cplugin")] = b"mpv_open_cplugin"
    data[0x570:0x570 + len(b"pfn_mpv_hook_add")] = b"pfn_mpv_hook_add"
    data[0x400] = 0xC3
    return data


class ExportChecks(unittest.TestCase):
    def test_valid_code_and_pointer_storage(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "neon.dll"
            path.write_bytes(image())
            self.assertEqual(parse_pe_exports(path), {"mpv_open_cplugin", "pfn_mpv_hook_add"})

    def test_reject_zero_forwarded_and_non_executable_exports(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "neon.dll"
            for address in (0, 0x2050, 0x3000, 0x1100):
                with self.subTest(address=address):
                    data = image()
                    struct.pack_into("<I", data, 0x530, address)
                    path.write_bytes(data)
                    with self.assertRaises(ValueError):
                        parse_pe_exports(path)

    def test_reject_writable_executable_pointer_and_invalid_ordinal(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "neon.dll"
            data = image()
            struct.pack_into("<I", data, 0x98 + 240 + 2 * 40 + 36, 0xE0000040)
            path.write_bytes(data)
            with self.assertRaises(ValueError):
                parse_pe_exports(path)
            data = image()
            struct.pack_into("<H", data, 0x542, 2)
            path.write_bytes(data)
            with self.assertRaises(ValueError):
                parse_pe_exports(path)


if __name__ == "__main__":
    unittest.main()
