#!/usr/bin/env python3
"""Behavioral tests for release-hardening scripts: license audit, gate validation,
bundle tree checks (missing libs / dev paths), stage-bundle.sh umask reproducibility,
AppImage reproducibility, and verify-reproducible.sh diff reporting."""

from __future__ import annotations

import hashlib
import importlib.util
import io
import json
import os
import pathlib
import re
import shutil
import stat
import struct
import subprocess
import sys
import tarfile
import tempfile
import time
import unittest
import zipfile
from concurrent.futures import ThreadPoolExecutor
from unittest import mock

REPO = pathlib.Path(__file__).resolve().parents[2]
AUDIT = REPO / "packaging" / "linux" / "audit-licenses.py"
STAGE_BUNDLE = REPO / "packaging" / "linux" / "stage-bundle.sh"
BUILD_APPIMAGE = REPO / "packaging" / "linux" / "build-appimage.sh"
VERIFY_REPRO = REPO / "packaging" / "linux" / "verify-reproducible.sh"
VERIFY_TREE = REPO / "packaging" / "linux" / "verify-bundle-tree.sh"
MACOS_SIGN_BUNDLE = REPO / "packaging" / "macos" / "sign-bundle.sh"
MACOS_SAFE_EXTRACT = REPO / "packaging" / "macos" / "safe-extract-archive.py"
STARTER_LIBRARY = REPO / "packaging" / "starter_library.py"
WIN_STAGE_BUNDLE = REPO / "packaging" / "windows" / "stage-bundle.py"
WIN_VERIFY_DELAYLOAD = REPO / "packaging" / "windows" / "verify-delayload.py"
WIN_VC_REDIST = REPO / "packaging" / "windows" / "vc_redist.py"
WIN_SMOKE_INSTALLER = REPO / "packaging" / "windows" / "smoke-installer.ps1"
WIN_INNO_SCRIPT = REPO / "packaging" / "windows" / "zonda.iss"
RELEASE_WORKFLOW = REPO / ".github" / "workflows" / "release-bundle.yml"
CHANGESET_WORKFLOW = REPO / ".github" / "workflows" / "release-changeset.yml"
PROMOTE_WORKFLOW = REPO / ".github" / "workflows" / "promote-release.yml"
CI_WORKFLOW = REPO / ".github" / "workflows" / "ci.yml"
FETCH_WIN_SDKS_TEST = REPO / "tools" / "test_fetch_win_sdks.py"


def sha256(path: pathlib.Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def write_exec(path: pathlib.Path, content: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(content, encoding="utf-8")
    path.chmod(0o755)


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

        md_text = (out1 / "LICENSES-MANIFEST.md").read_text(encoding="utf-8")
        self.assertNotIn(str(self.tmp), md_text)
        self.assertNotIn(str(REPO), md_text)
        self.assertIn("HarfBuzz", md_text)
        self.assertIn("wgpu-native", md_text)
        self.assertIn("Noto-COLRv1.ttf", md_text)
        self.assertIn("libx264", md_text)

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
        res = self.run_audit("--ffmpeg-bin", "", "--out-dir", str(out), "--strict-publish", "--json")
        self.assertEqual(res.returncode, 0, res.stderr)
        data = json.loads(res.stdout)
        self.assertEqual(data["ffmpeg"]["classification"]["tier"], "lgplv3")
        self.assertEqual(data["adr_0004"]["status"], "adr_decided")
        self.assertTrue(data["adr_0004"]["publish_allowed"])
        md = (out / "LICENSES-MANIFEST.md").read_text(encoding="utf-8")
        self.assertNotIn("UNMAPPED", md)

    def test_gpl_build_is_rejected_against_lgpl_only_decision(self):
        res = self.run_audit(
            "--ffmpeg-config", "--enable-shared --enable-gpl --enable-libx264",
            "--ffmpeg-version", "9.0.2",
            "--ffmpeg-licence-adr", "0006-ffmpeg-release-licensing.md",
            "--strict-publish",
            "--json",
        )
        self.assertEqual(res.returncode, 2, res.stdout + res.stderr)
        data = json.loads(res.stdout)
        self.assertEqual(data["adr_0004"]["status"], "conflict_lgpl_policy")
        self.assertFalse(data["adr_0004"]["publish_allowed"])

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
        write_exec(bad_bin, "#!/bin/sh\nexit 1\n")
        res = self.run_audit("--zonda-bin", str(bad_bin))
        self.assertEqual(res.returncode, 1, res.stdout + res.stderr)
        self.assertIn("--zonda-bin", res.stderr)

    def test_zonda_bin_with_truncated_ffmpeg_configuration_fails_closed(self):
        trunc_bin = self.tmp / "trunc-zonda"
        payload = json.dumps(
            {
                "ffmpeg": {
                    "linked_version": "9.0.2",
                    "linked_license": "LGPL version 2.1 or later",
                    "linked_configuration": "--enable-shared",
                    "linked_configuration_truncated": True,
                }
            }
        )
        write_exec(trunc_bin, f"#!/bin/sh\nprintf '%s\\n' '{payload}'\n")
        res = self.run_audit("--zonda-bin", str(trunc_bin))
        self.assertEqual(res.returncode, 1, res.stdout + res.stderr)
        self.assertIn("truncated", res.stderr.lower())

    def test_decision_gate_rejects_traversal_absolute_paths_self_reference_and_symlinks(self):
        fake_repo = self.tmp / "fake-repo-sym"
        adr_dir = fake_repo / "docs" / "adr"
        adr_dir.mkdir(parents=True)
        (fake_repo / "packaging" / "library").mkdir(parents=True)
        shutil.copy2(REPO / "packaging" / "library" / "index.json", fake_repo / "packaging" / "library" / "index.json")
        (adr_dir / "0004-ffmpeg-packaging-and-licensing.md").write_text("# Deferring\n", encoding="utf-8")
        (adr_dir / "0099-real-decision.md").write_text("# Real Decision\n", encoding="utf-8")
        # In-tree symlink aliasing the deferring doc AND symlink aliasing a real decision doc.
        (adr_dir / "alias-to-0004.md").symlink_to("0004-ffmpeg-packaging-and-licensing.md")
        (adr_dir / "alias-to-0099.md").symlink_to("0099-real-decision.md")

        for bad_name in (
            "../../README.md",
            "/etc/passwd",
            "../0004-ffmpeg-packaging-and-licensing.md",
            "0004-ffmpeg-packaging-and-licensing.md",
            "alias-to-0004.md",
            "alias-to-0099.md",
            "nonexistent-decision.md",
        ):
            with self.subTest(bad_name=bad_name):
                res = self.run_audit(
                    "--ffmpeg-config", "--enable-shared --enable-gpl --enable-libx264",
                    "--ffmpeg-version", "9.0.2",
                    "--ffmpeg-licence-adr", bad_name,
                    "--strict-publish",
                    "--json",
                    repo_root=fake_repo,
                )
                self.assertEqual(res.returncode, 2, res.stdout + res.stderr)
                data = json.loads(res.stdout)
                self.assertFalse(data["adr_0004"]["publish_allowed"])

        # Real non-symlink follow-up decision file succeeds.
        res_ok = self.run_audit(
            "--ffmpeg-config", "--enable-shared --enable-gpl --enable-libx264",
            "--ffmpeg-version", "9.0.2",
            "--ffmpeg-licence-adr", "0099-real-decision.md",
            "--strict-publish",
            "--json",
            repo_root=fake_repo,
        )
        self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)
        data_ok = json.loads(res_ok.stdout)
        self.assertEqual(data_ok["adr_0004"]["status"], "adr_decided")
        self.assertTrue(data_ok["adr_0004"]["publish_allowed"])


class BundleVerificationAndReproducibilityTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.tmp = pathlib.Path(tmp.name)

    def _make_valid_bundle_tree(self, root: pathlib.Path, *, leak_doctor_home: bool = False) -> pathlib.Path:
        for sub in ("bin", "lib", "share/applications", "share/doc/zonda-ui"):
            (root / sub).mkdir(parents=True, exist_ok=True)
        (root / "lib" / "libavcodec.so.63").write_bytes(b"fake-avcodec")
        (root / "lib" / "libavformat.so.63").write_bytes(b"fake-avformat")
        (root / "share/applications/com.zonda.studio.desktop").write_text(
            "[Desktop Entry]\nName=Zonda\nExec=/usr/bin/zonda-ui %U\n", encoding="utf-8"
        )
        for doc_name in (
            "LICENSE",
            "THIRD-PARTY-NOTICES.md",
            "BLOOD-LICENSE.txt",
            "BLOOD-THIRD-PARTY-NOTICES.md",
            "UNICODE-LICENSE.txt",
            "LICENSE-OFL-1.1.txt",
            "LICENSE-Noto-COLRv1.txt",
            "LICENSE-CC0-1.0.txt",
            "LICENSES-MANIFEST.md",
            "LICENSES-MANIFEST.json",
            "FFMPEG-BUILD-INFO.txt",
        ):
            (root / "share/doc/zonda-ui" / doc_name).write_text("clean notice\n", encoding="utf-8")

        shutil.copytree(REPO / "packaging/library", root / "share/zonda-ui/library", dirs_exist_ok=True)

        report_line = 'echo "$HOME leaked" > "$3"' if leak_doctor_home else 'echo "clean redacted report" > "$3"'
        write_exec(
            root / "bin" / "zonda",
            f"""#!/bin/sh
if [ "$1" = "--version" ]; then echo "zonda 1.2.3"; exit 0; fi
if [ "$1" = "--help" ]; then echo "help"; exit 0; fi
if [ "$1" = "doctor" ] && [ "$2" = "--json" ]; then
  echo '{{"system":{{}},"compositor":{{}},"gpu":{{}},"sound":{{}},"ffmpeg":{{}},"whisper":{{}},"agents":[],"daemon":{{}}}}'
  exit 0
fi
if [ "$1" = "doctor" ] && [ "$2" = "--report" ]; then
  {report_line}
  exit 0
fi
exit 1
""",
        )
        write_exec(root / "bin" / "zondad", "#!/bin/sh\nexit 0\n")
        write_exec(root / "bin" / "zonda-ui", "#!/bin/sh\nexit 0\n")
        return root

    def _make_elf_tool_stubs(
        self,
        stub_dir: pathlib.Path,
        bundle_lib: pathlib.Path,
        *,
        missing_bin_lib: bool = False,
        missing_so_lib: bool = False,
    ) -> dict[str, str]:
        stub_dir.mkdir(parents=True, exist_ok=True)
        write_exec(
            stub_dir / "readelf",
            """#!/bin/sh
target="$2"
case "$target" in
  */bin/*) echo ' 0x000000000000000f (RPATH) Library rpath: [$ORIGIN/../lib]' ;;
  */lib/*) ;;
esac
exit 0
""",
        )
        missing_bin_line = "\tlibmissing.so.1 => not found" if missing_bin_lib else ""
        missing_so_line = "\tlibbroken.so.0 => not found" if missing_so_lib else ""
        so_check = (
            f'if [ "${{LD_LIBRARY_PATH:-}}" = "{bundle_lib}" ]; then '
            f'echo "\tlibavcodec.so.63 => {bundle_lib}/libavcodec.so.63 (0x1)"; '
            f'else echo "\tlibavcodec.so.63 => not found"; fi'
        )
        write_exec(
            stub_dir / "ldd",
            f"""#!/bin/sh
target="$1"
case "$target" in
  */bin/*)
    echo "\tlibavcodec.so.63 => {bundle_lib}/libavcodec.so.63 (0x1)"
    echo "\tlibc.so.6 => /usr/lib/libc.so.6 (0x2)"
    {f'echo "{missing_bin_line}"' if missing_bin_line else ''}
    ;;
  */lib/libavformat.so.63)
    {so_check}
    {f'echo "{missing_so_line}"' if missing_so_line else ''}
    ;;
  */lib/*)
    echo "\tlibc.so.6 => /usr/lib/libc.so.6 (0x2)"
    ;;
esac
exit 0
""",
        )
        env = os.environ.copy()
        env["PATH"] = f"{stub_dir}:{env.get('PATH', '/usr/bin:/bin')}"
        env["HOME"] = str(self.tmp / "clean-test-home")
        return env

    def test_verify_bundle_tree_passes_valid_tree_and_fails_on_missing_libs_or_dev_paths(self):
        # 1. Valid tree passes (also proves sibling libavformat -> libavcodec needs LD_LIBRARY_PATH=lib).
        ok_root = self._make_valid_bundle_tree(self.tmp / "ok-bundle")
        env_ok = self._make_elf_tool_stubs(self.tmp / "stubs-ok", ok_root.resolve() / "lib")
        res_ok = subprocess.run(
            [
                str(VERIFY_TREE),
                "--root", str(ok_root),
                "--expected-version", "1.2.3",
                "--forbidden-home", "/home/buildbot",
                "--forbidden-repo", "/workspace/zonda",
                "--check-user", "zondatest",
            ],
            env=env_ok,
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)

        # A starter library that is damaged, or lacks a file, or has another, or has a dotfile/symlink,
        # or lacks LICENSE-CC0-1.0.txt, or has zero sha256 matches, or is too big, fails non-zero.
        library = ok_root / "share/zonda-ui/library"
        name = next(p.name for p in sorted(library.iterdir()) if len(p.name) == 64)
        whole = (library / name).read_bytes()
        padding = hashlib.sha256(bytes(10_000_000)).hexdigest()

        def replace_with_symlink(target: pathlib.Path, source: pathlib.Path) -> None:
            target.unlink()
            target.symlink_to(source)

        for change, message in (
            (lambda: (library / name).write_bytes(whole + b"x"), "is damaged"),
            (lambda: (library / name).unlink(), "of its"),
            (lambda: (library / hashlib.sha256(b"other").hexdigest()).write_bytes(b"other"), "not in its list"),
            (lambda: (library / ".payload").write_bytes(b"hidden"), "not in its list"),
            (lambda: replace_with_symlink(library / name, REPO / "packaging/library" / name), "not an ordinary file"),
            (lambda: (library / "LICENSE-CC0-1.0.txt").unlink(), "LICENSE-CC0-1.0.txt"),
            (lambda: (library / "index.json").write_text('{"items":[]}', encoding="utf-8"), "not in its list"),
            (
                lambda: (
                    [p.unlink() for p in library.iterdir() if len(p.name) == 64],
                    (library / "index.json").write_text('{"items":[]}', encoding="utf-8"),
                ),
                "has 0 of its 0 files",
            ),
            (
                lambda: (
                    (library / padding).write_bytes(bytes(10_000_000)),
                    (library / "index.json").write_text(
                        (REPO / "packaging/library/index.json").read_text(encoding="utf-8") + f'"sha256":"{padding}"',
                        encoding="utf-8",
                    ),
                ),
                "not fewer than 10 MB",
            ),
        ):
            with self.subTest(message):
                change()
                res = subprocess.run(
                    [str(VERIFY_TREE), "--root", str(ok_root), "--expected-version", "1.2.3"],
                    env=env_ok,
                    capture_output=True,
                    text=True,
                    check=False,
                )
                self.assertNotEqual(res.returncode, 0)
                self.assertIn(message, res.stderr)
            shutil.rmtree(library)
            shutil.copytree(REPO / "packaging/library", library)

        # 2. Missing shared library on binary fails non-zero.
        env_miss_bin = self._make_elf_tool_stubs(
            self.tmp / "stubs-miss-bin", ok_root.resolve() / "lib", missing_bin_lib=True
        )
        res_mb = subprocess.run(
            [str(VERIFY_TREE), "--root", str(ok_root), "--expected-version", "1.2.3"],
            env=env_miss_bin,
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertNotEqual(res_mb.returncode, 0)
        self.assertIn("libmissing.so.1", res_mb.stderr)

        # 3. Missing shared library on bundled .so fails non-zero.
        env_miss_so = self._make_elf_tool_stubs(
            self.tmp / "stubs-miss-so", ok_root.resolve() / "lib", missing_so_lib=True
        )
        res_ms = subprocess.run(
            [str(VERIFY_TREE), "--root", str(ok_root), "--expected-version", "1.2.3"],
            env=env_miss_so,
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertNotEqual(res_ms.returncode, 0)
        self.assertIn("libbroken.so.0", res_ms.stderr)

        # 4. Developer path in staged docs/metadata fails non-zero.
        doc_leak = self._make_valid_bundle_tree(self.tmp / "doc-leak")
        (doc_leak / "share/doc/zonda-ui/LICENSES-MANIFEST.md").write_text(
            "built in /home/dev/zonda\n", encoding="utf-8"
        )
        env_dl = self._make_elf_tool_stubs(self.tmp / "stubs-dl", doc_leak.resolve() / "lib")
        res_dl = subprocess.run(
            [str(VERIFY_TREE), "--root", str(doc_leak), "--expected-version", "1.2.3"],
            env=env_dl,
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertNotEqual(res_dl.returncode, 0)
        self.assertIn("/home/", res_dl.stderr)

        # 5. Developer path embedded in binary ELF strings fails non-zero.
        elf_leak = self._make_valid_bundle_tree(self.tmp / "elf-leak")
        with (elf_leak / "bin" / "zondad").open("a", encoding="utf-8") as f:
            f.write("# /home/runner/work/zonda/zonda/secret_build_path.c\n")
        env_el = self._make_elf_tool_stubs(self.tmp / "stubs-el", elf_leak.resolve() / "lib")
        res_el = subprocess.run(
            [str(VERIFY_TREE), "--root", str(elf_leak), "--expected-version", "1.2.3"],
            env=env_el,
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertNotEqual(res_el.returncode, 0)
        self.assertIn("/home/runner/", res_el.stderr)

        # 6. Doctor report leaking HOME fails non-zero.
        rpt_leak = self._make_valid_bundle_tree(self.tmp / "rpt-leak", leak_doctor_home=True)
        env_rl = self._make_elf_tool_stubs(self.tmp / "stubs-rl", rpt_leak.resolve() / "lib")
        res_rl = subprocess.run(
            [str(VERIFY_TREE), "--root", str(rpt_leak), "--expected-version", "1.2.3"],
            env=env_rl,
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertNotEqual(res_rl.returncode, 0)
        self.assertIn("leaked HOME", res_rl.stderr)

    def test_stage_bundle_produces_bit_for_bit_identical_tar_zst_across_umasks(self):
        # Exercises the real packaging/linux/stage-bundle.sh end-to-end with lightweight ELF stubs
        # so the test runs even on hosts without patchelf installed.
        fake_sys_lib = self.tmp / "sys-lib"
        fake_sys_lib.mkdir()
        (fake_sys_lib / "libavcodec.so.63").write_bytes(b"fake-avcodec-payload")
        (fake_sys_lib / "libc.so.6").write_bytes(b"fake-libc")

        bin_dir = self.tmp / "built-bins"
        doctor_json = json.dumps(
            {
                "ffmpeg": {
                    "linked_version": "9.0.2",
                    "linked_license": "LGPL version 3 or later",
                    "linked_configuration": "--enable-shared --enable-version3 --enable-libopenh264 --enable-libvpx",
                    "linked_configuration_truncated": False,
                }
            }
        )
        lgpl_license = self.tmp / "LICENSE-FFMPEG.txt"
        lgpl_license.write_text("GNU LESSER GENERAL PUBLIC LICENSE\nVersion 3\n", encoding="utf-8")
        write_exec(
            bin_dir / "zonda_cli",
            f"""#!/bin/sh
if [ "$1" = "--version" ]; then echo "zonda 9.9.9"; exit 0; fi
if [ "$1" = "doctor" ] && [ "$2" = "--json" ]; then printf '%s\\n' '{doctor_json}'; exit 0; fi
exit 0
""",
        )
        write_exec(bin_dir / "zondad", "#!/bin/sh\nexit 0\n")
        write_exec(bin_dir / "zonda_ui", "#!/bin/sh\nexit 0\n")

        stub_bin = self.tmp / "stage-stubs"
        stub_bin.mkdir()
        write_exec(stub_bin / "patchelf", "#!/bin/sh\nexit 0\n")
        write_exec(
            stub_bin / "ffmpeg",
            "#!/bin/sh\necho 'configuration: --enable-shared --enable-version3 --enable-libopenh264'\n",
        )
        write_exec(
            stub_bin / "readelf",
            """#!/bin/sh
case "$1" in
  -d)
    for f in "$@"; do
      case "$f" in
        */bin/*)
          echo ' 0x0000000000000001 (NEEDED) Shared library: [libavcodec.so.63]'
          echo ' 0x0000000000000001 (NEEDED) Shared library: [libc.so.6]'
          echo ' 0x000000000000000f (RPATH) Library rpath: [$ORIGIN/../lib]'
          ;;
      esac
    done
    ;;
  -VW)
    echo '  0x0010:   Name: GLIBC_2.43  Flags: none  Version: 2'
    echo '  0x0020:   Name: GLIBCXX_3.4.30  Flags: none  Version: 3'
    ;;
esac
exit 0
""",
        )
        write_exec(
            stub_bin / "ldd",
            f"""#!/bin/sh
for f in "$@"; do
  case "$f" in
    */stage*/bin/*)
      stage_lib="$(dirname "$(dirname "$f")")/lib"
      if [ -f "$stage_lib/libavcodec.so.63" ]; then
        echo "\tlibavcodec.so.63 => $stage_lib/libavcodec.so.63 (0x1)"
      else
        echo "\tlibavcodec.so.63 => {fake_sys_lib}/libavcodec.so.63 (0x1)"
      fi
      echo "\tlibc.so.6 => {fake_sys_lib}/libc.so.6 (0x2)"
      ;;
    *)
      echo "\tlibc.so.6 => {fake_sys_lib}/libc.so.6 (0x2)"
      ;;
  esac
done
exit 0
""",
        )

        env = os.environ.copy()
        env["PATH"] = f"{stub_bin}:{env.get('PATH', '/usr/bin:/bin')}"
        epoch = "1766800000"
        archives: list[pathlib.Path] = []
        for idx, mask in enumerate(("0022", "0002")):
            stage_dir = self.tmp / f"stage-{idx}"
            archive = self.tmp / f"zonda-{idx}.tar.zst"
            res = subprocess.run(
                [
                    "bash",
                    "-c",
                    f'umask {mask} && "{STAGE_BUNDLE}" --bin-dir "{bin_dir}" --stage-dir "{stage_dir}" '
                    f'--expected-version "9.9.9" --max-glibc "2.43" --ffmpeg-license "{lgpl_license}" '
                    f'--source-date-epoch "{epoch}" --archive "{archive}"',
                ],
                env=env,
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertEqual(
                {p.name: p.read_bytes() for p in (stage_dir / "share/zonda-ui/library").iterdir()},
                {p.name: p.read_bytes() for p in (REPO / "packaging/library").iterdir()},
            )
            self.assertTrue((stage_dir / "share/doc/zonda-ui/LICENSE-CC0-1.0.txt").is_file())
            archives.append(archive)
            if idx == 0:
                time.sleep(1.1)

        self.assertEqual(sha256(archives[0]), sha256(archives[1]))

    def test_verify_reproducible_compare_dir_handles_equal_diff_pass1_only_pass2_only_and_spaces(self):
        # 1. Identical passes (including a filename with spaces) -> exit 0.
        cmp_ok = self.tmp / "cmp-ok"
        for p in ("pass1", "pass2"):
            (cmp_ok / p / "stage/bin").mkdir(parents=True)
            (cmp_ok / p / "release").mkdir(parents=True)
            (cmp_ok / p / "stage/bin/zonda").write_bytes(b"same-bin")
            (cmp_ok / p / "stage/bin/file with space.txt").write_text("same\n", encoding="utf-8")
            (cmp_ok / p / "release/zonda.tar.zst").write_bytes(b"same-archive")

        r_ok = subprocess.run(
            [str(VERIFY_REPRO), "--compare-dir", str(cmp_ok)],
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(r_ok.returncode, 0, r_ok.stdout + r_ok.stderr)
        self.assertIn("REPRODUCIBLE:", r_ok.stdout)

        # 2. Differing content + pass-1-only file + pass-2-only file -> exit 1 naming all three.
        (cmp_ok / "pass2/stage/bin/zonda").write_bytes(b"changed-bin")
        (cmp_ok / "pass1/stage/only1.txt").write_text("only in pass 1\n", encoding="utf-8")
        (cmp_ok / "pass2/stage/only2.txt").write_text("only in pass 2\n", encoding="utf-8")

        r_diff = subprocess.run(
            [str(VERIFY_REPRO), "--compare-dir", str(cmp_ok)],
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(r_diff.returncode, 1, r_diff.stdout + r_diff.stderr)
        self.assertIn("DIFF stage/bin/zonda:", r_diff.stderr)
        self.assertIn("ONLY IN PASS 1: stage/only1.txt", r_diff.stderr)
        self.assertIn("ONLY IN PASS 2: stage/only2.txt", r_diff.stderr)

    @unittest.skipUnless(shutil.which("mksquashfs"), "mksquashfs not installed")
    def test_appimage_reproducible_across_umasks_and_handles_relative_out(self):
        stage = self.tmp / "appimage-stage"
        for sub in ("bin", "lib", "share/applications", "share/icons/hicolor/256x256/apps", "share/doc/zonda-ui"):
            (stage / sub).mkdir(parents=True)
        write_exec(stage / "bin" / "zonda-ui", "#!/bin/sh\necho ok\n")
        shutil.copy(REPO / "packaging/linux/com.zonda.studio.desktop", stage / "share/applications/")
        shutil.copy(
            REPO / "packaging/icons/hicolor/256x256/apps/zonda-ui.png",
            stage / "share/icons/hicolor/256x256/apps/zonda-ui.png",
        )
        (stage / "lib" / "libavcodec.so.63").write_bytes(b"stub-lib")

        runtime = self.tmp / "runtime"
        write_exec(runtime, "#!/bin/sh\nexit 0\n")

        epoch = "1766800000"
        r1 = subprocess.run(
            [
                "bash",
                "-c",
                f'umask 0022 && "{BUILD_APPIMAGE}" --stage-dir "{stage}" --runtime "{runtime}" '
                f'--source-date-epoch "{epoch}" --out "Zonda-rel.AppImage"',
            ],
            cwd=self.tmp,
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)

        time.sleep(1.1)

        out2 = self.tmp / "Zonda-abs.AppImage"
        r2 = subprocess.run(
            [
                "bash",
                "-c",
                f'umask 0002 && "{BUILD_APPIMAGE}" --stage-dir "{stage}" --runtime "{runtime}" '
                f'--source-date-epoch "{epoch}" --out "{out2}"',
            ],
            cwd=self.tmp,
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
        self.assertEqual(sha256(self.tmp / "Zonda-rel.AppImage"), sha256(out2))

    def test_all_packaging_shell_scripts_parse_cleanly(self):
        for folder in ("linux", "macos"):
            for script in sorted((REPO / "packaging" / folder).glob("*.sh")):
                with self.subTest(script=f"{folder}/{script.name}"):
                    res = subprocess.run(["bash", "-n", str(script)], capture_output=True, text=True, check=False)
                    self.assertEqual(res.returncode, 0, res.stderr)

    def test_macos_stage_bundle_dylib_bfs_handles_frameworks_and_loader_path(self):
        stage_script = (REPO / "packaging" / "macos" / "stage-bundle.sh").read_text(encoding="utf-8")
        marker = 'python3 - "${MACOS_DIR}" "${FW_DIR}" "${FFMPEG_LIB}" <<\'PY\'\n'
        start = stage_script.index(marker) + len(marker)
        end = stage_script.index("\nPY\n", start)
        bfs_py = stage_script[start:end]

        macos_dir = self.tmp / "app" / "Contents" / "MacOS"
        fw_dir = self.tmp / "app" / "Contents" / "Frameworks"
        ffmpeg_lib = self.tmp / "ffmpeg" / "lib"
        stub_bin = self.tmp / "macos-stubs"
        for d in (macos_dir, fw_dir, ffmpeg_lib, stub_bin):
            d.mkdir(parents=True)

        exe = macos_dir / "zonda-ui"
        exe.write_bytes(b"FAKE_MACHO_EXE")
        exe.chmod(0o755)
        avcodec = ffmpeg_lib / "libavcodec.63.dylib"
        avutil = ffmpeg_lib / "libavutil.60.dylib"
        avcodec.write_bytes(b"FAKE_AVCODEC")
        avutil.write_bytes(b"FAKE_AVUTIL")

        int_log = self.tmp / "install_name_tool.log"
        write_exec(
            stub_bin / "install_name_tool",
            f"#!/bin/sh\nprintf '%s\\n' \"$*\" >> {int_log}\nexit 0\n",
        )
        write_exec(
            stub_bin / "otool",
            f"""#!/bin/sh
mode="$1"
target="$2"
if [ "$mode" = "-l" ]; then
  case "$target" in
    */zonda-ui)
      printf 'Load command 1\\n  cmd LC_RPATH\\n  cmdsize 32\\n  path /opt/homebrew/lib (offset 12)\\n'
      ;;
  esac
  exit 0
fi
if [ "$mode" = "-L" ]; then
  printf '%s:\\n' "$target"
  case "$target" in
    */zonda-ui)
      printf '\\t/usr/lib/libSystem.B.dylib (compatibility version 1.0.0)\\n'
      printf '\\t@executable_path/../Frameworks/prebundled.dylib (compatibility version 1.0.0)\\n'
      printf '\\t{avcodec} (compatibility version 63.0.0)\\n'
      ;;
    *libavcodec.63.dylib)
      printf '\\t{avcodec} (compatibility version 63.0.0)\\n'
      printf '\\t@loader_path/libavutil.60.dylib (compatibility version 60.0.0)\\n'
      printf '\\t/usr/lib/libSystem.B.dylib (compatibility version 1.0.0)\\n'
      ;;
    *libavutil.60.dylib)
      printf '\\t{avutil} (compatibility version 60.0.0)\\n'
      printf '\\t/usr/lib/libSystem.B.dylib (compatibility version 1.0.0)\\n'
      ;;
  esac
  exit 0
fi
exit 1
""",
        )

        env = os.environ.copy()
        env["PATH"] = f"{stub_bin}:{env.get('PATH', '/usr/bin:/bin')}"
        res = subprocess.run(
            [sys.executable, "-c", bfs_py, str(macos_dir), str(fw_dir), str(ffmpeg_lib)],
            env=env,
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(res.returncode, 0, f"BFS script failed:\nstdout={res.stdout}\nstderr={res.stderr}")
        self.assertTrue((fw_dir / "libavcodec.63.dylib").is_file())
        self.assertTrue((fw_dir / "libavutil.60.dylib").is_file(), "@loader_path/ dylib must be resolved and bundled")
        self.assertFalse((fw_dir / "prebundled.dylib").exists(), "@executable_path/../Frameworks/ ref must be skipped")
        log_lines = int_log.read_text(encoding="utf-8")
        self.assertIn("-id @rpath/libavcodec.63.dylib", log_lines)
        self.assertIn("-id @rpath/libavutil.60.dylib", log_lines)
        self.assertIn("-add_rpath @executable_path/../Frameworks", log_lines)


def _load_py_module(name: str, path: pathlib.Path):
    spec = importlib.util.spec_from_file_location(name, str(path))
    assert spec is not None and spec.loader is not None
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


def fake_vc_redist(
    version: tuple[int, int, int] = (14, 44, 35211),
    product: str = "Microsoft Visual C++ 2015-2022 Redistributable (x64)",
    machine: int = 0x014C,
) -> bytes:
    """Minimal PE with a version resource. Microsoft's real x64 package is an i386 PE as well."""
    fixed = struct.pack(
        "<IIII", 0xFEEF04BD, 0x10000, version[0] << 16 | version[1], version[2] << 16
    ).ljust(52, b"\0")

    def string_entry(key: str, value: str) -> bytes:
        name = (key + "\0").encode("utf-16-le")
        name += b"\0" * (-(6 + len(name)) % 4)
        text = (value + "\0").encode("utf-16-le") if value else b""
        entry = struct.pack("<HHH", 6 + len(name) + len(text), len(text) // 2, 1) + name + text
        return entry + b"\0" * (-len(entry) % 4)

    info = fixed + string_entry("ProductName", product) + string_entry("Comments", "Visual C++ (x64)")
    rva = 0x1000
    directory = b""
    for key, child in ((16, 0x80000018), (1, 0x80000030), (1033, 0x48)):
        directory += struct.pack("<IIHHHHII", 0, 0, 0, 0, 0, 1, key, child)
    resources = directory + struct.pack("<IIII", rva + 0x58, len(info), 0, 0) + info
    optional = struct.pack("<H", 0x10B).ljust(96, b"\0") + struct.pack("<IIIIII", 0, 0, 0, 0, rva, len(resources))
    section = b".rsrc\0\0\0" + struct.pack("<IIII", len(resources), rva, len(resources), 0x200) + b"\0" * 16
    coff = struct.pack("<HHIIIHH", machine, 1, 0, 0, 0, len(optional), 0)
    head = b"MZ".ljust(0x3C, b"\0") + struct.pack("<I", 0x40) + b"PE\0\0" + coff + optional + section
    return head.ljust(0x200, b"\0") + resources


def der_name(*attributes: tuple[str, str]) -> bytes:
    """Encode an X.501 Name from (short attribute name, value) pairs."""
    oids = {"C": "550406", "CN": "550403", "O": "55040a"}

    def item(tag: int, content: bytes) -> bytes:
        assert len(content) < 256
        length = bytes([len(content)]) if len(content) < 128 else bytes([0x81, len(content)])
        return bytes([tag]) + length + content

    return item(
        0x30,
        b"".join(
            item(0x31, item(0x30, item(6, bytes.fromhex(oids[k])) + item(0x0C, v.encode())))
            for k, v in attributes
        ),
    )


class VcRedistTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.tmp = pathlib.Path(tmp.name).resolve()
        self.vcr = _load_py_module("zonda_vc_redist_test", WIN_VC_REDIST)
        self.program_files = self.tmp / "pf"
        # Only this test's directories are searched, whatever the host has installed.
        env = {"ProgramFiles": str(self.program_files), "ProgramFiles(x86)": str(self.tmp / "pf86")}
        patcher = mock.patch.dict(os.environ, env)
        patcher.start()
        self.addCleanup(patcher.stop)
        for key in ("ZONDA_VC_REDIST_X64", "VCToolsRedistDir"):
            os.environ.pop(key, None)

    def put(self, relative: str, content: bytes) -> pathlib.Path:
        path = self.tmp / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(content)
        return path

    def put_vs(self, year: str, folder: str, version: tuple[int, int, int]) -> pathlib.Path:
        base = f"pf/Microsoft Visual Studio/{year}/Enterprise/VC/Redist/MSVC/{folder}"
        return self.put(f"{base}/vc_redist.x64.exe", fake_vc_redist(version))

    def assert_rejected(self, path: pathlib.Path, message: str) -> None:
        with self.assertRaisesRegex(self.vcr.VcRedistError, message):
            self.vcr.inspect(path)

    def test_inspect_reads_the_pe_version_and_rejects_impostors(self):
        good = self.put("good.exe", fake_vc_redist((14, 44, 35211)))
        self.assertEqual(self.vcr.inspect(good).version, (14, 44, 35211, 0))
        amd64 = self.put("amd64.exe", fake_vc_redist(machine=0x8664))
        self.assertEqual(self.vcr.inspect(amd64).version, (14, 44, 35211, 0))

        self.assert_rejected(self.tmp / "absent.exe", "not found")
        self.assert_rejected(self.put("two-bytes.exe", b"MZ"), "not a valid Windows PE")
        self.assert_rejected(self.put("text.exe", b"NOT-A-PE"), "missing MZ")
        self.assert_rejected(self.put("no-pe.exe", b"MZ" + b"\0" * 200), "missing PE signature")
        self.assert_rejected(self.put("cut.exe", fake_vc_redist()[:0x210]), "not a valid Windows PE")
        self.assert_rejected(self.put("arm.exe", fake_vc_redist(machine=0xAA64)), "machine type")
        x86 = fake_vc_redist(product="Microsoft Visual C++ 2015-2022 Redistributable (x86)")
        self.assert_rejected(self.put("x86.exe", x86), "not the x64")
        self.assert_rejected(self.put("other.exe", fake_vc_redist(product="Tool (x64)")), "not the x64")
        # An empty ProductName does not borrow the text of the entry after it.
        self.assert_rejected(self.put("unnamed.exe", fake_vc_redist(product="")), r"not the x64 .*\(''\)")
        self.assert_rejected(self.put("old.exe", fake_vc_redist((14, 29, 30133))), "older than")

    def test_inspect_rejects_a_symlinked_file_or_parent(self):
        real = self.put("real/vc_redist.x64.exe", fake_vc_redist())
        leaf = self.tmp / "leaf.exe"
        leaf.symlink_to(real)
        self.assert_rejected(leaf, "symlinked")
        (self.tmp / "linked").symlink_to(self.tmp / "real", target_is_directory=True)
        self.assert_rejected(self.tmp / "linked" / "vc_redist.x64.exe", "symlinked")

    def test_find_prefers_the_active_toolchain_then_the_highest_file_version(self):
        with self.assertRaisesRegex(self.vcr.VcRedistError, "not found under Visual Studio"):
            self.vcr.find()

        vs2019 = self.put_vs("2019", "14.29.30133", (14, 29, 30133))
        with self.assertRaisesRegex(self.vcr.VcRedistError, "not found under Visual Studio"):
            self.vcr.find()

        # A v143 folder beats a numeric one when its file is newer, and 14.29 never competes.
        older = self.put_vs("2022", "14.38.33135", (14, 38, 33135))
        newest = self.put_vs("2022", "v143", (14, 44, 35211))
        self.assertEqual(self.vcr.find().path, newest)

        os.environ["VCToolsRedistDir"] = str(older.parent)
        self.assertEqual(self.vcr.find().path, older)
        # An active toolchain too old for the binaries falls back to a newer runtime.
        os.environ["VCToolsRedistDir"] = str(vs2019.parent)
        self.assertEqual(self.vcr.find().path, newest)

    def test_find_uses_or_rejects_an_explicit_choice_without_falling_back(self):
        self.put_vs("2022", "14.44.35112", (14, 44, 35211))
        chosen = self.put("chosen.exe", fake_vc_redist((14, 40, 33810)))
        os.environ["ZONDA_VC_REDIST_X64"] = str(chosen)
        self.assertEqual(self.vcr.find().path, chosen)
        explicit = self.put("explicit.exe", fake_vc_redist((14, 42, 34433)))
        self.assertEqual(self.vcr.find(explicit).path, explicit)
        os.environ["ZONDA_VC_REDIST_X64"] = str(self.put("broken.exe", b"MZ"))
        with self.assertRaises(self.vcr.VcRedistError):
            self.vcr.find()

    def test_signer_check_reads_certificate_attributes_not_display_text(self):
        microsoft = der_name(("C", "US"), ("O", "Microsoft Corporation"), ("CN", "Microsoft Corporation"))
        issuer = der_name(("O", "Microsoft Corporation"), ("CN", "Microsoft Code Signing PCA 2011"))
        self.vcr.check_microsoft_signer("Valid", microsoft, issuer)

        spoofed = der_name(("CN", "Attacker"), ("O", "Evil, CN=Microsoft Corporation, Inc"))
        two_names = der_name(
            ("O", "Microsoft Corporation"), ("CN", "Attacker"), ("CN", "Microsoft Corporation")
        )
        wrong_org = der_name(("O", "Evil"), ("CN", "Microsoft Corporation"))
        for label, args in {
            "bad status": ("HashMismatch", microsoft, issuer),
            "unsigned": ("NotSigned", b"", b""),
            "quoted value": ("Valid", spoofed, issuer),
            "second common name": ("Valid", two_names, issuer),
            "organization": ("Valid", wrong_org, issuer),
            "foreign issuer": ("Valid", microsoft, der_name(("O", "Other CA"))),
            "no certificate": ("Valid", b"", b""),
            "truncated": ("Valid", microsoft[:-3], issuer),
            "indefinite length": ("Valid", b"\x30\x80" + microsoft[2:] + b"\0\0", issuer),
        }.items():
            with self.subTest(label), self.assertRaises(self.vcr.VcRedistError):
                self.vcr.check_microsoft_signer(*args)

    def test_der_items_rejects_indefinite_lengths(self):
        with self.assertRaisesRegex(ValueError, "indefinite length"):
            self.vcr._der_items(b"\x30\x80\0\0")

    def test_locate_never_writes_through_links_or_leaves_an_unverified_file(self):
        os.environ["ZONDA_VC_REDIST_X64"] = str(self.put("source.exe", fake_vc_redist()))
        victim = self.put("victim/vc_redist.x64.exe", b"precious")
        leaf = self.tmp / "leaf.exe"
        leaf.symlink_to(victim)
        (self.tmp / "linked").symlink_to(victim.parent, target_is_directory=True)
        for out in (leaf, self.tmp / "linked" / "vc_redist.x64.exe", self.tmp / "linked" / "new" / "x.exe"):
            with self.subTest(out=out):
                self.assertEqual(self.vcr.main(["locate", "--out", str(out)]), 1)
                self.assertEqual(victim.read_bytes(), b"precious")
                self.assertEqual(list(victim.parent.iterdir()), [victim])

        refuse = mock.patch.object(
            self.vcr, "verify_signature", side_effect=self.vcr.VcRedistError("bad signature")
        )
        fresh = self.tmp / "fresh" / "vc_redist.x64.exe"
        with refuse:
            for out in (fresh, victim):
                self.assertEqual(self.vcr.main(["locate", "--out", str(out)]), 1)
        self.assertEqual(list(fresh.parent.iterdir()), [])
        self.assertEqual(victim.read_bytes(), b"precious")
        self.assertEqual(list(victim.parent.iterdir()), [victim])

        self.assertEqual(self.vcr.main(["locate", "--out", str(victim)]), 0)
        self.assertEqual(victim.read_bytes(), fake_vc_redist())
        self.assertEqual(list(victim.parent.iterdir()), [victim])

    def test_cli_hands_over_a_copy_and_verifies_its_digest(self):
        source = self.put("source.exe", fake_vc_redist())
        copy = self.tmp / "handoff" / "vc_redist.x64.exe"

        def run(*args: object) -> subprocess.CompletedProcess[str]:
            return subprocess.run(
                [sys.executable, "-B", str(WIN_VC_REDIST), *map(str, args)],
                env={**os.environ, "ZONDA_VC_REDIST_X64": str(source)},
                capture_output=True,
                text=True,
                check=False,
            )

        located = run("locate", "--out", copy)
        self.assertEqual(located.returncode, 0, located.stderr)
        self.assertEqual(copy.read_bytes(), source.read_bytes())
        self.assertEqual(run("verify", copy, "--sha256", sha256(source).upper()).returncode, 0)
        for wrong in ("0" * 64, ""):
            mismatch = run("verify", copy, "--sha256", wrong)
            self.assertEqual(mismatch.returncode, 1)
            self.assertIn("digest mismatch", mismatch.stderr)


class StarterLibraryTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.tmp = pathlib.Path(tmp.name)
        self.lib = _load_py_module("zonda_starter_library_test", STARTER_LIBRARY)

    def test_the_repository_set_is_free_listed_and_small(self):
        items = self.lib.check(self.lib.SOURCE, self.lib.NOTICES)
        kinds = [item["kind"] for item in items]
        self.assertEqual((kinds.count("sound"), kinds.count("sticker"), len(kinds)), (20, 20, 40))
        self.assertLess(sum(p.stat().st_size for p in self.lib.SOURCE.iterdir()), 10_000_000)
        audit = _load_py_module("zonda_audit_starter_test", AUDIT)
        manifest = audit.inspect_starter_library(REPO)
        self.assertEqual([m["id"] for m in manifest], [item["id"] for item in items])

        out_dir = self.tmp / "audit-out"
        res = subprocess.run(
            [
                sys.executable,
                "-B",
                str(AUDIT),
                "--repo-root",
                str(REPO),
                "--ffmpeg-bin",
                "",
                "--out-dir",
                str(out_dir),
            ],
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        md = (out_dir / "LICENSES-MANIFEST.md").read_text(encoding="utf-8")
        self.assertIn("## 6. Starter Library (`share/zonda-ui/library/`)", md)
        self.assertIn("LICENSE-CC0-1.0.txt", md)

        # Missing packaging/library/index.json fails closed rather than silently returning [].
        empty_repo = self.tmp / "repo-no-starter"
        empty_repo.mkdir()
        with self.assertRaises(audit.AuditError):
            audit.inspect_starter_library(empty_repo)
        res_missing = subprocess.run(
            [
                sys.executable,
                "-B",
                str(AUDIT),
                "--repo-root",
                str(empty_repo),
                "--ffmpeg-bin",
                "",
            ],
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(res_missing.returncode, 1, res_missing.stdout + res_missing.stderr)
        self.assertIn("starter library", res_missing.stderr.lower())

    def test_check_refuses_what_must_not_ship(self):
        def edit(index: int, **fields):
            def change(folder: pathlib.Path):
                data = json.loads((folder / "index.json").read_text(encoding="utf-8"))
                data["items"][index].update(fields)
                (folder / "index.json").write_text(json.dumps(data), encoding="utf-8")

            return change

        def edit_root(**fields):
            def change(folder: pathlib.Path):
                data = json.loads((folder / "index.json").read_text(encoding="utf-8"))
                data.update(fields)
                (folder / "index.json").write_text(json.dumps(data), encoding="utf-8")

            return change

        def duplicate_id(folder: pathlib.Path):
            data = json.loads((folder / "index.json").read_text(encoding="utf-8"))
            data["items"][1]["id"] = data["items"][0]["id"]
            (folder / "index.json").write_text(json.dumps(data), encoding="utf-8")

        def delete_field(index: int, key: str):
            def change(folder: pathlib.Path):
                data = json.loads((folder / "index.json").read_text(encoding="utf-8"))
                data["items"][index].pop(key, None)
                (folder / "index.json").write_text(json.dumps(data), encoding="utf-8")

            return change

        first = json.loads((self.lib.SOURCE / "index.json").read_text(encoding="utf-8"))["items"][0]
        digest = first["file"]["sha256"]

        def link_file(name: str):
            def change(folder: pathlib.Path):
                (folder / name).unlink()
                (folder / name).symlink_to(self.lib.SOURCE / name)

            return change

        cases = {
            "wrong schema version": (edit_root(schema_version=2), "schema_version"),
            "bool schema version": (edit_root(schema_version=True), "schema_version"),
            "non-object item": (edit_root(items=["not-an-object"]), "not an object"),
            "duplicate id": (duplicate_id, "duplicate item `id`"),
            "invalid kind": (edit(0, kind="hologram"), "not accepted"),
            "missing file object": (delete_field(0, "file"), "`file` is missing"),
            "non-dict file object": (edit(0, file="bad"), "`file` must be an object"),
            "non-string sha256": (edit(0, file={"sha256": 123, "size_bytes": 1}), "`file.sha256` must be a string"),
            "bool size_bytes": (edit(0, file={"sha256": digest, "size_bytes": True}), "`file.size_bytes` must be a positive integer"),
            "another licence": (edit(0, licence="CC-BY-4.0"), "is not accepted"),
            "no author": (edit(0, author=" "), "`author` is missing"),
            "no date": (edit(0, date_checked="soon"), "is not a date"),
            "other notice": (edit(0, author="Somebody else"), "doesn't list it"),
            "path as a name": (edit(0, file={"sha256": "../index.json", "size_bytes": 1}), "is missing"),
            "missing file": (lambda d: (d / digest).unlink(), "is missing"),
            "link media": (link_file(digest), "is missing"),
            "link index": (link_file("index.json"), "not an ordinary file"),
            "link cc0": (link_file("LICENSE-CC0-1.0.txt"), "is missing or not"),
            "damaged file": (lambda d: (d / digest).write_bytes(bytes(first["file"]["size_bytes"])), "is damaged"),
            "stray file": (lambda d: (d / "notes.txt").write_text("x", encoding="utf-8"), "notes.txt"),
            "no licence text": (lambda d: (d / "LICENSE-CC0-1.0.txt").unlink(), "is missing or not"),
            "no list": (lambda d: (d / "index.json").unlink(), "can't be read"),
            "empty list": (lambda d: (d / "index.json").write_text('{"schema_version": 1, "items": []}', encoding="utf-8"), "has no items"),
        }
        for name, (change, message) in cases.items():
            with self.subTest(name):
                folder = self.tmp / name.replace(" ", "-")
                shutil.copytree(self.lib.SOURCE, folder)
                change(folder)
                with self.assertRaisesRegex(self.lib.StarterLibraryError, re.escape(message)):
                    self.lib.check(folder, self.lib.NOTICES)

        # stage() refuses symlinks in SOURCE and existing destination.
        staged = self.tmp / "staged"
        self.lib.stage(staged)
        with self.assertRaisesRegex(self.lib.StarterLibraryError, "already exists"):
            self.lib.stage(staged)
        sym_src = self.tmp / "sym-src"
        shutil.copytree(self.lib.SOURCE, sym_src)
        (sym_src / "LICENSE-CC0-1.0.txt").unlink()
        (sym_src / "LICENSE-CC0-1.0.txt").symlink_to(self.lib.SOURCE / "LICENSE-CC0-1.0.txt")
        with mock.patch.object(self.lib, "SOURCE", sym_src), self.assertRaises(self.lib.StarterLibraryError):
            self.lib.stage(self.tmp / "staged-from-sym")

    def test_windows_live_daemon_smoke_verifies_library_index_api(self):
        import http.server
        import threading

        stage_mod = _load_py_module("zonda_win_stage_smoke_test", WIN_STAGE_BUNDLE)
        stage_dir = self.tmp / "win-stage"
        shutil.copytree(self.lib.SOURCE, stage_dir / "share" / "zonda-ui" / "library")
        items = self.lib.read_items(stage_dir / "share" / "zonda-ui" / "library")
        all_thumbs = {
            i["thumbnail"]["sha256"]: f"C:\\Zonda\\share\\zonda-ui\\library\\{i['thumbnail']['sha256']}"
            for i in items
            if "thumbnail" in i
        }
        token = "smoke-secret-token"
        reply_payload: dict[str, object] = {"configured": True, "items": items, "cached_thumbs": all_thumbs}

        class Handler(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                if self.path != "/v1/library/index" or self.headers.get("Authorization") != f"Bearer {token}":
                    self.send_response(401)
                    self.end_headers()
                    return
                body = json.dumps(reply_payload).encode("utf-8")
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def log_message(self, _fmt, *_args):
                pass

        srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        port = srv.server_address[1]
        t = threading.Thread(target=srv.serve_forever, daemon=True)
        t.start()
        self.addCleanup(srv.shutdown)
        self.addCleanup(srv.server_close)

        # Valid starter response passes.
        stage_mod._smoke_check_starter_library_api(stage_dir, port, token)

        # Missing starter items or configured=false fails closed.
        for bad in (
            {"configured": False, "items": [], "cached_thumbs": {}},
            {"configured": True, "items": items[:-1], "cached_thumbs": all_thumbs},
            {"configured": True, "items": items, "cached_thumbs": {}},
        ):
            reply_payload = bad
            with self.assertRaises(SystemExit):
                stage_mod._smoke_check_starter_library_api(stage_dir, port, token)

    def test_the_limit_is_strict(self):
        total = sum(p.stat().st_size for p in self.lib.SOURCE.iterdir())
        with mock.patch.object(self.lib, "MAX_BYTES", total + 1):
            self.lib.check(self.lib.SOURCE)
        with mock.patch.object(self.lib, "MAX_BYTES", total), self.assertRaisesRegex(
            self.lib.StarterLibraryError, "fewer than"
        ):
            self.lib.check(self.lib.SOURCE)

    def test_every_platform_stages_and_checks_it(self):
        def text(path: str) -> str:
            return (REPO / path).read_text(encoding="utf-8")

        self.assertIn('starter_library.py" stage "${STAGE_DIR}/share/zonda-ui/library"', text("packaging/linux/stage-bundle.sh"))
        self.assertIn('starter_library.py" stage "${APP_DIR}/Contents/Resources/library"', text("packaging/macos/stage-bundle.sh"))
        # Signing seals Contents/Resources, so the set has to be there before.
        mac = text("packaging/macos/stage-bundle.sh")
        self.assertLess(mac.index("starter_library.py"), mac.rindex("codesign --"))
        self.assertEqual(text(".github/workflows/release-bundle.yml").count("starter_library.py check"), 3)
        # The daemon looks in the same places.
        self.assertIn('["share/zonda-ui/library", "Resources/library"]', text("apps/zondad/library/starter.blood"))


@unittest.skipUnless(shutil.which("pwsh"), "PowerShell is not installed")
class SmokeInstallerTests(unittest.TestCase):
    """Run smoke-installer.ps1 against shell scripts that stand in for the Windows programs."""

    DIGEST = "ab" * 32
    REMOVE_ALL = 'rm -rf "$dir"/*'

    def smoke(
        self,
        *,
        version_script: str = "echo 'zonda 1.2.3'",
        uninstall: str | None = REMOVE_ALL,
        digest: str = DIGEST,
        omit: str = "none",
        extra_library_file: str = "",
        setup_exit: int = 0,
        write_log: bool = True,
    ) -> tuple[int, str, bool]:
        with tempfile.TemporaryDirectory() as td:
            # The space proves /DIR= and /LOG= are quoted.
            work = pathlib.Path(td).resolve() / "work dir"
            work.mkdir()
            # Left by an earlier run: it must not satisfy this run's digest check.
            (work / "zonda-smoke-install.log").write_text(
                f"Bundled vc_redist.x64.exe SHA-256: {self.DIGEST}\n", encoding="utf-8"
            )
            uninstaller = ""
            if uninstall is not None:
                uninstaller = f"""cat > "$dir/unins000.exe" <<'UNINSTALL'
#!/bin/bash
dir="$(dirname "$0")"
{uninstall}
UNINSTALL
chmod +x "$dir/unins000.exe"
"""
            media_sha = "11" * 32
            extra_cmd = f'touch "share/zonda-ui/library/{extra_library_file}"' if extra_library_file else ""
            write_exec(
                work / "setup.exe",
                f"""#!/bin/bash
for arg in "$@"; do
  case "$arg" in /DIR=*) dir="${{arg#/DIR=}}" ;; /LOG=*) log="${{arg#/LOG=}}" ;; esac
done
[ {int(write_log)} = 0 ] || echo "Bundled vc_redist.x64.exe SHA-256: {digest}" > "$log"
[ {setup_exit} = 0 ] || exit {setup_exit}
mkdir -p "$dir/bin" "$dir/share/doc/zonda-ui" "$dir/share/zonda-ui/library"
cd "$dir"
printf '%s\\n' '{{"schema_version":1,"items":[{{"id":"demo","file":{{"sha256":"{media_sha}","size_bytes":1}}}}]}}' > share/zonda-ui/library/index.json
touch share/zonda-ui/library/{media_sha} share/zonda-ui/library/LICENSE-CC0-1.0.txt share/doc/zonda-ui/LICENSE-CC0-1.0.txt bin/zonda-ui.exe bin/zondad.exe bin/curl-ca-bundle.crt share/doc/zonda-ui/LICENSE share/doc/zonda-ui/LICENSE-FFMPEG.txt
{extra_cmd}
for dll in avcodec-63 avformat-63 avutil-61 swscale-10 swresample-7 libcurl-x64; do touch "bin/$dll.dll"; done
printf '%s\\n' '#!/bin/bash' "{version_script}" > bin/zonda.exe
chmod +x bin/zonda.exe
rm -f "{omit}"
{uninstaller}""",
            )
            res = subprocess.run(
                [
                    "pwsh",
                    "-NoProfile",
                    "-File",
                    str(WIN_SMOKE_INSTALLER),
                    "-Installer",
                    str(work / "setup.exe"),
                    "-Version",
                    "1.2.3",
                    "-VcRedistSha256",
                    self.DIGEST.upper(),
                    "-WorkDir",
                    str(work),
                    "-UninstallTimeoutSeconds",
                    "3",
                ],
                capture_output=True,
                text=True,
                timeout=90,
                check=False,
            )
            leftovers = (work / "zonda-smoke-installed").exists()
            return res.returncode, res.stdout + res.stderr, leftovers

    def test_smoke_reports_every_kind_of_failure_and_always_cleans_up(self):
        cases = {
            "good": ({}, None),
            "slow uninstaller": (
                {"uninstall": f"(sleep 1; {self.REMOVE_ALL}) >/dev/null 2>&1 &"},
                None,
            ),
            "setup fails": ({"setup_exit": 5}, "installer exited with code 5"),
            "no uninstaller": ({"uninstall": None}, "missing uninstaller unins000.exe"),
            "uninstaller fails": ({"uninstall": "exit 7"}, "uninstaller exited with code 7"),
            "uninstaller does nothing": ({"uninstall": "exit 0"}, "uninstaller left"),
            "silent crash": ({"version_script": "exit 9"}, "exit=9"),
            "wrong version": ({"version_script": "echo zonda 9"}, "--version mismatch"),
            "missing FFmpeg licence": (
                {"omit": "share/doc/zonda-ui/LICENSE-FFMPEG.txt"},
                "LICENSE-FFMPEG.txt",
            ),
            "missing doc CC0 licence": (
                {"omit": "share/doc/zonda-ui/LICENSE-CC0-1.0.txt"},
                "LICENSE-CC0-1.0.txt",
            ),
            "missing library CC0 licence": (
                {"omit": "share/zonda-ui/library/LICENSE-CC0-1.0.txt"},
                "LICENSE-CC0-1.0.txt",
            ),
            "missing starter library": ({"omit": "share/zonda-ui/library/index.json"}, "index.json"),
            "missing starter media file": ({"omit": f"share/zonda-ui/library/{'11' * 32}"}, "missing 1 of 1 media"),
            "extra starter library file": ({"extra_library_file": "stray.txt"}, "has 4 file(s), expected 3"),
            "missing DLL": ({"omit": "bin/libcurl-x64.dll"}, "libcurl*.dll"),
            "missing CA bundle": ({"omit": "bin/curl-ca-bundle.crt"}, "curl-ca-bundle.crt"),
            "no log, stale one present": ({"write_log": False}, "wrote no log"),
            "other redistributable": ({"digest": "cd" * 32}, "does not embed the expected"),
        }
        with ThreadPoolExecutor(4) as pool:
            results = {name: pool.submit(self.smoke, **kw) for name, (kw, _) in cases.items()}
        for name, (_, message) in cases.items():
            with self.subTest(name):
                code, output, leftovers = results[name].result()
                self.assertFalse(leftovers, output)
                if message is None:
                    self.assertEqual(code, 0, output)
                else:
                    self.assertEqual(code, 1, output)
                    self.assertIn(message, output)


class WindowsDelayLoadAndStagingTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.tmp = pathlib.Path(tmp.name)
        self.vdl = _load_py_module("zonda_verify_delayload_test", WIN_VERIFY_DELAYLOAD)

    def _sample_readobj(self, eager: list[str], delay: list[str]) -> str:
        blocks: list[str] = ["File: binary.exe", "Format: COFF-x86-64"]
        for dll in eager:
            blocks.extend(
                [
                    "Import {",
                    f"  Name: {dll}",
                    "  ImportLookupTableRVA: 0x1000",
                    "  Symbol: SomeFunc (1)",
                    "}",
                ]
            )
        for dll in delay:
            blocks.extend(
                [
                    "DelayImport {",
                    f"  Name: {dll}",
                    "  Attributes: 0x1",
                    "  Symbol: SomeDelayedFunc (2)",
                    "}",
                ]
            )
        return "\n".join(blocks) + "\n"

    def test_parse_and_verify_coff_imports_valid_and_violations(self):
        ff_dlls = [
            "avcodec-63.dll",
            "avformat-63.dll",
            "avutil-61.dll",
            "swscale-10.dll",
            "swresample-7.dll",
        ]
        # Valid zonda_cli.exe (FFmpeg delayed, system DLLs eager).
        cli_out = self._sample_readobj(["KERNEL32.dll", "WS2_32.dll"], ff_dlls)
        cli_imports = self.vdl.parse_coff_imports(cli_out)
        self.assertEqual(cli_imports.eager, ("KERNEL32.dll", "WS2_32.dll"))
        self.assertEqual(cli_imports.delay, tuple(ff_dlls))
        self.assertEqual(
            self.vdl.verify_imports(
                cli_imports,
                require_delay_prefixes=self.vdl.required_delay_prefixes_for_binary("zonda_cli.exe"),
            ),
            [],
        )

        # Valid zondad.exe (FFmpeg + libcurl delayed).
        daemon_imports = self.vdl.parse_coff_imports(
            self._sample_readobj(["KERNEL32.dll"], [*ff_dlls, "libcurl-x64.dll"])
        )
        self.assertEqual(
            self.vdl.verify_imports(
                daemon_imports,
                require_delay_prefixes=self.vdl.required_delay_prefixes_for_binary("zondad.exe"),
            ),
            [],
        )

        # Eager FFmpeg import is rejected (case-insensitive).
        bad_eager = self.vdl.parse_coff_imports(
            self._sample_readobj(["KERNEL32.dll", "AVCODEC-63.DLL"], ff_dlls[1:])
        )
        errs = self.vdl.verify_imports(
            bad_eager,
            require_delay_prefixes=self.vdl.required_delay_prefixes_for_binary("zonda_cli.exe"),
        )
        self.assertTrue(any("AVCODEC-63.DLL" in e for e in errs), errs)
        self.assertTrue(any("avcodec-" in e for e in errs), errs)

        # Eager libcurl import is rejected even on zonda_cli.exe.
        bad_curl = self.vdl.parse_coff_imports(
            self._sample_readobj(["KERNEL32.dll", "libcurl-x64.dll"], ff_dlls)
        )
        errs_curl = self.vdl.verify_imports(
            bad_curl,
            require_delay_prefixes=self.vdl.required_delay_prefixes_for_binary("zonda_cli.exe"),
        )
        self.assertTrue(any("libcurl-x64.dll" in e for e in errs_curl), errs_curl)

        # Missing libcurl in DelayImport on zondad.exe is rejected.
        missing_curl = self.vdl.verify_imports(
            cli_imports,
            require_delay_prefixes=self.vdl.required_delay_prefixes_for_binary("zondad.exe"),
        )
        self.assertTrue(any("libcurl" in e for e in missing_curl), missing_curl)

        # Empty / unparseable llvm-readobj output fails closed.
        empty_errs = self.vdl.verify_imports(self.vdl.parse_coff_imports("File: broken.exe\n"))
        self.assertTrue(empty_errs)

    def test_verify_delayload_runtime_deps_allowlist_and_vcredist_policy(self):
        ff_dlls = [
            "avcodec-63.dll",
            "avformat-63.dll",
            "avutil-61.dll",
            "swscale-10.dll",
            "swresample-7.dll",
        ]
        bundled = tuple([*ff_dlls, "libcurl-x64.dll"])

        # Eager VCRUNTIME140.dll fails under clean-OS runtime-deps check unless --allow-vcredist is set.
        vc_imports = self.vdl.parse_coff_imports(
            self._sample_readobj(
                ["KERNEL32.dll", "api-ms-win-crt-runtime-l1-1-0.dll", "VCRUNTIME140.dll"],
                ff_dlls,
            )
        )
        errs_strict = self.vdl.verify_imports(
            vc_imports,
            require_delay_prefixes=self.vdl.required_delay_prefixes_for_binary("zonda_cli.exe"),
            check_runtime_deps=True,
            bundled_dlls=bundled,
            allow_vcredist=False,
        )
        self.assertTrue(any("VCRUNTIME140.dll" in e for e in errs_strict), errs_strict)

        # With allow_vcredist=True (installer bundles vc_redist.x64.exe), VCRUNTIME140.dll passes.
        self.assertEqual(
            self.vdl.verify_imports(
                vc_imports,
                require_delay_prefixes=self.vdl.required_delay_prefixes_for_binary("zonda_cli.exe"),
                check_runtime_deps=True,
                bundled_dlls=bundled,
                allow_vcredist=True,
            ),
            [],
        )

        # Unknown non-OS eager DLL (e.g. libwinpthread-1.dll) fails even with allow_vcredist=True.
        unknown_eager = self.vdl.parse_coff_imports(
            self._sample_readobj(["KERNEL32.dll", "VCRUNTIME140.dll", "libwinpthread-1.dll"], ff_dlls)
        )
        errs_unknown = self.vdl.verify_imports(
            unknown_eager,
            require_delay_prefixes=self.vdl.required_delay_prefixes_for_binary("zonda_cli.exe"),
            check_runtime_deps=True,
            bundled_dlls=bundled,
            allow_vcredist=True,
        )
        self.assertTrue(any("libwinpthread-1.dll" in e for e in errs_unknown), errs_unknown)

        # DelayImport DLL missing from bundled_dlls fails fail-closed.
        missing_delay_file = self.vdl.parse_coff_imports(
            self._sample_readobj(["KERNEL32.dll", "VCRUNTIME140.dll"], [*ff_dlls, "unbundled-foo.dll"])
        )
        errs_delay = self.vdl.verify_imports(
            missing_delay_file,
            require_delay_prefixes=self.vdl.required_delay_prefixes_for_binary("zonda_cli.exe"),
            check_runtime_deps=True,
            bundled_dlls=bundled,
            allow_vcredist=True,
        )
        self.assertTrue(any("unbundled-foo.dll" in e for e in errs_delay), errs_delay)

    def test_verify_delayload_rejects_disallowed_vcredist_delay_imports(self):
        imports = self.vdl.parse_coff_imports(
            self._sample_readobj(["KERNEL32.dll"], ["VCRUNTIME140.dll"])
        )
        for bundled in (None, ()):
            errs = self.vdl.verify_imports(imports, check_runtime_deps=True, bundled_dlls=bundled)
            self.assertEqual(len(errs), 1, errs)
            self.assertIn("VCRUNTIME140.dll", errs[0])
            self.assertEqual(
                self.vdl.verify_imports(
                    imports, check_runtime_deps=True, bundled_dlls=bundled, allow_vcredist=True
                ),
                [],
            )

    def test_verify_delayload_api_sets_match_exact_contracts(self):
        for name in (
            "api-ms-win-crt-runtime-l1-1-0.dll",
            "API-MS-WIN-CRT-PRIVATE-L1-1-0.dll",
            "api-ms-win-core-synch-l1-2-0.dll",
            "api-ms-win-core-winrt-error-l1-1-0.dll",
        ):
            self.assertEqual(self.vdl.classify_import_dll(name), "os", name)
        for name in (
            "api-ms-win-absent-review.dll",
            "api-ms-win-crt-absent-l1-1-0.dll",
            "api-ms-win-crt-runtime-l9-9-9.dll",
            "api-ms-win-crt-runtime-l1-1-0.dll.evil.dll",
            "api-ms-win-core-synch-l1-2-0",
            "ext-ms-win-ntuser-window-l1-1-0.dll",
        ):
            self.assertEqual(self.vdl.classify_import_dll(name), "unknown", name)

    def test_verify_delayload_empty_bundle_dir_still_checks_delay_imports(self):
        exe = self.tmp / "zonda_cli.exe"
        exe.write_bytes(b"MZ")
        ff_dlls = ["avcodec-63.dll", "avformat-63.dll", "avutil-61.dll", "swscale-10.dll", "swresample-7.dll"]
        output = self.tmp / "imports.txt"
        output.write_text(self._sample_readobj(["KERNEL32.dll"], [*ff_dlls, "unbundled-foo.dll"]))
        stub_bin = self.tmp / "readobj-stub"
        stub_bin.mkdir()
        write_exec(stub_bin / "llvm-readobj", f'#!/bin/sh\ncat "{output}"\n')
        env = {**os.environ, "PATH": f"{stub_bin}:{os.environ.get('PATH', '/usr/bin:/bin')}"}
        bundle = self.tmp / "bundle"
        bundle.mkdir()

        def run(*extra: str) -> subprocess.CompletedProcess:
            return subprocess.run(
                [sys.executable, "-B", str(WIN_VERIFY_DELAYLOAD), "--check-runtime-deps", *extra, str(exe)],
                env=env,
                capture_output=True,
                text=True,
                check=False,
            )

        omitted = run()
        self.assertEqual(omitted.returncode, 0, omitted.stdout + omitted.stderr)
        empty = run("--bundle-dir", str(bundle))
        self.assertNotEqual(empty.returncode, 0)
        self.assertIn("unbundled-foo.dll", empty.stdout + empty.stderr)
        for dll in (*ff_dlls, "unbundled-foo.dll"):
            (bundle / dll).write_bytes(b"MZ")
        full = run("--bundle-dir", str(bundle))
        self.assertEqual(full.returncode, 0, full.stdout + full.stderr)

    def test_stage_delayload_check_counts_every_staged_dll_as_bundled(self):
        stage = _load_py_module("zonda_win_stage_bundle_test", WIN_STAGE_BUNDLE)
        restricted = [
            "avcodec-63.dll",
            "avformat-63.dll",
            "avutil-61.dll",
            "swscale-10.dll",
            "swresample-7.dll",
            "libcurl-x64.dll",
        ]
        bin_dir = self.tmp / "stage" / "bin"
        bin_dir.mkdir(parents=True)
        for name in ("zonda-ui.exe", "zondad.exe", "zonda.exe", *restricted):
            (bin_dir / name).write_bytes(b"MZ")
        output = self.tmp / "imports.txt"
        output.write_text(self._sample_readobj(["KERNEL32.dll", "local-helper.dll"], restricted))
        readobj = self.tmp / "llvm-readobj"
        write_exec(readobj, f'#!/bin/sh\ncat "{output}"\n')

        with self.assertRaises(SystemExit):
            stage.verify_stage_delayload(self.tmp / "stage", restricted, readobj=readobj)
        # A directory with a DLL's name bundles nothing.
        (bin_dir / "local-helper.dll").mkdir()
        with self.assertRaises(SystemExit):
            stage.verify_stage_delayload(self.tmp / "stage", restricted, readobj=readobj)
        (bin_dir / "local-helper.dll").rmdir()
        (bin_dir / "local-helper.dll").write_bytes(b"MZ")
        stage.verify_stage_delayload(self.tmp / "stage", restricted, readobj=readobj)

        # Bundling a restricted DLL never excuses importing it eagerly.
        output.write_text(self._sample_readobj(["KERNEL32.dll", "avutil-61.dll"], restricted))
        with self.assertRaises(SystemExit):
            stage.verify_stage_delayload(self.tmp / "stage", restricted, readobj=readobj)

    def test_windows_installer_bundles_vc_redist_and_enforces_inno_invariants(self):
        iss_text = WIN_INNO_SCRIPT.read_text(encoding="utf-8")
        self.assertIn("PrivilegesRequired=lowest", iss_text)
        self.assertIn("#ifndef VcRedistFile", iss_text)
        self.assertIn('DestName: "vc_redist.x64.exe"; Flags: dontcopy', iss_text)
        self.assertIn(r"SOFTWARE\Microsoft\VisualStudio\14.0\VC\Runtimes\x64", iss_text)
        self.assertIn("HKLM64", iss_text)
        self.assertIn(r"{sys}\vcruntime140.dll", iss_text)
        self.assertIn("function PrepareToInstall(var NeedsRestart: Boolean): String;", iss_text)
        self.assertIn("ShellExec('runas'", iss_text)
        self.assertIn("WIN_ERROR_CANCELLED = 1223", iss_text)
        self.assertIn("MSI_ERROR_PRODUCT_VERSION = 1638", iss_text)
        self.assertIn("MSI_ERROR_SUCCESS_REBOOT_REQUIRED = 3010", iss_text)
        # Both launch paths share ResultCode, and a 3010 outlives PrepareToInstall via NeedRestart.
        self.assertEqual(iss_text.count("ewWaitUntilTerminated, ResultCode)"), 2)
        self.assertEqual(iss_text.count("RedistParams, ExpandConstant('{sys}'), SW_SHOW"), 2)
        self.assertIn(
            "  if WizardSilent() then\n    RedistParams := '/install /quiet /norestart'\n"
            "  else\n    RedistParams := '/install /passive /norestart';",
            iss_text,
        )
        for dll in ("vcruntime140.dll", "vcruntime140_1.dll", "msvcp140.dll"):
            self.assertIn(f"FileExists(ExpandConstant('{{sys}}\\{dll}'))", iss_text)
        # The extracted file is checked before it runs, and the runtime is checked again after.
        hash_at = iss_text.index("GetSHA256OfFile(RedistPath), VC_REDIST_SHA256) <> 0")
        self.assertLess(hash_at, iss_text.index("if not Exec(RedistPath"))
        runas_at = iss_text.index("ShellExec('runas'")
        self.assertLess(hash_at, runas_at)
        self.assertLess(runas_at, iss_text.index("if not IsVcRedistInstalled() then"))
        self.assertIn("#define VcRedistSha256 GetSHA256OfFile(VcRedistFile)", iss_text)
        shell_exec_at = iss_text.index("ShellExec('runas'")
        reboot_at = iss_text.index("if ResultCode = MSI_ERROR_SUCCESS_REBOOT_REQUIRED then")
        self.assertLess(shell_exec_at, reboot_at)
        self.assertIn("VcRedistNeedsRestart := True;", iss_text[reboot_at:])
        self.assertIn(
            "function NeedRestart(): Boolean;\nbegin\n  Result := VcRedistNeedsRestart;\nend;", iss_text
        )

        bin_dir = self.tmp / "win-bins-inst"
        dll_dir = self.tmp / "win-dlls-inst"
        bin_dir.mkdir()
        dll_dir.mkdir()
        for name in ("zonda_ui.exe", "zondad.exe", "zonda_cli.exe"):
            (bin_dir / name).write_bytes(b"MZ-fake-pe-" + name.encode("ascii"))
        for dll in (
            "avcodec-63.dll",
            "avformat-63.dll",
            "avutil-61.dll",
            "swscale-10.dll",
            "swresample-7.dll",
            "libcurl-x64.dll",
        ):
            (dll_dir / dll).write_bytes(b"MZ-fake-dll-" + dll.encode("ascii"))
        (dll_dir / "curl-ca-bundle.crt").write_text(
            "-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----\n",
            encoding="utf-8",
        )

        stub_bin = self.tmp / "iscc-stub"
        stub_bin.mkdir()
        captured_args = self.tmp / "iscc-args.txt"
        write_exec(
            stub_bin / "ISCC",
            f"""#!/bin/sh
printf '%s\\n' "$@" > "{captured_args}"
out_dir=""
out_base=""
for arg in "$@"; do
  case "$arg" in
    /O*) out_dir="${{arg#/O}}" ;;
    /F*) out_base="${{arg#/F}}" ;;
  esac
done
printf 'MZ-FAKE-INSTALLER' > "$out_dir/$out_base.exe"
exit 0
""",
        )
        env = os.environ.copy()
        env["PATH"] = f"{stub_bin}:{env.get('PATH', '/usr/bin:/bin')}"

        # Invalid (non-MZ) vc_redist fails closed.
        bad_redist = self.tmp / "not-a-pe.exe"
        bad_redist.write_bytes(b"NOT-A-PE")
        out_inst = self.tmp / "Zonda-1.2.3-windows-x64-setup.exe"
        res_bad = subprocess.run(
            [
                sys.executable,
                "-B",
                str(WIN_STAGE_BUNDLE),
                "--bin-dir",
                str(bin_dir),
                "--stage-dir",
                str(self.tmp / "stage-inst-bad"),
                "--dll-dir",
                str(dll_dir),
                "--version",
                "1.2.3",
                "--vc-redist",
                str(bad_redist),
                "--no-smoke",
                "--installer",
                str(out_inst),
            ],
            env=env,
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertNotEqual(res_bad.returncode, 0)
        self.assertIn("MZ", res_bad.stderr)
        self.assertFalse(out_inst.exists())

        # Valid MZ vc_redist passes /DVcRedistFile=... to ISCC and produces installer.
        fake_redist = self.tmp / "vc_redist.x64.exe"
        fake_redist.write_bytes(fake_vc_redist((14, 44, 35211)))
        res_ok = subprocess.run(
            [
                sys.executable,
                "-B",
                str(WIN_STAGE_BUNDLE),
                "--bin-dir",
                str(bin_dir),
                "--stage-dir",
                str(self.tmp / "stage-inst-ok"),
                "--dll-dir",
                str(dll_dir),
                "--version",
                "1.2.3",
                "--vc-redist",
                str(fake_redist),
                "--no-smoke",
                "--installer",
                str(out_inst),
            ],
            env=env,
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)
        self.assertTrue(out_inst.is_file())
        iscc_args = captured_args.read_text(encoding="utf-8")
        self.assertIn(f"/DVcRedistFile={fake_redist}", iscc_args)
        self.assertIn("/DVcRedistMinMajor=14\n", iscc_args)
        self.assertIn("/DVcRedistMinMinor=44\n", iscc_args)

    def test_verify_delayload_cli_and_system32_smoke_helper(self):
        fake_cli = self.tmp / "zonda_cli.exe"
        write_exec(
            fake_cli,
            """#!/bin/sh
# Assert sibling DLLs were NOT copied alongside us in the isolated smoke dir.
if ls "$(dirname "$0")"/*.dll >/dev/null 2>&1; then
  echo "unexpected dll beside isolated binary" >&2
  exit 9
fi
if [ "$1" = "--version" ]; then echo "zonda 2.3.4"; exit 0; fi
if [ "$1" = "--help" ]; then echo "usage: zonda"; exit 0; fi
exit 1
""",
        )
        # Put a decoy DLL beside the original binary to prove smoke_system32_only isolates it.
        (self.tmp / "avcodec-63.dll").write_bytes(b"decoy")

        good_output = self._sample_readobj(
            ["KERNEL32.dll"],
            ["avcodec-63.dll", "avformat-63.dll", "avutil-61.dll", "swscale-10.dll", "swresample-7.dll"],
        )
        stub_readobj = self.tmp / "llvm-readobj"
        write_exec(stub_readobj, f"#!/bin/sh\ncat <<'EOF'\n{good_output}EOF\n")

        res_ok = subprocess.run(
            [
                sys.executable,
                "-B",
                str(WIN_VERIFY_DELAYLOAD),
                "--readobj",
                str(stub_readobj),
                str(fake_cli),
            ],
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)
        self.assertIn("Verified /DELAYLOAD on zonda_cli.exe", res_ok.stdout)

        # Verify smoke_system32_only runs the binary isolated from decoy DLLs.
        banner = self.vdl.smoke_system32_only(
            fake_cli,
            expected_version="2.3.4",
            env={"PATH": "/usr/bin:/bin"},
        )
        self.assertEqual(banner, "zonda 2.3.4")

        # Verify build_system32_only_env produces a strict System32-only PATH.
        win_env = self.vdl.build_system32_only_env(
            {"SystemRoot": r"C:\Windows", "SystemDrive": "C:", "PATH": r"C:\ffmpeg\bin;C:\curl\bin"}
        )
        self.assertEqual(win_env["PATH"], r"C:\Windows\System32;C:\Windows")

    def test_windows_stage_bundle_verify_delayload_and_from_archive_isolation(self):
        bin_dir = self.tmp / "win-bins"
        dll_dir = self.tmp / "win-dlls"
        bin_dir.mkdir()
        dll_dir.mkdir()
        for name in ("zonda_ui.exe", "zondad.exe", "zonda_cli.exe"):
            (bin_dir / name).write_bytes(b"MZ-fake-pe-" + name.encode("ascii"))
        for dll in (
            "avcodec-63.dll",
            "avformat-63.dll",
            "avutil-61.dll",
            "swscale-10.dll",
            "swresample-7.dll",
            "libcurl-x64.dll",
        ):
            (dll_dir / dll).write_bytes(b"MZ-fake-dll-" + dll.encode("ascii"))
        fake_ca_pem = "-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----\n"
        (dll_dir / "curl-ca-bundle.crt").write_text(fake_ca_pem, encoding="utf-8")

        ff_lic = self.tmp / "LICENSE-FFMPEG.txt"
        ff_lic.write_text("GNU LESSER GENERAL PUBLIC LICENSE\nVersion 3\n", encoding="utf-8")

        good_readobj = self.tmp / "good-llvm-readobj"
        good_out = self._sample_readobj(
            ["KERNEL32.dll"],
            [
                "avcodec-63.dll",
                "avformat-63.dll",
                "avutil-61.dll",
                "swscale-10.dll",
                "swresample-7.dll",
                "libcurl-x64.dll",
            ],
        )
        write_exec(good_readobj, f"#!/bin/sh\ncat <<'EOF'\n{good_out}EOF\n")

        bad_readobj = self.tmp / "bad-llvm-readobj"
        bad_out = self._sample_readobj(["KERNEL32.dll", "avcodec-63.dll"], ["avformat-63.dll"])
        write_exec(bad_readobj, f"#!/bin/sh\ncat <<'EOF'\n{bad_out}EOF\n")

        unsigned_zip = self.tmp / "unsigned.zip"
        res_stage = subprocess.run(
            [
                sys.executable,
                "-B",
                str(WIN_STAGE_BUNDLE),
                "--bin-dir",
                str(bin_dir),
                "--stage-dir",
                str(self.tmp / "stage1"),
                "--dll-dir",
                str(dll_dir),
                "--ffmpeg-license",
                str(ff_lic),
                "--verify-delayload",
                "--readobj",
                str(good_readobj),
                "--no-smoke",
                "--archive",
                str(unsigned_zip),
            ],
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(res_stage.returncode, 0, res_stage.stdout + res_stage.stderr)
        self.assertTrue(unsigned_zip.is_file())
        with zipfile.ZipFile(unsigned_zip) as zf:
            names = {n for n in zf.namelist() if n.startswith("share/zonda-ui/library/") and not n.endswith("/")}
            self.assertEqual(names, {f"share/zonda-ui/library/{p.name}" for p in (REPO / "packaging/library").iterdir()})
            self.assertIn("share/doc/zonda-ui/LICENSE-CC0-1.0.txt", zf.namelist())
            self.assertIn("bin/curl-ca-bundle.crt", zf.namelist())
            self.assertEqual(zf.read("bin/curl-ca-bundle.crt").decode("utf-8"), fake_ca_pem)

        # Missing or invalid curl-ca-bundle.crt fails closed during staging, and ambient PATH is never searched.
        (dll_dir / "curl-ca-bundle.crt").unlink()
        decoy_path_dir = self.tmp / "ambient-path-decoy"
        decoy_path_dir.mkdir()
        (decoy_path_dir / "curl-ca-bundle.crt").write_text(fake_ca_pem, encoding="utf-8")
        decoy_env = os.environ.copy()
        decoy_env.pop("ZONDA_CURL_CA_BUNDLE", None)
        decoy_env.pop("ZONDA_CURL_BIN", None)
        decoy_env["PATH"] = f"{decoy_path_dir}{os.pathsep}{decoy_env.get('PATH', '')}"
        res_no_ca = subprocess.run(
            [
                sys.executable,
                "-B",
                str(WIN_STAGE_BUNDLE),
                "--bin-dir",
                str(bin_dir),
                "--stage-dir",
                str(self.tmp / "stage-no-ca"),
                "--dll-dir",
                str(dll_dir),
                "--no-smoke",
            ],
            env=decoy_env,
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertNotEqual(res_no_ca.returncode, 0)
        self.assertIn("curl-ca-bundle.crt", res_no_ca.stderr)

        # Invalid explicit ZONDA_CURL_CA_BUNDLE fails closed without falling back.
        bad_env_ca = self.tmp / "bad-env-ca.crt"
        bad_env_ca.write_text("not a pem", encoding="utf-8")
        bad_ca_env = decoy_env.copy()
        bad_ca_env["ZONDA_CURL_CA_BUNDLE"] = str(bad_env_ca)
        res_bad_env_ca = subprocess.run(
            [
                sys.executable,
                "-B",
                str(WIN_STAGE_BUNDLE),
                "--bin-dir",
                str(bin_dir),
                "--stage-dir",
                str(self.tmp / "stage-bad-env-ca"),
                "--dll-dir",
                str(dll_dir),
                "--no-smoke",
            ],
            env=bad_ca_env,
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertNotEqual(res_bad_env_ca.returncode, 0)
        self.assertIn("valid PEM", res_bad_env_ca.stderr)

        (dll_dir / "curl-ca-bundle.crt").write_text("not a pem", encoding="utf-8")
        res_bad_ca = subprocess.run(
            [
                sys.executable,
                "-B",
                str(WIN_STAGE_BUNDLE),
                "--bin-dir",
                str(bin_dir),
                "--stage-dir",
                str(self.tmp / "stage-bad-ca"),
                "--dll-dir",
                str(dll_dir),
                "--no-smoke",
            ],
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertNotEqual(res_bad_ca.returncode, 0)
        self.assertIn("valid PEM", res_bad_ca.stderr)
        (dll_dir / "curl-ca-bundle.crt").write_text(fake_ca_pem, encoding="utf-8")

        # Eager import causes --verify-delayload to fail closed.
        res_bad = subprocess.run(
            [
                sys.executable,
                "-B",
                str(WIN_STAGE_BUNDLE),
                "--bin-dir",
                str(bin_dir),
                "--stage-dir",
                str(self.tmp / "stage-bad"),
                "--dll-dir",
                str(dll_dir),
                "--ffmpeg-license",
                str(ff_lic),
                "--verify-delayload",
                "--readobj",
                str(bad_readobj),
                "--no-smoke",
            ],
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertNotEqual(res_bad.returncode, 0)
        self.assertIn("avcodec-63.dll", res_bad.stderr)

        # --from-archive repacks deterministically without touching --bin-dir or --dll-dir.
        repacked_zip = self.tmp / "repacked.zip"
        res_from = subprocess.run(
            [
                sys.executable,
                "-B",
                str(WIN_STAGE_BUNDLE),
                "--from-archive",
                str(unsigned_zip),
                "--stage-dir",
                str(self.tmp / "stage-from"),
                "--no-smoke",
                "--archive",
                str(repacked_zip),
            ],
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(res_from.returncode, 0, res_from.stdout + res_from.stderr)
        self.assertEqual(sha256(unsigned_zip), sha256(repacked_zip))

        # --from-archive rejects zip traversal entries fail-closed.
        evil_zip = self.tmp / "evil.zip"
        with zipfile.ZipFile(evil_zip, "w") as zf:
            zf.writestr("../escape.txt", "boom")
        res_evil = subprocess.run(
            [
                sys.executable,
                "-B",
                str(WIN_STAGE_BUNDLE),
                "--from-archive",
                str(evil_zip),
                "--stage-dir",
                str(self.tmp / "stage-evil"),
                "--no-smoke",
            ],
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertNotEqual(res_evil.returncode, 0)
        self.assertIn("traversal", res_evil.stderr.lower())

        # --from-archive handles Windows backslash directory entries (`bin\`) cleanly.
        win_slash_zip = self.tmp / "win-backslash.zip"
        with zipfile.ZipFile(win_slash_zip, "w") as zf:
            zf.writestr(zipfile.ZipInfo("bin\\"), b"")
            zf.writestr(zipfile.ZipInfo("share\\doc\\zonda-ui\\"), b"")
            for name in ("zonda-ui.exe", "zondad.exe", "zonda.exe"):
                zf.writestr(f"bin\\{name}", b"MZ-fake-" + name.encode("ascii"))
            for dll in (
                "avcodec-63.dll",
                "avformat-63.dll",
                "avutil-61.dll",
                "swscale-10.dll",
                "swresample-7.dll",
                "libcurl-x64.dll",
            ):
                zf.writestr(f"bin\\{dll}", b"MZ-fake-dll")
            zf.writestr("bin\\curl-ca-bundle.crt", fake_ca_pem)
            zf.writestr("share\\doc\\zonda-ui\\LICENSE", "MIT\n")
            for path in (REPO / "packaging/library").iterdir():
                if path.name != "index.json":
                    zf.writestr(f"share\\zonda-ui\\library\\{path.name}", path.read_bytes())
        no_library_zip = self.tmp / "no-library.zip"
        shutil.copy(win_slash_zip, no_library_zip)
        with zipfile.ZipFile(win_slash_zip, "a") as zf:
            zf.write(REPO / "packaging/library/index.json", "share\\zonda-ui\\library\\index.json")
        res_no_library = subprocess.run(
            [
                sys.executable,
                "-B",
                str(WIN_STAGE_BUNDLE),
                "--from-archive",
                str(no_library_zip),
                "--stage-dir",
                str(self.tmp / "stage-no-library"),
                "--no-smoke",
            ],
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertNotEqual(res_no_library.returncode, 0)
        self.assertIn("no usable starter library", res_no_library.stderr)
        res_backslash = subprocess.run(
            [
                sys.executable,
                "-B",
                str(WIN_STAGE_BUNDLE),
                "--from-archive",
                str(win_slash_zip),
                "--stage-dir",
                str(self.tmp / "stage-backslash"),
                "--no-smoke",
                "--archive",
                str(self.tmp / "repacked-backslash.zip"),
            ],
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(res_backslash.returncode, 0, res_backslash.stdout + res_backslash.stderr)
        self.assertTrue((self.tmp / "stage-backslash" / "bin" / "zonda-ui.exe").is_file())

        # --from-archive fails closed when bin/curl-ca-bundle.crt is missing or invalid PEM.
        for label, ca_payload, expected_err in (
            ("missing-ca", None, "curl-ca-bundle.crt"),
            ("invalid-ca", "not a pem", "valid PEM"),
        ):
            bad_ca_zip = self.tmp / f"from-archive-{label}.zip"
            with zipfile.ZipFile(unsigned_zip, "r") as src_zf, zipfile.ZipFile(bad_ca_zip, "w") as dst_zf:
                for info in src_zf.infolist():
                    if info.filename == "bin/curl-ca-bundle.crt":
                        if ca_payload is not None:
                            dst_zf.writestr(info, ca_payload.encode("utf-8"))
                        continue
                    dst_zf.writestr(info, src_zf.read(info.filename))
            res_bad_arc = subprocess.run(
                [
                    sys.executable,
                    "-B",
                    str(WIN_STAGE_BUNDLE),
                    "--from-archive",
                    str(bad_ca_zip),
                    "--stage-dir",
                    str(self.tmp / f"stage-from-{label}"),
                    "--no-smoke",
                ],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertNotEqual(res_bad_arc.returncode, 0, f"expected {label} archive to fail")
            self.assertIn(expected_err, res_bad_arc.stderr)

        # --from-archive rejects POSIX symlink entries (S_IFLNK) fail-closed.
        symlink_zip = self.tmp / "symlink.zip"
        with zipfile.ZipFile(symlink_zip, "w") as zf:
            info = zipfile.ZipInfo("bin/zonda-ui.exe")
            info.external_attr = (stat.S_IFLNK | 0o777) << 16
            zf.writestr(info, "/etc/passwd")
        res_sym = subprocess.run(
            [
                sys.executable,
                "-B",
                str(WIN_STAGE_BUNDLE),
                "--from-archive",
                str(symlink_zip),
                "--stage-dir",
                str(self.tmp / "stage-symlink"),
                "--no-smoke",
            ],
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertNotEqual(res_sym.returncode, 0)
        self.assertIn("non-regular zip member", res_sym.stderr.lower())

    def test_macos_sign_bundle_blocks_symlink_secret_exfiltration_and_accepts_clean_archive(self):
        stub_bin = self.tmp / "macos-sign-stubs"
        stub_bin.mkdir()
        # Stub zstd as pass-through so this test runs deterministically without external zstd.
        write_exec(
            stub_bin / "zstd",
            """#!/bin/sh
if [ "$1" = "-dc" ]; then
  cat "$2"
  exit 0
fi
out=""
prev=""
for arg in "$@"; do
  if [ "$prev" = "-o" ]; then out="$arg"; fi
  prev="$arg"
done
cat > "$out"
exit 0
""",
        )
        write_exec(stub_bin / "codesign", "#!/bin/sh\nexit 0\n")
        dmg_captured = self.tmp / "captured-dmg-icon.bin"
        write_exec(
            stub_bin / "hdiutil",
            f"""#!/bin/sh
src=""
out=""
prev=""
for arg in "$@"; do
  if [ "$prev" = "-srcfolder" ]; then src="$arg"; fi
  prev="$arg"
  out="$arg"
done
if [ -f "$src/.VolumeIcon.icns" ]; then
  cp -f "$src/.VolumeIcon.icns" "{dmg_captured}"
fi
printf 'FAKE-DMG' > "$out"
exit 0
""",
        )

        env = os.environ.copy()
        env["PATH"] = f"{stub_bin}:{env.get('PATH', '/usr/bin:/bin')}"

        secret_p8 = self.tmp / "fake-notary-secret.p8"
        secret_p8.write_text("FAKE-NOTARY-SECRET-PAYLOAD\n", encoding="utf-8")

        def make_macos_tar(path: pathlib.Path, *, poison: str | None = None) -> None:
            with tarfile.open(path, "w") as tf:
                def add_bytes(name: str, data: bytes, mode: int = 0o644) -> None:
                    ti = tarfile.TarInfo(name=name)
                    ti.size = len(data)
                    ti.mode = mode
                    tf.addfile(ti, io.BytesIO(data))

                for exe in ("zonda-ui", "zondad", "zonda"):
                    add_bytes(f"Zonda.app/Contents/MacOS/{exe}", b"#!/bin/sh\nexit 0\n", mode=0o755)
                if poison == "symlink_icns":
                    ti = tarfile.TarInfo(name="Zonda.app/Contents/Resources/Zonda.icns")
                    ti.type = tarfile.SYMTYPE
                    ti.linkname = str(secret_p8)
                    tf.addfile(ti)
                else:
                    add_bytes("Zonda.app/Contents/Resources/Zonda.icns", b"ICNS-CLEAN-ICON")
                if poison == "hardlink":
                    ti = tarfile.TarInfo(name="Zonda.app/Contents/Resources/hard.dat")
                    ti.type = tarfile.LNKTYPE
                    ti.linkname = "Zonda.app/Contents/MacOS/zonda"
                    tf.addfile(ti)
                if poison == "traversal":
                    add_bytes("../escape.txt", b"boom")
                if poison == "unexpected_top":
                    add_bytes("evil.sh", b"echo pwned")
                add_bytes("LICENSE", b"MIT\n")
                add_bytes("THIRD-PARTY-NOTICES.md", b"notices\n")

        # 1. Poisoned archives (symlinked Zonda.icns -> secret .p8, hardlink, traversal, extra top-level) MUST fail closed.
        for kind in ("symlink_icns", "hardlink", "traversal", "unexpected_top"):
            with self.subTest(poison=kind):
                bad_arc = self.tmp / f"bad-{kind}.tar.zst"
                make_macos_tar(bad_arc, poison=kind)
                out_arc = self.tmp / f"out-{kind}.tar.zst"
                out_dmg = self.tmp / f"out-{kind}.dmg"
                res = subprocess.run(
                    [
                        str(MACOS_SIGN_BUNDLE),
                        "--input-archive",
                        str(bad_arc),
                        "--out-archive",
                        str(out_arc),
                        "--out-dmg",
                        str(out_dmg),
                    ],
                    env=env,
                    capture_output=True,
                    text=True,
                    check=False,
                )
                self.assertNotEqual(res.returncode, 0, f"expected {kind} archive to fail")
                self.assertFalse(out_dmg.exists(), f"DMG must not be produced for {kind}")
                self.assertFalse(dmg_captured.exists(), f"secret must never be copied for {kind}")

        # 2. Clean archive succeeds and copies clean icon into DMG.
        clean_arc = self.tmp / "clean.tar.zst"
        make_macos_tar(clean_arc)
        out_arc = self.tmp / "out-clean.tar.zst"
        out_dmg = self.tmp / "out-clean.dmg"
        res_ok = subprocess.run(
            [
                str(MACOS_SIGN_BUNDLE),
                "--input-archive",
                str(clean_arc),
                "--out-archive",
                str(out_arc),
                "--out-dmg",
                str(out_dmg),
            ],
            env=env,
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(res_ok.returncode, 0, res_ok.stdout + res_ok.stderr)
        self.assertTrue(out_arc.is_file())
        self.assertTrue(out_dmg.is_file())
        self.assertEqual(dmg_captured.read_bytes(), b"ICNS-CLEAN-ICON")

    def test_fetch_win_sdks_unit_suite_passes(self):
        self.assertTrue(FETCH_WIN_SDKS_TEST.is_file())
        res = subprocess.run(
            [sys.executable, "-B", str(FETCH_WIN_SDKS_TEST)],
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)


class ReleaseWorkflowHardeningTests(unittest.TestCase):
    def _load_workflow(self, path: pathlib.Path = RELEASE_WORKFLOW) -> tuple[str, dict]:
        import yaml

        raw = path.read_text(encoding="utf-8")
        doc = yaml.safe_load(raw)
        self.assertIsInstance(doc, dict)
        return raw, doc

    def _job_run(self, job: dict) -> str:
        return "\n".join(str(step.get("run", "")) for step in job["steps"])

    def _job_text(self, job: dict) -> str:
        return json.dumps(job, sort_keys=True)

    def _needs_set(self, job: dict) -> set[str]:
        needs = job.get("needs", [])
        if isinstance(needs, str):
            return {needs}
        return set(needs)

    def test_release_workflow_separates_build_sign_verify_publish_trust_boundaries(self):
        _, doc = self._load_workflow()
        self.assertEqual(doc.get("permissions"), {}, "top-level permissions must be empty")
        jobs = doc["jobs"]

        build_and_stage_jobs = [
            "build-linux-bins",
            "bundle-linux",
            "build-macos-bins",
            "bundle-macos",
            "build-windows-bins",
            "bundle-windows",
        ]
        sign_jobs = ["sign-macos", "sign-windows"]
        verify_jobs = ["verify-linux", "verify-macos", "verify-windows"]

        for name in (*build_and_stage_jobs, *sign_jobs, *verify_jobs, "publish-rc"):
            self.assertIn(name, jobs, f"missing expected job {name!r} in release-bundle.yml")

        # 1. Build, stage, verify, and publish-rc jobs must NEVER reference any signing secrets.
        for name in (*build_and_stage_jobs, *verify_jobs, "publish-rc"):
            text = self._job_text(jobs[name])
            self.assertNotIn(
                "secrets.",
                text,
                f"unprivileged job {name!r} must have ZERO secret references",
            )

        # 2. Signing jobs only receive their own scoped secrets (Stage 1 never touches update manifest key).
        self.assertIn("secrets.MACOS_SIGNING_CERT_P12_BASE64", self._job_text(jobs["sign-macos"]))
        self.assertNotIn("WINDOWS_SIGNING", self._job_text(jobs["sign-macos"]))
        self.assertNotIn("ZONDA_UPDATE_SIGNING_KEY", self._job_text(jobs["sign-macos"]))

        self.assertIn("secrets.WINDOWS_SIGNING_CERT_PFX_BASE64", self._job_text(jobs["sign-windows"]))
        self.assertNotIn("MACOS_SIGNING", self._job_text(jobs["sign-windows"]))
        self.assertNotIn("ZONDA_UPDATE_SIGNING_KEY", self._job_text(jobs["sign-windows"]))

        # 3. Every sign, verify, and publish-rc job sparse-checkouts ONLY packaging/ and scripts/.
        for name in (*sign_jobs, *verify_jobs, "publish-rc"):
            checkouts = [
                step
                for step in jobs[name]["steps"]
                if str(step.get("uses", "")).startswith("actions/checkout@")
            ]
            self.assertEqual(len(checkouts), 1, f"job {name!r} must have one sparse checkout")
            with_cfg = checkouts[0].get("with", {})
            self.assertIs(with_cfg.get("persist-credentials"), False)
            self.assertIs(with_cfg.get("sparse-checkout-cone-mode"), False)
            sparse_entries = [
                line.strip().strip("/")
                for line in str(with_cfg.get("sparse-checkout", "")).splitlines()
                if line.strip()
            ]
            self.assertEqual(
                sorted(sparse_entries),
                ["packaging", "scripts"],
                f"job {name!r} sparse-checkout must allow ONLY packaging/ and scripts/, got {sparse_entries}",
            )

        # 4. Dependency DAG and SHA-256 handoff outputs.
        self.assertIn("bundle-linux", self._needs_set(jobs["verify-linux"]))
        self.assertIn("bundle-macos", self._needs_set(jobs["sign-macos"]))
        self.assertTrue({"bundle-macos", "sign-macos"}.issubset(self._needs_set(jobs["verify-macos"])))
        self.assertIn("bundle-windows", self._needs_set(jobs["sign-windows"]))
        self.assertTrue({"bundle-windows", "sign-windows"}.issubset(self._needs_set(jobs["verify-windows"])))
        self.assertTrue(
            {
                "bundle-linux",
                "sign-macos",
                "sign-windows",
                "verify-linux",
                "verify-macos",
                "verify-windows",
            }.issubset(self._needs_set(jobs["publish-rc"]))
        )

        # Verify SHA-256 outputs on upstream jobs and consumption in downstream jobs.
        self.assertIn("tar_sha256", jobs["bundle-linux"]["outputs"])
        self.assertIn("appimage_sha256", jobs["bundle-linux"]["outputs"])
        self.assertIn("archive_sha256", jobs["bundle-macos"]["outputs"])
        self.assertIn("archive_sha256", jobs["sign-macos"]["outputs"])
        self.assertIn("dmg_sha256", jobs["sign-macos"]["outputs"])
        self.assertIn("zip_sha256", jobs["bundle-windows"]["outputs"])
        self.assertIn("zip_sha256", jobs["sign-windows"]["outputs"])
        self.assertIn("installer_sha256", jobs["sign-windows"]["outputs"])

        self.assertIn("needs.bundle-macos.outputs.archive_sha256", self._job_text(jobs["sign-macos"]))
        self.assertIn("needs.sign-macos.outputs.archive_sha256", self._job_text(jobs["verify-macos"]))
        self.assertIn("needs.sign-macos.outputs.dmg_sha256", self._job_text(jobs["verify-macos"]))
        self.assertIn("needs.bundle-windows.outputs.zip_sha256", self._job_text(jobs["sign-windows"]))
        self.assertIn("needs.sign-windows.outputs.zip_sha256", self._job_text(jobs["verify-windows"]))
        self.assertIn("needs.sign-windows.outputs.installer_sha256", self._job_text(jobs["verify-windows"]))
        self.assertIn("needs.bundle-linux.outputs.tar_sha256", self._job_text(jobs["verify-linux"]))

        # 5. Minimal permissions + full 40-char SHA action pinning + persist-credentials: false.
        sha_pin_re = re.compile(r"^[^/]+/[^@]+@[0-9a-f]{40}$")
        for job_name, job in jobs.items():
            perms = job.get("permissions", {})
            if job_name == "publish-rc":
                self.assertEqual(perms, {"contents": "write"})
            else:
                self.assertEqual(perms, {"contents": "read"}, f"job {job_name!r} must have contents: read")
            for step in job.get("steps", []):
                uses = step.get("uses")
                if uses and not str(uses).startswith("./"):
                    self.assertRegex(
                        str(uses),
                        sha_pin_re,
                        f"job {job_name!r} uses unpinned action {uses!r}",
                    )
                if uses and str(uses).startswith("actions/checkout@"):
                    self.assertIs(
                        step.get("with", {}).get("persist-credentials"),
                        False,
                        f"job {job_name!r} checkout missing persist-credentials: false",
                    )

        # 6. Windows Defender exclusions + /DELAYLOAD verification + System32-only CLI smoke.
        for win_job in ("build-windows-bins", "bundle-windows", "sign-windows", "verify-windows"):
            self.assertIn(
                "Add-MpPreference",
                self._job_text(jobs[win_job]),
                f"{win_job} must configure Windows Defender exclusions",
            )
        self.assertIn("verify-delayload.py", self._job_text(jobs["build-windows-bins"]))
        self.assertIn("--smoke-system32-only", self._job_text(jobs["build-windows-bins"]))
        self.assertIn("--verify-delayload", self._job_text(jobs["bundle-windows"]))
        self.assertIn("verify-delayload.py", self._job_text(jobs["verify-windows"]))
        self.assertIn("--smoke-system32-only", self._job_text(jobs["verify-windows"]))

        # 7. Round 1 security regressions:
        # (a) macOS safe extraction & private mktemp credentials dir.
        self.assertIn("mktemp -d", self._job_text(jobs["sign-macos"]))
        self.assertIn("ZONDA_MACOS_CREDS_DIR", self._job_text(jobs["sign-macos"]))
        self.assertIn("safe-extract-archive.py", self._job_text(jobs["verify-macos"]))
        self.assertNotIn("tar -xf", self._job_text(jobs["verify-macos"]))

        # (b) No package manager (choco/brew/apt-get) runs at or after any credential/secret step in any sign-* job.
        pkg_mgr_re = re.compile(r"\b(choco|brew|apt-get)\b")
        secret_step_re = re.compile(r"(secrets\.|Import-PfxCertificate|security import)")
        for sign_job_name in sign_jobs:
            seen_secret_or_import = False
            for step in jobs[sign_job_name]["steps"]:
                step_text = json.dumps(step, sort_keys=True)
                if secret_step_re.search(step_text):
                    seen_secret_or_import = True
                if pkg_mgr_re.search(step_text):
                    self.assertFalse(
                        seen_secret_or_import,
                        f"job {sign_job_name!r} runs a package manager after importing/accessing secrets in step {step.get('name')!r}",
                    )
                    if "choco install" in step_text:
                        self.assertIn(
                            "--version=",
                            step_text,
                            f"job {sign_job_name!r} must pin --version= on choco install",
                        )

        # (c) publish-rc verifies Linux SHA256SUMS.txt before deleting it, verifies install-linux.sh against
        # trusted sparse-checkout, and uses explicit allowlisted RC_ASSETS/RELEASE_PATHS (no release/*).
        pub_run = "\n".join(str(s.get("run", "")) for s in jobs["publish-rc"]["steps"])
        pub_text = self._job_text(jobs["publish-rc"])
        self.assertIn("needs.bundle-linux.outputs.sums_sha256", pub_text)
        idx_verify_sums = pub_run.index('verify_sha "release/SHA256SUMS.txt"')
        idx_check_sums = pub_run.index("sha256sum --check SHA256SUMS.txt")
        idx_rm_sums = pub_run.index("rm -f release/SHA256SUMS.txt")
        self.assertLess(idx_verify_sums, idx_rm_sums)
        self.assertLess(idx_check_sums, idx_rm_sums)
        self.assertIn("cmp -s release/install-linux.sh packaging/linux/install.sh", pub_run)
        self.assertIn("scripts/release-rc.py expected-assets", pub_run)
        self.assertIn('"${RELEASE_PATHS[@]}"', pub_run)
        self.assertNotIn("release/*", pub_text)

        # (d) verify-windows inspects zonda.exe only once (combined with --smoke-system32-only),
        # enforces --check-runtime-deps --allow-vcredist, and exercises silent per-user install/uninstall.
        win_verify_run = "\n".join(str(s.get("run", "")) for s in jobs["verify-windows"]["steps"])
        self.assertEqual(
            win_verify_run.count("verify-delayload.py"),
            2,
            "verify-windows should run verify-delayload.py once for zonda-ui/zondad and once for zonda.exe",
        )
        self.assertEqual(
            win_verify_run.split("verify-delayload.py")[1].count("zonda.exe"),
            0,
            "zonda.exe must not be checked twice in verify-windows",
        )
        self.assertIn("--check-runtime-deps", self._job_text(jobs["build-windows-bins"]))
        self.assertIn("--allow-vcredist", self._job_text(jobs["build-windows-bins"]))
        self.assertIn("--check-runtime-deps", win_verify_run)
        self.assertIn("--allow-vcredist", win_verify_run)
        self.assertIn(r"bin\curl-ca-bundle.crt", win_verify_run)
        self.assertIn(r"bin\curl-ca-bundle.crt", WIN_SMOKE_INSTALLER.read_text(encoding="utf-8"))

        # bundle-windows picks and verifies vc_redist.x64.exe once and hands over its digest.
        # sign-windows checks it before importing secrets and bundles that file. verify-windows
        # checks the digest, Microsoft's signature, and that the installer embeds that file.
        self.assertIn("vc_redist_sha256", jobs["bundle-windows"]["outputs"])
        bundle_run = self._job_run(jobs["bundle-windows"])
        self.assertIn("vc_redist.py locate --out $vcRedist", bundle_run)
        self.assertIn("'out/bundle/unsigned/vc_redist.x64.exe'", bundle_run)
        handed_over = "${{ needs.bundle-windows.outputs.vc_redist_sha256 }}"
        sign_steps = jobs["sign-windows"]["steps"]
        checks = [i for i, st in enumerate(sign_steps) if "vc_redist.py verify" in str(st.get("run"))]
        imports_cert = [i for i, st in enumerate(sign_steps) if "Import-PfxCertificate" in str(st.get("run"))]
        self.assertEqual((len(checks), len(imports_cert)), (1, 1))
        self.assertLess(checks[0], imports_cert[0])
        self.assertEqual(sign_steps[checks[0]]["env"]["EXPECTED_VC_REDIST_SHA"], handed_over)
        self.assertIn('--sha256 "$env:EXPECTED_VC_REDIST_SHA"', sign_steps[checks[0]]["run"])
        self.assertIn("'--vc-redist', (Join-Path $env:RUNNER_TEMP", self._job_run(jobs["sign-windows"]))
        self.assertNotIn("vc_redist.py locate", self._job_run(jobs["sign-windows"]))
        verify_env = next(
            st["env"] for st in jobs["verify-windows"]["steps"] if "vc_redist.py verify" in str(st.get("run"))
        )
        self.assertEqual(verify_env["EXPECTED_VC_REDIST_SHA"], handed_over)
        self.assertIn('--sha256 "$env:EXPECTED_VC_REDIST_SHA"', win_verify_run)
        self.assertIn("-VcRedistSha256 $env:EXPECTED_VC_REDIST_SHA", win_verify_run)
        self.assertNotIn("secrets.", self._job_text(jobs["verify-windows"]))

        # (e) PR CI (ci.yml) exercises --verify-delayload, checks fetch-win-sdks.py exit code,
        # provisions llvm-readobj.exe, and runs tools/test_fetch_win_sdks.py.
        import yaml

        ci_doc = yaml.safe_load(CI_WORKFLOW.read_text(encoding="utf-8"))
        xp_build_text = self._job_text(ci_doc["jobs"]["cross-platform-build"])
        self.assertIn("llvm-readobj.exe", xp_build_text)
        self.assertIn("--verify-delayload", xp_build_text)
        self.assertIn("python tools/fetch-win-sdks.py --github-env\\nif ($LASTEXITCODE -ne 0)", xp_build_text)
        self.assertIn("python3 tools/test_fetch_win_sdks.py", self._job_text(ci_doc["jobs"]["tools-and-scripts"]))

        # (f) Both workflows run the one shared install smoke and stop when it fails.
        ci_win_run = self._job_run(ci_doc["jobs"]["cross-platform-build"])
        for label, run_text in (("ci.yml", ci_win_run), ("release-bundle.yml", win_verify_run)):
            with self.subTest(workflow=label):
                self.assertRegex(
                    run_text,
                    r"& \./packaging/windows/smoke-installer\.ps1 `\n(?:.+`\n)+.+\n"
                    r"if \(\$LASTEXITCODE -ne 0\) \{ exit \$LASTEXITCODE \}",
                )
                self.assertNotIn("unins000.exe", run_text)

    def test_release_changeset_workflow_never_publishes_stable_or_latest_json(self):
        raw, doc = self._load_workflow(CHANGESET_WORKFLOW)
        self.assertEqual(doc.get("permissions"), {}, "release-changeset.yml top-level permissions must be empty")
        jobs = doc["jobs"]

        self.assertNotIn("publish", jobs, "release-changeset.yml must not have a direct stable publish job")
        self.assertIn("publish-rc", jobs)
        rc_job = jobs["publish-rc"]
        self.assertEqual(rc_job.get("uses"), "./.github/workflows/release-bundle.yml")
        self.assertEqual(rc_job.get("with"), {"publish_rc": True})
        self.assertNotIn("publish", rc_job.get("with", {}))
        self.assertNotIn(
            "concurrency",
            rc_job,
            "release-changeset.yml caller must not duplicate concurrency group owned by release-bundle.yml publish-rc",
        )
        self.assertNotIn("ZONDA_UPDATE_SIGNING_KEY", raw)
        self.assertNotIn("sign-update-manifest.py", raw)

        plan_run = self._job_run(jobs["plan"])
        self.assertIn("scripts/release-published", plan_run)
        self.assertIn("scripts/release-rc.py has-rc", plan_run)
        self.assertIn("NEXT=publish_rc", plan_run)
        self.assertNotIn("NEXT=publish\n", plan_run)

        sha_pin_re = re.compile(r"^[^/]+/[^@]+@[0-9a-f]{40}$")
        for job_name, job in jobs.items():
            for step in job.get("steps", []):
                uses = step.get("uses")
                if uses and not str(uses).startswith("./"):
                    self.assertRegex(str(uses), sha_pin_re, f"release-changeset.yml job {job_name!r} uses unpinned action {uses!r}")
                run_body = str(step.get("run", ""))
                self.assertNotIn("${{ inputs.", run_body, f"release-changeset.yml job {job_name!r} interpolates inputs in run:")

    def test_release_bundle_rc_path_publishes_prerelease_without_latest_json(self):
        raw, doc = self._load_workflow(RELEASE_WORKFLOW)
        jobs = doc["jobs"]

        self.assertNotIn("sign-manifest", jobs, "Stage 1 release-bundle.yml must not run sign-manifest")
        self.assertNotIn("publish", jobs, "Stage 1 release-bundle.yml must not have a stable publish job")
        self.assertNotIn("ZONDA_UPDATE_SIGNING_KEY", raw)
        self.assertNotIn("sign-update-manifest.py", raw)

        triggers = doc.get("on") or doc.get(True)
        self.assertIn("publish_rc", triggers["workflow_call"]["inputs"])
        self.assertNotIn("publish", triggers["workflow_call"]["inputs"])
        self.assertIn("publish_rc", triggers["workflow_dispatch"]["inputs"])

        pub_rc = jobs["publish-rc"]
        self.assertEqual(
            pub_rc.get("concurrency"),
            {"group": "release-publish-rc", "cancel-in-progress": False},
            "publish-rc must serialize automated and manual RC cuts via concurrency",
        )
        downloaded = {
            step.get("with", {}).get("name")
            for step in pub_rc["steps"]
            if str(step.get("uses", "")).startswith("actions/download-artifact@")
        }
        self.assertTrue(
            {"zonda-linux-x64", "zonda-macos-arm64", "zonda-windows-x64"}.issubset(downloaded),
            f"publish-rc must download all 3 platform artifacts, got {sorted(downloaded)}",
        )
        pub_if = str(pub_rc.get("if", ""))
        self.assertIn("inputs.publish_rc", pub_if)
        self.assertIn("github.ref == 'refs/heads/main'", pub_if)
        self.assertIn("needs.verify-linux.result == 'success'", pub_if)
        self.assertIn("needs.verify-macos.result == 'success'", pub_if)
        self.assertIn("needs.verify-windows.result == 'success'", pub_if)

        pub_run = self._job_run(pub_rc)
        self.assertIn("scripts/release-published", pub_run)
        self.assertIn("scripts/release-rc.py next-tag", pub_run)
        self.assertIn("--prerelease", pub_run)
        self.assertIn("--latest=false", pub_run)
        self.assertIn("expected_sums_sha256", pub_run)
        self.assertIn("GITHUB_STEP_SUMMARY", pub_run)
        self.assertNotIn("release/latest.json", pub_run)
        self.assertNotIn('"latest.json"', pub_run)

    def test_promote_release_workflow_enforces_trust_boundaries_and_provenance(self):
        self.assertTrue(PROMOTE_WORKFLOW.is_file(), "missing .github/workflows/promote-release.yml")
        raw, doc = self._load_workflow(PROMOTE_WORKFLOW)

        # 1. Manual workflow_dispatch ONLY, required rc_tag + expected_sums_sha256, empty top-level permissions, serialized concurrency.
        triggers = doc.get("on") or doc.get(True)
        self.assertEqual(set(triggers.keys()), {"workflow_dispatch"})
        dispatch_inputs = triggers["workflow_dispatch"]["inputs"]
        self.assertIn("rc_tag", dispatch_inputs)
        self.assertTrue(dispatch_inputs["rc_tag"].get("required"))
        self.assertIn("expected_sums_sha256", dispatch_inputs)
        self.assertTrue(
            dispatch_inputs["expected_sums_sha256"].get("required"),
            "expected_sums_sha256 must be required to pin RC provenance against mutable pre-releases",
        )
        self.assertEqual(doc.get("permissions"), {}, "promote-release.yml top-level permissions must be empty")
        self.assertIs(doc.get("concurrency", {}).get("cancel-in-progress"), False)

        jobs = doc["jobs"]
        self.assertEqual(set(jobs.keys()), {"verify-rc", "sign-manifest", "publish-stable"})

        # 2. Pinning, minimal permissions, persist-credentials: false, and NO ${{ inputs.* }} in run:.
        sha_pin_re = re.compile(r"^[^/]+/[^@]+@[0-9a-f]{40}$")
        for job_name, job in jobs.items():
            perms = job.get("permissions", {})
            if job_name == "publish-stable":
                self.assertEqual(perms, {"contents": "write"})
            else:
                self.assertEqual(perms, {"contents": "read"}, f"promote-release.yml job {job_name!r} must have contents: read")
            for step in job.get("steps", []):
                uses = step.get("uses")
                if uses and not str(uses).startswith("./"):
                    self.assertRegex(str(uses), sha_pin_re, f"promote-release.yml job {job_name!r} uses unpinned action {uses!r}")
                if uses and str(uses).startswith("actions/checkout@"):
                    self.assertIs(step.get("with", {}).get("persist-credentials"), False)
                    self.assertIs(step.get("with", {}).get("sparse-checkout-cone-mode"), False)
                    self.assertEqual(step.get("with", {}).get("ref"), "${{ github.sha }}")
                run_body = str(step.get("run", ""))
                self.assertNotIn("${{ inputs.", run_body, f"promote-release.yml job {job_name!r} must pass inputs via env:")
                self.assertNotIn("${{ needs.", run_body, f"promote-release.yml job {job_name!r} must pass needs outputs via env:")

        # 3. Trust boundaries: verify-rc and publish-stable have ZERO secrets; sign-manifest has ONLY update signing key
        #    and sparse-checkouts ONLY /scripts/ (zero repo build code, zero package managers).
        for unpriv in ("verify-rc", "publish-stable"):
            self.assertNotIn("secrets.", self._job_text(jobs[unpriv]), f"{unpriv} must have ZERO secret references")

        sign_job = jobs["sign-manifest"]
        sign_text = self._job_text(sign_job)
        self.assertIn("secrets.ZONDA_UPDATE_SIGNING_KEY", sign_text)
        self.assertNotIn("MACOS_SIGNING", sign_text)
        self.assertNotIn("WINDOWS_SIGNING", sign_text)
        sign_checkouts = [s for s in sign_job["steps"] if str(s.get("uses", "")).startswith("actions/checkout@")]
        self.assertEqual(len(sign_checkouts), 1)
        sign_sparse = [
            line.strip().strip("/")
            for line in str(sign_checkouts[0]["with"].get("sparse-checkout", "")).splitlines()
            if line.strip()
        ]
        self.assertEqual(sign_sparse, ["scripts"], f"sign-manifest must sparse-checkout ONLY /scripts/, got {sign_sparse}")
        self.assertNotRegex(sign_text, re.compile(r"\b(apt-get|brew|choco)\b"))

        # 4. verify-rc: runs only on main, validates RC tag & provenance, rejects downgrades/pre-existing Git tags, NEVER rebuilds.
        verify_job = jobs["verify-rc"]
        self.assertEqual(verify_job.get("if"), "github.ref == 'refs/heads/main'")
        verify_run = self._job_run(verify_job)
        self.assertIn("scripts/release-rc.py parse-tag", verify_run)
        self.assertIn('if [ -z "$EXPECTED_SUMS_SHA256" ]', verify_run)
        self.assertIn("scripts/release-published", verify_run)
        self.assertIn('repos/$GH_REPO/git/ref/tags/v$VERSION', verify_run)
        self.assertIn('repos/$GH_REPO/releases/latest', verify_run)
        self.assertIn("scripts/release-rc.py check-newer", verify_run)
        self.assertIn('repos/$GH_REPO/commits/refs/tags/$RC_TAG', verify_run)
        self.assertNotIn('repos/$GH_REPO/commits/$RC_TAG', verify_run)
        self.assertIn("scripts/release-rc.py verify-checksums", verify_run)
        self.assertIn('meta.get("prerelease") is not True', verify_run)
        self.assertIn('meta.get("draft") is not False', verify_run)
        self.assertIn("pkg/proto/version.blood", verify_run)
        self.assertIn("packaging/linux/install.sh", verify_run)
        self.assertIn("compare/${RC_COMMIT}...main", verify_run)
        for forbidden_build in ("tools/blood", "stage-bundle", "build-appimage", "ISCC", "codesign"):
            self.assertNotIn(forbidden_build, raw, f"promote-release.yml must never rebuild ({forbidden_build})")

        # 5. sign-manifest verifies upstream digests BEFORE signing latest.json for channel=stable.
        self.assertIn("verify-rc", self._needs_set(sign_job))
        sign_run = self._job_run(sign_job)
        self.assertIn("needs.verify-rc.outputs.linux_tar_sha256", sign_text)
        self.assertIn("needs.verify-rc.outputs.linux_appimage_sha256", sign_text)
        self.assertIn("needs.verify-rc.outputs.notes_sha256", sign_text)
        self.assertIn("latest_sha256", sign_job["outputs"])
        idx_tar_check = sign_run.index('"$actual_tar" == "$EXPECTED_TAR_SHA"')
        idx_sign_cmd = sign_run.index("scripts/sign-update-manifest.py build")
        self.assertLess(idx_tar_check, idx_sign_cmd)
        self.assertIn("--channel stable", sign_run)
        self.assertIn("--require-signature", sign_run)
        self.assertIn("-o release/latest.json", sign_run)

        # 6. publish-stable re-verifies every RC asset + tag/downgrade guards + latest.json signature and publishes --latest.
        pub_job = jobs["publish-stable"]
        self.assertEqual(self._needs_set(pub_job), {"verify-rc", "sign-manifest"})
        pub_text = self._job_text(pub_job)
        pub_run = self._job_run(pub_job)
        for expected_out in (
            "needs.verify-rc.outputs.linux_tar_sha256",
            "needs.verify-rc.outputs.linux_appimage_sha256",
            "needs.verify-rc.outputs.macos_archive_sha256",
            "needs.verify-rc.outputs.macos_dmg_sha256",
            "needs.verify-rc.outputs.windows_zip_sha256",
            "needs.verify-rc.outputs.windows_installer_sha256",
            "needs.verify-rc.outputs.install_sh_sha256",
            "needs.verify-rc.outputs.licenses_manifest_sha256",
            "needs.verify-rc.outputs.ffmpeg_info_sha256",
            "needs.verify-rc.outputs.sums_sha256",
            "needs.verify-rc.outputs.notes_sha256",
            "needs.sign-manifest.outputs.latest_sha256",
        ):
            self.assertIn(expected_out, pub_text)
        self.assertIn('repos/$GH_REPO/git/ref/tags/v$VERSION', pub_run)
        self.assertIn('repos/$GH_REPO/releases/latest', pub_run)
        self.assertIn("scripts/release-rc.py check-newer", pub_run)
        self.assertIn("scripts/sign-update-manifest.py verify", pub_run)
        self.assertIn('--public-key "$ZONDA_UPDATE_PUBLIC_KEYS"', pub_run)
        self.assertIn("scripts/release-rc.py expected-assets", pub_run)
        self.assertIn('"latest.json"', pub_run)
        self.assertIn('"${RELEASE_PATHS[@]}"', pub_run)
        self.assertIn("$EXPECTED_SUMS_SHA", pub_run)
        self.assertNotIn("release/*", pub_text)
        self.assertIn("--latest", pub_run)
        self.assertIn('--target "$RC_COMMIT"', pub_run)
        self.assertNotIn("--prerelease", pub_run)

    def test_release_bundle_runs_real_installed_bundle_e2e_on_all_three_oses(self):
        _, doc = self._load_workflow(RELEASE_WORKFLOW)
        jobs = doc["jobs"]

        # 1. Shared installed-bundle E2E script and its unit test exist.
        e2e_script = REPO / "packaging" / "verify-installed-bundle.py"
        self.assertTrue(e2e_script.is_file(), "missing packaging/verify-installed-bundle.py")
        self.assertTrue((REPO / "packaging" / "test_verify_installed_bundle.py").is_file())

        # 2. verify-linux runs E2E against extracted tarball binaries with clean LD_LIBRARY_PATH,
        #    passes pinned --expected-node-version, refuses system ffmpeg on PATH, and tests AppImage.
        for bjob in ("bundle-linux", "bundle-macos", "bundle-windows"):
            self.assertIn("pinned_node_version", jobs[bjob]["outputs"])
        linux_run = self._job_run(jobs["verify-linux"])
        self.assertIn("packaging/verify-installed-bundle.py", linux_run)
        self.assertIn("--clean-dyld", linux_run)
        self.assertIn('--expected-node-version "$EXPECTED_NODE_VERSION"', linux_run)
        self.assertIn("needs.bundle-linux.outputs.pinned_node_version", self._job_text(jobs["verify-linux"]))
        self.assertNotIn("--skip-network-node", linux_run)
        self.assertNotIn("--skip-ui-smoke", linux_run)
        self.assertIn("command -v ffmpeg", linux_run)
        self.assertIn("APPIMAGE_EXTRACT_AND_RUN=1", linux_run)

        # 3. verify-macos runs E2E against extracted Zonda.app/Contents/MacOS with clean DYLD_*
        #    and pinned --expected-node-version.
        macos_run = self._job_run(jobs["verify-macos"])
        self.assertIn("packaging/verify-installed-bundle.py", macos_run)
        self.assertIn('$app/Contents/MacOS', macos_run)
        self.assertIn("--clean-dyld", macos_run)
        self.assertIn('--expected-node-version "$EXPECTED_NODE_VERSION"', macos_run)
        self.assertIn("needs.bundle-macos.outputs.pinned_node_version", self._job_text(jobs["verify-macos"]))
        self.assertNotIn("--skip-network-node", macos_run)
        self.assertNotIn("--skip-ui-smoke", macos_run)

        # 4. verify-windows runs smoke-installer.ps1 WITH -RunE2E and -ExpectedNodeVersion
        #    (System32-only PATH E2E after silent Inno Setup install, before silent uninstall),
        #    while ci.yml omits -RunE2E so PR CI never depends on live nodejs.org downloads.
        win_run = self._job_run(jobs["verify-windows"])
        self.assertIn("-RunE2E", win_run)
        self.assertIn("-ExpectedNodeVersion $env:EXPECTED_NODE_VERSION", win_run)
        self.assertIn("needs.bundle-windows.outputs.pinned_node_version", self._job_text(jobs["verify-windows"]))
        smoke_ps1 = WIN_SMOKE_INSTALLER.read_text(encoding="utf-8")
        self.assertIn("verify-installed-bundle.py", smoke_ps1)
        self.assertIn("--system32-only-path", smoke_ps1)
        self.assertIn("--expected-node-version", smoke_ps1)

        import yaml

        ci_doc = yaml.safe_load(CI_WORKFLOW.read_text(encoding="utf-8"))
        ci_win_run = self._job_run(ci_doc["jobs"]["cross-platform-build"])
        self.assertNotIn("-RunE2E", ci_win_run)

        # 5. publish-rc remains gated on all three verify-* jobs succeeding.
        pub_if = str(jobs["publish-rc"].get("if", ""))
        for vjob in ("verify-linux", "verify-macos", "verify-windows"):
            self.assertIn(vjob, self._needs_set(jobs["publish-rc"]))
            self.assertIn(f"needs.{vjob}.result == 'success'", pub_if)


if __name__ == "__main__":
    unittest.main()
