#!/usr/bin/env python3
"""Drives the reference picture server and checks its results.

Every case is evaluated, text-measured and rendered twice in one process and once more from the
returned scene JSON; then the whole case set is run in a second process and compared byte-for-byte.
The compare mutations at the end prove that the comparator reports a one-pixel change, a one-pixel
layer move and a line-break change.
"""

from __future__ import annotations

import argparse
import json
import os
import shutil
import subprocess
import sys
from pathlib import Path

TICKS_PER_MS = 705_600


def ms(value: int) -> int:
    return value * TICKS_PER_MS


class Pictures:
    def __init__(self, binary: Path, cwd: Path):
        self.binary = binary
        self.cwd = cwd
        self.proc = subprocess.Popen(
            [str(binary)],
            cwd=str(cwd),
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            bufsize=1,
        )
        self.next_id = 1

    def close(self) -> None:
        if self.proc.stdin:
            self.proc.stdin.close()
        code = self.proc.wait(timeout=30)
        err = self.proc.stderr.read() if self.proc.stderr else ""
        if code != 0:
            raise RuntimeError(f"pictures exited with {code}: {err}")

    def request_raw(self, op: str, args: dict) -> str:
        req_id = self.next_id
        self.next_id += 1
        line = json.dumps({"id": req_id, "op": op, "args": args}, separators=(",", ":"))
        assert self.proc.stdin and self.proc.stdout
        self.proc.stdin.write(line + "\n")
        self.proc.stdin.flush()
        answer = self.proc.stdout.readline()
        if not answer:
            err = self.proc.stderr.read() if self.proc.stderr else ""
            raise RuntimeError(f"pictures ended before answering request {req_id}: {err}")
        answer = answer.rstrip("\n")
        prefix = f'{{"id":{req_id},"ok":'
        if not answer.startswith(prefix):
            raise RuntimeError(f"{op} failed: {answer}")
        if not answer.endswith("}"):
            raise RuntimeError(f"malformed answer: {answer}")
        return answer[len(prefix) : -1]

    def request_json(self, op: str, args: dict):
        raw = self.request_raw(op, args)
        return json.loads(raw), raw


def case_list(projects: Path) -> list[tuple[str, dict]]:
    def case(project: str, **args):
        data = {"project": str(projects / project)}
        data.update(args)
        return data

    safe_zones = {
        "safe_zones": {
            "action_safe": [0.05, 0.05, 0.90, 0.90],
            "title_safe": [0.10, 0.10, 0.80, 0.80],
        }
    }
    custom_guides = {
        "rects": [
            {
                "x": 0.1,
                "y": 0.1,
                "width": 0.8,
                "height": 0.8,
                "stroke_px": 3.0,
                "color": {"r": 1.0, "g": 0.4, "b": 0.1, "a": 0.9},
            },
            {
                "x": 0.2,
                "y": 0.2,
                "width": 0.6,
                "height": 0.6,
                "stroke_px": 2.0,
            },
        ]
    }
    return [
        ("shapes", case("shapes", composition="shapes")),
        ("images", case("images", composition="images")),
        ("transforms", case("transforms", composition="transforms")),
        ("pages-p0", case("pages", composition="pages", page=0)),
        ("pages-p1", case("pages", composition="pages", page=1)),
        ("pages-p2", case("pages", composition="pages", page=2)),
        (
            "pages-deliverable-p0",
            case("pages", deliverable="deliverable", page=0),
        ),
        ("pages-deliverable-frame", case("pages", deliverable="deliverable")),
        ("text-scripts", case("text-scripts", composition="text-scripts")),
        ("text-wrap", case("text-wrap", composition="text-wrap")),
        ("project-font", case("project-font", composition="project-font")),
        (
            "captions-karaoke-t150",
            case("captions", composition="karaoke", t=ms(150)),
        ),
        (
            "captions-karaoke-t1200",
            case("captions", composition="karaoke", t=ms(1200)),
        ),
        (
            "captions-highlight-t150",
            case("captions", composition="word-highlight", t=ms(150)),
        ),
        (
            "captions-highlight-t750",
            case("captions", composition="word-highlight", t=ms(750)),
        ),
        (
            "captions-pop-t750",
            case("captions", composition="pop", t=ms(750)),
        ),
        (
            "captions-pop-t1200",
            case("captions", composition="pop", t=ms(1200)),
        ),
        ("effects-filters", case("effects-filters", composition="filters")),
        (
            "effects-crossfade-t600",
            case("effects-transitions", composition="crossfade", t=ms(600)),
        ),
        (
            "effects-crossfade-t1000",
            case("effects-transitions", composition="crossfade", t=ms(1000)),
        ),
        (
            "effects-crossfade-t1400",
            case("effects-transitions", composition="crossfade", t=ms(1400)),
        ),
        (
            "effects-wipe-t1000",
            case("effects-transitions", composition="wipe", t=ms(1000)),
        ),
        ("guides-base", case("guides", composition="guides")),
        (
            "guides-safe-zones",
            {**case("guides", composition="guides"), "guides": safe_zones},
        ),
        (
            "guides-custom",
            {**case("guides", composition="guides"), "guides": custom_guides},
        ),
        ("video-quads-t0", case("video", composition="quads", t=0)),
        ("video-quads-t400", case("video", composition="quads", t=ms(400))),
        ("video-quads-t800", case("video", composition="quads", t=ms(800))),
        (
            "video-bt709-t200",
            case("video", composition="bt709", t=ms(200)),
        ),
    ]


def render_args(eval_args: dict, out_path: Path) -> dict:
    args = dict(eval_args)
    args["out"] = str(out_path)
    return args


def run_case_set(
    pictures: Pictures,
    projects: Path,
    cases: list[tuple[str, dict]],
    out_dir: Path,
    raw_dir: Path,
) -> tuple[dict, list[dict]]:
    texts_summary = []
    for name, args in cases:
        out_dir_case = out_dir / name
        out_dir_case.mkdir(parents=True, exist_ok=True)
        eval_json, eval_raw = pictures.request_json("eval", args)
        (out_dir_case / "scene.json").write_text(eval_raw, encoding="utf-8")
        roundtrip_raw = pictures.request_raw(
            "roundtrip", {"scene_file": str(out_dir_case / "scene.json")}
        )
        if roundtrip_raw != eval_raw:
            raise AssertionError(
                f"{name}: scene JSON did not re-serialize to the same bytes (numbers lost)"
            )
        text_json, text_raw = pictures.request_json(
            "text", {**args, "scene_file": str(out_dir_case / "scene.json")}
        )
        (out_dir_case / "text.json").write_text(text_raw, encoding="utf-8")
        for entry in text_json["texts"]:
            if len(entry["lines"]) != entry["line_count"]:
                raise AssertionError(f"{name}: line_count mismatch: {entry}")
            if len(entry["line_breaks"]) != entry["line_count"]:
                raise AssertionError(f"{name}: line_breaks mismatch: {entry}")
            if entry["line_count"] > 0 and entry["line_breaks"][0] != 0:
                raise AssertionError(f"{name}: first line does not start at 0: {entry}")
        if text_json["texts"]:
            texts_summary.append((name, text_json["texts"]))

        pixels_path = raw_dir / f"{name}.rgba"
        render_json, _ = pictures.request_json(
            "render", render_args(args, pixels_path)
        )
        width, height = render_json["width"], render_json["height"]
        expected_bytes = width * height * 4
        if pixels_path.stat().st_size != expected_bytes:
            raise AssertionError(
                f"{name}: pixel file is {pixels_path.stat().st_size}, expected {expected_bytes}"
            )

        # Same-process repeat through the cached renderer.
        repeat_path = raw_dir / f"{name}.repeat.rgba"
        repeat_json, _ = pictures.request_json(
            "render", render_args(args, repeat_path)
        )
        if repeat_json["sha256"] != render_json["sha256"]:
            raise AssertionError(f"{name}: same-process repeat rendered different bytes")
        if pixels_path.read_bytes() != repeat_path.read_bytes():
            raise AssertionError(f"{name}: same-process repeat pixels differ")

        # Render from the returned scene line alone; it must reproduce the same picture.
        from_scene_path = raw_dir / f"{name}.from-scene.rgba"
        scene_args = {
            "project": args["project"],
            "scene_file": str(out_dir_case / "scene.json"),
            "out": str(from_scene_path),
        }
        if "guides" in args:
            scene_args["guides"] = args["guides"]
        from_scene_json, _ = pictures.request_json("render", scene_args)
        if from_scene_json["sha256"] != render_json["sha256"]:
            raise AssertionError(f"{name}: scene JSON rendered a different picture")
        if pixels_path.read_bytes() != from_scene_path.read_bytes():
            raise AssertionError(f"{name}: scene JSON rendered different pixels")

        shutil.copyfile(pixels_path, out_dir_case / "pixels.rgba")
        (out_dir_case / "meta.json").write_text(
            json.dumps(
                {"width": width, "height": height, "format": "rgba8"},
                separators=(",", ":"),
            ),
            encoding="utf-8",
        )
    return {"cases": len(cases)}, texts_summary


def tree_files(directory: Path) -> list[Path]:
    return sorted(
        p.relative_to(directory) for p in directory.rglob("*") if p.is_file()
    )


def compare_bundles(compare_bin: Path, a: Path, b: Path, extra: list[str]):
    result = subprocess.run(
        [str(compare_bin), *extra, str(a), str(b)],
        capture_output=True,
        text=True,
    )
    return result.returncode, result.stdout + result.stderr


def patch_scene_number(scene_raw: str, layer_id: str, field: str, old: str, new: str) -> str:
    marker = f'"layer_id":"{layer_id}"'
    at = scene_raw.find(marker)
    if at < 0:
        raise AssertionError(f"layer {layer_id} not found in scene")
    needle = f'"{field}":{old}'
    found = scene_raw.find(needle, at)
    if found < 0:
        raise AssertionError(f"{needle} not found after {layer_id}")
    return scene_raw[:found] + f'"{field}":{new}' + scene_raw[found + len(needle) :]


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--pictures", required=True, type=Path)
    parser.add_argument("--compare", required=True, type=Path)
    parser.add_argument("--projects", required=True, type=Path)
    parser.add_argument("--out", required=True, type=Path)
    parser.add_argument("--no-proof", action="store_true")
    args = parser.parse_args()

    out = args.out
    if out.exists():
        shutil.rmtree(out)
    out.mkdir(parents=True)
    out = out.resolve()
    projects = args.projects.resolve()
    cases = case_list(projects)

    run1 = out / "run1"
    run2 = out / "run2"
    raw1 = out / "raw1"
    raw2 = out / "raw2"
    raw1.mkdir()
    raw2.mkdir()

    texts_summary = []
    p1 = Pictures(args.pictures, out)
    try:
        _, texts_summary = run_case_set(p1, projects, cases, run1, raw1)
        # Side operations: audio plan and all static pages.
        audio_args = {
            "project": str(projects / "audio"),
            "composition": "mix",
        }
        audio_json, audio_raw = p1.request_json("audio_plan", audio_args)
        (run1 / "audio-plan.json").write_text(audio_raw, encoding="utf-8")
        pages_args = {"project": str(projects / "pages"), "composition": "pages"}
        pages_json, pages_raw = p1.request_json("pages", pages_args)
        (run1 / "pages.json").write_text(pages_raw, encoding="utf-8")
        gpu_json, _ = p1.request_json("gpu", {})
    finally:
        p1.close()

    if len(audio_json["spans"]) != 2:
        raise AssertionError(f"expected 2 audio spans, got {audio_json}")
    if not any(span["optional_video_audio"] for span in audio_json["spans"]):
        raise AssertionError(f"expected a video-attached audio span: {audio_json}")
    if not any(not span["optional_video_audio"] for span in audio_json["spans"]):
        raise AssertionError(f"expected an explicit audio span: {audio_json}")
    if len(pages_json["scenes"]) != 3:
        raise AssertionError(f"expected 3 pages, got {len(pages_json['scenes'])}")

    p2 = Pictures(args.pictures, out)
    try:
        run_case_set(p2, projects, cases, run2, raw2)
        audio_args = {
            "project": str(projects / "audio"),
            "composition": "mix",
        }
        _, audio_raw2 = p2.request_json("audio_plan", audio_args)
        (run2 / "audio-plan.json").write_text(audio_raw2, encoding="utf-8")
        pages_args = {"project": str(projects / "pages"), "composition": "pages"}
        _, pages_raw2 = p2.request_json("pages", pages_args)
        (run2 / "pages.json").write_text(pages_raw2, encoding="utf-8")
    finally:
        p2.close()

    # Byte-for-byte determinism across two separate processes.
    files1 = tree_files(run1)
    files2 = tree_files(run2)
    if files1 != files2:
        raise AssertionError(f"file lists differ: {files1} vs {files2}")
    for rel in files1:
        if (run1 / rel).read_bytes() != (run2 / rel).read_bytes():
            raise AssertionError(f"second process produced different bytes for {rel}")

    # The comparator must call every run1/run2 pair identical.
    for name, _ in cases:
        code, output = compare_bundles(
            args.compare, run1 / name, run2 / name, ["--max-delta", "0"]
        )
        if code != 0 or not output.startswith("identical"):
            raise AssertionError(f"run1 vs run2 not identical for {name}:\n{output}")

    print(f"gpu: {gpu_json['name']} ({gpu_json['driver']} {gpu_json['driver_info']}, {gpu_json['backend']})")
    print(f"cases: {len(cases)} rendered in one process, {len(texts_summary)} with text")
    print(f"determinism: {len(files1)} files byte-identical in a second process")
    print(f"scene round-trip: {len(cases)} cases re-rendered byte-identically from scene JSON")
    print(f"numbers: {len(cases)} scene JSON objects re-serialized byte-identically")
    print(f"compare: {len(cases)} run1/run2 bundles identical")
    for name, texts in texts_summary:
        for entry in texts:
            print(
                f"text {name}: {entry['kind']} {entry['id']}"
                f" {entry['width']:.3f}x{entry['height']:.3f}"
                f" lines={entry['line_count']} breaks={entry['line_breaks']}"
            )

    if args.no_proof:
        print("proofs: skipped (--no-proof)")
        return 0

    proof = out / "proof"
    proof.mkdir()
    base_shapes = run1 / "shapes"
    shapes_pixels = (base_shapes / "pixels.rgba").read_bytes()

    # 1a. One pixel, +1: only small differences, with count and largest.
    small = proof / "one-pixel-small"
    shutil.copytree(base_shapes, small)
    data = bytearray(shapes_pixels)
    if data[0] >= 255:
        raise AssertionError("expected top-left red channel below 255")
    data[0] += 1
    (small / "pixels.rgba").write_bytes(bytes(data))
    code, output = compare_bundles(
        args.compare,
        base_shapes,
        small,
        ["--max-delta", "2", "--diff", str(proof / "one-pixel-small-diff.png")],
    )
    if code != 0 or not output.startswith("only small differences"):
        raise AssertionError(f"one-pixel small mutation not reported as small:\n{output}")
    if "1 of " not in output or "largest channel delta 1/255" not in output:
        raise AssertionError(f"one-pixel small report lacks count/largest:\n{output}")
    print("proof one-pixel-small:")
    print("\n".join("  " + line for line in output.strip().splitlines()))
    code, output = compare_bundles(
        args.compare, base_shapes, small, ["--max-delta", "0"]
    )
    if code != 1 or not output.startswith("different"):
        raise AssertionError(f"strict one-pixel change was not a failure:\n{output}")
    print("proof one-pixel-small --max-delta 0: different (exit 1)")

    # 1b. One pixel, large delta: different, exit 1, picture written.
    big = proof / "one-pixel-big"
    shutil.copytree(base_shapes, big)
    data = bytearray(shapes_pixels)
    data[0] = (data[0] + 128) % 256
    (big / "pixels.rgba").write_bytes(bytes(data))
    diff_png = proof / "one-pixel-diff.png"
    code, output = compare_bundles(
        args.compare, base_shapes, big, ["--max-delta", "2", "--diff", str(diff_png)]
    )
    if code != 1 or not output.startswith("different"):
        raise AssertionError(f"one-pixel big mutation not reported as different:\n{output}")
    if "1 of " not in output or not diff_png.exists() or diff_png.stat().st_size == 0:
        raise AssertionError(f"one-pixel big report or diff picture missing:\n{output}")
    print("proof one-pixel-big:")
    print("\n".join("  " + line for line in output.strip().splitlines()))

    # 2. Move a layer by one pixel in the scene, render it, compare only pixels.
    base_transforms = run1 / "transforms"
    scene_text = (base_transforms / "scene.json").read_text(encoding="utf-8")
    moved_scene = patch_scene_number(
        scene_text, "layer-image", "x", "120.0", "121.0"
    )
    moved_scene_path = proof / "moved-scene.json"
    moved_scene_path.write_text(moved_scene, encoding="utf-8")
    moved_pixels_path = proof / "moved-pixels.rgba"
    render_json, _ = pictures_json_single(
        args.pictures,
        out,
        "render",
        {
            "project": str(projects / "transforms"),
            "scene_file": str(moved_scene_path),
            "out": str(moved_pixels_path),
        },
    )
    moved = proof / "moved-layer"
    shutil.copytree(base_transforms, moved)
    shutil.copyfile(moved_pixels_path, moved / "pixels.rgba")
    moved_diff = proof / "moved-layer-diff.png"
    code, output = compare_bundles(
        args.compare,
        base_transforms,
        moved,
        ["--max-delta", "2", "--diff", str(moved_diff)],
    )
    if code != 1 or not output.startswith("different"):
        raise AssertionError(f"one-pixel layer move not reported as different:\n{output}")
    if "pixels:" not in output or "largest channel delta" not in output:
        raise AssertionError(f"moved-layer report has no pixel count:\n{output}")
    if not moved_diff.exists() or moved_diff.stat().st_size == 0:
        raise AssertionError("moved-layer diff picture missing")
    print("proof move-layer-one-pixel:")
    print("\n".join("  " + line for line in output.strip().splitlines()))

    # 3. Change one line break: re-run text shaping on a narrower wrap width, compare only text.
    base_text = run1 / "text-wrap"
    base_scene = (base_text / "scene.json").read_text(encoding="utf-8")
    rewrap_scene = patch_scene_number(
        base_scene, "wrap-narrow", "max_width", "160.0", "95.0"
    )
    rewrap_scene_path = proof / "rewrap-scene.json"
    rewrap_scene_path.write_text(rewrap_scene, encoding="utf-8")
    rewrap_text_json, rewrap_text_raw = pictures_json_single(
        args.pictures,
        out,
        "text",
        {
            "project": str(projects / "text-wrap"),
            "scene_file": str(rewrap_scene_path),
        },
    )
    base_text_json = json.loads((base_text / "text.json").read_text(encoding="utf-8"))
    old_entry = next(t for t in base_text_json["texts"] if t["id"] == "wrap-narrow")
    new_entry = next(
        t for t in rewrap_text_json["texts"] if t["id"] == "wrap-narrow"
    )
    if old_entry["line_breaks"] == new_entry["line_breaks"]:
        raise AssertionError("rewrap did not change line breaks")
    linebreak = proof / "line-break"
    shutil.copytree(base_text, linebreak)
    (linebreak / "text.json").write_text(rewrap_text_raw, encoding="utf-8")
    code, output = compare_bundles(
        args.compare, base_text, linebreak, ["--max-delta", "2"]
    )
    if code != 1 or not output.startswith("different"):
        raise AssertionError(f"line-break change not reported as different:\n{output}")
    if "line breaks differ" not in output or "wrap-narrow" not in output:
        raise AssertionError(f"line-break report does not name the break:\n{output}")
    print("proof change-line-break:")
    print("\n".join("  " + line for line in output.strip().splitlines()))
    print(
        f"  breaks {old_entry['line_breaks']} -> {new_entry['line_breaks']}"
    )

    print("all checks passed")
    return 0


def pictures_json_single(binary: Path, cwd: Path, op: str, args: dict):
    p = Pictures(binary, cwd)
    try:
        return p.request_json(op, args)
    finally:
        p.close()


if __name__ == "__main__":
    try:
        sys.exit(main())
    except AssertionError as err:
        print(f"FAILED: {err}", file=sys.stderr)
        sys.exit(1)
