#!/usr/bin/env python3
"""Unit tests for tools/fetch-win-sdks.py: short-format COFF import library
regeneration via llvm-dlltool, .def synthesis via llvm-readobj --coff-exports,
stamp caching, and /DELAYLOAD: + MSYS2_ENV_CONV_EXCL environment generation."""

from __future__ import annotations

import hashlib
import importlib.util
import io
import os
import pathlib
import subprocess
import tempfile
import unittest
from unittest import mock

HERE = pathlib.Path(__file__).resolve().parent
SCRIPT = HERE / "fetch-win-sdks.py"

_spec = importlib.util.spec_from_file_location("zonda_fetch_win_sdks_test", str(SCRIPT))
assert _spec is not None and _spec.loader is not None
win_sdks = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(win_sdks)


SAMPLE_COFF_EXPORTS = """\
File: avcodec-63.dll
Format: COFF-x86-64
Arch: x86_64
AddressSize: 64bit
Export {
  Ordinal: 1
  Name: avcodec_version
  RVA: 0x1010
}
Export {
  Ordinal: 2
  Name:
  RVA: 0x1020
}
Export {
  Ordinal: 3
  Name: avcodec_configuration
  RVA: 0x1030
}
Export {
  Ordinal: 4
  Name: avcodec_version
  RVA: 0x1040
}
Export {
  Ordinal: 5
  Name: avcodec_license
  ForwardedTo: other.avcodec_license
}
"""


class FetchWinSdksTests(unittest.TestCase):
    def setUp(self) -> None:
        td = tempfile.TemporaryDirectory(prefix="zonda-fetch-win-sdks-")
        self.addCleanup(td.cleanup)
        self.tmp = pathlib.Path(td.name)

    def _make_fake_ffmpeg_dir(self, *, with_defs: bool) -> pathlib.Path:
        ff = self.tmp / "ffmpeg-9.1-win64-lgpl-shared"
        (ff / "bin").mkdir(parents=True)
        (ff / "lib").mkdir(parents=True)
        (ff / "include" / "libavcodec").mkdir(parents=True)
        (ff / "LICENSE.txt").write_text("GNU LESSER GENERAL PUBLIC LICENSE\n", encoding="utf-8")
        (ff / ".sha256").write_text(f"{win_sdks.FFMPEG_SHA256}\n", encoding="utf-8")
        dll_map = {
            "avcodec": "avcodec-63.dll",
            "avformat": "avformat-63.dll",
            "avutil": "avutil-61.dll",
            "swscale": "swscale-10.dll",
            "swresample": "swresample-7.dll",
        }
        for base, dll_name in dll_map.items():
            (ff / "bin" / dll_name).write_bytes(b"MZ-fake-dll")
            # Pre-seed stale GNU long-format .lib that must be overwritten.
            (ff / "lib" / f"{base}.lib").write_bytes(b"stale-gnu-long-lib")
            if with_defs:
                stem = pathlib.Path(dll_name).stem
                (ff / "lib" / f"{stem}.def").write_text(
                    f"EXPORTS\n    {base}_version\n", encoding="utf-8"
                )
        return ff

    def _make_fake_curl_dir(
        self, *, with_def: bool, dir_name: str | None = None
    ) -> pathlib.Path:
        curl = self.tmp / (dir_name or f"curl-{win_sdks.CURL_VERSION}-win64")
        (curl / "bin").mkdir(parents=True)
        (curl / "lib").mkdir(parents=True)
        (curl / "include" / "curl").mkdir(parents=True)
        (curl / "include" / "curl" / "curl.h").write_text("/* curl */\n", encoding="utf-8")
        (curl / ".sha256").write_text(f"{win_sdks.CURL_SHA256}\n", encoding="utf-8")
        (curl / "bin" / "libcurl-x64.dll").write_bytes(b"MZ-fake-curl-dll")
        pem = b"-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----\n"
        (curl / "bin" / win_sdks.CURL_CA_BUNDLE_NAME).write_bytes(pem)
        (curl / "bin" / ".curl-ca-bundle.sha256").write_text(
            f"{hashlib.sha256(pem).hexdigest()}\n", encoding="utf-8"
        )
        if with_def:
            (curl / "bin" / "libcurl-x64.def").write_text(
                "EXPORTS\n    curl_easy_init\n", encoding="utf-8"
            )
        return curl

    def test_parse_coff_exports_extracts_unique_named_symbols(self) -> None:
        syms = win_sdks.parse_coff_exports(SAMPLE_COFF_EXPORTS)
        self.assertEqual(syms, ["avcodec_version", "avcodec_configuration", "avcodec_license"])
        self.assertEqual(win_sdks.parse_coff_exports("File: empty.dll\n"), [])

    def test_generate_def_from_dll_writes_library_and_exports(self) -> None:
        dll = self.tmp / "avcodec-63.dll"
        dll.write_bytes(b"MZ")
        def_out = self.tmp / "out" / "avcodec-63.def"
        fake_readobj = self.tmp / "llvm-readobj"
        fake_readobj.write_bytes(b"")

        def fake_run(cmd, capture_output=True, text=True, timeout=None):
            self.assertEqual(cmd, [str(fake_readobj), "--coff-exports", str(dll)])
            self.assertEqual(timeout, 60)
            return subprocess.CompletedProcess(cmd, 0, stdout=SAMPLE_COFF_EXPORTS, stderr="")

        with mock.patch.object(win_sdks.subprocess, "run", side_effect=fake_run):
            win_sdks.generate_def_from_dll(dll, def_out, readobj=fake_readobj)

        text = def_out.read_text(encoding="utf-8")
        self.assertEqual(
            text,
            "LIBRARY avcodec-63.dll\nEXPORTS\n  avcodec_version\n  avcodec_configuration\n  avcodec_license\n",
        )

    def test_generate_def_from_dll_fails_closed_on_empty_exports(self) -> None:
        dll = self.tmp / "empty.dll"
        dll.write_bytes(b"MZ")
        fake_readobj = self.tmp / "llvm-readobj"
        fake_readobj.write_bytes(b"")
        with (
            mock.patch.object(
                win_sdks.subprocess,
                "run",
                return_value=subprocess.CompletedProcess([], 0, stdout="File: empty.dll\n", stderr=""),
            ),
            mock.patch("sys.stderr", io.StringIO()),
        ):
            with self.assertRaises(SystemExit) as cm:
                win_sdks.generate_def_from_dll(dll, self.tmp / "empty.def", readobj=fake_readobj)
            self.assertEqual(cm.exception.code, 1)

    def test_ensure_ffmpeg_import_libs_uses_shipped_defs_and_stamps(self) -> None:
        ff = self._make_fake_ffmpeg_dir(with_defs=True)
        fake_dlltool = self.tmp / "llvm-dlltool"
        fake_dlltool.write_bytes(b"")
        invocations: list[list[str]] = []

        def fake_run(cmd, capture_output=True, text=True, timeout=None):
            self.assertEqual(timeout, 60)
            invocations.append(list(cmd))
            out_idx = cmd.index("-l") + 1
            pathlib.Path(cmd[out_idx]).write_bytes(b"!<arch>\nshort-import-lib")
            return subprocess.CompletedProcess(cmd, 0, stdout="", stderr="")

        with (
            mock.patch.object(win_sdks, "find_dlltool", return_value=fake_dlltool),
            mock.patch.object(win_sdks.subprocess, "run", side_effect=fake_run),
        ):
            libs = win_sdks.ensure_ffmpeg_import_libs(ff)
            self.assertEqual(set(libs.keys()), set(win_sdks.REQUIRED_FFMPEG_BASES))
            self.assertEqual(len(invocations), 5)
            for cmd in invocations:
                self.assertEqual(cmd[0], str(fake_dlltool))
                self.assertEqual(cmd[1:3], ["-m", "i386:x86-64"])
                self.assertEqual(cmd[3], "-D")
                self.assertTrue(cmd[4].endswith(".dll"))
                self.assertEqual(cmd[5], "-d")
                self.assertTrue(cmd[6].endswith(".def"))
            for base, lib_path in libs.items():
                self.assertEqual(lib_path.read_bytes(), b"!<arch>\nshort-import-lib")
            self.assertTrue((ff / ".shortlib.stamp").is_file())

            # Second call hits stamp cache and invokes llvm-dlltool 0 times.
            invocations.clear()
            libs2 = win_sdks.ensure_ffmpeg_import_libs(ff)
            self.assertEqual(libs2, libs)
            self.assertEqual(invocations, [])

            # Upgrading a DLL SONAME (avcodec-63.dll -> avcodec-64.dll) without changing .sha256
            # must invalidate .shortlib.stamp and regenerate avcodec.lib with -D avcodec-64.dll.
            (ff / "bin" / "avcodec-63.dll").unlink()
            (ff / "lib" / "avcodec-63.def").unlink()
            (ff / "bin" / "avcodec-64.dll").write_bytes(b"MZ-fake-dll-64")
            (ff / "lib" / "avcodec-64.def").write_text("EXPORTS\n    avcodec_version\n", encoding="utf-8")
            win_sdks.ensure_ffmpeg_import_libs(ff)
            self.assertEqual(len(invocations), 5)
            dll_args = [cmd[cmd.index("-D") + 1] for cmd in invocations]
            self.assertIn("avcodec-64.dll", dll_args)
            self.assertNotIn("avcodec-63.dll", dll_args)

    def test_ensure_ffmpeg_import_libs_synthesizes_defs_via_readobj_when_missing(self) -> None:
        ff = self._make_fake_ffmpeg_dir(with_defs=False)
        fake_dlltool = self.tmp / "llvm-dlltool"
        fake_readobj = self.tmp / "llvm-readobj"
        fake_dlltool.write_bytes(b"")
        fake_readobj.write_bytes(b"")
        readobj_calls: list[str] = []
        dlltool_calls: list[str] = []

        def fake_run(cmd, capture_output=True, text=True, timeout=None):
            self.assertEqual(timeout, 60)
            if cmd[0] == str(fake_readobj):
                self.assertEqual(cmd[1], "--coff-exports")
                dll_name = pathlib.Path(cmd[2]).name
                readobj_calls.append(dll_name)
                sym = dll_name.split("-")[0] + "_version"
                return subprocess.CompletedProcess(
                    cmd, 0, stdout=f"Export {{\n  Ordinal: 1\n  Name: {sym}\n}}\n", stderr=""
                )
            if cmd[0] == str(fake_dlltool):
                dll_name = cmd[cmd.index("-D") + 1]
                def_file = pathlib.Path(cmd[cmd.index("-d") + 1])
                self.assertIn(f"LIBRARY {dll_name}", def_file.read_text(encoding="utf-8"))
                dlltool_calls.append(dll_name)
                pathlib.Path(cmd[cmd.index("-l") + 1]).write_bytes(b"!<arch>\nfrom-readobj")
                return subprocess.CompletedProcess(cmd, 0, stdout="", stderr="")
            raise AssertionError(f"unexpected subprocess command: {cmd}")

        with (
            mock.patch.object(win_sdks, "find_dlltool", return_value=fake_dlltool),
            mock.patch.object(win_sdks, "find_readobj", return_value=fake_readobj),
            mock.patch.object(win_sdks.subprocess, "run", side_effect=fake_run),
        ):
            libs = win_sdks.ensure_ffmpeg_import_libs(ff)

        self.assertEqual(len(readobj_calls), 5)
        self.assertEqual(sorted(dlltool_calls), sorted(readobj_calls))
        for lib_path in libs.values():
            self.assertEqual(lib_path.read_bytes(), b"!<arch>\nfrom-readobj")

    def test_ensure_libcurl_import_lib_supports_shipped_def_and_readobj_fallback(self) -> None:
        fake_dlltool = self.tmp / "llvm-dlltool"
        fake_readobj = self.tmp / "llvm-readobj"
        fake_dlltool.write_bytes(b"")
        fake_readobj.write_bytes(b"")

        for with_def in (True, False):
            with self.subTest(with_def=with_def):
                curl_dir = self._make_fake_curl_dir(
                    with_def=with_def,
                    dir_name="curl-with-def" if with_def else "curl-no-def",
                )
                seen_readobj = []

                def fake_run(cmd, capture_output=True, text=True, timeout=None):
                    self.assertEqual(timeout, 60)
                    if cmd[0] == str(fake_readobj):
                        seen_readobj.append(cmd)
                        return subprocess.CompletedProcess(
                            cmd,
                            0,
                            stdout="Export {\n  Ordinal: 1\n  Name: curl_easy_init\n}\n",
                            stderr="",
                        )
                    self.assertEqual(cmd[cmd.index("-D") + 1], "libcurl-x64.dll")
                    pathlib.Path(cmd[cmd.index("-l") + 1]).write_bytes(b"!<arch>\nlibcurl-short")
                    return subprocess.CompletedProcess(cmd, 0, stdout="", stderr="")

                with (
                    mock.patch.object(win_sdks, "find_dlltool", return_value=fake_dlltool),
                    mock.patch.object(win_sdks, "find_readobj", return_value=fake_readobj),
                    mock.patch.object(win_sdks.subprocess, "run", side_effect=fake_run),
                ):
                    lib_path = win_sdks.ensure_libcurl_import_lib(curl_dir)

                self.assertEqual(lib_path.read_bytes(), b"!<arch>\nlibcurl-short")
                self.assertEqual(len(seen_readobj), 0 if with_def else 1)

    def test_ensure_curl_ca_bundle_downloads_verifies_caches_and_rejects_invalid_pem(self) -> None:
        curl_dir = self.tmp / "curl-ca-test"
        (curl_dir / "bin").mkdir(parents=True)
        valid_pem = b"-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----\n"
        valid_sha = hashlib.sha256(valid_pem).hexdigest()
        dl_calls: list[tuple[str, str]] = []

        def fake_dl(url, dest, expected_sha256, *, timeout=120, user_agent=""):
            dl_calls.append((url, expected_sha256))
            dest.write_bytes(valid_pem)

        with (
            mock.patch.object(win_sdks, "CURL_CA_BUNDLE_SHA256", valid_sha),
            mock.patch.object(win_sdks.blood, "download_file", side_effect=fake_dl),
            mock.patch("sys.stderr", io.StringIO()),
        ):
            bundle_path = win_sdks.ensure_curl_ca_bundle(curl_dir)
            self.assertEqual(bundle_path, curl_dir / "bin" / win_sdks.CURL_CA_BUNDLE_NAME)
            self.assertEqual(bundle_path.read_bytes(), valid_pem)
            self.assertEqual(len(dl_calls), 1)
            self.assertEqual(dl_calls[0], (win_sdks.CURL_CA_BUNDLE_URL, valid_sha))

            # Second call verifies SHA-256 and hits cache without re-downloading.
            bundle_path2 = win_sdks.ensure_curl_ca_bundle(curl_dir)
            self.assertEqual(bundle_path2, bundle_path)
            self.assertEqual(len(dl_calls), 1)

            # Corrupted/tampered bundle is re-downloaded even when .curl-ca-bundle.sha256 still matches.
            bundle_path.write_bytes(b"-----BEGIN CERTIFICATE-----\nEVIL\n-----END CERTIFICATE-----\n")
            bundle_path3 = win_sdks.ensure_curl_ca_bundle(curl_dir)
            self.assertEqual(bundle_path3.read_bytes(), valid_pem)
            self.assertEqual(len(dl_calls), 2)

            # Symlink at bundle_out is rejected and atomically replaced even if target SHA-256 matches.
            external_copy = self.tmp / "external-ca.crt"
            external_copy.write_bytes(valid_pem)
            bundle_path.unlink()
            bundle_path.symlink_to(external_copy)
            self.assertTrue(bundle_path.is_symlink())
            bundle_path4 = win_sdks.ensure_curl_ca_bundle(curl_dir)
            self.assertFalse(bundle_path4.is_symlink())
            self.assertEqual(bundle_path4.read_bytes(), valid_pem)
            self.assertEqual(len(dl_calls), 3)

        # Non-PEM payload fails closed without leaving a bundle or stamp behind.
        bad_dir = self.tmp / "curl-ca-bad"
        (bad_dir / "bin").mkdir(parents=True)

        def fake_bad_dl(url, dest, expected_sha256, *, timeout=120, user_agent=""):
            dest.write_bytes(b"not a certificate bundle")

        with (
            mock.patch.object(win_sdks.blood, "download_file", side_effect=fake_bad_dl),
            mock.patch("sys.stderr", io.StringIO()),
        ):
            with self.assertRaises(SystemExit) as cm:
                win_sdks.ensure_curl_ca_bundle(bad_dir)
            self.assertEqual(cm.exception.code, 1)
        self.assertFalse((bad_dir / "bin" / win_sdks.CURL_CA_BUNDLE_NAME).exists())
        self.assertFalse((bad_dir / "bin" / ".curl-ca-bundle.sha256").exists())

        # Oversized payload (> MAX_CURL_CA_BUNDLE_BYTES) fails closed before reading into memory.
        big_dir = self.tmp / "curl-ca-big"
        (big_dir / "bin").mkdir(parents=True)

        def fake_big_dl(url, dest, expected_sha256, *, timeout=120, user_agent=""):
            dest.write_bytes(b"A" * (win_sdks.MAX_CURL_CA_BUNDLE_BYTES + 1))

        with (
            mock.patch.object(win_sdks.blood, "download_file", side_effect=fake_big_dl),
            mock.patch("sys.stderr", io.StringIO()),
        ):
            with self.assertRaises(SystemExit) as cm:
                win_sdks.ensure_curl_ca_bundle(big_dir)
            self.assertEqual(cm.exception.code, 1)
        self.assertFalse((big_dir / "bin" / win_sdks.CURL_CA_BUNDLE_NAME).exists())

    def test_delayload_env_helpers_and_github_env_export(self) -> None:
        self.assertEqual(
            win_sdks.merge_link_flags(
                "/DEBUG /DELAYLOAD:avcodec-63.dll",
                ["/DELAYLOAD:AVCODEC-63.DLL", "/DELAYLOAD:avformat-63.dll", "/DEFAULTLIB:delayimp.lib"],
            ),
            "/DEBUG /DELAYLOAD:avcodec-63.dll /DELAYLOAD:avformat-63.dll /DEFAULTLIB:delayimp.lib",
        )
        self.assertEqual(win_sdks.merge_msys2_env_conv_excl(""), "LINK;_LINK_")
        self.assertEqual(win_sdks.merge_msys2_env_conv_excl("FOO;LINK"), "FOO;LINK;_LINK_")
        self.assertEqual(win_sdks.merge_msys2_env_conv_excl("*"), "*")

        cache_dir = self.tmp / "cache"
        sdk_root = cache_dir / "win-sdks"
        sdk_root.mkdir(parents=True)
        ff = self._make_fake_ffmpeg_dir(with_defs=True)
        ff_dest = sdk_root / "ffmpeg-9.1-win64-lgpl-shared"
        ff.rename(ff_dest)
        curl = self._make_fake_curl_dir(with_def=True)
        curl_dest = sdk_root / f"curl-{win_sdks.CURL_VERSION}-win64"
        curl.rename(curl_dest)

        fake_dlltool = self.tmp / "llvm-dlltool"
        fake_dlltool.write_bytes(b"")
        gh_env = self.tmp / "github.env"

        def fake_run(cmd, capture_output=True, text=True, timeout=None):
            self.assertEqual(timeout, 60)
            pathlib.Path(cmd[cmd.index("-l") + 1]).write_bytes(b"!<arch>\nshort")
            return subprocess.CompletedProcess(cmd, 0, stdout="", stderr="")

        env_patch = {
            "GITHUB_ENV": str(gh_env),
            "LINK": "/INCREMENTAL:NO",
            "MSYS2_ENV_CONV_EXCL": "CUSTOM_VAR",
        }
        fake_pem_sha = (curl_dest / "bin" / ".curl-ca-bundle.sha256").read_text(encoding="utf-8").strip()
        with (
            mock.patch.dict(os.environ, env_patch, clear=False),
            mock.patch.object(win_sdks, "CURL_CA_BUNDLE_SHA256", fake_pem_sha),
            mock.patch.object(win_sdks, "find_dlltool", return_value=fake_dlltool),
            mock.patch.object(win_sdks.subprocess, "run", side_effect=fake_run),
            mock.patch("sys.stderr", io.StringIO()),
        ):
            rc = win_sdks.main(["--cache-dir", str(cache_dir), "--github-env"])
        self.assertEqual(rc, 0)

        exported = dict(
            line.split("=", 1) for line in gh_env.read_text(encoding="utf-8").splitlines() if "=" in line
        )
        self.assertEqual(
            exported["ZONDA_CURL_CA_BUNDLE"],
            str(curl_dest / "bin" / win_sdks.CURL_CA_BUNDLE_NAME),
        )
        self.assertEqual(
            exported["ZONDA_WIN_DELAYLOAD_DLLS"],
            "avcodec-63.dll,avformat-63.dll,avutil-61.dll,swscale-10.dll,swresample-7.dll,libcurl-x64.dll",
        )
        self.assertEqual(
            exported["ZONDA_WIN_DELAYLOAD_FLAGS"],
            "/DELAYLOAD:avcodec-63.dll /DELAYLOAD:avformat-63.dll /DELAYLOAD:avutil-61.dll "
            "/DELAYLOAD:swscale-10.dll /DELAYLOAD:swresample-7.dll /DELAYLOAD:libcurl-x64.dll "
            "/DEFAULTLIB:delayimp.lib",
        )
        self.assertTrue(exported["LINK"].startswith("/INCREMENTAL:NO /DELAYLOAD:avcodec-63.dll"))
        self.assertIn("/DEFAULTLIB:delayimp.lib", exported["LINK"])
        self.assertEqual(exported["MSYS2_ENV_CONV_EXCL"], "CUSTOM_VAR;LINK;_LINK_")


if __name__ == "__main__":
    unittest.main()
