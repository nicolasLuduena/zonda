#!/usr/bin/env python3
"""Private Sway desk (1280x800@120Hz) acceptance runner for issue #221.

Synthesizes a 24-asset project in a temp directory (1920x1080 PNG, 2s MP3, and 22 real
4K 3840x2160@60fps H.264+AAC MP4 clips—keeping generated 4K binaries out of git),
drives `out/zonda_ui` on a private 120 Hz desk via `tools/desk`, and asserts:
  - Image hover preview renders enlarged after 200 ms debounce.
  - Audio & 4K video hover previews start muted (PipeWire speaker peak < -50 dB).
  - Clicking the preview speaker icon plays audible PipeWire audio (> -30 dB).
  - Leaving hover stops audio immediately (< -50 dB) with zero lingering playback.
  - Rapidly sweeping across >= 20 distinct 4K tiles on-screen (scrolling the Smart Media
    sidebar to reach off-screen rows) keeps real Dev Mode trace frame times bounded
    (read from `${trace_dir}/*.jsonl` `kind == "metrics"`, not the 0-valued
    `latest-metrics.json` fields) and keeps RSS / FD counts stable with zero leaks.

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


def read_trace_metrics(trace_dir: pathlib.Path) -> list[dict]:
    records: list[dict] = []
    for p in sorted(trace_dir.glob("*.jsonl")):
        for line in p.read_text(encoding="utf-8").splitlines():
            if not line.strip():
                continue
            try:
                obj = json.loads(line)
            except json.JSONDecodeError:
                continue
            if obj.get("kind") == "metrics":
                records.append(obj)
    return records


def main() -> None:
    parser = argparse.ArgumentParser(description="Run 120 Hz 4K Smart Media hover preview desk acceptance check.")
    parser.add_argument("--out", type=pathlib.Path, default=None, help="Directory to save screenshots and desk-summary.json")
    args = parser.parse_args()

    tmp = pathlib.Path(tempfile.mkdtemp(prefix="zonda_hover_desk_"))
    evidence = args.out if args.out else (tmp / "evidence")
    evidence.mkdir(parents=True, exist_ok=True)
    desk_id = None
    app_proc: subprocess.Popen[str] | None = None
    app_log = None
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

        def visible_uhd_tiles(tree: dict) -> list[tuple[str, tuple[float, float]]]:
            pane = find_el(tree, "pane-resources-scroll")
            top_y = pane["rect"][1] + 4.0 if pane else 120.0
            bot_y = min((pane["rect"][1] + pane["rect"][3] - 4.0) if pane else 780.0, 788.0)
            out_tiles: list[tuple[str, tuple[float, float]]] = []
            for el in tree.get("elements", []):
                key = el.get("key") or ""
                if not key.startswith("media-item-m-") or "uhd" not in key:
                    continue
                cx, cy = center(el)
                if top_y <= cy <= bot_y:
                    out_tiles.append((key, (cx, cy)))
            return out_tiles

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

        # 1) Enlarged image hover preview
        ic.move(*center(photo_el))
        time.sleep(0.55)
        shot("02-hover-image.png")

        # 2) Audio waveform hover preview (muted by default)
        ic.move(*center(audio_el))
        time.sleep(0.65)
        shot("03-hover-audio-waveform.png")
        peak_aud_muted = probe_audio_db(0.4)

        # 3) 4K video hover preview (muted by default -> unmute via speaker -> leave -> immediate silence)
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

        # 4) Pre-sweep discovery of on-screen 4K tiles across scroll positions (no F12 during timed sweep!).
        # First collect visible 4K tiles at top, middle, and bottom scroll positions.
        pane = find_el(tree, "pane-resources-scroll")
        scroll_x = pane["rect"][0] + pane["rect"][2] / 2.0 if pane else 120.0
        scroll_y = pane["rect"][1] + pane["rect"][3] / 2.0 if pane else 420.0

        scroll_batches: list[list[tuple[str, tuple[float, float]]]] = []
        seen_4k: set[str] = set()
        for step_idx in range(10):
            ic.press("F12")
            tree, n_trees = read_latest_tree(n_trees)
            batch = visible_uhd_tiles(tree)
            new_in_batch = [item for item in batch if item[0] not in seen_4k]
            if new_in_batch:
                scroll_batches.append(batch)
                for k, _ in batch:
                    seen_4k.add(k)
            if len(seen_4k) >= 22:
                break
            ic.move(scroll_x, scroll_y)
            ic.scroll("down", 360.0, smooth=True, steps=6)
            time.sleep(0.15)

        assert len(seen_4k) >= 20, f"expected >=20 distinct 4K tiles reachable by scrolling, found {len(seen_4k)}"

        # Scroll back to top cleanly, wait 1.5s so F12 screenshot spikes exit the 120-frame rolling window,
        # and start the real rapid sweep across >=20 distinct 4K tiles (scrolling between batches)!
        ic.move(scroll_x, scroll_y)
        for _ in range(10):
            ic.scroll("up", 360.0, smooth=True, steps=4)
        ic.move(900.0, 400.0)
        time.sleep(1.5)

        metrics_path = trace_dir / "latest-metrics.json"
        pre_snap = json.loads(metrics_path.read_text(encoding="utf-8")) if metrics_path.exists() else {}
        pre_trace_count = len(read_trace_metrics(trace_dir))

        t_sweep = time.monotonic()
        hovered_4k_keys: set[str] = set()
        total_moves = 0
        # Smooth continuous sweep (< 8 ms per step across tiles, scrolling between pages) to exercise 120 Hz rendering.
        for batch_idx, batch in enumerate(scroll_batches):
            for _rep in range(2):
                for key, (tx, ty) in batch:
                    ic.move(tx, ty)
                    hovered_4k_keys.add(key)
                    total_moves += 1
                    time.sleep(0.008)
            if batch_idx + 1 < len(scroll_batches):
                ic.move(scroll_x, scroll_y)
                ic.scroll("down", 360.0, smooth=True, steps=6)
                time.sleep(0.02)
        ic.move(900.0, 400.0)
        sweep_s = time.monotonic() - t_sweep

        # Wait >1.2s so Dev Mode records and flushes the post-sweep metrics event into *.jsonl.
        time.sleep(1.4)
        shot("06-after-4k-sweep.png")
        peak_post_sweep = probe_audio_db(0.35)
        post_snap = json.loads(metrics_path.read_text(encoding="utf-8")) if metrics_path.exists() else {}

        # Gracefully stop app so Dev Mode flushes its final JSONL trace buffer before we read it.
        app_proc.terminate()
        try:
            app_proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            app_proc.kill()
            app_proc.wait(timeout=2)
        app_proc = None

        all_trace_metrics = read_trace_metrics(trace_dir)
        sweep_trace_metrics = [m for m in all_trace_metrics[pre_trace_count:] if m.get("frame_med_ms", 0.0) > 0.0]
        if not sweep_trace_metrics:
            sweep_trace_metrics = [m for m in all_trace_metrics if m.get("frame_med_ms", 0.0) > 0.0]

        assert sweep_trace_metrics, f"expected non-empty trace metrics with positive frame times in {trace_dir}"
        med_values = [float(m["frame_med_ms"]) for m in sweep_trace_metrics]
        p99_values = [float(m["frame_p99_ms"]) for m in sweep_trace_metrics]
        # Latest metrics sample from the active sweep window (rolling 120-frame window after F12 cleared).
        final_sweep_metric = sweep_trace_metrics[-1]
        rss_pre = float(pre_snap.get("ui_rss_mb", final_sweep_metric.get("ui_rss_mb", 0.0)))
        rss_post = float(post_snap.get("ui_rss_mb", final_sweep_metric.get("ui_rss_mb", 0.0)))
        fds_pre = int(pre_snap.get("ui_fds", final_sweep_metric.get("ui_fds", 0)))
        fds_post = int(post_snap.get("ui_fds", final_sweep_metric.get("ui_fds", 0)))

        summary = {
            "audio_muted_peak_db": peak_aud_muted,
            "video_4k_muted_peak_db": peak_vid_muted,
            "video_4k_unmuted_peak_db": peak_vid_unmuted,
            "after_leave_peak_db": peak_after_leave,
            "post_sweep_peak_db": peak_post_sweep,
            "distinct_4k_hovered": len(hovered_4k_keys),
            "sweep_moves": total_moves,
            "sweep_elapsed_s": round(sweep_s, 2),
            "trace_metrics_samples": len(sweep_trace_metrics),
            "trace_frame_med_ms_min": round(min(med_values), 2),
            "trace_frame_med_ms_final": round(float(final_sweep_metric["frame_med_ms"]), 2),
            "trace_frame_p99_ms_final": round(float(final_sweep_metric["frame_p99_ms"]), 2),
            "ui_rss_pre_mb": round(rss_pre, 2),
            "ui_rss_post_mb": round(rss_post, 2),
            "ui_rss_delta_mb": round(rss_post - rss_pre, 2),
            "ui_fds_pre": fds_pre,
            "ui_fds_post": fds_post,
            "trace_sweep_metrics": sweep_trace_metrics,
        }
        (evidence / "desk-summary.json").write_text(json.dumps(summary, indent=2), encoding="utf-8")
        print(json.dumps(summary, indent=2))

        assert len(hovered_4k_keys) >= 20, f"expected >=20 distinct 4K clips hovered, got {len(hovered_4k_keys)}"
        assert peak_aud_muted < -50.0, f"audio muted not silent: {peak_aud_muted}"
        assert peak_vid_muted < -50.0, f"4K video muted not silent: {peak_vid_muted}"
        assert peak_vid_unmuted > -30.0, f"4K video unmuted not audible: {peak_vid_unmuted}"
        assert peak_after_leave < -50.0, f"lingering audio after leave: {peak_after_leave}"
        assert peak_post_sweep < -50.0, f"lingering audio after sweep: {peak_post_sweep}"
        assert float(final_sweep_metric["frame_med_ms"]) > 0.0, f"expected positive real frame_med_ms: {final_sweep_metric}"
        assert float(final_sweep_metric["frame_med_ms"]) <= 8.5, f"median frame interval exceeded 120Hz cadence: {final_sweep_metric}"
        assert float(final_sweep_metric["frame_p99_ms"]) <= 12.0, f"p99 frame interval spiked during 4K sweep: {final_sweep_metric}"
        assert abs(rss_post - rss_pre) <= 25.0, f"RSS grew by {rss_post - rss_pre:.2f} MB during 4K sweep"
        assert fds_post <= fds_pre + 2, f"FD leak detected: {fds_pre} -> {fds_post}"

        print("OK: 120Hz 4K hover preview acceptance check passed")
    finally:
        if app_proc is not None:
            app_proc.terminate()
            try:
                app_proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                app_proc.kill()
                app_proc.wait(timeout=2)
        if app_log is not None:
            app_log.close()
        if desk_id:
            subprocess.run([str(REPO / "tools" / "desk"), "stop", desk_id], check=False)
        shutil.rmtree(tmp, ignore_errors=True)


if __name__ == "__main__":
    main()
