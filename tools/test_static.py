#!/usr/bin/env python3
"""Unit tests for tools/static (positive, negative, and adversarial bypass cases)."""

from __future__ import annotations

import importlib.machinery
import importlib.util
import os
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
        "    ffi: Ffi {\n"
        '        symbols: ["render_ping"]\n'
        "        common: Link {\n"
        '            c_sources: ["ping.c"]\n'
        '            c_flags: ["-std=c23", "-Wall", "-Wextra"]\n'
        "        }\n"
        "    }\n"
        "}\n",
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

    def test_ci_env_does_not_force_strict_c_syntax(self) -> None:
        env = dict(os.environ, CI="true")
        proc = subprocess.run(
            [sys.executable, str(STATIC_PATH), "--check", "c-ffi"],
            cwd=str(REPO_ROOT),
            env=env,
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(proc.returncode, 0, msg=proc.stdout + proc.stderr)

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
        self.assertTrue(any("must not reach `ui`" in e for e in res.errors), res.errors)

        write_text(
            self.root,
            "pkg/time/package.blood",
            'Package {\n    name: "zonda.time"\n    test_deps: [Dep { name: "render" }]\n}\n',
        )
        res2 = self._run_dag()
        self.assertFalse(res2.ok)
        self.assertTrue(any("must not reach `render`" in e for e in res2.errors), res2.errors)

    def test_dep_with_nested_braces_is_parsed_accurately(self) -> None:
        write_text(
            self.root,
            "apps/zonda_ui/package.blood",
            'Package {\n    name: "zonda_ui"\n'
            '    deps: [Dep { meta: Meta { kind: "a" }, name: "zonda.engine" }]\n}\n',
        )
        res = self._run_dag()
        self.assertFalse(res.ok)
        self.assertTrue(any("zonda.engine" in e for e in res.errors), res.errors)

    def test_zonda_ui_engine_blocked_in_deps_transitive_and_test_deps(self) -> None:
        # Direct edge
        write_text(
            self.root,
            "apps/zonda_ui/package.blood",
            'Package {\n    name: "zonda_ui"\n    deps: [Dep { name: "zonda.engine" }]\n}\n',
        )
        res = self._run_dag()
        self.assertFalse(res.ok)
        self.assertTrue(any("zonda.engine" in e for e in res.errors), res.errors)

        # Indirect transitive edge via an untiered helper package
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

        # test_deps edge
        write_text(
            self.root,
            "apps/zonda_ui/package.blood",
            'Package {\n    name: "zonda_ui"\n    deps: [Dep { name: "zonda.doc" }]\n'
            '    test_deps: [Dep { name: "zonda.helper" }]\n}\n',
        )
        res3 = self._run_dag()
        self.assertFalse(res3.ok)
        self.assertTrue(any("zonda.engine" in e for e in res3.errors), res3.errors)

    def test_transitive_untiered_intermediary_layer_bypass_is_blocked(self) -> None:
        write_text(
            self.root,
            "pkg/acp/package.blood",
            'Package {\n    name: "zonda.acp"\n    deps: [Dep { name: "zonda.proto" }]\n}\n',
        )
        write_text(
            self.root,
            "pkg/bridge/package.blood",
            'Package {\n    name: "zonda.bridge"\n    deps: [Dep { name: "zonda.acp" }]\n}\n',
        )
        write_text(
            self.root,
            "pkg/engine/package.blood",
            'Package {\n    name: "zonda.engine"\n    deps: [Dep { name: "zonda.bridge" }]\n}\n',
        )
        res = self._run_dag()
        self.assertFalse(res.ok)
        self.assertTrue(
            any("zonda.engine -> zonda.bridge -> zonda.acp" in e for e in res.errors),
            res.errors,
        )

    def test_pkg_doc_forbidden_deps_fail_in_deps_and_test_deps(self) -> None:
        write_text(
            self.root,
            "pkg/presets/package.blood",
            'Package {\n    name: "zonda.presets"\n    deps: [Dep { name: "zonda.time" }]\n}\n',
        )
        write_text(
            self.root,
            "pkg/doc/package.blood",
            'Package {\n    name: "zonda.doc"\n    deps: [Dep { name: "zonda.time" }]\n'
            '    test_deps: [Dep { name: "zonda.presets" }]\n}\n',
        )
        res = self._run_dag()
        self.assertFalse(res.ok)
        self.assertTrue(any("zonda.doc" in e and "zonda.presets" in e for e in res.errors), res.errors)

    def test_upward_layer_edge_and_test_deps_cycle_both_reported(self) -> None:
        # Both an upward edge error AND a separate deps+test_deps cycle must be reported together.
        write_text(
            self.root,
            "pkg/proto/package.blood",
            'Package {\n    name: "zonda.proto"\n    deps: [Dep { name: "zonda.engine" }]\n}\n',
        )
        write_text(
            self.root,
            "pkg/alpha/package.blood",
            'Package {\n    name: "zonda.alpha"\n    deps: [Dep { name: "zonda.beta" }]\n}\n',
        )
        write_text(
            self.root,
            "pkg/beta/package.blood",
            'Package {\n    name: "zonda.beta"\n    test_deps: [Dep { name: "zonda.alpha" }]\n}\n',
        )
        res = self._run_dag()
        self.assertFalse(res.ok)
        self.assertTrue(any("upward layer dependency" in e for e in res.errors), res.errors)
        self.assertTrue(any("deps+test_deps" in e and "zonda.alpha" in e for e in res.errors), res.errors)

    def test_watch_outside_zondad_fails(self) -> None:
        write_text(
            self.root,
            "apps/render/package.blood",
            'Package {\n    name: "render"\n    deps: [Dep { name: "watch" }]\n}\n',
        )
        res = self._run_dag()
        self.assertFalse(res.ok)
        self.assertTrue(any("only apps/zondad may depend on `watch`" in e for e in res.errors), res.errors)


class FileSizeAndEmbedCheckTest(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.root = Path(self._tmp.name)
        make_clean_fixture(self.root)

    def tearDown(self) -> None:
        self._tmp.cleanup()

    def _run_size(self, update_ratchet: bool = False, init_ratchet: bool = False) -> static_mod.CheckResult:
        subprocess.run(["git", "-C", str(self.root), "add", "-A"], check=True)
        tracked = static_mod.list_tracked_files(self.root)
        return static_mod.check_file_size(
            self.root, tracked, update_ratchet=update_ratchet, init_ratchet=init_ratchet
        )

    def _run_hygiene(self) -> static_mod.CheckResult:
        subprocess.run(["git", "-C", str(self.root), "add", "-A"], check=True)
        tracked = static_mod.list_tracked_files(self.root)
        return static_mod.check_hygiene(self.root, tracked)

    def test_file_at_800_passes_and_801_fails(self) -> None:
        write_text(self.root, "pkg/time/big.blood", "let x = 1\n" * 800)
        self.assertTrue(self._run_size().ok)

        write_text(self.root, "pkg/time/big.blood", "let x = 1\n" * 801)
        res = self._run_size()
        self.assertFalse(res.ok)
        self.assertTrue(any("801 lines exceeds 800-line budget" in e for e in res.errors), res.errors)

    def test_ratchet_blocks_growth_requires_init_when_missing_and_tightens(self) -> None:
        write_text(self.root, "pkg/time/legacy.blood", "let x = 1\n" * 850)
        write_text(self.root, "tools/file-size-ratchet.tsv", "pkg/time/legacy.blood\t850\n")
        self.assertTrue(self._run_size().ok)

        # --init-ratchet refuses when TSV already exists
        res_dup_init = self._run_size(init_ratchet=True)
        self.assertFalse(res_dup_init.ok)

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
        self.assertIn(
            "pkg/time/legacy.blood\t820\n",
            (self.root / "tools/file-size-ratchet.tsv").read_text(encoding="utf-8"),
        )

        # Shrinking <= 800 removes entry on --update-ratchet
        write_text(self.root, "pkg/time/legacy.blood", "let x = 1\n" * 790)
        res_clean = self._run_size(update_ratchet=True)
        self.assertTrue(res_clean.ok, res_clean.errors)
        self.assertNotIn(
            "pkg/time/legacy.blood",
            (self.root / "tools/file-size-ratchet.tsv").read_text(encoding="utf-8"),
        )

        # Missing TSV fails under --update-ratchet and succeeds under --init-ratchet
        (self.root / "tools/file-size-ratchet.tsv").unlink()
        subprocess.run(["git", "-C", str(self.root), "rm", "-q", "tools/file-size-ratchet.tsv"], check=True)
        write_text(self.root, "pkg/time/legacy.blood", "let x = 1\n" * 830)
        self.assertFalse(self._run_size(update_ratchet=True).ok)
        self.assertTrue(self._run_size(init_ratchet=True).ok)
        self.assertIn(
            "pkg/time/legacy.blood\t830\n",
            (self.root / "tools/file-size-ratchet.tsv").read_text(encoding="utf-8"),
        )

    def test_verified_embeds_pass_and_stale_or_spoofed_embeds_fail(self) -> None:
        # 1. Valid generated embed-wgsl (>800 lines from a 799-line shader) is verified AND exempted from file-size cap.
        wgsl_src = "// shader line\n" * 799
        write_text(self.root, "apps/render/big.wgsl", wgsl_src)
        write_text(
            self.root,
            "apps/render/big_wgsl.blood",
            static_mod._expected_embed_wgsl("apps/render/big.wgsl", "render", "BIG_WGSL", wgsl_src),
        )
        self.assertGreater(static_mod.count_file_lines(self.root / "apps/render/big_wgsl.blood"), 800)
        self.assertTrue(self._run_hygiene().ok)
        self.assertTrue(self._run_size().ok)

        # 2. Modifying the backing .wgsl makes the embed stale -> fails hygiene AND loses size exemption!
        write_text(self.root, "apps/render/big.wgsl", wgsl_src + "// edited\n")
        res_stale = self._run_hygiene()
        self.assertFalse(res_stale.ok)
        self.assertTrue(any("stale embedded WGSL" in e for e in res_stale.errors), res_stale.errors)
        self.assertFalse(self._run_size().ok)

        # Restore fresh WGSL
        write_text(self.root, "apps/render/big.wgsl", wgsl_src)
        self.assertTrue(self._run_hygiene().ok)

        # 3. Spoofed `*_wgsl.blood` / fake `/// Generated by` header cannot bypass 800-line cap!
        write_text(
            self.root,
            "apps/render/spoof_wgsl.blood",
            "/// Generated by `tools/embed-wgsl apps/render/fake.wgsl render FAKE`\n"
            + ("let x = 1\n" * 850),
        )
        res_spoof_size = self._run_size()
        res_spoof_hyg = self._run_hygiene()
        self.assertFalse(res_spoof_size.ok)
        self.assertTrue(any("spoof_wgsl.blood" in e for e in res_spoof_size.errors), res_spoof_size.errors)
        self.assertFalse(res_spoof_hyg.ok)
        self.assertTrue(any("spoof_wgsl.blood" in e for e in res_spoof_hyg.errors), res_spoof_hyg.errors)

        # 4. Stale Fluent bundle fails hygiene.
        (self.root / "apps/render/spoof_wgsl.blood").unlink()
        subprocess.run(["git", "-C", str(self.root), "rm", "-q", "apps/render/spoof_wgsl.blood"], check=True)
        write_text(self.root, "pkg/i18n/locales/en/shell.ftl", "hello = Hello\n")
        write_text(self.root, "pkg/i18n/locales/es/shell.ftl", "hello = Hola\n")
        write_text(
            self.root,
            "pkg/i18n/bundled.blood",
            static_mod._expected_bundled_i18n("hello = Hello\n", "hello = Hola\n"),
        )
        self.assertTrue(self._run_hygiene().ok)
        write_text(self.root, "pkg/i18n/locales/en/shell.ftl", "hello = Hi!\n")
        res_ftl = self._run_hygiene()
        self.assertFalse(res_ftl.ok)
        self.assertTrue(any("stale Fluent bundle" in e for e in res_ftl.errors), res_ftl.errors)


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

    def test_file_line_citations_and_commonmark_fences(self) -> None:
        # Inside real fence is allowed
        write_text(
            self.root,
            "docs/invariants.md",
            "# Invariants\n\n```text\npkg/time/ticks.blood:42\n#L99\n```\n",
        )
        self.assertTrue(self._run_docs().ok)

        # Inline triple-backticks (```foo```) MUST NOT open a fence and blind later lines!
        write_text(
            self.root,
            "docs/invariants.md",
            "# Invariants\n\n```inline```\nSee `tools/static:12`, `foo.py:5`, `a.wgsl:2`, `b.ftl:9`, `c.yml:1`, `d.sh:7`.\n",
        )
        res = self._run_docs()
        self.assertFalse(res.ok)
        for token in ("tools/static:12", ".py:5", ".wgsl:2", ".ftl:9", ".yml:1", ".sh:7"):
            self.assertTrue(any(token in e for e in res.errors), f"expected {token} in {res.errors}")

        # Unclosed fence is rejected
        write_text(self.root, "docs/invariants.md", "# Invariants\n\n```text\nhello\n")
        res_unclosed = self._run_docs()
        self.assertFalse(res_unclosed.ok)
        self.assertTrue(any("unclosed fenced code block" in e for e in res_unclosed.errors), res_unclosed.errors)

    def test_uppercase_filenames_ref_links_repo_escape_and_extra_prefixes(self) -> None:
        write_text(
            self.root,
            "AGENTS.md",
            "# Repo\n\n"
            "See `docs/NOPE.md`, `pkg/time/README.md`, `scripts/missing.py`, "
            "[escape](../../outside.txt), and [ref][badref].\n\n"
            "[badref]: docs/missing_ref.md\n",
        )
        res = self._run_docs()
        self.assertFalse(res.ok)
        self.assertTrue(any("docs/NOPE.md" in e for e in res.errors), res.errors)
        self.assertTrue(any("pkg/time/README.md" in e for e in res.errors), res.errors)
        self.assertTrue(any("scripts/missing.py" in e for e in res.errors), res.errors)
        self.assertTrue(any("escapes repository root" in e for e in res.errors), res.errors)
        self.assertTrue(any("missing_ref.md" in e for e in res.errors), res.errors)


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
        home_alice = "/" + "ho" + "me/alice/proj"
        write_text(self.root, "pkg/time/ticks_tests.blood", f'let p = "{home_alice}"\n')
        res = self._run_hygiene()
        self.assertTrue(res.ok, res.errors)

    def test_leaks_detected_including_dotted_slashless_and_windows_paths(self) -> None:
        home_prod = "/" + "ho" + "me/alice/proj"
        dotted_test = "/" + "ho" + "me/john.doe/proj"
        slashless_test = "/" + "ho" + "me/realdev99"
        win_test = "C:\\" + "Us" + "ers\\realdev99\\proj"
        write_text(self.root, "pkg/time/ticks.blood", f'let p = "{home_prod}"\n')
        write_text(
            self.root,
            "pkg/time/ticks_tests.blood",
            f'let a = "{dotted_test}"\nlet b = "{slashless_test}"\nlet c = "{win_test}"\n',
        )
        write_text(self.root, "pkg/doc/secret.txt", "-----BEGIN " + "OPENSSH PRIVATE KEY" + "-----\n")
        write_text(self.root, "pkg/doc/session.txt", "id=" + "ses" + "_AbCdEf123456\n")
        res = self._run_hygiene()
        self.assertFalse(res.ok)
        self.assertTrue(any("pkg/time/ticks.blood" in e and "home path leak" in e for e in res.errors), res.errors)
        self.assertTrue(any("john.doe" in e for e in res.errors), res.errors)
        self.assertTrue(any("realdev99" in e for e in res.errors), res.errors)
        self.assertEqual(len([e for e in res.errors if "ticks_tests.blood" in e]), 3, res.errors)
        self.assertTrue(any("private key header leak" in e for e in res.errors), res.errors)
        self.assertTrue(any("agent session ID leak" in e for e in res.errors), res.errors)

    def test_tracked_junk_detected(self) -> None:
        write_text(self.root, "pkg/time/._junk", "x\n")
        write_text(self.root, "scratch/note.txt", "x\n")
        write_text(self.root, "foo.bundle", "x\n")
        res = self._run_hygiene()
        self.assertFalse(res.ok)
        self.assertEqual(len([e for e in res.errors if "tracked junk file" in e]), 3, res.errors)

    def test_avformat_open_input_guard_in_apps_and_pkg(self) -> None:
        # Allowed inside apps/media_open/
        write_text(self.root, "apps/media_open/media_open.h", "int avformat_open_input(void);\n")
        self.assertTrue(self._run_hygiene().ok)

        # Forbidden in apps/ and pkg/
        write_text(self.root, "apps/render/bad.c", "avformat_open_input(NULL);\n")
        write_text(self.root, "pkg/time/bad.blood", "// avformat_open_input\n")
        res = self._run_hygiene()
        self.assertFalse(res.ok)
        self.assertTrue(any("apps/render/bad.c" in e for e in res.errors), res.errors)
        self.assertTrue(any("pkg/time/bad.blood" in e for e in res.errors), res.errors)

    def test_inline_test_caught_even_with_leading_comment_or_attribute(self) -> None:
        write_text(self.root, "pkg/time/ticks_tests.blood", 'test "ok" { assert true }\n')
        self.assertTrue(self._run_hygiene().ok)

        write_text(
            self.root,
            "pkg/time/ticks.blood",
            'namespace zonda.time\n/* sneak */ test "commented" { assert true }\n'
            '@slow test "attr" { assert true }\n',
        )
        res = self._run_hygiene()
        self.assertFalse(res.ok)
        self.assertTrue(any("2 inline `test" in e for e in res.errors), res.errors)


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

    def test_clean_c_ffi_passes_with_c_attributes(self) -> None:
        write_text(
            self.root,
            "apps/render/ping.c",
            '#include <stdint.h>\n__attribute__((visibility("default"))) uint32_t render_ping(void) { return 1u; }\n',
        )
        res = self._run_c_ffi(run_c_syntax=shutil.which("clang") is not None)
        self.assertTrue(res.ok, res.errors)

    def test_missing_c_source_and_orphaned_c_file(self) -> None:
        (self.root / "apps/render/ping.c").unlink()
        subprocess.run(["git", "-C", str(self.root), "rm", "-q", "apps/render/ping.c"], check=True)
        res = self._run_c_ffi(run_c_syntax=False)
        self.assertFalse(res.ok)
        self.assertTrue(any("missing file `apps/render/ping.c`" in e for e in res.errors), res.errors)

        write_text(self.root, "apps/render/ping.c", "#include <stdint.h>\nuint32_t render_ping(void) { return 1u; }\n")
        write_text(self.root, "apps/render/ping_c_test.c", "int main(void) { return 0; }\n")
        self.assertTrue(self._run_c_ffi(run_c_syntax=False).ok)

        write_text(self.root, "apps/render/orphan.c", "int orphan(void) { return 0; }\n")
        res2 = self._run_c_ffi(run_c_syntax=False)
        self.assertFalse(res2.ok)
        self.assertTrue(any("orphaned .c file" in e for e in res2.errors), res2.errors)

    def test_exact_symbol_missing_and_bidirectional_c_export_mismatch(self) -> None:
        # 1. Exact symbol listed in ffi.symbols + extern service, but deleted from C -> must FAIL!
        write_text(
            self.root,
            "apps/render/package.blood",
            'Package {\n    name: "render"\n    deps: []\n'
            "    ffi: Ffi {\n"
            '        symbols: ["render_ping", "render_sleep"]\n'
            '        common: Link { c_sources: ["ping.c"] }\n'
            "    }\n"
            "}\n",
        )
        write_text(
            self.root,
            "apps/render/ping.blood",
            'namespace render\npub extern service Ping {\n'
            '    fn ping() -> u32 = "render_ping"\n'
            '    fn sleep() -> u32 = "render_sleep"\n'
            "}\n",
        )
        res = self._run_c_ffi(run_c_syntax=False)
        self.assertFalse(res.ok)
        self.assertTrue(any("`render_sleep` has no matching C definition" in e for e in res.errors), res.errors)

        # 2. Reverse direction: dead C export matching ffi.symbols without Blood extern -> must FAIL!
        write_text(
            self.root,
            "apps/render/ping.blood",
            'namespace render\npub extern service Ping {\n    fn ping() -> u32 = "render_ping"\n}\n',
        )
        write_text(
            self.root,
            "apps/render/ping.c",
            "#include <stdint.h>\nuint32_t render_ping(void) { return 1u; }\nuint32_t render_sleep(void) { return 0u; }\n",
        )
        res2 = self._run_c_ffi(run_c_syntax=False)
        self.assertFalse(res2.ok)
        self.assertTrue(
            any("C export `render_sleep` matches `ffi.symbols` but has no" in e for e in res2.errors),
            res2.errors,
        )

    def test_per_platform_c_ffi_parity_catches_single_os_omission(self) -> None:
        write_text(
            self.root,
            "apps/render/package.blood",
            'Package {\n    name: "render"\n    deps: []\n'
            "    ffi: Ffi {\n"
            '        symbols: ["render_*"]\n'
            '        linux: Link { c_sources: ["ping_linux.c"] }\n'
            '        macos: Link { c_sources: ["ping_macos.c"] }\n'
            "    }\n"
            "}\n",
        )
        (self.root / "apps/render/ping.c").unlink()
        subprocess.run(["git", "-C", str(self.root), "rm", "-q", "apps/render/ping.c"], check=True)
        write_text(
            self.root,
            "apps/render/ping_linux.c",
            "#include <stdint.h>\nuint32_t render_ping(void) { return 1u; }\n",
        )
        # macOS C source forgets to define render_ping!
        write_text(self.root, "apps/render/ping_macos.c", "#include <stdint.h>\nstatic void helper(void) {}\n")
        res = self._run_c_ffi(run_c_syntax=False)
        self.assertFalse(res.ok)
        self.assertTrue(any("[macos]" in e and "render_ping" in e for e in res.errors), res.errors)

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
