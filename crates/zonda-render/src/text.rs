use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{HashMap, hash_map::Entry};
use std::sync::Arc;

use parley::fontique::{
    Blob, Collection, CollectionOptions, FamilyId, FontInfoOverride, GenericFamily, Language,
    Script, SourceCache,
};
use parley::{
    Alignment, AlignmentOptions, FontContext, FontFamily, FontFamilyName, FontWeight, Layout,
    LayoutContext, PositionedLayoutItem, StyleProperty,
};
use swash::FontRef;
use swash::scale::{
    Render, ScaleContext, Scaler, Source,
    image::{Content, Image},
};
use swash::zeno::Format;
use zonda_doc::{
    CaptionAnimationMode, CaptionOutlineStyle, CaptionPillScope, CaptionPillStyle,
    CaptionShadowStyle, CaptionWordState, ColorRgba, EvaluatedCaptionLayer, EvaluatedTextLayer,
    FontFallback, MAX_CANVAS_DIMENSION, MAX_CAPTION_SCALE, MAX_CAPTION_WORDS_PER_LINE, MAX_FONT_FAMILY_BYTES,
    MAX_FONT_SIZE, MAX_FONT_WEIGHT, MAX_TEXT_LAYER_BYTES, MIN_CAPTION_SCALE, MIN_FONT_SIZE,
    MIN_FONT_WEIGHT, TextAlignment, TextMeasurement, TextStyle, validate_bcp47_language_tag,
};

use crate::error::RenderError;
use crate::fonts::{BUNDLED_MONO, BUNDLED_SANS, BUNDLED_SERIF, ProjectFonts};

/// Maximum shaped glyph count permitted for a single text layer.
pub const MAX_TEXT_GLYPHS: usize = 16_384;

/// Maximum wrapped line count permitted for a single text layer.
pub const MAX_TEXT_LINES: usize = 2_048;

/// Maximum pixel width or height permitted for a single rasterized text layer texture.
pub const MAX_TEXT_TEXTURE_DIMENSION: u32 = 4_096;

/// Maximum RGBA8 rasterization memory permitted for a single text layer (64 MiB).
const MAX_TEXT_RASTER_BYTES: usize = 64 * 1024 * 1024;

/// Maximum combined outline length, in pixels, rasterized for a single text layer.
///
/// The rasterizer's time grows with the pixels an outline crosses. Text cannot use this much
/// legibly: it would fill the largest texture with edges one pixel apart.
const MAX_TEXT_OUTLINE_LENGTH: f32 = 16_777_216.0;

/// Maximum distance in pixels between a glyph's origin and any edge of its outline.
const MAX_GLYPH_OFFSET: f32 = 65_536.0;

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

/// Content-addressed cache key for rasterized text and animated caption textures.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum TextCacheKey {
    Text(PlainTextCacheKey),
    Caption(CaptionCacheKey),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct PlainTextCacheKey {
    text: String,
    language: String,
    font_family: String,
    font_size_bits: u32,
    font_weight: u16,
    color_bits: [u32; 4],
    alignment: TextAlignment,
    max_width_bits: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct CaptionWordCacheKey {
    byte_start: usize,
    byte_end: usize,
    state: CaptionWordState,
    progress_bps: u16,
    progress_bits: u32,
    scale_bits: u32,
    color_bits: [u32; 4],
    font_weight: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct CaptionPillCacheKey {
    scope: CaptionPillScope,
    color_bits: [u32; 4],
    padding_x_bits: u32,
    padding_y_bits: u32,
    corner_radius_bits: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct CaptionOutlineCacheKey {
    color_bits: [u32; 4],
    width_bits: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct CaptionShadowCacheKey {
    color_bits: [u32; 4],
    offset_x_bits: u32,
    offset_y_bits: u32,
    blur_bits: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct CaptionCacheKey {
    full_text: String,
    language: String,
    mode: CaptionAnimationMode,
    font_family: String,
    font_size_bits: u32,
    alignment: TextAlignment,
    max_width_bits: Option<u32>,
    base_color_bits: [u32; 4],
    active_color_bits: [u32; 4],
    spoken_color_bits: [u32; 4],
    active_word_index: Option<usize>,
    background_pill: Option<CaptionPillCacheKey>,
    outline: Option<CaptionOutlineCacheKey>,
    shadow: Option<CaptionShadowCacheKey>,
    words: Vec<CaptionWordCacheKey>,
}

fn color_bits(c: ColorRgba) -> [u32; 4] {
    [c.r.to_bits(), c.g.to_bits(), c.b.to_bits(), c.a.to_bits()]
}

impl TextCacheKey {
    pub(crate) fn from_layer(layer: &EvaluatedTextLayer) -> Self {
        Self::Text(PlainTextCacheKey {
            text: layer.text.clone(),
            language: layer.language.clone(),
            font_family: layer.style.font_family.clone(),
            font_size_bits: layer.style.font_size.to_bits(),
            font_weight: layer.style.font_weight,
            color_bits: color_bits(layer.style.color),
            alignment: layer.style.alignment,
            max_width_bits: layer.style.max_width.map(f32::to_bits),
        })
    }

    pub(crate) fn from_caption_layer(layer: &EvaluatedCaptionLayer) -> Self {
        Self::Caption(CaptionCacheKey {
            full_text: layer.full_text.clone(),
            language: layer.language.clone(),
            mode: layer.mode,
            font_family: layer.font_family.clone(),
            font_size_bits: layer.font_size.to_bits(),
            alignment: layer.alignment,
            max_width_bits: layer.max_width.map(f32::to_bits),
            base_color_bits: color_bits(layer.base_color),
            active_color_bits: color_bits(layer.active_color),
            spoken_color_bits: color_bits(layer.spoken_color),
            active_word_index: layer.active_word_index,
            background_pill: layer.background_pill.map(|p| CaptionPillCacheKey {
                scope: p.scope,
                color_bits: color_bits(p.color),
                padding_x_bits: p.padding_x.to_bits(),
                padding_y_bits: p.padding_y.to_bits(),
                corner_radius_bits: p.corner_radius.to_bits(),
            }),
            outline: layer.outline.map(|o| CaptionOutlineCacheKey {
                color_bits: color_bits(o.color),
                width_bits: o.width_px.to_bits(),
            }),
            shadow: layer.shadow.map(|s| CaptionShadowCacheKey {
                color_bits: color_bits(s.color),
                offset_x_bits: s.offset_x.to_bits(),
                offset_y_bits: s.offset_y.to_bits(),
                blur_bits: s.blur_px.to_bits(),
            }),
            words: layer
                .words
                .iter()
                .map(|w| CaptionWordCacheKey {
                    byte_start: w.byte_start,
                    byte_end: w.byte_end,
                    state: w.state,
                    progress_bps: w.progress_bps,
                    progress_bits: w.progress.to_bits(),
                    scale_bits: w.scale.to_bits(),
                    color_bits: color_bits(w.color),
                    font_weight: w.font_weight,
                })
                .collect(),
        })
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

struct PlacedCaptionGlyph {
    left: i32,
    top: i32,
    width: u32,
    height: u32,
    word_index: Option<usize>,
    is_color: bool,
    data: Vec<u8>,
}

/// Deterministic, Rune-free Parley + HarfRust + Swash text shaping and rasterization engine.
pub(crate) struct TextEngine {
    font_cx: FontContext,
    layout_cx: LayoutContext<[u8; 4]>,
    scale_cx: ScaleContext,
    project_fonts: ProjectFonts,
    faces: Vec<RegisteredFace>,
}

/// Maps the font data of a shaped glyph run back to the family it was registered under.
struct RegisteredFace {
    blob_id: u64,
    family: FamilyId,
    is_bundled: bool,
}

impl Default for TextEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl TextEngine {
    pub(crate) fn new() -> Self {
        Self::with_project_fonts(ProjectFonts::default())
    }

    pub(crate) fn with_project_fonts(project_fonts: ProjectFonts) -> Self {
        let mut collection = Collection::new(CollectionOptions {
            shared: false,
            system_fonts: false,
        });
        let mut faces = Vec::new();

        // Bundled faces register first, so a Project font that reuses a bundled family name adds
        // styles to that family and never replaces the bundled ones.
        let sans = register_bundled(&mut collection, &mut faces, &BUNDLED_SANS);
        let serif = register_bundled(&mut collection, &mut faces, &BUNDLED_SERIF);
        let mono = register_bundled(&mut collection, &mut faces, &BUNDLED_MONO);
        for (generics, families) in [
            (
                [
                    GenericFamily::SansSerif,
                    GenericFamily::SystemUi,
                    GenericFamily::UiSansSerif,
                ]
                .as_slice(),
                &sans,
            ),
            (&[GenericFamily::Serif, GenericFamily::UiSerif], &serif),
            (
                &[GenericFamily::Monospace, GenericFamily::UiMonospace],
                &mono,
            ),
        ] {
            for generic in generics {
                collection.set_generic_families(*generic, families.iter().copied());
            }
        }
        let _ = collection.set_fallbacks(Script::from_bytes(*b"Latn"), sans.iter().copied());

        for font in project_fonts.iter() {
            // Registers under the name shown at import, whatever other names the file carries.
            let name = FontInfoOverride {
                family_name: Some(&font.family_name),
                ..FontInfoOverride::default()
            };
            for (family, _) in collection.register_fonts(font.data.clone(), Some(name)) {
                faces.push(RegisteredFace {
                    blob_id: font.data.id(),
                    family,
                    is_bundled: false,
                });
            }
        }

        let font_cx = FontContext {
            collection,
            source_cache: SourceCache::default(),
        };

        Self {
            font_cx,
            layout_cx: LayoutContext::new(),
            scale_cx: ScaleContext::new(),
            project_fonts,
            faces,
        }
    }

    pub(crate) fn project_fonts(&self) -> &ProjectFonts {
        &self.project_fonts
    }

    /// Reads a style's font family.
    ///
    /// Styles use CSS names, but a Project font is selected by the exact name reported at import,
    /// even when CSS would read that name as a list, a quoted string, or a generic family.
    fn resolve_family(&mut self, font_family: &str) -> FontFamilyName<'static> {
        let name = font_family.trim();
        let id = self.font_cx.collection.family_id(name);
        let is_project_family = self
            .faces
            .iter()
            .any(|face| !face.is_bundled && Some(face.family) == id);
        if is_project_family {
            return FontFamilyName::Named(Cow::Owned(name.to_string()));
        }
        FontFamilyName::parse(name).map_or_else(
            || FontFamilyName::Named(Cow::Owned(name.to_string())),
            FontFamilyName::into_owned,
        )
    }

    /// Resolves the families to shape `text` with: the requested one, then the bundled sans face.
    ///
    /// A Project font can expand every character into hundreds of glyphs, and the glyph limit only
    /// applies once shaping is done, so text for one is limited up front.
    fn font_family_stack(
        &mut self,
        text: &str,
        font_family: &str,
    ) -> Result<Vec<FontFamilyName<'static>>, RenderError> {
        let mut families = vec![self.resolve_family(font_family)];
        let fallback = FontFamilyName::Generic(GenericFamily::SansSerif);
        if !families.contains(&fallback) {
            families.push(fallback);
        }

        let collection = &mut self.font_cx.collection;
        let uses_project_font = families.iter().any(|family| {
            let ids = family_ids(collection, family);
            self.faces
                .iter()
                .any(|face| !face.is_bundled && ids.contains(&face.family))
        });
        if uses_project_font && text.chars().nth(MAX_TEXT_GLYPHS).is_some() {
            return Err(RenderError::TextLayoutExceededLimits {
                reason: format!(
                    "text in a Project font exceeds maximum supported characters ({MAX_TEXT_GLYPHS})"
                ),
            });
        }
        Ok(families)
    }

    fn is_bundled(&self, blob_id: u64) -> bool {
        self.faces
            .iter()
            .any(|face| face.blob_id == blob_id && face.is_bundled)
    }

    /// Reports the first visible run of `layout` drawn in a family other than `requested`.
    fn find_font_fallback(
        &mut self,
        layout: &Layout<[u8; 4]>,
        text: &str,
        requested: &str,
    ) -> Option<FontFallback> {
        let requested_family = self.resolve_family(requested);
        let collection = &mut self.font_cx.collection;
        let requested_ids = family_ids(collection, &requested_family);

        for line in layout.lines() {
            for item in line.items() {
                let PositionedLayoutItem::GlyphRun(glyph_run) = item else {
                    continue;
                };
                let run = glyph_run.run();
                // Spaces and line breaks draw nothing, so their face does not matter.
                let is_blank = text
                    .get(run.text_range())
                    .is_some_and(|run_text| run_text.trim().is_empty());
                if is_blank {
                    continue;
                }
                let blob_id = run.font().data.id();
                let Some(face) = self.faces.iter().find(|face| face.blob_id == blob_id) else {
                    continue;
                };
                if !requested_ids.contains(&face.family) {
                    return Some(FontFallback {
                        requested: requested.to_string(),
                        resolved: collection.family_name(face.family)?.to_string(),
                    });
                }
            }
        }
        None
    }

    pub(crate) fn shape_text_layer(
        &mut self,
        layer: &EvaluatedTextLayer,
    ) -> Result<TextLayoutMetrics, RenderError> {
        let (_, metrics) = self.shape_layout_inner(layer)?;
        Ok(metrics)
    }

    pub(crate) fn measure_text(
        &mut self,
        text: &str,
        language: &str,
        style: &TextStyle,
    ) -> Result<TextMeasurement, RenderError> {
        let (canonical_language, shaping_locale) = validate_text_inputs(text, language, style)?;
        let (layout, _metrics) =
            self.shape_validated_text(text, style, canonical_language, shaping_locale)?;
        let [layout_width, layout_height] = compute_text_layout_bounds(&layout, style.max_width);
        if !layout_width.is_finite() || !layout_height.is_finite() {
            return Err(RenderError::InvalidTextLayer {
                reason: "Parley produced non-finite layout dimensions".to_string(),
            });
        }
        Ok(TextMeasurement {
            size: [layout_width, layout_height],
            font_fallback: self.find_font_fallback(&layout, text, &style.font_family),
        })
    }

    pub(crate) fn measure_caption(
        &mut self,
        layer: &EvaluatedCaptionLayer,
    ) -> Result<TextMeasurement, RenderError> {
        let (layout, _metrics) = self.shape_caption_layout_inner(layer)?;
        let [layout_width, layout_height] = compute_text_layout_bounds(&layout, layer.max_width);
        if !layout_width.is_finite() || !layout_height.is_finite() {
            return Err(RenderError::InvalidTextLayer {
                reason: "Parley produced non-finite caption layout dimensions".to_string(),
            });
        }
        Ok(TextMeasurement {
            size: [layout_width, layout_height],
            font_fallback: self.find_font_fallback(&layout, &layer.full_text, &layer.font_family),
        })
    }

    pub(crate) fn shape_caption_layer(
        &mut self,
        layer: &EvaluatedCaptionLayer,
    ) -> Result<TextLayoutMetrics, RenderError> {
        let (_, metrics) = self.shape_caption_layout_inner(layer)?;
        Ok(metrics)
    }

    pub(crate) fn rasterize_caption_layer(
        &mut self,
        layer: &EvaluatedCaptionLayer,
        device_max_texture_dim: u32,
    ) -> Result<Option<RasterizedText>, RenderError> {
        let max_dim = device_max_texture_dim.min(MAX_TEXT_TEXTURE_DIMENSION);
        if max_dim == 0 {
            return Err(RenderError::InvalidDimensions {
                width: 0,
                height: 0,
            });
        }

        let (layout, metrics) = self.shape_caption_layout_inner(layer)?;
        if metrics.glyph_count == 0 {
            return Ok(None);
        }

        let [layout_width, layout_height] = compute_text_layout_bounds(&layout, layer.max_width);

        if !layout_width.is_finite()
            || !layout_height.is_finite()
            || layout_width.ceil() > max_dim as f32
            || layout_height.ceil() > max_dim as f32
        {
            return Err(RenderError::TextLayoutExceededLimits {
                reason: format!(
                    "shaped caption bounds ({:.0}x{:.0}) exceed maximum raster dimension ({max_dim})",
                    layout_width.ceil(),
                    layout_height.ceil()
                ),
            });
        }

        let mut placed: Vec<PlacedCaptionGlyph> = Vec::with_capacity(metrics.glyph_count);
        let mut word_bounds: Vec<Option<[i32; 4]>> = vec![None; layer.words.len()];
        let mut phrase_bounds: Option<[i32; 4]> = None;
        let mut total_glyph_bytes: usize = 0;
        let mut rasters = GlyphRasters::default();
        let mut outline_length: f32 = 0.0;

        let mut min_x: i32 = 0;
        let mut min_y: i32 = 0;
        let mut max_x: i32 = layout_width.ceil() as i32;
        let mut max_y: i32 = layout_height.ceil() as i32;

        for line in layout.lines() {
            for item in line.items() {
                let PositionedLayoutItem::GlyphRun(glyph_run) = item else {
                    continue;
                };
                let brush_id = u32::from_le_bytes(glyph_run.style().brush);
                let word_index = if brush_id == u32::MAX {
                    None
                } else {
                    usize::try_from(brush_id)
                        .ok()
                        .filter(|&i| i < layer.words.len())
                };

                let run = glyph_run.run();
                let font_data = run.font();
                let Some(font_ref) =
                    FontRef::from_index(font_data.data.as_ref(), font_data.index as usize)
                else {
                    return Err(RenderError::InvalidTextLayer {
                        reason: "failed to read font outlines for shaped caption glyph run"
                            .to_string(),
                    });
                };

                let coords: Vec<i16> = run
                    .normalized_coords()
                    .iter()
                    .map(|c| c.to_bits())
                    .collect();
                // Hinting runs programs stored in the font, so only bundled fonts are hinted.
                let is_bundled = self.is_bundled(font_data.data.id());
                let mut scaler = self
                    .scale_cx
                    .builder(font_ref)
                    .size(run.font_size())
                    .hint(is_bundled)
                    .normalized_coords(&coords)
                    .build();
                let glyph_images = rasters.for_run(
                    font_data.data.id(),
                    run.font_size(),
                    coords,
                );

                for glyph in glyph_run.positioned_glyphs() {
                    let glyph_id = u16::try_from(glyph.id).map_err(|_| {
                        RenderError::InvalidTextLayer {
                            reason: format!("glyph id {} exceeds 16-bit OpenType range", glyph.id),
                        }
                    })?;

                    let image = match glyph_images.entry(glyph_id) {
                        Entry::Occupied(known) => known.into_mut(),
                        Entry::Vacant(new) => new.insert(render_glyph(
                            &mut scaler,
                            glyph_id,
                            max_dim,
                            &mut outline_length,
                        )?),
                    };
                    let Some(image) = image else {
                        continue;
                    };

                    let left = (glyph.x.round() as i32).saturating_add(image.placement.left);
                    let top = (glyph.y.round() as i32).saturating_sub(image.placement.top);
                    let gw = i32::try_from(image.placement.width).map_err(|_| {
                        RenderError::TextLayoutExceededLimits {
                            reason: "caption glyph width overflow".to_string(),
                        }
                    })?;
                    let gh = i32::try_from(image.placement.height).map_err(|_| {
                        RenderError::TextLayoutExceededLimits {
                            reason: "caption glyph height overflow".to_string(),
                        }
                    })?;
                    let right = left.saturating_add(gw);
                    let bottom = top.saturating_add(gh);

                    update_bounds(&mut phrase_bounds, left, top, right, bottom);
                    if let Some(wi) = word_index
                        && let Some(wb) = word_bounds.get_mut(wi)
                    {
                        update_bounds(wb, left, top, right, bottom);
                    }

                    min_x = min_x.min(left);
                    min_y = min_y.min(top);
                    max_x = max_x.max(right);
                    max_y = max_y.max(bottom);

                    total_glyph_bytes = total_glyph_bytes.saturating_add(image.data.len());
                    if total_glyph_bytes > MAX_TEXT_RASTER_BYTES {
                        return Err(RenderError::TextLayoutExceededLimits {
                            reason: "caption glyph rasterization memory exceeds limit".to_string(),
                        });
                    }

                    let is_color = matches!(image.content, Content::Color);
                    placed.push(PlacedCaptionGlyph {
                        left,
                        top,
                        width: image.placement.width,
                        height: image.placement.height,
                        word_index,
                        is_color,
                        data: image.data.clone(),
                    });
                }
            }
        }

        if placed.is_empty() {
            return Ok(None);
        }

        // Expand raster texture extent for active pill, outline, and drop shadow.
        let active_pill_rect = compute_caption_pill_rect(
            layer.background_pill,
            phrase_bounds,
            layer.active_word_index,
            &word_bounds,
        );
        if let Some([px0, py0, px1, py1]) = active_pill_rect {
            min_x = min_x.min(px0);
            min_y = min_y.min(py0);
            max_x = max_x.max(px1);
            max_y = max_y.max(py1);
        }

        if let Some(outline) = layer.outline
            && outline.width_px > 0.0
            && outline.color.a > 0.0
            && let Some([gx0, gy0, gx1, gy1]) = phrase_bounds
        {
            let r = outline.width_px.ceil() as i32;
            min_x = min_x.min(gx0.saturating_sub(r));
            min_y = min_y.min(gy0.saturating_sub(r));
            max_x = max_x.max(gx1.saturating_add(r));
            max_y = max_y.max(gy1.saturating_add(r));
        }

        if let Some(shadow) = layer.shadow
            && shadow.color.a > 0.0
            && let Some([gx0, gy0, gx1, gy1]) = phrase_bounds
        {
            let ox = shadow.offset_x.round() as i32;
            let oy = shadow.offset_y.round() as i32;
            let blur_r = shadow.blur_px.ceil() as i32;
            min_x = min_x.min(gx0.saturating_add(ox).saturating_sub(blur_r));
            min_y = min_y.min(gy0.saturating_add(oy).saturating_sub(blur_r));
            max_x = max_x.max(gx1.saturating_add(ox).saturating_add(blur_r));
            max_y = max_y.max(gy1.saturating_add(oy).saturating_add(blur_r));
        }

        let origin_min_x = min_x.saturating_sub(RASTER_EDGE_PADDING);
        let origin_min_y = min_y.saturating_sub(RASTER_EDGE_PADDING);
        let tex_w = u32::try_from(
            max_x
                .saturating_add(RASTER_EDGE_PADDING)
                .saturating_sub(origin_min_x),
        )
        .map_err(|_| RenderError::TextLayoutExceededLimits {
            reason: "rasterized caption width overflow".to_string(),
        })?;
        let tex_h = u32::try_from(
            max_y
                .saturating_add(RASTER_EDGE_PADDING)
                .saturating_sub(origin_min_y),
        )
        .map_err(|_| RenderError::TextLayoutExceededLimits {
            reason: "rasterized caption height overflow".to_string(),
        })?;

        if tex_w == 0 || tex_h == 0 || tex_w > max_dim || tex_h > max_dim {
            return Err(RenderError::TextLayoutExceededLimits {
                reason: format!(
                    "rasterized caption texture ({tex_w}x{tex_h}) exceeds maximum dimension ({max_dim})"
                ),
            });
        }

        let pixel_count = (tex_w as usize)
            .checked_mul(tex_h as usize)
            .ok_or_else(|| RenderError::TextLayoutExceededLimits {
                reason: "rasterized caption pixel count overflow".to_string(),
            })?;
        let total_bytes = pixel_count
            .checked_mul(4)
            .ok_or_else(|| RenderError::TextLayoutExceededLimits {
                reason: "rasterized caption pixel buffer overflow".to_string(),
            })?;
        if total_bytes > MAX_TEXT_RASTER_BYTES {
            return Err(RenderError::TextLayoutExceededLimits {
                reason: format!(
                    "rasterized caption buffer ({total_bytes} bytes) exceeds limit ({MAX_TEXT_RASTER_BYTES} bytes)"
                ),
            });
        }

        let mut rgba8 = vec![0u8; total_bytes];

        // Pass 1: Background pill (behind phrase or behind active word).
        if let (Some(pill), Some(rect)) = (layer.background_pill, active_pill_rect)
            && pill.color.a > 0.0
        {
            draw_rounded_rect_over(
                &mut rgba8,
                tex_w as usize,
                tex_h as usize,
                [
                    rect[0].saturating_sub(origin_min_x),
                    rect[1].saturating_sub(origin_min_y),
                    rect[2].saturating_sub(origin_min_x),
                    rect[3].saturating_sub(origin_min_y),
                ],
                pill.corner_radius,
                color_to_u8(pill.color),
            );
        }

        // Build union alpha coverage mask once when shadow or outline is active.
        let need_shadow = layer.shadow.is_some_and(|s| s.color.a > 0.0);
        let need_outline = layer
            .outline
            .is_some_and(|o| o.width_px > 0.0 && o.color.a > 0.0);

        if need_shadow || need_outline {
            let mut glyph_mask = vec![0u8; pixel_count];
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
                        let cov = if glyph.is_color {
                            glyph
                                .data
                                .get(
                                    (gy.saturating_mul(gw).saturating_add(gx))
                                        .saturating_mul(4)
                                        .saturating_add(3),
                                )
                                .copied()
                                .unwrap_or(0)
                        } else {
                            glyph
                                .data
                                .get(gy.saturating_mul(gw).saturating_add(gx))
                                .copied()
                                .unwrap_or(0)
                        };
                        if cov == 0 {
                            continue;
                        }
                        if let Some(slot) =
                            glyph_mask.get_mut(dy.saturating_mul(tex_w as usize).saturating_add(dx))
                        {
                            *slot = blend_alpha_over(cov, *slot);
                        }
                    }
                }
            }

            // Pass 2: Drop shadow.
            if let Some(shadow) = layer.shadow
                && shadow.color.a > 0.0
            {
                composite_drop_shadow(
                    &mut rgba8,
                    &glyph_mask,
                    tex_w as usize,
                    tex_h as usize,
                    shadow,
                );
            }

            // Pass 3: Glyph outline / stroke.
            if let Some(outline) = layer.outline
                && outline.width_px > 0.0
                && outline.color.a > 0.0
            {
                composite_glyph_outline(
                    &mut rgba8,
                    &glyph_mask,
                    tex_w as usize,
                    tex_h as usize,
                    outline,
                );
            }
        }

        // Pass 4: Foreground styled glyphs (with exact karaoke progressive sweep for active word).
        let base_u8 = color_to_u8(layer.base_color);
        let active_u8 = color_to_u8(layer.active_color);

        for glyph in &placed {
            let dst_x0 = glyph.left.saturating_sub(origin_min_x);
            let dst_y0 = glyph.top.saturating_sub(origin_min_y);
            let gw = glyph.width as usize;
            let gh = glyph.height as usize;

            let word_opt = glyph.word_index.and_then(|wi| layer.words.get(wi));
            let is_karaoke_active = layer.mode == CaptionAnimationMode::Karaoke
                && word_opt.is_some_and(|w| w.state == CaptionWordState::Active);
            let karaoke_sweep_x = if is_karaoke_active {
                let wb = glyph
                    .word_index
                    .and_then(|wi| word_bounds.get(wi))
                    .and_then(|b| *b);
                let prog = word_opt.map_or(0.0, |w| w.progress.clamp(0.0, 1.0));
                wb.map(|[wx0, _, wx1, _]| {
                    let span = wx1.saturating_sub(wx0).max(1) as f32;
                    wx0 as f32 + span * prog
                })
            } else {
                None
            };
            let word_fill = word_opt.map_or(base_u8, |w| color_to_u8(w.color));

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

                    if glyph.is_color {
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
                        let fill = match karaoke_sweep_x {
                            Some(sweep_x) => {
                                let layout_px_x = glyph.left.saturating_add(gx as i32) as f32 + 0.5;
                                if layout_px_x <= sweep_x {
                                    active_u8
                                } else {
                                    base_u8
                                }
                            }
                            None => word_fill,
                        };
                        let eff_a = ((u16::from(cov) * u16::from(fill[3]) + 127) / 255) as u8;
                        blend_straight_rgba_over(dst, [fill[0], fill[1], fill[2], eff_a]);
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
            is_color: true,
        }))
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

        let [layout_width, layout_height] =
            compute_text_layout_bounds(&layout, layer.style.max_width);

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
        let mut rasters = GlyphRasters::default();
        let mut outline_length: f32 = 0.0;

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
                // Hinting runs programs stored in the font, so only bundled fonts are hinted.
                let is_bundled = self.is_bundled(font_data.data.id());
                let mut scaler = self
                    .scale_cx
                    .builder(font_ref)
                    .size(run.font_size())
                    .hint(is_bundled)
                    .normalized_coords(&coords)
                    .build();
                let glyph_images = rasters.for_run(
                    font_data.data.id(),
                    run.font_size(),
                    coords,
                );

                for glyph in glyph_run.positioned_glyphs() {
                    let glyph_id = u16::try_from(glyph.id).map_err(|_| {
                        RenderError::InvalidTextLayer {
                            reason: format!("glyph id {} exceeds 16-bit OpenType range", glyph.id),
                        }
                    })?;

                    let image = match glyph_images.entry(glyph_id) {
                        Entry::Occupied(known) => known.into_mut(),
                        Entry::Vacant(new) => new.insert(render_glyph(
                            &mut scaler,
                            glyph_id,
                            max_dim,
                            &mut outline_length,
                        )?),
                    };
                    let Some(image) = image else {
                        continue;
                    };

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
                        data: image.data.clone(),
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
        let (canonical_language, shaping_locale) = validate_text_layer(layer)?;
        self.shape_validated_text(
            &layer.text,
            &layer.style,
            canonical_language,
            shaping_locale,
        )
    }

    fn shape_validated_text(
        &mut self,
        text: &str,
        style: &TextStyle,
        canonical_language: String,
        shaping_locale: Option<Language>,
    ) -> Result<(Layout<[u8; 4]>, TextLayoutMetrics), RenderError> {
        let families = self.font_family_stack(text, &style.font_family)?;
        let mut builder = self
            .layout_cx
            .ranged_builder(&mut self.font_cx, text, 1.0, true);
        builder.push_default(StyleProperty::FontFamily(FontFamily::List(Cow::Owned(
            families,
        ))));
        builder.push_default(StyleProperty::FontSize(style.font_size));
        builder.push_default(StyleProperty::FontWeight(FontWeight::new(f32::from(
            style.font_weight,
        ))));
        builder.push_default(StyleProperty::Locale(shaping_locale));
        builder.push_default(StyleProperty::Brush([255, 255, 255, 255]));

        let mut layout = builder.build(text);
        layout.break_all_lines(style.max_width);
        layout.align(map_alignment(style.alignment), AlignmentOptions::default());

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
            language: canonical_language,
        };
        Ok((layout, metrics))
    }

    fn shape_caption_layout_inner(
        &mut self,
        layer: &EvaluatedCaptionLayer,
    ) -> Result<(Layout<[u8; 4]>, TextLayoutMetrics), RenderError> {
        let (canonical_language, shaping_locale) = validate_caption_layer(layer)?;

        let families = self.font_family_stack(&layer.full_text, &layer.font_family)?;
        let default_weight = layer
            .words
            .first()
            .map_or(700, |w| w.font_weight);
        let mut builder =
            self.layout_cx
                .ranged_builder(&mut self.font_cx, &layer.full_text, 1.0, true);
        builder.push_default(StyleProperty::FontFamily(FontFamily::List(Cow::Owned(
            families,
        ))));
        builder.push_default(StyleProperty::FontSize(layer.font_size));
        builder.push_default(StyleProperty::FontWeight(FontWeight::new(f32::from(
            default_weight,
        ))));
        builder.push_default(StyleProperty::Locale(shaping_locale));
        builder.push_default(StyleProperty::Brush(u32::MAX.to_le_bytes()));

        for (idx, word) in layer.words.iter().enumerate() {
            let word_size = (layer.font_size * word.scale).clamp(MIN_FONT_SIZE, MAX_FONT_SIZE);
            let range = word.byte_start..word.byte_end;
            builder.push(StyleProperty::FontSize(word_size), range.clone());
            builder.push(
                StyleProperty::FontWeight(FontWeight::new(f32::from(word.font_weight))),
                range.clone(),
            );
            builder.push(StyleProperty::Brush((idx as u32).to_le_bytes()), range);
        }

        let mut layout = builder.build(&layer.full_text);
        layout.break_all_lines(layer.max_width);
        layout.align(map_alignment(layer.alignment), AlignmentOptions::default());

        let mut line_count: usize = 0;
        let mut glyph_count: usize = 0;
        for line in layout.lines() {
            line_count = line_count.saturating_add(1);
            if line_count > MAX_TEXT_LINES {
                return Err(RenderError::TextLayoutExceededLimits {
                    reason: format!(
                        "caption line count exceeds maximum supported limit ({MAX_TEXT_LINES})"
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
                                "caption glyph count exceeds maximum supported limit ({MAX_TEXT_GLYPHS})"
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
                reason: "Parley produced non-finite caption layout dimensions".to_string(),
            });
        }

        let metrics = TextLayoutMetrics {
            width,
            height,
            line_count,
            glyph_count,
            language: canonical_language,
        };
        Ok((layout, metrics))
    }
}

fn register_bundled(
    collection: &mut Collection,
    faces: &mut Vec<RegisteredFace>,
    files: &[&'static [u8]],
) -> Vec<FamilyId> {
    let mut families = Vec::new();
    for &font_bytes in files {
        let blob = Blob::new(Arc::new(font_bytes));
        let blob_id = blob.id();
        for (family, _) in collection.register_fonts(blob, None) {
            faces.push(RegisteredFace {
                blob_id,
                family,
                is_bundled: true,
            });
            if !families.contains(&family) {
                families.push(family);
            }
        }
    }
    families
}

/// Glyph images by glyph id. `None` marks a glyph that draws nothing.
type GlyphImages = HashMap<u16, Option<Image>>;

/// Glyphs already rasterized for one text layer, so a repeated glyph is drawn only once.
#[derive(Default)]
struct GlyphRasters(HashMap<(u64, u32, Vec<i16>), GlyphImages>);

impl GlyphRasters {
    /// Returns the glyphs of one font at one size and variation, by glyph id.
    fn for_run(&mut self, blob_id: u64, font_size: f32, coords: Vec<i16>) -> &mut GlyphImages {
        self.0
            .entry((blob_id, font_size.to_bits(), coords))
            .or_default()
    }
}

/// Rasterizes the outline of one glyph, or returns `None` when it draws nothing.
///
/// Project fonts are untrusted, so the outline is drawn only once it is known to fit and to stay
/// within the layer's [`MAX_TEXT_OUTLINE_LENGTH`]. Embedded bitmaps are never read, because their
/// decoding and stated size cannot be bounded here.
fn render_glyph(
    scaler: &mut Scaler<'_>,
    glyph_id: u16,
    max_dim: u32,
    outline_length: &mut f32,
) -> Result<Option<Image>, RenderError> {
    let Some(outline) = scaler.scale_outline(glyph_id) else {
        return Ok(None);
    };
    if outline.points().is_empty() {
        return Ok(None);
    }
    let bounds = outline.bounds();
    let limit = max_dim as f32;
    // Written so that a NaN bound is rejected too. The offset limit keeps `f32` to `i32` placement
    // exact.
    let fits = bounds.width() <= limit
        && bounds.height() <= limit
        && [bounds.min.x, bounds.min.y, bounds.max.x, bounds.max.y]
            .iter()
            .all(|edge| edge.abs() <= MAX_GLYPH_OFFSET);
    if !fits {
        return Err(RenderError::TextLayoutExceededLimits {
            reason: format!("glyph outline exceeds maximum raster dimension ({max_dim})"),
        });
    }
    // Counts at least one pixel per point, so edges too short to cross a pixel are not free.
    let length: f32 = outline
        .points()
        .windows(2)
        .map(|edge| match edge {
            [from, to] => 1.0 + (to.x - from.x).abs() + (to.y - from.y).abs(),
            _ => 0.0,
        })
        .sum();
    *outline_length += length;
    // Written so that a NaN length is rejected too.
    let is_affordable = *outline_length <= MAX_TEXT_OUTLINE_LENGTH;
    if !is_affordable {
        return Err(RenderError::TextLayoutExceededLimits {
            reason: "glyph outlines are too complex to rasterize".to_string(),
        });
    }
    Ok(Render::new(&[Source::Outline])
        .format(Format::Alpha)
        .render(scaler, glyph_id)
        .filter(|image| image.placement.width > 0 && image.placement.height > 0))
}

thread_local! {
    static TEXT_MEASURE_ENGINE: RefCell<TextEngine> = RefCell::new(TextEngine::new());
}

/// Runs `measure` on a thread-local engine holding `fonts`, so repeated measurements reuse the font
/// collection and shaping contexts without cross-thread lock contention.
fn with_measure_engine<T>(fonts: &ProjectFonts, measure: impl FnOnce(&mut TextEngine) -> T) -> T {
    TEXT_MEASURE_ENGINE.with(|engine| match engine.try_borrow_mut() {
        Ok(mut engine) => {
            if engine.project_fonts() != fonts {
                *engine = TextEngine::with_project_fonts(fonts.clone());
            }
            measure(&mut engine)
        }
        Err(_) => measure(&mut TextEngine::with_project_fonts(fonts.clone())),
    })
}

/// Measures the exact Parley/HarfRust layout box in canvas pixels for styled text, matching the
/// quad extents used when rasterizing a text layer, and reports whether its family resolved.
pub fn measure_text(
    text: &str,
    language: &str,
    style: &TextStyle,
    fonts: &ProjectFonts,
) -> Result<TextMeasurement, RenderError> {
    with_measure_engine(fonts, |engine| engine.measure_text(text, language, style))
}

/// Measures the exact Parley/HarfRust layout box in canvas pixels for an evaluated animated caption
/// layer, preserving per-word `scale` and `font_weight` shaping to match the quad extents used when
/// rasterizing a caption layer, and reports whether its family resolved.
pub fn measure_caption(
    layer: &EvaluatedCaptionLayer,
    fonts: &ProjectFonts,
) -> Result<TextMeasurement, RenderError> {
    with_measure_engine(fonts, |engine| engine.measure_caption(layer))
}

/// Measures styled text with the bundled fonts only. See [`measure_text`].
pub fn measure_text_layout_bounds(
    text: &str,
    language: &str,
    style: &TextStyle,
) -> Result<[f32; 2], RenderError> {
    measure_text(text, language, style, &ProjectFonts::default()).map(|measured| measured.size)
}

fn compute_text_layout_bounds(layout: &Layout<[u8; 4]>, max_width: Option<f32>) -> [f32; 2] {
    let layout_width = max_width
        .map_or_else(
            || layout.full_width().max(layout.width()),
            |mw| mw.max(layout.full_width()),
        )
        .max(1.0);
    let layout_height = layout.height().max(1.0);
    [layout_width, layout_height]
}

fn count_explicit_lines(text: &str) -> usize {
    if text.is_empty() {
        return 0;
    }
    let mut lines: usize = 1;
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    let _ = chars.next();
                }
                lines = lines.saturating_add(1);
            }
            '\n' | '\u{000B}' | '\u{000C}' | '\u{0085}' | '\u{2028}' | '\u{2029}' => {
                lines = lines.saturating_add(1);
            }
            _ => {}
        }
    }
    lines
}

pub(crate) fn validate_caption_layer(
    layer: &EvaluatedCaptionLayer,
) -> Result<(String, Option<Language>), RenderError> {
    if layer.full_text.len() > MAX_TEXT_LAYER_BYTES {
        return Err(RenderError::InvalidTextLayer {
            reason: format!(
                "caption text length ({} bytes) exceeds maximum allowed limit ({MAX_TEXT_LAYER_BYTES} bytes)",
                layer.full_text.len()
            ),
        });
    }
    if layer.full_text.contains('\0') {
        return Err(RenderError::InvalidTextLayer {
            reason: "caption text content cannot contain NUL bytes".to_string(),
        });
    }
    if count_explicit_lines(&layer.full_text) > MAX_TEXT_LINES {
        return Err(RenderError::TextLayoutExceededLimits {
            reason: format!(
                "caption line count exceeds maximum supported limit ({MAX_TEXT_LINES})"
            ),
        });
    }
    validate_bcp47_language_tag(&layer.language).map_err(|err| RenderError::InvalidTextLayer {
        reason: err.to_string(),
    })?;
    let (canonical, shaping_locale) = resolve_bcp47_tag(&layer.language)?;

    if layer.font_family.trim().is_empty()
        || layer.font_family.len() > MAX_FONT_FAMILY_BYTES
        || layer.font_family.contains('\0')
        || layer.font_family.chars().any(char::is_control)
    {
        return Err(RenderError::InvalidTextLayer {
            reason: "caption font_family is invalid".to_string(),
        });
    }
    if !layer.font_size.is_finite()
        || layer.font_size < MIN_FONT_SIZE
        || layer.font_size > MAX_FONT_SIZE
    {
        return Err(RenderError::InvalidTextLayer {
            reason: "caption font_size must be finite and within [1.0, 1024.0]".to_string(),
        });
    }
    if let Some(mw) = layer.max_width
        && (!mw.is_finite() || mw <= 0.0 || mw > MAX_CANVAS_DIMENSION as f32)
    {
        return Err(RenderError::InvalidTextLayer {
            reason: "caption max_width must be finite, positive, and within canvas bounds"
                .to_string(),
        });
    }
    layer
        .base_color
        .validate()
        .map_err(|err| RenderError::InvalidTextLayer {
            reason: err.to_string(),
        })?;
    layer
        .active_color
        .validate()
        .map_err(|err| RenderError::InvalidTextLayer {
            reason: err.to_string(),
        })?;
    layer
        .spoken_color
        .validate()
        .map_err(|err| RenderError::InvalidTextLayer {
            reason: err.to_string(),
        })?;
    if let Some(pill) = layer.background_pill {
        pill.validate()
            .map_err(|err| RenderError::InvalidTextLayer {
                reason: err.to_string(),
            })?;
    }
    if let Some(outline) = layer.outline {
        outline
            .validate()
            .map_err(|err| RenderError::InvalidTextLayer {
                reason: err.to_string(),
            })?;
    }
    if let Some(shadow) = layer.shadow {
        shadow
            .validate()
            .map_err(|err| RenderError::InvalidTextLayer {
                reason: err.to_string(),
            })?;
    }
    layer
        .transform
        .validate()
        .map_err(|err| RenderError::InvalidTextLayer {
            reason: err.to_string(),
        })?;
    if !layer.opacity.is_finite() || !(0.0..=1.0).contains(&layer.opacity) {
        return Err(RenderError::InvalidTextLayer {
            reason: "caption layer opacity must be finite and within [0.0, 1.0]".to_string(),
        });
    }
    if layer.words.len() > usize::from(MAX_CAPTION_WORDS_PER_LINE) {
        return Err(RenderError::InvalidTextLayer {
            reason: "caption layer exceeds maximum words per line".to_string(),
        });
    }
    for word in &layer.words {
        if word.byte_start > word.byte_end
            || word.byte_end > layer.full_text.len()
            || !layer.full_text.is_char_boundary(word.byte_start)
            || !layer.full_text.is_char_boundary(word.byte_end)
        {
            return Err(RenderError::InvalidTextLayer {
                reason: "caption word byte range is invalid or not on UTF-8 char boundaries"
                    .to_string(),
            });
        }
        if !word.scale.is_finite() || !(MIN_CAPTION_SCALE..=MAX_CAPTION_SCALE).contains(&word.scale)
        {
            return Err(RenderError::InvalidTextLayer {
                reason: "caption word scale must be finite and within [0.25, 4.0]".to_string(),
            });
        }
        if !word.progress.is_finite() || !(0.0..=1.0).contains(&word.progress) {
            return Err(RenderError::InvalidTextLayer {
                reason: "caption word progress must be finite and within [0.0, 1.0]".to_string(),
            });
        }
        if word.font_weight < MIN_FONT_WEIGHT || word.font_weight > MAX_FONT_WEIGHT {
            return Err(RenderError::InvalidTextLayer {
                reason: "caption word font_weight must be within [1, 1000]".to_string(),
            });
        }
        word.color
            .validate()
            .map_err(|err| RenderError::InvalidTextLayer {
                reason: err.to_string(),
            })?;
    }

    Ok((canonical, shaping_locale))
}

fn update_bounds(bounds: &mut Option<[i32; 4]>, x0: i32, y0: i32, x1: i32, y1: i32) {
    match bounds {
        Some([bx0, by0, bx1, by1]) => {
            *bx0 = (*bx0).min(x0);
            *by0 = (*by0).min(y0);
            *bx1 = (*bx1).max(x1);
            *by1 = (*by1).max(y1);
        }
        None => {
            *bounds = Some([x0, y0, x1, y1]);
        }
    }
}

fn compute_caption_pill_rect(
    pill: Option<CaptionPillStyle>,
    phrase_bounds: Option<[i32; 4]>,
    active_word_index: Option<usize>,
    word_bounds: &[Option<[i32; 4]>],
) -> Option<[i32; 4]> {
    let pill = pill?;
    let base = match pill.scope {
        CaptionPillScope::None => return None,
        CaptionPillScope::Phrase => phrase_bounds?,
        CaptionPillScope::ActiveWord => {
            let idx = active_word_index?;
            *word_bounds.get(idx)?.as_ref()?
        }
    };
    let pad_x = pill.padding_x.round() as i32;
    let pad_y = pill.padding_y.round() as i32;
    Some([
        base[0].saturating_sub(pad_x),
        base[1].saturating_sub(pad_y),
        base[2].saturating_add(pad_x),
        base[3].saturating_add(pad_y),
    ])
}

fn color_to_u8(c: ColorRgba) -> [u8; 4] {
    [
        float_channel_to_u8(c.r),
        float_channel_to_u8(c.g),
        float_channel_to_u8(c.b),
        float_channel_to_u8(c.a),
    ]
}

fn draw_rounded_rect_over(
    rgba8: &mut [u8],
    tex_w: usize,
    tex_h: usize,
    rect: [i32; 4],
    corner_radius: f32,
    color: [u8; 4],
) {
    let [rx0, ry0, rx1, ry1] = rect;
    if rx1 <= rx0 || ry1 <= ry0 || color[3] == 0 {
        return;
    }

    let half_w = ((rx1 - rx0) as f32) * 0.5;
    let half_h = ((ry1 - ry0) as f32) * 0.5;
    let cx = (rx0 as f32) + half_w;
    let cy = (ry0 as f32) + half_h;
    let r = corner_radius.clamp(0.0, half_w.min(half_h));

    let y_start = ry0.saturating_sub(1).max(0) as usize;
    let y_end = (ry1.saturating_add(1).max(0) as usize).min(tex_h);
    let x_start = rx0.saturating_sub(1).max(0) as usize;
    let x_end = (rx1.saturating_add(1).max(0) as usize).min(tex_w);

    for py in y_start..y_end {
        let dy = ((py as f32 + 0.5) - cy).abs();
        let qy = dy - (half_h - r);
        for px in x_start..x_end {
            let dx = ((px as f32 + 0.5) - cx).abs();
            let qx = dx - (half_w - r);
            let outside = (qx.max(0.0).hypot(qy.max(0.0))) + qx.max(qy).min(0.0) - r;
            let cov = (0.5 - outside).clamp(0.0, 1.0);
            if cov <= 0.0 {
                continue;
            }
            let cov_u8 = (cov * 255.0).round() as u8;
            let eff_a = ((u16::from(cov_u8) * u16::from(color[3]) + 127) / 255) as u8;
            if eff_a == 0 {
                continue;
            }
            let dst_idx = (py.saturating_mul(tex_w).saturating_add(px)).saturating_mul(4);
            if let Some(dst) = rgba8.get_mut(dst_idx..dst_idx.saturating_add(4)) {
                blend_straight_rgba_over(dst, [color[0], color[1], color[2], eff_a]);
            }
        }
    }
}

fn composite_drop_shadow(
    rgba8: &mut [u8],
    glyph_mask: &[u8],
    tex_w: usize,
    tex_h: usize,
    shadow: CaptionShadowStyle,
) {
    let pixel_count = tex_w.saturating_mul(tex_h);
    let mut shifted = vec![0u8; pixel_count];
    let ox = shadow.offset_x.round() as i32;
    let oy = shadow.offset_y.round() as i32;

    for y in 0..tex_h {
        let Ok(dy) = usize::try_from((y as i32).saturating_add(oy)) else {
            continue;
        };
        if dy >= tex_h {
            continue;
        }
        let src_row = y.saturating_mul(tex_w);
        let dst_row = dy.saturating_mul(tex_w);
        for x in 0..tex_w {
            let cov = glyph_mask
                .get(src_row.saturating_add(x))
                .copied()
                .unwrap_or(0);
            if cov == 0 {
                continue;
            }
            let Ok(dx) = usize::try_from((x as i32).saturating_add(ox)) else {
                continue;
            };
            if dx < tex_w
                && let Some(slot) = shifted.get_mut(dst_row.saturating_add(dx))
            {
                *slot = (*slot).max(cov);
            }
        }
    }

    let blur_r = shadow.blur_px.round().clamp(0.0, 32.0) as usize;
    let final_mask = if blur_r > 0 {
        separable_box_blur(&shifted, tex_w, tex_h, blur_r)
    } else {
        shifted
    };

    let col = color_to_u8(shadow.color);
    for (idx, &cov) in final_mask.iter().enumerate() {
        if cov == 0 {
            continue;
        }
        let eff_a = ((u16::from(cov) * u16::from(col[3]) + 127) / 255) as u8;
        if eff_a == 0 {
            continue;
        }
        let dst_idx = idx.saturating_mul(4);
        if let Some(dst) = rgba8.get_mut(dst_idx..dst_idx.saturating_add(4)) {
            blend_straight_rgba_over(dst, [col[0], col[1], col[2], eff_a]);
        }
    }
}

fn separable_box_blur(src: &[u8], w: usize, h: usize, radius: usize) -> Vec<u8> {
    if radius == 0 || w == 0 || h == 0 {
        return src.to_vec();
    }
    let count = w.saturating_mul(h);
    let mut horiz = vec![0u8; count];
    let window = (radius.saturating_mul(2).saturating_add(1)) as u32;

    for y in 0..h {
        let row = y.saturating_mul(w);
        for x in 0..w {
            let x0 = x.saturating_sub(radius);
            let x1 = x.saturating_add(radius).min(w.saturating_sub(1));
            let mut sum: u32 = 0;
            for sx in x0..=x1 {
                sum = sum.saturating_add(u32::from(
                    src.get(row.saturating_add(sx)).copied().unwrap_or(0),
                ));
            }
            if let Some(slot) = horiz.get_mut(row.saturating_add(x)) {
                *slot = ((sum.saturating_add(window / 2)) / window).min(255) as u8;
            }
        }
    }

    let mut out = vec![0u8; count];
    for x in 0..w {
        for y in 0..h {
            let y0 = y.saturating_sub(radius);
            let y1 = y.saturating_add(radius).min(h.saturating_sub(1));
            let mut sum: u32 = 0;
            for sy in y0..=y1 {
                sum = sum.saturating_add(u32::from(
                    horiz
                        .get(sy.saturating_mul(w).saturating_add(x))
                        .copied()
                        .unwrap_or(0),
                ));
            }
            if let Some(slot) = out.get_mut(y.saturating_mul(w).saturating_add(x)) {
                *slot = ((sum.saturating_add(window / 2)) / window).min(255) as u8;
            }
        }
    }
    out
}

fn composite_glyph_outline(
    rgba8: &mut [u8],
    glyph_mask: &[u8],
    tex_w: usize,
    tex_h: usize,
    outline: CaptionOutlineStyle,
) {
    let radius = outline.width_px.ceil() as i32;
    if radius <= 0 {
        return;
    }

    let mut kernel: Vec<(i32, i32, u8)> = Vec::new();
    for dy in -radius..=radius {
        for dx in -radius..=radius {
            let dist = ((dx * dx + dy * dy) as f32).sqrt();
            let weight = ((outline.width_px + 0.5) - dist).clamp(0.0, 1.0);
            if weight > 0.0 {
                kernel.push((dx, dy, (weight * 255.0).round() as u8));
            }
        }
    }

    let pixel_count = tex_w.saturating_mul(tex_h);
    let mut dilated = vec![0u8; pixel_count];

    for y in 0..tex_h {
        let row = y.saturating_mul(tex_w);
        for x in 0..tex_w {
            let cov = glyph_mask.get(row.saturating_add(x)).copied().unwrap_or(0);
            if cov == 0 {
                continue;
            }
            let cov_u16 = u16::from(cov);
            for &(dx, dy, kw) in &kernel {
                let Ok(nx) = usize::try_from((x as i32).saturating_add(dx)) else {
                    continue;
                };
                let Ok(ny) = usize::try_from((y as i32).saturating_add(dy)) else {
                    continue;
                };
                if nx >= tex_w || ny >= tex_h {
                    continue;
                }
                let contrib = ((cov_u16 * u16::from(kw) + 127) / 255) as u8;
                if let Some(slot) = dilated.get_mut(ny.saturating_mul(tex_w).saturating_add(nx))
                    && contrib > *slot
                {
                    *slot = contrib;
                }
            }
        }
    }

    let col = color_to_u8(outline.color);
    for (idx, &cov) in dilated.iter().enumerate() {
        if cov == 0 {
            continue;
        }
        let eff_a = ((u16::from(cov) * u16::from(col[3]) + 127) / 255) as u8;
        if eff_a == 0 {
            continue;
        }
        let dst_idx = idx.saturating_mul(4);
        if let Some(dst) = rgba8.get_mut(dst_idx..dst_idx.saturating_add(4)) {
            blend_straight_rgba_over(dst, [col[0], col[1], col[2], eff_a]);
        }
    }
}

fn validate_text_inputs(
    text: &str,
    language: &str,
    style: &TextStyle,
) -> Result<(String, Option<Language>), RenderError> {
    if text.len() > MAX_TEXT_LAYER_BYTES {
        return Err(RenderError::InvalidTextLayer {
            reason: format!(
                "text length ({} bytes) exceeds maximum allowed limit ({MAX_TEXT_LAYER_BYTES} bytes)",
                text.len()
            ),
        });
    }
    if text.contains('\0') {
        return Err(RenderError::InvalidTextLayer {
            reason: "text layer content cannot contain NUL bytes".to_string(),
        });
    }
    if count_explicit_lines(text) > MAX_TEXT_LINES {
        return Err(RenderError::TextLayoutExceededLimits {
            reason: format!("text line count exceeds maximum supported limit ({MAX_TEXT_LINES})"),
        });
    }
    validate_bcp47_language_tag(language).map_err(|err| RenderError::InvalidTextLayer {
        reason: err.to_string(),
    })?;
    let (canonical, shaping_locale) = resolve_bcp47_tag(language)?;
    style
        .validate()
        .map_err(|err| RenderError::InvalidTextLayer {
            reason: err.to_string(),
        })?;
    if !style.font_size.is_finite() || style.font_size <= 0.0 {
        return Err(RenderError::InvalidTextLayer {
            reason: "font size must be finite and greater than zero".to_string(),
        });
    }
    Ok((canonical, shaping_locale))
}

pub(crate) fn validate_text_layer(
    layer: &EvaluatedTextLayer,
) -> Result<(String, Option<Language>), RenderError> {
    let validated = validate_text_inputs(&layer.text, &layer.language, &layer.style)?;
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
    Ok(validated)
}

/// Canonicalizes a validated BCP-47 language tag per RFC 5646 §2.1.1 case rules and adapts it
/// to an optional Parley/Parlance shaping `Language` (promoting extlang subtags such as
/// `zh-cmn-Hans-CN` -> `cmn-Hans-CN` and returning `None` for private-use-only tags like `x-studio`).
fn resolve_bcp47_tag(tag: &str) -> Result<(String, Option<Language>), RenderError> {
    let mut subtags = tag.split('-').peekable();
    let Some(raw_primary) = subtags.next() else {
        return Err(RenderError::InvalidTextLayer {
            reason: "missing primary BCP-47 subtag".to_string(),
        });
    };

    if raw_primary.eq_ignore_ascii_case("x") {
        let mut parts = vec!["x".to_string()];
        for s in subtags {
            parts.push(s.to_ascii_lowercase());
        }
        return Ok((parts.join("-"), None));
    }

    let primary = raw_primary.to_ascii_lowercase();
    let mut canonical_parts = vec![primary.clone()];
    let mut first_extlang: Option<String> = None;

    if (2..=3).contains(&primary.len()) {
        let mut ext_count = 0u8;
        while ext_count < 3 {
            let Some(&next) = subtags.peek() else {
                break;
            };
            if next.len() == 3 && next.bytes().all(|b| b.is_ascii_alphabetic()) {
                let lower = next.to_ascii_lowercase();
                if first_extlang.is_none() {
                    first_extlang = Some(lower.clone());
                }
                canonical_parts.push(lower);
                let _ = subtags.next();
                ext_count += 1;
            } else {
                break;
            }
        }
    }

    let mut script: Option<String> = None;
    let mut region: Option<String> = None;

    if let Some(&next) = subtags.peek()
        && next.len() == 4
        && next.bytes().all(|b| b.is_ascii_alphabetic())
    {
        let mut chars = next.chars();
        let title = match chars.next() {
            Some(first) => {
                let mut s = String::with_capacity(4);
                s.push(first.to_ascii_uppercase());
                for c in chars {
                    s.push(c.to_ascii_lowercase());
                }
                s
            }
            None => String::new(),
        };
        canonical_parts.push(title.clone());
        script = Some(title);
        let _ = subtags.next();
    }

    if let Some(&next) = subtags.peek() {
        let is_region = (next.len() == 2 && next.bytes().all(|b| b.is_ascii_alphabetic()))
            || (next.len() == 3 && next.bytes().all(|b| b.is_ascii_digit()));
        if is_region {
            let upper = next.to_ascii_uppercase();
            canonical_parts.push(upper.clone());
            region = Some(upper);
            let _ = subtags.next();
        }
    }

    for tail in subtags {
        canonical_parts.push(tail.to_ascii_lowercase());
    }

    let canonical = canonical_parts.join("-");

    if let Ok(parsed) = Language::parse(&canonical) {
        return Ok((canonical, Some(parsed)));
    }

    // Adapt valid extlang tags (e.g., `zh-cmn-Hans-CN`) to Parlance's `language[-Script][-REGION]`
    // representation by preferring the extlang subtag (RFC 5646 §4.5) and falling back to primary.
    let build_shaping_candidate = |lang: &str| -> String {
        let mut s = String::from(lang);
        if let Some(ref sc) = script {
            s.push('-');
            s.push_str(sc);
        }
        if let Some(ref reg) = region {
            s.push('-');
            s.push_str(reg);
        }
        s
    };

    if let Some(ref ext) = first_extlang
        && let Ok(parsed) = Language::parse(&build_shaping_candidate(ext))
    {
        return Ok((canonical, Some(parsed)));
    }

    if let Ok(parsed) = Language::parse(&build_shaping_candidate(&primary)) {
        return Ok((canonical, Some(parsed)));
    }

    Ok((canonical, None))
}

fn family_ids(collection: &mut Collection, family: &FontFamilyName<'_>) -> Vec<FamilyId> {
    match family {
        FontFamilyName::Named(name) => collection.family_id(name).into_iter().collect(),
        FontFamilyName::Generic(generic) => collection.generic_families(*generic).collect(),
    }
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
    use zonda_doc::{ColorRgba, Transform2D};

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

    #[test]
    fn shape_preserves_full_canonical_bcp47_and_handles_extlang_and_private_use() {
        let mut engine = TextEngine::new();

        let variant = sample_text_layer("Grüß Gott", "de-de-1901", Some(240.0));
        let m_var = engine.shape_text_layer(&variant).expect("shape variant");
        assert_eq!(m_var.language, "de-DE-1901");

        let extlang = sample_text_layer("Hello Mandarin", "zh-cmn-hans-cn", Some(240.0));
        let m_ext = engine.shape_text_layer(&extlang).expect("shape extlang");
        assert_eq!(m_ext.language, "zh-cmn-Hans-CN");
        assert!(m_ext.glyph_count > 0);

        let priv_use = sample_text_layer("Studio Copy", "X-Studio", Some(240.0));
        let m_priv = engine.shape_text_layer(&priv_use).expect("shape private-use");
        assert_eq!(m_priv.language, "x-studio");
        assert!(m_priv.glyph_count > 0);
    }

    #[test]
    fn measure_text_layout_bounds_matches_parley_shaping_and_raster_parity() {
        let mut engine = TextEngine::new();

        let english = sample_text_layer("Hello Zonda", "en", None);
        let english_bounds =
            measure_text_layout_bounds(&english.text, &english.language, &english.style)
                .expect("measure english");
        assert!(english_bounds[0].is_finite() && english_bounds[0] > 1.0);
        assert!(english_bounds[1].is_finite() && english_bounds[1] > 1.0);

        let spanish = sample_text_layer("¡Lanzamiento!", "es", None);
        let spanish_bounds =
            measure_text_layout_bounds(&spanish.text, &spanish.language, &spanish.style)
                .expect("measure spanish");
        assert!(spanish_bounds[0].is_finite() && spanish_bounds[0] > 1.0);
        assert!(spanish_bounds[1].is_finite() && spanish_bounds[1] > 1.0);

        let long_text = "Zonda renders deterministic multilingual typography across wrapped lines.";
        let unwrapped = sample_text_layer(long_text, "en", None);
        let wrapped = sample_text_layer(long_text, "en", Some(160.0));
        let unwrapped_bounds =
            measure_text_layout_bounds(&unwrapped.text, &unwrapped.language, &unwrapped.style)
                .expect("measure unwrapped");
        let wrapped_bounds =
            measure_text_layout_bounds(&wrapped.text, &wrapped.language, &wrapped.style)
                .expect("measure wrapped");
        assert!(
            wrapped_bounds[1] > unwrapped_bounds[1],
            "wrapping at max_width must increase measured height ({} <= {})",
            wrapped_bounds[1],
            unwrapped_bounds[1]
        );
        assert!(wrapped_bounds[0] >= 160.0);

        let mut doubled = spanish.clone();
        doubled.style.font_size = spanish.style.font_size * 2.0;
        let doubled_bounds =
            measure_text_layout_bounds(&doubled.text, &doubled.language, &doubled.style)
                .expect("measure doubled font_size");
        let width_ratio = doubled_bounds[0] / spanish_bounds[0];
        let height_ratio = doubled_bounds[1] / spanish_bounds[1];
        assert!(
            (1.75..=2.25).contains(&width_ratio),
            "doubling font_size should roughly double width (ratio={width_ratio})"
        );
        assert!(
            (1.75..=2.25).contains(&height_ratio),
            "doubling font_size should roughly double height (ratio={height_ratio})"
        );

        for layer in [&spanish, &wrapped] {
            let measured = measure_text_layout_bounds(&layer.text, &layer.language, &layer.style)
                .expect("measure parity layer");
            let shaped = engine.shape_text_layer(layer).expect("shape parity layer");
            let rasterized = engine
                .rasterize_text_layer(layer, 2048)
                .expect("rasterize parity layer")
                .expect("non-empty parity layer");

            assert_eq!(measured[0], rasterized.layout_width);
            assert_eq!(measured[1], rasterized.layout_height);
            assert_eq!(measured[1], shaped.height.max(1.0));
            assert!(measured[0] >= shaped.width.max(1.0));
        }

        let empty = sample_text_layer("", "en", None);
        let empty_bounds = measure_text_layout_bounds(&empty.text, &empty.language, &empty.style)
            .expect("measure empty");
        assert!(empty_bounds[0].is_finite() && empty_bounds[0] >= 1.0);
        assert!(empty_bounds[1].is_finite() && empty_bounds[1] >= 1.0);

        let spaces = sample_text_layer("   ", "es", Some(120.0));
        let spaces_bounds =
            measure_text_layout_bounds(&spaces.text, &spaces.language, &spaces.style)
                .expect("measure spaces");
        assert!(spaces_bounds[0].is_finite() && spaces_bounds[0] >= 120.0);
        assert!(spaces_bounds[1].is_finite() && spaces_bounds[1] >= 1.0);

        for bad_size in [0.0, -12.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut bad_style = spanish.style.clone();
            bad_style.font_size = bad_size;
            let err = measure_text_layout_bounds(&spanish.text, &spanish.language, &bad_style)
                .expect_err("invalid font_size must error");
            assert!(matches!(err, RenderError::InvalidTextLayer { .. }));
        }
    }

    #[test]
    fn measure_caption_respects_per_word_scale_and_weight_with_raster_parity() {
        use zonda_doc::{CaptionAnimationMode, CaptionWordState, EvaluatedCaptionWord};
        use zonda_time::Ticks;

        let make_caption = |active_scale: f32, active_weight: u16| EvaluatedCaptionLayer {
            track_id: "track-cap".to_string(),
            active_clip_id: Some("clip-cap".to_string()),
            active_word_index: Some(1),
            full_text: "Go BIGWORD".to_string(),
            language: "en".to_string(),
            mode: CaptionAnimationMode::Pop,
            font_family: "Liberation Sans".to_string(),
            font_size: 32.0,
            alignment: TextAlignment::Center,
            max_width: Some(180.0),
            base_color: ColorRgba::from_u8(255, 255, 255, 255),
            active_color: ColorRgba::from_u8(255, 220, 0, 255),
            spoken_color: ColorRgba::from_u8(255, 240, 120, 255),
            background_pill: None,
            outline: None,
            shadow: None,
            words: vec![
                EvaluatedCaptionWord {
                    clip_id: "w-0".to_string(),
                    word_index: 0,
                    text: "Go".to_string(),
                    byte_start: 0,
                    byte_end: 2,
                    state: CaptionWordState::Spoken,
                    timeline_in: Ticks::ZERO,
                    duration: Ticks::new(100),
                    elapsed_ticks: Ticks::new(100),
                    progress_bps: 10_000,
                    progress: 1.0,
                    scale: 1.0,
                    color: ColorRgba::from_u8(255, 240, 120, 255),
                    font_weight: 400,
                },
                EvaluatedCaptionWord {
                    clip_id: "w-1".to_string(),
                    word_index: 1,
                    text: "BIGWORD".to_string(),
                    byte_start: 3,
                    byte_end: 10,
                    state: CaptionWordState::Active,
                    timeline_in: Ticks::new(100),
                    duration: Ticks::new(100),
                    elapsed_ticks: Ticks::new(50),
                    progress_bps: 5_000,
                    progress: 0.5,
                    scale: active_scale,
                    color: ColorRgba::from_u8(255, 220, 0, 255),
                    font_weight: active_weight,
                },
            ],
            transform: Transform2D {
                x: 540.0,
                y: 960.0,
                scale_x: 1.0,
                scale_y: 1.0,
                rotation_deg: 0.0,
            },
            opacity: 1.0,
        };

        let base = make_caption(1.0, 400);
        let popped = make_caption(2.0, 900);

        let base_bounds = measure_caption(&base, &ProjectFonts::default())
            .expect("measure base caption")
            .size;
        let popped_bounds = measure_caption(&popped, &ProjectFonts::default())
            .expect("measure popped caption")
            .size;
        assert!(
            popped_bounds[0] > base_bounds[0] && popped_bounds[1] > base_bounds[1],
            "per-word 2x scaled heavy caption ({popped_bounds:?}) must measure strictly larger than base ({base_bounds:?})"
        );

        let mut engine = TextEngine::new();
        let rasterized = engine
            .rasterize_caption_layer(&popped, 2048)
            .expect("rasterize popped caption")
            .expect("non-empty popped caption");
        assert_eq!(popped_bounds[0], rasterized.layout_width);
        assert_eq!(popped_bounds[1], rasterized.layout_height);
    }

    #[test]
    fn explicit_line_break_amplification_rejected_before_parley_shaping() {
        use zonda_doc::CaptionAnimationMode;

        assert_eq!(count_explicit_lines(""), 0);
        assert_eq!(count_explicit_lines("hello"), 1);
        assert_eq!(count_explicit_lines("a\nb"), 2);
        assert_eq!(count_explicit_lines("a\r\nb"), 2);
        assert_eq!(count_explicit_lines("a\rb"), 2);
        assert_eq!(count_explicit_lines("a\u{2028}b"), 2);
        assert_eq!(count_explicit_lines("a\u{2029}b"), 2);
        assert_eq!(count_explicit_lines("a\n\r"), 3);

        let make_caption = |full_text: String| EvaluatedCaptionLayer {
            track_id: "track-cap".to_string(),
            active_clip_id: Some("clip-cap".to_string()),
            active_word_index: None,
            full_text,
            language: "en".to_string(),
            mode: CaptionAnimationMode::Pop,
            font_family: "Liberation Sans".to_string(),
            font_size: 32.0,
            alignment: TextAlignment::Center,
            max_width: Some(400.0),
            base_color: ColorRgba::from_u8(255, 255, 255, 255),
            active_color: ColorRgba::from_u8(255, 220, 0, 255),
            spoken_color: ColorRgba::from_u8(255, 240, 120, 255),
            background_pill: None,
            outline: None,
            shadow: None,
            words: Vec::new(),
            transform: Transform2D {
                x: 540.0,
                y: 960.0,
                scale_x: 1.0,
                scale_y: 1.0,
                rotation_deg: 0.0,
            },
            opacity: 1.0,
        };

        let payloads = [
            ("lf_32768", "a\n".repeat(32_768)),
            ("cr_3000", "a\r".repeat(3_000)),
            ("ls_3000", "a\u{2028}".repeat(3_000)),
            ("ps_3000", "a\u{2029}".repeat(3_000)),
            ("crlf_over_limit", "a\r\n".repeat(MAX_TEXT_LINES)),
        ];

        for (label, payload) in payloads {
            let cap = make_caption(payload.clone());
            let val_cap_err = validate_caption_layer(&cap)
                .expect_err("validate_caption_layer must reject before Parley shaping");
            assert!(
                matches!(val_cap_err, RenderError::TextLayoutExceededLimits { .. }),
                "validate_caption_layer `{label}` expected TextLayoutExceededLimits, got {val_cap_err:?}"
            );
            let meas_cap_err = measure_caption(&cap, &ProjectFonts::default())
                .expect_err("measure_caption must reject before Parley shaping");
            assert!(
                matches!(meas_cap_err, RenderError::TextLayoutExceededLimits { .. }),
                "measure_caption `{label}` expected TextLayoutExceededLimits, got {meas_cap_err:?}"
            );

            let txt = sample_text_layer(&payload, "en", Some(400.0));
            let val_txt_err = validate_text_layer(&txt)
                .expect_err("validate_text_layer must reject before Parley shaping");
            assert!(
                matches!(val_txt_err, RenderError::TextLayoutExceededLimits { .. }),
                "validate_text_layer `{label}` expected TextLayoutExceededLimits, got {val_txt_err:?}"
            );
            let meas_txt_err = measure_text_layout_bounds(&txt.text, &txt.language, &txt.style)
                .expect_err("measure_text_layout_bounds must reject before Parley shaping");
            assert!(
                matches!(meas_txt_err, RenderError::TextLayoutExceededLimits { .. }),
                "measure_text_layout_bounds `{label}` expected TextLayoutExceededLimits, got {meas_txt_err:?}"
            );
        }

        // Exact MAX_TEXT_LINES via CRLF (`\r\n` as a single break) must pass pre-shaping validation.
        let at_limit = format!("{}a", "a\r\n".repeat(MAX_TEXT_LINES - 1));
        assert!(validate_caption_layer(&make_caption(at_limit.clone())).is_ok());
        assert!(validate_text_layer(&sample_text_layer(&at_limit, "en", Some(400.0))).is_ok());
    }
}
