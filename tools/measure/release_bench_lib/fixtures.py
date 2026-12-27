"""Deterministic benchmark fixtures (cached in ZONDA_HARNESS_SCRATCH, never in git)."""

from __future__ import annotations

import hashlib
import json
import math
import os
import pathlib
import struct
import subprocess
import wave
from typing import Any

TICKS_PER_SECOND = 705_600_000


def _validated_scratch_base() -> pathlib.Path:
    base = os.environ.get("ZONDA_HARNESS_SCRATCH")
    if base:
        if any(ord(ch) < 32 or ch in ("\n", "\r", "\x00") for ch in base):
            raise ValueError(f"ZONDA_HARNESS_SCRATCH contains invalid control characters: {base!r}")
        return pathlib.Path(base)
    return pathlib.Path.home() / ".cache/zonda/harness"


def scratch_root() -> pathlib.Path:
    return _validated_scratch_base() / "release-bench"


def media_root() -> pathlib.Path:
    return _validated_scratch_base() / "media"


def _sha256_file(path: pathlib.Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        while chunk := f.read(1 << 20):
            h.update(chunk)
    return h.hexdigest()


def _write_sine_wav(path: pathlib.Path, rate: int, channels: int, freq: float, amp: float, duration_s: float) -> None:
    if path.is_file() and path.stat().st_size > 44:
        return
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_name(f"{path.name}.{os.getpid()}.part")
    total = int(rate * duration_s)
    buf = bytearray()
    for i in range(total):
        s = int(max(-1.0, min(1.0, amp * math.sin(2.0 * math.pi * freq * (i / rate)))) * 32767.0)
        for _ in range(channels):
            buf.extend(struct.pack("<h", s))
    try:
        with wave.open(str(tmp), "wb") as w:
            w.setnchannels(channels)
            w.setsampwidth(2)
            w.setframerate(rate)
            w.writeframes(bytes(buf))
        os.replace(tmp, path)
    except BaseException:
        tmp.unlink(missing_ok=True)
        raise


def _write_solid_png(path: pathlib.Path, width: int = 64, height: int = 48) -> None:
    """Create a tiny valid RGBA PNG using ffmpeg (already required by measure tools)."""
    if path.is_file() and path.stat().st_size > 0:
        return
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_name(f"{path.name}.{os.getpid()}.part")
    try:
        subprocess.run(
            [
                "ffmpeg", "-nostdin", "-v", "error", "-y",
                "-f", "lavfi", "-i", f"color=c=#2a7f62:s={width}x{height}:d=0.04",
                "-frames:v", "1", "-f", "image2", str(tmp),
            ],
            check=True,
        )
        os.replace(tmp, path)
    except BaseException:
        tmp.unlink(missing_ok=True)
        raise


def ensure_measure_clips(measure_dir: pathlib.Path) -> pathlib.Path:
    clips = media_root() / "clips"
    subprocess.run([str(measure_dir / "make-media"), str(clips)], check=True)
    return clips


def ensure_playback_spans(measure_dir: pathlib.Path) -> pathlib.Path:
    """Two-clip 1080p60 spans file with a hard cut every 1.5 s (matches tools/measure/bench)."""
    clips = ensure_measure_clips(measure_dir)
    clip = clips / "bench-1080p60.mp4"
    half = int(1.5 * TICKS_PER_SECOND)
    spans = scratch_root() / "playback-1080p60.spans"
    spans.parent.mkdir(parents=True, exist_ok=True)
    spans.write_text(
        f"duration {2 * half}\n"
        f"span 0 {half} {TICKS_PER_SECOND} {clip}\n"
        f"span {half} {half} {int(11.29 * TICKS_PER_SECOND)} {clip}\n"
    )
    return spans


def ensure_cold_start_project() -> pathlib.Path:
    """Minimal valid static project for repeatable cold-start measurement."""
    proj = scratch_root() / "projects/cold-start"
    zonda_json = proj / "zonda.json"
    if zonda_json.is_file():
        return proj
    proj.mkdir(parents=True, exist_ok=True)
    doc = {
        "schema_version": 1,
        "title": "Cold Start Bench",
        "created_at": "2026-12-27T00:00:00Z",
        "updated_at": "2026-12-27T00:00:00Z",
        "media": {},
        "compositions": {
            "comp-cover": {
                "id": "comp-cover",
                "name": "Cover",
                "body": {
                    "kind": "static",
                    "pages": [
                        {
                            "id": "page-1",
                            "name": "Slide 1",
                            "width": 1080,
                            "height": 1080,
                            "background": {"r": 0.08, "g": 0.1, "b": 0.14, "a": 1.0},
                            "layers": [],
                        }
                    ],
                },
            }
        },
        "deliverables": {
            "deliv-cover": {
                "id": "deliv-cover",
                "name": "Cover PNG",
                "composition_id": "comp-cover",
                "format": "png",
                "width": 1080,
                "height": 1080,
            }
        },
    }
    zonda_json.write_text(json.dumps(doc, indent=2) + "\n")
    return proj


def ensure_edit_playback_project(measure_dir: pathlib.Path) -> pathlib.Path:
    """1080p60 timed video project with continuous audio for live edit-during-playback."""
    proj = scratch_root() / "projects/edit-playback"
    zonda_json = proj / "zonda.json"
    clips = ensure_measure_clips(measure_dir)
    vid = clips / "bench-1080p60.mp4"
    dur = 20 * TICKS_PER_SECOND
    if zonda_json.is_file() and (proj / "assets/bench-1080p60.mp4").is_file():
        return proj
    (proj / "assets").mkdir(parents=True, exist_ok=True)
    dst_vid = proj / "assets/bench-1080p60.mp4"
    if not dst_vid.is_file():
        subprocess.run(["cp", "--reflink=auto", str(vid), str(dst_vid)], check=True)
    doc = {
        "schema_version": 1,
        "title": "Edit Playback Bench",
        "created_at": "2026-12-27T00:00:00Z",
        "updated_at": "2026-12-27T00:00:00Z",
        "media": {
            "media-main": {
                "id": "media-main",
                "kind": "video",
                "storage": "copied_asset",
                "asset_path": "assets/bench-1080p60.mp4",
                "sha256": _sha256_file(dst_vid),
                "size_bytes": dst_vid.stat().st_size,
                "width": 1920,
                "height": 1080,
                "duration": dur,
            }
        },
        "compositions": {
            "comp-edit": {
                "id": "comp-edit",
                "name": "Edit Playback Reel",
                "body": {
                    "kind": "timed",
                    "timeline": {
                        "width": 1920,
                        "height": 1080,
                        "background": {"r": 0.0, "g": 0.0, "b": 0.0, "a": 1.0},
                        "frame_rate": {"num": 60, "den": 1},
                        "duration": dur,
                        "tracks": [
                            {
                                "id": "track-v1",
                                "name": "Video 1",
                                "kind": "video",
                                "visible": True,
                                "clips": [
                                    {
                                        "id": "clip-v1",
                                        "name": "Main Clip",
                                        "media_id": "media-main",
                                        "timeline_in": 0,
                                        "duration": dur,
                                        "source_in": 0,
                                        "playback_rate": {"num": 1, "den": 1},
                                        "opacity": 1.0,
                                        "transform": {
                                            "x": 960.0,
                                            "y": 540.0,
                                            "scale_x": 1.0,
                                            "scale_y": 1.0,
                                            "rotation_deg": 0.0,
                                        },
                                    }
                                ],
                            }
                        ],
                    },
                },
            }
        },
        "deliverables": {
            "deliv-edit": {
                "id": "deliv-edit",
                "name": "Edit Master",
                "composition_id": "comp-edit",
                "format": "mp4",
                "width": 1920,
                "height": 1080,
            }
        },
    }
    zonda_json.write_text(json.dumps(doc, indent=2) + "\n")
    return proj


def ensure_timeline_1h_project(measure_dir: pathlib.Path) -> pathlib.Path:
    """One-hour multi-track project (24 video + 8 overlay + 8 audio + 1 caption = 41 tracks, 120 clips)."""
    proj = scratch_root() / "projects/timeline-1h-v2"
    zonda_json = proj / "zonda.json"
    if zonda_json.is_file() and (proj / "assets/reel.mp4").is_file():
        return proj
    assets = proj / "assets"
    assets.mkdir(parents=True, exist_ok=True)
    clips = ensure_measure_clips(measure_dir)
    dst_vid = assets / "reel.mp4"
    if not dst_vid.is_file():
        subprocess.run(["cp", "--reflink=auto", str(clips / "plain-30.mp4"), str(dst_vid)], check=True)
    dst_png = assets / "badge.png"
    _write_solid_png(dst_png, 64, 48)
    dst_wav = assets / "voice.wav"
    _write_sine_wav(dst_wav, 48000, 2, 440.0, 0.25, 2.0)

    one_hour = 3_600 * TICKS_PER_SECOND
    clip_span = 1_200 * TICKS_PER_SECOND

    tracks: list[dict[str, Any]] = []
    for t in range(24):
        t_clips = []
        for i in range(3):
            start = i * clip_span
            t_clips.append(
                {
                    "id": f"clip-v-{t}-{i}",
                    "name": f"Video {t} Cut {i}",
                    "media_id": "media-video",
                    "timeline_in": start,
                    "duration": clip_span,
                    "source_in": 0,
                    "playback_rate": {"num": 1, "den": 1},
                    "opacity": 1.0,
                    "transform": {"x": 640.0, "y": 360.0, "scale_x": 1.0, "scale_y": 1.0, "rotation_deg": 0.0},
                }
            )
        tracks.append({"id": f"track-v-{t}", "name": f"Video {t}", "kind": "video", "visible": True, "clips": t_clips})

    for t in range(8):
        t_clips = []
        for i in range(3):
            start = i * clip_span
            t_clips.append(
                {
                    "id": f"clip-ov-{t}-{i}",
                    "name": f"Overlay {t} Card {i}",
                    "media_id": "media-overlay",
                    "timeline_in": start,
                    "duration": clip_span,
                    "source_in": 0,
                    "playback_rate": {"num": 1, "den": 1},
                    "opacity": 0.9,
                    "transform": {"x": 320.0, "y": 180.0, "scale_x": 1.0, "scale_y": 1.0, "rotation_deg": 0.0},
                }
            )
        tracks.append({"id": f"track-ov-{t}", "name": f"Overlay {t}", "kind": "overlay", "visible": True, "clips": t_clips})

    tracks.append({"id": "track-cap", "name": "Captions", "kind": "caption", "visible": True, "clips": []})

    audio_tracks: list[dict[str, Any]] = []
    for t in range(8):
        a_clips = []
        for i in range(3):
            start = i * clip_span
            a_clips.append(
                {
                    "id": f"clip-a-{t}-{i}",
                    "name": f"Audio {t} Cut {i}",
                    "media_id": "media-audio",
                    "timeline_in": start,
                    "duration": clip_span,
                    "source_in": 0,
                    "playback_rate": {"num": 1, "den": 1},
                    "gain": 0.8,
                    "muted": False,
                }
            )
        audio_tracks.append({"id": f"track-a-{t}", "name": f"Audio {t}", "gain": 1.0, "muted": False, "clips": a_clips})

    doc = {
        "schema_version": 1,
        "title": "One Hour Reel",
        "created_at": "2026-12-27T00:00:00Z",
        "updated_at": "2026-12-27T00:00:00Z",
        "media": {
            "media-video": {
                "id": "media-video",
                "kind": "video",
                "storage": "copied_asset",
                "asset_path": "assets/reel.mp4",
                "sha256": _sha256_file(dst_vid),
                "size_bytes": dst_vid.stat().st_size,
                "width": 640,
                "height": 360,
                "duration": one_hour,
            },
            "media-overlay": {
                "id": "media-overlay",
                "kind": "image",
                "storage": "copied_asset",
                "asset_path": "assets/badge.png",
                "sha256": _sha256_file(dst_png),
                "size_bytes": dst_png.stat().st_size,
                "width": 64,
                "height": 48,
            },
            "media-audio": {
                "id": "media-audio",
                "kind": "audio",
                "storage": "copied_asset",
                "asset_path": "assets/voice.wav",
                "sha256": _sha256_file(dst_wav),
                "size_bytes": dst_wav.stat().st_size,
                "width": 0,
                "height": 0,
                "duration": one_hour,
            },
        },
        "compositions": {
            "comp-reel": {
                "id": "comp-reel",
                "name": "One Hour Reel",
                "body": {
                    "kind": "timed",
                    "timeline": {
                        "width": 1280,
                        "height": 720,
                        "background": {"r": 0.06, "g": 0.07, "b": 0.09, "a": 1.0},
                        "frame_rate": {"num": 30, "den": 1},
                        "duration": one_hour,
                        "tracks": tracks,
                    },
                },
            }
        },
        "audio_tracks": {"comp-reel": audio_tracks},
        "deliverables": {
            "deliv-reel": {
                "id": "deliv-reel",
                "name": "One Hour Master",
                "composition_id": "comp-reel",
                "format": "mp4",
                "width": 1280,
                "height": 720,
            }
        },
    }
    zonda_json.write_text(json.dumps(doc, indent=2) + "\n")
    return proj


def ensure_chat_500_project() -> pathlib.Path:
    """Project with a 500-turn completed conversation thread for real UI chat-scroll benchmarking."""
    proj = scratch_root() / "projects/chat-500"
    thread_file = proj / ".zonda/chats/thread-500.json"
    if (proj / "zonda.json").is_file() and thread_file.is_file():
        return proj
    (proj / ".zonda/chats").mkdir(parents=True, exist_ok=True)

    doc = {
        "schema_version": 1,
        "title": "Chat 500 Bench",
        "created_at": "2026-12-27T00:00:00Z",
        "updated_at": "2026-12-27T00:00:00Z",
        "media": {},
        "compositions": {
            "comp-poster": {
                "id": "comp-poster",
                "name": "Poster",
                "body": {
                    "kind": "static",
                    "pages": [
                        {
                            "id": "page-1",
                            "name": "Slide 1",
                            "width": 1080,
                            "height": 1350,
                            "background": {"r": 0.08, "g": 0.1, "b": 0.14, "a": 1.0},
                            "layers": [],
                        }
                    ],
                },
            }
        },
        "deliverables": {
            "deliv-poster": {
                "id": "deliv-poster",
                "name": "Poster PNG",
                "composition_id": "comp-poster",
                "format": "png",
                "width": 1080,
                "height": 1350,
            }
        },
    }
    (proj / "zonda.json").write_text(json.dumps(doc, indent=2) + "\n")

    turns = []
    for i in range(500):
        day = 15 + (i // 50)
        hh = (i // 6) % 24
        mm = (i * 7) % 60
        ts_start = f"2026-12-{day:02d}T{hh:02d}:{mm:02d}:05Z"
        ts_end = f"2026-12-{day:02d}T{hh:02d}:{mm:02d}:12Z"
        turns.append(
            {
                "turn_id": f"turn-{i}",
                "turn_index": i + 1,
                "prompt": f"Adjust slide {i} typography, spacing, and contrast for mobile readability.",
                "assistant_text": f"Updated slide **{i}** headline spacing and verified WCAG AA contrast across captions and badges.",
                "steps": [
                    {
                        "tool_call_id": f"tc-{i}",
                        "title": f"update_layer slide-{i}",
                        "kind": "edit",
                        "status": "completed",
                        "raw_input": {"layer_id": f"slide-{i}"},
                        "raw_output": {"ok": True},
                        "text_offset": 0,
                    }
                ],
                "attachments": [],
                "status": "completed",
                "stop_reason": "end_turn",
                "started_at": ts_start,
                "completed_at": ts_end,
            }
        )

    thread = {
        "schema_version": 1,
        "id": "thread-500",
        "project_dir": str(proj),
        "profile": "claude-code",
        "title": "500-Turn Stress Conversation",
        "created_at": "2026-12-15T00:00:00Z",
        "updated_at": "2026-12-25T00:00:00Z",
        "turns": turns,
    }
    thread_file.write_text(json.dumps(thread) + "\n")
    return proj


def ensure_export_1080p_project(duration_secs: int = 600, fps: int = 30) -> pathlib.Path:
    """Deterministic 1080p30 timed project (default 10 min = 18,000 frames) with stereo audio."""
    if duration_secs <= 0:
        raise ValueError(f"duration_secs must be > 0, got {duration_secs}")
    proj = scratch_root() / f"projects/export-1080p-{duration_secs}s"
    zonda_json = proj / "zonda.json"
    vid_dst = proj / "assets/clip_1080p_10s.mp4"
    aud_dst = proj / "assets/bed_10s.wav"
    if zonda_json.is_file() and vid_dst.is_file() and aud_dst.is_file():
        return proj

    assets = proj / "assets"
    assets.mkdir(parents=True, exist_ok=True)
    clip_secs = min(10, max(1, duration_secs))
    if not vid_dst.is_file():
        tmp_vid = vid_dst.with_name(f"{vid_dst.name}.{os.getpid()}.part")
        try:
            subprocess.run(
                [
                    "ffmpeg", "-nostdin", "-v", "error", "-y",
                    "-f", "lavfi", "-i", f"testsrc2=size=1920x1080:rate={fps}:duration={clip_secs}",
                    "-c:v", "libx264", "-preset", "ultrafast", "-crf", "23",
                    "-pix_fmt", "yuv420p", "-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709",
                    "-f", "mp4", str(tmp_vid),
                ],
                check=True,
            )
            os.replace(tmp_vid, vid_dst)
        except BaseException:
            tmp_vid.unlink(missing_ok=True)
            raise

    _write_sine_wav(aud_dst, 48000, 2, 440.0, 0.35, float(clip_secs))

    clip_ticks = clip_secs * TICKS_PER_SECOND
    total_ticks = duration_secs * TICKS_PER_SECOND
    n_reps = max(1, (duration_secs + clip_secs - 1) // clip_secs)

    v_clips = []
    a_clips = []
    for i in range(n_reps):
        t_in = i * clip_ticks
        rem = min(clip_ticks, total_ticks - t_in)
        if rem <= 0:
            break
        v_clips.append(
            {
                "id": f"v-{i:03d}",
                "name": f"V{i}",
                "media_id": "media-1080p",
                "timeline_in": t_in,
                "duration": rem,
                "source_in": 0,
                "playback_rate": {"num": 1, "den": 1},
                "opacity": 1.0,
                "transform": {"x": 960.0, "y": 540.0, "scale_x": 1.0, "scale_y": 1.0, "rotation_deg": 0.0},
            }
        )
        a_clips.append(
            {
                "id": f"a-{i:03d}",
                "name": f"A{i}",
                "media_id": "media-bed",
                "timeline_in": t_in,
                "duration": rem,
                "source_in": 0,
                "playback_rate": {"num": 1, "den": 1},
                "gain": 0.8,
                "muted": False,
            }
        )

    doc = {
        "schema_version": 1,
        "title": f"{duration_secs}s 1080p Export Bench",
        "created_at": "2026-12-27T00:00:00Z",
        "updated_at": "2026-12-27T00:00:00Z",
        "media": {
            "media-1080p": {
                "id": "media-1080p",
                "kind": "video",
                "storage": "copied_asset",
                "asset_path": "assets/clip_1080p_10s.mp4",
                "sha256": _sha256_file(vid_dst),
                "size_bytes": vid_dst.stat().st_size,
                "width": 1920,
                "height": 1080,
                "duration": clip_ticks,
            },
            "media-bed": {
                "id": "media-bed",
                "kind": "audio",
                "storage": "copied_asset",
                "asset_path": "assets/bed_10s.wav",
                "sha256": _sha256_file(aud_dst),
                "size_bytes": aud_dst.stat().st_size,
                "width": 0,
                "height": 0,
                "duration": clip_ticks,
            },
        },
        "compositions": {
            "comp-10min": {
                "id": "comp-10min",
                "name": "10min 1080p",
                "body": {
                    "kind": "timed",
                    "timeline": {
                        "width": 1920,
                        "height": 1080,
                        "background": {"r": 0.0, "g": 0.0, "b": 0.0, "a": 1.0},
                        "frame_rate": {"num": fps, "den": 1},
                        "duration": total_ticks,
                        "tracks": [
                            {
                                "id": "t-video",
                                "name": "Main Video",
                                "kind": "video",
                                "visible": True,
                                "clips": v_clips,
                            }
                        ],
                    },
                },
            }
        },
        "audio_tracks": {
            "comp-10min": [
                {
                    "id": "t-audio",
                    "name": "Audio Bed",
                    "gain": 1.0,
                    "muted": False,
                    "clips": a_clips,
                }
            ]
        },
        "deliverables": {
            "deliv-10min": {
                "id": "deliv-10min",
                "name": "10min 1080p MP4",
                "composition_id": "comp-10min",
                "format": "mp4",
                "width": 1920,
                "height": 1080,
            }
        },
    }
    zonda_json.write_text(json.dumps(doc, indent=2) + "\n")
    return proj
