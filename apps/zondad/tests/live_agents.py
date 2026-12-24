#!/usr/bin/env python3
"""Checks and signs in fake agents through a real Blood zondad.

    live_agents.py ZONDAD

`blood test` checks the same rules without a daemon. This one looks at what only HTTP shows: a
dropped request ends its sign-in, and nothing waits for a person who is signing in. The fakes are
shell scripts in a temporary config folder, so nobody is signed in anywhere.
"""
import concurrent.futures, http.client, json, os, pathlib, subprocess, sys, tempfile, time

FAKE = r"""#!/bin/sh
D='@D@'
say() { printf '{"jsonrpc":"2.0","id":%s,%s}\n' "$id" "$1"; }
while IFS= read -r line; do
  id=${line#*\"id\":}; id=${id%%[,\}]*}
  printf '%s\n' "$line" >> "$D/heard"
  case "$line" in
    *'"initialize"'*) say '"result":{"protocolVersion":1,"agentCapabilities":{"auth":{"status":{}}},"authMethods":[{"id":"api-key","name":"API Key"},{"id":"chat-gpt","name":"ChatGPT"}]}' ;;
    *'"auth/status"'*) if [ -e "$D/in" ]; then say '"result":{"state":"authenticated","accounts":[{"email":"jo@example.com"}]}'; else say '"result":{"state":"unauthenticated"}'; fi ;;
    *'"session/new"'*) say '"result":{"sessionId":"s"}' ;;
    *'"authenticate"'*) echo $$ >> "$D/pids"; while [ -d "$D" ] && [ ! -e "$D/finish" ]; do sleep 0.02; done; touch "$D/in"; say '"result":{}' ;;
  esac
done
"""
BINS = {"codex": "codex-acp", "gemini-cli": "gemini"}

def check(ok, what, seen=""):
    if not ok: raise SystemExit(f"FAILED: {what}\n  {seen}")
    print(f"ok: {what}")

def wait_for(what, test, seconds=10):
    until = time.monotonic() + seconds
    while time.monotonic() < until:
        if got := test(): return got
        time.sleep(0.02)
    raise SystemExit(f"FAILED: waited {seconds} s for {what}")

def alive(pid):
    # A zombie is as good as gone.
    try: return pathlib.Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()[0] != "Z"
    except OSError: return False

def main():
    zondad = os.path.abspath(sys.argv[1])
    with tempfile.TemporaryDirectory(prefix="zonda-live-agents-") as tmp:
        root = pathlib.Path(tmp).resolve()
        config, run = root / "config", root / "run"
        config.mkdir(mode=0o700)
        shared = {}
        for kind, name in BINS.items():
            shared[kind] = root / kind
            shared[kind].mkdir()
            folder = config / "agents" / kind / "99.0.0/node_modules/.bin"
            folder.mkdir(parents=True)
            (folder / name).write_text(FAKE.replace("@D@", str(shared[kind])))
            (folder / name).chmod(0o755)
        log = open(root / "log", "w+")
        daemon = subprocess.Popen([zondad, "--runtime-dir", run, "--config-dir", config, "--projects-dir", root / "projects"],
            env={"PATH": "/usr/bin", "HOME": tmp}, stdout=log, stderr=log)
        try:
            found = json.loads(wait_for("the daemon", lambda: (run / "daemon.json").exists() and (run / "daemon.json").read_text()))
            port, token = found["port"], found["token"]

            def begin(route, body):
                c = http.client.HTTPConnection("127.0.0.1", port, timeout=40)
                c.request("POST", route, json.dumps(body), {"Authorization": f"Bearer {token}", "Content-Type": "application/json"})
                return c

            def end(c):
                r = c.getresponse()
                got = r.status, json.loads(r.read())
                c.close()
                return got

            status = lambda kind: end(begin("/v1/chats/agent-status", {"profile": kind}))
            pids = lambda kind: (shared[kind] / "pids").read_text().split() if (shared[kind] / "pids").exists() else []

            code, got = status("codex")
            check(code == 200 and got["state"] == "signed_out" and "project_dir" not in got, "signed out without a project", got)
            check([(m["id"], m["kind"]) for m in got["auth_methods"]] == [("chat-gpt", "browser"), ("api-key", "api_key")], "says how to sign in", got)
            check(end(begin("/v1/chats/agent-sign-in", {"profile": "codex", "method_id": "nope"}))[0] == 400, "an unknown method is refused")

            first = begin("/v1/chats/agent-sign-in", {"profile": "codex"})
            wait_for("the page", lambda: len(pids("codex")) == 1)
            started = time.monotonic()
            with concurrent.futures.ThreadPoolExecutor(8) as pool:
                states = [a[1]["state"] for a in pool.map(status, ["codex", "gemini-cli"] * 3)]
            check(states == ["signed_out"] * 6 and time.monotonic() - started < 10, "checks go on during a sign-in", states)

            again = begin("/v1/chats/agent-sign-in", {"profile": "codex"})
            check(end(first)[0] == 409, "asking again replaces the sign-in")
            wait_for("the second page", lambda: len(pids("codex")) == 2)
            check(not alive(pids("codex")[0]) and alive(pids("codex")[1]), "only the newer one runs")

            again.close()
            wait_for("the agent to end", lambda: not alive(pids("codex")[1]))
            check(status("codex")[1]["state"] == "signed_out", "a dropped request ends its sign-in")

            other = begin("/v1/chats/agent-sign-in", {"profile": "gemini-cli", "method_id": "chat-gpt"})
            wait_for("the other page", lambda: pids("gemini-cli"))
            (shared["gemini-cli"] / "finish").touch()
            code, got = end(other)
            check(code == 200 and got["state"] == "ready", "another agent signs in afterwards, and the answer says so", got)
            check("jo@" not in json.dumps(got), "whose account it is stays with the agent")

            check(daemon.poll() is None, "the daemon is still there")
            last = begin("/v1/chats/agent-sign-in", {"profile": "codex"})
            wait_for("the last page", lambda: len(pids("codex")) == 3)
            started = time.monotonic()
            daemon.terminate()
            daemon.wait(10)
            wait_for("the last agent to end", lambda: not alive(pids("codex")[2]))
            check(time.monotonic() - started < 5, "stopping the daemon ends a sign-in")
            last.close()
            check(not any("session/prompt" in (d / "heard").read_text() for d in shared.values()), "nobody was sent a prompt")
            log.seek(0)
            said = log.read()
            check("jo@" not in said and token not in said, "nothing private is in the log")
        finally:
            if daemon.poll() is None: daemon.kill(); daemon.wait()

main()
