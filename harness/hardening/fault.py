"""Shared daemon runner, LD_PRELOAD fault-injector builder, and integrity helpers."""

import hashlib
import http.client
import json
import os
import shutil
import signal
import subprocess
import time

SECOND = 705_600_000  # 1 second in Zonda Flicks ticks
REPO_ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
FIXTURES_DIR = os.path.join(REPO_ROOT, "tests", "fixtures")
PRELOAD_SRC = os.path.join(os.path.dirname(__file__), "fault_preload.c")


class HardeningFailure(Exception):
    """Raised when a durability, crash-safety, or recovery invariant is violated."""


def expect(cond, message):
    if not cond:
        raise HardeningFailure(message)


def sha256_file(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        while True:
            chunk = f.read(65536)
            if not chunk:
                break
            h.update(chunk)
    return h.hexdigest()


def snapshot_tree_hashes(root, *, ignore_temp=False):
    """Returns `{rel_posix_path: sha256}` for all regular files under `root`."""
    out = {}
    if not os.path.isdir(root):
        return out
    for dirpath, dirnames, filenames in os.walk(root):
        dirnames.sort()
        filenames.sort()
        for name in filenames:
            if ignore_temp and name.startswith(".") and ".tmp." in name:
                continue
            full = os.path.join(dirpath, name)
            if os.path.islink(full) or not os.path.isfile(full):
                continue
            rel = os.path.relpath(full, root).replace(os.sep, "/")
            out[rel] = sha256_file(full)
    return out


def build_preload_so(scratch):
    """Compiles `fault_preload.c` once into `scratch` keyed by its SHA-256."""
    digest = sha256_file(PRELOAD_SRC)[:16]
    out_so = os.path.join(scratch, f"fault_preload_{digest}.so")
    if os.path.isfile(out_so):
        return out_so
    cc = shutil.which("cc") or shutil.which("gcc") or shutil.which("clang")
    expect(cc is not None, "no C compiler (cc/gcc/clang) found to build fault_preload.so")
    tmp_so = f"{out_so}.{os.getpid()}.tmp"
    cmd = [cc, "-shared", "-fPIC", "-O2", "-Wall", "-Wextra", "-Werror", PRELOAD_SRC, "-o", tmp_so, "-ldl", "-lpthread"]
    res = subprocess.run(cmd, capture_output=True, text=True)
    expect(res.returncode == 0, f"failed to build fault_preload.so:\n{res.stderr}")
    os.replace(tmp_so, out_so)
    return out_so


def parse_trace_log(path):
    """Parses `(seq, op, target_path)` tuples recorded by `fault_preload.so`."""
    events = []
    if not os.path.isfile(path):
        return events
    with open(path, "r", encoding="utf-8", errors="replace") as f:
        for line in f:
            parts = line.rstrip("\n").split(" ", 2)
            if len(parts) == 3 and parts[0].isdigit():
                events.append((int(parts[0]), parts[1], parts[2]))
    return events


class Client:
    """Minimal HTTP/1.1 client for `zondad`."""

    def __init__(self, port, token, timeout=60):
        self.port = port
        self.token = token
        self.timeout = timeout

    def post_text(self, path, body):
        conn = http.client.HTTPConnection("127.0.0.1", self.port, timeout=self.timeout)
        headers = {
            "Host": f"127.0.0.1:{self.port}",
            "Authorization": f"Bearer {self.token}",
            "Content-Type": "application/json",
        }
        try:
            conn.request("POST", path, json.dumps(body), headers)
            resp = conn.getresponse()
            return resp.status, resp.read().decode("utf-8", errors="replace")
        finally:
            conn.close()

    def post(self, path, body):
        status, text = self.post_text(path, body)
        return status, json.loads(text)

    def ok(self, path, body):
        status, ans = self.post(path, body)
        expect(status == 200, f"{path} answered {status}: {str(ans)[:400]}")
        return ans


class FaultDaemon:
    """Runs an isolated `zondad` with optional `LD_PRELOAD` fault injection."""

    def __init__(self, zondad_bin, folder, *, preload_so=None, scope_dir=None, arm_file=None,
                 log_path=None, kill_at=0, enospc_at=0, half_write=False, extra_env=None):
        self.program = os.path.abspath(zondad_bin)
        self.folder = os.path.abspath(folder)
        self.runtime = os.path.join(self.folder, "runtime")
        self.config = os.path.join(self.folder, "config")
        self.projects = os.path.join(self.folder, "projects")
        self.preload_so = preload_so
        self.scope_dir = os.path.abspath(scope_dir) if scope_dir else None
        self.arm_file = os.path.abspath(arm_file) if arm_file else None
        self.log_path = os.path.abspath(log_path) if log_path else None
        self.kill_at = kill_at
        self.enospc_at = enospc_at
        self.half_write = half_write
        self.extra_env = dict(extra_env or {})
        self.process = None
        self.log = None
        self.port = None
        self.token = None

    def __enter__(self):
        for d in (self.runtime, self.config, self.projects):
            os.makedirs(d, mode=0o700, exist_ok=True)
        self.log = open(os.path.join(self.folder, "daemon.log"), "wb")
        env = os.environ.copy()
        env.update(self.extra_env)
        if self.preload_so:
            env["LD_PRELOAD"] = self.preload_so
            env["ZONDA_FAULT_EXE"] = os.path.realpath(self.program)
            if self.scope_dir:
                env["ZONDA_FAULT_SCOPE_DIR"] = os.path.realpath(self.scope_dir)
            if self.arm_file:
                env["ZONDA_FAULT_ARM_FILE"] = self.arm_file
            if self.log_path:
                env["ZONDA_FAULT_LOG"] = self.log_path
            if self.kill_at > 0:
                env["ZONDA_FAULT_KILL_AT"] = str(self.kill_at)
            if self.enospc_at > 0:
                env["ZONDA_FAULT_ENOSPC_AT"] = str(self.enospc_at)
            if self.half_write:
                env["ZONDA_FAULT_HALF_WRITE"] = "1"
        self.process = subprocess.Popen(
            [self.program, "--runtime-dir", self.runtime, "--config-dir", self.config, "--projects-dir", self.projects],
            stdin=subprocess.DEVNULL,
            stdout=self.log,
            stderr=self.log,
            env=env,
        )
        try:
            deadline = time.monotonic() + 30.0
            disc = os.path.join(self.runtime, "daemon.json")
            while True:
                try:
                    with open(disc, "r", encoding="utf-8") as f:
                        found = json.load(f)
                    break
                except (FileNotFoundError, json.JSONDecodeError):
                    expect(self.process.poll() is None and time.monotonic() < deadline,
                           f"zondad did not start (rc={self.process.poll()}); see {self.folder}/daemon.log")
                    time.sleep(0.02)
            self.port = found["port"]
            self.token = found["token"]
        except BaseException:
            self.stop()
            raise
        return self

    def __exit__(self, *_):
        self.stop()

    def arm(self):
        if self.arm_file:
            with open(self.arm_file, "wb") as f:
                f.write(b"1")

    def disarm(self):
        if self.arm_file and os.path.exists(self.arm_file):
            os.unlink(self.arm_file)

    def client(self, timeout=60):
        return Client(self.port, self.token, timeout=timeout)

    def stop(self):
        if self.process is not None and self.process.poll() is None:
            self.process.send_signal(signal.SIGTERM)
            try:
                self.process.wait(10)
            except subprocess.TimeoutExpired:
                self.process.kill()
                self.process.wait()
        if self.log is not None and not self.log.closed:
            self.log.close()


def canonical_project_state(client, project_dir):
    """Captures the complete logical project state visible through `zondad`."""
    snap = client.ok("/v1/projects/snapshot", {"project_dir": project_dir})
    snaps = client.ok("/v1/projects/snapshots/list", {"project_dir": project_dir})["snapshots"]
    chats = client.ok("/v1/chats/list", {"project_dir": project_dir})
    return {
        "project": snap["project"],
        "revision": snap["revision"],
        "can_undo": snap["can_undo"],
        "can_redo": snap["can_redo"],
        "copy_docs": snap.get("copy_docs", {}),
        "missing_media": snap.get("missing_media", []),
        "snapshot_ids": [s["snapshot_id"] for s in snaps],
        "chat_ids": [t["id"] for t in chats.get("threads", [])],
        "unreadable_chats": chats.get("unreadable", []),
    }


def wait_export_done(client, project_dir, job_id, timeout=60.0):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        ans = client.ok("/v1/exports/get", {"project_dir": project_dir, "job_id": job_id})
        job = ans["job"]
        state = job["progress"]["state"]
        if state in ("completed", "failed", "cancelled"):
            return job
        time.sleep(0.03)
    raise HardeningFailure(f"export job {job_id} did not finish within {timeout}s")


def wait_chat_idle(client, project_dir, thread_id, timeout=30.0):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        ans = client.ok("/v1/chats/get", {"project_dir": project_dir, "thread_id": thread_id})
        turns = ans["thread"].get("turns", [])
        if turns and all(t["status"] != "running" for t in turns):
            return ans["thread"]
        time.sleep(0.03)
    raise HardeningFailure(f"chat thread {thread_id} did not finish within {timeout}s")


def seed_rich_project(client, project_dir, external_dir):
    """Creates a project with timed+static compositions, media, deliverables, and a Copy Doc."""
    os.makedirs(external_dir, exist_ok=True)
    src_mp4 = os.path.join(external_dir, "clip_a.mp4")
    src_png = os.path.join(external_dir, "quad.png")
    shutil.copy2(os.path.join(FIXTURES_DIR, "v1_bt709_quads.mp4"), src_mp4)
    shutil.copy2(os.path.join(FIXTURES_DIR, "a2_sample_quad.png"), src_png)

    client.ok("/v1/projects/new", {"name": "Hardening", "dir": project_dir})
    imp_vid = client.ok("/v1/projects/media/import", {
        "project_dir": project_dir, "source_path": src_mp4, "media_id": "media-vid",
    })["media"]
    client.ok("/v1/projects/media/import", {
        "project_dir": project_dir, "source_path": src_png, "media_id": "media-img",
    })
    vid_dur = imp_vid.get("duration") or SECOND
    clip_dur = min(vid_dur, SECOND // 2)
    tx = {
        "label": "Seed compositions and deliverables",
        "commands": [
            {
                "type": "create_composition",
                "composition": {
                    "id": "comp-timed",
                    "name": "Timed",
                    "body": {
                        "kind": "timed",
                        "timeline": {
                            "width": 64,
                            "height": 64,
                            "background": {"r": 0.0, "g": 0.0, "b": 0.0, "a": 1.0},
                            "frame_rate": {"num": 24, "den": 1},
                            "duration": clip_dur,
                            "tracks": [{
                                "id": "t0",
                                "name": "Video 1",
                                "kind": "video",
                                "visible": True,
                                "clips": [{
                                    "id": "c0",
                                    "name": "Clip 0",
                                    "media_id": "media-vid",
                                    "timeline_in": 0,
                                    "duration": clip_dur,
                                    "source_in": 0,
                                    "playback_rate": {"num": 1, "den": 1},
                                    "opacity": 1.0,
                                    "transform": {"x": 32.0, "y": 32.0, "scale_x": 1.0, "scale_y": 1.0, "rotation_deg": 0.0},
                                }],
                            }],
                        },
                    },
                },
            },
            {
                "type": "create_composition",
                "composition": {
                    "id": "comp-static",
                    "name": "Static",
                    "body": {
                        "kind": "static",
                        "pages": [{
                            "id": "p1",
                            "name": "Page 1",
                            "width": 64,
                            "height": 64,
                            "background": {"r": 0.1, "g": 0.2, "b": 0.3, "a": 1.0},
                            "layers": [{
                                "id": "l1",
                                "name": "Quad",
                                "visible": True,
                                "opacity": 1.0,
                                "transform": {"x": 0.0, "y": 0.0, "scale_x": 1.0, "scale_y": 1.0, "rotation_deg": 0.0},
                                "content": {"kind": "image", "media_id": "media-img"},
                            }],
                        }],
                    },
                },
            },
            {
                "type": "create_deliverable",
                "deliverable": {
                    "id": "deliv-mp4", "name": "Reel", "composition_id": "comp-timed",
                    "format": "mp4", "width": 64, "height": 64,
                },
            },
            {
                "type": "create_deliverable",
                "deliverable": {
                    "id": "deliv-png", "name": "Poster", "composition_id": "comp-static",
                    "format": "png", "width": 64, "height": 64,
                },
            },
            {
                "type": "create_deliverable",
                "deliverable": {
                    "id": "deliv-pdf", "name": "Deck", "composition_id": "comp-static",
                    "format": "pdf", "width": 64, "height": 64,
                },
            },
            {
                "type": "create_copy_doc",
                "deliverable_id": "deliv-png",
                "copy_doc": {"id": "cd-1", "title": "Brief", "path": "docs/brief.md"},
                "content": "# Brief\nInitial copy.\n",
            },
        ],
    }
    client.ok("/v1/projects/tx", {"project_dir": project_dir, "transaction": tx})
    return {"mp4": src_mp4, "png": src_png, "clip_dur": clip_dur}
