#!/usr/bin/env python3
"""Generate clean text-free Windows and MSIX icons from assets/socket_sweep_mark.png.

Keeps macOS (.icns) and Linux PNG icons untouched (#311).
"""
from __future__ import annotations

import io
from pathlib import Path
import struct

import numpy as np
from PIL import Image, ImageDraw

ROOT = Path(__file__).resolve().parent.parent
SOURCE_MARK = ROOT / "assets" / "socket_sweep_mark.png"
ICONS_DIR = ROOT / "src-tauri" / "icons"
MSIX_ICONS_DIR = ICONS_DIR / "msix"

UNPLATED_PAD_FRAC = 0.065
PLATED_PAD_FRAC = 0.10


def prepare_clean_mark(path: Path) -> Image.Image:
    """Trim the outer white-matted rim and apply a clean inset rounded mask."""
    src = Image.open(path).convert("RGBA")
    # Crop 4 px off each side and use a clean inset rounded-rect mask so no
    # light anti-aliased edge pixels from the original artwork survive.
    cropped = src.crop((4, 4, src.width - 4, src.height - 4))
    w, h = cropped.size
    scale = 4
    mask_hi = Image.new("L", (w * scale, h * scale), 0)
    draw = ImageDraw.Draw(mask_hi)
    radius = 84 * scale
    draw.rounded_rectangle([0, 0, w * scale - 1, h * scale - 1], radius=radius, fill=255)
    mask = mask_hi.resize((w, h), Image.Resampling.LANCZOS)

    arr = np.array(cropped, dtype=np.float64)
    mask_arr = np.array(mask, dtype=np.float64) / 255.0
    arr[:, :, 3] = np.minimum(arr[:, :, 3], mask_arr * 255.0)
    arr[arr[:, :, 3] < 2.0, :] = 0.0
    return Image.fromarray(np.clip(np.round(arr), 0, 255).astype(np.uint8), "RGBA")


def resize_premultiplied(src: Image.Image, target_size: int, pad_frac: float) -> Image.Image:
    """Downscale with premultiplied alpha onto a transparent square canvas."""
    pad = int(round(target_size * pad_frac))
    inner = max(1, target_size - 2 * pad)

    s_arr = np.array(src, dtype=np.float64)
    alpha = s_arr[:, :, 3:4] / 255.0
    premult = np.concatenate([s_arr[:, :, :3] * alpha, s_arr[:, :, 3:4]], axis=2)

    channels = []
    for ch in range(4):
        ch_img = Image.fromarray(premult[:, :, ch].astype(np.float32), mode="F")
        channels.append(np.array(ch_img.resize((inner, inner), Image.Resampling.LANCZOS), dtype=np.float64))

    r_arr = np.stack(channels, axis=2)
    r_alpha = np.clip(r_arr[:, :, 3:4], 0.0, 255.0)
    rgb = np.zeros_like(r_arr[:, :, :3])
    nz = r_alpha[:, :, 0] >= 4.0
    rgb[nz] = np.clip(r_arr[nz, :3] / (r_alpha[nz] / 255.0), 0.0, 255.0)
    rgb[~nz] = 0.0
    r_alpha[~nz] = 0.0

    inner_img = Image.fromarray(
        np.concatenate([rgb, r_alpha], axis=2).clip(0, 255).round().astype(np.uint8),
        "RGBA",
    )
    canvas = Image.new("RGBA", (target_size, target_size), (0, 0, 0, 0))
    canvas.paste(inner_img, (pad, pad))
    return canvas


def write_png_ico(mark: Image.Image, dest: Path, sizes: tuple[int, ...]) -> None:
    """Write a multi-size 32 bpp PNG-encoded ICO file matching Tauri's layout."""
    entries: list[tuple[int, bytes]] = []
    for sz in sizes:
        buf = io.BytesIO()
        resize_premultiplied(mark, sz, UNPLATED_PAD_FRAC).save(buf, format="PNG", optimize=True)
        entries.append((sz, buf.getvalue()))

    header = struct.pack("<HHH", 0, 1, len(entries))
    offset = 6 + 16 * len(entries)
    dir_bytes = bytearray()
    payload = bytearray()
    for sz, png_bytes in entries:
        dim = 0 if sz >= 256 else sz
        dir_bytes += struct.pack("<BBBBHHII", dim, dim, 0, 0, 1, 32, len(png_bytes), offset)
        payload += png_bytes
        offset += len(png_bytes)

    dest.write_bytes(header + bytes(dir_bytes) + bytes(payload))


def main() -> None:
    mark = prepare_clean_mark(SOURCE_MARK)

    # Regular Windows installer & executable icon (NSIS, MSI, EXE, and window icon).
    write_png_ico(mark, ICONS_DIR / "icon.ico", (32, 16, 24, 48, 64, 256))

    # Existing Windows Store / MSIX PNG slots in src-tauri/icons/.
    tile_sizes = {
        "Square30x30Logo.png": 30,
        "Square44x44Logo.png": 44,
        "Square71x71Logo.png": 71,
        "Square89x89Logo.png": 89,
        "Square107x107Logo.png": 107,
        "Square142x142Logo.png": 142,
        "Square150x150Logo.png": 150,
        "Square284x284Logo.png": 284,
        "Square310x310Logo.png": 310,
        "StoreLogo.png": 50,
    }
    for name, sz in tile_sizes.items():
        resize_premultiplied(mark, sz, PLATED_PAD_FRAC).save(ICONS_DIR / name, format="PNG", optimize=True)

    # Qualified MSIX assets for makepri.exe (unplated dark/light taskbar + scaled tiles).
    MSIX_ICONS_DIR.mkdir(parents=True, exist_ok=True)
    for target in (16, 24, 32, 48, 256):
        resize_premultiplied(mark, target, PLATED_PAD_FRAC).save(
            MSIX_ICONS_DIR / f"Square44x44Logo.targetsize-{target}.png",
            format="PNG",
            optimize=True,
        )
        unplated = resize_premultiplied(mark, target, UNPLATED_PAD_FRAC)
        for qualifier in ("altform-unplated", "altform-lightunplated"):
            unplated.save(
                MSIX_ICONS_DIR / f"Square44x44Logo.targetsize-{target}_{qualifier}.png",
                format="PNG",
                optimize=True,
            )

    scale_sets = {
        "Square44x44Logo": [(100, 44), (125, 55), (150, 66), (200, 88)],
        "Square150x150Logo": [(100, 150), (125, 188), (150, 225), (200, 300)],
        "StoreLogo": [(100, 50), (125, 63), (150, 75), (200, 100)],
    }
    for stem, scales in scale_sets.items():
        for scale, px in scales:
            resize_premultiplied(mark, px, PLATED_PAD_FRAC).save(
                MSIX_ICONS_DIR / f"{stem}.scale-{scale}.png",
                format="PNG",
                optimize=True,
            )


if __name__ == "__main__":
    main()
