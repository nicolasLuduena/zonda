#!/usr/bin/env python3
"""Tests scripts/release-changeset.py as it is run, on a small copy of the repository's layout."""

import pathlib
import shutil
import subprocess
import sys
import tempfile
import unittest

REPO = pathlib.Path(__file__).resolve().parent.parent
VERSION_FILE = "pkg/proto/version.blood"


class ReleaseChangeset(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = pathlib.Path(tmp.name)
        for folder in ("scripts", "pkg/proto", ".changesets"):
            (self.root / folder).mkdir(parents=True)
        shutil.copy(REPO / "scripts/release-changeset.py", self.root / "scripts")
        # The real file, so that a change to its form fails here and not in a release.
        shutil.copy(REPO / VERSION_FILE, self.root / VERSION_FILE)
        self.run_script("add", "--bump", "patch", "--slug", "first", "--summary", "Any text.")
        self.run_script("prepare", "--version", "1.2.3", "--date", "2026-01-01")

    def run_script(self, *args, code=0):
        done = subprocess.run(
            [sys.executable, "-B", self.root / "scripts/release-changeset.py", *args], capture_output=True, text=True
        )
        self.assertEqual(done.returncode, code, done.stdout + done.stderr)
        return done.stdout

    def test_version_is_the_one_the_programs_report(self):
        self.assertEqual(self.run_script("version"), "1.2.3\n")
        self.assertIn('\npub const VERSION: str = "1.2.3"\n', (self.root / VERSION_FILE).read_text())

    def test_prepare_takes_the_highest_bump_and_uses_up_the_changesets(self):
        self.run_script("add", "--bump", "patch", "--slug", "fix", "--summary", "Fixed a thing.")
        self.run_script("add", "--bump", "minor", "--slug", "feature", "--summary", "Added a thing.")
        before = (self.root / VERSION_FILE).read_text()
        self.assertIn("1.3.0 (minor bump from 2 changeset(s))", self.run_script("status"))
        self.run_script("prepare", "--date", "2026-01-02")
        self.assertEqual(self.run_script("version"), "1.3.0\n")
        self.assertEqual((self.root / VERSION_FILE).read_text(), before.replace("1.2.3", "1.3.0"))
        self.assertEqual(list((self.root / ".changesets").iterdir()), [])
        self.assertEqual(
            self.run_script("notes", "1.3.0"),
            "### Features\n\n- Added a thing.\n\n### Fixes & Improvements\n\n- Fixed a thing.\n",
        )

    def test_prepare_without_changesets_changes_nothing(self):
        self.run_script("prepare", code=1)
        self.assertEqual(self.run_script("version"), "1.2.3\n")

    def test_a_missing_version_is_an_error(self):
        (self.root / VERSION_FILE).write_text("namespace zonda.proto\n")
        self.run_script("version", code=1)
        self.run_script("add", "--bump", "patch", "--slug", "fix", "--summary", "Fixed a thing.")
        self.run_script("prepare", code=1)
        self.assertTrue((self.root / ".changesets/fix.md").exists())


if __name__ == "__main__":
    unittest.main()
