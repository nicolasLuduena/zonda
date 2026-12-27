#!/usr/bin/env python3
"""Stage a self-contained Windows x64 Zonda release bundle and optional zip archive.

Layout produced inside <stage-dir>:
  bin/zonda-ui.exe, bin/zondad.exe, bin/zonda.exe
  bin/avcodec-*.dll, avformat-*.dll, avutil-*.dll, swscale-*.dll, swresample-*.dll
  bin/libcurl*.dll
  share/doc/zonda-ui/  (LICENSE, THIRD-PARTY-NOTICES.md, font licences, optional LICENSE-FFMPEG.txt)
"""

from __future__ import annotations

import argparse
import hashlib
import os
import re
import shutil
import subprocess
import sys
import zipfile
from pathlib import Path

DEFAULT_TIMESTAMP_URL = "http://timestamp.digicert.com"
DEFAULT_SIGN_PASSWORD_ENV = "WINDOWS_SIGNING_CERT_PASSWORD"
SHA1_HEX_RE = re.compile(r"^[0-9A-Fa-f]{40}$")

REQUIRED_DLL_PREFIXES = (
    "avcodec-",
    "avformat-",
    "avutil-",
    "swscale-",
    "swresample-",
    "libcurl",
)

PROGRAMS = (
    ("zonda-ui.exe", "zonda_ui.exe", "zonda-ui"),
    ("zondad.exe", "zondad.exe", "zondad"),
    ("zonda.exe", "zonda_cli.exe", "zonda"),
)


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
        exe = bin_dir / staged_name
        cmd = [signtool, "sign"]
        if thumbprint is not None:
            cmd.extend(["/sha1", thumbprint])
        else:
            assert pfx_path is not None
            cmd.extend(["/f", str(pfx_path)])
            if pfx_password:
                cmd.extend(["/p", pfx_password])
        cmd.extend(["/fd", "SHA256", "/tr", timestamp_url, "/td", "SHA256", str(exe)])

        res = subprocess.run(cmd, capture_output=True, text=True, timeout=120)
        if res.returncode != 0:
            die(
                f"signtool sign failed for bin/{staged_name} (exit {res.returncode}): "
                f"stdout={res.stdout.strip()!r} stderr={res.stderr.strip()!r}"
            )

        verify = subprocess.run(
            [signtool, "verify", "/pa", "/v", str(exe)],
            capture_output=True,
            text=True,
            timeout=60,
        )
        if verify.returncode != 0:
            die(
                f"signtool verify failed for bin/{staged_name} (exit {verify.returncode}): "
                f"stdout={verify.stdout.strip()!r} stderr={verify.stderr.strip()!r}"
            )
        print(f"Signed and verified Authenticode signature on bin/{staged_name}")


def smoke_check(stage_dir: Path, expected_version: str | None) -> None:
    bin_dir = stage_dir / "bin"
    # Minimal PATH containing only Windows system dirs so all bundled DLLs must resolve from bin/.
    sys_root = os.environ.get("SystemRoot", r"C:\Windows")
    minimal_env = {
        "SystemRoot": sys_root,
        "WINDIR": sys_root,
        "PATH": f"{sys_root}\\System32;{sys_root}",
        "TEMP": os.environ.get("TEMP", f"{sys_root}\\Temp"),
        "TMP": os.environ.get("TMP", f"{sys_root}\\Temp"),
    }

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


def main(argv: list[str]) -> int:
    repo_root = Path(__file__).resolve().parent.parent.parent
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
        "--ffmpeg-license",
        type=Path,
        default=None,
        help="Optional FFmpeg license text to bundle as LICENSE-FFMPEG.txt",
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
        "--sha256-out",
        type=Path,
        default=None,
        help="Optional file to write '<sha256>  <archive_name>'",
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

    stage_dir: Path = args.stage_dir
    if stage_dir.exists():
        shutil.rmtree(stage_dir)
    bin_out = stage_dir / "bin"
    doc_out = stage_dir / "share" / "doc" / "zonda-ui"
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

    # 4. Authenticode-sign and verify staged executables before smoke-check and zipping.
    if sign_thumbprint is not None or sign_pfx is not None:
        sign_executables(
            stage_dir,
            thumbprint=sign_thumbprint,
            pfx_path=sign_pfx,
            pfx_password=sign_pfx_password,
            timestamp_url=args.timestamp_url,
        )

    # 5. Smoke-check all three binaries with minimal PATH on Windows.
    if not args.no_smoke:
        if os.name == "nt":
            smoke_check(stage_dir, args.expected_version)
        else:
            print("warning: skipping Windows executable smoke-check on non-Windows host", file=sys.stderr)

    print(
        f"Staged Windows x64 bundle at {stage_dir} "
        f"({len(dlls)} DLLs: {', '.join(sorted(dlls))})"
    )

    # 6. Optionally pack zip archive and compute SHA-256.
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

    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
