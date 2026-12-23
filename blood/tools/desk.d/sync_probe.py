"""Black-box A/V sync measurement at the compositor's own display timestamps."""

from __future__ import annotations

import json
import pathlib
import signal
import statistics
import subprocess
import time
from typing import Any

import build
import observe

HERE = pathlib.Path(__file__).resolve().parent


def beep_probe_bin() -> pathlib.Path:
    return build.ensure_helper(
        "desk-beep-probe",
        [HERE / "desk-beep-probe.c"],
        pkg_libs=["libpipewire-0.3"],
        extra_flags=["-lm"],
    )


def detect_flashes(
    frames_jsonl: pathlib.Path,
    *,
    min_jump: float = 25.0,
    min_gap_ms: float = 250.0,
    explicit_threshold: float | None = None,
) -> list[dict[str, Any]]:
    """Detect visual flash rising edges from compositor-stamped frames."""
    frames: list[dict[str, Any]] = []
    if not frames_jsonl.is_file():
        return []
    for line in frames_jsonl.read_text().splitlines():
        if line.strip():
            frames.append(json.loads(line))
    if not frames:
        return []

    lumas = [float(f["mean_luma"]) for f in frames]
    lo = min(lumas)
    hi = max(lumas)
    if explicit_threshold is not None:
        thresh = explicit_threshold
    else:
        if hi - lo < min_jump:
            return []
        thresh = lo + (hi - lo) * 0.5

    flashes: list[dict[str, Any]] = []
    lit = False
    last_ns = 0
    for f in frames:
        luma = float(f["mean_luma"])
        ns = int(f["shown_ns"])
        now_lit = luma >= thresh
        if now_lit and not lit:
            if not last_ns or (ns - last_ns) >= int(min_gap_ms * 1e6):
                flashes.append({"shown_ns": ns, "frame": int(f["frame"]), "mean_luma": luma})
                last_ns = ns
        lit = now_lit
    return flashes


def match_flashes_and_beeps(
    flashes: list[dict[str, Any]],
    beeps_ns: list[int],
    *,
    window_ms: float = 400.0,
) -> dict[str, Any]:
    """Pair each display flash timestamp with the closest audio beep timestamp."""
    pairs: list[dict[str, Any]] = []
    offsets: list[float] = []
    max_win_ns = int(window_ms * 1e6)

    for idx, fl in enumerate(flashes):
        fns = int(fl["shown_ns"])
        best_b = min(beeps_ns, key=lambda b: abs(b - fns), default=None)
        if best_b is not None and abs(best_b - fns) <= max_win_ns:
            off_ms = (best_b - fns) / 1e6
            offsets.append(off_ms)
            pairs.append(
                {
                    "index": idx,
                    "flash_ns": fns,
                    "beep_ns": best_b,
                    "offset_ms": round(off_ms, 2),
                }
            )
        else:
            pairs.append({"index": idx, "flash_ns": fns, "beep_ns": None, "offset_ms": None})

    result: dict[str, Any] = {
        "flash_count": len(flashes),
        "beep_count": len(beeps_ns),
        "matched_count": len(offsets),
        "pairs": pairs,
        "offsets_ms": [round(o, 2) for o in offsets],
    }
    if offsets:
        result.update(
            {
                "mean_ms": round(statistics.mean(offsets), 2),
                "min_ms": round(min(offsets), 2),
                "max_ms": round(max(offsets), 2),
                "max_abs_ms": round(max(abs(o) for o in offsets), 2),
            }
        )
    else:
        result.update({"mean_ms": None, "min_ms": None, "max_ms": None, "max_abs_ms": None})
    return result


class SyncMonitor:
    """Simultaneously watches display frame timestamps (via screencopy) and speaker beeps (via PipeWire)."""

    def __init__(
        self,
        meta: dict[str, Any],
        frames_jsonl: pathlib.Path,
        *,
        target: str = "window",
        window_match: str | None = None,
        audio_thresh: float = 0.02,
    ) -> None:
        self.meta = meta
        self.frames_jsonl = pathlib.Path(frames_jsonl)
        self.target = target
        self.window_match = window_match
        self.audio_thresh = audio_thresh
        self._cap: subprocess.Popen[Any] | None = None
        self._probe: subprocess.Popen[Any] | None = None

    def start(self) -> None:
        self.frames_jsonl.parent.mkdir(parents=True, exist_ok=True)
        self._probe = subprocess.Popen(
            [str(beep_probe_bin()), str(self.audio_thresh)],
            env=self.meta["env"],
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            text=True,
        )
        cap_cmd = [
            str(observe.capture_bin()),
            "watch",
            "--damage",
            "--frames-out",
            str(self.frames_jsonl),
        ]
        if self.target == "window":
            win = observe.find_window(self.meta, self.window_match)
            if win is not None:
                r = win["rect"]
                cap_cmd.extend(["--region", f"{r['x']},{r['y']},{r['w']},{r['h']}"])
        self._cap = subprocess.Popen(
            cap_cmd,
            env=self.meta["env"],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        # Allow PipeWire stream to connect and settle before the app triggers flashes.
        time.sleep(0.35)

    def stop(self, *, min_jump: float = 25.0, flash_threshold: float | None = None) -> dict[str, Any]:
        if self._cap is not None and self._cap.poll() is None:
            self._cap.send_signal(signal.SIGTERM)
            try:
                self._cap.wait(timeout=2.0)
            except subprocess.TimeoutExpired:
                self._cap.kill()
                self._cap.wait(timeout=1.0)
        beeps_ns: list[int] = []
        if self._probe is not None:
            if self._probe.poll() is None:
                self._probe.send_signal(signal.SIGTERM)
            out, _ = self._probe.communicate(timeout=3.0)
            for line in out.splitlines():
                parts = line.split()
                if len(parts) >= 2 and parts[0] == "beep":
                    beeps_ns.append(int(parts[1]))
        self._cap = None
        self._probe = None

        flashes = detect_flashes(
            self.frames_jsonl,
            min_jump=min_jump,
            explicit_threshold=flash_threshold,
        )
        res = match_flashes_and_beeps(flashes, beeps_ns)
        res["frames_jsonl"] = str(self.frames_jsonl)
        return res
