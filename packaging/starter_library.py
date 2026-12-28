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
FIELDS = ("id", "title", "author", "source_page", "licence", "licence_page", "date_checked")


class StarterLibraryError(Exception):
    """The set can't be shipped."""


def sha256(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def read_items(folder: Path) -> list[dict[str, Any]]:
    try:
        items = json.loads((folder / INDEX).read_text(encoding="utf-8"))["items"]
    except (OSError, ValueError, KeyError, TypeError) as exc:
        raise StarterLibraryError(f"{folder / INDEX} can't be read: {exc}") from exc
    if not isinstance(items, list) or not items:
        raise StarterLibraryError(f"{folder / INDEX} has no items")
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
        name = item.get("id", "?")
        for field in FIELDS:
            if not isinstance(item.get(field), str) or not item[field].strip():
                raise StarterLibraryError(f"{name}: `{field}` is missing")
        if item["licence"] not in LICENCES:
            raise StarterLibraryError(f"{name}: the licence {item['licence']!r} is not accepted")
        if not re.fullmatch(r"\d{4}-\d{2}-\d{2}", item["date_checked"]):
            raise StarterLibraryError(f"{name}: `date_checked` is not a date")
        for part in ("file", "thumbnail", "preview"):
            if part not in item:
                continue
            digest, size = item[part]["sha256"], item[part]["size_bytes"]
            path = folder / digest
            if not re.fullmatch(r"[0-9a-f]{64}", digest) or path.is_symlink() or not path.is_file():
                raise StarterLibraryError(f"{name}: its {part} {digest} is missing")
            if path.stat().st_size != size or sha256(path) != digest:
                raise StarterLibraryError(f"{name}: its {part} {digest} is damaged")
            expected.add(digest)
    if not (folder / CC0_TEXT).is_file() or sha256(folder / CC0_TEXT) != CC0_SHA256:
        raise StarterLibraryError(f"{CC0_TEXT} is missing or not the text of CC0 1.0")
    found = {p.name for p in folder.iterdir()}
    if found != expected:
        raise StarterLibraryError(f"files that no item has: {', '.join(sorted(found - expected))}")
    total = sum(p.stat().st_size for p in folder.iterdir())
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
    dest.mkdir(parents=True)
    for path in sorted(SOURCE.iterdir()):
        shutil.copyfile(path, dest / path.name)
        (dest / path.name).chmod(0o644)
    check(dest)
    total = sum(p.stat().st_size for p in dest.iterdir())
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
