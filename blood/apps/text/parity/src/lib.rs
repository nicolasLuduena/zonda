//! Rust's text engine with its insides showing.
//!
//! `zonda-render` keeps its layouts private, so this compiles its own source files a second time
//! and adds [`text::probe`] inside the module that can see them. Nothing is copied: a change to
//! `crates/` changes the answers here.
#![allow(dead_code, unused_imports, clippy::all)]

#[path = "../../../../../crates/zonda-render/src/error.rs"]
mod error;
#[path = "../../../../../crates/zonda-render/src/file_stamp.rs"]
mod file_stamp;
#[path = "../../../../../crates/zonda-render/src/fonts.rs"]
mod fonts;
#[path = "../../../../../crates/zonda-render/src/outline_cost.rs"]
mod outline_cost;

pub mod cases;

pub fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x100_0000_01b3)
    })
}

mod text {
    include!("../../../../../crates/zonda-render/src/text.rs");

    pub mod probe {
        use super::*;

        pub struct Glyph {
            pub id: u32,
            pub x: f32,
            pub y: f32,
        }

        /// A stretch of one line in one font, in the order it is drawn.
        pub struct Run {
            /// [`crate::fnv`] of the font's bytes, so both programs can name the same file.
            pub font: String,
            pub size: f32,
            pub glyphs: Vec<Glyph>,
        }

        pub struct Line {
            pub start: usize,
            pub end: usize,
            pub baseline: f32,
            pub offset: f32,
            pub advance: f32,
            pub hanging: f32,
            pub runs: Vec<Run>,
        }

        pub struct Answer {
            pub width: f32,
            pub height: f32,
            pub lines: Vec<Line>,
        }

        /// What `prepare_single_text_layer` uploads.
        pub struct Picture {
            pub width: u32,
            pub height: u32,
            pub offset_x: f32,
            pub offset_y: f32,
            pub rgba8: Vec<u8>,
        }

        pub struct Engine {
            engine: TextEngine,
            names: HashMap<u64, String>,
        }

        impl Engine {
            pub fn new(fonts: &crate::ProjectFonts) -> Self {
                Self {
                    engine: TextEngine::with_project_fonts(fonts.clone()),
                    names: HashMap::new(),
                }
            }

            /// Lays `layer` out and measures it, as `measure_text` does.
            pub fn layout(&mut self, layer: &EvaluatedTextLayer) -> Result<Answer, String> {
                let (layout, _) = self
                    .engine
                    .shape_layout_inner(layer)
                    .map_err(|e| e.to_string())?;
                let [width, height] = compute_text_layout_bounds(&layout, layer.style.max_width);
                let mut lines = Vec::new();
                for line in layout.lines() {
                    let metrics = line.metrics();
                    let range = line.text_range();
                    let mut runs = Vec::new();
                    for item in line.items() {
                        let PositionedLayoutItem::GlyphRun(glyph_run) = item else {
                            continue;
                        };
                        let font = glyph_run.run().font();
                        let name = self
                            .names
                            .entry(font.data.id())
                            .or_insert_with(|| format!("{:016x}", crate::fnv(font.data.as_ref())));
                        runs.push(Run {
                            font: name.clone(),
                            size: glyph_run.run().font_size(),
                            glyphs: glyph_run
                                .positioned_glyphs()
                                .map(|g| Glyph {
                                    id: g.id,
                                    x: g.x,
                                    y: g.y,
                                })
                                .collect(),
                        });
                    }
                    lines.push(Line {
                        start: range.start,
                        end: range.end,
                        baseline: metrics.baseline,
                        offset: metrics.offset,
                        advance: metrics.advance,
                        hanging: metrics.hanging_advance,
                        runs,
                    });
                }
                Ok(Answer {
                    width,
                    height,
                    lines,
                })
            }

            pub fn picture(
                &mut self,
                layer: &EvaluatedTextLayer,
            ) -> Result<Option<Picture>, String> {
                let raster = self
                    .engine
                    .rasterize_text_layer(layer, MAX_TEXT_TEXTURE_DIMENSION)
                    .map_err(|e| e.to_string())?;
                Ok(raster.map(|r| Picture {
                    width: r.width,
                    height: r.height,
                    offset_x: r.offset_x,
                    offset_y: r.offset_y,
                    rgba8: r.rgba8,
                }))
            }
        }

        /// The pictures of `effects` in main.blood: 500 made-up uses of what captions draw around
        /// their letters, on pixels that already hold something.
        pub fn effects() -> Vec<u8> {
            let mut r = crate::Random(77);
            let mut out = Vec::new();
            for round in 0..500 {
                let (w, h) = (16 + r.below(48), 8 + r.below(40));
                let mut rgba8: Vec<u8> = (0..w * h * 4).map(|_| r.below(256) as u8).collect();
                if round % 3 == 0 {
                    rgba8.fill(0);
                }
                let mask: Vec<u8> = (0..w * h)
                    .map(|_| {
                        if r.below(5) == 0 {
                            r.below(256) as u8
                        } else {
                            0
                        }
                    })
                    .collect();
                let mut byte = || r.below(256) as u8;
                let color = [byte(), byte(), byte(), byte()];
                let straight = ColorRgba::from_u8(color[0], color[1], color[2], color[3]);
                let mut quarters =
                    |from: i32, count: usize| (from + r.below(count) as i32) as f32 / 4.0;
                match round % 4 {
                    0 | 1 => {
                        let radius = quarters(-8, 100);
                        let mut side = |from: i32, count: usize| from + r.below(count) as i32;
                        let (x, y) = (side(-20, 60), side(-20, 50));
                        let rect = [x, y, x + side(-2, 60), y + side(-2, 50)];
                        draw_rounded_rect_over(&mut rgba8, w, h, rect, radius, color);
                    }
                    2 => {
                        let shadow = CaptionShadowStyle {
                            offset_x: quarters(-60, 121),
                            offset_y: quarters(-60, 121),
                            blur_px: quarters(0, 140),
                            color: straight,
                        };
                        composite_drop_shadow(&mut rgba8, &mask, w, h, shadow);
                    }
                    _ => {
                        let outline = CaptionOutlineStyle {
                            width_px: quarters(0, 40),
                            color: straight,
                        };
                        composite_glyph_outline(&mut rgba8, &mask, w, h, outline);
                    }
                }
                out.extend(rgba8);
            }
            out
        }
    }
}

/// xorshift64*: small, and the same everywhere.
pub struct Random(pub u64);

impl Random {
    pub fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 33) as usize % n
    }

    pub fn pick<'a, T>(&mut self, of: &'a [T]) -> &'a T {
        &of[self.below(of.len())]
    }
}

pub use fonts::ProjectFonts;
pub use text::probe::{Answer, Engine, effects};
pub use text::{imported_font, measure_text};
