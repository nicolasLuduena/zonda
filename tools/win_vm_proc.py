#!/usr/bin/env python3
"""Process identity, PID lifecycle, and QMP helpers for tools/win-vm."""

from __future__ import annotations

import json
import os
import signal
import socket
import subprocess
import sys
import time
from pathlib import Path

from win_vm_lib import (
    IPV6_BLACKHOLE_NET,
    VmConfig,
    WinVmError,
    ipv6_mode_label,
    ppm_to_png,
    running_ipv6_mode,
)


def pid_meta_path(pid_file: Path) -> Path:
    return pid_file.with_name(f"{pid_file.name}.meta")


def proc_start_time(pid: int) -> str | None:
    """Return Linux /proc/<pid>/stat field 22 (starttime) if readable, else None."""
    try:
        raw = Path(f"/proc/{pid}/stat").read_text(encoding="utf-8", errors="replace")
    except OSError:
        return None
    rparen = raw.rfind(")")
    if rparen == -1:
        return None
    fields = raw[rparen + 2 :].split()
    # Field 3 (state) is fields[0], so field 22 (starttime) is fields[19].
    return fields[19] if len(fields) > 19 else None


def proc_cmdline(pid: int) -> tuple[list[str] | None, bool]:
    """Return (argv_or_None, permission_denied) from /proc/<pid>/cmdline."""
    try:
        raw = Path(f"/proc/{pid}/cmdline").read_bytes()
    except PermissionError:
        return None, True
    except OSError:
        return None, False
    return [part.decode("utf-8", errors="replace") for part in raw.split(b"\x00") if part], False


def record_pid_meta(pid_file: Path, pid: int) -> None:
    start = proc_start_time(pid)
    if start is not None:
        pid_meta_path(pid_file).write_text(f"{pid} {start}\n", encoding="utf-8")


def clear_pid_files(pid_file: Path) -> None:
    pid_file.unlink(missing_ok=True)
    pid_meta_path(pid_file).unlink(missing_ok=True)


def _read_recorded_start(pid_file: Path, pid: int) -> str | None:
    meta = pid_meta_path(pid_file)
    if not meta.is_file():
        return None
    try:
        parts = meta.read_text(encoding="utf-8").strip().split()
        if len(parts) == 2 and int(parts[0]) == pid:
            return parts[1]
    except (ValueError, OSError):
        pass
    return None


def _reap_if_child(pid: int) -> None:
    try:
        os.waitpid(pid, os.WNOHANG)
    except ChildProcessError:
        pass


def _matches_expected_process(
    pid: int,
    pid_file: Path,
    expected_groups: tuple[tuple[str, ...], ...] | None,
) -> bool:
    recorded_start = _read_recorded_start(pid_file, pid)
    if recorded_start is not None:
        live_start = proc_start_time(pid)
        if live_start is not None and live_start != recorded_start:
            return False
    if expected_groups:
        argv, perm_denied = proc_cmdline(pid)
        if argv is None:
            # Conservative when /proc is unreadable due to permissions; dead if absent.
            return perm_denied
        if not argv:
            return False
        joined = " ".join(argv)
        for group in expected_groups:
            if not any(tok in joined for tok in group):
                return False
    return True


def pid_alive(
    pid_file: Path,
    *,
    expected_groups: tuple[tuple[str, ...], ...] | None = None,
) -> int | None:
    """Return live PID if pid_file points to our live process, else None."""
    if not pid_file.is_file():
        return None
    try:
        pid = int(pid_file.read_text(encoding="utf-8").strip())
    except (ValueError, OSError):
        return None
    if pid <= 0:
        return None
    _reap_if_child(pid)
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return None
    except PermissionError:
        # EPERM means the PID exists (owned by another UID). Verify identity before deciding.
        if _matches_expected_process(pid, pid_file, expected_groups):
            return pid
        return None
    except OSError:
        return None
    if not _matches_expected_process(pid, pid_file, expected_groups):
        return None
    return pid


def wait_pid_exit(pid: int, timeout_s: float) -> bool:
    deadline = time.monotonic() + max(0.0, timeout_s)
    while True:
        _reap_if_child(pid)
        try:
            os.kill(pid, 0)
        except ProcessLookupError:
            return True
        except PermissionError:
            return False
        if time.monotonic() >= deadline:
            return False
        time.sleep(0.1)


def terminate_pid(
    pid: int,
    label: str,
    pid_file: Path,
    *,
    term_wait_s: float = 3.0,
    kill_wait_s: float = 2.0,
) -> None:
    try:
        os.kill(pid, signal.SIGTERM)
    except ProcessLookupError:
        return
    except PermissionError as exc:
        raise WinVmError(
            f"permission denied signalling {label} (pid {pid}); leaving {pid_file} intact"
        ) from exc
    if wait_pid_exit(pid, term_wait_s):
        return
    try:
        os.kill(pid, signal.SIGKILL)
    except ProcessLookupError:
        return
    except PermissionError as exc:
        raise WinVmError(
            f"permission denied killing {label} (pid {pid}); leaving {pid_file} intact"
        ) from exc
    if wait_pid_exit(pid, kill_wait_s):
        return
    raise WinVmError(
        f"{label} (pid {pid}) did not exit after SIGTERM/SIGKILL; leaving {pid_file} intact"
    )


def qmp_call(cfg: VmConfig, cmd: str, arguments: dict | None = None, timeout: float = 5.0) -> dict:
    s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    s.settimeout(timeout)
    s.connect(str(cfg.qmp_sock))
    try:
        def recv_line() -> dict:
            buf = bytearray()
            while True:
                ch = s.recv(1)
                if not ch:
                    raise RuntimeError("QMP closed")
                if ch == b"\n":
                    return json.loads(buf.decode("utf-8"))
                buf.extend(ch)

        recv_line()
        s.sendall(b'{"execute":"qmp_capabilities"}\n')
        while True:
            msg = recv_line()
            if "return" in msg or "error" in msg:
                break
        payload: dict[str, object] = {"execute": cmd}
        if arguments is not None:
            payload["arguments"] = arguments
        s.sendall((json.dumps(payload) + "\n").encode("utf-8"))
        while True:
            msg = recv_line()
            if "event" in msg:
                continue
            return msg
    finally:
        s.close()


def run_checked(argv: list[str], label: str) -> None:
    try:
        subprocess.run(argv, check=True)
    except (subprocess.CalledProcessError, OSError) as exc:
        raise WinVmError(f"{label} failed: {exc}") from exc


def qemu_alive(cfg: VmConfig) -> int | None:
    return pid_alive(cfg.qemu_pid, expected_groups=(("qemu-system",), (str(cfg.disk), str(cfg.qmp_sock))))


def swtpm_alive(cfg: VmConfig) -> int | None:
    return pid_alive(cfg.swtpm_pid, expected_groups=(("swtpm",), (str(cfg.tpm_sock),)))


def check_running_ipv6_compat(cfg: VmConfig, pid: int, *, ipv6: bool, ipv6_blackhole: bool) -> None:
    want = ipv6_mode_label(ipv6=ipv6, ipv6_blackhole=ipv6_blackhole)
    cur = running_ipv6_mode(cfg, pid)
    if want == "ipv6-blackhole" and cur != "ipv6-blackhole":
        raise WinVmError(
            f"VM (pid {pid}) is already running in SLIRP mode {cur or 'unknown'!r} without "
            f"ipv6-net={IPV6_BLACKHOLE_NET}; stop or pass --snapshot to reboot with --ipv6-blackhole"
        )
    if want == "no-ipv6" and cur != "no-ipv6":
        raise WinVmError(
            f"VM (pid {pid}) is already running in SLIRP mode {cur or 'unknown'!r} with IPv6 enabled; "
            "stop or pass --snapshot to reboot with --no-ipv6"
        )


def capture_screenshot(cfg: VmConfig, out: Path) -> None:
    if qemu_alive(cfg) is None:
        raise WinVmError("VM is not running")
    ppm = cfg.logs_dir / f"screen-{os.getpid()}.ppm"
    ppm.parent.mkdir(parents=True, exist_ok=True)
    try:
        res = qmp_call(cfg, "screendump", {"filename": str(ppm)})
        if "error" in res:
            raise WinVmError(f"screendump failed: {res}")
        ppm_to_png(ppm, out)
    finally:
        ppm.unlink(missing_ok=True)


def stream_cmd_to_log(cmd: list[str], log_path: Path) -> int:
    with log_path.open("w", encoding="utf-8", errors="replace") as lf:
        proc = subprocess.Popen(
            cmd,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            encoding="utf-8",
            errors="replace",
        )
        try:
            assert proc.stdout is not None
            for line in proc.stdout:
                sys.stdout.write(line)
                sys.stdout.flush()
                lf.write(line)
            return proc.wait()
        except BaseException:
            if proc.poll() is None:
                try:
                    proc.terminate()
                    proc.wait(timeout=5)
                except Exception:
                    try:
                        proc.kill()
                    except Exception:
                        pass
                    try:
                        proc.wait(timeout=5)
                    except Exception:
                        pass
            raise
        finally:
            if proc.stdout is not None:
                try:
                    proc.stdout.close()
                except Exception:
                    pass
