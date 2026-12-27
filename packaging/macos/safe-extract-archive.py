#!/usr/bin/env python3
"""Safely extract a Zonda macOS `.tar.zst` archive without symlinks, hardlinks,
special files, path traversal, or unexpected top-level entries.

Used by `packaging/macos/sign-bundle.sh` and `verify-macos` so untrusted archives
from upstream build jobs can never exfiltrate runner secrets via symlink following
or escape the destination directory.
"""

from __future__ import annotations

import argparse
import os
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
from pathlib import Path

ALLOWED_TOP_LEVEL_FILES: frozenset[str] = frozenset(
    {
        "LICENSE",
        "THIRD-PARTY-NOTICES.md",
        "LICENSE-FFMPEG.txt",
        "LICENSES-MANIFEST.md",
        "FFMPEG-BUILD-INFO.txt",
    }
)

DRIVE_PREFIX_RE = re.compile(r"^[A-Za-z]:")


class UnsafeArchiveError(RuntimeError):
    """Raised when a tar archive fails fail-closed security validation."""


def normalize_tar_member_path(name: str) -> str:
    """Validate and normalize a tar member path; raise UnsafeArchiveError on any violation."""
    norm = name.replace("\\", "/")
    while norm.startswith("./"):
        norm = norm[2:]
    norm = norm.rstrip("/")
    if not norm or norm == ".":
        return ""
    if norm.startswith("/") or DRIVE_PREFIX_RE.match(norm):
        raise UnsafeArchiveError(f"refusing archive member with absolute path: {name!r}")
    parts = norm.split("/")
    if any(p in ("", ".", "..") for p in parts):
        raise UnsafeArchiveError(f"refusing archive member with invalid path segment: {name!r}")
    return "/".join(parts)


def validate_tar_member(member: tarfile.TarInfo) -> str:
    """Validate member type and allowlisted path; return normalized relative path (or '' for '.')."""
    if member.issym():
        raise UnsafeArchiveError(f"refusing symlink in archive: {member.name!r} -> {member.linkname!r}")
    if member.islnk():
        raise UnsafeArchiveError(f"refusing hardlink in archive: {member.name!r} -> {member.linkname!r}")
    if not (member.isfile() or member.isdir()):
        raise UnsafeArchiveError(f"refusing special/non-regular tar entry: {member.name!r}")

    rel = normalize_tar_member_path(member.name)
    if not rel:
        if not member.isdir():
            raise UnsafeArchiveError(f"refusing non-directory root entry: {member.name!r}")
        return ""

    parts = rel.split("/")
    top = parts[0]
    if top == "Zonda.app":
        return rel
    if len(parts) == 1 and member.isfile() and top in ALLOWED_TOP_LEVEL_FILES:
        return rel
    raise UnsafeArchiveError(
        f"refusing non-allowlisted archive member: {member.name!r} "
        f"(allowed: Zonda.app/** and {', '.join(sorted(ALLOWED_TOP_LEVEL_FILES))})"
    )


def safe_extract_tar(tar_path: Path, dest_dir: Path) -> list[str]:
    """Two-pass fail-closed extraction of a validated `.tar` file into `dest_dir`."""
    dest_dir.mkdir(parents=True, exist_ok=True)
    dest_resolved = dest_dir.resolve()
    validated: list[tuple[tarfile.TarInfo, str]] = []

    with tarfile.open(tar_path, "r:") as tf:
        members = tf.getmembers()
        if not members:
            raise UnsafeArchiveError(f"refusing empty archive: {tar_path}")

        # Pass 1: validate EVERY member before writing a single byte.
        for member in members:
            rel = validate_tar_member(member)
            if not rel:
                continue
            target = (dest_dir / Path(rel)).resolve()
            try:
                target.relative_to(dest_resolved)
            except ValueError as exc:
                raise UnsafeArchiveError(
                    f"archive member escapes destination directory: {member.name!r}"
                ) from exc
            validated.append((member, rel))

        # Pass 2: materialize directories and regular files directly (never via tarfile.extractall).
        extracted: list[str] = []
        for member, rel in validated:
            target = dest_dir / Path(rel)
            if member.isdir():
                if target.exists() and (target.is_symlink() or not target.is_dir()):
                    raise UnsafeArchiveError(f"directory member collides with non-directory: {rel!r}")
                target.mkdir(parents=True, exist_ok=True)
                os.chmod(target, 0o755)
            else:
                target.parent.mkdir(parents=True, exist_ok=True)
                if target.exists() and (target.is_symlink() or target.is_dir()):
                    raise UnsafeArchiveError(f"file member collides with symlink or directory: {rel!r}")
                src = tf.extractfile(member)
                if src is None:
                    raise UnsafeArchiveError(f"failed to read file member payload: {member.name!r}")
                with src, target.open("wb") as out:
                    shutil.copyfileobj(src, out, length=1024 * 1024)
                mode = 0o755 if (member.mode & 0o111) else 0o644
                os.chmod(target, mode)
                extracted.append(rel)

    return extracted


def safe_extract_tar_zst(archive_path: Path, dest_dir: Path) -> list[str]:
    """Decompress a `.tar.zst` (or raw `.tar`) archive via `zstd -dc` and safely extract it."""
    if not archive_path.is_file():
        raise UnsafeArchiveError(f"archive not found: {archive_path}")

    with tempfile.TemporaryDirectory(prefix="zonda-safe-untar-") as td:
        tmp_tar = Path(td) / "archive.tar"
        zstd_bin = shutil.which("zstd")
        if not zstd_bin:
            raise UnsafeArchiveError("zstd executable not found on PATH")
        with tmp_tar.open("wb") as out_fh:
            res = subprocess.run(
                [zstd_bin, "-dc", str(archive_path)],
                stdout=out_fh,
                stderr=subprocess.PIPE,
                timeout=180,
            )
        if res.returncode != 0:
            err = res.stderr.decode("utf-8", errors="replace").strip()
            raise UnsafeArchiveError(f"zstd -dc failed for {archive_path} (exit {res.returncode}): {err}")
        return safe_extract_tar(tmp_tar, dest_dir)


def main(argv: list[str]) -> int:
    ap = argparse.ArgumentParser(
        description="Safely validate and extract a Zonda macOS .tar.zst archive."
    )
    ap.add_argument("archive", type=Path, help="Input .tar.zst archive")
    ap.add_argument("dest", type=Path, help="Destination directory")
    args = ap.parse_args(argv)

    try:
        files = safe_extract_tar_zst(args.archive, args.dest)
        print(f"Safely extracted {len(files)} regular file(s) from {args.archive.name}")
    except UnsafeArchiveError as exc:
        print(f"safe-extract-archive: error: {exc}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
