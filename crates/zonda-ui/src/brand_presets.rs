use std::collections::{BTreeMap, HashSet};

use rune::{El, ScrollSpec, Tx, col, el, row, text};
use rune_kit_core::{ControlSize, Kit, ListRow, ScrollBar};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use zonda_doc::{ColorRgba, MAX_CANVAS_DIMENSION, Project};

use crate::i18n::{FluentArgs, I18nCatalog};
use crate::kit::{zonda_button_quiet, zonda_kit, zonda_scroll_bar_style};
use crate::theme::{DirectionCTheme, doc_color_to_rune};

/// Namespaced `Project.ext` key storing the active Brand Kit metadata (`zonda-plugin` contract).
pub const BRAND_KIT_EXT_NAMESPACE: &str = "zonda.brand_kit";

/// Namespaced `Project.ext` prefix storing per-composition Platform Preset metadata.
pub const PLATFORM_PRESET_EXT_PREFIX: &str = "zonda.platform_preset";

/// Canonical display ordering for Zonda's four built-in Platform Presets.
pub const CANONICAL_PRESET_ORDER: [&str; 4] = ["9:16", "4:5", "1:1", "16:9"];

const PREFERRED_SWATCH_ORDER: [&str; 6] = [
    "primary",
    "secondary",
    "accent",
    "surface",
    "background",
    "text",
];
const MAX_PACK_ID_LEN: usize = 128;
const MAX_VISIBLE_SWATCHES: usize = 6;
const MAX_CATALOG_BRAND_KITS: usize = 128;
const MAX_CATALOG_PLATFORM_PRESETS: usize = 128;
const MAX_RAW_CATALOG_SCAN: usize = 256;
const MAX_PALETTE_ENTRIES: usize = 64;
const MAX_TYPOGRAPHY_ENTRIES: usize = 32;
const MAX_PLATFORMS_PER_PRESET: usize = 32;
const MAX_PACK_STRING_BYTES: usize = 512;

/// Discovery tier reported by `zondad` for a declarative plugin pack.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginPackSource {
    BuiltIn,
    Global,
    ProjectLocal,
}

/// Read-only UI view model for a discovered Brand Kit pack fetched from `zondad`.
#[derive(Debug, Clone, PartialEq)]
pub struct BrandKitItem {
    pub id: String,
    pub plugin_id: String,
    pub name: String,
    pub version: String,
    pub description: Option<String>,
    pub palette: BTreeMap<String, ColorRgba>,
    pub typography: BTreeMap<String, String>,
    pub source: PluginPackSource,
}

impl BrandKitItem {
    /// Returns palette color swatches ordered deterministically: canonical semantic tokens
    /// (`primary`, `secondary`, `accent`, `surface`, `background`, `text`) first, followed by
    /// any remaining custom tokens sorted lexicographically.
    pub fn ordered_swatches(&self) -> Vec<(String, ColorRgba)> {
        let mut out = Vec::with_capacity(self.palette.len());
        for key in PREFERRED_SWATCH_ORDER {
            if let Some(&color) = self.palette.get(key) {
                out.push((key.to_string(), color));
            }
        }
        for (key, &color) in &self.palette {
            if !PREFERRED_SWATCH_ORDER.contains(&key.as_str()) {
                out.push((key.clone(), color));
            }
        }
        out
    }
}

/// Read-only UI view model for a discovered Platform Preset pack fetched from `zondad`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlatformPresetItem {
    pub id: String,
    pub plugin_id: String,
    pub name: String,
    pub aspect_ratio: String,
    pub width: u32,
    pub height: u32,
    pub platforms: Vec<String>,
    pub source: PluginPackSource,
}

/// Decoded Brand Kit and Platform Preset catalog returned by `GET /v1/plugins` or `POST /v1/plugins/reload`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BrandPresetsCatalog {
    pub brand_kits: Vec<BrandKitItem>,
    pub platform_presets: Vec<PlatformPresetItem>,
    pub has_custom_video_gen_tool: bool,
    pub warning_count: usize,
}

impl BrandPresetsCatalog {
    /// Parses a `/v1/plugins` JSON payload into a deterministically ordered [`BrandPresetsCatalog`]
    /// without panicking on missing or malformed optional entries.
    pub fn from_plugins_json(value: &Value) -> Result<Self, String> {
        let root = value
            .as_object()
            .ok_or_else(|| "plugins payload must be a JSON object".to_string())?;

        let warning_count = root
            .get("warnings")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);

        let mut brand_kits = Vec::new();
        if let Some(kits_val) = root.get("brand_kits") {
            let kits_arr = kits_val
                .as_array()
                .ok_or_else(|| "brand_kits field must be a JSON array".to_string())?;
            brand_kits.reserve(kits_arr.len().min(MAX_CATALOG_BRAND_KITS));
            for entry in kits_arr.iter().take(MAX_RAW_CATALOG_SCAN) {
                if brand_kits.len() >= MAX_CATALOG_BRAND_KITS {
                    break;
                }
                if let Some(item) = parse_brand_kit_entry(entry) {
                    brand_kits.push(item);
                }
            }
        }
        brand_kits.sort_by(|a, b| a.id.cmp(&b.id));

        let mut platform_presets = Vec::new();
        if let Some(presets_val) = root.get("platform_presets") {
            let presets_arr = presets_val
                .as_array()
                .ok_or_else(|| "platform_presets field must be a JSON array".to_string())?;
            platform_presets.reserve(presets_arr.len().min(MAX_CATALOG_PLATFORM_PRESETS));
            for entry in presets_arr.iter().take(MAX_RAW_CATALOG_SCAN) {
                if platform_presets.len() >= MAX_CATALOG_PLATFORM_PRESETS {
                    break;
                }
                if let Some(item) = parse_platform_preset_entry(entry) {
                    platform_presets.push(item);
                }
            }
        }
        platform_presets.sort_by(|a, b| {
            let rank_a = canonical_preset_rank(&a.id);
            let rank_b = canonical_preset_rank(&b.id);
            rank_a.cmp(&rank_b).then_with(|| a.id.cmp(&b.id))
        });

        let has_custom_video_gen_tool = root
            .get("media_tools")
            .and_then(Value::as_array)
            .is_some_and(|tools| {
                tools.iter().take(MAX_RAW_CATALOG_SCAN).any(|entry| {
                    let source = parse_source(entry.get("source"));
                    let is_video_gen = entry
                        .get("tool")
                        .and_then(|t| t.get("kind"))
                        .and_then(Value::as_str)
                        == Some("video_gen");
                    is_video_gen && source != PluginPackSource::BuiltIn
                })
            });

        Ok(Self {
            brand_kits,
            platform_presets,
            has_custom_video_gen_tool,
            warning_count,
        })
    }
}

fn canonical_preset_rank(id: &str) -> usize {
    CANONICAL_PRESET_ORDER
        .iter()
        .position(|&canonical| canonical == id)
        .unwrap_or(CANONICAL_PRESET_ORDER.len())
}

fn parse_source(value: Option<&Value>) -> PluginPackSource {
    match value.and_then(Value::as_str) {
        Some("global") => PluginPackSource::Global,
        Some("project_local") => PluginPackSource::ProjectLocal,
        _ => PluginPackSource::BuiltIn,
    }
}

fn parse_color_channel(map: &serde_json::Map<String, Value>, key: &str) -> Option<f32> {
    let val = map.get(key)?.as_f64()?;
    if !val.is_finite() || !(0.0..=1.0).contains(&val) {
        return None;
    }
    Some(val as f32)
}

fn parse_color_value(value: &Value) -> Option<ColorRgba> {
    match value {
        Value::Object(map) => {
            if map.len() != 4 {
                return None;
            }
            let r = parse_color_channel(map, "r")?;
            let g = parse_color_channel(map, "g")?;
            let b = parse_color_channel(map, "b")?;
            let a = parse_color_channel(map, "a")?;
            Some(ColorRgba { r, g, b, a })
        }
        Value::String(s) => parse_hex_rgba(s),
        _ => None,
    }
}

fn parse_hex_rgba(raw: &str) -> Option<ColorRgba> {
    let hex = raw.strip_prefix('#')?;
    let bytes = hex.as_bytes();
    if (bytes.len() != 6 && bytes.len() != 8) || !bytes.iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    let r = u8::from_str_radix(hex.get(0..2)?, 16).ok()?;
    let g = u8::from_str_radix(hex.get(2..4)?, 16).ok()?;
    let b = u8::from_str_radix(hex.get(4..6)?, 16).ok()?;
    let a = if bytes.len() == 8 {
        u8::from_str_radix(hex.get(6..8)?, 16).ok()?
    } else {
        255
    };
    Some(ColorRgba::from_u8(r, g, b, a))
}

fn bounded_str(raw: &str, max_bytes: usize) -> Option<String> {
    if raw.len() > max_bytes || raw.contains('\0') {
        return None;
    }
    Some(raw.to_string())
}

fn parse_brand_kit_entry(entry: &Value) -> Option<BrandKitItem> {
    let obj = entry.as_object()?;
    let kit_obj = obj.get("brand_kit")?.as_object()?;
    let id = kit_obj.get("id")?.as_str()?.to_string();
    validate_pack_id(&id).ok()?;
    let name = bounded_str(kit_obj.get("name")?.as_str()?, MAX_PACK_STRING_BYTES)?;
    let version = kit_obj
        .get("version")
        .and_then(Value::as_str)
        .and_then(|s| bounded_str(s, MAX_PACK_ID_LEN))
        .unwrap_or_else(|| "0.1.0".to_string());
    let description = kit_obj
        .get("description")
        .and_then(Value::as_str)
        .and_then(|s| bounded_str(s, MAX_PACK_STRING_BYTES));
    let plugin_id = obj
        .get("plugin_id")
        .and_then(Value::as_str)
        .and_then(|s| bounded_str(s, MAX_PACK_ID_LEN))
        .unwrap_or_default();
    let source = parse_source(obj.get("source"));

    let mut palette = BTreeMap::new();
    if let Some(pal_obj) = kit_obj.get("palette").and_then(Value::as_object) {
        for (k, v) in pal_obj.iter().take(MAX_PALETTE_ENTRIES) {
            if k.len() <= MAX_PACK_ID_LEN
                && !k.contains('\0')
                && let Some(color) = parse_color_value(v)
            {
                palette.insert(k.clone(), color);
            }
        }
    }

    let mut typography = BTreeMap::new();
    if let Some(typo_obj) = kit_obj.get("typography").and_then(Value::as_object) {
        for (k, v) in typo_obj.iter().take(MAX_TYPOGRAPHY_ENTRIES) {
            if k.len() <= MAX_PACK_ID_LEN
                && !k.contains('\0')
                && let Some(font) = v.as_str().and_then(|s| bounded_str(s, MAX_PACK_STRING_BYTES))
            {
                typography.insert(k.clone(), font);
            }
        }
    }

    Some(BrandKitItem {
        id,
        plugin_id,
        name,
        version,
        description,
        palette,
        typography,
        source,
    })
}

fn parse_platform_preset_entry(entry: &Value) -> Option<PlatformPresetItem> {
    let obj = entry.as_object()?;
    let preset_obj = obj.get("preset")?.as_object()?;
    let id = preset_obj.get("id")?.as_str()?.to_string();
    validate_pack_id(&id).ok()?;
    let name = bounded_str(preset_obj.get("name")?.as_str()?, MAX_PACK_STRING_BYTES)?;
    let aspect_ratio = preset_obj
        .get("aspect_ratio")
        .and_then(Value::as_str)
        .and_then(|s| bounded_str(s, MAX_PACK_ID_LEN))
        .unwrap_or_else(|| id.clone());
    let width = u32::try_from(preset_obj.get("width")?.as_u64()?).ok()?;
    let height = u32::try_from(preset_obj.get("height")?.as_u64()?).ok()?;
    if width == 0
        || height == 0
        || width > MAX_CANVAS_DIMENSION
        || height > MAX_CANVAS_DIMENSION
    {
        return None;
    }
    let platforms = preset_obj
        .get("platforms")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .take(MAX_PLATFORMS_PER_PRESET)
                .filter_map(Value::as_str)
                .filter_map(|s| bounded_str(s, MAX_PACK_ID_LEN))
                .collect()
        })
        .unwrap_or_default();
    let plugin_id = obj
        .get("plugin_id")
        .and_then(Value::as_str)
        .and_then(|s| bounded_str(s, MAX_PACK_ID_LEN))
        .unwrap_or_default();
    let source = parse_source(obj.get("source"));

    Some(PlatformPresetItem {
        id,
        plugin_id,
        name,
        aspect_ratio,
        width,
        height,
        platforms,
        source,
    })
}

/// Validates a Brand Kit or Platform Preset identifier before dispatching to `zondad`.
///
/// Rejects empty/whitespace strings, control characters, path separators, parent-traversal
/// segments (`..`), and excessively long identifiers without panicking.
pub fn validate_pack_id(id: &str) -> Result<(), String> {
    if id.is_empty() || id.len() > MAX_PACK_ID_LEN {
        return Err("pack identifier must be 1..=128 bytes".to_string());
    }
    if id.contains("..") || id.starts_with('.') || id.ends_with('.') {
        return Err("pack identifier cannot contain relative dot segments".to_string());
    }
    if id.contains('/') || id.contains('\\') {
        return Err("pack identifier cannot contain path separators".to_string());
    }
    if id
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || c == '\0')
    {
        return Err("pack identifier cannot contain whitespace or control characters".to_string());
    }
    Ok(())
}

/// Reads the currently applied Brand Kit identifier from `project.ext["zonda.brand_kit"]`,
/// returning `None` cleanly on absent or malformed extension entries.
pub fn active_brand_kit_id(project: &Project) -> Option<String> {
    let raw = project
        .ext
        .get(BRAND_KIT_EXT_NAMESPACE)?
        .as_object()?
        .get("brand_kit_id")?
        .as_str()?;
    validate_pack_id(raw).ok()?;
    Some(raw.to_string())
}

/// Reads the currently applied Platform Preset identifier for `composition_id` from
/// `project.ext["zonda.platform_preset.<composition_id>"]`, returning `None` on absent or
/// malformed extension entries.
pub fn active_platform_preset_id(project: &Project, composition_id: &str) -> Option<String> {
    validate_pack_id(composition_id).ok()?;
    let key = format!("{PLATFORM_PRESET_EXT_PREFIX}.{composition_id}");
    let raw = project
        .ext
        .get(&key)?
        .as_object()?
        .get("preset_id")?
        .as_str()?;
    validate_pack_id(raw).ok()?;
    Some(raw.to_string())
}

/// Resolves the active composition identifier for Platform Preset operations across both static
/// and timed compositions.
pub fn resolve_active_composition_id(
    project: &Project,
    selected_deliverable_id: Option<&str>,
    selected_composition_id: Option<&str>,
) -> Option<String> {
    selected_deliverable_id
        .and_then(|deliv_id| project.deliverables.get(deliv_id))
        .map(|deliv| deliv.composition_id.as_str())
        .filter(|cid| project.compositions.contains_key(*cid))
        .or_else(|| {
            selected_composition_id.filter(|cid| project.compositions.contains_key(*cid))
        })
        .or_else(|| {
            project
                .deliverables
                .values()
                .map(|deliv| deliv.composition_id.as_str())
                .find(|cid| project.compositions.contains_key(*cid))
        })
        .or_else(|| project.compositions.keys().next().map(String::as_str))
        .map(str::to_string)
}

/// Sanitizes an arbitrary pack identifier into a stable lowercase Rune element key segment.
pub fn sanitize_key_segment(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_dot = false;
    for ch in raw.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_lowercase() || lower.is_ascii_digit() || matches!(lower, '_' | '-') {
            out.push(lower);
            prev_dot = false;
        } else if lower == '.' {
            if !prev_dot {
                out.push('.');
                prev_dot = true;
            }
        } else {
            out.push('-');
            prev_dot = false;
        }
    }
    let trimmed = out.trim_matches('.');
    if trimmed.is_empty() {
        "pack".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Returns the deterministic Rune element key for a Brand Kit selector item.
pub fn brand_kit_element_key(brand_kit_id: &str) -> String {
    format!("brand-kit-item-{}", sanitize_key_segment(brand_kit_id))
}

/// Returns the deterministic Rune element key for a Platform Preset selector item.
pub fn platform_preset_element_key(preset_id: &str) -> String {
    format!("platform-preset-item-{}", sanitize_key_segment(preset_id))
}

fn allocate_unique_key_segment(seen: &mut HashSet<String>, raw_id: &str) -> String {
    let base = sanitize_key_segment(raw_id);
    if seen.insert(base.clone()) {
        return base;
    }
    for suffix in 2u32..=999 {
        let candidate = format!("{base}-{suffix}");
        if seen.insert(candidate.clone()) {
            return candidate;
        }
    }
    format!("{base}-{}", seen.len().saturating_add(1))
}

/// Immutable inputs needed to render the Left Sidebar Brand Kits & Platform Presets panel.
pub struct BrandPresetsViewModel<'a> {
    pub catalog: &'a I18nCatalog,
    pub theme: DirectionCTheme,
    pub plugins_catalog: Option<&'a BrandPresetsCatalog>,
    pub active_project: Option<&'a Project>,
    pub active_composition_id: Option<&'a str>,
}

/// Renders the Left Sidebar Brand Kit and Platform Preset selector sections with Direction C
/// styling: each kit or preset is a list row, the applied one is the selected row, and a kit
/// shows its color swatches. All text is Fluent BCP-47 localized.
pub fn view_brand_presets_panel<S: 'static>(
    vm: &BrandPresetsViewModel<'_>,
    on_apply_brand_kit: impl Fn(&mut S, String) + Clone + 'static,
    on_apply_platform_preset: impl Fn(&mut S, String, String) + Clone + 'static,
    on_reload_plugins: impl Fn(&mut S) + Clone + 'static,
) -> El {
    let kit = zonda_kit(&vm.theme);
    let mut overlays = Vec::new();
    view_brand_presets_panel_with_overlays(
        vm,
        &kit,
        &mut overlays,
        on_apply_brand_kit,
        on_apply_platform_preset,
        on_reload_plugins,
    )
}

/// Renders the Brand Kits & Platform Presets panel with a caller-supplied [`Kit`] and overlay
/// sink, for Shell wiring that pushes kit popovers into the root layer.
pub(crate) fn view_brand_presets_panel_with_overlays<S: 'static>(
    vm: &BrandPresetsViewModel<'_>,
    kit: &Kit,
    _overlays: &mut Vec<El>,
    on_apply_brand_kit: impl Fn(&mut S, String) + Clone + 'static,
    on_apply_platform_preset: impl Fn(&mut S, String, String) + Clone + 'static,
    on_reload_plugins: impl Fn(&mut S) + Clone + 'static,
) -> El {
    /// Horizontal inset shared by the rows, headings, hints and the Reload button, so their text
    /// starts and ends in the same columns.
    const ROW_PX: f32 = 8.0;
    let t = vm.theme;
    let has_project = vm.active_project.is_some();
    let active_kit = vm.active_project.and_then(active_brand_kit_id);
    let active_preset = match (vm.active_project, vm.active_composition_id) {
        (Some(proj), Some(comp_id)) => active_platform_preset_id(proj, comp_id),
        _ => None,
    };

    let brand_kits_heading = vm.catalog.lookup("brand-presets-brand-kits-heading");
    let platform_presets_heading = vm.catalog.lookup("brand-presets-platform-presets-heading");
    let active_badge_label = vm.catalog.lookup("brand-presets-active-badge");
    let reload_label = vm.catalog.lookup("brand-presets-reload");
    let reload_tooltip = vm.catalog.lookup("brand-presets-reload-tooltip");

    let reload_cb = on_reload_plugins;
    let reload_visible_label = reload_label.clone();
    let reload_btn = zonda_button_quiet(reload_label, kit)
        .control_size(ControlSize::Regular)
        .help(reload_tooltip)
        .label_with(move |_font, ink| {
            text(reload_visible_label)
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::sans(11.5, 500.0))
                .color(ink)
        })
        .on_press(move |s: &mut S, tx: &mut Tx| {
            tx.instant();
            reload_cb(s);
        })
        .build(kit)
        .key("btn-reload-plugins")
        .px(ROW_PX)
        .shrink();

    let brand_kits_header = row()
        .key("brand-kits-header")
        .w_full()
        .min_w(0.0)
        .pl(ROW_PX)
        .items_center()
        .justify_between()
        .gap(6.0)
        .child(
            text(brand_kits_heading)
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::sans(11.0, 600.0))
                .color(t.text_muted),
        )
        .child(reload_btn);

    let mut brand_kits_section = col()
        .key("brand-kits-section")
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .child(brand_kits_header);

    if !has_project {
        let hint = vm.catalog.lookup("brand-presets-no-project");
        brand_kits_section = brand_kits_section.child(
            text(hint)
                .key("brand-presets-no-project-hint")
                .w_full()
                .min_w(0.0)
                .px(ROW_PX)
                .wrap()
                .font(DirectionCTheme::sans(11.5, 400.0).lh(16.0))
                .color(t.text_muted),
        );
    }

    let kits = vm
        .plugins_catalog
        .map(|c| c.brand_kits.as_slice())
        .unwrap_or(&[]);

    if kits.is_empty() {
        let empty = vm.catalog.lookup("brand-presets-empty-kits");
        brand_kits_section = brand_kits_section.child(
            el().key("brand-kits-empty")
                .w_full()
                .min_w(0.0)
                .px(ROW_PX)
                .child(
                    text(empty)
                        .w_full()
                        .min_w(0.0)
                        .wrap()
                        .font(DirectionCTheme::sans(11.5, 400.0).lh(16.0))
                        .color(t.text_muted),
                ),
        );
    } else {
        let mut seen_kit_keys = HashSet::with_capacity(kits.len());
        for kit_item in kits {
            let seg = allocate_unique_key_segment(&mut seen_kit_keys, &kit_item.id);
            let is_active = active_kit.as_deref() == Some(kit_item.id.as_str());
            let mut tip_args = FluentArgs::new();
            tip_args.set("name", kit_item.name.clone());
            let tip = vm.catalog.lookup_args("brand-kit-apply-tooltip", &tip_args);

            let mut title_row = row()
                .key(format!("brand-kit-title-row-{seg}"))
                .w_full()
                .min_w(0.0)
                .items_center()
                .justify_between()
                .gap(6.0)
                .child(
                    text(kit_item.name.clone())
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate()
                        .font(DirectionCTheme::sans(
                            12.0,
                            if is_active { 600.0 } else { 500.0 },
                        ))
                        .color(if !has_project {
                            t.text_muted
                        } else if is_active {
                            t.text_primary
                        } else {
                            t.text_secondary
                        }),
                );

            if is_active {
                title_row = title_row.child(
                    el().key(format!("brand-kit-active-badge-{seg}")).child(
                        text(active_badge_label.clone())
                            .font(DirectionCTheme::sans(11.0, 500.0))
                            .color(t.accent_amber),
                    ),
                );
            }

            let mut swatch_row = row()
                .key(format!("brand-kit-swatches-{seg}"))
                .w_full()
                .min_w(0.0)
                .items_center()
                .gap(4.0);

            for (idx, (_token, rgba)) in kit_item
                .ordered_swatches()
                .into_iter()
                .take(MAX_VISIBLE_SWATCHES)
                .enumerate()
            {
                swatch_row = swatch_row.child(
                    el().key(format!("brand-kit-swatch-{seg}-{idx}"))
                        .size(13.0, 13.0)
                        .fill(doc_color_to_rune(rgba))
                        .border(1.0, t.border_strong)
                        .a11y_hidden(),
                );
            }

            let title_block = col()
                .w_full()
                .min_w(0.0)
                .gap(6.0)
                .child(title_row)
                .child(swatch_row);

            let row_fill = if is_active {
                t.bg_surface_raised
            } else {
                t.bg_surface
            };
            let mut kit_builder = ListRow::new(kit_item.name.clone())
                .key(format!("brand-kit-item-{seg}"))
                .control_size(ControlSize::Small)
                .selected(is_active)
                .title_with(move |_font, _ink| title_block);

            if has_project {
                let kit_id = kit_item.id.clone();
                let apply_cb = on_apply_brand_kit.clone();
                kit_builder = kit_builder.on_press(move |s: &mut S, tx: &mut Tx| {
                    tx.instant();
                    apply_cb(s, kit_id.clone());
                });
            }

            let kit_row = kit_builder
                .build(kit)
                .fill(row_fill)
                .help(tip)
                .px(ROW_PX)
                .py(6.0);

            brand_kits_section = brand_kits_section.child(kit_row);
        }
    }

    let mut presets_section = col()
        .key("platform-presets-section")
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .child(
            text(platform_presets_heading)
                .key("platform-presets-header")
                .w_full()
                .min_w(0.0)
                .px(ROW_PX)
                .truncate()
                .font(DirectionCTheme::sans(11.0, 600.0))
                .color(t.text_muted),
        );

    let active_comp_id = vm.active_composition_id;
    let can_apply_preset = has_project && active_comp_id.is_some();

    if has_project && active_comp_id.is_none() {
        let no_comp = vm.catalog.lookup("brand-presets-no-composition");
        presets_section = presets_section.child(
            text(no_comp)
                .key("platform-presets-no-comp-hint")
                .w_full()
                .min_w(0.0)
                .px(ROW_PX)
                .wrap()
                .font(DirectionCTheme::sans(11.5, 400.0).lh(16.0))
                .color(t.text_muted),
        );
    }

    let presets = vm
        .plugins_catalog
        .map(|c| c.platform_presets.as_slice())
        .unwrap_or(&[]);

    if presets.is_empty() {
        let empty = vm.catalog.lookup("brand-presets-empty-presets");
        presets_section = presets_section.child(
            el().key("platform-presets-empty")
                .w_full()
                .min_w(0.0)
                .px(ROW_PX)
                .child(
                    text(empty)
                        .w_full()
                        .min_w(0.0)
                        .wrap()
                        .font(DirectionCTheme::sans(11.5, 400.0).lh(16.0))
                        .color(t.text_muted),
                ),
        );
    } else {
        let mut seen_preset_keys = HashSet::with_capacity(presets.len());
        for preset in presets {
            let seg = allocate_unique_key_segment(&mut seen_preset_keys, &preset.id);
            let is_active = active_preset.as_deref() == Some(preset.id.as_str());

            let mut dim_args = FluentArgs::new();
            dim_args.set("width", preset.width as i64);
            dim_args.set("height", preset.height as i64);
            let dims_text = vm
                .catalog
                .lookup_args("brand-presets-dimensions-label", &dim_args);

            let mut tip_args = FluentArgs::new();
            tip_args.set("name", preset.name.clone());
            tip_args.set("width", preset.width as i64);
            tip_args.set("height", preset.height as i64);
            let tip = vm
                .catalog
                .lookup_args("platform-preset-apply-tooltip", &tip_args);

            // The aspect ratio leads each row in a fixed-width column so the names line up.
            let ratio_label = el()
                .key(format!("platform-preset-ratio-{seg}"))
                .w(40.0)
                .child(
                    text(preset.aspect_ratio.clone())
                        .w_full()
                        .min_w(0.0)
                        .truncate()
                        .font(DirectionCTheme::mono_tabular(11.0, 500.0))
                        .color(if can_apply_preset {
                            t.text_secondary
                        } else {
                            t.text_muted
                        }),
                );

            let info_col = col()
                .key(format!("platform-preset-info-{seg}"))
                .grow(1.0)
                .min_w(0.0)
                .gap(1.0)
                .child(
                    text(preset.name.clone())
                        .w_full()
                        .min_w(0.0)
                        .truncate()
                        .font(DirectionCTheme::sans(
                            12.0,
                            if is_active { 600.0 } else { 500.0 },
                        ))
                        .color(if !can_apply_preset {
                            t.text_muted
                        } else if is_active {
                            t.text_primary
                        } else {
                            t.text_secondary
                        }),
                )
                .child(
                    text(dims_text)
                        .w_full()
                        .min_w(0.0)
                        .truncate()
                        .font(DirectionCTheme::mono_tabular(10.5, 400.0))
                        .color(t.text_muted),
                );

            let left_row = row()
                .key(format!("platform-preset-left-{seg}"))
                .w_full()
                .min_w(0.0)
                .items_center()
                .gap(8.0)
                .child(ratio_label)
                .child(info_col);

            let row_fill = if is_active {
                t.bg_surface_raised
            } else {
                t.bg_surface
            };
            let mut preset_builder = ListRow::new(preset.name.clone())
                .key(format!("platform-preset-item-{seg}"))
                .control_size(ControlSize::Small)
                .selected(is_active)
                .title_with(move |_font, _ink| left_row);

            if is_active {
                preset_builder = preset_builder.trailing_accessory(
                    el().key(format!("platform-preset-active-badge-{seg}")).child(
                        text(active_badge_label.clone())
                            .font(DirectionCTheme::sans(11.0, 500.0))
                            .color(t.accent_amber),
                    ),
                );
            }

            if can_apply_preset && let Some(comp_id) = active_comp_id {
                let comp_owned = comp_id.to_string();
                let preset_owned = preset.id.clone();
                let apply_cb = on_apply_platform_preset.clone();
                preset_builder = preset_builder.on_press(move |s: &mut S, tx: &mut Tx| {
                    tx.instant();
                    apply_cb(s, comp_owned.clone(), preset_owned.clone());
                });
            }

            let preset_row = preset_builder
                .build(kit)
                .fill(row_fill)
                .help(tip)
                .px(ROW_PX)
                .h(38.0);

            presets_section = presets_section.child(preset_row);
        }
    }

    col()
        .key("brand-presets-panel")
        .w_full()
        .min_w(0.0)
        .max_h(360.0)
        .gap(14.0)
        .child(brand_kits_section)
        .child(presets_section)
        .scroll(ScrollSpec::default())
        .scroll_bar_styled(zonda_scroll_bar_style(kit, &t))
}
#[cfg(test)]
mod tests {
    use super::*;
    use zonda_doc::{Composition, CompositionKind, Deliverable, ExportFormat, Page};

    #[test]
    fn sanitize_key_segment_handles_colons_dots_and_empty_inputs() {
        assert_eq!(sanitize_key_segment("9:16"), "9-16");
        assert_eq!(sanitize_key_segment("16:9"), "16-9");
        assert_eq!(
            sanitize_key_segment("Zonda.Brand..Studio/Ember"),
            "zonda.brand.studio-ember"
        );
        assert_eq!(sanitize_key_segment("..."), "pack");
    }

    #[test]
    fn resolve_active_composition_id_prefers_deliverable_then_selected_then_first() {
        let mut proj = Project::new("Test", "2026-12-15T00:00:00Z").expect("project");
        for cid in ["comp-a", "comp-b"] {
            proj.compositions.insert(
                cid.to_string(),
                Composition {
                    id: cid.to_string(),
                    name: cid.to_string(),
                    body: CompositionKind::Static {
                        pages: vec![Page {
                            id: "p1".to_string(),
                            name: "P1".to_string(),
                            width: 100,
                            height: 100,
                            background: ColorRgba::from_u8(0, 0, 0, 255),
                            layers: vec![],
                        }],
                    },
                },
            );
        }
        proj.deliverables.insert(
            "deliv-b".to_string(),
            Deliverable {
                id: "deliv-b".to_string(),
                name: "B".to_string(),
                composition_id: "comp-b".to_string(),
                format: ExportFormat::Png,
                width: 100,
                height: 100,
                copy_docs: vec![],
            },
        );

        assert_eq!(
            resolve_active_composition_id(&proj, Some("deliv-b"), Some("comp-a")).as_deref(),
            Some("comp-b")
        );
        assert_eq!(
            resolve_active_composition_id(&proj, None, Some("comp-a")).as_deref(),
            Some("comp-a")
        );
        assert_eq!(
            resolve_active_composition_id(&proj, None, None).as_deref(),
            Some("comp-b")
        );
    }

    #[test]
    fn parse_hex_rgba_supports_6_and_8_digit_hex_and_rejects_malformed() {
        assert_eq!(
            parse_hex_rgba("#FF5A36"),
            Some(ColorRgba::from_u8(255, 90, 54, 255))
        );
        assert_eq!(
            parse_hex_rgba("#10203080"),
            Some(ColorRgba::from_u8(16, 32, 48, 128))
        );
        assert_eq!(parse_hex_rgba("FF5A36"), None);
        assert_eq!(parse_hex_rgba("#ZZZZZZ"), None);
        assert_eq!(parse_hex_rgba("#+1+2+3"), None);
    }

    #[test]
    fn from_plugins_json_skips_malformed_entries_and_disambiguates_colliding_keys() {
        let payload = serde_json::json!({
            "brand_kits": [
                {
                    "brand_kit": {
                        "id": "../escape",
                        "name": "Bad Kit",
                        "palette": {}
                    }
                },
                {
                    "brand_kit": {
                        "id": "acme.Brand",
                        "name": "Acme Upper",
                        "palette": { "primary": "#+1+2+3", "accent": "#112233" }
                    }
                },
                {
                    "brand_kit": {
                        "id": "acme.brand",
                        "name": "Acme Lower",
                        "palette": { "primary": "#445566" }
                    }
                }
            ],
            "platform_presets": [
                {
                    "preset": {
                        "id": "zero-dim",
                        "name": "Zero",
                        "width": 0,
                        "height": 100
                    }
                },
                {
                    "preset": {
                        "id": "huge-dim",
                        "name": "Huge",
                        "width": MAX_CANVAS_DIMENSION + 1,
                        "height": 1080
                    }
                },
                {
                    "preset": {
                        "id": "9:16",
                        "name": "Vertical",
                        "width": 1080,
                        "height": 1920
                    }
                },
                {
                    "preset": {
                        "id": "9-16",
                        "name": "Dash Vertical",
                        "width": 1080,
                        "height": 1920
                    }
                }
            ]
        });

        let cat = BrandPresetsCatalog::from_plugins_json(&payload).expect("parse payload");
        assert_eq!(cat.brand_kits.len(), 2);
        assert!(
            !cat.brand_kits[0].palette.contains_key("primary"),
            "malformed `#+1+2+3` must be rejected"
        );
        assert_eq!(cat.platform_presets.len(), 2);
        assert_eq!(cat.platform_presets[0].id, "9:16");
        assert_eq!(cat.platform_presets[1].id, "9-16");

        let mut seen = HashSet::new();
        assert_eq!(allocate_unique_key_segment(&mut seen, "9:16"), "9-16");
        assert_eq!(allocate_unique_key_segment(&mut seen, "9-16"), "9-16-2");
    }

    #[test]
    fn from_plugins_json_caps_oversized_arrays_and_rejects_malformed_color_objects() {
        let kits: Vec<Value> = (0..400)
            .map(|i| {
                serde_json::json!({
                    "brand_kit": {
                        "id": format!("kit.{i:04}"),
                        "name": format!("Kit {i}"),
                        "palette": {
                            "valid": { "r": 0.25, "g": 0.5, "b": 0.75, "a": 1.0 },
                            "extra_field": { "r": 0.1, "g": 0.2, "b": 0.3, "a": 1.0, "evil": [1, 2, 3] },
                            "out_of_range": { "r": 1.5, "g": 0.0, "b": 0.0, "a": 1.0 },
                            "nested": { "r": { "deep": true }, "g": 0.0, "b": 0.0, "a": 1.0 }
                        }
                    }
                })
            })
            .collect();

        let presets: Vec<Value> = (0..400)
            .map(|i| {
                serde_json::json!({
                    "preset": {
                        "id": format!("preset-{i:04}"),
                        "name": format!("Preset {i}"),
                        "aspect_ratio": "1.91:1",
                        "width": 1200,
                        "height": 628
                    }
                })
            })
            .collect();

        let cat = BrandPresetsCatalog::from_plugins_json(&serde_json::json!({
            "brand_kits": kits,
            "platform_presets": presets
        }))
        .expect("parse bounded catalog");

        assert_eq!(cat.brand_kits.len(), MAX_CATALOG_BRAND_KITS);
        assert_eq!(cat.platform_presets.len(), MAX_CATALOG_PLATFORM_PRESETS);

        let pal = &cat.brand_kits[0].palette;
        assert!(pal.contains_key("valid"));
        assert!(!pal.contains_key("extra_field"));
        assert!(!pal.contains_key("out_of_range"));
        assert!(!pal.contains_key("nested"));
    }
}
