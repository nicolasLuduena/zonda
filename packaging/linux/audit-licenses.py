#!/usr/bin/env python3
"""Audits and generates the complete third-party license manifest for Zonda Linux bundles.

Inspects:
  - The exact FFmpeg build and its configure flags (LGPL / GPL / GPLv3 / nonfree),
    and checks FFmpeg distribution licensing gate compliance.
  - Bundled shared libraries in <stage-dir>/lib/ (if --stage-dir is passed).
  - Bundled fonts (apps/text/fonts/).
  - Pinned HarfBuzz static library and patch (tools/fetch-harfbuzz).
  - Pinned wgpu-native static library (tools/fetch-wgpu).
  - Pinned Blood toolchain and vendored packages (tools/fetch-toolchain, pkg/vendor/, vendor/blood/).
  - Pinned AppImage type2-runtime (.github/workflows/release-bundle.yml).

Outputs deterministic (timestamp-free, sorted) files into --out-dir:
  - LICENSES-MANIFEST.md
  - LICENSES-MANIFEST.json
  - FFMPEG-BUILD-INFO.txt

Exit codes:
  0  Audit succeeded (may still report a pending maintainer licensing decision unless --strict-publish).
  1  Unredistributable nonfree FFmpeg build/library detected or explicit --zonda-bin inspection failed.
  2  --strict-publish was requested and the FFmpeg maintainer licensing decision is still pending.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import pathlib
import re
import subprocess
import sys
from typing import Any


# Known license mappings for FFmpeg configure --enable-* flags and bundled shared libs.
KNOWN_LIB_LICENSES: dict[str, tuple[str, str]] = {
    "avcodec": ("FFmpeg libavcodec", "Follows FFmpeg build tier (LGPLv2.1+ / GPLv2+ / GPLv3+)"),
    "avformat": ("FFmpeg libavformat", "Follows FFmpeg build tier (LGPLv2.1+ / GPLv2+ / GPLv3+)"),
    "avutil": ("FFmpeg libavutil", "Follows FFmpeg build tier (LGPLv2.1+ / GPLv2+ / GPLv3+)"),
    "avfilter": ("FFmpeg libavfilter", "Follows FFmpeg build tier (LGPLv2.1+ / GPLv2+ / GPLv3+)"),
    "avdevice": ("FFmpeg libavdevice", "Follows FFmpeg build tier (LGPLv2.1+ / GPLv2+ / GPLv3+)"),
    "swscale": ("FFmpeg libswscale", "Follows FFmpeg build tier (LGPLv2.1+ / GPLv2+ / GPLv3+)"),
    "swresample": ("FFmpeg libswresample", "Follows FFmpeg build tier (LGPLv2.1+ / GPLv2+ / GPLv3+)"),
    "x264": ("x264", "GPL-2.0-or-later"),
    "x265": ("x265", "GPL-2.0-or-later"),
    "vpx": ("libvpx", "BSD-3-Clause"),
    "aom": ("libaom (AV1)", "BSD-2-Clause"),
    "dav1d": ("dav1d (AV1)", "BSD-2-Clause"),
    "svtav1": ("SVT-AV1", "BSD-3-Clause-Clear"),
    "theora": ("libtheora", "BSD-3-Clause"),
    "theoraenc": ("libtheora", "BSD-3-Clause"),
    "theoradec": ("libtheora", "BSD-3-Clause"),
    "vorbis": ("libvorbis", "BSD-3-Clause"),
    "vorbisenc": ("libvorbis", "BSD-3-Clause"),
    "ogg": ("libogg", "BSD-3-Clause"),
    "opus": ("libopus", "BSD-3-Clause"),
    "mp3lame": ("LAME", "LGPL-2.0-or-later"),
    "gsm": ("libgsm", "ISC / Permissive"),
    "opencore-amrnb": ("OpenCORE AMR-NB", "Apache-2.0 (requires GPLv3/LGPLv3 when linked with GPL/LGPL)"),
    "opencore-amrwb": ("OpenCORE AMR-WB", "Apache-2.0 (requires GPLv3/LGPLv3 when linked with GPL/LGPL)"),
    "webp": ("libwebp", "BSD-3-Clause"),
    "webpmux": ("libwebp", "BSD-3-Clause"),
    "sharpyuv": ("libwebp (libsharpyuv)", "BSD-3-Clause"),
    "jxl": ("libjxl", "BSD-3-Clause"),
    "jxl_threads": ("libjxl", "BSD-3-Clause"),
    "jxl_cms": ("libjxl", "BSD-3-Clause"),
    "hwy": ("Google Highway", "Apache-2.0"),
    "brotlidec": ("Brotli", "MIT"),
    "brotlienc": ("Brotli", "MIT"),
    "brotlicommon": ("Brotli", "MIT"),
    "rsvg": ("librsvg", "LGPL-2.1-or-later"),
    "rsvg-2": ("librsvg", "LGPL-2.1-or-later"),
    "xml2": ("libxml2", "MIT"),
    "z": ("zlib", "Zlib"),
    "zlib": ("zlib", "Zlib"),
    "bz2": ("bzip2", "bzip2-1.0.6"),
    "bzlib": ("bzip2", "bzip2-1.0.6"),
    "lzma": ("XZ Utils / liblzma", "0BSD / Public Domain"),
    "zstd": ("Zstandard", "BSD-3-Clause OR GPL-2.0-only"),
    "openh264": ("Cisco OpenH264", "BSD-2-Clause"),
    "fdk-aac": ("Fraunhofer FDK AAC", "Nonfree / FDK-AAC (unredistributable with GPL)"),
    "numa": ("numactl / libnuma", "LGPL-2.1-only"),
    "cairo": ("Cairo", "LGPL-2.1-only OR MPL-1.1"),
    "cairo-gobject": ("Cairo", "LGPL-2.1-only OR MPL-1.1"),
    "pango-1.0": ("Pango", "LGPL-2.1-or-later"),
    "pangocairo-1.0": ("Pango", "LGPL-2.1-or-later"),
    "pangoft2-1.0": ("Pango", "LGPL-2.1-or-later"),
    "gdk_pixbuf-2.0": ("gdk-pixbuf", "LGPL-2.1-or-later"),
    "pixman-1": ("Pixman", "MIT"),
    "fribidi": ("GNU FriBidi", "LGPL-2.1-or-later"),
    "thai": ("libthai", "LGPL-2.1-or-later"),
    "datrie": ("libdatrie", "LGPL-2.1-or-later"),
    "graphite2": ("Graphite2", "LGPL-2.1-or-later OR MPL-1.1 OR GPL-2.0-or-later"),
    "lcms2": ("Little CMS 2", "MIT"),
    "png16": ("libpng", "libpng-2.0"),
    "icuuc": ("ICU", "Unicode-3.0"),
    "icudata": ("ICU", "Unicode-3.0"),
    "soxr": ("libsoxr", "LGPL-2.1-or-later"),
    "speex": ("Speex", "BSD-3-Clause"),
    "snappy": ("Snappy", "BSD-3-Clause"),
    "zimg": ("zimg", "WTFPL"),
    "xvid": ("Xvid", "GPL-2.0-or-later"),
    "xvidcore": ("Xvid", "GPL-2.0-or-later"),
}

GPL_FLAGS = {
    "--enable-gpl",
    "--enable-libx264",
    "--enable-libx265",
    "--enable-libxvid",
    "--enable-libvidstab",
    "--enable-frei0r",
    "--enable-librubberband",
}

VERSION3_FLAGS = {
    "--enable-version3",
    "--enable-libopencore-amrnb",
    "--enable-libopencore-amrwb",
    "--enable-gmp",
    "--enable-libvmaf",
}

NONFREE_FLAGS = {
    "--enable-nonfree",
    "--enable-libfdk-aac",
    "--enable-openssl",
    "--enable-cuda-nvcc",
}

NONFREE_SO_STEMS = {"fdk-aac"}
GPL_SO_STEMS = {"x264", "x265", "xvidcore", "vidstab", "rubberband"}
VERSION3_SO_STEMS = {"opencore-amrnb", "opencore-amrwb", "gmp", "vmaf"}

DEFERRING_LICENCE_ADR = "0004-ffmpeg-packaging-and-licensing.md"
LGPL_ONLY_LICENCE_ADR = "0006-ffmpeg-release-licensing.md"


class AuditError(RuntimeError):
    """Raised when an explicit inspection target fails and must fail closed."""


def sha256_file(path: pathlib.Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()


def parse_shell_var(path: pathlib.Path, key: str) -> str:
    if not path.is_file():
        return ""
    pattern = re.compile(rf"^\s*{re.escape(key)}=([^\s#]+)")
    for line in path.read_text(encoding="utf-8").splitlines():
        m = pattern.match(line)
        if m:
            return m.group(1).strip("'\"")
    return ""


def parse_release_workflow(path: pathlib.Path) -> dict[str, str]:
    info = {
        "ffmpeg_licence_adr": "",
        "appimage_runtime_url": "",
        "appimage_runtime_sha256": "",
        "appimage_runtime_version": "",
    }
    if not path.is_file():
        return info
    text = path.read_text(encoding="utf-8")
    m_adr = re.search(
        r"""^\s*FFMPEG_LICENCE_ADR:\s*(?:"([^"]*)"|'([^']*)'|([^\s#]+))""",
        text,
        re.MULTILINE,
    )
    if m_adr:
        raw_val = next((g for g in m_adr.groups() if g is not None), "")
        info["ffmpeg_licence_adr"] = raw_val.strip()
    m_url = re.search(r"^\s*URL:\s*(\S+type2-runtime\S+)", text, re.MULTILINE)
    if m_url:
        info["appimage_runtime_url"] = m_url.group(1).strip()
        m_ver = re.search(r"/download/([^/]+)/", info["appimage_runtime_url"])
        if m_ver:
            info["appimage_runtime_version"] = m_ver.group(1)
    m_sha = re.search(r"^\s*SHA:\s*([0-9a-fA-F]{64})", text, re.MULTILINE)
    if m_sha:
        info["appimage_runtime_sha256"] = m_sha.group(1).strip().lower()
    return info


def parse_ci_ffmpeg(path: pathlib.Path) -> dict[str, str]:
    info = {"version": "", "sha256": "", "configuration": ""}
    if not path.is_file():
        return info
    text = path.read_text(encoding="utf-8")
    m_ver = re.search(r"^\s*VERSION:\s*(\S+)", text, re.MULTILINE)
    if m_ver:
        info["version"] = m_ver.group(1).strip()
    m_sha = re.search(r"^\s*SHA:\s*([0-9a-fA-F]{64})", text, re.MULTILINE)
    if m_sha:
        info["sha256"] = m_sha.group(1).strip().lower()
    m_cfg = re.search(r"\./configure\s+(.*?)\|\|", text, re.DOTALL)
    if m_cfg:
        raw = m_cfg.group(1).replace("\\\n", " ")
        info["configuration"] = " ".join(raw.split())
    return info


def parse_ffmpeg_from_zonda(zonda_bin: str) -> dict[str, Any]:
    """Queries linked FFmpeg info from an explicit zonda binary; fails closed on error."""
    clean_env = {
        "PATH": "/usr/bin:/bin",
        "HOME": "/nonexistent",
        "LC_ALL": "C",
    }
    try:
        res = subprocess.run(
            [zonda_bin, "doctor", "--json"],
            capture_output=True,
            text=True,
            env=clean_env,
            timeout=15,
            check=False,
        )
    except (OSError, subprocess.TimeoutExpired) as exc:
        raise AuditError(f"failed to execute --zonda-bin `{zonda_bin}`: {exc}") from exc
    if res.returncode != 0:
        raise AuditError(
            f"--zonda-bin `{zonda_bin} doctor --json` exited {res.returncode}: {res.stderr.strip()}"
        )
    if not res.stdout.strip():
        raise AuditError(f"--zonda-bin `{zonda_bin} doctor --json` produced empty output")
    try:
        data = json.loads(res.stdout)
    except json.JSONDecodeError as exc:
        raise AuditError(f"--zonda-bin `{zonda_bin} doctor --json` emitted invalid JSON: {exc}") from exc
    ff = data.get("ffmpeg")
    if not isinstance(ff, dict) or not ff.get("linked_version"):
        raise AuditError(f"--zonda-bin `{zonda_bin} doctor --json` did not report ffmpeg.linked_version")
    if ff.get("linked_configuration_truncated"):
        raise AuditError(
            f"--zonda-bin `{zonda_bin} doctor --json` reported truncated FFmpeg configuration flags; refusing partial license audit"
        )
    return {
        "source": "linked_binary (zonda doctor)",
        "version": str(ff.get("linked_version", "")),
        "license_string": str(ff.get("linked_license", "")),
        "configuration": str(ff.get("linked_configuration", "")),
    }


def parse_ffmpeg_from_cli(ffmpeg_bin: str) -> dict[str, Any] | None:
    try:
        res = subprocess.run(
            [ffmpeg_bin, "-version"],
            capture_output=True,
            text=True,
            timeout=10,
            check=False,
        )
    except (OSError, subprocess.TimeoutExpired):
        return None
    if res.returncode != 0:
        return None
    version = ""
    config = ""
    for line in res.stdout.splitlines():
        if line.startswith("ffmpeg version "):
            parts = line.split()
            if len(parts) >= 3:
                version = parts[2]
        elif line.startswith("configuration:"):
            config = line.split(":", 1)[1].strip()
    if not version and not config:
        return None
    return {
        "source": "ffmpeg_cli",
        "version": version,
        "license_string": "",
        "configuration": config,
    }


def normalize_so_stem(filename: str) -> str:
    base = filename
    if ".so" in base:
        base = base.split(".so", 1)[0]
    if base.startswith("lib"):
        base = base[3:]
    return base


def classify_ffmpeg_flags(
    configuration: str,
    license_string: str = "",
    staged_libs: list[dict[str, Any]] | None = None,
) -> dict[str, Any]:
    tokens = configuration.split()
    enable_gpl = "--enable-gpl" in tokens
    enable_version3 = "--enable-version3" in tokens
    enable_nonfree = "--enable-nonfree" in tokens

    lic_low = license_string.lower()
    if "nonfree" in lic_low or "unredistributable" in lic_low:
        enable_nonfree = True
    if "gpl version 3" in lic_low and "lgpl" not in lic_low:
        enable_gpl = True
        enable_version3 = True
    elif "gpl version 2" in lic_low and "lgpl" not in lic_low:
        enable_gpl = True
    elif "lgpl version 3" in lic_low:
        enable_version3 = True

    gpl_triggers = sorted(t for t in tokens if t in GPL_FLAGS)
    version3_triggers = sorted(t for t in tokens if t in VERSION3_FLAGS)
    nonfree_triggers = sorted(t for t in tokens if t in NONFREE_FLAGS)

    # Also enforce license triggers from any actually staged shared libraries in stage/lib/.
    for lib in staged_libs or []:
        stem = normalize_so_stem(str(lib.get("filename", "")))
        if stem in NONFREE_SO_STEMS:
            nonfree_triggers.append(f"staged:{lib['filename']}")
        if stem in GPL_SO_STEMS:
            gpl_triggers.append(f"staged:{lib['filename']}")
        if stem in VERSION3_SO_STEMS:
            version3_triggers.append(f"staged:{lib['filename']}")

    gpl_triggers = sorted(set(gpl_triggers))
    version3_triggers = sorted(set(version3_triggers))
    nonfree_triggers = sorted(set(nonfree_triggers))

    effective_gpl = enable_gpl or bool(gpl_triggers)
    effective_version3 = enable_version3 or bool(version3_triggers)
    effective_nonfree = enable_nonfree or bool(nonfree_triggers)

    enabled_libs = sorted(
        t.removeprefix("--enable-")
        for t in tokens
        if t.startswith("--enable-lib")
        or t in {"--enable-zlib", "--enable-bzlib", "--enable-lzma", "--enable-gnutls", "--enable-openssl"}
    )

    if effective_nonfree:
        tier = "nonfree"
        effective_license = "NONFREE (unredistributable)"
    elif effective_gpl and effective_version3:
        tier = "gplv3"
        effective_license = "GPL-3.0-or-later"
    elif effective_gpl:
        tier = "gplv2"
        effective_license = "GPL-2.0-or-later"
    elif effective_version3:
        tier = "lgplv3"
        effective_license = "LGPL-3.0-or-later"
    else:
        tier = "lgplv2.1"
        effective_license = "LGPL-2.1-or-later"

    return {
        "tier": tier,
        "effective_license": effective_license,
        "enable_gpl": effective_gpl,
        "enable_version3": effective_version3,
        "enable_nonfree": effective_nonfree,
        "gpl_triggers": gpl_triggers,
        "version3_triggers": version3_triggers,
        "nonfree_triggers": nonfree_triggers,
        "enabled_libs": enabled_libs,
        "flags": tokens,
    }


def inspect_staged_libs(stage_dir: pathlib.Path | None) -> tuple[list[dict[str, Any]], list[str]]:
    if stage_dir is None:
        return [], []
    lib_dir = stage_dir / "lib"
    if not lib_dir.is_dir():
        return [], []
    entries: list[dict[str, Any]] = []
    unmapped: list[str] = []
    for path in sorted(lib_dir.iterdir(), key=lambda p: p.name):
        if not path.is_file():
            continue
        stem = normalize_so_stem(path.name)
        known = KNOWN_LIB_LICENSES.get(stem)
        if known is not None:
            component, lic = known
            mapped = True
        else:
            component = stem
            lic = "UNMAPPED — add explicit license entry in packaging/linux/audit-licenses.py"
            mapped = False
            unmapped.append(path.name)
        entries.append(
            {
                "filename": path.name,
                "component": component,
                "license": lic,
                "mapped": mapped,
                "sha256": sha256_file(path),
            }
        )
    return entries, unmapped


def inspect_fonts(repo_root: pathlib.Path) -> list[dict[str, str]]:
    fonts_dir = repo_root / "apps" / "text" / "fonts"
    if not fonts_dir.is_dir():
        return []
    entries: list[dict[str, str]] = []
    for path in sorted(fonts_dir.glob("*.ttf"), key=lambda p: p.name):
        if path.name.startswith("Noto-"):
            lic = "SIL Open Font License 1.1 (LICENSE-Noto-COLRv1.txt)"
        elif path.name.startswith("Liberation"):
            lic = "SIL Open Font License 1.1 (LICENSE-OFL-1.1.txt)"
        else:
            lic = "Unknown — update packaging/linux/audit-licenses.py"
        entries.append(
            {
                "file": f"apps/text/fonts/{path.name}",
                "license": lic,
                "sha256": sha256_file(path),
            }
        )
    return entries


def inspect_starter_library(repo_root: pathlib.Path) -> list[dict[str, str]]:
    index = repo_root / "packaging" / "library" / "index.json"
    if index.is_symlink() or not index.is_file():
        raise AuditError(f"missing or non-regular starter library index: {index}")
    fields = ("id", "title", "kind", "author", "source_page", "licence", "licence_page", "date_checked")
    try:
        data = json.loads(index.read_text(encoding="utf-8"))
        items = data["items"]
        if not isinstance(items, list) or not items:
            raise AuditError(f"starter library index has no items: {index}")
        return [{**{f: item[f] for f in fields}, "sha256": item["file"]["sha256"]} for item in items]
    except AuditError:
        raise
    except (OSError, UnicodeDecodeError, ValueError, KeyError, TypeError) as exc:
        raise AuditError(f"failed to parse starter library index {index}: {exc}") from exc


def inspect_vendored_packages(repo_root: pathlib.Path) -> dict[str, Any]:
    pure_vendor = repo_root / "pkg" / "vendor"
    blood_vendor = repo_root / "vendor" / "blood"
    pure_pkgs = sorted(
        p.name for p in pure_vendor.iterdir() if p.is_dir() and (p / "package.blood").is_file()
    ) if pure_vendor.is_dir() else []
    blood_pkgs = sorted(
        p.name for p in (blood_vendor / "pkg").iterdir() if p.is_dir() and (p / "package.blood").is_file()
    ) if (blood_vendor / "pkg").is_dir() else []
    commit_file = repo_root / "vendor" / "blood.commit"
    blood_commit = commit_file.read_text(encoding="utf-8").strip() if commit_file.is_file() else ""
    return {
        "blood_commit": blood_commit,
        "license": "MIT (plus embedded notices in BLOOD-THIRD-PARTY-NOTICES.md and UNICODE-LICENSE.txt)",
        "pkg_vendor_packages": pure_pkgs,
        "vendor_blood_packages": blood_pkgs,
    }


def validate_decision_file(repo_root: pathlib.Path, adr_filename: str) -> tuple[bool, str]:
    """Validates that `adr_filename` is a safe single filename inside `docs/adr/` and NOT the deferring doc."""
    if not adr_filename:
        return False, ""
    if (
        "/" in adr_filename
        or "\\" in adr_filename
        or ".." in adr_filename
        or "\x00" in adr_filename
        or adr_filename.startswith(".")
    ):
        return False, f"invalid decision filename `{adr_filename}` (must be a bare filename under docs/adr/)"
    if adr_filename == DEFERRING_LICENCE_ADR:
        return (
            False,
            f"`{DEFERRING_LICENCE_ADR}` defers the licensing decision; a distinct follow-up decision document is required",
        )
    adr_dir = (repo_root / "docs" / "adr").resolve()
    candidate_raw = adr_dir / adr_filename
    if candidate_raw.is_symlink():
        return False, f"decision file `docs/adr/{adr_filename}` must be a regular file, not a symlink"
    candidate = candidate_raw.resolve()
    if candidate.parent != adr_dir or not candidate.is_file():
        return False, f"decision file `docs/adr/{adr_filename}` does not exist"
    if candidate.name == DEFERRING_LICENCE_ADR:
        return (
            False,
            f"`{DEFERRING_LICENCE_ADR}` defers the licensing decision; a distinct follow-up decision document is required",
        )
    return True, ""


def evaluate_licensing_gate(
    ff_class: dict[str, Any],
    repo_root: pathlib.Path,
    adr_filename: str,
) -> dict[str, Any]:
    adr_decided, rejection_reason = validate_decision_file(repo_root, adr_filename)
    tier = ff_class["tier"]

    if tier == "nonfree":
        return {
            "status": "conflict_nonfree",
            "publish_allowed": False,
            "adr_file": "",
            "summary": (
                "CONFLICT: FFmpeg includes --enable-nonfree or a nonfree codec/library "
                f"({', '.join(ff_class['nonfree_triggers']) or 'nonfree'}). "
                "Nonfree FFmpeg binaries are not redistributable. Maintainer action required."
            ),
        }

    if tier in {"gplv2", "gplv3"}:
        if adr_decided and adr_filename == LGPL_ONLY_LICENCE_ADR:
            return {
                "status": "conflict_lgpl_policy",
                "publish_allowed": False,
                "adr_file": adr_filename,
                "summary": (
                    f"CONFLICT WITH docs/adr/{LGPL_ONLY_LICENCE_ADR}: "
                    f"FFmpeg build is {ff_class['effective_license']} "
                    f"(triggers: {', '.join(ff_class['gpl_triggers'] + ff_class['version3_triggers'])}), "
                    "but official releases require LGPL-only FFmpeg without --enable-gpl or GPL codecs."
                ),
            }
        if adr_decided:
            return {
                "status": "adr_decided",
                "publish_allowed": True,
                "adr_file": adr_filename,
                "summary": (
                    f"FFmpeg build is {ff_class['effective_license']} "
                    f"(triggers: {', '.join(ff_class['gpl_triggers'] + ff_class['version3_triggers'])}); "
                    f"distribution terms governed by docs/adr/{adr_filename}."
                ),
            }
        reason_note = f" ({rejection_reason})" if rejection_reason else ""
        return {
            "status": "conflict_adr_0004_pending",
            "publish_allowed": False,
            "adr_file": "",
            "summary": (
                "CONFLICT / PENDING MAINTAINER DECISION (docs/adr/0004-ffmpeg-packaging-and-licensing.md): "
                f"This FFmpeg build is {ff_class['effective_license']} "
                f"(triggers: {', '.join(ff_class['gpl_triggers'] + ff_class['version3_triggers'])}){reason_note}. "
                "A follow-up maintainer decision choosing Option A (GPL + corresponding source offer), "
                "Option B (LGPL + OpenH264 / hardware encoders), or Option C (hybrid LGPL decode + external ffmpeg encode) "
                "must be named in FFMPEG_LICENCE_ADR in .github/workflows/release-bundle.yml before public binary distribution."
            ),
        }

    if adr_decided:
        return {
            "status": "adr_decided",
            "publish_allowed": True,
            "adr_file": adr_filename,
            "summary": (
                f"FFmpeg build is {ff_class['effective_license']} (no GPL/nonfree flags); "
                f"distribution terms governed by docs/adr/{adr_filename}."
            ),
        }

    reason_note = f" ({rejection_reason})" if rejection_reason else ""
    return {
        "status": "lgpl_pending_adr_0004",
        "publish_allowed": False,
        "adr_file": "",
        "summary": (
            f"FFmpeg build is {ff_class['effective_license']} (no GPL/nonfree flags){reason_note}, "
            "but docs/adr/0004-ffmpeg-packaging-and-licensing.md still requires a follow-up maintainer decision "
            "named in FFMPEG_LICENCE_ADR before public binary publication."
        ),
    }


def render_markdown(manifest: dict[str, Any]) -> str:
    ff = manifest["ffmpeg"]
    gate = manifest["adr_0004"]
    lines: list[str] = [
        "# Zonda Linux Release License Manifest",
        "",
        "Complete license inventory of every component shipped in this Zonda Linux release bundle.",
        "",
        "## 1. FFmpeg Build & Distribution Licensing Status",
        "",
        f"- **Version:** `{ff['version'] or 'unknown'}`",
        f"- **Inspection source:** `{ff['source']}`",
        f"- **Effective license tier:** `{ff['classification']['effective_license']}` (`{ff['classification']['tier']}`)",
        f"- **GPL enabled (`--enable-gpl` / GPL libs):** `{ff['classification']['enable_gpl']}`",
        f"- **Version 3 enabled (`--enable-version3` / v3 libs):** `{ff['classification']['enable_version3']}`",
        f"- **Nonfree enabled (`--enable-nonfree` / nonfree libs):** `{ff['classification']['enable_nonfree']}`",
        f"- **Licensing gate status:** `{gate['status']}`",
        f"- **Maintainer note:** {gate['summary']}",
        "",
        "### Enabled FFmpeg External Libraries",
        "",
    ]
    if ff["classification"]["enabled_libs"]:
        for lib in ff["classification"]["enabled_libs"]:
            stem = lib.removeprefix("lib")
            comp, lic = KNOWN_LIB_LICENSES.get(
                stem,
                KNOWN_LIB_LICENSES.get(lib, (lib, "UNMAPPED — update packaging/linux/audit-licenses.py")),
            )
            lines.append(f"- `{lib}` ({comp}): {lic}")
    else:
        lines.append("- *(none parsed)*")

    lines.extend(
        [
            "",
            "### Exact FFmpeg Configure Flags",
            "",
            "```text",
            ff["configuration"] or "(unavailable)",
            "```",
            "",
            "## 2. Statically Linked Third-Party Components",
            "",
            f"- **HarfBuzz:** version `{manifest['harfbuzz']['version']}` (build `{manifest['harfbuzz']['build']}`), "
            f"Old MIT License (`COPYING`), patched via `tools/fetch-harfbuzz.patch` "
            f"(patch SHA-256: `{manifest['harfbuzz']['patch_sha256']}`, source tarball SHA-256: `{manifest['harfbuzz']['tar_sha256']}`).",
            f"- **wgpu-native:** `{manifest['wgpu_native']['tag']}`, Dual MIT OR Apache-2.0 "
            f"(static lib SHA-256: `{manifest['wgpu_native']['lib_sha256']}`).",
            f"- **Blood Toolchain / Runtime:** `{manifest['blood']['toolchain_version']}`, MIT License "
            f"(vendored commit `{manifest['vendored']['blood_commit']}`; notices in `BLOOD-LICENSE.txt`, "
            f"`BLOOD-THIRD-PARTY-NOTICES.md`, `UNICODE-LICENSE.txt`).",
            f"- **AppImage Type-2 Runtime (AppImage only):** `{manifest['appimage_runtime']['version'] or 'pinned'}`, "
            f"MIT License (SHA-256: `{manifest['appimage_runtime']['sha256']}`).",
            "",
            "## 3. Bundled Fonts",
            "",
        ]
    )
    for font in manifest["fonts"]:
        lines.append(f"- `{font['file']}` — {font['license']} (`sha256:{font['sha256']}`)")

    lines.extend(
        [
            "",
            "## 4. Vendored Blood Packages",
            "",
            f"- **`pkg/vendor/`:** {', '.join(f'`{p}`' for p in manifest['vendored']['pkg_vendor_packages'])}",
            f"- **`vendor/blood/pkg/`:** {', '.join(f'`{p}`' for p in manifest['vendored']['vendor_blood_packages'])}",
            f"- **License:** {manifest['vendored']['license']}",
            "",
            "## 5. Bundled Shared Libraries (`lib/`)",
            "",
        ]
    )
    if manifest["bundled_shared_libs"]:
        lines.append("| Library | Component | License | SHA-256 |")
        lines.append("| --- | --- | --- | --- |")
        for lib in manifest["bundled_shared_libs"]:
            lines.append(
                f"| `{lib['filename']}` | {lib['component']} | {lib['license']} | `{lib['sha256'][:16]}…` |"
            )
    else:
        lines.append("*(No staged `lib/` directory inspected in this run.)*")

    if manifest["unmapped_shared_libs"]:
        lines.extend(
            [
                "",
                "### Unmapped Bundled Shared Libraries",
                "",
                "The following staged shared libraries lack an explicit license mapping in `packaging/linux/audit-licenses.py`:",
                "",
            ]
        )
        for name in manifest["unmapped_shared_libs"]:
            lines.append(f"- `{name}`")

    lines.extend(
        [
            "",
            "## 6. Starter Library (`share/zonda-ui/library/`)",
            "",
        ]
    )
    for item in manifest["starter_library"]:
        lines.append(
            f"- {item['title']} ({item['kind']}) by {item['author']} — [{item['licence']}]({item['licence_page']}), "
            f"checked {item['date_checked']}, <{item['source_page']}> (`sha256:{item['sha256']}`)"
        )

    lines.extend(
        [
            "",
            "## 7. Included Notice Files (`share/doc/zonda-ui/`)",
            "",
            "- `LICENSE` — Zonda MIT License",
            "- `LICENSE-FFMPEG.txt` — FFmpeg LGPL License (when staged with `--ffmpeg-license`)",
            "- `THIRD-PARTY-NOTICES.md` — Zonda third-party notices (FFmpeg, fonts, HarfBuzz, wgpu-native, Blood, AppImage, Bloodshot, starter library)",
            "- `BLOOD-LICENSE.txt` — Blood MIT License",
            "- `BLOOD-THIRD-PARTY-NOTICES.md` — Blood runtime & vendored packages notices (MIT, Apache-2.0, BSD, Unicode, etc.)",
            "- `UNICODE-LICENSE.txt` — Unicode License V3",
            "- `LICENSE-OFL-1.1.txt` — SIL Open Font License 1.1 (Liberation Fonts)",
            "- `LICENSE-Noto-COLRv1.txt` — SIL Open Font License 1.1 (Noto Color Emoji)",
            "- `LICENSE-CC0-1.0.txt` — CC0 1.0 Universal (starter library)",
            "- `LICENSES-MANIFEST.md` / `LICENSES-MANIFEST.json` — This generated manifest",
            "- `FFMPEG-BUILD-INFO.txt` — Exact FFmpeg build flags and licensing gate status",
            "",
        ]
    )
    return "\n".join(lines)


def render_ffmpeg_info(manifest: dict[str, Any]) -> str:
    ff = manifest["ffmpeg"]
    gate = manifest["adr_0004"]
    return "\n".join(
        [
            f"ffmpeg_version={ff['version']}",
            f"inspection_source={ff['source']}",
            f"effective_license={ff['classification']['effective_license']}",
            f"license_tier={ff['classification']['tier']}",
            f"enable_gpl={str(ff['classification']['enable_gpl']).lower()}",
            f"enable_version3={str(ff['classification']['enable_version3']).lower()}",
            f"enable_nonfree={str(ff['classification']['enable_nonfree']).lower()}",
            f"enabled_libs={','.join(ff['classification']['enabled_libs'])}",
            f"adr_0004_status={gate['status']}",
            f"adr_0004_file={gate['adr_file']}",
            f"adr_0004_summary={gate['summary']}",
            f"configuration={ff['configuration']}",
            "",
        ]
    )


def build_manifest(
    repo_root: pathlib.Path,
    stage_dir: pathlib.Path | None,
    ffmpeg_config: str | None,
    ffmpeg_version: str | None,
    ffmpeg_license_str: str | None,
    ffmpeg_bin: str | None,
    zonda_bin: str | None,
    ffmpeg_licence_adr_override: str | None,
) -> dict[str, Any]:
    wf = parse_release_workflow(repo_root / ".github" / "workflows" / "release-bundle.yml")
    ci_ff = parse_ci_ffmpeg(repo_root / ".github" / "actions" / "setup" / "action.yml")

    ff_raw: dict[str, Any] | None = None
    if ffmpeg_config is not None:
        ff_raw = {
            "source": "explicit_cli_flag",
            "version": ffmpeg_version or ci_ff["version"],
            "license_string": ffmpeg_license_str or "",
            "configuration": ffmpeg_config,
        }
    elif zonda_bin:
        # Fail closed when --zonda-bin is explicitly requested: never silently fall back.
        ff_raw = parse_ffmpeg_from_zonda(zonda_bin)
    else:
        if ffmpeg_bin:
            ff_raw = parse_ffmpeg_from_cli(ffmpeg_bin)
        if ff_raw is None:
            ff_raw = {
                "source": "ci_setup_action (.github/actions/setup/action.yml)",
                "version": ci_ff["version"],
                "license_string": "",
                "configuration": ci_ff["configuration"],
            }

    bundled_libs, unmapped_libs = inspect_staged_libs(stage_dir)
    ff_class = classify_ffmpeg_flags(
        ff_raw["configuration"],
        ff_raw.get("license_string", ""),
        staged_libs=bundled_libs,
    )
    adr_file = (
        ffmpeg_licence_adr_override
        if ffmpeg_licence_adr_override is not None
        else wf["ffmpeg_licence_adr"]
    )
    gate_status = evaluate_licensing_gate(ff_class, repo_root, adr_file)

    hb_build = parse_shell_var(repo_root / "tools" / "fetch-harfbuzz", "BUILD")
    hb_version = hb_build.split("-", 1)[0] if hb_build else ""
    hb_patch = repo_root / "tools" / "fetch-harfbuzz.patch"

    return {
        "schema_version": 1,
        "ffmpeg": {
            "source": ff_raw["source"],
            "version": ff_raw["version"],
            "license_string": ff_raw.get("license_string", ""),
            "configuration": ff_raw["configuration"],
            "ci_pinned_version": ci_ff["version"],
            "ci_pinned_sha256": ci_ff["sha256"],
            "classification": ff_class,
        },
        "adr_0004": gate_status,
        "harfbuzz": {
            "version": hb_version,
            "build": hb_build,
            "license": "Old MIT License (HarfBuzz COPYING)",
            "tar_sha256": parse_shell_var(repo_root / "tools" / "fetch-harfbuzz", "TAR_SHA"),
            "patch_sha256": sha256_file(hb_patch) if hb_patch.is_file() else "",
        },
        "wgpu_native": {
            "tag": parse_shell_var(repo_root / "tools" / "fetch-wgpu", "TAG"),
            "license": "MIT OR Apache-2.0",
            "zip_sha256": parse_shell_var(repo_root / "tools" / "fetch-wgpu", "ZIP_SHA"),
            "lib_sha256": parse_shell_var(repo_root / "tools" / "fetch-wgpu", "LIB_SHA"),
        },
        "blood": {
            "toolchain_version": parse_shell_var(repo_root / "tools" / "fetch-toolchain", "VERSION"),
            "toolchain_sha256": parse_shell_var(repo_root / "tools" / "fetch-toolchain", "SHA"),
            "license": "MIT",
        },
        "appimage_runtime": {
            "version": wf["appimage_runtime_version"],
            "url": wf["appimage_runtime_url"],
            "sha256": wf["appimage_runtime_sha256"],
            "license": "MIT",
        },
        "fonts": inspect_fonts(repo_root),
        "starter_library": inspect_starter_library(repo_root),
        "vendored": inspect_vendored_packages(repo_root),
        "bundled_shared_libs": bundled_libs,
        "unmapped_shared_libs": unmapped_libs,
    }


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Audit and generate Zonda Linux release license manifest.")
    parser.add_argument("--repo-root", type=pathlib.Path, default=pathlib.Path(__file__).resolve().parents[2])
    parser.add_argument("--stage-dir", type=pathlib.Path, default=None)
    parser.add_argument("--out-dir", type=pathlib.Path, default=None)
    parser.add_argument("--zonda-bin", default=None, help="Staged zonda binary to query linked FFmpeg (fails closed)")
    parser.add_argument("--ffmpeg-bin", default="ffmpeg", help="Fallback ffmpeg CLI binary (empty string to skip)")
    parser.add_argument("--ffmpeg-config", default=None, help="Explicit FFmpeg configure flags string")
    parser.add_argument("--ffmpeg-version", default=None, help="Explicit FFmpeg version string (with --ffmpeg-config)")
    parser.add_argument("--ffmpeg-license", default=None, help="Explicit FFmpeg avutil_license() string")
    parser.add_argument("--ffmpeg-licence-adr", default=None, help="Override FFMPEG_LICENCE_ADR filename in docs/adr/")
    parser.add_argument(
        "--strict-publish",
        action="store_true",
        help="Exit non-zero (2) if the FFmpeg maintainer licensing decision is still pending",
    )
    parser.add_argument("--json", action="store_true", help="Print JSON manifest to stdout")
    args = parser.parse_args(argv)

    repo_root = args.repo_root.resolve()
    try:
        manifest = build_manifest(
            repo_root=repo_root,
            stage_dir=args.stage_dir.resolve() if args.stage_dir else None,
            ffmpeg_config=args.ffmpeg_config,
            ffmpeg_version=args.ffmpeg_version,
            ffmpeg_license_str=args.ffmpeg_license,
            ffmpeg_bin=args.ffmpeg_bin or None,
            zonda_bin=args.zonda_bin,
            ffmpeg_licence_adr_override=args.ffmpeg_licence_adr,
        )
    except AuditError as exc:
        print(f"license-audit: error: {exc}", file=sys.stderr)
        return 1

    md = render_markdown(manifest)
    ff_txt = render_ffmpeg_info(manifest)
    js = json.dumps(manifest, indent=2, sort_keys=True) + "\n"

    if args.out_dir:
        args.out_dir.mkdir(parents=True, exist_ok=True)
        for name, body in (
            ("LICENSES-MANIFEST.md", md),
            ("LICENSES-MANIFEST.json", js),
            ("FFMPEG-BUILD-INFO.txt", ff_txt),
        ):
            target = args.out_dir / name
            target.write_text(body, encoding="utf-8")
            target.chmod(0o644)

    if args.json:
        sys.stdout.write(js)
    else:
        gate = manifest["adr_0004"]
        ff = manifest["ffmpeg"]
        print(
            f"license-audit: FFmpeg {ff['version']} [{ff['classification']['effective_license']}] "
            f"(source: {ff['source']}, gate: {gate['status']})"
        )
        if manifest["unmapped_shared_libs"]:
            print(
                f"license-audit: warning: unmapped staged shared libraries: {', '.join(manifest['unmapped_shared_libs'])}",
                file=sys.stderr,
            )
        if not gate["publish_allowed"]:
            print(f"license-audit: {gate['summary']}", file=sys.stderr)

    status = manifest["adr_0004"]["status"]
    if status == "conflict_nonfree":
        return 1
    if args.strict_publish and not manifest["adr_0004"]["publish_allowed"]:
        return 2
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
