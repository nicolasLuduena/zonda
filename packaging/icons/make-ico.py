#!/usr/bin/env python3
"""Generate or verify the multi-resolution Windows ICO icon (`packaging/icons/zonda.ico`).

Reads PNG icons from `packaging/icons/hicolor/<N>x<N>/apps/zonda-ui.png` for
sizes 16, 24, 32, 48, 64, 128, and 256, validates their PNG headers and
dimensions, and writes a standard Vista+ PNG-compressed ICO file.
"""

from __future__ import annotations

import argparse
import struct
import sys
from pathlib import Path

PNG_SIGNATURE = b"\x89PNG\r\n\x1a\n"
ICON_SIZES = (16, 24, 32, 48, 64, 128, 256)

# PNG color type -> channel count
PNG_CHANNELS = {
    0: 1,  # Grayscale
    2: 3,  # Truecolor (RGB)
    3: 1,  # Indexed-color
    4: 2,  # Grayscale with alpha
    6: 4,  # Truecolor with alpha (RGBA)
}


def die(msg: str) -> None:
    print(f"error: {msg}", file=sys.stderr)
    sys.exit(1)


def read_and_validate_png(path: Path, expected_size: int) -> tuple[int, int, int, bytes]:
    if not path.is_file():
        die(f"missing source PNG: {path}")
    data = path.read_bytes()
    if len(data) < 33 or data[:8] != PNG_SIGNATURE:
        die(f"invalid PNG signature in {path}")

    ihdr_len, chunk_type = struct.unpack(">I4s", data[8:16])
    if chunk_type != b"IHDR" or ihdr_len != 13:
        die(f"invalid PNG IHDR chunk in {path}: type={chunk_type!r} len={ihdr_len}")

    width, height, bit_depth, color_type, compression, flt, interlace = struct.unpack(
        ">IIBBBBB", data[16:29]
    )
    if width != expected_size or height != expected_size:
        die(
            f"unexpected PNG dimensions in {path}: got {width}x{height}, "
            f"expected {expected_size}x{expected_size}"
        )
    if color_type not in PNG_CHANNELS:
        die(f"unsupported PNG color type {color_type} in {path}")
    if compression != 0 or flt != 0 or interlace not in (0, 1):
        die(f"invalid PNG IHDR metadata in {path}")

    bit_count = bit_depth * PNG_CHANNELS[color_type]
    return width, height, bit_count, data


def build_ico(hicolor_dir: Path) -> bytes:
    images: list[tuple[int, int, int, bytes]] = []
    for size in ICON_SIZES:
        png_path = hicolor_dir / f"{size}x{size}" / "apps" / "zonda-ui.png"
        images.append(read_and_validate_png(png_path, size))

    # ICONDIR: idReserved (0), idType (1 = ICO), idCount
    header = struct.pack("<HHH", 0, 1, len(images))
    entries = bytearray()
    payload = bytearray()

    offset = 6 + 16 * len(images)
    for width, height, bit_count, png_data in images:
        w_byte = 0 if width == 256 else width
        h_byte = 0 if height == 256 else height
        color_count = 0
        reserved = 0
        planes = 1
        entries.extend(
            struct.pack(
                "<BBBBHHII",
                w_byte,
                h_byte,
                color_count,
                reserved,
                planes,
                bit_count,
                len(png_data),
                offset,
            )
        )
        payload.extend(png_data)
        offset += len(png_data)

    return header + bytes(entries) + bytes(payload)


def main(argv: list[str]) -> int:
    icons_dir = Path(__file__).resolve().parent
    ap = argparse.ArgumentParser(
        description="Build or verify packaging/icons/zonda.ico from hicolor PNGs."
    )
    ap.add_argument(
        "--hicolor-dir",
        type=Path,
        default=icons_dir / "hicolor",
        help="Path to hicolor icon directory (default: packaging/icons/hicolor)",
    )
    ap.add_argument(
        "--out",
        type=Path,
        default=icons_dir / "zonda.ico",
        help="Output .ico file path (default: packaging/icons/zonda.ico)",
    )
    ap.add_argument(
        "--check",
        action="store_true",
        help="Verify that --out exists and matches the generated ICO byte-for-byte",
    )
    args = ap.parse_args(argv)

    ico_bytes = build_ico(args.hicolor_dir)

    if args.check:
        if not args.out.is_file():
            die(f"{args.out} does not exist; run python3 packaging/icons/make-ico.py")
        existing = args.out.read_bytes()
        if existing != ico_bytes:
            die(
                f"{args.out} is out of date ({len(existing)} bytes vs expected "
                f"{len(ico_bytes)} bytes); regenerate with: "
                "python3 packaging/icons/make-ico.py"
            )
        print(
            f"OK: {args.out} is up to date "
            f"({len(ICON_SIZES)} resolutions, {len(ico_bytes)} bytes)"
        )
        return 0

    args.out.parent.mkdir(parents=True, exist_ok=True)
    args.out.write_bytes(ico_bytes)
    print(
        f"Wrote {args.out} "
        f"({len(ICON_SIZES)} resolutions: {', '.join(str(s) for s in ICON_SIZES)}, "
        f"{len(ico_bytes)} bytes)"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
