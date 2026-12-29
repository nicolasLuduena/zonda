#!/usr/bin/env python3
"""Unit tests for .github/scripts/ci-changes.py."""

from __future__ import annotations

import importlib.util
import re
import unittest
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[1]
SCRIPT_PATH = REPO_ROOT / ".github" / "scripts" / "ci-changes.py"
CI_WORKFLOW_PATH = REPO_ROOT / ".github" / "workflows" / "ci.yml"
TEST_TOOLS_PATH = REPO_ROOT / "tools" / "test-tools"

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
            [".github/workflows/nightly.yml"],
            REPO_ROOT,
        )
        self.assertTrue(jobs["workflows"])
        for k, v in jobs.items():
            if k != "workflows":
                self.assertFalse(v, f"expected {k} to be skipped")

    def test_release_workflows_trigger_workflows_and_programs(self) -> None:
        for workflow in (
            ".github/workflows/release-bundle.yml",
            ".github/workflows/release-changeset.yml",
            ".github/workflows/promote-release.yml",
        ):
            with self.subTest(workflow=workflow):
                jobs = ci_changes.compute_affected_jobs([workflow], REPO_ROOT)
                self.assertTrue(jobs["workflows"])
                self.assertTrue(jobs["programs"])
                for k, v in jobs.items():
                    if k not in ("workflows", "programs"):
                        self.assertFalse(v, f"expected {k} to be skipped")

    def test_ui_only_skips_pure_media_and_daemon_cli(self) -> None:
        jobs = ci_changes.compute_affected_jobs(["apps/zonda_ui/main.blood"], REPO_ROOT)
        self.assertTrue(jobs["apps_ui"])
        self.assertTrue(jobs["programs"])
        self.assertTrue(jobs["cross_platform_build"])
        self.assertFalse(jobs["cross_platform_runtime"])
        self.assertFalse(jobs["pure"])
        self.assertFalse(jobs["cross_platform_pure"])
        self.assertFalse(jobs["apps_media"])
        self.assertFalse(jobs["apps_kit"])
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
        self.assertFalse(jobs["apps_kit"])
        self.assertFalse(jobs["pure"])
        self.assertFalse(jobs["cross_platform_pure"])

    def test_pure_pkg_triggers_transitive_dependents(self) -> None:
        jobs = ci_changes.compute_affected_jobs(["pkg/time/ticks.blood"], REPO_ROOT)
        self.assertTrue(jobs["pure"])
        self.assertTrue(jobs["cross_platform_pure"])
        self.assertTrue(jobs["apps_media"])
        self.assertFalse(jobs["apps_kit"])
        self.assertTrue(jobs["apps_daemon_cli"])
        self.assertTrue(jobs["apps_ui"])
        self.assertTrue(jobs["programs"])
        self.assertTrue(jobs["cross_platform_build"])
        self.assertFalse(jobs["workflows"])

    def test_layout_pkg_triggers_apps_kit_and_ui(self) -> None:
        jobs = ci_changes.compute_affected_jobs(["pkg/layout/layout.blood"], REPO_ROOT)
        self.assertTrue(jobs["pure"])
        self.assertTrue(jobs["cross_platform_pure"])
        self.assertTrue(jobs["apps_kit"])
        self.assertTrue(jobs["apps_ui"])
        self.assertTrue(jobs["programs"])
        self.assertTrue(jobs["cross_platform_build"])
        self.assertFalse(jobs["apps_media"])
        self.assertFalse(jobs["workflows"])

    def test_catalog_pkg_triggers_pure_lint_and_programs(self) -> None:
        jobs = ci_changes.compute_affected_jobs(["pkg/catalog/main.blood"], REPO_ROOT)
        self.assertTrue(jobs["pure"])
        self.assertTrue(jobs["cross_platform_pure"])
        self.assertTrue(jobs["lint_ratchet"])
        self.assertTrue(jobs["programs"])
        for skipped in (
            "apps_media",
            "apps_kit",
            "apps_daemon_cli",
            "apps_ui",
            "cross_platform_runtime",
            "cross_platform_build",
            "workflows",
        ):
            self.assertFalse(jobs[skipped], f"expected {skipped} to be skipped for pkg/catalog")

    def test_unknown_root_file_fails_open(self) -> None:
        jobs = ci_changes.compute_affected_jobs(["mystery-config.toml"], REPO_ROOT)
        self.assertTrue(all(jobs.values()))

    def test_empty_file_list_fails_open(self) -> None:
        jobs = ci_changes.compute_affected_jobs([], REPO_ROOT)
        self.assertTrue(all(jobs.values()))

    def test_tools_ci_test_runs_app_suites_and_programs(self) -> None:
        jobs = ci_changes.compute_affected_jobs(["tools/ci-test"], REPO_ROOT)
        self.assertTrue(jobs["apps_media"])
        self.assertTrue(jobs["apps_kit"])
        self.assertTrue(jobs["apps_daemon_cli"])
        self.assertTrue(jobs["apps_ui"])
        self.assertTrue(jobs["programs"])
        self.assertFalse(jobs["cross_platform_pure"])
        self.assertFalse(jobs["cross_platform_build"])

    def test_omitted_media_and_check_apps_trigger_apps_media(self) -> None:
        for path in (
            "apps/encode/encoder.blood",
            "apps/encode_check/acceptance_tests.blood",
            "apps/render_check/acceptance_tests.blood",
            "apps/player_check/regression_tests.blood",
        ):
            with self.subTest(path=path):
                jobs = ci_changes.compute_affected_jobs([path], REPO_ROOT)
                self.assertTrue(jobs["apps_media"], f"{path} must trigger apps_media")
        for leaf in (
            "apps/encode_check/acceptance_tests.blood",
            "apps/render_check/acceptance_tests.blood",
            "apps/player_check/regression_tests.blood",
        ):
            with self.subTest(leaf=leaf):
                jobs = ci_changes.compute_affected_jobs([leaf], REPO_ROOT)
                self.assertFalse(jobs["apps_kit"])
                self.assertFalse(jobs["apps_ui"])
                self.assertFalse(jobs["pure"])

    def test_kit_and_probe_apps_trigger_apps_kit(self) -> None:
        for shared in ("apps/kit/button.blood", "apps/probe/name.blood"):
            with self.subTest(path=shared):
                jobs = ci_changes.compute_affected_jobs([shared], REPO_ROOT)
                self.assertTrue(jobs["apps_kit"])
                self.assertTrue(jobs["apps_ui"])
                self.assertTrue(jobs["programs"])
                self.assertTrue(jobs["cross_platform_build"])
                self.assertFalse(jobs["apps_media"])
                self.assertFalse(jobs["pure"])
                self.assertFalse(jobs["apps_daemon_cli"])
        for leaf in ("apps/kit_gallery/gallery_tests.blood", "apps/probe_demo/demo_tests.blood"):
            with self.subTest(path=leaf):
                jobs = ci_changes.compute_affected_jobs([leaf], REPO_ROOT)
                self.assertTrue(jobs["apps_kit"])
                self.assertTrue(jobs["lint_ratchet"])
                for k, v in jobs.items():
                    if k not in ("apps_kit", "lint_ratchet"):
                        self.assertFalse(v, f"expected {k} to be skipped for {leaf}")

    def test_ci_workflow_wires_all_omitted_app_suites_and_matches_ci_changes(self) -> None:
        workflow = CI_WORKFLOW_PATH.read_text(encoding="utf-8")

        def job_block(job_id: str) -> str:
            m = re.search(rf"^  {re.escape(job_id)}:\n(.*?)(?=^  [a-z0-9_-]+:\n|\Z)", workflow, re.M | re.S)
            self.assertIsNotNone(m, f"missing job {job_id!r} in {CI_WORKFLOW_PATH}")
            return m.group(1)

        def apps_in_run_ci_test(block: str) -> set[str]:
            found: set[str] = set()
            for line in block.splitlines():
                if "tools/ci-test " in line or line.strip().startswith("packages:"):
                    found.update(re.findall(r"\bapps/([a-z0-9_]+)\b", line))
            return found

        media_block = job_block("apps-media")
        kit_block = job_block("apps-kit")
        daemon_cli_block = job_block("apps-daemon-cli")
        ui_block = job_block("apps-ui")
        tools_block = job_block("tools-and-scripts")

        self.assertIn("needs.changes.outputs.apps_media != 'false'", media_block)
        self.assertIn("needs.changes.outputs.apps_kit != 'false'", kit_block)
        self.assertIn("needs.changes.outputs.apps_daemon_cli != 'false'", daemon_cli_block)
        self.assertIn("needs.changes.outputs.apps_ui != 'false'", ui_block)
        self.assertIn("needs.changes.outputs.programs != 'false'", tools_block)
        self.assertIn("tools/test-tools", tools_block)
        self.assertIn("python3 scripts/test_ci_changes.py", tools_block)

        media_wired = apps_in_run_ci_test(media_block)
        kit_wired = apps_in_run_ci_test(kit_block)
        daemon_cli_wired = apps_in_run_ci_test(daemon_cli_block)
        ui_wired = apps_in_run_ci_test(ui_block)

        expected_previously_omitted = {
            "encode",
            "encode_check",
            "render_check",
            "player_check",
            "kit",
            "kit_gallery",
            "probe",
            "probe_demo",
        }
        all_wired = media_wired | kit_wired | daemon_cli_wired | ui_wired
        self.assertTrue(
            expected_previously_omitted.issubset(all_wired),
            f"missing omitted suites from ci.yml: {sorted(expected_previously_omitted - all_wired)}",
        )
        self.assertEqual(media_wired, ci_changes.MEDIA_PACKAGES)
        self.assertEqual(kit_wired, ci_changes.KIT_PACKAGES)
        self.assertEqual(daemon_cli_wired, ci_changes.DAEMON_CLI_PACKAGES)
        self.assertEqual(ui_wired, ci_changes.UI_PACKAGES)

        changes_block = job_block("changes")
        for job_key in ci_changes.ALL_JOBS:
            self.assertRegex(
                changes_block,
                re.compile(
                    rf"^\s+{re.escape(job_key)}:\s+\$\{{\{{\s*steps\.detect\.outputs\.{re.escape(job_key)}\s*\}}\}}$",
                    re.M,
                ),
                f"changes job must expose output {job_key!r}",
            )

    def test_tools_test_tools_runs_sync_probe_unit_tests(self) -> None:
        self.assertTrue((REPO_ROOT / "tools" / "desk.d" / "test_sync_probe.py").is_file())
        script = TEST_TOOLS_PATH.read_text(encoding="utf-8")
        self.assertIn("desk.d/test_sync_probe.py", script)
        jobs = ci_changes.compute_affected_jobs(["tools/desk.d/sync_probe.py"], REPO_ROOT)
        self.assertTrue(jobs["programs"])

    def test_lint_ratchet_triggered_for_every_pkg_app_and_lint_config(self) -> None:
        all_pkgs = sorted(
            f"pkg/{p.parent.name}"
            for p in (REPO_ROOT / "pkg").glob("*/package.blood")
            if p.parent.name != "vendor"
        )
        all_apps = sorted(
            f"apps/{p.parent.name}"
            for p in (REPO_ROOT / "apps").glob("*/package.blood")
        )
        for standalone in (
            "apps/dialog_check",
            "apps/gpu_route",
            "apps/input_check",
        ):
            self.assertIn(standalone, all_apps)

        for pkg_dir in (*all_pkgs, *all_apps):
            sample_file = f"{pkg_dir}/sample.blood"
            with self.subTest(path=sample_file):
                jobs = ci_changes.compute_affected_jobs([sample_file], REPO_ROOT)
                self.assertTrue(jobs["lint_ratchet"], f"{sample_file} must trigger lint_ratchet")

        for infra in (
            "blood-lint.json",
            "pkg/blood-lint.json",
            "workspace.blood",
            "pkg/workspace.blood",
            "tools/ratchet-lint",
            "tools/blood",
            "tools/blood.py",
        ):
            with self.subTest(path=infra):
                jobs = ci_changes.compute_affected_jobs([infra], REPO_ROOT)
                self.assertTrue(jobs["lint_ratchet"], f"{infra} must trigger lint_ratchet")

        # pkg/blood-lint.json also triggers pure; blood-lint.json alone skips unrelated heavy jobs.
        pkg_cfg_jobs = ci_changes.compute_affected_jobs(["pkg/blood-lint.json"], REPO_ROOT)
        self.assertTrue(pkg_cfg_jobs["pure"])
        self.assertTrue(pkg_cfg_jobs["lint_ratchet"])

        root_cfg_jobs = ci_changes.compute_affected_jobs(["blood-lint.json"], REPO_ROOT)
        self.assertTrue(root_cfg_jobs["lint_ratchet"])
        self.assertFalse(root_cfg_jobs["workflows"])

    def test_lint_ratchet_job_and_tests_wired_in_ci(self) -> None:
        workflow = CI_WORKFLOW_PATH.read_text(encoding="utf-8")
        m = re.search(r"^  lint-ratchet:\n(.*?)(?=^  [a-z0-9_-]+:\n|\Z)", workflow, re.M | re.S)
        self.assertIsNotNone(m, "missing lint-ratchet job in ci.yml")
        lint_block = m.group(1)
        self.assertIn("needs.changes.outputs.lint_ratchet != 'false'", lint_block)
        self.assertIn('tools/blood check "${APPS[@]}"', lint_block)
        self.assertIn('tools/ratchet-lint --base "$base" --workspace root', lint_block)
        self.assertIn("LINT_RATCHET_RESULT: ${{ needs.lint-ratchet.result }}", workflow)
        self.assertTrue((REPO_ROOT / "tools" / "ratchet-lint").is_file())
        self.assertTrue((REPO_ROOT / "tools" / "test_ratchet_lint.py").is_file())
        script = TEST_TOOLS_PATH.read_text(encoding="utf-8")
        self.assertIn("test_ratchet_lint.py", script)

    def test_cross_platform_runtime_scoping_and_ci_wiring(self) -> None:
        for path in (
            "pkg/https_client/client.blood",
            "pkg/acp/node_runtime.blood",
            "apps/zondad/chat_settings/node_runtime.blood",
            "apps/mock_acp/main.blood",
            "apps/mock_media_tool/main.blood",
        ):
            with self.subTest(path=path):
                jobs = ci_changes.compute_affected_jobs([path], REPO_ROOT)
                self.assertTrue(jobs["cross_platform_runtime"], f"{path} must trigger cross_platform_runtime")

        for unrelated in (
            "apps/zonda_ui/main.blood",
            "packaging/macos/stage-bundle.sh",
            "packaging/windows/smoke-installer.ps1",
            "packaging/verify-installed-bundle.py",
        ):
            with self.subTest(unrelated=unrelated):
                jobs = ci_changes.compute_affected_jobs([unrelated], REPO_ROOT)
                self.assertFalse(jobs["cross_platform_runtime"], f"{unrelated} should skip cross_platform_runtime")

        workflow = CI_WORKFLOW_PATH.read_text(encoding="utf-8")
        m = re.search(r"^  cross-platform-runtime:\n(.*?)(?=^  [a-z0-9_-]+:\n|\Z)", workflow, re.M | re.S)
        self.assertIsNotNone(m, "missing cross-platform-runtime job in ci.yml")
        rt_block = m.group(1)
        self.assertIn("needs.changes.outputs.cross_platform_runtime != 'false'", rt_block)
        self.assertIn("macos-15", rt_block)
        self.assertIn("windows-latest", rt_block)
        self.assertIn("pkg/https_client pkg/acp", rt_block)
        self.assertIn("zondad.main", rt_block)
        self.assertIn("ZONDA_DAEMON_BIN", rt_block)
        self.assertIn("--show-output", rt_block)
        self.assertIn("apps/zondad/tests/agent_download_tests.blood", rt_block)
        self.assertIn("apps/zondad/tests/node_runtime_route_tests.blood", rt_block)
        self.assertIn("apps/zondad/verify_tests.blood", rt_block)
        self.assertNotIn("nodejs.org", rt_block)
        self.assertIn("CROSS_PLATFORM_RUNTIME_RESULT: ${{ needs.cross-platform-runtime.result }}", workflow)
        self.assertIn("python3 packaging/test_verify_installed_bundle.py", workflow)


if __name__ == "__main__":
    unittest.main()
