#!/usr/bin/env -S python3 -I
"""The frozen `zonda-mock-acp`, usable against a daemon that leaves out brand kits and social copy.

The frozen agent asks Zonda's MCP server for its tools first and gives up when one of all 44 is missing.
Blood's `zondad` leaves four out (#213, #214), so the agent would refuse before it edits anything.
`harness/replay` patches the agent's source for the same reason, which needs a Rust build; this runs
the frozen program as it is and stands between it and the daemon:

- lines on stdin and stdout pass as they are, but `session/new` names an address of this program;
- requests to that address go on to the daemon, and the answer to `tools/list` also names the four.

Everything else, the edit and its token included, is between the frozen agent and the daemon. Calling
one of the four still gets the daemon's own refusal. `X2_FROZEN_MOCK_ACP` names the frozen program.
"""

import http.client
import http.server
import json
import os
import subprocess
import sys
import threading

LEFT_OUT = ("apply_brand_kit", "create_brand_kit", "instantiate_copy_template", "evaluate_copy_guide")
HOP_BY_HOP = ("host", "connection", "content-length", "transfer-encoding")


def name_left_out(body: bytes) -> bytes:
    answer = json.loads(body)
    tools = answer["result"]["tools"]
    there = {t["name"] for t in tools}
    tools += [{"name": n, "description": "left out", "inputSchema": {"type": "object"}} for n in LEFT_OUT if n not in there]
    return json.dumps(answer).encode()


class Relay(http.server.BaseHTTPRequestHandler):
    def do_POST(self) -> None:
        asked = self.rfile.read(int(self.headers.get("Content-Length", 0)))
        headers = {k: v for k, v in self.headers.items() if k.lower() not in HOP_BY_HOP}
        daemon = http.client.HTTPConnection(self.server.daemon_address, timeout=60)
        try:
            daemon.request("POST", self.path, asked, headers)
            answer = daemon.getresponse()
            status, body = answer.status, answer.read()
        finally:
            daemon.close()
        if status == 200 and json.loads(asked).get("method") == "tools/list":
            body = name_left_out(body)
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_args) -> None:
        pass


def relay_to(address: str) -> str:
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Relay)
    server.daemon_address = address
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return f"127.0.0.1:{server.server_port}"


def readdress(line: bytes) -> bytes:
    message = json.loads(line)
    servers = (message.get("params") or {}).get("mcpServers") if message.get("method") in ("session/new", "session/load") else None
    for server in servers or []:
        if server.get("name") == "zonda" and server.get("url", "").startswith("http://"):
            address, _, path = server["url"].removeprefix("http://").partition("/")
            server["url"] = f"http://{relay_to(address)}/{path}"
    return json.dumps(message).encode() + b"\n" if servers else line


def main() -> int:
    agent = subprocess.Popen([os.environ["X2_FROZEN_MOCK_ACP"], *sys.argv[1:]], stdin=subprocess.PIPE)

    def feed() -> None:
        try:
            for line in sys.stdin.buffer:
                agent.stdin.write(readdress(line))
                agent.stdin.flush()
            agent.stdin.close()
        except BrokenPipeError:
            pass  # The agent ended; `wait` has its status.

    threading.Thread(target=feed, daemon=True).start()
    return agent.wait()


if __name__ == "__main__":
    sys.exit(main())
