"""Verify Windows and MSIX icons have expected sizes, padding, and clean corners (#311)."""
from pathlib import Path
import struct
import unittest
import zlib

ROOT = Path(__file__).resolve().parent.parent
ICONS = ROOT / "src-tauri" / "icons"


def decode_rgba_png(data: bytes) -> tuple[int, int, list[tuple[int, int, int, int]]]:
    if data[:8] != b"\x89PNG\r\n\x1a\n":
        raise AssertionError("Invalid PNG signature")
    pos = 8
    width = height = 0
    idat = bytearray()
    while pos < len(data):
        length, kind = struct.unpack_from(">I4s", data, pos)
        pos += 8
        chunk = data[pos : pos + length]
        pos += length + 4  # skip CRC
        if kind == b"IHDR":
            width, height, bit_depth, color_type, comp, filt, interlace = struct.unpack(">IIBBBBB", chunk)
            if (bit_depth, color_type, comp, filt, interlace) != (8, 6, 0, 0, 0):
                raise AssertionError(f"Expected 8-bit non-interlaced RGBA PNG, got {(bit_depth, color_type, interlace)}")
        elif kind == b"IDAT":
            idat.extend(chunk)
        elif kind == b"IEND":
            break

    raw = zlib.decompress(bytes(idat))
    stride = width * 4
    pixels: list[tuple[int, int, int, int]] = []
    prev = bytes(stride)
    offset = 0
    for _ in range(height):
        ftype = raw[offset]
        offset += 1
        row = bytearray(raw[offset : offset + stride])
        offset += stride
        if ftype == 1:  # Sub
            for i in range(4, stride):
                row[i] = (row[i] + row[i - 4]) & 0xFF
        elif ftype == 2:  # Up
            for i in range(stride):
                row[i] = (row[i] + prev[i]) & 0xFF
        elif ftype == 3:  # Average
            for i in range(stride):
                left = row[i - 4] if i >= 4 else 0
                row[i] = (row[i] + ((left + prev[i]) >> 1)) & 0xFF
        elif ftype == 4:  # Paeth
            for i in range(stride):
                a = row[i - 4] if i >= 4 else 0
                b = prev[i]
                c = prev[i - 4] if i >= 4 else 0
                p = a + b - c
                pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
                pr = a if pa <= pb and pa <= pc else (b if pb <= pc else c)
                row[i] = (row[i] + pr) & 0xFF
        elif ftype != 0:
            raise AssertionError(f"Unsupported PNG filter {ftype}")
        prev = bytes(row)
        for i in range(0, stride, 4):
            pixels.append((row[i], row[i + 1], row[i + 2], row[i + 3]))
    return width, height, pixels


def assert_clean_rgba(testcase: unittest.TestCase, label: str, width: int, height: int, pixels: list[tuple[int, int, int, int]]) -> None:
    # Corners and outer 1px border must be transparent (padded mark).
    for x, y in ((0, 0), (width - 1, 0), (0, height - 1), (width - 1, height - 1)):
        r, g, b, a = pixels[y * width + x]
        testcase.assertEqual(a, 0, f"{label} corner ({x},{y}) is not transparent: {(r, g, b, a)}")

    border_opaque = [
        (x, y, pixels[y * width + x])
        for y in range(height)
        for x in range(width)
        if (x in (0, width - 1) or y in (0, height - 1)) and pixels[y * width + x][3] != 0
    ]
    testcase.assertFalse(border_opaque, f"{label} touches outer edge: {border_opaque[:5]}")

    for idx, (r, g, b, a) in enumerate(pixels):
        if a == 0:
            testcase.assertEqual((r, g, b), (0, 0, 0), f"{label} has dirty RGB at alpha=0 (px {idx})")
        elif a < 96:
            testcase.assertLessEqual(
                max(r, g, b),
                60,
                f"{label} has bright low-alpha fringe pixel {(r, g, b, a)} at px {idx}",
            )


class WindowsIconsTest(unittest.TestCase):
    def test_icon_ico_has_expected_sizes_and_clean_edges(self) -> None:
        data = (ICONS / "icon.ico").read_bytes()
        reserved, kind, count = struct.unpack_from("<HHH", data, 0)
        self.assertEqual((reserved, kind, count), (0, 1, 6))

        found_sizes = set()
        for i in range(count):
            w, h, _colors, _res, planes, bpp, size, offset = struct.unpack_from("<BBBBHHII", data, 6 + i * 16)
            dim = 256 if w == 0 else w
            self.assertEqual(w, h)
            self.assertEqual((planes, bpp), (1, 32))
            found_sizes.add(dim)
            pw, ph, pixels = decode_rgba_png(data[offset : offset + size])
            self.assertEqual((pw, ph), (dim, dim))
            assert_clean_rgba(self, f"icon.ico[{dim}]", pw, ph, pixels)

        self.assertEqual(found_sizes, {16, 24, 32, 48, 64, 256})

    def test_msix_and_store_pngs_match_expected_dimensions_and_edges(self) -> None:
        expected = {
            ICONS / "Square30x30Logo.png": 30,
            ICONS / "Square44x44Logo.png": 44,
            ICONS / "Square71x71Logo.png": 71,
            ICONS / "Square89x89Logo.png": 89,
            ICONS / "Square107x107Logo.png": 107,
            ICONS / "Square142x142Logo.png": 142,
            ICONS / "Square150x150Logo.png": 150,
            ICONS / "Square284x284Logo.png": 284,
            ICONS / "Square310x310Logo.png": 310,
            ICONS / "StoreLogo.png": 50,
        }
        msix_dir = ICONS / "msix"
        for target in (16, 24, 32, 48, 256):
            expected[msix_dir / f"Square44x44Logo.targetsize-{target}.png"] = target
            expected[msix_dir / f"Square44x44Logo.targetsize-{target}_altform-unplated.png"] = target
            expected[msix_dir / f"Square44x44Logo.targetsize-{target}_altform-lightunplated.png"] = target
        scale_sets = {
            "Square44x44Logo": ((100, 44), (125, 55), (150, 66), (200, 88)),
            "Square150x150Logo": ((100, 150), (125, 188), (150, 225), (200, 300)),
            "StoreLogo": ((100, 50), (125, 63), (150, 75), (200, 100)),
        }
        for stem, scales in scale_sets.items():
            for scale, px in scales:
                expected[msix_dir / f"{stem}.scale-{scale}.png"] = px

        for path, dim in expected.items():
            self.assertTrue(path.is_file(), f"Missing icon asset {path}")
            pw, ph, pixels = decode_rgba_png(path.read_bytes())
            self.assertEqual((pw, ph), (dim, dim), str(path))
            assert_clean_rgba(self, path.name, pw, ph, pixels)


if __name__ == "__main__":
    unittest.main()
