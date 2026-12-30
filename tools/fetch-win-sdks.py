#!/usr/bin/env python3
"""Provision pinned Windows x64 FFmpeg 9.1 (LGPL shared) and libcurl SDKs for Blood builds.

Downloads and verifies SHA-256 checksums into $ZONDA_BLOOD_CACHE/win-sdks/ (default
~/.cache/zonda/win-sdks), regenerates short-format COFF MSVC import libraries
(`avcodec.lib`, `avformat.lib`, `avutil.lib`, `swscale.lib`, `swresample.lib`,
`libcurl.lib`, etc.) via `llvm-dlltool` so `lld-link` honors `/DELAYLOAD:` (falling
back to synthesizing `.def` files from DLL exports via `llvm-readobj --coff-exports`
when a `.def` is not shipped), and optionally writes SDK + `/DELAYLOAD:` linker
environment variables to `$GITHUB_ENV` (`--github-env`).
"""

from __future__ import annotations

import argparse
import os
import re
import shutil
import subprocess
import sys
import tempfile
import zipfile
from pathlib import Path

sys.dont_write_bytecode = True
_TOOLS_DIR = str(Path(__file__).resolve().parent)
if _TOOLS_DIR not in sys.path:
    sys.path.insert(0, _TOOLS_DIR)
import blood  # noqa: E402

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

CURL_CA_BUNDLE_DATE = "2026-12-03"
CURL_CA_BUNDLE_NAME = "curl-ca-bundle.crt"
CURL_CA_BUNDLE_URL = f"https://curl.se/ca/cacert-{CURL_CA_BUNDLE_DATE}.pem"
CURL_CA_BUNDLE_SHA256 = (
    "e356a5219f234da64b8589947e3a6f1ed9fc0906358c8d354d804bf3c0ff2f12"
)
MAX_CURL_CA_BUNDLE_BYTES = 4 * 1024 * 1024

SHORTLIB_STAMP_VERSION = "shortlib-v1"
REQUIRED_FFMPEG_BASES = ("avcodec", "avformat", "avutil", "swscale", "swresample")
ALL_FFMPEG_BASES = (
    "avcodec",
    "avformat",
    "avutil",
    "swscale",
    "swresample",
    "avfilter",
    "avdevice",
)
EXPORT_NAME_RE = re.compile(r"^\s*Name:\s*(\S+)\s*$")


def die(msg: str) -> None:
    print(f"fetch-win-sdks: {msg}", file=sys.stderr)
    sys.exit(1)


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
        blood.download_file(url, zip_path, expected_sha256, timeout=180, user_agent="zonda-win-sdks/1")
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


def find_llvm_tool(tool_name: str, purpose: str) -> Path:
    candidates: list[Path] = []
    which_tool = shutil.which(tool_name)
    if which_tool:
        candidates.append(Path(which_tool))
    which_exe = shutil.which(f"{tool_name}.exe")
    if which_exe:
        candidates.append(Path(which_exe))
    which_clang = shutil.which("clang")
    if which_clang:
        clang_dir = Path(which_clang).resolve().parent
        candidates.append(clang_dir / f"{tool_name}.exe")
        candidates.append(clang_dir / tool_name)
    std_dirs = [
        Path(r"C:\Program Files\LLVM\bin"),
        Path(r"C:\Program Files (x86)\LLVM\bin"),
    ]
    for year in ("2026", "2022"):
        for edition in ("Enterprise", "Professional", "Community", "BuildTools"):
            std_dirs.append(
                Path(
                    rf"C:\Program Files\Microsoft Visual Studio\{year}\{edition}\VC\Tools\Llvm\x64\bin"
                )
            )
    for d in std_dirs:
        candidates.append(d / f"{tool_name}.exe")
    for cand in candidates:
        if cand.is_file():
            return cand
    die(f"missing {tool_name} ({purpose})")
    raise AssertionError("unreachable")


def find_dlltool() -> Path:
    return find_llvm_tool("llvm-dlltool", "required to generate short-format COFF import libraries")


def find_readobj() -> Path:
    return find_llvm_tool("llvm-readobj", "required to extract DLL exports for .def generation")


def parse_coff_exports(readobj_output: str) -> list[str]:
    """Parse exported symbol names from `llvm-readobj --coff-exports` output."""
    exports: list[str] = []
    seen: set[str] = set()
    in_export = False
    for raw_line in readobj_output.splitlines():
        stripped = raw_line.strip()
        if stripped == "Export {":
            in_export = True
            continue
        if in_export and stripped == "}":
            in_export = False
            continue
        if in_export:
            m = EXPORT_NAME_RE.match(raw_line)
            if m:
                sym = m.group(1)
                if sym not in seen:
                    seen.add(sym)
                    exports.append(sym)
    return exports


def generate_def_from_dll(
    dll_path: Path, def_out: Path, *, readobj: Path | None = None
) -> Path:
    """Synthesize a `.def` file from a Windows DLL's COFF export table via `llvm-readobj`."""
    if not dll_path.is_file():
        die(f"DLL not found for export extraction: {dll_path}")
    tool = readobj or find_readobj()
    res = subprocess.run(
        [str(tool), "--coff-exports", str(dll_path)],
        capture_output=True,
        text=True,
        timeout=60,
    )
    if res.returncode != 0:
        die(
            f"llvm-readobj --coff-exports failed for {dll_path.name} "
            f"(exit {res.returncode}): {res.stderr.strip()}"
        )
    symbols = parse_coff_exports(res.stdout)
    if not symbols:
        die(f"no named COFF exports found in {dll_path.name}")
    lines = [f"LIBRARY {dll_path.name}", "EXPORTS", *(f"  {sym}" for sym in symbols)]
    def_out.parent.mkdir(parents=True, exist_ok=True)
    def_out.write_text("\n".join(lines) + "\n", encoding="utf-8")
    return def_out


def build_short_import_lib(
    dlltool: Path, dll_name: str, def_path: Path, lib_out: Path
) -> Path:
    """Generate a short-format COFF x64 import library with `llvm-dlltool` atomically."""
    lib_out.parent.mkdir(parents=True, exist_ok=True)
    fd, tmp_name = tempfile.mkstemp(
        prefix=f".{lib_out.stem}.", suffix=".lib.tmp", dir=str(lib_out.parent)
    )
    os.close(fd)
    tmp_path = Path(tmp_name)
    try:
        cmd = [
            str(dlltool),
            "-m",
            "i386:x86-64",
            "-D",
            dll_name,
            "-d",
            str(def_path),
            "-l",
            str(tmp_path),
        ]
        res = subprocess.run(cmd, capture_output=True, text=True, timeout=60)
        if res.returncode != 0 or not tmp_path.is_file() or tmp_path.stat().st_size == 0:
            die(
                f"llvm-dlltool failed for {dll_name} ({res.returncode}): "
                f"{res.stderr.strip()}"
            )
        os.replace(tmp_path, lib_out)
    finally:
        if tmp_path.exists():
            try:
                tmp_path.unlink()
            except OSError:
                pass
    return lib_out


def _read_sdk_stamp(sdk_dir: Path) -> str:
    sha_file = sdk_dir / ".sha256"
    if sha_file.is_file():
        return sha_file.read_text(encoding="utf-8", errors="ignore").strip()
    return "local"


def _write_stamp_atomic(stamp_path: Path, value: str) -> None:
    fd, tmp_name = tempfile.mkstemp(
        prefix=f".{stamp_path.name}.", suffix=".tmp", dir=str(stamp_path.parent)
    )
    tmp_path = Path(tmp_name)
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as fh:
            fh.write(f"{value}\n")
        os.replace(tmp_path, stamp_path)
    finally:
        if tmp_path.exists():
            try:
                tmp_path.unlink()
            except OSError:
                pass


def _find_matching_dll(bin_dir: Path, prefix: str) -> Path | None:
    if not bin_dir.is_dir():
        return None
    prefix_lower = prefix.lower()
    matches = sorted(
        p
        for p in bin_dir.iterdir()
        if p.is_file()
        and p.suffix.lower() == ".dll"
        and p.name.lower().startswith(prefix_lower)
    )
    return matches[0] if matches else None


def ensure_ffmpeg_import_libs(ffmpeg_dir: Path) -> dict[str, Path]:
    """Regenerate short-format COFF import `.lib` archives for FFmpeg DLLs.

    FFmpeg-Builds ships GNU dlltool long-format `.lib` archives that `lld-link`
    silently refuses to `/DELAYLOAD`, and `.def` files without a `LIBRARY` header.
    Regenerating with `llvm-dlltool -m i386:x86-64 -D <dll> -d <def> -l <lib>`
    (or synthesizing `.def` via `llvm-readobj --coff-exports` if `.def` is absent)
    produces short-format COFF import libraries that delay-load cleanly.
    """
    bin_dir = ffmpeg_dir / "bin"
    lib_dir = ffmpeg_dir / "lib"
    stamp_file = ffmpeg_dir / ".shortlib.stamp"

    discovered_dlls: dict[str, Path] = {}
    for base in ALL_FFMPEG_BASES:
        dll = _find_matching_dll(bin_dir, f"{base}-")
        if dll is not None:
            discovered_dlls[base] = dll
    missing_req = [b for b in REQUIRED_FFMPEG_BASES if b not in discovered_dlls]
    if missing_req:
        die(
            f"missing required FFmpeg runtime DLL(s) in {bin_dir}: "
            f"{', '.join(f'{b}-*.dll' for b in missing_req)}"
        )

    dll_sig = ",".join(sorted(p.name for p in discovered_dlls.values()))
    want_stamp = f"{SHORTLIB_STAMP_VERSION}|{_read_sdk_stamp(ffmpeg_dir)}|{dll_sig}"

    if (
        stamp_file.is_file()
        and stamp_file.read_text(encoding="utf-8", errors="ignore").strip() == want_stamp
        and all(
            (lib_dir / f"{base}.lib").is_file()
            and (lib_dir / f"{base}.lib").stat().st_size > 0
            for base in discovered_dlls
        )
    ):
        return {base: lib_dir / f"{base}.lib" for base in discovered_dlls}

    dlltool = find_dlltool()
    readobj: Path | None = None
    out_libs: dict[str, Path] = {}

    with tempfile.TemporaryDirectory(prefix=".zonda-ffdef-", dir=str(ffmpeg_dir)) as td:
        tmp_dir = Path(td)
        for base, dll_path in sorted(discovered_dlls.items()):
            def_candidates = [
                lib_dir / f"{dll_path.stem}.def",
                lib_dir / f"{base}.def",
                bin_dir / f"{dll_path.stem}.def",
                bin_dir / f"{base}.def",
            ]
            def_path = next((c for c in def_candidates if c.is_file()), None)
            if def_path is None:
                if readobj is None:
                    readobj = find_readobj()
                def_path = generate_def_from_dll(
                    dll_path, tmp_dir / f"{dll_path.stem}.def", readobj=readobj
                )
            out_lib = lib_dir / f"{base}.lib"
            build_short_import_lib(dlltool, dll_path.name, def_path, out_lib)
            out_libs[base] = out_lib

    _write_stamp_atomic(stamp_file, want_stamp)
    return out_libs


def ensure_libcurl_import_lib(curl_dir: Path) -> Path:
    lib_out = curl_dir / "lib" / "libcurl.lib"
    stamp_file = curl_dir / ".shortlib.stamp"

    dll_file = _find_matching_dll(curl_dir / "bin", "libcurl")
    if dll_file is None:
        die(f"missing libcurl*.dll in {curl_dir / 'bin'}")

    want_stamp = f"{SHORTLIB_STAMP_VERSION}|{_read_sdk_stamp(curl_dir)}|{dll_file.name}"

    if (
        lib_out.is_file()
        and lib_out.stat().st_size > 0
        and stamp_file.is_file()
        and stamp_file.read_text(encoding="utf-8", errors="ignore").strip() == want_stamp
    ):
        return lib_out

    dlltool = find_dlltool()
    def_candidates = [
        curl_dir / "bin" / f"{dll_file.stem}.def",
        curl_dir / "bin" / "libcurl-x64.def",
        curl_dir / "lib" / f"{dll_file.stem}.def",
        curl_dir / "lib" / "libcurl.def",
    ]
    def_file = next((c for c in def_candidates if c.is_file()), None)
    with tempfile.TemporaryDirectory(prefix=".zonda-curldef-", dir=str(curl_dir)) as td:
        if def_file is None:
            def_file = generate_def_from_dll(
                dll_file, Path(td) / f"{dll_file.stem}.def"
            )
        build_short_import_lib(dlltool, dll_file.name, def_file, lib_out)

    _write_stamp_atomic(stamp_file, want_stamp)
    return lib_out


def ensure_curl_ca_bundle(curl_dir: Path) -> Path:
    """Download and SHA-256-verify the pinned Mozilla CA bundle into `curl_dir/bin/curl-ca-bundle.crt`."""
    bin_dir = curl_dir / "bin"
    bin_dir.mkdir(parents=True, exist_ok=True)
    bundle_out = bin_dir / CURL_CA_BUNDLE_NAME
    stamp_file = bin_dir / ".curl-ca-bundle.sha256"

    if (
        not bundle_out.is_symlink()
        and bundle_out.is_file()
        and 0 < bundle_out.stat().st_size <= MAX_CURL_CA_BUNDLE_BYTES
        and stamp_file.is_file()
        and stamp_file.read_text(encoding="utf-8", errors="ignore").strip() == CURL_CA_BUNDLE_SHA256
        and blood.sha256_file(bundle_out) == CURL_CA_BUNDLE_SHA256
    ):
        return bundle_out

    fd, tmp_name = tempfile.mkstemp(
        prefix=".curl-ca-bundle.", suffix=".crt.tmp", dir=str(bin_dir)
    )
    os.close(fd)
    tmp_path = Path(tmp_name)
    try:
        print(
            f"fetch-win-sdks: downloading {CURL_CA_BUNDLE_NAME} ({CURL_CA_BUNDLE_URL})",
            file=sys.stderr,
        )
        blood.download_file(
            CURL_CA_BUNDLE_URL,
            tmp_path,
            CURL_CA_BUNDLE_SHA256,
            timeout=120,
            user_agent="zonda-win-sdks/1",
        )
        size = tmp_path.stat().st_size
        if size == 0 or size > MAX_CURL_CA_BUNDLE_BYTES:
            die(f"downloaded {CURL_CA_BUNDLE_NAME} has invalid size ({size} bytes)")
        raw = tmp_path.read_bytes()
        begin_idx = raw.find(b"-----BEGIN CERTIFICATE-----")
        end_idx = raw.find(b"-----END CERTIFICATE-----", max(0, begin_idx))
        if begin_idx < 0 or end_idx < 0 or b"\x00" in raw:
            die(f"downloaded {CURL_CA_BUNDLE_NAME} does not appear to be a valid PEM bundle")
        os.replace(tmp_path, bundle_out)
    finally:
        if tmp_path.exists():
            try:
                tmp_path.unlink()
            except OSError:
                pass

    _write_stamp_atomic(stamp_file, CURL_CA_BUNDLE_SHA256)
    return bundle_out


def discover_delayload_dlls(ffmpeg_bin: Path, curl_bin: Path) -> list[str]:
    """Return sorted runtime DLL basenames to pass to `/DELAYLOAD:<dll>`."""
    dlls: list[str] = []
    for base in REQUIRED_FFMPEG_BASES:
        dll = _find_matching_dll(ffmpeg_bin, f"{base}-")
        if dll is None:
            die(f"missing required FFmpeg DLL '{base}-*.dll' in {ffmpeg_bin}")
        dlls.append(dll.name)
    curl_dll = _find_matching_dll(curl_bin, "libcurl")
    if curl_dll is None:
        die(f"missing required libcurl DLL 'libcurl*.dll' in {curl_bin}")
    dlls.append(curl_dll.name)
    return dlls


def build_delayload_flags(dll_names: list[str]) -> list[str]:
    flags = [f"/DELAYLOAD:{name}" for name in dll_names]
    flags.append("/DEFAULTLIB:delayimp.lib")
    return flags


def merge_link_flags(existing: str, extra_flags: list[str]) -> str:
    tokens = existing.split() if existing else []
    seen_lower = {tok.lower() for tok in tokens}
    for flag in extra_flags:
        if flag.lower() not in seen_lower:
            tokens.append(flag)
            seen_lower.add(flag.lower())
    return " ".join(tokens)


def merge_msys2_env_conv_excl(
    existing: str, vars_to_exclude: tuple[str, ...] = ("LINK", "_LINK_")
) -> str:
    stripped = existing.strip()
    if stripped == "*":
        return "*"
    parts = [p for p in stripped.split(";") if p]
    for name in vars_to_exclude:
        if name not in parts:
            parts.append(name)
    return ";".join(parts)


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
        help="Write INCLUDE, LIB, CPATH, LINK, delay-load flags, and ZONDA_* SDK paths to $GITHUB_ENV",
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
    ensure_ffmpeg_import_libs(ffmpeg_dir)

    curl_dir = ensure_sdk(
        sdk_root,
        f"curl-{CURL_VERSION}-win64",
        CURL_URL,
        CURL_SHA256,
        CURL_ROOT_NAME,
        "include/curl/curl.h",
    )
    ensure_libcurl_import_lib(curl_dir)
    curl_ca_bundle = ensure_curl_ca_bundle(curl_dir)

    inc_dirs = [ffmpeg_dir / "include", curl_dir / "include"]
    lib_dirs = [ffmpeg_dir / "lib", curl_dir / "lib"]
    ffmpeg_bin = ffmpeg_dir / "bin"
    curl_bin = curl_dir / "bin"

    delayload_dlls = discover_delayload_dlls(ffmpeg_bin, curl_bin)
    delayload_flags = build_delayload_flags(delayload_dlls)

    env_updates = {
        "ZONDA_FFMPEG_DIR": str(ffmpeg_dir),
        "ZONDA_FFMPEG_BIN": str(ffmpeg_bin),
        "ZONDA_FFMPEG_LICENSE": str(ffmpeg_lic),
        "ZONDA_CURL_DIR": str(curl_dir),
        "ZONDA_CURL_BIN": str(curl_bin),
        "ZONDA_CURL_CA_BUNDLE": str(curl_ca_bundle),
        "ZONDA_WIN_DELAYLOAD_DLLS": ",".join(delayload_dlls),
        "ZONDA_WIN_DELAYLOAD_FLAGS": " ".join(delayload_flags),
        "INCLUDE": join_env_paths(inc_dirs, os.environ.get("INCLUDE", "")),
        "CPATH": join_env_paths(inc_dirs, os.environ.get("CPATH", "")),
        "LIB": join_env_paths(lib_dirs, os.environ.get("LIB", "")),
        "LINK": merge_link_flags(os.environ.get("LINK", ""), delayload_flags),
        "MSYS2_ENV_CONV_EXCL": merge_msys2_env_conv_excl(
            os.environ.get("MSYS2_ENV_CONV_EXCL", "")
        ),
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
