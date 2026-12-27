// Portable UAX #9 bidirectional run splitting and visual L2 reordering for ui
// (pkg/ui/ui_bidi.h): mirrors pkg/ui/tokens/bidi.blood (P2/P3, W1-W7, N1-N2, I1-I2,
// L1, L2) so Linux (text_linux.c, wgpu_linux.c) and Windows (text_win.c) shape and
// measure right-to-left and mixed-direction runs identically to ui.bidi_offsets and
// kit.TextLayout. Pure LTR / ASCII text exits on an 8-byte scan with zero work.
#pragma once
#include <stdbool.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

enum {
    UI_BIDI_L   = 0u,
    UI_BIDI_R   = 1u,
    UI_BIDI_AL  = 2u,
    UI_BIDI_EN  = 3u,
    UI_BIDI_AN  = 4u,
    UI_BIDI_ES  = 5u,
    UI_BIDI_ET  = 6u,
    UI_BIDI_CS  = 7u,
    UI_BIDI_NSM = 8u,
    UI_BIDI_WS  = 9u,
    UI_BIDI_ON  = 10u,
    UI_BIDI_BN  = 11u,
    UI_BIDI_NONE = 0xFFu,
};

#define UI_BIDI_CLASS_MASK    0x7Fu
#define UI_BIDI_ORIG_L1_RESET 0x80u
#define UI_BIDI_STACK_SCALARS 512u
#define UI_BIDI_STACK_RUNS    64u

typedef struct {
    uint32_t start;
    uint32_t len;
    uint8_t  level;
} UiBidiRun;

static inline bool ui_bidi_is_strong(uint8_t cls) {
    return cls == UI_BIDI_L || cls == UI_BIDI_R || cls == UI_BIDI_AL;
}

static inline bool ui_bidi_is_an_prepend(uint32_t cp) {
    return (cp >= 0x0600u && cp <= 0x0605u) || cp == 0x06DDu ||
           cp == 0x0890u || cp == 0x0891u || cp == 0x08E2u;
}

static inline bool ui_bidi_is_isolate_fmt(uint32_t cp) {
    return cp >= 0x2066u && cp <= 0x2069u;
}

// Invisible directional / joiner format scalars that should never trigger font switches
// or render as .notdef boxes when absent from a font's cmap.
static inline bool ui_bidi_is_format_neutral(uint32_t cp) {
    return cp == 0x200Bu || cp == 0x200Cu || cp == 0x200Du ||
           cp == 0x200Eu || cp == 0x200Fu || cp == 0x2060u ||
           (cp >= 0x202Au && cp <= 0x202Eu) || ui_bidi_is_isolate_fmt(cp);
}

static inline uint32_t ui_bidi_decode_utf8(const uint8_t *s, uint32_t len, uint32_t pos, uint32_t *next_pos) {
    if (pos >= len) { *next_pos = len; return 0xFFFDu; }
    uint8_t b0 = s[pos];
    if (b0 < 0x80u) { *next_pos = pos + 1u; return (uint32_t)b0; }
    if (b0 >= 0xC2u && b0 <= 0xDFu && pos + 1u < len && (s[pos + 1u] & 0xC0u) == 0x80u) {
        *next_pos = pos + 2u;
        return ((uint32_t)(b0 & 0x1Fu) << 6) | (uint32_t)(s[pos + 1u] & 0x3Fu);
    }
    if (b0 >= 0xE0u && b0 <= 0xEFu && pos + 2u < len &&
        (s[pos + 1u] & 0xC0u) == 0x80u && (s[pos + 2u] & 0xC0u) == 0x80u) {
        uint8_t b1 = s[pos + 1u];
        if (!((b0 == 0xE0u && b1 < 0xA0u) || (b0 == 0xEDu && b1 >= 0xA0u))) {
            *next_pos = pos + 3u;
            return ((uint32_t)(b0 & 0x0Fu) << 12) | ((uint32_t)(b1 & 0x3Fu) << 6) |
                   (uint32_t)(s[pos + 2u] & 0x3Fu);
        }
    }
    if (b0 >= 0xF0u && b0 <= 0xF4u && pos + 3u < len &&
        (s[pos + 1u] & 0xC0u) == 0x80u && (s[pos + 2u] & 0xC0u) == 0x80u &&
        (s[pos + 3u] & 0xC0u) == 0x80u) {
        uint8_t b1 = s[pos + 1u];
        if (!((b0 == 0xF0u && b1 < 0x90u) || (b0 == 0xF4u && b1 > 0x8Fu))) {
            *next_pos = pos + 4u;
            return ((uint32_t)(b0 & 0x07u) << 18) | ((uint32_t)(b1 & 0x3Fu) << 12) |
                   ((uint32_t)(s[pos + 2u] & 0x3Fu) << 6) | (uint32_t)(s[pos + 3u] & 0x3Fu);
        }
    }
    *next_pos = pos + 1u;
    return 0xFFFDu;
}

// Advances up to max_bytes from start within [start, limit) on a UTF-8 scalar boundary,
// always advancing at least one scalar when start < limit.
static inline uint32_t ui_bidi_utf8_chunk_end(const uint8_t *s, uint32_t limit, uint32_t start, uint32_t max_bytes) {
    uint32_t end = start;
    while (end < limit) {
        uint32_t next_p = limit;
        (void)ui_bidi_decode_utf8(s, limit, end, &next_p);
        if (next_p <= end) next_p = end + 1u;
        if (end > start && next_p - start > max_bytes) break;
        end = next_p;
    }
    return end;
}

// Mirrors ui.tokens.bidi_class(cp) in pkg/ui/tokens/bidi.blood.
static inline uint8_t ui_bidi_class(uint32_t cp) {
    if (cp < 0x80u) {
        if ((cp >= 0x41u && cp <= 0x5Au) || (cp >= 0x61u && cp <= 0x7Au)) return UI_BIDI_L;
        if (cp >= 0x30u && cp <= 0x39u) return UI_BIDI_EN;
        if (cp == 0x20u || cp == 0x09u || cp == 0x0Cu) return UI_BIDI_WS;
        if (cp == 0x2Bu || cp == 0x2Du) return UI_BIDI_ES;
        if (cp == 0x23u || cp == 0x24u || cp == 0x25u) return UI_BIDI_ET;
        if (cp == 0x2Cu || cp == 0x2Eu || cp == 0x2Fu || cp == 0x3Au) return UI_BIDI_CS;
        if (cp <= 0x08u || (cp >= 0x0Eu && cp <= 0x1Bu) || cp == 0x7Fu) return UI_BIDI_BN;
        return UI_BIDI_ON;
    }
    if (cp <= 0x00FFu) {
        if (cp == 0x00A0u) return UI_BIDI_CS;
        if (cp == 0x00ADu || cp <= 0x0084u || (cp >= 0x0086u && cp <= 0x009Fu)) return UI_BIDI_BN;
        if (cp >= 0x00A2u && cp <= 0x00A5u) return UI_BIDI_ET;
        if (cp == 0x00B0u || cp == 0x00B1u) return UI_BIDI_ET;
        if (cp == 0x00B2u || cp == 0x00B3u || cp == 0x00B9u) return UI_BIDI_EN;
        if (cp == 0x00AAu || cp == 0x00B5u || cp == 0x00BAu ||
            (cp >= 0x00C0u && cp != 0x00D7u && cp != 0x00F7u)) return UI_BIDI_L;
        return UI_BIDI_ON;
    }
    if (cp >= 0x0300u && cp <= 0x036Fu) return UI_BIDI_NSM;
    if (cp >= 0x0590u && cp <= 0x05FFu) {
        if ((cp >= 0x0591u && cp <= 0x05BDu) || cp == 0x05BFu || cp == 0x05C1u || cp == 0x05C2u ||
            cp == 0x05C4u || cp == 0x05C5u || cp == 0x05C7u) return UI_BIDI_NSM;
        return UI_BIDI_R;
    }
    if (cp >= 0x0600u && cp <= 0x06FFu) {
        if (ui_bidi_is_an_prepend(cp) || (cp >= 0x0660u && cp <= 0x0669u) ||
            cp == 0x066Bu || cp == 0x066Cu) return UI_BIDI_AN;
        if (cp >= 0x06F0u && cp <= 0x06F9u) return UI_BIDI_EN;
        if (cp == 0x0609u || cp == 0x060Au || cp == 0x066Au) return UI_BIDI_ET;
        if (cp == 0x060Cu) return UI_BIDI_CS;
        if ((cp >= 0x0610u && cp <= 0x061Au) || (cp >= 0x064Bu && cp <= 0x065Fu) || cp == 0x0670u ||
            (cp >= 0x06D6u && cp <= 0x06DCu) || (cp >= 0x06DFu && cp <= 0x06E4u) ||
            cp == 0x06E7u || cp == 0x06E8u || (cp >= 0x06EAu && cp <= 0x06EDu)) return UI_BIDI_NSM;
        if (cp == 0x0606u || cp == 0x0607u || cp == 0x060Eu || cp == 0x060Fu ||
            cp == 0x06DEu || cp == 0x06E9u) return UI_BIDI_ON;
        return UI_BIDI_AL;
    }
    if (cp >= 0x0700u && cp <= 0x08FFu) {
        if (cp == 0x0711u || (cp >= 0x0730u && cp <= 0x074Au) ||
            (cp >= 0x07A6u && cp <= 0x07B0u) || (cp >= 0x07EBu && cp <= 0x07F3u) ||
            cp == 0x07FDu || (cp >= 0x0816u && cp <= 0x0819u) || (cp >= 0x081Bu && cp <= 0x0823u) ||
            (cp >= 0x0825u && cp <= 0x0827u) || (cp >= 0x0829u && cp <= 0x082Du) ||
            (cp >= 0x0859u && cp <= 0x085Bu) || (cp >= 0x0898u && cp <= 0x089Fu) ||
            (cp >= 0x08CAu && cp <= 0x08E1u) || cp >= 0x08E3u) return UI_BIDI_NSM;
        if (cp >= 0x07F6u && cp <= 0x07F9u) return UI_BIDI_ON;
        if (ui_bidi_is_an_prepend(cp)) return UI_BIDI_AN;
        if (cp <= 0x07BFu || cp >= 0x0860u) return UI_BIDI_AL;
        return UI_BIDI_R;
    }
    if ((cp >= 0x180Bu && cp <= 0x180Du) || cp == 0x180Fu || (cp >= 0x1DC0u && cp <= 0x1DFFu)) {
        return UI_BIDI_NSM;
    }
    if (cp >= 0x2000u && cp <= 0x20CFu) {
        if (cp <= 0x200Au || cp == 0x2028u || cp == 0x205Fu) return UI_BIDI_WS;
        if (cp == 0x200Bu || cp == 0x200Cu || cp == 0x200Du || cp == 0x2060u ||
            (cp >= 0x202Au && cp <= 0x202Eu)) return UI_BIDI_BN;
        if (cp == 0x200Eu) return UI_BIDI_L;
        if (cp == 0x200Fu) return UI_BIDI_R;
        if (cp >= 0x2066u && cp <= 0x2069u) return UI_BIDI_ON;
        if (cp == 0x202Fu || cp == 0x2044u) return UI_BIDI_CS;
        if (cp == 0x2030u || cp == 0x2031u || (cp >= 0x20A0u && cp <= 0x20CFu)) return UI_BIDI_ET;
        if (cp == 0x207Au || cp == 0x207Bu || cp == 0x208Au || cp == 0x208Bu) return UI_BIDI_ES;
        if (cp == 0x2070u || (cp >= 0x2074u && cp <= 0x2079u) ||
            (cp >= 0x2080u && cp <= 0x2089u)) return UI_BIDI_EN;
        return UI_BIDI_ON;
    }
    if (cp == 0x2212u) return UI_BIDI_ES;
    if (cp == 0x3000u) return UI_BIDI_WS;
    if (cp >= 0x20D0u && cp <= 0x20FFu) return UI_BIDI_NSM;
    if (cp >= 0xFB1Du && cp <= 0xFDFFu) {
        if (cp == 0xFB1Eu) return UI_BIDI_NSM;
        if (cp == 0xFB29u) return UI_BIDI_ES;
        if (cp == 0xFD3Eu || cp == 0xFD3Fu || (cp >= 0xFBC0u && cp <= 0xFBC2u)) return UI_BIDI_ON;
        if (cp <= 0xFB4Fu) return UI_BIDI_R;
        return UI_BIDI_AL;
    }
    if (cp >= 0xFE70u && cp <= 0xFEFEu) return UI_BIDI_AL;
    if (cp == 0xFEFFu) return UI_BIDI_BN;
    if ((cp >= 0xFE00u && cp <= 0xFE0Fu) || (cp >= 0xFE20u && cp <= 0xFE2Fu)) return UI_BIDI_NSM;
    if ((cp >= 0x10800u && cp <= 0x10FFFu) || (cp >= 0x1E800u && cp <= 0x1EFFFu)) {
        if (cp >= 0x1EE00u && cp <= 0x1EEFFu) return UI_BIDI_AL;
        return UI_BIDI_R;
    }
    if ((cp >= 0x2100u && cp <= 0x2BFFu) || (cp >= 0x3001u && cp <= 0x303Fu) ||
        (cp >= 0xFE10u && cp <= 0xFE6Fu) || (cp >= 0xFF01u && cp <= 0xFF0Fu) ||
        (cp >= 0xFF1Au && cp <= 0xFF20u) || (cp >= 0xFF3Bu && cp <= 0xFF40u) ||
        (cp >= 0xFF5Bu && cp <= 0xFF65u) || cp == 0xFFFDu ||
        (cp >= 0x1F000u && cp <= 0x1FAFFu)) return UI_BIDI_ON;
    if (cp == 0xE0001u || (cp >= 0xE0020u && cp <= 0xE007Fu)) return UI_BIDI_BN;
    if (cp >= 0xE0100u && cp <= 0xE01EFu) return UI_BIDI_NSM;
    return UI_BIDI_L;
}

// Fast check: every R, AL, and AN scalar is >= U+0590 (leading UTF-8 byte >= 0xD6).
static inline bool ui_bidi_has_rtl(const uint8_t *s, uint32_t len) {
    bool maybe = false;
    uint32_t i = 0u;
    if (len >= 8u) {
        for (; i <= len - 8u; i += 8u) {
            uint64_t chunk;
            memcpy(&chunk, s + i, 8u);
            if ((chunk & 0x8080808080808080uLL) == 0uLL) continue;
            for (uint32_t k = 0u; k < 8u; k++) {
                if (s[i + k] >= 0xD6u) { maybe = true; break; }
            }
            if (maybe) break;
        }
    }
    if (!maybe) {
        for (; i < len; i++) {
            if (s[i] >= 0xD6u) { maybe = true; break; }
        }
    }
    if (!maybe) return false;
    uint32_t p = 0u;
    while (p < len) {
        uint32_t next_p = len;
        uint32_t cp = ui_bidi_decode_utf8(s, len, p, &next_p);
        if (cp >= 0x0590u) {
            uint8_t cls = ui_bidi_class(cp);
            if (cls == UI_BIDI_R || cls == UI_BIDI_AL || cls == UI_BIDI_AN) return true;
        }
        p = next_p;
    }
    return false;
}

// UAX #9 P2/P3 paragraph base direction: true iff the first strong scalar is R or AL.
static inline bool ui_bidi_para_base_rtl(const uint8_t *s, uint32_t len) {
    uint32_t p = 0u;
    while (p < len) {
        uint32_t next_p = len;
        uint32_t cp = ui_bidi_decode_utf8(s, len, p, &next_p);
        uint8_t cls = ui_bidi_class(cp);
        if (cls == UI_BIDI_L) return false;
        if (cls == UI_BIDI_R || cls == UI_BIDI_AL) return true;
        p = next_p;
    }
    return false;
}

static inline void ui_bidi_resolve_levels(uint8_t *levels, uint32_t n, bool base_rtl) {
    if (n == 0u) return;
    uint8_t sos = base_rtl ? UI_BIDI_R : UI_BIDI_L;
    uint8_t eos = sos;
    uint8_t para_level = base_rtl ? 1u : 0u;

    // W1, W2, W3
    uint8_t prev_w1 = sos;
    uint8_t prev_strong_w2 = sos;
    for (uint32_t i = 0u; i < n; i++) {
        uint8_t packed = levels[i];
        uint8_t raw_cls = packed & UI_BIDI_CLASS_MASK;
        uint8_t flag = packed & UI_BIDI_ORIG_L1_RESET;
        if (raw_cls == UI_BIDI_BN) continue;
        uint8_t cls = (raw_cls == UI_BIDI_NSM) ? prev_w1 : raw_cls;
        prev_w1 = cls;
        if (ui_bidi_is_strong(cls)) {
            prev_strong_w2 = cls;
        } else if (cls == UI_BIDI_EN && prev_strong_w2 == UI_BIDI_AL) {
            cls = UI_BIDI_AN;
        }
        if (cls == UI_BIDI_AL) cls = UI_BIDI_R;
        levels[i] = cls | flag;
    }

    // W4
    uint8_t prev_w4 = UI_BIDI_NONE;
    for (uint32_t wi = 0u; wi < n; wi++) {
        uint8_t raw = levels[wi];
        uint8_t cls = raw & UI_BIDI_CLASS_MASK;
        if (cls == UI_BIDI_BN) continue;
        if (cls == UI_BIDI_ES || cls == UI_BIDI_CS) {
            uint8_t next_w4 = UI_BIDI_NONE;
            for (uint32_t nj = wi + 1u; nj < n; nj++) {
                uint8_t nc = levels[nj] & UI_BIDI_CLASS_MASK;
                if (nc != UI_BIDI_BN) { next_w4 = nc; break; }
            }
            if (cls == UI_BIDI_ES && prev_w4 == UI_BIDI_EN && next_w4 == UI_BIDI_EN) {
                levels[wi] = UI_BIDI_EN | (raw & UI_BIDI_ORIG_L1_RESET);
                cls = UI_BIDI_EN;
            } else if (cls == UI_BIDI_CS && prev_w4 == next_w4 &&
                       (prev_w4 == UI_BIDI_EN || prev_w4 == UI_BIDI_AN)) {
                levels[wi] = prev_w4 | (raw & UI_BIDI_ORIG_L1_RESET);
                cls = prev_w4;
            }
        }
        prev_w4 = cls;
    }

    // W5
    bool prev_is_en = false;
    for (uint32_t fi = 0u; fi < n; fi++) {
        uint8_t raw = levels[fi];
        uint8_t cls = raw & UI_BIDI_CLASS_MASK;
        if (cls == UI_BIDI_BN) continue;
        if (cls == UI_BIDI_EN) prev_is_en = true;
        else if (cls == UI_BIDI_ET && prev_is_en) levels[fi] = UI_BIDI_EN | (raw & UI_BIDI_ORIG_L1_RESET);
        else prev_is_en = false;
    }
    bool next_is_en = false;
    for (uint32_t bi = n; bi > 0u; ) {
        bi--;
        uint8_t raw = levels[bi];
        uint8_t cls = raw & UI_BIDI_CLASS_MASK;
        if (cls == UI_BIDI_BN) continue;
        if (cls == UI_BIDI_EN) next_is_en = true;
        else if (cls == UI_BIDI_ET && next_is_en) levels[bi] = UI_BIDI_EN | (raw & UI_BIDI_ORIG_L1_RESET);
        else next_is_en = false;
    }

    // W6, W7
    uint8_t prev_strong_w7 = sos;
    for (uint32_t si = 0u; si < n; si++) {
        uint8_t raw = levels[si];
        uint8_t cls = raw & UI_BIDI_CLASS_MASK;
        if (cls == UI_BIDI_ES || cls == UI_BIDI_ET || cls == UI_BIDI_CS) {
            levels[si] = UI_BIDI_ON | (raw & UI_BIDI_ORIG_L1_RESET);
        } else if (cls == UI_BIDI_L || cls == UI_BIDI_R) {
            prev_strong_w7 = cls;
        } else if (cls == UI_BIDI_EN && prev_strong_w7 == UI_BIDI_L) {
            levels[si] = UI_BIDI_L | (raw & UI_BIDI_ORIG_L1_RESET);
        }
    }

    // N1, N2
    uint8_t prev_dir = sos;
    uint32_t ni = 0u;
    while (ni < n) {
        uint8_t cls = levels[ni] & UI_BIDI_CLASS_MASK;
        if (cls == UI_BIDI_L) {
            prev_dir = UI_BIDI_L;
            ni++;
        } else if (cls == UI_BIDI_R || cls == UI_BIDI_EN || cls == UI_BIDI_AN) {
            prev_dir = UI_BIDI_R;
            ni++;
        } else {
            uint32_t nj = ni + 1u;
            while (nj < n) {
                uint8_t nc = levels[nj] & UI_BIDI_CLASS_MASK;
                if (nc == UI_BIDI_L || nc == UI_BIDI_R || nc == UI_BIDI_EN || nc == UI_BIDI_AN) break;
                nj++;
            }
            uint8_t next_dir = (nj < n)
                ? (((levels[nj] & UI_BIDI_CLASS_MASK) == UI_BIDI_L) ? UI_BIDI_L : UI_BIDI_R)
                : eos;
            uint8_t resolved = (prev_dir == next_dir) ? prev_dir : sos;
            for (uint32_t nk = ni; nk < nj; nk++) {
                uint8_t raw = levels[nk];
                if ((raw & UI_BIDI_CLASS_MASK) != UI_BIDI_BN) {
                    levels[nk] = resolved | (raw & UI_BIDI_ORIG_L1_RESET);
                }
            }
            ni = nj;
        }
    }

    // L1 trailing reset + I1/I2
    uint32_t l1_start = n;
    while (l1_start > 0u && (levels[l1_start - 1u] & UI_BIDI_ORIG_L1_RESET) != 0u) {
        l1_start--;
    }
    uint8_t prev_level = para_level;
    uint32_t ki = 0u;
    for (; ki < l1_start; ki++) {
        uint8_t cls = levels[ki] & UI_BIDI_CLASS_MASK;
        uint8_t lvl;
        if (cls == UI_BIDI_BN) {
            lvl = prev_level;
        } else if (!base_rtl) {
            if (cls == UI_BIDI_R) lvl = 1u;
            else if (cls == UI_BIDI_AN || cls == UI_BIDI_EN) lvl = 2u;
            else lvl = 0u;
        } else {
            if (cls == UI_BIDI_L || cls == UI_BIDI_EN || cls == UI_BIDI_AN) lvl = 2u;
            else lvl = 1u;
        }
        levels[ki] = lvl;
        prev_level = lvl;
    }
    for (; ki < n; ki++) levels[ki] = para_level;
}

static inline void ui_bidi_reorder_runs(UiBidiRun *runs, uint32_t n) {
    if (n <= 1u) return;
    uint8_t max_lvl = 0u, min_odd = 0xFFu;
    for (uint32_t i = 0u; i < n; i++) {
        if (runs[i].level > max_lvl) max_lvl = runs[i].level;
        if ((runs[i].level & 1u) != 0u && runs[i].level < min_odd) min_odd = runs[i].level;
    }
    if (min_odd > max_lvl) return;
    for (uint8_t lvl = max_lvl; ; lvl--) {
        uint32_t ri = 0u;
        while (ri < n) {
            if (runs[ri].level >= lvl) {
                uint32_t rj = ri + 1u;
                while (rj < n && runs[rj].level >= lvl) rj++;
                uint32_t a = ri, b = rj - 1u;
                while (a < b) {
                    UiBidiRun tmp = runs[a];
                    runs[a] = runs[b];
                    runs[b] = tmp;
                    a++;
                    b--;
                }
                ri = rj;
            } else {
                ri++;
            }
        }
        if (lvl == min_odd) break;
    }
}

// Splits s[0..len] into UAX #9 visual-order runs. When force_base is true, uses forced_base_rtl
// instead of P2/P3 detection (used for wrapped lines of a paragraph). Writes to stack_runs when
// possible; otherwise allocates *out_runs (caller frees *out_runs if *out_runs != stack_runs).
static inline uint32_t ui_bidi_visual_runs_with_base(
    const uint8_t *s, uint32_t len,
    bool force_base, bool forced_base_rtl,
    UiBidiRun *stack_runs, uint32_t stack_cap,
    UiBidiRun **out_runs
) {
    *out_runs = stack_runs;
    if (!s || len == 0u) return 0u;

    uint32_t stack_off[UI_BIDI_STACK_SCALARS + 1u];
    uint8_t  stack_lvl[UI_BIDI_STACK_SCALARS];
    uint32_t *offs = stack_off;
    uint8_t  *lvls = stack_lvl;
    uint32_t cap = UI_BIDI_STACK_SCALARS;
    bool heap_scratch = false;

    uint32_t count = 0u;
    uint8_t first_strong = 0u; // 0 none, 1 L, 2 R/AL
    uint32_t p = 0u;
    while (p < len) {
        if (count >= cap) {
            uint32_t next_cap = len > cap ? len : cap * 2u;
            if (next_cap > 0x3FFFFFFFu) break;
            uint32_t *new_offs = (uint32_t *)malloc((size_t)(next_cap + 1u) * sizeof(uint32_t));
            uint8_t  *new_lvls = (uint8_t *)malloc((size_t)next_cap * sizeof(uint8_t));
            if (!new_offs || !new_lvls) {
                free(new_offs);
                free(new_lvls);
                if (heap_scratch) { free(offs); free(lvls); }
                stack_runs[0] = (UiBidiRun){ .start = 0u, .len = len, .level = forced_base_rtl ? 1u : 0u };
                return 1u;
            }
            memcpy(new_offs, offs, (size_t)count * sizeof(uint32_t));
            memcpy(new_lvls, lvls, (size_t)count * sizeof(uint8_t));
            if (heap_scratch) { free(offs); free(lvls); }
            offs = new_offs;
            lvls = new_lvls;
            cap = next_cap;
            heap_scratch = true;
        }
        uint32_t next_p = len;
        uint32_t cp = ui_bidi_decode_utf8(s, len, p, &next_p);
        uint8_t cls = ui_bidi_class(cp);
        if (first_strong == 0u) {
            if (cls == UI_BIDI_L) first_strong = 1u;
            else if (cls == UI_BIDI_R || cls == UI_BIDI_AL) first_strong = 2u;
        }
        bool l1 = (cls == UI_BIDI_WS) || (cls == UI_BIDI_BN) || ui_bidi_is_isolate_fmt(cp);
        offs[count] = p;
        lvls[count] = l1 ? (uint8_t)(cls | UI_BIDI_ORIG_L1_RESET) : cls;
        count++;
        p = next_p;
    }
    offs[count] = len;

    bool base_rtl = force_base ? forced_base_rtl : (first_strong == 2u);
    ui_bidi_resolve_levels(lvls, count, base_rtl);

    uint32_t nruns = 0u;
    for (uint32_t i = 0u; i < count; ) {
        uint8_t lvl = lvls[i];
        uint32_t j = i + 1u;
        while (j < count && lvls[j] == lvl) j++;
        nruns++;
        i = j;
    }

    UiBidiRun *runs = stack_runs;
    if (nruns > stack_cap) {
        runs = (UiBidiRun *)malloc((size_t)nruns * sizeof(UiBidiRun));
        if (!runs) {
            if (heap_scratch) { free(offs); free(lvls); }
            stack_runs[0] = (UiBidiRun){ .start = 0u, .len = len, .level = base_rtl ? 1u : 0u };
            return 1u;
        }
        *out_runs = runs;
    }

    uint32_t ri = 0u;
    for (uint32_t i = 0u; i < count; ) {
        uint8_t lvl = lvls[i];
        uint32_t j = i + 1u;
        while (j < count && lvls[j] == lvl) j++;
        runs[ri++] = (UiBidiRun){
            .start = offs[i],
            .len = offs[j] - offs[i],
            .level = lvl,
        };
        i = j;
    }

    if (heap_scratch) { free(offs); free(lvls); }
    ui_bidi_reorder_runs(runs, nruns);
    return nruns;
}

static inline uint32_t ui_bidi_visual_runs(
    const uint8_t *s, uint32_t len,
    UiBidiRun *stack_runs, uint32_t stack_cap,
    UiBidiRun **out_runs
) {
    return ui_bidi_visual_runs_with_base(s, len, false, false, stack_runs, stack_cap, out_runs);
}
