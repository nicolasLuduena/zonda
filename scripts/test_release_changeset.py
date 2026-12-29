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
        self.assertNotIn("Traceback", done.stderr)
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

    def test_a_failed_prepare_changes_nothing(self):
        self.run_script("add", "--bump", "patch", "--slug", "fix", "--summary", "Fixed a thing.")
        with (self.root / "CHANGELOG.md").open("a") as changelog:
            changelog.write("\n## [2.0.0] - 2026-01-01\n")
        before = (self.root / VERSION_FILE).read_text()
        self.run_script("prepare", "--version", "2.0.0", code=1)
        self.assertEqual((self.root / VERSION_FILE).read_text(), before)
        self.assertTrue((self.root / ".changesets/fix.md").exists())

    def test_a_version_file_without_exactly_one_good_version_is_an_error(self):
        self.run_script("add", "--bump", "patch", "--slug", "fix", "--summary", "Fixed a thing.")
        line = 'pub const VERSION: str = "%s"\n'
        for text in ("", line % "../../evil", line % "1.2", line % "1.2.3\n", line % "1.2.3" + line % "1.2.4"):
            with self.subTest(text):
                (self.root / VERSION_FILE).write_text("namespace zonda.proto\n" + text)
                self.run_script("version", code=1)
                self.run_script("prepare", "--version", "3.0.0", code=1)
                self.assertTrue((self.root / ".changesets/fix.md").exists())
        (self.root / VERSION_FILE).unlink()
        self.run_script("version", code=1)

    def test_pending_counts_what_prepare_would_use(self):
        self.assertEqual(self.run_script("pending"), "0\n")
        (self.root / ".changesets/README.md").write_text("Not one.\n")
        (self.root / ".changesets/old").mkdir()
        (self.root / ".changesets/old/fix.md").write_text("Not one either.\n")
        self.run_script("add", "--bump", "patch", "--slug", "fix", "--summary", "Fixed a thing.")
        self.assertEqual(self.run_script("pending"), "1\n")

    def test_a_changeset_without_words_is_an_error(self):
        (self.root / ".changesets/fix.md").write_text("---\nbump: patch\n---\n\n---\n")
        self.run_script("status", code=1)

    def test_only_a_404_means_not_published(self):
        for reply, code, said in (("", 0, "yes\n"), ("gh: Not Found (HTTP 404)", 0, "no\n"), ("gh: Bad Gateway (HTTP 502)", 1, "")):
            with self.subTest(reply):
                gh = self.root / "gh"
                gh.write_text(f'#!/bin/sh\n[ -z "{reply}" ] || {{ echo "{reply}" >&2; exit 1; }}\n')
                gh.chmod(0o755)
                env = {"PATH": f"{self.root}:/usr/bin:/bin", "GH_REPO": "o/r"}
                done = subprocess.run([REPO / "scripts/release-published", "1.2.3"], env=env, capture_output=True, text=True)
                self.assertEqual((done.returncode, done.stdout), (code, said), done.stderr)


class ReleaseRcTests(unittest.TestCase):
    SCRIPT = REPO / "scripts" / "release-rc.py"

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.tmp = pathlib.Path(tmp.name)

    def run_rc(self, *args, env=None, code=0):
        done = subprocess.run(
            [sys.executable, "-B", str(self.SCRIPT), *map(str, args)],
            env=env,
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(done.returncode, code, done.stdout + done.stderr)
        self.assertNotIn("Traceback", done.stderr)
        return done

    def _install_gh_stub(self, tags_json: str, releases_json: str, *, fail_status: int = 0) -> dict[str, str]:
        gh = self.tmp / "gh"
        (self.tmp / "tags.json").write_text(tags_json, encoding="utf-8")
        (self.tmp / "releases.json").write_text(releases_json, encoding="utf-8")
        gh.write_text(
            f"""#!/bin/sh
if [ "{fail_status}" != "0" ]; then
  echo "gh: Bad Gateway (HTTP 502)" >&2
  exit {fail_status}
fi
case "$*" in
  *matching-refs/tags/*) cat "{self.tmp / 'tags.json'}" ;;
  *releases*) cat "{self.tmp / 'releases.json'}" ;;
  *) echo "unexpected gh call: $*" >&2; exit 2 ;;
esac
""",
            encoding="utf-8",
        )
        gh.chmod(0o755)
        return {"PATH": f"{self.tmp}:/usr/bin:/bin", "GH_REPO": "nicolasLuduena/zonda"}

    def _make_rc_dir(self, version: str = "0.13.1") -> tuple[pathlib.Path, str, dict[str, str]]:
        import hashlib

        rc_dir = pathlib.Path(tempfile.mkdtemp(dir=self.tmp, prefix=f"rc-{version}-"))
        assets = [
            "FFMPEG-BUILD-INFO.txt",
            "LICENSES-MANIFEST.md",
            f"Zonda-{version}-arm64.dmg",
            f"Zonda-{version}-windows-x64-setup.exe",
            f"Zonda-{version}-x86_64.AppImage",
            "install-linux.sh",
            f"zonda-{version}-linux-x64.tar.zst",
            f"zonda-{version}-macos-arm64.tar.zst",
            f"zonda-{version}-windows-x64.zip",
        ]
        digests: dict[str, str] = {}
        lines: list[str] = []
        for name in sorted(assets):
            payload = f"payload-for-{name}\n".encode("utf-8")
            (rc_dir / name).write_bytes(payload)
            digest = hashlib.sha256(payload).hexdigest()
            digests[name] = digest
            lines.append(f"{digest}  {name}\n")
        sums_bytes = "".join(lines).encode("utf-8")
        (rc_dir / "SHA256SUMS.txt").write_bytes(sums_bytes)
        sums_sha = hashlib.sha256(sums_bytes).hexdigest()
        return rc_dir, sums_sha, digests

    def test_parse_tag_accepts_strict_rc_tags_and_rejects_malformed(self):
        self.assertEqual(self.run_rc("parse-tag", "v0.13.1-rc.1").stdout, "0.13.1\n")
        self.assertEqual(self.run_rc("parse-tag", "v1.0.0-rc.12").stdout, "1.0.0\n")
        for bad in (
            "v0.13.1",
            "0.13.1-rc.1",
            "v0.13.1-rc.0",
            "v0.13.1-rc.01",
            "v0.13.1-beta.1",
            "v01.2.3-rc.1",
            "v0.13.1-rc.1;id",
            "../v0.13.1-rc.1",
            "v0.13.1-rc.1\n",
            "v0.13.١-rc.1",
            "v0.13.1-rc.١",
        ):
            with self.subTest(bad=bad):
                self.run_rc("parse-tag", bad, code=2)

    def test_expected_assets_cli_returns_canonical_nine_assets_and_rejects_invalid_versions(self):
        out = self.run_rc("expected-assets", "0.13.1").stdout.splitlines()
        self.assertEqual(
            out,
            [
                "FFMPEG-BUILD-INFO.txt",
                "LICENSES-MANIFEST.md",
                "Zonda-0.13.1-arm64.dmg",
                "Zonda-0.13.1-windows-x64-setup.exe",
                "Zonda-0.13.1-x86_64.AppImage",
                "install-linux.sh",
                "zonda-0.13.1-linux-x64.tar.zst",
                "zonda-0.13.1-macos-arm64.tar.zst",
                "zonda-0.13.1-windows-x64.zip",
            ],
        )
        self.assertNotIn("latest.json", out)
        for bad in ("0.13.1-beta.1", "0.13.1-rc.1", "v0.13.1", "0.13.1\n", "0.13.١"):
            with self.subTest(bad=bad):
                self.run_rc("expected-assets", bad, code=2)

    def test_check_newer_enforces_strict_semver_monotonicity(self):
        for ver, latest in (
            ("0.13.1", "v0.13.0"),
            ("0.14.0", "v0.13.9"),
            ("1.0.0", "v0.99.99"),
            ("0.10.0", "v0.9.0"),
            ("0.13.1", "0.13.0"),
        ):
            with self.subTest(ver=ver, latest=latest):
                self.run_rc("check-newer", ver, latest, code=0)

        for ver, latest in (
            ("0.13.0", "v0.13.0"),
            ("0.12.0", "v0.13.0"),
            ("0.9.0", "v0.10.0"),
            ("0.13.0", "v1.0.0"),
        ):
            with self.subTest(downgrade_or_eq=(ver, latest)):
                self.run_rc("check-newer", ver, latest, code=1)

        for ver, latest in (
            ("v0.13.1", "v0.13.0"),
            ("0.13.1-rc.1", "v0.13.0"),
            ("0.13.1", "v0.13.0-rc.1"),
            ("0.13.1\n", "v0.13.0"),
            ("0.13.1", "v0.13.0\n"),
            ("0.13.١", "v0.13.0"),
            ("0.13.1", ""),
        ):
            with self.subTest(invalid=(ver, latest)):
                self.run_rc("check-newer", ver, latest, code=2)

    def test_has_rc_and_next_tag_use_numeric_max_and_fail_closed_on_api_errors(self):
        env_empty = self._install_gh_stub("[]", "[]")
        self.assertEqual(self.run_rc("has-rc", "0.13.1", env=env_empty).stdout, "no\n")
        self.assertEqual(self.run_rc("next-tag", "0.13.1", env=env_empty).stdout, "v0.13.1-rc.1\n")

        # Numeric max: rc.10 > rc.9; unrelated tags and rc.0 are ignored; both tags and releases are considered.
        env_many = self._install_gh_stub(
            '[{"ref":"refs/tags/v0.13.1-rc.1"},{"ref":"refs/tags/v0.13.1-rc.9"},{"ref":"refs/tags/v0.13.10-rc.99"}]',
            '[[{"tag_name":"v0.13.1-rc.10"},{"tag_name":"v0.13.1-rc.0"},{"tag_name":"v0.13.1-rc.foo"}]]',
        )
        self.assertEqual(self.run_rc("has-rc", "0.13.1", env=env_many).stdout, "yes\n")
        self.assertEqual(self.run_rc("next-tag", "0.13.1", env=env_many).stdout, "v0.13.1-rc.11\n")

        env_err = self._install_gh_stub("[]", "[]", fail_status=1)
        self.run_rc("has-rc", "0.13.1", env=env_err, code=1)
        self.run_rc("next-tag", "0.13.1", env=env_err, code=1)

        # Reject invalid, prerelease, trailing-newline, or Unicode-digit versions.
        env_clean = self._install_gh_stub("[]", "[]")
        for bad_ver in ("../evil", "0.13.1-rc.1", "0.13.1-beta.1", "v0.13.1", "0.13.1\n", "0.13.١"):
            with self.subTest(bad_ver=bad_ver):
                self.run_rc("next-tag", bad_ver, env=env_clean, code=2)

        # Reject traversal or malformed GH_REPO values.
        for bad_repo in ("../evil", "owner/..", "../..", "owner/repo\n", "o/r/extra", "owner/a..b"):
            with self.subTest(bad_repo=bad_repo):
                bad_env = {**env_clean, "GH_REPO": bad_repo}
                self.run_rc("has-rc", "0.13.1", env=bad_env, code=1)

    def test_verify_checksums_succeeds_and_emits_github_outputs(self):
        rc_dir, sums_sha, digests = self._make_rc_dir("0.13.1")
        gh_out = self.tmp / "github_output.txt"
        res = self.run_rc(
            "verify-checksums",
            "--version",
            "0.13.1",
            "--dir",
            rc_dir,
            "--expected-sums-sha256",
            sums_sha.upper(),
            "--github-output",
            gh_out,
        )
        self.assertIn("verified 9 RC assets for v0.13.1", res.stdout)
        kv = dict(line.split("=", 1) for line in gh_out.read_text(encoding="utf-8").splitlines())
        self.assertEqual(kv["sums_sha256"], sums_sha)
        self.assertEqual(kv["linux_tar_sha256"], digests["zonda-0.13.1-linux-x64.tar.zst"])
        self.assertEqual(kv["linux_appimage_sha256"], digests["Zonda-0.13.1-x86_64.AppImage"])
        self.assertEqual(kv["macos_archive_sha256"], digests["zonda-0.13.1-macos-arm64.tar.zst"])
        self.assertEqual(kv["macos_dmg_sha256"], digests["Zonda-0.13.1-arm64.dmg"])
        self.assertEqual(kv["windows_zip_sha256"], digests["zonda-0.13.1-windows-x64.zip"])
        self.assertEqual(kv["windows_installer_sha256"], digests["Zonda-0.13.1-windows-x64-setup.exe"])
        self.assertEqual(kv["install_sh_sha256"], digests["install-linux.sh"])
        self.assertEqual(kv["licenses_manifest_sha256"], digests["LICENSES-MANIFEST.md"])
        self.assertEqual(kv["ffmpeg_info_sha256"], digests["FFMPEG-BUILD-INFO.txt"])

    def test_verify_checksums_rejects_tampering_symlinks_stray_files_and_bad_sums(self):
        cases = {
            "tampered asset": lambda d: (d / "Zonda-0.13.1-arm64.dmg").write_bytes(b"tampered"),
            "missing asset": lambda d: (d / "Zonda-0.13.1-arm64.dmg").unlink(),
            "stray latest.json": lambda d: (d / "latest.json").write_text("{}", encoding="utf-8"),
            "empty asset": lambda d: (d / "install-linux.sh").write_bytes(b""),
            "symlinked asset": lambda d: (
                (d / "install-linux.sh").unlink(),
                (d / "install-linux.sh").symlink_to(d / "LICENSES-MANIFEST.md"),
            ),
            "duplicate entry in sums": lambda d: (d / "SHA256SUMS.txt").write_text(
                (d / "SHA256SUMS.txt").read_text(encoding="utf-8")
                + (d / "SHA256SUMS.txt").read_text(encoding="utf-8").splitlines()[0]
                + "\n",
                encoding="utf-8",
            ),
            "traversal entry in sums": lambda d: (d / "SHA256SUMS.txt").write_text(
                (d / "SHA256SUMS.txt").read_text(encoding="utf-8").replace("install-linux.sh", "../install-linux.sh"),
                encoding="utf-8",
            ),
        }
        for label, mutate in cases.items():
            with self.subTest(label):
                import hashlib

                rc_dir, _, _ = self._make_rc_dir("0.13.1")
                mutate(rc_dir)
                sums_sha = hashlib.sha256((rc_dir / "SHA256SUMS.txt").read_bytes()).hexdigest()
                self.run_rc(
                    "verify-checksums",
                    "--version",
                    "0.13.1",
                    "--dir",
                    rc_dir,
                    "--expected-sums-sha256",
                    sums_sha,
                    code=1,
                )

        # Wrong expected_sums_sha256 is rejected.
        rc_dir, sums_sha, _ = self._make_rc_dir("0.13.1")
        self.run_rc(
            "verify-checksums",
            "--version",
            "0.13.1",
            "--dir",
            rc_dir,
            "--expected-sums-sha256",
            "0" * 64,
            code=1,
        )
        # Missing, empty, trailing-newline, or non-hex expected_sums_sha256 fails closed.
        self.run_rc("verify-checksums", "--version", "0.13.1", "--dir", rc_dir, code=2)
        for bad_sha in ("", "not-a-sha", f"{sums_sha}\n"):
            with self.subTest(bad_sha=bad_sha):
                self.run_rc(
                    "verify-checksums",
                    "--version",
                    "0.13.1",
                    "--dir",
                    rc_dir,
                    "--expected-sums-sha256",
                    bad_sha,
                    code=2,
                )


if __name__ == "__main__":
    unittest.main()
