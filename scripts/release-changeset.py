#!/usr/bin/env python3
"""Manage Zonda release changesets (`.changesets/*.md`), Cargo.toml workspace version,
and `CHANGELOG.md`.

Commands:
    scripts/release-changeset.py add --bump <patch|minor|major> --slug <name> --summary <text>
    scripts/release-changeset.py status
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
CARGO_TOML = ROOT / "Cargo.toml"
CHANGELOG = ROOT / "CHANGELOG.md"

BUMP_ORDER = {"patch": 1, "minor": 2, "major": 3}
SECTION_TITLES = {
    "major": "Breaking Changes",
    "minor": "Features",
    "patch": "Fixes & Improvements",
}
SEMVER_RE = re.compile(r"^(?P<major>0|[1-9]\d*)\.(?P<minor>0|[1-9]\d*)\.(?P<patch>0|[1-9]\d*)(?:-(?P<pre>[0-9A-Za-z.-]+))?$")
SLUG_RE = re.compile(r"^[a-z0-9][a-z0-9-]*$")
FRONTMATTER_RE = re.compile(r"\A---\s*\n(?P<meta>.*?)\n---\s*\n(?P<body>.*)\Z", re.DOTALL)


@dataclass(frozen=True)
class Changeset:
    path: Path
    bump: str
    summary: str


def read_workspace_version(cargo_path: Path = CARGO_TOML) -> str:
    text = cargo_path.read_text(encoding="utf-8")
    m = re.search(
        r"(?ms)^\[workspace\.package\]\s*.*?^version\s*=\s*\"([^\"]+)\"",
        text,
    )
    if not m:
        raise ValueError(f"could not find [workspace.package] version in {cargo_path}")
    return m.group(1)


def write_workspace_version(new_version: str, cargo_path: Path = CARGO_TOML) -> None:
    text = cargo_path.read_text(encoding="utf-8")
    pattern = re.compile(
        r"(?ms)(^\[workspace\.package\]\s*.*?^version\s*=\s*\")([^\"]+)(\")"
    )
    updated, count = pattern.subn(rf"\g<1>{new_version}\g<3>", text, count=1)
    if count != 1:
        raise ValueError(f"failed to update [workspace.package] version in {cargo_path}")
    cargo_path.write_text(updated, encoding="utf-8")


def bump_semver(current: str, bump: str) -> str:
    m = SEMVER_RE.match(current.strip())
    if not m:
        raise ValueError(f"unsupported workspace version `{current}` (expected SemVer X.Y.Z)")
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
    if not summary:
        raise ValueError(f"{path.name}: changeset summary body must not be empty")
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


def prepend_changelog(
    version: str,
    release_date: str,
    body: str,
    changelog_path: Path = CHANGELOG,
) -> None:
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
        updated = f"{prefix}\n\n{section}\n{suffix}"
    else:
        updated = f"{existing.rstrip()}\n\n{section}"
    changelog_path.write_text(updated, encoding="utf-8")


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
    if not summary:
        print("error: --summary must not be empty", file=sys.stderr)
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
    current = read_workspace_version()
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


def cmd_prepare(args: argparse.Namespace) -> int:
    current = read_workspace_version()
    changesets = load_changesets()
    if not changesets:
        print("error: no pending changesets in .changesets/", file=sys.stderr)
        return 1
    bump = highest_bump(changesets)
    next_version = args.version.strip().lstrip("v") if args.version else bump_semver(current, bump)
    if not SEMVER_RE.match(next_version):
        print(f"error: invalid target version `{next_version}`", file=sys.stderr)
        return 2
    release_date = args.date or dt.date.today().isoformat()
    body = render_release_body(changesets)

    write_workspace_version(next_version)
    prepend_changelog(next_version, release_date, body)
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

    p_prepare = sub.add_parser(
        "prepare", help="Bump Cargo.toml, update CHANGELOG.md, and consume changesets"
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
    except ValueError as err:
        print(f"error: {err}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
