// Comprehensive C proof harness for blood/vendor/blood/pkg/ui/linux/dialog_linux.c.
// Runs ONLY against a private hermetic dbus-daemon + fake_portal.py (DBUS_SESSION_BUS_ADDRESS
// must be set by the test runner; never touches the user's live desktop session).
//
// Modes:
//   dialog_test <tmp_dir>                    full suite with headless ui.Window (real frames)
//   dialog_test <tmp_dir> --expect-stubs     verify every case fails when linked against stubs
//   dialog_test <tmp_dir> --no-portal        verify missing portal returns NO_PORTAL cleanly
//   dialog_test <tmp_dir> --leak-check       run all D-Bus/portal cases without Vulkan/Mesa for strict LSan
#define _POSIX_C_SOURCE 200809L
#include "ui_linux.h"
#include <errno.h>
#include <fcntl.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <systemd/sd-bus.h>
#include <time.h>
#include <unistd.h>

#define CTRL_BUS   "org.zonda.FakePortalControl"
#define CTRL_PATH  "/org/zonda/FakePortalControl"
#define CTRL_IFACE "org.zonda.FakePortalControl"

static int g_failures = 0;
static int g_passed = 0;
static const char *g_tmp_dir = NULL;
static bool g_no_gpu = false;

#define EXPECT(cond) do { \
    if (!(cond)) { \
        fprintf(stderr, "    FAIL line %d: %s\n", __LINE__, #cond); \
        return false; \
    } \
} while (0)

#define HARNESS_MUST(cond) do { \
    if (!(cond)) { \
        fprintf(stderr, "HARNESS ERROR line %d: %s\n", __LINE__, #cond); \
        exit(3); \
    } \
} while (0)

static void sleep_ms(int ms) {
    struct timespec ts = { .tv_sec = ms / 1000, .tv_nsec = (long)(ms % 1000) * 1000000L };
    nanosleep(&ts, NULL);
}

static void ctrl_set_scenario(const char *json) {
    sd_bus *bus = NULL;
    HARNESS_MUST(sd_bus_open_user(&bus) >= 0);
    sd_bus_error err = SD_BUS_ERROR_NULL;
    sd_bus_message *reply = NULL;
    int r = sd_bus_call_method(bus, CTRL_BUS, CTRL_PATH, CTRL_IFACE, "SetScenario", &err, &reply, "s", json);
    sd_bus_error_free(&err);
    sd_bus_message_unref(reply);
    sd_bus_flush_close_unref(bus);
    HARNESS_MUST(r >= 0);
}

static void ctrl_reset(void) {
    sd_bus *bus = NULL;
    HARNESS_MUST(sd_bus_open_user(&bus) >= 0);
    sd_bus_error err = SD_BUS_ERROR_NULL;
    sd_bus_message *reply = NULL;
    int r = sd_bus_call_method(bus, CTRL_BUS, CTRL_PATH, CTRL_IFACE, "Reset", &err, &reply, "");
    sd_bus_error_free(&err);
    sd_bus_message_unref(reply);
    sd_bus_flush_close_unref(bus);
    HARNESS_MUST(r >= 0);
}

static int ctrl_trigger_delayed(void) {
    sd_bus *bus = NULL;
    HARNESS_MUST(sd_bus_open_user(&bus) >= 0);
    sd_bus_error err = SD_BUS_ERROR_NULL;
    sd_bus_message *reply = NULL;
    int count = -1;
    int r = sd_bus_call_method(bus, CTRL_BUS, CTRL_PATH, CTRL_IFACE, "TriggerDelayed", &err, &reply, "");
    if (r >= 0) {
        int32_t v = 0;
        if (sd_bus_message_read(reply, "i", &v) >= 0) count = (int)v;
    }
    sd_bus_error_free(&err);
    sd_bus_message_unref(reply);
    sd_bus_flush_close_unref(bus);
    HARNESS_MUST(r >= 0);
    return count;
}

static char *ctrl_last_request(void) {
    sd_bus *bus = NULL;
    HARNESS_MUST(sd_bus_open_user(&bus) >= 0);
    sd_bus_error err = SD_BUS_ERROR_NULL;
    sd_bus_message *reply = NULL;
    char *out = NULL;
    int r = sd_bus_call_method(bus, CTRL_BUS, CTRL_PATH, CTRL_IFACE, "LastRequest", &err, &reply, "");
    if (r >= 0) {
        const char *s = NULL;
        if (sd_bus_message_read(reply, "s", &s) >= 0 && s) {
            out = strdup(s);
        }
    }
    sd_bus_error_free(&err);
    sd_bus_message_unref(reply);
    sd_bus_flush_close_unref(bus);
    HARNESS_MUST(r >= 0 && out != NULL);
    return out;
}

static uint64_t open_test_win(void) {
    if (g_no_gpu) return 0uLL;
    const char *t = "dialog_test";
    uint64_t h = blood_ui_open(64, 48, (const uint8_t *)t, strlen(t),
                               UI_WINDOW_HEADLESS_DAEMON | UI_WINDOW_SCALE_1X);
    HARNESS_MUST(h != 0uLL);
    return h;
}

static void close_test_win(uint64_t host) {
    if (host != 0uLL) blood_ui_close(host);
}

static bool draw_one_frame(uint64_t host) {
    if (host == 0uLL) return true;
    QuadInst q = {
        .rect = { 0, 0, 64, 48 },
        .clip = { 0, 0, 64, 48 },
        .fill = { 0.1f, 0.2f, 0.3f, 1.0f },
    };
    return blood_linux_present(host, &q, 1, NULL, 0, NULL, 0, NULL, 0, NULL, 0, NULL, 0, 0, 0) != 0;
}

static int32_t wait_dialog(uint64_t host, uint64_t *tok, uint64_t *len, int max_ms, int *frames_out) {
    int elapsed = 0;
    int frames = 0;
    while (elapsed < max_ms) {
        int32_t st = blood_linux_dialog_poll(host, tok, len);
        if (st != BLOOD_LINUX_DIALOG_PENDING) {
            if (frames_out) *frames_out = frames;
            return st;
        }
        if (draw_one_frame(host)) frames++;
        sleep_ms(5);
        elapsed += 5;
    }
    if (frames_out) *frames_out = frames;
    return BLOOD_LINUX_DIALOG_PENDING;
}

static char *copy_and_free_result(uint64_t tok, uint64_t len) {
    char *buf = (char *)malloc((size_t)len + 1u);
    if (!buf) return NULL;
    uint64_t got = blood_linux_dialog_result_copy(tok, (uint8_t *)buf, len);
    blood_linux_dialog_result_free(tok);
    if (got != len) {
        free(buf);
        return NULL;
    }
    buf[len] = '\0';
    return buf;
}

static int32_t open_s(uint64_t host, const char *title, const char *prompt, const char *dir,
                      const char *exts, uint32_t flags) {
    return blood_linux_dialog_open(
        host,
        (const uint8_t *)title, title ? strlen(title) : 0u,
        (const uint8_t *)prompt, prompt ? strlen(prompt) : 0u,
        (const uint8_t *)dir, dir ? strlen(dir) : 0u,
        (const uint8_t *)exts, exts ? strlen(exts) : 0u,
        flags
    );
}

static int32_t save_s(uint64_t host, const char *title, const char *prompt, const char *dir,
                      const char *name, const char *exts) {
    return blood_linux_dialog_save(
        host,
        (const uint8_t *)title, title ? strlen(title) : 0u,
        (const uint8_t *)prompt, prompt ? strlen(prompt) : 0u,
        (const uint8_t *)dir, dir ? strlen(dir) : 0u,
        (const uint8_t *)name, name ? strlen(name) : 0u,
        (const uint8_t *)exts, exts ? strlen(exts) : 0u
    );
}

// ---- Individual test cases ----

static bool case_single_file_spaces_accents_percent_and_frames(void) {
    ctrl_reset();
    ctrl_set_scenario(
        "{\"response\":0,\"delay_ms\":120,"
        "\"uris\":[\"file:///home/user/my%20clip%20100%25%20caf%C3%A9.mp4\"]}"
    );
    uint64_t win = open_test_win();
    int32_t rc = open_s(win, "Import Media", "Choose", "/tmp", "mp4\nmov", BLOOD_LINUX_DIALOG_OPEN_FILES);
    if (rc != BLOOD_LINUX_DIALOG_PENDING) { close_test_win(win); return false; }

    uint64_t tok = 0, len = 0;
    int frames = 0;
    int32_t st = wait_dialog(win, &tok, &len, 3000, &frames);
    close_test_win(win);
    EXPECT(st == BLOOD_LINUX_DIALOG_OK);
    EXPECT(frames >= 10);
    char *res = copy_and_free_result(tok, len);
    EXPECT(res != NULL);
    const char *want = "/home/user/my clip 100% caf\xC3\xA9.mp4";
    bool eq = (len == strlen(want) && strcmp(res, want) == 0);
    uint8_t dummy[8];
    bool stale_zero = (blood_linux_dialog_result_copy(tok, dummy, sizeof(dummy)) == 0);
    free(res);
    EXPECT(eq && stale_zero);

    char *req = ctrl_last_request();
    bool req_ok = strstr(req, "\"method\": \"OpenFile\"") != NULL &&
                  strstr(req, "\"title\": \"Import Media\"") != NULL &&
                  strstr(req, "\"accept_label\": \"Choose\"") != NULL &&
                  strstr(req, "\"current_folder\": \"/tmp\\u0000\"") != NULL &&
                  strstr(req, "*.mp4") != NULL && strstr(req, "*.mov") != NULL;
    free(req);
    EXPECT(req_ok);
    return true;
}

static bool case_multiple_files_and_filters(void) {
    ctrl_reset();
    ctrl_set_scenario(
        "{\"response\":0,\"delay_ms\":20,"
        "\"uris\":[\"file:///tmp/a%201.mp4\",\"file://localhost/tmp/b%252.mov\",\"file:///tmp/c_%C3%B1.png\"]}"
    );
    uint64_t win = open_test_win();
    int32_t rc = open_s(win, "Attach Files", NULL, NULL, "mp4\nmov\npng",
                        BLOOD_LINUX_DIALOG_OPEN_FILES | BLOOD_LINUX_DIALOG_OPEN_MULTI);
    if (rc != BLOOD_LINUX_DIALOG_PENDING) { close_test_win(win); return false; }
    uint64_t tok = 0, len = 0;
    int32_t st = wait_dialog(win, &tok, &len, 2000, NULL);
    close_test_win(win);
    EXPECT(st == BLOOD_LINUX_DIALOG_OK);
    char *res = copy_and_free_result(tok, len);
    EXPECT(res != NULL);
    const char *p1 = "/tmp/a 1.mp4";
    const char *p2 = "/tmp/b%2.mov";
    const char *p3 = "/tmp/c_\xC3\xB1.png";
    size_t want_len = strlen(p1) + 1 + strlen(p2) + 1 + strlen(p3);
    bool eq = (len == want_len &&
               strcmp(res, p1) == 0 &&
               strcmp(res + strlen(p1) + 1, p2) == 0 &&
               strcmp(res + strlen(p1) + 1 + strlen(p2) + 1, p3) == 0);
    free(res);
    EXPECT(eq);

    char *req = ctrl_last_request();
    bool req_ok = strstr(req, "\"multiple\": true") != NULL && strstr(req, "*.png") != NULL;
    free(req);
    EXPECT(req_ok);
    return true;
}

static bool case_choose_folder(void) {
    ctrl_reset();
    ctrl_set_scenario("{\"response\":0,\"delay_ms\":10,\"uris\":[\"file:///tmp/my%20exports\"]}");
    uint64_t win = open_test_win();
    if (open_s(win, "Pick Folder", NULL, NULL, NULL, BLOOD_LINUX_DIALOG_OPEN_DIRS) != BLOOD_LINUX_DIALOG_PENDING) {
        close_test_win(win);
        return false;
    }
    uint64_t tok = 0, len = 0;
    int32_t st = wait_dialog(win, &tok, &len, 2000, NULL);
    close_test_win(win);
    EXPECT(st == BLOOD_LINUX_DIALOG_OK);
    char *res = copy_and_free_result(tok, len);
    bool eq = (res != NULL && strcmp(res, "/tmp/my exports") == 0);
    free(res);
    EXPECT(eq);

    char *req = ctrl_last_request();
    bool req_ok = strstr(req, "\"directory\": true") != NULL;
    free(req);
    EXPECT(req_ok);
    return true;
}

static bool case_save_file_with_suggested_name(void) {
    ctrl_reset();
    ctrl_set_scenario("{\"response\":0,\"delay_ms\":10,\"uris\":[\"file:///tmp/out%20final.mp4\"]}");
    uint64_t win = open_test_win();
    if (save_s(win, "Export Video", "Save", "/tmp", "render_01.mp4", "mp4") != BLOOD_LINUX_DIALOG_PENDING) {
        close_test_win(win);
        return false;
    }
    uint64_t tok = 0, len = 0;
    int32_t st = wait_dialog(win, &tok, &len, 2000, NULL);
    close_test_win(win);
    EXPECT(st == BLOOD_LINUX_DIALOG_OK);
    char *res = copy_and_free_result(tok, len);
    bool eq = (res != NULL && strcmp(res, "/tmp/out final.mp4") == 0);
    free(res);
    EXPECT(eq);

    char *req = ctrl_last_request();
    bool req_ok = strstr(req, "\"method\": \"SaveFile\"") != NULL &&
                  strstr(req, "\"current_name\": \"render_01.mp4\"") != NULL &&
                  strstr(req, "*.mp4") != NULL;
    free(req);
    EXPECT(req_ok);
    return true;
}

static bool case_user_cancel(void) {
    ctrl_reset();
    ctrl_set_scenario("{\"response\":1,\"delay_ms\":15,\"uris\":[]}");
    uint64_t win = open_test_win();
    if (open_s(win, "Cancel Me", NULL, NULL, NULL, BLOOD_LINUX_DIALOG_OPEN_FILES) != BLOOD_LINUX_DIALOG_PENDING) {
        close_test_win(win);
        return false;
    }
    uint64_t tok = 99, len = 99;
    int32_t st = wait_dialog(win, &tok, &len, 2000, NULL);
    close_test_win(win);
    EXPECT(st == BLOOD_LINUX_DIALOG_CANCELLED && tok == 0 && len == 0);
    return true;
}

static bool case_portal_errors(void) {
    uint64_t win = open_test_win();
    ctrl_reset();
    ctrl_set_scenario("{\"response\":2,\"delay_ms\":10,\"uris\":[]}");
    if (open_s(win, "Err2", NULL, NULL, NULL, BLOOD_LINUX_DIALOG_OPEN_FILES) != BLOOD_LINUX_DIALOG_PENDING) {
        close_test_win(win);
        return false;
    }
    uint64_t tok = 0, len = 0;
    if (wait_dialog(win, &tok, &len, 2000, NULL) != BLOOD_LINUX_DIALOG_ERR_FAILED) {
        close_test_win(win);
        return false;
    }

    ctrl_reset();
    ctrl_set_scenario("{\"dbus_error\":\"org.freedesktop.portal.Error.Failed\"}");
    if (open_s(win, "DBusErr", NULL, NULL, NULL, BLOOD_LINUX_DIALOG_OPEN_FILES) != BLOOD_LINUX_DIALOG_PENDING) {
        close_test_win(win);
        return false;
    }
    int32_t st = wait_dialog(win, &tok, &len, 2000, NULL);
    close_test_win(win);
    EXPECT(st == BLOOD_LINUX_DIALOG_ERR_FAILED);
    return true;
}

static bool case_second_dialog_busy(void) {
    ctrl_reset();
    ctrl_set_scenario("{\"silent\":true}");
    uint64_t win = open_test_win();
    if (open_s(win, "First", NULL, NULL, NULL, BLOOD_LINUX_DIALOG_OPEN_FILES) != BLOOD_LINUX_DIALOG_PENDING) {
        close_test_win(win);
        return false;
    }
    bool busy1 = (open_s(win, "Second", NULL, NULL, NULL, BLOOD_LINUX_DIALOG_OPEN_FILES) == BLOOD_LINUX_DIALOG_ERR_BUSY);
    bool busy2 = (save_s(win, "SecondSave", NULL, NULL, "a.mp4", NULL) == BLOOD_LINUX_DIALOG_ERR_BUSY);
    bool cancelled = (blood_linux_dialog_cancel(win) == BLOOD_LINUX_DIALOG_OK);
    if (!busy1 || !busy2 || !cancelled) { close_test_win(win); return false; }

    ctrl_set_scenario("{\"response\":1,\"delay_ms\":10}");
    if (open_s(win, "AfterCancel", NULL, NULL, NULL, BLOOD_LINUX_DIALOG_OPEN_FILES) != BLOOD_LINUX_DIALOG_PENDING) {
        close_test_win(win);
        return false;
    }
    uint64_t tok = 0, len = 0;
    int32_t st = wait_dialog(win, &tok, &len, 2000, NULL);
    close_test_win(win);
    EXPECT(st == BLOOD_LINUX_DIALOG_CANCELLED);
    return true;
}

static bool case_no_answer_frames_and_cancel(void) {
    ctrl_reset();
    ctrl_set_scenario("{\"silent\":true}");
    uint64_t win = open_test_win();
    if (open_s(win, "Silent", NULL, NULL, NULL, BLOOD_LINUX_DIALOG_OPEN_FILES) != BLOOD_LINUX_DIALOG_PENDING) {
        close_test_win(win);
        return false;
    }
    uint64_t tok = 0, len = 0;
    int frames = 0;
    int32_t st = wait_dialog(win, &tok, &len, 100, &frames);
    int32_t cr = blood_linux_dialog_cancel(win);
    close_test_win(win);
    EXPECT(st == BLOOD_LINUX_DIALOG_PENDING && frames >= 10 && cr == BLOOD_LINUX_DIALOG_OK);
    sleep_ms(30);
    char *req = ctrl_last_request();
    bool req_ok = strstr(req, "\"closed_count\": 1") != NULL;
    free(req);
    EXPECT(req_ok);
    return true;
}

static bool case_answer_after_window_closed(void) {
    if (g_no_gpu) return true; // requires a real window handle
    ctrl_reset();
    ctrl_set_scenario(
        "{\"response\":0,\"wait_for_trigger\":true,\"uris\":[\"file:///tmp/late.mp4\"]}"
    );
    uint64_t win = open_test_win();
    if (open_s(win, "LateAnswer", NULL, NULL, NULL, BLOOD_LINUX_DIALOG_OPEN_FILES) != BLOOD_LINUX_DIALOG_PENDING) {
        close_test_win(win);
        return false;
    }
    sleep_ms(40);
    close_test_win(win);
    EXPECT(ctrl_trigger_delayed() == 1);
    sleep_ms(30);
    uint64_t tok = 0, len = 0;
    EXPECT(blood_linux_dialog_poll(win, &tok, &len) == BLOOD_LINUX_DIALOG_ERR_CLOSED);
    EXPECT(open_s(win, "OnClosed", NULL, NULL, NULL, BLOOD_LINUX_DIALOG_OPEN_FILES) == BLOOD_LINUX_DIALOG_ERR_CLOSED);
    return true;
}

static bool case_alt_request_path(void) {
    ctrl_reset();
    ctrl_set_scenario(
        "{\"response\":0,\"delay_ms\":20,\"custom_request_path\":true,\"uris\":[\"file:///tmp/alt.mp4\"]}"
    );
    uint64_t win = open_test_win();
    if (open_s(win, "AltPath", NULL, NULL, NULL, BLOOD_LINUX_DIALOG_OPEN_FILES) != BLOOD_LINUX_DIALOG_PENDING) {
        close_test_win(win);
        return false;
    }
    uint64_t tok = 0, len = 0;
    int32_t st = wait_dialog(win, &tok, &len, 2000, NULL);
    close_test_win(win);
    EXPECT(st == BLOOD_LINUX_DIALOG_OK);
    char *res = copy_and_free_result(tok, len);
    bool eq = (res != NULL && strcmp(res, "/tmp/alt.mp4") == 0);
    free(res);
    EXPECT(eq);
    return true;
}

static bool case_invalid_alt_request_paths(void) {
    uint64_t win = open_test_win();
    const char *bad_path_scenarios[] = {
        "{\"silent\":true,\"request_path_override\":\"/org/evil/portal/request/1\"}",
        "{\"silent\":true,\"request_path_override\":\"/org/freedesktop/portal/desktop/other/1\"}",
        "{\"silent\":true,\"oversized_request_path\":true}",
    };
    for (size_t i = 0; i < sizeof(bad_path_scenarios) / sizeof(bad_path_scenarios[0]); i++) {
        ctrl_reset();
        ctrl_set_scenario(bad_path_scenarios[i]);
        if (open_s(win, "BadAltPath", NULL, NULL, NULL, BLOOD_LINUX_DIALOG_OPEN_FILES) != BLOOD_LINUX_DIALOG_PENDING) {
            close_test_win(win);
            return false;
        }
        uint64_t tok = 99, len = 99;
        int32_t st = wait_dialog(win, &tok, &len, 1000, NULL);
        if (st != BLOOD_LINUX_DIALOG_ERR_FAILED || tok != 0 || len != 0) {
            fprintf(stderr, "    invalid alt path %zu gave st=%d tok=%llu len=%llu\n",
                    i, st, (unsigned long long)tok, (unsigned long long)len);
            close_test_win(win);
            return false;
        }
    }
    // Verify slot/bus/export were cleaned up so a subsequent dialog works on the same window.
    ctrl_reset();
    ctrl_set_scenario("{\"response\":0,\"delay_ms\":10,\"uris\":[\"file:///tmp/after_bad_alt.mp4\"]}");
    if (open_s(win, "AfterBadAlt", NULL, NULL, NULL, BLOOD_LINUX_DIALOG_OPEN_FILES) != BLOOD_LINUX_DIALOG_PENDING) {
        close_test_win(win);
        return false;
    }
    uint64_t tok = 0, len = 0;
    int32_t st = wait_dialog(win, &tok, &len, 2000, NULL);
    close_test_win(win);
    EXPECT(st == BLOOD_LINUX_DIALOG_OK);
    char *res = copy_and_free_result(tok, len);
    bool eq = (res != NULL && strcmp(res, "/tmp/after_bad_alt.mp4") == 0);
    free(res);
    EXPECT(eq);
    return true;
}

static bool case_hostile_answers(void) {
    uint64_t win = open_test_win();
    const char *hostile_scenarios[] = {
        "{\"response\":0,\"delay_ms\":5,\"uris\":[\"http://evil.example/a.mp4\"]}",
        "{\"response\":0,\"delay_ms\":5,\"uris\":[\"smb://server/share/a.mp4\"]}",
        "{\"response\":0,\"delay_ms\":5,\"uris\":[\"file://remotehost/tmp/a.mp4\"]}",
        "{\"response\":0,\"delay_ms\":5,\"uris\":[\"file:///tmp/bad%ZZ.mp4\"]}",
        "{\"response\":0,\"delay_ms\":5,\"uris\":[\"file:///tmp/trunc%2\"]}",
        "{\"response\":0,\"delay_ms\":5,\"uris\":[\"file:///tmp/nul%00byte.mp4\"]}",
        "{\"response\":0,\"delay_ms\":5,\"uris\":[\"file:///tmp/bad%FF%FE.mp4\"]}",
        "{\"response\":0,\"delay_ms\":5,\"uris\":[\"file:///tmp/a?query\"]}",
        "{\"response\":0,\"delay_ms\":5,\"uris\":[]}",
        "{\"response\":0,\"delay_ms\":5,\"omit_uris\":true}",
        "{\"response\":0,\"delay_ms\":5,\"wrong_uri_type\":true}",
        "{\"response\":0,\"delay_ms\":5,\"oversized_count\":5000}",
        "{\"response\":0,\"delay_ms\":5,\"oversized_bytes\":true}",
    };
    for (size_t i = 0; i < sizeof(hostile_scenarios) / sizeof(hostile_scenarios[0]); i++) {
        ctrl_reset();
        ctrl_set_scenario(hostile_scenarios[i]);
        uint32_t flags = BLOOD_LINUX_DIALOG_OPEN_FILES | BLOOD_LINUX_DIALOG_OPEN_MULTI;
        if (open_s(win, "Hostile", NULL, NULL, NULL, flags) != BLOOD_LINUX_DIALOG_PENDING) {
            close_test_win(win);
            return false;
        }
        uint64_t tok = 99, len = 99;
        int32_t st = wait_dialog(win, &tok, &len, 3000, NULL);
        if (st != BLOOD_LINUX_DIALOG_ERR_FAILED || tok != 0 || len != 0) {
            fprintf(stderr, "    hostile scenario %zu gave st=%d tok=%llu len=%llu\n",
                    i, st, (unsigned long long)tok, (unsigned long long)len);
            close_test_win(win);
            return false;
        }
    }
    ctrl_set_scenario("{\"response\":0,\"delay_ms\":5,\"uris\":[\"file:///tmp/a\",\"file:///tmp/b\"]}");
    if (open_s(win, "SingleOnly", NULL, NULL, NULL, BLOOD_LINUX_DIALOG_OPEN_FILES) != BLOOD_LINUX_DIALOG_PENDING) {
        close_test_win(win);
        return false;
    }
    uint64_t tok = 0, len = 0;
    if (wait_dialog(win, &tok, &len, 2000, NULL) != BLOOD_LINUX_DIALOG_ERR_FAILED) {
        close_test_win(win);
        return false;
    }
    if (save_s(win, "SaveSingle", NULL, NULL, "out.mp4", NULL) != BLOOD_LINUX_DIALOG_PENDING) {
        close_test_win(win);
        return false;
    }
    int32_t st = wait_dialog(win, &tok, &len, 2000, NULL);
    close_test_win(win);
    EXPECT(st == BLOOD_LINUX_DIALOG_ERR_FAILED);
    return true;
}

static bool case_open_url_and_guards(void) {
    uint64_t win = open_test_win();
    ctrl_reset();
    ctrl_set_scenario("{}");

    const char *good[] = {
        "https://example.com/docs/zonda?v=1#top",
        "http://127.0.0.1:8080/health",
        "https://[::1]:443/test",
        "https://caf%C3%A9.example/hello%20world",
    };
    for (size_t i = 0; i < sizeof(good) / sizeof(good[0]); i++) {
        if (blood_linux_open_url(win, (const uint8_t *)good[i], strlen(good[i])) != BLOOD_LINUX_DIALOG_OK) {
            close_test_win(win);
            return false;
        }
        char *req = ctrl_last_request();
        bool ok = strstr(req, "\"method\": \"OpenURI\"") != NULL && strstr(req, good[i]) != NULL;
        free(req);
        if (!ok) { close_test_win(win); return false; }
    }

    ctrl_reset();
    const char *bad[] = {
        "",
        "file:///etc/passwd",
        "mailto:user@example.com",
        "javascript:alert(1)",
        "ftp://example.com/file",
        "zonda://open",
        "https://",
        "https://example.com:99999/x",
        "https://example.com/a b",
        "https://example.com/a\\b",
        "https://user@a@example.com/",
        "https://user:pass@example.com/x",
        "https://%00@example.com/",
        "https://user%0a@example.com/",
        "https://ex%FFample.com/",
        "https://ex%C0%AFample.com/",
        "https://ex%0aample.com/",
        "https://ex%7fample.com/",
        "https://@example.com/",
        "https://example.com/%00",
        "https://example.com/%0d%0aSet-Cookie:x",
        "https://example.com/a?x=%7f",
    };
    for (size_t i = 0; i < sizeof(bad) / sizeof(bad[0]); i++) {
        if (blood_linux_open_url(win, (const uint8_t *)bad[i], strlen(bad[i])) != BLOOD_LINUX_DIALOG_ERR_INVALID_URL) {
            close_test_win(win);
            return false;
        }
    }
    const uint8_t nul_url[] = "https://example.com/\0evil";
    if (blood_linux_open_url(win, nul_url, sizeof(nul_url) - 1u) != BLOOD_LINUX_DIALOG_ERR_INVALID_URL) {
        close_test_win(win);
        return false;
    }
    char *req = ctrl_last_request();
    bool zero_req = strstr(req, "\"request_count\": 0") != NULL;
    free(req);
    close_test_win(win);
    EXPECT(zero_req);
    return true;
}

static bool case_reveal_file_and_guards(void) {
    char file_path[512], link_path[512], fifo_path[512], miss_path[512], trav_path[512];
    snprintf(file_path, sizeof(file_path), "%s/sample clip.mp4", g_tmp_dir);
    snprintf(link_path, sizeof(link_path), "%s/sym.mp4", g_tmp_dir);
    snprintf(fifo_path, sizeof(fifo_path), "%s/named_pipe.fifo", g_tmp_dir);
    snprintf(miss_path, sizeof(miss_path), "%s/does_not_exist.mp4", g_tmp_dir);
    snprintf(trav_path, sizeof(trav_path), "%s/../sample clip.mp4", g_tmp_dir);

    int fd = open(file_path, O_CREAT | O_WRONLY | O_TRUNC, 0600);
    HARNESS_MUST(fd >= 0);
    HARNESS_MUST(write(fd, "ok", 2) == 2);
    close(fd);
    unlink(link_path);
    HARNESS_MUST(symlink(file_path, link_path) == 0);
    unlink(fifo_path);
    HARNESS_MUST(mkfifo(fifo_path, 0600) == 0);

    uint64_t win = open_test_win();
    ctrl_reset();
    ctrl_set_scenario("{}");

    bool ok = true;
    if (blood_linux_reveal_file(win, (const uint8_t *)file_path, strlen(file_path)) != BLOOD_LINUX_DIALOG_OK) {
        ok = false;
    }
    if (ok) {
        char *req = ctrl_last_request();
        if (strstr(req, "\"method\": \"OpenDirectory\"") == NULL || strstr(req, file_path) == NULL) ok = false;
        free(req);
    }
    if (ok) {
        ctrl_reset();
        const char *rel = "relative/file.mp4";
        struct timespec t0 = { 0 }, t1 = { 0 };
        clock_gettime(CLOCK_MONOTONIC, &t0);
        int32_t fifo_rc = blood_linux_reveal_file(win, (const uint8_t *)fifo_path, strlen(fifo_path));
        clock_gettime(CLOCK_MONOTONIC, &t1);
        int64_t elapsed_ms = (int64_t)(t1.tv_sec - t0.tv_sec) * 1000LL +
                             (int64_t)(t1.tv_nsec - t0.tv_nsec) / 1000000LL;
        if (fifo_rc != BLOOD_LINUX_DIALOG_ERR_INVALID_ARG || elapsed_ms >= 500LL ||
            blood_linux_reveal_file(win, (const uint8_t *)miss_path, strlen(miss_path)) != BLOOD_LINUX_DIALOG_ERR_INVALID_ARG ||
            blood_linux_reveal_file(win, (const uint8_t *)link_path, strlen(link_path)) != BLOOD_LINUX_DIALOG_ERR_INVALID_ARG ||
            blood_linux_reveal_file(win, (const uint8_t *)g_tmp_dir, strlen(g_tmp_dir)) != BLOOD_LINUX_DIALOG_ERR_INVALID_ARG ||
            blood_linux_reveal_file(win, (const uint8_t *)trav_path, strlen(trav_path)) != BLOOD_LINUX_DIALOG_ERR_INVALID_ARG ||
            blood_linux_reveal_file(win, (const uint8_t *)rel, strlen(rel)) != BLOOD_LINUX_DIALOG_ERR_INVALID_ARG ||
            blood_linux_reveal_file(win, (const uint8_t *)"", 0) != BLOOD_LINUX_DIALOG_ERR_INVALID_ARG) {
            ok = false;
        }
        char *req = ctrl_last_request();
        if (strstr(req, "\"request_count\": 0") == NULL) ok = false;
        free(req);
    }

    close_test_win(win);
    unlink(fifo_path);
    unlink(link_path);
    unlink(file_path);
    return ok;
}

static bool case_invalid_args_and_notify_stub(void) {
    uint64_t win = open_test_win();
    bool ok =
        open_s(win, "Bad", NULL, NULL, NULL, 0u) == BLOOD_LINUX_DIALOG_ERR_INVALID_ARG &&
        open_s(win, "Bad", NULL, NULL, NULL, 0x80u) == BLOOD_LINUX_DIALOG_ERR_INVALID_ARG &&
        open_s(win, "Both", NULL, NULL, NULL,
               BLOOD_LINUX_DIALOG_OPEN_FILES | BLOOD_LINUX_DIALOG_OPEN_DIRS) == BLOOD_LINUX_DIALOG_ERR_UNSUPPORTED &&
        open_s(win, "Ext", NULL, NULL, ".mp4", BLOOD_LINUX_DIALOG_OPEN_FILES) == BLOOD_LINUX_DIALOG_ERR_INVALID_ARG &&
        open_s(win, "Ext", NULL, NULL, "mp4\n", BLOOD_LINUX_DIALOG_OPEN_FILES) == BLOOD_LINUX_DIALOG_ERR_INVALID_ARG &&
        open_s(win, "Ext", NULL, NULL, "*.mp4", BLOOD_LINUX_DIALOG_OPEN_FILES) == BLOOD_LINUX_DIALOG_ERR_INVALID_ARG &&
        save_s(win, "Save", NULL, NULL, "../evil.mp4", NULL) == BLOOD_LINUX_DIALOG_ERR_INVALID_ARG &&
        save_s(win, "Save", NULL, NULL, "dir/evil.mp4", NULL) == BLOOD_LINUX_DIALOG_ERR_INVALID_ARG;
    errno = 0;
    if (blood_linux_notify((const uint8_t *)"t", 1, (const uint8_t *)"b", 1, 0, NULL, 0, 0, NULL, 0)
        != BLOOD_LINUX_DIALOG_ERR_UNSUPPORTED || errno != ENOSYS) {
        ok = false;
    }
    close_test_win(win);
    return ok;
}

static bool case_missing_portal(void) {
    char file_path[512];
    snprintf(file_path, sizeof(file_path), "%s/no_portal.mp4", g_tmp_dir);
    int fd = open(file_path, O_CREAT | O_WRONLY | O_TRUNC, 0600);
    HARNESS_MUST(fd >= 0);
    close(fd);

    uint64_t win = open_test_win();
    bool ok = true;
    int32_t rc = open_s(win, "NoPortal", NULL, NULL, NULL, BLOOD_LINUX_DIALOG_OPEN_FILES);
    if (rc == BLOOD_LINUX_DIALOG_PENDING) {
        uint64_t tok = 0, len = 0;
        if (wait_dialog(win, &tok, &len, 2000, NULL) != BLOOD_LINUX_DIALOG_ERR_NO_PORTAL) ok = false;
    } else if (rc != BLOOD_LINUX_DIALOG_ERR_NO_PORTAL) {
        ok = false;
    }
    const char *u = "https://example.com";
    if (blood_linux_open_url(win, (const uint8_t *)u, strlen(u)) != BLOOD_LINUX_DIALOG_ERR_NO_PORTAL) ok = false;
    if (blood_linux_reveal_file(win, (const uint8_t *)file_path, strlen(file_path)) != BLOOD_LINUX_DIALOG_ERR_NO_PORTAL) {
        ok = false;
    }
    close_test_win(win);
    unlink(file_path);
    return ok;
}

typedef struct {
    const char *name;
    bool (*fn)(void);
} Case;

static void run_case(const char *name, bool (*fn)(void), bool expect_fail) {
    bool ok = fn();
    if (expect_fail) {
        if (ok) {
            fprintf(stderr, "UNEXPECTED PASS on stubs: %s\n", name);
            g_failures++;
        } else {
            fprintf(stderr, "expected fail on stubs: %s\n", name);
            g_passed++;
        }
    } else {
        if (ok) {
            fprintf(stderr, "ok: %s\n", name);
            g_passed++;
        } else {
            fprintf(stderr, "FAILED: %s\n", name);
            g_failures++;
        }
    }
}

int main(int argc, char **argv) {
    if (argc < 2) {
        fprintf(stderr, "usage: dialog_test <tmp_dir> [--expect-stubs | --no-portal | --leak-check]\n");
        return 2;
    }
    g_tmp_dir = argv[1];
    bool expect_stubs = (argc >= 3 && strcmp(argv[2], "--expect-stubs") == 0);
    bool no_portal = (argc >= 3 && strcmp(argv[2], "--no-portal") == 0);
    g_no_gpu = (argc >= 3 && strcmp(argv[2], "--leak-check") == 0);

    if (no_portal) {
        run_case("missing_portal", case_missing_portal, false);
        fprintf(stderr, "summary: %d passed, %d failed\n", g_passed, g_failures);
        return g_failures == 0 ? 0 : 1;
    }

    static const Case cases[] = {
        { "single_file_spaces_accents_percent_and_frames", case_single_file_spaces_accents_percent_and_frames },
        { "multiple_files_and_filters", case_multiple_files_and_filters },
        { "choose_folder", case_choose_folder },
        { "save_file_with_suggested_name", case_save_file_with_suggested_name },
        { "user_cancel", case_user_cancel },
        { "portal_errors", case_portal_errors },
        { "second_dialog_busy", case_second_dialog_busy },
        { "no_answer_frames_and_cancel", case_no_answer_frames_and_cancel },
        { "answer_after_window_closed", case_answer_after_window_closed },
        { "alt_request_path", case_alt_request_path },
        { "invalid_alt_request_paths", case_invalid_alt_request_paths },
        { "hostile_answers", case_hostile_answers },
        { "open_url_and_guards", case_open_url_and_guards },
        { "reveal_file_and_guards", case_reveal_file_and_guards },
        { "invalid_args_and_notify_stub", case_invalid_args_and_notify_stub },
    };

    for (size_t i = 0; i < sizeof(cases) / sizeof(cases[0]); i++) {
        run_case(cases[i].name, cases[i].fn, expect_stubs);
    }
    if (expect_stubs) {
        char *req = ctrl_last_request();
        if (strstr(req, "\"request_count\": 0") == NULL) {
            fprintf(stderr, "FAILED: stubs touched D-Bus! %s\n", req);
            g_failures++;
        }
        free(req);
    }
    fprintf(stderr, "summary: %d passed, %d failed\n", g_passed, g_failures);
    return g_failures == 0 ? 0 : 1;
}
