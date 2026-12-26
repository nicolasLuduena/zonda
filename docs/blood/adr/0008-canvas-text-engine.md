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
    it tries, how far it looks, nor how deep it calls itself. So `tools/fetch-harfbuzz` applies a small
    patch, `tools/fetch-harfbuzz.patch`, to the released source. It adds `hb_shape_within`, which is
    `hb_shape` with a limit: it counts steps through the font's and the text's data where that work
    happens, and once the limit is reached every function returns the normal way. Because steps in the
    data are counted and not instructions, the number is the same with every compiler. What HarfBuzz
    remembers from one text to the next is forgotten or paid for again, because a text would cost less the
    second time.
  - *Shape plans:* HarfBuzz reads the features of a font and sorts their lookups once for each script,
    language, direction and variation, and keeps that plan. Making one is counted, a kept one costs the same
    again, and one that was stopped half way is thrown away. A font keeps at most 256 plans that took
    2 million steps together. Any others are made, and paid for, each time.
  - *The patch also fixes two crashes* of 13.0.0: an overflow when Syriac text is stretched, and
    conditions nested without limit in `GSUB`, `GPOS` or `GDEF`.
  - *Budgets:* 1,000 million units for the shaping of a layer and as many for its outlines, and 4,000
    million for all layers of a frame, those already in a cache included. A unit is about a nanosecond,
    and a step of HarfBuzz costs 3. A refusal uses up the layer's budget, so the frame pays for it.
  - *Refusals are remembered* by the engine, so that playback doesn't try the same text again for every
    frame. It costs the frame the same as the first time.
  - *Emojis* are shaped and painted from the same budgets. Our font is trusted, but a text can ask for
    many large pictures, so `paint.blood` charges for every step and pixel. A picture that is kept costs a
    layer what painting it took.
  Every other limit has the same value and message as in Rust.
- **The bundled fonts are part of the program** (`#embed` in `bundled_fonts.c`), read from
  `crates/zonda-render/fonts`.
- **Emojis are painted in colour from a font of ours**, Noto Color Emoji 2.051 in its vector form
  (COLRv1), so they are sharp at any size and the same on every computer. HarfBuzz reads it and says
  what to paint (`hb_font_paint_glyph_or_fail`), `paint.blood` paints it with the rasterizer of the
  letters. It has what this font uses and no more; a test paints all of its glyphs.
  - `emoji.blood` says which characters are a picture (UTS #51, as in the chat). They are one in any
    font, a Project's too. U+FE0E asks for the plain sign; where no font of the text has one, the
    picture is drawn, not a box.
  - **Only this font is painted.** A Project's fonts are untrusted, and only their outlines are drawn.
  - It is opened for the first emoji. Other texts never touch it, and their bytes are as before.
  - An emoji takes from its text's colour only how opaque it is. It has a shadow and no outline. Karaoke
    lights it at once, and a line is as tall as without it.
  - A `TextEngine` keeps up to 32 MiB of painted emojis, because captions are drawn again for each frame.
- **No global state.** Rust keeps font bytes and a measuring engine in statics. Here whoever draws or
  measures owns a `TextEngine` and a `FontCache`.
- **`measure_text` also finds the box around the drawn glyphs** (`visual_bounds`), where Rust gave the
  layout box. The layout box is as wide as `max_width`, so layout diagnostics flagged short texts that
  were well inside the safe zone. This takes the same work from the frame's budget as drawing the text.
  When the text is too complex to draw, the bounds of its lines stand in.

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

- **Emojis**, painted for the first time: 1 to 1.5 ms at 100 pixels, 3 ms for flags with a coat of arms, 4 to
  10 ms at 300. Once kept, 0.1 ms and 1 ms. One in a word that grows is painted for each frame.

## Alternatives rejected

- *FreeType for the outlines:* HarfBuzz already has them. It is only worth adding if hinting is wanted
  back.
- *Porting `harfrust`, `skrifa` and `swash` too:* over 60,000 lines to end up where HarfBuzz is.
- *The Rust libraries behind a C interface:* equal to the pixel, but Cargo and 60 crates stay in the
  build for good. This is the way back if HarfBuzz fails us.
- *The HarfBuzz of the system:* every update of a user's machine could wrap a text elsewhere.
- *A newer HarfBuzz:* 15.2.0 has limits for much of this work and no longer crashes, but it draws real
  fonts differently: Hangul, Khmer, Hebrew and the Indic scripts, the order in which marks are attached,
  and `kerx`. When we move to it for other reasons, much of the patch can go.
- *Charging HarfBuzz's own `max_ops`:* it depends on the length of the text, real fonts rely on its exact
  value, a text that reaches it is left half shaped, and reading advances has no buffer to charge.
- *Counting from outside*, with clang calling us at every branch and `longjmp` to stop: the count depended
  on the compiler, Urdu took 2.6 times as long, stopping kept the font's memory for good, and our own
  callback for advances could not be stopped.
- *Emojis as bitmaps* (`NotoColorEmoji.ttf`): 136 pixels, too few for a post, and twice the size.
- *Fetching the emoji font like HarfBuzz:* it is 5.0 MB, 3.7 MB in the repository, and changes about
  once a year. Not worth a build that needs the network.
- *The text of `ui`:* it breaks lines at spaces only, uses the fonts of the system and knows only the
  simplest scripts.

## Consequences

- The tables and HarfBuzz must be updated together, and some texts will then wrap differently.
- Reference pictures with text in a bundled font need replacing. Small letters look slightly softer.
- Each program that draws text is 5.0 MB larger for the emoji font.
- The licences of HarfBuzz, `parley`, `zeno`, ICU4X's data and the fonts belong in the
  third-party notices.
- `bundled_fonts.c` has to point elsewhere when `crates/` goes away.
- An update of HarfBuzz has to carry the patch along. `tools/fetch-harfbuzz` stops when it no longer fits
  exactly. Drop the hunks that the new version has itself, and look for new loops over the font's
  data. Then run `hostile_fonts_tests.blood`, and compare the shaping of real fonts in many
  scripts with and without the patch.
- Checking a font's tables and preparing each lookup that is used is not counted, and happens once for each
  engine. It grows with the size of the file: about 0.2 s for a crafted one of 25 MB. Shape plans are
  counted, because there is one for each language.
- HarfBuzz has limits of its own: a glyph of over 200,000 points or `CFF` operations draws nothing or only in
  part, where Rust draws it as long as the budget allows. An outline of more than 4,194,304 pieces is
  refused. No font made for reading comes near.
- Only Linux builds HarfBuzz so far.
