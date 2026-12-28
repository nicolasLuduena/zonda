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

# DLLs guaranteed present on a clean Windows 10/11 x64 installation (System32).
# Explicitly EXCLUDES Visual C++ 2015-2022 Redistributable DLLs (VCRUNTIME140*.dll,
# MSVCP140*.dll, CONCRT140.dll) because clean Windows does not ship them.
WINDOWS_CLEAN_OS_DLLS: frozenset[str] = frozenset(
    {
        "advapi32.dll",
        "audioclient.dll",
        "avrt.dll",
        "bcrypt.dll",
        "bcryptprimitives.dll",
        "cfgmgr32.dll",
        "combase.dll",
        "comctl32.dll",
        "comdlg32.dll",
        "credui.dll",
        "crypt32.dll",
        "cryptbase.dll",
        "d2d1.dll",
        "d3d11.dll",
        "d3d12.dll",
        "d3dcompiler_47.dll",
        "dbghelp.dll",
        "dcomp.dll",
        "dnsapi.dll",
        "dwmapi.dll",
        "dwrite.dll",
        "dxcore.dll",
        "dxgi.dll",
        "gdi32.dll",
        "hid.dll",
        "imm32.dll",
        "iphlpapi.dll",
        "kernel32.dll",
        "kernelbase.dll",
        "ksuser.dll",
        "mmdevapi.dll",
        "msvcrt.dll",
        "mswsock.dll",
        "ncrypt.dll",
        "netapi32.dll",
        "normaliz.dll",
        "ntdll.dll",
        "ole32.dll",
        "oleacc.dll",
        "oleaut32.dll",
        "opengl32.dll",
        "powrprof.dll",
        "propsys.dll",
        "psapi.dll",
        "rpcrt4.dll",
        "sechost.dll",
        "secur32.dll",
        "setupapi.dll",
        "shcore.dll",
        "shell32.dll",
        "shlwapi.dll",
        "sspicli.dll",
        "ucrtbase.dll",
        "uiautomationcore.dll",
        "user32.dll",
        "userenv.dll",
        "uxtheme.dll",
        "version.dll",
        "winhttp.dll",
        "winmm.dll",
        "wintrust.dll",
        "wldap32.dll",
        "ws2_32.dll",
        "wtsapi32.dll",
    }
)

# API-set contracts (virtual DLL names) resolvable on every supported Windows 10/11 x64.
# Matched exactly: the loader fails on an unknown contract or a newer version, so the
# `api-ms-win-` prefix alone proves nothing. `ext-ms-*` is deliberately absent, because
# extension API sets are optional per Windows edition. Extend this list when a toolchain
# upgrade imports a new contract, after confirming it exists on Windows 10.
WINDOWS_CLEAN_OS_API_SETS: frozenset[str] = frozenset(
    {
        # Universal CRT, imported by MSVC, clang and Rust `*-pc-windows-msvc` binaries.
        *(
            f"api-ms-win-crt-{family}-l1-1-0.dll"
            for family in (
                "conio",
                "convert",
                "environment",
                "filesystem",
                "heap",
                "locale",
                "math",
                "multibyte",
                "private",
                "process",
                "runtime",
                "stdio",
                "string",
                "time",
                "utility",
            )
        ),
        # Rust std (WaitOnAddress) and the `windows` crates used by wgpu-native.
        "api-ms-win-core-path-l1-1-0.dll",
        "api-ms-win-core-synch-l1-1-0.dll",
        "api-ms-win-core-synch-l1-2-0.dll",
        "api-ms-win-core-winrt-l1-1-0.dll",
        "api-ms-win-core-winrt-error-l1-1-0.dll",
        "api-ms-win-core-winrt-error-l1-1-1.dll",
        "api-ms-win-core-winrt-string-l1-1-0.dll",
    }
)

# Visual C++ 2015-2022 Redistributable x64 runtime DLLs provisioned by vc_redist.x64.exe
# inside the Windows installer (never assumed present on a clean Windows OS).
VC_REDIST_RUNTIME_DLLS: frozenset[str] = frozenset(
    {
        "vcruntime140.dll",
        "vcruntime140_1.dll",
        "msvcp140.dll",
        "msvcp140_1.dll",
        "msvcp140_2.dll",
        "msvcp140_atomic_wait.dll",
        "msvcp140_codecvt_ids.dll",
        "concrt140.dll",
    }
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


def classify_import_dll(
    dll_name: str,
    *,
    bundled_dlls: frozenset[str] = frozenset(),
    allow_vcredist: bool = False,
) -> str:
    """Classify an imported Windows DLL name against clean OS, bundled, and VC++ redist sets."""
    dl = dll_name.lower()
    if dl in WINDOWS_CLEAN_OS_DLLS or dl in WINDOWS_CLEAN_OS_API_SETS:
        return "os"
    if dl in bundled_dlls:
        return "bundled"
    if dl in VC_REDIST_RUNTIME_DLLS:
        return "vcredist" if allow_vcredist else "vcredist_disallowed"
    return "unknown"


def verify_imports(
    imports: CoffImports,
    *,
    forbid_eager_prefixes: tuple[str, ...] = DEFAULT_FORBID_EAGER_PREFIXES,
    require_delay_prefixes: tuple[str, ...] = (),
    forbid_eager_dlls: tuple[str, ...] = (),
    require_delay_dlls: tuple[str, ...] = (),
    check_runtime_deps: bool = False,
    bundled_dlls: tuple[str, ...] | None = None,
    allow_vcredist: bool = False,
) -> list[str]:
    """Validate parsed COFF import tables; return a list of violation descriptions.

    `bundled_dlls=None` means the bundle contents are unknown, so unbundled delay imports are
    not reported. An empty tuple means a known bundle with no DLLs, so they are.
    """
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

    if check_runtime_deps:
        bundled_lower = frozenset(d.lower() for d in bundled_dlls or ())
        disallowed_vc: list[str] = []
        unknown_eager: list[str] = []
        for dll in imports.eager:
            dl = dll.lower()
            if dl in forbid_dll_lower or any(dl.startswith(pfx) for pfx in forbid_pfx_lower):
                continue
            kind = classify_import_dll(
                dll, bundled_dlls=bundled_lower, allow_vcredist=allow_vcredist
            )
            if kind == "vcredist_disallowed":
                disallowed_vc.append(dll)
            elif kind == "unknown":
                unknown_eager.append(dll)
        missing_delay_bundle: list[str] = []
        for dll in imports.delay:
            kind = classify_import_dll(
                dll, bundled_dlls=bundled_lower, allow_vcredist=allow_vcredist
            )
            if kind == "vcredist_disallowed":
                disallowed_vc.append(dll)
            elif kind == "unknown" and bundled_dlls is not None:
                missing_delay_bundle.append(dll)
        if disallowed_vc:
            errors.append(
                "imported Visual C++ Redistributable DLL(s) not present on clean Windows "
                f"(require vc_redist.x64.exe prerequisite or app-local bundling): {', '.join(disallowed_vc)}"
            )
        if unknown_eager:
            errors.append(
                "unexpected non-OS eager DLL import(s) not bundled in bin/: "
                f"{', '.join(unknown_eager)}"
            )
        if missing_delay_bundle:
            errors.append(
                "DelayImport DLL(s) neither clean Windows OS DLLs nor present in bin/: "
                f"{', '.join(missing_delay_bundle)}"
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
    check_runtime_deps: bool = False,
    bundled_dlls: tuple[str, ...] | None = None,
    allow_vcredist: bool = False,
) -> CoffImports:
    """Run `llvm-readobj --coff-imports` on `binary` and assert delay-load and runtime import invariants."""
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
        check_runtime_deps=check_runtime_deps,
        bundled_dlls=bundled_dlls,
        allow_vcredist=allow_vcredist,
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
        "--check-runtime-deps",
        action="store_true",
        help="Enforce the clean Windows 10/11 OS DLL allowlist on eager imports (and delay imports when --bundle-dir is given)",
    )
    ap.add_argument(
        "--allow-vcredist",
        action="store_true",
        help="Allow Microsoft Visual C++ 2015-2022 Redistributable runtime DLLs (e.g. VCRUNTIME140.dll) when --check-runtime-deps is enabled",
    )
    ap.add_argument(
        "--bundle-dir",
        type=Path,
        default=None,
        help="Directory containing bundled runtime DLLs (e.g. stage/bin) for --check-runtime-deps",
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

    bundled_dlls: tuple[str, ...] | None = None
    if args.bundle_dir is not None:
        if not args.bundle_dir.is_dir():
            print(
                f"verify-delayload: error: --bundle-dir not found: {args.bundle_dir}",
                file=sys.stderr,
            )
            return 1
        bundled_dlls = tuple(
            sorted(
                p.name
                for p in args.bundle_dir.iterdir()
                if p.is_file() and p.suffix.lower() == ".dll"
            )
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
                check_runtime_deps=args.check_runtime_deps,
                bundled_dlls=bundled_dlls,
                allow_vcredist=args.allow_vcredist,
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
