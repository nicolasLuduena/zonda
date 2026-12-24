"""Shared utilities for Phase 2 Ticket X2 tooling (`blood/tools/x2/`).

Design invariants:
- Never mutate tracked fixtures, `crates/`, or `tests/`.
- Never touch the user's live desktop or sound session (headless or isolated `tools/desk`).
- Track and terminate every spawned process strictly by exact PID (never `pkill`/`killall`).
"""

from __future__ import annotations

import hashlib
import json
import os
import pathlib
import shutil
import signal
import struct
import subprocess
import sys
import time
from typing import Any

X2_DIR = pathlib.Path(__file__).resolve().parent
TOOLS_DIR = X2_DIR.parent
BLOOD_DIR = TOOLS_DIR.parent
REPO_DIR = BLOOD_DIR.parent
HEAVY_BIN = TOOLS_DIR / "heavy"
BLOOD_BIN = TOOLS_DIR / "blood"
DESK_BIN = TOOLS_DIR / "desk"
GATE_BIN = TOOLS_DIR / "measure" / "gate"
COUNT_LINES_BIN = TOOLS_DIR / "count-lines"
MOCK_MEDIA_TOOL = X2_DIR / "mock_tools" / "mock_media_tool.py"
MOCK_ACP_LEFT_OUT = X2_DIR / "mock_tools" / "mock_acp_left_out.py"

TICKS_PER_SECOND = 705_600_000


def scratch_root() -> pathlib.Path:
    env_val = os.environ.get("ZONDA_HARNESS_SCRATCH")
    if env_val:
        return pathlib.Path(env_val).resolve()
    return (pathlib.Path.home() / ".cache" / "zonda" / "harness").resolve()


def cargo_target_dir(scratch: pathlib.Path | None = None) -> pathlib.Path:
    env_val = os.environ.get("CARGO_TARGET_DIR")
    if env_val:
        return pathlib.Path(env_val).resolve()
    root = scratch if scratch is not None else scratch_root()
    return (root / "target").resolve()


def sha256_file(path: pathlib.Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def run_cmd(
    cmd: list[str | pathlib.Path],
    *,
    cwd: pathlib.Path | None = None,
    env: dict[str, str] | None = None,
    timeout: float | None = None,
    check: bool = True,
) -> subprocess.CompletedProcess[str]:
    str_cmd = [str(c) for c in cmd]
    proc = subprocess.run(
        str_cmd,
        cwd=str(cwd) if cwd else None,
        env=env,
        timeout=timeout,
        check=False,
        capture_output=True,
        text=True,
    )
    if check and proc.returncode != 0:
        tail_out = proc.stdout[-1500:] if proc.stdout else ""
        tail_err = proc.stderr[-1500:] if proc.stderr else ""
        raise RuntimeError(
            f"command failed (rc={proc.returncode}): {' '.join(str_cmd)}\n"
            f"stdout:\n{tail_out}\nstderr:\n{tail_err}"
        )
    return proc


def find_rust_bins(profile: str = "debug") -> dict[str, pathlib.Path]:
    """Locate Rust binaries (`zonda-ui`, `zondad`, `zonda`, `zonda-mock-acp`)."""
    target = cargo_target_dir()
    names = ("zonda-ui", "zondad", "zonda", "zonda-mock-acp")
    found: dict[str, pathlib.Path] = {}
    for name in names:
        candidates = [
            target / profile / name,
            target / ("release" if profile == "debug" else "debug") / name,
        ]
        for cand in candidates:
            if cand.is_file() and os.access(cand, os.X_OK):
                found[name] = cand
                break
    return found


def ensure_rust_bins(
    needed: tuple[str, ...] = ("zonda-ui", "zondad", "zonda-mock-acp"),
    *,
    profile: str = "debug",
    allow_build: bool = True,
) -> dict[str, pathlib.Path]:
    """Ensure required Rust binaries exist, building via `blood/tools/heavy` if missing."""
    found = find_rust_bins(profile)
    missing = [n for n in needed if n not in found]
    if missing:
        if not allow_build:
            raise FileNotFoundError(f"missing Rust binaries: {', '.join(missing)}")
        pkg_map = {
            "zonda-ui": ("zonda-ui", "zonda-ui"),
            "zondad": ("zondad", "zondad"),
            "zonda": ("zonda-cli", "zonda"),
            "zonda-mock-acp": ("zonda-acp", "zonda-mock-acp"),
        }
        cmd: list[str | pathlib.Path] = [HEAVY_BIN, "cargo", "build", "--locked"]
        if profile == "release":
            cmd.append("--release")
        for name in missing:
            pkg, bin_name = pkg_map[name]
            cmd.extend(["-p", pkg, "--bin", bin_name])
        env = os.environ.copy()
        env["CARGO_TARGET_DIR"] = str(cargo_target_dir())
        run_cmd(cmd, cwd=REPO_DIR, env=env, timeout=1800)
        found = find_rust_bins(profile)
        still = [n for n in needed if n not in found]
        if still:
            raise RuntimeError(f"failed to locate Rust binaries after build: {', '.join(still)}")
    return found


def _newest_mtime(roots: list[pathlib.Path], exts: tuple[str, ...]) -> float:
    newest = 0.0
    for root in roots:
        if root.is_file():
            newest = max(newest, root.stat().st_mtime)
        elif root.is_dir():
            for p in root.rglob("*"):
                if p.is_file() and (not exts or p.suffix in exts):
                    try:
                        newest = max(newest, p.stat().st_mtime)
                    except OSError:
                        pass
    return newest


def ensure_blood_ui_bin(
    *,
    release: bool = False,
    allow_build: bool = True,
    bin_path: pathlib.Path | None = None,
) -> pathlib.Path:
    """Locate or build Blood's `zonda_ui.main` binary via `blood/tools/heavy`."""
    out = bin_path or (scratch_root() / "bin" / ("zonda_ui.release" if release else "zonda_ui.main"))
    if out.is_file() and os.access(out, os.X_OK):
        if not allow_build:
            return out
        src_mtime = _newest_mtime([BLOOD_DIR / "pkg", BLOOD_DIR / "apps"], (".blood", ".c", ".h"))
        if out.stat().st_mtime >= src_mtime:
            return out
    if allow_build:
        out.parent.mkdir(parents=True, exist_ok=True)
        cmd: list[str | pathlib.Path] = [HEAVY_BIN, BLOOD_BIN, "build", "zonda_ui.main"]
        if release:
            cmd.append("--release")
        cmd.extend(["-o", out])
        run_cmd(cmd, cwd=BLOOD_DIR, timeout=900)
    if not out.is_file():
        raise FileNotFoundError(f"Blood UI binary not found: {out}")
    return out


def ensure_blood_probe_bin(*, allow_build: bool = True) -> pathlib.Path:
    """Locate or build Blood's `probe_demo.main` (used for element-tree diffing)."""
    out = scratch_root() / "bin" / "probe_demo.main"
    if out.is_file() and os.access(out, os.X_OK):
        return out
    if not allow_build:
        raise FileNotFoundError(f"missing probe_demo.main at {out}")
    out.parent.mkdir(parents=True, exist_ok=True)
    run_cmd([HEAVY_BIN, BLOOD_BIN, "build", "probe_demo.main", "-o", out], cwd=BLOOD_DIR, timeout=600)
    return out


def read_daemon_pid(runtime_dir: pathlib.Path) -> int | None:
    info_path = runtime_dir / "daemon.json"
    if not info_path.is_file():
        return None
    try:
        data = json.loads(info_path.read_text(encoding="utf-8"))
        pid = data.get("pid")
        return int(pid) if isinstance(pid, int) and pid > 1 else None
    except Exception:
        return None


def pid_alive(pid: int) -> bool:
    if pid <= 1:
        return False
    try:
        os.kill(pid, 0)
        return True
    except ProcessLookupError:
        return False
    except PermissionError:
        return True


def stop_pid_exact(pid: int | None, timeout_s: float = 5.0) -> None:
    """Terminate a process strictly by exact PID (SIGTERM then SIGKILL)."""
    if pid is None or pid <= 1 or not pid_alive(pid):
        return
    try:
        os.kill(pid, signal.SIGTERM)
    except ProcessLookupError:
        return
    deadline = time.monotonic() + timeout_s
    while time.monotonic() < deadline:
        if not pid_alive(pid):
            return
        time.sleep(0.05)
    try:
        os.kill(pid, signal.SIGKILL)
    except ProcessLookupError:
        return


def stop_daemon_in_runtime(runtime_dir: pathlib.Path, timeout_s: float = 5.0) -> None:
    pid = read_daemon_pid(runtime_dir)
    stop_pid_exact(pid, timeout_s=timeout_s)


def validate_png(path: pathlib.Path) -> dict[str, Any]:
    """Validate PNG header, dimensions, and non-uniform pixel content."""
    if not path.is_file():
        return {"ok": False, "reason": "missing file", "path": str(path)}
    size = path.stat().st_size
    if size < 64:
        return {"ok": False, "reason": f"file too small ({size} bytes)", "path": str(path)}
    hdr = path.read_bytes()[:24]
    if hdr[:8] != b"\x89PNG\r\n\x1a\n" or hdr[12:16] != b"IHDR":
        return {"ok": False, "reason": "invalid PNG header", "path": str(path)}
    w, h = struct.unpack(">II", hdr[16:24])
    if w < 100 or h < 100:
        return {"ok": False, "reason": f"unexpected dimensions {w}x{h}", "width": w, "height": h}

    # Decode via ffmpeg to confirm non-corrupt pixel stream and non-blank frame.
    proc = subprocess.run(
        ["ffmpeg", "-nostdin", "-v", "error", "-i", str(path), "-f", "rawvideo", "-pix_fmt", "rgba", "-"],
        check=False,
        capture_output=True,
    )
    if proc.returncode != 0 or len(proc.stdout) < w * h * 4:
        return {"ok": False, "reason": "ffmpeg PNG decode failed", "width": w, "height": h}
    raw = proc.stdout
    step = max(1, (w * h) // 1000) * 4
    first = raw[:3]
    varied = sum(1 for i in range(0, len(raw) - 3, step) if raw[i : i + 3] != first)
    if varied < 10:
        return {
            "ok": False,
            "reason": f"uniform/blank screenshot (varied samples={varied})",
            "width": w,
            "height": h,
        }
    return {"ok": True, "width": w, "height": h, "bytes": size, "varied_samples": varied}


def compare_pngs(a: pathlib.Path, b: pathlib.Path) -> dict[str, Any]:
    """Compute pixel-diff stats between two PNG screenshots."""
    va = validate_png(a)
    vb = validate_png(b)
    if not va.get("ok") or not vb.get("ok"):
        return {"ok": False, "a": va, "b": vb}
    pa = subprocess.run(
        ["ffmpeg", "-nostdin", "-v", "error", "-i", str(a), "-f", "rawvideo", "-pix_fmt", "rgba", "-"],
        check=True,
        capture_output=True,
    ).stdout
    pb = subprocess.run(
        ["ffmpeg", "-nostdin", "-v", "error", "-i", str(b), "-f", "rawvideo", "-pix_fmt", "rgba", "-"],
        check=True,
        capture_output=True,
    ).stdout
    if (va["width"], va["height"]) != (vb["width"], vb["height"]) or len(pa) != len(pb):
        return {
            "ok": True,
            "same_size": False,
            "size_a": [va["width"], va["height"]],
            "size_b": [vb["width"], vb["height"]],
            "diff_fraction": 1.0,
        }
    total = va["width"] * va["height"]
    diff_px = 0
    max_ch = 0
    for i in range(0, len(pa), 4):
        d = max(
            abs(pa[i] - pb[i]),
            abs(pa[i + 1] - pb[i + 1]),
            abs(pa[i + 2] - pb[i + 2]),
        )
        if d > 4:
            diff_px += 1
        if d > max_ch:
            max_ch = d
    return {
        "ok": True,
        "same_size": True,
        "width": va["width"],
        "height": va["height"],
        "diff_pixels": diff_px,
        "total_pixels": total,
        "diff_fraction": round(diff_px / max(1, total), 6),
        "max_channel_diff": max_ch,
    }


def make_side_by_side_png(a: pathlib.Path, b: pathlib.Path, out: pathlib.Path) -> bool:
    """Stitch two PNGs side-by-side horizontally using ffmpeg (pads to matching height)."""
    if not a.is_file() or not b.is_file():
        return False
    out.parent.mkdir(parents=True, exist_ok=True)
    proc = subprocess.run(
        [
            "ffmpeg",
            "-nostdin",
            "-v",
            "error",
            "-y",
            "-i",
            str(a),
            "-i",
            str(b),
            "-filter_complex",
            "[0:v]pad=iw+8:ih:0:0:color=#222222[left];[left][1:v]hstack=inputs=2",
            str(out),
        ],
        check=False,
        capture_output=True,
    )
    return proc.returncode == 0 and out.is_file() and out.stat().st_size > 64


def extract_tree_keys(tree_path: pathlib.Path) -> set[str]:
    """Extract all element keys from a Rune/Blood `--tree` JSON dump."""
    if not tree_path.is_file():
        return set()
    data = json.loads(tree_path.read_text(encoding="utf-8"))
    keys: set[str] = set()

    def walk(node: Any) -> None:
        if isinstance(node, dict):
            k = node.get("key")
            if isinstance(k, str) and k:
                keys.add(k)
            for v in node.values():
                walk(v)
        elif isinstance(node, list):
            for item in node:
                walk(item)

    walk(data)
    return keys


def validate_project_dir(project_dir: pathlib.Path, may_be_empty: bool = False) -> dict[str, Any]:
    """Check `zonda.json` and `.zonda/` integrity (zero corrupt JSON or stray temp files).

    A project without compositions has no `compositions` key, in Rust too: `may_be_empty` allows that.
    """
    errors: list[str] = []
    zonda_json = project_dir / "zonda.json"
    if not zonda_json.is_file():
        return {"ok": False, "errors": [f"missing {zonda_json}"]}

    try:
        doc = json.loads(zonda_json.read_text(encoding="utf-8"))
    except Exception as exc:
        return {"ok": False, "errors": [f"corrupt zonda.json: {exc}"]}

    if not isinstance(doc, dict) or doc.get("schema_version") != 1:
        errors.append("zonda.json schema_version != 1")
    if not isinstance(doc.get("compositions", {} if may_be_empty else None), dict):
        errors.append("zonda.json missing compositions map")

    # Check referenced copied assets exist and are non-empty.
    for mid, item in (doc.get("media") or {}).items():
        if isinstance(item, dict) and item.get("storage") == "copied_asset":
            rel = item.get("asset_path", "")
            ap = project_dir / rel
            if not ap.is_file() or ap.stat().st_size == 0:
                errors.append(f"missing or empty media asset {mid}: {rel}")

    # Check referenced transcripts parse cleanly as JSON.
    for tid, item in (doc.get("transcripts") or {}).items():
        if isinstance(item, dict):
            rel = item.get("asset_path", "")
            tp = project_dir / rel
            if not tp.is_file():
                errors.append(f"missing transcript asset {tid}: {rel}")
            else:
                try:
                    tdoc = json.loads(tp.read_text(encoding="utf-8"))
                    if tdoc.get("schema_version") != 1 or not isinstance(tdoc.get("words"), list):
                        errors.append(f"invalid transcript schema in {rel}")
                except Exception as exc:
                    errors.append(f"corrupt transcript JSON {rel}: {exc}")

    # Check `.zonda/` internals: every JSON file must parse and no stray .tmp files left behind.
    internals = project_dir / ".zonda"
    tmp_files: list[str] = []
    if internals.is_dir():
        for p in internals.rglob("*"):
            if not p.is_file():
                continue
            rel = str(p.relative_to(project_dir))
            if p.name.endswith(".tmp") or ".tmp." in p.name:
                tmp_files.append(rel)
            elif p.suffix == ".json":
                try:
                    json.loads(p.read_text(encoding="utf-8"))
                except Exception as exc:
                    errors.append(f"corrupt internal JSON {rel}: {exc}")

    # Also check project root for stray atomic-write temp files.
    for p in project_dir.iterdir():
        if p.is_file() and (p.name.endswith(".tmp") or p.name.startswith(".zonda.json.")):
            tmp_files.append(p.name)

    if tmp_files:
        errors.append(f"leftover temp files: {', '.join(sorted(tmp_files)[:10])}")

    return {
        "ok": len(errors) == 0,
        "errors": errors,
        "title": doc.get("title"),
        "media_count": len(doc.get("media") or {}),
        "composition_count": len(doc.get("compositions") or {}),
        "deliverable_count": len(doc.get("deliverables") or {}),
        "transcript_count": len(doc.get("transcripts") or {}),
    }


def rust_round_trips(rust_bins: dict[str, pathlib.Path], projects_dir: pathlib.Path, scratch: pathlib.Path) -> dict[str, str]:
    """Frozen Rust opens a copy of every project, takes its history all the way back and forward again.

    Returns what is wrong with each project, "" when nothing is. `updated_at` may change.
    """
    shutil.rmtree(scratch, ignore_errors=True)
    shutil.copytree(projects_dir, scratch / "projects")
    runtime_dir = scratch / "runtime"
    env = {**os.environ, "ZONDA_DAEMON_BIN": str(rust_bins["zondad"])}
    for name in ("runtime", "config"):
        (scratch / name).mkdir(mode=0o700)
        env[f"ZONDA_{name.upper()}_DIR"] = str(scratch / name)

    def zonda(*args: str) -> bool:
        return subprocess.run([str(rust_bins["zonda"]), *args], env=env, capture_output=True, timeout=60).returncode == 0

    def steps(what: str, project: pathlib.Path) -> int:
        count = 0
        while zonda(what, "--project", str(project)):
            count += 1
        return count

    def content(project: pathlib.Path) -> Any:
        doc = json.loads((project / "zonda.json").read_text(encoding="utf-8"))
        doc.pop("updated_at", None)
        return doc

    found: dict[str, str] = {}
    try:
        for project in sorted((scratch / "projects").iterdir()):
            raw = (project / "zonda.json").read_bytes()
            found[project.name] = ""
            if not zonda("project", "open", str(project)):
                found[project.name] = "Rust refuses to open it"
            elif (project / "zonda.json").read_bytes() != raw:
                found[project.name] = "Rust writes it differently"
            else:
                left = content(project)
                ahead = steps("redo", project)
                newest = content(project)
                back = steps("undo", project)
                forward = steps("redo", project)
                same = back == forward and content(project) == newest
                for _ in range(ahead):
                    zonda("undo", "--project", str(project))
                if not same or content(project) != left:
                    found[project.name] = f"history: {back} back, {forward} forward, another project after it"
    finally:
        stop_daemon_in_runtime(runtime_dir, timeout_s=5.0)
    return found
