"""Observation helpers: window screenshots, video+frame-time recording, speaker capture, PNG diff."""

from __future__ import annotations

import json
import math
import pathlib
import signal
import struct
import subprocess
import tempfile
import time
import wave
from typing import Any, IO

import build
import runtime

HERE = pathlib.Path(__file__).resolve().parent


def capture_bin() -> pathlib.Path:
    return build.ensure_helper(
        "desk-capture",
        [HERE / "desk-capture.c"],
        pkg_libs=["wayland-client", "libpng"],
        extra_flags=["-lm"],
        protocols=[HERE / "protocols" / "wlr-screencopy-unstable-v1.xml"],
    )


def diff_bin() -> pathlib.Path:
    return build.ensure_helper(
        "desk-diff",
        [HERE / "desk-diff.c"],
        pkg_libs=["libpng"],
        extra_flags=["-lm"],
    )


def list_windows(meta: dict[str, Any]) -> list[dict[str, Any]]:
    """Return all open client windows in the desk's Sway tree."""
    tree = json.loads(runtime.swaymsg(meta, "-t", "get_tree"))
    found: list[dict[str, Any]] = []

    def walk(node: dict[str, Any]) -> None:
        if node.get("pid") is not None and node.get("type") in ("con", "floating_con"):
            rect = node.get("rect") or {}
            if rect.get("width", 0) > 0 and rect.get("height", 0) > 0:
                found.append(
                    {
                        "id": node.get("id"),
                        "pid": node.get("pid"),
                        "name": node.get("name") or "",
                        "app_id": node.get("app_id") or "",
                        "focused": bool(node.get("focused")),
                        "rect": {
                            "x": int(rect["x"]),
                            "y": int(rect["y"]),
                            "w": int(rect["width"]),
                            "h": int(rect["height"]),
                        },
                    }
                )
        for key in ("nodes", "floating_nodes"):
            for child in node.get(key) or []:
                walk(child)

    walk(tree)
    return found


def find_window(meta: dict[str, Any], match: str | None = None) -> dict[str, Any] | None:
    wins = list_windows(meta)
    if not wins:
        return None
    if match:
        low = match.lower()
        for w in wins:
            if low in w["name"].lower() or low in w["app_id"].lower():
                return w
        return None
    for w in wins:
        if w["focused"]:
            return w
    return wins[-1]


def screenshot(
    meta: dict[str, Any],
    out_png: pathlib.Path,
    *,
    target: str = "window",
    window_match: str | None = None,
    cursor: bool = False,
) -> pathlib.Path:
    out_png = pathlib.Path(out_png)
    out_png.parent.mkdir(parents=True, exist_ok=True)
    cmd = [str(capture_bin()), "shot", str(out_png)]
    if target == "window":
        win = find_window(meta, window_match)
        if win is not None:
            r = win["rect"]
            cmd.extend(["--region", f"{r['x']},{r['y']},{r['w']},{r['h']}"])
    if cursor:
        cmd.append("--cursor")
    subprocess.run(cmd, env=meta["env"], check=True)
    return out_png


def compare_images(
    a_png: pathlib.Path,
    b_png: pathlib.Path,
    *,
    diff_png: pathlib.Path | None = None,
    channel: int = 4,
    tolerance: float = 0.005,
) -> dict[str, Any]:
    cmd = [
        str(diff_bin()),
        str(a_png),
        str(b_png),
        "--channel",
        str(channel),
        "--tolerance",
        str(tolerance),
    ]
    if diff_png is not None:
        pathlib.Path(diff_png).parent.mkdir(parents=True, exist_ok=True)
        cmd.insert(3, str(diff_png))
    r = subprocess.run(cmd, capture_output=True, text=True)
    if r.returncode not in (0, 1):
        raise RuntimeError(f"desk-diff failed ({r.returncode}): {r.stderr.strip()}")
    data = json.loads(r.stdout)
    if diff_png is not None:
        data["diff_image"] = str(diff_png)
    return data


class AudioRecorder:
    """Captures the private PipeWire speaker's monitor stream to a WAV file."""

    def __init__(self, meta: dict[str, Any], out_wav: pathlib.Path) -> None:
        self.meta = meta
        self.out_wav = pathlib.Path(out_wav)
        self.proc: subprocess.Popen[Any] | None = None

    def start(self) -> None:
        self.out_wav.parent.mkdir(parents=True, exist_ok=True)
        cmd = [
            "pw-record",
            "--target",
            "desk-speaker",
            "-P",
            "stream.capture.sink=true",
            "--rate",
            "48000",
            "--channels",
            "2",
            "--format",
            "s16",
            str(self.out_wav),
        ]
        self.proc = subprocess.Popen(
            cmd,
            env=self.meta["env"],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        time.sleep(0.08)

    def stop(self) -> dict[str, Any]:
        if self.proc is not None and self.proc.poll() is None:
            self.proc.send_signal(signal.SIGINT)
            try:
                self.proc.wait(timeout=3.0)
            except subprocess.TimeoutExpired:
                self.proc.terminate()
                self.proc.wait(timeout=2.0)
        self.proc = None
        return audio_stats(self.out_wav)


def audio_stats(wav_path: pathlib.Path) -> dict[str, Any]:
    wav_path = pathlib.Path(wav_path)
    if not wav_path.is_file() or wav_path.stat().st_size <= 44:
        return {"path": str(wav_path), "duration_s": 0.0, "peak": 0.0, "rms": 0.0, "peak_db": -120.0, "silent": True}
    with wave.open(str(wav_path), "rb") as w:
        rate = w.getframerate()
        nch = w.getnchannels()
        sw = w.getsampwidth()
        nframes = w.getnframes()
        raw = w.readframes(nframes)
    if sw != 2 or not raw:
        return {"path": str(wav_path), "duration_s": nframes / float(rate or 48000), "peak": 0.0, "rms": 0.0, "peak_db": -120.0, "silent": True}
    count = len(raw) // 2
    samples = struct.unpack(f"<{count}h", raw)
    peak = max((abs(s) for s in samples), default=0) / 32768.0
    sq = sum((s / 32768.0) ** 2 for s in samples)
    rms = math.sqrt(sq / count) if count else 0.0
    peak_db = 20.0 * math.log10(peak) if peak > 1e-6 else -120.0
    return {
        "path": str(wav_path),
        "rate": rate,
        "channels": nch,
        "duration_s": round(nframes / float(rate), 3),
        "peak": round(peak, 5),
        "rms": round(rms, 5),
        "peak_db": round(peak_db, 2),
        "silent": peak < 0.002,
    }


class ScreenRecorder:
    """Records video (MP4), exact frame presentation timestamps (JSONL), and speaker audio (WAV)."""

    def __init__(
        self,
        meta: dict[str, Any],
        out_mp4: pathlib.Path,
        frames_jsonl: pathlib.Path,
        *,
        out_wav: pathlib.Path | None = None,
        fps: int = 30,
        target: str = "screen",
        window_match: str | None = None,
        damage_only: bool = False,
        cursor: bool = True,
    ) -> None:
        self.meta = meta
        self.out_mp4 = pathlib.Path(out_mp4)
        self.frames_jsonl = pathlib.Path(frames_jsonl)
        self.out_wav = pathlib.Path(out_wav) if out_wav else None
        self.fps = fps
        self.target = target
        self.window_match = window_match
        self.damage_only = damage_only
        self.cursor = cursor
        self._cap: subprocess.Popen[Any] | None = None
        self._ff: subprocess.Popen[Any] | None = None
        self._cap_stderr: IO[bytes] | None = None
        self._ff_stderr: IO[bytes] | None = None
        self._audio: AudioRecorder | None = None
        self._raw_mp4: pathlib.Path | None = None
        self._ff_stop_timeout: float = 10.0

    def _capture_dimensions(self) -> tuple[int, int, str | None]:
        scale = float(self.meta.get("scale", 1))
        if self.target == "window":
            win = find_window(self.meta, self.window_match)
            if win is not None:
                r = win["rect"]
                pw = int(round(r["w"] * scale))
                ph = int(round(r["h"] * scale))
                return pw, ph, f"{r['x']},{r['y']},{r['w']},{r['h']}"
        w_s, h_s = self.meta["size"].split("x")
        return int(w_s), int(h_s), None

    def start(self) -> None:
        self.out_mp4.parent.mkdir(parents=True, exist_ok=True)
        self.frames_jsonl.parent.mkdir(parents=True, exist_ok=True)
        pw, ph, region = self._capture_dimensions()

        if self.out_wav is not None:
            self._audio = AudioRecorder(self.meta, self.out_wav)
            self._audio.start()

        cap_cmd = [
            str(capture_bin()),
            "watch",
            "--frames-out",
            str(self.frames_jsonl),
            "--raw-stdout",
            "--fps",
            str(self.fps),
        ]
        if self.damage_only:
            cap_cmd.append("--damage")
        if self.cursor:
            cap_cmd.append("--cursor")
        if region:
            cap_cmd.extend(["--region", region])

        self._raw_mp4 = (
            self.out_mp4.with_suffix(".video.mp4") if self.out_wav else self.out_mp4
        )
        ff_cmd = [
            "ffmpeg",
            "-y",
            "-loglevel",
            "error",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgb24",
            "-s",
            f"{pw}x{ph}",
            "-r",
            str(self.fps),
            "-i",
            "-",
            "-vf",
            "pad=ceil(iw/2)*2:ceil(ih/2)*2",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-pix_fmt",
            "yuv420p",
            str(self._raw_mp4),
        ]
        self._cap_stderr = tempfile.TemporaryFile()
        self._ff_stderr = tempfile.TemporaryFile()
        try:
            self._cap = subprocess.Popen(
                cap_cmd,
                env=self.meta["env"],
                stdout=subprocess.PIPE,
                stderr=self._cap_stderr,
            )
            self._ff = subprocess.Popen(
                ff_cmd,
                stdin=self._cap.stdout,
                stdout=subprocess.DEVNULL,
                stderr=self._ff_stderr,
            )
        except BaseException:
            if self._cap is not None:
                if self._cap.stdout is not None:
                    self._cap.stdout.close()
                if self._cap.poll() is None:
                    self._cap.terminate()
                    try:
                        self._cap.wait(timeout=2.0)
                    except subprocess.TimeoutExpired:
                        self._cap.kill()
                        self._cap.wait(timeout=1.0)
                self._cap = None
            self._cap_stderr.close()
            self._cap_stderr = None
            self._ff_stderr.close()
            self._ff_stderr = None
            if self._audio is not None:
                self._audio.stop()
                self._audio = None
            raise
        assert self._cap.stdout is not None
        self._cap.stdout.close()

    @staticmethod
    def _read_and_close_stderr(fh: IO[bytes] | None) -> str:
        if fh is None:
            return ""
        try:
            fh.seek(0)
            data = fh.read()
            return data.decode("utf-8", errors="replace").strip()[-500:]
        finally:
            fh.close()

    def stop(self) -> dict[str, Any]:
        cap = self._cap
        ff = self._ff
        cap_stderr_fh = self._cap_stderr
        ff_stderr_fh = self._ff_stderr
        audio = self._audio
        self._cap = None
        self._ff = None
        self._cap_stderr = None
        self._ff_stderr = None
        self._audio = None

        cap_error: str | None = None
        ff_error: str | None = None
        try:
            if cap is not None:
                sent_sigterm = False
                cap_killed = False
                if cap.poll() is None:
                    sent_sigterm = True
                    cap.send_signal(signal.SIGTERM)
                    try:
                        cap.wait(timeout=3.0)
                    except subprocess.TimeoutExpired:
                        cap_killed = True
                        cap.kill()
                        cap.wait(timeout=2.0)
                cap_rc = cap.returncode
                cap_err_text = self._read_and_close_stderr(cap_stderr_fh)
                cap_stderr_fh = None
                if cap_killed:
                    cap_error = f"desk-capture timed out on SIGTERM and was killed{': ' + cap_err_text if cap_err_text else ''}"
                elif sent_sigterm:
                    # Clean handler exits 0; shell/wrapper or pre-handler SIGTERM exits -SIGTERM or 128+SIGTERM.
                    if cap_rc not in (0, -signal.SIGTERM, 128 + signal.SIGTERM):
                        cap_error = f"desk-capture failed (rc={cap_rc}){': ' + cap_err_text if cap_err_text else ''}"
                elif cap_rc != 0:
                    cap_error = f"desk-capture exited early (rc={cap_rc}){': ' + cap_err_text if cap_err_text else ''}"

            if ff is not None:
                ff_stderr_bytes = b""
                timed_out = False
                timeout_s = self._ff_stop_timeout
                if ff_stderr_fh is not None:
                    try:
                        ff.wait(timeout=timeout_s)
                    except subprocess.TimeoutExpired:
                        timed_out = True
                        ff.kill()
                        try:
                            ff.wait(timeout=5.0)
                        except subprocess.TimeoutExpired:
                            pass
                    err_text = self._read_and_close_stderr(ff_stderr_fh)
                    ff_stderr_fh = None
                else:
                    try:
                        _, err_out = ff.communicate(timeout=timeout_s)
                        if err_out:
                            ff_stderr_bytes = err_out
                    except subprocess.TimeoutExpired as exc:
                        timed_out = True
                        if exc.stderr:
                            ff_stderr_bytes = exc.stderr
                        ff.kill()
                        try:
                            _, tail_err = ff.communicate(timeout=5.0)
                            if tail_err:
                                ff_stderr_bytes += tail_err
                        except subprocess.TimeoutExpired:
                            if ff.stderr is not None:
                                ff.stderr.close()
                    err_text = ff_stderr_bytes.decode("utf-8", errors="replace").strip()[-500:]
                if timed_out:
                    ff_error = f"ffmpeg recording timed out after {timeout_s:g}s{': ' + err_text if err_text else ''}"
                elif ff.returncode != 0:
                    ff_error = f"ffmpeg recording failed (rc={ff.returncode}){': ' + err_text if err_text else ''}"
        finally:
            if cap_stderr_fh is not None:
                cap_stderr_fh.close()
            if ff_stderr_fh is not None:
                ff_stderr_fh.close()
            audio_info = audio.stop() if audio else None

        if ff_error is not None and cap_error is not None:
            raise RuntimeError(f"{cap_error}; {ff_error}")
        if cap_error is not None:
            raise RuntimeError(cap_error)
        if ff_error is not None:
            raise RuntimeError(ff_error)

        if self.out_wav and self._raw_mp4 and self._raw_mp4.is_file():
            if self.out_wav.is_file() and self.out_wav.stat().st_size > 44:
                subprocess.run(
                    [
                        "ffmpeg",
                        "-y",
                        "-loglevel",
                        "error",
                        "-i",
                        str(self._raw_mp4),
                        "-i",
                        str(self.out_wav),
                        "-c:v",
                        "copy",
                        "-c:a",
                        "aac",
                        "-shortest",
                        str(self.out_mp4),
                    ],
                    check=True,
                )
                self._raw_mp4.unlink(missing_ok=True)
            else:
                self._raw_mp4.replace(self.out_mp4)

        frames = []
        if self.frames_jsonl.is_file():
            for line in self.frames_jsonl.read_text().splitlines():
                if line.strip():
                    frames.append(json.loads(line))
        dts = [f["dt_ms"] for f in frames[1:] if f.get("dt_ms", 0) > 0]
        return {
            "video": str(self.out_mp4),
            "frames_jsonl": str(self.frames_jsonl),
            "frame_count": len(frames),
            "median_dt_ms": round(sorted(dts)[len(dts) // 2], 2) if dts else 0.0,
            "audio": audio_info,
        }
