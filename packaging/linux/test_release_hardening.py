#!/usr/bin/env python3
"""Tests release-hardening scripts: license audit, ADR-0004 gating, and reproducible AppImage packing."""

from __future__ import annotations

import hashlib
import json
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


def sha256(path: pathlib.Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


class LicenseAuditTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.tmp = pathlib.Path(tmp.name)

    def run_audit(self, *args: str) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            [sys.executable, "-B", str(AUDIT), "--repo-root", str(REPO), *args],
            capture_output=True,
            text=True,
            check=False,
        )

    def test_ci_gplv3_build_reports_adr_0004_pending_and_blocks_strict_publish(self):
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
        self.assertIn("ADR-0004", res1.stderr)

        # Strict publish must exit 2 while ADR-0004 is undecided.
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

    def test_nonfree_ffmpeg_is_hard_rejected(self):
        res = self.run_audit(
            "--ffmpeg-config", "--enable-shared --enable-gpl --enable-nonfree --enable-libfdk-aac",
            "--ffmpeg-version", "9.0.2",
            "--json",
        )
        self.assertEqual(res.returncode, 1, res.stdout + res.stderr)
        data = json.loads(res.stdout)
        self.assertEqual(data["ffmpeg"]["classification"]["tier"], "nonfree")
        self.assertEqual(data["adr_0004"]["status"], "conflict_nonfree")

    def test_lgpl_build_and_decided_adr_classification(self):
        res_lgpl = self.run_audit(
            "--ffmpeg-config", "--enable-shared --enable-libvpx --enable-libopus",
            "--ffmpeg-version", "9.0.2",
            "--ffmpeg-licence-adr", "",
            "--json",
        )
        self.assertEqual(res_lgpl.returncode, 0)
        data = json.loads(res_lgpl.stdout)
        self.assertEqual(data["ffmpeg"]["classification"]["tier"], "lgplv2.1")
        self.assertEqual(data["adr_0004"]["status"], "lgpl_pending_adr_0004")

        # When an existing ADR file is named, publish_allowed becomes True.
        res_decided = self.run_audit(
            "--ffmpeg-config", "--enable-shared --enable-gpl --enable-libx264",
            "--ffmpeg-version", "9.0.2",
            "--ffmpeg-licence-adr", "0004-ffmpeg-packaging-and-licensing.md",
            "--strict-publish",
            "--json",
        )
        self.assertEqual(res_decided.returncode, 0, res_decided.stderr)
        data_dec = json.loads(res_decided.stdout)
        self.assertEqual(data_dec["ffmpeg"]["classification"]["tier"], "gplv2")
        self.assertEqual(data_dec["adr_0004"]["status"], "adr_decided")
        self.assertTrue(data_dec["adr_0004"]["publish_allowed"])


class ShellScriptSyntaxAndReproducibilityTests(unittest.TestCase):
    def test_all_packaging_shell_scripts_parse_cleanly(self):
        for script in sorted((REPO / "packaging" / "linux").glob("*.sh")):
            with self.subTest(script=script.name):
                res = subprocess.run(["bash", "-n", str(script)], capture_output=True, text=True, check=False)
                self.assertEqual(res.returncode, 0, res.stderr)

    @unittest.skipUnless(shutil.which("mksquashfs"), "mksquashfs not installed")
    def test_appimage_squashfs_packing_is_bit_for_bit_reproducible(self):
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

            # Use a tiny shell script as a mock runtime stub that handles --help via APPIMAGE_EXTRACT_AND_RUN=1.
            runtime = root / "runtime"
            runtime.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
            runtime.chmod(0o755)

            out1 = root / "Zonda-1.AppImage"
            out2 = root / "Zonda-2.AppImage"
            epoch = "1766800000"
            r1 = subprocess.run(
                [str(BUILD_APPIMAGE), "--stage-dir", str(stage), "--runtime", str(runtime), "--source-date-epoch", epoch, "--out", str(out1)],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
            time.sleep(1.1)
            r2 = subprocess.run(
                [str(BUILD_APPIMAGE), "--stage-dir", str(stage), "--runtime", str(runtime), "--source-date-epoch", epoch, "--out", str(out2)],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
            self.assertEqual(sha256(out1), sha256(out2), "AppImage outputs differed despite fixed SOURCE_DATE_EPOCH")


if __name__ == "__main__":
    unittest.main()
