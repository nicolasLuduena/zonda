#!/usr/bin/env python3
"""Unit and fake-bundle integration tests for packaging/verify-installed-bundle.py."""

from __future__ import annotations

import importlib.util
import json
import os
import stat
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

REPO_ROOT = Path(__file__).resolve().parents[1]
SCRIPT_PATH = REPO_ROOT / "packaging" / "verify-installed-bundle.py"

spec = importlib.util.spec_from_file_location("verify_installed_bundle", SCRIPT_PATH)
assert spec is not None and spec.loader is not None
vib = importlib.util.module_from_spec(spec)
spec.loader.exec_module(vib)


def write_executable(path: Path, body: str) -> None:
    path.write_text(body, encoding="utf-8")
    path.chmod(path.stat().st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)


class VerifyInstalledBundleTests(unittest.TestCase):
    def test_synthetic_png_and_wav_generators_produce_valid_files(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            png = root / "swatch.png"
            wav = root / "tone.wav"
            vib.write_synthetic_png(png, 32, 24)
            vib.write_synthetic_wav(wav, duration_sec=0.25, sample_rate=48_000)

            vib.verify_png_file(png)
            wav_bytes = wav.read_bytes()
            self.assertTrue(wav_bytes.startswith(b"RIFF"))
            self.assertEqual(wav_bytes[8:12], b"WAVE")
            self.assertGreater(len(wav_bytes), 40_000)

    def test_verify_mp4_container_checks_size_and_ftyp_magic(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            good = root / "good.mp4"
            good.write_bytes(b"\x00\x00\x00\x18ftypisom" + b"\x00" * 1024)
            vib.verify_mp4_container(good)

            bad_magic = root / "bad.mp4"
            bad_magic.write_bytes(b"NOT_AN_MP4" * 100)
            with self.assertRaises(vib.VerifyError):
                vib.verify_mp4_container(bad_magic)

            tiny = root / "tiny.mp4"
            tiny.write_bytes(b"\x00\x00\x00\x18ftypisom")
            with self.assertRaises(vib.VerifyError):
                vib.verify_mp4_container(tiny)

    def test_build_isolated_env_scrubs_proxies_ca_and_enforces_system32_path_on_windows(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            base = {
                "PATH": r"C:\msys64\usr\bin;C:\llvm\bin;C:\Windows\System32",
                "Path": r"C:\duplicate\bin",
                "SystemRoot": r"C:\Windows",
                "HTTP_PROXY": "http://proxy.invalid:8080",
                "HTTPS_PROXY": "http://proxy.invalid:8080",
                "SSL_CERT_FILE": "/tmp/custom-ca.pem",
                "CURL_CA_BUNDLE": "/tmp/custom-ca.pem",
                "OPENSSL_CONF": "/tmp/openssl.cnf",
                "NODE_EXTRA_CA_CERTS": "/tmp/extra-ca.pem",
                "ZONDA_NODE_BIN": "/opt/fake/node",
                "ZONDA_DAEMON_BIN": "/opt/fake/zondad",
                "LD_LIBRARY_PATH": "/tmp/evil/lib",
                "DYLD_LIBRARY_PATH": "/tmp/evil/lib",
                "DYLD_INSERT_LIBRARIES": "/tmp/evil.dylib",
                "DYLD_FRAMEWORK_PATH": "/tmp/evil/fw",
                "DYLD_FALLBACK_FRAMEWORK_PATH": "/tmp/evil/fw2",
            }
            with mock.patch.object(vib, "is_windows", return_value=True):
                win_env = vib.build_isolated_env(
                    root,
                    root / "rt",
                    root / "cfg",
                    root / "proj",
                    system32_only_path=True,
                    clean_dyld=True,
                    base_env=base,
                )
            self.assertEqual(win_env["PATH"], r"C:\Windows\System32;C:\Windows")
            self.assertNotIn("Path", win_env)
            for scrubbed in (
                "HTTP_PROXY",
                "HTTPS_PROXY",
                "SSL_CERT_FILE",
                "CURL_CA_BUNDLE",
                "OPENSSL_CONF",
                "NODE_EXTRA_CA_CERTS",
                "ZONDA_NODE_BIN",
                "ZONDA_DAEMON_BIN",
                "LD_LIBRARY_PATH",
                "DYLD_LIBRARY_PATH",
                "DYLD_INSERT_LIBRARIES",
                "DYLD_FRAMEWORK_PATH",
                "DYLD_FALLBACK_FRAMEWORK_PATH",
            ):
                self.assertNotIn(scrubbed, win_env)
            self.assertEqual(win_env["ZONDA_RUNTIME_DIR"], str(root / "rt"))
            self.assertEqual(win_env["ZONDA_DISABLE_AUTOUPDATE"], "1")

    def test_verify_managed_node_runtime_retries_transient_502_and_validates_containment(self) -> None:
        if os.name == "nt":
            self.skipTest("fake POSIX shell node script")
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            cfg = root / "config"
            node_bin = cfg / "agents" / "runtime" / "node" / "26.15.1" / "bin" / "node"
            node_bin.parent.mkdir(parents=True, exist_ok=True)
            write_executable(node_bin, "#!/bin/sh\necho v26.15.1\n")

            ready_body = json.dumps(
                {
                    "status": "ready",
                    "version": "26.15.1",
                    "root": str(node_bin.parent.parent),
                    "bin_dir": str(node_bin.parent),
                    "node_bin": str(node_bin),
                    "npm_bin": str(node_bin.parent / "npm"),
                }
            )
            calls = [(502, '{"error":"transient CDN 502"}'), (200, ready_body), (200, ready_body)]

            with mock.patch.object(vib, "daemon_http_post", side_effect=calls) as post_mock:
                with mock.patch.object(vib.time, "sleep"):
                    out = vib.verify_managed_node_runtime(
                        {"port": 41234, "token": "a" * 64},
                        cfg,
                        dict(os.environ),
                        retries=3,
                        expected_node_version="26.15.1",
                    )
            self.assertEqual(out["version"], "26.15.1")
            self.assertEqual(post_mock.call_count, 3)

            # Node binary outside <config>/agents/runtime/node/<ver>/ must be rejected.
            outside_bin = root / "outside-node"
            write_executable(outside_bin, "#!/bin/sh\necho v26.15.1\n")
            escaped_body = json.dumps(
                {
                    "status": "ready",
                    "version": "26.15.1",
                    "root": str(root),
                    "bin_dir": str(root),
                    "node_bin": str(outside_bin),
                    "npm_bin": str(outside_bin),
                }
            )
            with mock.patch.object(vib, "daemon_http_post", return_value=(200, escaped_body)):
                with self.assertRaises(vib.VerifyError):
                    vib.verify_managed_node_runtime({"port": 41234, "token": "a" * 64}, cfg, dict(os.environ), retries=1)

            # Adversarial path/traversal versions must be rejected BEFORE executing node_bin.
            for evil_version in ("/usr/bin", "../../usr/bin", "..", "26.15.1/../evil", "v26.15.1"):
                evil_body = json.dumps(
                    {
                        "status": "ready",
                        "version": evil_version,
                        "root": "/usr/bin",
                        "bin_dir": "/usr/bin",
                        "node_bin": str(outside_bin),
                        "npm_bin": str(outside_bin),
                    }
                )
                with self.subTest(evil_version=evil_version):
                    with mock.patch.object(vib, "daemon_http_post", return_value=(200, evil_body)):
                        with mock.patch.object(vib, "run_cmd") as run_mock:
                            with self.assertRaises(vib.VerifyError):
                                vib.verify_managed_node_runtime(
                                    {"port": 41234, "token": "a" * 64},
                                    cfg,
                                    dict(os.environ),
                                    retries=1,
                                )
                            run_mock.assert_not_called()

    def test_verify_zonda_ui_smoke_rejects_disconnected_or_empty_tree(self) -> None:
        if os.name == "nt":
            self.skipTest("fake POSIX UI test")
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            py = sys.executable

            def make_ui(name: str, tree_obj: dict, stderr_msg: str = "") -> Path:
                p = root / name
                write_executable(
                    p,
                    f"""#!{py}
import json, sys
from pathlib import Path
args = sys.argv[1:]
tree = Path(args[args.index('--tree') + 1])
snap = Path(args[args.index('--snap') + 1])
tree.write_text(json.dumps({tree_obj!r}))
snap.write_bytes(b'\\x89PNG\\r\\n\\x1a\\n' + b'\\x00' * 128)
if {stderr_msg!r}:
    sys.stderr.write({stderr_msg!r} + '\\n')
sys.exit(0)
""",
                )
                return p

            bad_cases = [
                ("disconnected-chip", {"elements": [{"key": "daemon-status-chip", "label": "Disconnected"}, {"text": "E2E Smoke"}]}, ""),
                ("status-disconnected-key", {"elements": [{"key": "daemon-status-chip", "label": "status-disconnected"}, {"text": "E2E Smoke"}]}, ""),
                ("missing-chip", {"elements": [{"key": "root", "text": "E2E Smoke"}]}, ""),
                ("missing-project-title", {"elements": [{"key": "daemon-status-chip", "label": "Connected"}]}, ""),
                ("legacy-nodes-key", {"nodes": [{"name": "root"}]}, ""),
                ("empty-elements", {"elements": []}, ""),
                ("stderr-no-conn", {"elements": [{"key": "daemon-status-chip", "label": "Connected"}, {"text": "E2E Smoke"}]}, "no connection to the daemon"),
                ("stderr-cant-open", {"elements": [{"key": "daemon-status-chip", "label": "Connected"}, {"text": "E2E Smoke"}]}, "project can't be opened"),
            ]
            for label, tree_obj, stderr_msg in bad_cases:
                with self.subTest(case=label):
                    ui_bin = make_ui(f"ui-{label}", tree_obj, stderr_msg)
                    with self.assertRaises(vib.VerifyError):
                        vib.verify_zonda_ui_smoke(
                            {"zonda-ui": ui_bin},
                            [],
                            {"port": 41234, "token": "a" * 64},
                            root / "proj",
                            root / f"out-{label}",
                            dict(os.environ),
                        )

    def test_full_end_to_end_flow_against_fake_installed_bundle(self) -> None:
        if os.name == "nt":
            self.skipTest("fake POSIX bundle test")
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            bin_dir = root / "bundle" / "bin"
            bin_dir.mkdir(parents=True)
            py = sys.executable

            # Fake zondad: speaks /v1/health, /v1/shutdown, and /v1/chats/node-runtime/ensure,
            # writes daemon.json, and removes daemon.json on clean shutdown.
            write_executable(
                bin_dir / "zondad",
                f"""#!{py}
import http.server, json, os, stat, sys, threading
from pathlib import Path
args = sys.argv[1:]
if '--version' in args:
    print('zondad 9.9.9')
    sys.exit(0)
if '--help' in args:
    print('usage: zondad')
    sys.exit(0)
rt = Path(args[args.index('--runtime-dir') + 1])
cfg = Path(args[args.index('--config-dir') + 1])
tok = 'a' * 64
srv = None
class H(http.server.BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def _send(self, code, obj):
        raw = json.dumps(obj).encode()
        self.send_response(code)
        self.send_header('Content-Length', str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)
    def do_POST(self):
        if self.headers.get('Authorization') != f'Bearer {{tok}}':
            return self._send(401, {{'error': 'unauthorized'}})
        length = int(self.headers.get('Content-Length', '0'))
        if length: self.rfile.read(length)
        if self.path == '/v1/chats/node-runtime/ensure':
            nb = cfg / 'agents' / 'runtime' / 'node' / '26.15.1' / 'bin' / 'node'
            nb.parent.mkdir(parents=True, exist_ok=True)
            nb.write_text('#!/bin/sh\\necho v26.15.1\\n', encoding='utf-8')
            nb.chmod(nb.stat().st_mode | stat.S_IXUSR)
            return self._send(200, {{
                'status': 'ready',
                'version': '26.15.1',
                'root': str(nb.parent.parent),
                'bin_dir': str(nb.parent),
                'node_bin': str(nb),
                'npm_bin': str(nb.parent / 'npm'),
            }})
        if self.path == '/v1/shutdown':
            self._send(200, {{'status': 'shutting_down'}})
            threading.Thread(target=srv.shutdown, daemon=True).start()
            return
        self._send(404, {{'error': 'not found'}})
srv = http.server.ThreadingHTTPServer(('127.0.0.1', 0), H)
disc = rt / 'daemon.json'
disc.write_text(json.dumps({{'pid': os.getpid(), 'port': srv.server_port, 'token': tok, 'protocol_version': 1}}))
try:
    srv.serve_forever()
finally:
    if disc.exists(): disc.unlink()
""",
            )

            # Fake zonda CLI exercising every subcommand invoked by verify-installed-bundle.py.
            write_executable(
                bin_dir / "zonda",
                f"""#!{py}
import http.client, json, sys
from pathlib import Path
args = sys.argv[1:]
if '--version' in args:
    print('zonda 9.9.9')
    sys.exit(0)
if '--help' in args:
    print('usage: zonda')
    sys.exit(0)
def opt(flag):
    return args[args.index(flag) + 1]
rt = Path(opt('--runtime-dir'))
disc = json.loads((rt / 'daemon.json').read_text())
if 'daemon' in args and 'status' in args:
    print(f"zondad running (pid={{disc['pid']}}, port={{disc['port']}}, protocol_version=1, status=ok)")
    sys.exit(0)
if 'daemon' in args and 'stop' in args:
    c = http.client.HTTPConnection('127.0.0.1', disc['port'], timeout=10)
    c.request('POST', '/v1/shutdown', body=b'{{}}', headers={{'Authorization': f"Bearer {{disc['token']}}", 'Host': f"127.0.0.1:{{disc['port']}}"}})
    assert c.getresponse().status == 200
    print('Stopped zondad')
    sys.exit(0)
if 'project' in args and 'new' in args:
    p = Path(opt('--dir'))
    p.mkdir(parents=True, exist_ok=True)
    (p / 'zonda.json').write_text('{{"title":"E2E Smoke"}}')
    sys.exit(0)
if 'project' in args and 'open' in args:
    print(json.dumps({{'title': 'E2E Smoke', 'project_dir': args[args.index('open') + 1]}}))
    sys.exit(0)
if 'project' in args and 'ls' in args:
    print(json.dumps({{'projects': [{{'title': 'E2E Smoke', 'path': '/tmp/p'}}]}}))
    sys.exit(0)
if 'import' in args or ('tx' in args and 'apply' in args):
    print(json.dumps({{'ok': True}}))
    sys.exit(0)
if 'export' in args and '--mp4' in args:
    p = Path(opt('--project'))
    out = p / 'exports' / opt('--out')
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_bytes(b'\\x00\\x00\\x00\\x18ftypisom' + b'\\x00' * 1024)
    print(json.dumps({{'output_path': str(out), 'frames_encoded': 12, 'encoder_name': 'libopenh264', 'audio_encoder_name': 'aac'}}))
    sys.exit(0)
if 'render-frame' in args:
    p = Path(opt('--project'))
    out = p / 'exports' / opt('--out')
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_bytes(b'\\x89PNG\\r\\n\\x1a\\n' + b'\\x00' * 128)
    sys.exit(0)
sys.exit(2)
""",
            )

            # Fake zonda-ui writing tree.json and snap.png cleanly.
            write_executable(
                bin_dir / "zonda-ui",
                f"""#!{py}
import json, sys
from pathlib import Path
args = sys.argv[1:]
if '--version' in args:
    print('zonda-ui 9.9.9')
    sys.exit(0)
if '--help' in args:
    print('usage: zonda-ui')
    sys.exit(0)
tree = Path(args[args.index('--tree') + 1])
snap = Path(args[args.index('--snap') + 1])
tree.write_text(json.dumps({{
    'elements': [
        {{'key': 'zonda-shell-root', 'role': 'group'}},
        {{'key': 'daemon-status-chip', 'role': 'group', 'label': 'Connected'}},
        {{'key': 'project-title', 'role': 'text', 'text': 'E2E Smoke'}},
    ]
}}))
snap.write_bytes(b'\\x89PNG\\r\\n\\x1a\\n' + b'\\x00' * 128)
sys.exit(0)
""",
            )

            report_file = root / "report.json"
            rc = vib.main(
                [
                    "--bin-dir",
                    str(bin_dir),
                    "--expected-version",
                    "9.9.9",
                    "--expected-node-version",
                    "26.15.1",
                    "--clean-dyld",
                    "--json-report",
                    str(report_file),
                ]
            )
            self.assertEqual(rc, 0)
            rep = json.loads(report_file.read_text(encoding="utf-8"))
            self.assertEqual(rep["expected_version"], "9.9.9")
            self.assertEqual(rep["ffmpeg"]["frames_encoded"], 12)
            self.assertEqual(rep["node_runtime"]["version"], "26.15.1")
            self.assertGreater(rep["ui_smoke"]["tree_bytes"], 0)
            self.assertEqual(rep["ui_smoke"]["daemon_status"], "Connected")
            self.assertGreaterEqual(rep["ui_smoke"]["element_count"], 3)

    def test_verify_clean_shutdown_detects_reparented_process_group_orphan(self) -> None:
        if os.name == "nt":
            self.skipTest("POSIX process-group orphan detection test")
        import subprocess

        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            rt = root / "rt"
            rt.mkdir()
            fake_cli = root / "zonda"
            write_executable(fake_cli, "#!/bin/sh\nexit 0\n")

            # Spawn a process in its own session that forks a lingering sleeper in the same
            # process group and exits immediately (simulating a reparented orphan).
            daemon_proc = subprocess.Popen(
                [sys.executable, "-c", "import subprocess, sys; subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(30)'])"],
                start_new_session=True,
                text=True,
            )
            try:
                with self.assertRaisesRegex(vib.VerifyError, "process group"):
                    vib.verify_clean_shutdown(
                        {"zonda": fake_cli},
                        [],
                        rt,
                        daemon_proc,
                        dict(os.environ),
                    )
            finally:
                vib.terminate_process_tree(daemon_proc)
            # After emergency teardown, the process group must be completely empty.
            vib.check_process_group_empty(daemon_proc.pid)

    def test_verify_clean_shutdown_checks_windows_job_object_descendants(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            rt = root / "rt"
            rt.mkdir()
            fake_proc = mock.MagicMock()
            fake_proc.pid = 4321
            fake_proc.wait.return_value = 0

            class _FakeJob:
                def __init__(self, pids: list[int]) -> None:
                    self._pids = pids

                def active_pids(self) -> list[int]:
                    return list(self._pids)

            with (
                mock.patch.object(vib, "is_windows", return_value=True),
                mock.patch.object(vib, "run_cmd"),
                mock.patch.object(vib.time, "sleep"),
                mock.patch.object(vib.time, "monotonic", side_effect=[0.0, 0.5, 3.0]),
            ):
                with self.assertRaisesRegex(vib.VerifyError, "Windows Job Object"):
                    vib.verify_clean_shutdown(
                        {"zonda": root / "zonda.exe"},
                        [],
                        rt,
                        fake_proc,
                        {},
                        win_job=_FakeJob([9999]),
                    )

            with (
                mock.patch.object(vib, "is_windows", return_value=True),
                mock.patch.object(vib, "run_cmd"),
            ):
                vib.verify_clean_shutdown(
                    {"zonda": root / "zonda.exe"},
                    [],
                    rt,
                    fake_proc,
                    {},
                    win_job=_FakeJob([]),
                )

    def test_windows_job_object_active_pids_fails_closed_on_unexpected_win32_error(self) -> None:
        import ctypes

        job = object.__new__(vib.WindowsJobObject)
        job._handle = 42

        class _FakeK32:
            def __init__(self, fill_pid: int | None = None) -> None:
                self._fill_pid = fill_pid
                self.QueryInformationJobObject = mock.MagicMock(side_effect=self._query)

            def _query(self, _h, _cls, buf_ptr, _sz, _ret):
                if self._fill_pid is not None:
                    buf = buf_ptr._obj
                    buf.NumberOfAssignedProcesses = 65
                    buf.NumberOfProcessIdsInList = 1
                    buf.ProcessIdList[0] = self._fill_pid
                return 0

        # Unexpected Win32 error (e.g. ERROR_ACCESS_DENIED=5) raises RuntimeError instead of returning [].
        job._k32 = _FakeK32()
        with mock.patch.object(ctypes, "get_last_error", return_value=5, create=True):
            with self.assertRaisesRegex(RuntimeError, "Win32 error 5"):
                job.active_pids()

        # ERROR_MORE_DATA (234) returns the populated PIDs rather than failing.
        job._k32 = _FakeK32(fill_pid=7777)
        with mock.patch.object(ctypes, "get_last_error", return_value=234, create=True):
            self.assertEqual(job.active_pids(), [7777])


if __name__ == "__main__":
    unittest.main()
