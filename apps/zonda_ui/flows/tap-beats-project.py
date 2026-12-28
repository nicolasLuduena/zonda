#!/usr/bin/env python3
"""Writes the project that `tap_beats.desk` works on: an eight second reel of four photos and a guide
song that clicks twice a second.

  python3 apps/zonda_ui/flows/tap-beats-project.py DIR
"""
import hashlib
import json
import math
import pathlib
import struct
import sys
import wave
import zlib

SECOND = 705_600_000
RATE = 48_000
W, H = 270, 480


def png(color: tuple[int, int, int]) -> bytes:
    def chunk(kind: bytes, data: bytes) -> bytes:
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    row = b"\0" + bytes(color) * W
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", W, H, 8, 2, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(row * H)) + chunk(b"IEND", b"")


def song(path: pathlib.Path) -> None:
    out = bytearray()
    for i in range(8 * RATE):
        since = (i % (RATE // 2)) / RATE
        out += struct.pack("<h", int(20_000 * math.exp(-since * 40) * math.sin(2 * math.pi * 880 * since)))
    with wave.open(str(path), "wb") as f:
        f.setnchannels(1)
        f.setsampwidth(2)
        f.setframerate(RATE)
        f.writeframes(bytes(out))


def main() -> None:
    root = pathlib.Path(sys.argv[1])
    (root / "assets").mkdir(parents=True, exist_ok=True)
    one = {"num": 1, "den": 1}
    media, clips = {}, []

    def keep(name: str, kind: str, size: tuple[int, int], **more: int) -> str:
        data = (root / "assets" / name).read_bytes()
        ident = "m-" + name.split(".")[0]
        media[ident] = {"id": ident, "kind": kind, "storage": "copied_asset", "asset_path": f"assets/{name}",
                        "sha256": hashlib.sha256(data).hexdigest(), "size_bytes": len(data), "width": size[0], "height": size[1], **more}
        return ident

    for i, (name, color) in enumerate([("beach", (232, 176, 92)), ("sea", (52, 120, 176)), ("palms", (64, 140, 88)), ("sunset", (208, 88, 72))]):
        (root / "assets" / f"{name}.png").write_bytes(png(color))
        ident = keep(f"{name}.png", "image", (W, H))
        clips.append({"id": f"clip-{name}", "name": name.capitalize(), "media_id": ident, "timeline_in": i * 2 * SECOND, "duration": 13 * SECOND // 10,
                      "source_in": 0, "playback_rate": one, "opacity": 1.0,
                      "transform": {"x": W / 2, "y": H / 2, "scale_x": 1.0, "scale_y": 1.0, "rotation_deg": 0.0}})
    song(root / "assets" / "song.wav")
    keep("song.wav", "audio", (0, 0), duration=8 * SECOND)
    project = {
        "schema_version": 1, "title": "Beach Reel", "created_at": "2026-12-28T00:00:00Z", "updated_at": "2026-12-28T00:00:00Z",
        "media": media,
        "compositions": {"reel": {"id": "reel", "name": "Beach Reel", "body": {"kind": "timed", "timeline": {
            "width": W, "height": H, "background": {"r": 0.0, "g": 0.0, "b": 0.0, "a": 1.0}, "frame_rate": {"num": 30, "den": 1}, "duration": 8 * SECOND,
            "tracks": [{"id": "video", "name": "Photos", "kind": "video", "visible": True, "clips": clips}]}}}},
        "audio_tracks": {"reel": [{"id": "song", "name": "Song", "gain": 1.0, "muted": False, "clips": [
            {"id": "song-clip", "name": "Song", "media_id": "m-song", "timeline_in": 0, "duration": 8 * SECOND, "source_in": 0, "playback_rate": one, "gain": 1.0, "muted": False}]}]},
        "deliverables": {"d-reel": {"id": "d-reel", "name": "Beach Reel", "composition_id": "reel", "format": "mp4", "width": W, "height": H}},
        "ext": {"zonda.sound": {"schema_version": 1, "compositions": {"reel": {"guide_track_id": "song"}}}},
    }
    (root / "zonda.json").write_text(json.dumps(project, indent=2) + "\n")


if __name__ == "__main__":
    main()
