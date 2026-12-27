"""Many clients edit the same projects at once.

Every answered edit is written down. Afterwards the revisions of one project must be 1, 2, 3.. with
one edit each, and replaying them in that order ([[Model]]) must give what every read showed in
between and what is on disk in the end. An edit that was lost, done twice or done to an old state
breaks one of these."""

import collections
import json
import os
import random
import subprocess
import threading
import time

from daemon import Daemon, Follower, Problem, expect, running
from model import Model, SECOND, assign, create, define, essence, forget, move, reload, replace, split, trim

# What a client may hear when others changed the project since it looked.
FAIR = ("not found", "already exists", "nothing to undo", "nothing to redo", "overlap", "invalid timeline edit", "exceeds")


class Project:
    def __init__(self, folder, revision, state):
        self.folder, self.revision, self.state = folder, revision, state
        self.lock = threading.Lock()
        self.edits, self.reads, self.snapshots = [], [], {}
        self.acknowledged = revision
        self.events = {}


class Run:
    def __init__(self, args, daemon, projects):
        self.args, self.daemon, self.projects = args, daemon, projects
        # `over` asks the clients to end, `still` says that they have.
        self.over, self.still = threading.Event(), threading.Event()
        self.problems = []
        self.counts, self.refused = collections.Counter(), collections.Counter()
        self.lock = threading.Lock()
        self.clients = []

    def client(self):
        client = self.daemon.client()
        self.clients.append(client)
        return client

    def count(self, what):
        with self.lock:
            self.counts[what] += 1

    def guard(self, work, *arguments):
        def body():
            try:
                work(*arguments)
            except Exception as e:  # noqa: BLE001: whatever it was, the run has failed
                self.problems.append(f"{work.__name__}: {type(e).__name__}: {e}")
                self.over.set()
        return threading.Thread(target=body, name=work.__name__)

    def edited(self, who, project, kind, what, label, before, answer):
        """Writes down an edit that was answered with success."""
        base, revision = answer["base_revision"], answer["revision"]
        expect(base >= before, f"{who} edited revision {base} after {before} had been answered")
        with project.lock:
            project.edits.append((base, revision, kind, what, label))
            project.acknowledged = max(project.acknowledged, revision)
        self.count(f"{who}: {kind}")

    def no(self, who, says):
        expect(any(f in says for f in FAIR), f"{who} was refused: {says[:300]}")
        with self.lock:
            self.refused[who] += 1

    def post(self, client, who, project, path, body, kind, what=None, label=None):
        """An edit over HTTP. Answers whether it was done."""
        before = project.acknowledged
        status, answer = client.post(path, {"project_dir": project.folder, **body})
        if status == 200:
            self.edited(who, project, kind, what, label, before, answer)
            return True
        expect(status in (400, 404, 409), f"{who} got {status}: {answer}")
        self.no(who, answer["error"])
        return False

    def transaction(self, who, commands):
        with self.lock:
            self.counts["labels"] += 1
            label = f"{who} {self.counts['labels']}"
        return {"label": label, "commands": commands}

    def read(self, client, project):
        before = project.acknowledged
        answer = client.ok("/v1/projects/snapshot", {"project_dir": project.folder})
        expect(answer["revision"] >= before, f"a read showed revision {answer['revision']} after {before} had been answered")
        state = essence(answer["project"])
        with project.lock:
            project.reads.append((answer["revision"], state))
        self.count("read")
        return answer["project"]


def on_track(rng, project, track, names):
    """A command for `track` that is likely to be possible."""
    state = essence(project)
    clips = sorted(state["clips"][track].items(), key=lambda c: c[1])
    at = rng.randrange(len(clips))
    clip, (start, duration, source) = clips[at]
    room = (clips[at + 1][1][0] if at + 1 < len(clips) else 128 * SECOND) - start - duration
    kind = rng.random()
    if duration > 2 * SECOND and len(clips) < 40 and kind < 0.5:
        return split(track, clip, start + rng.randrange(1, duration // SECOND) * SECOND, f"{track}-{next(names)}")
    if room >= SECOND and kind < 0.8:
        return move(track, clip, start + SECOND)
    if duration > SECOND:
        return trim(track, clip, start, duration - SECOND, source)
    return trim(track, clip, start, duration, source)


def variable(rng, project, mine):
    """A change to one of 12 variables."""
    name = f"{mine}.{rng.randrange(12)}"
    if name not in essence(project)["variables"]:
        return define(name, str(rng.random()))
    return forget(name) if rng.random() < 0.2 else assign(name, str(rng.random()))


def with_reload(rng, project, mine):
    """Commands with a whole transcript or project in them. Now and then that is the project as it was read,
    which undoes what others did since."""
    if rng.random() < 0.1:
        return [replace(project, **{f"{mine}.0": str(rng.random())})]
    return [variable(rng, project, mine), reload()]


def editor(run, who, project, seed, track, pause, choose):
    rng, client, names = random.Random(seed), run.client(), iter(range(1, 1 << 40))
    while not run.over.is_set():
        seen = run.read(client, project)
        for _ in range(4):
            tx = run.transaction(who, choose(rng, seen, track, names))
            run.post(client, who, project, "/v1/projects/tx", {"transaction": tx}, "tx", tx["commands"], tx["label"])
            time.sleep(rng.random() * pause)


def agent(run, who, project, seed, track, pause):
    """Edits as an agent does, with a tool."""
    rng, client, names = random.Random(seed), run.client(), iter(range(1, 1 << 40))
    while not run.over.is_set():
        tx = run.transaction(who, [on_track(rng, run.read(client, project), track, names)])
        before = project.acknowledged
        worked, text = client.tool("dispatch_transaction", {"project_dir": project.folder, "transaction": tx})
        if worked:
            run.edited(who, project, "tx", tx["commands"], tx["label"], before, json.loads(text))
        else:
            run.no(who, text)
        time.sleep(rng.random() * pause)


def historian(run, who, project, seed, pause):
    rng, client = random.Random(seed), run.client()
    while not run.over.is_set():
        for kind in ["undo"] * rng.randrange(1, 5) + ["redo"] * rng.randrange(0, 5):
            run.post(client, who, project, f"/v1/projects/{kind}", {}, kind)
        time.sleep(rng.random() * pause)


def traveller(run, who, project, seed, pause):
    """Takes Time Travel snapshots, lists them and goes back to them."""
    rng, client = random.Random(seed), run.client()
    while not run.over.is_set():
        before = project.acknowledged
        made = client.ok("/v1/projects/snapshots/create", {"project_dir": project.folder, "label": f"{who} {len(project.snapshots)}"})["snapshot"]
        expect(made["revision"] >= before, f"a snapshot of revision {made['revision']} after {before} had been answered")
        with project.lock:
            project.snapshots[made["snapshot_id"]] = made["revision"]
            known = dict(project.snapshots)
        run.count("snapshot create")
        time.sleep(rng.random() * pause)
        listed = client.ok("/v1/projects/snapshots/list", {"project_dir": project.folder})["snapshots"]
        expect(known.items() <= {s["snapshot_id"]: s["revision"] for s in listed}.items(), "a snapshot is missing from the list")
        run.count("snapshot list")
        chosen = rng.choice(sorted(known))
        run.post(client, who, project, "/v1/projects/snapshots/restore", {"snapshot_id": chosen}, "restore", known[chosen])
        time.sleep(rng.random() * pause)


def command_line(run, program, project, seed, track, pause):
    """A `zonda` in a process of its own for every edit."""
    who, rng, names = f"cli {os.path.basename(program)}", random.Random(seed), iter(range(1, 1 << 40))
    client = run.client()
    folders = ["--runtime-dir", run.daemon.runtime, "--config-dir", run.daemon.config]
    while not run.over.is_set():
        seen = run.read(client, project)
        kind = rng.choice(("tx", "tx", "tx", "undo", "redo"))
        tx = run.transaction(who, rng.choice((lambda: [on_track(rng, seen, track, names)], lambda: with_reload(rng, seen, track)))())
        words = ["tx", "apply", "--inline", json.dumps(tx)] if kind == "tx" else [kind]
        before = project.acknowledged
        done = subprocess.run([program, *words, "--project", project.folder, "--json", *folders], stdin=subprocess.DEVNULL,
                              capture_output=True, text=True, timeout=60)
        if done.returncode == 0:
            run.edited(who, project, kind, tx["commands"] if kind == "tx" else None, tx["label"] if kind == "tx" else None,
                       before, json.loads(done.stdout))
        else:
            run.no(who, done.stderr)
        time.sleep(rng.random() * pause)


def follow(run, name, follower, projects):
    """Collects the events until all clients have ended and nothing more comes."""
    seen = {p.folder: [] for p in projects}
    while (message := follower.next(1)) is not None or not run.still.is_set():
        if message is None:
            continue
        if message["type"] in ("diff", "resync_required"):
            diff = message.get("diff", {})
            seen[message["project_dir"]].append((message["type"], message.get("base_revision"), message.get("revision"), diff.get("label")))
            run.count("event")
    for p in projects:
        p.events[name] = seen[p.folder]


def verify(run, project):
    """Fails unless every answered edit happened once, in one order that everyone saw."""
    edits = sorted(project.edits, key=lambda e: e[1])
    model = Model(project.revision, project.state)
    try:
        for edit in edits:
            model.apply(edit[:4])
    except (ValueError, KeyError, IndexError) as e:
        raise Problem(f"revision {model.revision} of {project.folder}: {type(e).__name__}: {e}") from e
    for revision, state in project.reads:
        expect(revision in model.states and state == model.states[revision], f"a read showed another revision {revision} than the edits give")
    wanted = [(e[0], e[1]) for e in edits]
    labels = {e[1]: e[4] for e in edits if e[2] == "tx"}
    for name, events in project.events.items():
        resyncs = [e for e in events if e[0] != "diff"]
        expect(not resyncs, f"{name} was asked to start over {len(resyncs)} times")
        told = [(e[1], e[2]) for e in events]
        if told != wanted:
            at = next((i for i, (a, b) in enumerate(zip(told, wanted)) if a != b), min(len(told), len(wanted)))
            who = [e for e in edits if e[1] in range(wanted[max(at - 2, 0)][1], wanted[min(at, len(wanted) - 1)][1] + 3)]
            raise Problem(f"{name} saw {len(told)} of {len(wanted)} edits; at {told[max(at - 2, 0):at + 3]} the answers were "
                          f"{[(e[0], e[1], e[2], e[4]) for e in who]}")
        expect(all(labels.get(e[2], e[3]) == e[3] for e in events), f"{name} was told of another edit")
    with open(os.path.join(project.folder, "zonda.json")) as f:
        disk = json.load(f)
    with open(os.path.join(project.folder, ".zonda", "undo_history.json")) as f:
        history = json.load(f)
    expect(essence(disk) == model.state, "the file is not what the edits give")
    expect(history["revision"] == model.revision, "the history has another revision")
    body = {"project_dir": project.folder}
    for path in ("/v1/projects/snapshot", "/v1/projects/snapshots/list"):
        answer = run.daemon.client().ok(path, body)
        if path.endswith("snapshot"):
            expect(answer["project"] == disk and answer["revision"] == model.revision, "the daemon does not have what is on disk")
        else:
            # Restoring a snapshot automatically preserves the prior state as a `kind == "auto"`
            # snapshot (`by == "zonda"`, label `"Before going back to ..."`) at the pre-restore
            # `base_revision` unless an identical snapshot already exists (`Session.keep_before_restore`).
            snaps = answer["snapshots"]
            snap_ids = [s["snapshot_id"] for s in snaps]
            expect(len(snap_ids) == len(set(snap_ids)), "duplicate snapshot_id in snapshots list")
            manual_snaps = [s for s in snaps if s.get("kind") != "auto"]
            auto_snaps = [s for s in snaps if s.get("kind") == "auto"]
            manual_map = {s["snapshot_id"]: s["revision"] for s in manual_snaps}
            expect(manual_map == project.snapshots, "the list of snapshots is another one")
            restore_base_revs = {e[0] for e in edits if e[2] == "restore"}
            auto_revs = [s["revision"] for s in auto_snaps]
            expect(len(auto_snaps) <= len(restore_base_revs), "more auto snapshots than restore edits")
            expect(len(auto_revs) == len(set(auto_revs)), "duplicate revision among auto snapshots")
            expect(
                all(
                    s.get("by") == "zonda"
                    and s.get("label", "").startswith("Before going back to ")
                    and s["revision"] in restore_base_revs
                    for s in auto_snaps
                ),
                "an unexpected auto snapshot appeared",
            )
    return len(edits)


def soak(args, scratch):
    with Daemon(args.zondad, scratch) as daemon:
        client, projects = daemon.client(), []
        for i in range(args.projects):
            folder = create(client, f"Soak {i}")
            state = client.ok("/v1/projects/snapshot", {"project_dir": folder})
            projects.append(Project(folder, state["revision"], essence(state["project"])))
        time.sleep(1)
        run = Run(args, daemon, projects)
        followers = [("everyone's follower", Follower(daemon), projects)]
        followers += [(f"follower {i}", Follower(daemon, p.folder), [p]) for p in projects for i in range(2)]
        listeners = [run.guard(follow, run, *f) for f in followers]
        clients = []
        for n, p in enumerate(projects):
            seed = args.seed * 1000 + n * 100
            one = lambda rng, seen, track, names: [on_track(rng, seen, track, names)]
            clients += [run.guard(editor, run, "clips", p, seed + i, f"t{i}", 0.05, one) for i in range(3)]
            clients += [run.guard(editor, run, "reload", p, seed + 10 + i, f"f{i}", 0.2,
                                  lambda rng, seen, mine, _: with_reload(rng, seen, mine)) for i in range(2)]
            clients.append(run.guard(editor, run, "mixed", p, seed + 20, "t3", 0.3, lambda rng, seen, track, names:
                                     [on_track(rng, seen, track, names), variable(rng, seen, track), reload()]))
            clients.append(run.guard(agent, run, "agent", p, seed + 30, "t4", 0.5))
            clients.append(run.guard(historian, run, "history", p, seed + 40, 0.5))
            clients.append(run.guard(traveller, run, "time travel", p, seed + 50, 3))
            clients += [run.guard(command_line, run, c, p, seed + 60 + i, f"t{5 + i}", 0.5) for i, c in enumerate(args.cli)]
        started = time.monotonic()
        for t in listeners + clients:
            t.start()
        run.over.wait(args.minutes * 60)
        run.over.set()
        for t in clients:
            t.join()
        run.still.set()
        took = time.monotonic() - started
        for t in listeners:
            t.join()
        slowest = sorted((c.slowest for c in run.clients), reverse=True)
        waits = ", ".join(f"{path} {wait:.1f} s at {at - started:.1f} s" for wait, at, path in slowest[:4])
        expect(not run.problems, "; ".join(run.problems) + f"; the longest waits: {waits}")
        edits = [verify(run, p) for p in projects]
        final = [client.ok("/v1/projects/snapshot", {"project_dir": p.folder}) for p in projects]
    expect(not running(daemon.process.pid), "a daemon is still running")
    with Daemon(args.zondad, os.path.join(scratch, "again")) as daemon:
        for p, state in zip(projects, final):
            expect(daemon.client().ok("/v1/projects/snapshot", {"project_dir": p.folder}) == state, "a restart changed a project")
    print(f"soak: {took:.0f} s, seed {args.seed}, {len(projects)} projects, {len(clients)} editing clients, {len(followers)} followers")
    print(f"  the longest waits: {waits}")
    for what, n in sorted(run.counts.items()):
        if what != "labels":
            print(f"  {n:7} {what}")
    print(f"  {sum(run.refused.values()):7} refused with a fair reason")
    print(f"  {sum(edits):7} edits answered, {sum(edits)} found in order, 0 lost, 0 repeated, 0 stale reads ({' + '.join(map(str, edits))})")
