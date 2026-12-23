"""A Blood `zondad` of our own, and the ways to talk to it."""

import base64
import http.client
import json
import os
import signal
import socket
import struct
import subprocess
import time
import urllib.parse


class Problem(Exception):
    """Something was not as it should be."""


def expect(ok, says):
    if not ok:
        raise Problem(says)


def running(pid):
    try:
        with open(f"/proc/{pid}/stat") as f:
            return f.read().rsplit(")", 1)[1].split()[0] != "Z"
    except FileNotFoundError:
        return False


class Daemon:
    """Runs from `with` to its end, and is then gone, as is the Rust daemon it started."""

    def __init__(self, program, rust, folder):
        """`rust` is the program that a Blood daemon runs, and None when `program` is Rust's own."""
        self.program, self.rust, self.folder = program, rust, folder
        self.runtime = os.path.join(folder, "runtime")
        self.config = os.path.join(folder, "config")
        self.projects = os.path.join(folder, "projects")

    def __enter__(self):
        for d in (self.runtime, self.config, self.projects):
            os.makedirs(d, mode=0o700)
        self.log = open(os.path.join(self.folder, "daemon.log"), "wb")
        self.process = subprocess.Popen(
            [self.program, "--runtime-dir", self.runtime, "--config-dir", self.config, "--projects-dir", self.projects],
            env={**os.environ, **({"ZONDA_RUST_DAEMON_BIN": self.rust} if self.rust else {})}, stdin=subprocess.DEVNULL, stdout=self.log, stderr=self.log)
        self.child = 0
        try:
            until = time.monotonic() + 30
            while True:
                try:
                    with open(os.path.join(self.runtime, "daemon.json")) as f:
                        found = json.load(f)
                    break
                except (FileNotFoundError, json.JSONDecodeError):
                    expect(self.process.poll() is None and time.monotonic() < until, "the daemon did not start")
                    time.sleep(0.02)
            self.port, self.token = found["port"], found["token"]
            if self.rust:
                with open(os.path.join(self.runtime, "rust", "daemon.json")) as f:
                    inner = json.load(f)
                self.child, self.child_token = inner["pid"], inner["token"]
        except BaseException:
            self.stop()
            raise
        return self

    def __exit__(self, *_):
        self.stop()

    def stop(self):
        """Ends exactly the two processes that this object knows."""
        if self.process.poll() is None:
            self.process.send_signal(signal.SIGTERM)
            try:
                self.process.wait(20)
            except subprocess.TimeoutExpired:
                self.process.kill()
                self.process.wait()
        until = time.monotonic() + 5
        while self.child and running(self.child) and time.monotonic() < until:
            time.sleep(0.02)
        if self.child and running(self.child):
            os.kill(self.child, signal.SIGKILL)
        self.log.close()

    def client(self):
        return Client("127.0.0.1", self.port, self.token)

    def rust_client(self):
        """Asks the Rust daemon itself, which no client of Zonda does."""
        return Client("127.0.0.2", self.port, self.child_token)


class Client:
    """One HTTP connection."""

    def __init__(self, host, port, token):
        self.host, self.port, self.token = host, port, token
        self.connection = None
        # The longest wait for an answer: how long, when it began, and what for.
        self.slowest = (0, 0, "")

    def send(self, path, body):
        headers = {"Host": f"127.0.0.1:{self.port}", "Authorization": f"Bearer {self.token}", "Content-Type": "application/json"}
        if self.connection is None:
            self.connection = http.client.HTTPConnection(self.host, self.port, timeout=60)
        self.asked = (time.monotonic(), path)
        # A request is never sent twice: the first one may have changed something.
        self.connection.request("POST", path, json.dumps(body), headers)

    def receive(self):
        answer = self.connection.getresponse()
        text = answer.read().decode()
        at, path = self.asked
        self.slowest = max(self.slowest, (time.monotonic() - at, at, path))
        if answer.will_close:
            self.connection.close()
            self.connection = None
        return answer.status, text

    def post_text(self, path, body):
        self.send(path, body)
        return self.receive()

    def post(self, path, body):
        status, text = self.post_text(path, body)
        return status, json.loads(text)

    def ok(self, path, body):
        status, answer = self.post(path, body)
        expect(status == 200, f"{path} answered {status}: {str(answer)[:300]}")
        return answer

    def tool(self, name, arguments):
        """Calls a tool as an agent does. Answers whether it worked, and what it said."""
        call = {"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": arguments}}
        result = self.ok("/v1/mcp", call)["result"]
        text = result["content"][0]["text"]
        return not result.get("isError", False), text


class Follower:
    """A WebSocket that follows one project, or all of them."""

    def __init__(self, daemon, project=None):
        self.socket = socket.create_connection(("127.0.0.1", daemon.port), timeout=30)
        target = "/v1/ws" + (f"?project={urllib.parse.quote(project)}" if project else "")
        self.socket.sendall((
            f"GET {target} HTTP/1.1\r\nHost: 127.0.0.1:{daemon.port}\r\nAuthorization: Bearer {daemon.token}\r\n"
            f"Upgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\n"
            f"Sec-WebSocket-Key: {base64.b64encode(os.urandom(16)).decode()}\r\n\r\n").encode())
        self.buffer = b""
        while b"\r\n\r\n" not in self.buffer:
            self.fill()
        head, self.buffer = self.buffer.split(b"\r\n\r\n", 1)
        expect(b" 101 " in head.split(b"\r\n")[0], f"no WebSocket: {head[:200]}")
        expect(self.next()["type"] == "hello", "the first message is not `hello`")

    def fill(self):
        got = self.socket.recv(1 << 16)
        expect(got, "the daemon closed the WebSocket")
        self.buffer += got

    def take(self, n):
        while len(self.buffer) < n:
            self.fill()
        got, self.buffer = self.buffer[:n], self.buffer[n:]
        return got

    def next(self, timeout=30):
        """The next message, or None when none starts within `timeout` seconds."""
        while True:
            self.socket.settimeout(timeout)
            try:
                if not self.buffer:
                    self.fill()
            except TimeoutError:
                return None
            self.socket.settimeout(30)
            first, length = self.take(2)
            if length == 126:
                length, = struct.unpack(">H", self.take(2))
            elif length == 127:
                length, = struct.unpack(">Q", self.take(8))
            payload = self.take(length)
            if first & 15 == 9:
                self.socket.sendall(bytes([0x8A, 0x80 | len(payload), 0, 0, 0, 0]) + payload)
            elif first & 15 == 1:
                return json.loads(payload)
            else:
                expect(first & 15 != 8, "the daemon closed the WebSocket")

    def rest(self, quiet=0.7):
        """Everything until nothing has come for `quiet` seconds."""
        got = []
        while (message := self.next(quiet)) is not None:
            got.append(message)
        return got

    def close(self):
        self.socket.close()
