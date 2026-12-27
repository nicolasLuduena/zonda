#!/usr/bin/env python3
"""Verify Windows PE `/DELAYLOAD:` imports via `llvm-readobj --coff-imports` and optional
System32-only `PATH` smoke checks.

Asserts that FFmpeg and libcurl runtime DLLs appear under `DelayImport` and NEVER under
eager `Import`, so CLI/headless invocations such as `zonda.exe --version` / `--help`
succeed with only `%SystemRoot%\\System32` on `PATH` and zero FFmpeg/libcurl DLLs beside
the executable.
"""

from __future__ import annotations

import argparse
import os
import re
import shutil
import subprocess
import sys
import tempfile
from dataclasses import dataclass
from pathlib import Path

DEFAULT_FORBID_EAGER_PREFIXES: tuple[str, ...] = (
    "avcodec-",
    "avformat-",
    "avutil-",
    "swscale-",
    "swresample-",
    "avfilter-",
    "avdevice-",
    "libcurl",
)

FFMPEG_REQUIRED_PREFIXES: tuple[str, ...] = (
    "avcodec-",
    "avformat-",
    "avutil-",
    "swscale-",
    "swresample-",
)

FFMPEG_AND_CURL_REQUIRED_PREFIXES: tuple[str, ...] = (
    "avcodec-",
    "avformat-",
    "avutil-",
    "swscale-",
    "swresample-",
    "libcurl",
)

IMPORT_NAME_RE = re.compile(r"^\s+Name:\s*(.+?)\s*$")


class DelayLoadError(RuntimeError):
    """Raised when a Windows PE binary violates delay-load import invariants."""


@dataclass(frozen=True)
class CoffImports:
    eager: tuple[str, ...]
    delay: tuple[str, ...]


def required_delay_prefixes_for_binary(binary_name: str) -> tuple[str, ...]:
    """Return the runtime DLL prefixes expected under `DelayImport` for a Zonda binary."""
    lower = Path(binary_name).name.lower()
    if lower in ("zonda_cli.exe", "zonda.exe"):
        return FFMPEG_REQUIRED_PREFIXES
    if lower in ("zondad.exe", "zonda_ui.exe", "zonda-ui.exe"):
        return FFMPEG_AND_CURL_REQUIRED_PREFIXES
    return ("avcodec-", "avformat-", "avutil-")


def version_prefix_for_binary(binary_name: str) -> str:
    lower = Path(binary_name).name.lower()
    if lower in ("zonda_cli.exe", "zonda.exe"):
        return "zonda"
    if lower in ("zonda_ui.exe", "zonda-ui.exe"):
        return "zonda-ui"
    if lower == "zondad.exe":
        return "zondad"
    return Path(binary_name).stem


def find_llvm_readobj() -> Path:
    candidates: list[Path] = []
    for name in ("llvm-readobj", "llvm-readobj.exe"):
        found = shutil.which(name)
        if found:
            candidates.append(Path(found))
    which_clang = shutil.which("clang")
    if which_clang:
        clang_dir = Path(which_clang).resolve().parent
        candidates.append(clang_dir / "llvm-readobj.exe")
        candidates.append(clang_dir / "llvm-readobj")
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
        candidates.append(d / "llvm-readobj.exe")
    for cand in candidates:
        if cand.is_file():
            return cand
    raise DelayLoadError(
        "llvm-readobj not found on PATH or in standard LLVM/Visual Studio locations"
    )


def parse_coff_imports(output: str) -> CoffImports:
    """Parse eager `Import` and delayed `DelayImport` DLL names from `llvm-readobj --coff-imports`."""
    eager: list[str] = []
    delay: list[str] = []
    section: str = ""
    got_name = False

    for raw_line in output.splitlines():
        line = raw_line.rstrip("\r\n")
        if line == "Import {":
            section = "eager"
            got_name = False
            continue
        if line == "DelayImport {":
            section = "delay"
            got_name = False
            continue
        if line == "}":
            section = ""
            got_name = False
            continue
        if section and not got_name:
            m = IMPORT_NAME_RE.match(line)
            if m:
                dll_name = m.group(1).strip()
                if dll_name:
                    got_name = True
                    if section == "eager":
                        eager.append(dll_name)
                    else:
                        delay.append(dll_name)

    return CoffImports(eager=tuple(eager), delay=tuple(delay))


def verify_imports(
    imports: CoffImports,
    *,
    forbid_eager_prefixes: tuple[str, ...] = DEFAULT_FORBID_EAGER_PREFIXES,
    require_delay_prefixes: tuple[str, ...] = (),
    forbid_eager_dlls: tuple[str, ...] = (),
    require_delay_dlls: tuple[str, ...] = (),
) -> list[str]:
    """Validate parsed COFF import tables; return a list of violation descriptions."""
    errors: list[str] = []
    if not imports.eager and not imports.delay:
        return ["no COFF Import or DelayImport tables parsed from llvm-readobj output"]

    forbid_pfx_lower = tuple(p.lower() for p in forbid_eager_prefixes)
    forbid_dll_lower = {d.lower() for d in forbid_eager_dlls}
    delay_lower = [d.lower() for d in imports.delay]

    bad_eager: list[str] = []
    for dll in imports.eager:
        dl = dll.lower()
        if dl in forbid_dll_lower or any(dl.startswith(pfx) for pfx in forbid_pfx_lower):
            bad_eager.append(dll)
    if bad_eager:
        errors.append(
            f"eagerly imported runtime DLL(s) that must be delay-loaded: {', '.join(bad_eager)}"
        )

    missing_prefixes: list[str] = []
    for pfx in require_delay_prefixes:
        pl = pfx.lower()
        if not any(d.startswith(pl) for d in delay_lower):
            missing_prefixes.append(pfx)
    if missing_prefixes:
        errors.append(
            f"missing required DelayImport prefix(es): {', '.join(missing_prefixes)} "
            f"(actual DelayImport: {', '.join(imports.delay) or '(none)'})"
        )

    missing_dlls: list[str] = []
    for dll in require_delay_dlls:
        if dll.lower() not in delay_lower:
            missing_dlls.append(dll)
    if missing_dlls:
        errors.append(
            f"missing required DelayImport DLL(s): {', '.join(missing_dlls)} "
            f"(actual DelayImport: {', '.join(imports.delay) or '(none)'})"
        )

    return errors


def verify_binary(
    binary: Path,
    *,
    readobj: Path | None = None,
    forbid_eager_prefixes: tuple[str, ...] = DEFAULT_FORBID_EAGER_PREFIXES,
    require_delay_prefixes: tuple[str, ...] | None = None,
    forbid_eager_dlls: tuple[str, ...] = (),
    require_delay_dlls: tuple[str, ...] = (),
) -> CoffImports:
    """Run `llvm-readobj --coff-imports` on `binary` and assert delay-load invariants."""
    if not binary.is_file():
        raise DelayLoadError(f"binary not found: {binary}")
    tool = readobj or find_llvm_readobj()
    res = subprocess.run(
        [str(tool), "--coff-imports", str(binary)],
        capture_output=True,
        text=True,
        timeout=60,
    )
    if res.returncode != 0:
        raise DelayLoadError(
            f"llvm-readobj --coff-imports failed for {binary} "
            f"(exit {res.returncode}): {res.stderr.strip()}"
        )
    imports = parse_coff_imports(res.stdout)
    req_prefixes = (
        required_delay_prefixes_for_binary(binary.name)
        if require_delay_prefixes is None
        else require_delay_prefixes
    )
    violations = verify_imports(
        imports,
        forbid_eager_prefixes=forbid_eager_prefixes,
        require_delay_prefixes=req_prefixes,
        forbid_eager_dlls=forbid_eager_dlls,
        require_delay_dlls=require_delay_dlls,
    )
    if violations:
        joined = "; ".join(violations)
        raise DelayLoadError(f"{binary.name}: {joined}")
    return imports


def build_system32_only_env(base_env: dict[str, str] | None = None) -> dict[str, str]:
    """Construct a minimal Windows environment with only System32 and SystemRoot on PATH."""
    src = os.environ if base_env is None else base_env
    sys_root = src.get("SystemRoot", r"C:\Windows")
    return {
        "SystemRoot": sys_root,
        "SystemDrive": src.get("SystemDrive", "C:"),
        "WINDIR": sys_root,
        "PATH": f"{sys_root}\\System32;{sys_root}",
        "TEMP": src.get("TEMP", f"{sys_root}\\Temp"),
        "TMP": src.get("TMP", f"{sys_root}\\Temp"),
    }


def smoke_system32_only(
    binary: Path,
    *,
    expected_version: str | None = None,
    version_prefix: str | None = None,
    env: dict[str, str] | None = None,
) -> str:
    """Copy `binary` alone into an empty temp dir (zero sibling DLLs) and run `--version` and `--help`
    under a System32-only `PATH`, proving `/DELAYLOAD:` works at runtime."""
    if not binary.is_file():
        raise DelayLoadError(f"binary not found for System32 smoke check: {binary}")
    run_env = build_system32_only_env() if env is None else env
    prefix = version_prefix or version_prefix_for_binary(binary.name)
    with tempfile.TemporaryDirectory(prefix="zonda-delayload-smoke-") as td:
        isolated = Path(td) / binary.name
        shutil.copy2(binary, isolated)
        ver_res = subprocess.run(
            [str(isolated), "--version"],
            cwd=td,
            env=run_env,
            capture_output=True,
            text=True,
            timeout=30,
        )
        if ver_res.returncode != 0:
            raise DelayLoadError(
                f"{binary.name} --version failed under System32-only PATH without sibling DLLs "
                f"(exit {ver_res.returncode}): stdout={ver_res.stdout!r} stderr={ver_res.stderr!r}"
            )
        banner = ver_res.stdout.strip()
        if expected_version and banner != f"{prefix} {expected_version}":
            raise DelayLoadError(
                f"{binary.name} --version mismatch under System32-only PATH: "
                f"expected '{prefix} {expected_version}', got '{banner}'"
            )
        help_res = subprocess.run(
            [str(isolated), "--help"],
            cwd=td,
            env=run_env,
            capture_output=True,
            text=True,
            timeout=30,
        )
        if help_res.returncode != 0:
            raise DelayLoadError(
                f"{binary.name} --help failed under System32-only PATH without sibling DLLs "
                f"(exit {help_res.returncode}): stdout={help_res.stdout!r} stderr={help_res.stderr!r}"
            )
        return banner


def main(argv: list[str]) -> int:
    ap = argparse.ArgumentParser(
        description="Verify Windows PE /DELAYLOAD imports via llvm-readobj --coff-imports."
    )
    ap.add_argument(
        "binaries",
        nargs="+",
        type=Path,
        help="Path(s) to Windows PE .exe binary(ies) to inspect",
    )
    ap.add_argument(
        "--readobj",
        type=Path,
        default=None,
        help="Explicit path to llvm-readobj executable",
    )
    ap.add_argument(
        "--forbid-eager-prefix",
        action="append",
        default=None,
        help="DLL prefix forbidden from eager Import table (repeatable)",
    )
    ap.add_argument(
        "--require-delay-prefix",
        action="append",
        default=None,
        help="DLL prefix required in DelayImport table (repeatable; defaults to per-binary profile)",
    )
    ap.add_argument(
        "--delay-dll",
        action="append",
        default=[],
        help="Exact DLL filename forbidden from eager Import (repeatable)",
    )
    ap.add_argument(
        "--require-delay-dll",
        action="append",
        default=[],
        help="Exact DLL filename required in DelayImport (repeatable)",
    )
    ap.add_argument(
        "--smoke-system32-only",
        action="store_true",
        help="Also copy each binary alone into an empty temp dir and run --version/--help with System32-only PATH",
    )
    ap.add_argument(
        "--expected-version",
        default=None,
        help="Expected version string for --smoke-system32-only",
    )
    ap.add_argument(
        "--version-prefix",
        default=None,
        help="Expected binary banner prefix for --smoke-system32-only (default: inferred from filename)",
    )
    args = ap.parse_args(argv)

    forbid_prefixes = (
        tuple(args.forbid_eager_prefix)
        if args.forbid_eager_prefix is not None
        else DEFAULT_FORBID_EAGER_PREFIXES
    )
    req_prefixes = (
        tuple(args.require_delay_prefix)
        if args.require_delay_prefix is not None
        else None
    )

    try:
        readobj = args.readobj or find_llvm_readobj()
        for binary in args.binaries:
            imports = verify_binary(
                binary,
                readobj=readobj,
                forbid_eager_prefixes=forbid_prefixes,
                require_delay_prefixes=req_prefixes,
                forbid_eager_dlls=tuple(args.delay_dll),
                require_delay_dlls=tuple(args.require_delay_dll),
            )
            print(
                f"Verified /DELAYLOAD on {binary.name}: "
                f"DelayImport=[{', '.join(imports.delay)}], "
                f"eager={len(imports.eager)}"
            )
            if args.smoke_system32_only:
                banner = smoke_system32_only(
                    binary,
                    expected_version=args.expected_version,
                    version_prefix=args.version_prefix,
                )
                print(
                    f"Verified System32-only PATH smoke (no sibling DLLs) on "
                    f"{binary.name}: {banner}"
                )
    except DelayLoadError as exc:
        print(f"verify-delayload: error: {exc}", file=sys.stderr)
        return 1

    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
