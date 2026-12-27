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

    def test_parse_lint_json_and_refusals(self) -> None:
        payload = json.dumps(
            {
                "count": 2,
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
                "diagnostics": [],
            }
        )
        warns, findings = rl.parse_lint_json(payload, file_prefix="pkg/")
        self.assertEqual(warns, 1)
        self.assertEqual(len(findings), 2)
        self.assertEqual(findings[0].file, "pkg/acp/client_tests.blood")
        self.assertEqual(findings[1].file, "")

        with self.assertRaises(rl.RatchetError):
            rl.parse_lint_json(json.dumps({"ok": False, "error": "not_found", "message": "apps/missing"}))

        with self.assertRaises(rl.RatchetError):
            rl.parse_lint_json(json.dumps({"count": 5, "warnings": 0, "advice": 0, "findings": []}))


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

pat = re.compile(r"// LINT:(warning|advice):([^:]+):([^:]*):(.*)")
findings = []
warnings = 0
advice = 0
cwd = pathlib.Path.cwd()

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


if __name__ == "__main__":
    unittest.main()
