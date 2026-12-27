#!/usr/bin/env python3
"""Provision pinned Windows x64 FFmpeg 9.1 (LGPL shared) and libcurl SDKs for Blood builds.

Downloads and verifies SHA-256 checksums into $ZONDA_BLOOD_CACHE/win-sdks/ (default
~/.cache/zonda/win-sdks), generates an MSVC import library `libcurl.lib` from
`libcurl-x64.def` using `llvm-dlltool`, and optionally writes environment variables
to `$GITHUB_ENV` (`--github-env`).
"""

from __future__ import annotations

import argparse
import hashlib
import os
import shutil
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
import zipfile
from pathlib import Path

FFMPEG_TAG = "autobuild-2026-11-30-12-45"
FFMPEG_ZIP = "ffmpeg-n9.1-7-gb19b76de55-win64-lgpl-shared-9.1.zip"
FFMPEG_URL = (
    f"https://github.com/FFmpeg-Builds/FFmpeg-Builds/releases/download/"
    f"{FFMPEG_TAG}/{FFMPEG_ZIP}"
)
FFMPEG_SHA256 = "6a8af335105d39a89a4314b03d913e5e2d37a54301ba3c88e9d4a02b04fdced7"
FFMPEG_ROOT_NAME = "ffmpeg-n9.1-7-gb19b76de55-win64-lgpl-shared-9.1"

CURL_VERSION = "8.24.0_4"
CURL_ZIP = f"curl-{CURL_VERSION}-win64-mingw.zip"
CURL_URL = f"https://curl.se/windows/dl-{CURL_VERSION}/{CURL_ZIP}"
CURL_SHA256 = "0dde57adcdb805c3eb0a1200d944527c19c16bddc84c5465ce3efdad7b4e4064"
CURL_ROOT_NAME = f"curl-{CURL_VERSION}-win64-mingw"


def die(msg: str) -> None:
    print(f"fetch-win-sdks: {msg}", file=sys.stderr)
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


def download_verified(url: str, dest: Path, expected_sha256: str) -> None:
    curl = shutil.which("curl")
    last_err: str | None = None
    if curl:
        res = subprocess.run(
            [curl, "-fsSL", "--retry", "3", "-o", str(dest), url],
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

    req = urllib.request.Request(url, headers={"User-Agent": "zonda-win-sdks/1"})
    for attempt in range(3):
        try:
            with urllib.request.urlopen(req, timeout=180) as resp, dest.open("wb") as out:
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


def safe_extract_zip(archive: Path, dest: Path) -> None:
    dest.mkdir(parents=True, exist_ok=True)
    with zipfile.ZipFile(archive, "r") as zf:
        for info in zf.infolist():
            norm = info.filename.replace("\\", "/")
            if norm.startswith("/") or ".." in norm.split("/"):
                die(f"refusing unsafe zip entry: {info.filename!r}")
        zf.extractall(dest)


def ensure_sdk(
    sdk_root: Path,
    name: str,
    url: str,
    expected_sha256: str,
    extracted_subdir: str,
    sentinel_rel: str,
) -> Path:
    target = sdk_root / name
    sentinel = target / Path(sentinel_rel)
    stamp = target / ".sha256"
    if (
        sentinel.is_file()
        and stamp.is_file()
        and stamp.read_text(encoding="utf-8", errors="ignore").strip() == expected_sha256
    ):
        return target

    sdk_root.mkdir(parents=True, exist_ok=True)
    stage = Path(tempfile.mkdtemp(prefix=f".{name}-", dir=str(sdk_root)))
    try:
        zip_path = stage / f"{name}.zip"
        print(f"fetch-win-sdks: downloading {name} ({url})", file=sys.stderr)
        download_verified(url, zip_path, expected_sha256)
        extract_dir = stage / "extract"
        safe_extract_zip(zip_path, extract_dir)
        inner = extract_dir / extracted_subdir
        if not inner.is_dir():
            die(f"expected directory {extracted_subdir} missing in {url}")
        if not (inner / Path(sentinel_rel)).is_file():
            die(f"expected file {sentinel_rel} missing in {url}")
        (inner / ".sha256").write_text(f"{expected_sha256}\n", encoding="utf-8")
        if target.exists():
            shutil.rmtree(target)
        shutil.move(str(inner), str(target))
    finally:
        shutil.rmtree(stage, ignore_errors=True)
    return target


def find_dlltool() -> Path:
    candidates: list[Path] = []
    which_dt = shutil.which("llvm-dlltool")
    if which_dt:
        candidates.append(Path(which_dt))
    which_clang = shutil.which("clang")
    if which_clang:
        candidates.append(Path(which_clang).resolve().parent / "llvm-dlltool.exe")
        candidates.append(Path(which_clang).resolve().parent / "llvm-dlltool")
    for d in (
        Path(r"C:\Program Files\LLVM\bin"),
        Path(r"C:\Program Files (x86)\LLVM\bin"),
        Path(
            r"C:\Program Files\Microsoft Visual Studio\2022\Enterprise\VC\Tools\Llvm\x64\bin"
        ),
    ):
        candidates.append(d / "llvm-dlltool.exe")
    for cand in candidates:
        if cand.is_file():
            return cand
    die("missing llvm-dlltool to generate libcurl.lib from libcurl-x64.def")
    raise AssertionError("unreachable")


def ensure_libcurl_import_lib(curl_dir: Path) -> Path:
    lib_out = curl_dir / "lib" / "libcurl.lib"
    if lib_out.is_file() and lib_out.stat().st_size > 0:
        return lib_out
    def_file = curl_dir / "bin" / "libcurl-x64.def"
    dll_file = curl_dir / "bin" / "libcurl-x64.dll"
    if not def_file.is_file() or not dll_file.is_file():
        die(f"missing libcurl-x64.def or libcurl-x64.dll in {curl_dir / 'bin'}")
    dlltool = find_dlltool()
    lib_out.parent.mkdir(parents=True, exist_ok=True)
    cmd = [
        str(dlltool),
        "-m",
        "i386:x86-64",
        "-d",
        str(def_file),
        "-D",
        "libcurl-x64.dll",
        "-l",
        str(lib_out),
    ]
    res = subprocess.run(cmd, capture_output=True, text=True)
    if res.returncode != 0 or not lib_out.is_file():
        die(f"llvm-dlltool failed ({res.returncode}): {res.stderr.strip()}")
    return lib_out


def join_env_paths(first: list[Path], existing: str) -> str:
    parts = [str(p) for p in first]
    if existing:
        parts.append(existing)
    return os.pathsep.join(parts)


def main(argv: list[str]) -> int:
    ap = argparse.ArgumentParser(
        description="Download and prepare Windows x64 FFmpeg + libcurl SDKs."
    )
    ap.add_argument(
        "--cache-dir",
        type=Path,
        default=None,
        help="Override ZONDA_BLOOD_CACHE (default: ~/.cache/zonda)",
    )
    ap.add_argument(
        "--github-env",
        action="store_true",
        help="Write INCLUDE, LIB, CPATH, and ZONDA_* SDK paths to $GITHUB_ENV",
    )
    args = ap.parse_args(argv)

    cache_dir = args.cache_dir or Path(
        os.environ.get("ZONDA_BLOOD_CACHE") or (Path.home() / ".cache" / "zonda")
    ).expanduser()
    sdk_root = cache_dir / "win-sdks"

    ffmpeg_dir = ensure_sdk(
        sdk_root,
        "ffmpeg-9.1-win64-lgpl-shared",
        FFMPEG_URL,
        FFMPEG_SHA256,
        FFMPEG_ROOT_NAME,
        "lib/avformat.lib",
    )
    ffmpeg_lic = ffmpeg_dir / "LICENSE.txt"
    if not ffmpeg_lic.is_file():
        die(f"missing FFmpeg LICENSE.txt in {ffmpeg_dir}")
    if "GNU LESSER GENERAL PUBLIC LICENSE" not in ffmpeg_lic.read_text(
        encoding="utf-8", errors="ignore"
    ).upper():
        die(f"FFmpeg LICENSE.txt in {ffmpeg_dir} does not appear to be LGPL (ADR-0006)")
    curl_dir = ensure_sdk(
        sdk_root,
        f"curl-{CURL_VERSION}-win64",
        CURL_URL,
        CURL_SHA256,
        CURL_ROOT_NAME,
        "include/curl/curl.h",
    )
    ensure_libcurl_import_lib(curl_dir)

    inc_dirs = [ffmpeg_dir / "include", curl_dir / "include"]
    lib_dirs = [ffmpeg_dir / "lib", curl_dir / "lib"]
    ffmpeg_bin = ffmpeg_dir / "bin"
    curl_bin = curl_dir / "bin"

    env_updates = {
        "ZONDA_FFMPEG_DIR": str(ffmpeg_dir),
        "ZONDA_FFMPEG_BIN": str(ffmpeg_bin),
        "ZONDA_FFMPEG_LICENSE": str(ffmpeg_lic),
        "ZONDA_CURL_DIR": str(curl_dir),
        "ZONDA_CURL_BIN": str(curl_bin),
        "INCLUDE": join_env_paths(inc_dirs, os.environ.get("INCLUDE", "")),
        "CPATH": join_env_paths(inc_dirs, os.environ.get("CPATH", "")),
        "LIB": join_env_paths(lib_dirs, os.environ.get("LIB", "")),
    }

    if args.github_env:
        gh_env = os.environ.get("GITHUB_ENV")
        if not gh_env:
            die("--github-env requested but GITHUB_ENV is unset")
        with open(gh_env, "a", encoding="utf-8") as fh:
            for k, v in env_updates.items():
                fh.write(f"{k}={v}\n")
        print(f"fetch-win-sdks: exported SDK env vars to {gh_env}", file=sys.stderr)
    else:
        for k, v in env_updates.items():
            print(f"{k}={v}")

    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
