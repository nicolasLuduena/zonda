#!/usr/bin/env python3
"""Writes the project that `song_card.desk` works on: the reel of `tap-beats-project.py` before it has a song, and
beside it `Song.flac`, a minute of clicks whose tags say what it is called.

  python3 apps/zonda_ui/flows/song-card-project.py DIR
"""
import json
import pathlib
import subprocess
import sys

HERE = pathlib.Path(__file__).resolve().parent


def main() -> None:
    root = pathlib.Path(sys.argv[1]).resolve()
    subprocess.run([sys.executable, str(HERE / "tap-beats-project.py"), str(root)], check=True)
    at = root / "zonda.json"
    project = json.loads(at.read_text())
    for gone in ("audio_tracks", "ext"):
        del project[gone]
    del project["media"]["m-song"]
    at.write_text(json.dumps(project, indent=2) + "\n")
    subprocess.run(["ffmpeg", "-v", "error", "-y", "-stream_loop", "7", "-i", str(root / "assets" / "song.wav"), "-metadata", "title=Canción de Agua",
                    "-metadata", "artist=Río", str(root.parent / "Song.flac")], check=True)
    (root / "assets" / "song.wav").unlink()


if __name__ == "__main__":
    main()
