#!/usr/bin/env python3
"""Unit tests for tools/desk.d helpers: observe.ScreenRecorder, desk-beep-probe.c, desk-capture.c."""

from __future__ import annotations

import os
import pathlib
import shutil
import stat
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

sys.dont_write_bytecode = True
HERE = pathlib.Path(__file__).resolve().parent
if str(HERE) not in sys.path:
    sys.path.insert(0, str(HERE))

import observe  # noqa: E402


def _has_pkg_config(*pkgs: str) -> bool:
    if not shutil.which("pkg-config"):
        return False
    r = subprocess.run(["pkg-config", "--exists", *pkgs], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    return r.returncode == 0


def _pkg_flags(*pkgs: str) -> list[str]:
    r = subprocess.run(["pkg-config", "--cflags", "--libs", *pkgs], check=True, capture_output=True, text=True)
    return r.stdout.split()


def _supports_sanitizer(flag: str) -> bool:
    cc = os.environ.get("CC", "cc")
    r = subprocess.run(
        [cc, flag, "-x", "c", "-", "-o", "/dev/null"],
        input="int main(void) { return 0; }\n",
        text=True,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    return r.returncode == 0


class ScreenRecorderTests(unittest.TestCase):
    def _make_script(self, path: pathlib.Path, body: str) -> pathlib.Path:
        path.write_text(body, encoding="utf-8")
        path.chmod(path.stat().st_mode | stat.S_IXUSR)
        return path

    def _run_recorder_scenario(self, ffmpeg_body: str, *, with_audio: bool = False):
        with tempfile.TemporaryDirectory(prefix="zonda-test-rec-") as td:
            tmp = pathlib.Path(td)
            fake_bin = tmp / "bin"
            fake_bin.mkdir()

            # Fake desk-capture emits a few raw bytes and exits cleanly on SIGTERM.
            fake_cap = self._make_script(
                fake_bin / "fake-capture",
                "#!/bin/sh\n"
                "trap 'exit 0' TERM INT\n"
                "printf '0123456789abcdef'\n"
                "while :; do sleep 0.05; done\n",
            )
            self._make_script(fake_bin / "ffmpeg", ffmpeg_body)

            # Fake pw-record if audio recording is enabled (records that it stopped cleanly).
            audio_stopped = tmp / "audio_stopped"
            self._make_script(
                fake_bin / "pw-record",
                "#!/bin/sh\n"
                f"trap 'echo stopped > {str(audio_stopped)!r}; exit 0' INT TERM\n"
                "while :; do sleep 0.05; done\n",
            )

            env = os.environ.copy()
            env["PATH"] = f"{fake_bin}:{env.get('PATH', '')}"
            meta = {"size": "16x16", "scale": 1, "env": env}
            out_mp4 = tmp / "out.mp4"
            frames_jsonl = tmp / "frames.jsonl"
            out_wav = (tmp / "out.wav") if with_audio else None

            rec = observe.ScreenRecorder(
                meta,
                out_mp4,
                frames_jsonl,
                out_wav=out_wav,
                fps=10,
                target="screen",
            )
            with mock.patch.object(observe, "capture_bin", return_value=fake_cap):
                with mock.patch.dict(os.environ, {"PATH": env["PATH"]}):
                    rec.start()
                    try:
                        result = rec.stop()
                    except Exception as exc:
                        return None, exc, audio_stopped.is_file()
                    return result, None, audio_stopped.is_file()

    def test_stop_raises_on_ffmpeg_nonzero_exit(self) -> None:
        result, exc, _ = self._run_recorder_scenario(
            "#!/bin/sh\n"
            "cat >/dev/null\n"
            "echo 'encoder failed: invalid codec' >&2\n"
            "exit 1\n"
        )
        self.assertIsNone(result)
        self.assertIsInstance(exc, RuntimeError)
        self.assertIn("encoder failed: invalid codec", str(exc))

    def test_stop_drains_large_ffmpeg_stderr_without_deadlock_and_stops_audio(self) -> None:
        # Emit >128 KiB to stderr (exceeds Linux's 64 KiB pipe buffer) before failing.
        # Without draining stderr in stop(), ffmpeg blocks on write and wait() deadlocks.
        result, exc, audio_stopped = self._run_recorder_scenario(
            "#!/bin/sh\n"
            "python3 -c 'import sys; sys.stderr.write(\"E\" * 150000 + \"\\nFINAL_ERR\\n\"); sys.stderr.flush()'\n"
            "exit 2\n",
            with_audio=True,
        )
        self.assertIsNone(result)
        self.assertIsInstance(exc, RuntimeError)
        self.assertIn("FINAL_ERR", str(exc))
        self.assertTrue(audio_stopped, "AudioRecorder must be stopped even when ffmpeg fails")

    def test_stop_drains_large_ffmpeg_stderr_on_success(self) -> None:
        result, exc, _ = self._run_recorder_scenario(
            "#!/bin/sh\n"
            "python3 -c 'import sys; sys.stderr.write(\"W\" * 150000 + \"\\n\"); sys.stderr.flush()'\n"
            "exit 0\n"
        )
        self.assertIsNone(exc, f"unexpected error: {exc}")
        self.assertIsInstance(result, dict)


class DeskBeepProbeCTests(unittest.TestCase):
    def test_compiles_cleanly_and_exits_nonzero_without_pipewire(self) -> None:
        cc = shutil.which(os.environ.get("CC", "cc"))
        if not cc or not _has_pkg_config("libpipewire-0.3"):
            self.skipTest("cc or libpipewire-0.3 dev headers unavailable")

        with tempfile.TemporaryDirectory(prefix="zonda-test-beep-") as td:
            tmp = pathlib.Path(td)
            bin_path = tmp / "desk-beep-probe"
            flags = _pkg_flags("libpipewire-0.3")
            cmd = [cc, "-O2", "-Wall", "-Wextra", "-Werror", str(HERE / "desk-beep-probe.c"), *flags, "-lm", "-o", str(bin_path)]
            if _supports_sanitizer("-fsanitize=undefined"):
                cmd.insert(1, "-fsanitize=undefined")
            r = subprocess.run(cmd, capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, f"compile failed:\n{r.stderr}")

            # Run against an empty PIPEWIRE_RUNTIME_DIR (no server): must fail cleanly, never segfault or hang.
            empty_rt = tmp / "no-pw"
            empty_rt.mkdir()
            env = {
                "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
                "XDG_RUNTIME_DIR": str(empty_rt),
                "PIPEWIRE_RUNTIME_DIR": str(empty_rt),
                "PIPEWIRE_REMOTE": "nonexistent-pw-core",
            }
            run = subprocess.run([str(bin_path)], env=env, capture_output=True, text=True, timeout=5)
            self.assertGreater(run.returncode, 0, f"expected clean non-zero exit without PipeWire, got rc={run.returncode} stderr={run.stderr!r}")

    def test_delay_math_avoids_64bit_overflow_and_rejects_invalid_rate(self) -> None:
        cc = shutil.which(os.environ.get("CC", "cc"))
        if not cc or not _has_pkg_config("libpipewire-0.3"):
            self.skipTest("cc or libpipewire-0.3 dev headers unavailable")

        harness = r"""
#define DESK_BEEP_PROBE_NO_MAIN
#include "desk-beep-probe.c"
#include <assert.h>

int main(void) {
    struct pw_time t;
    memset(&t, 0, sizeof t);
    long long first = 0;

    // denom == 0 must be rejected without dividing by zero or reading garbage.
    t.rate.num = 1;
    t.rate.denom = 0;
    assert(desk_beep_compute_first_ns(&t, 256, &first) == 0);

    // Large delay that overflows signed 64-bit `t.delay * 1000000000LL` (~9.2e18):
    // 10_000_000_000 * 1_000_000_000 = 1e19 > INT64_MAX (9.22e18).
    t.now = 5000000000000LL;
    t.delay = 10000000000LL;
    t.rate.num = 1;
    t.rate.denom = 48000;
    assert(desk_beep_compute_first_ns(&t, 256, &first) == 1);
    long long expected_delay_ns = (long long)(((__int128)10000000000LL * 1000000000LL) / 48000);
    long long expected_buf_ns = (256LL * 1000000000LL) / 48000LL;
    assert(first == t.now - expected_buf_ns - expected_delay_ns);
    return 0;
}
"""
        with tempfile.TemporaryDirectory(prefix="zonda-test-beep-math-") as td:
            tmp = pathlib.Path(td)
            src = tmp / "test_math.c"
            bin_path = tmp / "test_math"
            src.write_text(harness, encoding="utf-8")
            flags = _pkg_flags("libpipewire-0.3")
            cmd = [
                cc, "-O1", "-Wall", "-Wextra", "-Werror",
                f"-I{HERE}", str(src), *flags, "-lm", "-o", str(bin_path),
            ]
            if _supports_sanitizer("-fsanitize=undefined"):
                cmd.insert(1, "-fsanitize=undefined")
            r = subprocess.run(cmd, capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, f"compile failed:\n{r.stderr}")
            run = subprocess.run([str(bin_path)], capture_output=True, text=True, timeout=5)
            self.assertEqual(run.returncode, 0, f"test_math failed (rc={run.returncode}):\n{run.stderr}")


class DeskCaptureCTests(unittest.TestCase):
    def test_watch_resize_resets_prev_and_avoids_uninitialized_read(self) -> None:
        cc = shutil.which(os.environ.get("CC", "cc"))
        scanner = shutil.which("wayland-scanner")
        if not cc or not scanner or not _has_pkg_config("wayland-client", "libpng"):
            self.skipTest("cc, wayland-scanner, or wayland-client/libpng dev headers unavailable")

        harness = r"""
#define DESK_CAPTURE_NO_MAIN
#include "desk-capture.c"
#include <assert.h>

static void fill_xrgb(uint8_t *buf, uint32_t w, uint32_t h, uint8_t r, uint8_t g, uint8_t b) {
    for (uint32_t i = 0; i < w * h; i++) {
        buf[4 * i + 0] = b;
        buf[4 * i + 1] = g;
        buf[4 * i + 2] = r;
        buf[4 * i + 3] = 255;
    }
}

int main(void) {
    struct WatchRawState st;
    memset(&st, 0, sizeof st);
    uint64_t prev_ns = 0;
    double luma = 0.0, changed = 0.0;

    // Frame 1: 4x4 white -> no previous frame, changed must be 0.0
    uint8_t data1[4 * 4 * 4];
    fill_xrgb(data1, 4, 4, 255, 255, 255);
    struct ShmBuf shm1 = { .data = data1, .size = sizeof data1, .fmt = WL_SHM_FORMAT_XRGB8888, .w = 4, .h = 4, .stride = 16 };
    struct FrameState fs1 = { .fmt = WL_SHM_FORMAT_XRGB8888, .w = 4, .h = 4, .stride = 16, .ready_ns = 1000, .buf = &shm1 };
    assert(watch_raw_frame_step(&st, &fs1, &prev_ns, &luma, &changed) == 0);
    assert(changed == 0.0);
    assert(luma > 250.0);
    prev_ns = fs1.ready_ns;

    // Frame 2: 4x4 black (same size) -> changed must be 1.0
    uint8_t data2[4 * 4 * 4];
    fill_xrgb(data2, 4, 4, 0, 0, 0);
    struct ShmBuf shm2 = { .data = data2, .size = sizeof data2, .fmt = WL_SHM_FORMAT_XRGB8888, .w = 4, .h = 4, .stride = 16 };
    struct FrameState fs2 = { .fmt = WL_SHM_FORMAT_XRGB8888, .w = 4, .h = 4, .stride = 16, .ready_ns = 2000, .buf = &shm2 };
    assert(watch_raw_frame_step(&st, &fs2, &prev_ns, &luma, &changed) == 0);
    assert(changed == 1.0);
    assert(luma < 1.0);
    prev_ns = fs2.ready_ns;

    // Frame 3: resized to 8x4 (need != rgb_cap while idx > 0).
    // Must NOT compare against freshly allocated uninitialized prev buffer!
    uint8_t data3[8 * 4 * 4];
    fill_xrgb(data3, 8, 4, 0, 0, 0);
    struct ShmBuf shm3 = { .data = data3, .size = sizeof data3, .fmt = WL_SHM_FORMAT_XRGB8888, .w = 8, .h = 4, .stride = 32 };
    struct FrameState fs3 = { .fmt = WL_SHM_FORMAT_XRGB8888, .w = 8, .h = 4, .stride = 32, .ready_ns = 3000, .buf = &shm3 };
    assert(watch_raw_frame_step(&st, &fs3, &prev_ns, &luma, &changed) == 0);
    assert(changed == 0.0);
    assert(prev_ns == 0);
    prev_ns = fs3.ready_ns;

    // Frame 4: transposed 4x8 (same byte count as 8x4, different geometry) -> changed must be 0.0, prev_ns reset.
    uint8_t data4[4 * 8 * 4];
    fill_xrgb(data4, 4, 8, 200, 200, 200);
    struct ShmBuf shm4 = { .data = data4, .size = sizeof data4, .fmt = WL_SHM_FORMAT_XRGB8888, .w = 4, .h = 8, .stride = 16 };
    struct FrameState fs4 = { .fmt = WL_SHM_FORMAT_XRGB8888, .w = 4, .h = 8, .stride = 16, .ready_ns = 4000, .buf = &shm4 };
    assert(watch_raw_frame_step(&st, &fs4, &prev_ns, &luma, &changed) == 0);
    assert(changed == 0.0);
    assert(prev_ns == 0);
    prev_ns = fs4.ready_ns;

    // Frame 5: same 4x8 with different color -> changed must be 1.0.
    fill_xrgb(data4, 4, 8, 10, 10, 10);
    fs4.ready_ns = 5000;
    assert(watch_raw_frame_step(&st, &fs4, &prev_ns, &luma, &changed) == 0);
    assert(changed == 1.0);

    // Frame 6: invalid/overflowing dimensions must fail cleanly.
    struct FrameState fs_bad = { .fmt = WL_SHM_FORMAT_XRGB8888, .w = 0, .h = 8, .stride = 0, .buf = &shm4 };
    assert(watch_raw_frame_step(&st, &fs_bad, &prev_ns, &luma, &changed) != 0);

    watch_raw_state_free(&st);
    return 0;
}
"""
        with tempfile.TemporaryDirectory(prefix="zonda-test-cap-") as td:
            tmp = pathlib.Path(td)
            xml = HERE / "protocols" / "wlr-screencopy-unstable-v1.xml"
            hdr = tmp / "wlr-screencopy-unstable-v1-client-protocol.h"
            code = tmp / "wlr-screencopy-unstable-v1-protocol.c"
            subprocess.run([scanner, "client-header", str(xml), str(hdr)], check=True)
            subprocess.run([scanner, "private-code", str(xml), str(code)], check=True)

            src = tmp / "test_cap.c"
            bin_path = tmp / "test_cap"
            src.write_text(harness, encoding="utf-8")
            flags = _pkg_flags("wayland-client", "libpng")
            cmd = [
                cc, "-O1", "-Wall", "-Wextra", "-Werror",
                f"-I{tmp}", f"-I{HERE}",
                str(src), str(code), *flags, "-lm", "-o", str(bin_path),
            ]
            if _supports_sanitizer("-fsanitize=address,undefined"):
                cmd.insert(1, "-fsanitize=address,undefined")
            r = subprocess.run(cmd, capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, f"compile failed:\n{r.stderr}")

            # Poison freshly allocated heap memory with 0xAA via glibc MALLOC_PERTURB_
            # so any uninitialized read of `prev` against black (0x00) frame immediately shows changed=1.0!
            env = os.environ.copy()
            env["MALLOC_PERTURB_"] = "170"
            run = subprocess.run([str(bin_path)], env=env, capture_output=True, text=True, timeout=5)
            self.assertEqual(run.returncode, 0, f"test_cap failed (rc={run.returncode}):\n{run.stderr}")


if __name__ == "__main__":
    unittest.main()
