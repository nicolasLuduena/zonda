"""Private desktop runtime: isolated D-Bus, PipeWire speaker+mic, and headless Sway."""

from __future__ import annotations

import ctypes
import json
import os
import pathlib
import secrets
import shutil
import signal
import socket
import subprocess
import sys
sys.dont_write_bytecode = True
import tempfile
import time
from typing import Any

import build

HERE = pathlib.Path(__file__).resolve().parent
PR_SET_PDEATHSIG = 1

# Keep runtime socket directory short (<30 chars) so Unix sun_path stays well under 108 bytes.
DEFAULT_RT_BASE = pathlib.Path(os.environ.get("ZONDA_DESK_RUNTIME", "/tmp"))
DEFAULT_STATE_BASE = pathlib.Path(
    os.environ.get("ZONDA_DESK_STATE", str(build.cache_root() / "desks"))
)


def _set_pdeathsig() -> None:
    """Called in forked child so kernel kills it immediately if its parent dies."""
    libc = ctypes.CDLL("libc.so.6")
    libc.prctl(PR_SET_PDEATHSIG, signal.SIGKILL, 0, 0, 0)


def _find_sway() -> tuple[pathlib.Path, str]:
    r = subprocess.run(
        [str(HERE / "fetch-sway")],
        check=True,
        capture_output=True,
        text=True,
    )
    lines = r.stdout.splitlines()
    bin_dir = pathlib.Path(lines[0].strip())
    lib_dir = lines[1].strip() if len(lines) > 1 else ""
    return bin_dir, lib_dir


def _clean_env(rt: pathlib.Path, work: pathlib.Path, extra: dict[str, str] | None = None) -> dict[str, str]:
    """Return a clean environment completely decoupled from the user's live session."""
    keep = (
        "PATH",
        "HOME",
        "USER",
        "LOGNAME",
        "SHELL",
        "LANG",
        "LC_ALL",
        "LC_CTYPE",
        "TERM",
        "TZ",
        "ZONDA_BLOOD_CACHE",
        "ZONDA_HARNESS_SCRATCH",
        "ZONDA_DESK_SWAY",
        "ZONDA_DESK_RUNTIME",
        "ZONDA_DESK_STATE",
        "CC",
        "CARGO_HOME",
        "RUSTUP_HOME",
    )
    env = {k: os.environ[k] for k in keep if k in os.environ}
    env.update(
        {
            "XDG_RUNTIME_DIR": str(rt),
            "PIPEWIRE_RUNTIME_DIR": str(rt),
            "PIPEWIRE_REMOTE": "pipewire-0",
            "DBUS_SESSION_BUS_ADDRESS": f"unix:path={rt / 'bus'}",
            "XDG_CONFIG_HOME": str(work / "cfg"),
            "XDG_DATA_HOME": str(work / "data"),
            "XDG_STATE_HOME": str(work / "state"),
            "XDG_CACHE_HOME": str(work / "cache"),
            "XDG_CURRENT_DESKTOP": "sway",
            "XDG_SESSION_TYPE": "wayland",
            "GDK_BACKEND": "wayland",
            "QT_QPA_PLATFORM": "wayland",
            "SDL_VIDEODRIVER": "wayland",
            "GSETTINGS_BACKEND": "memory",
            "GTK_A11Y": "none",
            "ZONDA_PRIVATE": "1",
        }
    )
    if extra:
        env.update(extra)
    return env


def _parse_layout(spec: str) -> tuple[str, str]:
    spec = spec.strip()
    if "(" in spec and spec.endswith(")"):
        layout, rest = spec.split("(", 1)
        return layout.strip(), rest[:-1].strip()
    return spec, ""


def _wait_socket(path: pathlib.Path, timeout: float, proc: subprocess.Popen[Any] | None = None) -> bool:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if path.is_socket():
            return True
        if proc is not None and proc.poll() is not None:
            return False
        time.sleep(0.02)
    return path.is_socket()


def _wait_glob_socket(parent: pathlib.Path, pattern: str, timeout: float, proc: subprocess.Popen[Any] | None = None) -> pathlib.Path | None:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        for p in sorted(parent.glob(pattern)):
            if not p.name.endswith(".lock") and p.is_socket():
                return p
        if proc is not None and proc.poll() is not None:
            return None
        time.sleep(0.02)
    return None


def _write_dbus_conf(rt: pathlib.Path, services_dir: pathlib.Path) -> pathlib.Path:
    conf = rt / "dbus.conf"
    conf.write_text(
        f"""<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <listen>unix:path={rt / 'bus'}</listen>
  <servicedir>{services_dir}</servicedir>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
"""
    )
    return conf


def _write_sway_conf(
    work: pathlib.Path,
    size: str,
    hz: int,
    scale: str,
    layout_spec: str,
) -> pathlib.Path:
    layout, variant = _parse_layout(layout_spec)
    variant_line = f"    xkb_variant {variant}\n" if variant else ""
    conf = work / "sway.conf"
    conf.write_text(
        f"""xwayland disable
default_border none
default_floating_border none
focus_follows_mouse yes
mouse_warping none
seat * hide_cursor 0
input type:keyboard {{
    xkb_layout {layout}
{variant_line}    xkb_options compose:ralt
    repeat_delay 250
    repeat_rate 35
}}
output HEADLESS-1 resolution {size}@{hz}Hz position 0,0 scale {scale}
"""
    )
    return conf


def supervisor_main(args: list[str]) -> int:
    """Runs inside desk-guard: starts dbus, pipewire, wireplumber, sway, and waits for SIGTERM."""
    cfg_path = pathlib.Path(args[0])
    cfg = json.loads(cfg_path.read_text())
    rt = pathlib.Path(cfg["rt"])
    work = pathlib.Path(cfg["work"])
    logs = work / "logs"
    logs.mkdir(parents=True, exist_ok=True)
    for sub in ("cfg", "data", "state", "cache", "dbus-services"):
        (work / sub).mkdir(parents=True, exist_ok=True)
    (work / "cfg" / "xdg-desktop-portal").mkdir(parents=True, exist_ok=True)
    (work / "cfg" / "xdg-desktop-portal" / "portals.conf").write_text(
        "[preferred]\ndefault=gtk\norg.freedesktop.impl.portal.FileChooser=gtk\n"
    )

    sway_bin = pathlib.Path(cfg["sway_bin"])
    sway_lib = cfg["sway_lib"]

    base_env = _clean_env(rt, work)
    procs: list[tuple[str, subprocess.Popen[Any]]] = []
    stopping = False

    def stop_all(_sig: int = 0, _frame: Any = None) -> None:
        nonlocal stopping
        stopping = True

    signal.signal(signal.SIGTERM, stop_all)
    signal.signal(signal.SIGINT, stop_all)

    def spawn(name: str, cmd: list[str], env: dict[str, str]) -> subprocess.Popen[Any]:
        lf = open(logs / f"{name}.log", "wb")
        p = subprocess.Popen(
            cmd,
            env=env,
            stdout=lf,
            stderr=subprocess.STDOUT,
            stdin=subprocess.DEVNULL,
            preexec_fn=_set_pdeathsig,
            close_fds=True,
        )
        lf.close()
        procs.append((name, p))
        return p

    try:
        # 1. Private D-Bus session daemon
        dbus_conf = _write_dbus_conf(rt, work / "dbus-services")
        p_dbus = spawn(
            "dbus",
            ["dbus-daemon", "--nofork", "--nopidfile", f"--config-file={dbus_conf}"],
            base_env,
        )
        if not _wait_socket(rt / "bus", 5.0, p_dbus):
            raise RuntimeError("dbus-daemon failed to create private bus socket")

        # 2. Private PipeWire speaker + microphone
        p_pw = spawn("pipewire", ["pipewire", "-c", str(HERE / "pipewire.conf")], base_env)
        if not _wait_socket(rt / "pipewire-0", 5.0, p_pw):
            raise RuntimeError("pipewire failed to create private socket")

        # 3. Private WirePlumber session manager
        spawn("wireplumber", ["wireplumber", "--profile=policy"], base_env)

        # 4. Private headless Sway compositor
        sway_conf = _write_sway_conf(
            work, cfg["size"], int(cfg["hz"]), str(cfg["scale"]), cfg["layout"]
        )
        sway_env = dict(base_env)
        sway_env.update(
            {
                "WLR_BACKENDS": "headless",
                "WLR_LIBINPUT_NO_DEVICES": "1",
                "WLR_RENDERER_ALLOW_SOFTWARE": "1",
            }
        )
        if sway_lib:
            sway_env["LD_LIBRARY_PATH"] = (
                f"{sway_lib}:{sway_env['LD_LIBRARY_PATH']}"
                if sway_env.get("LD_LIBRARY_PATH")
                else sway_lib
            )
        p_sway = spawn(
            "sway",
            [str(sway_bin / "sway"), "-c", str(sway_conf), "--unsupported-gpu"],
            sway_env,
        )
        wl_sock = _wait_glob_socket(rt, "wayland-*", 8.0, p_sway)
        sway_sock = _wait_glob_socket(rt, "sway-ipc.*.sock", 8.0, p_sway)
        if not wl_sock or not sway_sock:
            raise RuntimeError("sway failed to create wayland or IPC socket")

        desk_env = dict(base_env)
        desk_env["WAYLAND_DISPLAY"] = wl_sock.name
        desk_env["SWAYSOCK"] = str(sway_sock)
        if sway_lib:
            desk_env["ZONDA_DESK_SWAY_LIB"] = sway_lib
        desk_env["ZONDA_DESK_SWAY_BIN"] = str(sway_bin)

        # 5. Persistent virtual keyboard & pointer daemon
        input_bin = cfg.get("input_bin")
        if input_bin:
            lay, var = _parse_layout(cfg["layout"])
            icmd = [str(input_bin), "--sock", str(rt / "input.sock"), "--layout", lay]
            if var:
                icmd.extend(["--variant", var])
            p_inp = spawn("input", icmd, desk_env)
            if not _wait_socket(rt / "input.sock", 5.0, p_inp):
                raise RuntimeError("desk-input failed to create input.sock")

        # 6. Real desktop portal (xdg-desktop-portal + xdg-desktop-portal-gtk) on private D-Bus
        portal_ready = False
        if cfg.get("portal", True):
            xdp_gtk = pathlib.Path("/usr/lib/xdg-desktop-portal-gtk")
            xdp = pathlib.Path("/usr/lib/xdg-desktop-portal")
            if xdp_gtk.is_file() and xdp.is_file():
                spawn("portal-gtk", [str(xdp_gtk)], desk_env)
                p_deadline = time.monotonic() + 3.0
                while time.monotonic() < p_deadline:
                    r = subprocess.run(
                        [
                            "dbus-send",
                            "--session",
                            "--print-reply",
                            "--dest=org.freedesktop.DBus",
                            "/org/freedesktop/DBus",
                            "org.freedesktop.DBus.NameHasOwner",
                            "string:org.freedesktop.impl.portal.desktop.gtk",
                        ],
                        env=desk_env,
                        capture_output=True,
                        text=True,
                    )
                    if "boolean true" in r.stdout:
                        break
                    time.sleep(0.03)
                spawn("portal", [str(xdp)], desk_env)
                p_deadline = time.monotonic() + 3.0
                while time.monotonic() < p_deadline:
                    r = subprocess.run(
                        [
                            "dbus-send",
                            "--session",
                            "--print-reply",
                            "--dest=org.freedesktop.DBus",
                            "/org/freedesktop/DBus",
                            "org.freedesktop.DBus.NameHasOwner",
                            "string:org.freedesktop.portal.Desktop",
                        ],
                        env=desk_env,
                        capture_output=True,
                        text=True,
                    )
                    if "boolean true" in r.stdout:
                        portal_ready = True
                        break
                    time.sleep(0.03)

        # Wait briefly for PipeWire nodes to register with WirePlumber
        pw_deadline = time.monotonic() + 3.0
        while time.monotonic() < pw_deadline:
            r = subprocess.run(
                ["pw-cli", "ls", "Node"],
                env=desk_env,
                capture_output=True,
                text=True,
            )
            if "desk-speaker" in r.stdout and "desk-mic" in r.stdout:
                break
            time.sleep(0.05)

        meta = {
            "id": cfg["id"],
            "rt": str(rt),
            "work": str(work),
            "guard_pid": os.getppid(),
            "supervisor_pid": os.getpid(),
            "pids": {name: p.pid for name, p in procs},
            "size": cfg["size"],
            "hz": int(cfg["hz"]),
            "scale": str(cfg["scale"]),
            "layout": cfg["layout"],
            "compositor": "sway",
            "sway_bin": str(sway_bin),
            "sway_lib": sway_lib,
            "wayland_display": wl_sock.name,
            "swaysock": str(sway_sock),
            "portal": portal_ready,
            "env": desk_env,
            "ready_at": time.time(),
        }
        tmp_meta = work / "meta.json.tmp"
        tmp_meta.write_text(json.dumps(meta, indent=2) + "\n")
        os.replace(tmp_meta, work / "meta.json")
        (work / "ready").write_text("ok\n")

        # Idle until stopped or a core daemon dies unexpectedly.
        while not stopping:
            for name, p in procs:
                if name in ("dbus", "pipewire", "sway") and p.poll() is not None:
                    stopping = True
                    break
            if not stopping:
                time.sleep(0.1)
        return 0
    except Exception as exc:
        (work / "error").write_text(f"{exc}\n")
        return 1
    finally:
        for _name, p in reversed(procs):
            if p.poll() is None:
                try:
                    p.terminate()
                except ProcessLookupError:
                    pass
        deadline = time.monotonic() + 1.0
        while time.monotonic() < deadline:
            if all(p.poll() is not None for _, p in procs):
                break
            time.sleep(0.02)
        for _name, p in reversed(procs):
            if p.poll() is None:
                try:
                    p.kill()
                except ProcessLookupError:
                    pass
        for _name, p in procs:
            try:
                p.wait(timeout=0.5)
            except Exception:
                pass


def _pid_alive(pid: int) -> bool:
    if pid <= 0:
        return False
    try:
        os.kill(pid, 0)
        return True
    except ProcessLookupError:
        return False
    except PermissionError:
        return True


def _desk_state_dir(desk_id: str) -> pathlib.Path:
    return DEFAULT_STATE_BASE / desk_id


def guard_bin() -> pathlib.Path:
    return build.ensure_helper("desk-guard", [HERE / "guard.c"])


def start_desk(
    *,
    name: str | None = None,
    size: str = "1280x800",
    scale: str = "1",
    hz: int = 120,
    layout: str = "us",
    portal: bool = True,
    work_dir: pathlib.Path | None = None,
    watch_fd: int | None = None,
) -> dict[str, Any]:
    """Start a fresh isolated private desk and return its metadata dict."""
    guard_exe = guard_bin()
    input_bin = build.ensure_helper(
        "desk-input",
        [HERE / "desk-input.c"],
        pkg_libs=["wayland-client", "xkbcommon"],
        protocols=[
            HERE / "protocols" / "virtual-keyboard-unstable-v1.xml",
            HERE / "protocols" / "wlr-virtual-pointer-unstable-v1.xml",
        ],
    )
    sway_bin, sway_lib = _find_sway()

    desk_id = name or f"d{os.getpid()}-{secrets.token_hex(3)}"
    if "/" in desk_id or ".." in desk_id:
        raise ValueError(f"invalid desk name: {desk_id}")

    DEFAULT_STATE_BASE.mkdir(parents=True, exist_ok=True)
    work = work_dir.resolve() if work_dir else _desk_state_dir(desk_id)
    if work.exists():
        # Clean up if stale; refuse if live.
        meta_path = work / "meta.json"
        if meta_path.is_file():
            old = json.loads(meta_path.read_text())
            if _pid_alive(int(old.get("guard_pid", 0))):
                raise RuntimeError(f"desk '{desk_id}' is already running (pid {old['guard_pid']})")
        shutil.rmtree(work, ignore_errors=True)
    work.mkdir(parents=True, exist_ok=True)

    DEFAULT_RT_BASE.mkdir(parents=True, exist_ok=True)
    rt = pathlib.Path(tempfile.mkdtemp(prefix="zd-", dir=str(DEFAULT_RT_BASE)))
    os.chmod(rt, 0o700)

    cfg = {
        "id": desk_id,
        "rt": str(rt),
        "work": str(work),
        "size": size,
        "scale": str(scale),
        "hz": int(hz),
        "layout": layout,
        "portal": portal,
        "sway_bin": str(sway_bin),
        "sway_lib": sway_lib,
        "input_bin": str(input_bin),
    }
    cfg_path = work / "config.json"
    cfg_path.write_text(json.dumps(cfg, indent=2) + "\n")

    guard_cmd = [str(guard_exe), "--rt", str(rt)]
    pass_fds: tuple[int, ...] = ()
    if watch_fd is not None:
        guard_cmd.extend(["--watch-fd", str(watch_fd)])
        pass_fds = (watch_fd,)
    guard_cmd.extend(
        [
            "--",
            sys.executable,
            str(HERE / "runtime.py"),
            "--supervisor",
            str(cfg_path),
        ]
    )

    guard_log = open(work / "guard.log", "wb")
    p_guard = subprocess.Popen(
        guard_cmd,
        stdout=guard_log,
        stderr=subprocess.STDOUT,
        stdin=subprocess.DEVNULL,
        pass_fds=pass_fds,
        close_fds=True,
    )
    guard_log.close()

    # Wait for ready or failure
    deadline = time.monotonic() + 12.0
    ready_file = work / "ready"
    err_file = work / "error"
    while time.monotonic() < deadline:
        if ready_file.is_file() and (work / "meta.json").is_file():
            meta = json.loads((work / "meta.json").read_text())
            # Also register symlink/pointer in state dir if custom work_dir was used
            if work_dir is not None:
                link = _desk_state_dir(desk_id)
                if link.is_symlink() or link.exists():
                    try:
                        link.unlink()
                    except IsADirectoryError:
                        shutil.rmtree(link, ignore_errors=True)
                link.symlink_to(work)
            return meta
        if err_file.is_file():
            err = err_file.read_text().strip()
            stop_guard_pid(p_guard.pid, rt)
            raise RuntimeError(f"desk startup failed: {err}\nlogs in {work / 'logs'}")
        if p_guard.poll() is not None:
            glog = (work / "guard.log").read_text(errors="replace")
            raise RuntimeError(f"desk-guard exited early ({p_guard.returncode}): {glog}")
        time.sleep(0.03)

    stop_guard_pid(p_guard.pid, rt)
    raise RuntimeError(f"desk startup timed out; logs in {work / 'logs'}")


def stop_guard_pid(pid: int, rt: pathlib.Path | None = None) -> None:
    if pid > 0 and _pid_alive(pid):
        try:
            os.kill(pid, signal.SIGTERM)
        except ProcessLookupError:
            pass
        deadline = time.monotonic() + 3.0
        while time.monotonic() < deadline and _pid_alive(pid):
            time.sleep(0.03)
        if _pid_alive(pid):
            try:
                os.kill(pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            time.sleep(0.05)
    if rt and rt.exists():
        shutil.rmtree(rt, ignore_errors=True)


def load_desk(desk_id: str) -> dict[str, Any]:
    state = _desk_state_dir(desk_id)
    meta_path = state / "meta.json"
    if not meta_path.is_file():
        raise FileNotFoundError(f"no desk named '{desk_id}'")
    meta = json.loads(meta_path.read_text())
    if not _pid_alive(int(meta.get("guard_pid", 0))):
        raise RuntimeError(f"desk '{desk_id}' is no longer running")
    return meta


def stop_desk(desk_id: str, keep_logs: bool = False) -> bool:
    state = _desk_state_dir(desk_id)
    if not state.exists() and not state.is_symlink():
        return False
    work = state.resolve()
    meta_path = work / "meta.json"
    rt: pathlib.Path | None = None
    pid = 0
    if meta_path.is_file():
        meta = json.loads(meta_path.read_text())
        pid = int(meta.get("guard_pid", 0))
        if meta.get("rt"):
            rt = pathlib.Path(meta["rt"])
    stop_guard_pid(pid, rt)
    if state.is_symlink():
        state.unlink(missing_ok=True)
    if not keep_logs and work.exists():
        shutil.rmtree(work, ignore_errors=True)
    return True


def list_desks() -> list[dict[str, Any]]:
    out: list[dict[str, Any]] = []
    if not DEFAULT_STATE_BASE.is_dir():
        return out
    for entry in sorted(DEFAULT_STATE_BASE.iterdir()):
        meta_path = entry / "meta.json"
        if not meta_path.is_file():
            continue
        try:
            meta = json.loads(meta_path.read_text())
        except Exception:
            continue
        alive = _pid_alive(int(meta.get("guard_pid", 0)))
        meta["alive"] = alive
        if alive:
            pgids = {int(meta["guard_pid"])}
            if meta.get("supervisor_pid"):
                pgids.add(int(meta["supervisor_pid"]))
            meta["rss_kb"] = desk_rss_kb(pgids)
        out.append(meta)
    return out


def desk_rss_kb(pgids: int | set[int]) -> int:
    """Sum VmRSS across all processes belonging to the desk's process group(s)."""
    target_pgids = {pgids} if isinstance(pgids, int) else set(pgids)
    total = 0
    proc_root = pathlib.Path("/proc")
    for p in proc_root.iterdir():
        if not p.name.isdigit():
            continue
        try:
            stat_txt = (p / "stat").read_text()
            rparen = stat_txt.rfind(")")
            fields = stat_txt[rparen + 2 :].split()
            if int(fields[2]) not in target_pgids:
                continue
            for line in (p / "status").read_text().splitlines():
                if line.startswith("VmRSS:"):
                    total += int(line.split()[1])
                    break
        except Exception:
            continue
    return total


def swaymsg(meta: dict[str, Any], *args: str) -> str:
    env = dict(meta["env"])
    sway_lib = meta.get("sway_lib", "")
    if sway_lib:
        env["LD_LIBRARY_PATH"] = (
            f"{sway_lib}:{env['LD_LIBRARY_PATH']}" if env.get("LD_LIBRARY_PATH") else sway_lib
        )
    cmd = [str(pathlib.Path(meta["sway_bin"]) / "swaymsg"), *args]
    r = subprocess.run(cmd, env=env, check=True, capture_output=True, text=True)
    return r.stdout


def exec_in_desk(meta: dict[str, Any], cmd: list[str], *, check: bool = False) -> int:
    r = subprocess.run(cmd, env=meta["env"], check=check)
    return r.returncode


if __name__ == "__main__":
    if len(sys.argv) >= 3 and sys.argv[1] == "--supervisor":
        sys.exit(supervisor_main(sys.argv[2:]))
    print("usage: runtime.py --supervisor CONFIG.json", file=sys.stderr)
    sys.exit(2)
