#!/usr/bin/env python3
"""Unit tests for tools/static (positive and negative cases for every sub-check)."""

from __future__ import annotations

import importlib.machinery
import importlib.util
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[1]
STATIC_PATH = REPO_ROOT / "tools" / "static"

loader = importlib.machinery.SourceFileLoader("zonda_static", str(STATIC_PATH))
spec = importlib.util.spec_from_loader("zonda_static", loader)
assert spec is not None and spec.loader is not None
static_mod = importlib.util.module_from_spec(spec)
sys.modules["zonda_static"] = static_mod
spec.loader.exec_module(static_mod)


def write_text(root: Path, rel: str, content: str) -> Path:
    p = root / rel
    p.parent.mkdir(parents=True, exist_ok=True)
    p.write_text(content, encoding="utf-8")
    return p


def init_git(root: Path) -> None:
    subprocess.run(["git", "init", "-qb", "main", str(root)], check=True)
    subprocess.run(["git", "-C", str(root), "add", "-A"], check=True)


def make_clean_fixture(root: Path) -> None:
    """Create a minimal clean Zonda-shaped git repo passing all 5 checks."""
    write_text(root, "CLAUDE.md", "@AGENTS.md\n")
    write_text(
        root,
        "AGENTS.md",
        "# Repo\n\nSee `docs/invariants.md`, `pkg/time`, and [guide](docs/agents/domain.md).\n",
    )
    write_text(
        root,
        "docs/invariants.md",
        "# Invariants\n\nOwner: `pkg/time/ticks.blood` and `apps/zonda_ui/main.blood`.\n",
    )
    write_text(root, "docs/agents/domain.md", "# Domain\n\nSee `pkg/doc`.\n")
    write_text(root, "apps/zonda_ui/AGENTS.md", "# UI\n\nSee `apps/zonda_ui/main.blood`.\n")

    write_text(
        root,
        "pkg/time/package.blood",
        'Package {\n    name: "zonda.time"\n    deps: []\n}\n',
    )
    write_text(root, "pkg/time/ticks.blood", "namespace zonda.time\npub fn zero() -> i64 { 0 }\n")

    write_text(
        root,
        "pkg/doc/package.blood",
        'Package {\n    name: "zonda.doc"\n    deps: [Dep { name: "zonda.time" }]\n}\n',
    )
    write_text(root, "pkg/doc/project.blood", "namespace zonda.doc\npub struct Project {}\n")

    write_text(
        root,
        "pkg/proto/package.blood",
        'Package {\n    name: "zonda.proto"\n    deps: [Dep { name: "zonda.doc" }, Dep { name: "zonda.time" }]\n}\n',
    )

    write_text(
        root,
        "pkg/engine/package.blood",
        'Package {\n    name: "zonda.engine"\n    deps: [Dep { name: "zonda.doc" }, Dep { name: "zonda.proto" }]\n}\n',
    )

    write_text(
        root,
        "apps/render/package.blood",
        'Package {\n    name: "render"\n    deps: [Dep { name: "zonda.doc" }, Dep { name: "zonda.time" }]\n'
        '    ffi: Ffi {\n'
        '        symbols: ["render_ping"]\n'
        '        common: Link {\n'
        '            c_sources: ["ping.c"]\n'
        '            c_flags: ["-std=c23", "-Wall", "-Wextra"]\n'
        '        }\n'
        '    }\n'
        '}\n',
    )
    write_text(
        root,
        "apps/render/ping.c",
        "#include <stdint.h>\nuint32_t render_ping(void) { return 1u; }\n",
    )
    write_text(
        root,
        "apps/render/ping.blood",
        'namespace render\npub extern service Ping {\n    fn ping() -> u32 = "render_ping"\n}\n',
    )

    write_text(
        root,
        "apps/zondad/package.blood",
        'Package {\n    name: "zondad"\n    deps: [Dep { name: "zonda.engine" }, Dep { name: "watch" }]\n}\n',
    )

    write_text(
        root,
        "apps/zonda_ui/package.blood",
        'Package {\n    name: "zonda_ui"\n    deps: [Dep { name: "zonda.doc" }, Dep { name: "zonda.proto" }, Dep { name: "render" }]\n}\n',
    )
    write_text(root, "apps/zonda_ui/main.blood", "namespace zonda_ui\npub fn main() {}\n")

    write_text(
        root,
        "tools/file-size-ratchet.tsv",
        "# Empty ratchet\n",
    )
    init_git(root)


class StaticCliTest(unittest.TestCase):
    def test_real_repo_passes_all_checks(self) -> None:
        proc = subprocess.run(
            [sys.executable, str(STATIC_PATH), "--no-c-syntax"],
            cwd=str(REPO_ROOT),
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(proc.returncode, 0, msg=proc.stdout + proc.stderr)
        self.assertIn("5/5 checks passed", proc.stdout)

    def test_list_checks_and_unknown_check_exit_2(self) -> None:
        rc = static_mod.main(["--list-checks"])
        self.assertEqual(rc, 0)
        rc_bad = static_mod.main(["--check", "nonexistent"])
        self.assertEqual(rc_bad, 2)


class DagCheckTest(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.root = Path(self._tmp.name)
        make_clean_fixture(self.root)

    def tearDown(self) -> None:
        self._tmp.cleanup()

    def _run_dag(self) -> static_mod.CheckResult:
        subprocess.run(["git", "-C", str(self.root), "add", "-A"], check=True)
        tracked = static_mod.list_tracked_files(self.root)
        return static_mod.check_dag(self.root, tracked)

    def test_clean_dag_passes(self) -> None:
        res = self._run_dag()
        self.assertTrue(res.ok, res.errors)

    def test_pure_pkg_depending_on_ui_or_app_fails(self) -> None:
        write_text(
            self.root,
            "pkg/time/package.blood",
            'Package {\n    name: "zonda.time"\n    deps: [Dep { name: "ui" }]\n}\n',
        )
        res = self._run_dag()
        self.assertFalse(res.ok)
        self.assertTrue(any("must not depend on `ui`" in e for e in res.errors), res.errors)

        write_text(
            self.root,
            "pkg/time/package.blood",
            'Package {\n    name: "zonda.time"\n    test_deps: [Dep { name: "render" }]\n}\n',
        )
        res2 = self._run_dag()
        self.assertFalse(res2.ok)
        self.assertTrue(any("must not depend on `render`" in e for e in res2.errors), res2.errors)

    def test_zonda_ui_depending_on_engine_directly_or_transitively_fails(self) -> None:
        # Direct edge
        write_text(
            self.root,
            "apps/zonda_ui/package.blood",
            'Package {\n    name: "zonda_ui"\n    deps: [Dep { name: "zonda.engine" }]\n}\n',
        )
        res = self._run_dag()
        self.assertFalse(res.ok)
        self.assertTrue(any("zonda.engine" in e for e in res.errors), res.errors)

        # Indirect transitive edge via a helper package
        write_text(
            self.root,
            "pkg/helper/package.blood",
            'Package {\n    name: "zonda.helper"\n    deps: [Dep { name: "zonda.engine" }]\n}\n',
        )
        write_text(
            self.root,
            "apps/zonda_ui/package.blood",
            'Package {\n    name: "zonda_ui"\n    deps: [Dep { name: "zonda.helper" }]\n}\n',
        )
        res2 = self._run_dag()
        self.assertFalse(res2.ok)
        self.assertTrue(
            any("zonda_ui -> zonda.helper -> zonda.engine" in e for e in res2.errors),
            res2.errors,
        )

    def test_pkg_doc_forbidden_deps_fail(self) -> None:
        write_text(
            self.root,
            "pkg/presets/package.blood",
            'Package {\n    name: "zonda.presets"\n    deps: [Dep { name: "zonda.time" }]\n}\n',
        )
        write_text(
            self.root,
            "pkg/doc/package.blood",
            'Package {\n    name: "zonda.doc"\n    deps: [Dep { name: "zonda.presets" }]\n}\n',
        )
        res = self._run_dag()
        self.assertFalse(res.ok)
        self.assertTrue(any("zonda.doc" in e and "zonda.presets" in e for e in res.errors), res.errors)

    def test_upward_layer_edge_and_cycle_fail(self) -> None:
        write_text(
            self.root,
            "pkg/proto/package.blood",
            'Package {\n    name: "zonda.proto"\n    deps: [Dep { name: "zonda.engine" }]\n}\n',
        )
        res = self._run_dag()
        self.assertFalse(res.ok)
        self.assertTrue(any("upward ADR-0001 edge" in e for e in res.errors), res.errors)
        self.assertTrue(any("dependency cycle" in e for e in res.errors), res.errors)

    def test_watch_outside_zondad_fails(self) -> None:
        write_text(
            self.root,
            "apps/render/package.blood",
            'Package {\n    name: "render"\n    deps: [Dep { name: "watch" }]\n}\n',
        )
        res = self._run_dag()
        self.assertFalse(res.ok)
        self.assertTrue(any("only apps/zondad may depend on `watch`" in e for e in res.errors), res.errors)


class FileSizeCheckTest(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.root = Path(self._tmp.name)
        make_clean_fixture(self.root)

    def tearDown(self) -> None:
        self._tmp.cleanup()

    def _run_size(self, update_ratchet: bool = False) -> static_mod.CheckResult:
        subprocess.run(["git", "-C", str(self.root), "add", "-A"], check=True)
        tracked = static_mod.list_tracked_files(self.root)
        return static_mod.check_file_size(self.root, tracked, update_ratchet=update_ratchet)

    def test_file_at_800_passes_and_801_fails(self) -> None:
        write_text(self.root, "pkg/time/big.blood", "let x = 1\n" * 800)
        self.assertTrue(self._run_size().ok)

        write_text(self.root, "pkg/time/big.blood", "let x = 1\n" * 801)
        res = self._run_size()
        self.assertFalse(res.ok)
        self.assertTrue(any("801 lines exceeds 800-line budget" in e for e in res.errors), res.errors)

    def test_ratchet_blocks_growth_and_update_ratchet_tightens(self) -> None:
        write_text(self.root, "pkg/time/legacy.blood", "let x = 1\n" * 850)
        write_text(self.root, "tools/file-size-ratchet.tsv", "pkg/time/legacy.blood\t850\n")
        self.assertTrue(self._run_size().ok)

        # +1 line must fail even with --update-ratchet (monotonic!)
        write_text(self.root, "pkg/time/legacy.blood", "let x = 1\n" * 851)
        res_grow = self._run_size(update_ratchet=True)
        self.assertFalse(res_grow.ok)
        self.assertTrue(any("851 lines exceeds ratchet cap 850" in e for e in res_grow.errors), res_grow.errors)
        self.assertIn("850", (self.root / "tools/file-size-ratchet.tsv").read_text(encoding="utf-8"))

        # Shrinking emits a note and --update-ratchet lowers cap monotonically
        write_text(self.root, "pkg/time/legacy.blood", "let x = 1\n" * 820)
        res_shrink = self._run_size(update_ratchet=True)
        self.assertTrue(res_shrink.ok, res_shrink.errors)
        self.assertTrue(any("shrunk to 820" in n for n in res_shrink.notes), res_shrink.notes)
        self.assertIn("pkg/time/legacy.blood\t820\n", (self.root / "tools/file-size-ratchet.tsv").read_text(encoding="utf-8"))

        # Shrinking <= 800 removes entry on --update-ratchet
        write_text(self.root, "pkg/time/legacy.blood", "let x = 1\n" * 790)
        res_clean = self._run_size(update_ratchet=True)
        self.assertTrue(res_clean.ok, res_clean.errors)
        self.assertNotIn("pkg/time/legacy.blood", (self.root / "tools/file-size-ratchet.tsv").read_text(encoding="utf-8"))

    def test_generated_embeds_are_skipped(self) -> None:
        write_text(
            self.root,
            "apps/render/shader_wgsl.blood",
            "/// Generated by `tools/embed-wgsl`\n" + ("// line\n" * 900),
        )
        write_text(
            self.root,
            "pkg/i18n/bundled.blood",
            "/// Generated by `pkg/i18n/gen_bundled.py` from `pkg/i18n/locales`.\n" + ("// line\n" * 1000),
        )
        res = self._run_size()
        self.assertTrue(res.ok, res.errors)


class DocsCheckTest(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.root = Path(self._tmp.name)
        make_clean_fixture(self.root)

    def tearDown(self) -> None:
        self._tmp.cleanup()

    def _run_docs(self) -> static_mod.CheckResult:
        subprocess.run(["git", "-C", str(self.root), "add", "-A"], check=True)
        tracked = static_mod.list_tracked_files(self.root)
        return static_mod.check_docs(self.root, tracked)

    def test_clean_docs_pass(self) -> None:
        res = self._run_docs()
        self.assertTrue(res.ok, res.errors)

    def test_claude_md_mismatch_fails(self) -> None:
        write_text(self.root, "CLAUDE.md", "@AGENTS.md\nextra\n")
        res = self._run_docs()
        self.assertFalse(res.ok)
        self.assertTrue(any("CLAUDE.md" in e for e in res.errors), res.errors)

    def test_agents_byte_caps_enforced(self) -> None:
        write_text(self.root, "AGENTS.md", "a" * 8193)
        res = self._run_docs()
        self.assertFalse(res.ok)
        self.assertTrue(any("AGENTS.md is 8193 bytes" in e for e in res.errors), res.errors)

        write_text(self.root, "AGENTS.md", "# ok\n")
        write_text(self.root, "apps/zonda_ui/AGENTS.md", "b" * 4097)
        res2 = self._run_docs()
        self.assertFalse(res2.ok)
        self.assertTrue(any("apps/zonda_ui/AGENTS.md is 4097 bytes" in e for e in res2.errors), res2.errors)

    def test_file_line_citations_rejected_outside_fences_only(self) -> None:
        # Inside fence is allowed
        write_text(
            self.root,
            "docs/invariants.md",
            "# Invariants\n\n```text\npkg/time/ticks.blood:42\n#L99\n```\n",
        )
        self.assertTrue(self._run_docs().ok)

        # Outside fence is rejected
        write_text(
            self.root,
            "docs/invariants.md",
            "# Invariants\n\nSee `pkg/time/ticks.blood:42` and [x](AGENTS.md#L10).\n",
        )
        res = self._run_docs()
        self.assertFalse(res.ok)
        self.assertTrue(any(".blood:42" in e for e in res.errors), res.errors)
        self.assertTrue(any("#L10" in e for e in res.errors), res.errors)

    def test_broken_relative_link_and_missing_backtick_path_fail(self) -> None:
        write_text(
            self.root,
            "AGENTS.md",
            "# Repo\n\nSee [missing](docs/nope.md) and `pkg/does_not_exist/foo.blood`.\n",
        )
        res = self._run_docs()
        self.assertFalse(res.ok)
        self.assertTrue(any("broken relative Markdown link" in e for e in res.errors), res.errors)
        self.assertTrue(any("missing repo path `pkg/does_not_exist/foo.blood`" in e for e in res.errors), res.errors)


class HygieneCheckTest(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.root = Path(self._tmp.name)
        make_clean_fixture(self.root)

    def tearDown(self) -> None:
        self._tmp.cleanup()

    def _run_hygiene(self) -> static_mod.CheckResult:
        subprocess.run(["git", "-C", str(self.root), "add", "-A"], check=True)
        tracked = static_mod.list_tracked_files(self.root)
        return static_mod.check_hygiene(self.root, tracked)

    def test_clean_hygiene_passes(self) -> None:
        # Synthetic placeholder home path inside *_tests.blood is allowed.
        write_text(self.root, "pkg/time/ticks_tests.blood", 'let p = "/home/alice/proj"\n')
        res = self._run_hygiene()
        self.assertTrue(res.ok, res.errors)

    def test_leaks_detected(self) -> None:
        # Real username even in tests fails; any username in prod fails.
        write_text(self.root, "pkg/time/ticks.blood", 'let p = "/home/alice/proj"\n')
        write_text(self.root, "pkg/time/ticks_tests.blood", 'let p = "/Users/realdev99/proj"\n')
        write_text(self.root, "pkg/doc/secret.txt", "-----BEGIN " + "OPENSSH PRIVATE KEY" + "-----\n")
        write_text(self.root, "pkg/doc/session.txt", "id=" + "ses" + "_AbCdEf123456\n")
        res = self._run_hygiene()
        self.assertFalse(res.ok)
        self.assertTrue(any("pkg/time/ticks.blood" in e and "home path leak" in e for e in res.errors), res.errors)
        self.assertTrue(any("pkg/time/ticks_tests.blood" in e and "home path leak" in e for e in res.errors), res.errors)
        self.assertTrue(any("private key header leak" in e for e in res.errors), res.errors)
        self.assertTrue(any("agent session ID leak" in e for e in res.errors), res.errors)

    def test_tracked_junk_detected(self) -> None:
        write_text(self.root, "pkg/time/._junk", "x\n")
        write_text(self.root, "scratch/note.txt", "x\n")
        write_text(self.root, "foo.bundle", "x\n")
        res = self._run_hygiene()
        self.assertFalse(res.ok)
        self.assertEqual(len([e for e in res.errors if "tracked junk file" in e]), 3, res.errors)

    def test_avformat_open_input_guard(self) -> None:
        # Allowed inside apps/media_open/
        write_text(self.root, "apps/media_open/media_open.h", "int avformat_open_input(void);\n")
        self.assertTrue(self._run_hygiene().ok)

        # Forbidden elsewhere under apps/
        write_text(self.root, "apps/render/bad.c", "avformat_open_input(NULL);\n")
        res = self._run_hygiene()
        self.assertFalse(res.ok)
        self.assertTrue(any("raw `avformat_open_input` forbidden" in e for e in res.errors), res.errors)

    def test_inline_test_in_production_blood_rejected(self) -> None:
        # Test file is allowed
        write_text(self.root, "pkg/time/ticks_tests.blood", 'test "ok" { assert true }\n')
        self.assertTrue(self._run_hygiene().ok)

        # Production file is rejected
        write_text(self.root, "pkg/time/ticks.blood", 'namespace zonda.time\ntest "oops" { assert true }\n')
        res = self._run_hygiene()
        self.assertFalse(res.ok)
        self.assertTrue(any("inline `test \"...\"`" in e for e in res.errors), res.errors)


class CFfiCheckTest(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.root = Path(self._tmp.name)
        make_clean_fixture(self.root)

    def tearDown(self) -> None:
        self._tmp.cleanup()

    def _run_c_ffi(self, run_c_syntax: bool = False) -> static_mod.CheckResult:
        subprocess.run(["git", "-C", str(self.root), "add", "-A"], check=True)
        tracked = static_mod.list_tracked_files(self.root)
        return static_mod.check_c_ffi(self.root, tracked, run_c_syntax=run_c_syntax)

    def test_clean_c_ffi_passes(self) -> None:
        res = self._run_c_ffi(run_c_syntax=shutil.which("clang") is not None)
        self.assertTrue(res.ok, res.errors)

    def test_missing_c_source_fails(self) -> None:
        (self.root / "apps/render/ping.c").unlink()
        subprocess.run(["git", "-C", str(self.root), "rm", "-q", "apps/render/ping.c"], check=True)
        res = self._run_c_ffi(run_c_syntax=False)
        self.assertFalse(res.ok)
        self.assertTrue(any("missing file `apps/render/ping.c`" in e for e in res.errors), res.errors)

    def test_orphaned_c_file_fails_while_c_test_allowed(self) -> None:
        write_text(self.root, "apps/render/ping_c_test.c", "int main(void) { return 0; }\n")
        self.assertTrue(self._run_c_ffi(run_c_syntax=False).ok)

        write_text(self.root, "apps/render/orphan.c", "int orphan(void) { return 0; }\n")
        res = self._run_c_ffi(run_c_syntax=False)
        self.assertFalse(res.ok)
        self.assertTrue(any("orphaned .c file" in e for e in res.errors), res.errors)

    def test_extern_symbol_mismatch_fails(self) -> None:
        # Symbol not in ffi.symbols allowlist
        write_text(
            self.root,
            "apps/render/ping.blood",
            'namespace render\npub extern service Ping {\n    fn pong() -> u32 = "render_pong"\n}\n',
        )
        res = self._run_c_ffi(run_c_syntax=False)
        self.assertFalse(res.ok)
        self.assertTrue(any("not allowed by `ffi.symbols`" in e for e in res.errors), res.errors)

        # Symbol in ffi.symbols wildcard but missing from C source
        write_text(
            self.root,
            "apps/render/package.blood",
            'Package {\n    name: "render"\n    deps: []\n'
            '    ffi: Ffi {\n'
            '        symbols: ["render_*"]\n'
            '        common: Link { c_sources: ["ping.c"] }\n'
            '    }\n'
            '}\n',
        )
        res2 = self._run_c_ffi(run_c_syntax=False)
        self.assertFalse(res2.ok)
        self.assertTrue(any("has no matching C definition" in e for e in res2.errors), res2.errors)

    @unittest.skipUnless(shutil.which("clang") is not None and sys.platform == "linux", "requires Linux + clang")
    def test_clang_c23_catches_warning_as_error(self) -> None:
        write_text(
            self.root,
            "apps/render/ping.c",
            "#include <stdint.h>\nuint32_t render_ping(void) { int unused = 42; return 1u; }\n",
        )
        res = self._run_c_ffi(run_c_syntax=True)
        self.assertFalse(res.ok)
        self.assertTrue(any("C23 syntax/warning error" in e for e in res.errors), res.errors)


if __name__ == "__main__":
    unittest.main()
