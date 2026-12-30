#!/usr/bin/env python3
"""Offline unit tests for tools/win-vm (no real VM boot or network access)."""

from __future__ import annotations

import base64
import fcntl
import hashlib
import importlib.machinery
import importlib.util
import io
import json
import os
import signal
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import unittest
import zipfile
import zlib
from pathlib import Path
from unittest import mock

REPO_ROOT = Path(__file__).resolve().parent.parent
WIN_VM_PATH = REPO_ROOT / "tools" / "win-vm"


def load_win_vm_module():
    loader = importlib.machinery.SourceFileLoader("zonda_win_vm", str(WIN_VM_PATH))
    spec = importlib.util.spec_from_loader(loader.name, loader)
    assert spec is not None
    mod = importlib.util.module_from_spec(spec)
    sys.modules[loader.name] = mod
    loader.exec_module(mod)
    return mod


WIN_VM = load_win_vm_module()
import win_vm_lib as WIN_VM_LIB  # noqa: E402
import win_vm_proc as WIN_VM_PROC  # noqa: E402


def make_provisioned_dir(base: Path) -> Path:
    vm_dir = base / "vm"
    (vm_dir / "snapshots" / "clean-user" / "tpm").mkdir(parents=True)
    (vm_dir / "tpm").mkdir(parents=True)
    (vm_dir / "win11.qcow2").write_bytes(b"qcow2-stub")
    (vm_dir / "OVMF_VARS.fd").write_bytes(b"ovmf-stub")
    (vm_dir / "OVMF_CODE.fd").write_bytes(b"ovmf-code-stub")
    (vm_dir / "ssh_ed25519").write_text("stub-key\n", encoding="utf-8")
    (vm_dir / "snapshots" / "clean-user" / "OVMF_VARS.fd").write_bytes(b"ovmf-snap")
    return vm_dir


def make_cfg(base: Path, vm_dir: Path | None = None, **overrides) -> WIN_VM.VmConfig:
    vd = make_provisioned_dir(base) if vm_dir is None else vm_dir
    kw = dict(
        vm_dir=vd,
        ovmf_code=vd / "OVMF_CODE.fd",
        ssh_port=2222,
        vnc_display=11,
        ssh_user="zonda",
        lock_file=base / "vm.lock",
    )
    kw.update(overrides)
    return WIN_VM.VmConfig(**kw)


def make_valid_py_zip(path: Path) -> Path:
    with zipfile.ZipFile(path, "w") as zf:
        zf.writestr("python.exe", b"MZ")
        zf.writestr("Lib/site.py", b"# stub\n")
    return path


class WinVmUnitTests(unittest.TestCase):
    def test_cli_arg_parsing_and_revert_alias(self) -> None:
        parser = WIN_VM.build_parser()
        a_rev = parser.parse_args(["revert", "clean-user"])
        self.assertEqual((a_rev.cmd, a_rev.name), ("revert", "clean-user"))
        self.assertTrue(WIN_VM.needs_host_lock(a_rev))

        a_list = parser.parse_args(["snapshot", "list"])
        self.assertFalse(WIN_VM.needs_host_lock(a_list))
        self.assertTrue(WIN_VM.needs_host_lock(parser.parse_args(["snapshot", "save", "dev-build"])))
        self.assertFalse(WIN_VM.needs_host_lock(parser.parse_args(["status"])))

        a_ver = parser.parse_args([
            "--lock-timeout", "2.5", "verify-installer", "Zonda-0.13.2-windows-x64-setup.exe",
            "--ipv6-blackhole", "--out", "/tmp/out-dir", "--expected-node-version", "26.15.1",
        ])
        self.assertEqual((a_ver.lock_timeout, a_ver.snapshot, a_ver.out), (2.5, "clean-user", "/tmp/out-dir"))
        self.assertTrue(a_ver.ipv6_blackhole and WIN_VM.needs_host_lock(a_ver))

        a_exec = parser.parse_args(["exec", "--snapshot", "dev-build", "--ipv6-blackhole", "--", "echo", "hi"])
        self.assertEqual(WIN_VM._strip_leading_dashdash(a_exec.command), ["echo", "hi"])

    def test_missing_vm_dir_fails_with_actionable_hint(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            env = {
                **os.environ,
                "ZONDA_WIN_VM_DIR": str(Path(td) / "no-such-vm"),
                "ZONDA_WIN_VM_LOCK_FILE": str(Path(td) / "vm.lock"),
            }
            res = subprocess.run([sys.executable, str(WIN_VM_PATH), "status"], env=env, capture_output=True, text=True)
            self.assertNotEqual(res.returncode, 0)
            for needle in ("not provisioned", "ZONDA_WIN_VM_DIR", "docs/agents/verification.md"):
                self.assertIn(needle, res.stderr)

    def test_snapshot_name_and_env_validation(self) -> None:
        for ok in ("clean-user", "dev-build", "snap_1.2-rc1", "A0"):
            self.assertEqual(WIN_VM.validate_snapshot_name(ok), ok)
        for bad in ("", None, ".", "..", "../escape", "a/b", r"a\b", "-flag", "--help", "has space", "a;b", "a" * 65):
            with self.assertRaises(WIN_VM.WinVmError):
                WIN_VM.validate_snapshot_name(bad)

        # Reject leading-dash or shell-metacharacter ZONDA_WIN_SSH_USER and malformed numeric env vars.
        for bad_user in ("-oProxyCommand=id", "--help", "bad user", "u;id", "u@host"):
            with self.assertRaises(WIN_VM.WinVmError):
                WIN_VM_LIB.config_from_env({"ZONDA_WIN_SSH_USER": bad_user})
        for env_key, bad_val in (
            ("ZONDA_WIN_SSH_PORT", "not-a-port"),
            ("ZONDA_WIN_SSH_PORT", "70000"),
            ("ZONDA_WIN_VNC_DISPLAY", "abc"),
            ("ZONDA_WIN_VNC_DISPLAY", "-1"),
        ):
            with self.assertRaises(WIN_VM.WinVmError):
                WIN_VM_LIB.config_from_env({env_key: bad_val})
        for bad_to in ("abc", "-1", "nan", "inf"):
            with self.assertRaises(WIN_VM.WinVmError):
                WIN_VM_LIB.parse_lock_timeout(bad_to)

    def test_default_lock_path_run_user_vs_tmp_fallback(self) -> None:
        uid = os.getuid()
        self.assertEqual(
            WIN_VM_LIB.default_lock_path({"ZONDA_WIN_VM_LOCK_FILE": "/custom/vm.lock"}),
            Path("/custom/vm.lock"),
        )
        run_dir = Path(f"/run/user/{uid}")
        if run_dir.is_dir() and not run_dir.is_symlink() and os.access(run_dir, os.W_OK):
            self.assertEqual(WIN_VM_LIB.default_lock_path({}), run_dir / "zonda-win-vm.lock")
        # Force /run/user/<uid> unavailable -> falls back to /tmp/zonda-win-vm-<uid>.lock.
        with mock.patch.object(WIN_VM_LIB.Path, "lstat", side_effect=FileNotFoundError):
            self.assertEqual(WIN_VM_LIB.default_lock_path({}), Path(f"/tmp/zonda-win-vm-{uid}.lock"))

    def test_exclusive_host_lock_contention_and_status_nonblocking(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            vm_dir = make_provisioned_dir(Path(td))
            lock_path = Path(td) / "test-win-vm.lock"
            fd = os.open(str(lock_path), os.O_RDWR | os.O_CREAT, 0o600)
            try:
                fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
                os.ftruncate(fd, 0)
                os.write(fd, b"pid=4242 action=verify-installer started=1\n")

                holder = WIN_VM.probe_lock_holder(lock_path)
                self.assertIsNotNone(holder)
                assert holder is not None
                self.assertIn("pid=4242", holder)

                env = {
                    **os.environ,
                    "ZONDA_WIN_VM_DIR": str(vm_dir),
                    "ZONDA_WIN_VM_LOCK_FILE": str(lock_path),
                    "ZONDA_WIN_VM_LOCK_TIMEOUT": "0.15",
                }
                # Mutating command times out cleanly.
                res = subprocess.run(
                    [sys.executable, str(WIN_VM_PATH), "stop"], env=env, capture_output=True, text=True, timeout=10
                )
                self.assertEqual(res.returncode, 1)
                self.assertIn("timed out waiting", res.stderr)
                self.assertIn("pid=4242", res.stderr)

                # Read-only `status` does NOT block under held lock and tolerates missing qemu-img.
                env_no_qemu = {**env, "PATH": ""}
                st_res = subprocess.run(
                    [sys.executable, str(WIN_VM_PATH), "status"], env=env_no_qemu, capture_output=True, text=True, timeout=5
                )
                self.assertEqual(st_res.returncode, 0, st_res.stderr)
                self.assertIn("lock:   held (pid=4242", st_res.stdout)
                self.assertIn("(qemu-img not installed)", st_res.stdout)

                # `snapshot list` fails cleanly when qemu-img is absent on PATH.
                ls_res = subprocess.run(
                    [sys.executable, str(WIN_VM_PATH), "snapshot", "list"], env=env_no_qemu, capture_output=True, text=True, timeout=5
                )
                self.assertEqual(ls_res.returncode, 1)
                self.assertIn("qemu-img not found on PATH", ls_res.stderr)
            finally:
                fcntl.flock(fd, fcntl.LOCK_UN)
                os.close(fd)

            self.assertIsNone(WIN_VM.probe_lock_holder(lock_path))
            with WIN_VM.acquire_host_lock(lock_path, action="unit-test", timeout_s=1.0):
                self.assertIn("action=unit-test", lock_path.read_text(encoding="utf-8"))
            self.assertIsNone(WIN_VM.probe_lock_holder(lock_path))

    def test_qemu_ssh_scp_cmd_construction_and_option_terminators(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            cfg = make_cfg(Path(td), ssh_port=2229, vnc_display=15)

            default_cmd = WIN_VM.build_qemu_cmd(cfg, ram_mb=4096, cpus=4)
            self.assertEqual(default_cmd[default_cmd.index("-netdev") + 1], "user,id=net0,hostfwd=tcp:127.0.0.1:2229-:22")
            self.assertIn("127.0.0.1:15", default_cmd)

            no_v6 = WIN_VM.build_qemu_cmd(cfg, ipv6=False)
            net_no_v6 = no_v6[no_v6.index("-netdev") + 1]
            self.assertIn("ipv4=on", net_no_v6)
            self.assertTrue(net_no_v6.endswith(",ipv6=off"))

            bh = WIN_VM.build_qemu_cmd(cfg, ipv6=True, ipv6_blackhole=True)
            net_bh = bh[bh.index("-netdev") + 1]
            self.assertIn(f"ipv4=on,ipv6=on,ipv6-net={WIN_VM.IPV6_BLACKHOLE_NET}", net_bh)

            with self.assertRaises(WIN_VM.WinVmError):
                WIN_VM.build_qemu_cmd(cfg, ipv6=False, ipv6_blackhole=True)

            ssh_cmd = WIN_VM.ssh_base_args(cfg)
            self.assertEqual(ssh_cmd[-2:], ["--", "zonda@127.0.0.1"])

            scp_cmd = WIN_VM.scp_base_args(cfg, recursive=True)
            self.assertEqual(scp_cmd[:2], ["scp", "-O"])
            self.assertIn("-r", scp_cmd)
            self.assertEqual(scp_cmd[-1], "--")

    def test_ipv6_blackhole_ps_and_safe_zip_extraction_ps(self) -> None:
        enable_ps = WIN_VM.build_ipv6_blackhole_ps(True)
        self.assertIn("Remove-NetFirewallRule", enable_ps)
        self.assertIn("New-NetFirewallRule", enable_ps)
        self.assertIn("2000::/3", enable_ps)
        self.assertIn("1-52", enable_ps)
        self.assertIn("54-65535", enable_ps)

        disable_ps = WIN_VM.build_ipv6_blackhole_ps(False)
        self.assertIn("Remove-NetFirewallRule", disable_ps)
        self.assertNotIn("New-NetFirewallRule", disable_ps)

        encoded_argv = WIN_VM.ps_encoded_command("Write-Output 'ok'")
        decoded = base64.b64decode(encoded_argv[4]).decode("utf-16le")
        self.assertIn("$ProgressPreference = 'SilentlyContinue'", decoded)

        pinned = WIN_VM.extract_pinned_node_version(REPO_ROOT)
        self.assertRegex(pinned, r"^\d+\.\d+\.\d+$")
        ps = WIN_VM.build_verify_installer_ps(
            stage_rel="zonda-verify",
            installer_name="Zonda-setup.exe",
            version="0.13.2",
            expected_node_version=pinned,
            vc_redist_sha256="ab" * 32,
        )
        self.assertNotIn("Expand-Archive", ps)
        self.assertIn("System.IO.Compression.ZipFile", ps)
        self.assertIn("GetFullPath", ps)
        self.assertIn("StartsWith($pyRoot", ps)
        self.assertIn("ab" * 32, ps)

        ps_unpinned = WIN_VM.build_verify_installer_ps(
            stage_rel="zonda-verify",
            installer_name="Zonda-setup.exe",
            version="0.13.2",
            expected_node_version=pinned,
            vc_redist_sha256=None,
        )
        self.assertIn("AllowUnpinnedVcRedist", ps_unpinned)

    def test_qmp_call_and_capture_screenshot_with_mock_unix_socket(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            base = Path(td)
            cfg = make_cfg(base)
            cfg.qemu_pid.write_text(f"{os.getpid()}\n", encoding="utf-8")
            received: list[dict] = []

            srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
            srv.bind(str(cfg.qmp_sock))
            srv.listen(1)

            def serve() -> None:
                conn, _ = srv.accept()
                try:
                    conn.sendall(b'{"QMP": {"version": {"qemu": {"major": 9}}}}\n')
                    f = conn.makefile("rwb")
                    cap = json.loads(f.readline().decode("utf-8"))
                    received.append(cap)
                    conn.sendall(b'{"return": {}}\n')
                    req = json.loads(f.readline().decode("utf-8"))
                    received.append(req)
                    # Emit an async event before the command response to verify event skipping.
                    conn.sendall(b'{"event": "RTC_CHANGE"}\n')
                    if req["execute"] == "screendump":
                        ppm = Path(req["arguments"]["filename"])
                        ppm.write_bytes(b"P6\n1 1\n255\n\x10\x20\x30")
                    conn.sendall(b'{"return": {}}\n')
                finally:
                    conn.close()
                    srv.close()

            th = threading.Thread(target=serve, daemon=True)
            th.start()
            out_png = base / "shot.png"
            fake_cmd = (["qemu-system-x86_64", f"file={cfg.disk}"], False)
            with mock.patch.object(WIN_VM_PROC, "proc_cmdline", return_value=fake_cmd):
                WIN_VM.capture_screenshot(cfg, out_png)
            th.join(timeout=5)

            self.assertEqual([r["execute"] for r in received], ["qmp_capabilities", "screendump"])
            self.assertTrue(out_png.read_bytes().startswith(b"\x89PNG\r\n\x1a\n"))

    def test_snapshot_ops_validation_atomic_save_revert_and_delete(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            base = Path(td)
            cfg = make_cfg(base)
            calls: list[list[str]] = []

            def fake_run(argv, **_kw):
                calls.append(list(argv))
                return subprocess.CompletedProcess(argv, 0)

            # Running VM is refused before invoking qemu-img.
            cfg.qemu_pid.write_text(f"{os.getpid()}\n", encoding="utf-8")
            fake_cmd = (["qemu-system-x86_64", f"file={cfg.disk}"], False)
            with (
                mock.patch.object(WIN_VM_PROC, "proc_cmdline", return_value=fake_cmd),
                mock.patch.object(WIN_VM.subprocess, "run", side_effect=fake_run),
            ):
                self.assertEqual(WIN_VM._snapshot_op(cfg, "save", "clean-user"), 1)
                self.assertEqual(calls, [])
            cfg.qemu_pid.unlink()

            # Missing snapshot metadata on revert raises BEFORE touching win11.qcow2.
            with mock.patch.object(WIN_VM.subprocess, "run", side_effect=fake_run):
                with self.assertRaises(WIN_VM.WinVmError):
                    WIN_VM._snapshot_op(cfg, "revert", "does-not-exist")
                self.assertEqual(calls, [])

            # Save stages OVMF_VARS + tpm + disk_snapshot.txt and runs qemu-img -c.
            (cfg.tpm_dir / "state.bin").write_bytes(b"tpm-v1")
            with mock.patch.object(WIN_VM.subprocess, "run", side_effect=fake_run):
                self.assertEqual(WIN_VM._snapshot_op(cfg, "save", "dev-build"), 0)
            self.assertEqual(calls, [["qemu-img", "snapshot", "-c", "dev-build", str(cfg.disk)]])
            self.assertTrue((cfg.snap_meta_dir / "dev-build" / "OVMF_VARS.fd").is_file())
            self.assertEqual((cfg.snap_meta_dir / "dev-build" / "tpm" / "state.bin").read_bytes(), b"tpm-v1")
            self.assertEqual((cfg.snap_meta_dir / "dev-build" / "disk_snapshot.txt").read_text(encoding="utf-8").strip(), "dev-build")

            # Overwriting an existing snapshot creates a fresh unique tag FIRST and preserves the old one on failure.
            cfg.ovmf_vars.write_bytes(b"ovmf-v2")
            calls.clear()
            with (
                mock.patch.object(WIN_VM_PROC.subprocess, "run", side_effect=subprocess.CalledProcessError(1, "qemu-img")),
                self.assertRaises(WIN_VM.WinVmError),
            ):
                WIN_VM._snapshot_op(cfg, "save", "dev-build")
            self.assertEqual((cfg.snap_meta_dir / "dev-build" / "OVMF_VARS.fd").read_bytes(), b"ovmf-stub")
            self.assertEqual((cfg.snap_meta_dir / "dev-build" / "disk_snapshot.txt").read_text(encoding="utf-8").strip(), "dev-build")

            # Successful overwrite creates fresh tag, commits metadata, then deletes old tag.
            calls.clear()
            with (
                mock.patch.object(WIN_VM_PROC.subprocess, "run", side_effect=fake_run),
                mock.patch.object(WIN_VM.subprocess, "run", side_effect=fake_run),
            ):
                self.assertEqual(WIN_VM._snapshot_op(cfg, "save", "dev-build"), 0)
            new_tag = (cfg.snap_meta_dir / "dev-build" / "disk_snapshot.txt").read_text(encoding="utf-8").strip()
            self.assertNotEqual(new_tag, "dev-build")
            self.assertTrue(new_tag.startswith("dev-build-"))
            self.assertEqual(calls[0][:4], ["qemu-img", "snapshot", "-c", new_tag])
            self.assertEqual(calls[-1][:4], ["qemu-img", "snapshot", "-d", "dev-build"])

            # Revert uses disk_snapshot.txt, clears revert.in-progress on success, and restores files.
            cfg.ovmf_vars.write_bytes(b"mutated")
            (cfg.tpm_dir / "state.bin").write_bytes(b"mutated-tpm")
            calls.clear()
            with mock.patch.object(WIN_VM_PROC.subprocess, "run", side_effect=fake_run):
                self.assertEqual(WIN_VM._snapshot_op(cfg, "revert", "dev-build"), 0)
            self.assertEqual(calls, [["qemu-img", "snapshot", "-a", new_tag, str(cfg.disk)]])
            self.assertEqual(cfg.ovmf_vars.read_bytes(), b"ovmf-v2")
            self.assertFalse(cfg.revert_marker.exists())

            # Failed revert leaves revert.in-progress marker and blocks _start_vm.
            with (
                mock.patch.object(WIN_VM_PROC.subprocess, "run", side_effect=subprocess.CalledProcessError(1, "qemu-img")),
                self.assertRaises(WIN_VM.WinVmError),
            ):
                WIN_VM._snapshot_op(cfg, "revert", "dev-build")
            self.assertTrue(cfg.revert_marker.is_file())
            with self.assertRaises(WIN_VM.WinVmError) as ctx_rev:
                WIN_VM._start_vm(cfg)
            self.assertIn("tools/win-vm revert dev-build", str(ctx_rev.exception))
            cfg.revert_marker.unlink()

            # Delete uses disk_snapshot.txt and removes metadata.
            calls.clear()
            with mock.patch.object(WIN_VM_PROC.subprocess, "run", side_effect=fake_run):
                self.assertEqual(WIN_VM._snapshot_op(cfg, "delete", "dev-build"), 0)
            self.assertEqual(calls, [["qemu-img", "snapshot", "-d", new_tag, str(cfg.disk)]])
            self.assertFalse((cfg.snap_meta_dir / "dev-build").exists())

    def test_cmd_exec_cold_boot_clears_blackhole_and_already_running_guards(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            base = Path(td)
            cfg = make_cfg(base)
            parser = WIN_VM.build_parser()

            # 1. Cold boot with wait=True clears stale blackhole rules when ipv6_blackhole=False.
            bh_calls: list[bool] = []
            with (
                mock.patch.object(WIN_VM, "pid_alive", side_effect=[None, 5555]),
                mock.patch.object(WIN_VM, "start_swtpm"),
                mock.patch.object(WIN_VM, "_run_checked"),
                mock.patch.object(WIN_VM, "wait_for_ssh", return_value=True),
                mock.patch.object(WIN_VM, "configure_ipv6_blackhole", side_effect=lambda _c, en: bh_calls.append(en)),
            ):
                self.assertEqual(WIN_VM._start_vm(cfg, wait=True, ipv6_blackhole=False), 0)
            self.assertEqual(bh_calls, [False])
            self.assertEqual(cfg.net_mode_file.read_text(encoding="utf-8").strip(), "default")

            # 2. Already-running VM in "default" mode refuses --ipv6-blackhole.
            cfg.qemu_pid.write_text(f"{os.getpid()}\n", encoding="utf-8")
            fake_cmd = (["qemu-system-x86_64", f"file={cfg.disk}"], False)
            args_bh = parser.parse_args(["exec", "--ipv6-blackhole", "--", "echo", "hi"])
            with mock.patch.object(WIN_VM_PROC, "proc_cmdline", return_value=fake_cmd):
                with self.assertRaises(WIN_VM.WinVmError) as ctx:
                    WIN_VM.cmd_exec(cfg, args_bh)
            self.assertIn("SLIRP mode", str(ctx.exception))

            # 3. Already-running VM with unready SSH raises clear WinVmError.
            args_ok = parser.parse_args(["exec", "--", "echo", "hi"])
            with (
                mock.patch.object(WIN_VM_PROC, "proc_cmdline", return_value=fake_cmd),
                mock.patch.object(WIN_VM, "ssh_ready", return_value=False),
            ):
                with self.assertRaises(WIN_VM.WinVmError) as ctx2:
                    WIN_VM.cmd_exec(cfg, args_ok)
            self.assertIn("SSH is not ready", str(ctx2.exception))
            cfg.qemu_pid.unlink()

            # 4. Cold-boot cmd_exec still calls _stop_vm (cleaning swtpm) even when QEMU crashed / pid_alive is None.
            stopped: list[bool] = []
            with (
                mock.patch.object(WIN_VM, "pid_alive", return_value=None),
                mock.patch.object(WIN_VM, "_start_vm", return_value=1),
                mock.patch.object(WIN_VM, "_stop_vm", side_effect=lambda _c, **_kw: stopped.append(True) or 0),
            ):
                self.assertEqual(WIN_VM.cmd_exec(cfg, args_ok), 1)
            self.assertEqual(stopped, [True])

    def test_stop_vm_and_swtpm_sigkill_escalation_and_survivor_preserves_pid(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            base = Path(td)
            cfg = make_cfg(base)
            cfg.swtpm_pid.write_text("99999\n", encoding="utf-8")
            cfg.qemu_pid.write_text("88888\n", encoding="utf-8")
            cfg.net_mode_file.write_text("default\n", encoding="utf-8")

            # Escalation: SIGTERM does not exit -> SIGKILL exits -> PID file unlinked.
            sigs: list[tuple[int, int]] = []
            with (
                mock.patch.object(WIN_VM, "pid_alive", return_value=99999),
                mock.patch.object(WIN_VM_PROC.os, "kill", side_effect=lambda p, s: sigs.append((p, s))),
                mock.patch.object(WIN_VM_PROC, "wait_pid_exit", side_effect=[False, True]),
            ):
                WIN_VM.stop_swtpm(cfg)
            self.assertEqual(sigs, [(99999, signal.SIGTERM), (99999, signal.SIGKILL)])
            self.assertFalse(cfg.swtpm_pid.exists())

            # Survivor after SIGKILL: raises WinVmError and MUST NOT unlink qemu.pid!
            sigs.clear()
            with (
                mock.patch.object(WIN_VM, "pid_alive", return_value=88888),
                mock.patch.object(WIN_VM, "qmp_call", side_effect=OSError("no qmp")),
                mock.patch.object(WIN_VM_PROC.os, "kill", side_effect=lambda p, s: sigs.append((p, s))),
                mock.patch.object(WIN_VM_PROC, "wait_pid_exit", return_value=False),
                mock.patch.object(WIN_VM, "wait_pid_exit", return_value=False),
            ):
                with self.assertRaises(WIN_VM.WinVmError):
                    WIN_VM._stop_vm(cfg, force=True)
            self.assertEqual(sigs, [(88888, signal.SIGTERM), (88888, signal.SIGKILL)])
            self.assertTrue(cfg.qemu_pid.is_file())

            # Real direct child process is reaped cleanly (no zombie hang on os.kill(pid, 0)).
            child = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(30)"])
            cfg.swtpm_pid.write_text(f"{child.pid}\n", encoding="utf-8")
            fake_swtpm_cmd = (["swtpm", "socket", f"path={cfg.tpm_sock}"], False)
            with mock.patch.object(WIN_VM_PROC, "proc_cmdline", return_value=fake_swtpm_cmd):
                WIN_VM.stop_swtpm(cfg)
            self.assertFalse(cfg.swtpm_pid.exists())
            self.assertIsNone(WIN_VM.pid_alive(cfg.swtpm_pid))

            # PID reuse (unrelated cmdline or changed start time) is treated as NOT our VM process.
            cfg.qemu_pid.write_text(f"{os.getpid()}\n", encoding="utf-8")
            self.assertIsNone(WIN_VM._qemu_alive(cfg))
            WIN_VM_PROC.pid_meta_path(cfg.qemu_pid).write_text(f"{os.getpid()} 1\n", encoding="utf-8")
            with (
                mock.patch.object(WIN_VM_PROC, "proc_start_time", return_value="999999"),
                mock.patch.object(WIN_VM_PROC, "proc_cmdline", return_value=(["qemu-system-x86_64", str(cfg.disk)], False)),
            ):
                self.assertIsNone(WIN_VM._qemu_alive(cfg))

            # EPERM on os.kill(pid, 0) does NOT falsely report stopped when process identity matches.
            WIN_VM_PROC.pid_meta_path(cfg.qemu_pid).unlink(missing_ok=True)
            with (
                mock.patch.object(WIN_VM_PROC.os, "kill", side_effect=PermissionError),
                mock.patch.object(WIN_VM_PROC, "proc_cmdline", return_value=(["qemu-system-x86_64", str(cfg.disk)], False)),
            ):
                self.assertEqual(WIN_VM._qemu_alive(cfg), os.getpid())

            # Non-positive PIDs (0, -1) are never probed with os.kill.
            for bad_pid in ("0", "-1", "-42"):
                cfg.qemu_pid.write_text(f"{bad_pid}\n", encoding="utf-8")
                self.assertIsNone(WIN_VM.pid_alive(cfg.qemu_pid))

    def test_verify_installer_fixed_remote_name_and_out_collection(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            base = Path(td)
            cfg = make_cfg(base)
            # Local installer filename contains spaces and shell metacharacters.
            installer = base / "Zonda & test '0.13.2'.exe"
            installer.write_bytes(b"MZ-stub")
            py_zip = make_valid_py_zip(base / "py-embed.zip")
            out_dir = base / "out"
            out_dir.mkdir()
            # Pre-populate a stale known artifact (must be cleared) and an unrelated user file (must survive).
            (out_dir / "verify-report.json").write_text("stale", encoding="utf-8")
            (out_dir / "keep-me.txt").write_text("preserve", encoding="utf-8")

            parser = WIN_VM.build_parser()
            args = parser.parse_args([
                "verify-installer", str(installer),
                "--expected-version", "0.13.2",
                "--python-zip", str(py_zip),
                "--out", str(out_dir),
                "--ipv6-blackhole",
            ])

            scp_dests: list[str] = []
            events: list[str] = []

            class FakeProc:
                def __init__(self, lines: list[str], rc: int) -> None:
                    self.stdout = io.StringIO("".join(lines))
                    self._rc = rc

                def wait(self, **_kw) -> int:
                    return self._rc

                def poll(self) -> int:
                    return self._rc

            def fake_run(cmd, **_kw):
                if cmd[0] == "scp":
                    scp_dests.append(cmd[-1])
                events.append("run:" + cmd[0])
                return subprocess.CompletedProcess(cmd, 0)

            def flaky_pull(_c, r_path: str, l_path: Path) -> bool:
                if "verify-report.json" in r_path:
                    raise subprocess.TimeoutExpired(cmd="scp", timeout=60)
                l_path.write_text("log", encoding="utf-8")
                return True

            with (
                mock.patch.object(WIN_VM, "pid_alive", side_effect=[None, 9999]),
                mock.patch.object(WIN_VM, "_snapshot_op", side_effect=lambda _c, a, n: events.append(f"snap:{a}:{n}") or 0),
                mock.patch.object(WIN_VM, "_start_vm", side_effect=lambda _c, **kw: events.append(f"start:bh={kw['ipv6_blackhole']}") or 0),
                mock.patch.object(WIN_VM, "_stop_vm", side_effect=lambda _c, **_kw: events.append("stop") or 0),
                mock.patch.object(WIN_VM.subprocess, "run", side_effect=fake_run),
                mock.patch.object(WIN_VM_PROC.subprocess, "Popen", return_value=FakeProc(["[verify-bundle] fail\n"], 1)),
                mock.patch.object(WIN_VM, "capture_screenshot", side_effect=lambda _c, p: p.write_bytes(b"\x89PNG\r\n\x1a\n")),
                mock.patch.object(WIN_VM, "_scp_pull_optional", side_effect=flaky_pull),
            ):
                rc = WIN_VM.cmd_verify_installer(cfg, args)

            self.assertEqual(rc, 1)
            self.assertIn("zonda@127.0.0.1:zonda-verify/Zonda-setup.exe", scp_dests)
            self.assertFalse(any("&" in d or "'" in d or " " in d for d in scp_dests))
            self.assertIn("stop", events)
            self.assertFalse((out_dir / "verify-report.json").exists())
            self.assertEqual((out_dir / "keep-me.txt").read_text(encoding="utf-8"), "preserve")
            self.assertTrue((out_dir / "verify-installer.log").is_file())
            self.assertTrue((out_dir / "screen.png").is_file())

    def test_ensure_embeddable_python_cache_sha_size_limit_and_zip_slip(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            base = Path(td)
            cfg = make_cfg(base)
            cfg.cache_dir.mkdir(parents=True, exist_ok=True)
            cached = make_valid_py_zip(cfg.cache_dir / WIN_VM.PYTHON_EMBED_FILENAME)
            digest = hashlib.sha256(cached.read_bytes()).hexdigest()

            # 1. Verified cache hit makes zero HTTP calls.
            with (
                mock.patch.object(WIN_VM_LIB, "PYTHON_EMBED_SHA256", digest),
                mock.patch.object(WIN_VM_LIB.urllib.request, "urlopen", side_effect=AssertionError("unexpected fetch")),
            ):
                self.assertEqual(WIN_VM.ensure_embeddable_python(cfg), cached)

            # 2. HTTP SHA-256 mismatch rejected and temp cleaned up.
            cached.unlink()
            bad_bytes = io.BytesIO(b"PK-wrong-digest")
            with (
                mock.patch.object(WIN_VM_LIB.urllib.request, "urlopen", return_value=bad_bytes),
                self.assertRaises(WIN_VM.WinVmError) as ctx_sha,
            ):
                WIN_VM.ensure_embeddable_python(cfg)
            self.assertIn("SHA-256 mismatch", str(ctx_sha.exception))
            self.assertFalse(list(cfg.cache_dir.glob("*.tmp")))

            # 3. HTTP download exceeding MAX_PYTHON_ZIP_BYTES aborts immediately.
            big_stream = io.BytesIO(b"A" * 2048)
            with (
                mock.patch.object(WIN_VM_LIB, "MAX_PYTHON_ZIP_BYTES", 512),
                mock.patch.object(WIN_VM_LIB.urllib.request, "urlopen", return_value=big_stream),
                self.assertRaises(WIN_VM.WinVmError) as ctx_sz,
            ):
                WIN_VM.ensure_embeddable_python(cfg)
            self.assertIn("exceeded", str(ctx_sz.exception))

            # 4. Zip Slip traversal, absolute path, drive path, and POSIX symlinks rejected on --python-zip.
            for label, member, is_sym in (
                ("traversal", "../evil.dll", False),
                ("abs", "/etc/passwd", False),
                ("drive", "C:/Windows/evil.dll", False),
                ("symlink", "link.exe", True),
            ):
                zpath = base / f"bad-{label}.zip"
                with zipfile.ZipFile(zpath, "w") as zf:
                    zi = zipfile.ZipInfo(member)
                    if is_sym:
                        zi.external_attr = (0o120777 << 16)
                    zf.writestr(zi, b"x")
                with self.assertRaises(WIN_VM.WinVmError, msg=f"should reject {label}"):
                    WIN_VM.ensure_embeddable_python(cfg, zpath)

    def test_ppm_to_png_valid_and_malformed(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            ppm = Path(td) / "in.ppm"
            png = Path(td) / "out.png"
            pixels = bytes([255, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255])
            ppm.write_bytes(b"P6\n# test comment\n2 2\n255\n" + pixels)
            WIN_VM.ppm_to_png(ppm, png)

            data = png.read_bytes()
            self.assertTrue(data.startswith(b"\x89PNG\r\n\x1a\n"))
            w, h, depth, ctype = struct.unpack(">IIBB", data[16:26])
            self.assertEqual((w, h, depth, ctype), (2, 2, 8, 2))
            idat_off = 8 + 12 + 13
            idat_len = struct.unpack(">I", data[idat_off : idat_off + 4])[0]
            self.assertEqual(zlib.decompress(data[idat_off + 8 : idat_off + 8 + idat_len]), b"\x00" + pixels[:6] + b"\x00" + pixels[6:])

            for bad_data in (b"P6\n2 2\n255\n\x00\x01", b"P6\nNaN 2\n255\n", b"P5\n1 1\n255\n\x00"):
                bad_ppm = Path(td) / "bad.ppm"
                bad_ppm.write_bytes(bad_data)
                with self.assertRaises(WIN_VM.WinVmError):
                    WIN_VM.ppm_to_png(bad_ppm, png)


if __name__ == "__main__":
    unittest.main()
