#!/usr/bin/env python3
"""Stage a self-contained Windows x64 Zonda release bundle, optional zip archive, and optional Inno Setup installer.

Layout produced inside <stage-dir>:
  bin/zonda-ui.exe, bin/zondad.exe, bin/zonda.exe
  bin/avcodec-*.dll, avformat-*.dll, avutil-*.dll, swscale-*.dll, swresample-*.dll
  bin/libcurl*.dll, bin/curl-ca-bundle.crt
  share/zonda-ui/library/  (the sounds and stickers that work without internet)
  share/doc/zonda-ui/  (LICENSE, THIRD-PARTY-NOTICES.md, font licences, optional LICENSE-FFMPEG.txt)
"""

from __future__ import annotations

import argparse
import ctypes
import hashlib
import importlib.util
import json
import os
import re
import shutil
import stat
import struct
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
import zipfile
from dataclasses import dataclass
from pathlib import Path

DEFAULT_TIMESTAMP_URL = "http://timestamp.digicert.com"
DEFAULT_SIGN_PASSWORD_ENV = "WINDOWS_SIGNING_CERT_PASSWORD"
SHA1_HEX_RE = re.compile(r"^[0-9A-Fa-f]{40}$")

RT_ICON = 3
RT_GROUP_ICON = 14
LANG_EN_US = 0x0409
LOAD_LIBRARY_AS_DATAFILE = 0x00000002

REQUIRED_DLL_PREFIXES = (
    "avcodec-",
    "avformat-",
    "avutil-",
    "swscale-",
    "swresample-",
    "libcurl",
)
CA_BUNDLE_NAME = "curl-ca-bundle.crt"
MAX_CA_BUNDLE_BYTES = 4 * 1024 * 1024

PROGRAMS = (
    ("zonda-ui.exe", "zonda_ui.exe", "zonda-ui"),
    ("zondad.exe", "zondad.exe", "zondad"),
    ("zonda.exe", "zonda_cli.exe", "zonda"),
)


@dataclass(frozen=True)
class IconImage:
    width_byte: int
    height_byte: int
    color_count: int
    reserved: int
    planes: int
    bit_count: int
    data: bytes


def die(msg: str) -> None:
    print(f"error: {msg}", file=sys.stderr)
    sys.exit(1)


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        while True:
            chunk = f.read(1024 * 1024)
            if not chunk:
                break
            h.update(chunk)
    return h.hexdigest()


def parse_ico(ico_path: Path) -> list[IconImage]:
    if not ico_path.is_file():
        die(f"icon file not found: {ico_path}")
    raw = ico_path.read_bytes()
    if len(raw) < 6:
        die(f"invalid ICO file (too short): {ico_path}")
    reserved, ico_type, count = struct.unpack("<HHH", raw[:6])
    if reserved != 0 or ico_type != 1 or count < 1:
        die(
            f"invalid ICO header in {ico_path}: "
            f"reserved={reserved} type={ico_type} count={count}"
        )
    dir_end = 6 + 16 * count
    if len(raw) < dir_end:
        die(f"truncated ICO directory in {ico_path}")

    images: list[IconImage] = []
    for idx in range(count):
        off = 6 + 16 * idx
        w_byte, h_byte, color_count, ent_res, planes, bit_count, byte_len, img_off = (
            struct.unpack("<BBBBHHII", raw[off : off + 16])
        )
        if byte_len == 0 or img_off < dir_end or img_off + byte_len > len(raw):
            die(
                f"invalid ICO entry {idx} in {ico_path}: "
                f"offset={img_off} size={byte_len} file_size={len(raw)}"
            )
        images.append(
            IconImage(
                width_byte=w_byte,
                height_byte=h_byte,
                color_count=color_count,
                reserved=ent_res,
                planes=planes or 1,
                bit_count=bit_count or 32,
                data=raw[img_off : img_off + byte_len],
            )
        )
    return images


def build_group_icon_dir(images: list[IconImage]) -> bytes:
    """Build Win32 GRPICONDIR (6 bytes) + GRPICONDIRENTRY[] (14 bytes each, using nID)."""
    out = bytearray(struct.pack("<HHH", 0, 1, len(images)))
    for icon_id, img in enumerate(images, start=1):
        out.extend(
            struct.pack(
                "<BBBBHHIH",
                img.width_byte,
                img.height_byte,
                img.color_count,
                img.reserved,
                img.planes,
                img.bit_count,
                len(img.data),
                icon_id,
            )
        )
    return bytes(out)


def embed_icon_windows(exe_path: Path, images: list[IconImage]) -> None:
    """Embed RT_ICON (1..N) and RT_GROUP_ICON (1) into a Windows PE executable and verify."""
    from ctypes import wintypes

    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)

    begin_update = kernel32.BeginUpdateResourceW
    begin_update.argtypes = [wintypes.LPCWSTR, wintypes.BOOL]
    begin_update.restype = wintypes.HANDLE

    update_res = kernel32.UpdateResourceW
    update_res.argtypes = [
        wintypes.HANDLE,
        ctypes.c_void_p,  # lpType (MAKEINTRESOURCEW)
        ctypes.c_void_p,  # lpName (MAKEINTRESOURCEW)
        wintypes.WORD,    # wLanguage
        ctypes.c_void_p,  # lpData
        wintypes.DWORD,   # cb
    ]
    update_res.restype = wintypes.BOOL

    end_update = kernel32.EndUpdateResourceW
    end_update.argtypes = [wintypes.HANDLE, wintypes.BOOL]
    end_update.restype = wintypes.BOOL

    load_library_ex = kernel32.LoadLibraryExW
    load_library_ex.argtypes = [wintypes.LPCWSTR, wintypes.HANDLE, wintypes.DWORD]
    load_library_ex.restype = wintypes.HMODULE

    find_resource = kernel32.FindResourceW
    find_resource.argtypes = [
        wintypes.HMODULE,
        ctypes.c_void_p,  # lpName (MAKEINTRESOURCEW) — FIRST!
        ctypes.c_void_p,  # lpType (MAKEINTRESOURCEW) — SECOND!
    ]
    find_resource.restype = wintypes.HRSRC

    sizeof_resource = kernel32.SizeofResource
    sizeof_resource.argtypes = [wintypes.HMODULE, wintypes.HRSRC]
    sizeof_resource.restype = wintypes.DWORD

    free_library = kernel32.FreeLibrary
    free_library.argtypes = [wintypes.HMODULE]
    free_library.restype = wintypes.BOOL

    grp_bytes = build_group_icon_dir(images)

    h_update = begin_update(str(exe_path), False)
    if not h_update:
        err = ctypes.get_last_error()
        die(f"BeginUpdateResourceW failed for {exe_path} (winerr={err})")

    committed = False
    try:
        for icon_id, img in enumerate(images, start=1):
            buf = ctypes.create_string_buffer(img.data, len(img.data))
            ok = update_res(
                h_update,
                ctypes.c_void_p(RT_ICON),
                ctypes.c_void_p(icon_id),
                LANG_EN_US,
                ctypes.cast(buf, ctypes.c_void_p),
                len(img.data),
            )
            if not ok:
                err = ctypes.get_last_error()
                die(f"UpdateResourceW(RT_ICON, {icon_id}) failed for {exe_path} (winerr={err})")

        grp_buf = ctypes.create_string_buffer(grp_bytes, len(grp_bytes))
        ok = update_res(
            h_update,
            ctypes.c_void_p(RT_GROUP_ICON),
            ctypes.c_void_p(1),
            LANG_EN_US,
            ctypes.cast(grp_buf, ctypes.c_void_p),
            len(grp_bytes),
        )
        if not ok:
            err = ctypes.get_last_error()
            die(f"UpdateResourceW(RT_GROUP_ICON, 1) failed for {exe_path} (winerr={err})")

        if not end_update(h_update, False):
            err = ctypes.get_last_error()
            die(f"EndUpdateResourceW failed for {exe_path} (winerr={err})")
        committed = True
    finally:
        if not committed:
            end_update(h_update, True)

    # Verify the embedded RT_GROUP_ICON (ID 1) and RT_ICON (1..N) resources exist (fail closed).
    h_mod = load_library_ex(str(exe_path), None, LOAD_LIBRARY_AS_DATAFILE)
    if not h_mod:
        err = ctypes.get_last_error()
        die(f"LoadLibraryExW failed verifying icon on {exe_path} (winerr={err})")
    try:
        hrsrc = find_resource(h_mod, ctypes.c_void_p(1), ctypes.c_void_p(RT_GROUP_ICON))
        if not hrsrc:
            err = ctypes.get_last_error()
            die(
                f"embedded RT_GROUP_ICON (ID 1) missing after update on {exe_path} "
                f"(winerr={err})"
            )
        actual_size = sizeof_resource(h_mod, hrsrc)
        if actual_size != len(grp_bytes):
            die(
                f"embedded RT_GROUP_ICON size mismatch on {exe_path}: "
                f"got {actual_size}, expected {len(grp_bytes)}"
            )
        for icon_id in range(1, len(images) + 1):
            icon_rsrc = find_resource(
                h_mod, ctypes.c_void_p(icon_id), ctypes.c_void_p(RT_ICON)
            )
            if not icon_rsrc:
                err = ctypes.get_last_error()
                die(
                    f"embedded RT_ICON (ID {icon_id}) missing after update on {exe_path} "
                    f"(winerr={err})"
                )
    finally:
        free_library(h_mod)

    print(
        f"Embedded and verified {len(images)}-resolution icon resource on {exe_path.name}"
    )


def find_dlls(search_dirs: list[Path]) -> dict[str, Path]:
    found: dict[str, Path] = {}
    for prefix in REQUIRED_DLL_PREFIXES:
        prefix_lower = prefix.lower()
        match: Path | None = None
        for d in search_dirs:
            if not d.is_dir():
                continue
            candidates = sorted(
                p
                for p in d.iterdir()
                if p.is_file()
                and p.suffix.lower() == ".dll"
                and p.name.lower().startswith(prefix_lower)
            )
            if candidates:
                match = candidates[0]
                break
        if match is None:
            dirs_desc = ", ".join(str(d) for d in search_dirs) or "(none)"
            die(f"required DLL matching '{prefix}*.dll' not found in: {dirs_desc}")
        found[match.name] = match
    return found


def validate_ca_bundle_file(path: Path, label: str = CA_BUNDLE_NAME) -> None:
    if path.is_symlink() or not path.is_file():
        die(f"missing or non-regular CA bundle file {label}: {path}")
    size = path.stat().st_size
    if size == 0 or size > MAX_CA_BUNDLE_BYTES:
        die(f"invalid CA bundle size ({size} bytes) for {label}: {path}")
    raw = path.read_bytes()
    begin_idx = raw.find(b"-----BEGIN CERTIFICATE-----")
    end_idx = raw.find(b"-----END CERTIFICATE-----", max(0, begin_idx))
    if begin_idx < 0 or end_idx < 0 or b"\x00" in raw:
        die(f"CA bundle {label} does not appear to be valid PEM: {path}")


def find_ca_bundle(search_dirs: list[Path]) -> Path:
    for d in search_dirs:
        if not d.is_dir():
            continue
        cand = d / CA_BUNDLE_NAME
        if cand.exists() or cand.is_symlink():
            validate_ca_bundle_file(cand, f"bin/{CA_BUNDLE_NAME}")
            return cand
    dirs_desc = ", ".join(str(d) for d in search_dirs) or "(none)"
    die(f"required CA bundle '{CA_BUNDLE_NAME}' not found in: {dirs_desc}")
    raise AssertionError("unreachable")


def find_signtool() -> str:
    for name in ("signtool", "signtool.exe"):
        found = shutil.which(name)
        if found:
            return found

    pf86 = Path(os.environ.get("ProgramFiles(x86)", r"C:\Program Files (x86)"))
    kits_bin = pf86 / "Windows Kits" / "10" / "bin"
    if kits_bin.is_dir():
        def version_key(path: Path) -> tuple[int, ...]:
            parts: list[int] = []
            for tok in path.parent.parent.name.split("."):
                try:
                    parts.append(int(tok))
                except ValueError:
                    return (-1,)
            return tuple(parts)

        candidates = [p for p in kits_bin.glob("*/x64/signtool.exe") if p.is_file()]
        if candidates:
            candidates.sort(key=version_key, reverse=True)
            return str(candidates[0])

        direct = kits_bin / "x64" / "signtool.exe"
        if direct.is_file():
            return str(direct)

    die(
        "signtool.exe not found on PATH or under "
        r"C:\Program Files (x86)\Windows Kits\10\bin\*\x64\signtool.exe"
    )
    raise AssertionError("unreachable")


def find_iscc() -> str:
    for name in ("ISCC", "ISCC.exe", "iscc"):
        found = shutil.which(name)
        if found:
            return found

    candidates = [
        Path(os.environ.get("ProgramFiles(x86)", r"C:\Program Files (x86)"))
        / "Inno Setup 6"
        / "ISCC.exe",
        Path(os.environ.get("ProgramFiles", r"C:\Program Files"))
        / "Inno Setup 6"
        / "ISCC.exe",
    ]
    local_app_data = os.environ.get("LOCALAPPDATA")
    if local_app_data:
        candidates.append(Path(local_app_data) / "Programs" / "Inno Setup 6" / "ISCC.exe")

    for cand in candidates:
        if cand.is_file():
            return str(cand)

    die(
        "Inno Setup 6 compiler ISCC.exe not found on PATH or under "
        r"C:\Program Files (x86)\Inno Setup 6\ISCC.exe"
    )
    raise AssertionError("unreachable")


def sign_and_verify_file(
    signtool: str,
    target: Path,
    label: str,
    *,
    thumbprint: str | None,
    pfx_path: Path | None,
    pfx_password: str | None,
    timestamp_url: str,
) -> None:
    cmd = [signtool, "sign"]
    if thumbprint is not None:
        cmd.extend(["/sha1", thumbprint])
    else:
        assert pfx_path is not None
        cmd.extend(["/f", str(pfx_path)])
        if pfx_password:
            cmd.extend(["/p", pfx_password])
    cmd.extend(["/fd", "SHA256", "/tr", timestamp_url, "/td", "SHA256", str(target)])

    res = subprocess.run(cmd, capture_output=True, text=True, timeout=120)
    if res.returncode != 0:
        die(
            f"signtool sign failed for {label} (exit {res.returncode}): "
            f"stdout={res.stdout.strip()!r} stderr={res.stderr.strip()!r}"
        )

    verify = subprocess.run(
        [signtool, "verify", "/pa", "/v", str(target)],
        capture_output=True,
        text=True,
        timeout=60,
    )
    if verify.returncode != 0:
        die(
            f"signtool verify failed for {label} (exit {verify.returncode}): "
            f"stdout={verify.stdout.strip()!r} stderr={verify.stderr.strip()!r}"
        )
    print(f"Signed and verified Authenticode signature on {label}")


def sign_executables(
    stage_dir: Path,
    *,
    thumbprint: str | None,
    pfx_path: Path | None,
    pfx_password: str | None,
    timestamp_url: str,
) -> None:
    signtool = find_signtool()
    bin_dir = stage_dir / "bin"

    for staged_name, _, _ in PROGRAMS:
        sign_and_verify_file(
            signtool,
            bin_dir / staged_name,
            f"bin/{staged_name}",
            thumbprint=thumbprint,
            pfx_path=pfx_path,
            pfx_password=pfx_password,
            timestamp_url=timestamp_url,
        )


def _validate_daemon_json(raw_text: str) -> dict[str, object] | None:
    try:
        data = json.loads(raw_text)
    except json.JSONDecodeError:
        return None
    if not isinstance(data, dict):
        return None
    pid = data.get("pid")
    port = data.get("port")
    token = data.get("token")
    proto = data.get("protocol_version")
    if (
        isinstance(pid, int)
        and not isinstance(pid, bool)
        and pid > 0
        and isinstance(port, int)
        and not isinstance(port, bool)
        and 0 < port <= 65535
        and isinstance(token, str)
        and len(token) > 0
        and proto == 1
    ):
        return data
    return None


def _kill_pid_windows(pid: int) -> None:
    if pid <= 0:
        return
    try:
        subprocess.run(
            ["taskkill", "/PID", str(pid), "/F", "/T"],
            capture_output=True,
            text=True,
            timeout=15,
        )
    except Exception:
        pass


def _smoke_check_starter_library_api(stage_dir: Path, port: int, token: str) -> None:
    starter_library = _load_sibling_module("../starter_library.py")
    expected_items = starter_library.read_items(stage_dir / "share" / "zonda-ui" / "library")
    expected_ids = {item["id"] for item in expected_items}
    expected_thumbs = {
        item["thumbnail"]["sha256"]
        for item in expected_items
        if isinstance(item.get("thumbnail"), dict) and isinstance(item["thumbnail"].get("sha256"), str)
    }
    url = f"http://127.0.0.1:{port}/v1/library/index"
    req = urllib.request.Request(url, headers={"Authorization": f"Bearer {token}"})
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    try:
        with opener.open(req, timeout=15) as resp:
            if resp.status != 200:
                die(f"GET /v1/library/index returned HTTP {resp.status}")
            payload = json.loads(resp.read().decode("utf-8"))
    except (OSError, urllib.error.URLError, ValueError) as exc:
        die(f"GET /v1/library/index failed on live zondad.exe: {exc}")
    if not isinstance(payload, dict) or payload.get("configured") is not True:
        die(f"GET /v1/library/index did not report configured=true: {payload!r}")
    items = payload.get("items")
    if not isinstance(items, list):
        die("GET /v1/library/index response missing 'items' list")
    returned_ids = {
        item["id"] for item in items if isinstance(item, dict) and isinstance(item.get("id"), str)
    }
    missing_ids = sorted(expected_ids - returned_ids)
    if missing_ids:
        die(
            f"GET /v1/library/index missing {len(missing_ids)} starter item(s) "
            f"(first: {missing_ids[:5]})"
        )
    cached_thumbs = payload.get("cached_thumbs")
    if not isinstance(cached_thumbs, dict):
        die("GET /v1/library/index response missing 'cached_thumbs' object")
    missing_thumbs = sorted(expected_thumbs - set(cached_thumbs.keys()))
    if missing_thumbs:
        die(f"GET /v1/library/index missing {len(missing_thumbs)} starter thumbnail(s)")
    print(
        f"Verified standalone zondad.exe /v1/library/index "
        f"({len(expected_ids)} starter items, {len(expected_thumbs)} starter thumbs)"
    )


def _smoke_check_live_daemon(bin_dir: Path, minimal_env: dict[str, str]) -> None:
    zondad = bin_dir / "zondad.exe"
    zonda = bin_dir / "zonda.exe"

    tmp_root = Path(tempfile.mkdtemp(prefix="zonda-win-smoke-"))
    try:
        # 1. Standalone daemon test with relative directories (Issue #397 repro).
        standalone = tmp_root / "standalone"
        for sub in ("rt", "cfg", "projects"):
            (standalone / sub).mkdir(parents=True, exist_ok=True)
        daemon_json = standalone / "rt" / "daemon.json"

        proc = subprocess.Popen(
            [
                str(zondad),
                "--runtime-dir",
                "rt",
                "--config-dir",
                "cfg",
                "--projects-dir",
                "projects",
            ],
            cwd=str(standalone),
            env=minimal_env,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        standalone_pid: int | None = None
        try:
            deadline = time.monotonic() + 10.0
            discovery: dict[str, object] | None = None
            while time.monotonic() < deadline:
                rc = proc.poll()
                if rc is not None:
                    out, err = proc.communicate(timeout=5)
                    die(
                        f"standalone zondad.exe exited early (exit {rc}) before writing "
                        f"rt\\daemon.json: stdout={out!r} stderr={err!r}"
                    )
                if daemon_json.is_file():
                    try:
                        discovery = _validate_daemon_json(
                            daemon_json.read_text(encoding="utf-8")
                        )
                    except OSError:
                        discovery = None
                    if discovery is not None:
                        break
                time.sleep(0.1)

            if discovery is None:
                proc.terminate()
                try:
                    out, err = proc.communicate(timeout=5)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    out, err = proc.communicate(timeout=5)
                die(
                    "timed out waiting 10s for standalone zondad.exe to write valid "
                    f"rt\\daemon.json: stdout={out!r} stderr={err!r}"
                )

            standalone_pid = int(discovery["pid"])
            print(
                f"Verified standalone zondad.exe discovery "
                f"(pid={standalone_pid}, port={discovery['port']}, protocol_version=1)"
            )

            cli_res = subprocess.run(
                [
                    str(zonda),
                    "--runtime-dir",
                    "rt",
                    "--config-dir",
                    "cfg",
                    "--projects-dir",
                    "projects",
                    "project",
                    "ls",
                ],
                cwd=str(standalone),
                env=minimal_env,
                capture_output=True,
                text=True,
                timeout=30,
            )
            if cli_res.returncode != 0:
                die(
                    f"standalone zonda.exe project ls failed (exit {cli_res.returncode}): "
                    f"stdout={cli_res.stdout!r} stderr={cli_res.stderr!r}"
                )
            print("Verified standalone zondad.exe + zonda.exe project ls")

            _smoke_check_starter_library_api(
                bin_dir.parent, int(discovery["port"]), str(discovery["token"])
            )

            # Attempt graceful shutdown before hard cleanup in finally.
            subprocess.run(
                [str(zonda), "--runtime-dir", "rt", "daemon", "stop"],
                cwd=str(standalone),
                env=minimal_env,
                capture_output=True,
                text=True,
                timeout=15,
            )
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                pass
        finally:
            if proc.poll() is None:
                proc.terminate()
                try:
                    proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait(timeout=5)
            if standalone_pid is not None:
                _kill_pid_windows(standalone_pid)

        # 2. Auto-spawn test (Studio connect_or_spawn path: cwd != bin/, bin/ NOT in PATH).
        autospawn = tmp_root / "autospawn"
        auto_rt = autospawn / "rt"
        auto_cfg = autospawn / "cfg"
        auto_projects = autospawn / "projects"
        for d in (auto_rt, auto_cfg, auto_projects):
            d.mkdir(parents=True, exist_ok=True)
        auto_daemon_json = auto_rt / "daemon.json"
        auto_pid: int | None = None

        try:
            auto_res = subprocess.run(
                [
                    str(zonda),
                    "--runtime-dir",
                    str(auto_rt),
                    "--config-dir",
                    str(auto_cfg),
                    "--projects-dir",
                    str(auto_projects),
                    "project",
                    "ls",
                ],
                cwd=str(autospawn),
                env=minimal_env,
                capture_output=True,
                text=True,
                timeout=30,
            )
            if auto_res.returncode != 0:
                die(
                    f"auto-spawn zonda.exe project ls failed (exit {auto_res.returncode}): "
                    f"stdout={auto_res.stdout!r} stderr={auto_res.stderr!r}"
                )
            if not auto_daemon_json.is_file():
                die(
                    f"auto-spawn zonda.exe succeeded but {auto_daemon_json} was not created"
                )
            auto_disc = _validate_daemon_json(
                auto_daemon_json.read_text(encoding="utf-8")
            )
            if auto_disc is None:
                die(f"auto-spawn wrote invalid daemon.json at {auto_daemon_json}")
            auto_pid = int(auto_disc["pid"])
            print(
                f"Verified auto-spawned zondad.exe via zonda.exe project ls "
                f"(pid={auto_pid}, port={auto_disc['port']}, protocol_version=1)"
            )
        finally:
            if auto_daemon_json.is_file():
                try:
                    disc = _validate_daemon_json(
                        auto_daemon_json.read_text(encoding="utf-8")
                    )
                    if disc is not None:
                        auto_pid = int(disc["pid"])
                except OSError:
                    pass
                subprocess.run(
                    [str(zonda), "--runtime-dir", str(auto_rt), "daemon", "stop"],
                    cwd=str(autospawn),
                    env=minimal_env,
                    capture_output=True,
                    text=True,
                    timeout=15,
                )
            if auto_pid is not None:
                _kill_pid_windows(auto_pid)
    finally:
        # Briefly retry temp dir removal on Windows while terminated handles finish closing.
        for attempt in range(5):
            try:
                shutil.rmtree(tmp_root)
                break
            except OSError:
                if attempt == 4:
                    break
                time.sleep(0.2)


def smoke_check(stage_dir: Path, expected_version: str | None) -> None:
    bin_dir = stage_dir / "bin"
    # Minimal PATH containing only Windows system dirs so all bundled DLLs must resolve from bin/.
    minimal_env = _load_sibling_module("verify-delayload.py").build_system32_only_env()

    for staged_name, _, prefix in PROGRAMS:
        exe = bin_dir / staged_name
        res = subprocess.run(
            [str(exe), "--version"],
            env=minimal_env,
            capture_output=True,
            text=True,
            timeout=30,
        )
        if res.returncode != 0:
            die(
                f"{staged_name} --version failed (exit {res.returncode}): "
                f"stdout={res.stdout!r} stderr={res.stderr!r}"
            )
        banner = res.stdout.strip()
        print(f"Verified staged bin/{staged_name}: {banner}")
        if expected_version and banner != f"{prefix} {expected_version}":
            die(
                f"{staged_name} --version mismatch: expected "
                f"'{prefix} {expected_version}', got '{banner}'"
            )

        help_res = subprocess.run(
            [str(exe), "--help"],
            env=minimal_env,
            capture_output=True,
            text=True,
            timeout=30,
        )
        if help_res.returncode != 0:
            die(f"{staged_name} --help failed (exit {help_res.returncode})")

    _smoke_check_live_daemon(bin_dir, minimal_env)


def safe_extract_unsigned_archive(archive_path: Path, stage_dir: Path) -> dict[str, Path]:
    """Safely extract a verified unsigned Windows bundle zip into `stage_dir` and validate its contents."""
    if not archive_path.is_file():
        die(f"unsigned archive not found: {archive_path}")
    stage_dir.mkdir(parents=True, exist_ok=True)
    stage_resolved = stage_dir.resolve()
    with zipfile.ZipFile(archive_path, "r") as zf:
        for info in zf.infolist():
            unix_mode = info.external_attr >> 16
            file_type = stat.S_IFMT(unix_mode)
            if file_type != 0 and file_type not in (stat.S_IFREG, stat.S_IFDIR):
                die(
                    f"refusing non-regular zip member (mode={oct(unix_mode)}): "
                    f"{info.filename!r}"
                )
            norm = info.filename.replace("\\", "/")
            if norm.startswith("/") or re.match(r"^[A-Za-z]:", norm):
                die(f"refusing absolute path in archive: {info.filename!r}")
            parts = [p for p in norm.split("/") if p not in ("", ".")]
            if any(p == ".." for p in parts):
                die(f"refusing parent traversal in archive: {info.filename!r}")
            if not parts:
                continue
            target = (stage_dir / Path(*parts)).resolve()
            try:
                target.relative_to(stage_resolved)
            except ValueError:
                die(f"archive member escapes stage directory: {info.filename!r}")
            is_dir = info.is_dir() or norm.endswith("/") or file_type == stat.S_IFDIR
            if is_dir:
                if target.exists() and not target.is_dir():
                    die(f"directory member collides with file: {info.filename!r}")
                target.mkdir(parents=True, exist_ok=True)
            else:
                if target.exists() and target.is_dir():
                    die(f"file member collides with directory: {info.filename!r}")
                target.parent.mkdir(parents=True, exist_ok=True)
                with zf.open(info, "r") as src, target.open("wb") as out:
                    shutil.copyfileobj(src, out, length=1024 * 1024)

    bin_out = stage_dir / "bin"
    for staged_name, _, _ in PROGRAMS:
        if not (bin_out / staged_name).is_file():
            die(f"unsigned archive missing required executable bin/{staged_name}")
    dlls = find_dlls([bin_out])
    for name in sorted(dlls):
        lower = name.lower()
        if "x264" in lower or "x265" in lower:
            die(f"refusing unsigned archive containing GPL codec DLL {name} (ADR-0006)")
    validate_ca_bundle_file(bin_out / CA_BUNDLE_NAME, f"unsigned archive bin/{CA_BUNDLE_NAME}")
    if not (stage_dir / "share" / "doc" / "zonda-ui" / "LICENSE").is_file():
        die("unsigned archive missing share/doc/zonda-ui/LICENSE")
    starter_library = _load_sibling_module("../starter_library.py")
    try:
        starter_library.check(stage_dir / "share" / "zonda-ui" / "library")
    except starter_library.StarterLibraryError as exc:
        die(f"unsigned archive has no usable starter library: {exc}")
    return dlls


def _load_sibling_module(filename: str):
    path = Path(__file__).resolve().parent / filename
    if not path.is_file():
        die(f"missing packaging helper: {path}")
    name = "zonda_" + path.stem.replace("-", "_")
    spec = importlib.util.spec_from_file_location(name, path)
    if spec is None or spec.loader is None:
        die(f"failed to load packaging helper {path}")
    mod = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = mod
    spec.loader.exec_module(mod)
    return mod


def verify_stage_delayload(
    stage_dir: Path,
    dll_names: list[str],
    *,
    readobj: Path | None = None,
) -> None:
    """Verify all staged executables delay-load FFmpeg/libcurl via `llvm-readobj --coff-imports`."""
    verifier = _load_sibling_module("verify-delayload.py")
    bin_dir = stage_dir / "bin"
    # `dll_names` holds only the DLLs that must be delay-loaded; bin/ may stage others.
    bundled_dlls = tuple(
        sorted(p.name for p in bin_dir.iterdir() if p.is_file() and p.suffix.lower() == ".dll")
    )
    try:
        tool = readobj or verifier.find_llvm_readobj()
        for staged_name, _, _ in PROGRAMS:
            exe = bin_dir / staged_name
            imports = verifier.verify_binary(
                exe,
                readobj=tool,
                forbid_eager_dlls=tuple(dll_names),
                check_runtime_deps=True,
                bundled_dlls=bundled_dlls,
                allow_vcredist=True,
            )
            print(
                f"Verified /DELAYLOAD on bin/{staged_name}: "
                f"DelayImport=[{', '.join(imports.delay)}], "
                f"eager={len(imports.eager)}"
            )
    except verifier.DelayLoadError as exc:
        die(f"delay-load verification failed: {exc}")


def pack_zip(stage_dir: Path, archive_path: Path) -> None:
    archive_path.parent.mkdir(parents=True, exist_ok=True)
    files = sorted(p for p in stage_dir.rglob("*") if p.is_file())
    with zipfile.ZipFile(
        archive_path, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=9
    ) as zf:
        for f in files:
            rel = f.relative_to(stage_dir).as_posix()
            info = zipfile.ZipInfo(filename=rel, date_time=(2026, 1, 1, 0, 0, 0))
            info.compress_type = zipfile.ZIP_DEFLATED
            info.external_attr = 0o644 << 16
            if f.suffix.lower() in (".exe", ".dll"):
                info.external_attr = 0o755 << 16
            zf.writestr(info, f.read_bytes())


def resolve_app_version(repo_root: Path, explicit: str | None) -> str:
    if explicit:
        return explicit
    script = repo_root / "scripts" / "release-changeset.py"
    if not script.is_file():
        die("cannot determine version: pass --version or --expected-version")
    res = subprocess.run(
        [sys.executable, str(script), "version"],
        capture_output=True,
        text=True,
        timeout=30,
    )
    if res.returncode != 0 or not res.stdout.strip():
        die(
            f"failed to resolve version from {script} (exit {res.returncode}): "
            f"{res.stderr.strip()}"
        )
    return res.stdout.strip()


def build_installer(
    repo_root: Path,
    stage_dir: Path,
    installer_path: Path,
    icon_path: Path,
    app_version: str,
    vc_redist_path: Path | None,
) -> None:
    if installer_path.suffix.lower() != ".exe":
        die(f"--installer path must end with .exe: {installer_path}")
    iss_path = repo_root / "packaging" / "windows" / "zonda.iss"
    if not iss_path.is_file():
        die(f"Inno Setup script not found: {iss_path}")

    vc_redist_module = _load_sibling_module("vc_redist.py")
    try:
        vc_redist = vc_redist_module.find(vc_redist_path)
        vc_redist_module.verify_signature(vc_redist.path)
    except vc_redist_module.VcRedistError as exc:
        die(str(exc))

    iscc = find_iscc()
    installer_path.parent.mkdir(parents=True, exist_ok=True)
    if installer_path.exists():
        installer_path.unlink()

    cmd = [
        iscc,
        f"/DMyAppVersion={app_version}",
        f"/DStageDir={stage_dir.resolve()}",
        f"/DIconFile={icon_path.resolve()}",
        f"/DVcRedistFile={vc_redist.path}",
        f"/DVcRedistMinMajor={vc_redist.version[0]}",
        f"/DVcRedistMinMinor={vc_redist.version[1]}",
        f"/O{installer_path.parent.resolve()}",
        f"/F{installer_path.stem}",
        str(iss_path.resolve()),
    ]
    res = subprocess.run(cmd, capture_output=True, text=True, timeout=300)
    if res.returncode != 0:
        die(
            f"ISCC.exe failed (exit {res.returncode}): "
            f"stdout={res.stdout.strip()!r} stderr={res.stderr.strip()!r}"
        )
    if not installer_path.is_file() or installer_path.stat().st_size == 0:
        die(f"ISCC.exe succeeded but expected installer was not created: {installer_path}")


def main(argv: list[str]) -> int:
    repo_root = Path(__file__).resolve().parent.parent.parent
    default_ico = repo_root / "packaging" / "icons" / "zonda.ico"
    ap = argparse.ArgumentParser(
        description="Stage a self-contained Windows x64 Zonda release bundle."
    )
    ap.add_argument(
        "--bin-dir",
        type=Path,
        default=repo_root / "out",
        help="Directory containing zonda_ui.exe, zondad.exe, zonda_cli.exe (default: out)",
    )
    ap.add_argument(
        "--stage-dir",
        type=Path,
        default=repo_root / "out" / "bundle" / "windows" / "stage",
        help="Destination staging directory (recreated cleanly)",
    )
    ap.add_argument(
        "--dll-dir",
        type=Path,
        action="append",
        default=[],
        help="Directory containing FFmpeg and/or libcurl DLLs (repeatable)",
    )
    ap.add_argument(
        "--icon",
        type=Path,
        default=None,
        help="Windows .ico file to embed in zonda-ui.exe and the installer (default: packaging/icons/zonda.ico if present)",
    )
    ap.add_argument(
        "--ffmpeg-license",
        type=Path,
        default=None,
        help="Optional FFmpeg license text to bundle as LICENSE-FFMPEG.txt",
    )
    ap.add_argument(
        "--version",
        default=None,
        help="Application version for installer metadata (default: --expected-version or scripts/release-changeset.py version)",
    )
    ap.add_argument(
        "--expected-version",
        default=None,
        help="Fail unless staged binaries report this version via --version",
    )
    ap.add_argument(
        "--archive",
        type=Path,
        default=None,
        help="Also pack staged bundle into this .zip archive",
    )
    ap.add_argument(
        "--installer",
        type=Path,
        default=None,
        help="Also build an Inno Setup 6 Windows installer .exe at this path",
    )
    ap.add_argument(
        "--vc-redist",
        type=Path,
        default=None,
        help="Path to Microsoft-signed vc_redist.x64.exe to bundle in --installer (default: auto-discover from Visual Studio)",
    )
    ap.add_argument(
        "--sha256-out",
        type=Path,
        default=None,
        help="Optional file to write '<sha256>  <archive_name>'",
    )
    ap.add_argument(
        "--from-archive",
        type=Path,
        default=None,
        help="Extract an existing verified unsigned bundle .zip into --stage-dir (for isolated signing/installer jobs)",
    )
    ap.add_argument(
        "--verify-delayload",
        action="store_true",
        help="Inspect staged executables with llvm-readobj --coff-imports to assert FFmpeg/libcurl are delay-loaded",
    )
    ap.add_argument(
        "--readobj",
        type=Path,
        default=None,
        help="Optional explicit path to llvm-readobj executable for --verify-delayload",
    )
    ap.add_argument(
        "--no-smoke",
        action="store_true",
        help="Skip executing staged Windows binaries (for non-Windows dry runs)",
    )
    ap.add_argument(
        "--sign-thumbprint",
        default=None,
        help="40-hex SHA-1 thumbprint of Authenticode cert in CurrentUser\\My (uses /sha1)",
    )
    ap.add_argument(
        "--sign-pfx",
        type=Path,
        default=None,
        help="Path to a .pfx Authenticode certificate (password read from --sign-password-env)",
    )
    ap.add_argument(
        "--sign-password-env",
        default=DEFAULT_SIGN_PASSWORD_ENV,
        help=f"Environment variable holding the --sign-pfx password (default: {DEFAULT_SIGN_PASSWORD_ENV})",
    )
    ap.add_argument(
        "--timestamp-url",
        default=DEFAULT_TIMESTAMP_URL,
        help=f"RFC 3161 timestamp authority URL (default: {DEFAULT_TIMESTAMP_URL})",
    )
    args = ap.parse_args(argv)

    if args.sign_thumbprint is not None and args.sign_pfx is not None:
        die("--sign-thumbprint and --sign-pfx are mutually exclusive")

    sign_thumbprint: str | None = None
    sign_pfx: Path | None = None
    sign_pfx_password: str | None = None
    if args.sign_thumbprint is not None:
        if not SHA1_HEX_RE.fullmatch(args.sign_thumbprint):
            die(
                "--sign-thumbprint must be a valid 40-character hexadecimal SHA-1 thumbprint"
            )
        sign_thumbprint = args.sign_thumbprint.upper()
    elif args.sign_pfx is not None:
        if not args.sign_pfx.is_file():
            die(f"signing PFX file not found: {args.sign_pfx}")
        sign_pfx_password = os.environ.get(args.sign_password_env)
        if not sign_pfx_password:
            die(
                f"environment variable {args.sign_password_env!r} must be set and non-empty "
                "when using --sign-pfx"
            )
        sign_pfx = args.sign_pfx

    if (sign_thumbprint is not None or sign_pfx is not None) and not args.timestamp_url.startswith(
        ("http://", "https://")
    ):
        die("--timestamp-url must be an http:// or https:// URL")

    icon_path: Path | None = args.icon
    if icon_path is None and default_ico.is_file():
        icon_path = default_ico
    icon_images: list[IconImage] | None = None
    if icon_path is not None:
        icon_images = parse_ico(icon_path)
    elif args.installer is not None:
        die("cannot build installer without an .ico icon (pass --icon or generate packaging/icons/zonda.ico)")

    stage_dir: Path = args.stage_dir
    if stage_dir.exists():
        shutil.rmtree(stage_dir)
    bin_out = stage_dir / "bin"
    doc_out = stage_dir / "share" / "doc" / "zonda-ui"

    if args.from_archive is not None:
        # Isolated signing / installer packing path: unpack verified unsigned zip without reading repo build outputs.
        dlls = safe_extract_unsigned_archive(args.from_archive, stage_dir)
    else:
        bin_out.mkdir(parents=True, exist_ok=True)
        doc_out.mkdir(parents=True, exist_ok=True)

        # 1. Stage the three executables under their installed names.
        for staged_name, built_name, _ in PROGRAMS:
            src = args.bin_dir / built_name
            if not src.is_file():
                die(f"expected executable {src}")
            shutil.copy2(src, bin_out / staged_name)

        # 2. Stage FFmpeg + libcurl runtime DLLs beside the executables.
        search_dirs: list[Path] = list(args.dll_dir)
        for env_key in ("ZONDA_FFMPEG_BIN", "ZONDA_CURL_BIN"):
            v = os.environ.get(env_key)
            if v:
                search_dirs.append(Path(v))
        for p in os.environ.get("PATH", "").split(os.pathsep):
            if p:
                search_dirs.append(Path(p))

        dlls = find_dlls(search_dirs)
        for name, src in sorted(dlls.items()):
            lower = name.lower()
            if "x264" in lower or "x265" in lower:
                die(f"refusing to stage GPL codec DLL {name} (ADR-0006)")
            shutil.copy2(src, bin_out / name)

        # 2b. Stage Mozilla CA bundle beside libcurl-x64.dll for fresh Windows 11 TLS verification.
        #     Restrict discovery strictly to explicit trusted locations (never ambient PATH).
        env_ca_bundle = os.environ.get("ZONDA_CURL_CA_BUNDLE")
        if env_ca_bundle:
            ca_bundle_src = Path(env_ca_bundle)
            validate_ca_bundle_file(ca_bundle_src, "ZONDA_CURL_CA_BUNDLE")
        else:
            libcurl_dirs = [
                src.parent
                for name, src in sorted(dlls.items())
                if name.lower().startswith("libcurl")
            ]
            ca_search_dirs: list[Path] = [*libcurl_dirs, *args.dll_dir]
            env_curl_bin = os.environ.get("ZONDA_CURL_BIN")
            if env_curl_bin:
                ca_search_dirs.append(Path(env_curl_bin))
            ca_bundle_src = find_ca_bundle(ca_search_dirs)
        shutil.copy2(ca_bundle_src, bin_out / CA_BUNDLE_NAME)

        # 3. Stage Zonda MIT licence, third-party notices, and font/FFmpeg licences.
        root_license = repo_root / "LICENSE"
        if not root_license.is_file():
            die(f"root LICENSE file not found: {root_license}")
        shutil.copy2(root_license, doc_out / root_license.name)
        notices = repo_root / "THIRD-PARTY-NOTICES.md"
        if notices.is_file():
            shutil.copy2(notices, doc_out / notices.name)
        fonts_dir = repo_root / "apps" / "text" / "fonts"
        if fonts_dir.is_dir():
            for lic in sorted(fonts_dir.glob("LICENSE-*.txt")):
                shutil.copy2(lic, doc_out / lic.name)
        starter_library = _load_sibling_module("../starter_library.py")
        staged_library = stage_dir / "share" / "zonda-ui" / "library"
        try:
            starter_library.stage(staged_library)
        except starter_library.StarterLibraryError as exc:
            die(f"the starter library can't be staged: {exc}")
        shutil.copy2(staged_library / starter_library.CC0_TEXT, doc_out / starter_library.CC0_TEXT)
        if args.ffmpeg_license is not None:
            if not args.ffmpeg_license.is_file():
                die(f"FFmpeg license file not found: {args.ffmpeg_license}")
            lic_text = args.ffmpeg_license.read_text(encoding="utf-8", errors="ignore")
            if "GNU LESSER GENERAL PUBLIC LICENSE" not in lic_text.upper():
                die(
                    f"FFmpeg license file does not appear to be LGPL (ADR-0006): "
                    f"{args.ffmpeg_license}"
                )
            shutil.copy2(args.ffmpeg_license, doc_out / "LICENSE-FFMPEG.txt")

        # 4. Embed multi-resolution .ico resource into bin/zonda-ui.exe BEFORE Authenticode signing.
        if icon_images is not None:
            if os.name == "nt":
                embed_icon_windows(bin_out / "zonda-ui.exe", icon_images)
            else:
                print(
                    f"Validated icon {icon_path} ({len(icon_images)} resolutions; "
                    "skipping PE resource embedding on non-Windows host)",
                    file=sys.stderr,
                )

    # 4b. Optionally verify PE /DELAYLOAD import tables on all staged executables.
    if args.verify_delayload:
        verify_stage_delayload(stage_dir, sorted(dlls.keys()), readobj=args.readobj)

    # 5. Authenticode-sign and verify staged executables before smoke-check, zipping, and installer build.
    signing_enabled = sign_thumbprint is not None or sign_pfx is not None
    if signing_enabled:
        sign_executables(
            stage_dir,
            thumbprint=sign_thumbprint,
            pfx_path=sign_pfx,
            pfx_password=sign_pfx_password,
            timestamp_url=args.timestamp_url,
        )

    # 6. Smoke-check all three binaries and live daemon/auto-spawn with minimal PATH on Windows.
    if not args.no_smoke:
        if os.name == "nt":
            smoke_check(stage_dir, args.expected_version)
            if args.verify_delayload:
                verifier = _load_sibling_module("verify-delayload.py")
                try:
                    banner = verifier.smoke_system32_only(
                        bin_out / "zonda.exe",
                        expected_version=args.expected_version,
                        version_prefix="zonda",
                    )
                    print(
                        f"Verified System32-only PATH smoke (no sibling DLLs) on "
                        f"bin/zonda.exe: {banner}"
                    )
                except verifier.DelayLoadError as exc:
                    die(str(exc))
        else:
            print("warning: skipping Windows executable smoke-check on non-Windows host", file=sys.stderr)

    print(
        f"Staged Windows x64 bundle at {stage_dir} "
        f"({len(dlls)} DLLs: {', '.join(sorted(dlls))})"
    )

    # 7. Optionally pack zip archive and compute SHA-256.
    if args.archive is not None:
        pack_zip(stage_dir, args.archive)
        digest = sha256_file(args.archive)
        size = args.archive.stat().st_size
        print(f"Packed {args.archive} ({size} bytes, sha256={digest})")
        if args.sha256_out is not None:
            args.sha256_out.parent.mkdir(parents=True, exist_ok=True)
            args.sha256_out.write_text(
                f"{digest}  {args.archive.name}\n", encoding="utf-8"
            )

    # 8. Optionally build (and Authenticode-sign) the Inno Setup 6 .exe installer.
    if args.installer is not None:
        assert icon_path is not None
        app_version = resolve_app_version(repo_root, args.version or args.expected_version)
        build_installer(
            repo_root, stage_dir, args.installer, icon_path, app_version, args.vc_redist
        )
        if signing_enabled:
            signtool = find_signtool()
            sign_and_verify_file(
                signtool,
                args.installer,
                args.installer.name,
                thumbprint=sign_thumbprint,
                pfx_path=sign_pfx,
                pfx_password=sign_pfx_password,
                timestamp_url=args.timestamp_url,
            )
        inst_digest = sha256_file(args.installer)
        inst_size = args.installer.stat().st_size
        print(
            f"Built installer {args.installer} ({inst_size} bytes, sha256={inst_digest})"
        )

    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
