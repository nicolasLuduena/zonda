#!/usr/bin/env python3
"""Cross-platform wrapper for the pinned Blood 0.0.23 toolchain.

Everything downloaded or built by this wrapper lives under $ZONDA_BLOOD_CACHE
(default ~/.cache/zonda), shared across worktrees:
  - Blood 0.0.23 release archives (Linux x86_64/arm64, macOS arm64, Windows x86_64)
  - wgpu-native v29.0.1.1 static library (non-pure runs only)
  - Patched HarfBuzz 13.0.0 static library (non-pure runs only)
  - Per-workspace Blood build stores ($ZONDA_BLOOD_CACHE/stores/...)

When invoked from pkg/ (PURE=1), no desktop dev libraries, wgpu-native, or
HarfBuzz are required or fetched.
"""

from __future__ import annotations

import contextlib
import hashlib
import os
import platform
import re
import shlex
import shutil
import stat
import struct
import subprocess
import sys
import tarfile
import tempfile
import time
import urllib.error
import urllib.request
import zipfile
from pathlib import Path
from typing import Iterator

BLOOD_VERSION = "0.0.23"
MIN_CLANG_FULL = 19
MIN_CLANG_PURE = 16

BLOOD_RELEASE_BASE = f"https://github.com/anomalyco/blood/releases/download/v{BLOOD_VERSION}"
BLOOD_ARCHIVES = {
    ("linux", "x86_64"): {
        "filename": f"blood-{BLOOD_VERSION}-linux-x86_64.tar.gz",
        "sha256": "22bc7b4896607dfc0d69dab91db54416b94367b81646e77d12054f682866ec9a",
        "format": "tar.gz",
        "bin_rel": "blood",
    },
    ("linux", "arm64"): {
        "filename": f"blood-{BLOOD_VERSION}-linux-arm64.tar.gz",
        "sha256": "d91624e00ac7560d213b17b6e0e44bd147710971a15a4fbd6985bf6efb506d7e",
        "format": "tar.gz",
        "bin_rel": "blood",
    },
    ("macos", "arm64"): {
        "filename": f"blood-{BLOOD_VERSION}-macos-arm64.tar.gz",
        "sha256": "f211878a859e2c230a952092a10b07979783afc18d68ab321f4ea927c3e34355",
        "format": "tar.gz",
        "bin_rel": "blood",
    },
    ("windows", "x86_64"): {
        "filename": f"blood-{BLOOD_VERSION}-windows-x86_64.zip",
        "sha256": "5db3eb5c56217271f373b0000e5e6f8943a2eb22bf043af9d9da8aa95a2869dc",
        "format": "zip",
        "bin_rel": "bin/blood.exe",
    },
}

WGPU_TAG = "v29.0.1.1"
WGPU_RELEASE_BASE = f"https://github.com/gfx-rs/wgpu-native/releases/download/{WGPU_TAG}"
WGPU_ARCHIVES = {
    ("linux", "x86_64"): {
        "filename": "wgpu-linux-x86_64-release.zip",
        "zip_sha256": "95a4d90c071005a98d03eab348beaa6b07e16eb00d1dcdb9f8348f75eb97ec5a",
        "member": "lib/libwgpu_native.a",
        "lib_sha256": "011dc082d31c060202e519548fdc2163974b3d2042e64be95f5d143ce03dfbd4",
        "dest_rel": "vendor/blood/pkg/ui/linux/third_party/lib/libwgpu_native.a",
        "cache_name": f"wgpu-native-{WGPU_TAG}.a",
    },
    ("linux", "arm64"): {
        "filename": "wgpu-linux-aarch64-release.zip",
        "zip_sha256": "015fcdf1dbae82e614a783cc38017e5399ae0927a889fe9b69c9b664bc61b47a",
        "member": "lib/libwgpu_native.a",
        "lib_sha256": "15b28059923b0d65e560ac40b35cfec1b8dc94f35383adadb5ac1eb7f890b64c",
        "dest_rel": "vendor/blood/pkg/ui/linux/third_party/lib/libwgpu_native.a",
        "cache_name": f"wgpu-native-{WGPU_TAG}-linux-arm64.a",
    },
    ("macos", "arm64"): {
        "filename": "wgpu-macos-aarch64-release.zip",
        "zip_sha256": "a5797a37b1adf720bcd5dcffb291edbbd5b7b14be0a3874c28e6393a655a7a3e",
        "member": "lib/libwgpu_native.a",
        "lib_sha256": "7d8b688a6b55f0728c847e1c3b028d07ccb1009d8cea4833a6186a5775384248",
        "dest_rel": "apps/render/lib/macos/libwgpu_native.a",
        "cache_name": f"wgpu-native-{WGPU_TAG}-macos-arm64.a",
    },
    ("windows", "x86_64"): {
        "filename": "wgpu-windows-x86_64-msvc-release.zip",
        "zip_sha256": "7e67d7445c42aeb85e30f88930fd8d7d83ee769e3390aeb1ada75ebf3cf78132",
        "member": "lib/wgpu_native.lib",
        "lib_sha256": "c47ed51546823c02c6d33e24a58e62e0535442ca1897a17d2305b2e55df35729",
        "dest_rel": "apps/render/lib/windows/wgpu_native.lib",
        "cache_name": f"wgpu-native-{WGPU_TAG}-windows-x86_64.lib",
    },
}

HARFBUZZ_BUILD = "13.0.0-4"
HARFBUZZ_VERSION = HARFBUZZ_BUILD.split("-", 1)[0]
HARFBUZZ_TAR_URL = (
    f"https://github.com/harfbuzz/harfbuzz/releases/download/"
    f"{HARFBUZZ_VERSION}/harfbuzz-{HARFBUZZ_VERSION}.tar.xz"
)
HARFBUZZ_TAR_SHA256 = "1626ebc763d28f4bcca1531fef42e92ca995d45f8ad90ad2ae0b5d1a567fe67a"

DOTNET_EPOCH_TICKS = 621355968000000000
PROOF_RE = re.compile(r"^share/blood/std-store/k2-std/[0-9a-fA-F]+/proofs/")

NO_DEPS_ARGS = {"--version", "-V", "--help", "-h", "help", "guide"}


def die(msg: str) -> None:
    print(f"blood: {msg}", file=sys.stderr)
    sys.exit(1)


def detect_platform() -> tuple[str, str]:
    plat = sys.platform.lower()
    if plat.startswith("linux"):
        os_name = "linux"
    elif plat == "darwin":
        os_name = "macos"
    elif plat.startswith(("win", "cygwin", "msys")):
        os_name = "windows"
    else:
        die(f"unsupported OS: {sys.platform}")

    mach = platform.machine().lower()
    if mach in ("x86_64", "amd64"):
        arch = "x86_64"
    elif mach in ("aarch64", "arm64"):
        arch = "arm64"
    else:
        die(f"unsupported architecture: {platform.machine()} on {os_name}")

    if (os_name, arch) not in BLOOD_ARCHIVES:
        die(
            f"no prebuilt Blood {BLOOD_VERSION} toolchain for {os_name} {arch} "
            f"(supported: linux x86_64/arm64, macos arm64, windows x86_64)"
        )

    if os_name == "linux" and arch == "x86_64":
        try:
            cpuinfo = Path("/proc/cpuinfo").read_text(encoding="utf-8", errors="ignore")
            if not re.search(r"\bavx2\b", cpuinfo):
                die("Blood needs a CPU with AVX2 (x86-64-v3)")
        except OSError:
            pass

    return os_name, arch


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        while True:
            chunk = f.read(1024 * 1024)
            if not chunk:
                break
            h.update(chunk)
    return h.hexdigest()


def win_long_path(path: Path) -> str:
    s = str(path.resolve()) if not path.is_absolute() else str(path)
    if os.name == "nt" and len(s) >= 240 and not s.startswith("\\\\?\\"):
        if s.startswith("\\\\"):
            return "\\\\?\\UNC\\" + s[2:]
        return "\\\\?\\" + s
    return s


@contextlib.contextmanager
def file_lock(lock_path: Path) -> Iterator[None]:
    lock_path.parent.mkdir(parents=True, exist_ok=True)
    with lock_path.open("a+b") as fh:
        if os.name == "nt":
            import msvcrt

            fh.seek(0)
            if fh.tell() == 0:
                fh.write(b"\0")
                fh.flush()
            while True:
                try:
                    fh.seek(0)
                    msvcrt.locking(fh.fileno(), msvcrt.LK_NBLCK, 1)
                    break
                except OSError:
                    time.sleep(0.1)
            try:
                yield
            finally:
                try:
                    fh.seek(0)
                    msvcrt.locking(fh.fileno(), msvcrt.LK_UNLCK, 1)
                except OSError:
                    pass
        else:
            import fcntl

            fcntl.flock(fh.fileno(), fcntl.LOCK_EX)
            try:
                yield
            finally:
                fcntl.flock(fh.fileno(), fcntl.LOCK_UN)


def download_file(
    url: str,
    dest: Path,
    expected_sha256: str,
    *,
    timeout: int = 120,
    user_agent: str = "zonda-blood-bootstrap/1",
) -> None:
    curl = shutil.which("curl")
    last_err: str | None = None
    if curl:
        res = subprocess.run(
            [
                curl,
                "-fsSL",
                "--retry",
                "3",
                "--max-time",
                str(timeout),
                "-A",
                user_agent,
                "-o",
                str(dest),
                url,
            ],
            capture_output=True,
            text=True,
        )
        if res.returncode == 0 and dest.is_file():
            actual = sha256_file(dest)
            if actual != expected_sha256:
                die(
                    f"checksum mismatch for {url}: expected {expected_sha256}, got {actual}"
                )
            return
        last_err = res.stderr.strip() or f"curl exited with {res.returncode}"

    req = urllib.request.Request(url, headers={"User-Agent": user_agent})
    for attempt in range(3):
        try:
            with urllib.request.urlopen(req, timeout=timeout) as resp, dest.open("wb") as out:
                shutil.copyfileobj(resp, out, length=1024 * 1024)
            actual = sha256_file(dest)
            if actual != expected_sha256:
                die(
                    f"checksum mismatch for {url}: expected {expected_sha256}, got {actual}"
                )
            return
        except (urllib.error.URLError, OSError) as exc:
            last_err = str(exc)
            if attempt < 2:
                time.sleep(1.5 * (attempt + 1))

    die(f"failed to download {url}: {last_err}")


def validate_archive_member(name: str) -> str:
    norm = name.replace("\\", "/")
    if norm.startswith("/") or re.match(r"^[A-Za-z]:", norm):
        die(f"refusing archive member with absolute path: {name!r}")
    parts = [p for p in norm.split("/") if p not in ("", ".")]
    if any(p == ".." for p in parts):
        die(f"refusing archive member with parent traversal: {name!r}")
    return "/".join(parts)


def extract_tar_gz(archive: Path, dest: Path) -> None:
    # Validate entries fail-closed before extraction.
    with tarfile.open(archive, "r:gz") as tf:
        for member in tf.getmembers():
            validate_archive_member(member.name)
            if not (member.isfile() or member.isdir()):
                die(f"refusing non-regular tar entry: {member.name!r}")

    dest.mkdir(parents=True, exist_ok=True)
    # Prefer system tar on POSIX to preserve pax nanosecond mtimes in std-store/.
    tar_bin = shutil.which("tar")
    if tar_bin and os.name != "nt":
        res = subprocess.run(
            [tar_bin, "-xzf", str(archive), "-C", str(dest)],
            capture_output=True,
            text=True,
        )
        if res.returncode == 0:
            return
    with tarfile.open(archive, "r:gz") as tf:
        tf.extractall(dest)


def extract_blood_windows_zip(archive: Path, dest: Path) -> None:
    dest.mkdir(parents=True, exist_ok=True)
    with zipfile.ZipFile(archive, "r") as zf:
        meta_entry: zipfile.ZipInfo | None = None
        proof_targets: list[Path] = []
        entries: list[tuple[zipfile.ZipInfo, str]] = []

        for info in zf.infolist():
            rel = validate_archive_member(info.filename)
            if not rel:
                continue
            entries.append((info, rel))
            if not info.is_dir():
                if rel.lower() == ".blood-proof-mtimes":
                    meta_entry = info
                elif PROOF_RE.match(rel):
                    proof_targets.append(dest / Path(rel))

        meta_bytes = zf.read(meta_entry) if meta_entry is not None else None
        if meta_bytes is not None and len(meta_bytes) != 8 * len(proof_targets):
            die(
                f"invalid .blood-proof-mtimes size ({len(meta_bytes)} bytes for "
                f"{len(proof_targets)} proof files)"
            )

        for info, rel in entries:
            if meta_entry is not None and info.filename == meta_entry.filename:
                continue
            target = dest / Path(rel)
            if info.is_dir():
                os.makedirs(win_long_path(target), exist_ok=True)
            else:
                os.makedirs(win_long_path(target.parent), exist_ok=True)
                with zf.open(info, "r") as src, open(win_long_path(target), "wb") as out:
                    shutil.copyfileobj(src, out, length=1024 * 1024)

        if meta_bytes is not None:
            for idx, proof_path in enumerate(proof_targets):
                (ticks,) = struct.unpack_from("<q", meta_bytes, idx * 8)
                if ticks <= DOTNET_EPOCH_TICKS:
                    die(f"invalid proof timestamp ticks in .blood-proof-mtimes: {ticks}")
                ns = (ticks - DOTNET_EPOCH_TICKS) * 100
                os.utime(win_long_path(proof_path), ns=(ns, ns))


def ensure_blood_release(
    toolchain_dir: Path, os_name: str, arch: str
) -> Path:
    spec = BLOOD_ARCHIVES[(os_name, arch)]
    release_dir = toolchain_dir / "release"
    blood_bin = release_dir / Path(spec["bin_rel"])
    if blood_bin.is_file() and (os.name == "nt" or os.access(blood_bin, os.X_OK)):
        (toolchain_dir / "bin").mkdir(parents=True, exist_ok=True)
        (toolchain_dir / "home").mkdir(parents=True, exist_ok=True)
        return blood_bin

    lock_path = Path(f"{toolchain_dir}.lock")
    with file_lock(lock_path):
        if blood_bin.is_file() and (os.name == "nt" or os.access(blood_bin, os.X_OK)):
            (toolchain_dir / "bin").mkdir(parents=True, exist_ok=True)
            (toolchain_dir / "home").mkdir(parents=True, exist_ok=True)
            return blood_bin

        toolchain_dir.mkdir(parents=True, exist_ok=True)
        stage_root = Path(
            tempfile.mkdtemp(prefix=f".fetch-{os.getpid()}-", dir=str(toolchain_dir.parent))
        )
        try:
            archive_path = stage_root / spec["filename"]
            url = f"{BLOOD_RELEASE_BASE}/{spec['filename']}"
            print(
                f"blood: downloading Blood {BLOOD_VERSION} ({os_name}-{arch})",
                file=sys.stderr,
            )
            download_file(url, archive_path, spec["sha256"])

            staged_release = stage_root / "release"
            if spec["format"] == "tar.gz":
                extract_tar_gz(archive_path, staged_release)
            elif spec["format"] == "zip":
                extract_blood_windows_zip(archive_path, staged_release)
            else:
                die(f"unsupported archive format: {spec['format']}")

            staged_bin = staged_release / Path(spec["bin_rel"])
            if not staged_bin.is_file():
                die(f"expected binary {spec['bin_rel']} missing after extracting {spec['filename']}")
            if os.name != "nt":
                staged_bin.chmod(staged_bin.stat().st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)

            if release_dir.exists():
                shutil.rmtree(release_dir)
            shutil.move(str(staged_release), str(release_dir))
            (toolchain_dir / "bin").mkdir(parents=True, exist_ok=True)
            (toolchain_dir / "home").mkdir(parents=True, exist_ok=True)
        finally:
            shutil.rmtree(stage_root, ignore_errors=True)

    return blood_bin


_LIBLLVM_LINUX_RE = re.compile(r"^libLLVM(\.so(\.[0-9]+)*|-[0-9]+(\.[0-9]+)*\.so)$")
_LIBLLVM_MACOS_RE = re.compile(r"^libLLVM(-[0-9]+(\.[0-9]+)*)?\.dylib$")


def clang_version_info(
    clang_path: Path,
) -> tuple[bool, tuple[int, int, int] | None, int | None, str]:
    """Returns (is_apple_clang, (major, minor, patch) | None, major | None, raw_first_line)."""
    try:
        res = subprocess.run(
            [str(clang_path), "--version"],
            capture_output=True,
            text=True,
            timeout=15,
        )
    except (OSError, subprocess.SubprocessError):
        return False, None, None, ""
    if res.returncode != 0:
        return False, None, None, ""
    first_line = (res.stdout or res.stderr).splitlines()[0] if (res.stdout or res.stderr) else ""
    is_apple = "Apple clang" in first_line
    m_full = re.search(r"clang version (\d+)\.(\d+)\.(\d+)", first_line)
    if m_full:
        ver = (int(m_full.group(1)), int(m_full.group(2)), int(m_full.group(3)))
        return is_apple, ver, ver[0], first_line
    major: int | None = None
    m = re.search(r"clang version (\d+)\.", first_line)
    if m:
        major = int(m.group(1))
    try:
        dump = subprocess.run(
            [str(clang_path), "-dumpversion"],
            capture_output=True,
            text=True,
            timeout=15,
        )
        if dump.returncode == 0:
            out = dump.stdout.strip()
            m3 = re.match(r"(\d+)\.(\d+)\.(\d+)", out)
            if m3:
                ver = (int(m3.group(1)), int(m3.group(2)), int(m3.group(3)))
                return is_apple, ver, ver[0], first_line
            if major is None:
                m2 = re.match(r"(\d+)", out)
                if m2:
                    major = int(m2.group(1))
    except (OSError, subprocess.SubprocessError):
        pass
    return is_apple, None, major, first_line


def clang_info(clang_path: Path) -> tuple[bool, int | None, str]:
    """Returns (is_apple_clang, major_version, raw_first_line)."""
    is_apple, _ver, major, first_line = clang_version_info(clang_path)
    return is_apple, major, first_line


def is_llvm_23_1_miscompile(
    is_apple: bool, version: tuple[int, int, int] | None
) -> bool:
    """LLVM/Clang 23.1.0-23.1.6 has a loop-vectorization miscompile at -O2/-O3 (Blood #9336)."""
    if is_apple or version is None:
        return False
    major, minor, patch = version
    return major == 23 and minor == 1 and 0 <= patch <= 6


def find_libllvm(
    os_name: str,
    arch: str,
    preferred_major: int | None = None,
    search_dirs: list[Path] | None = None,
) -> Path | None:
    """Probe standard system locations for libLLVM so Blood can use in-process codegen."""
    if os_name == "windows":
        return None

    if search_dirs is None:
        env_dirs = os.environ.get("ZONDA_LIBLLVM_DIRS")
        if env_dirs is not None:
            dirs = [Path(d) for d in env_dirs.split(os.pathsep) if d]
        elif os_name == "linux":
            multiarch = "aarch64-linux-gnu" if arch == "arm64" else "x86_64-linux-gnu"
            dirs = [Path(f"/usr/lib/{multiarch}")]
            if preferred_major is not None:
                dirs.append(Path(f"/usr/lib/llvm-{preferred_major}/lib"))
            for v in (23, 22, 21, 20, 19, 18):
                if v != preferred_major:
                    dirs.append(Path(f"/usr/lib/llvm-{v}/lib"))
            dirs.extend([Path("/usr/lib"), Path("/usr/lib64")])
        elif os_name == "macos":
            dirs = [
                Path("/opt/homebrew/opt/llvm/lib"),
                Path("/usr/local/opt/llvm/lib"),
            ]
        else:
            return None
    else:
        dirs = list(search_dirs)

    if os_name == "macos":
        for d in dirs:
            if not d.is_dir():
                continue
            cand = d / "libLLVM.dylib"
            if cand.is_file() and os.access(cand, os.R_OK):
                return cand
            for p in sorted(d.glob("libLLVM-*.dylib")):
                if _LIBLLVM_MACOS_RE.match(p.name) and p.is_file() and os.access(p, os.R_OK):
                    return p
        return None

    def _valid_so(p: Path) -> bool:
        return bool(_LIBLLVM_LINUX_RE.match(p.name)) and p.is_file() and os.access(p, os.R_OK)

    def _match_version(ver: int) -> Path | None:
        for d in dirs:
            if not d.is_dir():
                continue
            for cand in (
                d / f"libLLVM-{ver}.so",
                d / f"libLLVM.so.{ver}",
                *sorted(d.glob(f"libLLVM.so.{ver}.*")),
            ):
                if _valid_so(cand):
                    return cand
        return None

    if preferred_major is not None:
        found = _match_version(preferred_major)
        if found is not None:
            return found

    for v in (23, 22, 21, 20, 19, 18):
        if v == preferred_major:
            continue
        found = _match_version(v)
        if found is not None:
            return found

    for d in dirs:
        if not d.is_dir():
            continue
        for cand in (
            d / "libLLVM.so",
            *sorted(d.glob("libLLVM-*.so")),
            *sorted(d.glob("libLLVM.so.[0-9]*")),
        ):
            if _valid_so(cand):
                return cand
    return None


def clang_supports_embed(clang_path: Path) -> bool:
    try:
        res = subprocess.run(
            [str(clang_path), "-std=c23", "-x", "c", "-fsyntax-only", "-"],
            input="#if __has_embed(\"/dev/null\")\n#endif\nint zonda_embed_probe(void) { return 0; }\n",
            capture_output=True,
            text=True,
            timeout=15,
        )
        return res.returncode == 0
    except (OSError, subprocess.SubprocessError):
        return False


def real_exe(path: Path) -> Path | None:
    if not path.is_file():
        return None
    if os.name != "nt" and not os.access(path, os.X_OK):
        return None
    try:
        return path.resolve()
    except OSError:
        return path


def real_from_path(name: str) -> Path | None:
    """Resolve `name` on PATH, unwrapping mise shims so changing HOME doesn't break it."""
    found = shutil.which(name)
    if not found:
        return None
    if os.name != "nt" and "/mise/shims/" in found:
        mise = shutil.which("mise")
        if not mise:
            return None
        try:
            res = subprocess.run(
                [mise, "which", name],
                capture_output=True,
                text=True,
                timeout=10,
            )
            if res.returncode != 0 or not res.stdout.strip():
                return None
            found = res.stdout.strip()
        except (OSError, subprocess.SubprocessError):
            return None
    return real_exe(Path(found))


def _same_dir(path_str: str, target: Path) -> bool:
    try:
        return Path(path_str).resolve() == target
    except OSError:
        return False


def _which_excluding(name: str, exclude_dir: Path | None) -> str | None:
    if exclude_dir is None:
        return shutil.which(name)
    ex = exclude_dir.resolve()
    entries = [
        p
        for p in os.environ.get("PATH", "").split(os.pathsep)
        if p and not _same_dir(p, ex)
    ]
    return shutil.which(name, path=os.pathsep.join(entries))


def find_clang_and_linker(
    os_name: str, pure: bool, exclude_dir: Path | None = None
) -> tuple[Path, Path | None, dict[str, str]]:
    """Locate clang and platform linker; returns (clang_path, linker_path, extra_env)."""
    extra_env: dict[str, str] = {}
    env_cc = os.environ.get("BLOOD_CC")
    min_ver = MIN_CLANG_PURE if pure else MIN_CLANG_FULL
    excluded = exclude_dir.resolve() if exclude_dir is not None else None

    if os_name == "windows":
        candidates: list[Path] = []
        if env_cc:
            candidates.append(Path(env_cc))
        which_clang = shutil.which("clang")
        if which_clang:
            candidates.append(Path(which_clang))
        std_dirs = [
            Path(r"C:\Program Files\LLVM\bin"),
            Path(r"C:\Program Files (x86)\LLVM\bin"),
            Path.home() / "scoop" / "apps" / "llvm" / "current" / "bin",
        ]
        for year in ("2026", "2022"):
            for edition in ("Enterprise", "Professional", "Community", "BuildTools"):
                std_dirs.append(
                    Path(
                        rf"C:\Program Files\Microsoft Visual Studio\{year}\{edition}\VC\Tools\Llvm\x64\bin"
                    )
                )
        for d in std_dirs:
            candidates.append(d / "clang.exe")

        clang_path: Path | None = None
        seen: set[str] = set()
        old_ver: str | None = None
        for cand in candidates:
            resolved = real_exe(cand)
            if not resolved:
                continue
            key = str(resolved).lower()
            if key in seen:
                continue
            seen.add(key)
            _, major, line = clang_info(resolved)
            if major is not None and major >= min_ver:
                clang_path = resolved
                break
            if major is not None and old_ver is None:
                old_ver = f"{major} ({line})"

        if clang_path is None:
            hint = f" (found clang {old_ver})" if old_ver else ""
            die(
                f"missing clang>={min_ver}{hint}. Install LLVM (clang.exe + lld-link.exe), "
                f"e.g. `winget install LLVM.LLVM`, or set BLOOD_CC."
            )

        lld_candidates = [clang_path.parent / "lld-link.exe"]
        which_lld = shutil.which("lld-link")
        if which_lld:
            lld_candidates.append(Path(which_lld))
        for d in std_dirs:
            lld_candidates.append(d / "lld-link.exe")

        lld_path: Path | None = None
        for cand in lld_candidates:
            resolved = real_exe(cand)
            if resolved:
                lld_path = resolved
                break
        if lld_path is None:
            die(
                "missing lld-link.exe. Install LLVM (clang.exe + lld-link.exe), "
                "e.g. `winget install LLVM.LLVM`."
            )
        return clang_path, lld_path, extra_env

    if os_name == "macos":
        candidates = []
        if env_cc:
            candidates.append(Path(env_cc))
        if pure:
            # Blood on macOS works out of the box with Xcode Command Line Tools clang.
            candidates.append(Path("/usr/bin/clang"))
            which_clang = _which_excluding("clang", excluded)
            if which_clang:
                candidates.append(Path(which_clang))
            candidates.extend(
                [
                    Path("/opt/homebrew/opt/llvm/bin/clang"),
                    Path("/usr/local/opt/llvm/bin/clang"),
                ]
            )
        else:
            # Non-pure builds use C23 #embed; prefer Homebrew LLVM or Apple Clang with #embed.
            candidates.extend(
                [
                    Path("/opt/homebrew/opt/llvm/bin/clang"),
                    Path("/usr/local/opt/llvm/bin/clang"),
                ]
            )
            which_clang = _which_excluding("clang", excluded)
            if which_clang:
                candidates.append(Path(which_clang))
            candidates.append(Path("/usr/bin/clang"))

        clang_path = None
        seen = set()
        for cand in candidates:
            resolved = real_exe(cand)
            if not resolved:
                continue
            if excluded is not None and is_under(resolved, excluded):
                continue
            key = str(resolved)
            if key in seen:
                continue
            seen.add(key)
            is_apple, major, _ = clang_info(resolved)
            if major is None:
                continue
            if pure:
                if (is_apple and major >= 15) or (not is_apple and major >= MIN_CLANG_PURE):
                    clang_path = resolved
                    break
            else:
                if (not is_apple and major >= MIN_CLANG_FULL) or clang_supports_embed(resolved):
                    clang_path = resolved
                    break

        if clang_path is None:
            if pure:
                die("missing clang. Install Xcode Command Line Tools (`xcode-select --install`).")
            die(
                f"missing clang>={MIN_CLANG_FULL} with C23 #embed support. "
                f"Install Homebrew LLVM (`brew install llvm`) or Xcode 16.3+."
            )

        # Homebrew LLVM clang needs SDKROOT so it locates macOS system headers/frameworks.
        if str(clang_path) != "/usr/bin/clang" and not os.environ.get("SDKROOT"):
            xcrun = shutil.which("xcrun")
            if xcrun:
                sdk = subprocess.run(
                    [xcrun, "--show-sdk-path"], capture_output=True, text=True
                )
                if sdk.returncode == 0 and sdk.stdout.strip():
                    extra_env["SDKROOT"] = sdk.stdout.strip()
        return clang_path, None, extra_env

    # Linux (x86_64 or arm64)
    candidates = []
    if env_cc:
        candidates.append(Path(env_cc))
    for name in ("clang", "clang-23", "clang-22", "clang-21", "clang-20", "clang-19"):
        candidates.append(Path(f"/usr/bin/{name}"))
        w = real_from_path(name)
        if w:
            candidates.append(w)

    clang_path = None
    seen = set()
    old_ver = None
    for cand in candidates:
        resolved = real_exe(cand)
        if not resolved:
            continue
        key = str(resolved)
        if key in seen:
            continue
        seen.add(key)
        _, major, line = clang_info(resolved)
        if major is not None and major >= MIN_CLANG_FULL:
            clang_path = resolved
            break
        if major is not None and old_ver is None:
            old_ver = f"{major} ({line})"
    if clang_path is None:
        hint = f" (found {old_ver})" if old_ver else ""
        die(f"missing clang>={MIN_CLANG_FULL}{hint}")

    lld_path = None
    for name in ("ld.lld", "ld.lld-23", "ld.lld-22", "ld.lld-21", "ld.lld-20", "ld.lld-19"):
        for cand in (real_exe(Path(f"/usr/bin/{name}")), real_from_path(name)):
            if cand:
                lld_path = cand
                break
        if lld_path:
            break
    if lld_path is None:
        rustc = shutil.which("rustc")
        if rustc:
            try:
                res = subprocess.run(
                    [rustc, "--print", "sysroot"],
                    capture_output=True,
                    text=True,
                    timeout=10,
                )
                if res.returncode == 0 and res.stdout.strip():
                    sysroot = Path(res.stdout.strip())
                    rust_arch = (
                        "aarch64"
                        if platform.machine().lower() in ("aarch64", "arm64")
                        else "x86_64"
                    )
                    cand = (
                        sysroot
                        / "lib"
                        / "rustlib"
                        / f"{rust_arch}-unknown-linux-gnu"
                        / "bin"
                        / "rust-lld"
                    )
                    lld_path = real_exe(cand)
            except (OSError, subprocess.SubprocessError):
                pass
    if lld_path is None:
        die("missing lld (ld.lld or rust-lld)")
    return clang_path, lld_path, extra_env


def file_stamp(path: Path) -> str:
    st = path.stat()
    mtime_ns = st.st_mtime_ns
    secs, nanos = divmod(mtime_ns, 1_000_000_000)
    return f"{st.st_size} {secs}.{nanos:09d} {st.st_ino}"


def ensure_wgpu(repo_root: Path, cache_dir: Path, os_name: str, arch: str) -> None:
    spec = WGPU_ARCHIVES[(os_name, arch)]
    dest = repo_root / Path(spec["dest_rel"])
    stamp = dest.parent / ".wgpu.stamp"
    lib_sha = spec["lib_sha256"]

    if dest.is_file() and stamp.is_file():
        want = f"{lib_sha} {file_stamp(dest)}"
        if stamp.read_text(encoding="utf-8", errors="ignore").strip() == want:
            return

    dest.parent.mkdir(parents=True, exist_ok=True)
    cache_dir.mkdir(parents=True, exist_ok=True)

    if dest.is_file() and sha256_file(dest) == lib_sha:
        _write_text_atomic(stamp, f"{lib_sha} {file_stamp(dest)}\n")
        return

    cached = cache_dir / spec["cache_name"]
    lock_path = Path(f"{cached}.lock")

    with file_lock(lock_path):
        if not (cached.is_file() and sha256_file(cached) == lib_sha):
            stage = Path(tempfile.mkdtemp(prefix=".wgpu-", dir=str(cache_dir)))
            try:
                zip_path = stage / spec["filename"]
                url = f"{WGPU_RELEASE_BASE}/{spec['filename']}"
                print(
                    f"blood: downloading wgpu-native {WGPU_TAG} ({os_name}-{arch})",
                    file=sys.stderr,
                )
                download_file(url, zip_path, spec["zip_sha256"])
                extracted = stage / dest.name
                with zipfile.ZipFile(zip_path, "r") as zf:
                    with zf.open(spec["member"], "r") as src, extracted.open("wb") as out:
                        shutil.copyfileobj(src, out, length=1024 * 1024)
                actual = sha256_file(extracted)
                if actual != lib_sha:
                    die(
                        f"wgpu-native library checksum mismatch for {spec['member']}: "
                        f"expected {lib_sha}, got {actual}"
                    )
                tmp_cache = cache_dir / f"{cached.name}.{os.getpid()}.tmp"
                shutil.copy2(extracted, tmp_cache)
                os.replace(tmp_cache, cached)
            finally:
                shutil.rmtree(stage, ignore_errors=True)

        tmp_dest = dest.parent / f".{dest.name}.{os.getpid()}.tmp"
        shutil.copy2(cached, tmp_dest)
        os.replace(tmp_dest, dest)

    _write_text_atomic(stamp, f"{lib_sha} {file_stamp(dest)}\n")


def ensure_harfbuzz(
    repo_root: Path,
    cache_dir: Path,
    clang_path: Path,
    os_name: str,
    arch: str,
    extra_env: dict[str, str],
) -> None:
    patch_file = repo_root / "tools" / "fetch-harfbuzz.patch"
    patch_sha = sha256_file(patch_file)
    key = f"{HARFBUZZ_BUILD}-{patch_sha[:12]}"

    out_dir = repo_root / "apps" / "text" / "lib"
    is_win = os_name == "windows"
    lib_name = "zonda_harfbuzz.lib" if is_win else "libzonda_harfbuzz.a"
    dest = out_dir / lib_name
    stamp = out_dir / ".harfbuzz.stamp"

    if dest.is_file() and stamp.is_file():
        want = f"{key} {file_stamp(dest)}"
        if stamp.read_text(encoding="utf-8", errors="ignore").strip() == want:
            return

    out_dir.mkdir(parents=True, exist_ok=True)
    cache_dir.mkdir(parents=True, exist_ok=True)

    if os_name == "linux" and arch == "x86_64":
        cache_name = f"harfbuzz-{key}.a"
    else:
        ext = "lib" if is_win else "a"
        cache_name = f"harfbuzz-{key}-{os_name}-{arch}.{ext}"
    cached = cache_dir / cache_name
    cached_sha = Path(f"{cached}.sha256")
    lock_path = Path(f"{cached}.lock")

    with file_lock(lock_path):
        cache_ok = (
            cached.is_file()
            and cached_sha.is_file()
            and cached_sha.read_text(encoding="utf-8", errors="ignore").strip()
            == sha256_file(cached)
        )
        if not cache_ok:
            stage = Path(tempfile.mkdtemp(prefix=".hb-", dir=str(cache_dir)))
            try:
                tar_path = stage / f"harfbuzz-{HARFBUZZ_VERSION}.tar.xz"
                print(
                    f"blood: building HarfBuzz {HARFBUZZ_VERSION} ({os_name}-{arch}, once)",
                    file=sys.stderr,
                )
                download_file(HARFBUZZ_TAR_URL, tar_path, HARFBUZZ_TAR_SHA256)
                hb_dir = stage / "hb"
                hb_dir.mkdir()
                with tarfile.open(tar_path, "r:xz") as tf:
                    members = tf.getmembers()
                    for m in members:
                        parts = Path(validate_archive_member(m.name)).parts
                        if len(parts) <= 1:
                            continue
                        rel = Path(*parts[1:])
                        target = hb_dir / rel
                        if m.isdir():
                            target.mkdir(parents=True, exist_ok=True)
                        elif m.isfile():
                            target.parent.mkdir(parents=True, exist_ok=True)
                            src_f = tf.extractfile(m)
                            if src_f is not None:
                                with src_f, target.open("wb") as out_f:
                                    shutil.copyfileobj(src_f, out_f)

                _apply_patch(hb_dir, patch_file)

                # Rename all public hb_* symbols to zonda_hb_* to avoid colliding with system HarfBuzz.
                hb_syms: set[str] = set()
                sym_re = re.compile(r"\b(hb_[a-z0-9_]+) \(")
                for hdr in sorted((hb_dir / "src").glob("hb*.h")):
                    text = hdr.read_text(encoding="utf-8", errors="ignore")
                    hb_syms.update(sym_re.findall(text))
                names_h = stage / "names.h"
                names_h.write_text(
                    "".join(f"#define {s} zonda_{s}\n" for s in sorted(hb_syms)),
                    encoding="utf-8",
                )

                obj_ext = ".obj" if is_win else ".o"
                obj_path = stage / f"harfbuzz{obj_ext}"
                flags = [
                    "-std=c++17",
                    "-O2",
                    "-ffp-contract=off",
                    "-fno-exceptions",
                    "-fno-rtti",
                    "-fno-threadsafe-statics",
                    "-DHB_NO_GETENV",
                    "-DHB_NO_OPEN",
                    "-w",
                    "-DHB_BUFFER_MAX_LEN_FACTOR=4",
                ]
                if is_win:
                    flags.append("-D_ALLOW_COMPILER_AND_STL_VERSION_MISMATCH")
                else:
                    flags.extend(["-fPIC", "-fvisibility=hidden", "-DHAVE_PTHREAD=1"])

                build_env = os.environ.copy()
                build_env.update(extra_env)

                cc_cmd = [
                    str(clang_path),
                    *flags,
                    f"-ffile-prefix-map={hb_dir}=harfbuzz-{HARFBUZZ_VERSION}",
                    "-include",
                    str(names_h),
                    f"-I{hb_dir / 'src'}",
                    "-c",
                    str(hb_dir / "src" / "harfbuzz.cc"),
                    "-o",
                    str(obj_path),
                ]
                res = subprocess.run(cc_cmd, env=build_env)
                if res.returncode != 0:
                    die(f"failed to compile HarfBuzz {HARFBUZZ_VERSION}")

                built_lib = stage / lib_name
                if is_win:
                    archiver = (
                        real_exe(clang_path.parent / "llvm-lib.exe")
                        or real_exe(Path(shutil.which("llvm-lib") or ""))
                        or real_exe(Path(shutil.which("lib") or ""))
                    )
                    if archiver:
                        ar_cmd = [str(archiver), f"/out:{built_lib}", str(obj_path)]
                    else:
                        llvm_ar = real_exe(clang_path.parent / "llvm-ar.exe") or real_exe(
                            Path(shutil.which("llvm-ar") or "")
                        )
                        if not llvm_ar:
                            die("missing llvm-lib.exe, lib.exe, or llvm-ar.exe to archive HarfBuzz")
                        ar_cmd = [str(llvm_ar), "rcs", str(built_lib), str(obj_path)]
                else:
                    ar_bin = shutil.which("ar") or "/usr/bin/ar"
                    ar_flags = "rcs" if os_name == "macos" else "rcsD"
                    ar_cmd = [ar_bin, ar_flags, str(built_lib), str(obj_path)]

                res = subprocess.run(ar_cmd, env=build_env)
                if res.returncode != 0:
                    die(f"failed to archive HarfBuzz {HARFBUZZ_VERSION}")

                tmp_cache = cache_dir / f"{cached.name}.{os.getpid()}.tmp"
                shutil.copy2(built_lib, tmp_cache)
                os.replace(tmp_cache, cached)
                _write_text_atomic(cached_sha, f"{sha256_file(cached)}\n")
            finally:
                shutil.rmtree(stage, ignore_errors=True)

        tmp_dest = dest.parent / f".{dest.name}.{os.getpid()}.tmp"
        shutil.copy2(cached, tmp_dest)
        os.replace(tmp_dest, dest)

    _write_text_atomic(stamp, f"{key} {file_stamp(dest)}\n")


HUNK_HEADER_RE = re.compile(rb"^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@")


def _strip_patch_path(raw: bytes) -> str:
    path_bytes = raw.split(b"\t", 1)[0].strip()
    path_str = path_bytes.decode("utf-8", errors="strict")
    if path_str == "/dev/null":
        return path_str
    parts = path_str.replace("\\", "/").split("/", 1)
    if len(parts) != 2 or not parts[1]:
        die(f"invalid -p1 path in patch: {path_str!r}")
    return validate_archive_member(parts[1])


def _apply_patch(target_dir: Path, patch_file: Path) -> None:
    """Apply a unified diff (-p1, fuzz=0) in pure Python without external `patch`/`git`."""
    raw_lines = [line.rstrip(b"\r\n") for line in patch_file.read_bytes().splitlines(keepends=True)]
    n = len(raw_lines)
    i = 0
    files_patched = 0
    root_resolved = target_dir.resolve()

    while i < n:
        line = raw_lines[i]
        if not line.startswith(b"--- "):
            i += 1
            continue
        if i + 1 >= n or not raw_lines[i + 1].startswith(b"+++ "):
            die(f"malformed patch header at line {i + 1} in {patch_file.name}")

        old_rel = _strip_patch_path(raw_lines[i][4:])
        new_rel = _strip_patch_path(raw_lines[i + 1][4:])
        i += 2

        if old_rel == "/dev/null" or new_rel == "/dev/null" or old_rel != new_rel:
            die(f"unsupported file creation/deletion/rename in {patch_file.name}: {old_rel} -> {new_rel}")

        target = (target_dir / Path(new_rel)).resolve()
        if not is_under(target, root_resolved) or not target.is_file():
            die(f"patch target missing or outside root: {new_rel}")

        hunks: list[tuple[int, int, int, int, list[bytes], list[bytes], bool]] = []
        while i < n and raw_lines[i].startswith(b"@@ "):
            m = HUNK_HEADER_RE.match(raw_lines[i])
            if not m:
                die(f"malformed hunk header at line {i + 1} in {patch_file.name}: {raw_lines[i]!r}")
            old_start = int(m.group(1))
            old_count = int(m.group(2)) if m.group(2) is not None else 1
            new_start = int(m.group(3))
            new_count = int(m.group(4)) if m.group(4) is not None else 1
            i += 1

            old_lines: list[bytes] = []
            new_lines: list[bytes] = []
            last_tag: bytes | None = None
            new_no_nl = False

            while len(old_lines) < old_count or len(new_lines) < new_count:
                if i >= n:
                    die(f"unexpected EOF inside hunk for {new_rel} in {patch_file.name}")
                hl = raw_lines[i]
                if hl.startswith(b" "):
                    content = hl[1:]
                    old_lines.append(content)
                    new_lines.append(content)
                    last_tag = b" "
                    new_no_nl = False
                elif hl == b"":
                    old_lines.append(b"")
                    new_lines.append(b"")
                    last_tag = b" "
                    new_no_nl = False
                elif hl.startswith(b"-"):
                    old_lines.append(hl[1:])
                    last_tag = b"-"
                elif hl.startswith(b"+"):
                    new_lines.append(hl[1:])
                    last_tag = b"+"
                    new_no_nl = False
                elif hl.startswith(b"\\"):
                    if last_tag in (b"+", b" "):
                        new_no_nl = True
                else:
                    die(f"unexpected hunk line at line {i + 1} for {new_rel}: {hl!r}")
                i += 1

            while i < n and raw_lines[i].startswith(b"\\"):
                if last_tag in (b"+", b" "):
                    new_no_nl = True
                i += 1

            if len(old_lines) != old_count or len(new_lines) != new_count:
                die(
                    f"hunk line count mismatch for {new_rel} in {patch_file.name}: "
                    f"expected -{old_count}/+{new_count}, got -{len(old_lines)}/+{len(new_lines)}"
                )
            hunks.append((old_start, old_count, new_start, new_count, old_lines, new_lines, new_no_nl))

        if not hunks:
            die(f"patch entry for {new_rel} has no hunks in {patch_file.name}")

        orig_bytes = target.read_bytes()
        eol = b"\r\n" if b"\r\n" in orig_bytes else b"\n"
        had_trailing_nl = orig_bytes.endswith(b"\n")
        file_lines = [l.rstrip(b"\r\n") for l in orig_bytes.splitlines(keepends=True)]

        delta = 0
        for h_idx, (old_start, old_count, _new_start, _new_count, old_lines, new_lines, new_no_nl) in enumerate(hunks, 1):
            if old_count == 0:
                start_idx = old_start + delta
            else:
                start_idx = (old_start - 1) + delta if old_start > 0 else 0
            if start_idx < 0 or start_idx + old_count > len(file_lines):
                die(f"hunk #{h_idx} out of bounds for {new_rel} (line {old_start}, len {len(file_lines)})")
            actual_slice = file_lines[start_idx : start_idx + old_count]
            if actual_slice != old_lines:
                die(f"hunk #{h_idx} context mismatch (fuzz=0) for {new_rel} at line {old_start}")
            prev_len = len(file_lines)
            file_lines[start_idx : start_idx + old_count] = new_lines
            delta += len(new_lines) - old_count
            if start_idx + len(new_lines) == len(file_lines):
                if new_lines:
                    had_trailing_nl = not new_no_nl
                elif file_lines and old_count > 0 and start_idx + old_count == prev_len:
                    had_trailing_nl = True

        out_bytes = eol.join(file_lines) + (eol if (had_trailing_nl and file_lines) else b"")
        target.write_bytes(out_bytes)
        files_patched += 1

    if files_patched == 0:
        die(f"no file diffs found in {patch_file.name}")


def _write_text_atomic(path: Path, text: str) -> None:
    tmp = path.parent / f".{path.name}.{os.getpid()}.tmp"
    tmp.write_text(text, encoding="utf-8")
    os.replace(tmp, path)


def _atomic_symlink(target: Path, link: Path) -> None:
    tmp = link.parent / f".{link.name}.{os.getpid()}.tmp"
    if tmp.is_symlink() or tmp.exists():
        tmp.unlink()
    os.symlink(str(target), str(tmp))
    os.replace(tmp, link)


def _render_macos_clang_wrapper(
    real_clang: Path, ffmpeg_inc: Path, ffmpeg_lib: Path
) -> str:
    cc = shlex.quote(str(real_clang))
    inc_flag = shlex.quote(f"-I{ffmpeg_inc}")
    lib_flag = shlex.quote(f"-L{ffmpeg_lib}")
    return (
        "#!/bin/sh\n"
        "# Generated by tools/blood.py so Blood builds find LGPL FFmpeg headers/libs\n"
        "# even when Blood strips CPATH and LIBRARY_PATH from the compiler environment.\n"
        "compile_only=0\n"
        'for arg in "$@"; do\n'
        '  case "$arg" in\n'
        "    -c|-E|-fsyntax-only|-S|-M|-MM)\n"
        "      compile_only=1\n"
        "      break\n"
        "      ;;\n"
        "    --)\n"
        "      break\n"
        "      ;;\n"
        "  esac\n"
        "done\n"
        'if [ "$compile_only" -eq 1 ]; then\n'
        f'  exec {cc} {inc_flag} "$@"\n'
        "else\n"
        f'  exec {cc} {inc_flag} {lib_flag} -Wno-unused-command-line-argument "$@"\n'
        "fi\n"
    )


def configure_macos_clang(
    bin_dir: Path,
    clang_path: Path,
    ffmpeg_dir: str | None = None,
) -> Path:
    """Configure $T/bin/clang on macOS as an FFmpeg-injecting wrapper or plain symlink."""
    bin_dir.mkdir(parents=True, exist_ok=True)
    target = bin_dir / "clang"
    resolved_clang = clang_path.resolve()
    if not target.is_symlink() and target.exists() and resolved_clang == target.resolve():
        die(f"refusing self-referential macOS clang wrapper at {target}")

    raw_ffmpeg = (
        os.environ.get("ZONDA_FFMPEG_DIR", "")
        if ffmpeg_dir is None
        else ffmpeg_dir
    ).strip()
    use_wrapper = False
    ffmpeg_inc = Path()
    ffmpeg_lib = Path()
    if raw_ffmpeg:
        ffmpeg_root = Path(raw_ffmpeg).expanduser().resolve()
        ffmpeg_inc = ffmpeg_root / "include"
        ffmpeg_lib = ffmpeg_root / "lib"
        use_wrapper = ffmpeg_inc.is_dir() and ffmpeg_lib.is_dir()

    if use_wrapper:
        content = _render_macos_clang_wrapper(resolved_clang, ffmpeg_inc, ffmpeg_lib)
        needs_write = True
        if not target.is_symlink() and target.is_file() and os.access(target, os.X_OK):
            try:
                if target.read_text(encoding="utf-8") == content:
                    needs_write = False
            except OSError:
                pass
        if needs_write:
            fd, tmp_name = tempfile.mkstemp(
                prefix=".clang.", suffix=".tmp", dir=str(bin_dir)
            )
            tmp_path = Path(tmp_name)
            try:
                with os.fdopen(fd, "w", encoding="utf-8") as fh:
                    fh.write(content)
                tmp_path.chmod(0o755)
                os.replace(tmp_path, target)
            except BaseException:
                try:
                    tmp_path.unlink()
                except OSError:
                    pass
                raise
    else:
        needs_link = True
        if target.is_symlink():
            try:
                if os.readlink(target) == str(resolved_clang):
                    needs_link = False
            except OSError:
                pass
        if needs_link:
            _atomic_symlink(resolved_clang, target)

    return target


def is_under(child: Path, parent: Path) -> bool:
    try:
        child.relative_to(parent)
        return True
    except ValueError:
        return False


def compute_blood_db(cache_dir: Path, workspace: Path) -> Path:
    resolved = workspace.resolve()
    if os.name == "nt":
        drive, rest = os.path.splitdrive(str(resolved))
        drive_tag = drive.rstrip(":").upper() or "ROOT"
        rel = rest.lstrip("\\/")
        return cache_dir / "stores" / drive_tag / rel / ".blood"
    rel = str(resolved).lstrip("/")
    return cache_dir / "stores" / rel / ".blood"


def configure_blood_env(
    base_env: dict[str, str],
    *,
    os_name: str,
    arch: str,
    cache_dir: Path,
    toolchain_dir: Path,
    blood_bin: Path,
    clang_path: Path,
    linker_path: Path | None,
    macos_clang: Path | None,
    libllvm_search_dirs: list[Path] | None = None,
) -> dict[str, str]:
    """Build the child environment for Blood, preserving caller overrides."""
    env = base_env.copy()

    tmp_dir = cache_dir / "tmp"
    tmp_dir.mkdir(parents=True, exist_ok=True)

    blood_cache_dir = Path(env.get("BLOOD_CACHE_DIR") or (cache_dir / "blood-cache"))
    blood_cache_dir.mkdir(parents=True, exist_ok=True)
    env["BLOOD_CACHE_DIR"] = str(blood_cache_dir)

    if os_name == "windows":
        env["TMP"] = str(tmp_dir)
        env["TEMP"] = str(tmp_dir)
        env["CC"] = str(clang_path)
        if not env.get("BLOOD_CC"):
            env["BLOOD_CC"] = str(clang_path)
        path_prefix: list[str] = [str(blood_bin.parent), str(clang_path.parent)]
        if linker_path is not None and str(linker_path.parent) not in path_prefix:
            path_prefix.append(str(linker_path.parent))
        existing_path = env.get("PATH", "")
        env["PATH"] = os.pathsep.join(path_prefix + ([existing_path] if existing_path else []))
        return env

    env["TMPDIR"] = str(tmp_dir)
    env["HOME"] = str(toolchain_dir / "home")

    probe_cc = Path(env["BLOOD_CC"]) if env.get("BLOOD_CC") else clang_path
    is_apple, ver_tuple, major, _ = clang_version_info(probe_cc)
    preferred_major = None if is_apple else major

    libllvm_path: Path | None = None
    if not env.get("BLOOD_LIBLLVM"):
        libllvm_path = find_libllvm(
            os_name,
            arch,
            preferred_major=preferred_major,
            search_dirs=libllvm_search_dirs,
        )
        if libllvm_path is not None:
            env["BLOOD_LIBLLVM"] = str(libllvm_path)

    if not env.get("BLOOD_RELEASE_CC"):
        needs_guard = is_llvm_23_1_miscompile(is_apple, ver_tuple)
        if not needs_guard and os_name == "macos" and libllvm_path is not None:
            sibling_clang = libllvm_path.parent.parent / "bin" / "clang"
            if sibling_clang.is_file() and sibling_clang != probe_cc:
                sib_apple, sib_ver, _, _ = clang_version_info(sibling_clang)
                needs_guard = is_llvm_23_1_miscompile(sib_apple, sib_ver)
        if needs_guard:
            env["BLOOD_RELEASE_CC"] = "clang"

    # Do not force BLOOD_CC on Linux or macOS (preserve any caller override): exporting BLOOD_CC
    # disables Blood 0.0.23's in-process libLLVM backend, while $T/bin is first on PATH so Blood
    # resolves clang (and the macOS FFmpeg wrapper) and ld.lld cleanly.
    if os_name == "linux":
        env["CC"] = str(toolchain_dir / "bin" / "clang")
        env["PATH"] = f"{toolchain_dir / 'bin'}:{toolchain_dir / 'release'}:/usr/bin"
    else:
        # macOS: keep system/Homebrew PATH so xcrun, ld, and codesign resolve cleanly.
        assert macos_clang is not None
        env["CC"] = str(macos_clang)
        path_prefix = [
            str(toolchain_dir / "bin"),
            str(toolchain_dir / "release"),
            str(clang_path.parent),
        ]
        existing_path = env.get("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
        env["PATH"] = os.pathsep.join(path_prefix + [existing_path])

    return env


def main(argv: list[str]) -> int:
    os_name, arch = detect_platform()

    cache_dir = Path(
        os.environ.get("ZONDA_BLOOD_CACHE") or (Path.home() / ".cache" / "zonda")
    ).expanduser()
    toolchain_dir = cache_dir / f"blood-{BLOOD_VERSION}"
    repo_root = Path(__file__).resolve().parent.parent
    cwd = Path.cwd().resolve()

    pure = is_under(cwd, (repo_root / "pkg").resolve()) or (
        os.environ.get("ZONDA_BLOOD_PURE") == "1"
    )
    info_only = len(argv) > 0 and argv[0] in NO_DEPS_ARGS

    blood_bin = ensure_blood_release(toolchain_dir, os_name, arch)
    clang_path, linker_path, extra_env = find_clang_and_linker(
        os_name, pure or info_only, exclude_dir=toolchain_dir / "bin"
    )

    # Maintain symlinks / wrappers in $T/bin (Linux parity with tools/fetch-toolchain;
    # macOS uses a clang wrapper when ZONDA_FFMPEG_DIR is set because Blood strips
    # CPATH/LIBRARY_PATH when invoking clang).
    macos_clang: Path | None = None
    if os_name == "linux":
        bin_dir = toolchain_dir / "bin"
        bin_dir.mkdir(parents=True, exist_ok=True)
        _atomic_symlink(clang_path, bin_dir / "clang")
        if linker_path is not None:
            _atomic_symlink(linker_path, bin_dir / "lld")
            _atomic_symlink(linker_path, bin_dir / "ld.lld")
    elif os_name == "macos":
        macos_clang = configure_macos_clang(toolchain_dir / "bin", clang_path)

    if not pure and not info_only:
        ensure_wgpu(repo_root, cache_dir, os_name, arch)
        ensure_harfbuzz(repo_root, cache_dir, clang_path, os_name, arch, extra_env)

    # Workspace-scoped build store outside the checkout.
    if pure:
        workspace = repo_root / "pkg"
    elif is_under(cwd, (repo_root / "vendor" / "blood").resolve()):
        workspace = repo_root / "vendor" / "blood"
    else:
        workspace = repo_root

    base_env = os.environ.copy()
    base_env.update(extra_env)

    if not base_env.get("BLOOD_DB") and is_under(cwd, repo_root.resolve()):
        blood_db = compute_blood_db(cache_dir, workspace)
        blood_db.parent.mkdir(parents=True, exist_ok=True)
        base_env["BLOOD_DB"] = str(blood_db)

    env = configure_blood_env(
        base_env,
        os_name=os_name,
        arch=arch,
        cache_dir=cache_dir,
        toolchain_dir=toolchain_dir,
        blood_bin=blood_bin,
        clang_path=clang_path,
        linker_path=linker_path,
        macos_clang=macos_clang,
    )

    if os_name == "windows":
        res = subprocess.run([str(blood_bin), *argv], env=env)
        return res.returncode

    os.execvpe(str(blood_bin), [str(blood_bin), *argv], env)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
