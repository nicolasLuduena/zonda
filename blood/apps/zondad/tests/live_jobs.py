#!/usr/bin/env python3
"""Runs local media jobs in a real Blood zondad with a real Rust zondad behind it.

    live_jobs.py ZONDAD ZONDAD_RUST [PAIRS]

`blood test` checks the same rules against stand-ins; this shows that the two daemons agree.
Everything happens in a temporary folder with a daemon of its own, which is stopped at the end.
"""
import base64, concurrent.futures, http.client, json, os, pathlib, secrets, socket, subprocess, sys, tempfile, threading, time

DRAW = r"""
import os, struct, sys, time, zlib
time.sleep(int.from_bytes(os.urandom(1), 'big') / 4000)
c = lambda t, d: struct.pack('>I', len(d)) + t + d + struct.pack('>I', zlib.crc32(t + d))
row = b'\0' + os.urandom(3) * 2
open(sys.argv[1], 'wb').write(b'\x89PNG\r\n\x1a\n' + c(b'IHDR', struct.pack('>IIBBBBB', 2, 2, 8, 2, 0, 0, 0)) + c(b'IDAT', zlib.compress(row * 2)) + c(b'IEND', b''))
"""
NAP = "import sys, time\nprint('ZONDA_PROGRESS:0.5', file=sys.stderr, flush=True)\ntime.sleep(60)\n"
LEAK = "import os, sys\nsys.stderr.write('bad key ' + os.environ['JOB_KEY'])\nsys.exit(3)\n"
KEY = "fake-not-a-real-secret-LIVE0000"

checks = 0
def check(ok, what, seen=""):
    global checks
    if not ok: raise SystemExit(f"FAILED: {what}\n  {seen}")
    checks += 1
    print(f"ok: {what}")


class Daemon:
    host = "127.0.0.1"
    def __init__(self, port, token): self.port, self.token = port, token

    def ask(self, method, path, body=None, token=None):
        c = http.client.HTTPConnection(self.host, self.port, timeout=60)
        c.request(method, path, None if body is None else json.dumps(body), {"Authorization": f"Bearer {token or self.token}", "Content-Type": "application/json", "Host": f"127.0.0.1:{self.port}"})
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


def tool(root, plugins, name, script):
    (root / f"{name}.py").write_text(script)
    (plugins / f"{name}.json").write_text(json.dumps({
        "schema_version": 1, "id": f"live.{name}", "name": name, "version": "1.0.0", "kind": "image_gen", "output_format": "binary_artifact",
        "backend": {"type": "subprocess", "binary": "/usr/bin/python3", "args_template": [str(root / f"{name}.py"), "{output_path}"], "env": {"JOB_KEY": "${secret:JOB_KEY}"}, "timeout_ms": 90000, "max_output_bytes": 100000, "output_extension": "png"},
    }))


def main():
    program, rust_program = map(os.path.abspath, sys.argv[1:3])
    pairs = int(sys.argv[3]) if len(sys.argv) > 3 else 40
    with tempfile.TemporaryDirectory(prefix="zonda-live-jobs-") as tmp:
        root = pathlib.Path(tmp).resolve()
        config, run = root / "config", root / "run"
        plugins = config / "plugins"
        plugins.mkdir(parents=True)
        config.chmod(0o700)
        for name, script in [("draw", DRAW), ("nap", NAP), ("leak", LEAK)]: tool(root, plugins, name, script)
        env = {"PATH": "/usr/bin", "HOME": tmp, "ZONDA_RUST_DAEMON_BIN": rust_program}
        log = open(root / "log", "w+")
        process = subprocess.Popen([program, "--runtime-dir", run, "--config-dir", config, "--projects-dir", root / "projects"], env=env, stdout=log, stderr=log)
        try:
            def found(path): return path.exists() and json.loads(path.read_text())
            seen = wait_for("daemon.json", 30, lambda: found(run / "daemon.json"))
            inner = found(run / "rust" / "daemon.json")
            d, behind = Daemon(seen["port"], seen["token"]), Daemon(inner["port"], inner["token"]); behind.host = "127.0.0.2"
            d.post("/v1/secrets/set", {"key": "JOB_KEY", "value": KEY + "\n"})
            provenance(d, root, config, pairs)
            agents(d, behind, root, config)
            leaks(d, root, config)
        finally:
            process.terminate()
            code = process.wait(30)
    check(code == 0, "the daemon stopped cleanly", code)
    print(f"{checks} checks passed")


def new_project(d, root, name):
    return d.post("/v1/projects/new", {"name": name, "dir": str(root / "projects" / name)})["project_dir"]


def start(d, project, config, name, prompt="p"):
    return d.post("/v1/media-jobs/start", {"project_dir": project, "config_dir": str(config), "tool_id": f"live.{name}", "params": {"prompt": prompt}})["job"]["job_id"]


def state(d, project, job): return d.post("/v1/media-jobs/get", {"project_dir": project, "job_id": job})["job"]["state"]


def ended(d, project, job): return wait_for(f"{job} to end", 60, lambda: (s := state(d, project, job))["state"] in ("succeeded", "failed", "cancelled") and s)


def provenance(d, root, config, pairs):
    project = new_project(d, root, "race")
    listener = Listener(d, project)
    # A long record takes longer to read and send, which leaves more room for the race.
    prompt = "long prompt " * 300
    def local(_): return ended(d, project, start(d, project, config, "draw", prompt))
    def typed(_):
        job = d.post("/v1/media-jobs/image-gen", {"project_dir": project, "config_dir": str(config), "request": {"tool_id": "live.draw", "prompt": prompt}})["job"]["job_id"]
        assert not job.startswith("media-job-local-")
        return ended(d, project, job)
    with concurrent.futures.ThreadPoolExecutor(6) as ours, concurrent.futures.ThreadPoolExecutor(6) as theirs:
        # `map` starts the jobs, `list` waits for them.
        both = ours.map(local, range(pairs)), theirs.map(typed, range(pairs))
        ends = [list(side) for side in both]
    made = {s["asset_id"] for side in ends for s in side if s["state"] == "succeeded"}
    check(len(made) == 2 * pairs, f"{pairs} local and {pairs} Rust jobs at once all succeeded", ends)
    # The loaded project is what the Rust daemon holds, and the file is what is saved.
    held = json.loads(pathlib.Path(project, "zonda.json").read_text())
    kept = set(held["ext"]["zonda.media_provenance"]["entries"])
    print(f"   {len(made - kept)} of {len(made)} records of provenance lost")
    check(made == kept, "every asset has its record of provenance", sorted(made ^ kept))
    listener.close()
    repairs = listener.heard.count(b'"label":"Keep the record of generated media"')
    print(f"   the race happened: records were put back {repairs} times" if repairs else "   the race did not happen this time")


def agents(d, behind, root, config):
    project, other = new_project(d, root, "agent"), new_project(d, root, "other")
    theirs = d.post("/v1/media-jobs/image-gen", {"project_dir": project, "config_dir": str(config), "request": {"tool_id": "live.draw", "prompt": "p"}})["job"]["job_id"]
    ended(d, project, theirs)
    job = start(d, project, config, "nap")
    wait_for("progress", 30, lambda: state(d, project, job).get("progress") == 0.5)

    one = d.tool("media_job_status", {"project_dir": project, "job_id": job})
    check(one["project_dir"] == project and one["job"]["job_id"] == job and one["job"]["state"]["state"] == "running", "media_job_status shows a local job", one)
    listed = d.tool("media_job_status", {"project_dir": project})
    check([j["job_id"] for j in listed["jobs"]] == [job, theirs], "media_job_status lists the jobs of both daemons", listed)
    check(d.tool("media_job_status", {"project_dir": project, "job_id": theirs})["job"]["job_id"] == theirs, "and still shows one of the Rust daemon's")
    for name in ("media_job_status", "media_job_cancel"):
        said = d.tool(name, {"project_dir": other, "job_id": job})
        check(said == f"AgentHost rejected operation: media job `{job}` not found", f"{name} does not find it in another project", said)
        said = d.tool(name, {"project_dir": project, "job_id": job, "x": 1})
        check(said == "unexpected argument `x`", f"{name} is as strict as before", said)
        said = d.tool(name, {"project_dir": project, "job_id": job}, token=secrets.token_hex(32))
        check(said == 401, f"{name} tells nothing without a good token", said)

    gone = {"project_dir": project, "confirm_title": "agent"}
    refusal = f"AgentHost rejected operation: project `{project}` is currently active and cannot be deleted: project has an active media job"
    for form in (False, True):
        said = d.tool("delete_project", gone, as_array=form)
        check(said == refusal, f"delete_project waits for the job (request as array: {form})", said)
    check(d.tool("delete_project", gone, token=secrets.token_hex(32)) == 401, "delete_project tells nothing without a good token")
    said = behind.tool("delete_project", gone)
    check(isinstance(said, str) and "currently active and cannot be deleted" in said, "an agent that asks the Rust daemon itself can't delete it either", said)
    check(os.path.exists(project), "the project is still there")
    check(state(d, project, job)["state"] == "running", "the job still runs")

    answer = d.tool("media_job_cancel", {"project_dir": project, "job_id": job})
    check(answer["cancelled"] is True and answer["job_id"] == job and answer["project_dir"] == project, "media_job_cancel cancels a local job", answer)
    check(ended(d, project, job) == {"state": "cancelled"}, "and it ends as cancelled")
    check(d.tool("media_job_cancel", {"project_dir": project, "job_id": job})["cancelled"] is False, "a second cancel does nothing")
    said = d.tool("delete_project", gone)
    check(isinstance(said, dict) and not os.path.exists(project), "after that the project can be deleted at once", said)


def leaks(d, root, config):
    project = new_project(d, root, "leak")
    listener = Listener(d, project)
    end = ended(d, project, start(d, project, config, "leak"))
    check(end["state"] == "failed" and "bad key [REDACTED]" in end["reason"], "a secret that ends in a newline is redacted", end)
    wait_for("the event", 10, lambda: b'"failed"' in listener.heard)
    listener.close()
    check(KEY.encode() not in listener.heard, "no event shows it")
    check(KEY not in json.dumps([d.post("/v1/media-jobs/list", {"project_dir": project}), d.tool("media_job_status", {"project_dir": project})]), "no list shows it")


main()
