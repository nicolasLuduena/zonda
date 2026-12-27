"""Benchmark runners and output parsers for all 7 release-hardening measures (#248)."""

from __future__ import annotations

import contextlib
import json
import os
import pathlib
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time
from typing import Any, Iterator

from . import fixtures
from .stats import analyze_rss_flatness, percentile, summarize_runs

TICKS_PER_SECOND = fixtures.TICKS_PER_SECOND
FLASH_TICKS = TICKS_PER_SECOND // 10

# 20 ms silence gap threshold at 48 kHz for edit_during_playback (passed to beep-probe).
EDIT_PLAYBACK_QUIET_SAMPLES = 960

# A/V sync scenarios matching issue #248: start, seek, cut, and undo.
_WHOLE = [(0.0, 20.0, 0.0)]
_CUT_OTHER = [(0.0, 6.0, 9.0), (6.5, 13.0, 3.0)]
AV_SYNC_SCENARIOS: dict[str, tuple[float, list[tuple[float, float, float]], list[tuple[Any, ...]]]] = {
    "start": (20.0, _WHOLE, [(5200, "quit")]),
    "seek": (
        20.0,
        _WHOLE,
        [
            (2400, "seek", 7.0),
            (4700, "seek", 12.5),
            (7800, "seek", 3.0),
            (9400, "pause"),
            (9800, "seek", 5.0),
            (10300, "play"),
            (12600, "seek", 14.3),
            (14000, "quit"),
        ],
    ),
    "cut": (
        20.0,
        _WHOLE,
        [
            (2400, "spans", 4.0, _CUT_OTHER),
            (7400, "quit"),
        ],
    ),
    "undo": (
        20.0,
        _CUT_OTHER,
        [
            (2400, "spans", 7.0, _WHOLE),
            (7400, "quit"),
        ],
    ),
}


def _import_desk(repo_root: pathlib.Path):
    desk_d = str(repo_root / "tools/desk.d")
    if desk_d not in sys.path:
        sys.path.insert(0, desk_d)
    import input as desk_input  # type: ignore
    import observe  # type: ignore
    import runtime  # type: ignore

    return runtime, observe, desk_input


@contextlib.contextmanager
def _managed_desk(runtime, **kwargs: Any) -> Iterator[dict[str, Any]]:
    """Start a private headless Sway desk tied to a watch pipe so desk-guard tears it down even on SIGKILL."""
    r_fd, w_fd = os.pipe()
    os.set_inheritable(r_fd, True)
    meta: dict[str, Any] | None = None
    try:
        try:
            meta = runtime.start_desk(watch_fd=r_fd, **kwargs)
        finally:
            os.close(r_fd)
        yield meta
    finally:
        try:
            if meta is not None:
                runtime.stop_desk(meta["id"])
        finally:
            try:
                os.close(w_fd)
            except OSError:
                pass


def ensure_binaries(repo_root: pathlib.Path, needed: set[str], *, auto_build: bool = True) -> dict[str, pathlib.Path]:
    entries = {
        "zondad": "zondad.main",
        "zonda_ui": "zonda_ui.main",
        "player_check": "player_check.main",
        "export": "export.main",
    }
    out_dir = repo_root / "out"
    paths: dict[str, pathlib.Path] = {}
    for name in sorted(needed):
        bin_path = out_dir / name
        if not (bin_path.is_file() and os.access(bin_path, os.X_OK)):
            if not auto_build:
                raise RuntimeError(f"missing binary {bin_path} (run tools/build-bin {entries[name]} -o out/{name})")
            subprocess.run(
                [str(repo_root / "tools/build-bin"), entries[name], "-o", str(bin_path)],
                cwd=str(repo_root),
                check=True,
            )
        paths[name] = bin_path
    return paths


def ensure_beep_probe(measure_dir: pathlib.Path) -> pathlib.Path:
    probe_bin = fixtures.scratch_root() / "beep-probe"
    src = measure_dir / "beep-probe.c"
    if probe_bin.is_file() and probe_bin.stat().st_mtime >= src.stat().st_mtime:
        return probe_bin
    probe_bin.parent.mkdir(parents=True, exist_ok=True)
    flags = subprocess.run(
        ["pkg-config", "--cflags", "--libs", "libpipewire-0.3"],
        check=True,
        capture_output=True,
        text=True,
    ).stdout.split()
    tmp = probe_bin.with_suffix(f".{os.getpid()}")
    try:
        subprocess.run(["cc", "-O2", "-o", str(tmp), str(src), *flags, "-lm"], check=True)
        os.replace(tmp, probe_bin)
    except BaseException:
        tmp.unlink(missing_ok=True)
        raise
    return probe_bin


# ---------------------------------------------------------------------------
# Pure output parsers (tested directly in test_release_bench.py)
# ---------------------------------------------------------------------------


def parse_player_check_bench(stdout: str) -> dict[str, Any]:
    """Parse `player_check --window-bench` output into numeric metrics."""
    out: dict[str, Any] = {
        "frames": 0,
        "elapsed_ms": 0.0,
        "uploads": 0,
        "cuts": 0,
        "missed_refreshes": 0,
        "missed_cuts": 0,
        "late_pictures": 0,
        "sound_underruns": 0,
        "median_ms": 0.0,
        "p95_ms": 0.0,
        "p99_ms": 0.0,
        "max_ms": 0.0,
        "cut_p99_ms": 0.0,
        "missed_since_cut": [],
    }
    m_head = re.search(
        r"(\d+)\s+frames\s+in\s+([\d.]+)\s+ms,\s+(\d+)\s+uploads,\s+(\d+)\s+cuts,\s+"
        r"(\d+)\s+missed\s+refreshes,\s+(\d+)\s+late\s+pictures,\s+sound\s+(on,\s+(\d+)\s+underruns|off)",
        stdout,
    )
    if not m_head:
        raise ValueError(f"could not parse player_check summary line: {stdout[:200]!r}")
    out["frames"] = int(m_head.group(1))
    out["elapsed_ms"] = float(m_head.group(2))
    out["uploads"] = int(m_head.group(3))
    out["cuts"] = int(m_head.group(4))
    out["missed_refreshes"] = int(m_head.group(5))
    out["late_pictures"] = int(m_head.group(6))
    out["sound_underruns"] = int(m_head.group(8)) if m_head.group(8) is not None else 0

    m_missed = re.search(r"missed,\s+in\s+refreshes\s+since\s+a\s+cut:([ \d]+)", stdout)
    if m_missed:
        since = [int(tok) for tok in m_missed.group(1).split()]
        out["missed_since_cut"] = since
        # NEAR = 12 refreshes (0.1 s at 120 Hz) in apps/player_check/bench.blood
        near_cut_missed = sum(1 for n in since if n < 12)
        out["missed_cuts"] = near_cut_missed + out["late_pictures"]
    else:
        out["missed_cuts"] = out["late_pictures"]

    m_cpu = re.search(
        r"^cpu \+ submit:\s+p50\s+([\d.]+)\s+p95\s+([\d.]+)\s+p99\s+([\d.]+)\s+max\s+([\d.]+)\s+ms",
        stdout,
        re.MULTILINE,
    )
    if not m_cpu:
        raise ValueError(f"could not parse cpu + submit line from player_check: {stdout[:200]!r}")
    out["median_ms"] = float(m_cpu.group(1))
    out["p95_ms"] = float(m_cpu.group(2))
    out["p99_ms"] = float(m_cpu.group(3))
    out["max_ms"] = float(m_cpu.group(4))

    m_cut = re.search(
        r"^0\.1 s after a cut: cpu \+ submit:\s+p50\s+([\d.]+)\s+p95\s+([\d.]+)\s+p99\s+([\d.]+)\s+max\s+([\d.]+)\s+ms",
        stdout,
        re.MULTILINE,
    )
    if m_cut:
        out["cut_p99_ms"] = float(m_cut.group(3))
    return out


def parse_bench_frames_jsonl(text: str) -> tuple[dict[str, Any], list[dict[str, Any]]]:
    """Parse JSONL written by `apps/zonda_ui/bench_frames.blood`."""
    meta: dict[str, Any] = {}
    frames: list[dict[str, Any]] = []
    for raw in text.splitlines():
        line = raw.strip()
        if not line:
            continue
        obj = json.loads(line)
        ev = obj.get("event")
        if ev == "meta":
            meta = obj
        elif ev == "frame":
            frames.append(obj)
    return meta, frames


def parse_export_bench_line(stdout: str) -> dict[str, Any]:
    """Parse `BENCH frames=... dims=... elapsed_ms=...` from `apps/export/main.blood`."""
    for line in stdout.splitlines():
        if line.startswith("BENCH "):
            kv: dict[str, str] = {}
            for tok in line.split()[1:]:
                if "=" in tok:
                    k, v = tok.split("=", 1)
                    kv[k] = v
            return {
                "frames": int(kv["frames"]),
                "dims": kv.get("dims", ""),
                "elapsed_ms": int(kv["elapsed_ms"]),
                "elapsed_s": round(int(kv["elapsed_ms"]) / 1000.0, 3),
                "rss_before_kb": int(kv["rss_before_kb"]),
                "rss_after_kb": int(kv["rss_after_kb"]),
                "peak_rss_kb": int(kv["peak_rss_kb"]),
                "audio_samples": int(kv.get("audio_samples", "0")),
                "out": kv.get("out", ""),
            }
    raise ValueError(f"missing BENCH line in export output: {stdout[:200]!r}")


def _due_picture(clips: list[tuple[float, float, float]], duration: float, position: int) -> tuple[int, int] | None:
    dur_ticks = int(duration * TICKS_PER_SECOND)
    for i, (start, length, source) in enumerate(clips):
        inside = position % dur_ticks - int(start * TICKS_PER_SECOND)
        if 0 <= inside < length * TICKS_PER_SECOND:
            return i, (inside + int(source * TICKS_PER_SECOND)) * 60 // TICKS_PER_SECOND * TICKS_PER_SECOND // 60
    return None


def judge_av_sync(
    duration: float,
    initial_clips: list[tuple[float, float, float]],
    steps: list[tuple[Any, ...]],
    log_lines: list[str],
    heard_lines: list[str],
) -> dict[str, Any]:
    """Judge A/V sync offset (ms) and wrong pictures using the same algorithm as `tools/measure/sync`.

    Kept here alongside `release_bench_lib` so `tools/measure/sync` stays a self-contained standalone script
    with unchanged CLI/stdout behavior.
    """
    log = [line.split() for line in log_lines if line.strip()]
    heard = [line.split() for line in heard_lines if line.strip()]
    beeps = [int(w[1]) for w in heard if w[0] == "beep"]
    ends = [int(w[1]) for w in heard if w[0] == "quiet"]
    lost = sum(1 for w in heard if w[0] == "lost")

    clips = list(initial_clips)
    todo = list(steps)
    found: list[list[float] | None] = []
    wrong: list[str] = []
    lit = False
    running = False
    on: int | None = None

    for w in log:
        if w[0] == "call":
            if todo:
                step = todo.pop(0)
                if step[1] == "spans":
                    clips = list(step[3])
                if step[1] != "play":
                    running, on, lit = False, None, False
        elif w[0] == "start":
            running = True
            if lit:
                on = int(w[1])
        elif w[0] == "picture":
            shown, position = int(w[1]), int(w[2])
            now = None if w[3] == "gap" else (int(w[3]), int(w[4]))
            if now != _due_picture(clips, duration, position):
                wrong.append(" ".join(w))
            was = lit
            lit = now is not None and (now[1] % TICKS_PER_SECOND) < FLASH_TICKS
            if running and lit and not was:
                on = shown
            if running and was and not lit and on is not None:
                pair = [
                    min(((s - p) / 1e6 for s in sounds), key=abs, default=1e9)
                    for sounds, p in ((beeps, on), (ends, shown))
                ]
                found.append(pair if max(abs(x) for x in pair) < 400.0 else None)
                on = None

    all_abs = [abs(e) for pair in found if pair is not None for e in pair]
    missing_flashes = sum(1 for pair in found if pair is None)
    return {
        "flash_count": len(found),
        "missing_flashes": missing_flashes,
        "wrong_pictures": len(wrong),
        "clock_gaps": lost,
        "max_abs_ms": round(max(all_abs), 3) if all_abs else 999.0,
        "mean_abs_ms": round(sum(all_abs) / len(all_abs), 3) if all_abs else 999.0,
        "pairs_ms": [[round(x, 2) for x in p] if p is not None else None for p in found],
    }


# ---------------------------------------------------------------------------
# Live UI + Desk Helpers
# ---------------------------------------------------------------------------


def _stop_daemon_in_runtime(runtime_dir: pathlib.Path) -> None:
    dj = runtime_dir / "daemon.json"
    if not dj.is_file():
        return
    try:
        info = json.loads(dj.read_text())
        pid = int(info.get("pid", 0))
        if pid <= 1:
            return
        os.kill(pid, signal.SIGTERM)
        exited = False
        deadline = time.monotonic() + 2.0
        while time.monotonic() < deadline:
            try:
                os.kill(pid, 0)
                time.sleep(0.05)
            except ProcessLookupError:
                exited = True
                break
        if not exited:
            try:
                os.kill(pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
    except (OSError, ValueError, json.JSONDecodeError):
        pass


def _stop_probe(probe: subprocess.Popen[str]) -> str:
    """Safely stop a beep-probe subprocess without ever leaking it or raising TimeoutExpired."""
    if probe.poll() is None:
        try:
            probe.terminate()
        except OSError:
            pass
    try:
        out, _ = probe.communicate(timeout=5.0)
        return out or ""
    except subprocess.TimeoutExpired:
        try:
            probe.kill()
        except OSError:
            pass
        try:
            out, _ = probe.communicate(timeout=3.0)
            return out or ""
        except subprocess.TimeoutExpired:
            return ""
    finally:
        if probe.stdout is not None:
            try:
                probe.stdout.close()
            except OSError:
                pass


def _close_window_cleanly(runtime, meta: dict[str, Any], proc: subprocess.Popen[Any], timeout: float = 5.0) -> None:
    if proc.poll() is not None:
        return
    try:
        runtime.swaymsg(meta, "kill")
    except Exception:
        pass
    try:
        proc.wait(timeout=timeout)
        return
    except subprocess.TimeoutExpired:
        pass
    try:
        proc.terminate()
    except OSError:
        return
    try:
        proc.wait(timeout=3.0)
    except subprocess.TimeoutExpired:
        try:
            proc.kill()
        except OSError:
            return
        try:
            proc.wait(timeout=2.0)
        except subprocess.TimeoutExpired:
            pass


def _wait_for_window(observe, meta: dict[str, Any], proc: subprocess.Popen[Any], timeout: float = 15.0) -> dict[str, Any]:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if proc.poll() is not None:
            raise RuntimeError(f"zonda_ui exited prematurely with rc={proc.returncode}")
        win = observe.find_window(meta)
        if win is not None:
            return win
        time.sleep(0.02)
    raise RuntimeError(f"timed out waiting {timeout}s for zonda_ui window")


def _read_stderr_tail(path: pathlib.Path, limit: int = 300) -> str:
    try:
        return path.read_text(errors="replace")[-limit:].strip()
    except OSError:
        return ""


def _probe_widget_center(
    zonda_ui: pathlib.Path,
    zondad: pathlib.Path,
    project: pathlib.Path,
    layout: str,
    widget_key: str,
    *,
    width: int = 1280,
    height: int = 800,
    extra_args: list[str] | None = None,
) -> tuple[float, float] | None:
    """Use headless `zonda_ui --tree` once to find exact widget center coordinates."""
    with tempfile.TemporaryDirectory(prefix="zonda-bench-probe-") as td:
        tmp = pathlib.Path(td)
        rt = tmp / "runtime"
        cfg = tmp / "config"
        projs = tmp / "projects"
        tree_path = tmp / "tree.json"
        env = dict(os.environ)
        env["ZONDA_DAEMON_BIN"] = str(zondad)
        cmd = [
            str(zonda_ui),
            "--tree", str(tree_path),
            "--size", f"{width}x{height}",
            "--at", "0.25",
            "--runtime-dir", str(rt),
            "--config-dir", str(cfg),
            "--projects-dir", str(projs),
            "--project", str(project),
            "--layout", layout,
            "--locale", "en",
        ]
        if extra_args:
            cmd.extend(extra_args)
        try:
            r = subprocess.run(cmd, env=env, capture_output=True, text=True, timeout=30)
            if r.returncode != 0 or not tree_path.is_file():
                return None
            tree = json.loads(tree_path.read_text())
            for elem in tree.get("elements") or []:
                if elem.get("name") == widget_key or elem.get("key") == widget_key:
                    rect = elem.get("rect")
                    if isinstance(rect, list) and len(rect) == 4 and rect[2] > 0 and rect[3] > 0:
                        return (float(rect[0]) + float(rect[2]) * 0.5, float(rect[1]) + float(rect[3]) * 0.5)
        finally:
            _stop_daemon_in_runtime(rt)
    return None


def _read_proc_rss_mb(pid: int) -> float | None:
    try:
        text = pathlib.Path(f"/proc/{pid}/status").read_text()
    except OSError:
        return None
    for line in text.splitlines():
        if line.startswith("VmRSS:"):
            parts = line.split()
            if len(parts) >= 2 and parts[1].isdigit():
                return int(parts[1]) / 1024.0
    return None


# ---------------------------------------------------------------------------
# The 7 Benchmarks
# ---------------------------------------------------------------------------


def run_cold_start(repo_root: pathlib.Path, bins: dict[str, pathlib.Path], repeat: int) -> dict[str, Any]:
    runtime, observe, _ = _import_desk(repo_root)
    src_proj = fixtures.ensure_cold_start_project()
    runs: list[dict[str, Any]] = []

    with _managed_desk(runtime, size="1280x800", hz=120, scale="1", portal=False) as meta:
        for i in range(1, repeat + 1):
            load_1m = round(os.getloadavg()[0], 2)
            with tempfile.TemporaryDirectory(prefix=f"zonda-cold-{i}-") as td:
                tmp = pathlib.Path(td)
                proj = tmp / "project"
                shutil.copytree(src_proj, proj)
                rt = tmp / "runtime"
                cfg = tmp / "config"
                projs = tmp / "projects"
                frames_path = tmp / "frames.jsonl"
                stderr_path = tmp / "zonda_ui.stderr.log"

                env = dict(meta["env"])
                env["ZONDA_DAEMON_BIN"] = str(bins["zondad"])
                env["ZONDA_BENCH_FRAMES"] = str(frames_path)
                cmd = [
                    str(bins["zonda_ui"]),
                    "--runtime-dir", str(rt),
                    "--config-dir", str(cfg),
                    "--projects-dir", str(projs),
                    "--project", str(proj),
                    "--layout", "editor-first",
                    "--locale", "en",
                ]
                try:
                    with stderr_path.open("w") as err_f:
                        t_launch_ns = time.monotonic_ns()
                        proc = subprocess.Popen(cmd, env=env, stdout=subprocess.DEVNULL, stderr=err_f)
                        try:
                            _wait_for_window(observe, meta, proc, timeout=15.0)
                            # Wait briefly so daemon connects and project paints too.
                            time.sleep(0.8)
                        finally:
                            _close_window_cleanly(runtime, meta, proc)
                finally:
                    _stop_daemon_in_runtime(rt)

                if not frames_path.is_file():
                    raise RuntimeError(
                        f"cold_start run {i}: missing frames.jsonl (stderr={_read_stderr_tail(stderr_path)!r})"
                    )
                fmeta, frames = parse_bench_frames_jsonl(frames_path.read_text())
                if not frames:
                    raise RuntimeError(f"cold_start run {i}: 0 frames recorded")
                first_ms = (int(frames[0]["t_ns"]) - t_launch_ns) / 1e6
                proj_frames = [f for f in frames if f.get("has_project")]
                proj_ms = (int(proj_frames[0]["t_ns"]) - t_launch_ns) / 1e6 if proj_frames else None
                win_open_ms = (int(fmeta.get("window_open_ns", frames[0]["t_ns"])) - t_launch_ns) / 1e6
                runs.append(
                    {
                        "run": i,
                        "load_1m": load_1m,
                        "first_frame_ms": round(first_ms, 2),
                        "window_open_ms": round(win_open_ms, 2),
                        "first_project_frame_ms": round(proj_ms, 2) if proj_ms is not None else None,
                        "frame_count": len(frames),
                    }
                )

    proj_vals = [r["first_project_frame_ms"] for r in runs if r["first_project_frame_ms"] is not None]
    metrics: dict[str, Any] = {
        "first_frame_ms": summarize_runs([r["first_frame_ms"] for r in runs], decimals=2),
        "window_open_ms": summarize_runs([r["window_open_ms"] for r in runs], decimals=2),
    }
    if proj_vals:
        metrics["first_project_frame_ms"] = summarize_runs(proj_vals, decimals=2)
    return {"metrics": metrics, "runs": runs}


def run_playback_120hz(
    repo_root: pathlib.Path,
    measure_dir: pathlib.Path,
    bins: dict[str, pathlib.Path],
    repeat: int,
    *,
    frames: int = 1200,
    film_layers: int = 4,
) -> dict[str, Any]:
    """120 Hz playback of 1080p60 with 3 overlays (`--film 4` = 1 base track + 3 overlay tracks)."""
    runtime, _, _ = _import_desk(repo_root)
    spans = fixtures.ensure_playback_spans(measure_dir)
    runs: list[dict[str, Any]] = []

    with _managed_desk(runtime, size="1920x1080", hz=120, scale="1", portal=False) as meta:
        for i in range(1, repeat + 1):
            load_1m = round(os.getloadavg()[0], 2)
            r = subprocess.run(
                [str(bins["player_check"]), str(spans), "--film", str(film_layers), "--window-bench", str(frames)],
                env=meta["env"],
                capture_output=True,
                text=True,
                timeout=120,
            )
            if r.returncode != 0:
                raise RuntimeError(f"player_check failed (rc={r.returncode}): {r.stderr.strip()}")
            parsed = parse_player_check_bench(r.stdout)
            parsed["run"] = i
            parsed["load_1m"] = load_1m
            parsed["film_layers"] = film_layers
            runs.append(parsed)

    return {
        "film_layers": film_layers,
        "overlay_count": max(0, film_layers - 1),
        "frames_per_run": frames,
        "metrics": {
            "median_ms": summarize_runs([r["median_ms"] for r in runs], decimals=3),
            "p99_ms": summarize_runs([r["p99_ms"] for r in runs], decimals=3),
            "cut_p99_ms": summarize_runs([r["cut_p99_ms"] for r in runs], decimals=3),
            "max_ms": summarize_runs([r["max_ms"] for r in runs], decimals=3),
            "missed_cuts": summarize_runs([float(r["missed_cuts"]) for r in runs], decimals=0),
            "missed_refreshes": summarize_runs([float(r["missed_refreshes"]) for r in runs], decimals=0),
            "late_pictures": summarize_runs([float(r["late_pictures"]) for r in runs], decimals=0),
            "sound_underruns": summarize_runs([float(r["sound_underruns"]) for r in runs], decimals=0),
        },
        "runs": runs,
    }


def _write_sync_spans(path: pathlib.Path, duration: float, clips: list[tuple[float, float, float]], clip_file: pathlib.Path) -> pathlib.Path:
    lines = [f"duration {int(duration * TICKS_PER_SECOND)}"]
    for a, b, c in clips:
        lines.append(
            f"span {int(a * TICKS_PER_SECOND)} {int(b * TICKS_PER_SECOND)} {int(c * TICKS_PER_SECOND)} {clip_file}"
        )
    path.write_text("\n".join(lines) + "\n")
    return path


def run_av_sync(
    repo_root: pathlib.Path,
    measure_dir: pathlib.Path,
    bins: dict[str, pathlib.Path],
    repeat: int,
) -> dict[str, Any]:
    """Measure A/V sync across start, seek, cut, and undo against real private PipeWire speaker output.

    Uses `player_check --offscreen --sound --log` (matching `tools/measure/sync --offscreen`) so
    measurements test the real decoder + audio clock + PipeWire output path without headless wlroots
    software-timer drift (~4.17 ms); display presentation latency is checked separately by `tools/measure/latency`.
    """
    runtime, _, _ = _import_desk(repo_root)
    clips_dir = fixtures.ensure_measure_clips(measure_dir)
    clip_file = clips_dir / "flash-and-beep.mp4"
    probe_bin = ensure_beep_probe(measure_dir)

    runs: list[dict[str, Any]] = []
    with _managed_desk(runtime, size="1920x1080", hz=120, scale="1", portal=False) as meta:
        for i in range(1, repeat + 1):
            load_1m = round(os.getloadavg()[0], 2)
            scenario_results: dict[str, Any] = {}
            with tempfile.TemporaryDirectory(prefix=f"zonda-sync-{i}-") as td:
                tmp = pathlib.Path(td)
                for name, (duration, initial_clips, steps) in AV_SYNC_SCENARIOS.items():
                    spans_path = _write_sync_spans(tmp / f"{name}.spans", duration, initial_clips, clip_file)
                    step_lines: list[str] = []
                    for n, step in enumerate(steps):
                        ms, what, *rest = step
                        if what == "spans":
                            at_ticks = int(rest[0] * TICKS_PER_SECOND)
                            alt_spans = _write_sync_spans(tmp / f"{name}-{n}.spans", duration, rest[1], clip_file)
                            step_lines.append(f"{ms} spans {at_ticks} {alt_spans}")
                        elif what == "seek":
                            step_lines.append(f"{ms} seek {int(rest[0] * TICKS_PER_SECOND)}")
                        else:
                            step_lines.append(f"{ms} {what}")
                    steps_path = tmp / f"{name}.steps"
                    steps_path.write_text("\n".join(step_lines) + "\n")

                    probe = subprocess.Popen([str(probe_bin)], env=meta["env"], stdout=subprocess.PIPE, text=True)
                    heard_out = ""
                    try:
                        time.sleep(0.5)
                        r = subprocess.run(
                            [str(bins["player_check"]), str(spans_path), "--do", str(steps_path), "--offscreen", "--sound", "--log"],
                            env=meta["env"],
                            capture_output=True,
                            text=True,
                            timeout=60,
                        )
                        time.sleep(0.3)
                    finally:
                        heard_out = _stop_probe(probe)
                    if r.returncode != 0:
                        raise RuntimeError(f"av_sync {name} failed (rc={r.returncode}): {r.stderr[:200]}")
                    scenario_results[name] = judge_av_sync(
                        duration,
                        initial_clips,
                        steps,
                        r.stderr.splitlines(),
                        heard_out.splitlines(),
                    )
                    if scenario_results[name]["flash_count"] == 0 or scenario_results[name]["missing_flashes"] > 0:
                        raise RuntimeError(f"av_sync {name} incomplete flashes: {scenario_results[name]}")

            worst_ms = max(s["max_abs_ms"] for s in scenario_results.values())
            wrong_total = sum(s["wrong_pictures"] for s in scenario_results.values())
            gaps_total = sum(s["clock_gaps"] for s in scenario_results.values())
            runs.append(
                {
                    "run": i,
                    "load_1m": load_1m,
                    "max_abs_ms": round(worst_ms, 3),
                    "wrong_pictures": wrong_total,
                    "clock_gaps": gaps_total,
                    "scenarios": scenario_results,
                }
            )

    per_scenario: dict[str, Any] = {}
    for sname in AV_SYNC_SCENARIOS:
        per_scenario[sname] = summarize_runs([r["scenarios"][sname]["max_abs_ms"] for r in runs], decimals=3)

    return {
        "mode": "offscreen_with_live_pipewire",
        "metrics": {
            "max_abs_ms": summarize_runs([r["max_abs_ms"] for r in runs], decimals=3),
            "wrong_pictures": summarize_runs([float(r["wrong_pictures"]) for r in runs], decimals=0),
            "clock_gaps": summarize_runs([float(r["clock_gaps"]) for r in runs], decimals=0),
        },
        "scenario_max_abs_ms": per_scenario,
        "runs": runs,
    }


def run_edit_during_playback(
    repo_root: pathlib.Path,
    measure_dir: pathlib.Path,
    bins: dict[str, pathlib.Path],
    repeat: int,
) -> dict[str, Any]:
    runtime, observe, desk_input = _import_desk(repo_root)
    src_proj = fixtures.ensure_edit_playback_project(measure_dir)
    probe_bin = ensure_beep_probe(measure_dir)
    clip_pos = _probe_widget_center(bins["zonda_ui"], bins["zondad"], src_proj, "editor-first", "timeline-clip-clip-v1")
    if clip_pos is None:
        clip_pos = (640.0, 645.0)

    runs: list[dict[str, Any]] = []
    with _managed_desk(runtime, size="1280x800", hz=120, scale="1", portal=False) as meta:
        ic = desk_input.InputClient(meta)
        for i in range(1, repeat + 1):
            load_1m = round(os.getloadavg()[0], 2)
            with tempfile.TemporaryDirectory(prefix=f"zonda-edit-play-{i}-") as td:
                tmp = pathlib.Path(td)
                proj = tmp / "project"
                shutil.copytree(src_proj, proj)
                rt = tmp / "runtime"
                cfg = tmp / "config"
                projs = tmp / "projects"
                frames_path = tmp / "frames.jsonl"
                stderr_path = tmp / "zonda_ui.stderr.log"

                env = dict(meta["env"])
                env["ZONDA_DAEMON_BIN"] = str(bins["zondad"])
                env["ZONDA_BENCH_FRAMES"] = str(frames_path)
                cmd = [
                    str(bins["zonda_ui"]),
                    "--runtime-dir", str(rt),
                    "--config-dir", str(cfg),
                    "--projects-dir", str(projs),
                    "--project", str(proj),
                    "--layout", "editor-first",
                    "--locale", "en",
                    "--autoplay",
                ]
                heard_out = ""
                try:
                    probe = subprocess.Popen(
                        [str(probe_bin), str(EDIT_PLAYBACK_QUIET_SAMPLES)],
                        env=meta["env"],
                        stdout=subprocess.PIPE,
                        text=True,
                    )
                    try:
                        with stderr_path.open("w") as err_f:
                            proc = subprocess.Popen(cmd, env=env, stdout=subprocess.DEVNULL, stderr=err_f)
                            try:
                                _wait_for_window(observe, meta, proc, timeout=15.0)
                                # Let playback warm up and audio stabilize before sending edits.
                                time.sleep(1.4)
                                t_window_start_ns = time.monotonic_ns()
                                for step in range(10):
                                    if step % 2 == 0:
                                        # Re-select clip before each split so selection stays active after undo.
                                        ic.click(clip_pos[0], clip_pos[1])
                                        time.sleep(0.05)
                                        ic.press("s")
                                    else:
                                        ic.press("ctrl+z")
                                    time.sleep(0.40)
                                t_window_end_ns = time.monotonic_ns()
                            finally:
                                _close_window_cleanly(runtime, meta, proc)
                    finally:
                        heard_out = _stop_probe(probe)
                finally:
                    _stop_daemon_in_runtime(rt)

                if not frames_path.is_file():
                    raise RuntimeError(
                        f"edit_during_playback run {i}: missing frames.jsonl (stderr={_read_stderr_tail(stderr_path)!r})"
                    )
                _, frames = parse_bench_frames_jsonl(frames_path.read_text())
                active = [
                    f
                    for f in frames
                    if t_window_start_ns <= int(f["t_ns"]) <= t_window_end_ns and f.get("playing")
                ]
                if len(active) < 30:
                    raise RuntimeError(
                        f"edit_during_playback run {i}: only {len(active)} playing frames recorded during edit window"
                    )
                work_ms = [int(f["work_ns"]) / 1e6 for f in active]
                revs = [int(f["revision"]) for f in active]
                edits_observed = max(revs) - min(revs)
                if edits_observed < 8:
                    raise RuntimeError(
                        f"edit_during_playback run {i}: only {edits_observed}/10 live edits applied during playback"
                    )
                underrun_delta = max(0, int(active[-1]["underruns"]) - int(active[0]["underruns"]))

                # Also isolate frame costs within +/-50 ms of every revision change so edit stalls are transparent.
                rev_change_times = [
                    int(active[k]["t_ns"])
                    for k in range(1, len(active))
                    if int(active[k]["revision"]) != int(active[k - 1]["revision"])
                ]
                edit_window_ms = [
                    int(f["work_ns"]) / 1e6
                    for f in active
                    if any(abs(int(f["t_ns"]) - rt_ns) <= 50_000_000 for rt_ns in rev_change_times)
                ]

                # Require at least one audio onset before window end so muted audio cannot falsely pass with 0 gaps.
                beeps_heard = 0
                audio_silence_gaps = 0
                speaker_clock_jitter = 0
                for line in heard_out.splitlines():
                    parts = line.split()
                    if len(parts) >= 2:
                        kind, ts = parts[0], int(parts[1])
                        if kind == "beep" and ts <= t_window_end_ns:
                            beeps_heard += 1
                        elif kind == "quiet" and t_window_start_ns <= ts <= t_window_end_ns:
                            audio_silence_gaps += 1
                        elif kind == "lost" and t_window_start_ns <= ts <= t_window_end_ns:
                            speaker_clock_jitter += 1
                if beeps_heard == 0:
                    raise RuntimeError(
                        f"edit_during_playback run {i}: beep-probe heard zero audio onsets (speaker muted or disconnected)"
                    )

                runs.append(
                    {
                        "run": i,
                        "load_1m": load_1m,
                        "frames": len(active),
                        "edits_observed": edits_observed,
                        "beeps_heard": beeps_heard,
                        "median_ms": round(percentile(work_ms, 50), 3),
                        "p95_ms": round(percentile(work_ms, 95), 3),
                        "p99_ms": round(percentile(work_ms, 99), 3),
                        "max_ms": round(max(work_ms), 3),
                        "edit_frame_max_ms": round(max(edit_window_ms), 3) if edit_window_ms else round(max(work_ms), 3),
                        "audio_underruns": underrun_delta,
                        "audio_silence_gaps": audio_silence_gaps,
                        "speaker_clock_jitter": speaker_clock_jitter,
                        "audio_gaps": underrun_delta + audio_silence_gaps,
                    }
                )

    return {
        "quiet_gap_threshold_ms": round(EDIT_PLAYBACK_QUIET_SAMPLES * 1000.0 / 48000.0, 1),
        "metrics": {
            "median_ms": summarize_runs([r["median_ms"] for r in runs], decimals=3),
            "p99_ms": summarize_runs([r["p99_ms"] for r in runs], decimals=3),
            "max_ms": summarize_runs([r["max_ms"] for r in runs], decimals=3),
            "edit_frame_max_ms": summarize_runs([r["edit_frame_max_ms"] for r in runs], decimals=3),
            "audio_gaps": summarize_runs([float(r["audio_gaps"]) for r in runs], decimals=0),
            "edits_observed": summarize_runs([float(r["edits_observed"]) for r in runs], decimals=0),
        },
        "runs": runs,
    }


def _run_ui_scroll_benchmark(
    repo_root: pathlib.Path,
    bins: dict[str, pathlib.Path],
    project: pathlib.Path,
    *,
    layout: str,
    widget_key: str,
    fallback_pos: tuple[float, float],
    repeat: int,
    extra_args: list[str] | None = None,
    scroll_steps: int = 30,
    scroll_amount: float = 2.0,
    smooth: bool = False,
    first_direction: str = "down",
) -> dict[str, Any]:
    runtime, observe, desk_input = _import_desk(repo_root)
    target_pos = _probe_widget_center(
        bins["zonda_ui"], bins["zondad"], project, layout, widget_key, extra_args=extra_args
    )
    if target_pos is None:
        target_pos = fallback_pos
    # Clamp probed center inside the visible viewport (virtualized lists may report negative top y).
    target_pos = (max(40.0, min(1240.0, target_pos[0])), max(200.0, min(720.0, target_pos[1])))

    second_direction = "up" if first_direction == "down" else "down"
    runs: list[dict[str, Any]] = []
    with _managed_desk(runtime, size="1280x800", hz=120, scale="1", portal=False) as meta:
        ic = desk_input.InputClient(meta)
        for i in range(1, repeat + 1):
            load_1m = round(os.getloadavg()[0], 2)
            with tempfile.TemporaryDirectory(prefix=f"zonda-scroll-{i}-") as td:
                tmp = pathlib.Path(td)
                proj = tmp / "project"
                shutil.copytree(project, proj)
                rt = tmp / "runtime"
                cfg = tmp / "config"
                projs = tmp / "projects"
                frames_path = tmp / "frames.jsonl"
                stderr_path = tmp / "zonda_ui.stderr.log"

                env = dict(meta["env"])
                env["ZONDA_DAEMON_BIN"] = str(bins["zondad"])
                env["ZONDA_BENCH_FRAMES"] = str(frames_path)
                cmd = [
                    str(bins["zonda_ui"]),
                    "--runtime-dir", str(rt),
                    "--config-dir", str(cfg),
                    "--projects-dir", str(projs),
                    "--project", str(proj),
                    "--layout", layout,
                    "--locale", "en",
                ]
                if extra_args:
                    cmd.extend(extra_args)
                try:
                    with stderr_path.open("w") as err_f:
                        proc = subprocess.Popen(cmd, env=env, stdout=subprocess.DEVNULL, stderr=err_f)
                        try:
                            _wait_for_window(observe, meta, proc, timeout=15.0)
                            time.sleep(1.5)
                            # Move pointer off-target first so Sway always dispatches wl_pointer.enter/motion
                            # to the newly opened window on runs 2..N in the same desk.
                            ic.move(max(10.0, target_pos[0] - 12.0), max(10.0, target_pos[1] - 12.0))
                            time.sleep(0.03)
                            ic.move(target_pos[0], target_pos[1])
                            time.sleep(0.03)
                            # Warm up 2 scroll actions before starting the timed window.
                            ic.scroll(first_direction, scroll_amount, smooth=smooth, steps=4)
                            time.sleep(0.05)
                            ic.scroll(first_direction, scroll_amount, smooth=smooth, steps=4)
                            time.sleep(0.05)

                            t_start_ns = time.monotonic_ns()
                            half = scroll_steps // 2
                            for step in range(scroll_steps):
                                direction = first_direction if step < half else second_direction
                                ic.scroll(direction, scroll_amount, smooth=smooth, steps=4)
                                time.sleep(0.02)
                            time.sleep(0.15)
                            t_end_ns = time.monotonic_ns()
                        finally:
                            _close_window_cleanly(runtime, meta, proc)
                finally:
                    _stop_daemon_in_runtime(rt)

                if not frames_path.is_file():
                    raise RuntimeError(
                        f"scroll benchmark ({widget_key}) run {i}: missing frames.jsonl (stderr={_read_stderr_tail(stderr_path)!r})"
                    )
                _, frames = parse_bench_frames_jsonl(frames_path.read_text())
                if not any(f.get("has_project") for f in frames):
                    raise RuntimeError(f"scroll benchmark ({widget_key}) run {i}: project never loaded")
                scrolled = [f for f in frames if t_start_ns <= int(f["t_ns"]) <= t_end_ns]
                if len(scrolled) < 10:
                    raise RuntimeError(
                        f"scroll benchmark ({widget_key}) run {i}: only {len(scrolled)} frames during scroll at {target_pos}"
                    )
                work_ms = [int(f["work_ns"]) / 1e6 for f in scrolled]
                runs.append(
                    {
                        "run": i,
                        "load_1m": load_1m,
                        "frames": len(scrolled),
                        "median_ms": round(percentile(work_ms, 50), 3),
                        "p95_ms": round(percentile(work_ms, 95), 3),
                        "p99_ms": round(percentile(work_ms, 99), 3),
                        "max_ms": round(max(work_ms), 3),
                    }
                )

    return {
        "target_widget": widget_key,
        "target_pos": [round(target_pos[0], 1), round(target_pos[1], 1)],
        "metrics": {
            "median_ms": summarize_runs([r["median_ms"] for r in runs], decimals=3),
            "p95_ms": summarize_runs([r["p95_ms"] for r in runs], decimals=3),
            "p99_ms": summarize_runs([r["p99_ms"] for r in runs], decimals=3),
            "max_ms": summarize_runs([r["max_ms"] for r in runs], decimals=3),
        },
        "runs": runs,
    }


def run_scroll_timeline_1h(
    repo_root: pathlib.Path,
    measure_dir: pathlib.Path,
    bins: dict[str, pathlib.Path],
    repeat: int,
) -> dict[str, Any]:
    proj = fixtures.ensure_timeline_1h_project(measure_dir)
    return _run_ui_scroll_benchmark(
        repo_root,
        bins,
        proj,
        layout="editor-first",
        widget_key="timeline-tracks-container",
        fallback_pos=(640.0, 680.0),
        repeat=repeat,
        scroll_steps=30,
        scroll_amount=2.0,
        smooth=False,
    )


def run_scroll_chat_500(
    repo_root: pathlib.Path,
    bins: dict[str, pathlib.Path],
    repeat: int,
) -> dict[str, Any]:
    proj = fixtures.ensure_chat_500_project()
    return _run_ui_scroll_benchmark(
        repo_root,
        bins,
        proj,
        layout="chat-first",
        widget_key="pane-slot-chat",
        fallback_pos=(1114.0, 380.0),
        repeat=repeat,
        extra_args=["--chat-thread", "thread-500", "--chat-profile", "mock"],
        scroll_steps=30,
        scroll_amount=3.0,
        smooth=False,
        first_direction="up",
    )


def run_export_10min_1080p(
    bins: dict[str, pathlib.Path],
    repeat: int,
    *,
    duration_secs: int = 600,
) -> dict[str, Any]:
    proj = fixtures.ensure_export_1080p_project(duration_secs=duration_secs, fps=30)
    runs: list[dict[str, Any]] = []

    for i in range(1, repeat + 1):
        load_1m = round(os.getloadavg()[0], 2)
        with tempfile.TemporaryDirectory(prefix=f"zonda-export-{i}-") as td:
            out_dir = pathlib.Path(td)
            cmd = [
                str(bins["export"]),
                "bench-10min",
                "--project", str(proj),
                "--composition", "comp-10min",
                "--out", "bench-10min.mp4",
                "--out-dir", str(out_dir),
            ]
            samples: list[tuple[float, float]] = []
            stop_ev = threading.Event()
            t0 = time.monotonic()
            proc = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)

            def _sampler() -> None:
                while not stop_ev.is_set():
                    rss = _read_proc_rss_mb(proc.pid)
                    if rss is not None:
                        samples.append((time.monotonic() - t0, rss))
                    stop_ev.wait(0.5)

            th = threading.Thread(target=_sampler, daemon=True)
            th.start()
            try:
                stdout, stderr = proc.communicate(timeout=max(180, duration_secs * 3))
            finally:
                stop_ev.set()
                if proc.poll() is None:
                    try:
                        proc.terminate()
                        proc.wait(timeout=3.0)
                    except (OSError, subprocess.TimeoutExpired):
                        try:
                            proc.kill()
                            proc.wait(timeout=3.0)
                        except (OSError, subprocess.TimeoutExpired):
                            pass
                for stream in (proc.stdout, proc.stderr):
                    if stream is not None:
                        try:
                            stream.close()
                        except OSError:
                            pass
                th.join(timeout=2.0)

            if proc.returncode != 0:
                raise RuntimeError(f"export bench-10min failed (rc={proc.returncode}): {stderr.strip()}")
            parsed = parse_export_bench_line(stdout)
            flat = analyze_rss_flatness(samples)
            elapsed_s = parsed["elapsed_s"]
            fps = round(parsed["frames"] / elapsed_s, 2) if elapsed_s > 0 else 0.0
            peak_rss_mb = max(flat["peak_rss_mb"], round(parsed["peak_rss_kb"] / 1024.0, 2))
            runs.append(
                {
                    "run": i,
                    "load_1m": load_1m,
                    "frames": parsed["frames"],
                    "dims": parsed["dims"],
                    "elapsed_s": elapsed_s,
                    "fps": fps,
                    "peak_rss_mb": peak_rss_mb,
                    "rss_before_mb": round(parsed["rss_before_kb"] / 1024.0, 2),
                    "rss_after_mb": round(parsed["rss_after_kb"] / 1024.0, 2),
                    "steady_start_mb": flat["steady_start_mb"],
                    "steady_end_mb": flat["steady_end_mb"],
                    "steady_rss_growth_mb": flat["steady_growth_mb"],
                    "steady_rss_slope_mb_per_min": flat["steady_slope_mb_per_min"],
                    "rss_samples": flat["sample_count"],
                }
            )

    return {
        "duration_secs": duration_secs,
        "metrics": {
            "elapsed_s": summarize_runs([r["elapsed_s"] for r in runs], decimals=2),
            "fps": summarize_runs([r["fps"] for r in runs], decimals=2),
            "peak_rss_mb": summarize_runs([r["peak_rss_mb"] for r in runs], decimals=2),
            "steady_rss_growth_mb": summarize_runs([r["steady_rss_growth_mb"] for r in runs], decimals=2),
            "steady_rss_slope_mb_per_min": summarize_runs([r["steady_rss_slope_mb_per_min"] for r in runs], decimals=3),
        },
        "runs": runs,
    }
