"""On-demand C helper builder cached under $ZONDA_BLOOD_CACHE/desk-bin."""

from __future__ import annotations

import fcntl
import hashlib
import os
import pathlib
import subprocess
import tempfile

HERE = pathlib.Path(__file__).resolve().parent


def cache_root() -> pathlib.Path:
    base = os.environ.get("ZONDA_BLOOD_CACHE")
    if base:
        return pathlib.Path(base)
    xdg = os.environ.get("XDG_CACHE_HOME")
    if xdg:
        return pathlib.Path(xdg) / "zonda"
    return pathlib.Path.home() / ".cache" / "zonda"


def pkg_config(libs: list[str]) -> list[str]:
    if not libs:
        return []
    r = subprocess.run(
        ["pkg-config", "--cflags", "--libs", *libs],
        check=True,
        capture_output=True,
        text=True,
    )
    return r.stdout.split()


def ensure_helper(
    name: str,
    sources: list[pathlib.Path],
    *,
    pkg_libs: list[str] | None = None,
    extra_flags: list[str] | None = None,
    protocols: list[pathlib.Path] | None = None,
) -> pathlib.Path:
    """Compile a C helper once into the shared cache, keyed by source hash."""
    h = hashlib.sha256()
    h.update(name.encode())
    for p in sources:
        h.update(p.name.encode())
        h.update(p.read_bytes())
    for p in protocols or []:
        h.update(p.name.encode())
        h.update(p.read_bytes())
    for flag in pkg_libs or []:
        h.update(flag.encode())
    for flag in extra_flags or []:
        h.update(flag.encode())
    digest = h.hexdigest()[:16]

    bin_dir = cache_root() / "desk-bin"
    bin_dir.mkdir(parents=True, exist_ok=True)
    target = bin_dir / f"{name}-{digest}"
    if target.is_file() and os.access(target, os.X_OK):
        return target

    lock_path = bin_dir / f"{name}.lock"
    with open(lock_path, "w") as lf:
        fcntl.flock(lf.fileno(), fcntl.LOCK_EX)
        if target.is_file() and os.access(target, os.X_OK):
            return target
        with tempfile.TemporaryDirectory(dir=bin_dir, prefix=f".{name}-") as td:
            tdir = pathlib.Path(td)
            gen_sources: list[pathlib.Path] = []
            include_flags: list[str] = []
            if protocols:
                include_flags.append(f"-I{tdir}")
                for xml in protocols:
                    stem = xml.stem
                    hdr = tdir / f"{stem}-client-protocol.h"
                    code = tdir / f"{stem}-protocol.c"
                    subprocess.run(
                        ["wayland-scanner", "client-header", str(xml), str(hdr)],
                        check=True,
                    )
                    subprocess.run(
                        ["wayland-scanner", "private-code", str(xml), str(code)],
                        check=True,
                    )
                    gen_sources.append(code)
            cc = os.environ.get("CC", "cc")
            out_tmp = tdir / name
            cmd = [
                cc,
                "-O2",
                "-Wall",
                "-Wextra",
                *include_flags,
                *[str(s) for s in sources],
                *[str(s) for s in gen_sources],
                *pkg_config(pkg_libs or []),
                *(extra_flags or []),
                "-o",
                str(out_tmp),
            ]
            subprocess.run(cmd, check=True)
            os.chmod(out_tmp, 0o755)
            os.replace(out_tmp, target)
    return target
