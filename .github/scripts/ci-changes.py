#!/usr/bin/env python3
"""Determine which CI jobs a pull request can affect.

Inspired by pingdotgg/t3code's `.github/scripts/ci-changes.cjs`:
- Dynamically builds the workspace dependency graph from `pkg/*/package.blood`
  and `apps/*/package.blood`.
- Pushes to `main` (or any non-pull_request event) always run every job.
- Detection fails open: if the diff cannot be computed or an unknown path
  outside recognized inert locations changes, every job runs.
"""

from __future__ import annotations

import argparse
import os
import re
import subprocess
import sys
from pathlib import Path

ALL_JOBS = (
    "pure",
    "lint_ratchet",
    "apps_media",
    "apps_kit",
    "apps_daemon_cli",
    "apps_ui",
    "programs",
    "cross_platform_pure",
    "cross_platform_runtime",
    "cross_platform_build",
    "workflows",
)

LINUX_APP_JOBS = ("apps_media", "apps_kit", "apps_daemon_cli", "apps_ui")
LINUX_ALL_JOBS = ("pure", "lint_ratchet", *LINUX_APP_JOBS, "programs")

# Paths that cannot affect any build, test, or workflow check.
INERT_PATTERNS = (
    re.compile(r"^docs/(?!adr/)"),
    re.compile(r"^[^/]+\.md$"),
    re.compile(r"^LICENSE$"),
    re.compile(r"^\.changesets/"),
    re.compile(r"^\.agents/"),
    re.compile(r"^\.gitignore$"),
)

# Root / shared infrastructure files that affect every build/test job.
RUNS_ALL_BUILDS_PATTERNS = (
    re.compile(r"^workspace\.blood$"),
    re.compile(r"^tools/blood(\.py|\.cmd)?$"),
    re.compile(r"^tools/fetch-"),
    re.compile(r"^\.github/workflows/ci\.yml$"),
    re.compile(r"^\.github/scripts/ci-changes\.py$"),
)

# Linux-only setup/test harness files.
LINUX_SETUP_PATTERNS = (
    re.compile(r"^\.github/actions/setup/"),
)

MEDIA_PACKAGES = {
    "render",
    "render_check",
    "text",
    "media_import",
    "mix",
    "encode",
    "encode_check",
    "export",
    "frames",
    "player",
    "player_check",
}
KIT_PACKAGES = {"kit", "kit_gallery", "probe", "probe_demo"}
DAEMON_CLI_PACKAGES = {"zondad", "zonda_cli", "library_publish", "mock_acp", "mock_media_tool"}
UI_PACKAGES = {"zonda_ui"}
RELEASE_BIN_PACKAGES = {"zondad", "zonda_cli", "zonda_ui"}
RUNTIME_XP_PACKAGES = {"zonda.https_client", "zonda.acp", "zondad", "mock_acp", "mock_media_tool"}


def parse_workspace_graph(repo_root: Path) -> tuple[dict[str, set[str]], dict[str, str]]:
    """Return (deps_by_pkg, pkg_by_dir) parsed from package.blood manifests."""
    deps_by_pkg: dict[str, set[str]] = {}
    pkg_by_dir: dict[str, str] = {}

    for top in ("pkg", "apps"):
        base = repo_root / top
        if not base.is_dir():
            continue
        for manifest in sorted(base.glob("*/package.blood")):
            rel_dir = f"{top}/{manifest.parent.name}"
            text = manifest.read_text(encoding="utf-8", errors="replace")
            names = re.findall(r'name\s*:\s*"([^"]+)"', text)
            if not names:
                continue
            pkg_name = names[0]
            pkg_deps = set(names[1:])
            # Also capture relative C #include "../other/" edges across apps/.
            for cfile in manifest.parent.rglob("*"):
                if cfile.suffix in (".c", ".h", ".m") and cfile.is_file():
                    ctext = cfile.read_text(encoding="utf-8", errors="replace")
                    for inc in re.findall(r'#\s*include\s*"\.\./([^/"]+)/', ctext):
                        pkg_deps.add(inc)
            deps_by_pkg[pkg_name] = pkg_deps
            pkg_by_dir[rel_dir] = pkg_name

    return deps_by_pkg, pkg_by_dir


def transitive_deps(roots: set[str], deps_by_pkg: dict[str, set[str]]) -> set[str]:
    """Compute all transitive dependencies of `roots` (inclusive)."""
    seen: set[str] = set()
    stack = list(roots)
    while stack:
        cur = stack.pop()
        if cur in seen:
            continue
        seen.add(cur)
        for dep in deps_by_pkg.get(cur, ()):
            if dep not in seen:
                stack.append(dep)
    return seen


def all_true() -> dict[str, bool]:
    return {job: True for job in ALL_JOBS}


def compute_affected_jobs(
    changed_files: list[str],
    repo_root: Path,
    event_name: str = "pull_request",
) -> dict[str, bool]:
    """Map changed repo-relative paths to the set of CI jobs that must run."""
    if event_name != "pull_request":
        return all_true()

    if not changed_files:
        return all_true()

    deps_by_pkg, pkg_by_dir = parse_workspace_graph(repo_root)
    if not deps_by_pkg:
        return all_true()

    # Precompute transitive closure for each job's target packages.
    pure_pkgs = {pkg for d, pkg in pkg_by_dir.items() if d.startswith("pkg/")}
    pure_linux_closure = transitive_deps(pure_pkgs | {"zondad", "mock_acp"}, deps_by_pkg)
    pure_xp_closure = transitive_deps(pure_pkgs, deps_by_pkg)
    media_closure = transitive_deps(MEDIA_PACKAGES, deps_by_pkg)
    kit_closure = transitive_deps(KIT_PACKAGES, deps_by_pkg)
    daemon_cli_closure = transitive_deps(DAEMON_CLI_PACKAGES, deps_by_pkg)
    ui_closure = transitive_deps(UI_PACKAGES | {"zondad", "mock_acp", "mock_media_tool"}, deps_by_pkg)
    cli_ui_closure = transitive_deps({"zonda_cli", "zonda_ui", "zonda.catalog"}, deps_by_pkg)
    release_bin_closure = transitive_deps(RELEASE_BIN_PACKAGES, deps_by_pkg)
    runtime_xp_closure = transitive_deps(RUNTIME_XP_PACKAGES, deps_by_pkg)

    result = {job: False for job in ALL_JOBS}

    for raw in changed_files:
        path = raw.strip()
        while path.startswith("./"):
            path = path[2:]
        if not path:
            continue

        if any(p.search(path) for p in RUNS_ALL_BUILDS_PATTERNS):
            for job in ALL_JOBS:
                if job != "workflows" or path.startswith(".github/"):
                    result[job] = True
            continue

        if path.startswith(".github/"):
            result["workflows"] = True
            if path in (
                ".github/workflows/release-bundle.yml",
                ".github/workflows/release-changeset.yml",
                ".github/workflows/promote-release.yml",
            ):
                # ReleaseWorkflowHardeningTests and test_sign_update_manifest run under tools-and-scripts (programs).
                result["programs"] = True
            if any(p.search(path) for p in LINUX_SETUP_PATTERNS):
                for job in LINUX_ALL_JOBS:
                    result[job] = True
            continue

        if any(p.search(path) for p in INERT_PATTERNS):
            continue

        # Vendored blood/ui libraries affect every non-pure app and release binary.
        if path.startswith("vendor/"):
            for job in (*LINUX_ALL_JOBS, "cross_platform_runtime", "cross_platform_build"):
                result[job] = True  # zondad links render/ui
            continue

        # Lint configuration files at workspace roots.
        if path == "blood-lint.json":
            result["lint_ratchet"] = True
            continue
        if path == "pkg/blood-lint.json":
            result["pure"] = True
            result["lint_ratchet"] = True
            continue

        # Pure workspace manifest or vendored pure packages under pkg/vendor/.
        if path == "pkg/workspace.blood" or path.startswith("pkg/vendor/"):
            for job in (*LINUX_ALL_JOBS, "cross_platform_pure", "cross_platform_runtime", "cross_platform_build"):
                result[job] = True
            continue

        # Recognized workspace package under pkg/<name>/ or apps/<name>/.
        parts = path.split("/")
        if len(parts) >= 2 and parts[0] in ("pkg", "apps"):
            pkg_dir = f"{parts[0]}/{parts[1]}"
            pkg_name = pkg_by_dir.get(pkg_dir)
            if pkg_name is not None:
                result["lint_ratchet"] = True
                if pkg_name in pure_linux_closure:
                    result["pure"] = True
                if pkg_name in pure_xp_closure:
                    result["cross_platform_pure"] = True
                if pkg_name in media_closure:
                    result["apps_media"] = True
                if pkg_name in kit_closure:
                    result["apps_kit"] = True
                if pkg_name in daemon_cli_closure:
                    result["apps_daemon_cli"] = True
                if pkg_name in ui_closure:
                    result["apps_ui"] = True
                if pkg_name in cli_ui_closure:
                    result["programs"] = True
                if pkg_name in runtime_xp_closure:
                    result["cross_platform_runtime"] = True
                if pkg_name in release_bin_closure:
                    result["cross_platform_build"] = True
                continue
            # Unrecognized package dir under pkg/ or apps/: fail open on builds.
            return all_true()

        if path in ("tools/ratchet-lint", "tools/test_ratchet_lint.py"):
            result["lint_ratchet"] = True
            result["programs"] = True
            continue

        if path == "tools/ci-test":
            for job in (*LINUX_APP_JOBS, "programs"):
                result[job] = True
            continue

        if path == "tools/build-macos-ffmpeg.sh":
            result["cross_platform_runtime"] = True
            result["cross_platform_build"] = True
            result["programs"] = True
            continue

        if path.startswith("tools/"):
            result["programs"] = True
            continue

        if path.startswith("harness/"):
            result["apps_daemon_cli"] = True
            continue

        if path.startswith("scripts/"):
            result["programs"] = True
            if path == "scripts/release-changeset.py":
                result["cross_platform_build"] = True
            continue

        if path.startswith(("packaging/macos/", "packaging/windows/", "packaging/icons/")):
            result["cross_platform_build"] = True
            result["programs"] = True
            continue

        if path.startswith("packaging/"):
            result["programs"] = True
            continue

        if path.startswith("docs/adr/"):
            result["programs"] = True
            continue

        # Unknown path: fail open so nothing is silently skipped.
        return all_true()

    return result


def detect_changed_files(repo_root: Path, base_sha: str | None) -> list[str] | None:
    """Return list of changed files for a PR checkout, or None to fail open."""
    # On pull_request events, GitHub checks out the synthetic merge commit whose
    # first parent (HEAD^1) is the base branch and second parent is the PR head.
    is_merge = subprocess.run(
        ["git", "-C", str(repo_root), "rev-parse", "--verify", "--quiet", "HEAD^2"],
        capture_output=True,
        text=True,
    )
    if is_merge.returncode == 0:
        diff = subprocess.run(
            ["git", "-C", str(repo_root), "diff", "--name-only", "HEAD^1", "HEAD"],
            capture_output=True,
            text=True,
        )
        if diff.returncode == 0:
            return [line for line in diff.stdout.splitlines() if line.strip()]

    if base_sha:
        diff = subprocess.run(
            ["git", "-C", str(repo_root), "diff", "--name-only", base_sha, "HEAD"],
            capture_output=True,
            text=True,
        )
        if diff.returncode == 0:
            return [line for line in diff.stdout.splitlines() if line.strip()]

    return None


def main(argv: list[str]) -> int:
    ap = argparse.ArgumentParser(description="Compute affected Zonda CI jobs for a change.")
    ap.add_argument("--repo-root", type=Path, default=Path(__file__).resolve().parents[2])
    ap.add_argument("--event", default=os.environ.get("GITHUB_EVENT_NAME", "pull_request"))
    ap.add_argument("--base-sha", default=os.environ.get("BASE_SHA", ""))
    ap.add_argument("--github-output", default=os.environ.get("GITHUB_OUTPUT", ""))
    ap.add_argument("--files", nargs="*", default=None)
    args = ap.parse_args(argv)

    if args.event != "pull_request":
        jobs = all_true()
        changed: list[str] | None = None
    elif args.files is not None:
        changed = args.files
        jobs = compute_affected_jobs(changed, args.repo_root, event_name=args.event)
    else:
        changed = detect_changed_files(args.repo_root, args.base_sha or None)
        if changed is None:
            print("ci-changes: could not resolve PR diff; failing open (running all jobs)", file=sys.stderr)
            jobs = all_true()
        else:
            jobs = compute_affected_jobs(changed, args.repo_root, event_name=args.event)

    if changed is not None:
        print(f"ci-changes: {len(changed)} changed file(s)")
    for job in ALL_JOBS:
        val = "true" if jobs[job] else "false"
        print(f"  {job}={val}")

    if args.github_output:
        with open(args.github_output, "a", encoding="utf-8") as fh:
            for job in ALL_JOBS:
                fh.write(f"{job}={'true' if jobs[job] else 'false'}\n")

    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
