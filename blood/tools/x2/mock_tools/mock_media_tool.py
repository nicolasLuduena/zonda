#!/usr/bin/env python3
"""Deterministic local mock Media Tool CLI for Phase 2 X2 tours.

Implements `image-gen` and `inpaint-edit` using only the Python standard library
so X2 tests require zero external image libraries or network access.
"""

from __future__ import annotations

import argparse
import hashlib
import pathlib
import struct
import sys
import zlib


def _png_chunk(tag: bytes, data: bytes) -> bytes:
    crc = zlib.crc32(tag)
    crc = zlib.crc32(data, crc) & 0xFFFFFFFF
    return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", crc)


def write_png_rgba(path: pathlib.Path, width: int, height: int, rgba: bytes) -> None:
    """Write a valid 8-bit RGBA PNG file atomically."""
    if len(rgba) != width * height * 4:
        raise ValueError(f"RGBA buffer length mismatch: {len(rgba)} != {width * height * 4}")
    raw = bytearray()
    stride = width * 4
    for y in range(height):
        raw.append(0)  # filter type 0 (None)
        start = y * stride
        raw.extend(rgba[start : start + stride])
    ihdr = struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0)
    idat = zlib.compress(bytes(raw), level=6)
    png = (
        b"\x89PNG\r\n\x1a\n"
        + _png_chunk(b"IHDR", ihdr)
        + _png_chunk(b"IDAT", idat)
        + _png_chunk(b"IEND", b"")
    )
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_suffix(path.suffix + ".tmp")
    tmp.write_bytes(png)
    tmp.replace(path)


def _palette_from_seed(seed_text: str) -> tuple[tuple[int, int, int], tuple[int, int, int], tuple[int, int, int]]:
    digest = hashlib.sha256(seed_text.encode("utf-8")).digest()
    c1 = (40 + digest[0] % 160, 40 + digest[1] % 160, 50 + digest[2] % 160)
    c2 = (60 + digest[3] % 180, 50 + digest[4] % 180, 60 + digest[5] % 180)
    accent = (120 + digest[6] % 135, 100 + digest[7] % 155, 80 + digest[8] % 175)
    return c1, c2, accent


def generate_pattern_rgba(
    width: int,
    height: int,
    seed_text: str,
    *,
    stripe_band: bool = False,
) -> bytes:
    """Render a deterministic gradient + geometric badge pattern."""
    c1, c2, accent = _palette_from_seed(seed_text)
    buf = bytearray(width * height * 4)
    w_denom = max(1, width - 1)
    h_denom = max(1, height - 1)
    cx = width // 2
    cy = height // 2
    radius_sq = (min(width, height) // 4) ** 2

    idx = 0
    for y in range(height):
        ty = y / h_denom
        for x in range(width):
            tx = x / w_denom
            r = int(c1[0] * (1.0 - tx) + c2[0] * tx)
            g = int(c1[1] * (1.0 - ty) + c2[1] * ty)
            b = int(c1[2] * (1.0 - (tx + ty) * 0.5) + c2[2] * ((tx + ty) * 0.5))

            dx = x - cx
            dy = y - cy
            if dx * dx + dy * dy <= radius_sq:
                r, g, b = accent
            elif stripe_band and ((x + y) // 16) % 2 == 0 and (width // 6 <= x <= width * 5 // 6) and (height // 6 <= y <= height * 5 // 6):
                r = 255 - r // 2
                g = min(255, g + 70)
                b = min(255, b + 40)

            buf[idx] = r & 0xFF
            buf[idx + 1] = g & 0xFF
            buf[idx + 2] = b & 0xFF
            buf[idx + 3] = 255
            idx += 4
    return bytes(buf)


def parse_aspect_dims(aspect: str, width: int | None, height: int | None) -> tuple[int, int]:
    if width and height and width > 0 and height > 0:
        return min(width, 1024), min(height, 1024)
    ratios = {
        "1:1": (512, 512),
        "4:5": (512, 640),
        "9:16": (360, 640),
        "16:9": (640, 360),
    }
    return ratios.get(aspect.strip(), (512, 512))


def cmd_image_gen(args: argparse.Namespace) -> int:
    w, h = parse_aspect_dims(args.aspect_ratio or "1:1", args.width, args.height)
    seed_text = f"image-gen|{args.prompt or 'default'}|{args.negative_prompt or ''}|{args.aspect_ratio or '1:1'}|{args.seed or '0'}"
    rgba = generate_pattern_rgba(w, h, seed_text, stripe_band=False)
    out = pathlib.Path(args.output)
    write_png_rgba(out, w, h, rgba)
    print("ZONDA_PROGRESS:100", flush=True)
    return 0


def cmd_inpaint_edit(args: argparse.Namespace) -> int:
    in_path = pathlib.Path(args.input)
    mask_path = pathlib.Path(args.mask)
    if not in_path.is_file() or in_path.stat().st_size == 0:
        print(f"mock_media_tool: missing or empty input image: {in_path}", file=sys.stderr)
        return 2
    if not mask_path.is_file() or mask_path.stat().st_size == 0:
        print(f"mock_media_tool: missing or empty mask image: {mask_path}", file=sys.stderr)
        return 2

    # Read PNG dimensions from IHDR if input is PNG; fall back to 512x512.
    w, h = 512, 512
    hdr = in_path.read_bytes()[:24]
    if len(hdr) >= 24 and hdr[:8] == b"\x89PNG\r\n\x1a\n" and hdr[12:16] == b"IHDR":
        iw, ih = struct.unpack(">II", hdr[16:24])
        if 1 <= iw <= 4096 and 1 <= ih <= 4096:
            w, h = iw, ih

    mask_digest = hashlib.sha256(mask_path.read_bytes()).hexdigest()[:16]
    seed_text = f"inpaint-edit|{args.mode or 'fill'}|{args.prompt or ''}|{mask_digest}|{args.seed or '0'}"
    rgba = generate_pattern_rgba(w, h, seed_text, stripe_band=True)
    out = pathlib.Path(args.output)
    write_png_rgba(out, w, h, rgba)
    print("ZONDA_PROGRESS:100", flush=True)
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description="Deterministic mock Media Tool CLI for Zonda X2.")
    sub = parser.add_subparsers(dest="cmd", required=True)

    p_gen = sub.add_parser("image-gen")
    p_gen.add_argument("--output", required=True)
    p_gen.add_argument("--prompt", default="")
    p_gen.add_argument("--negative-prompt", default="")
    p_gen.add_argument("--width", type=int, default=0)
    p_gen.add_argument("--height", type=int, default=0)
    p_gen.add_argument("--aspect-ratio", default="1:1")
    p_gen.add_argument("--seed", default="0")
    p_gen.set_defaults(func=cmd_image_gen)

    p_inp = sub.add_parser("inpaint-edit")
    p_inp.add_argument("--input", required=True)
    p_inp.add_argument("--mask", required=True)
    p_inp.add_argument("--output", required=True)
    p_inp.add_argument("--mode", default="fill")
    p_inp.add_argument("--prompt", default="")
    p_inp.add_argument("--seed", default="0")
    p_inp.set_defaults(func=cmd_inpaint_edit)

    args = parser.parse_args()
    return int(args.func(args))


if __name__ == "__main__":
    sys.exit(main())
