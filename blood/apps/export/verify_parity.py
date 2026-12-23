#!/usr/bin/env python3
"""Rust-vs-Blood export parity and 10-minute 1080p benchmark harness for Phase 2 X0 (`apps/export`).

Compares frozen Rust `zonda` (3b04b1d) against Blood `apps/export` across:
  1. Static multi-page PNG/JPG/WebP exports (F7 projects: images, shapes, transforms, pages,
     text-wrap, text-scripts, project-font, effects-filters).
  2. Timed H.264/AAC MP4 exports (F7 video, captions, effects-transitions, audio, plus a
     combined A/V sync test composition with overlays, text, multi-track 44.1kHz+48kHz audio,
     silence gap, and start/end tone markers).
  3. Optional 10-minute 1080p30 (18,000 frames) export wall-clock & peak RSS benchmark.
"""

import argparse
import hashlib
import json
import math
import os
import re
import shutil
import struct
import subprocess
import sys
import time
import wave
from pathlib import Path


TICKS_PER_SEC = 705_600_000


def run_cmd(cmd, env=None, capture=True):
    return subprocess.run(
        cmd,
        env=env,
        stdout=subprocess.PIPE if capture else None,
        stderr=subprocess.PIPE if capture else None,
        text=True,
    )


def run_timed_rss(cmd, env=None):
    """Runs `cmd` and returns (returncode, elapsed_s, max_rss_kb, stdout, stderr) using Linux wait4."""
    t0 = time.monotonic()
    proc = subprocess.Popen(
        cmd,
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    out_chunks = []
    err_chunks = []
    # Drain stdout/stderr concurrently to avoid pipe deadlocks before wait4.
    import selectors
    sel = selectors.DefaultSelector()
    sel.register(proc.stdout, selectors.EVENT_READ, out_chunks)
    sel.register(proc.stderr, selectors.EVENT_READ, err_chunks)
    while sel.get_map():
        for key, _ in sel.select():
            data = key.fileobj.read1(65536) if hasattr(key.fileobj, "read1") else os.read(key.fileobj.fileno(), 65536)
            if not data:
                sel.unregister(key.fileobj)
            else:
                key.data.append(data)
    sel.close()
    _, status, rusage = os.wait4(proc.pid, 0)
    elapsed = time.monotonic() - t0
    rc = os.waitstatus_to_exitcode(status)
    proc.returncode = rc
    stdout = b"".join(out_chunks).decode("utf-8", "replace")
    stderr = b"".join(err_chunks).decode("utf-8", "replace")
    return rc, elapsed, int(rusage.ru_maxrss), stdout, stderr


def ffprobe_streams(path: Path):
    res = run_cmd([
        "ffprobe", "-v", "error", "-print_format", "json",
        "-show_format", "-show_streams", str(path),
    ])
    if res.returncode != 0:
        raise RuntimeError(f"ffprobe failed on {path}: {res.stderr}")
    return json.loads(res.stdout)


def decode_image_rgba(path: Path):
    info = ffprobe_streams(path)
    st = next(s for s in info["streams"] if s["codec_type"] == "video")
    w, h = int(st["width"]), int(st["height"])
    res = subprocess.run(
        ["ffmpeg", "-v", "error", "-i", str(path), "-f", "rawvideo", "-pix_fmt", "rgba", "-"],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    if res.returncode != 0:
        raise RuntimeError(f"ffmpeg decode failed on {path}: {res.stderr.decode('utf-8', 'replace')}")
    expected = w * h * 4
    if len(res.stdout) != expected:
        raise RuntimeError(f"decoded RGBA size mismatch on {path}: got {len(res.stdout)} != {expected}")
    return w, h, res.stdout


def decode_video_frames_rgba(path: Path):
    info = ffprobe_streams(path)
    st = next(s for s in info["streams"] if s["codec_type"] == "video")
    w, h = int(st["width"]), int(st["height"])
    res = subprocess.run(
        ["ffmpeg", "-v", "error", "-i", str(path), "-f", "rawvideo", "-pix_fmt", "rgba", "-"],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    if res.returncode != 0:
        raise RuntimeError(f"ffmpeg video decode failed on {path}: {res.stderr.decode('utf-8', 'replace')}")
    frame_bytes = w * h * 4
    n = len(res.stdout) // frame_bytes
    frames = [res.stdout[i * frame_bytes:(i + 1) * frame_bytes] for i in range(n)]
    return w, h, frames


def decode_audio_f32_48k_stereo(path: Path):
    res = subprocess.run(
        [
            "ffmpeg", "-v", "error", "-i", str(path),
            "-vn", "-ac", "2", "-ar", "48000", "-f", "f32le", "-",
        ],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    if res.returncode != 0:
        raise RuntimeError(f"ffmpeg audio decode failed on {path}: {res.stderr.decode('utf-8', 'replace')}")
    count = len(res.stdout) // 4
    return struct.unpack(f"<{count}f", res.stdout[:count * 4])


def compare_rgba_bytes(a: bytes, b: bytes):
    assert len(a) == len(b), f"length mismatch: {len(a)} vs {len(b)}"
    if a == b:
        return {"max_delta": 0, "diff_pixels": 0, "total_pixels": len(a) // 4, "psnr_db": float("inf")}
    max_delta = 0
    diff_pixels = 0
    sq_err = 0
    mv_a = memoryview(a)
    mv_b = memoryview(b)
    n = len(a)
    for i in range(0, n, 4):
        d0 = abs(mv_a[i] - mv_b[i])
        d1 = abs(mv_a[i + 1] - mv_b[i + 1])
        d2 = abs(mv_a[i + 2] - mv_b[i + 2])
        d3 = abs(mv_a[i + 3] - mv_b[i + 3])
        dm = max(d0, d1, d2, d3)
        if dm > 0:
            diff_pixels += 1
            if dm > max_delta:
                max_delta = dm
            sq_err += d0 * d0 + d1 * d1 + d2 * d2 + d3 * d3
    mse = sq_err / float(n)
    psnr = float("inf") if mse == 0.0 else 10.0 * math.log10((255.0 * 255.0) / mse)
    return {"max_delta": max_delta, "diff_pixels": diff_pixels, "total_pixels": n // 4, "psnr_db": psnr}


def compare_audio_samples(a, b):
    n = min(len(a), len(b))
    max_diff = 0.0
    sq = 0.0
    for i in range(n):
        d = abs(a[i] - b[i])
        if d > max_diff:
            max_diff = d
        sq += d * d
    rms = math.sqrt(sq / n) if n > 0 else 0.0
    return {
        "len_a": len(a),
        "len_b": len(b),
        "len_diff_frames": abs(len(a) - len(b)) // 2,
        "max_abs_diff": max_diff,
        "rms_diff": rms,
    }


def audio_rms_window(samples, start_s: float, end_s: float, sr: int = 48000):
    s0 = int(start_s * sr) * 2
    s1 = min(len(samples), int(end_s * sr) * 2)
    if s1 <= s0:
        return 0.0
    sq = sum(samples[i] * samples[i] for i in range(s0, s1))
    return math.sqrt(sq / (s1 - s0))


def write_sine_wav(path: Path, sr: int, channels: int, freq_hz: float, amp: float, dur_s: float):
    n_frames = int(round(sr * dur_s))
    with wave.open(str(path), "wb") as wf:
        wf.setnchannels(channels)
        wf.setsampwidth(2)
        wf.setframerate(sr)
        buf = bytearray()
        for i in range(n_frames):
            v = math.sin(2.0 * math.pi * freq_hz * (i / sr)) * amp
            s16 = max(-32768, min(32767, int(round(v * 32767.0))))
            packed = struct.pack("<h", s16)
            for _ in range(channels):
                buf.extend(packed)
        wf.writeframes(bytes(buf))


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()


def build_av_sync_project(proj_dir: Path, fixtures_dir: Path):
    """Builds a 2-second timed A/V sync project with video, image overlay, text, and 2 audio tracks."""
    assets = proj_dir / "assets"
    assets.mkdir(parents=True, exist_ok=True)
    vid_dst = assets / "vid.mp4"
    img_dst = assets / "quad.png"
    a1_dst = assets / "tone_start_44k.wav"
    a2_dst = assets / "tone_end_48k.wav"
    shutil.copy2(fixtures_dir / "v1_bt709_quads.mp4", vid_dst)
    shutil.copy2(fixtures_dir / "a2_sample_quad.png", img_dst)
    write_sine_wav(a1_dst, 44100, 1, 440.0, 0.75, 1.0)
    write_sine_wav(a2_dst, 48000, 2, 660.0, 0.75, 1.0)

    one_s = TICKS_PER_SEC
    two_s = 2 * TICKS_PER_SEC
    ms = lambda m: (TICKS_PER_SEC * m) // 1000

    doc = {
        "schema_version": 1,
        "title": "X0 AV Parity",
        "created_at": "2026-12-23T00:00:00Z",
        "updated_at": "2026-12-23T00:00:00Z",
        "media": {
            "media-vid": {
                "id": "media-vid",
                "kind": "video",
                "storage": "copied_asset",
                "asset_path": "assets/vid.mp4",
                "sha256": sha256_file(vid_dst),
                "size_bytes": vid_dst.stat().st_size,
                "width": 128,
                "height": 96,
                "duration": one_s,
            },
            "media-quad": {
                "id": "media-quad",
                "kind": "image",
                "storage": "copied_asset",
                "asset_path": "assets/quad.png",
                "sha256": sha256_file(img_dst),
                "size_bytes": img_dst.stat().st_size,
                "width": 32,
                "height": 32,
            },
            "media-a1": {
                "id": "media-a1",
                "kind": "audio",
                "storage": "copied_asset",
                "asset_path": "assets/tone_start_44k.wav",
                "sha256": sha256_file(a1_dst),
                "size_bytes": a1_dst.stat().st_size,
                "width": 0,
                "height": 0,
                "duration": one_s,
            },
            "media-a2": {
                "id": "media-a2",
                "kind": "audio",
                "storage": "copied_asset",
                "asset_path": "assets/tone_end_48k.wav",
                "sha256": sha256_file(a2_dst),
                "size_bytes": a2_dst.stat().st_size,
                "width": 0,
                "height": 0,
                "duration": one_s,
            },
        },
        "compositions": {
            "comp-av": {
                "id": "comp-av",
                "name": "AV Parity",
                "body": {
                    "kind": "timed",
                    "timeline": {
                        "width": 160,
                        "height": 120,
                        "background": {"r": 0.08, "g": 0.12, "b": 0.2, "a": 1.0},
                        "frame_rate": {"num": 30, "den": 1},
                        "duration": two_s,
                        "tracks": [
                            {
                                "id": "track-vid",
                                "name": "Video",
                                "kind": "video",
                                "visible": True,
                                "clips": [
                                    {
                                        "id": "clip-v1",
                                        "name": "V1",
                                        "media_id": "media-vid",
                                        "timeline_in": 0,
                                        "duration": one_s,
                                        "source_in": 0,
                                        "playback_rate": {"num": 1, "den": 1},
                                        "opacity": 1.0,
                                        "transform": {"x": 80.0, "y": 60.0, "scale_x": 1.0, "scale_y": 1.0, "rotation_deg": 0.0},
                                    },
                                    {
                                        "id": "clip-v2",
                                        "name": "V2",
                                        "media_id": "media-vid",
                                        "timeline_in": one_s,
                                        "duration": one_s,
                                        "source_in": 0,
                                        "playback_rate": {"num": 1, "den": 1},
                                        "opacity": 1.0,
                                        "transform": {"x": 80.0, "y": 60.0, "scale_x": 1.0, "scale_y": 1.0, "rotation_deg": 0.0},
                                    },
                                ],
                            },
                            {
                                "id": "track-ov",
                                "name": "Overlay",
                                "kind": "overlay",
                                "visible": True,
                                "clips": [
                                    {
                                        "id": "clip-ov",
                                        "name": "Quad",
                                        "media_id": "media-quad",
                                        "timeline_in": ms(250),
                                        "duration": ms(1500),
                                        "source_in": 0,
                                        "playback_rate": {"num": 1, "den": 1},
                                        "opacity": 0.9,
                                        "transform": {"x": 80.0, "y": 60.0, "scale_x": 1.5, "scale_y": 1.5, "rotation_deg": 0.0},
                                    }
                                ],
                            },
                        ],
                    },
                },
            }
        },
        "audio_tracks": {
            "comp-av": [
                {
                    "id": "a1",
                    "name": "Start Tone",
                    "gain": 1.0,
                    "muted": False,
                    "clips": [
                        {
                            "id": "ac1",
                            "name": "Start 440Hz",
                            "media_id": "media-a1",
                            "timeline_in": 0,
                            "duration": ms(700),
                            "source_in": 0,
                            "playback_rate": {"num": 1, "den": 1},
                            "gain": 1.0,
                            "muted": False,
                        },
                        {
                            "id": "ac-muted",
                            "name": "Muted Gap",
                            "media_id": "media-a1",
                            "timeline_in": ms(750),
                            "duration": ms(500),
                            "source_in": 0,
                            "playback_rate": {"num": 1, "den": 1},
                            "gain": 1.0,
                            "muted": True,
                        },
                    ],
                },
                {
                    "id": "a2",
                    "name": "End Tone",
                    "gain": 0.5,
                    "muted": False,
                    "clips": [
                        {
                            "id": "ac2",
                            "name": "End 660Hz",
                            "media_id": "media-a2",
                            "timeline_in": ms(1300),
                            "duration": ms(700),
                            "source_in": 0,
                            "playback_rate": {"num": 1, "den": 1},
                            "gain": 0.7,
                            "muted": False,
                        }
                    ],
                },
            ]
        },
        "deliverables": {
            "deliv-av": {
                "id": "deliv-av",
                "name": "AV MP4",
                "composition_id": "comp-av",
                "format": "mp4",
                "width": 160,
                "height": 120,
                "copy_docs": [],
            }
        },
    }
    (proj_dir / "zonda.json").write_text(json.dumps(doc, indent=2) + "\n")
    return proj_dir


def build_10min_1080p_project(proj_dir: Path, duration_secs: int = 600, fps: int = 30):
    """Builds a 1080p timed project with a real 10s 1080p H.264 clip repeated across `duration_secs`
    plus a 48kHz stereo WAV audio track, for apples-to-apples Rust vs Blood performance benchmarking."""
    assets = proj_dir / "assets"
    assets.mkdir(parents=True, exist_ok=True)
    clip_secs = 10
    vid_dst = assets / "clip_1080p_10s.mp4"
    aud_dst = assets / "bed_10s.wav"

    # Generate a deterministic 1080p30 10-second H.264 clip via ffmpeg testsrc2.
    gen_v = run_cmd([
        "ffmpeg", "-y", "-v", "error",
        "-f", "lavfi", "-i", f"testsrc2=size=1920x1080:rate={fps}:duration={clip_secs}",
        "-c:v", "libx264", "-preset", "ultrafast", "-crf", "23",
        "-pix_fmt", "yuv420p", "-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709",
        str(vid_dst),
    ])
    if gen_v.returncode != 0:
        raise RuntimeError(f"failed to generate 1080p clip: {gen_v.stderr}")

    write_sine_wav(aud_dst, 48000, 2, 440.0, 0.35, float(clip_secs))

    clip_ticks = clip_secs * TICKS_PER_SEC
    total_ticks = duration_secs * TICKS_PER_SEC
    n_reps = duration_secs // clip_secs

    v_clips = []
    a_clips = []
    for i in range(n_reps):
        t_in = i * clip_ticks
        v_clips.append({
            "id": f"v-{i:03d}",
            "name": f"V{i}",
            "media_id": "media-1080p",
            "timeline_in": t_in,
            "duration": clip_ticks,
            "source_in": 0,
            "playback_rate": {"num": 1, "den": 1},
            "opacity": 1.0,
            "transform": {"x": 960.0, "y": 540.0, "scale_x": 1.0, "scale_y": 1.0, "rotation_deg": 0.0},
        })
        a_clips.append({
            "id": f"a-{i:03d}",
            "name": f"A{i}",
            "media_id": "media-bed",
            "timeline_in": t_in,
            "duration": clip_ticks,
            "source_in": 0,
            "playback_rate": {"num": 1, "den": 1},
            "gain": 0.8,
            "muted": False,
        })

    doc = {
        "schema_version": 1,
        "title": "10 Min 1080p Benchmark",
        "created_at": "2026-12-23T00:00:00Z",
        "updated_at": "2026-12-23T00:00:00Z",
        "media": {
            "media-1080p": {
                "id": "media-1080p",
                "kind": "video",
                "storage": "copied_asset",
                "asset_path": "assets/clip_1080p_10s.mp4",
                "sha256": sha256_file(vid_dst),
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
                "sha256": sha256_file(aud_dst),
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
                    "name": "Bed Audio",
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
                "copy_docs": [],
            }
        },
    }
    (proj_dir / "zonda.json").write_text(json.dumps(doc, indent=2) + "\n")
    return proj_dir


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--rust-bin", required=True)
    ap.add_argument("--blood-bin", required=True)
    ap.add_argument("--repo-root", required=True)
    ap.add_argument("--work-dir", required=True)
    ap.add_argument("--bench-secs", type=int, default=0, help="If >0, run 1080p benchmark for N seconds (600 = 10 min)")
    ap.add_argument("--skip-parity", action="store_true")
    args = ap.parse_args()

    repo = Path(args.repo_root).resolve()
    work = Path(args.work_dir).resolve()
    work.mkdir(parents=True, exist_ok=True)
    f7_dir = repo / "blood" / "harness" / "pictures" / "projects"
    fixtures_dir = repo / "tests" / "fixtures"

    env = os.environ.copy()
    env["ZONDA_CONFIG_DIR"] = str(work / "cfg")
    env["ZONDA_PROJECTS_DIR"] = str(work / "projects")
    env["ZONDA_RUNTIME_DIR"] = str(work / "run")

    failures = []

    if not args.skip_parity:
        print("=== 1. STATIC EXPORT PARITY (PNG / JPG / WebP) ===")
        static_cases = [
            ("shapes", "png", 0),
            ("images", "png", 0),
            ("transforms", "png", 0),
            ("pages", "png", 0),
            ("pages", "jpg", 1),
            ("pages", "webp", 0),
            ("effects-filters", "png", 1),
            ("text-wrap", "png", 255),
            ("text-scripts", "png", 255),
            ("project-font", "png", 255),
        ]
        for proj_name, fmt, max_allowed_delta in static_cases:
            proj_path = f7_dir / proj_name
            doc = json.loads((proj_path / "zonda.json").read_text())
            comp_id = next(iter(doc["compositions"].keys()))
            rust_out = work / "static_rust" / f"{proj_name}_{fmt}"
            blood_out = work / "static_blood" / f"{proj_name}_{fmt}"
            shutil.rmtree(rust_out, ignore_errors=True)
            shutil.rmtree(blood_out, ignore_errors=True)

            r_cmd = [
                args.rust_bin, "export", f"--{fmt}",
                "--project", str(proj_path), "--composition", comp_id,
                "--out-dir", str(rust_out), "--out", f"out.{fmt}",
            ]
            b_cmd = [
                args.blood_bin, "static", "--format", fmt,
                "--project", str(proj_path), "--composition", comp_id,
                "--out-dir", str(blood_out), "--out", f"out.{fmt}",
                "--policy", "builtin",
            ]
            rr = run_cmd(r_cmd, env=env)
            br = run_cmd(b_cmd, env=env)
            if rr.returncode != 0 or br.returncode != 0:
                msg = f"STATIC {proj_name}/{fmt} failed: rust_rc={rr.returncode} ({rr.stderr.strip()}) blood_rc={br.returncode} ({br.stderr.strip()})"
                print("  FAIL:", msg)
                failures.append(msg)
                continue

            r_files = sorted(p.name for p in rust_out.iterdir())
            b_files = sorted(p.name for p in blood_out.iterdir())
            if r_files != b_files:
                msg = f"STATIC {proj_name}/{fmt} file list mismatch: rust={r_files} blood={b_files}"
                print("  FAIL:", msg)
                failures.append(msg)
                continue

            worst_delta = 0
            worst_psnr = float("inf")
            total_diff_px = 0
            total_px = 0
            for fname in r_files:
                rw, rh, rpx = decode_image_rgba(rust_out / fname)
                bw, bh, bpx = decode_image_rgba(blood_out / fname)
                if (rw, rh) != (bw, bh):
                    failures.append(f"STATIC {proj_name}/{fmt}/{fname} dim mismatch {(rw,rh)} vs {(bw,bh)}")
                    continue
                m = compare_rgba_bytes(rpx, bpx)
                worst_delta = max(worst_delta, m["max_delta"])
                worst_psnr = min(worst_psnr, m["psnr_db"])
                total_diff_px += m["diff_pixels"]
                total_px += m["total_pixels"]

            is_text = proj_name in ("transforms", "pages", "text-wrap", "text-scripts", "project-font")
            ok = (worst_psnr >= 26.0) if is_text else (worst_delta <= max_allowed_delta)
            status = "PASS" if ok else "FAIL"
            print(
                f"  [{status}] {proj_name:16s} {fmt:4s} files={len(r_files)} "
                f"max_delta={worst_delta:3d} diff_px={total_diff_px}/{total_px} psnr={worst_psnr:.2f} dB"
            )
            if not ok:
                failures.append(f"STATIC {proj_name}/{fmt} exceeded tolerance (max_delta={worst_delta}, psnr={worst_psnr:.2f})")

        print("\n=== 2. TIMED VIDEO & AUDIO MP4 PARITY ===")
        av_proj = build_av_sync_project(work / "av_sync_proj", fixtures_dir)
        timed_cases = [
            ("video", f7_dir / "video", False),
            ("effects-transitions", f7_dir / "effects-transitions", False),
            ("captions", f7_dir / "captions", True),
            ("audio", f7_dir / "audio", False),
            ("av-sync-multitrack", av_proj, False),
        ]
        for name, proj_path, is_text in timed_cases:
            doc = json.loads((proj_path / "zonda.json").read_text())
            comp_id = next(iter(doc["compositions"].keys()))
            rust_out = work / "timed_rust" / name
            blood_out = work / "timed_blood" / name
            shutil.rmtree(rust_out, ignore_errors=True)
            shutil.rmtree(blood_out, ignore_errors=True)

            rr = run_cmd([
                args.rust_bin, "export", "--mp4",
                "--project", str(proj_path), "--composition", comp_id,
                "--out-dir", str(rust_out), "--out", f"{name}.mp4", "--json",
            ], env=env)
            br = run_cmd([
                args.blood_bin, "mp4",
                "--project", str(proj_path), "--composition", comp_id,
                "--out-dir", str(blood_out), "--out", f"{name}.mp4",
                "--policy", "builtin", "--json",
            ], env=env)
            if rr.returncode != 0 or br.returncode != 0:
                msg = f"TIMED {name} failed: rust_rc={rr.returncode} ({rr.stderr.strip()}) blood_rc={br.returncode} ({br.stderr.strip()})"
                print("  FAIL:", msg)
                failures.append(msg)
                continue

            rmp4 = rust_out / f"{name}.mp4"
            bmp4 = blood_out / f"{name}.mp4"
            rinfo = ffprobe_streams(rmp4)
            binfo = ffprobe_streams(bmp4)

            rv = next(s for s in rinfo["streams"] if s["codec_type"] == "video")
            bv = next(s for s in binfo["streams"] if s["codec_type"] == "video")
            ra = next((s for s in rinfo["streams"] if s["codec_type"] == "audio"), None)
            ba = next((s for s in binfo["streams"] if s["codec_type"] == "audio"), None)

            rw, rh, rframes = decode_video_frames_rgba(rmp4)
            bw, bh, bframes = decode_video_frames_rgba(bmp4)
            assert (rw, rh) == (bw, bh), f"{name} dims mismatch"
            assert len(rframes) == len(bframes), f"{name} frame count mismatch: {len(rframes)} vs {len(bframes)}"

            worst_v_delta = 0
            worst_v_psnr = float("inf")
            for rf, bf in zip(rframes, bframes):
                m = compare_rgba_bytes(rf, bf)
                worst_v_delta = max(worst_v_delta, m["max_delta"])
                worst_v_psnr = min(worst_v_psnr, m["psnr_db"])

            video_ok = (worst_v_psnr >= 26.0) if is_text else (worst_v_delta <= 2)
            audio_desc = "no-audio"
            audio_ok = True
            if (ra is None) != (ba is None):
                audio_ok = False
                audio_desc = f"audio presence mismatch rust={ra is not None} blood={ba is not None}"
            elif ra is not None and ba is not None:
                rsamp = decode_audio_f32_48k_stereo(rmp4)
                bsamp = decode_audio_f32_48k_stereo(bmp4)
                am = compare_audio_samples(rsamp, bsamp)
                rv_dur = float(rv.get("duration", 0.0))
                ra_dur = float(ra.get("duration", 0.0))
                bv_dur = float(bv.get("duration", 0.0))
                ba_dur = float(ba.get("duration", 0.0))
                b_sync_ms = abs(bv_dur - ba_dur) * 1000.0
                r_sync_ms = abs(rv_dur - ra_dur) * 1000.0
                b_v_start = float(bv.get("start_time", 0.0))
                b_a_start = float(ba.get("start_time", 0.0))
                start_sync_ms = abs(b_v_start - b_a_start) * 1000.0
                audio_ok = (am["max_abs_diff"] <= 0.001 and am["len_diff_frames"] == 0 and b_sync_ms <= 50.0 and start_sync_ms <= 50.0)
                extra = ""
                if name == "av-sync-multitrack":
                    rms_start = audio_rms_window(bsamp, 0.1, 0.6)
                    rms_gap = audio_rms_window(bsamp, 0.8, 1.2)
                    rms_end = audio_rms_window(bsamp, 1.4, 1.9)
                    r_rms_start = audio_rms_window(rsamp, 0.1, 0.6)
                    r_rms_end = audio_rms_window(rsamp, 1.4, 1.9)
                    extra = f" rms(start={rms_start:.4f}/{r_rms_start:.4f}, gap={rms_gap:.5f}, end={rms_end:.4f}/{r_rms_end:.4f})"
                    if not (rms_start > 0.25 and rms_gap < 0.01 and rms_end > 0.08):
                        audio_ok = False
                audio_desc = (
                    f"audio_max_diff={am['max_abs_diff']:.6f} rms_diff={am['rms_diff']:.6f} "
                    f"len_diff={am['len_diff_frames']}f start_av_delta={start_sync_ms:.2f}ms "
                    f"end_av_delta={b_sync_ms:.2f}ms (rust={r_sync_ms:.2f}ms){extra}"
                )

            ok = video_ok and audio_ok
            status = "PASS" if ok else "FAIL"
            print(
                f"  [{status}] {name:20s} {rw}x{rh} frames={len(bframes):3d} "
                f"video_max_delta={worst_v_delta:3d} psnr={worst_v_psnr:.2f}dB | {audio_desc}"
            )
            if not ok:
                failures.append(f"TIMED {name} parity mismatch (video_ok={video_ok}, audio_ok={audio_ok})")

    if args.bench_secs > 0:
        print(f"\n=== 3. PERFORMANCE BENCHMARK ({args.bench_secs}s 1080p30 = {args.bench_secs * 30} frames) ===")
        bench_proj = build_10min_1080p_project(work / f"bench_{args.bench_secs}s_proj", duration_secs=args.bench_secs)
        r_out = work / f"bench_{args.bench_secs}s_rust"
        b_out = work / f"bench_{args.bench_secs}s_blood"
        shutil.rmtree(r_out, ignore_errors=True)
        shutil.rmtree(b_out, ignore_errors=True)

        print("  Running frozen Rust export...")
        r_rc, r_sec, r_rss, r_so, r_se = run_timed_rss([
            args.rust_bin, "export", "--mp4",
            "--project", str(bench_proj), "--deliverable", "deliv-10min",
            "--out-dir", str(r_out), "--out", "bench.mp4", "--json",
        ], env=env)
        if r_rc != 0:
            failures.append(f"Rust benchmark failed rc={r_rc}: {r_se}")
            print("  FAIL Rust:", r_se)
        else:
            r_size = (r_out / "bench.mp4").stat().st_size
            print(f"  Rust : wall={r_sec:.2f}s ({(args.bench_secs*30)/r_sec:.1f} fps) peak_rss={r_rss/1024.0:.1f} MB size={r_size/(1024*1024):.1f} MB")

        print("  Running Blood export...")
        b_rc, b_sec, b_rss, b_so, b_se = run_timed_rss([
            args.blood_bin, "mp4",
            "--project", str(bench_proj), "--deliverable", "deliv-10min",
            "--out-dir", str(b_out), "--out", "bench.mp4",
            "--policy", "builtin", "--json",
        ], env=env)
        if b_rc != 0:
            failures.append(f"Blood benchmark failed rc={b_rc}: {b_se}")
            print("  FAIL Blood:", b_se)
        else:
            b_size = (b_out / "bench.mp4").stat().st_size
            print(f"  Blood: wall={b_sec:.2f}s ({(args.bench_secs*30)/b_sec:.1f} fps) peak_rss={b_rss/1024.0:.1f} MB size={b_size/(1024*1024):.1f} MB")

        if r_rc == 0 and b_rc == 0:
            ratio = b_sec / r_sec if r_sec > 0 else 999.0
            print(f"  Ratio (Blood / Rust wall-clock): {ratio:.3f}x")
            if b_sec > r_sec:
                failures.append(f"Blood 1080p benchmark slower than Rust: {b_sec:.2f}s > {r_sec:.2f}s ({ratio:.3f}x)")

    if failures:
        print("\nFAILURES:")
        for f in failures:
            print(" -", f)
        sys.exit(1)
    print("\nALL CHECKS PASSED!")


if __name__ == "__main__":
    main()
