#!/usr/bin/env python3
"""Shared config, host locking, command builders, and codecs for tools/win-vm."""

from __future__ import annotations

import base64
import contextlib
import fcntl
import hashlib
import json
import math
import os
import re
import signal
import socket
import struct
import sys
import time
import urllib.request
import zipfile
import zlib
from dataclasses import dataclass
from pathlib import Path, PureWindowsPath
from typing import Iterator

DEFAULT_VM_DIR = "/mnt/agent-land/zonda-win11"
DEFAULT_OVMF_CODE = "/usr/share/edk2/x64/OVMF_CODE.4m.fd"
DEFAULT_SSH_PORT = 2222
DEFAULT_VNC_DISPLAY = 11
DEFAULT_SSH_USER = "zonda"

# RFC 3849 global-unicast documentation prefix so Windows getaddrinfo ranks AAAA ahead of A
# under RFC 6724 prefix policy (::/0 precedence 40 > ::ffff:0:0/96 precedence 35), allowing
# guest firewall outbound rules on 2000::/3 to reproduce dual-stack broken-IPv6 deterministically.
IPV6_BLACKHOLE_NET = "2001:db8:530::/64"
IPV6_BLACKHOLE_RULE_PREFIX = "ZondaWinVmIpv6Blackhole"

REMOTE_INSTALLER_NAME = "Zonda-setup.exe"

PYTHON_EMBED_VERSION = "3.12.10"
PYTHON_EMBED_FILENAME = f"python-{PYTHON_EMBED_VERSION}-embed-amd64.zip"
PYTHON_EMBED_URL = f"https://www.python.org/ftp/python/{PYTHON_EMBED_VERSION}/{PYTHON_EMBED_FILENAME}"
PYTHON_EMBED_SHA256 = "4acbed6dd1c744b0376e3b1cf57ce906f9dc9e95e68824584c8099a63025a3c3"
MAX_PYTHON_ZIP_BYTES = 32 * 1024 * 1024
MAX_PYTHON_UNCOMPRESSED_BYTES = 128 * 1024 * 1024

SNAPSHOT_NAME_RE = re.compile(r"\A[A-Za-z0-9][A-Za-z0-9._-]{0,63}\Z")
SSH_USER_RE = re.compile(r"\A[A-Za-z0-9][A-Za-z0-9._-]{0,63}\Z")
SEMVER_RE = re.compile(r"\A[0-9]+\.[0-9]+\.[0-9]+\Z")
SHA256_RE = re.compile(r"\A[0-9a-fA-F]{64}\Z")
INSTALLER_VERSION_RE = re.compile(
    r"\AZonda-([0-9]+\.[0-9]+\.[0-9]+)-windows-x64-setup\.exe\Z", re.IGNORECASE
)
PINNED_NODE_RE = re.compile(
    r'pub\s+const\s+PINNED_NODE_VERSION\s*:\s*str\s*=\s*"([0-9]+\.[0-9]+\.[0-9]+)"'
)


class WinVmError(RuntimeError):
    """Raised on configuration, lock, or VM operational errors."""


@dataclass(frozen=True)
class VmConfig:
    vm_dir: Path
    ovmf_code: Path
    ssh_port: int
    vnc_display: int
    ssh_user: str
    lock_file: Path

    @property
    def disk(self) -> Path: return self.vm_dir / "win11.qcow2"
    @property
    def win_iso(self) -> Path: return self.vm_dir / "Windows11_Client_x64_en-us_26300_9457.iso"
    @property
    def unattend_iso(self) -> Path: return self.vm_dir / "autounattend.iso"
    @property
    def ovmf_vars(self) -> Path: return self.vm_dir / "OVMF_VARS.fd"
    @property
    def tpm_dir(self) -> Path: return self.vm_dir / "tpm"
    @property
    def tpm_sock(self) -> Path: return self.vm_dir / "swtpm.sock"
    @property
    def qmp_sock(self) -> Path: return self.vm_dir / "qmp.sock"
    @property
    def qga_sock(self) -> Path: return self.vm_dir / "qga.sock"
    @property
    def qemu_pid(self) -> Path: return self.vm_dir / "qemu.pid"
    @property
    def net_mode_file(self) -> Path: return self.vm_dir / "qemu.netmode"
    @property
    def swtpm_pid(self) -> Path: return self.vm_dir / "swtpm.pid"
    @property
    def ssh_key(self) -> Path: return self.vm_dir / "ssh_ed25519"
    @property
    def snap_meta_dir(self) -> Path: return self.vm_dir / "snapshots"
    @property
    def logs_dir(self) -> Path: return self.vm_dir / "logs"
    @property
    def cache_dir(self) -> Path: return self.vm_dir / "cache"


def _reap_if_child(pid: int) -> None:
    try:
        os.waitpid(pid, os.WNOHANG)
    except ChildProcessError:
        pass


def pid_alive(pid_file: Path) -> int | None:
    if not pid_file.is_file():
        return None
    try:
        pid = int(pid_file.read_text(encoding="utf-8").strip())
        if pid <= 0:
            return None
        _reap_if_child(pid)
        os.kill(pid, 0)
        return pid
    except (ValueError, ProcessLookupError, PermissionError, OSError):
        return None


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
    if wait_pid_exit(pid, term_wait_s):
        return
    try:
        os.kill(pid, signal.SIGKILL)
    except ProcessLookupError:
        return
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


def repo_root() -> Path:
    return Path(__file__).resolve().parent.parent


def default_lock_path(env: dict[str, str] | None = None) -> Path:
    src = os.environ if env is None else env
    override = src.get("ZONDA_WIN_VM_LOCK_FILE", "").strip()
    if override:
        return Path(override)
    uid = os.getuid()
    run_dir = Path(f"/run/user/{uid}")
    try:
        st = run_dir.lstat()
        if (
            run_dir.is_dir()
            and not run_dir.is_symlink()
            and st.st_uid == uid
            and os.access(run_dir, os.W_OK)
        ):
            return run_dir / "zonda-win-vm.lock"
    except OSError:
        pass
    return Path(f"/tmp/zonda-win-vm-{uid}.lock")


def validate_ssh_user(user: str) -> str:
    if not user or not SSH_USER_RE.fullmatch(user):
        raise WinVmError(
            f"invalid ZONDA_WIN_SSH_USER {user!r}: must match [A-Za-z0-9][A-Za-z0-9._-]{{0,63}}"
        )
    return user


def _parse_int_env(src: dict[str, str], name: str, default: int, *, min_val: int, max_val: int) -> int:
    raw = src.get(name)
    if raw is None or not raw.strip():
        return default
    try:
        val = int(raw.strip())
    except ValueError as exc:
        raise WinVmError(f"invalid {name}={raw!r}: expected integer") from exc
    if val < min_val or val > max_val:
        raise WinVmError(f"invalid {name}={raw!r}: must be between {min_val} and {max_val}")
    return val


def parse_lock_timeout(raw: str | None) -> float | None:
    if raw is None or not raw.strip():
        return None
    try:
        val = float(raw.strip())
    except ValueError as exc:
        raise WinVmError(f"invalid ZONDA_WIN_VM_LOCK_TIMEOUT={raw!r}: expected number") from exc
    if not math.isfinite(val) or val < 0:
        raise WinVmError(f"invalid ZONDA_WIN_VM_LOCK_TIMEOUT={raw!r}: must be >= 0")
    return val


def config_from_env(env: dict[str, str] | None = None) -> VmConfig:
    src = os.environ if env is None else env
    vm_dir = Path(src.get("ZONDA_WIN_VM_DIR") or DEFAULT_VM_DIR)
    ovmf_code = Path(src.get("ZONDA_WIN_OVMF_CODE") or DEFAULT_OVMF_CODE)
    ssh_port = _parse_int_env(src, "ZONDA_WIN_SSH_PORT", DEFAULT_SSH_PORT, min_val=1, max_val=65535)
    vnc_display = _parse_int_env(src, "ZONDA_WIN_VNC_DISPLAY", DEFAULT_VNC_DISPLAY, min_val=0, max_val=59999)
    raw_user = src.get("ZONDA_WIN_SSH_USER")
    ssh_user = validate_ssh_user(DEFAULT_SSH_USER if raw_user is None or not raw_user.strip() else raw_user.strip())
    return VmConfig(
        vm_dir=vm_dir,
        ovmf_code=ovmf_code,
        ssh_port=ssh_port,
        vnc_display=vnc_display,
        ssh_user=ssh_user,
        lock_file=default_lock_path(src),
    )


def validate_snapshot_name(name: str | None) -> str:
    if not name or name in (".", "..") or not SNAPSHOT_NAME_RE.fullmatch(name):
        raise WinVmError(
            f"invalid snapshot name {name!r}: must match [A-Za-z0-9][A-Za-z0-9._-]{{0,63}} "
            "(no slashes, path traversal, or leading '-')"
        )
    return name


def ps_single_quote(value: str) -> str:
    if "\x00" in value:
        raise WinVmError("NUL byte not allowed in PowerShell argument")
    return "'" + value.replace("'", "''") + "'"


def ps_encoded_command(script: str) -> list[str]:
    full = "$ProgressPreference = 'SilentlyContinue'\n" + script
    encoded = base64.b64encode(full.encode("utf-16le")).decode("ascii")
    return ["powershell", "-NoProfile", "-NonInteractive", "-EncodedCommand", encoded]


def require_provisioned(
    cfg: VmConfig,
    *,
    need_disk: bool = True,
    need_ovmf_vars: bool = True,
    need_ssh_key: bool = True,
    need_ovmf_code: bool = False,
) -> None:
    missing: list[str] = []
    if not cfg.vm_dir.is_dir():
        missing.append(f"VM directory {cfg.vm_dir}")
    else:
        if need_disk and not cfg.disk.is_file():
            missing.append(f"disk image {cfg.disk}")
        if need_ovmf_vars and not cfg.ovmf_vars.is_file():
            missing.append(f"UEFI NVRAM {cfg.ovmf_vars}")
        if need_ssh_key and not cfg.ssh_key.is_file():
            missing.append(f"SSH key {cfg.ssh_key}")
    if need_ovmf_code and not cfg.ovmf_code.is_file():
        missing.append(f"OVMF firmware {cfg.ovmf_code}")
    if missing:
        joined = ", ".join(missing)
        raise WinVmError(
            f"Windows 11 VM is not provisioned ({joined}). "
            f"Set ZONDA_WIN_VM_DIR to a provisioned VM directory (default: {DEFAULT_VM_DIR}) "
            "or see docs/agents/verification.md for local Windows VM setup."
        )


def probe_lock_holder(lock_path: Path) -> str | None:
    """Return lock holder metadata if the host lock is currently held, else None."""
    if not lock_path.exists():
        return None
    try:
        fd = os.open(str(lock_path), os.O_RDONLY)
    except FileNotFoundError:
        return None
    try:
        try:
            fcntl.flock(fd, fcntl.LOCK_SH | fcntl.LOCK_NB)
        except BlockingIOError:
            try:
                raw = os.pread(fd, 512, 0).decode("utf-8", errors="replace").strip()
                return raw or "held by another process"
            except OSError:
                return "held by another process"
        fcntl.flock(fd, fcntl.LOCK_UN)
        return None
    finally:
        os.close(fd)


@contextlib.contextmanager
def acquire_host_lock(
    lock_path: Path,
    *,
    action: str,
    timeout_s: float | None = None,
) -> Iterator[None]:
    """Acquire an exclusive cross-process host lock matching tools/heavy conventions."""
    lock_path.parent.mkdir(parents=True, exist_ok=True)
    fd = os.open(str(lock_path), os.O_RDWR | os.O_CREAT, 0o600)
    locked = False
    try:
        deadline = None if timeout_s is None else (time.monotonic() + max(0.0, timeout_s))
        warned = False
        last_warn = 0.0
        while True:
            try:
                fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
                locked = True
                break
            except BlockingIOError:
                now = time.monotonic()
                holder = ""
                try:
                    holder = os.pread(fd, 512, 0).decode("utf-8", errors="replace").strip()
                except OSError:
                    pass
                if deadline is not None and now >= deadline:
                    detail = f" ({holder})" if holder else ""
                    raise WinVmError(
                        f"timed out waiting {timeout_s:.2f}s for exclusive VM lock {lock_path}{detail}"
                    )
                if not warned or (now - last_warn) >= 30.0:
                    detail = f" ({holder})" if holder else ""
                    print(
                        f"[win-vm] waiting for exclusive VM lock {lock_path}{detail}...",
                        file=sys.stderr,
                        flush=True,
                    )
                    warned = True
                    last_warn = now
                sleep_s = 0.1
                if deadline is not None:
                    sleep_s = min(sleep_s, max(0.01, deadline - now))
                time.sleep(sleep_s)

        meta = f"pid={os.getpid()} action={action} started={int(time.time())}\n".encode("utf-8")
        os.ftruncate(fd, 0)
        os.lseek(fd, 0, os.SEEK_SET)
        os.write(fd, meta)
        yield
    finally:
        if locked:
            try:
                os.ftruncate(fd, 0)
            except OSError:
                pass
            try:
                fcntl.flock(fd, fcntl.LOCK_UN)
            except OSError:
                pass
        os.close(fd)


def ipv6_mode_label(*, ipv6: bool, ipv6_blackhole: bool) -> str:
    if not ipv6 and ipv6_blackhole:
        raise WinVmError("--no-ipv6 and --ipv6-blackhole cannot be combined")
    if not ipv6:
        return "no-ipv6"
    if ipv6_blackhole:
        return "ipv6-blackhole"
    return "default"


def running_ipv6_mode(cfg: VmConfig, pid: int) -> str | None:
    """Return the active QEMU SLIRP IPv6 mode from state file or /proc/<pid>/cmdline."""
    if cfg.net_mode_file.is_file():
        try:
            mode = cfg.net_mode_file.read_text(encoding="utf-8").strip()
            if mode in ("default", "no-ipv6", "ipv6-blackhole"):
                return mode
        except OSError:
            pass
    try:
        raw = Path(f"/proc/{pid}/cmdline").read_bytes()
        argv = [part.decode("utf-8", errors="replace") for part in raw.split(b"\x00") if part]
        for idx, tok in enumerate(argv):
            if tok == "-netdev" and idx + 1 < len(argv):
                netdev = argv[idx + 1]
                if f"ipv6-net={IPV6_BLACKHOLE_NET}" in netdev:
                    return "ipv6-blackhole"
                if "ipv6=off" in netdev:
                    return "no-ipv6"
                return "default"
    except OSError:
        pass
    return None


def build_qemu_cmd(
    cfg: VmConfig,
    *,
    install_media: bool = False,
    ram_mb: int = 8192,
    cpus: int = 8,
    ipv6: bool = True,
    ipv6_blackhole: bool = False,
) -> list[str]:
    mode = ipv6_mode_label(ipv6=ipv6, ipv6_blackhole=ipv6_blackhole)
    netdev = f"user,id=net0,hostfwd=tcp:127.0.0.1:{cfg.ssh_port}-:22"
    if mode == "no-ipv6":
        netdev += ",ipv4=on,ipv6=off"
    elif mode == "ipv6-blackhole":
        netdev += f",ipv4=on,ipv6=on,ipv6-net={IPV6_BLACKHOLE_NET}"
    cmd = [
        "qemu-system-x86_64",
        "-name", "zonda-win11",
        "-machine", "type=q35,accel=kvm",
        "-cpu", "host,hv_relaxed,hv_spinlocks=0x1fff,hv_vapic,hv_time,hv_vpindex,hv_synic,hv_stimer,hv_reset,hv_frequencies",
        "-smp", str(cpus),
        "-m", str(ram_mb),
        "-drive", f"if=pflash,format=raw,readonly=on,file={cfg.ovmf_code}",
        "-drive", f"if=pflash,format=raw,file={cfg.ovmf_vars}",
        "-chardev", f"socket,id=chrtpm,path={cfg.tpm_sock}",
        "-tpmdev", "emulator,id=tpm0,chardev=chrtpm",
        "-device", "tpm-tis,tpmdev=tpm0",
        "-drive", f"file={cfg.disk},if=none,id=hd0,format=qcow2,cache=writeback,discard=unmap",
        "-device", "ide-hd,drive=hd0,bus=ide.2,bootindex=2" if install_media else "ide-hd,drive=hd0,bus=ide.2,bootindex=1",
        "-netdev", netdev,
        "-device", "e1000e,netdev=net0",
        "-device", "virtio-balloon-pci",
        "-device", "virtio-serial-pci",
        "-chardev", f"socket,path={cfg.qga_sock},server=on,wait=off,id=qga0",
        "-device", "virtserialport,chardev=qga0,name=org.qemu.guest_agent.0",
        "-device", "qemu-xhci",
        "-device", "usb-tablet",
        "-vga", "virtio",
        "-display", "none",
        "-vnc", f"127.0.0.1:{cfg.vnc_display}",
        "-qmp", f"unix:{cfg.qmp_sock},server=on,wait=off",
        "-pidfile", str(cfg.qemu_pid),
        "-daemonize",
    ]
    if install_media:
        cmd += [
            "-drive", f"file={cfg.win_iso},media=cdrom,if=none,id=cd0,readonly=on",
            "-device", "ide-cd,drive=cd0,bus=ide.0,bootindex=1",
            "-drive", f"file={cfg.unattend_iso},media=cdrom,if=none,id=cd1,readonly=on",
            "-device", "ide-cd,drive=cd1,bus=ide.1",
        ]
    return cmd


def ssh_base_args(cfg: VmConfig) -> list[str]:
    user = validate_ssh_user(cfg.ssh_user)
    return [
        "ssh",
        "-i", str(cfg.ssh_key),
        "-p", str(cfg.ssh_port),
        "-o", "StrictHostKeyChecking=no",
        "-o", "UserKnownHostsFile=/dev/null",
        "-o", "ConnectTimeout=5",
        "-o", "BatchMode=yes",
        "-o", "LogLevel=ERROR",
        "--",
        f"{user}@127.0.0.1",
    ]


def scp_base_args(cfg: VmConfig, *, recursive: bool = False) -> list[str]:
    cmd = [
        "scp",
        "-O",
        "-i", str(cfg.ssh_key),
        "-P", str(cfg.ssh_port),
        "-o", "StrictHostKeyChecking=no",
        "-o", "UserKnownHostsFile=/dev/null",
        "-o", "LogLevel=ERROR",
    ]
    if recursive:
        cmd.append("-r")
    cmd.append("--")
    return cmd


def build_ipv6_blackhole_ps(enabled: bool) -> str:
    prefix_q = ps_single_quote(f"{IPV6_BLACKHOLE_RULE_PREFIX}*")
    lines = [
        "$ErrorActionPreference = 'Stop'",
        f"Get-NetFirewallRule -DisplayName {prefix_q} -ErrorAction SilentlyContinue | Remove-NetFirewallRule -ErrorAction SilentlyContinue",
    ]
    if enabled:
        tcp_name = ps_single_quote(f"{IPV6_BLACKHOLE_RULE_PREFIX}TCP")
        udp_name = ps_single_quote(f"{IPV6_BLACKHOLE_RULE_PREFIX}UDP")
        lines += [
            f"New-NetFirewallRule -DisplayName {tcp_name} -Direction Outbound -Action Block -Protocol TCP -RemoteAddress '2000::/3' -Profile Any | Out-Null",
            f"New-NetFirewallRule -DisplayName {udp_name} -Direction Outbound -Action Block -Protocol UDP -RemoteAddress '2000::/3' -RemotePort @('1-52','54-65535') -Profile Any | Out-Null",
            "Write-Output 'Configured IPv6 blackhole (outbound 2000::/3 blocked, ::1 loopback and DNS intact).'",
        ]
    return "\n".join(lines) + "\n"


def ppm_to_png(ppm_path: Path, png_path: Path) -> None:
    data = ppm_path.read_bytes()
    idx = 0
    tokens: list[bytes] = []
    while len(tokens) < 4:
        while idx < len(data) and data[idx] in b" \t\r\n":
            idx += 1
        if idx >= len(data):
            raise WinVmError(f"truncated PPM header in {ppm_path}")
        if data[idx : idx + 1] == b"#":
            nl = data.find(b"\n", idx)
            if nl == -1:
                raise WinVmError(f"unterminated PPM comment in {ppm_path}")
            idx = nl + 1
            continue
        start = idx
        while idx < len(data) and data[idx] not in b" \t\r\n":
            idx += 1
        tokens.append(data[start:idx])
    idx += 1
    if tokens[0] != b"P6":
        raise WinVmError(f"unexpected PPM magic: {tokens[0]!r}")
    try:
        w, h, maxval = int(tokens[1]), int(tokens[2]), int(tokens[3])
    except ValueError as exc:
        raise WinVmError(f"malformed PPM header numbers in {ppm_path}") from exc
    if w <= 0 or h <= 0 or maxval != 255:
        raise WinVmError(f"unsupported PPM parameters: {w}x{h} maxval={maxval}")
    expected_bytes = w * h * 3
    if len(data) - idx < expected_bytes:
        raise WinVmError(f"truncated PPM pixel data in {ppm_path}")
    raw = data[idx : idx + expected_bytes]
    stride = w * 3
    scanlines = bytearray()
    for y in range(h):
        scanlines.append(0)
        scanlines.extend(raw[y * stride : (y + 1) * stride])

    def chunk(tag: bytes, payload: bytes) -> bytes:
        return (
            struct.pack(">I", len(payload))
            + tag
            + payload
            + struct.pack(">I", zlib.crc32(tag + payload) & 0xFFFFFFFF)
        )

    ihdr = struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0)
    png = (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", ihdr)
        + chunk(b"IDAT", zlib.compress(bytes(scanlines), 6))
        + chunk(b"IEND", b"")
    )
    png_path.parent.mkdir(parents=True, exist_ok=True)
    png_path.write_bytes(png)


def extract_pinned_node_version(root: Path) -> str:
    node_rt = root / "pkg" / "acp" / "node_runtime.blood"
    if not node_rt.is_file():
        raise WinVmError(f"missing {node_rt}; pass --expected-node-version explicitly")
    m = PINNED_NODE_RE.search(node_rt.read_text(encoding="utf-8"))
    if not m:
        raise WinVmError(f"could not parse PINNED_NODE_VERSION from {node_rt}")
    return m.group(1)


def infer_installer_version(installer_name: str) -> str | None:
    m = INSTALLER_VERSION_RE.fullmatch(installer_name)
    return m.group(1) if m else None


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as fh:
        for block in iter(lambda: fh.read(1 << 16), b""):
            h.update(block)
    return h.hexdigest()


def validate_python_zip(zip_path: Path) -> None:
    """Validate zip archive entries against Zip Slip, symlinks, and unbounded decompression."""
    try:
        zf = zipfile.ZipFile(zip_path, "r")
    except (zipfile.BadZipFile, OSError) as exc:
        raise WinVmError(f"invalid Python zip archive {zip_path}: {exc}") from exc
    total_size = 0
    with zf:
        for info in zf.infolist():
            name = info.filename
            if "\x00" in name:
                raise WinVmError(f"zip entry contains NUL byte: {name!r}")
            norm = name.replace("\\", "/")
            if norm.startswith("/") or PureWindowsPath(name).is_absolute():
                raise WinVmError(f"refusing absolute zip entry: {name!r}")
            parts = [p for p in norm.split("/") if p]
            if any(p == ".." or ":" in p for p in parts):
                raise WinVmError(f"refusing traversal or drive-qualified zip entry: {name!r}")
            if ((info.external_attr >> 16) & 0o170000) == 0o120000:
                raise WinVmError(f"refusing symlink zip entry: {name!r}")
            if info.file_size < 0:
                raise WinVmError(f"invalid zip entry size for {name!r}")
            total_size += info.file_size
            if total_size > MAX_PYTHON_UNCOMPRESSED_BYTES:
                raise WinVmError(
                    f"Python zip uncompressed size exceeds {MAX_PYTHON_UNCOMPRESSED_BYTES} bytes"
                )


def ensure_embeddable_python(cfg: VmConfig, explicit_zip: Path | None = None) -> Path:
    """Return a validated local Windows embeddable Python zip for verify-installed-bundle.py."""
    if explicit_zip is not None:
        zp = explicit_zip.resolve()
        if not zp.is_file():
            raise WinVmError(f"--python-zip not found: {zp}")
        validate_python_zip(zp)
        return zp
    cfg.cache_dir.mkdir(parents=True, exist_ok=True)
    cached = cfg.cache_dir / PYTHON_EMBED_FILENAME
    if cached.is_file() and sha256_file(cached) == PYTHON_EMBED_SHA256:
        validate_python_zip(cached)
        return cached
    tmp = cfg.cache_dir / f".{PYTHON_EMBED_FILENAME}.{os.getpid()}.tmp"
    print(f"[win-vm] downloading {PYTHON_EMBED_URL} to {cached}...", flush=True)
    try:
        hasher = hashlib.sha256()
        total = 0
        with urllib.request.urlopen(PYTHON_EMBED_URL, timeout=120) as resp, tmp.open("wb") as out:
            while True:
                chunk = resp.read(65536)
                if not chunk:
                    break
                total += len(chunk)
                if total > MAX_PYTHON_ZIP_BYTES:
                    raise WinVmError(
                        f"{PYTHON_EMBED_FILENAME} download exceeded {MAX_PYTHON_ZIP_BYTES} bytes"
                    )
                hasher.update(chunk)
                out.write(chunk)
        got = hasher.hexdigest()
        if got != PYTHON_EMBED_SHA256:
            raise WinVmError(
                f"{PYTHON_EMBED_FILENAME} SHA-256 mismatch (expected {PYTHON_EMBED_SHA256}, got {got})"
            )
        validate_python_zip(tmp)
        os.replace(tmp, cached)
        return cached
    finally:
        tmp.unlink(missing_ok=True)


def build_verify_installer_ps(
    *,
    stage_rel: str,
    installer_name: str,
    version: str,
    expected_node_version: str,
    vc_redist_sha256: str | None,
) -> str:
    if "\x00" in installer_name or "/" in installer_name or "\\" in installer_name:
        raise WinVmError(f"invalid installer filename: {installer_name!r}")
    if not SEMVER_RE.fullmatch(version):
        raise WinVmError(f"invalid --expected-version {version!r}")
    if expected_node_version and not SEMVER_RE.fullmatch(expected_node_version):
        raise WinVmError(f"invalid --expected-node-version {expected_node_version!r}")
    if vc_redist_sha256 and not SHA256_RE.fullmatch(vc_redist_sha256):
        raise WinVmError(f"invalid --vc-redist-sha256 {vc_redist_sha256!r}")

    stage_q = ps_single_quote(stage_rel)
    inst_q = ps_single_quote(installer_name)
    ver_q = ps_single_quote(version)
    node_q = ps_single_quote(expected_node_version)
    vc_q = ps_single_quote(vc_redist_sha256 or "")

    return f"""$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.IO.Compression.FileSystem
$stage = Join-Path $env:USERPROFILE {stage_q}
$installer = Join-Path $stage {inst_q}
$smokeScript = Join-Path $stage 'packaging\\windows\\smoke-installer.ps1'
$workDir = Join-Path $stage 'work'
$reportJson = Join-Path $workDir 'verify-report.json'
$pyZip = Join-Path $stage 'python-embed.zip'
$pyDir = Join-Path $env:TEMP 'zonda-verify-py'

if (Test-Path -LiteralPath $pyDir) {{ Remove-Item -LiteralPath $pyDir -Recurse -Force }}
New-Item -ItemType Directory -Force -Path $pyDir | Out-Null
$pyRoot = [System.IO.Path]::GetFullPath($pyDir)
if (-not $pyRoot.EndsWith([System.IO.Path]::DirectorySeparatorChar)) {{
  $pyRoot += [System.IO.Path]::DirectorySeparatorChar
}}
$archive = [System.IO.Compression.ZipFile]::OpenRead($pyZip)
try {{
  foreach ($entry in $archive.Entries) {{
    $rel = $entry.FullName -replace '/', '\\'
    if ([string]::IsNullOrEmpty($rel)) {{ continue }}
    $dest = [System.IO.Path]::GetFullPath((Join-Path $pyRoot $rel))
    if (-not $dest.StartsWith($pyRoot, [System.StringComparison]::OrdinalIgnoreCase)) {{
      throw "Refusing zip entry outside target directory: $($entry.FullName)"
    }}
    if ($rel.EndsWith('\\')) {{
      New-Item -ItemType Directory -Force -Path $dest | Out-Null
    }} else {{
      $parent = Split-Path -Parent $dest
      if (-not (Test-Path -LiteralPath $parent)) {{
        New-Item -ItemType Directory -Force -Path $parent | Out-Null
      }}
      [System.IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $dest, $true)
    }}
  }}
}} finally {{
  $archive.Dispose()
}}

$pyExe = Join-Path $pyDir 'python.exe'
if (-not (Test-Path -LiteralPath $pyExe -PathType Leaf)) {{
  throw "Embedded python.exe missing after extraction: $pyExe"
}}

if (Test-Path -LiteralPath $workDir) {{ Remove-Item -LiteralPath $workDir -Recurse -Force }}
New-Item -ItemType Directory -Force -Path $workDir | Out-Null

$smokeArgs = @{{
  Installer = $installer
  Version = {ver_q}
  WorkDir = $workDir
  RunE2E = $true
  PythonExe = $pyExe
  KeepE2EWorkDir = $true
  E2EJsonReport = $reportJson
}}
$expectedNode = {node_q}
if (-not [string]::IsNullOrWhiteSpace($expectedNode)) {{
  $smokeArgs['ExpectedNodeVersion'] = $expectedNode
}}
$vcSha = {vc_q}
if (-not [string]::IsNullOrWhiteSpace($vcSha)) {{
  $smokeArgs['VcRedistSha256'] = $vcSha
}} else {{
  $smokeArgs['AllowUnpinnedVcRedist'] = $true
}}

try {{
  & $smokeScript @smokeArgs
  exit $LASTEXITCODE
}} finally {{
  if (Test-Path -LiteralPath $pyDir) {{
    Remove-Item -LiteralPath $pyDir -Recurse -Force -ErrorAction SilentlyContinue
  }}
}}
"""
