#!/usr/bin/env python3
"""Offline unit tests for tools/win-vm (no real VM boot or network access)."""

from __future__ import annotations

import base64
import fcntl
import hashlib
import importlib.machinery
import importlib.util
import os
import struct
import subprocess
import sys
import tempfile
import unittest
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


class WinVmUnitTests(unittest.TestCase):
    def test_cli_arg_parsing_and_revert_alias(self) -> None:
        parser = WIN_VM.build_parser()

        a_rev = parser.parse_args(["revert", "clean-user"])
        self.assertEqual(a_rev.cmd, "revert")
        self.assertEqual(a_rev.name, "clean-user")
        self.assertTrue(WIN_VM.needs_host_lock(a_rev))

        a_list = parser.parse_args(["snapshot", "list"])
        self.assertEqual(a_list.cmd, "snapshot")
        self.assertEqual(a_list.action, "list")
        self.assertFalse(WIN_VM.needs_host_lock(a_list))

        a_save = parser.parse_args(["snapshot", "save", "dev-build"])
        self.assertTrue(WIN_VM.needs_host_lock(a_save))

        a_status = parser.parse_args(["status"])
        self.assertFalse(WIN_VM.needs_host_lock(a_status))

        a_ver = parser.parse_args([
            "--lock-timeout", "2.5",
            "verify-installer", "Zonda-0.13.2-windows-x64-setup.exe",
            "--ipv6-blackhole",
            "--out", "/tmp/out-dir",
            "--expected-node-version", "26.15.1",
        ])
        self.assertEqual(a_ver.lock_timeout, 2.5)
        self.assertEqual(a_ver.snapshot, "clean-user")
        self.assertTrue(a_ver.ipv6_blackhole)
        self.assertEqual(a_ver.out, "/tmp/out-dir")
        self.assertTrue(WIN_VM.needs_host_lock(a_ver))

        a_exec = parser.parse_args(["exec", "--snapshot", "dev-build", "--ipv6-blackhole", "--", "echo", "hi"])
        self.assertEqual(a_exec.snapshot, "dev-build")
        self.assertTrue(a_exec.ipv6_blackhole)
        self.assertEqual(WIN_VM._strip_leading_dashdash(a_exec.command), ["echo", "hi"])

    def test_missing_vm_dir_fails_with_actionable_hint(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            missing = Path(td) / "no-such-vm"
            env = {
                **os.environ,
                "ZONDA_WIN_VM_DIR": str(missing),
                "ZONDA_WIN_VM_LOCK_FILE": str(Path(td) / "vm.lock"),
            }
            res = subprocess.run(
                [sys.executable, str(WIN_VM_PATH), "status"],
                env=env,
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertNotEqual(res.returncode, 0)
            self.assertIn("not provisioned", res.stderr)
            self.assertIn("ZONDA_WIN_VM_DIR", res.stderr)
            self.assertIn("docs/agents/verification.md", res.stderr)

    def test_snapshot_name_validation_rejects_traversal_and_flags(self) -> None:
        for ok in ("clean-user", "dev-build", "snap_1.2-rc1", "A0"):
            self.assertEqual(WIN_VM.validate_snapshot_name(ok), ok)
        for bad in (
            "",
            None,
            ".",
            "..",
            "../escape",
            "a/b",
            r"a\b",
            "-flag",
            "--help",
            "has space",
            "semi;colon",
            "a" * 65,
        ):
            with self.assertRaises(WIN_VM.WinVmError, msg=f"should reject {bad!r}"):
                WIN_VM.validate_snapshot_name(bad)

    def test_exclusive_host_lock_contention_and_status_nonblocking(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            vm_dir = make_provisioned_dir(Path(td))
            lock_path = Path(td) / "test-win-vm.lock"
            fd = os.open(str(lock_path), os.O_RDWR | os.O_CREAT, 0o600)
            try:
                fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
                os.ftruncate(fd, 0)
                os.write(fd, b"pid=4242 action=verify-installer started=1\n")

                # Probe reports holder without blocking.
                holder = WIN_VM.probe_lock_holder(lock_path)
                self.assertIsNotNone(holder)
                assert holder is not None
                self.assertIn("pid=4242", holder)
                self.assertIn("verify-installer", holder)

                # Another mutating invocation times out cleanly against the held lock.
                env = {
                    **os.environ,
                    "ZONDA_WIN_VM_DIR": str(vm_dir),
                    "ZONDA_WIN_VM_LOCK_FILE": str(lock_path),
                    "ZONDA_WIN_VM_LOCK_TIMEOUT": "0.15",
                }
                res = subprocess.run(
                    [sys.executable, str(WIN_VM_PATH), "stop"],
                    env=env,
                    capture_output=True,
                    text=True,
                    check=False,
                    timeout=10,
                )
                self.assertEqual(res.returncode, 1)
                self.assertIn("timed out waiting", res.stderr)
                self.assertIn("pid=4242", res.stderr)
            finally:
                fcntl.flock(fd, fcntl.LOCK_UN)
                os.close(fd)

            # Once released, lock acquisition succeeds and cleans up metadata.
            self.assertIsNone(WIN_VM.probe_lock_holder(lock_path))
            with WIN_VM.acquire_host_lock(lock_path, action="unit-test", timeout_s=1.0):
                content = lock_path.read_text(encoding="utf-8")
                self.assertIn("action=unit-test", content)
            self.assertIsNone(WIN_VM.probe_lock_holder(lock_path))

    def test_qemu_cmd_construction_ipv6_modes(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            vm_dir = make_provisioned_dir(Path(td))
            cfg = WIN_VM.VmConfig(
                vm_dir=vm_dir,
                ovmf_code=vm_dir / "OVMF_CODE.fd",
                ssh_port=2229,
                vnc_display=15,
                ssh_user="zonda",
                lock_file=Path(td) / "vm.lock",
            )

            default_cmd = WIN_VM.build_qemu_cmd(cfg, ram_mb=4096, cpus=4)
            net_idx = default_cmd.index("-netdev") + 1
            self.assertEqual(default_cmd[net_idx], "user,id=net0,hostfwd=tcp:127.0.0.1:2229-:22")
            self.assertIn("127.0.0.1:15", default_cmd)

            no_v6_cmd = WIN_VM.build_qemu_cmd(cfg, ipv6=False)
            net_idx = no_v6_cmd.index("-netdev") + 1
            self.assertIn("ipv4=on", no_v6_cmd[net_idx])
            self.assertTrue(no_v6_cmd[net_idx].endswith(",ipv6=off"))

            bh_cmd = WIN_VM.build_qemu_cmd(cfg, ipv6=True, ipv6_blackhole=True)
            net_idx = bh_cmd.index("-netdev") + 1
            self.assertIn("ipv4=on", bh_cmd[net_idx])
            self.assertIn("ipv6=on", bh_cmd[net_idx])
            self.assertIn(f"ipv6-net={WIN_VM.IPV6_BLACKHOLE_NET}", bh_cmd[net_idx])

            with self.assertRaises(WIN_VM.WinVmError):
                WIN_VM.build_qemu_cmd(cfg, ipv6=False, ipv6_blackhole=True)

            scp_cmd = WIN_VM.scp_base_args(cfg, recursive=True)
            self.assertEqual(scp_cmd[:2], ["scp", "-O"])
            self.assertIn("-r", scp_cmd)

    def test_ipv6_blackhole_powershell_script_and_encoding(self) -> None:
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
        self.assertEqual(encoded_argv[:4], ["powershell", "-NoProfile", "-NonInteractive", "-EncodedCommand"])
        decoded = base64.b64decode(encoded_argv[4]).decode("utf-16le")
        self.assertIn("$ProgressPreference = 'SilentlyContinue'", decoded)
        self.assertIn("Write-Output 'ok'", decoded)

    def test_verify_installer_ps_quoting_and_version_helpers(self) -> None:
        self.assertEqual(WIN_VM.infer_installer_version("Zonda-0.13.2-windows-x64-setup.exe"), "0.13.2")
        self.assertIsNone(WIN_VM.infer_installer_version("custom-setup.exe"))
        pinned = WIN_VM.extract_pinned_node_version(REPO_ROOT)
        self.assertRegex(pinned, r"^\d+\.\d+\.\d+$")

        # Single quotes inside filename are safely doubled in PowerShell single-quoted literals.
        ps = WIN_VM.build_verify_installer_ps(
            stage_rel="zonda-verify",
            installer_name="Zonda's-0.13.2-setup.exe",
            version="0.13.2",
            expected_node_version=pinned,
            vc_redist_sha256="ab" * 32,
        )
        self.assertIn("'Zonda''s-0.13.2-setup.exe'", ps)
        self.assertIn("smoke-installer.ps1", ps)
        self.assertIn("RunE2E = $true", ps)
        self.assertIn("PythonExe = $pyExe", ps)
        self.assertIn("KeepE2EWorkDir = $true", ps)
        self.assertIn("ab" * 32, ps)

        # Unpinned vc_redist sets AllowUnpinnedVcRedist instead of empty hash.
        ps_unpinned = WIN_VM.build_verify_installer_ps(
            stage_rel="zonda-verify",
            installer_name="Zonda-0.13.2-windows-x64-setup.exe",
            version="0.13.2",
            expected_node_version=pinned,
            vc_redist_sha256=None,
        )
        self.assertIn("AllowUnpinnedVcRedist", ps_unpinned)

        # Reject path separators or invalid semver/hash.
        with self.assertRaises(WIN_VM.WinVmError):
            WIN_VM.build_verify_installer_ps(
                stage_rel="zonda-verify",
                installer_name="../evil.exe",
                version="0.13.2",
                expected_node_version=pinned,
                vc_redist_sha256=None,
            )
        with self.assertRaises(WIN_VM.WinVmError):
            WIN_VM.build_verify_installer_ps(
                stage_rel="zonda-verify",
                installer_name="setup.exe",
                version="0.13.2; whoami",
                expected_node_version=pinned,
                vc_redist_sha256=None,
            )

    def test_verify_installer_orchestration_out_dir_and_shutdown_on_failure(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            base = Path(td)
            vm_dir = make_provisioned_dir(base)
            installer = base / "Zonda-0.13.2-windows-x64-setup.exe"
            installer.write_bytes(b"MZ-stub")
            py_zip = base / "py-embed.zip"
            py_zip.write_bytes(b"PK-stub")
            out_dir = base / "out"

            cfg = WIN_VM.VmConfig(
                vm_dir=vm_dir,
                ovmf_code=vm_dir / "OVMF_CODE.fd",
                ssh_port=2222,
                vnc_display=11,
                ssh_user="zonda",
                lock_file=base / "vm.lock",
            )
            parser = WIN_VM.build_parser()
            args = parser.parse_args([
                "verify-installer",
                str(installer),
                "--python-zip", str(py_zip),
                "--out", str(out_dir),
                "--ipv6-blackhole",
            ])

            events: list[str] = []

            class FakeProc:
                def __init__(self, lines: list[str], rc: int) -> None:
                    self.stdout = iter(lines)
                    self._rc = rc

                def wait(self) -> int:
                    return self._rc

            def fake_run(cmd, **_kw):
                events.append("run:" + cmd[0])
                return subprocess.CompletedProcess(cmd, 0)

            def fake_popen(cmd, **_kw):
                events.append("popen:" + cmd[0])
                return FakeProc(["[verify-bundle] fail line\n"], 1)

            def fake_capture(_cfg, dest: Path) -> None:
                events.append("screenshot")
                dest.write_bytes(b"\x89PNG\r\n\x1a\n")

            def fake_pull(_cfg, r_path: str, l_path: Path) -> bool:
                events.append(f"pull:{r_path}")
                l_path.write_text("log", encoding="utf-8")
                return True

            with (
                mock.patch.object(WIN_VM, "pid_alive", side_effect=[None, 9999]),
                mock.patch.object(WIN_VM, "_snapshot_op", side_effect=lambda _c, a, n: events.append(f"snap:{a}:{n}") or 0),
                mock.patch.object(WIN_VM, "_start_vm", side_effect=lambda _c, **kw: events.append(f"start:bh={kw['ipv6_blackhole']}") or 0),
                mock.patch.object(WIN_VM, "_stop_vm", side_effect=lambda _c, **_kw: events.append("stop") or 0),
                mock.patch.object(WIN_VM.subprocess, "run", side_effect=fake_run),
                mock.patch.object(WIN_VM.subprocess, "Popen", side_effect=fake_popen),
                mock.patch.object(WIN_VM, "capture_screenshot", side_effect=fake_capture),
                mock.patch.object(WIN_VM, "_scp_pull_optional", side_effect=fake_pull),
            ):
                rc = WIN_VM.cmd_verify_installer(cfg, args)

            self.assertEqual(rc, 1)
            self.assertIn("snap:revert:clean-user", events)
            self.assertIn("start:bh=True", events)
            self.assertIn("screenshot", events)
            self.assertIn("stop", events)
            self.assertTrue((out_dir / "verify-installer.log").is_file())
            self.assertIn("fail line", (out_dir / "verify-installer.log").read_text(encoding="utf-8"))
            self.assertTrue((out_dir / "screen.png").is_file())
            self.assertTrue((out_dir / "zonda-smoke-install.log").is_file())
            self.assertTrue((out_dir / "zondad.stderr.log").is_file())

    def test_ppm_to_png_valid_and_malformed(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            ppm = Path(td) / "in.ppm"
            png = Path(td) / "out.png"
            # 2x2 RGB P6 PPM with a comment line.
            pixels = bytes([
                255, 0, 0,   0, 255, 0,
                0, 0, 255,   255, 255, 255,
            ])
            ppm.write_bytes(b"P6\n# test comment\n2 2\n255\n" + pixels)
            WIN_VM.ppm_to_png(ppm, png)

            data = png.read_bytes()
            self.assertTrue(data.startswith(b"\x89PNG\r\n\x1a\n"))
            ihdr_len = struct.unpack(">I", data[8:12])[0]
            self.assertEqual(ihdr_len, 13)
            self.assertEqual(data[12:16], b"IHDR")
            w, h, depth, ctype = struct.unpack(">IIBB", data[16:26])
            self.assertEqual((w, h, depth, ctype), (2, 2, 8, 2))

            # Verify IDAT decompresses back to exact scanlines.
            idat_off = 8 + 12 + ihdr_len
            idat_len = struct.unpack(">I", data[idat_off : idat_off + 4])[0]
            self.assertEqual(data[idat_off + 4 : idat_off + 8], b"IDAT")
            raw = zlib.decompress(data[idat_off + 8 : idat_off + 8 + idat_len])
            expected = b"\x00" + pixels[:6] + b"\x00" + pixels[6:]
            self.assertEqual(raw, expected)

            # Truncated PPM is rejected cleanly.
            bad_ppm = Path(td) / "bad.ppm"
            bad_ppm.write_bytes(b"P6\n2 2\n255\n\x00\x01")
            with self.assertRaises(WIN_VM.WinVmError):
                WIN_VM.ppm_to_png(bad_ppm, png)

    def test_ensure_embeddable_python_uses_verified_cache(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            vm_dir = make_provisioned_dir(Path(td))
            cfg = WIN_VM.VmConfig(
                vm_dir=vm_dir,
                ovmf_code=vm_dir / "OVMF_CODE.fd",
                ssh_port=2222,
                vnc_display=11,
                ssh_user="zonda",
                lock_file=Path(td) / "vm.lock",
            )
            cfg.cache_dir.mkdir(parents=True, exist_ok=True)
            cached = cfg.cache_dir / WIN_VM.PYTHON_EMBED_FILENAME
            payload = b"synthetic-embeddable-zip"
            cached.write_bytes(payload)
            digest = hashlib.sha256(payload).hexdigest()
            with (
                mock.patch.object(WIN_VM_LIB, "PYTHON_EMBED_SHA256", digest),
                mock.patch.object(
                    WIN_VM_LIB.urllib.request,
                    "urlopen",
                    side_effect=AssertionError("should not download when cache matches"),
                ),
            ):
                got = WIN_VM.ensure_embeddable_python(cfg)
            self.assertEqual(got, cached)


if __name__ == "__main__":
    unittest.main()
