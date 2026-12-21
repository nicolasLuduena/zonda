#!/usr/bin/env python3
"""Check Cargo manifests for wildcard versions and summarize high-risk dependency surface.

Runs `cargo metadata --locked` and reports external crates containing build scripts
(`build.rs`), proc-macros, or native `*-sys` bindings. When `--base-ref` is provided
(e.g. on pull requests), diffs `Cargo.lock` against the base ref and highlights newly
introduced high-risk crates.
"""

from __future__ import annotations

import argparse
import json
import os
import pathlib
import subprocess
import sys
import tomllib
from typing import Any


def check_no_wildcard_versions(repo_root: pathlib.Path) -> list[str]:
    errors: list[str] = []
    manifests = [repo_root / "Cargo.toml", *sorted((repo_root / "crates").glob("*/Cargo.toml"))]
    dep_sections = ("dependencies", "dev-dependencies", "build-dependencies")

    for manifest in manifests:
        data = tomllib.loads(manifest.read_text(encoding="utf-8"))
        rel = manifest.relative_to(repo_root)

        def inspect_table(table: dict[str, Any], section: str) -> None:
            for dep_name, spec in table.items():
                version = spec if isinstance(spec, str) else spec.get("version") if isinstance(spec, dict) else None
                if isinstance(version, str) and version.strip() == "*":
                    errors.append(f"{rel}: [{section}] `{dep_name}` uses forbidden wildcard version `*`")

        ws_deps = data.get("workspace", {}).get("dependencies", {})
        if isinstance(ws_deps, dict):
            inspect_table(ws_deps, "workspace.dependencies")

        for section in dep_sections:
            table = data.get(section, {})
            if isinstance(table, dict):
                inspect_table(table, section)

        for target_name, target_cfg in data.get("target", {}).items():
            if not isinstance(target_cfg, dict):
                continue
            for section in dep_sections:
                table = target_cfg.get(section, {})
                if isinstance(table, dict):
                    inspect_table(table, f"target.{target_name}.{section}")

    return errors


def load_locked_metadata(repo_root: pathlib.Path) -> dict[str, Any]:
    res = subprocess.run(
        ["cargo", "metadata", "--locked", "--format-version", "1"],
        cwd=repo_root,
        capture_output=True,
        text=True,
        check=False,
    )
    if res.returncode != 0:
        sys.stderr.write(f"cargo metadata --locked failed:\n{res.stderr}\n")
        raise SystemExit(res.returncode)
    return json.loads(res.stdout)


def parse_lockfile_packages(lock_text: str) -> set[tuple[str, str]]:
    data = tomllib.loads(lock_text)
    return {
        (pkg["name"], pkg["version"])
        for pkg in data.get("package", [])
        if "source" in pkg
    }


def load_base_lockfile(repo_root: pathlib.Path, base_ref: str) -> set[tuple[str, str]] | None:
    res = subprocess.run(
        ["git", "show", f"{base_ref}:Cargo.lock"],
        cwd=repo_root,
        capture_output=True,
        text=True,
        check=False,
    )
    if res.returncode != 0:
        return None
    return parse_lockfile_packages(res.stdout)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--base-ref",
        default="",
        help="Optional git ref (e.g. origin/main) to diff Cargo.lock against",
    )
    args = parser.parse_args()

    repo_root = pathlib.Path(__file__).resolve().parent.parent

    wildcard_errors = check_no_wildcard_versions(repo_root)
    if wildcard_errors:
        for err in wildcard_errors:
            sys.stderr.write(f"ERROR: {err}\n")
        return 1

    meta = load_locked_metadata(repo_root)
    ws_ids = set(meta.get("workspace_members", []))

    pkg_risks: dict[tuple[str, str], list[str]] = {}
    counts = {"total_external": 0, "build.rs": 0, "proc-macro": 0, "*-sys": 0}

    for pkg in meta.get("packages", []):
        if pkg["id"] in ws_ids:
            continue
        counts["total_external"] += 1
        kinds = {k for target in pkg.get("targets", []) for k in target.get("kind", [])}
        tags: list[str] = []
        if "custom-build" in kinds:
            tags.append("build.rs")
            counts["build.rs"] += 1
        if "proc-macro" in kinds:
            tags.append("proc-macro")
            counts["proc-macro"] += 1
        if pkg["name"].endswith("-sys"):
            tags.append("*-sys")
            counts["*-sys"] += 1
        if tags:
            pkg_risks[(pkg["name"], pkg["version"])] = tags

    lines = [
        "## Dependency Risk Surface (`Cargo.lock`)",
        "",
        f"- External crates resolved (`--locked`): **{counts['total_external']}**",
        f"- Build scripts (`build.rs`): **{counts['build.rs']}**",
        f"- Proc-macros (`proc-macro`): **{counts['proc-macro']}**",
        f"- Native bindings (`*-sys`): **{counts['*-sys']}**",
        "- Wildcard `*` crates.io versions: **0**",
    ]

    if args.base_ref:
        base_pkgs = load_base_lockfile(repo_root, args.base_ref)
        curr_pkgs = parse_lockfile_packages((repo_root / "Cargo.lock").read_text(encoding="utf-8"))
        if base_pkgs is None:
            lines.extend(["", f"> Note: Could not read `Cargo.lock` from `{args.base_ref}`; skipped lockfile diff."])
        else:
            added = sorted(curr_pkgs - base_pkgs)
            removed = sorted(base_pkgs - curr_pkgs)
            base_names = {name for name, _ in base_pkgs}
            added_risky = [
                (name, ver, name not in base_names, pkg_risks[(name, ver)])
                for name, ver in added
                if (name, ver) in pkg_risks
            ]

            lines.extend([
                "",
                f"### Lockfile Diff vs `{args.base_ref}`",
                f"- Added crate versions: **{len(added)}**",
                f"- Removed crate versions: **{len(removed)}**",
            ])

            if added_risky:
                lines.extend([
                    "",
                    "#### Added High-Risk Crates (`build.rs` / `proc-macro` / `*-sys`)",
                    "| Crate | Version | Status | Risk Surface |",
                    "| --- | --- | --- | --- |",
                ])
                for name, ver, is_new, tags in added_risky:
                    status = "new crate" if is_new else "version change"
                    lines.append(f"| `{name}` | `{ver}` | {status} | {', '.join(f'`{t}`' for t in tags)} |")
            else:
                lines.append("- Newly added `build.rs` / `proc-macro` / `*-sys` crates: **0**")

    report = "\n".join(lines) + "\n"
    sys.stdout.write(report)

    summary_path = os.environ.get("GITHUB_STEP_SUMMARY")
    if summary_path:
        with open(summary_path, "a", encoding="utf-8") as fh:
            fh.write(report)

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
