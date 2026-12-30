#!/usr/bin/env python3
"""End-to-end installed-bundle verification for Zonda (Linux, macOS, Windows).

Exercises the actual installed release binaries (`zondad`, `zonda`, `zonda-ui`) in
isolated temporary runtime/config/project directories without relying on system
FFmpeg, runner SDK paths, or custom CA overrides:

  1. Version & help sanity on all three installed binaries.
  2. Boot installed `zondad`, verify health via `zonda daemon status`, create/open/list
     a scratch project via `zonda project {new,open,ls}`.
  3. Exercise bundled FFmpeg at runtime: generate synthetic PNG + WAV in pure Python,
     import them, build a timed composition via `zonda tx apply`, export an H.264+AAC
     MP4 via `zonda export --mp4`, re-import that MP4 (proving demux/probe), and render
     a PNG frame via `zonda render-frame`.
  4. Exercise real outbound HTTPS + managed Node runtime download/verify/extract via
     `POST /v1/chats/node-runtime/ensure` against `nodejs.org` using system CA roots
     (with bounded retries), verifying containment and `node --version`.
  5. Launch installed `zonda-ui` in headless mode against the running `zondad` and
     verify clean initialization, daemon connection, rendered widget tree, and exit 0.
  6. Stop `zondad` via `zonda daemon stop` and verify clean exit (0) and removal of
     `daemon.json` with zero orphan processes.
"""

from __future__ import annotations

import argparse
import ctypes
import http.client
import json
import math
import os
import platform
import re
import shutil
import signal
import struct
import subprocess
import sys
import tempfile
import time
import wave
import zlib
from pathlib import Path

FLICKS_PER_SEC = 705_600_000
HALF_SEC_TICKS = FLICKS_PER_SEC // 2
SEMVER_RE = re.compile(r"\A[0-9]+\.[0-9]+\.[0-9]+\Z")

SCRUB_ENV_KEYS = (
    "ZONDA_DAEMON_BIN",
    "ZONDA_NODE_BIN",
    "ZONDA_MOCK_ACP_BIN",
    "ZONDA_MOCK_MEDIA_TOOL_BIN",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "NO_PROXY",
    "http_proxy",
    "https_proxy",
    "all_proxy",
    "no_proxy",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "CURL_CA_BUNDLE",
    "REQUESTS_CA_BUNDLE",
    "OPENSSL_CONF",
    "NODE_EXTRA_CA_CERTS",
)

DYLD_ENV_KEYS = (
    "DYLD_LIBRARY_PATH",
    "DYLD_FALLBACK_LIBRARY_PATH",
    "DYLD_INSERT_LIBRARIES",
    "DYLD_FRAMEWORK_PATH",
    "DYLD_FALLBACK_FRAMEWORK_PATH",
    "LD_LIBRARY_PATH",
    "LD_PRELOAD",
)


class VerifyError(RuntimeError):
    """Raised when an installed-bundle E2E invariant fails."""


def log(msg: str) -> None:
    print(f"[verify-bundle] {msg}", flush=True)


def is_windows() -> bool:
    return platform.system() == "Windows"


def resolve_binaries(bin_dir: Path, allow_dev_names: bool = False) -> dict[str, Path]:
    """Locate zondad, zonda, and zonda-ui inside `bin_dir`."""
    ext = ".exe" if is_windows() else ""
    specs: list[tuple[str, tuple[str, ...]]] = [
        ("zondad", (f"zondad{ext}",)),
        ("zonda", (f"zonda{ext}", f"zonda_cli{ext}") if allow_dev_names else (f"zonda{ext}",)),
        ("zonda-ui", (f"zonda-ui{ext}", f"zonda_ui{ext}") if allow_dev_names else (f"zonda-ui{ext}",)),
    ]
    resolved: dict[str, Path] = {}
    for canonical, candidates in specs:
        found: Path | None = None
        for name in candidates:
            cand = bin_dir / name
            if cand.is_file():
                found = cand.resolve()
                break
        if found is None:
            raise VerifyError(f"missing installed binary '{canonical}{ext}' in {bin_dir}")
        resolved[canonical] = found
    return resolved


def build_isolated_env(
    work_dir: Path,
    runtime_dir: Path,
    config_dir: Path,
    projects_dir: Path,
    *,
    system32_only_path: bool,
    clean_dyld: bool,
    base_env: dict[str, str] | None = None,
) -> dict[str, str]:
    """Construct a clean child-process environment isolated from runner home and tool PATHs."""
    env = dict(os.environ if base_env is None else base_env)

    for key in SCRUB_ENV_KEYS:
        env.pop(key, None)

    if clean_dyld:
        for key in DYLD_ENV_KEYS:
            env.pop(key, None)

    env["ZONDA_RUNTIME_DIR"] = str(runtime_dir)
    env["ZONDA_CONFIG_DIR"] = str(config_dir)
    env["ZONDA_PROJECTS_DIR"] = str(projects_dir)
    env["ZONDA_DISABLE_AUTOUPDATE"] = "1"

    if is_windows():
        if system32_only_path:
            sys_root = env.get("SystemRoot") or env.get("WINDIR") or r"C:\Windows"
            env["PATH"] = f"{sys_root}\\System32;{sys_root}"
            # Remove mixed-case duplicate Path entries if present in custom base_env dicts.
            for k in list(env.keys()):
                if k != "PATH" and k.lower() == "path":
                    del env[k]
    else:
        xdg_config = work_dir / "xdg-config"
        xdg_data = work_dir / "xdg-data"
        xdg_cache = work_dir / "xdg-cache"
        xdg_state = work_dir / "xdg-state"
        for d in (xdg_config, xdg_data, xdg_cache, xdg_state):
            d.mkdir(parents=True, exist_ok=True)
        env["XDG_RUNTIME_DIR"] = str(runtime_dir)
        env["XDG_CONFIG_HOME"] = str(xdg_config)
        env["XDG_DATA_HOME"] = str(xdg_data)
        env["XDG_CACHE_HOME"] = str(xdg_cache)
        env["XDG_STATE_HOME"] = str(xdg_state)

    return env


def run_cmd(
    argv: list[str],
    env: dict[str, str],
    *,
    timeout: float = 60.0,
    cwd: Path | None = None,
    label: str = "",
) -> subprocess.CompletedProcess[str]:
    desc = label or " ".join(argv[:3])
    try:
        proc = subprocess.run(
            argv,
            env=env,
            cwd=str(cwd) if cwd is not None else None,
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=timeout,
            check=False,
        )
    except subprocess.TimeoutExpired as exc:
        raise VerifyError(f"{desc} timed out after {timeout:.0f}s") from exc
    except OSError as exc:
        raise VerifyError(f"{desc} failed to start: {exc}") from exc

    if proc.returncode != 0:
        out_tail = proc.stdout.strip()[-800:]
        err_tail = proc.stderr.strip()[-800:]
        raise VerifyError(
            f"{desc} exited with code {proc.returncode}\n"
            f"  argv: {argv}\n"
            f"  stdout: {out_tail!r}\n"
            f"  stderr: {err_tail!r}"
        )
    return proc


def write_synthetic_png(path: Path, width: int = 64, height: int = 64) -> None:
    """Generate a deterministic valid RGBA8 PNG image using only Python stdlib."""
    def chunk(tag: bytes, payload: bytes) -> bytes:
        crc = zlib.crc32(tag + payload) & 0xFFFFFFFF
        return struct.pack(">I", len(payload)) + tag + payload + struct.pack(">I", crc)

    raw_rows = bytearray()
    for y in range(height):
        raw_rows.append(0)  # Filter type 0 (None)
        for x in range(width):
            r = (x * 4) & 0xFF
            g = (y * 4) & 0xFF
            b = 180
            raw_rows.extend((r, g, b, 255))

    ihdr = struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0)
    png = (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", ihdr)
        + chunk(b"IDAT", zlib.compress(bytes(raw_rows), level=6))
        + chunk(b"IEND", b"")
    )
    path.write_bytes(png)


def write_synthetic_wav(path: Path, duration_sec: float = 0.5, sample_rate: int = 48_000) -> None:
    """Generate a deterministic valid 48 kHz 16-bit stereo PCM WAV tone using only Python stdlib."""
    nframes = int(round(duration_sec * sample_rate))
    freq_hz = 440.0
    amp = 8000
    buf = bytearray()
    for i in range(nframes):
        sample = int(amp * math.sin(2.0 * math.pi * freq_hz * i / sample_rate))
        buf.extend(struct.pack("<hh", sample, sample))
    with wave.open(str(path), "wb") as wf:
        wf.setnchannels(2)
        wf.setsampwidth(2)
        wf.setframerate(sample_rate)
        wf.writeframes(bytes(buf))


def verify_mp4_container(path: Path) -> None:
    """Assert `path` is a non-empty ISO-BMFF MP4 file containing an `ftyp` box."""
    if not path.is_file():
        raise VerifyError(f"expected exported MP4 at {path}, but file does not exist")
    size = path.stat().st_size
    if size < 512:
        raise VerifyError(f"exported MP4 at {path} is unexpectedly tiny ({size} bytes)")
    head = path.read_bytes()[:64]
    if head[4:8] != b"ftyp":
        raise VerifyError(f"exported MP4 at {path} lacks ISO-BMFF 'ftyp' header (got {head[:16]!r})")


def verify_png_file(path: Path) -> None:
    """Assert `path` is a non-empty valid PNG file."""
    if not path.is_file():
        raise VerifyError(f"expected rendered PNG at {path}, but file does not exist")
    data = path.read_bytes()
    if len(data) < 64 or not data.startswith(b"\x89PNG\r\n\x1a\n"):
        raise VerifyError(f"rendered PNG at {path} has invalid signature or size ({len(data)} bytes)")


def read_log_tail(path: Path | None, max_chars: int = 800) -> str:
    """Safely read the tail of a redirected log file from disk."""
    if path is None or not path.is_file():
        return ""
    try:
        return path.read_text(encoding="utf-8", errors="replace").strip()[-max_chars:]
    except OSError:
        return ""


class WindowsJobObject:
    """Win32 Job Object wrapping `zondad` to detect and kill any lingering descendants."""

    def __init__(self) -> None:
        self._handle: int = 0
        self._k32: ctypes.WinDLL | None = None
        if not is_windows():
            return
        k32 = ctypes.WinDLL("kernel32", use_last_error=True)
        self._k32 = k32
        k32.CreateJobObjectW.argtypes = [ctypes.c_void_p, ctypes.c_wchar_p]
        k32.CreateJobObjectW.restype = ctypes.c_void_p
        handle = k32.CreateJobObjectW(None, None)
        if not handle:
            raise VerifyError(f"CreateJobObjectW failed (Win32 error {ctypes.get_last_error()})")
        self._handle = int(handle)
        # Set JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE (0x2000) via JobObjectExtendedLimitInformation (9).
        class _BasicLimitInfo(ctypes.Structure):
            _fields_ = [
                ("PerProcessUserTimeLimit", ctypes.c_int64),
                ("PerJobUserTimeLimit", ctypes.c_int64),
                ("LimitFlags", ctypes.c_uint32),
                ("MinimumWorkingSetSize", ctypes.c_size_t),
                ("MaximumWorkingSetSize", ctypes.c_size_t),
                ("ActiveProcessLimit", ctypes.c_uint32),
                ("Affinity", ctypes.c_size_t),
                ("PriorityClass", ctypes.c_uint32),
                ("SchedulingClass", ctypes.c_uint32),
            ]

        class _IoCounters(ctypes.Structure):
            _fields_ = [(f"c{i}", ctypes.c_uint64) for i in range(6)]

        class _ExtendedLimitInfo(ctypes.Structure):
            _fields_ = [
                ("BasicLimitInformation", _BasicLimitInfo),
                ("IoInfo", _IoCounters),
                ("ProcessMemoryLimit", ctypes.c_size_t),
                ("JobMemoryLimit", ctypes.c_size_t),
                ("PeakProcessMemoryUsed", ctypes.c_size_t),
                ("PeakJobMemoryUsed", ctypes.c_size_t),
            ]

        info = _ExtendedLimitInfo()
        info.BasicLimitInformation.LimitFlags = 0x2000
        k32.SetInformationJobObject.argtypes = [ctypes.c_void_p, ctypes.c_int, ctypes.c_void_p, ctypes.c_uint32]
        k32.SetInformationJobObject.restype = ctypes.c_int
        if not k32.SetInformationJobObject(ctypes.c_void_p(self._handle), 9, ctypes.byref(info), ctypes.sizeof(info)):
            err = ctypes.get_last_error()
            self.close()
            raise VerifyError(f"SetInformationJobObject(KILL_ON_JOB_CLOSE) failed (Win32 error {err})")

    def assign(self, proc: subprocess.Popen[str]) -> None:
        if not self._handle or self._k32 is None:
            return
        k32 = self._k32
        k32.AssignProcessToJobObject.argtypes = [ctypes.c_void_p, ctypes.c_void_p]
        k32.AssignProcessToJobObject.restype = ctypes.c_int
        if not k32.AssignProcessToJobObject(ctypes.c_void_p(self._handle), ctypes.c_void_p(int(proc._handle))):
            raise VerifyError(f"AssignProcessToJobObject failed for pid={proc.pid} (Win32 error {ctypes.get_last_error()})")

    def active_pids(self) -> list[int]:
        if not self._handle or self._k32 is None:
            return []
        k32 = self._k32
        k32.QueryInformationJobObject.argtypes = [
            ctypes.c_void_p,
            ctypes.c_int,
            ctypes.c_void_p,
            ctypes.c_uint32,
            ctypes.POINTER(ctypes.c_uint32),
        ]
        k32.QueryInformationJobObject.restype = ctypes.c_int

        class _PidList(ctypes.Structure):
            _fields_ = [
                ("NumberOfAssignedProcesses", ctypes.c_uint32),
                ("NumberOfProcessIdsInList", ctypes.c_uint32),
                ("ProcessIdList", ctypes.c_size_t * 64),
            ]

        buf = _PidList()
        ret_len = ctypes.c_uint32(0)
        # JobObjectBasicProcessIdList = 3
        ok = k32.QueryInformationJobObject(
            ctypes.c_void_p(self._handle), 3, ctypes.byref(buf), ctypes.sizeof(buf), ctypes.byref(ret_len)
        )
        if not ok:
            err = ctypes.get_last_error()
            # ERROR_MORE_DATA (234) still fills buf with active PIDs.
            if err != 234:
                raise RuntimeError(f"QueryInformationJobObject(JobObjectBasicProcessIdList) failed with Win32 error {err}")
        count = min(int(buf.NumberOfProcessIdsInList), 64)
        return [int(buf.ProcessIdList[i]) for i in range(count)]

    def terminate(self) -> None:
        if not self._handle or self._k32 is None:
            return
        k32 = self._k32
        k32.TerminateJobObject.argtypes = [ctypes.c_void_p, ctypes.c_uint32]
        k32.TerminateJobObject.restype = ctypes.c_int
        k32.TerminateJobObject(ctypes.c_void_p(self._handle), 1)
        deadline = time.monotonic() + 2.0
        while time.monotonic() < deadline:
            try:
                if not self.active_pids():
                    break
            except RuntimeError:
                break
            time.sleep(0.05)

    def close(self) -> None:
        if not self._handle or self._k32 is None:
            return
        k32 = self._k32
        k32.CloseHandle.argtypes = [ctypes.c_void_p]
        k32.CloseHandle.restype = ctypes.c_int
        k32.CloseHandle(ctypes.c_void_p(self._handle))
        self._handle = 0


def terminate_process_tree(proc: subprocess.Popen[str], win_job: WindowsJobObject | None = None) -> None:
    """Best-effort termination of `proc` and its entire process group / process tree."""
    if is_windows():
        if win_job is not None:
            try:
                win_job.terminate()
            except Exception:
                pass
        if proc.poll() is not None:
            return
        try:
            subprocess.run(
                ["taskkill", "/PID", str(proc.pid), "/F", "/T"],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                timeout=10.0,
                check=False,
            )
            proc.wait(timeout=5.0)
            return
        except Exception:
            pass
        try:
            proc.kill()
            proc.wait(timeout=5.0)
        except Exception:
            pass
        return

    if proc.poll() is None:
        try:
            os.killpg(proc.pid, signal.SIGTERM)
        except ProcessLookupError:
            pass
        except OSError:
            try:
                proc.terminate()
            except Exception:
                pass
        try:
            proc.wait(timeout=5.0)
        except Exception:
            pass
    # Always SIGKILL the dedicated process group on emergency teardown so reparented orphans cannot leak.
    try:
        os.killpg(proc.pid, signal.SIGKILL)
        deadline = time.monotonic() + 2.0
        while time.monotonic() < deadline:
            try:
                os.killpg(proc.pid, 0)
            except ProcessLookupError:
                break
            time.sleep(0.02)
    except ProcessLookupError:
        pass
    except OSError:
        if proc.poll() is None:
            try:
                proc.kill()
            except Exception:
                pass
    if proc.poll() is None:
        try:
            proc.wait(timeout=5.0)
        except Exception:
            pass


def remove_tree_with_retries(path: Path, attempts: int = 8, delay_sec: float = 0.25) -> None:
    """Remove `path` with brief retries to absorb Windows handle-release latency."""
    if not path.exists():
        return
    for attempt in range(attempts):
        try:
            shutil.rmtree(path)
            return
        except OSError:
            if attempt + 1 < attempts:
                time.sleep(delay_sec)
    shutil.rmtree(path, ignore_errors=True)


def check_process_group_empty(pgid: int) -> None:
    """Assert on POSIX that no processes (direct or reparented) remain in process group `pgid`."""
    if is_windows():
        return
    try:
        os.killpg(pgid, 0)
    except ProcessLookupError:
        return
    except PermissionError as exc:
        raise VerifyError(f"zondad process group (pgid={pgid}) still has lingering orphan process(es)") from exc
    raise VerifyError(f"zondad process group (pgid={pgid}) still has lingering orphan process(es)")


def wait_for_discovery(
    runtime_dir: Path,
    daemon_proc: subprocess.Popen[str],
    stdout_log: Path | None = None,
    stderr_log: Path | None = None,
    timeout_sec: float = 20.0,
) -> dict:
    """Poll for valid `<runtime_dir>/daemon.json`, failing early if `zondad` exits."""
    disc_path = runtime_dir / "daemon.json"
    deadline = time.monotonic() + timeout_sec
    while time.monotonic() < deadline:
        rc = daemon_proc.poll()
        if rc is not None:
            raise VerifyError(
                f"zondad exited prematurely with code {rc} before writing daemon.json\n"
                f"  stdout: {read_log_tail(stdout_log)!r}\n"
                f"  stderr: {read_log_tail(stderr_log)!r}"
            )
        if disc_path.is_file():
            try:
                data = json.loads(disc_path.read_text(encoding="utf-8"))
                if (
                    isinstance(data, dict)
                    and isinstance(data.get("pid"), int)
                    and data["pid"] > 0
                    and isinstance(data.get("port"), int)
                    and data["port"] > 0
                    and isinstance(data.get("token"), str)
                    and len(data["token"]) == 64
                    and data.get("protocol_version") == 1
                ):
                    return data
            except (OSError, ValueError):
                pass
        time.sleep(0.05)
    raise VerifyError(f"timed out after {timeout_sec:.0f}s waiting for {disc_path}")


def daemon_http_post(port: int, token: str, path: str, payload: dict, timeout_sec: float = 180.0) -> tuple[int, str]:
    """Send an authenticated loopback POST request directly to `zondad` (no proxy)."""
    body = json.dumps(payload).encode("utf-8")
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=timeout_sec)
    try:
        conn.request(
            "POST",
            path,
            body=body,
            headers={
                "Host": f"127.0.0.1:{port}",
                "Authorization": f"Bearer {token}",
                "Content-Type": "application/json",
                "Content-Length": str(len(body)),
            },
        )
        resp = conn.getresponse()
        resp_body = resp.read().decode("utf-8", errors="replace")
        return resp.status, resp_body
    finally:
        conn.close()


def verify_versions(bins: dict[str, Path], expected_version: str, env: dict[str, str]) -> None:
    for name in ("zonda", "zondad", "zonda-ui"):
        res = run_cmd([str(bins[name]), "--version"], env, timeout=20.0, label=f"{name} --version")
        got = res.stdout.strip()
        want = f"{name} {expected_version}"
        if got != want:
            raise VerifyError(f"{name} --version mismatch: expected {want!r}, got {got!r}")
        run_cmd([str(bins[name]), "--help"], env, timeout=20.0, label=f"{name} --help")
    log(f"PASS versions & help ({expected_version})")


def verify_daemon_and_projects(
    bins: dict[str, Path],
    global_flags: list[str],
    discovery: dict,
    projects_dir: Path,
    env: dict[str, str],
) -> Path:
    zonda = str(bins["zonda"])
    status_res = run_cmd([zonda, *global_flags, "daemon", "status"], env, timeout=20.0, label="zonda daemon status")
    status_out = status_res.stdout.strip()
    if f"pid={discovery['pid']}" not in status_out or f"port={discovery['port']}" not in status_out or "status=ok" not in status_out:
        raise VerifyError(f"unexpected `zonda daemon status` output: {status_out!r}")

    proj_dir = projects_dir / "smoke-project"
    run_cmd(
        [zonda, *global_flags, "project", "new", "E2E Smoke", "--dir", str(proj_dir)],
        env,
        timeout=30.0,
        label="zonda project new",
    )
    if not (proj_dir / "zonda.json").is_file():
        raise VerifyError(f"`zonda project new` did not create {proj_dir / 'zonda.json'}")

    open_res = run_cmd(
        [zonda, *global_flags, "project", "open", str(proj_dir), "--json"],
        env,
        timeout=30.0,
        label="zonda project open",
    )
    open_json = json.loads(open_res.stdout)
    if open_json.get("title") != "E2E Smoke":
        raise VerifyError(f"`zonda project open` returned unexpected title: {open_json!r}")

    ls_res = run_cmd(
        [zonda, *global_flags, "project", "ls", "--json"],
        env,
        timeout=30.0,
        label="zonda project ls",
    )
    ls_json = json.loads(ls_res.stdout)
    projects = ls_json.get("projects", [])
    if not any(isinstance(p, dict) and p.get("title") == "E2E Smoke" for p in projects):
        raise VerifyError(f"`zonda project ls` missing created project: {ls_json!r}")

    log(f"PASS daemon health & project lifecycle (pid={discovery['pid']}, port={discovery['port']})")
    return proj_dir


def verify_ffmpeg_media_pipeline(
    bins: dict[str, Path],
    global_flags: list[str],
    proj_dir: Path,
    media_dir: Path,
    env: dict[str, str],
) -> dict:
    zonda = str(bins["zonda"])
    swatch_png = media_dir / "swatch.png"
    tone_wav = media_dir / "tone.wav"
    write_synthetic_png(swatch_png, width=64, height=64)
    write_synthetic_wav(tone_wav, duration_sec=0.5, sample_rate=48_000)

    # 1. Import synthetic PNG and WAV (exercises bundled FFmpeg audio probe via zondad/media_open).
    run_cmd(
        [zonda, *global_flags, "import", str(swatch_png), "--project", str(proj_dir), "--id", "media-swatch"],
        env,
        timeout=60.0,
        label="zonda import swatch.png",
    )
    run_cmd(
        [zonda, *global_flags, "import", str(tone_wav), "--project", str(proj_dir), "--id", "media-tone"],
        env,
        timeout=60.0,
        label="zonda import tone.wav",
    )

    # 2. Build a 0.5s 24fps timed composition referencing both imported assets via `zonda tx apply`.
    tx_payload = {
        "label": "Add E2E timed smoke composition",
        "commands": [
            {
                "type": "create_composition",
                "composition": {
                    "id": "comp-smoke",
                    "name": "Smoke Reel",
                    "body": {
                        "kind": "timed",
                        "timeline": {
                            "width": 160,
                            "height": 120,
                            "background": {"r": 0.08, "g": 0.16, "b": 0.32, "a": 1.0},
                            "frame_rate": {"num": 24, "den": 1},
                            "duration": HALF_SEC_TICKS,
                            "tracks": [
                                {
                                    "id": "track-video",
                                    "name": "Video",
                                    "kind": "video",
                                    "visible": True,
                                    "clips": [
                                        {
                                            "id": "clip-swatch",
                                            "name": "Swatch",
                                            "media_id": "media-swatch",
                                            "timeline_in": 0,
                                            "duration": HALF_SEC_TICKS,
                                            "source_in": 0,
                                            "playback_rate": {"num": 1, "den": 1},
                                            "opacity": 1.0,
                                            "transform": {
                                                "x": 80.0,
                                                "y": 60.0,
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
                },
            },
            {
                "type": "add_audio_track",
                "composition_id": "comp-smoke",
                "track": {
                    "id": "track-audio",
                    "name": "Audio",
                    "gain": 1.0,
                    "muted": False,
                    "clips": [
                        {
                            "id": "clip-tone",
                            "name": "Tone",
                            "media_id": "media-tone",
                            "timeline_in": 0,
                            "duration": HALF_SEC_TICKS,
                            "source_in": 0,
                            "playback_rate": {"num": 1, "den": 1},
                            "gain": 1.0,
                            "muted": False,
                        }
                    ],
                },
            },
        ],
    }
    tx_file = media_dir / "smoke_tx.json"
    tx_file.write_text(json.dumps(tx_payload), encoding="utf-8")
    run_cmd(
        [zonda, *global_flags, "tx", "apply", "--project", str(proj_dir), "--file", str(tx_file), "--json"],
        env,
        timeout=30.0,
        label="zonda tx apply",
    )

    # 3. Export timed MP4 (exercises bundled FFmpeg video/audio encoders + MP4 muxer + OffscreenGpu).
    exp_res = run_cmd(
        [
            zonda,
            *global_flags,
            "export",
            "--mp4",
            "--project",
            str(proj_dir),
            "--composition",
            "comp-smoke",
            "--out",
            "smoke.mp4",
            "--json",
        ],
        env,
        timeout=120.0,
        label="zonda export --mp4",
    )
    exp_json = json.loads(exp_res.stdout)
    frames_encoded = int(exp_json.get("frames_encoded", 0))
    if frames_encoded < 10:
        raise VerifyError(f"`zonda export --mp4` encoded too few frames ({frames_encoded}): {exp_json!r}")
    mp4_path = Path(exp_json["output_path"])
    verify_mp4_container(mp4_path)

    # 4. Re-import exported MP4 (exercises bundled FFmpeg H.264+AAC demux/probe at runtime).
    run_cmd(
        [zonda, *global_flags, "import", str(mp4_path), "--project", str(proj_dir), "--id", "media-smoke-mp4"],
        env,
        timeout=60.0,
        label="zonda import smoke.mp4",
    )

    # 5. Render a single frame PNG via `zonda render-frame`.
    run_cmd(
        [
            zonda,
            *global_flags,
            "render-frame",
            "--t",
            "0",
            "--project",
            str(proj_dir),
            "--composition",
            "comp-smoke",
            "--out",
            "frame0.png",
        ],
        env,
        timeout=60.0,
        label="zonda render-frame",
    )
    verify_png_file(proj_dir / "exports" / "frame0.png")

    log(
        f"PASS bundled FFmpeg pipeline (encoder={exp_json.get('encoder_name')}, "
        f"audio={exp_json.get('audio_encoder_name')}, frames={frames_encoded}, "
        f"mp4_bytes={mp4_path.stat().st_size})"
    )
    return {
        "encoder_name": exp_json.get("encoder_name"),
        "audio_encoder_name": exp_json.get("audio_encoder_name"),
        "frames_encoded": frames_encoded,
        "mp4_bytes": mp4_path.stat().st_size,
    }


def verify_managed_node_runtime(
    discovery: dict,
    config_dir: Path,
    env: dict[str, str],
    *,
    retries: int = 3,
    expected_node_version: str | None = None,
) -> dict:
    """Exercise real outbound HTTPS + system CA roots + SHA-256 verify + extract against nodejs.org."""
    port = int(discovery["port"])
    token = str(discovery["token"])
    max_attempts = max(1, retries)
    last_err = ""
    data: dict | None = None

    for attempt in range(1, max_attempts + 1):
        try:
            status, body = daemon_http_post(port, token, "/v1/chats/node-runtime/ensure", {}, timeout_sec=240.0)
        except OSError as exc:
            last_err = f"attempt {attempt}/{max_attempts}: HTTP transport error: {exc}"
            if attempt < max_attempts:
                wait_s = 2 ** attempt
                log(f"WARN {last_err}; retrying in {wait_s}s...")
                time.sleep(wait_s)
                continue
            raise VerifyError(f"managed Node runtime download failed: {last_err}") from exc

        if status == 200:
            data = json.loads(body)
            break
        last_err = f"attempt {attempt}/{max_attempts}: HTTP {status}: {body.strip()[:400]}"
        if status in (502, 504) and attempt < max_attempts:
            wait_s = 2 ** attempt
            log(f"WARN {last_err}; retrying in {wait_s}s...")
            time.sleep(wait_s)
            continue
        raise VerifyError(f"POST /v1/chats/node-runtime/ensure failed: {last_err}")

    assert data is not None
    if data.get("status") != "ready":
        raise VerifyError(f"unexpected node-runtime response status: {data!r}")

    version = str(data.get("version") or "").strip()
    if not SEMVER_RE.fullmatch(version):
        raise VerifyError(f"node-runtime response has invalid semver version: {version!r}")
    if expected_node_version and version != expected_node_version:
        raise VerifyError(f"managed Node version mismatch: expected {expected_node_version!r}, got {version!r}")

    node_bin = Path(str(data.get("node_bin") or ""))
    if not node_bin.is_file():
        raise VerifyError(f"extracted node binary missing at {node_bin}")

    node_runtime_root = (config_dir / "agents" / "runtime" / "node").resolve()
    expected_base = (node_runtime_root / version).resolve()
    try:
        expected_base.relative_to(node_runtime_root)
        if expected_base == node_runtime_root:
            raise ValueError("version resolved to runtime root")
        node_bin.resolve().relative_to(expected_base)
    except ValueError as exc:
        raise VerifyError(f"node binary {node_bin} is not contained inside {expected_base}") from exc

    # Run the extracted Node binary under the exact scrubbed/System32-only environment.
    node_ver = run_cmd([str(node_bin), "--version"], env, timeout=30.0, label="extracted node --version")
    got_ver = node_ver.stdout.strip()
    want_ver = f"v{version}"
    if got_ver != want_ver:
        raise VerifyError(f"extracted node --version mismatch: expected {want_ver!r}, got {got_ver!r}")

    # Second idempotent call must succeed immediately from the extracted runtime.
    status2, body2 = daemon_http_post(port, token, "/v1/chats/node-runtime/ensure", {}, timeout_sec=30.0)
    if status2 != 200:
        raise VerifyError(f"idempotent second node-runtime ensure call failed: HTTP {status2}: {body2}")
    data2 = json.loads(body2)
    if Path(str(data2.get("node_bin") or "")).resolve() != node_bin.resolve():
        raise VerifyError(f"second node-runtime ensure returned different path: {data2!r} vs {data!r}")

    log(f"PASS real HTTPS + managed Node runtime ({got_ver} at {node_bin})")
    return {"version": version, "node_bin": str(node_bin)}


def verify_zonda_ui_smoke(
    bins: dict[str, Path],
    global_flags: list[str],
    discovery: dict,
    proj_dir: Path,
    ui_dir: Path,
    env: dict[str, str],
) -> dict:
    """Launch installed `zonda-ui` headless against running `zondad` and verify clean render + exit."""
    ui_dir.mkdir(parents=True, exist_ok=True)
    tree_path = ui_dir / "tree.json"
    snap_path = ui_dir / "snap.png"
    argv = [
        str(bins["zonda-ui"]),
        *global_flags,
        "--daemon-url",
        f"127.0.0.1:{discovery['port']}",
        "--project",
        str(proj_dir),
        "--locale",
        "en",
        "--tree",
        str(tree_path),
        "--snap",
        str(snap_path),
        "--at",
        "0.5",
        "--realtime",
        "--scale",
        "1",
        "--size",
        "960x640",
    ]
    res = run_cmd(argv, env, timeout=90.0, label="zonda-ui headless smoke")
    stderr_lower = res.stderr.lower()
    for crash_marker in (
        "panic",
        "segmentation fault",
        "aborted",
        "fatal error",
        "no connection to the daemon",
        "can't be opened",
    ):
        if crash_marker in stderr_lower:
            raise VerifyError(f"zonda-ui stderr contained failure marker {crash_marker!r}: {res.stderr.strip()[-600:]!r}")

    if not tree_path.is_file():
        raise VerifyError(f"zonda-ui headless smoke did not write element tree at {tree_path}")
    tree_data = json.loads(tree_path.read_text(encoding="utf-8"))
    if not isinstance(tree_data, dict) or not tree_data:
        raise VerifyError(f"zonda-ui wrote empty or invalid tree JSON: {tree_data!r}")
    elements = tree_data.get("elements")
    if not isinstance(elements, list) or len(elements) == 0:
        raise VerifyError(f"zonda-ui element tree missing non-empty 'elements' list: {list(tree_data.keys())!r}")

    status_chip = next(
        (el for el in elements if isinstance(el, dict) and el.get("key") == "daemon-status-chip"),
        None,
    )
    if status_chip is None:
        raise VerifyError("zonda-ui element tree missing 'daemon-status-chip' element")
    chip_label = str(status_chip.get("label") or "").strip()
    if chip_label != "Connected":
        raise VerifyError(
            f"zonda-ui did not connect to zondad: daemon-status-chip label was {chip_label!r} (expected 'Connected')"
        )

    saw_project_title = any(
        isinstance(el, dict)
        and ("E2E Smoke" in str(el.get("text") or "") or "E2E Smoke" in str(el.get("label") or ""))
        for el in elements
    )
    if not saw_project_title:
        raise VerifyError("zonda-ui element tree did not render opened project title 'E2E Smoke'")

    verify_png_file(snap_path)

    log(
        f"PASS zonda-ui headless smoke (elements={len(elements)}, daemon={chip_label}, "
        f"tree={tree_path.stat().st_size}B, snap={snap_path.stat().st_size}B)"
    )
    return {
        "tree_bytes": tree_path.stat().st_size,
        "snap_bytes": snap_path.stat().st_size,
        "element_count": len(elements),
        "daemon_status": chip_label,
    }


def verify_clean_shutdown(
    bins: dict[str, Path],
    global_flags: list[str],
    runtime_dir: Path,
    daemon_proc: subprocess.Popen[str],
    env: dict[str, str],
    *,
    daemon_pid: int | None = None,
    stdout_log: Path | None = None,
    stderr_log: Path | None = None,
    win_job: WindowsJobObject | None = None,
) -> None:
    run_cmd([str(bins["zonda"]), *global_flags, "daemon", "stop"], env, timeout=20.0, label="zonda daemon stop")
    try:
        rc = daemon_proc.wait(timeout=15.0)
    except subprocess.TimeoutExpired as exc:
        raise VerifyError("zondad did not exit within 15s after `zonda daemon stop`") from exc
    if rc != 0:
        raise VerifyError(
            f"zondad exited with non-zero code {rc} on shutdown\n"
            f"  stdout: {read_log_tail(stdout_log, 600)!r}\n"
            f"  stderr: {read_log_tail(stderr_log, 600)!r}"
        )
    disc_path = runtime_dir / "daemon.json"
    if disc_path.exists():
        raise VerifyError(f"zondad left stale discovery file behind after clean shutdown: {disc_path}")
    pid_to_check = daemon_proc.pid if daemon_pid is None else daemon_pid
    if is_windows():
        if win_job is not None:
            try:
                deadline = time.monotonic() + 2.0
                remaining = win_job.active_pids()
                while remaining and time.monotonic() < deadline:
                    time.sleep(0.05)
                    remaining = win_job.active_pids()
            except RuntimeError as exc:
                raise VerifyError(f"failed to query Windows Job Object descendants: {exc}") from exc
            if remaining:
                raise VerifyError(f"zondad Windows Job Object still has lingering descendant process(es): {remaining}")
        pg_note = "job object empty" if win_job is not None else "daemon exited cleanly"
    else:
        check_process_group_empty(pid_to_check)
        pg_note = "process group empty"
    log(f"PASS clean zondad shutdown (exit=0, daemon.json removed, {pg_note})")


def run_verification(args: argparse.Namespace) -> dict:
    bin_dir = Path(args.bin_dir).resolve()
    bins = resolve_binaries(bin_dir, allow_dev_names=args.allow_dev_names)

    owned_tmp = args.work_dir is None
    work_dir = Path(tempfile.mkdtemp(prefix="zonda-bundle-e2e-")) if owned_tmp else Path(args.work_dir).resolve()
    work_dir.mkdir(parents=True, exist_ok=True)

    runtime_dir = work_dir / "runtime"
    config_dir = work_dir / "config"
    projects_dir = work_dir / "projects"
    media_dir = work_dir / "media"
    ui_dir = work_dir / "ui"
    for d in (runtime_dir, config_dir, projects_dir, media_dir, ui_dir):
        d.mkdir(parents=True, exist_ok=True)
    if not is_windows():
        os.chmod(runtime_dir, 0o700)

    env = build_isolated_env(
        work_dir,
        runtime_dir,
        config_dir,
        projects_dir,
        system32_only_path=args.system32_only_path,
        clean_dyld=args.clean_dyld,
    )
    global_flags = [
        "--runtime-dir",
        str(runtime_dir),
        "--config-dir",
        str(config_dir),
        "--projects-dir",
        str(projects_dir),
    ]

    report: dict[str, object] = {
        "os": platform.system(),
        "arch": platform.machine(),
        "bin_dir": str(bin_dir),
        "expected_version": args.expected_version,
        "system32_only_path": bool(args.system32_only_path),
    }

    daemon_stdout_log = work_dir / "zondad.stdout.log"
    daemon_stderr_log = work_dir / "zondad.stderr.log"
    daemon_stdout_fh = None
    daemon_stderr_fh = None
    daemon_proc: subprocess.Popen[str] | None = None
    win_job: WindowsJobObject | None = None
    try:
        verify_versions(bins, args.expected_version, env)

        daemon_stdout_fh = daemon_stdout_log.open("w", encoding="utf-8", errors="replace")
        daemon_stderr_fh = daemon_stderr_log.open("w", encoding="utf-8", errors="replace")
        if is_windows():
            win_job = WindowsJobObject()
        daemon_proc = subprocess.Popen(
            [str(bins["zondad"]), "--bind", "127.0.0.1:0", *global_flags],
            env=env,
            stdout=daemon_stdout_fh,
            stderr=daemon_stderr_fh,
            text=True,
            encoding="utf-8",
            errors="replace",
            start_new_session=not is_windows(),
        )
        if win_job is not None:
            win_job.assign(daemon_proc)
        discovery = wait_for_discovery(
            runtime_dir,
            daemon_proc,
            stdout_log=daemon_stdout_log,
            stderr_log=daemon_stderr_log,
            timeout_sec=25.0,
        )
        report["daemon_pid"] = discovery["pid"]
        report["daemon_port"] = discovery["port"]

        proj_dir = verify_daemon_and_projects(bins, global_flags, discovery, projects_dir, env)
        report["ffmpeg"] = verify_ffmpeg_media_pipeline(bins, global_flags, proj_dir, media_dir, env)

        if args.skip_network_node:
            log("SKIP managed Node runtime network check (--skip-network-node)")
            report["node_runtime"] = {"skipped": True}
        else:
            report["node_runtime"] = verify_managed_node_runtime(
                discovery,
                config_dir,
                env,
                retries=args.node_retries,
                expected_node_version=args.expected_node_version,
            )

        if args.skip_ui_smoke:
            log("SKIP zonda-ui headless smoke (--skip-ui-smoke)")
            report["ui_smoke"] = {"skipped": True}
        else:
            report["ui_smoke"] = verify_zonda_ui_smoke(bins, global_flags, discovery, proj_dir, ui_dir, env)

        # Confirm daemon stayed healthy across FFmpeg, Node download, and UI smoke before stopping.
        run_cmd([str(bins["zonda"]), *global_flags, "daemon", "status"], env, timeout=20.0, label="zonda daemon status (post-e2e)")
        verify_clean_shutdown(
            bins,
            global_flags,
            runtime_dir,
            daemon_proc,
            env,
            daemon_pid=int(discovery["pid"]),
            stdout_log=daemon_stdout_log,
            stderr_log=daemon_stderr_log,
            win_job=win_job,
        )
        daemon_proc = None

        if args.json_report:
            report_path = Path(args.json_report)
            report_path.parent.mkdir(parents=True, exist_ok=True)
            report_path.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")

        log("ALL INSTALLED-BUNDLE E2E CHECKS PASSED")
        return report
    finally:
        if daemon_proc is not None:
            terminate_process_tree(daemon_proc, win_job=win_job)
        if win_job is not None:
            win_job.close()
        for fh in (daemon_stdout_fh, daemon_stderr_fh):
            if fh is not None:
                try:
                    fh.close()
                except Exception:
                    pass
        if owned_tmp and not args.keep_work_dir:
            remove_tree_with_retries(work_dir)


def parse_args(argv: list[str]) -> argparse.Namespace:
    ap = argparse.ArgumentParser(description="Run real installed-bundle E2E verification for Zonda.")
    ap.add_argument("--bin-dir", required=True, help="Directory holding installed zondad, zonda, and zonda-ui")
    ap.add_argument("--expected-version", required=True, help="Expected semver reported by --version")
    ap.add_argument("--expected-node-version", default=None, help="Optional pinned Node.js version to assert (without leading 'v')")
    ap.add_argument("--work-dir", default=None, help="Scratch directory for isolated runtime/config/projects")
    ap.add_argument("--keep-work-dir", action="store_true", help="Do not delete auto-created temp work dir")
    ap.add_argument("--system32-only-path", action="store_true", help="Windows: restrict child PATH to System32 + SystemRoot only")
    ap.add_argument("--clean-dyld", action="store_true", help="Unix: strip LD_LIBRARY_PATH / DYLD_* before launching binaries")
    ap.add_argument("--node-retries", type=int, default=3, help="Max attempts for managed Node runtime download (default: 3)")
    ap.add_argument("--skip-network-node", action="store_true", help="Skip live nodejs.org download check (offline tests only)")
    ap.add_argument("--skip-ui-smoke", action="store_true", help="Skip headless zonda-ui smoke (diagnostic/unit tests only)")
    ap.add_argument("--allow-dev-names", action="store_true", help="Also accept zonda_cli/zonda_ui binary names (local out/ testing)")
    ap.add_argument("--json-report", default=None, help="Optional path to write JSON verification report")
    return ap.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(sys.argv[1:] if argv is None else argv)
    try:
        run_verification(args)
    except VerifyError as exc:
        print(f"::error::{exc}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
