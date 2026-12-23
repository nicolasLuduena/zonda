"""What a project must contain after a list of edits, worked out without either daemon."""

import copy
import hashlib
import json
import os

SECOND = 705_600_000
CLIP = 64 * SECOND
TRACKS = 12


def project_json(title):
    """A project with one timed composition `c` whose tracks hold one long clip each."""
    now = "2026-01-01T00:00:00Z"
    one = {"num": 1, "den": 1}
    place = {"x": 0.0, "y": 0.0, "scale_x": 1.0, "scale_y": 1.0, "rotation_deg": 0.0}
    tracks = [{
        "id": f"t{i}", "name": f"T{i}", "kind": "video", "visible": True,
        "clips": [{"id": f"t{i}-0", "name": "A", "media_id": "m", "timeline_in": 0, "duration": CLIP, "source_in": 0,
                   "playback_rate": one, "opacity": 1.0, "transform": place}],
    } for i in range(TRACKS)]
    media = {"id": "m", "kind": "video", "storage": "copied_asset", "asset_path": "assets/m.mp4", "sha256": "a" * 64,
             "size_bytes": 4096, "width": 128, "height": 96, "duration": CLIP}
    timeline = {"width": 128, "height": 96, "background": {"r": 0.0, "g": 0.0, "b": 0.0, "a": 1.0},
                "frame_rate": {"num": 30, "den": 1}, "duration": 2 * CLIP, "tracks": tracks}
    return {"schema_version": 1, "title": title, "created_at": now, "updated_at": now, "media": {"m": media},
            "compositions": {"c": {"id": "c", "name": "C", "body": {"kind": "timed", "timeline": timeline}}}, "ext": {}}


def create(client, name):
    """Creates a project through the daemon and puts [[project_json]] in it."""
    folder = client.ok("/v1/projects/new", {"name": name})["project_dir"]
    write_project(folder, project_json(name))
    return folder


def write_project(folder, project):
    """Changes the file as another program would, in one step."""
    beside = os.path.join(folder, "zonda.json.new")
    with open(beside, "w") as f:
        json.dump(project, f, indent=2)
    os.replace(beside, os.path.join(folder, "zonda.json"))


def read_project(folder):
    with open(os.path.join(folder, "zonda.json")) as f:
        return json.load(f)


# The commands. Blood's engine has all but `replace` and `reload`, which wait for `zonda.engine` to restore
# snapshots. A transaction with one of those goes to the Rust daemon whole.

def split(track, clip, at, new):
    return {"type": "split_clip", "composition_id": "c", "track_id": track, "clip_id": clip, "split_at": at, "new_clip_id": new}


def trim(track, clip, start, duration, source):
    return {"type": "trim_clip", "composition_id": "c", "track_id": track, "clip_id": clip, "timeline_in": start,
            "duration": duration, "source_in": source}


def move(track, clip, start):
    return {"type": "move_clip", "composition_id": "c", "track_id": track, "clip_id": clip, "new_timeline_in": start}


def define(name, value):
    return {"type": "define_variable", "variable": {"id": name, "value": {"type": "string", "value": value}}}


def assign(name, value):
    return {"type": "set_variable", "variable_id": name, "value": {"type": "string", "value": value}}


def forget(name):
    return {"type": "delete_variable", "variable_id": name}


def replace(project, **variables):
    """Puts `project` in place of the whole document, with `variables` set in it."""
    project = copy.deepcopy(project)
    for name, value in variables.items():
        project.setdefault("variables", {})[name] = {"id": name, "value": {"type": "string", "value": value}}
    return {"type": "restore_document", "document": project}


def reload():
    """Forgets a transcript that nobody has: it changes nothing, and is as small as a command gets."""
    return {"type": "restore_transcript_docs", "transcripts": {"nobody": None}}


def add_transcript(folder, words):
    """Writes the transcript `tr` as a transcription does, one second per word, and answers the command
    that puts it in the project."""
    doc = {"schema_version": 1, "id": "tr", "source_media_id": "m", "language": "en",
           "words": [{"index": i, "text": w, "start": i * SECOND, "end": (i + 1) * SECOND} for i, w in enumerate(words)]}
    text = (json.dumps(doc, indent=2) + "\n").encode()
    path = "assets/transcripts/tr.json"
    os.makedirs(os.path.join(folder, "assets/transcripts"), exist_ok=True)
    with open(os.path.join(folder, path), "wb") as f:
        f.write(text)
    return {"type": "register_transcript", "transcript": {
        "id": "tr", "source_media_id": "m", "language": "en", "asset_path": path, "sha256": hashlib.sha256(text).hexdigest(),
        "size_bytes": len(text), "word_count": len(words), "duration": len(words) * SECOND}}


def cut_word(n):
    return {"type": "transcript_cut", "composition_id": "c", "transcript_id": "tr", "mode": "delete_spans",
            "spans": [{"kind": "words", "start_index": n, "end_index": n}]}


def essence(project):
    """The parts of a project that the commands above can change."""
    tracks = project["compositions"]["c"]["body"]["timeline"]["tracks"]
    clips = {t["id"]: {c["id"]: (c["timeline_in"], c["duration"], c["source_in"]) for c in t["clips"]} for t in tracks}
    return {"clips": clips, "variables": {k: v["value"]["value"] for k, v in project.get("variables", {}).items()}}


def after(state, commands):
    # A state shares what did not change with the one before it, as there are many thousands.
    state = {"clips": dict(state["clips"]), "variables": dict(state["variables"])}
    variables = state["variables"]
    for c in commands:
        kind = c["type"]
        if kind in ("define_variable", "set_variable"):
            name = c["variable"]["id"] if kind == "define_variable" else c["variable_id"]
            if (name in variables) != (kind == "set_variable"):
                raise ValueError(f"{kind} of {name} cannot have worked")
            variables[name] = (c["variable"] if kind == "define_variable" else c)["value"]["value"]
        elif kind == "delete_variable":
            del variables[c["variable_id"]]
        elif kind == "restore_document":
            state = essence(c["document"])
            variables = state["variables"]
        elif kind == "restore_transcript_docs":
            pass
        else:
            clips = state["clips"][c["track_id"]] = dict(state["clips"][c["track_id"]])
            start, duration, source = clips[c["clip_id"]]
            if kind == "split_clip":
                left = c["split_at"] - start
                if not 0 < left < duration or c["new_clip_id"] in clips:
                    raise ValueError(f"the split of {c['clip_id']} cannot have worked")
                clips[c["clip_id"]] = (start, left, source)
                clips[c["new_clip_id"]] = (c["split_at"], duration - left, source + left)
            elif kind == "trim_clip":
                clips[c["clip_id"]] = (c["timeline_in"], c["duration"], c["source_in"])
            else:
                clips[c["clip_id"]] = (c["new_timeline_in"], duration, source)
    return state


class Model:
    """Replays answered edits in the order of their revisions."""

    def __init__(self, revision, state):
        self.revision, self.state = revision, state
        self.states = {revision: state}
        self.done, self.undone = [], []

    def apply(self, edit):
        """`edit` is (base revision, revision, kind, argument)."""
        base, revision, kind, what = edit
        if base != self.revision or revision != base + 1:
            raise ValueError(f"revision {self.revision} is followed by an edit from {base} to {revision}")
        if kind == "undo":
            self.undone.append(self.state)
            self.state = self.done.pop()
        elif kind == "redo":
            self.done.append(self.state)
            self.state = self.undone.pop()
        else:
            self.done.append(self.state)
            self.undone = []
            self.state = after(self.state, what) if kind == "tx" else self.states[what]
        self.revision = revision
        self.states[revision] = self.state
