#!/usr/bin/env python3
"""Locate, identify, and authenticate Microsoft's x64 Visual C++ Redistributable installer.

  vc_redist.py locate --out FILE            find the build machine's copy, verify it, copy it to FILE
  vc_redist.py verify FILE [--sha256 HEX]   verify a copy handed over from another job
"""

from __future__ import annotations

import argparse
import base64
import hashlib
import json
import os
import shutil
import struct
import subprocess
import sys
import tempfile
from dataclasses import dataclass
from pathlib import Path

REDIST_NAME = "vc_redist.x64.exe"

# The binaries are built with Visual Studio 2022 or newer, whose runtimes start at 14.30.
MIN_VERSION = (14, 30)

# The redistributable is a WiX bootstrapper: Microsoft ships the x64 package as an i386 PE, so
# the machine type says nothing about the runtime's architecture. The version resource does.
PE_MACHINES = (0x014C, 0x8664)
RT_VERSION = 16
FIXED_FILE_INFO_SIGNATURE = struct.pack("<I", 0xFEEF04BD)

OID_COMMON_NAME = bytes.fromhex("550403")
OID_ORGANIZATION = bytes.fromhex("55040a")
MICROSOFT = "Microsoft Corporation"


class VcRedistError(RuntimeError):
    """Raised when no acceptable vc_redist.x64.exe is available."""


@dataclass(frozen=True)
class VcRedist:
    path: Path
    version: tuple[int, int, int, int]


def _parse_version_resource(data: bytes) -> tuple[tuple[int, int, int, int], str]:
    """Return (file version, ProductName) from a PE image's VERSIONINFO resource."""
    if data[:2] != b"MZ":
        raise ValueError("missing MZ header")
    pe = struct.unpack_from("<I", data, 0x3C)[0]
    if data[pe : pe + 4] != b"PE\0\0":
        raise ValueError("missing PE signature")
    machine, section_count = struct.unpack_from("<HH", data, pe + 4)
    if machine not in PE_MACHINES:
        raise ValueError(f"unexpected PE machine type {machine:#06x}")
    optional_size = struct.unpack_from("<H", data, pe + 20)[0]
    optional = pe + 24
    magic = struct.unpack_from("<H", data, optional)[0]
    if magic not in (0x10B, 0x20B):
        raise ValueError(f"unexpected PE optional header magic {magic:#06x}")
    directories = optional + (96 if magic == 0x10B else 112)
    resource_rva = struct.unpack_from("<I", data, directories + 2 * 8)[0]

    def file_offset(rva: int) -> int:
        for i in range(section_count):
            section = optional + optional_size + 40 * i
            virtual_size, virtual_address, raw_size, raw = struct.unpack_from(
                "<IIII", data, section + 8
            )
            if virtual_address <= rva < virtual_address + max(virtual_size, raw_size):
                return raw + rva - virtual_address
        raise ValueError("resource address outside every PE section")

    root = file_offset(resource_rva) if resource_rva else 0
    if not root:
        raise ValueError("no resource directory")

    def entries(directory: int) -> list[tuple[int, int]]:
        named, by_id = struct.unpack_from("<HH", data, directory + 12)
        return [
            struct.unpack_from("<II", data, directory + 16 + 8 * i) for i in range(named + by_id)
        ]

    # Three directory levels: resource type, name, then language.
    target = next((off for key, off in entries(root) if key == RT_VERSION), None)
    if target is None:
        raise ValueError("no version resource")
    for _ in range(2):
        target = entries(root + (target & 0x7FFFFFFF))[0][1]
    rva, size = struct.unpack_from("<II", data, root + target)
    start = file_offset(rva)
    block = data[start : start + size]

    fixed = block.index(FIXED_FILE_INFO_SIGNATURE)
    high, low = struct.unpack_from("<II", block, fixed + 8)
    key = "ProductName\0".encode("utf-16-le")
    # A String entry is wLength, wValueLength (in UTF-16 units), wType, key, padding, value.
    entry = block.index(key) - 6
    entry_length, value_units = struct.unpack_from("<HH", block, entry)
    value = entry + 6 + len(key)
    value += -value % 4
    value_end = min(value + 2 * value_units, entry + entry_length)
    product = block[value:value_end].decode("utf-16-le", "replace").split("\0", 1)[0]
    return (high >> 16, high & 0xFFFF, low >> 16, low & 0xFFFF), product


def _refuse_links(path: Path) -> Path:
    """Return `path` made absolute, refusing it if it or any parent is a link."""
    absolute = path.absolute()
    for part in (absolute, *absolute.parents):
        if part.is_symlink() or getattr(part, "is_junction", bool)():
            raise VcRedistError(f"refusing symlinked {REDIST_NAME}: {path} (link at {part})")
    return absolute


def inspect(path: Path) -> VcRedist:
    """Check that `path` is a real x64 VC++ redistributable, new enough, and not behind a link."""
    absolute = _refuse_links(path)
    if not absolute.is_file():
        raise VcRedistError(f"{REDIST_NAME} not found: {path}")
    try:
        version, product = _parse_version_resource(absolute.read_bytes())
    except (ValueError, struct.error, IndexError) as exc:
        raise VcRedistError(
            f"{REDIST_NAME} is not a valid Windows PE executable with version information "
            f"({exc}): {path}"
        ) from exc
    if "Visual C++" not in product or "(x64)" not in product:
        raise VcRedistError(f"not the x64 Visual C++ Redistributable ({product!r}): {path}")
    if version[:2] < MIN_VERSION:
        raise VcRedistError(
            f"{REDIST_NAME} {'.'.join(map(str, version))} is older than the required "
            f"{'.'.join(map(str, MIN_VERSION))}: {path}"
        )
    return VcRedist(path=absolute, version=version)


def _visual_studio_roots() -> list[Path]:
    roots: list[Path] = []
    pf86 = Path(os.environ.get("ProgramFiles(x86)", r"C:\Program Files (x86)"))
    pf = Path(os.environ.get("ProgramFiles", r"C:\Program Files"))
    vswhere = pf86 / "Microsoft Visual Studio" / "Installer" / "vswhere.exe"
    if vswhere.is_file():
        # Every instance, not `-latest`: the newest one may lack the C++ tools.
        try:
            res = subprocess.run(
                [str(vswhere), "-products", "*", "-property", "installationPath"],
                capture_output=True,
                text=True,
                timeout=30,
            )
            if res.returncode == 0:
                roots.extend(Path(line.strip()) for line in res.stdout.splitlines() if line.strip())
        except (OSError, subprocess.TimeoutExpired):
            pass
    for prog_dir in (pf, pf86):
        for year in ("2026", "2025", "2022", "2019"):
            for edition in ("Enterprise", "Professional", "Community", "BuildTools"):
                roots.append(prog_dir / "Microsoft Visual Studio" / year / edition)
    return list(dict.fromkeys(roots))


def find(explicit: Path | None = None) -> VcRedist:
    """Pick the redistributable to bundle.

    An explicit path or ZONDA_VC_REDIST_X64 is used or rejected. Otherwise the active toolchain's
    copy (VCToolsRedistDir) wins, then the highest file version under any Visual Studio.
    """
    if explicit is not None:
        return inspect(explicit)
    override = os.environ.get("ZONDA_VC_REDIST_X64")
    if override:
        return inspect(Path(override))

    def usable(candidate: Path) -> VcRedist | None:
        try:
            return inspect(candidate)
        except VcRedistError as exc:
            print(f"warning: skipping {exc}", file=sys.stderr)
            return None

    toolchain_dir = os.environ.get("VCToolsRedistDir")
    if toolchain_dir:
        candidate = Path(toolchain_dir) / REDIST_NAME
        found = usable(candidate) if candidate.is_file() else None
        if found:
            return found

    candidates: list[VcRedist] = []
    for root in _visual_studio_roots():
        msvc = root / "VC" / "Redist" / "MSVC"
        for candidate in (msvc / REDIST_NAME, *sorted(msvc.glob(f"*/{REDIST_NAME}"))):
            found = usable(candidate) if candidate.is_file() else None
            if found:
                candidates.append(found)
    if candidates:
        return max(candidates, key=lambda c: (c.version, str(c.path)))
    raise VcRedistError(
        f"Microsoft {REDIST_NAME} not found under Visual Studio VC\\Redist\\MSVC "
        "(pass --vc-redist <path> or set ZONDA_VC_REDIST_X64)"
    )


def _der_items(data: bytes) -> list[tuple[int, bytes]]:
    """Split DER bytes into (tag, content) items."""
    items: list[tuple[int, bytes]] = []
    pos = 0
    while pos < len(data):
        tag, length = data[pos], data[pos + 1]
        pos += 2
        if length & 0x80:
            count = length & 0x7F
            if count == 0:
                raise ValueError("indefinite length is not DER")
            length = int.from_bytes(data[pos : pos + count], "big")
            pos += count
        if pos + length > len(data):
            raise ValueError("truncated DER")
        items.append((tag, data[pos : pos + length]))
        pos += length
    return items


def _name_values(name: bytes, oid: bytes) -> list[str]:
    """Return every value of attribute `oid` in a DER X.501 Name.

    Display strings are never parsed: `O="x, CN=Microsoft Corporation"` is one attribute here.
    """
    ((_, rdns),) = _der_items(name)
    values: list[str] = []
    for _, rdn in _der_items(rdns):
        for _, attribute in _der_items(rdn):
            (_, attribute_oid), (tag, value) = _der_items(attribute)
            if attribute_oid == oid:
                values.append(value.decode("utf-16-be" if tag == 0x1E else "utf-8"))
    return values


def check_microsoft_signer(status: str, subject: bytes, issuer: bytes) -> None:
    """Require a valid signature by Microsoft Corporation, issued by a Microsoft CA."""
    if status != "Valid":
        raise VcRedistError(f"Authenticode status is {status!r}, not 'Valid'")
    try:
        common_name = _name_values(subject, OID_COMMON_NAME)
        organization = _name_values(subject, OID_ORGANIZATION)
        issuer_organization = _name_values(issuer, OID_ORGANIZATION)
    except (ValueError, IndexError) as exc:
        raise VcRedistError(f"unreadable signer certificate name: {exc}") from exc
    if not common_name == organization == issuer_organization == [MICROSOFT]:
        raise VcRedistError(
            f"signer is not {MICROSOFT} (CN={common_name}, O={organization}, "
            f"issuer O={issuer_organization})"
        )


def verify_signature(path: Path) -> None:
    """Verify `path`'s Authenticode signature. Only Windows can, so other hosts just warn."""
    if os.name != "nt":
        print(f"warning: skipping Authenticode check of {path} on non-Windows host", file=sys.stderr)
        return
    shell = shutil.which("pwsh") or shutil.which("powershell") or "powershell"
    script = (
        "$ErrorActionPreference = 'Stop'; "
        "$sig = Get-AuthenticodeSignature -LiteralPath $env:ZONDA_VERIFY_TARGET; "
        "$cert = $sig.SignerCertificate; "
        "@{ status = [string]$sig.Status; "
        "subject = if ($cert) { [Convert]::ToBase64String($cert.SubjectName.RawData) } else { '' }; "
        "issuer = if ($cert) { [Convert]::ToBase64String($cert.IssuerName.RawData) } else { '' } "
        "} | ConvertTo-Json -Compress"
    )
    res = subprocess.run(
        [shell, "-NoProfile", "-NonInteractive", "-Command", script],
        env={**os.environ, "ZONDA_VERIFY_TARGET": str(path.resolve())},
        capture_output=True,
        text=True,
        timeout=60,
    )
    if res.returncode != 0:
        raise VcRedistError(
            f"Authenticode check of {path} failed to run (exit {res.returncode}): "
            f"{res.stderr.strip()}"
        )
    try:
        report = json.loads(res.stdout)
        status = report["status"]
        subject = base64.b64decode(report["subject"])
        issuer = base64.b64decode(report["issuer"])
    except (ValueError, KeyError, TypeError) as exc:
        raise VcRedistError(f"unreadable Authenticode report for {path}: {res.stdout!r}") from exc
    try:
        check_microsoft_signer(status, subject, issuer)
    except VcRedistError as exc:
        raise VcRedistError(f"Microsoft Authenticode verification failed for {path}: {exc}") from exc
    print(f"Verified Microsoft Authenticode signature on {path}")


def copy_verified(source: Path, out: Path) -> VcRedist:
    """Copy `source` to `out`, which only ever appears or changes once the copy is verified."""
    target = _refuse_links(out)
    target.parent.mkdir(parents=True, exist_ok=True)
    handle, name = tempfile.mkstemp(dir=target.parent, prefix=".vc_redist-", suffix=".exe")
    os.close(handle)
    staged = Path(name)
    try:
        shutil.copyfile(source, staged)
        redist = inspect(staged)
        verify_signature(staged)
        os.replace(staged, target)
    finally:
        staged.unlink(missing_ok=True)
    return VcRedist(path=target, version=redist.version)


def main(argv: list[str]) -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    commands = ap.add_subparsers(dest="command", required=True)
    locate = commands.add_parser("locate")
    locate.add_argument("--out", type=Path, required=True)
    verify = commands.add_parser("verify")
    verify.add_argument("file", type=Path)
    verify.add_argument("--sha256", default=None)
    args = ap.parse_args(argv)
    try:
        if args.command == "locate":
            source = find()
            redist = copy_verified(source.path, args.out)
            print(f"Copied {source.path} to {redist.path}")
        else:
            redist = inspect(args.file)
        digest = hashlib.sha256(redist.path.read_bytes()).hexdigest()
        if args.command == "verify":
            if args.sha256 is not None and digest != args.sha256.lower():
                raise VcRedistError(
                    f"{REDIST_NAME} digest mismatch (expected {args.sha256!r}, got {digest})"
                )
            verify_signature(redist.path)
    except (VcRedistError, OSError) as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 1
    print(f"{REDIST_NAME} {'.'.join(map(str, redist.version))} sha256={digest}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
