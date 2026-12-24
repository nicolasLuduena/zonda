// desk-input: persistent virtual keyboard and virtual pointer daemon for a private desk.
//
// Uses zwp_virtual_keyboard_manager_v1 and zwlr_virtual_pointer_manager_v1 to inject real
// compositor input events (XKB layouts, dead keys, Compose, key repeat, pointer moves,
// modifiers+clicks, all buttons, drags outside windows, discrete wheel and smooth scroll).
#define _GNU_SOURCE
#include <ctype.h>
#include <errno.h>
#include <fcntl.h>
#include <linux/input-event-codes.h>
#include <poll.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <time.h>
#include <unistd.h>
#include <wayland-client.h>
#include <xkbcommon/xkbcommon.h>

#include "virtual-keyboard-unstable-v1-client-protocol.h"
#include "wlr-virtual-pointer-unstable-v1-client-protocol.h"

static volatile sig_atomic_t running = 1;
static void on_sig(int s) { (void)s; running = 0; }

struct State {
    struct wl_display *dpy;
    struct wl_registry *reg;
    struct wl_seat *seat;
    struct wl_output *output;
    struct zwp_virtual_keyboard_manager_v1 *vk_mgr;
    struct zwlr_virtual_pointer_manager_v1 *vp_mgr;
    struct zwp_virtual_keyboard_v1 *vk;
    struct zwlr_virtual_pointer_v1 *vp;
    struct xkb_context *xkb_ctx;
    struct xkb_keymap *keymap;
    struct xkb_state *xkb_st;
    xkb_mod_mask_t held_mods_mask;
    uint32_t held_keys[32];
    int n_held;
};

static uint32_t now_ms(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint32_t)(ts.tv_sec * 1000ULL + ts.tv_nsec / 1000000ULL);
}

static void reg_global(void *data, struct wl_registry *reg, uint32_t name,
                       const char *iface, uint32_t ver) {
    struct State *s = data;
    if (strcmp(iface, wl_seat_interface.name) == 0 && !s->seat) {
        s->seat = wl_registry_bind(reg, name, &wl_seat_interface, ver < 7 ? ver : 7);
    } else if (strcmp(iface, wl_output_interface.name) == 0 && !s->output) {
        s->output = wl_registry_bind(reg, name, &wl_output_interface, ver < 4 ? ver : 4);
    } else if (strcmp(iface, zwp_virtual_keyboard_manager_v1_interface.name) == 0 && !s->vk_mgr) {
        s->vk_mgr = wl_registry_bind(reg, name, &zwp_virtual_keyboard_manager_v1_interface, 1);
    } else if (strcmp(iface, zwlr_virtual_pointer_manager_v1_interface.name) == 0 && !s->vp_mgr) {
        s->vp_mgr = wl_registry_bind(reg, name, &zwlr_virtual_pointer_manager_v1_interface, ver < 2 ? ver : 2);
    }
}

static void reg_remove(void *data, struct wl_registry *reg, uint32_t name) {
    (void)data; (void)reg; (void)name;
}

static const struct wl_registry_listener reg_listener = {
    .global = reg_global,
    .global_remove = reg_remove,
};

static void send_modifiers(struct State *s) {
    if (!s->vk || !s->xkb_st) return;
    xkb_mod_mask_t dep = xkb_state_serialize_mods(s->xkb_st, XKB_STATE_MODS_DEPRESSED);
    xkb_mod_mask_t lat = xkb_state_serialize_mods(s->xkb_st, XKB_STATE_MODS_LATCHED);
    xkb_mod_mask_t lck = xkb_state_serialize_mods(s->xkb_st, XKB_STATE_MODS_LOCKED);
    xkb_layout_index_t grp = xkb_state_serialize_layout(s->xkb_st, XKB_STATE_LAYOUT_EFFECTIVE);
    zwp_virtual_keyboard_v1_modifiers(s->vk, dep, lat, lck, grp);
}

static int apply_layout(struct State *s, const char *layout, const char *variant, const char *options) {
    struct xkb_rule_names rules;
    memset(&rules, 0, sizeof rules);
    rules.rules = "evdev";
    rules.model = "pc105";
    rules.layout = (layout && *layout) ? layout : "us";
    rules.variant = (variant && *variant) ? variant : "";
    rules.options = (options && *options) ? options : "compose:ralt";

    struct xkb_keymap *map = xkb_keymap_new_from_names(s->xkb_ctx, &rules, XKB_KEYMAP_COMPILE_NO_FLAGS);
    if (!map) return -1;
    struct xkb_state *st = xkb_state_new(map);
    if (!st) {
        xkb_keymap_unref(map);
        return -1;
    }

    char *str = xkb_keymap_get_as_string(map, XKB_KEYMAP_FORMAT_TEXT_V1);
    if (!str) {
        xkb_state_unref(st);
        xkb_keymap_unref(map);
        return -1;
    }
    size_t len = strlen(str) + 1;
    int fd = memfd_create("desk-keymap", MFD_CLOEXEC);
    if (fd < 0) {
        free(str);
        xkb_state_unref(st);
        xkb_keymap_unref(map);
        return -1;
    }
    size_t off = 0;
    while (off < len) {
        ssize_t w = write(fd, str + off, len - off);
        if (w <= 0) {
            close(fd);
            free(str);
            xkb_state_unref(st);
            xkb_keymap_unref(map);
            return -1;
        }
        off += (size_t)w;
    }
    lseek(fd, 0, SEEK_SET);
    zwp_virtual_keyboard_v1_keymap(s->vk, WL_KEYBOARD_KEYMAP_FORMAT_XKB_V1, fd, (uint32_t)len);
    close(fd);
    free(str);

    if (s->xkb_st) xkb_state_unref(s->xkb_st);
    if (s->keymap) xkb_keymap_unref(s->keymap);
    s->keymap = map;
    s->xkb_st = st;
    s->n_held = 0;
    send_modifiers(s);
    wl_display_roundtrip(s->dpy);
    return 0;
}

static void raw_key(struct State *s, xkb_keycode_t kc, int pressed) {
    if (kc < 8) return;
    uint32_t evdev = (uint32_t)(kc - 8);
    xkb_state_update_key(s->xkb_st, kc, pressed ? XKB_KEY_DOWN : XKB_KEY_UP);
    zwp_virtual_keyboard_v1_key(s->vk, now_ms(), evdev, pressed ? 1u : 0u);
    send_modifiers(s);
    wl_display_flush(s->dpy);
}

// Find (xkb_keycode, required_mod_mask) that produces `want` in the active keymap.
static int find_sym(struct State *s, xkb_keysym_t want, xkb_keycode_t *out_kc, xkb_mod_mask_t *out_mask) {
    xkb_keycode_t min_kc = xkb_keymap_min_keycode(s->keymap);
    xkb_keycode_t max_kc = xkb_keymap_max_keycode(s->keymap);
    int best_score = 1000000;
    int found = 0;

    for (xkb_keycode_t kc = min_kc; kc <= max_kc; kc++) {
        xkb_level_index_t levels = xkb_keymap_num_levels_for_key(s->keymap, kc, 0);
        for (xkb_level_index_t lvl = 0; lvl < levels; lvl++) {
            const xkb_keysym_t *syms = NULL;
            int n = xkb_keymap_key_get_syms_by_level(s->keymap, kc, 0, lvl, &syms);
            for (int i = 0; i < n; i++) {
                if (syms[i] != want) continue;
                xkb_mod_mask_t masks[8];
                size_t nm = xkb_keymap_key_get_mods_for_level(s->keymap, kc, 0, lvl, masks, 8);
                xkb_mod_mask_t chosen = nm > 0 ? masks[0] : 0;
                int score = (int)lvl * 10 + __builtin_popcount(chosen);
                // Prefer standard main-block keys over numpad/extended duplicates.
                if (kc >= 79 && kc <= 104) score += 20;
                if (score < best_score) {
                    best_score = score;
                    *out_kc = kc;
                    *out_mask = chosen;
                    found = 1;
                }
            }
        }
    }
    return found;
}

static int find_mod_keycode(struct State *s, xkb_mod_index_t mod_idx, xkb_keycode_t *out_kc) {
    const char *name = xkb_keymap_mod_get_name(s->keymap, mod_idx);
    if (!name) return 0;
    const xkb_keysym_t *cands = NULL;
    static const xkb_keysym_t shift_s[] = { XKB_KEY_Shift_L, XKB_KEY_Shift_R, 0 };
    static const xkb_keysym_t ctrl_s[]  = { XKB_KEY_Control_L, XKB_KEY_Control_R, 0 };
    static const xkb_keysym_t alt_s[]   = { XKB_KEY_Alt_L, XKB_KEY_Alt_R, 0 };
    static const xkb_keysym_t super_s[] = { XKB_KEY_Super_L, XKB_KEY_Super_R, 0 };
    static const xkb_keysym_t altgr_s[] = { XKB_KEY_ISO_Level3_Shift, XKB_KEY_Mode_switch, 0 };
    static const xkb_keysym_t lock_s[]  = { XKB_KEY_Caps_Lock, 0 };

    if (strcmp(name, XKB_MOD_NAME_SHIFT) == 0) cands = shift_s;
    else if (strcmp(name, XKB_MOD_NAME_CTRL) == 0) cands = ctrl_s;
    else if (strcmp(name, XKB_MOD_NAME_ALT) == 0) cands = alt_s;
    else if (strcmp(name, XKB_MOD_NAME_LOGO) == 0) cands = super_s;
    else if (strcmp(name, "Mod5") == 0 || strcmp(name, "LevelThree") == 0) cands = altgr_s;
    else if (strcmp(name, XKB_MOD_NAME_CAPS) == 0) cands = lock_s;
    else return 0;

    for (int i = 0; cands[i]; i++) {
        xkb_mod_mask_t dummy = 0;
        if (find_sym(s, cands[i], out_kc, &dummy)) return 1;
    }
    return 0;
}

static xkb_keysym_t resolve_key_name(const char *name) {
    if (!name || !*name) return XKB_KEY_NoSymbol;
    if (strcasecmp(name, "space") == 0) return XKB_KEY_space;
    if (strcasecmp(name, "enter") == 0 || strcasecmp(name, "return") == 0) return XKB_KEY_Return;
    if (strcasecmp(name, "esc") == 0 || strcasecmp(name, "escape") == 0) return XKB_KEY_Escape;
    if (strcasecmp(name, "tab") == 0) return XKB_KEY_Tab;
    if (strcasecmp(name, "backspace") == 0) return XKB_KEY_BackSpace;
    if (strcasecmp(name, "delete") == 0 || strcasecmp(name, "del") == 0) return XKB_KEY_Delete;
    if (strcasecmp(name, "ctrl") == 0 || strcasecmp(name, "control") == 0) return XKB_KEY_Control_L;
    if (strcasecmp(name, "shift") == 0) return XKB_KEY_Shift_L;
    if (strcasecmp(name, "alt") == 0) return XKB_KEY_Alt_L;
    if (strcasecmp(name, "altgr") == 0) return XKB_KEY_ISO_Level3_Shift;
    if (strcasecmp(name, "super") == 0 || strcasecmp(name, "meta") == 0) return XKB_KEY_Super_L;
    if (strcasecmp(name, "compose") == 0) return XKB_KEY_Multi_key;
    if (strcasecmp(name, "left") == 0) return XKB_KEY_Left;
    if (strcasecmp(name, "right") == 0) return XKB_KEY_Right;
    if (strcasecmp(name, "up") == 0) return XKB_KEY_Up;
    if (strcasecmp(name, "down") == 0) return XKB_KEY_Down;
    if (strcasecmp(name, "home") == 0) return XKB_KEY_Home;
    if (strcasecmp(name, "end") == 0) return XKB_KEY_End;
    if (strcasecmp(name, "pgup") == 0 || strcasecmp(name, "pageup") == 0) return XKB_KEY_Page_Up;
    if (strcasecmp(name, "pgdn") == 0 || strcasecmp(name, "pagedown") == 0) return XKB_KEY_Page_Down;
    if (strcmp(name, "[") == 0) return XKB_KEY_bracketleft;
    if (strcmp(name, "]") == 0) return XKB_KEY_bracketright;
    if (strcmp(name, "/") == 0) return XKB_KEY_slash;
    if (strcmp(name, "\\") == 0) return XKB_KEY_backslash;
    if (strcmp(name, "-") == 0) return XKB_KEY_minus;
    if (strcmp(name, "=") == 0) return XKB_KEY_equal;
    if (strcmp(name, "+") == 0) return XKB_KEY_plus;
    if (strcmp(name, ",") == 0) return XKB_KEY_comma;
    if (strcmp(name, ".") == 0) return XKB_KEY_period;
    if (strcmp(name, "'") == 0) return XKB_KEY_apostrophe;
    if (strcmp(name, "`") == 0) return XKB_KEY_grave;

    xkb_keysym_t sym = xkb_keysym_from_name(name, XKB_KEYSYM_NO_FLAGS);
    if (sym == XKB_KEY_NoSymbol) {
        sym = xkb_keysym_from_name(name, XKB_KEYSYM_CASE_INSENSITIVE);
    }
    return sym;
}

static int tap_keysym(struct State *s, xkb_keysym_t sym) {
    xkb_keycode_t kc = 0;
    xkb_mod_mask_t need = 0;
    if (!find_sym(s, sym, &kc, &need)) return -1;

    xkb_mod_mask_t cur = xkb_state_serialize_mods(s->xkb_st, XKB_STATE_MODS_DEPRESSED);
    xkb_mod_mask_t to_press = need & ~cur;
    xkb_keycode_t temp_mods[8];
    int n_temp = 0;

    xkb_mod_index_t nmods = xkb_keymap_num_mods(s->keymap);
    for (xkb_mod_index_t i = 0; i < nmods && n_temp < 8; i++) {
        if (to_press & (1u << i)) {
            xkb_keycode_t mkc = 0;
            if (find_mod_keycode(s, i, &mkc)) {
                raw_key(s, mkc, 1);
                temp_mods[n_temp++] = mkc;
            }
        }
    }

    raw_key(s, kc, 1);
    usleep(5000);
    raw_key(s, kc, 0);

    for (int i = n_temp - 1; i >= 0; i--) {
        raw_key(s, temp_mods[i], 0);
    }
    return 0;
}

static int key_state_cmd(struct State *s, const char *name, int pressed) {
    xkb_keysym_t sym = resolve_key_name(name);
    if (sym == XKB_KEY_NoSymbol) return -1;
    xkb_keycode_t kc = 0;
    xkb_mod_mask_t need = 0;
    if (!find_sym(s, sym, &kc, &need)) return -1;
    raw_key(s, kc, pressed);
    return 0;
}

struct DeadPair {
    uint32_t cp;
    xkb_keysym_t dead;
    xkb_keysym_t base;
};

static const struct DeadPair dead_table[] = {
    { 0x00E1, XKB_KEY_dead_acute, XKB_KEY_a }, // á
    { 0x00E9, XKB_KEY_dead_acute, XKB_KEY_e }, // é
    { 0x00ED, XKB_KEY_dead_acute, XKB_KEY_i }, // í
    { 0x00F3, XKB_KEY_dead_acute, XKB_KEY_o }, // ó
    { 0x00FA, XKB_KEY_dead_acute, XKB_KEY_u }, // ú
    { 0x00C1, XKB_KEY_dead_acute, XKB_KEY_A }, // Á
    { 0x00C9, XKB_KEY_dead_acute, XKB_KEY_E }, // É
    { 0x00CD, XKB_KEY_dead_acute, XKB_KEY_I }, // Í
    { 0x00D3, XKB_KEY_dead_acute, XKB_KEY_O }, // Ó
    { 0x00DA, XKB_KEY_dead_acute, XKB_KEY_U }, // Ú
    { 0x00E0, XKB_KEY_dead_grave, XKB_KEY_a }, // à
    { 0x00E8, XKB_KEY_dead_grave, XKB_KEY_e }, // è
    { 0x00F1, XKB_KEY_dead_tilde, XKB_KEY_n }, // ñ
    { 0x00D1, XKB_KEY_dead_tilde, XKB_KEY_N }, // Ñ
    { 0x00FC, XKB_KEY_dead_diaeresis, XKB_KEY_u }, // ü
    { 0x00DC, XKB_KEY_dead_diaeresis, XKB_KEY_U }, // Ü
    { 0x00E2, XKB_KEY_dead_circumflex, XKB_KEY_a }, // â
    { 0x00EA, XKB_KEY_dead_circumflex, XKB_KEY_e }, // ê
    { 0x00EE, XKB_KEY_dead_circumflex, XKB_KEY_i }, // î
    { 0x00F4, XKB_KEY_dead_circumflex, XKB_KEY_o }, // ô
    { 0x00FB, XKB_KEY_dead_circumflex, XKB_KEY_u }, // û
};

static int decode_utf8(const char **p, uint32_t *out) {
    const unsigned char *s = (const unsigned char *)*p;
    if (!*s) return 0;
    if (s[0] < 0x80) { *out = s[0]; *p += 1; return 1; }
    if ((s[0] & 0xE0) == 0xC0 && s[1]) {
        *out = ((uint32_t)(s[0] & 0x1F) << 6) | (s[1] & 0x3F);
        *p += 2; return 1;
    }
    if ((s[0] & 0xF0) == 0xE0 && s[1] && s[2]) {
        *out = ((uint32_t)(s[0] & 0x0F) << 12) | ((uint32_t)(s[1] & 0x3F) << 6) | (s[2] & 0x3F);
        *p += 3; return 1;
    }
    if ((s[0] & 0xF8) == 0xF0 && s[1] && s[2] && s[3]) {
        *out = ((uint32_t)(s[0] & 0x07) << 18) | ((uint32_t)(s[1] & 0x3F) << 12)
             | ((uint32_t)(s[2] & 0x3F) << 6) | (s[3] & 0x3F);
        *p += 4; return 1;
    }
    *p += 1;
    return -1;
}

static int type_utf8(struct State *s, const char *text) {
    const char *p = text;
    uint32_t cp = 0;
    while (decode_utf8(&p, &cp) > 0) {
        xkb_keysym_t sym = (cp == '\n') ? XKB_KEY_Return :
                           (cp == '\t') ? XKB_KEY_Tab :
                           xkb_utf32_to_keysym(cp);
        if (tap_keysym(s, sym) == 0) {
            usleep(4000);
            continue;
        }
        int handled = 0;
        for (size_t i = 0; i < sizeof(dead_table) / sizeof(dead_table[0]); i++) {
            if (dead_table[i].cp == cp) {
                if (tap_keysym(s, dead_table[i].dead) == 0) {
                    usleep(4000);
                    if (tap_keysym(s, dead_table[i].base) == 0) {
                        handled = 1;
                        usleep(4000);
                        break;
                    }
                }
            }
        }
        if (!handled) return -1;
    }
    return 0;
}

static uint32_t parse_button(const char *name) {
    if (strcasecmp(name, "left") == 0) return BTN_LEFT;
    if (strcasecmp(name, "right") == 0) return BTN_RIGHT;
    if (strcasecmp(name, "middle") == 0) return BTN_MIDDLE;
    if (strcasecmp(name, "back") == 0 || strcasecmp(name, "side") == 0) return BTN_SIDE;
    if (strcasecmp(name, "forward") == 0 || strcasecmp(name, "extra") == 0) return BTN_EXTRA;
    if (strcasecmp(name, "task") == 0) return BTN_TASK;
    return (uint32_t)strtoul(name, NULL, 0);
}

static void reply_str(int fd, const char *msg) {
    size_t n = strlen(msg);
    size_t off = 0;
    while (off < n) {
        ssize_t w = write(fd, msg + off, n - off);
        if (w <= 0) break;
        off += (size_t)w;
    }
}

static void handle_line(struct State *s, int cfd, char *line) {
    size_t len = strlen(line);
    while (len > 0 && (line[len - 1] == '\n' || line[len - 1] == '\r')) line[--len] = '\0';
    if (len == 0) { reply_str(cfd, "OK\n"); return; }

    char *cmd = line;
    char *arg = strchr(line, ' ');
    if (arg) { *arg++ = '\0'; while (*arg == ' ') arg++; }
    else arg = "";

    if (strcmp(cmd, "ping") == 0 || strcmp(cmd, "sync") == 0) {
        wl_display_roundtrip(s->dpy);
        reply_str(cfd, "OK\n");
    } else if (strcmp(cmd, "layout") == 0) {
        char lay[64] = "", var[64] = "", opt[128] = "compose:ralt";
        int n = sscanf(arg, "%63s %63s %127s", lay, var, opt);
        if (n < 1) { reply_str(cfd, "ERR missing layout\n"); return; }
        if (strcmp(var, "-") == 0) var[0] = '\0';
        if (apply_layout(s, lay, var, opt) == 0) reply_str(cfd, "OK\n");
        else reply_str(cfd, "ERR failed to compile xkb layout\n");
    } else if (strcmp(cmd, "key_tap") == 0) {
        xkb_keysym_t sym = resolve_key_name(arg);
        if (sym == XKB_KEY_NoSymbol || tap_keysym(s, sym) != 0) {
            reply_str(cfd, "ERR unknown or unmapped key\n");
            return;
        }
        wl_display_roundtrip(s->dpy);
        reply_str(cfd, "OK\n");
    } else if (strcmp(cmd, "key_down") == 0) {
        if (key_state_cmd(s, arg, 1) != 0) { reply_str(cfd, "ERR unknown key\n"); return; }
        wl_display_roundtrip(s->dpy);
        reply_str(cfd, "OK\n");
    } else if (strcmp(cmd, "key_up") == 0) {
        if (key_state_cmd(s, arg, 0) != 0) { reply_str(cfd, "ERR unknown key\n"); return; }
        wl_display_roundtrip(s->dpy);
        reply_str(cfd, "OK\n");
    } else if (strcmp(cmd, "keycode") == 0) {
        unsigned int evdev = 0; int st = 0;
        if (sscanf(arg, "%u %d", &evdev, &st) != 2) { reply_str(cfd, "ERR bad keycode\n"); return; }
        raw_key(s, (xkb_keycode_t)(evdev + 8), st != 0);
        wl_display_roundtrip(s->dpy);
        reply_str(cfd, "OK\n");
    } else if (strcmp(cmd, "type_hex") == 0) {
        // Hex-encoded UTF-8 payload to avoid newline/quoting issues on the wire.
        size_t hlen = strlen(arg);
        if (hlen % 2 != 0) { reply_str(cfd, "ERR odd hex\n"); return; }
        char *buf = malloc(hlen / 2 + 1);
        if (!buf) { reply_str(cfd, "ERR oom\n"); return; }
        for (size_t i = 0; i < hlen / 2; i++) {
            unsigned int b = 0;
            sscanf(arg + 2 * i, "%2x", &b);
            buf[i] = (char)b;
        }
        buf[hlen / 2] = '\0';
        int rc = type_utf8(s, buf);
        free(buf);
        wl_display_roundtrip(s->dpy);
        reply_str(cfd, rc == 0 ? "OK\n" : "ERR unmapped character in layout\n");
    } else if (strcmp(cmd, "ptr_abs") == 0) {
        unsigned int x = 0, y = 0, w = 0, h = 0;
        if (sscanf(arg, "%u %u %u %u", &x, &y, &w, &h) != 4 || w == 0 || h == 0) {
            reply_str(cfd, "ERR bad ptr_abs\n");
            return;
        }
        zwlr_virtual_pointer_v1_motion_absolute(s->vp, now_ms(), x, y, w, h);
        zwlr_virtual_pointer_v1_frame(s->vp);
        wl_display_roundtrip(s->dpy);
        reply_str(cfd, "OK\n");
    } else if (strcmp(cmd, "ptr_rel") == 0) {
        double dx = 0, dy = 0;
        if (sscanf(arg, "%lf %lf", &dx, &dy) != 2) { reply_str(cfd, "ERR bad ptr_rel\n"); return; }
        zwlr_virtual_pointer_v1_motion(s->vp, now_ms(), wl_fixed_from_double(dx), wl_fixed_from_double(dy));
        zwlr_virtual_pointer_v1_frame(s->vp);
        wl_display_roundtrip(s->dpy);
        reply_str(cfd, "OK\n");
    } else if (strcmp(cmd, "ptr_btn") == 0) {
        char bname[32] = ""; int st = 0;
        if (sscanf(arg, "%31s %d", bname, &st) != 2) { reply_str(cfd, "ERR bad ptr_btn\n"); return; }
        uint32_t code = parse_button(bname);
        if (code == 0) { reply_str(cfd, "ERR unknown button\n"); return; }
        zwlr_virtual_pointer_v1_button(s->vp, now_ms(), code, st ? WL_POINTER_BUTTON_STATE_PRESSED : WL_POINTER_BUTTON_STATE_RELEASED);
        zwlr_virtual_pointer_v1_frame(s->vp);
        wl_display_roundtrip(s->dpy);
        reply_str(cfd, "OK\n");
    } else if (strcmp(cmd, "ptr_wheel") == 0) {
        char ax[16] = ""; int steps = 0; double val = 0.0;
        int n = sscanf(arg, "%15s %d %lf", ax, &steps, &val);
        if (n < 2) { reply_str(cfd, "ERR bad ptr_wheel\n"); return; }
        if (n < 3) val = steps * 15.0;
        uint32_t axis = (strcmp(ax, "horiz") == 0) ? WL_POINTER_AXIS_HORIZONTAL_SCROLL : WL_POINTER_AXIS_VERTICAL_SCROLL;
        zwlr_virtual_pointer_v1_axis_source(s->vp, WL_POINTER_AXIS_SOURCE_WHEEL);
        zwlr_virtual_pointer_v1_axis_discrete(s->vp, now_ms(), axis, wl_fixed_from_double(val), steps);
        zwlr_virtual_pointer_v1_frame(s->vp);
        wl_display_roundtrip(s->dpy);
        reply_str(cfd, "OK\n");
    } else if (strcmp(cmd, "ptr_smooth") == 0) {
        char ax[16] = ""; double val = 0.0; int stop = 0;
        int n = sscanf(arg, "%15s %lf %d", ax, &val, &stop);
        if (n < 2) { reply_str(cfd, "ERR bad ptr_smooth\n"); return; }
        uint32_t axis = (strcmp(ax, "horiz") == 0) ? WL_POINTER_AXIS_HORIZONTAL_SCROLL : WL_POINTER_AXIS_VERTICAL_SCROLL;
        if (val != 0.0) {
            zwlr_virtual_pointer_v1_axis_source(s->vp, WL_POINTER_AXIS_SOURCE_FINGER);
            zwlr_virtual_pointer_v1_axis(s->vp, now_ms(), axis, wl_fixed_from_double(val));
            zwlr_virtual_pointer_v1_frame(s->vp);
        }
        if (stop) {
            zwlr_virtual_pointer_v1_axis_source(s->vp, WL_POINTER_AXIS_SOURCE_FINGER);
            zwlr_virtual_pointer_v1_axis_stop(s->vp, now_ms(), axis);
            zwlr_virtual_pointer_v1_frame(s->vp);
        }
        wl_display_roundtrip(s->dpy);
        reply_str(cfd, "OK\n");
    } else {
        reply_str(cfd, "ERR unknown command\n");
    }
}

int main(int argc, char **argv) {
    const char *sock_path = NULL;
    const char *init_layout = "us";
    const char *init_variant = "";

    for (int i = 1; i < argc; i++) {
        if (strcmp(argv[i], "--sock") == 0 && i + 1 < argc) sock_path = argv[++i];
        else if (strcmp(argv[i], "--layout") == 0 && i + 1 < argc) init_layout = argv[++i];
        else if (strcmp(argv[i], "--variant") == 0 && i + 1 < argc) init_variant = argv[++i];
    }
    if (!sock_path) {
        fprintf(stderr, "usage: desk-input --sock PATH [--layout L] [--variant V]\n");
        return 2;
    }

    signal(SIGTERM, on_sig);
    signal(SIGINT, on_sig);
    signal(SIGPIPE, SIG_IGN);

    struct State s;
    memset(&s, 0, sizeof s);
    s.dpy = wl_display_connect(NULL);
    if (!s.dpy) { fprintf(stderr, "desk-input: wl_display_connect failed\n"); return 1; }

    s.reg = wl_display_get_registry(s.dpy);
    wl_registry_add_listener(s.reg, &reg_listener, &s);
    wl_display_roundtrip(s.dpy);

    if (!s.seat || !s.vk_mgr || !s.vp_mgr) {
        fprintf(stderr, "desk-input: missing seat/virtual_keyboard/virtual_pointer protocols\n");
        return 1;
    }

    s.xkb_ctx = xkb_context_new(XKB_CONTEXT_NO_FLAGS);
    s.vk = zwp_virtual_keyboard_manager_v1_create_virtual_keyboard(s.vk_mgr, s.seat);
    if (s.output) {
        s.vp = zwlr_virtual_pointer_manager_v1_create_virtual_pointer_with_output(s.vp_mgr, s.seat, s.output);
    } else {
        s.vp = zwlr_virtual_pointer_manager_v1_create_virtual_pointer(s.vp_mgr, s.seat);
    }
    if (!s.xkb_ctx || !s.vk || !s.vp) {
        fprintf(stderr, "desk-input: failed to create virtual devices\n");
        return 1;
    }
    if (apply_layout(&s, init_layout, init_variant, "compose:ralt") != 0) {
        fprintf(stderr, "desk-input: failed to apply initial layout %s(%s)\n", init_layout, init_variant);
        return 1;
    }

    int srv = socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0);
    if (srv < 0) { perror("desk-input: socket"); return 1; }
    struct sockaddr_un addr;
    memset(&addr, 0, sizeof addr);
    addr.sun_family = AF_UNIX;
    if (strlen(sock_path) >= sizeof addr.sun_path) {
        fprintf(stderr, "desk-input: socket path too long: %s\n", sock_path);
        return 1;
    }
    strcpy(addr.sun_path, sock_path);
    unlink(sock_path);
    if (bind(srv, (struct sockaddr *)&addr, sizeof addr) < 0) { perror("desk-input: bind"); return 1; }
    if (listen(srv, 16) < 0) { perror("desk-input: listen"); return 1; }

    int wl_fd = wl_display_get_fd(s.dpy);
    while (running) {
        wl_display_dispatch_pending(s.dpy);
        wl_display_flush(s.dpy);

        struct pollfd fds[2];
        fds[0].fd = srv;
        fds[0].events = POLLIN;
        fds[1].fd = wl_fd;
        fds[1].events = POLLIN;
        int r = poll(fds, 2, 200);
        if (r < 0) {
            if (errno == EINTR) continue;
            break;
        }
        if (fds[1].revents & (POLLERR | POLLHUP)) break;
        if (fds[1].revents & POLLIN) {
            if (wl_display_dispatch(s.dpy) < 0) break;
        }
        if (fds[0].revents & POLLIN) {
            int cfd = accept4(srv, NULL, NULL, SOCK_CLOEXEC);
            if (cfd >= 0) {
                FILE *fp = fdopen(cfd, "r");
                if (fp) {
                    char line[8192];
                    while (fgets(line, sizeof line, fp)) {
                        handle_line(&s, cfd, line);
                    }
                    fclose(fp);
                } else {
                    close(cfd);
                }
            }
        }
    }

    close(srv);
    unlink(sock_path);
    if (s.vp) zwlr_virtual_pointer_v1_destroy(s.vp);
    if (s.vk) zwp_virtual_keyboard_v1_destroy(s.vk);
    if (s.xkb_st) xkb_state_unref(s.xkb_st);
    if (s.keymap) xkb_keymap_unref(s.keymap);
    if (s.xkb_ctx) xkb_context_unref(s.xkb_ctx);
    wl_display_disconnect(s.dpy);
    return 0;
}
