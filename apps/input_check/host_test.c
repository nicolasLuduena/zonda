// Host-level tests for Linux keyboard and mouse input (run by host_tests.blood).
// Exercises Wayland callbacks over a socketpair and X11 pump_x11 over queued mock events,
// covering events a virtual-pointer compositor cannot synthesize (e.g. touchpad FINGER scroll).
#define _GNU_SOURCE
#include <linux/input-event-codes.h>
#undef EV_KEY
#include "shell_linux.c"
#include <sys/mman.h>
#include <sys/socket.h>

#define CHECK(x) do { if (!(x)) { fprintf(stderr, "    line %d: %s\n", __LINE__, #x); return false; } } while (0)

// --- Mock XCB queue for pump_x11 tests ---
static xcb_generic_event_t *g_x11_q[32];
static int g_x11_qh = 0, g_x11_qt = 0;

static void x11_q_reset(void) {
    while (g_x11_qh < g_x11_qt) free(g_x11_q[g_x11_qh++]);
    g_x11_qh = g_x11_qt = 0;
}
static void x11_q_push(const void *ev, size_t sz) {
    void *p = calloc(1, sz < 32 ? 32 : sz);
    memcpy(p, ev, sz);
    g_x11_q[g_x11_qt++] = (xcb_generic_event_t *)p;
}
xcb_generic_event_t *xcb_poll_for_event(xcb_connection_t *c) {
    (void)c;
    return g_x11_qh < g_x11_qt ? g_x11_q[g_x11_qh++] : NULL;
}
xcb_generic_event_t *xcb_poll_for_queued_event(xcb_connection_t *c) {
    (void)c;
    return g_x11_qh < g_x11_qt ? g_x11_q[g_x11_qh++] : NULL;
}

static void init_shell(LinuxShell *s) {
    memset(s, 0, sizeof(*s));
    pthread_mutex_init(&s->mu, NULL);
    s->mu_init = true;
    s->wake_fds[0] = -1;
    s->wake_fds[1] = -1;
    s->w_pt = 400u;
    s->h_pt = 360u;
    s->scale = 1.0f;
    s->ui_scale = 1.0f;
    s->wl_seat_ver = 5u;
    ui_shell_core_init(&s->core, true);
    s->xkb_ctx = xkb_context_new(XKB_CONTEXT_NO_FLAGS);
    setenv("LC_ALL", "en_US.UTF-8", 1);
    compose_open(s);
}

static void fini_shell(LinuxShell *s) {
    if (s->ti) { zwp_text_input_v3_destroy(s->ti); s->ti = NULL; }
    if (s->ti_mgr) { zwp_text_input_manager_v3_destroy(s->ti_mgr); s->ti_mgr = NULL; }
    if (s->cur_dev) { wp_cursor_shape_device_v1_destroy(s->cur_dev); s->cur_dev = NULL; }
    if (s->cur_mgr) { wp_cursor_shape_manager_v1_destroy(s->cur_mgr); s->cur_mgr = NULL; }
    if (s->wl_surf) { wl_surface_destroy(s->wl_surf); s->wl_surf = NULL; }
    if (s->wl_ptr) { wl_pointer_destroy(s->wl_ptr); s->wl_ptr = NULL; }
    if (s->wl_seat) { wl_seat_destroy(s->wl_seat); s->wl_seat = NULL; }
    if (s->wl_comp) { wl_compositor_destroy(s->wl_comp); s->wl_comp = NULL; }
    if (s->wl_reg) { wl_registry_destroy(s->wl_reg); s->wl_reg = NULL; }
    if (s->wl_dpy) { wl_display_disconnect(s->wl_dpy); s->wl_dpy = NULL; }
    compose_close(s);
    if (s->xkb_st) { xkb_state_unref(s->xkb_st); s->xkb_st = NULL; }
    if (s->xkb_map) { xkb_keymap_unref(s->xkb_map); s->xkb_map = NULL; }
    if (s->xkb_ctx) { xkb_context_unref(s->xkb_ctx); s->xkb_ctx = NULL; }
    if (s->mu_init) pthread_mutex_destroy(&s->mu);
}

static bool load_layout(LinuxShell *s, const char *layout, const char *variant, const char *options) {
    struct xkb_rule_names r = { .rules = "evdev", .model = "pc105", .layout = layout, .variant = variant, .options = options };
    struct xkb_keymap *map = xkb_keymap_new_from_names(s->xkb_ctx, &r, XKB_KEYMAP_COMPILE_NO_FLAGS);
    if (!map) return false;
    struct xkb_state *st = xkb_state_new(map);
    if (!st) { xkb_keymap_unref(map); return false; }
    compose_reset(s);
    if (s->xkb_st) xkb_state_unref(s->xkb_st);
    if (s->xkb_map) xkb_keymap_unref(s->xkb_map);
    s->xkb_map = map;
    s->xkb_st = st;
    return true;
}

static uint32_t mod_bit(struct xkb_keymap *map, const char *name) {
    xkb_mod_index_t idx = xkb_keymap_mod_get_index(map, name);
    return idx == XKB_MOD_INVALID ? 0u : (1u << idx);
}

// --- Test 1: Gap 1 (Wayland modifiers & Right/Middle buttons + kbd_leave reset) ---
static bool test_wayland_mods_and_buttons(void) {
    LinuxShell s;
    init_shell(&s);
    CHECK(load_layout(&s, "us", "", NULL));
    s.ptr_x = 120.0;
    s.ptr_y = 80.0;

    uint32_t ctrl = mod_bit(s.xkb_map, XKB_MOD_NAME_CTRL);
    uint32_t shift = mod_bit(s.xkb_map, XKB_MOD_NAME_SHIFT);
    uint32_t alt = mod_bit(s.xkb_map, XKB_MOD_NAME_ALT);

    kbd_mods(&s, NULL, 1, ctrl | shift, 0, 0, 0);
    ptr_button(&s, NULL, 2, 10, BTN_LEFT, WL_POINTER_BUTTON_STATE_PRESSED);
    ptr_button(&s, NULL, 3, 20, BTN_LEFT, WL_POINTER_BUTTON_STATE_RELEASED);

    kbd_mods(&s, NULL, 4, alt, 0, 0, 0);
    ptr_button(&s, NULL, 5, 30, BTN_RIGHT, WL_POINTER_BUTTON_STATE_PRESSED);
    ptr_button(&s, NULL, 6, 40, BTN_RIGHT, WL_POINTER_BUTTON_STATE_RELEASED);

    ptr_button(&s, NULL, 7, 50, BTN_MIDDLE, WL_POINTER_BUTTON_STATE_PRESSED);
    ptr_button(&s, NULL, 8, 60, BTN_MIDDLE, WL_POINTER_BUTTON_STATE_RELEASED);

    // kbd_leave must clear modifiers so subsequent pointer events carry 0 mods.
    kbd_leave(&s, NULL, 9, NULL);
    ptr_button(&s, NULL, 10, 70, BTN_LEFT, WL_POINTER_BUTTON_STATE_PRESSED);

    HostEvent ev[16];
    uint64_t n = drain_inbox(&s, ev, 16);
    CHECK(n == 9u);
    CHECK(ev[1].kind == EV_DOWN && ev[1].mods == (MOD_PRIMARY | MOD_SHIFT | (UI_BUTTON_LEFT << UI_BUTTON_SHIFT)));
    CHECK(ev[2].kind == EV_UP && ev[2].mods == (MOD_PRIMARY | MOD_SHIFT | (UI_BUTTON_LEFT << UI_BUTTON_SHIFT)));
    CHECK(ev[4].kind == EV_DOWN && ev[4].mods == (MOD_ALT | (UI_BUTTON_RIGHT << UI_BUTTON_SHIFT)));
    CHECK(ev[5].kind == EV_UP && ev[5].mods == (MOD_ALT | (UI_BUTTON_RIGHT << UI_BUTTON_SHIFT)));
    CHECK(ev[6].kind == EV_DOWN && ev[6].mods == (MOD_ALT | (UI_BUTTON_MIDDLE << UI_BUTTON_SHIFT)));
    CHECK(ev[7].kind == EV_UP && ev[7].mods == (MOD_ALT | (UI_BUTTON_MIDDLE << UI_BUTTON_SHIFT)));
    CHECK(ev[8].kind == EV_DOWN && ev[8].mods == (UI_BUTTON_LEFT << UI_BUTTON_SHIFT));
    fini_shell(&s);
    return true;
}

// --- Test 2: Gap 2 (Wayland horizontal + smooth touchpad diagonal scroll + phases + <v5) ---
static bool test_wayland_horizontal_and_smooth_scroll(void) {
    LinuxShell s;
    init_shell(&s);
    CHECK(load_layout(&s, "us", "", NULL));
    uint32_t ctrl = mod_bit(s.xkb_map, XKB_MOD_NAME_CTRL);
    uint32_t shift = mod_bit(s.xkb_map, XKB_MOD_NAME_SHIFT);

    // 1. Discrete horizontal scroll with axis_source arriving AFTER axis (as Hyprland sends).
    kbd_mods(&s, NULL, 1, ctrl, 0, 0, 0);
    HostEvent scratch[4];
    (void)drain_inbox(&s, scratch, 4);
    // libinput's detent is 15 units, not 10: axis_discrete says that it is one notch.
    ptr_axis(&s, NULL, 10, WL_POINTER_AXIS_HORIZONTAL_SCROLL, wl_fixed_from_double(15.0));
    ptr_discrete(&s, NULL, WL_POINTER_AXIS_HORIZONTAL_SCROLL, 1);
    ptr_source(&s, NULL, WL_POINTER_AXIS_SOURCE_WHEEL);
    ptr_frame(&s, NULL);

    HostEvent ev[8];
    CHECK(drain_inbox(&s, ev, 8) == 1u);
    CHECK(ev[0].kind == EV_SCROLL);
    CHECK(ev[0].a == clamp_fp16(-72.0) && ev[0].b == 0);
    CHECK(ev[0].mods == MOD_PRIMARY);

    // 2. Smooth touchpad diagonal scroll (FINGER): BEGAN -> CHANGED -> ENDED.
    kbd_mods(&s, NULL, 2, shift, 0, 0, 0);
    (void)drain_inbox(&s, scratch, 4);
    ptr_source(&s, NULL, WL_POINTER_AXIS_SOURCE_FINGER);
    ptr_axis(&s, NULL, 20, WL_POINTER_AXIS_HORIZONTAL_SCROLL, wl_fixed_from_double(12.5));
    ptr_axis(&s, NULL, 20, WL_POINTER_AXIS_VERTICAL_SCROLL, wl_fixed_from_double(-7.25));
    ptr_frame(&s, NULL);

    ptr_source(&s, NULL, WL_POINTER_AXIS_SOURCE_FINGER);
    ptr_axis(&s, NULL, 30, WL_POINTER_AXIS_HORIZONTAL_SCROLL, wl_fixed_from_double(3.0));
    ptr_frame(&s, NULL);

    ptr_source(&s, NULL, WL_POINTER_AXIS_SOURCE_FINGER);
    ptr_stop(&s, NULL, 40, WL_POINTER_AXIS_HORIZONTAL_SCROLL);
    ptr_stop(&s, NULL, 40, WL_POINTER_AXIS_VERTICAL_SCROLL);
    ptr_frame(&s, NULL);

    CHECK(drain_inbox(&s, ev, 8) == 3u);
    CHECK(ev[0].kind == EV_SCROLL && ev[0].a == clamp_fp16(-12.5) && ev[0].b == clamp_fp16(7.25));
    CHECK(ev[0].mods == (MOD_SHIFT | UI_WHEEL_PRECISE | (UI_WHEEL_PHASE_BEGAN << UI_WHEEL_PHASE_SHIFT)));
    CHECK(ev[1].kind == EV_SCROLL && ev[1].a == clamp_fp16(-3.0) && ev[1].b == 0);
    CHECK(ev[1].mods == (MOD_SHIFT | UI_WHEEL_PRECISE | (UI_WHEEL_PHASE_CHANGED << UI_WHEEL_PHASE_SHIFT)));
    CHECK(ev[2].kind == EV_SCROLL && ev[2].a == 0 && ev[2].b == 0);
    CHECK(ev[2].mods == (MOD_SHIFT | UI_WHEEL_PRECISE | (UI_WHEEL_PHASE_ENDED << UI_WHEEL_PHASE_SHIFT)));

    // 3. Subsequent frame without axis_source must NOT inherit stale axis_fine.
    kbd_mods(&s, NULL, 3, 0, 0, 0, 0);
    (void)drain_inbox(&s, scratch, 4);
    ptr_axis(&s, NULL, 50, WL_POINTER_AXIS_VERTICAL_SCROLL, wl_fixed_from_double(10.0));
    ptr_frame(&s, NULL);
    CHECK(drain_inbox(&s, ev, 8) == 1u);
    CHECK(ev[0].kind == EV_SCROLL && ev[0].b == clamp_fp16(-72.0) && (ev[0].mods & UI_WHEEL_PRECISE) == 0u);

    // 4. wl_seat < v5 emits directly in ptr_axis without waiting for ptr_frame.
    s.wl_seat_ver = 4u;
    ptr_axis(&s, NULL, 60, WL_POINTER_AXIS_HORIZONTAL_SCROLL, wl_fixed_from_double(-10.0));
    CHECK(drain_inbox(&s, ev, 8) == 1u);
    CHECK(ev[0].kind == EV_SCROLL && ev[0].a == clamp_fp16(72.0) && ev[0].b == 0);

    fini_shell(&s);
    return true;
}

// --- Test 2b: a wheel's notch is 72 pt, whole or in parts, on every version of wl_seat ---
static uint32_t bound_seat(uint32_t offered) {
    // A socket nobody answers on: libwayland keeps the version that the host asked for.
    int sv[2];
    if (socketpair(AF_UNIX, SOCK_STREAM, 0, sv) != 0) return 0u;
    LinuxShell s;
    init_shell(&s);
    s.wl_dpy = wl_display_connect_to_fd(sv[0]);
    s.wl_reg = wl_display_get_registry(s.wl_dpy);
    WaylandRegistry reg = { .shell = &s };
    reg_l.global(&reg, s.wl_reg, 1, wl_seat_interface.name, offered);
    uint32_t bound = s.wl_seat ? wl_seat_get_version(s.wl_seat) : 0u;
    if (bound != s.wl_seat_ver) bound = 0u;
    fini_shell(&s);
    close(sv[1]);
    return bound;
}

static bool test_wheel_notches(void) {
    CHECK(bound_seat(4u) == 4u && bound_seat(5u) == 5u && bound_seat(7u) == 7u);

    LinuxShell s;
    init_shell(&s);
    HostEvent ev[8];
#ifdef WL_POINTER_AXIS_VALUE120_SINCE_VERSION
    // axis_value120 comes from v8 on, and the host wants no newer seat.
    CHECK(bound_seat(8u) == 8u && bound_seat(10u) == 8u);
    s.wl_seat_ver = 8u;

    // Whole notches, both ways and on both axes, whatever the compositor's axis units are.
    const struct { uint32_t axis; double units; int32_t v120; double a, b; } turns[] = {
        { WL_POINTER_AXIS_VERTICAL_SCROLL, 15.0, 120, 0.0, -72.0 },
        { WL_POINTER_AXIS_VERTICAL_SCROLL, -10.0, -120, 0.0, 72.0 },
        { WL_POINTER_AXIS_HORIZONTAL_SCROLL, 10.0, 120, -72.0, 0.0 },
        { WL_POINTER_AXIS_HORIZONTAL_SCROLL, -15.0, -240, 144.0, 0.0 },
    };
    for (size_t i = 0; i < sizeof turns / sizeof turns[0]; i++) {
        ptr_l.axis_source(&s, NULL, WL_POINTER_AXIS_SOURCE_WHEEL);
        ptr_l.axis_value120(&s, NULL, turns[i].axis, turns[i].v120);
        ptr_l.axis(&s, NULL, 1, turns[i].axis, wl_fixed_from_double(turns[i].units));
        ptr_l.frame(&s, NULL);
        CHECK(drain_inbox(&s, ev, 8) == 1u);
        CHECK(ev[0].kind == EV_SCROLL && ev[0].mods == 0u);
        CHECK(ev[0].a == clamp_fp16(turns[i].a) && ev[0].b == clamp_fp16(turns[i].b));
    }

    // An eighth of a notch is 9 pt, and any split of a notch adds up to exactly 72 pt.
    for (int32_t part = 1; part <= 120; part++) {
        if (120 % part != 0) continue;
        int32_t sum = 0;
        for (int32_t at = 0; at < 120; at += part) {
            ptr_l.axis_value120(&s, NULL, WL_POINTER_AXIS_VERTICAL_SCROLL, part);
            ptr_l.axis(&s, NULL, 2, WL_POINTER_AXIS_VERTICAL_SCROLL, wl_fixed_from_double(part / 8.0));
            ptr_l.frame(&s, NULL);
            CHECK(drain_inbox(&s, ev, 8) == 1u);
            if (part == 15) CHECK(ev[0].b == clamp_fp16(-9.0));
            sum += ev[0].b;
        }
        CHECK(sum == clamp_fp16(-72.0));
    }

    // Two events of one frame add up. The next frame starts from nothing.
    ptr_l.axis_value120(&s, NULL, WL_POINTER_AXIS_VERTICAL_SCROLL, 60);
    ptr_l.axis_value120(&s, NULL, WL_POINTER_AXIS_VERTICAL_SCROLL, 60);
    ptr_l.frame(&s, NULL);
    ptr_l.frame(&s, NULL);
    CHECK(drain_inbox(&s, ev, 8) == 1u && ev[0].b == clamp_fp16(-72.0));

    // A finger moves the page by what it moved itself, even next to a value120.
    ptr_l.axis_source(&s, NULL, WL_POINTER_AXIS_SOURCE_FINGER);
    ptr_l.axis_value120(&s, NULL, WL_POINTER_AXIS_VERTICAL_SCROLL, 120);
    ptr_l.axis(&s, NULL, 3, WL_POINTER_AXIS_VERTICAL_SCROLL, wl_fixed_from_double(5.0));
    ptr_l.frame(&s, NULL);
    CHECK(drain_inbox(&s, ev, 8) == 1u);
    CHECK(ev[0].b == clamp_fp16(-5.0) && (ev[0].mods & UI_WHEEL_PRECISE) != 0u);

    // What a part of a notch left is gone when the wheel turns back, the pointer leaves, the mouse is
    // unplugged, or a finger scrolls: the next 1/120 is 9/16 pt, as the first one is.
    for (int how = 0; how < 5; how++) {
        int32_t turn = how == 0 ? 3 : -3; // leaves the most: 96/120 of a 1/16 pt
        ptr_l.axis_value120(&s, NULL, WL_POINTER_AXIS_VERTICAL_SCROLL, turn);
        ptr_l.axis_value120(&s, NULL, WL_POINTER_AXIS_HORIZONTAL_SCROLL, turn);
        ptr_l.frame(&s, NULL);
        if (how == 1) pointer_left(&s);
        else if (how == 2) { s.ptr_inside = false; release_wl_pointer(&s); }
        else if (how == 3) {
            ptr_l.axis_source(&s, NULL, WL_POINTER_AXIS_SOURCE_FINGER);
            ptr_l.axis(&s, NULL, 5, WL_POINTER_AXIS_VERTICAL_SCROLL, wl_fixed_from_double(5.0));
            ptr_l.frame(&s, NULL);
        } else if (how == 4) {
            ptr_l.axis_source(&s, NULL, WL_POINTER_AXIS_SOURCE_CONTINUOUS);
            ptr_l.axis_stop(&s, NULL, 5, WL_POINTER_AXIS_VERTICAL_SCROLL);
            ptr_l.frame(&s, NULL);
        }
        (void)drain_inbox(&s, ev, 8);
        ptr_l.axis_value120(&s, NULL, WL_POINTER_AXIS_VERTICAL_SCROLL, -1);
        ptr_l.axis_value120(&s, NULL, WL_POINTER_AXIS_HORIZONTAL_SCROLL, -1);
        ptr_l.frame(&s, NULL);
        CHECK(drain_inbox(&s, ev, 8) == 1u && ev[0].a == 9 && ev[0].b == 9);
        s.axis_rest_x = s.axis_rest_y = 0;
    }

    // Parts of one frame that cancel out are no turn, whatever the axis says.
    ptr_l.axis_value120(&s, NULL, WL_POINTER_AXIS_VERTICAL_SCROLL, 60);
    ptr_l.axis_value120(&s, NULL, WL_POINTER_AXIS_VERTICAL_SCROLL, -60);
    ptr_l.axis(&s, NULL, 6, WL_POINTER_AXIS_VERTICAL_SCROLL, wl_fixed_from_double(2.5));
    ptr_l.frame(&s, NULL);
    CHECK(drain_inbox(&s, ev, 8) == 0u);
#endif

    // However much one frame says, it ends at what an event can hold, and keeps its direction.
    for (int i = 0; i < 40000; i++) ptr_l.axis_discrete(&s, NULL, WL_POINTER_AXIS_VERTICAL_SCROLL, INT32_MAX);
    ptr_l.frame(&s, NULL);
    CHECK(drain_inbox(&s, ev, 8) == 1u && ev[0].b == clamp_fp16(-1e300));
    s.axis_rest_y = 0;

    // v5 to v7 count whole notches in axis_discrete. No whole one yet: the axis says how far.
    s.wl_seat_ver = 5u;
    ptr_l.axis_source(&s, NULL, WL_POINTER_AXIS_SOURCE_WHEEL);
    ptr_l.axis_discrete(&s, NULL, WL_POINTER_AXIS_VERTICAL_SCROLL, -2);
    ptr_l.axis(&s, NULL, 4, WL_POINTER_AXIS_VERTICAL_SCROLL, wl_fixed_from_double(-30.0));
    ptr_l.frame(&s, NULL);
    CHECK(drain_inbox(&s, ev, 8) == 1u && ev[0].b == clamp_fp16(144.0));
    ptr_l.axis_discrete(&s, NULL, WL_POINTER_AXIS_VERTICAL_SCROLL, 0);
    ptr_l.axis(&s, NULL, 7, WL_POINTER_AXIS_VERTICAL_SCROLL, wl_fixed_from_double(5.0));
    ptr_l.frame(&s, NULL);
    CHECK(drain_inbox(&s, ev, 8) == 1u && ev[0].b == clamp_fp16(-36.0));

    fini_shell(&s);
    return true;
}

// --- Test 3: Gap 3 (Dead keys & Compose on es, latam, us(intl) + NUL-less keymap) ---
static bool test_dead_keys_compose_and_nul_less_keymap(void) {
    LinuxShell s;
    init_shell(&s);
    HostEvent ev[16];

    // es: dead_acute(40) + a(30) -> á (0xE1), Shift+dead_acute + u -> ü (0xFC), dead_acute + Ctrl+s -> shortcut 's'
    CHECK(load_layout(&s, "es", "", "compose:rctrl"));
    uint32_t shift = mod_bit(s.xkb_map, XKB_MOD_NAME_SHIFT);
    uint32_t ctrl = mod_bit(s.xkb_map, XKB_MOD_NAME_CTRL);
    key_down(&s, 40 + 8);
    key_down(&s, KEY_A + 8);
    xkb_state_update_mask(s.xkb_st, shift, 0, 0, 0, 0, 0);
    key_down(&s, 40 + 8);
    xkb_state_update_mask(s.xkb_st, 0, 0, 0, 0, 0, 0);
    key_down(&s, KEY_U + 8);
    // Dead key cancelled by Ctrl+S
    key_down(&s, 40 + 8);
    xkb_state_update_mask(s.xkb_st, ctrl, 0, 0, 0, 0, 0);
    key_down(&s, KEY_S + 8);
    xkb_state_update_mask(s.xkb_st, 0, 0, 0, 0, 0, 0);
    CHECK(drain_inbox(&s, ev, 16) == 3u);
    CHECK(ev[0].kind == EV_TEXT && ev[0].b == 0x00E1); // á
    CHECK(ev[1].kind == EV_TEXT && ev[1].b == 0x00FC); // ü
    CHECK(ev[2].kind == EV_KEY && ev[2].a == 's' && ev[2].mods == MOD_PRIMARY);

    // latam: dead_acute(26) + a -> á; Multi_key(97) + '(12) + e -> é (0xE9)
    CHECK(load_layout(&s, "latam", "", "compose:rctrl"));
    key_down(&s, 26 + 8);
    key_down(&s, KEY_A + 8);
    key_down(&s, 97 + 8);
    key_down(&s, 12 + 8);
    key_down(&s, KEY_E + 8);
    CHECK(drain_inbox(&s, ev, 16) == 2u);
    CHECK(ev[0].kind == EV_TEXT && ev[0].b == 0x00E1);
    CHECK(ev[1].kind == EV_TEXT && ev[1].b == 0x00E9);

    // us(intl): dead_acute(40) + a -> á; Shift+dead_tilde(41) + n -> ñ (0xF1)
    CHECK(load_layout(&s, "us", "intl", "compose:rctrl"));
    shift = mod_bit(s.xkb_map, XKB_MOD_NAME_SHIFT);
    key_down(&s, 40 + 8);
    key_down(&s, KEY_A + 8);
    xkb_state_update_mask(s.xkb_st, shift, 0, 0, 0, 0, 0);
    key_down(&s, 41 + 8);
    xkb_state_update_mask(s.xkb_st, 0, 0, 0, 0, 0, 0);
    key_down(&s, KEY_N + 8);
    CHECK(drain_inbox(&s, ev, 16) == 2u);
    CHECK(ev[0].kind == EV_TEXT && ev[0].b == 0x00E1);
    CHECK(ev[1].kind == EV_TEXT && ev[1].b == 0x00F1);

    // Wayland keymap without trailing NUL (be502c8): accepted; interior NUL: rejected.
    char *kstr = xkb_keymap_get_as_string(s.xkb_map, XKB_KEYMAP_FORMAT_TEXT_V1);
    CHECK(kstr != NULL);
    size_t klen = strlen(kstr);
    struct xkb_keymap *no_nul = parse_keymap(s.xkb_ctx, kstr, klen);
    CHECK(no_nul != NULL);
    xkb_keymap_unref(no_nul);
    kstr[klen / 2] = '\0';
    CHECK(parse_keymap(s.xkb_ctx, kstr, klen) == NULL);
    free(kstr);

    fini_shell(&s);
    return true;
}

// --- Test 4: Gap 4 (Wayland text-input-v3 wire protocol & lifecycle over socketpair) ---
static bool drain_wl_ops(int peer, uint32_t obj_id, uint16_t *ops, int *n_ops, int cap) {
    uint32_t buf[256];
    ssize_t r = recv(peer, buf, sizeof(buf), MSG_DONTWAIT);
    if (r < 0 && (errno == EAGAIN || errno == EWOULDBLOCK)) return true;
    if (r <= 0 || (r % 4) != 0) return false;
    size_t words = (size_t)r / 4u;
    size_t i = 0;
    while (i + 2 <= words) {
        uint32_t id = buf[i];
        uint16_t op = (uint16_t)(buf[i + 1] & 0xFFFFu);
        uint16_t sz = (uint16_t)(buf[i + 1] >> 16);
        if (sz < 8 || (sz % 4) != 0 || i + sz / 4 > words) return false;
        if (id == obj_id && *n_ops < cap) ops[(*n_ops)++] = op;
        i += sz / 4;
    }
    return true;
}

static bool test_wayland_text_input_v3(void) {
#if !UI_LINUX_HAS_TEXT_INPUT
    return false;
#else
    CHECK((blood_ui_capabilities() & UI_CAP_IME) != 0uLL);
    int sv[2];
    CHECK(socketpair(AF_UNIX, SOCK_STREAM | SOCK_NONBLOCK, 0, sv) == 0);
    LinuxShell s;
    init_shell(&s);
    s.kind = UI_SURFACE_WAYLAND;
    s.wl_dpy = wl_display_connect_to_fd(sv[0]);
    CHECK(s.wl_dpy != NULL);
    s.wl_reg = wl_display_get_registry(s.wl_dpy);
    WaylandRegistry reg = { .shell = &s };
    reg_global(&reg, s.wl_reg, 1, wl_compositor_interface.name, 4);
    reg_global(&reg, s.wl_reg, 2, wl_seat_interface.name, 5);
    reg_global(&reg, s.wl_reg, 3, zwp_text_input_manager_v3_interface.name, 1);
    s.wl_surf = wl_compositor_create_surface(s.wl_comp);
    s.ti = zwp_text_input_manager_v3_get_text_input(s.ti_mgr, s.wl_seat);
    CHECK(s.wl_surf && s.ti);
    uint32_t ti_id = wl_proxy_get_id((struct wl_proxy *)s.ti);
    wl_display_flush(s.wl_dpy);
    uint16_t ops[16]; int n_ops = 0;
    CHECK(drain_wl_ops(sv[1], ti_id, ops, &n_ops, 16) && n_ops == 0);

    // Cursor activated BEFORE ti_enter: buffered, nothing sent yet.
    UiImeCursor c1 = { .x = 20.0f, .y = 30.0f, .w = 2.0f, .h = 18.0f, .active = 1u };
    CHECK(wayland_sync_ime_cursor(&s, c1) == 1u);
    n_ops = 0;
    CHECK(drain_wl_ops(sv[1], ti_id, ops, &n_ops, 16) && n_ops == 0);

    // ti_enter sends enable + set_cursor_rectangle + commit.
    ti_enter(&s, s.ti, s.wl_surf);
    n_ops = 0;
    CHECK(drain_wl_ops(sv[1], ti_id, ops, &n_ops, 16) && n_ops == 3);
    CHECK(ops[0] == ZWP_TEXT_INPUT_V3_ENABLE);
    CHECK(ops[1] == ZWP_TEXT_INPUT_V3_SET_CURSOR_RECTANGLE);
    CHECK(ops[2] == ZWP_TEXT_INPUT_V3_COMMIT);

    // Moving caret while already enabled sends ONLY set_cursor_rectangle + commit (no enable reset).
    UiImeCursor c2 = { .x = 45.0f, .y = 30.0f, .w = 2.0f, .h = 18.0f, .active = 1u };
    CHECK(wayland_sync_ime_cursor(&s, c2) == 1u);
    n_ops = 0;
    CHECK(drain_wl_ops(sv[1], ti_id, ops, &n_ops, 16) && n_ops == 2);
    CHECK(ops[0] == ZWP_TEXT_INPUT_V3_SET_CURSOR_RECTANGLE);
    CHECK(ops[1] == ZWP_TEXT_INPUT_V3_COMMIT);

    // Preedit -> Commit clears preedit BEFORE emitting UI_EV_COMMIT(UI_COMMIT_COMPOSED).
    ti_preedit(&s, s.ti, "\xE3\x81\xAB\xE3\x81\xBB\xE3\x82\x93", 3, 6);
    ti_done(&s, s.ti, 1u);
    HostEvent ev[8];
    CHECK(drain_inbox(&s, ev, 8) == 1u);
    CHECK(ev[0].kind == UI_EV_PREEDIT && ev[0].mods == 9u && ev[0].a == 3 && ev[0].b == 6);

    ti_commit(&s, s.ti, "\xE6\x97\xA5\xE6\x9C\xAC");
    ti_done(&s, s.ti, 2u);
    CHECK(drain_inbox(&s, ev, 8) == 2u);
    CHECK(ev[0].kind == UI_EV_PREEDIT && ev[0].mods == 0u);
    CHECK(ev[1].kind == UI_EV_COMMIT && ev[1].mods == UI_COMMIT_COMPOSED && ev[1].a == 6 && ev[1].b == 0x65E5);
    uint8_t out[32] = { 0 };
    CHECK(ui_ime_commit_queue_pop(&s.ime_commits, out, sizeof(out)) == 6u);
    CHECK(memcmp(out, "\xE6\x97\xA5\xE6\x9C\xAC", 6) == 0);

    // Preedit cancelled by empty done clears active preedit.
    ti_preedit(&s, s.ti, "\xE4\xB8\xAD\xE6\x96\x87", 0, 6);
    ti_done(&s, s.ti, 3u);
    CHECK(drain_inbox(&s, ev, 8) == 1u && ev[0].kind == UI_EV_PREEDIT && ev[0].mods == 6u);
    ti_done(&s, s.ti, 4u);
    CHECK(drain_inbox(&s, ev, 8) == 1u && ev[0].kind == UI_EV_PREEDIT && ev[0].mods == 0u);

    // Deactivating sends disable + commit.
    CHECK(wayland_sync_ime_cursor(&s, (UiImeCursor){ 0 }) == 1u);
    n_ops = 0;
    CHECK(drain_wl_ops(sv[1], ti_id, ops, &n_ops, 16) && n_ops == 2);
    CHECK(ops[0] == ZWP_TEXT_INPUT_V3_DISABLE);
    CHECK(ops[1] == ZWP_TEXT_INPUT_V3_COMMIT);

    // Headless set_ime_cursor returns 1.
    uint64_t hh = blood_ui_open(64, 64, NULL, 0, UI_WINDOW_HEADLESS_DAEMON | UI_WINDOW_SCALE_1X);
    CHECK(hh != 0uLL);
    CHECK(blood_ui_set_ime_cursor(hh, &c1, 1) == 1uLL);
    blood_ui_close(hh);

    fini_shell(&s);
    close(sv[1]);
    return true;
#endif
}

// --- Test 5: Gap 5 (Wayland KeyUp, drag outside window, hover-leave, cursor shapes) ---
static bool test_wayland_keyup_drag_leave_and_cursors(void) {
    int sv[2];
    CHECK(socketpair(AF_UNIX, SOCK_STREAM | SOCK_NONBLOCK, 0, sv) == 0);
    LinuxShell s;
    init_shell(&s);
    CHECK(load_layout(&s, "us", "", NULL));
    s.kind = UI_SURFACE_WAYLAND;
    s.wl_dpy = wl_display_connect_to_fd(sv[0]);
    s.wl_reg = wl_display_get_registry(s.wl_dpy);
    WaylandRegistry reg = { .shell = &s };
    reg_global(&reg, s.wl_reg, 1, wl_compositor_interface.name, 4);
    reg_global(&reg, s.wl_reg, 2, wl_seat_interface.name, 5);
    reg_global(&reg, s.wl_reg, 3, wp_cursor_shape_manager_v1_interface.name, 1);
    s.wl_surf = wl_compositor_create_surface(s.wl_comp);
    seat_caps(&s, s.wl_seat, WL_SEAT_CAPABILITY_POINTER);
    wl_display_flush(s.wl_dpy);
    uint8_t discard[512];
    (void)recv(sv[1], discard, sizeof(discard), MSG_DONTWAIT);

    // KeyUp while Shift is held reports unshifted lowercase 'a' + MOD_SHIFT; Space reports UI_KEY_SPACE; Shift release emits nothing.
    uint32_t shift = mod_bit(s.xkb_map, XKB_MOD_NAME_SHIFT);
    kbd_mods(&s, NULL, 1, shift, 0, 0, 0);
    HostEvent ev[16];
    (void)drain_inbox(&s, ev, 16);
    kbd_key(&s, NULL, 2, 10, KEY_A, WL_KEYBOARD_KEY_STATE_RELEASED);
    kbd_key(&s, NULL, 3, 20, KEY_SPACE, WL_KEYBOARD_KEY_STATE_RELEASED);
    kbd_key(&s, NULL, 4, 30, KEY_LEFTSHIFT, WL_KEYBOARD_KEY_STATE_RELEASED);
    CHECK(drain_inbox(&s, ev, 16) == 2u);
    CHECK(ev[0].kind == UI_EV_KEY_UP && ev[0].a == 'a' && ev[0].b == KEY_A && ev[0].mods == MOD_SHIFT);
    CHECK(ev[1].kind == UI_EV_KEY_UP && ev[1].a == UI_KEY_SPACE && ev[1].b == KEY_SPACE && ev[1].mods == MOD_SHIFT);
    kbd_mods(&s, NULL, 5, 0, 0, 0, 0);
    (void)drain_inbox(&s, ev, 16);

    // ptr_enter emits EV_MOVE; cursor shapes ResizeEW/ResizeNS succeed.
    ptr_enter(&s, s.wl_ptr, 10, s.wl_surf, wl_fixed_from_double(50.0), wl_fixed_from_double(60.0));
    CHECK(wayland_set_cursor(&s, UI_CURSOR_RESIZE_EW) == 1uLL);
    CHECK(wayland_set_cursor(&s, UI_CURSOR_RESIZE_NS) == 1uLL);
    CHECK(drain_inbox(&s, ev, 16) == 1u && ev[0].kind == EV_MOVE && ev[0].a == 50 * 16 && ev[0].b == 60 * 16);

    // Drag outside window: button down, motion to (-80, 60), release outside, then leave -> EV_MOVE(-1, -1).
    ptr_button(&s, s.wl_ptr, 11, 40, BTN_LEFT, WL_POINTER_BUTTON_STATE_PRESSED);
    ptr_motion(&s, s.wl_ptr, 50, wl_fixed_from_double(-80.0), wl_fixed_from_double(60.0));
    ptr_button(&s, s.wl_ptr, 12, 60, BTN_LEFT, WL_POINTER_BUTTON_STATE_RELEASED);
    ptr_leave(&s, s.wl_ptr, 13, s.wl_surf);
    CHECK(drain_inbox(&s, ev, 16) == 4u);
    CHECK(ev[0].kind == EV_DOWN && ev[0].a == 50 * 16 && ev[0].b == 60 * 16);
    CHECK(ev[1].kind == EV_MOVE && ev[1].a == -80 * 16 && ev[1].b == 60 * 16);
    CHECK(ev[2].kind == EV_UP && ev[2].a == -80 * 16 && ev[2].b == 60 * 16);
    CHECK(ev[3].kind == EV_MOVE && ev[3].a == -16 && ev[3].b == -16);

    // Hover leave without drag emits EV_MOVE(-1, -1).
    ptr_enter(&s, s.wl_ptr, 14, s.wl_surf, wl_fixed_from_double(10.0), wl_fixed_from_double(10.0));
    CHECK(drain_inbox(&s, ev, 16) == 1u && ev[0].kind == EV_MOVE && ev[0].a == 10 * 16 && ev[0].b == 10 * 16);
    ptr_leave(&s, s.wl_ptr, 15, s.wl_surf);
    CHECK(drain_inbox(&s, ev, 16) == 1u && ev[0].kind == EV_MOVE && ev[0].a == -16 && ev[0].b == -16);

    fini_shell(&s);
    close(sv[1]);
    return true;
}

// --- Test 6: X11 buttons, horizontal scroll, modifiers, KeyUp (non-repeat vs repeat), LeaveNotify ---
static bool test_x11_input_paths(void) {
    LinuxShell s;
    init_shell(&s);
    CHECK(load_layout(&s, "us", "", NULL));
    s.kind = UI_SURFACE_XCB;
    x11_q_reset();

    // Right press + Middle release with Ctrl+Shift
    xcb_button_press_event_t bpr = { .response_type = XCB_BUTTON_PRESS, .detail = 3, .event_x = 40, .event_y = 50, .state = XCB_MOD_MASK_CONTROL | XCB_MOD_MASK_SHIFT };
    xcb_button_release_event_t brm = { .response_type = XCB_BUTTON_RELEASE, .detail = 2, .event_x = 40, .event_y = 50, .state = XCB_MOD_MASK_1 };
    // Horizontal scroll left(6) & right(7) with Shift
    xcb_button_press_event_t hl = { .response_type = XCB_BUTTON_PRESS, .detail = 6, .event_x = 30, .event_y = 20, .state = XCB_MOD_MASK_SHIFT };
    xcb_button_press_event_t hr = { .response_type = XCB_BUTTON_PRESS, .detail = 7, .state = XCB_MOD_MASK_CONTROL };
    // Auto-repeat KeyRelease + KeyPress pair (same detail & time -> NO UI_EV_KEY_UP, press has MOD_REPEAT)
    xcb_key_release_event_t rep_rel = { .response_type = XCB_KEY_RELEASE, .detail = KEY_A + 8, .time = 500 };
    xcb_key_press_event_t rep_prs = { .response_type = XCB_KEY_PRESS, .detail = KEY_A + 8, .time = 500 };
    // Real KeyRelease -> emits UI_EV_KEY_UP
    xcb_key_release_event_t real_rel = { .response_type = XCB_KEY_RELEASE, .detail = KEY_A + 8, .time = 600, .state = XCB_MOD_MASK_SHIFT };
    // LeaveNotify with button held (no EV_MOVE) vs no button held (EV_MOVE(-1, -1))
    xcb_leave_notify_event_t leave_drag = { .response_type = XCB_LEAVE_NOTIFY, .mode = XCB_NOTIFY_MODE_NORMAL, .state = XCB_BUTTON_MASK_1 };
    xcb_leave_notify_event_t leave_hover = { .response_type = XCB_LEAVE_NOTIFY, .mode = XCB_NOTIFY_MODE_NORMAL, .state = XCB_MOD_MASK_CONTROL };

    x11_q_push(&bpr, sizeof(bpr));
    x11_q_push(&brm, sizeof(brm));
    x11_q_push(&hl, sizeof(hl));
    x11_q_push(&hr, sizeof(hr));
    x11_q_push(&rep_rel, sizeof(rep_rel));
    x11_q_push(&rep_prs, sizeof(rep_prs));
    x11_q_push(&real_rel, sizeof(real_rel));
    x11_q_push(&leave_drag, sizeof(leave_drag));
    x11_q_push(&leave_hover, sizeof(leave_hover));

    pump_x11(&s);
    HostEvent ev[16];
    uint64_t n = drain_inbox(&s, ev, 16);
    CHECK(n == 9u);
    CHECK(ev[0].kind == EV_DOWN && ev[0].mods == (MOD_PRIMARY | MOD_SHIFT | (UI_BUTTON_RIGHT << UI_BUTTON_SHIFT)));
    CHECK(ev[1].kind == EV_UP && ev[1].mods == (MOD_ALT | (UI_BUTTON_MIDDLE << UI_BUTTON_SHIFT)));
    // Each scroll says first where the pointer is.
    CHECK(ev[2].kind == EV_MOVE && ev[2].a == 30 * 16 && ev[2].b == 20 * 16 && ev[2].mods == MOD_SHIFT);
    CHECK(ev[3].kind == EV_SCROLL && ev[3].a == 72 * 16 && ev[3].b == 0 && ev[3].mods == MOD_SHIFT);
    CHECK(ev[4].kind == EV_MOVE && ev[4].a == 0 && ev[4].b == 0 && ev[4].mods == MOD_PRIMARY);
    CHECK(ev[5].kind == EV_SCROLL && ev[5].a == -72 * 16 && ev[5].b == 0 && ev[5].mods == MOD_PRIMARY);
    CHECK(ev[6].kind == EV_TEXT && ev[6].b == 'a' && (ev[6].mods & MOD_REPEAT) != 0u);
    CHECK(ev[7].kind == UI_EV_KEY_UP && ev[7].a == 'a' && ev[7].b == KEY_A + 8 && ev[7].mods == MOD_SHIFT);
    CHECK(ev[8].kind == EV_MOVE && ev[8].a == -16 && ev[8].b == -16 && ev[8].mods == MOD_PRIMARY);

    x11_q_reset();
    fini_shell(&s);
    return true;
}

int main(void) {
    struct { const char *name; bool (*fn)(void); } cases[] = {
        { "wayland_mods_and_buttons", test_wayland_mods_and_buttons },
        { "wayland_horizontal_and_smooth_scroll", test_wayland_horizontal_and_smooth_scroll },
        { "wheel_notches", test_wheel_notches },
        { "dead_keys_compose_and_nul_less_keymap", test_dead_keys_compose_and_nul_less_keymap },
        { "wayland_text_input_v3", test_wayland_text_input_v3 },
        { "wayland_keyup_drag_leave_and_cursors", test_wayland_keyup_drag_leave_and_cursors },
        { "x11_input_paths", test_x11_input_paths },
    };
    int failed = 0;
    for (size_t i = 0; i < sizeof(cases) / sizeof(cases[0]); i++) {
        bool ok = cases[i].fn();
        fprintf(stderr, "%s %s\n", ok ? "ok" : "FAILED", cases[i].name);
        if (!ok) failed++;
    }
    return failed ? 1 : 0;
}
