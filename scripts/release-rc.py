#!/usr/bin/env python3
"""Canonical RC tag discovery, strict tag validation, SemVer monotonicity checks, and fail-closed RC checksum verification.

Commands:
    scripts/release-rc.py parse-tag <rc_tag>
    scripts/release-rc.py expected-assets <version>
    scripts/release-rc.py check-newer <version> <latest_tag>
    scripts/release-rc.py has-rc <version>
    scripts/release-rc.py next-tag <version>
    scripts/release-rc.py verify-checksums --version X.Y.Z --dir DIR
        --expected-sums-sha256 HEX64 [--github-output FILE]
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import stat
import subprocess
import sys
from pathlib import Path

STABLE_SEMVER_RE = re.compile(
    r"\A(?P<major>0|[1-9][0-9]*)\.(?P<minor>0|[1-9][0-9]*)\.(?P<patch>0|[1-9][0-9]*)\Z",
    re.ASCII,
)
STABLE_TAG_RE = re.compile(
    r"\Av?(?P<major>0|[1-9][0-9]*)\.(?P<minor>0|[1-9][0-9]*)\.(?P<patch>0|[1-9][0-9]*)\Z",
    re.ASCII,
)
RC_TAG_RE = re.compile(
    r"\Av(?P<version>(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*))-rc\.(?P<rc>[1-9][0-9]*)\Z",
    re.ASCII,
)
GH_REPO_RE = re.compile(r"\A[A-Za-z0-9._-]+/[A-Za-z0-9._-]+\Z", re.ASCII)
HEX64_RE = re.compile(r"\A[0-9a-fA-F]{64}\Z", re.ASCII)
SUM_LINE_RE = re.compile(r"\A(?P<sha>[0-9a-f]{64})  (?P<name>[^/\x00\r\n]+)\Z", re.ASCII)
STREAM_CHUNK_BYTES = 64 * 1024


class UsageError(ValueError):
    """Invalid CLI input (exit code 2)."""


def parse_stable_semver(version: str, *, allow_v_prefix: bool = False) -> tuple[int, int, int]:
    """Strictly parse ASCII `X.Y.Z` (or `vX.Y.Z` when `allow_v_prefix=True`) into `(major, minor, patch)`."""
    pattern = STABLE_TAG_RE if allow_v_prefix else STABLE_SEMVER_RE
    m = pattern.fullmatch(version)
    if not m:
        expected = "vX.Y.Z or X.Y.Z" if allow_v_prefix else "X.Y.Z"
        raise UsageError(f"invalid stable version `{version!r}` (expected {expected})")
    return int(m.group("major")), int(m.group("minor")), int(m.group("patch"))


def validate_base_version_for_rc(version: str) -> str:
    """Validate that `version` is a strict stable ASCII SemVer `X.Y.Z`."""
    parse_stable_semver(version, allow_v_prefix=False)
    return version


def expected_rc_assets(version: str) -> list[str]:
    """Return the canonical sorted list of 9 allowlisted RC release assets (never latest.json)."""
    validate_base_version_for_rc(version)
    return sorted(
        [
            "FFMPEG-BUILD-INFO.txt",
            "LICENSES-MANIFEST.md",
            f"Zonda-{version}-arm64.dmg",
            f"Zonda-{version}-windows-x64-setup.exe",
            f"Zonda-{version}-x86_64.AppImage",
            "install-linux.sh",
            f"zonda-{version}-linux-x64.tar.zst",
            f"zonda-{version}-macos-arm64.tar.zst",
            f"zonda-{version}-windows-x64.zip",
        ]
    )


def asset_output_keys(version: str) -> dict[str, str]:
    """Map each canonical RC asset filename to its GitHub Actions output key."""
    return {
        f"zonda-{version}-linux-x64.tar.zst": "linux_tar_sha256",
        f"Zonda-{version}-x86_64.AppImage": "linux_appimage_sha256",
        f"zonda-{version}-macos-arm64.tar.zst": "macos_archive_sha256",
        f"Zonda-{version}-arm64.dmg": "macos_dmg_sha256",
        f"zonda-{version}-windows-x64.zip": "windows_zip_sha256",
        f"Zonda-{version}-windows-x64-setup.exe": "windows_installer_sha256",
        "install-linux.sh": "install_sh_sha256",
        "LICENSES-MANIFEST.md": "licenses_manifest_sha256",
        "FFMPEG-BUILD-INFO.txt": "ffmpeg_info_sha256",
    }


def parse_rc_tag(rc_tag: str) -> tuple[str, int]:
    """Strictly parse `vX.Y.Z-rc.N` (no trailing newline, ASCII digits only) and return (X.Y.Z, N)."""
    m = RC_TAG_RE.fullmatch(rc_tag)
    if not m:
        raise UsageError(f"invalid RC tag `{rc_tag!r}` (expected vX.Y.Z-rc.N with N >= 1)")
    return m.group("version"), int(m.group("rc"))


def check_newer_version(candidate_version: str, latest_tag: str) -> None:
    """Assert `candidate_version` (`X.Y.Z`) is strictly greater in SemVer than `latest_tag` (`v?X.Y.Z`)."""
    cand = parse_stable_semver(candidate_version, allow_v_prefix=False)
    cur = parse_stable_semver(latest_tag, allow_v_prefix=True)
    if cand <= cur:
        raise ValueError(
            f"refusing downgrade/duplicate promotion: v{candidate_version} is not strictly newer than latest ({latest_tag})"
        )


def _require_gh_repo() -> str:
    raw = os.environ.get("GH_REPO", "")
    if not GH_REPO_RE.fullmatch(raw) or ".." in raw:
        raise RuntimeError(f"GH_REPO must be set to OWNER/REPO without traversal segments, got `{raw!r}`")
    owner, name = raw.split("/", 1)
    if owner in (".", "..") or name in (".", ".."):
        raise RuntimeError(f"GH_REPO must be set to OWNER/REPO without dot segments, got `{raw!r}`")
    return raw


def _gh_api_json(args: list[str]) -> object:
    proc = subprocess.run(["gh", "api", *args], capture_output=True, text=True, check=False)
    if proc.returncode != 0:
        err = (proc.stderr or proc.stdout).strip()
        raise RuntimeError(f"gh api {' '.join(args)} failed: {err}")
    try:
        return json.loads(proc.stdout)
    except json.JSONDecodeError as exc:
        raise RuntimeError(f"gh api {' '.join(args)} returned invalid JSON: {exc}") from exc


def _flatten_items(payload: object) -> list[dict]:
    items: list[dict] = []
    if isinstance(payload, list):
        for elem in payload:
            if isinstance(elem, list):
                items.extend(x for x in elem if isinstance(x, dict))
            elif isinstance(elem, dict):
                items.append(elem)
    return items


def existing_rc_numbers(version: str, repo: str) -> list[int]:
    """Return sorted existing RC numbers N >= 1 for `v<version>-rc.<N>` across git tags and releases."""
    tag_re = re.compile(rf"\Av{re.escape(version)}-rc\.([1-9][0-9]*)\Z", re.ASCII)
    nums: set[int] = set()

    refs_payload = _gh_api_json([f"repos/{repo}/git/matching-refs/tags/v{version}-rc."])
    for item in _flatten_items(refs_payload):
        ref = item.get("ref")
        if isinstance(ref, str) and ref.startswith("refs/tags/"):
            tag = ref[len("refs/tags/") :]
            m = tag_re.fullmatch(tag)
            if m:
                nums.add(int(m.group(1)))

    releases_payload = _gh_api_json(["--paginate", "--slurp", f"repos/{repo}/releases?per_page=100"])
    for item in _flatten_items(releases_payload):
        tag = item.get("tag_name")
        if isinstance(tag, str):
            m = tag_re.fullmatch(tag)
            if m:
                nums.add(int(m.group(1)))

    return sorted(nums)


def sha256_regular_file(path: Path) -> tuple[int, str]:
    """Open regular non-symlink file with O_NOFOLLOW, verify fstat and non-empty, return (size, sha256)."""
    flags = os.O_RDONLY
    if hasattr(os, "O_NOFOLLOW"):
        flags |= os.O_NOFOLLOW
    try:
        fd = os.open(path, flags)
    except OSError as exc:
        raise ValueError(f"asset must be a regular non-symlink file: {path} ({exc})") from exc
    h = hashlib.sha256()
    total = 0
    with os.fdopen(fd, "rb") as fh:
        st = os.fstat(fh.fileno())
        if not stat.S_ISREG(st.st_mode):
            raise ValueError(f"asset must be a regular non-symlink file: {path}")
        while True:
            chunk = fh.read(STREAM_CHUNK_BYTES)
            if not chunk:
                break
            h.update(chunk)
            total += len(chunk)
    if total == 0:
        raise ValueError(f"asset must not be empty: {path}")
    return total, h.hexdigest()


def verify_rc_checksums(
    version: str,
    rc_dir: Path,
    *,
    expected_sums_sha256: str,
) -> tuple[str, dict[str, str]]:
    """Fail-closed verification of downloaded RC assets against pinned SHA256SUMS.txt."""
    validate_base_version_for_rc(version)

    if not expected_sums_sha256 or not HEX64_RE.fullmatch(expected_sums_sha256):
        raise UsageError(
            f"invalid or missing --expected-sums-sha256 `{expected_sums_sha256!r}` (expected 64 hex chars)"
        )
    pinned_sums = expected_sums_sha256.lower()

    if rc_dir.is_symlink() or not rc_dir.is_dir():
        raise ValueError(f"RC asset directory must be an existing non-symlink directory: {rc_dir}")

    expected_assets = expected_rc_assets(version)
    expected_entries = {"SHA256SUMS.txt", *expected_assets}
    actual_entries = {p.name for p in rc_dir.iterdir()}
    if actual_entries != expected_entries:
        missing = sorted(expected_entries - actual_entries)
        extra = sorted(actual_entries - expected_entries)
        raise ValueError(
            f"RC directory contents do not match allowlist (missing={missing}, unexpected={extra})"
        )

    sums_path = rc_dir / "SHA256SUMS.txt"
    _, sums_sha = sha256_regular_file(sums_path)
    if sums_sha != pinned_sums:
        raise ValueError(
            f"SHA256SUMS.txt digest mismatch (expected {pinned_sums}, got {sums_sha})"
        )

    sums_text = sums_path.read_text(encoding="utf-8")
    recorded: dict[str, str] = {}
    for lineno, raw_line in enumerate(sums_text.splitlines(), start=1):
        m = SUM_LINE_RE.fullmatch(raw_line)
        if not m:
            raise ValueError(f"SHA256SUMS.txt line {lineno} has invalid format: {raw_line!r}")
        sha = m.group("sha")
        name = m.group("name")
        if name in (".", "..") or "\\" in name:
            raise ValueError(f"SHA256SUMS.txt line {lineno} has unsafe filename: {name!r}")
        if name in recorded:
            raise ValueError(f"SHA256SUMS.txt contains duplicate entry for {name!r}")
        recorded[name] = sha

    if set(recorded.keys()) != set(expected_assets):
        missing = sorted(set(expected_assets) - set(recorded.keys()))
        extra = sorted(set(recorded.keys()) - set(expected_assets))
        raise ValueError(
            f"SHA256SUMS.txt asset set does not match allowlist (missing={missing}, unexpected={extra})"
        )

    verified: dict[str, str] = {}
    for name in expected_assets:
        _, actual_sha = sha256_regular_file(rc_dir / name)
        expected_sha = recorded[name]
        if actual_sha != expected_sha:
            raise ValueError(
                f"SHA-256 mismatch for {name} (SHA256SUMS.txt={expected_sha}, actual={actual_sha})"
            )
        verified[name] = actual_sha

    return sums_sha, verified


def cmd_parse_tag(args: argparse.Namespace) -> int:
    version, _ = parse_rc_tag(args.rc_tag)
    print(version)
    return 0


def cmd_expected_assets(args: argparse.Namespace) -> int:
    for name in expected_rc_assets(args.version):
        print(name)
    return 0


def cmd_check_newer(args: argparse.Namespace) -> int:
    check_newer_version(args.version, args.latest_tag)
    print(f"ok: v{args.version} > {args.latest_tag}")
    return 0


def cmd_has_rc(args: argparse.Namespace) -> int:
    version = validate_base_version_for_rc(args.version)
    repo = _require_gh_repo()
    nums = existing_rc_numbers(version, repo)
    print("yes" if nums else "no")
    return 0


def cmd_next_tag(args: argparse.Namespace) -> int:
    version = validate_base_version_for_rc(args.version)
    repo = _require_gh_repo()
    nums = existing_rc_numbers(version, repo)
    next_n = (max(nums) if nums else 0) + 1
    print(f"v{version}-rc.{next_n}")
    return 0


def cmd_verify_checksums(args: argparse.Namespace) -> int:
    sums_sha, verified = verify_rc_checksums(
        args.version,
        Path(args.dir),
        expected_sums_sha256=args.expected_sums_sha256,
    )
    if args.github_output:
        key_map = asset_output_keys(args.version)
        with Path(args.github_output).open("a", encoding="utf-8") as out:
            out.write(f"sums_sha256={sums_sha}\n")
            for filename, output_key in key_map.items():
                out.write(f"{output_key}={verified[filename]}\n")
    print(f"verified {len(verified)} RC assets for v{args.version} (SHA256SUMS.txt={sums_sha})")
    return 0


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)

    p_parse = sub.add_parser("parse-tag", help="Validate vX.Y.Z-rc.N and print X.Y.Z")
    p_parse.add_argument("rc_tag")
    p_parse.set_defaults(func=cmd_parse_tag)

    p_assets = sub.add_parser("expected-assets", help="Print allowlisted RC asset filenames")
    p_assets.add_argument("version")
    p_assets.set_defaults(func=cmd_expected_assets)

    p_newer = sub.add_parser("check-newer", help="Verify X.Y.Z is strictly greater than latest stable tag")
    p_newer.add_argument("version")
    p_newer.add_argument("latest_tag")
    p_newer.set_defaults(func=cmd_check_newer)

    p_has = sub.add_parser("has-rc", help="Print yes if any v<version>-rc.N tag/release exists, else no")
    p_has.add_argument("version")
    p_has.set_defaults(func=cmd_has_rc)

    p_next = sub.add_parser("next-tag", help="Print next unused v<version>-rc.N tag")
    p_next.add_argument("version")
    p_next.set_defaults(func=cmd_next_tag)

    p_verify = sub.add_parser("verify-checksums", help="Verify downloaded RC assets against pinned SHA256SUMS.txt")
    p_verify.add_argument("--version", required=True)
    p_verify.add_argument("--dir", required=True)
    p_verify.add_argument("--expected-sums-sha256", required=True)
    p_verify.add_argument("--github-output", default="")
    p_verify.set_defaults(func=cmd_verify_checksums)

    parsed = parser.parse_args(argv)
    try:
        return parsed.func(parsed)
    except UsageError as err:
        print(f"error: {err}", file=sys.stderr)
        return 2
    except (OSError, RuntimeError, ValueError) as err:
        print(f"error: {err}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
