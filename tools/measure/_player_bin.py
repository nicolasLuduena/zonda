"""Shared helper to build/locate `out/player_check` for tools/measure/{bench,sync,latency}."""

from __future__ import annotations

import os
import pathlib
import subprocess


def ensure_player_check(repo_root: pathlib.Path) -> pathlib.Path:
    """Return an executable `player_check` binary, building it via `tools/build-bin` if needed."""
    override = os.environ.get("ZONDA_PLAYER_CHECK_BIN")
    if override:
        path = pathlib.Path(override).resolve()
        if not (path.is_file() and os.access(path, os.X_OK)):
            raise FileNotFoundError(f"ZONDA_PLAYER_CHECK_BIN is not an executable file: {path}")
        return path
    out = repo_root / "out" / "player_check"
    subprocess.run(
        [str(repo_root / "tools" / "build-bin"), "player_check.main", "-o", str(out)],
        cwd=str(repo_root),
        check=True,
    )
    return out
