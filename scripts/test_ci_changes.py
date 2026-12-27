#!/usr/bin/env python3
"""Unit tests for .github/scripts/ci-changes.py."""

from __future__ import annotations

import importlib.util
import unittest
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[1]
SCRIPT_PATH = REPO_ROOT / ".github" / "scripts" / "ci-changes.py"

spec = importlib.util.spec_from_file_location("ci_changes", SCRIPT_PATH)
assert spec is not None and spec.loader is not None
ci_changes = importlib.util.module_from_spec(spec)
spec.loader.exec_module(ci_changes)


class CiChangesTest(unittest.TestCase):
    def test_push_to_main_runs_everything(self) -> None:
        jobs = ci_changes.compute_affected_jobs(["README.md"], REPO_ROOT, event_name="push")
        self.assertTrue(all(jobs.values()))

    def test_docs_and_changesets_only_skip_all_heavy_jobs(self) -> None:
        jobs = ci_changes.compute_affected_jobs(
            ["README.md", "docs/design/notes.md", ".changesets/foo.md"],
            REPO_ROOT,
        )
        self.assertFalse(any(jobs.values()))

    def test_workflow_only_runs_workflows_check(self) -> None:
        jobs = ci_changes.compute_affected_jobs(
            [".github/workflows/release-changeset.yml"],
            REPO_ROOT,
        )
        self.assertTrue(jobs["workflows"])
        for k, v in jobs.items():
            if k != "workflows":
                self.assertFalse(v, f"expected {k} to be skipped")

    def test_ui_only_skips_pure_media_and_daemon_cli(self) -> None:
        jobs = ci_changes.compute_affected_jobs(["apps/zonda_ui/main.blood"], REPO_ROOT)
        self.assertTrue(jobs["apps_ui"])
        self.assertTrue(jobs["programs"])
        self.assertTrue(jobs["cross_platform_build"])
        self.assertFalse(jobs["pure"])
        self.assertFalse(jobs["cross_platform_pure"])
        self.assertFalse(jobs["apps_media"])
        self.assertFalse(jobs["apps_daemon_cli"])
        self.assertFalse(jobs["workflows"])

    def test_linux_packaging_only_runs_programs_only(self) -> None:
        jobs = ci_changes.compute_affected_jobs(["packaging/linux/install.sh"], REPO_ROOT)
        self.assertTrue(jobs["programs"])
        for k, v in jobs.items():
            if k != "programs":
                self.assertFalse(v, f"expected {k} to be skipped")

    def test_macos_packaging_runs_cross_platform_build_and_programs(self) -> None:
        jobs = ci_changes.compute_affected_jobs(["packaging/macos/stage-bundle.sh"], REPO_ROOT)
        self.assertTrue(jobs["cross_platform_build"])
        self.assertTrue(jobs["programs"])
        self.assertFalse(jobs["apps_ui"])
        self.assertFalse(jobs["pure"])
        self.assertFalse(jobs["cross_platform_pure"])

    def test_pure_pkg_triggers_transitive_dependents(self) -> None:
        jobs = ci_changes.compute_affected_jobs(["pkg/time/ticks.blood"], REPO_ROOT)
        self.assertTrue(jobs["pure"])
        self.assertTrue(jobs["cross_platform_pure"])
        self.assertTrue(jobs["apps_media"])
        self.assertTrue(jobs["apps_daemon_cli"])
        self.assertTrue(jobs["apps_ui"])
        self.assertTrue(jobs["programs"])
        self.assertTrue(jobs["cross_platform_build"])
        self.assertFalse(jobs["workflows"])

    def test_unknown_root_file_fails_open(self) -> None:
        jobs = ci_changes.compute_affected_jobs(["mystery-config.toml"], REPO_ROOT)
        self.assertTrue(all(jobs.values()))

    def test_empty_file_list_fails_open(self) -> None:
        jobs = ci_changes.compute_affected_jobs([], REPO_ROOT)
        self.assertTrue(all(jobs.values()))

    def test_tools_ci_test_runs_app_suites_and_programs(self) -> None:
        jobs = ci_changes.compute_affected_jobs(["tools/ci-test"], REPO_ROOT)
        self.assertTrue(jobs["apps_media"])
        self.assertTrue(jobs["apps_daemon_cli"])
        self.assertTrue(jobs["apps_ui"])
        self.assertTrue(jobs["programs"])
        self.assertFalse(jobs["cross_platform_pure"])
        self.assertFalse(jobs["cross_platform_build"])


if __name__ == "__main__":
    unittest.main()
