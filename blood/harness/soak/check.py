"""One client after the other: what the daemon answers, what everyone sees, and what is on disk."""

import hashlib
import json
import os
import threading
import time

from daemon import Daemon, Follower, expect
from model import (CLIP, SECOND, add_transcript, assign, create, cut_word, define, essence, move, project_json, read_project, replace,
                   split, trim, write_project)

FILES = ("zonda.json", ".zonda/undo_history.json")


def read(folder, name):
    with open(os.path.join(folder, name), "rb") as f:
        return f.read()


class Steps:
    """Takes the steps and looks at what every follower is told."""

    def __init__(self, daemon):
        self.daemon = daemon
        self.client = daemon.client()
        self.folder = create(self.client, "Check")
        self.taken = 0
        self.one = Follower(daemon, self.folder)
        self.all = Follower(daemon)

    def step(self, says, path, body, status=200, events=None):
        body = {"project_dir": self.folder, **body}
        got, text = self.client.post_text(path, body)
        expect(got == status, f"{says}: answered {got} instead of {status}: {text[:400]}")
        self.note(says, events)
        return json.loads(text)

    def note(self, says, events):
        # What the first follower was told long ago, the second one was too.
        one, everyone = self.one.rest(), self.all.rest(0.1)
        expect(one == everyone, f"{says}: the two followers were told different things")
        kinds = [e["type"] for e in one]
        expect(events is None or kinds == events, f"{says}: told {kinds} instead of {events}")
        self.taken += 1

    def edit(self, says, commands, status=200, events=("diff",)):
        return self.step(says, "/v1/projects/tx", {"transaction": {"label": says, "commands": commands}}, status, list(events))

    def files(self):
        return [hashlib.sha256(read(self.folder, name)).hexdigest() for name in FILES]

    def heard(self, says, words):
        """The transcript has these words, or is not there when they are None."""
        found = self.step(f"{says}: the transcript", "/v1/projects/transcript/doc", {"transcript_id": "tr"}, events=[]).get("transcript")
        got = found and [w["text"] for w in found["words"]]
        expect(got == words, f"{says}: the transcript is {got} instead of {words}")

    def by_hand(self, title):
        write_project(self.folder, project_json(title))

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
        self.agree("after a few edits")

        self.edit("define a variable", [define("u", "1")])
        self.edit("a project in place of the project", [replace(read_project(self.folder), v="1")])
        self.agree("after a replaced project")
        self.edit("a small edit after it", [split("t1", "t1-0", 8 * SECOND, "t1-1")])
        self.edit("both kinds in one transaction", [replace(read_project(self.folder), v="2"), split("t2", "t2-0", 8 * SECOND, "t2-1")])
        self.agree("after both kinds")

        before = self.files()
        self.edit("a transaction whose second half is refused", [split("t3", "t3-0", 8 * SECOND, "t3-1"), define("v", "3")], 400, [])
        self.edit("a refused transaction with a whole project",
                  [replace(read_project(self.folder), v="3"), split("t0", "nothing", 8 * SECOND, "t0-9")], 400, [])
        self.edit("a small edit that is refused", [split("t0", "nothing", 8 * SECOND, "t0-9")], 400, [])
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
        taken = made["snapshot"]["snapshot_id"]
        self.edit("change what the snapshot holds", [split("t4", "t4-0", 8 * SECOND, "t4-1"), assign("v", "4")])
        self.edit("and once more", [split("t5", "t5-0", 8 * SECOND, "t5-1")])
        self.step("restore", "/v1/projects/snapshots/restore", {"snapshot_id": taken}, events=["diff"])
        state = self.agree("after the restore")
        expect(state["project"]["variables"]["v"]["value"]["value"] == "2", "the snapshot was not restored")
        self.step("undo the restore", "/v1/projects/undo", {}, events=["diff"])
        self.step("a snapshot that is not there", "/v1/projects/snapshots/restore",
                  {"snapshot_id": "snap-000000000000000000000000-000099"}, 404, [])
        self.step("list the snapshots", "/v1/projects/snapshots/list", {}, events=[])

        worked, text = self.client.tool("dispatch_transaction", {
            "project_dir": self.folder, "transaction": {"label": "agent", "commands": [split("t6", "t6-0", 8 * SECOND, "t6-1")]}})
        expect(worked, f"the agent's edit failed: {text}")
        self.note("an agent's edit", ["diff"])
        self.edit("an edit on top of the agent's", [move("t6", "t6-1", 20 * SECOND)])
        self.agree("after the agent")

        said = ["one", "two", "three"]
        self.heard("before there is one", None)
        self.edit("register a transcript", [add_transcript(self.folder, said)])
        self.heard("registered", said)
        made = self.step("take a snapshot with the transcript", "/v1/projects/snapshots/create", {"label": "Said"}, events=[])
        taken = made["snapshot"]["snapshot_id"]
        self.edit("cut a word", [cut_word(1)])
        self.heard("cut", ["one", "three"])
        self.step("undo the cut", "/v1/projects/undo", {}, events=["diff"])
        self.heard("the cut undone", said)
        self.step("undo the transcript", "/v1/projects/undo", {}, events=["diff"])
        self.heard("undone", None)
        self.step("redo the transcript", "/v1/projects/redo", {}, events=["diff"])
        self.heard("done again", said)
        self.step("redo the cut", "/v1/projects/redo", {}, events=["diff"])
        self.heard("cut again", ["one", "three"])
        self.step("restore the transcript", "/v1/projects/snapshots/restore", {"snapshot_id": taken}, events=["diff"])
        self.heard("restored", said)
        self.agree("after the transcript")

        self.by_hand("Changed by hand")
        self.edit("an edit on top of a change by hand", [split("t0", "t0-0", 4 * SECOND, "hand")], events=["resync_required", "diff"])
        state = self.agree("after a change by hand")
        expect(essence(state["project"])["clips"]["t0"]["hand"] == (4 * SECOND, CLIP - 4 * SECOND, 4 * SECOND), "the edit is lost")
        self.edit("a project in place of the project, last", [replace(read_project(self.folder), w="1")])
        self.agree("at the end")

        self.edit("an edit before two changes by hand", [split("t1", "t1-0", 8 * SECOND, "t1-1")])
        self.by_hand("By hand, once")
        self.step("the first is announced", "/v1/projects/snapshot", {}, events=["resync_required"])
        self.step("another question between them", "/v1/media-jobs/list", {}, events=[])
        self.by_hand("By hand, twice")
        state = self.step("so is the second", "/v1/projects/snapshot", {}, events=["resync_required"])
        expect(state["project"]["title"] == "By hand, twice", "the second change by hand is lost")

        # An agent's call that names no project may be about any of them.
        self.edit("an edit before an agent's call", [split("t2", "t2-0", 8 * SECOND, "t2-1")])
        self.client.ok("/v1/mcp", {"jsonrpc": "2.0", "id": 1, "method": "tools/list"})
        self.note("a call that names no project", [])
        self.step("another question after it", "/v1/media-jobs/list", {}, events=[])
        self.by_hand("By hand, thrice")
        self.step("a change by hand after it", "/v1/projects/snapshot", {}, events=["resync_required"])


def by_hand_any_time(steps, rounds):
    """Another program changes the project at any time around the moment the daemon looks."""
    daemon, missed = steps.daemon, []
    client = daemon.client()
    for i in range(rounds):
        steps.client.ok("/v1/projects/tx", {"project_dir": steps.folder, "transaction": {
            "label": f"round {i}", "commands": [split("t9", "t9-0", 8 * SECOND, "t9-1")]}})
        hand = threading.Timer(i % 20 / 1000, steps.by_hand, (f"round {i}",))
        hand.start()
        client.ok("/v1/media-jobs/list", {"project_dir": steps.folder})
        hand.join()
        state = client.ok("/v1/projects/snapshot", {"project_dir": steps.folder})
        expect(state["project"]["title"] == f"round {i}", f"round {i}: a read did not show the change by hand")
        for name, follower in (("one", steps.one), ("all", steps.all)):
            first = follower.next(5)
            expect(first and first["type"] == "diff", f"round {i}: told {first and first['type']} about an edit")
            second = follower.next(5)
            if not second or second["type"] != "resync_required":
                missed.append((i, name))
            follower.rest(0.1)
    expect(not missed, f"{len(missed)} changes by hand were not announced: {missed}")


def pipes(steps):
    """A pipe where a file should be holds up nobody."""
    daemon = steps.daemon
    folder = os.path.join(daemon.projects, "Piped")
    os.makedirs(folder)
    os.mkfifo(os.path.join(folder, ".gitignore"))
    began = time.monotonic()
    clients = [daemon.client() for _ in range(6)]
    for client in clients:
        client.send("/v1/projects/new", {"name": "Piped", "dir": folder})
    worked, text = steps.client.tool("inspect_project", {"project_dir": steps.folder})
    expect(worked, f"an agent's call failed: {text}")
    for client in clients:
        status, text = client.receive()
        expect(status == 400 and "expected a regular file at" in text, f"a project with a pipe: {status} {text[:300]}")
    expect(time.monotonic() - began < 5, "a pipe held up the daemon")
    expect(not os.path.exists(os.path.join(folder, "zonda.json")), "a refused project was made")


def check(args, scratch):
    with Daemon(args.zondad, os.path.join(scratch, "check")) as daemon:
        steps = Steps(daemon)
        steps.run()
        by_hand_any_time(steps, 60)
        pipes(steps)
        folder = steps.folder
        before = steps.client.ok("/v1/projects/snapshot", {"project_dir": folder})
        daemon.process.kill()
        daemon.process.wait()
    with Daemon(args.zondad, os.path.join(scratch, "again")) as daemon:
        state = daemon.client().ok("/v1/projects/snapshot", {"project_dir": folder})
        expect(state == before, "the project is not as it was before the daemon was killed")
    print(f"check: {steps.taken} steps gave the answers and events they should; every change by hand was announced, "
          "a pipe held up nobody, and a killed daemon lost nothing")
