#!/usr/bin/env python3
"""Manage Zonda release changesets (`.changesets/*.md`), Zonda's version, and
`CHANGELOG.md`.

The version is the `VERSION` in `pkg/proto/version.blood`, which the programs report.

Commands:
    scripts/release-changeset.py add --bump <patch|minor|major> --slug <name> --summary <text>
    scripts/release-changeset.py status
    scripts/release-changeset.py pending
    scripts/release-changeset.py version
    scripts/release-changeset.py prepare [--version X.Y.Z] [--date YYYY-MM-DD]
    scripts/release-changeset.py notes <version>
"""

from __future__ import annotations

import argparse
import datetime as dt
import re
import sys
from dataclasses import dataclass
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CHANGESETS_DIR = ROOT / ".changesets"
VERSION_FILE = ROOT / "pkg" / "proto" / "version.blood"
CHANGELOG = ROOT / "CHANGELOG.md"

BUMP_ORDER = {"patch": 1, "minor": 2, "major": 3}
SECTION_TITLES = {
    "major": "Breaking Changes",
    "minor": "Features",
    "patch": "Fixes & Improvements",
}
SEMVER_RE = re.compile(r"^(?P<major>0|[1-9]\d*)\.(?P<minor>0|[1-9]\d*)\.(?P<patch>0|[1-9]\d*)(?:-(?P<pre>[0-9A-Za-z.-]+))?$")
VERSION_RE = re.compile(r'(?m)^(pub const VERSION: str = ")([^"]+)(")$')
SLUG_RE = re.compile(r"^[a-z0-9][a-z0-9-]*$")
FRONTMATTER_RE = re.compile(r"\A---\s*\n(?P<meta>.*?)\n---\s*\n(?P<body>.*)\Z", re.DOTALL)


@dataclass(frozen=True)
class Changeset:
    path: Path
    bump: str
    summary: str


def read_version() -> str:
    versions = [m.group(2) for m in VERSION_RE.finditer(VERSION_FILE.read_text(encoding="utf-8"))]
    if len(versions) != 1 or not SEMVER_RE.fullmatch(versions[0]):
        raise ValueError(f"{VERSION_FILE} must have one VERSION like X.Y.Z, and has {versions}")
    return versions[0]


def with_version(text: str, new_version: str) -> str:
    updated, count = VERSION_RE.subn(rf"\g<1>{new_version}\g<3>", text)
    if count != 1:
        raise ValueError(f"{VERSION_FILE} must have one VERSION, and has {count}")
    return updated


def bump_semver(current: str, bump: str) -> str:
    m = SEMVER_RE.match(current.strip())
    if not m:
        raise ValueError(f"unsupported version `{current}` (expected SemVer X.Y.Z)")
    major = int(m.group("major"))
    minor = int(m.group("minor"))
    patch = int(m.group("patch"))
    if bump == "major":
        return f"{major + 1}.0.0"
    if bump == "minor":
        return f"{major}.{minor + 1}.0"
    if bump == "patch":
        return f"{major}.{minor}.{patch + 1}"
    raise ValueError(f"invalid bump kind `{bump}`")


def has_words(summary: str) -> bool:
    """Whether its first line, which becomes the bullet, is more than dashes."""
    return bool(summary) and bool(summary.splitlines()[0].strip("-* "))


def parse_changeset(path: Path) -> Changeset:
    raw = path.read_text(encoding="utf-8").replace("\r\n", "\n")
    m = FRONTMATTER_RE.match(raw)
    if not m:
        raise ValueError(f"{path.name}: missing YAML frontmatter (`---\\nbump: patch|minor|major\\n---`)")
    bump = None
    for line in m.group("meta").splitlines():
        stripped = line.strip()
        if not stripped or stripped.startswith("#"):
            continue
        if ":" not in stripped:
            raise ValueError(f"{path.name}: malformed frontmatter line `{stripped}`")
        key, val = (part.strip() for part in stripped.split(":", 1))
        if key == "bump":
            bump = val.strip("\"'").lower()
    if bump not in BUMP_ORDER:
        raise ValueError(f"{path.name}: frontmatter `bump` must be patch, minor, or major")
    summary = m.group("body").strip()
    if not has_words(summary):
        raise ValueError(f"{path.name}: changeset summary body must not be empty, nor start with a rule")
    return Changeset(path=path, bump=bump, summary=summary)


def load_changesets(directory: Path = CHANGESETS_DIR) -> list[Changeset]:
    if not directory.is_dir():
        return []
    files = sorted(
        p for p in directory.glob("*.md") if p.name.lower() != "readme.md"
    )
    return [parse_changeset(p) for p in files]


def highest_bump(changesets: list[Changeset]) -> str:
    if not changesets:
        raise ValueError("no pending changesets found")
    return max((c.bump for c in changesets), key=lambda b: BUMP_ORDER[b])


def render_release_body(changesets: list[Changeset]) -> str:
    grouped: dict[str, list[str]] = {"major": [], "minor": [], "patch": []}
    for cs in changesets:
        lines = [line.rstrip() for line in cs.summary.splitlines()]
        first = lines[0].lstrip("-* ").strip()
        rest = lines[1:]
        if rest:
            indented = "\n".join(f"  {line}" if line else "" for line in rest)
            entry = f"- {first}\n{indented}"
        else:
            entry = f"- {first}"
        grouped[cs.bump].append(entry)

    sections: list[str] = []
    for bump in ("major", "minor", "patch"):
        entries = grouped[bump]
        if not entries:
            continue
        sections.append(f"### {SECTION_TITLES[bump]}\n\n" + "\n".join(entries))
    return "\n\n".join(sections)


def with_release(
    version: str,
    release_date: str,
    body: str,
    changelog_path: Path = CHANGELOG,
) -> str:
    """The changelog's text with this release on top."""
    heading = f"## [{version}] - {release_date}"
    section = f"{heading}\n\n{body}\n"

    if changelog_path.is_file():
        existing = changelog_path.read_text(encoding="utf-8").replace("\r\n", "\n")
    else:
        existing = "# Changelog\n\nAll notable user-facing changes to Zonda are recorded in this file via [`.changesets/`](.changesets/README.md).\n"

    if re.search(rf"(?m)^## \[{re.escape(version)}\]", existing):
        raise ValueError(f"{changelog_path.name} already contains a section for version {version}")

    first_section = re.search(r"(?m)^## \[", existing)
    if first_section:
        prefix = existing[: first_section.start()].rstrip()
        suffix = existing[first_section.start() :].lstrip("\n")
        return f"{prefix}\n\n{section}\n{suffix}"
    return f"{existing.rstrip()}\n\n{section}"


def extract_changelog_notes(version: str, changelog_path: Path = CHANGELOG) -> str | None:
    if not changelog_path.is_file():
        return None
    normalized = version.strip().lstrip("v")
    text = changelog_path.read_text(encoding="utf-8").replace("\r\n", "\n")
    header_re = re.compile(
        rf"(?m)^## \[{re.escape(normalized)}\](?:\s*-\s*[^\n]+)?\s*$"
    )
    match = header_re.search(text)
    if not match:
        return None
    rest = text[match.end() :]
    next_header = re.search(r"(?m)^## \[", rest)
    body = rest[: next_header.start()] if next_header else rest
    body = body.strip()
    return body or None


def cmd_add(args: argparse.Namespace) -> int:
    slug = args.slug.strip().lower()
    if not SLUG_RE.match(slug):
        print(
            f"error: invalid slug `{slug}` (use lowercase letters, digits, and hyphens)",
            file=sys.stderr,
        )
        return 2
    summary = args.summary.strip()
    if not has_words(summary):
        print("error: --summary must not be empty, nor start with a rule", file=sys.stderr)
        return 2
    CHANGESETS_DIR.mkdir(parents=True, exist_ok=True)
    target = CHANGESETS_DIR / f"{slug}.md"
    if target.exists() and not args.force:
        print(f"error: {target} already exists (pass --force to overwrite)", file=sys.stderr)
        return 1
    target.write_text(f"---\nbump: {args.bump}\n---\n\n{summary}\n", encoding="utf-8")
    print(f"created {target.relative_to(ROOT)}")
    return 0


def cmd_status(_args: argparse.Namespace) -> int:
    current = read_version()
    changesets = load_changesets()
    if not changesets:
        print(f"current version: {current}")
        print("pending changesets: 0")
        return 0
    bump = highest_bump(changesets)
    next_version = bump_semver(current, bump)
    body = render_release_body(changesets)
    print(f"current version: {current}")
    print(f"next version:    {next_version} ({bump} bump from {len(changesets)} changeset(s))")
    print()
    print(body)
    return 0


def cmd_pending(_args: argparse.Namespace) -> int:
    print(len(load_changesets()))
    return 0


def cmd_version(_args: argparse.Namespace) -> int:
    print(read_version())
    return 0


def cmd_prepare(args: argparse.Namespace) -> int:
    current = read_version()
    changesets = load_changesets()
    if not changesets:
        print("error: no pending changesets in .changesets/", file=sys.stderr)
        return 1
    bump = highest_bump(changesets)
    next_version = args.version.strip().lstrip("v") if args.version else bump_semver(current, bump)
    if not SEMVER_RE.fullmatch(next_version):
        print(f"error: invalid target version `{next_version}`", file=sys.stderr)
        return 2
    release_date = args.date or dt.date.today().isoformat()
    body = render_release_body(changesets)

    # Both texts first, so that an error leaves every file as it was.
    version_text = with_version(VERSION_FILE.read_text(encoding="utf-8"), next_version)
    changelog_text = with_release(next_version, release_date, body)
    VERSION_FILE.write_text(version_text, encoding="utf-8")
    CHANGELOG.write_text(changelog_text, encoding="utf-8")
    for cs in changesets:
        cs.path.unlink()

    print(f"prepared release {next_version} (from {current}, consumed {len(changesets)} changeset(s))")
    return 0


def cmd_notes(args: argparse.Namespace) -> int:
    notes = extract_changelog_notes(args.version)
    if notes is None:
        return 1
    print(notes)
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)

    p_add = sub.add_parser("add", help="Create a new changeset under .changesets/")
    p_add.add_argument("--bump", choices=("patch", "minor", "major"), required=True)
    p_add.add_argument("--slug", required=True)
    p_add.add_argument("--summary", required=True)
    p_add.add_argument("--force", action="store_true")
    p_add.set_defaults(func=cmd_add)

    p_status = sub.add_parser("status", help="Preview next version and release notes")
    p_status.set_defaults(func=cmd_status)

    p_pending = sub.add_parser("pending", help="Print how many changesets there are")
    p_pending.set_defaults(func=cmd_pending)

    p_version = sub.add_parser("version", help="Print the current version")
    p_version.set_defaults(func=cmd_version)

    p_prepare = sub.add_parser(
        "prepare", help="Bump the version, update CHANGELOG.md, and consume changesets"
    )
    p_prepare.add_argument("--version", help="Explicit version override (X.Y.Z)")
    p_prepare.add_argument("--date", help="Release date override (YYYY-MM-DD)")
    p_prepare.set_defaults(func=cmd_prepare)

    p_notes = sub.add_parser("notes", help="Print CHANGELOG.md release notes for a version")
    p_notes.add_argument("version")
    p_notes.set_defaults(func=cmd_notes)

    parsed = parser.parse_args()
    try:
        return parsed.func(parsed)
    except (OSError, ValueError) as err:
        print(f"error: {err}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
