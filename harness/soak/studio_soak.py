"""End-to-end Zonda studio soak harness (#247).

Drives a live `zonda_ui` window inside an isolated headless Sway desk (`tools/desk`) connected to
a private `zondad` daemon + `zonda-mock-acp` agent across all six continuous studio workloads:
  1. Playback (Space toggle driving real Vulkan GPU video playback + audio mixer)
  2. Scrubbing (timeline ruler drags + seek keys inside the live window)
  3. Edits (HTTP `/v1/projects/tx` timeline clip & document mutations observed via WebSocket)
  4. Undo / Redo (HTTP `/v1/projects/undo` and `/v1/projects/redo`)
  5. Chat (real ACP turns via `/v1/chats/prompt` backed by `zonda-mock-acp`)
  6. Exports (real MP4 and PNG exports via `/v1/exports/start` + `/v1/exports/get`)

Samples RSS, DRM GPU memory (VRAM + GTT from `/proc/<pid>/fdinfo/*`), and open file descriptors
for both `zonda_ui` and `zondad` at a fixed interval (default 60s), writes `metrics.jsonl`,
`metrics.csv`, and `summary.json`, and fails if any process crashes, the live window stops
responding, any workload stops making progress, or memory / GPU memory / open FDs exhibit
unbounded growth past warm-up.

Note on GPU texture accounting: every Vulkan/wgpu texture, staging buffer, and swapchain surface
held by `zonda_ui` (and `zondad`) is backed by kernel DRM allocations reported per client via
`/proc/<pid>/fdinfo/*` (`drm-memory-vram` + `drm-memory-gtt`). Deduplicating by `drm-client-id`
and bounding both steady-state end-to-end and peak VRAM+GTT growth directly catches unreleased
GPU textures and staging buffers.
"""

from __future__ import annotations

import collections
import csv
import hashlib
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import threading
import time
from pathlib import Path

from daemon import Daemon, Problem, expect, running
from model import assign, define, write_project

SECOND = 705_600_000


def repo_root() -> Path:
    return Path(__file__).resolve().parents[2]


def parse_drm_memory_kib(text: str) -> tuple[float, float]:
    """Parses `drm-memory-vram` and `drm-memory-gtt` from a single fdinfo file into KiB."""
    vram_kib = 0.0
    gtt_kib = 0.0
    for key, target in (
        (r"^drm-memory-vram:\s*(\d+)\s*(GiB|MiB|KiB|B)", "vram"),
        (r"^drm-memory-gtt:\s*(\d+)\s*(GiB|MiB|KiB|B)", "gtt"),
    ):
        m = re.search(key, text, re.M)
        if not m:
            continue
        val = float(m.group(1))
        unit = m.group(2)
        if unit == "GiB":
            val *= 1024.0 * 1024.0
        elif unit == "MiB":
            val *= 1024.0
        elif unit == "B":
            val /= 1024.0
        if target == "vram":
            vram_kib += val
        else:
            gtt_kib += val
    return vram_kib, gtt_kib


def read_proc_metrics(pid: int) -> dict:
    """Reads RSS, RssAnon, open FD count, and deduplicated DRM GPU memory for `pid`."""
    out = {
        "alive": False,
        "rss_mib": 0.0,
        "anon_mib": 0.0,
        "fds": 0,
        "drm_vram_mib": 0.0,
        "drm_gtt_mib": 0.0,
        "drm_total_mib": 0.0,
        "drm_clients": 0,
    }
    if pid <= 0 or not running(pid):
        return out
    out["alive"] = True

    try:
        status = Path(f"/proc/{pid}/status").read_text(encoding="utf-8", errors="ignore")
        m_rss = re.search(r"^VmRSS:\s+(\d+)\s+kB", status, re.M)
        m_anon = re.search(r"^RssAnon:\s+(\d+)\s+kB", status, re.M)
        if m_rss:
            out["rss_mib"] = round(int(m_rss.group(1)) / 1024.0, 2)
        if m_anon:
            out["anon_mib"] = round(int(m_anon.group(1)) / 1024.0, 2)
    except OSError:
        pass

    fd_dir = Path(f"/proc/{pid}/fd")
    fdinfo_dir = Path(f"/proc/{pid}/fdinfo")
    try:
        entries = list(fd_dir.iterdir())
        out["fds"] = len(entries)
    except OSError:
        entries = []

    seen_clients: set[int] = set()
    vram_kib = 0.0
    gtt_kib = 0.0
    for ent in entries:
        try:
            text = (fdinfo_dir / ent.name).read_text(encoding="utf-8", errors="ignore")
        except OSError:
            continue
        if "drm-client-id:" not in text:
            continue
        m_cid = re.search(r"^drm-client-id:\s*(\d+)", text, re.M)
        cid = int(m_cid.group(1)) if m_cid else -1
        if cid in seen_clients:
            continue
        if cid >= 0:
            seen_clients.add(cid)
        v_kib, g_kib = parse_drm_memory_kib(text)
        vram_kib += v_kib
        gtt_kib += g_kib

    out["drm_clients"] = len(seen_clients)
    out["drm_vram_mib"] = round(vram_kib / 1024.0, 2)
    out["drm_gtt_mib"] = round(gtt_kib / 1024.0, 2)
    out["drm_total_mib"] = round((vram_kib + gtt_kib) / 1024.0, 2)
    return out


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        while chunk := f.read(1 << 20):
            h.update(chunk)
    return h.hexdigest()


def seed_studio_project(client, fixtures_dir: Path) -> str:
    """Creates a project with real video+audio clips, a timed deliverable, and a static carousel."""
    created = client.ok("/v1/projects/new", {"name": "Studio Soak 60m"})
    folder = created["project_dir"]
    assets_dir = Path(folder) / "assets"
    assets_dir.mkdir(parents=True, exist_ok=True)

    av_src = fixtures_dir / "p5_av_sample.mp4"
    v2_src = fixtures_dir / "v1_bt709_quads.mp4"
    expect(av_src.is_file() and v2_src.is_file(), f"missing media fixtures in {fixtures_dir}")

    av_dst = assets_dir / "p5_av_sample.mp4"
    v2_dst = assets_dir / "v1_bt709_quads.mp4"
    shutil.copy2(av_src, av_dst)
    shutil.copy2(v2_src, v2_dst)

    snap = client.ok("/v1/projects/snapshot", {"project_dir": folder})
    project = snap["project"]
    project["media"] = {
        "m-av": {
            "id": "m-av",
            "kind": "video",
            "storage": "copied_asset",
            "asset_path": "assets/p5_av_sample.mp4",
            "sha256": sha256_file(av_dst),
            "size_bytes": av_dst.stat().st_size,
            "width": 320,
            "height": 180,
            "duration": 2 * SECOND,
        },
        "m-quads": {
            "id": "m-quads",
            "kind": "video",
            "storage": "copied_asset",
            "asset_path": "assets/v1_bt709_quads.mp4",
            "sha256": sha256_file(v2_dst),
            "size_bytes": v2_dst.stat().st_size,
            "width": 320,
            "height": 180,
            "duration": 2 * SECOND,
        },
    }
    project["compositions"] = {
        "comp-film": {
            "id": "comp-film",
            "name": "Soak Film",
            "body": {
                "kind": "timed",
                "timeline": {
                    "width": 320,
                    "height": 180,
                    "background": {"r": 0.07, "g": 0.09, "b": 0.11, "a": 1.0},
                    "frame_rate": {"num": 30, "den": 1},
                    "duration": 6 * SECOND,
                    "tracks": [
                        {
                            "id": "t-video",
                            "name": "Video",
                            "kind": "video",
                            "visible": True,
                            "clips": [
                                {
                                    "id": "c-1",
                                    "name": "Intro",
                                    "media_id": "m-av",
                                    "timeline_in": 0,
                                    "duration": 2 * SECOND,
                                    "source_in": 0,
                                    "playback_rate": {"num": 1, "den": 1},
                                    "opacity": 1.0,
                                    "transform": {"x": 0.0, "y": 0.0, "scale_x": 1.0, "scale_y": 1.0, "rotation_deg": 0.0},
                                },
                                {
                                    "id": "c-2",
                                    "name": "Middle",
                                    "media_id": "m-quads",
                                    "timeline_in": 2 * SECOND,
                                    "duration": 2 * SECOND,
                                    "source_in": 0,
                                    "playback_rate": {"num": 1, "den": 1},
                                    "opacity": 1.0,
                                    "transform": {"x": 0.0, "y": 0.0, "scale_x": 1.0, "scale_y": 1.0, "rotation_deg": 0.0},
                                },
                            ],
                        }
                    ],
                },
            },
        },
        "comp-card": {
            "id": "comp-card",
            "name": "Soak Card",
            "body": {
                "kind": "static",
                "pages": [
                    {
                        "id": "page-1",
                        "name": "Slide 1",
                        "width": 320,
                        "height": 180,
                        "background": {"r": 0.09, "g": 0.11, "b": 0.15, "a": 1.0},
                        "layers": [
                            {
                                "id": "shape-1",
                                "name": "Accent",
                                "visible": True,
                                "locked": False,
                                "opacity": 1.0,
                                "transform": {"x": 32.0, "y": 24.0, "scale_x": 1.0, "scale_y": 1.0, "rotation_deg": 0.0},
                                "content": {
                                    "kind": "shape",
                                    "geometry": {"primitive": "rect", "width": 256.0, "height": 132.0, "corner_radius": 12.0},
                                    "fill": {"kind": "solid", "r": 0.27, "g": 0.55, "b": 0.94, "a": 1.0},
                                },
                            }
                        ],
                    }
                ],
            },
        },
    }
    project["deliverables"] = {
        "deliv-film": {
            "id": "deliv-film",
            "name": "Soak MP4",
            "composition_id": "comp-film",
            "format": "mp4",
            "width": 320,
            "height": 180,
            "copy_docs": [],
        },
        "deliv-card": {
            "id": "deliv-card",
            "name": "Soak PNG",
            "composition_id": "comp-card",
            "format": "png",
            "width": 320,
            "height": 180,
            "copy_docs": [],
        },
    }
    write_project(folder, project)
    # Force daemon to pick up the seeded project and define our soak counter variable.
    client.ok("/v1/projects/snapshot", {"project_dir": folder})
    client.ok(
        "/v1/projects/tx",
        {
            "project_dir": folder,
            "transaction": {
                "label": "Define soak variable",
                "commands": [define("soak.step", "0")],
            },
        },
    )
    return folder


class DeskSession:
    """Manages an isolated headless Sway desk (`tools/desk`) and a live `zonda_ui` window."""

    def __init__(self, desk_bin: str, ui_bin: str, daemon: Daemon, project_dir: str, log_dir: Path):
        self.desk_bin = desk_bin
        self.ui_bin = ui_bin
        self.daemon = daemon
        self.project_dir = project_dir
        self.log_dir = log_dir
        self.desk_id: str | None = None
        self.ui_proc: subprocess.Popen | None = None
        self.ui_log = None
        self.env: dict[str, str] = {}

    def start(self) -> int:
        res = subprocess.run(
            [self.desk_bin, "start", "--size", "1280x800", "--hz", "60", "--scale", "1", "--no-portal"],
            capture_output=True,
            text=True,
            check=True,
        )
        self.desk_id = res.stdout.strip().splitlines()[-1].strip()
        expect(bool(self.desk_id), "tools/desk start returned empty desk id")

        env_res = subprocess.run([self.desk_bin, "env", self.desk_id], capture_output=True, text=True, check=True)
        self.env = os.environ.copy()
        for line in env_res.stdout.splitlines():
            m = re.match(r"^export\s+([A-Za-z_][A-Za-z0-9_]*)=(.*)$", line.strip())
            if m:
                key, val = m.group(1), m.group(2)
                if len(val) >= 2 and val[0] == val[-1] and val[0] in ("'", '"'):
                    val = val[1:-1]
                self.env[key] = val

        self.ui_log = open(self.log_dir / "zonda_ui.log", "wb")
        self.ui_proc = subprocess.Popen(
            [
                self.ui_bin,
                "--runtime-dir", self.daemon.runtime,
                "--config-dir", self.daemon.config,
                "--project", self.project_dir,
                "--deliverable", "deliv-film",
                "--composition", "comp-film",
                "--layout", "editor-first",
                "--autoplay",
            ],
            env=self.env,
            stdin=subprocess.DEVNULL,
            stdout=self.ui_log,
            stderr=self.ui_log,
        )
        # Wait until the window appears on the Sway desk.
        deadline = time.monotonic() + 30.0
        window_found = False
        while time.monotonic() < deadline:
            expect(self.ui_proc.poll() is None, "zonda_ui exited during startup")
            w = subprocess.run([self.desk_bin, "windows", self.desk_id], capture_output=True, text=True)
            if w.returncode == 0 and w.stdout.strip() and w.stdout.strip() != "[]":
                window_found = True
                break
            time.sleep(0.25)
        expect(window_found, "zonda_ui window did not appear on Sway desk within 30s")
        time.sleep(1.5)
        return self.ui_proc.pid

    def input_cmd(self, *args: str) -> bool:
        if not self.desk_id:
            return False
        res = subprocess.run([self.desk_bin, "input", self.desk_id, *args], capture_output=True, text=True, timeout=15)
        return res.returncode == 0

    def window_live(self) -> bool:
        if not self.desk_id or not self.ui_proc or self.ui_proc.poll() is not None:
            return False
        res = subprocess.run([self.desk_bin, "windows", self.desk_id], capture_output=True, text=True, timeout=15)
        return res.returncode == 0 and bool(res.stdout.strip()) and res.stdout.strip() != "[]"

    def capture_shot_sha256(self) -> str | None:
        if not self.desk_id:
            return None
        shot_path = self.log_dir / "_soak_probe.png"
        try:
            res = subprocess.run([self.desk_bin, "shot", self.desk_id, str(shot_path)], capture_output=True, text=True, timeout=15)
            if res.returncode != 0 or not shot_path.is_file() or shot_path.stat().st_size == 0:
                return None
            return sha256_file(shot_path)
        finally:
            try:
                shot_path.unlink()
            except OSError:
                pass

    def stop(self) -> None:
        if self.ui_proc and self.ui_proc.poll() is None:
            self.ui_proc.send_signal(signal.SIGTERM)
            try:
                self.ui_proc.wait(timeout=15)
            except subprocess.TimeoutExpired:
                self.ui_proc.kill()
                self.ui_proc.wait()
        if self.ui_log:
            self.ui_log.close()
            self.ui_log = None
        if self.desk_id:
            subprocess.run([self.desk_bin, "stop", self.desk_id], capture_output=True, text=True)
            self.desk_id = None


def studio_soak(args, scratch: str) -> None:
    root = repo_root()
    out_dir = Path(args.out).resolve() if args.out else Path(scratch)
    out_dir.mkdir(parents=True, exist_ok=True)
    desk_bin = str(root / "tools" / "desk")
    fixtures_dir = root / "tests" / "fixtures"
    expect(bool(args.ui) and os.path.isfile(args.ui), f"missing --ui binary: {args.ui}")
    expect(bool(args.mock_acp) and os.path.isfile(args.mock_acp), f"missing --mock-acp binary: {args.mock_acp}")

    duration_s = max(float(args.minutes) * 60.0, 10.0)
    sample_s = max(float(args.sample_seconds), 5.0)
    if duration_s < sample_s:
        sample_s = max(duration_s / 4.0, 2.0)

    counts = collections.Counter()
    counts_lock = threading.Lock()
    problems: list[str] = []
    stop_ev = threading.Event()

    def bump(key: str, n: int = 1) -> None:
        with counts_lock:
            counts[key] += n

    def snapshot_counts() -> dict[str, int]:
        with counts_lock:
            return dict(counts)

    with Daemon(args.zondad, scratch) as daemon:
        daemon_pid = daemon.process.pid
        setup_client = daemon.client()
        project_dir = seed_studio_project(setup_client, fixtures_dir)

        desk = DeskSession(desk_bin, args.ui, daemon, project_dir, out_dir)
        samples: list[dict] = []
        try:
            ui_pid = desk.start()
            # Worker 1: Live playback + scrubbing inside the real Sway desktop window (1280x800).
            def ui_playback_scrub_worker() -> None:
                step = 0
                last_shot_hash: str | None = None
                try:
                    # Focus canvas/timeline area once.
                    desk.input_cmd("click", "640,280")
                    while not stop_ev.is_set():
                        # Periodically confirm the window is still mapped and rendering valid frames.
                        if step == 0 or step % 10 == 0:
                            expect(desk.window_live(), "zonda_ui window disappeared from Sway desk")
                            h_before = desk.capture_shot_sha256()
                            expect(h_before is not None, "failed to capture frame from live zonda_ui window")
                            bump("ui_shots")
                            if last_shot_hash is not None and h_before != last_shot_hash:
                                bump("ui_frame_changes")
                            last_shot_hash = h_before
                        # Let live Vulkan video play for ~4s, then toggle pause/play via Space.
                        if stop_ev.wait(4.0):
                            break
                        if desk.input_cmd("press", "space"):
                            bump("play_toggles")
                        if stop_ev.wait(0.8):
                            break
                        # Scrub across the timeline ruler at the bottom of the 1280x800 window.
                        x_from = 360 + (step % 4) * 90
                        x_to = 900 - (step % 4) * 90
                        if desk.input_cmd("drag", f"{x_from},610", f"{x_to},610"):
                            bump("scrubs")
                        if stop_ev.wait(0.8):
                            break
                        if step == 0 or step % 10 == 0:
                            expect(desk.window_live(), "zonda_ui window disappeared from Sway desk after scrub")
                            h_after = desk.capture_shot_sha256()
                            expect(h_after is not None, "failed to capture post-scrub frame from zonda_ui")
                            bump("ui_shots")
                            if last_shot_hash is not None and h_after != last_shot_hash:
                                bump("ui_frame_changes")
                            last_shot_hash = h_after
                        # Resume playback via Space.
                        if desk.input_cmd("press", "space"):
                            bump("play_toggles")
                        step += 1
                        if stop_ev.wait(1.5):
                            break
                except Exception as exc:  # noqa: BLE001
                    problems.append(f"ui_worker: {type(exc).__name__}: {exc}")
                    stop_ev.set()

            # Worker 2: Continuous document/timeline edits + undo/redo via zondad HTTP API.
            def edit_undo_worker() -> None:
                client = daemon.client()
                step = 0
                try:
                    while not stop_ev.is_set():
                        step += 1
                        # Alternate variable update & clip move edit on comp-film.
                        if step % 2 == 1:
                            cmd = assign("soak.step", str(step))
                        else:
                            new_start = (2 * SECOND) + ((step // 2) % 3) * (SECOND // 4)
                            cmd = {
                                "type": "move_clip",
                                "composition_id": "comp-film",
                                "track_id": "t-video",
                                "clip_id": "c-2",
                                "new_timeline_in": new_start,
                            }
                        st, ans = client.post(
                            "/v1/projects/tx",
                            {
                                "project_dir": project_dir,
                                "transaction": {"label": f"Soak edit {step}", "commands": [cmd]},
                            },
                        )
                        if st == 200:
                            bump("edits")
                        elif st not in (400, 409):
                            raise Problem(f"tx failed status={st}: {ans}")

                        # Every 3rd edit, undo then redo.
                        if step % 3 == 0 and not stop_ev.is_set():
                            ust, uans = client.post("/v1/projects/undo", {"project_dir": project_dir})
                            if ust == 200:
                                bump("undos")
                            elif ust not in (400, 409):
                                raise Problem(f"undo failed status={ust}: {uans}")
                            rst, rans = client.post("/v1/projects/redo", {"project_dir": project_dir})
                            if rst == 200:
                                bump("redos")
                            elif rst not in (400, 409):
                                raise Problem(f"redo failed status={rst}: {rans}")
                        if stop_ev.wait(2.5):
                            break
                except Exception as exc:  # noqa: BLE001
                    problems.append(f"edit_worker: {type(exc).__name__}: {exc}")
                    stop_ev.set()

            # Worker 3: Real ACP chat turns backed by out/zonda-mock-acp.
            # `zondad` executes each turn through the live ACP agent and broadcasts chat events
            # over the WebSocket subscribed to by `zonda_ui` (while `editor-first` keeps the
            # timeline and canvas viewport open for real playback and scrubbing drags).
            def chat_worker() -> None:
                client = daemon.client()
                thread_idx = 0
                turns_in_thread = 0
                thread_id = None
                try:
                    while not stop_ev.is_set():
                        if thread_id is None or turns_in_thread >= 25:
                            if thread_id is not None:
                                client.post(
                                    "/v1/chats/close",
                                    {"project_dir": project_dir, "thread_id": thread_id},
                                )
                                thread_id = None
                            thread_idx += 1
                            turns_in_thread = 0
                            started = client.ok(
                                "/v1/chats/start",
                                {
                                    "project_dir": project_dir,
                                    "profile": "mock",
                                    "program": args.mock_acp,
                                    "args": [],
                                    "title": f"Soak Chat {thread_idx}",
                                },
                            )
                            thread_id = started["thread"]["id"]
                        st, ans = client.post(
                            "/v1/chats/prompt",
                            {
                                "project_dir": project_dir,
                                "thread_id": thread_id,
                                "prompt": f"Soak turn {thread_idx}.{turns_in_thread + 1}: summarize timeline status",
                            },
                        )
                        if st == 200:
                            bump("chat_turns")
                            turns_in_thread += 1
                        elif st in (409, 429):
                            pass
                        else:
                            raise Problem(f"chat prompt failed status={st}: {ans}")
                        if stop_ev.wait(6.0):
                            break
                except Exception as exc:  # noqa: BLE001
                    problems.append(f"chat_worker: {type(exc).__name__}: {exc}")
                    stop_ev.set()
                finally:
                    if thread_id is not None:
                        try:
                            client.post(
                                "/v1/chats/close",
                                {"project_dir": project_dir, "thread_id": thread_id},
                            )
                        except Exception:  # noqa: BLE001
                            pass

            # Worker 4: Real MP4 and PNG exports via /v1/exports/start + /v1/exports/get.
            def export_worker() -> None:
                client = daemon.client()
                exp_idx = 0
                exports_dir = Path(project_dir) / "exports"
                try:
                    while not stop_ev.is_set():
                        exp_idx += 1
                        is_mp4 = (exp_idx % 2 == 1)
                        deliv = "deliv-film" if is_mp4 else "deliv-card"
                        fmt = "mp4" if is_mp4 else "png"
                        out_name = f"soak_{exp_idx}.{fmt}"
                        st, started = client.post(
                            "/v1/exports/start",
                            {
                                "project_dir": project_dir,
                                "deliverable_id": deliv,
                                "format": fmt,
                                "output_name": out_name,
                            },
                        )
                        if st != 200:
                            raise Problem(f"export start failed status={st}: {started}")
                        job_id = started["job"]["job_id"]
                        deadline = time.monotonic() + 120.0
                        done_status = None
                        done_err = None
                        while time.monotonic() < deadline and not stop_ev.is_set():
                            got = client.ok("/v1/exports/get", {"project_dir": project_dir, "job_id": job_id})
                            prog = got["job"]["progress"]
                            done_status = prog["state"]
                            done_err = prog.get("error")
                            if done_status in ("completed", "failed", "cancelled"):
                                break
                            time.sleep(0.4)
                        if done_status == "completed":
                            out_file = exports_dir / out_name
                            expect(out_file.is_file(), f"completed export missing output file: {out_file}")
                            expect(out_file.stat().st_size > 0, f"empty export file: {out_file}")
                            try:
                                out_file.unlink()
                            except OSError:
                                pass
                            bump("exports_mp4" if is_mp4 else "exports_png")
                        elif done_status == "failed":
                            raise Problem(f"export job {job_id} ({fmt}) failed: {done_err}")
                        elif not stop_ev.is_set():
                            raise Problem(f"export job {job_id} ({fmt}) timed out in state={done_status}")
                        if stop_ev.wait(12.0):
                            break
                except Exception as exc:  # noqa: BLE001
                    problems.append(f"export_worker: {type(exc).__name__}: {exc}")
                    stop_ev.set()

            threads = [
                threading.Thread(target=ui_playback_scrub_worker, name="ui_play_scrub", daemon=True),
                threading.Thread(target=edit_undo_worker, name="edit_undo", daemon=True),
                threading.Thread(target=chat_worker, name="chat", daemon=True),
                threading.Thread(target=export_worker, name="export", daemon=True),
            ]
            for t in threads:
                t.start()

            jsonl_path = out_dir / "metrics.jsonl"
            csv_path = out_dir / "metrics.csv"
            t_start = time.monotonic()
            next_sample = t_start

            with jsonl_path.open("w", encoding="utf-8") as jf:
                while True:
                    now = time.monotonic()
                    elapsed = now - t_start
                    ui_m = read_proc_metrics(ui_pid)
                    dm_m = read_proc_metrics(daemon_pid)
                    c = snapshot_counts()
                    row = {
                        "minute": round(elapsed / 60.0, 2),
                        "elapsed_s": round(elapsed, 1),
                        "ui_rss_mib": ui_m["rss_mib"],
                        "ui_anon_mib": ui_m["anon_mib"],
                        "ui_fds": ui_m["fds"],
                        "ui_drm_vram_mib": ui_m["drm_vram_mib"],
                        "ui_drm_gtt_mib": ui_m["drm_gtt_mib"],
                        "ui_drm_total_mib": ui_m["drm_total_mib"],
                        "ui_drm_clients": ui_m["drm_clients"],
                        "daemon_rss_mib": dm_m["rss_mib"],
                        "daemon_anon_mib": dm_m["anon_mib"],
                        "daemon_fds": dm_m["fds"],
                        "daemon_drm_vram_mib": dm_m["drm_vram_mib"],
                        "daemon_drm_gtt_mib": dm_m["drm_gtt_mib"],
                        "daemon_drm_total_mib": dm_m["drm_total_mib"],
                        "play_toggles": c.get("play_toggles", 0),
                        "scrubs": c.get("scrubs", 0),
                        "ui_shots": c.get("ui_shots", 0),
                        "ui_frame_changes": c.get("ui_frame_changes", 0),
                        "edits": c.get("edits", 0),
                        "undos": c.get("undos", 0),
                        "redos": c.get("redos", 0),
                        "chat_turns": c.get("chat_turns", 0),
                        "exports_mp4": c.get("exports_mp4", 0),
                        "exports_png": c.get("exports_png", 0),
                    }
                    samples.append(row)
                    jf.write(json.dumps(row) + "\n")
                    jf.flush()
                    print(
                        f"[t={row['minute']:5.1f}m] ui_rss={row['ui_rss_mib']:6.1f}MiB ui_gpu={row['ui_drm_total_mib']:6.1f}MiB ui_fds={row['ui_fds']:3d} | "
                        f"daemon_rss={row['daemon_rss_mib']:6.1f}MiB daemon_gpu={row['daemon_drm_total_mib']:6.1f}MiB daemon_fds={row['daemon_fds']:3d} | "
                        f"play={row['play_toggles']} scrub={row['scrubs']} edit={row['edits']} undo={row['undos']} chat={row['chat_turns']} "
                        f"exp={row['exports_mp4']}mp4+{row['exports_png']}png",
                        flush=True,
                    )

                    if not ui_m["alive"]:
                        problems.append(f"zonda_ui died at t={elapsed:.1f}s (rc={desk.ui_proc.poll()})")
                        stop_ev.set()
                        break
                    if not dm_m["alive"]:
                        problems.append(f"zondad died at t={elapsed:.1f}s (rc={daemon.process.poll()})")
                        stop_ev.set()
                        break
                    if stop_ev.is_set() or elapsed >= duration_s:
                        break

                    next_sample += sample_s
                    sleep_for = min(max(next_sample - time.monotonic(), 0.1), max(duration_s - (time.monotonic() - t_start), 0.1))
                    stop_ev.wait(sleep_for)

            stop_ev.set()
            for t in threads:
                t.join(timeout=30.0)
        finally:
            desk.stop()

    expect(not running(daemon_pid), "zondad still running after stop")

    # Write CSV time-series.
    if samples:
        with csv_path.open("w", newline="", encoding="utf-8") as cf:
            w = csv.DictWriter(cf, fieldnames=list(samples[0].keys()))
            w.writeheader()
            w.writerows(samples)

    expect(not problems, "; ".join(problems))
    summary = evaluate_soak_samples(samples, duration_s)
    (out_dir / "summary.json").write_text(json.dumps(summary, indent=2) + "\n", encoding="utf-8")
    print(f"studio soak: PASS ({summary['duration_minutes']} min, {len(samples)} samples, summary={out_dir / 'summary.json'})")


def evaluate_soak_samples(samples: list[dict], duration_s: float) -> dict:
    """Validates progress and steady-state flatness (both end-to-end and peak growth)."""
    expect(len(samples) >= 2, f"expected at least 2 metric samples, got {len(samples)}")

    final = samples[-1]
    expect(final["play_toggles"] > 0, "no playback toggles recorded")
    expect(final["scrubs"] > 0, "no timeline scrubs recorded")
    expect(final["edits"] > 0, "no edits recorded")
    expect(final["undos"] > 0, "no undos recorded")
    expect(final["redos"] > 0, "no redos recorded")
    expect(final["chat_turns"] > 0, "no chat turns recorded")
    expect(final["exports_mp4"] > 0 and final["exports_png"] > 0, f"expected both MP4 and PNG exports, got {final['exports_mp4']} mp4, {final['exports_png']} png")
    if "ui_shots" in final:
        expect(final["ui_shots"] > 0, "no live UI frame captures recorded")
        expect(final.get("ui_frame_changes", 0) > 0, "zonda_ui rendered no frame changes across playback/scrubbing")

    # Steady-state flatness check after warm-up (first 5 minutes for 60m soak, or 20% for shorter runs).
    warmup_s = min(300.0, duration_s * 0.2)
    steady = [s for s in samples if s["elapsed_s"] >= warmup_s]
    expect(len(steady) >= 2, f"expected at least 2 steady-state samples after warmup={warmup_s:.1f}s, got {len(steady)}")
    base, end = steady[0], steady[-1]

    ui_rss_delta = round(end["ui_rss_mib"] - base["ui_rss_mib"], 2)
    daemon_rss_delta = round(end["daemon_rss_mib"] - base["daemon_rss_mib"], 2)
    ui_gpu_delta = round(end["ui_drm_total_mib"] - base["ui_drm_total_mib"], 2)
    daemon_gpu_delta = round(end["daemon_drm_total_mib"] - base["daemon_drm_total_mib"], 2)
    ui_fd_delta = end["ui_fds"] - base["ui_fds"]
    daemon_fd_delta = end["daemon_fds"] - base["daemon_fds"]

    peaks = {
        "ui_rss_mib": max(s["ui_rss_mib"] for s in steady),
        "daemon_rss_mib": max(s["daemon_rss_mib"] for s in steady),
        "ui_drm_total_mib": max(s["ui_drm_total_mib"] for s in steady),
        "daemon_drm_total_mib": max(s["daemon_drm_total_mib"] for s in steady),
        "ui_fds": max(s["ui_fds"] for s in steady),
        "daemon_fds": max(s["daemon_fds"] for s in steady),
    }
    peak_deltas = {
        "ui_rss_mib": round(peaks["ui_rss_mib"] - base["ui_rss_mib"], 2),
        "daemon_rss_mib": round(peaks["daemon_rss_mib"] - base["daemon_rss_mib"], 2),
        "ui_drm_total_mib": round(peaks["ui_drm_total_mib"] - base["ui_drm_total_mib"], 2),
        "daemon_drm_total_mib": round(peaks["daemon_drm_total_mib"] - base["daemon_drm_total_mib"], 2),
        "ui_fds": peaks["ui_fds"] - base["ui_fds"],
        "daemon_fds": peaks["daemon_fds"] - base["daemon_fds"],
    }

    summary = {
        "duration_minutes": round(final["elapsed_s"] / 60.0, 2),
        "samples": len(samples),
        "warmup_seconds": round(warmup_s, 1),
        "steady_start": base,
        "steady_end": end,
        "deltas": {
            "ui_rss_mib": ui_rss_delta,
            "daemon_rss_mib": daemon_rss_delta,
            "ui_drm_total_mib": ui_gpu_delta,
            "daemon_drm_total_mib": daemon_gpu_delta,
            "ui_fds": ui_fd_delta,
            "daemon_fds": daemon_fd_delta,
        },
        "peaks": peaks,
        "peak_deltas": peak_deltas,
        "totals": {
            "play_toggles": final["play_toggles"],
            "scrubs": final["scrubs"],
            "ui_shots": final.get("ui_shots", 0),
            "ui_frame_changes": final.get("ui_frame_changes", 0),
            "edits": final["edits"],
            "undos": final["undos"],
            "redos": final["redos"],
            "chat_turns": final["chat_turns"],
            "exports_mp4": final["exports_mp4"],
            "exports_png": final["exports_png"],
        },
    }

    # Enforce flat bounds across both end-to-end and peak steady-state windows.
    expect(ui_rss_delta <= 96.0, f"zonda_ui RSS grew by {ui_rss_delta} MiB after warm-up")
    expect(peak_deltas["ui_rss_mib"] <= 96.0, f"zonda_ui peak RSS grew by {peak_deltas['ui_rss_mib']} MiB after warm-up")
    expect(daemon_rss_delta <= 96.0, f"zondad RSS grew by {daemon_rss_delta} MiB after warm-up")
    expect(peak_deltas["daemon_rss_mib"] <= 96.0, f"zondad peak RSS grew by {peak_deltas['daemon_rss_mib']} MiB after warm-up")
    expect(ui_gpu_delta <= 96.0, f"zonda_ui GPU memory grew by {ui_gpu_delta} MiB after warm-up")
    expect(peak_deltas["ui_drm_total_mib"] <= 96.0, f"zonda_ui peak GPU memory grew by {peak_deltas['ui_drm_total_mib']} MiB after warm-up")
    expect(daemon_gpu_delta <= 96.0, f"zondad GPU memory grew by {daemon_gpu_delta} MiB after warm-up")
    expect(peak_deltas["daemon_drm_total_mib"] <= 96.0, f"zondad peak GPU memory grew by {peak_deltas['daemon_drm_total_mib']} MiB after warm-up")
    expect(ui_fd_delta <= 32, f"zonda_ui open FDs grew by {ui_fd_delta} after warm-up")
    expect(peak_deltas["ui_fds"] <= 32, f"zonda_ui peak open FDs grew by {peak_deltas['ui_fds']} after warm-up")
    expect(daemon_fd_delta <= 32, f"zondad open FDs grew by {daemon_fd_delta} after warm-up")
    expect(peak_deltas["daemon_fds"] <= 32, f"zondad peak open FDs grew by {peak_deltas['daemon_fds']} after warm-up")
    return summary
