#!/usr/bin/env python3
"""Changes a project's files under a real Blood zondad.

    live_files.py ZONDAD

Once as usual, and once with a system that lets it listen to no folder (`unshare`, so nobody else's
limit changes). Then it must say so, still see changed media, and reload plugins when it is asked to.
"""
import hashlib, json, os, pathlib, struct, subprocess, sys, tempfile, time, zlib

sys.dont_write_bytecode = True
from live_jobs import Daemon, Listener, check, wait_for

SKILL = "---\nid: {0}\nname: {0}\ndescription: Something.\n---\n\nDo it.\n"
chunk = lambda t, d: struct.pack(">I", len(d)) + t + d + struct.pack(">I", zlib.crc32(t + d))


def png(width, height):
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)) + chunk(b"IDAT", zlib.compress((b"\0" + b"\x10\x80\xf0" * width) * height)) + chunk(b"IEND", b"")


def usual(d, listener, project, picture, root):
    size = lambda: [(m["width"], m["height"]) for m in json.loads((project / "zonda.json").read_text())["media"].values()]
    settled = lambda: (time.sleep(1.5), len(listener.heard))[1]
    before = settled()
    check(size() == [(4, 3)] and listener.heard.count(b'"type":"diff"') == 1, "an import is one edit, without an echo", listener.heard)

    # Written where it lies, in steps that are closer together than a file has to rest.
    since, whole = time.time(), png(9, 5)
    with open(picture, "wb", buffering=0) as f:
        for at in range(0, len(whole), 10): f.write(whole[at:at + 10]); time.sleep(0.05)
    done = time.time()
    wait_for("the new picture", 5, lambda: size() == [(9, 5)])
    check(time.time() - done < 1.5, f"a picture that was written in steps is in use {time.time() - done:.2f} s after the last of them")
    settled()
    check(listener.heard.count(b'"type":"diff"') == 2 and picture.read_bytes() == whole, "that was one change, and the file is as it was written", listener.heard)

    at = len(listener.heard)
    picture.unlink()
    wait_for("the picture to be missed", 5, lambda: b"media_files_changed" in listener.heard[at:])
    at = len(listener.heard)
    picture.write_bytes(whole)
    wait_for("the picture to be back", 5, lambda: b"media_files_changed" in listener.heard[at:])
    check(settled() and listener.heard.count(b'"type":"diff"') == 2, "it may go and come back without an edit", listener.heard)

    fonts = pathlib.Path(__file__).resolve().parents[3] / "tests" / "fixtures" / "fonts"
    (root / "words.ttf").write_bytes((fonts / "zonda-fixture-block.ttf").read_bytes())
    d.post("/v1/projects/media/import", {"project_dir": str(project), "source_path": str(root / "words.ttf")})
    font = lambda: next(m for m in json.loads((project / "zonda.json").read_text())["media"].values() if m["kind"] == "font")
    settled()
    new = (fonts / "zonda-fixture-slow.ttf").read_bytes()
    at = len(listener.heard)
    (project / font()["asset_path"]).write_bytes(new)
    wait_for("the new font", 5, lambda: font()["sha256"] == hashlib.sha256(new).hexdigest())
    settled()
    check(listener.heard[at:].count(b'"type":"diff"') == 1, "a font that is replaced is one change", listener.heard[at:])

    # What we may not read is no reason to speak of a limit.
    locked = project / "plugins" / "locked"
    locked.mkdir(parents=True)
    locked.chmod(0)
    time.sleep(2)
    for folder in (project / "plugins" / "skills", root / "config" / "skills"):
        at = len(listener.heard)
        folder.mkdir(parents=True, exist_ok=True)
        (folder / "new.md").write_text(SKILL.format("new"))
        wait_for("news of the skill", 5, lambda: b"plugins_changed" in listener.heard[at:])
        settled()
        check(listener.heard[at:].count(b"plugins_changed") == 1, f"a skill in {folder.parent.name} is told of once", listener.heard[at:])
    check(b"file_watch_limited" not in listener.heard, "nothing is said about a limit")
    process_idle(d)
    locked.chmod(0o700)


def process_idle(d):
    def spent():
        fields = pathlib.Path(f"/proc/{d.pid}/stat").read_text().rsplit(")", 1)[1].split()
        return (int(fields[11]) + int(fields[12])) / os.sysconf("SC_CLK_TCK")
    from_, _ = spent(), time.sleep(5)
    used = (spent() - from_) / 5
    check(used < 0.02, f"with nothing to do it takes {used * 100:.1f} % of a processor")


def limited(d, listener, project, picture, root):
    wait_for("word of the limit", 10, lambda: b"file_watch_limited" in listener.heard)
    check(json.dumps(str(project)).encode() in listener.heard, "the window with the project hears that the limit was reached")
    picture.write_bytes(png(9, 5))
    wait_for("the new picture", 5, lambda: b'"width":9' in listener.heard)
    check(listener.heard.count(b"file_watch_limited") <= 2, "changed media are seen all the same, and the limit is not repeated", listener.heard)
    skills = project / "plugins" / "skills"
    skills.mkdir(parents=True, exist_ok=True)
    (skills / "late.md").write_text(SKILL.format("late"))
    listed = d.post("/v1/skills/reload", {"project_dir": str(project), "config_dir": str(root / "config")})
    check("late" in json.dumps(listed), "skills are still reloaded by hand", listed)
    check(d.post("/v1/projects/open", {"path": str(project)}), "projects are still opened")


def main():
    zondad = pathlib.Path(sys.argv[1]).resolve()
    for case, limit in ((usual, None), (limited, 0)):
        with tempfile.TemporaryDirectory(prefix="zonda-live-files-") as folder:
            root = pathlib.Path(folder).resolve()
            for name in ("home", "run", "config", "projects"): (root / name).mkdir(mode=0o700)
            env = {"PATH": os.environ["PATH"], "HOME": str(root / "home"), "XDG_RUNTIME_DIR": str(root / "run")}
            command = [zondad, "--runtime-dir", root / "run", "--config-dir", root / "config", "--projects-dir", root / "projects"]
            if limit is not None: command = ["unshare", "-Ur", "sh", "-c", f'echo {limit} > /proc/sys/user/max_inotify_watches && exec "$@"', "sh", *command]
            with open(root / "log", "wb") as log: process = subprocess.Popen(command, env=env, stdout=log, stderr=log)
            try:
                found = root / "run" / "daemon.json"
                at = wait_for("daemon.json", 30, lambda: found.exists() and json.loads(found.read_text()))
                d = Daemon(at["port"], at["token"])
                d.pid = process.pid
                project = pathlib.Path(d.post("/v1/projects/new", {"name": "Files", "dir": str(root / "projects" / "Files")})["project_dir"])
                listener = Listener(d, project)
                time.sleep(0.7)
                (root / "in.png").write_bytes(png(4, 3))
                d.post("/v1/projects/media/import", {"project_dir": str(project), "source_path": str(root / "in.png")})
                asset = next(iter(json.loads((project / "zonda.json").read_text())["media"].values()))["asset_path"]
                case(d, listener, project, project / asset, root)
                check(process.poll() is None, "the daemon is still there")
                listener.close()
            finally:
                process.terminate()
                process.wait(20)


main()
