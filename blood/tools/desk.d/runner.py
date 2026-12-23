"""Plain-English `.desk` test script parser and runner with condition waits and failure screenshots."""

from __future__ import annotations

import json
import os
import pathlib
import re
import shlex
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from dataclasses import dataclass
from typing import Any

import input as desk_input
import observe
import portal
import runtime
import sync_probe

VAR_RE = re.compile(r"\$\{([A-Za-z_][A-Za-z0-9_]*)\}")

KNOWN_VERBS = {
    "screen",
    "timeout",
    "layout",
    "start",
    "daemon",
    "stop-app",
    "wait",
    "sleep",
    "remember",
    "press",
    "keys",
    "hold",
    "key-down",
    "key-up",
    "type",
    "move",
    "click",
    "double-click",
    "button-down",
    "button-up",
    "drag",
    "scroll",
    "shot",
    "record-start",
    "record-stop",
    "audio-start",
    "audio-stop",
    "sync-start",
    "sync-stop",
    "dialog-choose",
    "dialog-cancel",
    "expect",
}

INPUT_VERBS = {
    "press",
    "keys",
    "hold",
    "key-down",
    "key-up",
    "type",
    "move",
    "click",
    "double-click",
    "button-down",
    "button-up",
    "drag",
    "scroll",
}


class StepFailure(Exception):
    def __init__(self, step: "Step", reason: str) -> None:
        super().__init__(reason)
        self.step = step
        self.reason = reason


class ScriptParseError(ValueError):
    def __init__(self, line_no: int, raw: str, reason: str) -> None:
        super().__init__(reason)
        self.line_no = line_no
        self.raw = raw
        self.reason = reason


@dataclass
class Step:
    line_no: int
    raw: str
    verb: str
    args: list[str]


def parse_duration(tok: str) -> float:
    s = tok.strip().lower()
    if s.endswith("ms"):
        return float(s[:-2]) / 1000.0
    if s.endswith("s"):
        return float(s[:-1])
    return float(s)


def expand_vars(text: str, variables: dict[str, str]) -> str:
    def repl(m: re.Match[str]) -> str:
        k = m.group(1)
        if k not in variables:
            raise ValueError(f"undefined variable ${{{k}}}")
        return variables[k]

    out = text
    for _ in range(3):
        nxt = VAR_RE.sub(repl, out)
        if nxt == out:
            break
        out = nxt
    return out


def parse_script(path: pathlib.Path, variables: dict[str, str]) -> list[Step]:
    steps: list[Step] = []
    for idx, raw_line in enumerate(path.read_text(encoding="utf-8").splitlines(), start=1):
        stripped = raw_line.strip()
        if not stripped or stripped.startswith("#"):
            continue
        try:
            expanded = expand_vars(stripped, variables)
        except ValueError as exc:
            raise ScriptParseError(idx, stripped, f"{path}:{idx}: {exc}") from exc
        try:
            tokens = shlex.split(expanded)
        except ValueError as exc:
            raise ScriptParseError(idx, stripped, f"{path}:{idx}: syntax error: {exc}") from exc
        if not tokens:
            continue
        verb = tokens[0].lower()
        if verb not in KNOWN_VERBS:
            raise ScriptParseError(idx, stripped, f"{path}:{idx}: unknown command '{tokens[0]}'")
        steps.append(Step(line_no=idx, raw=stripped, verb=verb, args=tokens[1:]))
    return steps


def _parse_kv(args: list[str]) -> tuple[list[str], dict[str, str]]:
    pos: list[str] = []
    kv: dict[str, str] = {}
    for a in args:
        if "=" in a and not a.startswith("-") and not a.startswith("/"):
            k, v = a.split("=", 1)
            if k.isidentifier():
                kv[k] = v
                continue
        pos.append(a)
    return pos, kv


def _resolve_coord(tok: str, meta: dict[str, Any], win: dict[str, Any] | None) -> tuple[float, float]:
    screen_mode = False
    if tok.startswith("screen:"):
        screen_mode = True
        tok = tok[len("screen:") :]
    if "," not in tok:
        raise ValueError(f"coordinate must be x,y (got '{tok}')")
    xs, ys = tok.split(",", 1)

    if not screen_mode and win is not None:
        r = win["rect"]
        bx, by, bw, bh = float(r["x"]), float(r["y"]), float(r["w"]), float(r["h"])
    else:
        ic = desk_input.InputClient(meta)
        ew, eh = ic.output_logical_size()
        bx, by, bw, bh = 0.0, 0.0, float(ew), float(eh)

    def axis(s: str, base: float, span: float) -> float:
        s = s.strip()
        if s.endswith("%"):
            return base + span * (float(s[:-1]) / 100.0)
        return base + float(s)

    return axis(xs, bx, bw), axis(ys, by, bh)


def _image_is_uniform_black(png_path: pathlib.Path, black_ref: pathlib.Path) -> bool:
    res = observe.compare_images(png_path, black_ref, channel=3, tolerance=0.0005)
    return bool(res["match"])


def run_script(
    script_path: pathlib.Path,
    *,
    out_dir: pathlib.Path,
    project_dir: pathlib.Path | None = None,
    variables: dict[str, str] | None = None,
    size: str = "1280x800",
    scale: str = "1",
    hz: int = 120,
    layout: str = "us",
    portal_enabled: bool = True,
    keep_desk: bool = False,
) -> dict[str, Any]:
    script_path = script_path.resolve()
    out_dir = out_dir.resolve()
    out_dir.mkdir(parents=True, exist_ok=True)
    tmp_dir = out_dir / ".desk-tmp"
    tmp_dir.mkdir(parents=True, exist_ok=True)

    vars_map: dict[str, str] = {
        "OUT": str(out_dir),
        "SCRIPT_DIR": str(script_path.parent),
    }
    if project_dir is not None:
        vars_map["PROJECT"] = str(project_dir.resolve())
    if variables:
        vars_map.update(variables)

    t0 = time.monotonic()
    meta: dict[str, Any] | None = None
    watch_r = -1
    watch_w = -1
    guard_exe: pathlib.Path | None = None
    app_proc: subprocess.Popen[Any] | None = None
    app_watch_w = -1
    daemons: list[tuple[subprocess.Popen[Any], int]] = []
    app_log_path = out_dir / "app.log"
    app_log_file = open(app_log_path, "wb")
    recorder: observe.ScreenRecorder | None = None
    audio_rec: observe.AudioRecorder | None = None
    sync_mon: sync_probe.SyncMonitor | None = None
    current_step: Step | None = None

    shots: dict[str, str] = {}
    sync_result: dict[str, Any] | None = None
    recorded_audio: dict[str, dict[str, Any]] = {}
    ref_frame_path = tmp_dir / "ref.png"
    probe_frame_path = tmp_dir / "probe.png"
    has_ref_frame = False
    active_window_match: str | None = None

    def read_app_log() -> str:
        try:
            app_log_file.flush()
            return app_log_path.read_text(encoding="utf-8", errors="replace")
        except Exception:
            return ""

    def capture_ref(m: dict[str, Any]) -> None:
        nonlocal has_ref_frame
        observe.screenshot(m, ref_frame_path, target="window", window_match=active_window_match)
        has_ref_frame = True

    def spawn_guarded(
        cmd: list[str], *, env: dict[str, str], stdout: Any
    ) -> tuple[subprocess.Popen[Any], int]:
        """Run a child subtree under desk-guard tied to this runner's lifetime via a watch pipe."""
        nonlocal guard_exe
        if guard_exe is None:
            guard_exe = runtime.guard_bin()
        pr, pw = os.pipe()
        os.set_inheritable(pr, True)
        try:
            proc = subprocess.Popen(
                [str(guard_exe), "--watch-fd", str(pr), "--", *cmd],
                env=env,
                stdout=stdout,
                stderr=subprocess.STDOUT,
                stdin=subprocess.DEVNULL,
                pass_fds=(pr,),
                close_fds=True,
                start_new_session=True,
            )
        except Exception:
            os.close(pr)
            os.close(pw)
            raise
        os.close(pr)
        return proc, pw

    def stop_guarded(proc: subprocess.Popen[Any] | None, wfd: int) -> None:
        if wfd >= 0:
            try:
                os.close(wfd)
            except OSError:
                pass
        if proc is not None and proc.poll() is None:
            try:
                os.killpg(os.getpgid(proc.pid), signal.SIGTERM)
            except Exception:
                try:
                    proc.terminate()
                except Exception:
                    pass
            try:
                proc.wait(timeout=3.0)
            except subprocess.TimeoutExpired:
                try:
                    os.killpg(os.getpgid(proc.pid), signal.SIGKILL)
                except Exception:
                    try:
                        proc.kill()
                    except Exception:
                        pass
                try:
                    proc.wait(timeout=1.0)
                except Exception:
                    pass

    def stop_app_proc() -> None:
        nonlocal app_proc, app_watch_w
        stop_guarded(app_proc, app_watch_w)
        app_proc = None
        app_watch_w = -1

    try:
        steps = parse_script(script_path, vars_map)

        # Allow top-of-script `screen` / `layout` directives before starting the desk.
        default_timeout = 10.0
        for st in steps:
            current_step = st
            if st.verb == "screen":
                pos, kv = _parse_kv(st.args)
                if pos:
                    spec = pos[0]
                    if "@" in spec:
                        size, hz_s = spec.split("@", 1)
                        hz = int(hz_s.rstrip("Hzhz"))
                    else:
                        size = spec
                if "scale" in kv:
                    scale = kv["scale"]
                if "hz" in kv:
                    hz = int(kv["hz"])
            elif st.verb == "timeout" and st.args:
                default_timeout = parse_duration(st.args[0])
            elif st.verb == "start":
                break
        current_step = None

        # Create a watchdog pipe only when the desk should be torn down on exit/crash.
        # Under --keep, omit --watch-fd so desk-guard keeps the desktop alive after runner exits.
        if not keep_desk:
            watch_r, watch_w = os.pipe()
            os.set_inheritable(watch_r, True)

        meta = runtime.start_desk(
            size=size,
            scale=scale,
            hz=hz,
            layout=layout,
            portal=portal_enabled,
            work_dir=out_dir / ".desk-state",
            watch_fd=watch_r if watch_r >= 0 else None,
        )
        if watch_r >= 0:
            os.close(watch_r)
            watch_r = -1
        ic = desk_input.InputClient(meta)

        for idx, st in enumerate(steps):
            current_step = st
            next_step = steps[idx + 1] if idx + 1 < len(steps) else None
            # Auto-snapshot before any input step if followed by `wait change`.
            if (
                st.verb in INPUT_VERBS
                and next_step is not None
                and next_step.verb == "wait"
                and next_step.args[:1] == ["change"]
                and not has_ref_frame
            ):
                capture_ref(meta)

            if st.verb == "screen":
                continue
            elif st.verb == "timeout":
                default_timeout = parse_duration(st.args[0])
            elif st.verb == "layout":
                if not st.args:
                    raise StepFailure(st, "layout requires a layout name (e.g. us, es, latam, us(intl))")
                ic.layout(st.args[0])
                meta["layout"] = st.args[0]
            elif st.verb == "daemon":
                if not st.args:
                    raise StepFailure(st, "daemon requires a command")
                d_log = open(out_dir / f"daemon-{len(daemons)}.log", "wb")
                try:
                    dp, dw = spawn_guarded(st.args, env=meta["env"], stdout=d_log)
                finally:
                    d_log.close()
                daemons.append((dp, dw))
            elif st.verb == "start":
                if not st.args:
                    raise StepFailure(st, "start requires a command")
                stop_app_proc()
                cmd_env = dict(meta["env"])
                cmd_args = list(st.args)
                while cmd_args and "=" in cmd_args[0] and cmd_args[0].split("=", 1)[0].isidentifier():
                    k, v = cmd_args.pop(0).split("=", 1)
                    cmd_env[k] = v
                if not cmd_args:
                    raise StepFailure(st, "start has no executable after env assignments")
                app_proc, app_watch_w = spawn_guarded(cmd_args, env=cmd_env, stdout=app_log_file)
                has_ref_frame = False
            elif st.verb == "stop-app":
                stop_app_proc()
            elif st.verb == "remember":
                capture_ref(meta)
            elif st.verb == "sleep":
                time.sleep(parse_duration(st.args[0]))
            elif st.verb == "press":
                if not st.args:
                    raise StepFailure(st, "press requires a key or chord")
                ic.press(st.args[0])
            elif st.verb == "keys":
                for k in st.args:
                    ic.press(k)
                    time.sleep(0.015)
            elif st.verb == "hold":
                if len(st.args) < 2:
                    raise StepFailure(st, "hold requires KEY DURATION")
                ic.hold(st.args[0], parse_duration(st.args[1]))
            elif st.verb == "key-down":
                ic.key_down(st.args[0])
            elif st.verb == "key-up":
                ic.key_up(st.args[0])
            elif st.verb == "type":
                ic.type_text(" ".join(st.args))
            elif st.verb == "move":
                win = observe.find_window(meta, active_window_match)
                x, y = _resolve_coord(st.args[0], meta, win)
                ic.move(x, y)
            elif st.verb in ("click", "double-click"):
                win = observe.find_window(meta, active_window_match)
                btn = "left"
                mods: list[str] = []
                coord_tok = st.args[-1]
                for tok in st.args[:-1]:
                    if "+" in tok:
                        parts = tok.split("+")
                        mods.extend(parts[:-1])
                        btn = parts[-1]
                    elif tok.lower() in desk_input.MOD_ALIASES:
                        mods.append(tok)
                    else:
                        btn = tok
                x, y = _resolve_coord(coord_tok, meta, win)
                ic.click(x, y, button=btn, mods=mods, count=2 if st.verb == "double-click" else 1)
            elif st.verb == "button-down":
                ic.button_down(st.args[0] if st.args else "left")
            elif st.verb == "button-up":
                ic.button_up(st.args[0] if st.args else "left")
            elif st.verb == "drag":
                pos, kv = _parse_kv(st.args)
                toks = [t for t in pos if t != "to"]
                btn = "left"
                if len(toks) == 3:
                    btn, p1, p2 = toks
                elif len(toks) == 2:
                    p1, p2 = toks
                else:
                    raise StepFailure(st, "drag requires [button] x1,y1 to x2,y2")
                win = observe.find_window(meta, active_window_match)
                x1, y1 = _resolve_coord(p1, meta, win)
                x2, y2 = _resolve_coord(p2, meta, win)
                ic.drag(x1, y1, x2, y2, button=btn, steps=int(kv.get("steps", "16")))
            elif st.verb == "scroll":
                pos, kv = _parse_kv(st.args)
                if len(pos) < 2:
                    raise StepFailure(st, "scroll requires <up|down|left|right> <amount> [smooth] [mods]")
                direction = pos[0]
                amount = float(pos[1])
                smooth = "smooth" in pos[2:]
                mods = [t for t in pos[2:] if t != "smooth"]
                ic.scroll(direction, amount, smooth=smooth, mods=mods, steps=int(kv.get("steps", "8")))
            elif st.verb == "shot":
                if not st.args:
                    raise StepFailure(st, "shot requires a name")
                name = st.args[0]
                target = st.args[1] if len(st.args) > 1 else "window"
                out_png = out_dir / f"{name}.png"
                observe.screenshot(meta, out_png, target=target, window_match=active_window_match)
                shots[name] = str(out_png)
                shutil.copyfile(out_png, ref_frame_path)
                has_ref_frame = True
            elif st.verb == "record-start":
                pos, kv = _parse_kv(st.args)
                name = pos[0] if pos else "recording"
                target = pos[1] if len(pos) > 1 else "screen"
                fps = int(kv.get("fps", "30"))
                recorder = observe.ScreenRecorder(
                    meta,
                    out_dir / f"{name}.mp4",
                    out_dir / f"{name}.frames.jsonl",
                    out_wav=out_dir / f"{name}.wav",
                    fps=fps,
                    target=target,
                    window_match=active_window_match,
                )
                recorder.start()
            elif st.verb == "record-stop":
                if recorder is None:
                    raise StepFailure(st, "record-stop called without record-start")
                info = recorder.stop()
                recorder = None
                if info.get("audio"):
                    recorded_audio[pathlib.Path(info["audio"]["path"]).stem] = info["audio"]
            elif st.verb == "audio-start":
                name = st.args[0] if st.args else "audio"
                audio_rec = observe.AudioRecorder(meta, out_dir / f"{name}.wav")
                audio_rec.start()
            elif st.verb == "audio-stop":
                if audio_rec is None:
                    raise StepFailure(st, "audio-stop called without audio-start")
                info = audio_rec.stop()
                recorded_audio[pathlib.Path(info["path"]).stem] = info
                audio_rec = None
            elif st.verb == "sync-start":
                target = st.args[0] if st.args else "window"
                sync_mon = sync_probe.SyncMonitor(
                    meta,
                    out_dir / "sync.frames.jsonl",
                    target=target,
                    window_match=active_window_match,
                )
                sync_mon.start()
            elif st.verb == "sync-stop":
                if sync_mon is None:
                    raise StepFailure(st, "sync-stop called without sync-start")
                _, kv = _parse_kv(st.args)
                sync_result = sync_mon.stop()
                sync_mon = None
                (out_dir / "sync.json").write_text(json.dumps(sync_result, indent=2) + "\n")
                if "max" in kv:
                    limit_ms = parse_duration(kv["max"]) * 1000.0
                    err = sync_probe.validate_sync(sync_result, max_ms=limit_ms)
                    if err is not None:
                        raise StepFailure(st, err)
            elif st.verb == "dialog-choose":
                pos, kv = _parse_kv(st.args)
                if not pos:
                    raise StepFailure(st, "dialog-choose requires a file path")
                t_out = parse_duration(kv.get("timeout", f"{default_timeout}s"))
                try:
                    portal.choose_file(meta, pos[0], timeout=t_out)
                except Exception as exc:
                    raise StepFailure(st, str(exc)) from exc
            elif st.verb == "dialog-cancel":
                _, kv = _parse_kv(st.args)
                t_out = parse_duration(kv.get("timeout", f"{default_timeout}s"))
                try:
                    portal.cancel_dialog(meta, timeout=t_out)
                except Exception as exc:
                    raise StepFailure(st, str(exc)) from exc
            elif st.verb == "wait":
                if not st.args:
                    raise StepFailure(st, "wait requires a condition (window|change|still|text|file|sound|exit)")
                kind = st.args[0].lower()
                pos, kv = _parse_kv(st.args[1:])
                t_out = parse_duration(kv.get("timeout", f"{default_timeout}s"))
                deadline = time.monotonic() + t_out

                if kind == "window":
                    match_s = pos[0] if pos else None
                    active_window_match = match_s
                    win = None
                    while time.monotonic() < deadline:
                        if app_proc is not None and app_proc.poll() is not None:
                            raise StepFailure(
                                st,
                                f"app exited with code {app_proc.returncode} before opening a window",
                            )
                        win = observe.find_window(meta, match_s)
                        if win is not None:
                            break
                        time.sleep(0.05)
                    if win is None:
                        desc = f" matching '{match_s}'" if match_s else ""
                        raise StepFailure(st, f"no window{desc} opened within {t_out:.1f}s")
                    # Wait briefly for the first rendered frame and record it as reference.
                    time.sleep(0.15)
                    capture_ref(meta)
                elif kind == "change":
                    min_frac = float(kv.get("min", "0.0005"))
                    if not has_ref_frame:
                        capture_ref(meta)
                    last_frac = 0.0
                    changed_ok = False
                    while time.monotonic() < deadline:
                        observe.screenshot(meta, probe_frame_path, target="window", window_match=active_window_match)
                        diff = observe.compare_images(
                            ref_frame_path, probe_frame_path, channel=4, tolerance=min_frac
                        )
                        last_frac = float(diff["changed_fraction"])
                        if not diff["match"] or last_frac >= min_frac:
                            changed_ok = True
                            shutil.copyfile(probe_frame_path, ref_frame_path)
                            break
                        time.sleep(0.05)
                    if not changed_ok:
                        raise StepFailure(
                            st,
                            f"picture did not change within {t_out:.1f}s "
                            f"(last diff {last_frac:.6f} < {min_frac:.6f})",
                        )
                elif kind == "still":
                    quiet_s = parse_duration(pos[0]) if pos else parse_duration(kv.get("quiet", "300ms"))
                    observe.screenshot(meta, ref_frame_path, target="window", window_match=active_window_match)
                    still_since = time.monotonic()
                    still_ok = False
                    while time.monotonic() < deadline:
                        time.sleep(0.06)
                        observe.screenshot(meta, probe_frame_path, target="window", window_match=active_window_match)
                        diff = observe.compare_images(
                            ref_frame_path, probe_frame_path, channel=4, tolerance=0.0005
                        )
                        if diff["match"]:
                            if time.monotonic() - still_since >= quiet_s:
                                still_ok = True
                                break
                        else:
                            shutil.copyfile(probe_frame_path, ref_frame_path)
                            still_since = time.monotonic()
                    if not still_ok:
                        raise StepFailure(st, f"picture kept changing; never still for {quiet_s:.2f}s within {t_out:.1f}s")
                elif kind == "text":
                    if not pos:
                        raise StepFailure(st, "wait text requires a pattern")
                    pat = pos[0]
                    found = False
                    while time.monotonic() < deadline:
                        titles = " ".join(w["name"] for w in observe.list_windows(meta))
                        if pat in read_app_log() or pat in titles:
                            found = True
                            break
                        time.sleep(0.05)
                    if not found:
                        raise StepFailure(st, f"text '{pat}' not found in app output or window titles within {t_out:.1f}s")
                elif kind == "file":
                    if not pos:
                        raise StepFailure(st, "wait file requires a path")
                    fpath = pathlib.Path(pos[0])
                    want_sub = kv.get("contains")
                    ok = False
                    while time.monotonic() < deadline:
                        if fpath.is_file() and fpath.stat().st_size > 0:
                            if want_sub is None or want_sub in fpath.read_text(errors="replace"):
                                ok = True
                                break
                        time.sleep(0.05)
                    if not ok:
                        raise StepFailure(st, f"file '{fpath}' condition not met within {t_out:.1f}s")
                elif kind == "sound":
                    probe_wav = tmp_dir / "sound-probe.wav"
                    heard = False
                    while time.monotonic() < deadline:
                        ar = observe.AudioRecorder(meta, probe_wav)
                        ar.start()
                        time.sleep(0.25)
                        info = ar.stop()
                        if not info["silent"]:
                            heard = True
                            break
                    if not heard:
                        raise StepFailure(st, f"no sound detected on speaker within {t_out:.1f}s")
                elif kind == "exit":
                    want_code = int(kv["code"]) if "code" in kv else (int(pos[0]) if pos else None)
                    if app_proc is None:
                        raise StepFailure(st, "wait exit called with no running app")
                    while time.monotonic() < deadline:
                        if app_proc.poll() is not None:
                            break
                        time.sleep(0.03)
                    if app_proc.poll() is None:
                        raise StepFailure(st, f"app did not exit within {t_out:.1f}s")
                    if want_code is not None and app_proc.returncode != want_code:
                        raise StepFailure(st, f"app exited with code {app_proc.returncode}, expected {want_code}")
                else:
                    raise StepFailure(st, f"unknown wait condition '{kind}'")
            elif st.verb == "expect":
                if not st.args:
                    raise StepFailure(st, "expect requires a check (shot|diff|text|file|sound|sync|window-closed|exit)")
                kind = st.args[0].lower()
                pos, kv = _parse_kv(st.args[1:])
                if kind == "shot":
                    # expect shot NAME matches GOLDEN.png [tolerance=...] [channel=...]
                    toks = [t for t in pos if t != "matches"]
                    if len(toks) < 2:
                        raise StepFailure(st, "expect shot requires NAME matches GOLDEN.png")
                    name, golden = toks[0], pathlib.Path(toks[1])
                    actual = pathlib.Path(shots.get(name, str(out_dir / f"{name}.png")))
                    diff_out = out_dir / f"{name}.diff.png"
                    res = observe.compare_images(
                        golden,
                        actual,
                        diff_png=diff_out,
                        channel=int(kv.get("channel", "4")),
                        tolerance=float(kv.get("tolerance", "0.005")),
                    )
                    if not res["match"]:
                        raise StepFailure(
                            st,
                            f"shot '{name}' differed from '{golden}': "
                            f"{res['changed_fraction']*100:.3f}% pixels changed "
                            f"(max delta {res['max_channel_diff']}); diff image: {diff_out}",
                        )
                elif kind == "diff":
                    if len(pos) < 2:
                        raise StepFailure(st, "expect diff requires SHOTA SHOTB [min=0.0005]")
                    pa = pathlib.Path(shots.get(pos[0], str(out_dir / f"{pos[0]}.png")))
                    pb = pathlib.Path(shots.get(pos[1], str(out_dir / f"{pos[1]}.png")))
                    min_frac = float(kv.get("min", "0.0005"))
                    diff_out = out_dir / f"{pos[0]}-vs-{pos[1]}.diff.png"
                    res = observe.compare_images(pa, pb, diff_png=diff_out, channel=4, tolerance=min_frac)
                    if res["changed_fraction"] < min_frac:
                        raise StepFailure(
                            st,
                            f"shots '{pos[0]}' and '{pos[1]}' look identical "
                            f"({res['changed_fraction']:.6f} < {min_frac:.6f}); diff: {diff_out}",
                        )
                elif kind == "text":
                    if not pos:
                        raise StepFailure(st, "expect text requires a substring")
                    want = pos[0]
                    titles = " ".join(w["name"] for w in observe.list_windows(meta))
                    if want not in read_app_log() and want not in titles:
                        raise StepFailure(st, f"expected text '{want}' not found in app output or window titles")
                elif kind == "file":
                    if not pos:
                        raise StepFailure(st, "expect file requires a path")
                    fpath = pathlib.Path(pos[0])
                    if not fpath.is_file():
                        raise StepFailure(st, f"expected file does not exist: {fpath}")
                    if "contains" in kv:
                        txt = fpath.read_text(encoding="utf-8", errors="replace")
                        if kv["contains"] not in txt:
                            raise StepFailure(st, f"file '{fpath}' does not contain '{kv['contains']}'")
                elif kind == "sound":
                    name = pos[0] if pos else "audio"
                    info = recorded_audio.get(name) or observe.audio_stats(out_dir / f"{name}.wav")
                    if info.get("silent", True):
                        raise StepFailure(st, f"expected non-silent sound in '{info['path']}' (peak_db={info.get('peak_db')})")
                elif kind == "sync":
                    if sync_result is None:
                        raise StepFailure(st, "expect sync called without sync-start/sync-stop")
                    limit_ms = parse_duration(kv.get("max", "10ms")) * 1000.0
                    err = sync_probe.validate_sync(sync_result, max_ms=limit_ms)
                    if err is not None:
                        raise StepFailure(st, err)
                elif kind == "window-closed":
                    t_out = parse_duration(kv.get("timeout", "3s"))
                    dl = time.monotonic() + t_out
                    while time.monotonic() < dl:
                        if observe.find_window(meta, active_window_match) is None:
                            break
                        time.sleep(0.05)
                    if observe.find_window(meta, active_window_match) is not None:
                        raise StepFailure(st, f"window remained open after {t_out:.1f}s")
                elif kind == "exit":
                    want_code = int(kv.get("code", pos[0] if pos else "0"))
                    t_out = parse_duration(kv.get("timeout", "3s"))
                    if app_proc is None:
                        raise StepFailure(st, "expect exit called with no running app")
                    dl = time.monotonic() + t_out
                    while time.monotonic() < dl and app_proc.poll() is None:
                        time.sleep(0.03)
                    if app_proc.poll() is None:
                        raise StepFailure(st, f"app did not exit within {t_out:.1f}s")
                    if app_proc.returncode != want_code:
                        raise StepFailure(st, f"app exited with code {app_proc.returncode}, expected {want_code}")
                else:
                    raise StepFailure(st, f"unknown expect check '{kind}'")

            # Clear stale auto-ref after wait change completes so next input takes a fresh ref.
            if st.verb == "wait" and st.args[:1] == ["change"]:
                has_ref_frame = False

        summary = {
            "status": "passed",
            "script": str(script_path),
            "desk_id": meta["id"] if meta is not None else None,
            "steps": len(steps),
            "elapsed_s": round(time.monotonic() - t0, 2),
            "shots": shots,
            "sync": sync_result,
            "audio": recorded_audio,
            "app_log": str(app_log_path),
        }
        (out_dir / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        return summary

    except Exception as exc:
        fail_shot = out_dir / "failure.png"
        shot_taken = False
        if meta is not None:
            try:
                observe.screenshot(meta, fail_shot, target="screen", cursor=True)
                shot_taken = True
            except Exception:
                pass
        tail_lines = read_app_log().splitlines()[-15:]
        if isinstance(exc, StepFailure):
            failed_line = exc.step.line_no
            failed_step = exc.step.raw
            reason = exc.reason
        elif isinstance(exc, ScriptParseError):
            failed_line = exc.line_no
            failed_step = exc.raw
            reason = exc.reason
        elif current_step is not None:
            failed_line = current_step.line_no
            failed_step = current_step.raw
            reason = f"{type(exc).__name__}: {exc}"
        else:
            failed_line = 0
            failed_step = ""
            reason = f"{type(exc).__name__}: {exc}"
        summary = {
            "status": "failed",
            "script": str(script_path),
            "desk_id": meta["id"] if meta is not None else None,
            "failed_line": failed_line,
            "failed_step": failed_step,
            "reason": reason,
            "failure_screenshot": str(fail_shot) if shot_taken else None,
            "shots": shots,
            "sync": sync_result,
            "app_log": str(app_log_path),
            "app_log_tail": tail_lines,
        }
        (out_dir / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        return summary

    finally:
        if recorder is not None:
            try:
                recorder.stop()
            except Exception:
                pass
        if audio_rec is not None:
            try:
                audio_rec.stop()
            except Exception:
                pass
        if sync_mon is not None:
            try:
                sync_mon.stop()
            except Exception:
                pass
        stop_app_proc()
        for dp, dw in reversed(daemons):
            stop_guarded(dp, dw)
        app_log_file.close()
        if meta is not None and not keep_desk:
            runtime.stop_desk(meta["id"])
        if watch_r >= 0:
            os.close(watch_r)
        if watch_w >= 0:
            os.close(watch_w)
        if not keep_desk:
            shutil.rmtree(tmp_dir, ignore_errors=True)
            shutil.rmtree(out_dir / ".desk-state", ignore_errors=True)
