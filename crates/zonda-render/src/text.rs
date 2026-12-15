use std::borrow::Cow;
use std::sync::Arc;

use parley::fontique::{Blob, Collection, CollectionOptions, GenericFamily, Language, Script, SourceCache};
use parley::{
    Alignment, AlignmentOptions, FontContext, FontFamily, FontFamilyName, FontWeight, Layout,
    LayoutContext, PositionedLayoutItem, StyleProperty,
};
use swash::FontRef;
use swash::scale::{Render, ScaleContext, Source, StrikeWith, image::Content};
use swash::zeno::Format;
use zonda_doc::{
    EvaluatedTextLayer, MAX_TEXT_LAYER_BYTES, TextAlignment, validate_bcp47_language_tag,
};

use crate::error::RenderError;

const LIBERATION_SANS_REGULAR: &[u8] = include_bytes!("../fonts/LiberationSans-Regular.ttf");
const LIBERATION_SANS_BOLD: &[u8] = include_bytes!("../fonts/LiberationSans-Bold.ttf");

/// Maximum shaped glyph count permitted for a single text layer.
pub const MAX_TEXT_GLYPHS: usize = 16_384;

/// Maximum wrapped line count permitted for a single text layer.
pub const MAX_TEXT_LINES: usize = 2_048;

/// Maximum pixel width or height permitted for a single rasterized text layer texture.
pub const MAX_TEXT_TEXTURE_DIMENSION: u32 = 4_096;

/// Maximum RGBA8 rasterization memory permitted for a single text layer (64 MiB).
const MAX_TEXT_RASTER_BYTES: usize = 64 * 1024 * 1024;

/// 1-pixel transparent margin around rasterized text quads to prevent edge clamping artifacts
/// under bilinear GPU filtering.
const RASTER_EDGE_PADDING: i32 = 1;

/// Summary metrics produced by Parley/HarfRust shaping for a styled text layer.
#[derive(Debug, Clone, PartialEq)]
pub struct TextLayoutMetrics {
    pub width: f32,
    pub height: f32,
    pub line_count: usize,
    pub glyph_count: usize,
    pub language: String,
}

/// Content-addressed cache key for rasterized text textures.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct TextCacheKey {
    text: String,
    language: String,
    font_family: String,
    font_size_bits: u32,
    font_weight: u16,
    color_bits: [u32; 4],
    alignment: TextAlignment,
    max_width_bits: Option<u32>,
}

impl TextCacheKey {
    pub(crate) fn from_layer(layer: &EvaluatedTextLayer) -> Self {
        Self {
            text: layer.text.clone(),
            language: layer.language.clone(),
            font_family: layer.style.font_family.clone(),
            font_size_bits: layer.style.font_size.to_bits(),
            font_weight: layer.style.font_weight,
            color_bits: [
                layer.style.color.r.to_bits(),
                layer.style.color.g.to_bits(),
                layer.style.color.b.to_bits(),
                layer.style.color.a.to_bits(),
            ],
            alignment: layer.style.alignment,
            max_width_bits: layer.style.max_width.map(f32::to_bits),
        }
    }
}

/// CPU-rasterized text texture ready for `wgpu` upload.
pub(crate) struct RasterizedText {
    pub width: u32,
    pub height: u32,
    /// Layout box width in canvas pixels (used as the Layer transform center box).
    pub layout_width: f32,
    /// Layout box height in canvas pixels (used as the Layer transform center box).
    pub layout_height: f32,
    /// Pixel offset of layout origin `(0, 0)` inside the rasterized texture (`+x` right).
    pub offset_x: f32,
    /// Pixel offset of layout origin `(0, 0)` inside the rasterized texture (`+y` down).
    pub offset_y: f32,
    /// Straight RGBA8 pixels. For monochrome masks RGB is uniformly `255` so linear GPU
    /// filtering never introduces dark fringe halos around glyphs; color tint is applied in WGSL.
    pub rgba8: Vec<u8>,
    /// True when the texture carries embedded glyph colors (e.g. color bitmap/COLR glyphs).
    pub is_color: bool,
}

struct PlacedGlyph {
    left: i32,
    top: i32,
    width: u32,
    height: u32,
    is_color: bool,
    data: Vec<u8>,
}

/// Deterministic, Rune-free Parley + HarfRust + Swash text shaping and rasterization engine.
pub(crate) struct TextEngine {
    font_cx: FontContext,
    layout_cx: LayoutContext<[u8; 4]>,
    scale_cx: ScaleContext,
}

impl Default for TextEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl TextEngine {
    pub(crate) fn new() -> Self {
        let mut collection = Collection::new(CollectionOptions {
            shared: false,
            system_fonts: false,
        });

        let mut bundled_families = Vec::new();
        for font_bytes in [LIBERATION_SANS_REGULAR, LIBERATION_SANS_BOLD] {
            let blob = Blob::new(Arc::new(font_bytes));
            for (family_id, _) in collection.register_fonts(blob, None) {
                if !bundled_families.contains(&family_id) {
                    bundled_families.push(family_id);
                }
            }
        }

        if !bundled_families.is_empty() {
            for generic in [
                GenericFamily::SansSerif,
                GenericFamily::SystemUi,
                GenericFamily::UiSansSerif,
                GenericFamily::Serif,
                GenericFamily::Monospace,
            ] {
                collection.set_generic_families(generic, bundled_families.iter().copied());
            }
            let _ = collection.set_fallbacks(
                Script::from_bytes(*b"Latn"),
                bundled_families.iter().copied(),
            );
        }

        let font_cx = FontContext {
            collection,
            source_cache: SourceCache::default(),
        };

        Self {
            font_cx,
            layout_cx: LayoutContext::new(),
            scale_cx: ScaleContext::new(),
        }
    }

    pub(crate) fn shape_text_layer(
        &mut self,
        layer: &EvaluatedTextLayer,
    ) -> Result<TextLayoutMetrics, RenderError> {
        let (_, metrics) = self.shape_layout_inner(layer)?;
        Ok(metrics)
    }

    pub(crate) fn rasterize_text_layer(
        &mut self,
        layer: &EvaluatedTextLayer,
        device_max_texture_dim: u32,
    ) -> Result<Option<RasterizedText>, RenderError> {
        let max_dim = device_max_texture_dim.min(MAX_TEXT_TEXTURE_DIMENSION);
        if max_dim == 0 {
            return Err(RenderError::InvalidDimensions {
                width: 0,
                height: 0,
            });
        }

        let (layout, metrics) = self.shape_layout_inner(layer)?;
        if metrics.glyph_count == 0 {
            return Ok(None);
        }

        let layout_width = layer
            .style
            .max_width
            .map_or_else(|| layout.full_width().max(layout.width()), |mw| mw.max(layout.full_width()))
            .max(1.0);
        let layout_height = layout.height().max(1.0);

        if !layout_width.is_finite()
            || !layout_height.is_finite()
            || layout_width.ceil() > max_dim as f32
            || layout_height.ceil() > max_dim as f32
        {
            return Err(RenderError::TextLayoutExceededLimits {
                reason: format!(
                    "shaped text bounds ({:.0}x{:.0}) exceed maximum raster dimension ({max_dim})",
                    layout_width.ceil(),
                    layout_height.ceil()
                ),
            });
        }

        let mut placed: Vec<PlacedGlyph> = Vec::with_capacity(metrics.glyph_count);
        let mut has_color_glyph = false;
        let mut total_glyph_bytes: usize = 0;

        let mut min_x: i32 = 0;
        let mut min_y: i32 = 0;
        let mut max_x: i32 = layout_width.ceil() as i32;
        let mut max_y: i32 = layout_height.ceil() as i32;

        for line in layout.lines() {
            for item in line.items() {
                let PositionedLayoutItem::GlyphRun(glyph_run) = item else {
                    continue;
                };
                let run = glyph_run.run();
                let font_data = run.font();
                let Some(font_ref) =
                    FontRef::from_index(font_data.data.as_ref(), font_data.index as usize)
                else {
                    return Err(RenderError::InvalidTextLayer {
                        reason: "failed to read font outlines for shaped glyph run".to_string(),
                    });
                };

                let coords: Vec<i16> = run.normalized_coords().iter().map(|c| c.to_bits()).collect();
                let mut scaler = self
                    .scale_cx
                    .builder(font_ref)
                    .size(run.font_size())
                    .hint(true)
                    .normalized_coords(&coords)
                    .build();

                for glyph in glyph_run.positioned_glyphs() {
                    let glyph_id = u16::try_from(glyph.id).map_err(|_| {
                        RenderError::InvalidTextLayer {
                            reason: format!("glyph id {} exceeds 16-bit OpenType range", glyph.id),
                        }
                    })?;

                    let rendered = Render::new(&[
                        Source::ColorOutline(0),
                        Source::ColorBitmap(StrikeWith::BestFit),
                        Source::Outline,
                    ])
                    .format(Format::Alpha)
                    .render(&mut scaler, glyph_id);

                    let Some(image) = rendered else {
                        continue;
                    };
                    if image.placement.width == 0 || image.placement.height == 0 {
                        continue;
                    }

                    let left = (glyph.x.round() as i32).saturating_add(image.placement.left);
                    let top = (glyph.y.round() as i32).saturating_sub(image.placement.top);
                    let gw = i32::try_from(image.placement.width).map_err(|_| {
                        RenderError::TextLayoutExceededLimits {
                            reason: "glyph width overflow".to_string(),
                        }
                    })?;
                    let gh = i32::try_from(image.placement.height).map_err(|_| {
                        RenderError::TextLayoutExceededLimits {
                            reason: "glyph height overflow".to_string(),
                        }
                    })?;

                    min_x = min_x.min(left);
                    min_y = min_y.min(top);
                    max_x = max_x.max(left.saturating_add(gw));
                    max_y = max_y.max(top.saturating_add(gh));

                    let span_w = max_x
                        .saturating_sub(min_x)
                        .saturating_add(RASTER_EDGE_PADDING * 2);
                    let span_h = max_y
                        .saturating_sub(min_y)
                        .saturating_add(RASTER_EDGE_PADDING * 2);
                    if span_w > max_dim as i32 || span_h > max_dim as i32 {
                        return Err(RenderError::TextLayoutExceededLimits {
                            reason: format!(
                                "rasterized text extent ({span_w}x{span_h}) exceeds limit ({max_dim})"
                            ),
                        });
                    }

                    total_glyph_bytes = total_glyph_bytes.saturating_add(image.data.len());
                    if total_glyph_bytes > MAX_TEXT_RASTER_BYTES {
                        return Err(RenderError::TextLayoutExceededLimits {
                            reason: "glyph rasterization memory exceeds limit".to_string(),
                        });
                    }

                    let is_color = matches!(image.content, Content::Color);
                    if is_color {
                        has_color_glyph = true;
                    }

                    placed.push(PlacedGlyph {
                        left,
                        top,
                        width: image.placement.width,
                        height: image.placement.height,
                        is_color,
                        data: image.data,
                    });
                }
            }
        }

        if placed.is_empty() {
            return Ok(None);
        }

        let origin_min_x = min_x.saturating_sub(RASTER_EDGE_PADDING);
        let origin_min_y = min_y.saturating_sub(RASTER_EDGE_PADDING);
        let tex_w = u32::try_from(
            max_x
                .saturating_add(RASTER_EDGE_PADDING)
                .saturating_sub(origin_min_x),
        )
        .map_err(|_| RenderError::TextLayoutExceededLimits {
            reason: "rasterized text width overflow".to_string(),
        })?;
        let tex_h = u32::try_from(
            max_y
                .saturating_add(RASTER_EDGE_PADDING)
                .saturating_sub(origin_min_y),
        )
        .map_err(|_| RenderError::TextLayoutExceededLimits {
            reason: "rasterized text height overflow".to_string(),
        })?;

        if tex_w == 0 || tex_h == 0 || tex_w > max_dim || tex_h > max_dim {
            return Err(RenderError::TextLayoutExceededLimits {
                reason: format!(
                    "rasterized text texture ({tex_w}x{tex_h}) exceeds maximum dimension ({max_dim})"
                ),
            });
        }

        let total_bytes = (tex_w as usize)
            .checked_mul(tex_h as usize)
            .and_then(|n| n.checked_mul(4))
            .ok_or_else(|| RenderError::TextLayoutExceededLimits {
                reason: "rasterized text pixel buffer overflow".to_string(),
            })?;
        if total_bytes > MAX_TEXT_RASTER_BYTES {
            return Err(RenderError::TextLayoutExceededLimits {
                reason: format!(
                    "rasterized text buffer ({total_bytes} bytes) exceeds limit ({MAX_TEXT_RASTER_BYTES} bytes)"
                ),
            });
        }

        let mut rgba8 = vec![0u8; total_bytes];
        if !has_color_glyph {
            // Fill RGB with 255 everywhere so bilinear texture filtering never blends dark RGB
            // from transparent neighbors into glyph edges.
            for px in rgba8.as_chunks_mut::<4>().0 {
                px[0] = 255;
                px[1] = 255;
                px[2] = 255;
                px[3] = 0;
            }
        }

        let fill_r = float_channel_to_u8(layer.style.color.r);
        let fill_g = float_channel_to_u8(layer.style.color.g);
        let fill_b = float_channel_to_u8(layer.style.color.b);
        let fill_a = float_channel_to_u8(layer.style.color.a);

        for glyph in &placed {
            let dst_x0 = glyph.left.saturating_sub(origin_min_x);
            let dst_y0 = glyph.top.saturating_sub(origin_min_y);
            let gw = glyph.width as usize;
            let gh = glyph.height as usize;

            for gy in 0..gh {
                let Ok(dy) = usize::try_from(dst_y0.saturating_add(gy as i32)) else {
                    continue;
                };
                if dy >= tex_h as usize {
                    continue;
                }
                for gx in 0..gw {
                    let Ok(dx) = usize::try_from(dst_x0.saturating_add(gx as i32)) else {
                        continue;
                    };
                    if dx >= tex_w as usize {
                        continue;
                    }
                    let dst_idx = (dy.saturating_mul(tex_w as usize).saturating_add(dx))
                        .saturating_mul(4);
                    let Some(dst) = rgba8.get_mut(dst_idx..dst_idx.saturating_add(4)) else {
                        continue;
                    };

                    if !has_color_glyph {
                        let Some(&cov) = glyph.data.get(gy.saturating_mul(gw).saturating_add(gx))
                        else {
                            continue;
                        };
                        if cov == 0 {
                            continue;
                        }
                        if let Some(dst_a) = dst.get_mut(3) {
                            *dst_a = blend_alpha_over(cov, *dst_a);
                        }
                    } else if glyph.is_color {
                        let src_idx = (gy.saturating_mul(gw).saturating_add(gx)).saturating_mul(4);
                        let Some(src) = glyph.data.get(src_idx..src_idx.saturating_add(4)) else {
                            continue;
                        };
                        if let (Some(&sr), Some(&sg), Some(&sb), Some(&sa)) =
                            (src.first(), src.get(1), src.get(2), src.get(3))
                        {
                            blend_straight_rgba_over(dst, [sr, sg, sb, sa]);
                        }
                    } else {
                        let Some(&cov) = glyph.data.get(gy.saturating_mul(gw).saturating_add(gx))
                        else {
                            continue;
                        };
                        if cov == 0 {
                            continue;
                        }
                        let eff_a = ((u16::from(cov) * u16::from(fill_a) + 127) / 255) as u8;
                        blend_straight_rgba_over(dst, [fill_r, fill_g, fill_b, eff_a]);
                    }
                }
            }
        }

        Ok(Some(RasterizedText {
            width: tex_w,
            height: tex_h,
            layout_width,
            layout_height,
            offset_x: (-origin_min_x) as f32,
            offset_y: (-origin_min_y) as f32,
            rgba8,
            is_color: has_color_glyph,
        }))
    }

    fn shape_layout_inner(
        &mut self,
        layer: &EvaluatedTextLayer,
    ) -> Result<(Layout<[u8; 4]>, TextLayoutMetrics), RenderError> {
        let parsed_language = validate_text_layer(layer)?;

        let families = build_font_family_stack(&layer.style.font_family);
        let mut builder =
            self.layout_cx
                .ranged_builder(&mut self.font_cx, &layer.text, 1.0, true);
        builder.push_default(StyleProperty::FontFamily(FontFamily::List(Cow::Owned(
            families,
        ))));
        builder.push_default(StyleProperty::FontSize(layer.style.font_size));
        builder.push_default(StyleProperty::FontWeight(FontWeight::new(f32::from(
            layer.style.font_weight,
        ))));
        builder.push_default(StyleProperty::Locale(Some(parsed_language)));
        builder.push_default(StyleProperty::Brush([255, 255, 255, 255]));

        let mut layout = builder.build(&layer.text);
        layout.break_all_lines(layer.style.max_width);
        layout.align(
            map_alignment(layer.style.alignment),
            AlignmentOptions::default(),
        );

        let mut line_count: usize = 0;
        let mut glyph_count: usize = 0;
        for line in layout.lines() {
            line_count = line_count.saturating_add(1);
            if line_count > MAX_TEXT_LINES {
                return Err(RenderError::TextLayoutExceededLimits {
                    reason: format!(
                        "text line count exceeds maximum supported limit ({MAX_TEXT_LINES})"
                    ),
                });
            }
            for item in line.items() {
                if let PositionedLayoutItem::GlyphRun(glyph_run) = item {
                    let run_glyphs = glyph_run.glyphs().count();
                    glyph_count = glyph_count.saturating_add(run_glyphs);
                    if glyph_count > MAX_TEXT_GLYPHS {
                        return Err(RenderError::TextLayoutExceededLimits {
                            reason: format!(
                                "shaped glyph count exceeds maximum supported limit ({MAX_TEXT_GLYPHS})"
                            ),
                        });
                    }
                }
            }
        }

        let width = layout.width();
        let height = layout.height();
        if !width.is_finite() || !height.is_finite() {
            return Err(RenderError::InvalidTextLayer {
                reason: "Parley produced non-finite layout dimensions".to_string(),
            });
        }

        let metrics = TextLayoutMetrics {
            width,
            height,
            line_count,
            glyph_count,
            language: parsed_language.as_str().to_string(),
        };
        Ok((layout, metrics))
    }
}

pub(crate) fn validate_text_layer(layer: &EvaluatedTextLayer) -> Result<Language, RenderError> {
    if layer.text.len() > MAX_TEXT_LAYER_BYTES {
        return Err(RenderError::InvalidTextLayer {
            reason: format!(
                "text length ({} bytes) exceeds maximum allowed limit ({MAX_TEXT_LAYER_BYTES} bytes)",
                layer.text.len()
            ),
        });
    }
    if layer.text.contains('\0') {
        return Err(RenderError::InvalidTextLayer {
            reason: "text layer content cannot contain NUL bytes".to_string(),
        });
    }
    validate_bcp47_language_tag(&layer.language).map_err(|err| RenderError::InvalidTextLayer {
        reason: err.to_string(),
    })?;
    let parsed_lang =
        Language::parse(&layer.language).map_err(|err| RenderError::InvalidTextLayer {
            reason: format!("invalid BCP-47 language tag `{}`: {err}", layer.language),
        })?;
    layer
        .style
        .validate()
        .map_err(|err| RenderError::InvalidTextLayer {
            reason: err.to_string(),
        })?;
    layer
        .transform
        .validate()
        .map_err(|err| RenderError::InvalidTextLayer {
            reason: err.to_string(),
        })?;
    if !layer.opacity.is_finite() || !(0.0..=1.0).contains(&layer.opacity) {
        return Err(RenderError::InvalidTextLayer {
            reason: "text layer opacity must be finite and within [0.0, 1.0]".to_string(),
        });
    }
    Ok(parsed_lang)
}

fn build_font_family_stack(font_family: &str) -> Vec<FontFamilyName<'static>> {
    let mut families = Vec::with_capacity(2);
    let trimmed = font_family.trim();
    if let Some(parsed) = FontFamilyName::parse(trimmed) {
        families.push(parsed.into_owned());
    } else {
        families.push(FontFamilyName::Named(Cow::Owned(trimmed.to_string())));
    }
    let fallback = FontFamilyName::Generic(GenericFamily::SansSerif);
    if !families.contains(&fallback) {
        families.push(fallback);
    }
    families
}

fn map_alignment(alignment: TextAlignment) -> Alignment {
    match alignment {
        TextAlignment::Start => Alignment::Start,
        TextAlignment::Center => Alignment::Center,
        TextAlignment::End => Alignment::End,
        TextAlignment::Left => Alignment::Left,
        TextAlignment::Right => Alignment::Right,
    }
}

fn float_channel_to_u8(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

fn blend_alpha_over(src_a: u8, dst_a: u8) -> u8 {
    let sa = u16::from(src_a);
    let da = u16::from(dst_a);
    let inv = 255u16.saturating_sub(sa);
    let out = sa.saturating_add((da.saturating_mul(inv).saturating_add(127)) / 255);
    out.min(255) as u8
}

fn blend_straight_rgba_over(dst: &mut [u8], src: [u8; 4]) {
    let sa = u32::from(src[3]);
    if sa == 0 {
        return;
    }
    let (Some(&dr), Some(&dg), Some(&db), Some(&da_u8)) =
        (dst.first(), dst.get(1), dst.get(2), dst.get(3))
    else {
        return;
    };
    let da = u32::from(da_u8);
    let inv_sa = 255u32.saturating_sub(sa);
    let out_a = sa
        .saturating_add((da.saturating_mul(inv_sa).saturating_add(127)) / 255)
        .min(255);
    if out_a == 0 {
        return;
    }

    let blend_ch = |sc: u8, dc: u8| -> u8 {
        let premul_s = u32::from(sc).saturating_mul(sa);
        let premul_d = (u32::from(dc)
            .saturating_mul(da)
            .saturating_mul(inv_sa)
            .saturating_add(127))
            / 255;
        let out = (premul_s.saturating_add(premul_d).saturating_add(out_a / 2)) / out_a;
        out.min(255) as u8
    };

    let nr = blend_ch(src[0], dr);
    let ng = blend_ch(src[1], dg);
    let nb = blend_ch(src[2], db);
    if let Some(slot) = dst.get_mut(0) {
        *slot = nr;
    }
    if let Some(slot) = dst.get_mut(1) {
        *slot = ng;
    }
    if let Some(slot) = dst.get_mut(2) {
        *slot = nb;
    }
    if let Some(slot) = dst.get_mut(3) {
        *slot = out_a as u8;
    }
}

#[cfg(test)]
mod tests {
    use zonda_doc::{ColorRgba, TextStyle, Transform2D};

    use super::*;

    fn sample_text_layer(text: &str, language: &str, max_width: Option<f32>) -> EvaluatedTextLayer {
        EvaluatedTextLayer {
            layer_id: "t1".to_string(),
            text: text.to_string(),
            language: language.to_string(),
            style: TextStyle {
                font_family: "sans-serif".to_string(),
                font_size: 24.0,
                font_weight: 400,
                color: ColorRgba::from_u8(255, 255, 255, 255),
                alignment: TextAlignment::Left,
                max_width,
            },
            transform: Transform2D {
                x: 100.0,
                y: 50.0,
                scale_x: 1.0,
                scale_y: 1.0,
                rotation_deg: 0.0,
            },
            opacity: 1.0,
        }
    }

    #[test]
    fn empty_and_whitespace_text_layers_rasterize_cleanly_to_none() {
        let mut engine = TextEngine::new();
        let empty = sample_text_layer("", "en", Some(200.0));
        assert!(engine.rasterize_text_layer(&empty, 2048).expect("empty").is_none());

        let spaces = sample_text_layer("   ", "es", Some(200.0));
        assert!(engine.rasterize_text_layer(&spaces, 2048).expect("spaces").is_none());
    }

    #[test]
    fn spanish_diacritics_and_bold_weight_rasterize_distinct_alpha_masks() {
        let mut engine = TextEngine::new();
        let regular = sample_text_layer("¡Diseño español! áéíóúñ¿¡", "es", Some(300.0));
        let mut bold = regular.clone();
        bold.style.font_weight = 700;

        let r_img = engine
            .rasterize_text_layer(&regular, 2048)
            .expect("regular")
            .expect("non-empty regular");
        let b_img = engine
            .rasterize_text_layer(&bold, 2048)
            .expect("bold")
            .expect("non-empty bold");

        assert!(r_img.rgba8.as_chunks::<4>().0.iter().any(|px| px[3] > 200));
        assert_ne!(
            r_img.rgba8, b_img.rgba8,
            "font_weight 700 must select bundled Bold face and differ from 400 Regular"
        );
    }
}
