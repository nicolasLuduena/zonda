// Linux bidi sub-run splitting (pkg/ui/linux/bidi_linux.h): wraps portable UAX #9 in
// pkg/ui/ui_bidi.h and shares font-switch + multi-scalar emoji LTR isolation between
// text_linux.c and wgpu_linux.c so drawing and measurement stay identical without fixed caps.
#pragma once
#include "../ui_bidi.h"
#include "emoji_linux.h"

#define UI_BIDI_STACK_SUBRUNS 32u

typedef struct {
    uint32_t start;
    uint32_t len;
    uint32_t from;
    bool     is_rtl;
    void    *font;
} UiBidiSubRun;

typedef void *(*UiBidiPickFontFn)(void *ctx, uint32_t cp, uint32_t *out_from, FT_Face *out_ft);

static inline bool ui_bidi_push_subrun(
    UiBidiSubRun **subs, uint32_t *nsub, uint32_t *cap,
    UiBidiSubRun *stack_subs, UiBidiSubRun item
) {
    if (*nsub >= *cap) {
        uint32_t next_cap = (*cap < 32u) ? 64u : (*cap * 2u);
        UiBidiSubRun *grown;
        if (*subs == stack_subs) {
            grown = (UiBidiSubRun *)malloc((size_t)next_cap * sizeof(UiBidiSubRun));
            if (grown) memcpy(grown, *subs, (size_t)(*nsub) * sizeof(UiBidiSubRun));
        } else {
            grown = (UiBidiSubRun *)realloc(*subs, (size_t)next_cap * sizeof(UiBidiSubRun));
        }
        if (!grown) return false;
        *subs = grown;
        *cap = next_cap;
    }
    (*subs)[(*nsub)++] = item;
    return true;
}

// Splits a single directional UiBidiRun into script-covering font sub-runs and isolates full
// multi-scalar emoji sequences into LTR sub-runs so HarfBuzz emits emoji clusters in ascending
// order without duplicating ZWJ/skin-tone components under HB_DIRECTION_RTL.
// Returns sub-runs in logical order; caller emits them in reverse order when (r->level & 1u).
static inline uint32_t ui_bidi_split_subruns(
    UiEmoji *emoji, FT_Library ft,
    const uint8_t *s, const UiBidiRun *r, bool any_emoji,
    void *primary_font, uint32_t primary_from,
    UiBidiPickFontFn pick_font, void *pick_ctx,
    UiBidiSubRun *stack_subs, uint32_t stack_cap,
    UiBidiSubRun **out_subs
) {
    UiBidiSubRun *subs = stack_subs;
    uint32_t nsub = 0u;
    uint32_t cap = stack_cap;
    bool run_is_rtl = (r->level & 1u) != 0u;
    uint32_t r_end = r->start + r->len;

    void *cur_f = NULL;
    FT_Face cur_ft = NULL;
    uint32_t cur_from = primary_from;
    uint32_t seg_start = r->start;
    uint32_t p = r->start;
    while (p < r_end) {
        uint32_t espan = 0u;
        if (any_emoji && ui_emoji_starts(s, r_end, p)) {
            espan = ui_emoji_span(emoji, ft, s, r_end, p, false);
        }
        uint32_t next_p = r_end;
        uint32_t cp = ui_bidi_decode_utf8(s, r_end, p, &next_p);
        if (espan == 0u && any_emoji && ui_emoji_may_be(cp)) {
            uint32_t tmp_from = primary_from;
            FT_Face tmp_ft = NULL;
            (void)pick_font(pick_ctx, cp, &tmp_from, &tmp_ft);
            if (!tmp_ft || FT_Get_Char_Index(tmp_ft, cp) == 0u) {
                espan = ui_emoji_span(emoji, ft, s, r_end, p, true);
            }
        }
        if (espan > 0u) {
            if (p > seg_start) {
                void *emit_f = cur_f ? cur_f : primary_font;
                uint32_t emit_from = cur_f ? cur_from : primary_from;
                if (!ui_bidi_push_subrun(&subs, &nsub, &cap, stack_subs, (UiBidiSubRun){
                    .start = seg_start, .len = p - seg_start, .from = emit_from,
                    .is_rtl = run_is_rtl, .font = emit_f,
                })) break;
            }
            if (!ui_bidi_push_subrun(&subs, &nsub, &cap, stack_subs, (UiBidiSubRun){
                .start = p, .len = espan, .from = primary_from,
                .is_rtl = false, .font = primary_font,
            })) break;
            p += espan;
            seg_start = p;
            cur_f = NULL;
            cur_ft = NULL;
            cur_from = primary_from;
            continue;
        }
        uint8_t cls = ui_bidi_class(cp);
        if (cls != UI_BIDI_WS && cls != UI_BIDI_NSM && cls != UI_BIDI_BN && !ui_bidi_is_format_neutral(cp)) {
            uint32_t cand_from = primary_from;
            FT_Face cand_ft = NULL;
            void *cand_f = pick_font(pick_ctx, cp, &cand_from, &cand_ft);
            if (!cur_f) {
                cur_f = cand_f;
                cur_ft = cand_ft;
                cur_from = cand_from;
            } else if (cand_f != cur_f && (!cur_ft || FT_Get_Char_Index(cur_ft, cp) == 0u)) {
                if (ui_bidi_push_subrun(&subs, &nsub, &cap, stack_subs, (UiBidiSubRun){
                    .start = seg_start, .len = p - seg_start, .from = cur_from,
                    .is_rtl = run_is_rtl, .font = cur_f,
                })) {
                    seg_start = p;
                    cur_f = cand_f;
                    cur_ft = cand_ft;
                    cur_from = cand_from;
                }
            }
        }
        p = next_p;
    }
    if (!cur_f) { cur_f = primary_font; cur_from = primary_from; }
    if (seg_start < r_end) {
        (void)ui_bidi_push_subrun(&subs, &nsub, &cap, stack_subs, (UiBidiSubRun){
            .start = seg_start, .len = r_end - seg_start, .from = cur_from,
            .is_rtl = run_is_rtl, .font = cur_f,
        });
    }
    *out_subs = subs;
    return nsub;
}
