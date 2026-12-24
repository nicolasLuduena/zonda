# 0008. HarfBuzz shapes canvas text; the layout rules are ours, in Blood

## Context

Rust lays canvas text out with `parley` and draws its glyphs with `swash`. Neither exists in Blood.
Text that wraps differently changes a user's picture. So line breaks are identical to Rust in every
case, glyphs sit well under a pixel from where Rust puts them, and small differences at the edges of
letters are accepted, with new reference pictures.

## Decision

`apps/text` replaces `text.rs`, `fonts.rs` and `outline_cost.rs` of `zonda-render`.

- **HarfBuzz**, called straight from Blood, turns characters into glyphs and gives their outlines.
  Rust's `harfrust` is a port of it.
- **Its version is pinned at 13.0.0**, the one that `harfrust` 0.12 is a port of. With 14.6 some texts
  wrap elsewhere: it applies a font's contextual forms to Hangul, for one. `tools/fetch-harfbuzz`
  builds it once per machine from the released source, checked by its hash, with the pinned
  toolchain, and `tools/blood` runs that when needed.
- **It is linked statically and under other names** (`zonda_hb_…`). `ui` links the HarfBuzz of the
  system, which has whatever version it has, and a program can hold both.
- **Everything `parley` decides is ported to Blood**: where a line may break and does, right-to-left
  order, which font draws which character, line heights, alignment.
- **The Unicode tables are generated** from the ICU4X data that Rust uses (`parity/run --unicode`), so
  an update of either is a visible diff.
- **Thai, Lao, Khmer and Burmese break only at spaces**, as in the Rust daemon, which writes the
  exports. The Rust app loads the ICU library of the machine when it has one, and then breaks these
  scripts between words on the canvas. By its source, it can show a text one way and export it
  another. Here both are the same.
- **The rasterizer is a port of `zeno`**, which draws the same bytes for the same outline.
- **No hinting.** Rust moves the outlines of the bundled fonts, and only those, onto whole pixels.
  We draw them as designed, so no font ever runs a program of its own.
- **Hostile fonts are refused by counted work**, never by time, so a machine draws the same texts
  however busy it is.
  - *Outlines:* `outline_cost.blood` charges what Rust's reader would do for each glyph, although
    HarfBuzz mostly does less, and more than Rust for changes that are packed one by one.
    `raster.blood` charges for every cell that a line passes, which Rust doesn't.
  - *Shaping:* HarfBuzz limits how long a text gets and how often rules change it, but not how many rules
    it tries, nor how deep it calls itself. So `tools/fetch-harfbuzz` has clang call `shape_limit.c`
    at every branch of the functions that apply a font's rules. That counts what HarfBuzz really does
    without a change to its source, and leaves it when the budget or the stack runs out. What
    HarfBuzz remembers from one text to the next is off, forgotten or not counted, because a text would
    cost less the second time.
  - *Budgets:* 1,000 million units for the shaping of a layer and as many for its outlines, and 4,000
    million for all layers of a frame, those already in a cache included. A unit is about a nanosecond.
  Every other limit has the same value and message as in Rust.
- **The bundled fonts are part of the program** (`#embed` in `bundled_fonts.c`), read from
  `crates/zonda-render/fonts`.
- **No global state.** Rust keeps font bytes and a measuring engine in statics. Here whoever draws or
  measures owns a `TextEngine` and a `FontCache`.

## Evidence

`apps/text/parity/run` compares both programs, compiling the frozen `text.rs` itself, so nothing about
Rust is copied.

| Texts | Lines | Glyphs |
|---|---|---|
| 828 written cases | 5,874 | 100,764 |
| All 19 texts and captions of the harness's picture projects, captions as plain text | 51 | 807 |
| 2,004 made-up texts in 12 scripts, bundled fonts | 7,000 | 87,730 |
| 2,004 more, in Noto fonts that have those scripts (`glyf` and `CFF`) | 7,485 | 86,514 |
| 40,000 made-up texts that mix everything | 144,025 | 1,352,096 |

- **Layout:** line breaks, glyphs, fonts, measured sizes and every position are equal to the bit, and
  so are the fonts reported as replaced.
- **Pixels where Rust doesn't hint:** 0.4 to 0.7 of 255 apart on average over the pixels drawn, at most
  18 in Liberation. In Noto it is at most 20, but up to 47 at a few edges of Han, kana and Hangul glyphs.
  The likely cause, not proven: Rust rounds outlines to 1/64 of a pixel and HarfBuzz doesn't.
- **Pixels in the bundled fonts:** 10 to 26 of 255 on average and up to 255, because Rust hints them.
  The same texts in the same fonts under another name, which Rust doesn't hint, are in the line above.
- **Pills, shadows and outlines of captions:** 500 made-up uses are equal to the byte.
- **Speed**, layout and picture: a caption takes 0.12 ms (Rust 0.29), a page of 2,400 characters 1.1 ms
  (Rust 2.6).

`tools/blood test apps/text` checks 119 of the written cases against stored answers, without the Rust
toolchain.

## Alternatives rejected

- *FreeType for the outlines:* HarfBuzz already has them. It is only worth adding if hinting is wanted
  back.
- *Porting `harfrust`, `skrifa` and `swash` too:* over 60,000 lines to end up where HarfBuzz is.
- *The Rust libraries behind a C interface:* equal to the pixel, but Cargo and 60 crates stay in the
  build for good. This is the way back if HarfBuzz fails us.
- *The HarfBuzz of the system:* every update of a user's machine could wrap a text elsewhere.
- *The text of `ui`:* it breaks lines at spaces only, uses the fonts of the system and knows only the
  simplest scripts.

## Consequences

- The tables and HarfBuzz must be updated together, and some texts will then wrap differently.
- Reference pictures with text in a bundled font need replacing. Small letters look slightly softer.
- The licences of HarfBuzz, `parley`, `zeno`, ICU4X's data and the Liberation fonts belong in the
  third-party notices.
- `bundled_fonts.c` has to point elsewhere when `crates/` goes away.
- A new version of HarfBuzz may name its functions differently. `COUNTED` in `tools/fetch-harfbuzz` has
  to follow; the tests in `hostile_fonts_tests.blood` fail when it doesn't.
- Another clang may count some branches differently, so two builds can disagree about a font right at
  the limit. The heaviest of 692 real fonts gets to a quarter of it with a layer full of text.
- HarfBuzz has limits of its own: a glyph of over 200,000 points or `CFF` operations draws nothing or only in
  part, where Rust draws it as long as the budget allows. An outline of more than 4,194,304 pieces is
  refused. No font made for reading comes near.
- Only Linux builds HarfBuzz so far.
