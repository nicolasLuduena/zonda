#!/usr/bin/env python3
"""Runs jobs of an HTTPS provider in a real Blood zondad with a real Rust zondad behind it.

    live_https_jobs.py ZONDAD ZONDAD_RUST

`ZT_LOOPBACK` stays unset, so the daemon has the strict rules that users get. That works without a
network because the script moves into namespaces of its own (`unshare`), where a public address
belongs to this computer and a DNS server of ours answers whatever a case needs: a private address,
another one the second time, or nothing at all. Each case also runs as a typed request, which the
Rust daemon carries out, so that both can be compared.
"""
import base64, http.client, json, os, pathlib, socket, ssl, struct, subprocess, sys, tempfile, threading, time, zlib

PUBLIC, PRIVATE = "93.184.216.34", ["127.0.0.1", "10.0.0.5", "169.254.169.254", "100.64.0.1", "::1", "fd00::5"]
# The first line is also what a cut at 512 bytes goes through.
KEY, LINES = "fake-not-a-real-secret-HTTPS0000", "fake-first-line-\"é\"\nfake-second-line/x"
chunk = lambda t, d: struct.pack(">I", len(d)) + t + d + struct.pack(">I", zlib.crc32(t + d))
PNG = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", 2, 2, 8, 2, 0, 0, 0)) + chunk(b"IDAT", zlib.compress((b"\0" + b"\x10\x80\xf0" * 2) * 2)) + chunk(b"IEND", b"")

checks = 0
def check(ok, what, seen=""):
    global checks
    if not ok: raise SystemExit(f"FAILED: {what}\n  {seen}")
    checks += 1
    print(f"ok: {what}")


def run(*args): subprocess.run(args, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)


def certificates(root):
    """A certificate for each name a provider has, by what is wrong with it."""
    def authority(name):
        run("openssl", "req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes", "-days", "30", "-subj", f"/CN={name}", "-keyout", root / f"{name}.key", "-out", root / f"{name}.crt")
    def leaf(name, ca, *validity):
        run("openssl", "req", "-new", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-nodes", "-subj", f"/CN={name}", "-keyout", root / f"{name}.key", "-out", root / f"{name}.csr")
        (root / "ext").write_text(f"basicConstraints=CA:FALSE\nsubjectAltName=DNS:{name}")
        run("openssl", "x509", "-req", "-in", root / f"{name}.csr", "-CA", root / f"{ca}.crt", "-CAkey", root / f"{ca}.key", "-CAcreateserial", "-extfile", root / "ext", "-out", root / f"{name}.crt", *validity)
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(root / f"{name}.crt", root / f"{name}.key")
        return context
    authority("trusted"); authority("stranger")
    good = leaf("*.zonda-provider.com", "trusted", "-days", "30")
    bad = {
        "expired": leaf("expired.zonda-provider.com", "trusted", "-not_before", "20200101000000Z", "-not_after", "20200102000000Z"),
        "otherhost": leaf("somebody-else.com", "trusted", "-days", "30"),
        "stranger": leaf("stranger.zonda-provider.com", "stranger", "-days", "30"),
    }
    def choose(sock, name, _): sock.context = bad.get((name or "").split(".")[0], good)
    good.sni_callback = choose
    return good


class Names(threading.Thread):
    """The DNS server. `asked` counts the questions for the IPv4 address of a name."""
    def __init__(self):
        super().__init__(daemon=True)
        self.asked = {}
        self.s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        self.s.bind(("127.0.0.1", 53))
        self.start()

    def addresses(self, name, nth):
        if name == "mixed": return [PUBLIC, "127.0.0.1"]
        if name == "rebind": return [PUBLIC if nth == 1 else "127.0.0.1"]
        if name.startswith("private"): return [PRIVATE[int(name[7:])]]
        return [PUBLIC]

    def run(self):
        while True:
            q, who = self.s.recvfrom(4096)
            labels, at = [], 12
            while q[at]: labels.append(q[at + 1:at + 1 + q[at]].decode()); at += 1 + q[at]
            kind = struct.unpack(">H", q[at + 1:at + 3])[0]
            name = labels[0]
            if kind == 1: self.asked[name] = self.asked.get(name, 0) + 1
            if name == "silent": continue
            family = {1: socket.AF_INET, 28: socket.AF_INET6}.get(kind)
            found = [a for a in self.addresses(name, self.asked.get(name, 1)) if family and (":" in a) == (family == socket.AF_INET6)]
            data = [socket.inet_pton(family, a) for a in found]
            records = b"".join(b"\xc0\x0c" + struct.pack(">HHIH", kind, 1, 0, len(d)) + d for d in data)
            self.s.sendto(q[:2] + struct.pack(">HHHHH", 0x8180, 1, len(data), 0, 0) + q[12:at + 5] + records, who)


class Provider(threading.Thread):
    """The HTTPS server on every address. `reached` are the addresses someone connected to, `heard` the requests."""
    def __init__(self, context):
        super().__init__(daemon=True)
        self.context, self.reached, self.heard, self.polls = context, [], [], 0
        self.s = socket.create_server(("::", 443), family=socket.AF_INET6, dualstack_ipv6=True)
        self.start()

    def run(self):
        while True:
            conn, _ = self.s.accept()
            self.reached.append(conn.getsockname()[0].removeprefix("::ffff:"))
            threading.Thread(target=self.serve, args=(conn,), daemon=True).start()

    def serve(self, conn):
        try:
            tls = self.context.wrap_socket(conn, server_side=True)
            f = tls.makefile("rb")
            line, headers = f.readline().decode().strip(), http.client.parse_headers(f)
            body = f.read(int(headers.get("Content-Length") or 0)).decode()
            self.heard.append((line, headers, body))
            status, answer = self.answer(line.split()[1], headers.get("Authorization", ""), body)
            tls.sendall(f"HTTP/1.1 {status} X\r\nContent-Length: {len(answer)}\r\nConnection: close\r\n\r\n".encode() + answer)
            tls.unwrap()
        except (OSError, ValueError): pass
        finally: conn.close()

    def answer(self, path, auth, body):
        said = lambda status, v: (status, json.dumps(v).encode())
        if path == "/poll": self.polls = 0; return said(200, {"id": "job-1"})
        if path == "/jobs/job-1":
            self.polls += 1
            return said(200, {"status": "run", "progress": 0.5} if self.polls < 3 else {"status": "done", "url": "https://files.zonda-provider.com/art.png?X-Amz-Signature=abc"})
        if path.startswith("/art.png"): return 200, PNG
        if path == "/tometa": return said(200, {"url": "https://169.254.169.254/latest"})
        if path == "/toprivate": return said(200, {"url": "https://private1.zonda-provider.com/art.png"})
        if path == "/cut": return 401, b"x" * 490 + auth.encode() + body.encode()
        if path == "/quote": return said(400, {"sent": body, "auth": auth})
        return said(200, {"data": base64.b64encode(PNG).decode()})


class Daemon:
    def __init__(self, port, token): self.port, self.token = port, token

    def post(self, path, body):
        c = http.client.HTTPConnection("127.0.0.1", self.port, timeout=60)
        c.request("POST", path, json.dumps(body), {"Authorization": f"Bearer {self.token}", "Content-Type": "application/json"})
        r = c.getresponse()
        text = r.read().decode()
        c.close()
        if r.status != 200: raise SystemExit(f"FAILED: {path} answered {r.status}: {text}")
        return json.loads(text)


class Listener(threading.Thread):
    def __init__(self, daemon, project):
        super().__init__(daemon=True)
        self.heard = b""
        self.s = socket.create_connection(("127.0.0.1", daemon.port))
        self.s.sendall(f"GET /v1/ws?project={project} HTTP/1.1\r\nHost: 127.0.0.1:{daemon.port}\r\nAuthorization: Bearer {daemon.token}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: {base64.b64encode(os.urandom(16)).decode()}\r\n\r\n".encode())
        while b'"hello"' not in self.heard: self.heard += self.s.recv(65536)
        self.start()

    def run(self):
        while got := self.s.recv(65536): self.heard += got


def wait_for(what, seconds, test):
    until = time.monotonic() + seconds
    while time.monotonic() < until:
        got = test()
        if got: return got
        time.sleep(0.01)
    raise SystemExit(f"FAILED: waited {seconds} s for {what}")


class Bench:
    def __init__(self, d, root, config, project): self.d, self.config, self.project, self.plugins = d, config, project, config / "plugins"

    def tool(self, host, path, poll=False, timeout_ms=20000):
        name = f"{host}.{path}"
        headers = {"X-Client": "zonda"} if path == "quote" else {"Authorization": "Bearer ${secret:KEY}"}
        body = {"prompt": "{prompt}", "key": "${secret:LINES}"} if path in ("quote", "cut") else {"prompt": "{prompt}"}
        backend = {
            "type": "http_async", "submit": {"url": f"https://{host}.zonda-provider.com/{path}", "method": "POST", "headers": headers, "body_template": body, "job_id_path": "id"},
            "result": {"result_url_path": "url", "result_base64_path": "data", "output_extension": "png"}, "timeout_ms": timeout_ms, "max_response_bytes": 65536, "max_download_bytes": 65536,
        }
        if poll: backend["poll"] = {"url_template": f"https://{host}.zonda-provider.com/jobs/{{job_id}}", "method": "GET", "headers": headers, "interval_ms": 20, "max_attempts": 9, "status_path": "status", "progress_path": "progress", "succeeded_values": ["done"], "failed_values": ["bad"]}
        (self.plugins / f"{name}.json").write_text(json.dumps({"schema_version": 1, "id": name, "name": name, "version": "1.0.0", "kind": "image_gen", "output_format": "binary_artifact", "backend": backend}))
        return name

    def start(self, name, rust=False):
        where = {"project_dir": self.project, "config_dir": str(self.config)}
        if rust:
            self.d.post("/v1/plugins/reload", where)
            job = self.d.post("/v1/media-jobs/image-gen", where | {"request": {"tool_id": name, "prompt": "p"}})["job"]
            assert not job["job_id"].startswith("media-job-local-"), job
            return job["job_id"]
        job = self.d.post("/v1/media-jobs/start", where | {"tool_id": name, "params": {"prompt": "p"}})["job"]
        assert job["job_id"].startswith("media-job-local-") and job["backend_kind"] == "http_async", job
        return job["job_id"]

    def state(self, job): return self.d.post("/v1/media-jobs/get", {"project_dir": self.project, "job_id": job})["job"]["state"]

    def ended(self, job): return wait_for(f"{job} to end", 40, lambda: (s := self.state(job))["state"] in ("succeeded", "failed", "cancelled") and s)

    def both(self, name): return self.ended(self.start(name)), self.ended(self.start(name, rust=True))


def cases(b, names, provider, listener):
    ours, theirs = b.both(b.tool("good", "poll", poll=True))
    check(ours["state"] == theirs["state"] == "succeeded", "a valid certificate on a public address: submit, poll and download work in both", (ours, theirs))
    made = pathlib.Path(b.project, ours["relative_path"]).read_bytes()
    check(made == PNG, "the asset is the provider's picture")
    check(set(provider.reached) == {PUBLIC}, "only the address that DNS gave was dialled", provider.reached)
    # Both daemons send the same: a submit, three questions and a download.
    half = len(provider.heard) // 2
    show = lambda heard: [(line, h.get("Host"), h.get("Authorization"), h.get("Content-Type"), h.get("Content-Length"), body) for line, h, body in heard]
    check(half == 5 and show(provider.heard[:half]) == show(provider.heard[half:]), "the provider hears the same requests from both", show(provider.heard))
    check(names.asked["good"] == 2 * 4, "each request looks its name up once", names.asked)
    check(provider.heard[4][1].get("Authorization") is None, "the download carries no key")

    for name, why in [("expired", "expired"), ("otherhost", "for another name"), ("stranger", "signed by a stranger")]:
        provider.heard.clear()
        ours, theirs = b.both(b.tool(name, "b64"))
        check(ours["state"] == theirs["state"] == "failed" and ours["reason"].startswith("transport error: TLS "), f"a certificate that is {why} is refused by both", (ours, theirs))
        print(f"   blood: {ours['reason']}\n   rust:  {theirs['reason']}")
        check(provider.heard == [], "and the provider heard nothing")

    provider.reached.clear()
    blocked = "invalid media tool request: resolved endpoint IP address is blocked by SSRF policy"
    for i, address in enumerate(PRIVATE):
        ours, theirs = b.both(b.tool(f"private{i}", "b64"))
        check(ours == theirs == {"state": "failed", "reason": blocked}, f"a public name for {address} is refused", (ours, theirs))
    check(b.both(b.tool("mixed", "b64"))[0].get("reason") == blocked, "one private address among public ones is enough")
    check(provider.reached == [], "nobody connected anywhere", provider.reached)

    first = b.ended(b.start(b.tool("rebind", "b64")))
    check(first["state"] == "succeeded" and provider.reached == [PUBLIC] and names.asked["rebind"] == 1, "a name that changes its address after the check is dialled where the check looked", (first, provider.reached, names.asked))
    check(b.ended(b.start("rebind.b64")).get("reason") == blocked and provider.reached == [PUBLIC], "and refused once DNS says something private")

    for path in ("tometa", "toprivate"):
        ours, theirs = b.both(b.tool("good", path))
        check(ours == theirs and ours["state"] == "failed", f"a result at a private address is refused in the same words ({path})", (ours, theirs))
        print(f"   {ours['reason']}")
    check(set(provider.reached) == {PUBLIC}, "nobody connected there", provider.reached)

    for path in ("cut", "quote"):
        reason = b.ended(b.start(b.tool("good", path)))["reason"]
        check("status 40" in reason and "fake" not in reason and "line" not in reason, f"an error that repeats our secrets shows none ({path})", reason)
        print(f"   {reason[:60]} … {reason[-60:]!r}")

    job, begun = b.start(b.tool("silent", "b64")), time.monotonic()
    wait_for("the lookup", 5, lambda: names.asked.get("silent"))
    b.d.post("/v1/media-jobs/cancel", {"project_dir": b.project, "job_id": job})
    check(b.ended(job) == {"state": "cancelled"} and time.monotonic() - begun < 1.5, "a job that waits for DNS is cancelled at once", time.monotonic() - begun)
    begun = time.monotonic()
    late = b.ended(b.start(b.tool("silent", "late", timeout_ms=600)))
    check(late == {"state": "failed", "reason": "transport error: HTTP request timed out after 600 ms"} and time.monotonic() - begun < 2, "and its timeout counts the lookup", (late, time.monotonic() - begun))
    time.sleep(0.3)
    check(b"media_job_event" in listener.heard and b"fake-" not in listener.heard, "no event shows a secret")


def main():
    program, rust_program = map(os.path.abspath, sys.argv[1:3])
    if os.environ.get("ZONDA_OWN_NAMESPACE") != "1":
        os.execvpe("unshare", ["unshare", "--map-root-user", "--mount", "--net", sys.executable, __file__, program, rust_program], os.environ | {"ZONDA_OWN_NAMESPACE": "1"})
    with tempfile.TemporaryDirectory(prefix="zonda-live-https-") as tmp:
        root = pathlib.Path(tmp).resolve()
        run("ip", "link", "set", "lo", "up")
        for address in [PUBLIC, *PRIVATE[1:4]]: run("ip", "addr", "add", f"{address}/32", "dev", "lo")
        run("ip", "addr", "add", f"{PRIVATE[5]}/128", "dev", "lo")
        for name, text in [("resolv.conf", "nameserver 127.0.0.1\n"), ("nsswitch.conf", "hosts: files dns\n")]:
            (root / name).write_text(text)
            run("mount", "--bind", root / name, os.path.realpath(f"/etc/{name}"))
        names, provider = Names(), Provider(certificates(root))
        config, runtime = root / "config", root / "run"
        (config / "plugins").mkdir(parents=True)
        config.chmod(0o700)
        env = {"PATH": "/usr/bin", "HOME": tmp, "ZONDA_RUST_DAEMON_BIN": rust_program, "SSL_CERT_FILE": str(root / "trusted.crt")}
        log = open(root / "log", "w+")
        process = subprocess.Popen([program, "--runtime-dir", runtime, "--config-dir", config, "--projects-dir", root / "projects"], env=env, stdout=log, stderr=log)
        try:
            seen = wait_for("daemon.json", 30, lambda: (runtime / "daemon.json").exists() and json.loads((runtime / "daemon.json").read_text()))
            d = Daemon(seen["port"], seen["token"])
            for key, value in [("KEY", KEY), ("LINES", LINES)]: d.post("/v1/secrets/set", {"key": key, "value": value})
            project = d.post("/v1/projects/new", {"name": "live", "dir": str(root / "projects" / "live")})["project_dir"]
            b = Bench(d, root, config, project)
            cases(b, names, provider, Listener(d, project))
            # The daemon has to end although a lookup is still under way.
            b.start(b.tool("silent", "stop"))
            asked = names.asked["silent"]
            time.sleep(0.2)
        finally:
            begun = time.monotonic()
            process.terminate()
            code = process.wait(30)
        check(code == 0 and time.monotonic() - begun < 5, "the daemon stops cleanly while DNS is silent", (code, time.monotonic() - begun))
        leaks = [str(p) for p in root.rglob("*") if p.is_file() and p.name != "secrets.json" and b"fake-" in p.read_bytes()]
        check(leaks == [], "no file but secrets.json holds a secret, the log included", leaks)
        check(not list(pathlib.Path(project, ".zonda/cache/media_jobs").iterdir()), "no temporary file is left")
    print(f"{checks} checks passed")


main()
