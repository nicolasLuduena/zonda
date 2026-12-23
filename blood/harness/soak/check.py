"""One client after the other: what Blood answers itself, what it passes on, and what everyone sees.

The steps run twice, against Blood's daemon and against Rust's alone. Answers, events and files must
be the same."""

import hashlib
import json
import os
import re
import signal
import time

from daemon import Daemon, Follower, expect, running
from model import CLIP, SECOND, assign, create, define, essence, move, project_json, split, trim, write_project

FILES = ("zonda.json", ".zonda/undo_history.json")


def read(folder, name):
    with open(os.path.join(folder, name), "rb") as f:
        return f.read()


def plain(text, folder, names):
    """Leaves out what differs from run to run: folders, times, and what depends on them."""
    text = text.replace(folder, "PROJECT").replace(os.path.dirname(os.path.dirname(folder)), "SCRATCH")
    for i, name in enumerate(names):
        text = text.replace(name, f"SNAPSHOT-{i}")
    text = re.sub(r"20(?!26-01-01)\d\d-\d\d-\d\dT[\d:.]+Z", "TIME", text)
    text = re.sub(r'"(uncompressed_bytes|compressed_bytes)":\d+', r'"\1":0', text)
    return re.sub(r'"payload_sha256":"\w+"', '"payload_sha256":""', text)


class Steps:
    """Takes the steps against one daemon and writes down what happened."""

    def __init__(self, daemon):
        self.daemon = daemon
        self.client = daemon.client()
        self.folder = create(self.client, "Check")
        self.names = []
        self.seen = []
        self.one = Follower(daemon, self.folder)
        self.all = Follower(daemon)

    def step(self, says, path, body, status=200, events=None):
        body = {"project_dir": self.folder, **body}
        got, text = self.client.post_text(path, body)
        expect(got == status, f"{says}: answered {got} instead of {status}: {text[:400]}")
        self.note(says, got, text, events)
        return json.loads(text)

    def note(self, says, status, text, events):
        one, everyone = self.one.rest(), self.all.rest()
        expect(one == everyone, f"{says}: the two followers were told different things")
        kinds = [e["type"] for e in one]
        expect(events is None or kinds == events, f"{says}: told {kinds} instead of {events}")
        self.seen.append((says, status, plain(text, self.folder, self.names), plain(json.dumps(one), self.folder, self.names)))

    def edit(self, says, commands, status=200, events=("diff",)):
        return self.step(says, "/v1/projects/tx", {"transaction": {"label": says, "commands": commands}}, status, list(events))

    def files(self):
        return [hashlib.sha256(read(self.folder, name)).hexdigest() for name in FILES]

    def agree(self, says):
        """What the daemon answers is what the files say."""
        state = self.step(f"{says}: read", "/v1/projects/snapshot", {}, events=[])
        expect(state["project"] == json.loads(read(self.folder, "zonda.json")), f"{says}: the answer is not what is on disk")
        expect(state["revision"] == json.loads(read(self.folder, FILES[1]))["revision"], f"{says}: another revision than on disk")
        return state

    def run(self):
        self.step("a change by another program is announced", "/v1/projects/snapshot", {}, events=["resync_required"])
        self.edit("split", [split("t0", "t0-0", 8 * SECOND, "t0-1")])
        self.edit("trim", [trim("t0", "t0-1", 8 * SECOND, 4 * SECOND, 8 * SECOND)])
        self.edit("move", [move("t0", "t0-1", 20 * SECOND)])
        self.agree("after Blood's own edits")

        self.edit("a command of another family", [define("v", "1")])
        self.agree("after a command of another family")
        self.edit("a timeline command after it", [split("t1", "t1-0", 8 * SECOND, "t1-1")])
        self.edit("both kinds in one transaction", [split("t2", "t2-0", 8 * SECOND, "t2-1"), assign("v", "2")])
        self.agree("after both kinds")

        before = self.files()
        self.edit("a transaction whose second half is refused", [split("t3", "t3-0", 8 * SECOND, "t3-1"), define("v", "3")], 400, [])
        self.edit("a supported command that is refused", [split("t0", "nothing", 8 * SECOND, "t0-9")], 400, [])
        expect(self.files() == before, "a refused transaction changed the files")

        for i in range(4):
            self.step(f"undo {i}", "/v1/projects/undo", {}, events=["diff"])
        state = self.agree("after four undos")
        expect("v" not in state["project"].get("variables", {}), "the variable is still there")
        for i in range(4):
            self.step(f"redo {i}", "/v1/projects/redo", {}, events=["diff"])
        self.step("a redo too many", "/v1/projects/redo", {}, 400, [])
        self.agree("after four redos")

        made = self.step("take a snapshot", "/v1/projects/snapshots/create", {"label": "Before"}, events=[])
        self.names.append(made["snapshot"]["snapshot_id"])
        self.edit("change what the snapshot holds", [split("t4", "t4-0", 8 * SECOND, "t4-1"), assign("v", "4")])
        self.edit("and once more", [split("t5", "t5-0", 8 * SECOND, "t5-1")])
        self.step("restore", "/v1/projects/snapshots/restore", {"snapshot_id": self.names[0]}, events=["diff"])
        state = self.agree("after the restore")
        expect(state["project"]["variables"]["v"]["value"]["value"] == "2", "the snapshot was not restored")
        self.step("undo the restore", "/v1/projects/undo", {}, events=["diff"])
        self.step("a snapshot that is not there", "/v1/projects/snapshots/restore",
                  {"snapshot_id": "snap-000000000000000000000000-000099"}, 404, [])
        self.step("list the snapshots", "/v1/projects/snapshots/list", {}, events=[])

        worked, text = self.client.tool("dispatch_transaction", {
            "project_dir": self.folder, "transaction": {"label": "agent", "commands": [split("t6", "t6-0", 8 * SECOND, "t6-1")]}})
        expect(worked, f"the agent's edit failed: {text}")
        self.note("an agent's edit", 200, text, ["diff"])
        self.edit("an edit on top of the agent's", [move("t6", "t6-1", 20 * SECOND)])
        self.agree("after the agent")

        other = project_json("Changed by hand")
        write_project(self.folder, other)
        self.edit("an edit on top of a change by hand", [split("t0", "t0-0", 4 * SECOND, "hand")], events=["resync_required", "diff"])
        state = self.agree("after a change by hand")
        expect(essence(state["project"])["clips"]["t0"]["hand"] == (4 * SECOND, CLIP - 4 * SECOND, 4 * SECOND), "the edit is lost")
        self.edit("a variable, last", [define("w", "1")])
        # The Rust daemon does this one, so nothing of Blood's is left for it to notice when [[same_view]]
        # asks it behind Blood's back.
        self.step("what the engine lacks, last", "/v1/projects/snapshots/restore", {"snapshot_id": self.names[0]}, events=["diff"])
        self.agree("at the end")


def without_rust(steps):
    """With the Rust daemon asleep only Blood can answer, and what it cannot must wait."""
    daemon, folder = steps.daemon, steps.folder
    steps.agree("before Rust sleeps")
    os.kill(daemon.child, signal.SIGSTOP)
    try:
        steps.edit("split without Rust", [split("t7", "t7-0", 8 * SECOND, "t7-1")])
        steps.step("undo without Rust", "/v1/projects/undo", {}, events=["diff"])
        steps.step("redo without Rust", "/v1/projects/redo", {}, events=["diff"])
        steps.step("snapshot without Rust", "/v1/projects/snapshots/create", {"label": "Alone"}, events=[])
        steps.step("list without Rust", "/v1/projects/snapshots/list", {}, events=[])
        steps.agree("without Rust")
        revision = json.loads(read(folder, FILES[1]))["revision"]

        waiting = daemon.client()
        waiting.send("/v1/projects/snapshots/restore", {"project_dir": folder, "snapshot_id": steps.names[0]})
        time.sleep(1)
        expect(json.loads(read(folder, FILES[1]))["revision"] == revision, "the engine did what it cannot")
    finally:
        os.kill(daemon.child, signal.SIGCONT)
    status, text = waiting.receive()
    expect(status == 200 and json.loads(text)["base_revision"] == revision, f"the Rust daemon answered {status}: {text[:400]}")
    events = [(e["type"], e.get("revision")) for e in steps.one.rest()]
    expect(events == [("diff", revision + 1)], f"told {events} about the edit that waited")
    steps.all.rest()
    state = steps.agree("after Rust woke up")
    expect(state["revision"] == revision + 1 and "t7-1" not in essence(state["project"])["clips"]["t7"], "the edit that waited is lost")


def same_view(steps):
    """Both daemons answer the same bytes about the project."""
    body = {"project_dir": steps.folder}
    for path in ("/v1/projects/snapshot", "/v1/projects/snapshots/list"):
        ours, theirs = steps.daemon.client().post_text(path, body), steps.daemon.rust_client().post_text(path, body)
        expect(ours == theirs, f"{path}: the two daemons answer differently")


def inherited(daemon):
    """The Rust daemon holds neither our lock nor any of our sockets."""
    def held(pid):
        return {os.readlink(f"/proc/{pid}/fd/{n}") for n in os.listdir(f"/proc/{pid}/fd") if int(n) > 2}
    ours, theirs = held(daemon.process.pid), held(daemon.child)
    own = os.path.join(daemon.runtime, "daemon.lock")
    expect(own in ours and own not in theirs, "the Rust daemon holds our lock")
    shared = {x for x in ours & theirs if x.startswith(("socket:", "pipe:"))}
    expect(not shared, f"the Rust daemon inherited {shared}")


def check(args, scratch):
    seen = {}
    for side, program in (("rust", args.rust), ("blood", args.zondad)):
        folder = os.path.join(scratch, side)
        os.makedirs(folder)
        with Daemon(program, args.rust if side == "blood" else None, folder) as daemon:
            steps = Steps(daemon)
            steps.run()
            seen[side] = list(steps.seen)
            if side == "blood":
                same_view(steps)
                without_rust(steps)
                same_view(steps)
                inherited(daemon)
                child, folder_of_project = daemon.child, steps.folder
                before = steps.client.ok("/v1/projects/snapshot", {"project_dir": folder_of_project})
                daemon.process.kill()
                daemon.process.wait()
                until = time.monotonic() + 10
                while running(child) and time.monotonic() < until:
                    time.sleep(0.02)
                expect(not running(child), "the Rust daemon outlived ours")
        expect(not running(daemon.process.pid) and not (daemon.child and running(daemon.child)), "a daemon is still running")
    with Daemon(args.zondad, args.rust, os.path.join(scratch, "again")) as daemon:
        state = daemon.client().ok("/v1/projects/snapshot", {"project_dir": folder_of_project})
        expect(state == before, "the project is not as it was before the daemon was killed")
    expect(len(seen["rust"]) == len(seen["blood"]), "the two runs took different steps")
    for rust, blood in zip(seen["rust"], seen["blood"]):
        for what, a, b in zip(("name", "status", "answer", "events"), rust, blood):
            expect(a == b, f"{rust[0]}: another {what} than Rust's\n  rust:  {str(a)[:1500]}\n  blood: {str(b)[:1500]}")
    print(f"check: {len(seen['blood'])} steps gave the same answers and events as Rust's daemon alone; "
          "Blood's part worked while the Rust daemon slept, and what it lacks waited for it")
