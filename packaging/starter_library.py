#!/usr/bin/env python3
"""The Library's files that come with the app (`packaging/library`), which `tools/library bundle` makes.

  starter_library.py check DIR [--notices FILE]   refuse a set that can't be shipped
  starter_library.py stage DEST                   check this repository's set and copy it to DEST
  starter_library.py notices                      print its list for THIRD-PARTY-NOTICES.md
"""

from __future__ import annotations

import argparse
import hashlib
import json
import re
import shutil
import sys
from pathlib import Path
from typing import Any

REPO_ROOT = Path(__file__).resolve().parents[1]
SOURCE = REPO_ROOT / "packaging" / "library"
NOTICES = REPO_ROOT / "THIRD-PARTY-NOTICES.md"
INDEX = "index.json"
CC0_TEXT = "LICENSE-CC0-1.0.txt"
CC0_SHA256 = "a2010f343487d3f7618affe54f789f5487602331c0a8d03f49e9a7c547cf0499"
# The whole folder has to be smaller than this.
MAX_BYTES = 10_000_000
# What `LIBRARY_LICENCES` in pkg/doc/library.blood accepts.
LICENCES = ("CC0-1.0", "Public domain")
KINDS = ("template", "photo", "sticker", "clip", "sound")
FIELDS = ("id", "title", "author", "source_page", "licence", "licence_page", "date_checked")


class StarterLibraryError(Exception):
    """The set can't be shipped."""


def ordinary_file(path: Path) -> bool:
    return not path.is_symlink() and path.is_file()


def is_positive_int(value: Any) -> bool:
    return type(value) is int and value > 0


def sha256(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def read_items(folder: Path) -> list[dict[str, Any]]:
    """Read and validate the schema shape of `folder/index.json` without following symlinks."""
    index = folder / INDEX
    if folder.is_symlink() or not folder.is_dir() or not ordinary_file(index):
        raise StarterLibraryError(f"{index} can't be read: not an ordinary file in an ordinary folder")
    try:
        data = json.loads(index.read_text(encoding="utf-8"))
    except (OSError, UnicodeDecodeError, ValueError, RecursionError) as exc:
        raise StarterLibraryError(f"{index} can't be read: {exc}") from exc
    if not isinstance(data, dict) or type(data.get("schema_version")) is not int or data["schema_version"] != 1:
        raise StarterLibraryError(f"{index} must have integer `schema_version` == 1")
    items = data.get("items")
    if not isinstance(items, list) or not items:
        raise StarterLibraryError(f"{index} has no items")
    seen_ids: set[str] = set()
    for item in items:
        if not isinstance(item, dict):
            raise StarterLibraryError(f"{index} has an item that is not an object")
        raw_id = item.get("id")
        name = raw_id if isinstance(raw_id, str) and raw_id.strip() else "?"
        for field in FIELDS:
            if not isinstance(item.get(field), str) or not item[field].strip():
                raise StarterLibraryError(f"{name}: `{field}` is missing")
        if item["id"] in seen_ids:
            raise StarterLibraryError(f"{name}: duplicate item `id`")
        seen_ids.add(item["id"])
        kind = item.get("kind")
        if not isinstance(kind, str) or kind not in KINDS:
            raise StarterLibraryError(f"{name}: `kind` {kind!r} is not accepted")
        if "file" not in item:
            raise StarterLibraryError(f"{name}: `file` is missing")
        for part in ("file", "thumbnail", "preview"):
            if part not in item or (part != "file" and item[part] is None):
                continue
            media = item[part]
            if not isinstance(media, dict):
                raise StarterLibraryError(f"{name}: `{part}` must be an object")
            if not isinstance(media.get("sha256"), str):
                raise StarterLibraryError(f"{name}: `{part}.sha256` must be a string")
            if not is_positive_int(media.get("size_bytes")):
                raise StarterLibraryError(f"{name}: `{part}.size_bytes` must be a positive integer")
        if "assets" in item:
            assets = item["assets"]
            if not isinstance(assets, list):
                raise StarterLibraryError(f"{name}: `assets` must be a list")
            for asset in assets:
                if not isinstance(asset, dict) or not isinstance(asset.get("file"), dict):
                    raise StarterLibraryError(f"{name}: each template asset must have a `file` object")
                af = asset["file"]
                if not isinstance(af.get("sha256"), str) or not is_positive_int(af.get("size_bytes")):
                    raise StarterLibraryError(f"{name}: template asset file must have valid `sha256` and `size_bytes`")
    return items


def notice_line(item: dict[str, Any]) -> str:
    return (
        f"| {item['title']} | {item['kind']} | {item['author']} | <{item['source_page']}> "
        f"| [{item['licence']}]({item['licence_page']}) | {item['date_checked']} |"
    )


def check(folder: Path, notices: Path | None = None) -> list[dict[str, Any]]:
    """Raise unless `folder` holds exactly what its list names, all of it free to use, and is small enough."""
    items = read_items(folder)
    expected = {INDEX, CC0_TEXT}
    for item in items:
        name = item["id"]
        if item["licence"] not in LICENCES:
            raise StarterLibraryError(f"{name}: the licence {item['licence']!r} is not accepted")
        if not re.fullmatch(r"\d{4}-\d{2}-\d{2}", item["date_checked"]):
            raise StarterLibraryError(f"{name}: `date_checked` is not a date")
        for part in ("file", "thumbnail", "preview"):
            if part not in item or (part != "file" and item[part] is None):
                continue
            digest, size = item[part]["sha256"], item[part]["size_bytes"]
            path = folder / digest
            if not re.fullmatch(r"[0-9a-f]{64}", digest) or not ordinary_file(path):
                raise StarterLibraryError(f"{name}: its {part} {digest} is missing")
            if path.lstat().st_size != size or sha256(path) != digest:
                raise StarterLibraryError(f"{name}: its {part} {digest} is damaged")
            expected.add(digest)
        for asset in item.get("assets", []):
            af = asset["file"]
            digest, size = af["sha256"], af["size_bytes"]
            path = folder / digest
            if not re.fullmatch(r"[0-9a-f]{64}", digest) or not ordinary_file(path):
                raise StarterLibraryError(f"{name}: its asset {digest} is missing")
            if path.lstat().st_size != size or sha256(path) != digest:
                raise StarterLibraryError(f"{name}: its asset {digest} is damaged")
            expected.add(digest)
    cc0_path = folder / CC0_TEXT
    if not ordinary_file(cc0_path) or sha256(cc0_path) != CC0_SHA256:
        raise StarterLibraryError(f"{CC0_TEXT} is missing or not the text of CC0 1.0")
    entries = list(folder.iterdir())
    for entry in entries:
        if not ordinary_file(entry):
            raise StarterLibraryError(f"{entry.name} is not an ordinary file")
    found = {p.name for p in entries}
    if found != expected:
        raise StarterLibraryError(f"files that no item has: {', '.join(sorted(found - expected))}")
    total = sum(p.lstat().st_size for p in entries)
    if total >= MAX_BYTES:
        raise StarterLibraryError(f"it has {total} bytes, and must have fewer than {MAX_BYTES}")
    if notices is not None:
        text = notices.read_text(encoding="utf-8")
        for item in items:
            if notice_line(item) not in text:
                raise StarterLibraryError(f"{item['id']}: {notices.name} doesn't list it as it is")
    return items


def stage(dest: Path) -> None:
    """Copy the set to `dest`, which must not be there yet, and check the copy."""
    items = check(SOURCE, NOTICES)
    if dest.exists() or dest.is_symlink():
        raise StarterLibraryError(f"{dest} already exists")
    dest.mkdir(parents=True)
    for path in sorted(SOURCE.iterdir()):
        if not ordinary_file(path):
            raise StarterLibraryError(f"{path} is not an ordinary file")
        shutil.copyfile(path, dest / path.name, follow_symlinks=False)
        (dest / path.name).chmod(0o644)
    check(dest)
    total = sum(p.lstat().st_size for p in dest.iterdir())
    print(f"Staged the starter library: {len(items)} items, {total} bytes")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    p_check = commands.add_parser("check")
    p_check.add_argument("dir", type=Path)
    p_check.add_argument("--notices", type=Path)
    p_stage = commands.add_parser("stage")
    p_stage.add_argument("dest", type=Path)
    commands.add_parser("notices")
    args = parser.parse_args(argv)
    try:
        if args.command == "check":
            print(f"The starter library is fine: {len(check(args.dir, args.notices))} items")
        elif args.command == "stage":
            stage(args.dest)
        else:
            for item in read_items(SOURCE):
                print(notice_line(item))
    except StarterLibraryError as exc:
        print(f"starter-library: {exc}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
