#!/usr/bin/env python3
"""Unit tests for tools/desk.d helpers: observe.ScreenRecorder, measure/beep-probe.c, desk-capture.c."""

from __future__ import annotations

import os
import pathlib
import shlex
import shutil
import stat
import subprocess
import sys
import tempfile
import time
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

    def _run_recorder_scenario(
        self,
        ffmpeg_body: str,
        *,
        cap_body: str | None = None,
        with_audio: bool = False,
        ff_stop_timeout: float = 10.0,
        record_wait_s: float = 0.0,
    ):
        with tempfile.TemporaryDirectory(prefix="zonda-test-rec ") as td:
            tmp = pathlib.Path(td)
            fake_bin = tmp / "bin"
            fake_bin.mkdir()

            # Fake desk-capture emits a few raw bytes and exits cleanly on SIGTERM.
            fake_cap = self._make_script(
                fake_bin / "fake-capture",
                cap_body
                if cap_body is not None
                else (
                    "#!/bin/sh\n"
                    "trap 'exit 0' TERM INT\n"
                    "printf '0123456789abcdef'\n"
                    "while :; do sleep 0.05; done\n"
                ),
            )
            self._make_script(fake_bin / "ffmpeg", ffmpeg_body)

            # Fake pw-record if audio recording is enabled (safe even with spaces in TMPDIR).
            audio_stopped = tmp / "audio_stopped"
            self._make_script(
                fake_bin / "pw-record",
                "#!/bin/sh\n"
                f"OUT={shlex.quote(str(audio_stopped))}\n"
                "trap 'echo stopped > \"$OUT\"; exit 0' INT TERM\n"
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
            rec._ff_stop_timeout = ff_stop_timeout
            with mock.patch.object(observe, "capture_bin", return_value=fake_cap):
                with mock.patch.dict(os.environ, {"PATH": env["PATH"]}):
                    rec.start()
                    if record_wait_s > 0:
                        time.sleep(record_wait_s)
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

    def test_stop_raises_on_capture_nonzero_exit(self) -> None:
        result, exc, audio_stopped = self._run_recorder_scenario(
            "#!/bin/sh\ncat >/dev/null\nexit 0\n",
            cap_body="#!/bin/sh\necho 'capture fatal: missing output' >&2\nexit 1\n",
            with_audio=True,
            record_wait_s=0.1,
        )
        self.assertIsNone(result)
        self.assertIsInstance(exc, RuntimeError)
        self.assertIn("capture fatal: missing output", str(exc))
        self.assertTrue(audio_stopped, "AudioRecorder must be stopped when desk-capture fails")

    def test_stop_no_deadlock_when_capture_streams_while_ffmpeg_floods_stderr(self) -> None:
        # Capture continuously writes >128 KiB to stdout while ffmpeg floods >150 KiB to stderr
        # and reads stdin; must stop cleanly without hitting the 3s SIGKILL fallback.
        t0 = time.monotonic()
        result, exc, _ = self._run_recorder_scenario(
            "#!/bin/sh\n"
            "python3 -c 'import sys; sys.stderr.write(\"F\" * 160000 + \"\\n\"); sys.stderr.flush(); sys.stdin.buffer.read()'\n"
            "exit 0\n",
            cap_body=(
                "#!/bin/sh\n"
                "exec python3 -c '"
                "import signal, sys, time; "
                "run = [True]; "
                "signal.signal(signal.SIGTERM, lambda *_: run.__setitem__(0, False)); "
                "chunk = b\"A\" * 16384\n"
                "while run[0]:\n"
                "  try:\n"
                "    sys.stdout.buffer.write(chunk); sys.stdout.buffer.flush(); time.sleep(0.01)\n"
                "  except BrokenPipeError:\n"
                "    break\n"
                "'\n"
            ),
            record_wait_s=0.15,
        )
        elapsed = time.monotonic() - t0
        self.assertIsNone(exc, f"unexpected error: {exc}")
        self.assertIsInstance(result, dict)
        self.assertLess(elapsed, 2.5, f"expected clean fast stop without 3s SIGKILL stall, took {elapsed:.2f}s")

    def test_stop_kills_ffmpeg_on_timeout_and_stops_audio(self) -> None:
        result, exc, audio_stopped = self._run_recorder_scenario(
            "#!/bin/sh\n"
            "echo 'ffmpeg hung here' >&2\n"
            "exec sleep 30\n",
            with_audio=True,
            ff_stop_timeout=0.25,
        )
        self.assertIsNone(result)
        self.assertIsInstance(exc, RuntimeError)
        self.assertIn("timed out", str(exc))
        self.assertIn("ffmpeg hung here", str(exc))
        self.assertTrue(audio_stopped, "AudioRecorder must be stopped when ffmpeg times out")


class DeskBeepProbeCTests(unittest.TestCase):
    def test_compiles_cleanly_and_exits_nonzero_without_pipewire(self) -> None:
        cc = shutil.which(os.environ.get("CC", "cc"))
        if not cc or not _has_pkg_config("libpipewire-0.3"):
            self.skipTest("cc or libpipewire-0.3 dev headers unavailable")

        measure_dir = HERE.parent / "measure"
        with tempfile.TemporaryDirectory(prefix="zonda-test-beep-") as td:
            tmp = pathlib.Path(td)
            bin_path = tmp / "beep-probe"
            flags = _pkg_flags("libpipewire-0.3")
            cmd = [cc, "-O2", "-Wall", "-Wextra", "-Werror", str(measure_dir / "beep-probe.c"), *flags, "-lm", "-o", str(bin_path)]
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
            run = subprocess.run([str(bin_path), "--target", "desk-speaker", "--beeps-only"], env=env, capture_output=True, text=True, timeout=5)
            self.assertGreater(run.returncode, 0, f"expected clean non-zero exit without PipeWire, got rc={run.returncode} stderr={run.stderr!r}")

            # CLI validation: reject unknown flags, missing flag values, invalid --thresh, and bad positional args with rc=2.
            bad_invocations = [
                ["--beeps_only"],
                ["--thresh=0.05"],
                ["--target"],
                ["--latency"],
                ["--name"],
                ["--quiet-samples"],
                ["--thresh"],
                ["--thresh", "-1"],
                ["--thresh", "0"],
                ["--thresh", "1.5"],
                ["--thresh", "nan"],
                ["--thresh", "inf"],
                ["--thresh", "bogus"],
                ["--thresh", ""],
                ["--thresh", "0.5abc"],
                ["--quiet-samples", "10"],
                ["--quiet-samples", "bogus"],
                ["bogus"],
                ["960", "960"],
            ]
            for bad_args in bad_invocations:
                bad_run = subprocess.run([str(bin_path), *bad_args], env=env, capture_output=True, text=True, timeout=5)
                self.assertEqual(
                    bad_run.returncode,
                    2,
                    f"expected exit code 2 for args={bad_args!r}, got rc={bad_run.returncode} stderr={bad_run.stderr!r}",
                )
                self.assertTrue(bad_run.stderr.strip(), f"expected stderr diagnostic for args={bad_args!r}")

    def test_delay_math_avoids_64bit_overflow_and_rejects_invalid_rate(self) -> None:
        cc = shutil.which(os.environ.get("CC", "cc"))
        if not cc or not _has_pkg_config("libpipewire-0.3"):
            self.skipTest("cc or libpipewire-0.3 dev headers unavailable")

        measure_dir = HERE.parent / "measure"
        harness = r"""
#define BEEP_PROBE_NO_MAIN
#include "beep-probe.c"
#include <assert.h>

int main(void) {
    struct pw_time t;
    memset(&t, 0, sizeof t);
    long long first = 0;

    // denom == 0 must be rejected without dividing by zero or reading garbage.
    t.rate.num = 1;
    t.rate.denom = 0;
    assert(beep_probe_compute_first_ns(&t, 256, &first) == 0);

    // Large delay that overflows signed 64-bit `t.delay * 1000000000LL` (~9.2e18):
    // 10_000_000_000 * 1_000_000_000 = 1e19 > INT64_MAX (9.22e18).
    t.now = 5000000000000LL;
    t.delay = 10000000000LL;
    t.rate.num = 1;
    t.rate.denom = 48000;
    assert(beep_probe_compute_first_ns(&t, 256, &first) == 1);
    long long expected_delay_ns = (long long)(((__int128)10000000000LL * 1000000000LL) / 48000);
    long long expected_buf_ns = (256LL * 1000000000LL) / 48000LL;
    assert(first == t.now - expected_buf_ns - expected_delay_ns);

    // Out-of-range result that overflows signed 64-bit `long long` must return 0 (no silent wrap).
    t.now = LLONG_MAX;
    t.delay = -1000000000000LL;
    t.rate.num = 1;
    t.rate.denom = 1;
    assert(beep_probe_compute_first_ns(&t, 0, &first) == 0);

    // Direct test of buffer processing guard: time_rc != 0 with garbage pw_time must emit nothing.
    struct pw_time garbage_t;
    memset(&garbage_t, 0xA5, sizeof garbage_t);
    float samples[4] = { 0.5f, 0.5f, 0.5f, 0.5f };
    struct BeepProbeState st = { .quiet_thresh = 4800, .quiet = 1 << 20, .thresh = 0.02f, .ended = 0, .expect = 0, .emit_quiet = 0, .emit_lost = 0 };
    FILE *memf = tmpfile();
    assert(memf != NULL);
    assert(beep_probe_process_buffer(&garbage_t, -1, (const uint8_t *)samples, sizeof samples, 0, sizeof samples, &st, memf) == 0);
    assert(ftell(memf) == 0);

    // Out-of-bounds chunk->offset > maxsize must return 0 without reading past buffer.
    t.now = 1000000000LL;
    t.delay = 0;
    t.rate.num = 1;
    t.rate.denom = 48000;
    assert(beep_probe_process_buffer(&t, 0, (const uint8_t *)samples, sizeof samples, 64, sizeof samples, &st, memf) == 0);
    assert(ftell(memf) == 0);

    // Valid time_rc == 0 with chunk->size > maxsize clamps safely and emits one beep line.
    assert(beep_probe_process_buffer(&t, 0, (const uint8_t *)samples, sizeof samples, 0, 99999, &st, memf) == 1);
    assert(ftell(memf) > 0);
    fclose(memf);

    // Measure mode (emit_quiet=1, emit_lost=1) emits beep, quiet after quiet_thresh silence, and lost on gap.
    FILE *mf = tmpfile();
    assert(mf != NULL);
    struct BeepProbeState mst = { .quiet_thresh = 2, .quiet = 10, .thresh = 0.02f, .ended = 0, .expect = 0, .emit_quiet = 1, .emit_lost = 1 };
    float mix[4] = { 0.5f, 0.0f, 0.0f, 0.0f };
    t.now = 1000000000LL;
    t.delay = 0;
    t.rate.num = 1;
    t.rate.denom = 48000;
    assert(beep_probe_process_buffer(&t, 0, (const uint8_t *)mix, sizeof mix, 0, sizeof mix, &mst, mf) == 1);
    // Jump ahead by 5 ms (> 1 ms threshold) to trigger "lost".
    t.now = 1005000000LL;
    assert(beep_probe_process_buffer(&t, 0, (const uint8_t *)mix, sizeof mix, 0, sizeof mix, &mst, mf) == 1);
    rewind(mf);
    char outbuf[512];
    size_t nread = fread(outbuf, 1, sizeof(outbuf) - 1, mf);
    outbuf[nread] = '\0';
    assert(strstr(outbuf, "beep ") != NULL);
    assert(strstr(outbuf, "quiet ") != NULL);
    assert(strstr(outbuf, "lost ") != NULL);
    fclose(mf);

    // Regression: backward jump to LLONG_MIN with positive expect must NOT overflow or emit a bogus "lost" event.
    FILE *bf = tmpfile();
    assert(bf != NULL);
    struct BeepProbeState bst = { .quiet_thresh = 4800, .quiet = LONG_MAX, .thresh = 0.02f, .ended = 0, .expect = 5000000000LL, .emit_quiet = 1, .emit_lost = 1 };
    float silence[4] = { 0.0f, 0.0f, 0.0f, 0.0f };
    // first = t.now - 0 - 0 = LLONG_MIN when size == 0, or near LLONG_MIN with 4 samples (83333 ns).
    t.now = LLONG_MIN + 1000000LL;
    t.delay = 0;
    t.rate.num = 1;
    t.rate.denom = 48000;
    assert(beep_probe_process_buffer(&t, 0, (const uint8_t *)silence, sizeof silence, 0, sizeof silence, &bst, bf) == 1);
    assert(bst.quiet == LONG_MAX); // saturated without signed-integer-overflow UB
    assert(ftell(bf) == 0); // no bogus "lost" or "quiet"

    // Exact LLONG_MIN backward jump (0 samples) with positive expect must also emit nothing.
    bst.expect = 1000000000LL;
    t.now = LLONG_MIN;
    assert(beep_probe_process_buffer(&t, 0, (const uint8_t *)silence, sizeof silence, 0, 0, &bst, bf) == 1);
    assert(ftell(bf) == 0);

    // Large positive gap spanning negative expect to LLONG_MAX must NOT overflow in __int128 and must emit "lost".
    bst.expect = LLONG_MIN;
    t.now = LLONG_MAX;
    assert(beep_probe_process_buffer(&t, 0, (const uint8_t *)silence, sizeof silence, 0, 0, &bst, bf) == 1);
    assert(ftell(bf) > 0);
    fclose(bf);

    // Direct CLI parser check: valid desk flags populate BeepProbeConfig accurately.
    struct BeepProbeConfig cfg;
    char *good_argv[] = { "beep-probe", "--target", "desk-speaker", "--latency", "256/48000", "--thresh", "0.05", "--beeps-only" };
    assert(beep_probe_parse_args(8, good_argv, &cfg, NULL) == 0);
    assert(strcmp(cfg.target, "desk-speaker") == 0);
    assert(strcmp(cfg.latency, "256/48000") == 0);
    assert(cfg.thresh > 0.049f && cfg.thresh < 0.051f);
    assert(cfg.emit_quiet == 0 && cfg.emit_lost == 0);
    char *bad_argv[] = { "beep-probe", "--thresh", "nan" };
    assert(beep_probe_parse_args(3, bad_argv, &cfg, NULL) == 2);
    return 0;
}
"""
        with tempfile.TemporaryDirectory(prefix="zonda-test-beep-math-") as td:
            tmp = pathlib.Path(td)
            src = tmp / "test_math.c"
            bin_path = tmp / "test_math"
            src.write_text(harness, encoding="utf-8")
            # Strip -fno-strict-overflow from PipeWire pkg-config flags and place UBSan + -fstrict-overflow AFTER
            # pkg-config flags so signed-integer-overflow checks are never silently masked.
            flags = [f for f in _pkg_flags("libpipewire-0.3") if f != "-fno-strict-overflow"]
            san_flags: list[str] = []
            if _supports_sanitizer("-fsanitize=address,undefined"):
                san_flags = ["-fsanitize=address,undefined", "-fno-sanitize-recover=undefined", "-fstrict-overflow"]
            elif _supports_sanitizer("-fsanitize=undefined"):
                san_flags = ["-fsanitize=undefined", "-fno-sanitize-recover=undefined", "-fstrict-overflow"]
            cmd = [
                cc, "-O1", "-Wall", "-Wextra", "-Werror",
                f"-I{measure_dir}", str(src), *flags, *san_flags, "-lm", "-o", str(bin_path),
            ]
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
#include <sys/wait.h>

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

    // Frame 6: invalid/overflowing dimensions and out-of-bounds shm buffer/stride must fail cleanly (no ASan over-read).
    struct FrameState fs_zero = { .fmt = WL_SHM_FORMAT_XRGB8888, .w = 0, .h = 8, .stride = 0, .buf = &shm4 };
    assert(watch_raw_frame_step(&st, &fs_zero, &prev_ns, &luma, &changed) != 0);

    struct FrameState fs_null_buf = { .fmt = WL_SHM_FORMAT_XRGB8888, .w = 4, .h = 4, .stride = 16, .buf = NULL };
    assert(watch_raw_frame_step(&st, &fs_null_buf, &prev_ns, &luma, &changed) != 0);

    struct ShmBuf shm_null_data = { .data = NULL, .size = 64, .fmt = WL_SHM_FORMAT_XRGB8888, .w = 4, .h = 4, .stride = 16 };
    struct FrameState fs_null_data = { .fmt = WL_SHM_FORMAT_XRGB8888, .w = 4, .h = 4, .stride = 16, .buf = &shm_null_data };
    assert(watch_raw_frame_step(&st, &fs_null_data, &prev_ns, &luma, &changed) != 0);

    // Undersized stride (< w * 4) must be rejected before convert_to_rgb24 reads row[4*x+2].
    struct FrameState fs_short_stride = { .fmt = WL_SHM_FORMAT_XRGB8888, .w = 4, .h = 4, .stride = 8, .buf = &shm4 };
    assert(watch_raw_frame_step(&st, &fs_short_stride, &prev_ns, &luma, &changed) != 0);

    // Undersized buffer (h * stride > buf->size) must be rejected before reading past heap buffer.
    uint8_t *small_heap = malloc(16);
    assert(small_heap != NULL);
    memset(small_heap, 0, 16);
    struct ShmBuf shm_small = { .data = small_heap, .size = 16, .fmt = WL_SHM_FORMAT_XRGB8888, .w = 4, .h = 4, .stride = 16 };
    struct FrameState fs_small_buf = { .fmt = WL_SHM_FORMAT_XRGB8888, .w = 4, .h = 4, .stride = 16, .buf = &shm_small };
    assert(watch_raw_frame_step(&st, &fs_small_buf, &prev_ns, &luma, &changed) != 0);
    free(small_heap);

    watch_raw_state_free(&st);

    // Regression test for >64 KiB short write + SIGTERM:
    // A single 256 KiB write() to a full pipe returns a positive short write (e.g. 65536)
    // when SIGTERM interrupts it with sa_flags=0; write_all_running must stop immediately
    // instead of re-entering blocking write().
    int pfd[2];
    assert(pipe(pfd) == 0);
    running = 1;
    install_signal_handlers();
    pid_t child = fork();
    assert(child >= 0);
    if (child == 0) {
        close(pfd[0]);
        size_t big_sz = 256 * 1024;
        uint8_t *big = calloc(1, big_sz);
        assert(big != NULL);
        write_all_running(pfd[1], big, big_sz);
        free(big);
        close(pfd[1]);
        _exit(running == 0 ? 0 : 2);
    }
    close(pfd[1]);
    usleep(50000); // let child fill the 64 KiB pipe buffer and block in the 256 KiB write()
    assert(kill(child, SIGTERM) == 0);
    int status = 0;
    pid_t waited = waitpid(child, &status, 0);
    close(pfd[0]);
    assert(waited == child);
    assert(WIFEXITED(status) && WEXITSTATUS(status) == 0);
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


class DeskCleanedModulesTests(unittest.TestCase):
    def test_runtime_clean_env_omits_rust_vars_and_wait_dbus_owner_polls(self) -> None:
        import runtime  # noqa: E402

        with tempfile.TemporaryDirectory(prefix="zonda-test-rt-") as td:
            tmp = pathlib.Path(td)
            with mock.patch.dict(os.environ, {"CARGO_HOME": "/fake/cargo", "RUSTUP_HOME": "/fake/rustup", "CC": "clang"}):
                env = runtime._clean_env(tmp / "rt", tmp / "work")
            self.assertNotIn("CARGO_HOME", env)
            self.assertNotIn("RUSTUP_HOME", env)
            self.assertEqual(env.get("CC"), "clang")

            calls: list[list[str]] = []

            def fake_run(cmd, **_kw):
                calls.append(list(cmd))
                out = "   boolean true\n" if len(calls) >= 2 else "   boolean false\n"
                return subprocess.CompletedProcess(cmd, 0, stdout=out, stderr="")

            with mock.patch.object(runtime.subprocess, "run", side_effect=fake_run):
                self.assertTrue(runtime._wait_dbus_owner("org.freedesktop.portal.Desktop", env, timeout=1.0))
            self.assertEqual(len(calls), 2)
            self.assertIn("string:org.freedesktop.portal.Desktop", calls[0])

    def test_runner_and_desk_cli_surface(self) -> None:
        import input as desk_input  # noqa: E402
        import runner  # noqa: E402

        self.assertFalse(hasattr(desk_input.InputClient, "move_rel"))
        self.assertFalse(hasattr(runner, "_image_is_uniform_black"))

        with tempfile.TemporaryDirectory(prefix="zonda-test-script-") as td:
            script = pathlib.Path(td) / "sample.desk"
            script.write_text("timeout 2s\nstart /bin/true\nwait exit 0\nexpect exit code=0\n", encoding="utf-8")
            steps = runner.parse_script(script, {})
            self.assertEqual([s.verb for s in steps], ["timeout", "start", "wait", "expect"])

        desk_cli = HERE.parent / "desk"
        r_help = subprocess.run([sys.executable, str(desk_cli), "dialog", "--help"], capture_output=True, text=True, timeout=5)
        self.assertEqual(r_help.returncode, 0, r_help.stderr)
        self.assertIn("{choose,cancel}", r_help.stdout)

    def test_runner_wait_exit_and_expect_exit_share_exit_validation(self) -> None:
        import input as desk_input  # noqa: E402
        import runner  # noqa: E402
        import runtime  # noqa: E402

        class _FakeProc:
            def __init__(self, rc: int) -> None:
                self.pid = 999999
                self.returncode: int | None = None
                self._rc = rc
                self._polls = 0

            def poll(self) -> int | None:
                self._polls += 1
                if self._polls >= 2:
                    self.returncode = self._rc
                return self.returncode

            def wait(self, timeout: float | None = None) -> int:
                self.returncode = self._rc
                return self._rc

            def terminate(self) -> None:
                self.returncode = self._rc

            def kill(self) -> None:
                self.returncode = self._rc

        def run_with_proc(script_text: str, rc: int) -> dict:
            with tempfile.TemporaryDirectory(prefix="zonda-test-exit-") as td:
                tmp = pathlib.Path(td)
                script = tmp / "case.desk"
                script.write_text(script_text, encoding="utf-8")
                out_dir = tmp / "out"
                fake_meta = {"id": "fake-desk", "rt": str(tmp), "env": {}}
                with (
                    mock.patch.object(runtime, "start_desk", return_value=fake_meta),
                    mock.patch.object(runtime, "stop_desk"),
                    mock.patch.object(runtime, "guard_bin", return_value=pathlib.Path("/bin/true")),
                    mock.patch.object(desk_input, "InputClient", return_value=mock.MagicMock()),
                    mock.patch.object(observe, "screenshot", side_effect=RuntimeError("no compositor")),
                    mock.patch.object(runner.subprocess, "Popen", side_effect=lambda *_a, **_kw: _FakeProc(rc)),
                    mock.patch.object(runner.os, "killpg", side_effect=ProcessLookupError),
                ):
                    return runner.run_script(script, out_dir=out_dir)

        # Both wait exit and expect exit succeed when the app exits with the expected code.
        ok = run_with_proc("start /bin/true\nwait exit 0\nexpect exit code=0\n", rc=0)
        self.assertEqual(ok["status"], "passed")

        # Wrong exit code fails clearly in both wait exit and expect exit.
        bad_expect = run_with_proc("start /bin/false\nexpect exit code=0 timeout=200ms\n", rc=7)
        self.assertEqual(bad_expect["status"], "failed")
        self.assertIn("app exited with code 7, expected 0", bad_expect["reason"])

        bad_wait = run_with_proc("start /bin/false\nwait exit 0 timeout=200ms\n", rc=5)
        self.assertEqual(bad_wait["status"], "failed")
        self.assertIn("app exited with code 5, expected 0", bad_wait["reason"])

        # Calling wait exit or expect exit before start fails with the verb-specific message.
        no_app_wait = run_with_proc("wait exit 0\n", rc=0)
        self.assertEqual(no_app_wait["status"], "failed")
        self.assertIn("wait exit called with no running app", no_app_wait["reason"])

        no_app_expect = run_with_proc("expect exit 0\n", rc=0)
        self.assertEqual(no_app_expect["status"], "failed")
        self.assertIn("expect exit called with no running app", no_app_expect["reason"])

    def test_desk_input_and_desk_diff_compile_cleanly(self) -> None:
        cc = shutil.which(os.environ.get("CC", "cc"))
        if not cc:
            self.skipTest("cc unavailable")

        with tempfile.TemporaryDirectory(prefix="zonda-test-c-compile-") as td:
            tmp = pathlib.Path(td)
            if _has_pkg_config("libpng"):
                diff_bin = tmp / "desk-diff"
                r_diff = subprocess.run(
                    [cc, "-O1", "-Wall", "-Wextra", "-Werror", str(HERE / "desk-diff.c"), *_pkg_flags("libpng"), "-o", str(diff_bin)],
                    capture_output=True,
                    text=True,
                )
                self.assertEqual(r_diff.returncode, 0, f"desk-diff.c compile failed:\n{r_diff.stderr}")

            scanner = shutil.which("wayland-scanner")
            if scanner and _has_pkg_config("wayland-client", "xkbcommon"):
                proto_codes: list[str] = []
                for xml_name in ("virtual-keyboard-unstable-v1.xml", "wlr-virtual-pointer-unstable-v1.xml"):
                    xml = HERE / "protocols" / xml_name
                    stem = xml.stem
                    hdr = tmp / f"{stem}-client-protocol.h"
                    code = tmp / f"{stem}-protocol.c"
                    subprocess.run([scanner, "client-header", str(xml), str(hdr)], check=True)
                    subprocess.run([scanner, "private-code", str(xml), str(code)], check=True)
                    proto_codes.append(str(code))
                inp_bin = tmp / "desk-input"
                r_inp = subprocess.run(
                    [
                        cc, "-O1", "-Wall", "-Wextra", "-Werror",
                        f"-I{tmp}", str(HERE / "desk-input.c"), *proto_codes,
                        *_pkg_flags("wayland-client", "xkbcommon"), "-o", str(inp_bin),
                    ],
                    capture_output=True,
                    text=True,
                )
                self.assertEqual(r_inp.returncode, 0, f"desk-input.c compile failed:\n{r_inp.stderr}")


if __name__ == "__main__":
    unittest.main()
