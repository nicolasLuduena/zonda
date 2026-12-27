#!/usr/bin/env python3
"""Tests release-hardening scripts: license audit, licensing gate validation, and reproducible packing."""

from __future__ import annotations

import hashlib
import json
import os
import pathlib
import shutil
import subprocess
import sys
import tempfile
import time
import unittest

REPO = pathlib.Path(__file__).resolve().parents[2]
AUDIT = REPO / "packaging" / "linux" / "audit-licenses.py"
BUILD_APPIMAGE = REPO / "packaging" / "linux" / "build-appimage.sh"
TEST_CONTAINERS = REPO / "packaging" / "linux" / "test-containers.sh"


def sha256(path: pathlib.Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


class LicenseAuditTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.tmp = pathlib.Path(tmp.name)

    def run_audit(self, *args: str, repo_root: pathlib.Path = REPO) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            [sys.executable, "-B", str(AUDIT), "--repo-root", str(repo_root), *args],
            capture_output=True,
            text=True,
            check=False,
        )

    def test_ci_gplv3_build_reports_pending_decision_and_blocks_strict_publish(self):
        stage = self.tmp / "stage"
        (stage / "lib").mkdir(parents=True)
        (stage / "lib" / "libavcodec.so.63").write_bytes(b"fake-avcodec")
        (stage / "lib" / "libx264.so.165").write_bytes(b"fake-x264")
        out1 = self.tmp / "out1"
        out2 = self.tmp / "out2"

        cfg = (
            "--prefix=/usr --enable-shared --enable-gpl --enable-version3 "
            "--enable-libx264 --enable-libx265 --enable-libopencore-amrnb --enable-libwebp"
        )
        res1 = self.run_audit(
            "--stage-dir", str(stage),
            "--out-dir", str(out1),
            "--ffmpeg-config", cfg,
            "--ffmpeg-version", "9.0.2",
            "--ffmpeg-licence-adr", "",
        )
        self.assertEqual(res1.returncode, 0, res1.stdout + res1.stderr)
        self.assertIn("PENDING MAINTAINER DECISION", res1.stderr)

        # Strict publish must exit 2 while the maintainer licensing decision is pending.
        res_strict = self.run_audit(
            "--stage-dir", str(stage),
            "--ffmpeg-config", cfg,
            "--ffmpeg-version", "9.0.2",
            "--ffmpeg-licence-adr", "",
            "--strict-publish",
        )
        self.assertEqual(res_strict.returncode, 2, res_strict.stdout + res_strict.stderr)

        manifest = json.loads((out1 / "LICENSES-MANIFEST.json").read_text(encoding="utf-8"))
        self.assertEqual(manifest["ffmpeg"]["classification"]["tier"], "gplv3")
        self.assertEqual(manifest["ffmpeg"]["classification"]["effective_license"], "GPL-3.0-or-later")
        self.assertEqual(manifest["adr_0004"]["status"], "conflict_adr_0004_pending")
        self.assertFalse(manifest["adr_0004"]["publish_allowed"])

        # All required shipped components are inventoried.
        self.assertTrue(manifest["harfbuzz"]["version"])
        self.assertTrue(manifest["harfbuzz"]["patch_sha256"])
        self.assertTrue(manifest["wgpu_native"]["tag"])
        self.assertTrue(manifest["wgpu_native"]["lib_sha256"])
        self.assertTrue(manifest["blood"]["toolchain_version"])
        self.assertTrue(manifest["appimage_runtime"]["sha256"])
        self.assertGreaterEqual(len(manifest["fonts"]), 7)
        self.assertIn("bsqlite", manifest["vendored"]["pkg_vendor_packages"])
        self.assertIn("ui", manifest["vendored"]["vendor_blood_packages"])
        self.assertEqual(
            [lib["filename"] for lib in manifest["bundled_shared_libs"]],
            ["libavcodec.so.63", "libx264.so.165"],
        )
        self.assertEqual(manifest["unmapped_shared_libs"], [])

        # No host personal paths leak into generated manifests.
        md_text = (out1 / "LICENSES-MANIFEST.md").read_text(encoding="utf-8")
        self.assertNotIn(str(self.tmp), md_text)
        self.assertNotIn(str(REPO), md_text)
        self.assertIn("HarfBuzz", md_text)
        self.assertIn("wgpu-native", md_text)
        self.assertIn("Noto-COLRv1.ttf", md_text)
        self.assertIn("libx264", md_text)

        # Running twice produces bit-for-bit identical output files.
        res2 = self.run_audit(
            "--stage-dir", str(stage),
            "--out-dir", str(out2),
            "--ffmpeg-config", cfg,
            "--ffmpeg-version", "9.0.2",
            "--ffmpeg-licence-adr", "",
        )
        self.assertEqual(res2.returncode, 0)
        for name in ("LICENSES-MANIFEST.md", "LICENSES-MANIFEST.json", "FFMPEG-BUILD-INFO.txt"):
            self.assertEqual(sha256(out1 / name), sha256(out2 / name), f"{name} was not deterministic")

    def test_ci_setup_action_ffmpeg_flags_have_zero_unmapped_fallbacks(self):
        out = self.tmp / "ci-audit"
        res = self.run_audit(
            "--ffmpeg-bin", "",
            "--out-dir", str(out),
            "--json",
        )
        self.assertEqual(res.returncode, 0, res.stderr)
        data = json.loads(res.stdout)
        self.assertEqual(data["ffmpeg"]["classification"]["tier"], "gplv3")
        md = (out / "LICENSES-MANIFEST.md").read_text(encoding="utf-8")
        self.assertNotIn("See upstream library license", md)
        self.assertNotIn("UNMAPPED", md)

    def test_gpl_and_v3_triggers_without_enable_gpl_still_classify_as_gplv3(self):
        res = self.run_audit(
            "--ffmpeg-config", "--enable-shared --enable-libx264 --enable-libopencore-amrnb",
            "--ffmpeg-version", "9.0.2",
            "--json",
        )
        self.assertEqual(res.returncode, 0, res.stderr)
        data = json.loads(res.stdout)
        self.assertEqual(data["ffmpeg"]["classification"]["tier"], "gplv3")
        self.assertTrue(data["ffmpeg"]["classification"]["enable_gpl"])
        self.assertTrue(data["ffmpeg"]["classification"]["enable_version3"])

    def test_staged_nonfree_library_is_hard_rejected_even_with_lgpl_flags(self):
        stage = self.tmp / "stage-nonfree"
        (stage / "lib").mkdir(parents=True)
        (stage / "lib" / "libfdk-aac.so.2").write_bytes(b"fake-fdk-aac")
        res = self.run_audit(
            "--stage-dir", str(stage),
            "--ffmpeg-config", "--enable-shared --enable-libvpx",
            "--ffmpeg-version", "9.0.2",
            "--json",
        )
        self.assertEqual(res.returncode, 1, res.stdout + res.stderr)
        data = json.loads(res.stdout)
        self.assertEqual(data["ffmpeg"]["classification"]["tier"], "nonfree")
        self.assertEqual(data["adr_0004"]["status"], "conflict_nonfree")

    def test_nonfree_ffmpeg_flag_is_hard_rejected(self):
        res = self.run_audit(
            "--ffmpeg-config", "--enable-shared --enable-gpl --enable-nonfree --enable-libfdk-aac",
            "--ffmpeg-version", "9.0.2",
            "--json",
        )
        self.assertEqual(res.returncode, 1, res.stdout + res.stderr)
        data = json.loads(res.stdout)
        self.assertEqual(data["ffmpeg"]["classification"]["tier"], "nonfree")
        self.assertEqual(data["adr_0004"]["status"], "conflict_nonfree")

    def test_explicit_broken_zonda_bin_fails_closed(self):
        bad_bin = self.tmp / "broken-zonda"
        bad_bin.write_text("#!/bin/sh\nexit 1\n", encoding="utf-8")
        bad_bin.chmod(0o755)
        res = self.run_audit("--zonda-bin", str(bad_bin))
        self.assertEqual(res.returncode, 1, res.stdout + res.stderr)
        self.assertIn("--zonda-bin", res.stderr)

    def test_decision_gate_rejects_traversal_absolute_paths_and_self_reference(self):
        for bad_name in (
            "../../README.md",
            "/etc/passwd",
            "../0004-ffmpeg-packaging-and-licensing.md",
            "0004-ffmpeg-packaging-and-licensing.md",
            "nonexistent-decision.md",
        ):
            with self.subTest(bad_name=bad_name):
                res = self.run_audit(
                    "--ffmpeg-config", "--enable-shared --enable-gpl --enable-libx264",
                    "--ffmpeg-version", "9.0.2",
                    "--ffmpeg-licence-adr", bad_name,
                    "--strict-publish",
                    "--json",
                )
                self.assertEqual(res.returncode, 2, res.stdout + res.stderr)
                data = json.loads(res.stdout)
                self.assertFalse(data["adr_0004"]["publish_allowed"])

    def test_distinct_followup_decision_file_allows_publish(self):
        # Create a minimal fake repo root with a distinct follow-up decision file under docs/adr/.
        fake_repo = self.tmp / "fake-repo"
        (fake_repo / "docs" / "adr").mkdir(parents=True)
        (fake_repo / "docs" / "adr" / "0099-ffmpeg-distribution-decision.md").write_text("# Decision\n", encoding="utf-8")
        res = self.run_audit(
            "--ffmpeg-config", "--enable-shared --enable-gpl --enable-libx264",
            "--ffmpeg-version", "9.0.2",
            "--ffmpeg-licence-adr", "0099-ffmpeg-distribution-decision.md",
            "--strict-publish",
            "--json",
            repo_root=fake_repo,
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        data = json.loads(res.stdout)
        self.assertEqual(data["ffmpeg"]["classification"]["tier"], "gplv2")
        self.assertEqual(data["adr_0004"]["status"], "adr_decided")
        self.assertTrue(data["adr_0004"]["publish_allowed"])


class ShellScriptSyntaxAndReproducibilityTests(unittest.TestCase):
    def test_all_packaging_shell_scripts_parse_cleanly(self):
        for script in sorted((REPO / "packaging" / "linux").glob("*.sh")):
            with self.subTest(script=script.name):
                res = subprocess.run(["bash", "-n", str(script)], capture_output=True, text=True, check=False)
                self.assertEqual(res.returncode, 0, res.stderr)

    def test_tar_zstd_archive_reproducible_across_different_umasks(self):
        with tempfile.TemporaryDirectory() as td:
            root = pathlib.Path(td)
            epoch = "1766800000"
            archives: list[pathlib.Path] = []
            for idx, mask in enumerate((0o022, 0o002)):
                stage = root / f"stage-{idx}"
                old_mask = os.umask(mask)
                try:
                    for sub in ("bin", "lib", "share/doc/zonda-ui"):
                        (stage / sub).mkdir(parents=True)
                    (stage / "bin" / "zonda").write_text("#!/bin/sh\necho ok\n", encoding="utf-8")
                    (stage / "bin" / "zonda").chmod(0o755)
                    (stage / "lib" / "libavcodec.so.63").write_bytes(b"stub")
                    (stage / "lib" / "libavcodec.so.63").chmod(0o644)
                    (stage / "share/doc/zonda-ui/LICENSES-MANIFEST.md").write_text("# Manifest\n", encoding="utf-8")
                    # Normalize modes and mtimes exactly as stage-bundle.sh does.
                    subprocess.run(
                        [
                            "bash",
                            "-c",
                            (
                                f'umask 0022 && find "{stage}" -type d -exec chmod 0755 {{}} + && '
                                f'chmod 0644 "{stage}/share/doc/zonda-ui"/* && '
                                f'find "{stage}" -exec touch -h -d "@{epoch}" {{}} + && '
                                f'tar --sort=name --format=gnu --owner=0 --group=0 --numeric-owner '
                                f'--mtime="@{epoch}" -cf - -C "{stage}" bin lib share '
                                f'| zstd -q -19 -T1 -f -o "{root}/out-{idx}.tar.zst"'
                            ),
                        ],
                        check=True,
                    )
                    archives.append(root / f"out-{idx}.tar.zst")
                finally:
                    os.umask(old_mask)
                if idx == 0:
                    time.sleep(1.1)
            self.assertEqual(sha256(archives[0]), sha256(archives[1]))

    @unittest.skipUnless(shutil.which("mksquashfs"), "mksquashfs not installed")
    def test_appimage_reproducible_across_umasks_and_handles_relative_out(self):
        with tempfile.TemporaryDirectory() as td:
            root = pathlib.Path(td)
            stage = root / "stage"
            for sub in ("bin", "lib", "share/applications", "share/icons/hicolor/256x256/apps", "share/doc/zonda-ui"):
                (stage / sub).mkdir(parents=True)
            zonda_ui = stage / "bin" / "zonda-ui"
            zonda_ui.write_text("#!/bin/sh\necho ok\n", encoding="utf-8")
            zonda_ui.chmod(0o755)
            shutil.copy(REPO / "packaging/linux/com.zonda.studio.desktop", stage / "share/applications/")
            shutil.copy(
                REPO / "packaging/icons/hicolor/256x256/apps/zonda-ui.png",
                stage / "share/icons/hicolor/256x256/apps/zonda-ui.png",
            )
            (stage / "lib" / "libavcodec.so.63").write_bytes(b"stub-lib")

            runtime = root / "runtime"
            runtime.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
            runtime.chmod(0o755)

            epoch = "1766800000"
            # Run 1: umask 0022, relative --out filename without `/` (regression test for exit 127).
            r1 = subprocess.run(
                [
                    "bash",
                    "-c",
                    f'umask 0022 && "{BUILD_APPIMAGE}" --stage-dir "{stage}" --runtime "{runtime}" '
                    f'--source-date-epoch "{epoch}" --out "Zonda-rel.AppImage"',
                ],
                cwd=root,
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)

            time.sleep(1.1)

            # Run 2: umask 0002, different timestamp on clock, absolute --out path.
            out2 = root / "Zonda-abs.AppImage"
            r2 = subprocess.run(
                [
                    "bash",
                    "-c",
                    f'umask 0002 && "{BUILD_APPIMAGE}" --stage-dir "{stage}" --runtime "{runtime}" '
                    f'--source-date-epoch "{epoch}" --out "{out2}"',
                ],
                cwd=root,
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
            self.assertEqual(sha256(root / "Zonda-rel.AppImage"), sha256(out2))

    def test_container_script_uses_bundle_ld_library_path_for_so_probes_and_checks_dev_paths(self):
        script_text = TEST_CONTAINERS.read_text(encoding="utf-8")
        self.assertIn('LD_LIBRARY_PATH="${lib_real}" ldd "${libf}"', script_text)
        self.assertIn('"/home/"', script_text)
        self.assertIn("strings -n 8", script_text)
        self.assertIn("pacman -Syu", script_text)

    def test_verify_reproducible_reports_pass1_and_pass2_only_differences(self):
        verify_script = REPO / "packaging" / "linux" / "verify-reproducible.sh"
        script_text = verify_script.read_text(encoding="utf-8")
        self.assertIn("ONLY IN PASS 1:", script_text)
        self.assertIn("ONLY IN PASS 2:", script_text)
        self.assertIn('WORK_DIR="$(realpath -m "${KEEP_DIR}")"', script_text)
        self.assertIn("-print0 | LC_ALL=C sort -z | xargs -0", script_text)

    def test_fetch_harfbuzz_maps_file_prefix_to_prevent_host_path_leaks(self):
        hb_text = (REPO / "tools" / "fetch-harfbuzz").read_text(encoding="utf-8")
        self.assertIn("-ffile-prefix-map=", hb_text)


if __name__ == "__main__":
    unittest.main()
