"""Compares relink and consolidate with Rust, and kills them at every step. See README.md."""

import argparse
import concurrent.futures
import difflib
import hashlib
import json
import os
import re
import shutil
import signal
import stat
import subprocess
import sys
from pathlib import Path

TIME = "2026-12-23T12:00:00Z"
LARGE = 25 * 1024 * 1024 + 4096
VIDEO, VIDEO2, VIDEO3 = "v1_bt709_quads.mp4", "v1_yuv444p_clip.mp4", "media_quads.mp4"
AUDIO, IMAGE, IMAGE2 = "media_cover.flac", "a2_sample_quad.png", "image_quad.bmp"
FONT, FONT2 = "fonts/zonda-fixture-block.ttf", "fonts/zonda-fixture-block-alt.ttf"

CASES = {}
KILLS = {}


def case(fn):
    CASES[fn.__name__.replace("_", "-")] = fn
    return fn


def kill(fn):
    KILLS[fn.__name__.replace("_", "-")] = fn
    return fn


def sha(path):
    with open(path, "rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


class Tools:
    def __init__(self, args):
        self.rust, self.blood, self.shim = args.rust, args.blood, args.shim
        self.fixtures = Path(args.fixtures).resolve()
        names = [VIDEO, VIDEO2, VIDEO3, AUDIO, IMAGE, IMAGE2, FONT, FONT2]
        out = self.oracle("describe", *[str(self.fixtures / n) for n in names])
        self.records = dict(zip(names, map(json.loads, out.splitlines())))

    def oracle(self, *args):
        done = subprocess.run([self.rust, *args], capture_output=True, text=True, timeout=60)
        if done.returncode != 0:
            raise RuntimeError(f"Rust: {args[0]}: {done.stdout}{done.stderr}")
        return done.stdout.rstrip("\n")


class Scene:
    """A project in `root/project` with files around it."""

    def __init__(self, tools, root):
        self.tools, self.root = tools, Path(root)
        shutil.rmtree(self.root, onexc=unlock) if self.root.exists() else None
        self.project = self.root / "project"
        self.project.mkdir(parents=True)
        self.media, self.locked = {}, []

    def path(self, name):
        return str(self.root / name)

    def file(self, name, content=None, size=None):
        """A copy of a fixture, or a file with these bytes; `size` appends an empty `free` box."""
        to = self.root / name
        to.parent.mkdir(parents=True, exist_ok=True)
        if isinstance(content, bytes):
            to.write_bytes(content)
        else:
            shutil.copyfile(self.tools.fixtures / content, to)
        if size:
            with open(to, "r+b") as f:
                rest = size - f.seek(0, 2)
                f.write(rest.to_bytes(4, "big") + b"free")
                f.truncate(size)
        return str(to)

    def ref(self, id, fixture, path, storage="path_reference", **fields):
        """The record of a fixture that the project says is at `path`."""
        record = dict(self.tools.records[fixture], id=id, storage=storage, asset_path=str(path))
        self.media[id] = record | fields

    def outside(self, id, fixture, name, size=None):
        path = self.file(name, fixture, size)
        extra = {"sha256": sha(path), "size_bytes": size} if size else {}
        self.ref(id, fixture, path, **extra)

    def local(self, id, fixture, name, storage="copied_asset"):
        self.file(f"project/assets/{name}", fixture)
        self.ref(id, fixture, f"assets/{name}", storage)

    def link(self, name, target):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.symlink_to(target)
        return str(path)

    def fifo(self, name):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        os.mkfifo(path)
        return str(path)

    def dir(self, name):
        (self.root / name).mkdir(parents=True, exist_ok=True)
        return self.path(name)

    def lock(self, name, mode=0):
        """Takes permissions away once everything is in place."""
        self.locked.append((self.root / name, mode))

    def save(self):
        self.tools.oracle("new", str(self.project))
        file = self.project / "zonda.json"
        doc = json.loads(file.read_text())
        doc["media"] = self.media
        file.write_text(json.dumps(doc, indent=2, ensure_ascii=False))
        for path, mode in self.locked:
            path.chmod(mode)

    def unlock(self):
        for path, _ in self.locked:
            path.chmod(0o755)

    def tree(self):
        """Every file: its kind, permissions and contents."""
        out = {}
        for at in sorted(self.root.rglob("*")):
            info, name = at.lstat(), str(at.relative_to(self.root))
            kind = stat.filemode(info.st_mode)
            if stat.S_ISLNK(info.st_mode):
                out[name] = f"{kind} {os.readlink(at)}"
            elif not stat.S_ISREG(info.st_mode):
                out[name] = kind
            elif at.suffix == ".json":
                out[name] = f"{kind}\n{at.read_text()}"
            else:
                out[name] = f"{kind} {info.st_size} {sha(at)}"
        return out

    def originals(self):
        """The files that were there before: the same inode, time and number of links after it."""
        out = {}
        for at in self.root.rglob("*"):
            info = at.lstat()
            if stat.S_ISREG(info.st_mode) and at.suffix != ".json":
                out[str(at)] = (info.st_ino, info.st_size, info.st_mtime_ns, info.st_nlink, info.st_mode)
        return out


def unlock(fn, path, _):
    """For rmtree: a folder without permissions."""
    os.chmod(os.path.dirname(path), 0o755)
    os.chmod(path, 0o755)
    shutil.rmtree(path, onexc=unlock) if os.path.isdir(path) else os.unlink(path)


# Commands. The arguments after the project folder and the time.


def relink(s, id, candidate, mode="any"):
    return ["relink-file", str(s.project), TIME, mode, id, str(candidate)]


def search(s, dir="found", id="-", mode="any"):
    return ["relink-dir", str(s.project), TIME, mode, id, str(s.root / dir)]


def consolidate(s, *ids, time=TIME):
    return ["consolidate", str(s.project), time, *ids]


# One chosen file.


@case
def relink_moved_file(s):
    s.ref("m", VIDEO, "/gone/clip.mp4")
    return relink(s, "m", s.file("found/other name ñ.mp4", VIDEO), "strict")


@case
def relink_changed_file(s):
    s.ref("m", VIDEO, "/gone/clip.mp4")
    return relink(s, "m", s.file("found/clip.mp4", VIDEO2))


@case
def relink_changed_file_strict(s):
    s.ref("m", VIDEO, "/gone/clip.mp4")
    return relink(s, "m", s.file("found/clip.mp4", VIDEO2), "strict")


@case
def relink_image(s):
    s.ref("m", IMAGE, "/gone/a.png")
    return relink(s, "m", s.file("found/a.bmp", IMAGE2))


@case
def relink_audio(s):
    s.ref("m", AUDIO, "/gone/a.flac")
    return relink(s, "m", s.file("found/a.flac", AUDIO))


def wrong_kind(name, has, gets):
    def scene(s):
        s.ref("m", has, "assets/a.ttf" if has == FONT else "/gone/a", "copied_asset" if has == FONT else "path_reference")
        return relink(s, "m", s.file("found/a", gets))

    CASES[f"relink-wrong-kind-{name}"] = scene


for name, has, gets in [
    ("video-image", VIDEO, IMAGE), ("image-video", IMAGE, VIDEO), ("audio-font", AUDIO, FONT),
    ("font-audio", FONT, AUDIO), ("video-audio", VIDEO, AUDIO),
]:
    wrong_kind(name, has, gets)


def bad_candidate(name, make):
    def scene(s):
        s.ref("m", VIDEO, "/gone/clip.mp4")
        return relink(s, "m", make(s))

    CASES[f"relink-candidate-{name}"] = scene


def locked_file(s):
    path = s.file("found/clip.mp4", VIDEO)
    s.lock("found/clip.mp4")
    return path


def through_linked_folder(s):
    s.file("real/clip.mp4", VIDEO)
    s.link("linked", "real")
    return s.path("linked/clip.mp4")


for name, make in {
    "symlink": lambda s: s.link("l.mp4", s.file("found/clip.mp4", VIDEO)),
    "dangling-symlink": lambda s: s.link("l.mp4", "nothing"),
    "in-linked-folder": through_linked_folder,
    "folder": lambda s: s.dir("found"),
    "fifo": lambda s: s.fifo("found/clip.mp4"),
    "device": lambda s: "/dev/null",
    "empty": lambda s: s.file("found/clip.mp4", b""),
    "missing": lambda s: s.path("found/clip.mp4"),
    "below-a-file": lambda s: s.file("found/clip.mp4", VIDEO) + "/x",
    "text": lambda s: s.file("found/clip.mp4", b"not a video, only words\n"),
    "cut-off": lambda s: s.file("found/clip.mp4", (s.tools.fixtures / VIDEO).read_bytes()[:900]),
    "cut-off-png": lambda s: s.file("found/clip.png", (s.tools.fixtures / IMAGE).read_bytes()[:20]),
    "cut-off-font": lambda s: s.file("found/clip.ttf", (s.tools.fixtures / FONT).read_bytes()[:200]),
    "traversal": lambda s: s.path("found/../project/zonda.json"),
    "locked": locked_file,
    "project-file": lambda s: str(s.project / "zonda.json"),
}.items():
    bad_candidate(name, make)


@case
def relink_unknown_id(s):
    return relink(s, "nobody", s.file("found/clip.mp4", VIDEO))


@case
def relink_file_in_assets(s):
    s.ref("m", VIDEO, "assets/old.mp4", "copied_asset")
    return relink(s, "m", s.file("project/assets/new.mp4", VIDEO))


@case
def relink_file_in_assets_subfolder(s):
    s.ref("m", VIDEO, "/gone/old.mp4")
    return relink(s, "m", s.file("project/assets/sub/new.mp4", VIDEO))


@case
def relink_reflinked_same_place(s):
    s.local("m", VIDEO, "a.mp4", "reflinked_asset")
    return relink(s, "m", s.path("project/assets/a.mp4"))


@case
def relink_reflinked_other_place(s):
    s.ref("m", VIDEO, "assets/a.mp4", "reflinked_asset")
    return relink(s, "m", s.file("project/assets/b.mp4", VIDEO))


@case
def relink_file_in_project_outside_assets(s):
    s.ref("m", VIDEO, "/gone/old.mp4")
    return relink(s, "m", s.file("project/clip.mp4", VIDEO))


def font_scene(name, prepare=lambda s: None, source="found/my font.ttf", mode="any"):
    def scene(s):
        s.ref("f", FONT, "assets/lost.ttf", "copied_asset")
        path = s.file(source, FONT)
        prepare(s)
        return relink(s, "f", path, mode)

    CASES[f"relink-font-{name}"] = scene


font_scene("outside")
font_scene("strict", mode="strict")
font_scene("in-assets", source="project/assets/b.ttf")
font_scene("name-taken", lambda s: s.file("project/assets/my font.ttf", FONT2))
font_scene("already-there", lambda s: s.file("project/assets/my font.ttf", FONT))
font_scene("both-names-taken", lambda s: (
    s.file("project/assets/my font.ttf", FONT2),
    s.file(f"project/assets/my font-{s.tools.records[FONT]['sha256'][:8]}.ttf", FONT2)))
font_scene("target-is-symlink", lambda s: s.link("project/assets/my font.ttf", s.path("found/my font.ttf")))
font_scene("target-is-dangling-symlink", lambda s: s.link("project/assets/my font.ttf", s.path("made.ttf")))
font_scene("target-is-folder", lambda s: s.dir("project/assets/my font.ttf"))
font_scene("target-is-fifo", lambda s: s.fifo("project/assets/my font.ttf"))
font_scene("assets-is-symlink", lambda s: s.link("project/assets", s.dir("elsewhere")))
font_scene("assets-is-file", lambda s: s.file("project/assets", b"x"))
font_scene("assets-read-only", lambda s: (s.dir("project/assets"), s.lock("project/assets", 0o555)))
# The font is copied, and then the document can't be written: the copy has to go again.
font_scene("commit-fails", lambda s: (s.dir("project/assets"), s.lock("project", 0o555)))


# A folder to search.


@case
def search_finds_renamed_before_same_name(s):
    s.ref("m", VIDEO, "/gone/clip.mp4")
    s.file("found/a/clip.mp4", VIDEO2)
    s.file("found/z/renamed.mp4", VIDEO)
    return search(s)


@case
def search_falls_back_to_name(s):
    s.ref("m", VIDEO, "/gone/clip.mp4")
    s.file("found/b/clip.mp4", VIDEO2)
    s.file("found/a/clip.mp4", VIDEO3)
    return search(s)


@case
def search_name_of_wrong_kind(s):
    s.ref("m", VIDEO, "/gone/clip.mp4")
    s.file("found/a/clip.mp4", IMAGE)
    s.file("found/b/clip.mp4", VIDEO2)
    return search(s)


@case
def search_strict_ignores_name(s):
    s.ref("m", VIDEO, "/gone/clip.mp4")
    s.file("found/clip.mp4", VIDEO2)
    return search(s, mode="strict")


@case
def search_several(s):
    s.ref("a", VIDEO, "/gone/a.mp4")
    s.ref("b", VIDEO2, "/gone/b.mp4")
    s.ref("c", FONT, "assets/c.ttf", "copied_asset")
    s.ref("d", IMAGE, "/gone/nowhere.png")
    s.ref("e", FONT2, "assets/e.ttf", "copied_asset")
    s.local("here", AUDIO, "here.flac")
    s.file("found/1.mp4", VIDEO)
    s.file("found/x/2.mp4", VIDEO2)
    s.file("found/x/y/f.ttf", FONT)
    s.file("found/y/f.ttf", FONT2)
    return search(s)


@case
def search_one_id(s):
    s.ref("a", VIDEO, "/gone/a.mp4")
    s.ref("b", VIDEO2, "/gone/b.mp4")
    s.file("found/1.mp4", VIDEO)
    s.file("found/2.mp4", VIDEO2)
    return search(s, id="b")


@case
def search_one_id_not_found(s):
    s.ref("a", VIDEO, "/gone/a.mp4")
    s.dir("found")
    return search(s, id="a")


@case
def search_nothing_found(s):
    s.ref("a", VIDEO, "/gone/a.mp4")
    s.dir("found")
    return search(s)


@case
def search_unknown_id(s):
    s.dir("found")
    return search(s, id="nobody")


@case
def search_bad_id(s):
    s.dir("found")
    return search(s, id="a/b")


@case
def search_nothing_missing(s):
    s.local("a", VIDEO, "a.mp4")
    return search(s, "no such folder")


def search_depth(depth):
    def scene(s):
        s.ref("a", VIDEO, "/gone/a.mp4")
        s.file("found/" + "d/" * depth + "a.mp4", VIDEO)
        return search(s)

    CASES[f"search-depth-{depth}"] = scene


search_depth(8)
search_depth(9)


def search_many(others):
    def scene(s):
        s.ref("a", VIDEO, "/gone/a.mp4")
        folder = Path(s.dir("found/sub"))
        for n in range(others):
            (folder.parent / f"{n:04}.txt").touch()
        s.file("found/sub/a.mp4", VIDEO)
        return search(s)

    CASES[f"search-after-{others}-entries"] = scene


# With `sub` itself, the file is entry 4096 and entry 4097.
search_many(4094)
search_many(4095)


def search_root(name, make):
    def scene(s):
        s.ref("a", VIDEO, "/gone/a.mp4")
        make(s)
        return search(s)

    CASES[f"search-root-{name}"] = scene


for name, make in {
    "missing": lambda s: None,
    "file": lambda s: s.file("found", VIDEO),
    "symlink": lambda s: (s.file("real/a.mp4", VIDEO), s.link("found", "real")),
    "locked": lambda s: (s.file("found/a.mp4", VIDEO), s.lock("found")),
    "locked-subfolder": lambda s: (s.file("found/sub/a.mp4", VIDEO), s.lock("found/sub")),
    "locked-subfolder-but-found": lambda s: (
        s.file("found/a/a.mp4", VIDEO), s.lock("found/a"), s.file("found/b.mp4", VIDEO)),
    "not-searchable": lambda s: (s.file("found/a.mp4", VIDEO), s.lock("found", 0o444)),
    "locked-file": lambda s: (s.file("found/a.mp4", VIDEO), s.lock("found/a.mp4")),
    "links-inside": lambda s: (
        s.file("real/a.mp4", VIDEO), s.link("found/a.mp4", s.path("real/a.mp4")), s.link("found/d", s.path("real"))),
    "fifo-inside": lambda s: (s.fifo("found/a.mp4"), s.file("found/z/a.mp4", VIDEO)),
    "empty-file-inside": lambda s: s.file("found/a.mp4", b""),
    "is-assets": lambda s: (s.file("project/assets/q.mp4", VIDEO), s.link("found", "project/assets")),
}.items():
    search_root(name, make)


@case
def search_in_assets(s):
    s.ref("a", VIDEO, "assets/a.mp4", "copied_asset")
    s.file("project/assets/q.mp4", VIDEO)
    return search(s, "project")


@case
def search_batch_too_large(s):
    for n in range(257):
        s.ref(f"m{n}", VIDEO, f"/gone/{n}.mp4")
    s.file("found/a.mp4", VIDEO)
    return search(s)


@case
def search_largest_batch(s):
    for n in range(256):
        s.ref(f"m{n}", VIDEO, f"/gone/{n}.mp4")
    s.file("found/a.mp4", VIDEO)
    return search(s)


# Consolidate.


@case
def consolidate_all_kinds(s):
    s.outside("video", VIDEO, "a/clip.mp4")
    s.outside("audio", AUDIO, "a/Sound File ñ.FLAC")
    s.outside("image", IMAGE, "b/.hidden.png")
    s.outside("no-extension", VIDEO2, "b/clip")
    s.local("font", FONT, "f.ttf")
    s.local("cloned", VIDEO3, "g.mp4", "reflinked_asset")
    return consolidate(s)


@case
def consolidate_nothing(s):
    s.local("font", FONT, "f.ttf")
    return consolidate(s)


@case
def consolidate_empty_project(s):
    return consolidate(s)


@case
def consolidate_chosen(s):
    s.outside("a", VIDEO, "a/clip.mp4")
    s.outside("b", VIDEO2, "b/clip.mp4")
    s.local("c", IMAGE, "c.png")
    return consolidate(s, "b", "c", "b")


@case
def consolidate_unknown_id(s):
    s.outside("a", VIDEO, "a/clip.mp4")
    return consolidate(s, "a", "nobody")


@case
def consolidate_bad_id(s):
    s.outside("a", VIDEO, "a/clip.mp4")
    return consolidate(s, "../a")


@case
def consolidate_same_names(s):
    s.outside("a", VIDEO, "a/clip.mp4")
    s.outside("b", VIDEO2, "b/clip.mp4")
    s.outside("c", VIDEO3, "c/clip.mp4")
    return consolidate(s)


@case
def consolidate_same_contents(s):
    s.outside("a", VIDEO, "a/clip.mp4")
    s.outside("b", VIDEO, "b/clip.mp4")
    s.outside("c", VIDEO, "c/other.mp4")
    return consolidate(s)


@case
def consolidate_long_names(s):
    s.outside("a", VIDEO, "a/" + "x" * 251 + ".mp4")
    s.outside("b", VIDEO2, "b/" + "ñ" * 125 + ".mp4")
    s.outside("c", VIDEO3, "c/" + "x" * 251 + ".mp4")
    return consolidate(s)


def taken(name, make, commit_fails=False):
    def scene(s):
        s.outside("a", VIDEO, "a/clip.mp4")
        make(s)
        return consolidate(s)

    CASES[f"consolidate-{name}"] = scene


for name, make in {
    "name-taken": lambda s: s.file("project/assets/clip.mp4", VIDEO2),
    "already-there": lambda s: s.file("project/assets/clip.mp4", VIDEO),
    "target-is-symlink": lambda s: s.link("project/assets/clip.mp4", s.path("a/clip.mp4")),
    "target-is-dangling-symlink": lambda s: s.link("project/assets/clip.mp4", s.path("made.mp4")),
    "target-is-folder": lambda s: s.dir("project/assets/clip.mp4"),
    "target-is-fifo": lambda s: s.fifo("project/assets/clip.mp4"),
    "target-is-locked": lambda s: (s.file("project/assets/clip.mp4", VIDEO2), s.lock("project/assets/clip.mp4")),
    "assets-is-symlink": lambda s: s.link("project/assets", s.dir("elsewhere")),
    "assets-is-file": lambda s: s.file("project/assets", b"x"),
    "assets-read-only": lambda s: (s.dir("project/assets"), s.lock("project/assets", 0o555)),
    "commit-fails": lambda s: (
        s.file("project/assets/other.mp4", VIDEO2), s.lock("project", 0o555)),
    "commit-fails-already-there": lambda s: (
        s.file("project/assets/clip.mp4", VIDEO), s.lock("project", 0o555)),
    "history-fails": lambda s: (s.dir("project/.zonda"), s.lock("project/.zonda", 0o555)),
}.items():
    taken(name, make)


@case
def consolidate_bad_time(s):
    s.outside("a", VIDEO, "a/clip.mp4")
    return consolidate(s, time="yesterday")


def bad_source(name, make):
    """The second of two sources is bad: nothing may be written for the first."""

    def scene(s):
        s.outside("a", VIDEO, "a/clip.mp4")
        s.ref("b", VIDEO2, make(s))
        return consolidate(s)

    CASES[f"consolidate-source-{name}"] = scene


for name, make in {
    "missing": lambda s: s.path("b/clip.mp4"),
    "changed": lambda s: s.file("b/clip.mp4", VIDEO3),
    "empty": lambda s: s.file("b/clip.mp4", b""),
    "folder": lambda s: s.dir("b/clip.mp4"),
    "fifo": lambda s: s.fifo("b/clip.mp4"),
    "device": lambda s: "/dev/zero",
    "symlink": lambda s: s.link("b/clip.mp4", s.file("c/clip.mp4", VIDEO2)),
    "dangling-symlink": lambda s: s.link("b/clip.mp4", "nothing"),
    "locked": lambda s: (s.file("b/clip.mp4", VIDEO2), s.lock("b/clip.mp4"))[0],
    "in-locked-folder": lambda s: (s.file("b/clip.mp4", VIDEO2), s.lock("b"))[0],
}.items():
    bad_source(name, make)


@case
def consolidate_large(s):
    s.outside("a", VIDEO, "a/large.mp4", LARGE)
    s.outside("b", VIDEO2, "b/large.mp4", LARGE)
    return consolidate(s)


@case
def consolidate_large_already_there(s):
    s.outside("a", VIDEO, "a/large.mp4", LARGE)
    s.file("project/assets/large.mp4", VIDEO, LARGE)
    return consolidate(s)


@case
def consolidate_at_copy_limit(s):
    s.outside("a", VIDEO, "a/large.mp4", 25 * 1024 * 1024)
    s.outside("b", VIDEO2, "a/larger.mp4", 25 * 1024 * 1024 + 1 + 8)
    return consolidate(s)


@case
def consolidate_batch_too_large(s):
    for n in range(257):
        s.ref(f"m{n}", VIDEO, f"/gone/{n}.mp4")
    return consolidate(s)


@case
def consolidate_broken_document(s):
    s.outside("a", VIDEO, "a/clip.mp4", None)
    s.media["a"]["sha256"] = "xyz"
    return consolidate(s)


def normal(text):
    text = re.sub(r"\.tmp\.[0-9a-f.]+", ".tmp.N", text)
    # Rust's own text of an I/O error inside an error of the document or engine; foreign text.
    lines = text.split("\n")
    if lines[0].startswith(("ERR Doc.", "ERR Engine.")):
        lines[0] = re.sub(r" \(os error \d+\)", "", lines[0])
    return "\n".join(lines)


def compare(tools, work, name):
    """Runs both sides in the same place, one after the other. Returns the differences."""
    sides, problems = [], []
    for side, program in (("Rust", tools.rust), ("Blood", tools.blood)):
        scene = Scene(tools, work / name)
        command = CASES[name](scene)
        scene.save()
        scene.unlock()
        before = scene.originals()
        for path, mode in scene.locked:
            path.chmod(mode)
        try:
            done = subprocess.run([program, *command], capture_output=True, text=True, timeout=30)
            code, out, err = done.returncode, normal(done.stdout), done.stderr
        except subprocess.TimeoutExpired:
            code, out, err = "hangs", "", ""
        scene.unlock()
        after = scene.originals()
        for path, was in before.items():
            if after.get(path, ())[:4] != was[:4]:
                problems.append(f"{side} changed {path}: {was} -> {after.get(path)}")
        for path in after:
            if ".tmp." in path:
                problems.append(f"{side} left {path}")
        if err:
            problems.append(f"{side} says {err}")
        sides.append({"exit": code, "output": out, **scene.tree()})
    rust, blood = sides
    for key in sorted(rust.keys() | blood.keys()):
        if rust.get(key) != blood.get(key):
            texts = [str(side.get(key)).split("\n") for side in sides]
            lines = difflib.unified_diff(*texts, "Rust", "Blood", lineterm="", n=0)
            problems.append(key + "".join(f"\n    {line}" for line in lines))
    shutil.rmtree(work / name)
    first = rust["output"].split("\n")[0]
    return problems, " ".join(first.split()[:2]) if first.startswith("ERR") else "ok"


# Requests that are killed.


@kill
def kill_consolidate(s):
    s.outside("a", VIDEO, "a/clip.mp4")
    s.outside("b", VIDEO2, "b/clip.mp4")
    s.outside("c", IMAGE, "b/there.png")
    s.file("project/assets/there.png", IMAGE)
    s.local("d", AUDIO, "own.flac")
    return consolidate(s)


@kill
def kill_consolidate_large(s):
    s.outside("a", VIDEO, "a/large.mp4", LARGE)
    return consolidate(s)


@kill
def kill_relink_from_folder(s):
    s.ref("a", FONT, "assets/lost.ttf", "copied_asset")
    s.ref("b", VIDEO, "/gone/clip.mp4")
    s.ref("c", FONT2, "assets/lost2.ttf", "copied_asset")
    s.file("found/x/renamed.ttf", FONT)
    s.file("found/renamed.ttf", FONT2)
    s.file("found/clip.mp4", VIDEO)
    s.file("project/assets/other.flac", AUDIO)
    return search(s, mode="strict")


@kill
def kill_relink_file(s):
    s.ref("a", FONT, "assets/lost.ttf", "copied_asset")
    s.file("project/assets/font.ttf", FONT2)
    return relink(s, "a", s.file("found/font.ttf", FONT))


JSON_FILES = ("zonda.json", ".zonda/undo_history.json")


def documents(scene):
    """The two JSON files, with the place of the scene taken out."""
    out = []
    for name in JSON_FILES:
        file = scene.project / name
        out.append(file.read_text().replace(str(scene.root), "ROOT") if file.exists() else None)
    return out


def prepare(tools, root, name):
    """A scene whose project has an earlier edit, so that there is an undo history to lose."""
    scene = Scene(tools, root)
    command = KILLS[name](scene)
    scene.outside("edited", IMAGE2, "own/edited.bmp")
    scene.save()
    done = subprocess.run(
        [tools.blood, *relink(scene, "edited", scene.path("own/edited.bmp"))], capture_output=True, text=True)
    if done.returncode != 0:
        raise RuntimeError(done.stdout + done.stderr)
    return scene, command


def run_killed(tools, root, name, at, finished):
    """Kills the request at one call. Returns the call (None: it wasn't reached) and the problems."""
    scene, command = prepare(tools, root, name)
    old, before = documents(scene), scene.originals()
    missing_before = len(json.loads(tools.oracle("open", str(scene.project))))
    contents = {sha(p) for p in before}
    log = root.with_suffix(".log")
    log.unlink(missing_ok=True)
    env = os.environ | {"LD_PRELOAD": tools.shim, "ZONDA_KILL_AT": str(at), "ZONDA_KILL_LOG": str(log)}
    done = subprocess.run([tools.blood, *command], capture_output=True, text=True, env=env, timeout=30)
    calls = log.read_text().split()
    problems = []

    def check(stage, new):
        now = documents(scene)
        for file, was, will, text in zip(JSON_FILES, old, new, now):
            if text not in (was, will):
                problems.append(f"{stage}: {file} is neither the old nor the new one: {text!r:.300}")
        after = scene.originals()
        for path, was in before.items():
            if after.get(path, ())[:4] != was[:4]:
                problems.append(f"{stage}: {path} changed")
        for path in after.keys() - before.keys():
            if ".tmp." not in path and sha(path) not in contents:
                problems.append(f"{stage}: {path} is not whole")
        try:
            return json.loads(tools.oracle("open", str(scene.project)))
        except RuntimeError as err:
            problems.append(f"{stage}: Rust can't open the project: {err}")

    if finished is None:
        if done.returncode != 0:
            problems.append(f"without a kill: {done.stdout}{done.stderr}")
        missing = check("without a kill", documents(scene))
        if missing != []:
            problems.append(f"without a kill: still missing: {missing}")
        result = documents(scene)
        shutil.rmtree(root)
        return calls, problems, result

    if done.returncode != -signal.SIGKILL or len(calls) != at:
        problems.append(f"not killed: exit {done.returncode}, {len(calls)} calls")
    missing = check("after the kill", finished)
    if missing is not None and len(missing) > missing_before:
        problems.append(f"after the kill: the project lost files: {missing}")

    # The next start does the work, over whatever was left.
    again = subprocess.run([tools.blood, *command], capture_output=True, text=True, timeout=30)
    if again.returncode != 0:
        problems.append(f"the next run fails: {again.stdout}{again.stderr}")
    text = (scene.project / "zonda.json").read_text().replace(str(scene.root), "ROOT")
    if json.loads(text)["media"] != json.loads(finished[0])["media"]:
        problems.append("the next run ends in other media")
    if check("after the next run", documents(scene)) != []:
        problems.append("after the next run: files are missing")
    if not problems:
        shutil.rmtree(root)
        log.unlink()
    return calls, problems, None


def main():
    parser = argparse.ArgumentParser()
    for name in ("--rust", "--blood", "--shim", "--fixtures", "--work"):
        parser.add_argument(name, required=True)
    parser.add_argument("--jobs", type=int, default=min(6, os.cpu_count() or 1))
    parser.add_argument("only", nargs="*", help="cases by name")
    args = parser.parse_args()
    unknown = set(args.only) - CASES.keys() - KILLS.keys()
    if unknown:
        parser.error(f"no such case: {', '.join(sorted(unknown))}")
    tools, work = Tools(args), Path(args.work).resolve()
    shutil.rmtree(work, onexc=unlock) if work.exists() else None
    work.mkdir(parents=True)

    def chosen(table):
        return [n for n in table if not args.only or n in args.only]

    failed, results = 0, {}
    with concurrent.futures.ThreadPoolExecutor(args.jobs) as pool:
        runs = [(n, pool.submit(compare, tools, work, n)) for n in chosen(CASES)]
        for name, run in runs:
            problems, result = run.result()
            results[result] = results.get(result, 0) + 1
            failed += bool(problems)
            for problem in problems:
                print(f"DIFFERENT {name}: {problem}")
        if runs:
            print(f"compared {len(runs)} requests with Rust, {failed} different: "
                  + ", ".join(f"{k} {v}" for k, v in sorted(results.items())))

        for name in chosen(KILLS):
            calls, problems, finished = run_killed(tools, work / name, name, 0, None)
            steps = [pool.submit(run_killed, tools, work / f"{name}-{at}", name, at, finished)
                     for at in range(1, len(calls) + 1)]
            bad = [(0, p) for p in problems]
            for at, step in enumerate(steps, 1):
                bad += [(at, p) for p in step.result()[1]]
            for at, problem in bad:
                print(f"BROKEN {name} at call {at} ({calls[at - 1] if at else '-'}): {problem}")
            failed += bool(bad)
            counts = ", ".join(f"{c} {calls.count(c)}" for c in dict.fromkeys(calls))
            print(f"{name}: killed at each of {len(calls)} calls ({counts}), {len({a for a, _ in bad})} broken")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
