#!/usr/bin/env python3
"""Unit tests for tools/blood.py (HarfBuzz build parity and pure-Python unified diff patching)."""

from __future__ import annotations

import difflib
import hashlib
import importlib.util
import io
import pathlib
import re
import shlex
import stat
import sys
import tarfile
import tempfile
import unittest
from unittest import mock

sys.dont_write_bytecode = True
HERE = pathlib.Path(__file__).resolve().parent


def _load_blood_py():
    spec = importlib.util.spec_from_file_location("zonda_blood_py", str(HERE / "blood.py"))
    assert spec is not None and spec.loader is not None
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def _make_fake_harfbuzz_tarball(dest: pathlib.Path, version: str) -> None:
    """Create a tiny harfbuzz-<version>.tar.xz archive suitable for ensure_harfbuzz()."""
    with tarfile.open(dest, "w:xz") as tf:
        files = {
            f"harfbuzz-{version}/src/hb-common.h": (
                b"/* header */\n"
                b"HB_EXTERN void\n"
                b"hb_buffer_create (void);\n"
                b"hb_shape (void);\n"
            ),
            f"harfbuzz-{version}/src/harfbuzz.cc": (
                b"// source\n"
                b"int dummy(void) { return 0; }\n"
            ),
        }
        for name, data in files.items():
            ti = tarfile.TarInfo(name)
            ti.size = len(data)
            tf.addfile(ti, io.BytesIO(data))


class BloodPyHarfBuzzTests(unittest.TestCase):
    def test_harfbuzz_build_matches_fetch_harfbuzz_and_passes_file_prefix_map(self) -> None:
        blood_py = _load_blood_py()
        fetch_hb = (HERE / "fetch-harfbuzz").read_text(encoding="utf-8")
        m = re.search(r"^BUILD=(.+)$", fetch_hb, re.MULTILINE)
        self.assertIsNotNone(m, "fetch-harfbuzz must define BUILD=...")
        expected_build = m.group(1).strip()

        with tempfile.TemporaryDirectory(prefix="zonda-test-hb-") as td:
            tmp = pathlib.Path(td)
            repo = tmp / "repo"
            cache = tmp / "cache"
            (repo / "tools").mkdir(parents=True)
            (repo / "apps" / "text" / "lib").mkdir(parents=True)

            # Minimal valid unified patch targeting src/harfbuzz.cc.
            patch_path = repo / "tools" / "fetch-harfbuzz.patch"
            patch_path.write_text(
                "--- a/src/harfbuzz.cc\n"
                "+++ b/src/harfbuzz.cc\n"
                "@@ -1,2 +1,2 @@\n"
                " // source\n"
                "-int dummy(void) { return 0; }\n"
                "+int dummy(void) { return 1; }\n",
                encoding="utf-8",
            )

            # Fake clang script records its full argv and produces a dummy object file.
            cc_log = tmp / "clang.args"
            fake_clang = tmp / "fake-clang"
            fake_clang.write_text(
                "#!/bin/sh\n"
                f"printf '%s\\n' \"$@\" > {shlex.quote(str(cc_log))}\n"
                "out=''\n"
                "while [ $# -gt 0 ]; do\n"
                "  if [ \"$1\" = '-o' ]; then out=\"$2\"; shift 2; continue; fi\n"
                "  shift\n"
                "done\n"
                "printf 'FAKEOBJ' > \"$out\"\n",
                encoding="utf-8",
            )
            fake_clang.chmod(fake_clang.stat().st_mode | stat.S_IXUSR)

            def fake_download(_url: str, dest: pathlib.Path, _sha: str) -> None:
                _make_fake_harfbuzz_tarball(dest, blood_py.HARFBUZZ_VERSION)

            with mock.patch.object(blood_py, "download_file", side_effect=fake_download):
                blood_py.ensure_harfbuzz(repo, cache, fake_clang, "linux", "x86_64", {})

            # 1) Stamp and cache key must match fetch-harfbuzz's BUILD value so Linux x86_64 never mismatches.
            patch_sha = hashlib.sha256(patch_path.read_bytes()).hexdigest()[:12]
            expected_key = f"{expected_build}-{patch_sha}"
            stamp_text = (repo / "apps" / "text" / "lib" / ".harfbuzz.stamp").read_text(encoding="utf-8")
            self.assertTrue(
                stamp_text.startswith(expected_key + " "),
                f"expected stamp key {expected_key!r}, got {stamp_text!r}",
            )
            self.assertTrue(
                (cache / f"harfbuzz-{expected_key}.a").is_file(),
                f"expected cached archive harfbuzz-{expected_key}.a",
            )

            # 2) Clang invocation must include -ffile-prefix-map=<hb_dir>=harfbuzz-<VERSION>.
            cc_args = cc_log.read_text(encoding="utf-8").splitlines()
            prefix_flags = [a for a in cc_args if a.startswith("-ffile-prefix-map=")]
            self.assertEqual(len(prefix_flags), 1, f"expected -ffile-prefix-map flag in {cc_args!r}")
            self.assertTrue(
                prefix_flags[0].endswith(f"/hb=harfbuzz-{blood_py.HARFBUZZ_VERSION}"),
                f"unexpected -ffile-prefix-map value: {prefix_flags[0]!r}",
            )


class BloodPyApplyPatchTests(unittest.TestCase):
    def _run_unified_diff_roundtrip(self, orig_lines: list[str], want_lines: list[str], *, context: int = 0) -> None:
        blood_py = _load_blood_py()
        diff_text = "".join(
            difflib.unified_diff(
                orig_lines,
                want_lines,
                fromfile="a/sample.txt",
                tofile="b/sample.txt",
                n=context,
            )
        )
        self.assertTrue(diff_text, "test setup must produce a non-empty diff")
        with tempfile.TemporaryDirectory(prefix="zonda-test-patch-") as td:
            root = pathlib.Path(td)
            target = root / "sample.txt"
            patch_file = root / "change.patch"
            target.write_text("".join(orig_lines), encoding="utf-8")
            patch_file.write_text(diff_text, encoding="utf-8")
            blood_py._apply_patch(root, patch_file)
            got = target.read_text(encoding="utf-8")
            self.assertEqual(got, "".join(want_lines), f"diff was:\n{diff_text}")

    def test_pure_insertion_after_middle_line_with_zero_context(self) -> None:
        # difflib emits `@@ -2,0 +3 @@` to insert after 1-based line 2 ("line2\n").
        self._run_unified_diff_roundtrip(
            ["line1\n", "line2\n", "line3\n"],
            ["line1\n", "line2\n", "inserted\n", "line3\n"],
            context=0,
        )

    def test_pure_insertion_at_start_and_end_of_file(self) -> None:
        self._run_unified_diff_roundtrip(
            ["a\n", "b\n"],
            ["head\n", "a\n", "b\n"],
            context=0,
        )
        self._run_unified_diff_roundtrip(
            ["a\n", "b\n"],
            ["a\n", "b\n", "tail1\n", "tail2\n"],
            context=0,
        )

    def test_multiple_hunks_with_deletion_and_pure_insertion(self) -> None:
        self._run_unified_diff_roundtrip(
            ["l1\n", "l2\n", "l3\n", "l4\n", "l5\n"],
            ["l2\n", "l3\n", "added_after_3\n", "l4\n", "l5\n", "added_at_end\n"],
            context=0,
        )

    def test_pure_insertion_into_empty_file_preserves_trailing_newline(self) -> None:
        blood_py = _load_blood_py()
        with tempfile.TemporaryDirectory(prefix="zonda-test-patch-empty-") as td:
            root = pathlib.Path(td)
            target = root / "empty.txt"
            patch_file = root / "empty.patch"
            target.write_bytes(b"")
            patch_file.write_text(
                "--- a/empty.txt\n"
                "+++ b/empty.txt\n"
                "@@ -0,0 +1,2 @@\n"
                "+alpha\n"
                "+beta\n",
                encoding="utf-8",
            )
            blood_py._apply_patch(root, patch_file)
            self.assertEqual(target.read_bytes(), b"alpha\nbeta\n")

    def test_patch_adding_or_removing_trailing_newline(self) -> None:
        blood_py = _load_blood_py()
        with tempfile.TemporaryDirectory(prefix="zonda-test-patch-nl-") as td:
            root = pathlib.Path(td)
            target = root / "nl.txt"
            patch_file = root / "nl.patch"

            # Add trailing newline to a file lacking one.
            target.write_bytes(b"first\nsecond")
            patch_file.write_text(
                "--- a/nl.txt\n"
                "+++ b/nl.txt\n"
                "@@ -2 +2 @@\n"
                "-second\n"
                "\\ No newline at end of file\n"
                "+second\n",
                encoding="utf-8",
            )
            blood_py._apply_patch(root, patch_file)
            self.assertEqual(target.read_bytes(), b"first\nsecond\n")

            # Remove trailing newline from a file having one.
            patch_file.write_text(
                "--- a/nl.txt\n"
                "+++ b/nl.txt\n"
                "@@ -2 +2 @@\n"
                "-second\n"
                "+second\n"
                "\\ No newline at end of file\n",
                encoding="utf-8",
            )
            blood_py._apply_patch(root, patch_file)
            self.assertEqual(target.read_bytes(), b"first\nsecond")


if __name__ == "__main__":
    unittest.main()
