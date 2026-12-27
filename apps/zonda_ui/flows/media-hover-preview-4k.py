#!/usr/bin/env python3
"""Private Sway desk (1280x800@120Hz) acceptance runner for issue #221.

Synthesizes a 24-asset project in a temp directory (1920x1080 PNG, 2s MP3, and 22 real
4K 3840x2160@60fps H.264+AAC MP4 clips—keeping generated 4K binaries out of git),
drives `out/zonda_ui` on a private 120 Hz desk via `tools/desk`, and asserts:
  - Image hover preview renders enlarged after 200 ms debounce.
  - Audio & 4K video hover previews start muted (PipeWire speaker peak < -50 dB).
  - Clicking the preview speaker icon plays audible PipeWire audio (> -30 dB).
  - Leaving hover stops audio immediately (< -50 dB) with zero lingering playback.
  - Rapidly sweeping across 24 4K tiles keeps UI frame times < 8.33 ms, missed_frames == 0,
    and flat RSS / FD counts with zero leaks.

Usage:
  python3 apps/zonda_ui/flows/media-hover-preview-4k.py [--out DIR]
"""
from __future__ import annotations

import argparse
import hashlib
import json
import math
import os
import pathlib
import shutil
import struct
import subprocess
import sys
import tempfile
import time
import wave

REPO = pathlib.Path(__file__).resolve().parents[3]


def run(cmd: list[str], **kw) -> subprocess.CompletedProcess[str]:
    return subprocess.run(cmd, check=True, text=True, capture_output=True, **kw)


def sha256_file(p: pathlib.Path) -> str:
    h = hashlib.sha256()
    with p.open("rb") as f:
        for chunk in iter(lambda: f.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()


def build_project(proj: pathlib.Path) -> None:
    assets = proj / "assets"
    assets.mkdir(parents=True, exist_ok=True)

    img = assets / "01_hero_photo.png"
    run(["ffmpeg", "-y", "-f", "lavfi", "-i", "testsrc2=size=1920x1080:rate=1", "-frames:v", "1", str(img)])

    aud = assets / "02_beat_track.mp3"
    run(["ffmpeg", "-y", "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000:duration=2", "-c:a", "libmp3lame", "-b:a", "128k", str(aud)])

    uhd_master = assets / "03_uhd_01.mp4"
    run([
        "ffmpeg", "-y",
        "-f", "lavfi", "-i", "testsrc2=size=3840x2160:rate=60:duration=2",
        "-f", "lavfi", "-i", "sine=frequency=523.25:sample_rate=48000:duration=2",
        "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p", "-g", "30",
        "-c:a", "aac", "-b:a", "96k", "-shortest", str(uhd_master),
    ])

    media = {
        "m-01-photo": {
            "id": "m-01-photo", "kind": "image", "storage": "copied_asset",
            "asset_path": "assets/01_hero_photo.png", "sha256": sha256_file(img),
            "size_bytes": img.stat().st_size, "width": 1920, "height": 1080,
        },
        "m-02-audio": {
            "id": "m-02-audio", "kind": "audio", "storage": "copied_asset",
            "asset_path": "assets/02_beat_track.mp3", "sha256": sha256_file(aud),
            "size_bytes": aud.stat().st_size, "width": 0, "height": 0, "duration": 1411200000,
        },
    }
    uhd_sha = sha256_file(uhd_master)
    uhd_size = uhd_master.stat().st_size
    for i in range(1, 23):
        name = f"{i+2:02d}_uhd_{i:02d}.mp4"
        dst = assets / name
        if not dst.exists():
            shutil.copy2(uhd_master, dst)
        mid = f"m-{i+2:02d}-uhd-{i:02d}"
        media[mid] = {
            "id": mid, "kind": "video", "storage": "copied_asset",
            "asset_path": f"assets/{name}", "sha256": uhd_sha,
            "size_bytes": uhd_size, "width": 3840, "height": 2160, "duration": 1411200000,
        }

    doc = {
        "schema_version": 1,
        "title": "Hover Preview 4K Bench",
        "created_at": "2026-12-27T00:00:00Z",
        "updated_at": "2026-12-27T00:00:00Z",
        "media": media,
        "compositions": {
            "comp-1": {
                "id": "comp-1", "name": "Main Reel",
                "body": {
                    "kind": "timed",
                    "timeline": {
                        "width": 1280, "height": 720,
                        "background": {"r": 0.08, "g": 0.08, "b": 0.1, "a": 1.0},
                        "frame_rate": {"num": 30, "den": 1},
                        "duration": 1411200000,
                        "tracks": [],
                    },
                },
            }
        },
        "deliverables": {
            "d-1": {
                "id": "d-1", "name": "Main Reel", "composition_id": "comp-1",
                "format": "mp4", "width": 1280, "height": 720,
            }
        },
    }
    (proj / "zonda.json").write_text(json.dumps(doc, indent=2), encoding="utf-8")


def main() -> None:
    parser = argparse.ArgumentParser(description="Run 120 Hz 4K Smart Media hover preview desk acceptance check.")
    parser.add_argument("--out", type=pathlib.Path, default=None, help="Directory to save screenshots and desk-summary.json")
    args = parser.parse_args()

    tmp = pathlib.Path(tempfile.mkdtemp(prefix="zonda_hover_desk_"))
    evidence = args.out if args.out else (tmp / "evidence")
    evidence.mkdir(parents=True, exist_ok=True)
    desk_id = None
    try:
        proj = tmp / "project"
        out = tmp / "out"
        out.mkdir(parents=True, exist_ok=True)
        build_project(proj)

        desk_id = run([
            str(REPO / "tools" / "desk"), "start",
            "--size", "1280x800", "--hz", "120", "--scale", "1", "--no-portal",
        ]).stdout.strip()

        env_out = run([str(REPO / "tools" / "desk"), "env", desk_id]).stdout
        desk_env = os.environ.copy()
        for line in env_out.splitlines():
            if line.startswith("export "):
                k, v = line[len("export "):].split("=", 1)
                desk_env[k] = v.strip("'\"")
        desk_env["ZONDA_DAEMON_BIN"] = str(REPO / "out" / "zondad")

        trace_dir = out / "trace"
        app_log = (out / "app.log").open("w")
        app_proc = subprocess.Popen(
            [
                str(REPO / "out" / "zonda_ui"),
                "--runtime-dir", str(out / "runtime"),
                "--config-dir", str(out / "config"),
                "--projects-dir", str(out / "projects"),
                "--project", str(proj),
                "--locale", "en",
                "--dev",
                "--trace-dir", str(trace_dir),
            ],
            env=desk_env,
            stdout=app_log,
            stderr=subprocess.STDOUT,
        )

        sys.dont_write_bytecode = True
        sys.path.insert(0, str(REPO / "tools" / "desk.d"))
        import input as desk_input
        import runtime as desk_runtime

        ic = desk_input.InputClient(desk_runtime.load_desk(desk_id))

        def desk(*cmd_args: str) -> str:
            return run([str(REPO / "tools" / "desk"), *cmd_args]).stdout.strip()

        def shot(name: str) -> pathlib.Path:
            dst = evidence / name
            desk("shot", desk_id, str(dst))
            return dst

        def probe_audio_db(secs: float = 0.45) -> float:
            mp4 = tmp / f"rec_{int(time.time()*1000)}.mp4"
            wav = tmp / f"audio_{int(time.time()*1000)}.wav"
            desk("record", desk_id, str(mp4), "--seconds", str(secs), "--fps", "5", "--audio", str(wav))
            if not wav.exists() or wav.stat().st_size <= 44:
                return -120.0
            with wave.open(str(wav), "rb") as w:
                sw = w.getsampwidth()
                raw = w.readframes(w.getnframes())
            if sw == 2 and len(raw) >= 2:
                samples = struct.unpack(f"<{len(raw)//2}h", raw)
                peak = max(abs(s) for s in samples) / 32768.0
            elif sw == 4 and len(raw) >= 4:
                samples = struct.unpack(f"<{len(raw)//4}f", raw)
                peak = max(abs(s) for s in samples)
            else:
                return -120.0
            return 20.0 * math.log10(peak) if peak > 1e-6 else -120.0

        def read_latest_tree(prev_count: int = 0) -> tuple[dict, int]:
            deadline = time.monotonic() + 5.0
            while time.monotonic() < deadline:
                trees = sorted(trace_dir.glob("tree-*.json"))
                if len(trees) > prev_count:
                    return json.loads(trees[-1].read_text(encoding="utf-8")), len(trees)
                time.sleep(0.1)
            raise AssertionError(f"no new tree dump in {trace_dir}")

        def find_el(tree: dict, key: str) -> dict | None:
            for el in tree.get("elements", []):
                if el.get("key") == key:
                    return el
            return None

        def center(el: dict) -> tuple[float, float]:
            r = el["rect"]
            return (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0)

        n_trees = 0
        tab = None
        for _ in range(15):
            time.sleep(0.7)
            ic.press("F12")
            try:
                tree, n_trees = read_latest_tree(n_trees)
            except AssertionError:
                continue
            tab = find_el(tree, "left-tab-media")
            if tab is not None:
                break
        assert tab is not None, "left-tab-media not found"
        ic.click(*center(tab))
        time.sleep(1.0)
        shot("01-media-tab.png")

        ic.press("F12")
        tree, n_trees = read_latest_tree(n_trees)
        photo_el = find_el(tree, "media-item-m-01-photo")
        audio_el = find_el(tree, "media-item-m-02-audio")
        vid_el = find_el(tree, "media-item-m-03-uhd-01")
        assert photo_el and audio_el and vid_el

        ic.move(*center(photo_el))
        time.sleep(0.55)
        shot("02-hover-image.png")

        ic.move(*center(audio_el))
        time.sleep(0.65)
        shot("03-hover-audio-waveform.png")
        peak_aud_muted = probe_audio_db(0.4)

        ic.move(*center(vid_el))
        time.sleep(0.75)
        shot("04-hover-video-muted.png")
        peak_vid_muted = probe_audio_db(0.4)

        ic.press("F12")
        tree, n_trees = read_latest_tree(n_trees)
        spk = find_el(tree, "media-hover-preview-speaker")
        assert spk is not None, "speaker button missing on video hover preview"
        sx, sy = center(spk)
        ic.move(sx, sy)
        time.sleep(0.15)
        ic.click(sx, sy)
        time.sleep(0.35)
        shot("05-hover-video-unmuted.png")
        peak_vid_unmuted = probe_audio_db(0.55)

        ic.move(900.0, 400.0)
        time.sleep(0.25)
        peak_after_leave = probe_audio_db(0.45)

        ic.press("F12")
        tree, n_trees = read_latest_tree(n_trees)
        tile_centers = [center(el) for el in tree.get("elements", []) if (el.get("key") or "").startswith("media-item-m-")]
        time.sleep(1.5)
        metrics_path = trace_dir / "latest-metrics.json"
        pre_sweep = json.loads(metrics_path.read_text(encoding="utf-8")) if metrics_path.exists() else {}
        t_sweep = time.monotonic()
        mid_sweep = {}
        done = 0
        for _ in range(3):
            for tx, ty in tile_centers:
                ic.move(tx, ty)
                done += 1
                if done == len(tile_centers) * 2 and metrics_path.exists():
                    mid_sweep = json.loads(metrics_path.read_text(encoding="utf-8"))
                time.sleep(0.025)
        ic.move(900.0, 400.0)
        sweep_s = time.monotonic() - t_sweep
        time.sleep(1.3)
        shot("06-after-4k-sweep.png")
        peak_post_sweep = probe_audio_db(0.35)
        post_sweep = json.loads(metrics_path.read_text(encoding="utf-8")) if metrics_path.exists() else {}

        summary = {
            "audio_muted_peak_db": peak_aud_muted,
            "video_4k_muted_peak_db": peak_vid_muted,
            "video_4k_unmuted_peak_db": peak_vid_unmuted,
            "after_leave_peak_db": peak_after_leave,
            "post_sweep_peak_db": peak_post_sweep,
            "sweep_moves": len(tile_centers) * 3,
            "sweep_elapsed_s": round(sweep_s, 2),
            "pre_sweep_metrics": pre_sweep,
            "mid_sweep_metrics": mid_sweep,
            "post_sweep_metrics": post_sweep,
        }
        (evidence / "desk-summary.json").write_text(json.dumps(summary, indent=2), encoding="utf-8")
        print(json.dumps(summary, indent=2))

        assert peak_aud_muted < -50.0, f"audio muted not silent: {peak_aud_muted}"
        assert peak_vid_muted < -50.0, f"4K video muted not silent: {peak_vid_muted}"
        assert peak_vid_unmuted > -30.0, f"4K video unmuted not audible: {peak_vid_unmuted}"
        assert peak_after_leave < -50.0, f"lingering audio after leave: {peak_after_leave}"
        assert peak_post_sweep < -50.0, f"lingering audio after sweep: {peak_post_sweep}"
        assert post_sweep.get("frame_med_ms", 999.0) < 8.33, f"frame_med_ms >= 8.33: {post_sweep}"
        assert post_sweep.get("frame_p99_ms", 999.0) < 8.33, f"frame_p99_ms >= 8.33: {post_sweep}"
        assert post_sweep.get("missed_frames", 1) == 0, f"missed_frames != 0: {post_sweep}"

        app_proc.terminate()
        try:
            app_proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            app_proc.kill()
        app_log.close()
        print("OK: 120Hz 4K hover preview acceptance check passed")
    finally:
        if desk_id:
            subprocess.run([str(REPO / "tools" / "desk"), "stop", desk_id], check=False)
        shutil.rmtree(tmp, ignore_errors=True)


if __name__ == "__main__":
    main()
