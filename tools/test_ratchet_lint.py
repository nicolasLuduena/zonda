#!/usr/bin/env python3
"""Unit and integration tests for tools/ratchet-lint."""

from __future__ import annotations

import importlib.machinery
import importlib.util
import json
import os
import stat
import subprocess
import tempfile
import unittest
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[1]
SCRIPT_PATH = REPO_ROOT / "tools" / "ratchet-lint"


def _load_module():
    loader = importlib.machinery.SourceFileLoader("ratchet_lint", str(SCRIPT_PATH))
    spec = importlib.util.spec_from_loader("ratchet_lint", loader)
    assert spec is not None and spec.loader is not None
    mod = importlib.util.module_from_spec(spec)
    # Register in sys.modules before exec so dataclass/type resolution works cleanly.
    import sys

    sys.modules["ratchet_lint"] = mod
    spec.loader.exec_module(mod)
    return mod


rl = _load_module()


def _finding(
    rule: str = "needless_clone",
    severity: str = "advice",
    file: str = "apps/demo/main.blood",
    def_name: str = "demo.run",
    line: int = 10,
    col: int = 5,
    message: str = "copy passed to read-borrow parameter",
) -> rl.LintFinding:
    return rl.LintFinding(
        rule=rule,
        severity=severity,
        file=file,
        def_name=def_name,
        line=line,
        col=col,
        message=message,
    )


class RatchetDiffUnitTests(unittest.TestCase):
    def test_identical_findings_pass(self) -> None:
        base = [
            _finding("sleep_in_test", "warning", "apps/demo/demo_tests.blood", "demo.t1", 20),
            _finding("needless_clone", "advice", "apps/demo/main.blood", "demo.run", 12),
            _finding("unused_needs", "advice", "", "demo.launch", 0, 0, "unused clock"),
        ]
        head = list(base)
        added, resolved, regressions = rl.diff_findings(base, head)
        self.assertEqual(added, 0)
        self.assertEqual(resolved, 0)
        self.assertEqual(regressions, [])

    def test_shifted_line_numbers_pass(self) -> None:
        base = [
            _finding("needless_clone", "advice", "apps/demo/main.blood", "demo.run", line=10, col=4),
            _finding("sleep_in_test", "warning", "apps/demo/demo_tests.blood", "demo.t1", line=42, col=9),
        ]
        head = [
            _finding("needless_clone", "advice", "apps/demo/main.blood", "demo.run", line=99, col=17),
            _finding("sleep_in_test", "warning", "apps/demo/demo_tests.blood", "demo.t1", line=120, col=13),
        ]
        added, resolved, regressions = rl.diff_findings(base, head)
        self.assertEqual(added, 0)
        self.assertEqual(resolved, 0)
        self.assertEqual(regressions, [])

    def test_renamed_file_preserves_credit(self) -> None:
        base = [
            _finding("needless_clone", "advice", "apps/demo/old_name.blood", "demo.run", line=10),
        ]
        head = [
            _finding("needless_clone", "advice", "apps/demo/new_name.blood", "demo.run", line=25),
        ]
        added, resolved, regressions = rl.diff_findings(
            base,
            head,
            renames={"apps/demo/old_name.blood": "apps/demo/new_name.blood"},
        )
        self.assertEqual(added, 0)
        self.assertEqual(resolved, 0)
        self.assertEqual(regressions, [])

    def test_renamed_file_still_catches_extra_finding(self) -> None:
        base = [
            _finding("needless_clone", "advice", "apps/demo/old_name.blood", "demo.run", line=10, message="orig"),
        ]
        head = [
            _finding("needless_clone", "advice", "apps/demo/new_name.blood", "demo.run", line=5, message="brand new"),
            _finding("needless_clone", "advice", "apps/demo/new_name.blood", "demo.run", line=25, message="orig"),
        ]
        added, resolved, regressions = rl.diff_findings(
            base,
            head,
            renames={"apps/demo/old_name.blood": "apps/demo/new_name.blood"},
        )
        self.assertEqual(added, 1)
        self.assertEqual(resolved, 0)
        self.assertEqual(len(regressions), 1)
        self.assertEqual(regressions[0].file, "apps/demo/new_name.blood")
        self.assertEqual(regressions[0].line, 5)
        self.assertEqual(regressions[0].message, "brand new")

    def test_deleting_old_finding_does_not_grant_budget_for_new_finding_elsewhere(self) -> None:
        # Net finding count stays 1 -> 1, yet deleting in file A and adding in file B MUST FAIL.
        base = [
            _finding("needless_clone", "advice", "apps/demo/a.blood", "demo.fn_a", line=10),
        ]
        head = [
            _finding("needless_clone", "advice", "apps/demo/b.blood", "demo.fn_b", line=20),
        ]
        added, resolved, regressions = rl.diff_findings(base, head)
        self.assertEqual(added, 1)
        self.assertEqual(resolved, 1)
        self.assertEqual(len(regressions), 1)
        self.assertEqual(regressions[0].file, "apps/demo/b.blood")
        self.assertEqual(regressions[0].def_name, "demo.fn_b")

        # Same file, different definition: also MUST FAIL.
        base_same_file = [
            _finding("needless_clone", "advice", "apps/demo/a.blood", "demo.fn_a", line=10),
        ]
        head_same_file = [
            _finding("needless_clone", "advice", "apps/demo/a.blood", "demo.fn_b", line=30),
        ]
        added2, resolved2, regressions2 = rl.diff_findings(base_same_file, head_same_file)
        self.assertEqual(added2, 1)
        self.assertEqual(resolved2, 1)
        self.assertEqual(regressions2[0].def_name, "demo.fn_b")

    def test_adding_new_advice_or_warning_fails(self) -> None:
        base = [_finding("unused_needs", "advice", "", "demo.init", 0)]
        # New advice
        head_adv = base + [
            _finding("manual_for_else", "advice", "apps/demo/main.blood", "demo.loop", 44, message="use for-else"),
        ]
        added, resolved, regs = rl.diff_findings(base, head_adv)
        self.assertEqual(added, 1)
        self.assertEqual(resolved, 0)
        self.assertEqual(regs[0].severity, "advice")
        self.assertEqual(regs[0].rule, "manual_for_else")

        # New warning
        head_warn = base + [
            _finding("sleep_in_test", "warning", "apps/demo/demo_tests.blood", "demo.t1", 15, message="avoid sleep"),
        ]
        added_w, resolved_w, regs_w = rl.diff_findings(base, head_warn)
        self.assertEqual(added_w, 1)
        self.assertEqual(resolved_w, 0)
        self.assertEqual(regs_w[0].severity, "warning")
        self.assertEqual(regs_w[0].rule, "sleep_in_test")

    def test_severity_escalation_advice_to_warning_fails(self) -> None:
        base = [_finding("needless_clone", "advice", "apps/demo/main.blood", "demo.run", 10)]
        head = [_finding("needless_clone", "warning", "apps/demo/main.blood", "demo.run", 10)]
        added, resolved, regs = rl.diff_findings(base, head)
        self.assertEqual(added, 1)
        self.assertEqual(resolved, 1)
        self.assertEqual(regs[0].severity, "warning")

    def test_spanless_to_spanned_same_def_preserves_credit(self) -> None:
        # Blood 0.0.25 added spans to findings that were spanless in 0.0.23.
        base = [_finding("unused_needs", "advice", "", "zonda.acp.AcpSession.launch", 0, 0, "unused clock")]
        head = [
            _finding(
                "unused_needs",
                "advice",
                "pkg/acp/client.blood",
                "zonda.acp.AcpSession.launch",
                209,
                1,
                "unused clock",
            )
        ]
        added, resolved, regs = rl.diff_findings(base, head)
        self.assertEqual(added, 0)
        self.assertEqual(resolved, 0)
        self.assertEqual(regs, [])

        # Different def_name must NOT inherit spanless credit.
        head_other = [
            _finding(
                "unused_needs",
                "advice",
                "pkg/acp/client.blood",
                "zonda.acp.AcpSession.other",
                250,
                1,
                "unused clock",
            )
        ]
        added2, resolved2, regs2 = rl.diff_findings(base, head_other)
        self.assertEqual(added2, 1)
        self.assertEqual(resolved2, 1)
        self.assertEqual(regs2[0].def_name, "zonda.acp.AcpSession.other")

        # Same def_name + rule + severity but different message must NOT inherit spanless credit.
        head_diff_msg = [
            _finding(
                "unused_needs",
                "advice",
                "pkg/acp/client.blood",
                "zonda.acp.AcpSession.launch",
                209,
                1,
                "unused fs",
            )
        ]
        added3, resolved3, regs3 = rl.diff_findings(base, head_diff_msg)
        self.assertEqual(added3, 1)
        self.assertEqual(resolved3, 1)
        self.assertEqual(regs3[0].message, "unused fs")

    def test_parse_lint_json_and_refusals(self) -> None:
        payload = json.dumps(
            {
                "schema_version": 1,
                "count": 2,
                "errors": 0,
                "warnings": 1,
                "advice": 1,
                "findings": [
                    {
                        "rule": "sleep_in_test",
                        "severity": "warning",
                        "def_name": "zonda.acp.t1",
                        "span": {"file": "acp/client_tests.blood", "line": 12, "col": 5},
                        "message": "avoid sleep",
                    },
                    {
                        "rule": "unused_needs",
                        "severity": "advice",
                        "def_name": "zonda.acp.launch",
                        "message": "unused clock",
                    },
                ],
            }
        )
        warns, findings = rl.parse_lint_json(payload, file_prefix="pkg/")
        self.assertEqual(warns, 1)
        self.assertEqual(len(findings), 2)
        self.assertEqual(findings[0].file, "pkg/acp/client_tests.blood")
        self.assertEqual(findings[1].file, "")

        # Blood 0.0.25 schema_version=1 with error severity and errors counter.
        err_payload = json.dumps(
            {
                "schema_version": 1,
                "count": 1,
                "errors": 1,
                "warnings": 0,
                "advice": 0,
                "findings": [
                    {
                        "rule": "bad_rule",
                        "severity": "error",
                        "def_name": "zonda.acp.bad",
                        "message": "hard error",
                    }
                ],
            }
        )
        fail_cnt, err_findings = rl.parse_lint_json(err_payload)
        self.assertEqual(fail_cnt, 1)
        self.assertEqual(err_findings[0].severity, "error")

        with self.assertRaises(rl.RatchetError):
            rl.parse_lint_json(json.dumps({"schema_version": 99, "count": 0, "findings": []}))

        with self.assertRaises(rl.RatchetError):
            rl.parse_lint_json(json.dumps({"ok": False, "error": "not_found", "message": "apps/missing"}))

        with self.assertRaises(rl.RatchetError):
            rl.parse_lint_json(json.dumps({"count": 5, "warnings": 0, "advice": 0, "findings": []}))

        with self.assertRaises(rl.RatchetError) as ctx:
            rl.parse_lint_json(
                json.dumps(
                    {
                        "ok": False,
                        "stage": "load",
                        "diagnostics": ["\n  error: invalid blood-lint.json\n  at line 1"],
                    }
                )
            )
        self.assertIn("blood load refused: error: invalid blood-lint.json", str(ctx.exception))

    def test_detect_config_weakenings_unit(self) -> None:
        base = rl.LintConfig(allow=frozenset({"sleep_in_test"}), lexicon=True, cache_keys=True)
        # Identical or tighter configs pass.
        self.assertEqual(rl.detect_config_weakenings("blood-lint.json", base, base), [])
        tighter = rl.LintConfig(allow=frozenset(), lexicon=True, cache_keys=True)
        self.assertEqual(rl.detect_config_weakenings("blood-lint.json", base, tighter), [])
        # Adding allow, adding affine, disabling lexicon/cache_keys, or deleting all fail.
        weaker = rl.LintConfig(
            allow=frozenset({"sleep_in_test", "silent_catch"}),
            affine=frozenset({"demo.Buf"}),
            lexicon=False,
            cache_keys=False,
        )
        reasons = rl.detect_config_weakenings("blood-lint.json", base, weaker)
        self.assertEqual(len(reasons), 4)
        self.assertTrue(any("silent_catch" in r for r in reasons))
        self.assertTrue(any("demo.Buf" in r for r in reasons))
        self.assertTrue(any("lexicon" in r for r in reasons))
        self.assertTrue(any("cache_keys" in r for r in reasons))
        deleted = rl.detect_config_weakenings("blood-lint.json", base, None)
        self.assertEqual(deleted, ["blood-lint.json: deleted lint config file"])


class RatchetLintGitIntegrationTests(unittest.TestCase):
    """End-to-end tests against a temporary git repo with a stub blood binary."""

    def _git(self, repo: Path, *args: str) -> str:
        res = subprocess.run(
            ["git", "-C", str(repo), *args],
            capture_output=True,
            text=True,
            check=True,
        )
        return res.stdout

    def _commit(self, repo: Path, msg: str) -> None:
        self._git(repo, "add", "-A")
        self._git(
            repo,
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@localhost",
            "commit",
            "-q",
            "-m",
            msg,
        )

    def _make_stub_blood(self, path: Path, call_log: Path) -> Path:
        """Create a stub blood executable that emits findings for marker comments in .blood files.

        Lines containing `// LINT:<severity>:<rule>:<def_name>:<message>` produce a finding.
        """
        script = f"""#!/usr/bin/env python3
import json, pathlib, re, sys

call_log = pathlib.Path({str(call_log)!r})
with call_log.open("a", encoding="utf-8") as fh:
    fh.write(json.dumps({{"cwd": str(pathlib.Path.cwd()), "args": sys.argv[1:]}}) + "\\n")

args = sys.argv[1:]
assert args[:2] == ["lint", "--json"], f"unexpected args: {{args}}"
targets = [a for a in args[2:] if a != "workspace.blood"]

cwd = pathlib.Path.cwd()
cfg_path = cwd / "blood-lint.json"
cfg = json.loads(cfg_path.read_text(encoding="utf-8")) if cfg_path.is_file() else {{}}
allowed = set(cfg.get("allow", []))
lexicon_on = bool(cfg.get("lexicon", False))

pat = re.compile(r"// LINT:(warning|advice):([^:]+):([^:]*):(.*)")
findings = []
warnings = 0
advice = 0

for tgt in targets:
    p = cwd / tgt
    if not p.exists():
        print(json.dumps({{"ok": False, "error": "not_found", "message": tgt}}))
        sys.exit(2)
    files = sorted(p.rglob("*.blood")) if p.is_dir() else [p]
    for f in files:
        rel = f.relative_to(cwd).as_posix()
        for lineno, line in enumerate(f.read_text(encoding="utf-8").splitlines(), 1):
            m = pat.search(line)
            if m:
                sev, rule, defn, msg = m.groups()
                if rule in allowed:
                    continue
                if rule.startswith("lex_") and not lexicon_on:
                    continue
                if sev == "warning":
                    warnings += 1
                else:
                    advice += 1
                findings.append({{
                    "rule": rule,
                    "severity": sev,
                    "def_name": defn,
                    "span": {{"file": rel, "line": lineno, "col": 1}},
                    "message": msg.strip(),
                }})

print(json.dumps({{
    "count": len(findings),
    "warnings": warnings,
    "advice": advice,
    "findings": findings,
    "diagnostics": [],
}}))
sys.exit(1 if warnings > 0 else 0)
"""
        path.write_text(script, encoding="utf-8")
        path.chmod(path.stat().st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)
        return path

    def _init_repo(self, tmp: Path) -> tuple[Path, Path, Path]:
        repo = tmp / "repo"
        repo.mkdir()
        self._git(repo, "init", "-qb", "main")
        (repo / "workspace.blood").write_text('Workspace { members: ["pkg/*", "apps/*"] }\n', encoding="utf-8")
        (repo / "pkg").mkdir()
        (repo / "pkg" / "workspace.blood").write_text('Workspace { members: ["./*"] }\n', encoding="utf-8")
        (repo / "apps" / "demo").mkdir(parents=True)
        (repo / "apps" / "demo" / "package.blood").write_text('Package { name: "demo" }\n', encoding="utf-8")
        (repo / "apps" / "demo" / "main.blood").write_text(
            "pub fn run() {\n  // LINT:advice:needless_clone:demo.run:existing clone\n}\n",
            encoding="utf-8",
        )
        (repo / "pkg" / "core").mkdir(parents=True)
        (repo / "pkg" / "core" / "package.blood").write_text('Package { name: "core" }\n', encoding="utf-8")
        (repo / "pkg" / "core" / "lib.blood").write_text(
            "pub fn f() {\n  // LINT:advice:unused_fails:zonda.core.f:existing\n}\n",
            encoding="utf-8",
        )
        (repo / "pkg" / "vendor" / "vlib").mkdir(parents=True)
        (repo / "pkg" / "vendor" / "vlib" / "package.blood").write_text('Package { name: "vlib" }\n', encoding="utf-8")
        (repo / "pkg" / "vendor" / "vlib" / "v.blood").write_text("pub fn v() {}\n", encoding="utf-8")
        self._commit(repo, "initial")
        call_log = tmp / "calls.jsonl"
        stub = self._make_stub_blood(tmp / "fake-blood", call_log)
        return repo, stub, call_log

    def _run_cli(self, repo: Path, stub: Path, *extra: str) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            [str(SCRIPT_PATH), "--repo-root", str(repo), "--blood", str(stub), *extra],
            capture_output=True,
            text=True,
        )

    def test_zero_touched_blood_packages_exits_fast_without_invoking_blood(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            repo, stub, call_log = self._init_repo(Path(td))
            self._git(repo, "checkout", "-qb", "feat")
            (repo / "README.md").write_text("docs only\n", encoding="utf-8")
            (repo / "pkg" / "vendor" / "vlib" / "v.blood").write_text(
                "pub fn v() {\n  // LINT:warning:sleep_in_test:v:ignored vendor\n}\n",
                encoding="utf-8",
            )
            self._commit(repo, "docs and vendor only")

            res = self._run_cli(repo, stub, "--base", "main")
            self.assertEqual(res.returncode, 0, res.stderr + res.stdout)
            self.assertIn("0 touched Zonda .blood packages", res.stdout)
            self.assertFalse(call_log.exists(), "blood should not be invoked when no Zonda packages changed")

    def test_git_mv_rename_and_line_shift_pass_and_clean_up_worktree(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            repo, stub, _ = self._init_repo(Path(td))
            self._git(repo, "checkout", "-qb", "rename-branch")
            self._git(repo, "mv", "apps/demo/main.blood", "apps/demo/entry.blood")
            (repo / "apps" / "demo" / "entry.blood").write_text(
                "\n\n\npub fn run() {\n  // LINT:advice:needless_clone:demo.run:existing clone\n}\n",
                encoding="utf-8",
            )
            self._commit(repo, "rename and shift lines")

            res = self._run_cli(repo, stub, "--base", "main")
            self.assertEqual(res.returncode, 0, res.stderr + res.stdout)
            self.assertIn("ok: lint ratchet clean", res.stdout)
            wt_list = self._git(repo, "worktree", "list", "--porcelain")
            self.assertEqual(wt_list.count("worktree "), 1, f"leaked temp worktree:\n{wt_list}")

    def test_delete_old_and_add_new_elsewhere_fails_with_table_and_cleans_worktree(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            repo, stub, _ = self._init_repo(Path(td))
            self._git(repo, "checkout", "-qb", "regression-branch")
            # Remove existing finding in demo.run, add a new advice in demo.other
            (repo / "apps" / "demo" / "main.blood").write_text(
                "pub fn run() {}\npub fn other() {\n  // LINT:advice:needless_clone:demo.other:new clone\n}\n",
                encoding="utf-8",
            )
            self._commit(repo, "swap finding across defs")

            res = self._run_cli(repo, stub, "--base", "main")
            self.assertEqual(res.returncode, 1, res.stderr + res.stdout)
            self.assertIn("lint ratchet FAILED: 1 new finding(s)", res.stdout)
            self.assertIn("SEVERITY", res.stdout)
            self.assertIn("demo.other", res.stdout)
            self.assertIn("apps/demo/main.blood:3", res.stdout)
            wt_list = self._git(repo, "worktree", "list", "--porcelain")
            self.assertEqual(wt_list.count("worktree "), 1, f"leaked temp worktree:\n{wt_list}")

    def test_pkg_workspace_mode_and_new_package_added_in_branch(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            repo, stub, _ = self._init_repo(Path(td))
            self._git(repo, "checkout", "-qb", "pkg-branch")
            # Shift line in pkg/core (should pass) and add a brand-new pkg/fresh with a warning (should fail).
            (repo / "pkg" / "core" / "lib.blood").write_text(
                "\n\npub fn f() {\n  // LINT:advice:unused_fails:zonda.core.f:existing\n}\n",
                encoding="utf-8",
            )
            (repo / "pkg" / "fresh").mkdir(parents=True)
            (repo / "pkg" / "fresh" / "package.blood").write_text('Package { name: "fresh" }\n', encoding="utf-8")
            (repo / "pkg" / "fresh" / "fresh.blood").write_text(
                "pub fn g() {\n  // LINT:warning:sleep_in_test:zonda.fresh.g:bad sleep\n}\n",
                encoding="utf-8",
            )
            self._commit(repo, "edit pkg/core and add pkg/fresh")

            res = self._run_cli(repo, stub, "--base", "main", "--workspace", "pkg", "--json")
            self.assertEqual(res.returncode, 1, res.stderr + res.stdout)
            payload = json.loads(res.stdout)
            self.assertEqual(payload["status"], "fail")
            self.assertEqual(payload["added"], 1)
            self.assertEqual(payload["regressions"][0]["file"], "pkg/fresh/fresh.blood")
            self.assertEqual(payload["regressions"][0]["severity"], "warning")

    def test_blood_lint_json_disarm_bypass_fails_closed(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            repo, stub, _ = self._init_repo(Path(td))
            (repo / "blood-lint.json").write_text('{"lexicon": true}\n', encoding="utf-8")
            self._commit(repo, "add root blood-lint.json")
            self._git(repo, "checkout", "-qb", "disarm")

            # Case 1: adding `"allow"` in the same PR as a new finding MUST FAIL (exit 1).
            (repo / "blood-lint.json").write_text(
                '{"lexicon": true, "allow": ["silent_catch"]}\n', encoding="utf-8"
            )
            (repo / "apps" / "demo" / "main.blood").write_text(
                "pub fn run() {\n"
                "  // LINT:advice:needless_clone:demo.run:existing clone\n"
                "  // LINT:warning:silent_catch:demo.run:silenced bug\n"
                "}\n",
                encoding="utf-8",
            )
            self._commit(repo, "attempt to disarm silent_catch")

            res = self._run_cli(repo, stub, "--base", "main")
            self.assertEqual(res.returncode, 1, res.stderr + res.stdout)
            self.assertIn("lint configuration weakened", res.stdout)
            self.assertIn("silent_catch", res.stdout)

            # With explicit --allow-config-weakening, unrelated new findings still fail.
            (repo / "apps" / "demo" / "main.blood").write_text(
                "pub fn run() {\n"
                "  // LINT:advice:needless_clone:demo.run:existing clone\n"
                "  // LINT:warning:silent_catch:demo.run:silenced bug\n"
                "  // LINT:advice:manual_for_else:demo.run:unrelated new advice\n"
                "}\n",
                encoding="utf-8",
            )
            res_override = self._run_cli(repo, stub, "--base", "main", "--allow-config-weakening")
            self.assertEqual(res_override.returncode, 1, res_override.stderr + res_override.stdout)
            self.assertIn("manual_for_else", res_override.stdout)

    def test_blood_lint_json_only_weakening_and_deletion_fail_closed(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            repo, stub, _ = self._init_repo(Path(td))
            (repo / "blood-lint.json").write_text('{"lexicon": true}\n', encoding="utf-8")
            self._commit(repo, "add root blood-lint.json")

            # Weakening only blood-lint.json (disabling lexicon) with zero .blood edits MUST FAIL.
            self._git(repo, "checkout", "-qb", "disable-lexicon")
            (repo / "blood-lint.json").write_text('{"lexicon": false}\n', encoding="utf-8")
            self._commit(repo, "disable lexicon")
            res = self._run_cli(repo, stub, "--base", "main")
            self.assertEqual(res.returncode, 1, res.stderr + res.stdout)
            self.assertIn('disabled "lexicon"', res.stdout)

            # Deleting blood-lint.json MUST FAIL.
            self._git(repo, "checkout", "-qb", "delete-cfg", "main")
            (repo / "blood-lint.json").unlink()
            self._commit(repo, "delete blood-lint.json")
            res_del = self._run_cli(repo, stub, "--base", "main")
            self.assertEqual(res_del.returncode, 1, res_del.stderr + res_del.stdout)
            self.assertIn("deleted lint config file", res_del.stdout)

    def test_config_tightening_and_manifest_change_lint_full_workspace(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            repo, stub, call_log = self._init_repo(Path(td))
            # Preexisting lexicon finding present on main before lexicon is enabled.
            (repo / "apps" / "demo" / "main.blood").write_text(
                "pub fn run() {\n"
                "  // LINT:advice:needless_clone:demo.run:existing clone\n"
                "  // LINT:advice:lex_stutter_type:demo.DemoThing:preexisting stutter\n"
                "}\n",
                encoding="utf-8",
            )
            self._commit(repo, "preexisting lexicon debt")

            # Tightening blood-lint.json alone: must lint ALL non-vendor packages (not 0 touched) and pass.
            self._git(repo, "checkout", "-qb", "tighten")
            (repo / "blood-lint.json").write_text('{"lexicon": true}\n', encoding="utf-8")
            self._commit(repo, "enable lexicon")

            res = self._run_cli(repo, stub, "--base", "main", "--json")
            self.assertEqual(res.returncode, 0, res.stderr + res.stdout)
            payload = json.loads(res.stdout)
            self.assertEqual(payload["packages"], ["apps/demo", "pkg/core"])
            self.assertEqual(payload["base_total"], 3)
            self.assertEqual(payload["head_total"], 3)
            self.assertTrue(call_log.exists(), "blood must run across workspace on config change")

            # Tightening blood-lint.json + sneaking in a NEW lexicon finding MUST FAIL.
            (repo / "apps" / "demo" / "main.blood").write_text(
                "pub fn run() {\n"
                "  // LINT:advice:needless_clone:demo.run:existing clone\n"
                "  // LINT:advice:lex_stutter_type:demo.DemoThing:preexisting stutter\n"
                "  // LINT:advice:lex_stutter_type:demo.DemoNew:brand new stutter\n"
                "}\n",
                encoding="utf-8",
            )
            res_new = self._run_cli(repo, stub, "--base", "main")
            self.assertEqual(res_new.returncode, 1, res_new.stderr + res_new.stdout)
            self.assertIn("demo.DemoNew", res_new.stdout)

            # Editing workspace.blood alone must also lint all non-vendor packages (not fast-path 0).
            self._git(repo, "checkout", "-qb", "manifest-only", "main")
            (repo / "workspace.blood").write_text(
                '// comment\nWorkspace { members: ["pkg/*", "apps/*"] }\n', encoding="utf-8"
            )
            self._commit(repo, "touch workspace.blood")
            res_ws = self._run_cli(repo, stub, "--base", "main", "--json")
            self.assertEqual(res_ws.returncode, 0, res_ws.stderr + res_ws.stdout)
            self.assertEqual(json.loads(res_ws.stdout)["packages"], ["apps/demo", "pkg/core"])

    def test_fail_closed_blood_exit_codes_empty_stdout_deleted_pkg_and_bad_base(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            repo, stub, _ = self._init_repo(tmp)
            self._git(repo, "checkout", "-qb", "fail-closed")
            (repo / "apps" / "demo" / "main.blood").write_text(
                "\npub fn run() {\n  // LINT:advice:needless_clone:demo.run:existing clone\n}\n",
                encoding="utf-8",
            )
            self._commit(repo, "touch apps/demo")

            def _make_custom_stub(name: str, body: str) -> Path:
                p = tmp / name
                p.write_text(f"#!/usr/bin/env python3\n{body}\n", encoding="utf-8")
                p.chmod(p.stat().st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)
                return p

            # 1) Exit 1 with 0 warnings -> rc_ok mismatch (exit 2).
            bad_rc1 = _make_custom_stub(
                "stub-rc1",
                'import json, sys; print(json.dumps({"count":0,"warnings":0,"advice":0,"findings":[]})); sys.exit(1)',
            )
            r1 = self._run_cli(repo, bad_rc1, "--base", "main", "--packages", "apps/demo")
            self.assertEqual(r1.returncode, 2)
            self.assertIn("exited 1 with 0 error(s)/warning(s)", r1.stderr)

            # 2) Exit 2 with valid JSON -> rc_ok mismatch (exit 2).
            bad_rc2 = _make_custom_stub(
                "stub-rc2",
                'import json, sys; print(json.dumps({"count":0,"warnings":0,"advice":0,"findings":[]})); sys.exit(2)',
            )
            r2 = self._run_cli(repo, bad_rc2, "--base", "main", "--packages", "apps/demo")
            self.assertEqual(r2.returncode, 2)
            self.assertIn("exited 2 with 0 error(s)/warning(s)", r2.stderr)

            # 3) Empty stdout crash -> exit 2.
            empty_stub = _make_custom_stub("stub-empty", 'import sys; sys.stderr.write("segfault\\n"); sys.exit(139)')
            r3 = self._run_cli(repo, empty_stub, "--base", "main", "--packages", "apps/demo")
            self.assertEqual(r3.returncode, 2)
            self.assertIn("produced no JSON output", r3.stderr)

            # 4) Deleted package in HEAD -> clean exit 0 (no not_found crash).
            self._git(repo, "rm", "-rq", "apps/demo")
            self._commit(repo, "delete apps/demo")
            r4 = self._run_cli(repo, stub, "--base", "main")
            self.assertEqual(r4.returncode, 0, r4.stderr + r4.stdout)

            # 5) Unresolvable --base -> exit 2.
            r5 = self._run_cli(repo, stub, "--base", "refs/heads/does-not-exist")
            self.assertEqual(r5.returncode, 2)
            self.assertIn("cannot resolve commit ref", r5.stderr)

            # 6) Unrelated history / shallow clone where merge-base fails -> exit 2.
            self._git(repo, "checkout", "--orphan", "orphan-branch")
            self._git(repo, "rm", "-rfq", ".")
            (repo / "README.md").write_text("orphan\n", encoding="utf-8")
            self._commit(repo, "orphan root")
            r6 = self._run_cli(repo, stub, "--base", "main")
            self.assertEqual(r6.returncode, 2)
            self.assertIn("git merge-base", r6.stderr)

    def test_per_checkout_tools_blood_dispatch_and_fail_closed(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            repo, _stub, _ = self._init_repo(tmp)
            log_file = tmp / "dispatch.log"

            def _write_checkout_blood(tag: str, *, fail_refusal: bool = False) -> None:
                tools_dir = repo / "tools"
                tools_dir.mkdir(exist_ok=True)
                blood_p = tools_dir / "blood"
                if fail_refusal:
                    body = (
                        f"#!/usr/bin/env python3\n"
                        f"import json, pathlib, sys\n"
                        f"with pathlib.Path({str(log_file)!r}).open('a', encoding='utf-8') as f: f.write({tag!r} + '\\n')\n"
                        f"print(json.dumps({{'ok': False, 'stage': 'check', 'diagnostics': ['base refusal']}}))\n"
                        f"sys.exit(2)\n"
                    )
                else:
                    body = (
                        f"#!/usr/bin/env python3\n"
                        f"import json, pathlib, sys\n"
                        f"with pathlib.Path({str(log_file)!r}).open('a', encoding='utf-8') as f: f.write({tag!r} + '\\n')\n"
                        f"finding = {{'rule': 'unused_needs', 'severity': 'advice', 'def_name': 'demo.run', "
                        f"'span': {{'file': 'apps/demo/main.blood', 'line': 2, 'col': 1}}, 'message': 'existing'}}\n"
                        f"print(json.dumps({{'schema_version': 1, 'count': 1, 'errors': 0, 'warnings': 0, 'advice': 1, 'findings': [finding]}}))\n"
                        f"sys.exit(0)\n"
                    )
                blood_p.write_text(body, encoding="utf-8")
                blood_p.chmod(blood_p.stat().st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)

            # BASE (main) has its own tools/blood.
            _write_checkout_blood("BASE")
            self._commit(repo, "add base tools/blood")

            # HEAD (upgrade branch) updates tools/blood and touches apps/demo.
            self._git(repo, "checkout", "-qb", "upgrade")
            _write_checkout_blood("HEAD")
            (repo / "apps" / "demo" / "main.blood").write_text(
                "\npub fn run() {\n  // touched\n}\n", encoding="utf-8"
            )
            self._commit(repo, "upgrade tools/blood and touch demo")

            # Run WITHOUT --blood so ratchet-lint dispatches per-checkout tools/blood.
            res = subprocess.run(
                [str(SCRIPT_PATH), "--repo-root", str(repo), "--base", "main"],
                capture_output=True,
                text=True,
            )
            self.assertEqual(res.returncode, 0, res.stderr + res.stdout)
            self.assertIn("ok: lint ratchet clean", res.stdout)
            calls = log_file.read_text(encoding="utf-8").splitlines()
            self.assertEqual(calls, ["HEAD", "BASE"])

            # Fail closed when BASE's tools/blood refuses.
            self._git(repo, "checkout", "-qb", "bad-base", "main")
            _write_checkout_blood("BASE_BAD", fail_refusal=True)
            self._commit(repo, "broken base tools/blood")
            self._git(repo, "checkout", "-qb", "head-on-bad-base")
            _write_checkout_blood("HEAD_OK")
            (repo / "apps" / "demo" / "main.blood").write_text(
                "\npub fn run() {\n  // touched 2\n}\n", encoding="utf-8"
            )
            self._commit(repo, "head ok over broken base")
            log_file.write_text("", encoding="utf-8")

            res_bad = subprocess.run(
                [str(SCRIPT_PATH), "--repo-root", str(repo), "--base", "bad-base"],
                capture_output=True,
                text=True,
            )
            self.assertEqual(res_bad.returncode, 2, res_bad.stderr + res_bad.stdout)
            self.assertIn("base refusal", res_bad.stderr)
            self.assertEqual(log_file.read_text(encoding="utf-8").splitlines(), ["HEAD_OK", "BASE_BAD"])


if __name__ == "__main__":
    unittest.main()
