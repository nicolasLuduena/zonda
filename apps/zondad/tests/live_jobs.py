#!/usr/bin/env python3
"""Runs local media jobs in a real Blood zondad.

    live_jobs.py ZONDAD [--pairs N] [--mock-acp MOCK_ACP] [--compare FROZEN_ZONDAD]

`blood test` checks the same rules against stand-ins. MOCK_ACP is the mock
agent of `apps/mock_acp`; with it, an agent makes pictures in a chat. FROZEN_ZONDAD is the daemon of
`crates/`; with it, cutouts and edits inside a mask are also asked of that one, on its own, which must
do and say the same. Everything happens in a temporary folder with a daemon of its own, which is
stopped at the end.
"""
import argparse, base64, concurrent.futures, contextlib, hashlib, http.client, json, os, pathlib, random, re, secrets, socket, struct, subprocess, sys, tempfile, threading, time, zlib

DRAW = r"""
import os, struct, sys, time, zlib
time.sleep(int.from_bytes(os.urandom(1), 'big') / 4000)
c = lambda t, d: struct.pack('>I', len(d)) + t + d + struct.pack('>I', zlib.crc32(t + d))
row = b'\0' + os.urandom(3) * 2
open(sys.argv[1], 'wb').write(b'\x89PNG\r\n\x1a\n' + c(b'IHDR', struct.pack('>IIBBBBB', 2, 2, 8, 2, 0, 0, 0)) + c(b'IDAT', zlib.compress(row * 2)) + c(b'IEND', b''))
"""
NAP = "import sys, time\nprint('ZONDA_PROGRESS:0.5', file=sys.stderr, flush=True)\ntime.sleep(60)\n"
LEAK = "import os, sys\nsys.stderr.write('bad key ' + os.environ['JOB_KEY'])\nsys.exit(3)\n"
# Leaves the mask it got as the edited picture, so that the project keeps it for us to compare.
MASK = "import shutil, sys\nshutil.copyfile(sys.argv[2], sys.argv[3])\n"
CUT = r"""
import struct, sys, zlib
c = lambda t, d: struct.pack('>I', len(d)) + t + d + struct.pack('>I', zlib.crc32(t + d))
w, h = struct.unpack('>II', open(sys.argv[1], 'rb').read()[16:24])
open(sys.argv[2], 'wb').write(b'\x89PNG\r\n\x1a\n' + c(b'IHDR', struct.pack('>IIBBBBB', w, h, 8, 6, 0, 0, 0)) + c(b'IDAT', zlib.compress((b'\0' + b'\1\2\3\0' * w) * h)) + c(b'IEND', b''))
"""
# Leaves what the prompt asks for, which is never what an edit should be.
ODD = r"""
import os, sys
out, what = sys.argv[2:4]
if what == 'exit': sys.exit('it broke')
if what == 'text': open(out, 'w').write('no picture')
if what == 'empty': open(out, 'w')
if what == 'gif': open(out, 'wb').write(b'GIF89a\x01\0\x01\0\0\0\0;')
if what == 'half': open(out, 'wb').write(open(sys.argv[1], 'rb').read()[:60])
if what == 'huge': open(out, 'wb').write(b'\x89PNG\r\n\x1a\n' + bytes(100000))
if what == 'link': os.symlink(sys.argv[1], out)
if what == 'spoil': os.chmod(sys.argv[1], 0o600); open(sys.argv[1], 'w').write('spoiled')
"""
# Says what it heard once the test lets it.
LISTEN = r"""
import os, sys, time
gate = sys.argv[2]
open(f"{gate}/pid-{os.getpid()}", "w").close()
while not os.path.exists(f"{gate}/go"): time.sleep(0.01)
print('{"result":{"language":"en"},"transcription":[{"offsets":{"from":100,"to":500},"text":" Hallo "}]}')
"""
KEY = "fake-not-a-real-secret-LIVE0000"

checks = 0
def check(ok, what, seen=""):
    global checks
    if not ok: raise SystemExit(f"FAILED: {what}\n  {seen}")
    checks += 1
    print(f"ok: {what}")


class Daemon:
    def __init__(self, port, token): self.port, self.token = port, token

    def ask(self, method, path, body=None, token=None):
        c = http.client.HTTPConnection("127.0.0.1", self.port, timeout=60)
        c.request(method, path, None if body is None else json.dumps(body), {"Host": f"127.0.0.1:{self.port}", "Authorization": f"Bearer {token or self.token}", "Content-Type": "application/json"})
        r = c.getresponse()
        text = r.read().decode()
        c.close()
        return r.status, json.loads(text) if text else None

    def post(self, path, body):
        status, answer = self.ask("POST", path, body)
        if status != 200: raise SystemExit(f"FAILED: {path} answered {status}: {answer}")
        return answer

    def tool(self, name, args, token=None, as_array=False):
        """Calls an MCP tool: its value, or the text of its refusal, or the status when it is not 200."""
        body = {"jsonrpc": "2.0", "id": "call-7", "method": "tools/call", "params": {"name": name, "arguments": args}}
        if as_array: body = ["2.0", "call-7", "tools/call", [name, args]]
        status, answer = self.ask("POST", "/v1/mcp", body, token)
        if status != 200: return status
        assert answer["id"] == "call-7" and answer["jsonrpc"] == "2.0", answer
        result = answer["result"]
        if result["isError"]: return result["content"][0]["text"]
        assert json.loads(result["content"][0]["text"]) == result["structuredContent"]
        return result["structuredContent"]


class Listener(threading.Thread):
    """Keeps every event of a project's WebSocket."""
    def __init__(self, daemon, project):
        super().__init__(daemon=True)
        self.heard = b""
        self.s = socket.create_connection(("127.0.0.1", daemon.port))
        key = base64.b64encode(os.urandom(16)).decode()
        self.s.sendall(f"GET /v1/ws?project={project} HTTP/1.1\r\nHost: 127.0.0.1:{daemon.port}\r\nAuthorization: Bearer {daemon.token}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: {key}\r\n\r\n".encode())
        while b'"hello"' not in self.heard: self.heard += self.s.recv(65536)
        self.start()

    def run(self):
        while True:
            try: got = self.s.recv(65536)
            except OSError: return
            if not got: return
            self.heard += got

    def close(self): self.s.shutdown(socket.SHUT_RDWR); self.join(); self.s.close()


def wait_for(what, seconds, test):
    until = time.monotonic() + seconds
    while time.monotonic() < until:
        got = test()
        if got: return got
        time.sleep(0.02)
    raise SystemExit(f"FAILED: waited {seconds} s for {what}")


def tool(root, plugins, name, script, kind="image_gen", args=("{output_path}",), extension="png"):
    (root / f"{name}.py").write_text(script)
    (plugins / f"{name}.json").write_text(json.dumps({
        "schema_version": 1, "id": f"live.{name}", "name": name, "version": "1.0.0", "kind": kind, "output_format": "binary_artifact",
        "backend": {"type": "subprocess", "binary": "/usr/bin/python3", "args_template": [str(root / f"{name}.py"), *args], "env": {"JOB_KEY": "${secret:JOB_KEY}"}, "timeout_ms": 90000, "max_output_bytes": 100000, **({"output_extension": extension} if extension else {})},
    }))


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("zondad", type=os.path.abspath)
    parser.add_argument("--pairs", type=int, default=40)
    parser.add_argument("--mock-acp", type=os.path.abspath)
    parser.add_argument("--compare", type=os.path.abspath)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="zonda-live-jobs-") as tmp:
        root = pathlib.Path(tmp).resolve()
        config, run = root / "config", root / "run"
        plugins = config / "plugins"
        plugins.mkdir(parents=True)
        config.chmod(0o700)
        for name, script in [("draw", DRAW), ("nap", NAP), ("leak", LEAK)]: tool(root, plugins, name, script)
        tool(root, plugins, "mask", MASK, "inpaint_edit", ["{input_path}", "{mask_path}", "{output_path}", "{prompt}", "{mode}", "--seed", "{seed}"])
        tool(root, plugins, "odd", ODD, "inpaint_edit", ["{input_path}", "{output_path}", "{prompt}"])
        tool(root, plugins, "plain", MASK, "inpaint_edit", ["{input_path}", "{mask_path}", "{output_path}"], None)
        tool(root, plugins, "slow", NAP, "inpaint_edit", ["{mask_path}", "{output_path}"])
        tool(root, plugins, "cut", CUT, "matte_segment", ["{input_path}", "{output_path}", "--hint", "{hint_json}", "{apply_mode}"])
        env = {"PATH": "/usr/bin", "HOME": tmp}
        log = open(root / "log", "w+")
        process = subprocess.Popen([args.zondad, "--runtime-dir", run, "--config-dir", config, "--projects-dir", root / "projects"], env=env, stdout=log, stderr=log)
        try:
            def found(path): return path.exists() and json.loads(path.read_text())
            seen = wait_for("daemon.json", 30, lambda: found(run / "daemon.json"))
            d = Daemon(seen["port"], seen["token"])
            d.post("/v1/secrets/set", {"key": "JOB_KEY", "value": KEY + "\n"})
            provenance(d, root, config, args.pairs)
            agents(d, root, config)
            pictures(d, root, config)
            with alone(args.compare, root, config, env, log) as frozen: masks(d, frozen, root, config)
            if args.mock_acp:
                turns(d, root, args.mock_acp)
                mask_turns(d, root, args.mock_acp)
            leaks(d, root, config)
            transcripts(d, root, config, process)
        finally:
            process.terminate()
            code = process.wait(30)
    check(code == 0, "the daemon stopped cleanly", code)
    print(f"{checks} checks passed")


def new_project(d, root, name):
    return d.post("/v1/projects/new", {"name": name, "dir": str(root / "projects" / name)})["project_dir"]


def start(d, project, config, name, prompt="p"):
    return d.post("/v1/media-jobs/start", {"project_dir": project, "config_dir": str(config), "tool_id": f"live.{name}", "params": {"prompt": prompt}})["job"]["job_id"]


def start_as_agent(d, project, name, prompt="p"):
    started = d.tool("run_media_tool", {"project_dir": project, "tool_name": "start_media_job", "args": {"tool_id": f"live.{name}", "params": {"prompt": prompt}}})
    assert isinstance(started, dict), started
    return started["job"]["job_id"]


def state(d, project, job): return d.post("/v1/media-jobs/get", {"project_dir": project, "job_id": job})["job"]["state"]


def ended(d, project, job): return wait_for(f"{job} to end", 60, lambda: (s := state(d, project, job))["state"] in ("succeeded", "failed", "cancelled") and s)


def provenance(d, root, config, pairs):
    project = new_project(d, root, "race")
    listener = Listener(d, project)
    # A long record takes longer to read and send, which leaves more room for the race.
    prompt = "long prompt " * 300
    def user(_): return ended(d, project, start(d, project, config, "draw", prompt))
    def agent(_): return ended(d, project, start_as_agent(d, project, "draw", prompt))
    with concurrent.futures.ThreadPoolExecutor(4) as users, concurrent.futures.ThreadPoolExecutor(4) as others:
        # `map` starts the jobs, `list` waits for them.
        both = users.map(user, range(pairs)), others.map(agent, range(pairs))
        ends = [list(side) for side in both]
    made = {s["asset_id"] for side in ends for s in side if s["state"] == "succeeded"}
    check(len(made) == 2 * pairs, f"{pairs} jobs of a user and {pairs} of an agent at once all succeeded", ends)
    held = json.loads(pathlib.Path(project, "zonda.json").read_text())
    kept = set(held["ext"]["zonda.media_provenance"]["entries"])
    print(f"   {len(made - kept)} of {len(made)} records of provenance lost")
    check(made == kept, "every asset has its record of provenance", sorted(made ^ kept))
    listener.close()


def agents(d, root, config):
    project, other = new_project(d, root, "agent"), new_project(d, root, "other")
    earlier = start_as_agent(d, project, "draw")
    ended(d, project, earlier)
    job = start(d, project, config, "nap")
    wait_for("progress", 30, lambda: state(d, project, job).get("progress") == 0.5)

    one = d.tool("media_job_status", {"project_dir": project, "job_id": job})
    check(one["project_dir"] == project and one["job"]["job_id"] == job and one["job"]["state"]["state"] == "running", "media_job_status shows a job", one)
    listed = d.tool("media_job_status", {"project_dir": project})
    check([j["job_id"] for j in listed["jobs"]] == [job, earlier], "media_job_status lists the jobs, the latest first", listed)
    for name in ("media_job_status", "media_job_cancel"):
        said = d.tool(name, {"project_dir": other, "job_id": job})
        check(said == f"AgentHost rejected operation: media job `{job}` not found", f"{name} does not find it in another project", said)
        said = d.tool(name, {"project_dir": project, "job_id": job, "x": 1})
        check(said == "unexpected argument `x`", f"{name} is strict", said)
        said = d.tool(name, {"project_dir": project, "job_id": job}, token=secrets.token_hex(32))
        check(said == 401, f"{name} tells nothing without a good token", said)

    gone = {"project_dir": project, "confirm_title": "agent"}
    refusal = f"AgentHost rejected operation: project `{project}` is currently active and cannot be deleted: project has an active media job"
    said = d.tool("delete_project", gone)
    check(said == refusal, "delete_project waits for the job", said)
    check(d.tool("delete_project", gone, as_array=True) == 400, "no request in the form of an array gets past that")
    check(d.tool("delete_project", gone, token=secrets.token_hex(32)) == 401, "delete_project tells nothing without a good token")
    check(os.path.exists(project), "the project is still there")
    check(state(d, project, job)["state"] == "running", "the job still runs")

    answer = d.tool("media_job_cancel", {"project_dir": project, "job_id": job})
    check(answer["cancelled"] is True and answer["job_id"] == job and answer["project_dir"] == project, "media_job_cancel cancels a job", answer)
    check(ended(d, project, job) == {"state": "cancelled"}, "and it ends as cancelled")
    check(d.tool("media_job_cancel", {"project_dir": project, "job_id": job})["cancelled"] is False, "a second cancel does nothing")
    said = d.tool("delete_project", gone)
    check(isinstance(said, dict) and not os.path.exists(project), "after that the project can be deleted at once", said)


def pictures(d, root, config):
    project = new_project(d, root, "pictures")
    made = d.tool("generate_image", {"project_dir": project, "tool_id": "live.draw", "prompt": "p"})
    check(isinstance(made, dict) and os.path.exists(os.path.join(project, made["relative_path"])), "generate_image answers with the picture", made)
    typed = d.post("/v1/media-jobs/image-gen", {"project_dir": project, "config_dir": str(config), "request": {"tool_id": "live.draw", "prompt": "p"}})["job"]["job_id"]
    check(ended(d, project, typed)["state"] == "succeeded", "the route starts a job too", typed)

    with concurrent.futures.ThreadPoolExecutor(1) as agent:
        call = agent.submit(d.tool, "run_media_tool", {"project_dir": project, "tool_name": "image_gen", "args": {"tool_id": "live.nap", "prompt": "p"}})
        def napping(): return [j["job_id"] for j in d.post("/v1/media-jobs/list", {"project_dir": project})["jobs"] if j["state"]["state"] == "running"]
        [job] = wait_for("the nap", 30, napping)
        edit = {"label": "Keep going", "commands": [{"type": "set_project_ext", "namespace": "live.test", "value": 1}]}
        began = time.monotonic()
        d.post("/v1/projects/tx", {"project_dir": project, "transaction": edit})
        check(not call.done() and time.monotonic() - began < 20, "the project can be edited while an agent waits for its picture")
        d.post("/v1/media-jobs/cancel", {"project_dir": project, "job_id": job})
        said = call.result(30)
    check(said == "AgentHost rejected operation: invalid media tool request: media job was cancelled", "and the agent hears that the job was cancelled", said)


@contextlib.contextmanager
def alone(program, root, config, env, log):
    """The frozen daemon, on its own, or None without one."""
    if not program:
        yield None
        return
    process = subprocess.Popen([program, "--runtime-dir", root / "alone", "--config-dir", config, "--projects-dir", root / "projects"], env=env, stdout=log, stderr=log)
    try:
        path = root / "alone" / "daemon.json"
        seen = wait_for("the frozen daemon", 30, lambda: path.exists() and json.loads(path.read_text()))
        yield Daemon(seen["port"], seen["token"])
    finally:
        process.terminate()
        process.wait(30)


def png(width, height, color, row):
    c = lambda t, b: struct.pack(">I", len(b)) + t + b + struct.pack(">I", zlib.crc32(t + b))
    return b"\x89PNG\r\n\x1a\n" + c(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, color, 0, 0, 0)) + c(b"IDAT", zlib.compress((b"\0" + row) * height)) + c(b"IEND", b"")


def pixels(data):
    """The header of a grayscale PNG and its pixels: how well they are packed is up to the packer."""
    at, head, body = 8, b"", b""
    while at < len(data):
        size, name = struct.unpack(">I4s", data[at:at + 8])
        if name == b"IHDR": head = data[at + 8:at + 8 + size]
        if name == b"IDAT": body += data[at + 8:at + 8 + size]
        at += size + 12
    width, height, *rest = struct.unpack(">IIBBBBB", head)
    assert rest == [8, 0, 0, 0, 0], head
    raw, rows, above = zlib.decompress(body), [], bytes(width)
    assert len(raw) == (width + 1) * height
    for y in range(height):
        kind, row = raw[y * (width + 1)], bytearray(raw[y * (width + 1) + 1:(y + 1) * (width + 1)])
        for x in range(width):
            a, b, c = row[x - 1] if x else 0, above[x], above[x - 1] if x else 0
            near = min((abs(b - c), 0, a), (abs(a - c), 1, b), (abs(a + b - 2 * c), 2, c))[2]
            row[x] = (row[x] + [0, a, b, (a + b) // 2, near][kind]) & 255
        rows.append(bytes(row))
        above = row
    return head, rows


WIDTH, HEIGHT = 257, 131
def photo_project(d, root, name):
    """A project with the picture `photo` on the layer `pic` and, locked, on the layer `held`."""
    folder = pathlib.Path(new_project(d, root, name))
    (folder / "assets").mkdir(exist_ok=True)
    (folder / ".zonda" / "cache").mkdir(parents=True, exist_ok=True)
    photo = png(WIDTH, HEIGHT, 2, b"\x20\x80\xf0" * WIDTH)
    (folder / "assets" / "photo.png").write_bytes(photo)
    (folder / ".zonda" / "cache" / "mine.png").write_bytes(png(WIDTH, HEIGHT, 0, (b"\xff\0" * WIDTH)[:WIDTH]))
    (folder / ".zonda" / "cache" / "small.png").write_bytes(png(8, 8, 0, b"\xff" * 8))
    media = {"id": "photo", "kind": "image", "storage": "copied_asset", "asset_path": "assets/photo.png", "sha256": hashlib.sha256(photo).hexdigest(), "size_bytes": len(photo), "width": WIDTH, "height": HEIGHT}
    def layer(id, locked): return {"id": id, "name": id, "visible": True, "locked": locked, "opacity": 0.5, "transform": {"x": 9.5, "y": 7, "scale_x": 2, "scale_y": 0.5, "rotation_deg": 30}, "content": {"kind": "image", "media_id": "photo"}}
    page = {"id": "page-1", "name": "One", "width": 640, "height": 480, "background": {"r": 1, "g": 1, "b": 1, "a": 1}, "layers": [layer("pic", False), layer("held", True)]}
    file = folder / "zonda.json"
    project = json.loads(file.read_text())
    project.setdefault("media", {})["photo"] = media
    project.setdefault("compositions", {})["still"] = {"id": "still", "name": "Still", "body": {"kind": "static", "pages": [page]}}
    file.write_text(json.dumps(project))
    return str(folder)


def plain(value, project):
    """`value` as text, without what chance, the clock or the place of the project put in it."""
    text = json.dumps(value, sort_keys=True).replace(project, "PROJECT")
    text = re.sub(r"media-job-\d+", "JOB", re.sub(r"gen-live-(\w+)-1-[0-9a-f]{8}", r"gen-live-\1", text))
    return re.sub(r"\d{4}-\d\d-\d\dT[0-9:.]+Z", "TIME", re.sub(r"-inpaint-1-[0-9a-f]{8}", "-inpaint", text))


def masks(d, frozen, root, config):
    # Without the frozen daemon only what does not compare is checked.
    both = [(d, photo_project(d, root, "masks"))] + ([(frozen, photo_project(frozen, root, "masks-frozen"))] if frozen else [])
    def same(answers): return all(a == answers[0] for a in answers)
    dice = random.Random(7)
    def strokes(n, points, radius): return {"kind": "brush_strokes", "strokes": [{"radius": radius * (1 + dice.random()), "points": [{"x": dice.random(), "y": dice.random()} for _ in range(points)]} for _ in range(n)]}
    whole = {"kind": "normalized_rects", "rects": [{"x": 0.1, "y": 0.25, "width": 0.33, "height": 0.5}]}
    drawn = [
        whole, {"kind": "normalized_rects", "rects": [{"x": x / 7, "y": x / 9, "width": 0.1, "height": 1 / 3} for x in range(6)]},
        strokes(1, 1, 0.1), strokes(1, 2, 0.02), strokes(3, 12, 0.004), strokes(20, 40, 0.001), strokes(2, 3, 0.12), {"kind": "cache_mask_path", "path": ".zonda/cache/mine.png"},
    ]
    kept, modes = [[] for _ in both], ["import_only", "replace_layer_asset", "add_layer_above"]
    for n, mask in enumerate(drawn):
        ask = {"layer_id": "pic", "mask": mask, "apply_mode": modes[n % 3]}
        if n % 2: ask |= {"prompt": " a red hat ", "seed": 2**63 + n}
        ends = []
        for side, (daemon, project) in enumerate(both):
            job = daemon.post("/v1/media-jobs/inpaint", {"project_dir": project, "config_dir": str(config), "request": ask})["job"]["job_id"]
            end = ended(daemon, project, job)
            if end["state"] != "succeeded": raise SystemExit(f"FAILED: mask {n}: {end}")
            kept[side].append(pathlib.Path(project, end["relative_path"]).read_bytes())
    read = [[pixels(data) for data in side] for side in kept]
    check(same(read) and all(len(set(b"".join(rows))) == 2 for _, rows in read[0][:-1]), f"{len(drawn)} masks have the right pixels", [len(set(b"".join(rows))) for _, rows in read[0]])
    check(same([side[-1] for side in kept]) and kept[0][-1] == pathlib.Path(both[0][1], ".zonda/cache/mine.png").read_bytes(), "and an uploaded one is the same file")

    cuts = [({"layer_id": "pic", "apply_mode": mode, "foreground_hint": hint} if hint else {"layer_id": "pic", "apply_mode": mode}) for mode, hint in zip(modes, [None, {"kind": "point", "x": 0.3, "y": 1}, {"kind": "box", "x": 0.1, "y": 0.2, "width": 0.5, "height": 0.5}])]
    answers = [[daemon.tool("matte_segment", {"project_dir": project, **ask}) for ask in cuts] for daemon, project in both]
    seen = [plain(a, project) for a, (_, project) in zip(answers, both)]
    check(same(seen) and '"created_layer_id": "pic-cutout"' in seen[0], "matte_segment answers with the new layer", seen)
    saved = []
    for _, project in both:
        text = pathlib.Path(project, "zonda.json").read_text()
        held = json.loads(text)
        assert '"mask_path"' not in text and "hint_json" not in text and project not in text
        records = held["ext"]["zonda.media_provenance"]["entries"]
        for id, item in [*held["media"].items(), *records.items()]:
            if id.startswith("gen-live-mask"): item.update(sha256="", asset_sha256="", size_bytes=0)
        # Their ids are partly chance, and so is their order.
        held["media"] = sorted(plain(item, project) for item in held["media"].values())
        held["ext"]["zonda.media_provenance"]["entries"] = sorted(plain(item, project) for item in records.values())
        saved.append(plain(held, project).replace("masks-frozen", "masks"))
    at = next((i for i, (a, b) in enumerate(zip(saved[0], saved[-1])) if a != b), 0)
    check(same(saved) and saved[0].count("pic-cutout") > 0, "the project holds the layers and the record of what was made", [text[max(at - 200, 0):at + 200] for text in saved])
    left = [str(p) for _, project in both for sub in ("inpaint_masks", "media_jobs") for p in pathlib.Path(project, ".zonda/cache", sub).glob("*")]
    check(not left, "no mask or other temporary file is left", left)

    def odd_ends(daemon, project):
        photo = pathlib.Path(project, "assets", "photo.png")
        before = photo.read_bytes(), sorted(p.name for p in photo.parent.iterdir())
        asks = [{"tool_id": "live.odd", "prompt": what} for what in ("exit", "text", "empty", "gif", "half", "huge", "link", "spoil", "none")]
        jobs = [daemon.post("/v1/media-jobs/inpaint", {"project_dir": project, "config_dir": str(config), "request": {"asset_id": "photo", "mask": whole, **ask}})["job"]["job_id"] for ask in asks[:5]]
        ends = [ended(daemon, project, job) for job in jobs]
        jobs = [daemon.post("/v1/media-jobs/inpaint", {"project_dir": project, "config_dir": str(config), "request": {"asset_id": "photo", "mask": whole, **ask}})["job"]["job_id"] for ask in asks[5:]]
        ends += [ended(daemon, project, job) for job in jobs]
        assert (photo.read_bytes(), sorted(p.name for p in photo.parent.iterdir())) == before, ends
        return [re.sub(r"artifact-[0-9a-f-]+", "artifact", plain(end, project)).replace(" (os error 2)", "") for end in ends]
    unnamed = [plain(ended(daemon, project, daemon.post("/v1/media-jobs/inpaint", {"project_dir": project, "config_dir": str(config), "request": {"asset_id": "photo", "mask": whole, "tool_id": "live.plain"}})["job"]["job_id"]), project) for daemon, project in both]
    check(same(unnamed) and "gen-live-plain.bin" in unnamed[0], "a tool that names no extension leaves a .bin file", unnamed)
    ends = [odd_ends(*side) for side in both]
    check(same(ends) and all('"failed"' in end for end in ends[0]), f"{len(ends[0])} programs that do not leave a picture fail, and no file changes", "\n  ".join(map("\n  ".join, zip(*ends))))

    link = [pathlib.Path(project, ".zonda/cache/link.png") for _, project in both]
    for path in link: path.symlink_to(path.with_name("mine.png"))
    for _, project in both: os.mkfifo(pathlib.Path(project, ".zonda/cache/pipe.png"))
    def cached(name): return {"asset_id": "photo", "mask": {"kind": "cache_mask_path", "path": name}}
    bad_edits = [
        {}, {"mask": whole}, {"asset_id": "photo"}, {"asset_id": "gone", "mask": whole}, {"layer_id": "gone", "mask": whole}, {"layer_id": "held", "mask": whole, "apply_mode": "replace_layer_asset"},
        {"asset_id": "photo", "mask": whole, "apply_mode": "add_layer_above"}, {"asset_id": "photo", "mask": whole, "tool_id": "live.cut"}, {"asset_id": "photo", "mask": whole, "tool_id": "none"},
        {"asset_id": "photo", "mask": whole, "tool_id": "a b"}, {"asset_id": "../photo", "mask": whole}, {"asset_id": "photo", "mask": whole, "prompt": "x" * 4097}, {"asset_id": "photo", "mask": whole, "x": 1},
        {"asset_id": "photo", "mask": {"kind": "normalized_rects", "rects": []}}, {"asset_id": "photo", "mask": {"kind": "normalized_rects", "rects": [{"x": 0.5, "y": 0, "width": 0.6, "height": 1}]}},
        *map(cached, [".zonda/cache/small.png", ".zonda/cache/link.png", ".zonda/cache/pipe.png", ".zonda/cache/none.png", ".zonda/cache/../../zonda.json", "assets/photo.png", "/etc/hostname", ".zonda/cache/a.txt"]),
    ]
    bad_cuts = [
        {}, {"asset_id": "gone"}, {"layer_id": "gone"}, {"layer_id": "pic", "page_id": "gone"}, {"layer_id": "pic", "composition_id": "still", "page_id": "gone"}, {"layer_id": "held", "apply_mode": "replace_layer_asset"},
        {"asset_id": "photo", "apply_mode": "add_layer_above"}, {"asset_id": "photo", "tool_id": "live.mask"}, {"asset_id": "photo", "tool_id": "none"}, {"asset_id": "a..b"}, {"asset_id": "photo", "x": 1},
        {"asset_id": "photo", "foreground_hint": {"kind": "point", "x": 2, "y": 0}}, {"asset_id": "photo", "foreground_hint": {"kind": "dot"}}, {"asset_id": "photo", "apply_mode": "x"},
    ]
    def words(value, project):
        # How a parser words what it did not expect, and where that was, is its own affair. Blood
        # leaves the numbers of system errors out.
        value = json.loads(json.dumps(value).replace(" (os error 2)", ""))
        return re.sub(r"(malformed JSON payload: |invalid \w+ (request|arguments): ).*", r"\1...", plain(value, project))
    differ = []
    for name, asks in (("inpaint", bad_edits), ("matte-segment", bad_cuts)):
        for ask in asks:
            http_said = [words(daemon.ask("POST", f"/v1/media-jobs/{name}", {"project_dir": project, "config_dir": str(config), **({"request": ask} if name == "inpaint" else ask)}), project) for daemon, project in both]
            mcp_said = [words(daemon.tool("inpaint_edit" if name == "inpaint" else "matte_segment", {"project_dir": project, **ask}), project) for daemon, project in both]
            if not same(http_said) or http_said[0].startswith("[200"): differ.append((ask, http_said))
            if not same(mcp_said) or mcp_said[0].startswith("{"): differ.append((ask, mcp_said))
    check(not differ, f"{len(bad_edits) + len(bad_cuts)} bad requests are refused, over HTTP and MCP", "\n  ".join(map(str, differ)))

    # The job was asked for one mask. What the file becomes later does not count.
    project = both[0][1]
    job = d.post("/v1/media-jobs/inpaint", {"project_dir": project, "config_dir": str(config), "request": {**cached(".zonda/cache/mine.png"), "tool_id": "live.slow"}})["job"]["job_id"]
    wait_for("the nap", 30, lambda: state(d, project, job).get("progress") == 0.5)
    used = list(pathlib.Path(project, ".zonda/cache/inpaint_masks").iterdir())
    check(len(used) == 1 and used[0].read_bytes() == pathlib.Path(project, ".zonda/cache/mine.png").read_bytes() and used[0].stat().st_mode & 0o777 == 0o600, "the tool gets a private copy of an uploaded mask", used)
    d.post("/v1/media-jobs/cancel", {"project_dir": project, "job_id": job})
    check(ended(d, project, job) == {"state": "cancelled"} and not list(pathlib.Path(project, ".zonda/cache/inpaint_masks").iterdir()), "cancelling takes it away again")
    crowd(d, root, config, whole)


def crowd(d, root, config, mask):
    """Edits of one page at the same time, while somebody else keeps changing the project."""
    project = photo_project(d, root, "crowd")
    ask = {"project_dir": project, "config_dir": str(config), "request": {"layer_id": "pic", "mask": mask, "apply_mode": "add_layer_above"}}
    over = threading.Event()
    def meddle():
        n = 0
        while not over.is_set():
            n += 1
            d.post("/v1/projects/tx", {"project_dir": project, "transaction": {"label": "Meddle", "commands": [{"type": "set_project_ext", "namespace": "live.test", "value": n}]}})
        return n
    with concurrent.futures.ThreadPoolExecutor(1) as other:
        edits = other.submit(meddle)
        try: ends = [ended(d, project, job) for job in [d.post("/v1/media-jobs/inpaint", ask)["job"]["job_id"] for _ in range(8)]]
        finally: over.set()
        n = edits.result()
    saved = json.loads(pathlib.Path(project, "zonda.json").read_text())
    names = [layer["id"] for layer in saved["compositions"]["still"]["body"]["pages"][0]["layers"]]
    check([e["state"] for e in ends] == ["succeeded"] * 8 and len(set(names)) == 10 and names[0] == "pic" and names[-1] == "held", f"8 edits of one layer at once all landed above it, among {n} other changes", (ends, names))
    check(len(saved["ext"]["zonda.media_provenance"]["entries"]) == 8, "and each is on record")


def mask_turns(d, root, mock):
    project = photo_project(d, root, "mask-turns")
    script = root / "mask-turn.json"
    def step(id, tool, more, **rest): return {"id": id, "title": id, "kind": "edit", "tool": tool, "arguments": {"project_dir": "$CWD", **more}, **rest}
    script.write_text(json.dumps({"steps": [
        step("cut", "matte_segment", {"layer_id": "pic", "apply_mode": "replace_layer_asset"}),
        step("edit", "inpaint_edit", {"layer_id": "pic", "apply_mode": "add_layer_above", "mask": {"kind": "normalized_rects", "rects": [{"x": 0, "y": 0, "width": 1, "height": 1}]}}),
        step("wait", "media_job_status", {"job_id": "$LAST_JOB_ID"}, poll_until_terminal=True),
    ]}))
    def held():
        p = json.loads(pathlib.Path(project, "zonda.json").read_text())
        return sorted(p["media"]), [l["id"] for l in p["compositions"]["still"]["body"]["pages"][0]["layers"]]
    before = held()
    chat = d.post("/v1/chats/start", {"project_dir": project, "profile": "mock", "program": mock, "args": ["--script", str(script)]})["thread"]["id"]
    turn = d.post("/v1/chats/prompt", {"project_dir": project, "thread_id": chat, "prompt": "[mcp-script] edit"})["turn_id"]
    wait_for("the agent's cutout and edit", 60, lambda: len(held()[0]) == 3)
    jobs = d.post("/v1/media-jobs/list", {"project_dir": project})["jobs"]
    check(sorted(j["tool_kind"] for j in jobs) == ["inpaint_edit", "matte_segment"], "an agent of a chat cuts out and edits in jobs", jobs)
    def undone():
        status, answer = d.ask("POST", "/v1/chats/undo-turn", {"project_dir": project, "thread_id": chat, "turn_id": turn})
        return status != 409 and (status, answer)
    status, answer = wait_for("the turn to end", 60, undone)
    check(status == 200 and held() == before, "undoing the turn takes both back", (status, held()))


def turns(d, root, mock):
    project = new_project(d, root, "turns")
    script = root / "turn.json"
    script.write_text(json.dumps({"steps": [{"id": "gen", "title": "Draw", "kind": "edit", "tool": "generate_image", "arguments": {"project_dir": "$CWD", "tool_id": "live.draw", "prompt": "p"}}]}))
    chat = d.post("/v1/chats/start", {"project_dir": project, "profile": "mock", "program": mock, "args": ["--script", str(script)]})["thread"]["id"]
    turn = d.post("/v1/chats/prompt", {"project_dir": project, "thread_id": chat, "prompt": "[mcp-script] draw"})["turn_id"]
    def media(): return json.loads(pathlib.Path(project, "zonda.json").read_text()).get("media")
    wait_for("the agent's picture", 60, media)
    jobs = d.post("/v1/media-jobs/list", {"project_dir": project})["jobs"]
    check(len(jobs) == 1, "an agent of a chat gets its picture from a job", jobs)
    def undone():
        status, answer = d.ask("POST", "/v1/chats/undo-turn", {"project_dir": project, "thread_id": chat, "turn_id": turn})
        # 409 while the turn still runs.
        return status != 409 and (status, answer)
    status, answer = wait_for("the turn to end", 60, undone)
    check(status == 200 and not media(), "undoing the turn takes the picture back", (status, answer))


def leaks(d, root, config):
    project = new_project(d, root, "leak")
    listener = Listener(d, project)
    end = ended(d, project, start(d, project, config, "leak"))
    check(end["state"] == "failed" and "bad key [REDACTED]" in end["reason"], "a secret that ends in a newline is redacted", end)
    wait_for("the event", 10, lambda: b'"failed"' in listener.heard)
    listener.close()
    check(KEY.encode() not in listener.heard, "no event shows it")
    check(KEY not in json.dumps([d.post("/v1/media-jobs/list", {"project_dir": project}), d.tool("media_job_status", {"project_dir": project})]), "no list shows it")


def transcripts(d, root, config, process):
    """Stops the daemon at the end."""
    script = root / "listen.py"
    script.write_text(LISTEN)
    folders = {name: pathlib.Path(new_project(d, root, name)) for name in ("held-1", "held-2", "held-3", "held-4", "free")}
    for name, folder in folders.items():
        (root / f"{name}-gate").mkdir()
        (folder / "plugins").mkdir(exist_ok=True)
        (folder / "plugins" / "listen.json").write_text(json.dumps({"schema_version": 1, "id": "live.listen", "name": "Listen", "version": "1.0.0", "kind": "transcribe", "binary": "/usr/bin/python3", "args_template": [str(script), "{audio_path}", str(root / f"{name}-gate")], "timeout_ms": 60000, "max_output_bytes": 65536, "output_format": "whisper_json", "default_model_path": None}))
        size = 16000
        (folder / "sound.wav").write_bytes(struct.pack("<4sI8sIHHIIHH4sI", b"RIFF", 36 + size, b"WAVEfmt ", 16, 1, 1, 16000, 32000, 2, 16, b"data", size) + bytes(size))
        timeline = {"width": 64, "height": 48, "background": {"r": 0, "g": 0, "b": 0, "a": 1}, "frame_rate": {"num": 30, "den": 1}, "duration": 705600000, "tracks": []}
        file = folder / "zonda.json"
        file.write_text(json.dumps({**json.loads(file.read_text()), "compositions": {"c": {"id": "c", "name": "C", "body": {"kind": "timed", "timeline": timeline}}}}))
    def held(folder): return json.loads((folder / "zonda.json").read_text())
    def listen(folder):
        try: return d.ask("POST", "/v1/plugins/tools/transcribe", {"project_dir": str(folder), "composition_id": "c", "language": "en", "source_path": str(folder / "sound.wav"), "tool_id": "live.listen"})
        except OSError as e: return 0, str(e)
    def listener(name): return wait_for(f"the listener of {name}", 30, lambda: [int(p.name[4:]) for p in (root / f"{name}-gate").glob("pid-*")])[0]
    with concurrent.futures.ThreadPoolExecutor(4) as users:
        names = list(folders)[:4]
        asked = {name: users.submit(listen, folders[name]) for name in names}
        pids = [listener(name) for name in names]
        for name in ("held-1", "free"):
            end = ended(d, str(folders[name]), start(d, str(folders[name]), config, "draw"))
            check(end["state"] == "succeeded" and len(held(folders[name])["media"]) == 1, f"a job puts its picture into `{name}` while four transcriptions listen", end)
        check(not any(call.done() for call in asked.values()), "which they still do")
        (root / "held-1-gate" / "go").touch()
        status, answer = asked["held-1"].result(30)
        after = held(folders["held-1"])
        check(status == 200 and len(after["media"]) == 1 and len(after["transcripts"]) == 1, "the captions join the picture", (status, answer))
        began = time.monotonic()
        process.terminate()
        code = process.wait(30)
        took = time.monotonic() - began
        check(code == 0 and took < 5, f"the daemon stops at once although three still listen ({took:.1f} s)", code)
        check(not any(os.path.exists(f"/proc/{pid}") for pid in pids), "and no listener outlives it")
        said = [asked[name].result(30) for name in names[1:]]
        check(all(status == 503 for status, _ in said), "whoever waited hears why", said)


if __name__ == "__main__": main()
