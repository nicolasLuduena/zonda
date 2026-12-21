use std::cmp::Ordering;
use std::path::{Path, PathBuf};

use crate::daemon::{
    CommandArgSpec, CommandRegistryResponse, RegistryEntry, SearchableProject, TimeTravelSnapshot,
    TimeTravelSnapshotKind,
};
use crate::external_mcp::PALETTE_CMD_EXTERNAL_MCP_ID;
use crate::i18n::{FluentArgs, I18nCatalog};
use crate::inpaint_mask::PALETTE_CMD_INPAINT_MASK_OVERLAY_ID;
use crate::layers::QuickShapePreset;
use crate::safe_zones::PALETTE_CMD_TOGGLE_SAFE_ZONES_ID;
use crate::skills::PALETTE_CMD_RELOAD_PLUGINS_ID;

/// Upper bound on snapshot restore items expanded directly into the Command Palette so fuzzy
/// filtering stays well within the 120Hz frame budget even near `MAX_SNAPSHOTS`.
pub const MAX_PALETTE_SNAPSHOT_ITEMS: usize = 64;

/// Command Palette item ID for opening the Providers & API Keys drawer.
pub const PALETTE_CMD_OPEN_PROVIDERS_ID: &str = "providers.open";

/// Command Palette item ID for opening the Generate Image (`image_gen`) drawer.
pub const PALETTE_CMD_GENERATE_IMAGE_ID: &str = "media.generate_image";

/// Command Palette item ID for opening the Generate Video (`video_gen`) drawer.
pub const PALETTE_CMD_GENERATE_VIDEO_ID: &str = "media.generate_video";

/// Command Palette item ID for running `matte_segment` background removal on the selected Image Layer.
pub const PALETTE_CMD_REMOVE_BACKGROUND_ID: &str = "layer.remove_background";

/// Command Palette item ID for synthesizing voiceover audio from text or a Copy Doc.
pub const PALETTE_CMD_GENERATE_VOICEOVER_ID: &str = "audio_synth.generate";

/// Executable action represented by a Command Palette item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaletteAction {
    CreateProject { suggested_name: Option<String> },
    SwitchProject { path: PathBuf, title: String },
    Undo,
    Redo,
    OpenTimeTravel,
    CreateTimeTravelSnapshot,
    RestoreTimeTravelSnapshot { snapshot_id: String, label: String },
    SwitchLocale { tag: String },
    ApplyBrandKit { brand_kit_id: String },
    ApplyPlatformPreset { preset_id: String },
    ReloadPlugins,
    ToggleSafeZones,
    OpenExternalMcpSettings,
    InsertShape { preset: QuickShapePreset },
    OpenProviders,
    OpenImageGen,
    GenerateVideo,
    RemoveBackground,
    GenerateVoiceover,
    EnterInpaintMaskOverlay,
    /// Extensible hook for daemon commands registered by later slices.
    DaemonCommand { id: String },
}

/// One searchable, localized Command Palette entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaletteItem {
    pub id: String,
    pub title: String,
    pub category: String,
    pub subtitle: Option<String>,
    pub shortcut: Option<String>,
    pub keywords: Vec<String>,
    pub enabled: bool,
    pub action: PaletteAction,
}

/// A fuzzy-matched [`PaletteItem`] paired with its deterministic ranking score.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaletteMatch {
    pub item: PaletteItem,
    pub score: i64,
}

/// Merges `zondad`'s advertised command registry and searchable Projects with local UI actions
/// (such as dynamic BCP-47 locale switching), routing all user-facing strings through Fluent.
pub fn build_palette_items(
    catalog: &I18nCatalog,
    registry: Option<&CommandRegistryResponse>,
    recent_projects: &[RegistryEntry],
    active_project_dir: Option<&Path>,
) -> Vec<PaletteItem> {
    build_palette_items_with_snapshots(catalog, registry, recent_projects, active_project_dir, &[])
}

/// Merges `zondad`'s advertised command registry, searchable Projects, Time Travel Snapshots, and
/// local BCP-47 UI actions into localized Command Palette entries.
pub fn build_palette_items_with_snapshots(
    catalog: &I18nCatalog,
    registry: Option<&CommandRegistryResponse>,
    recent_projects: &[RegistryEntry],
    active_project_dir: Option<&Path>,
    snapshots: &[TimeTravelSnapshot],
) -> Vec<PaletteItem> {
    build_palette_items_for_workspace(
        catalog,
        registry,
        recent_projects,
        active_project_dir,
        snapshots,
        false,
    )
}

/// Merges `zondad`'s advertised command registry, searchable Projects, Time Travel Snapshots, and
/// local BCP-47 UI actions into localized Command Palette entries, adapting the Generate Image
/// subtitle to whether at least one `image_gen` Media Tool is configured.
pub fn build_palette_items_for_workspace(
    catalog: &I18nCatalog,
    registry: Option<&CommandRegistryResponse>,
    recent_projects: &[RegistryEntry],
    active_project_dir: Option<&Path>,
    snapshots: &[TimeTravelSnapshot],
    has_image_gen_tools: bool,
) -> Vec<PaletteItem> {
    let mut items = Vec::new();
    let active_dir_str = active_project_dir.map(|p| p.to_string_lossy().into_owned());

    // 1. Daemon-advertised commands (falling back cleanly to offline-disabled defaults if zondad
    // has not yet responded so the palette remains usable for local actions like locale switch).
    let mut pack_items = Vec::new();
    if let Some(reg) = registry {
        let has_active_project = active_project_dir.is_some() || reg.active_project.is_some();
        for desc in &reg.commands {
            if matches!(
                desc.id.as_str(),
                "project.switch"
                    | "brand_kit.apply"
                    | "platform_preset.apply"
                    | "snapshot.restore"
            ) {
                // Expanded below into concrete searchable project, pack, or snapshot rows.
                continue;
            }

            if desc.id.starts_with("brand_kit.apply.") {
                if !has_active_project {
                    continue;
                }
                let Some(brand_kit_id) = arg_default(&desc.args, "brand_kit_id") else {
                    continue;
                };
                let display_name = arg_default(&desc.args, "brand_kit_name")
                    .unwrap_or_else(|| brand_kit_id.clone());
                let mut args = FluentArgs::new();
                args.set("name", display_name);
                let title = catalog.lookup_args(&desc.title_key, &args);
                let category = catalog.lookup(&desc.category_key);
                let shortcut = desc.shortcut.as_deref().map(format_shortcut_display);

                pack_items.push(PaletteItem {
                    id: desc.id.clone(),
                    title,
                    category,
                    subtitle: Some(brand_kit_id.clone()),
                    shortcut,
                    keywords: desc.keywords.clone(),
                    enabled: desc.enabled,
                    action: PaletteAction::ApplyBrandKit { brand_kit_id },
                });
                continue;
            }

            if desc.id.starts_with("platform_preset.apply.") {
                if !has_active_project {
                    continue;
                }
                let Some(preset_id) = arg_default(&desc.args, "preset_id") else {
                    continue;
                };
                let display_name =
                    arg_default(&desc.args, "preset_name").unwrap_or_else(|| preset_id.clone());
                let dims = arg_default(&desc.args, "dimensions");
                let mut args = FluentArgs::new();
                args.set("name", display_name);
                let title = catalog.lookup_args(&desc.title_key, &args);
                let category = catalog.lookup(&desc.category_key);
                let shortcut = desc.shortcut.as_deref().map(format_shortcut_display);

                pack_items.push(PaletteItem {
                    id: desc.id.clone(),
                    title,
                    category,
                    subtitle: dims.or_else(|| Some(preset_id.clone())),
                    shortcut,
                    keywords: desc.keywords.clone(),
                    enabled: desc.enabled,
                    action: PaletteAction::ApplyPlatformPreset { preset_id },
                });
                continue;
            }

            if desc.id == PALETTE_CMD_REMOVE_BACKGROUND_ID && !has_active_project {
                // Workspace-scoped layer action: omitted in the empty-workspace palette when
                // connected to zondad with no active Project.
                continue;
            }

            let action = match desc.id.as_str() {
                "project.create" => PaletteAction::CreateProject {
                    suggested_name: None,
                },
                "edit.undo" => PaletteAction::Undo,
                "edit.redo" => PaletteAction::Redo,
                "snapshot.open" => PaletteAction::OpenTimeTravel,
                "snapshot.create" => PaletteAction::CreateTimeTravelSnapshot,
                PALETTE_CMD_RELOAD_PLUGINS_ID => PaletteAction::ReloadPlugins,
                PALETTE_CMD_TOGGLE_SAFE_ZONES_ID => PaletteAction::ToggleSafeZones,
                PALETTE_CMD_REMOVE_BACKGROUND_ID => PaletteAction::RemoveBackground,
                other => PaletteAction::DaemonCommand {
                    id: other.to_string(),
                },
            };

            let title = catalog.lookup(&desc.title_key);
            let category = catalog.lookup(&desc.category_key);
            let shortcut = desc.shortcut.as_deref().map(format_shortcut_display);
            let subtitle = if desc.id == PALETTE_CMD_REMOVE_BACKGROUND_ID && !desc.enabled {
                Some(catalog.lookup("matte-segment-setup-hint"))
            } else {
                None
            };

            items.push(PaletteItem {
                id: desc.id.clone(),
                title,
                category,
                subtitle,
                shortcut,
                keywords: desc.keywords.clone(),
                enabled: desc.enabled,
                action,
            });
        }
    } else {
        items.push(PaletteItem {
            id: "project.create".to_string(),
            title: catalog.lookup("cmd-project-create-title"),
            category: catalog.lookup("cmd-category-project"),
            subtitle: None,
            shortcut: None,
            keywords: vec!["new".to_string(), "create".to_string(), "project".to_string()],
            enabled: false,
            action: PaletteAction::CreateProject {
                suggested_name: None,
            },
        });
        items.push(PaletteItem {
            id: "edit.undo".to_string(),
            title: catalog.lookup("cmd-edit-undo-title"),
            category: catalog.lookup("cmd-category-edit"),
            subtitle: None,
            shortcut: Some(format_shortcut_display("Mod+Z")),
            keywords: vec!["undo".to_string()],
            enabled: false,
            action: PaletteAction::Undo,
        });
        items.push(PaletteItem {
            id: "edit.redo".to_string(),
            title: catalog.lookup("cmd-edit-redo-title"),
            category: catalog.lookup("cmd-category-edit"),
            subtitle: None,
            shortcut: Some(format_shortcut_display("Mod+Shift+Z")),
            keywords: vec!["redo".to_string()],
            enabled: false,
            action: PaletteAction::Redo,
        });
        items.push(PaletteItem {
            id: "snapshot.open".to_string(),
            title: catalog.lookup("cmd-snapshot-open-title"),
            category: catalog.lookup("cmd-category-history"),
            subtitle: None,
            shortcut: Some(format_shortcut_display("Mod+Shift+H")),
            keywords: vec![
                "snapshot".to_string(),
                "time".to_string(),
                "travel".to_string(),
                "history".to_string(),
                "checkpoint".to_string(),
                "restore".to_string(),
                "jump".to_string(),
                "instantanea".to_string(),
                "historial".to_string(),
                "viaje".to_string(),
                "tiempo".to_string(),
                "restaurar".to_string(),
            ],
            enabled: false,
            action: PaletteAction::OpenTimeTravel,
        });
        items.push(PaletteItem {
            id: "snapshot.create".to_string(),
            title: catalog.lookup("cmd-snapshot-create-title"),
            category: catalog.lookup("cmd-category-history"),
            subtitle: None,
            shortcut: None,
            keywords: vec![
                "snapshot".to_string(),
                "checkpoint".to_string(),
                "save".to_string(),
                "backup".to_string(),
                "create".to_string(),
                "time".to_string(),
                "travel".to_string(),
                "instantanea".to_string(),
                "crear".to_string(),
                "punto".to_string(),
                "guardar".to_string(),
            ],
            enabled: false,
            action: PaletteAction::CreateTimeTravelSnapshot,
        });
        items.push(PaletteItem {
            id: PALETTE_CMD_RELOAD_PLUGINS_ID.to_string(),
            title: catalog.lookup("cmd-plugins-reload-title"),
            category: catalog.lookup("cmd-category-plugins"),
            subtitle: None,
            shortcut: None,
            keywords: vec![
                "reload".to_string(),
                "plugins".to_string(),
                "skills".to_string(),
                "recargar".to_string(),
                "complementos".to_string(),
                "habilidades".to_string(),
            ],
            enabled: false,
            action: PaletteAction::ReloadPlugins,
        });
        items.push(PaletteItem {
            id: PALETTE_CMD_REMOVE_BACKGROUND_ID.to_string(),
            title: catalog.lookup("cmd-layer-remove-background-title"),
            category: catalog.lookup("cmd-category-layer"),
            subtitle: Some(catalog.lookup("matte-segment-setup-hint")),
            shortcut: None,
            keywords: vec![
                "remove".to_string(),
                "background".to_string(),
                "cutout".to_string(),
                "matte".to_string(),
                "quitar".to_string(),
                "fondo".to_string(),
                "recorte".to_string(),
            ],
            enabled: false,
            action: PaletteAction::RemoveBackground,
        });
    }

    // Core local UI viewport overlay action: Toggle Platform Preset Safe-Zone Guides (U4e).
    // Placed with core studio commands before dynamic per-pack rows; omitted when connected to
    // zondad with no active project so the empty-workspace palette stays clean.
    let include_workspace_actions = match registry {
        Some(reg) => active_project_dir.is_some() || reg.active_project.is_some(),
        None => true,
    };
    if include_workspace_actions
        && !items
            .iter()
            .any(|item| item.id == PALETTE_CMD_TOGGLE_SAFE_ZONES_ID)
    {
        items.push(PaletteItem {
            id: PALETTE_CMD_TOGGLE_SAFE_ZONES_ID.to_string(),
            title: catalog.lookup("cmd-view-toggle-safe-zones-title"),
            category: catalog.lookup("cmd-category-view"),
            subtitle: None,
            shortcut: None,
            keywords: vec![
                "safe".to_string(),
                "zone".to_string(),
                "zones".to_string(),
                "guides".to_string(),
                "overlay".to_string(),
                "action".to_string(),
                "title".to_string(),
                "preset".to_string(),
                "viewport".to_string(),
                "zona".to_string(),
                "zonas".to_string(),
                "segura".to_string(),
                "seguras".to_string(),
                "guias".to_string(),
                "guías".to_string(),
            ],
            enabled: true,
            action: PaletteAction::ToggleSafeZones,
        });
    }

    // Quick Shape insertion commands when an active Project is open (B1).
    let has_active_project = active_project_dir.is_some()
        || registry.is_some_and(|reg| reg.active_project.is_some());
    if has_active_project {
        let edit_category = catalog.lookup("cmd-category-edit");
        for (id, preset, extra_keywords) in [
            (
                "shape.insert.rect",
                QuickShapePreset::Rect,
                &["rect", "rectangle", "box", "square", "rectangulo", "rectángulo"][..],
            ),
            (
                "shape.insert.rounded_rect",
                QuickShapePreset::RoundedRect,
                &["rounded", "card", "rect", "radius", "tarjeta", "redondeado"][..],
            ),
            (
                "shape.insert.ellipse",
                QuickShapePreset::Ellipse,
                &["ellipse", "circle", "oval", "badge", "elipse", "circulo", "círculo"][..],
            ),
            (
                "shape.insert.line",
                QuickShapePreset::Line,
                &["line", "divider", "rule", "stroke", "linea", "línea"][..],
            ),
        ] {
            if !items.iter().any(|item| item.id == id) {
                let mut keywords = vec![
                    "shape".to_string(),
                    "insert".to_string(),
                    "add".to_string(),
                    "forma".to_string(),
                    "insertar".to_string(),
                ];
                keywords.extend(extra_keywords.iter().map(|k| (*k).to_string()));
                items.push(PaletteItem {
                    id: id.to_string(),
                    title: catalog.lookup(preset.title_key()),
                    category: edit_category.clone(),
                    subtitle: None,
                    shortcut: None,
                    keywords,
                    enabled: true,
                    action: PaletteAction::InsertShape { preset },
                });
            }
        }
    }

    // Dynamic per-pack Brand Kit and Platform Preset actions follow core commands.
    items.extend(pack_items);

    // 2. Searchable Projects advertised by `zondad` (or recent_projects fallback).
    let searchable_projects: Vec<SearchableProject> = if let Some(reg) = registry {
        reg.projects.clone()
    } else {
        recent_projects
            .iter()
            .map(|entry| SearchableProject {
                is_active: active_dir_str.as_deref() == Some(entry.path.as_str()),
                path: entry.path.clone(),
                title: entry.title.clone(),
                last_opened: entry.last_opened.clone(),
            })
            .collect()
    };

    let project_category = catalog.lookup("cmd-category-project");
    let switch_keywords = registry
        .and_then(|r| r.commands.iter().find(|c| c.id == "project.switch"))
        .map(|c| c.keywords.clone())
        .unwrap_or_else(|| {
            vec![
                "switch".to_string(),
                "open".to_string(),
                "project".to_string(),
            ]
        });

    for proj in searchable_projects {
        let mut args = FluentArgs::new();
        args.set("title", proj.title.clone());
        let title = catalog.lookup_args("cmd-project-switch-item", &args);
        let mut keywords = switch_keywords.clone();
        keywords.push(proj.title.clone());
        if proj.is_active {
            keywords.push(catalog.lookup("palette-active-project-badge"));
        }

        items.push(PaletteItem {
            id: format!("project.switch:{}", proj.path),
            title,
            category: project_category.clone(),
            subtitle: Some(proj.path.clone()),
            shortcut: None,
            keywords,
            enabled: true,
            action: PaletteAction::SwitchProject {
                path: PathBuf::from(proj.path),
                title: proj.title,
            },
        });
    }

    // 3. Searchable Time Travel Snapshots for jumping/restoring directly from Ctrl+Shift+P.
    if !snapshots.is_empty() {
        let history_category = catalog.lookup("cmd-category-history");
        let restore_desc = registry.and_then(|r| r.commands.iter().find(|c| c.id == "snapshot.restore"));
        let restore_enabled = restore_desc.is_some_and(|c| c.enabled);
        let restore_keywords = restore_desc
            .map(|c| c.keywords.clone())
            .unwrap_or_else(|| {
                vec![
                    "snapshot".to_string(),
                    "restore".to_string(),
                    "revert".to_string(),
                    "checkpoint".to_string(),
                    "restaurar".to_string(),
                    "instantanea".to_string(),
                ]
            });

        for snap in snapshots.iter().take(MAX_PALETTE_SNAPSHOT_ITEMS) {
            let mut title_args = FluentArgs::new();
            title_args.set("label", snap.label.clone());
            let title = catalog.lookup_args("cmd-snapshot-restore-item", &title_args);

            let kind_label = match snap.kind {
                TimeTravelSnapshotKind::Named => catalog.lookup("time-travel-kind-named"),
                TimeTravelSnapshotKind::Auto => catalog.lookup("time-travel-kind-auto"),
            };
            let mut rev_args = FluentArgs::new();
            rev_args.set("rev", snap.revision.to_string());
            let rev_label = catalog.lookup_args("shell-revision-badge", &rev_args);

            let mut keywords = restore_keywords.clone();
            keywords.push(snap.label.clone());
            keywords.push(snap.snapshot_id.clone());
            keywords.push(kind_label.clone());

            items.push(PaletteItem {
                id: format!("snapshot.restore:{}", snap.snapshot_id),
                title,
                category: history_category.clone(),
                subtitle: Some(format!("{rev_label} · {kind_label}")),
                shortcut: None,
                keywords,
                enabled: restore_enabled,
                action: PaletteAction::RestoreTimeTravelSnapshot {
                    snapshot_id: snap.snapshot_id.clone(),
                    label: snap.label.clone(),
                },
            });
        }
    }

    // 4. Local UI actions: dynamic BCP-47 locale switching for every loaded Fluent locale.
    let locale_category = catalog.lookup("cmd-category-locale");
    for tag in catalog.available_locales() {
        let display_name = catalog
            .lookup_exact_locale(&tag, "locale-display-name")
            .unwrap_or_else(|| tag.to_uppercase());

        let mut args = FluentArgs::new();
        args.set("name", display_name.clone());
        args.set("tag", tag.clone());
        let title = catalog.lookup_args("cmd-locale-switch-title", &args);

        let keywords = vec![
            tag.clone(),
            display_name,
            "locale".to_string(),
            "language".to_string(),
            "idioma".to_string(),
        ];

        items.push(PaletteItem {
            id: format!("locale.switch:{tag}"),
            title,
            category: locale_category.clone(),
            subtitle: Some(tag.clone()),
            shortcut: None,
            keywords,
            enabled: true,
            action: PaletteAction::SwitchLocale { tag },
        });
    }

    // 5. Local studio drawer actions: External MCP Servers and Providers & API Keys / AI tools.
    // Included offline and whenever a Project is open (omitted only when connected with no active
    // project so the empty-workspace palette snapshot remains clean; shortcuts and non-empty
    // queries still surface them).
    if include_workspace_actions {
        items.push(external_mcp_palette_item(catalog));
        items.push(PaletteItem {
            id: PALETTE_CMD_OPEN_PROVIDERS_ID.to_string(),
            title: catalog.lookup("providers-open-button"),
            category: catalog.lookup("cmd-category-plugins"),
            subtitle: Some(catalog.lookup("providers-drawer-title")),
            shortcut: Some(format_shortcut_display("Mod+Shift+K")),
            keywords: vec![
                "providers".to_string(),
                "keys".to_string(),
                "api".to_string(),
                "secret".to_string(),
                "secrets".to_string(),
                "byok".to_string(),
                "media".to_string(),
                "jobs".to_string(),
                "proveedores".to_string(),
                "claves".to_string(),
                "secretos".to_string(),
                "trabajos".to_string(),
            ],
            enabled: registry.is_some(),
            action: PaletteAction::OpenProviders,
        });
        let image_gen_subtitle_key = if has_image_gen_tools {
            "image-gen-palette-subtitle-ready"
        } else {
            "image-gen-palette-subtitle-setup"
        };
        items.push(PaletteItem {
            id: PALETTE_CMD_GENERATE_IMAGE_ID.to_string(),
            title: catalog.lookup("image-gen-open-button"),
            category: catalog.lookup("cmd-category-plugins"),
            subtitle: Some(catalog.lookup(image_gen_subtitle_key)),
            shortcut: Some(format_shortcut_display("Mod+Shift+G")),
            keywords: vec![
                "generate".to_string(),
                "image".to_string(),
                "ai".to_string(),
                "image_gen".to_string(),
                "picture".to_string(),
                "media".to_string(),
                "generar".to_string(),
                "imagen".to_string(),
                "ia".to_string(),
            ],
            enabled: registry.is_some(),
            action: PaletteAction::OpenImageGen,
        });
        items.push(PaletteItem {
            id: PALETTE_CMD_GENERATE_VIDEO_ID.to_string(),
            title: catalog.lookup("cmd-media-generate-video-title"),
            category: catalog.lookup("cmd-category-media"),
            subtitle: None,
            shortcut: Some(format_shortcut_display("Mod+Shift+V")),
            keywords: vec![
                "generate".to_string(),
                "video".to_string(),
                "ai".to_string(),
                "clip".to_string(),
                "video_gen".to_string(),
                "timeline".to_string(),
                "generar".to_string(),
                "ia".to_string(),
            ],
            enabled: registry.is_some(),
            action: PaletteAction::GenerateVideo,
        });
        items.push(PaletteItem {
            id: PALETTE_CMD_GENERATE_VOICEOVER_ID.to_string(),
            title: catalog.lookup("cmd-audio-synth-generate-title"),
            category: catalog.lookup("cmd-category-media"),
            subtitle: Some(catalog.lookup("copy-doc-generate-voiceover-tooltip")),
            shortcut: None,
            keywords: vec![
                "voiceover".to_string(),
                "tts".to_string(),
                "audio".to_string(),
                "synth".to_string(),
                "speech".to_string(),
                "narration".to_string(),
                "generate".to_string(),
                "locución".to_string(),
                "locucion".to_string(),
                "voz".to_string(),
                "generar".to_string(),
            ],
            enabled: registry.is_some(),
            action: PaletteAction::GenerateVoiceover,
        });
        items.push(PaletteItem {
            id: PALETTE_CMD_INPAINT_MASK_OVERLAY_ID.to_string(),
            title: catalog.lookup("palette-cmd-inpaint-mask-overlay"),
            category: catalog.lookup("cmd-category-edit"),
            subtitle: Some(catalog.lookup("inpaint-mask-overlay-title")),
            shortcut: Some(format_shortcut_display("Mod+Shift+M")),
            keywords: vec![
                "inpaint".to_string(),
                "erase".to_string(),
                "magic".to_string(),
                "fill".to_string(),
                "mask".to_string(),
                "brush".to_string(),
                "borrar".to_string(),
                "rellenar".to_string(),
                "mascara".to_string(),
                "pincel".to_string(),
            ],
            enabled: registry.is_some(),
            action: PaletteAction::EnterInpaintMaskOverlay,
        });
    }

    items
}

/// Builds the localized Command Palette item for opening the External MCP Servers settings drawer.
pub(crate) fn external_mcp_palette_item(catalog: &I18nCatalog) -> PaletteItem {
    PaletteItem {
        id: PALETTE_CMD_EXTERNAL_MCP_ID.to_string(),
        title: catalog.lookup("cmd-settings-external-mcp-title"),
        category: catalog.lookup("cmd-category-settings"),
        subtitle: None,
        shortcut: Some(format_shortcut_display("Mod+,")),
        keywords: vec![
            "mcp".to_string(),
            "external".to_string(),
            "server".to_string(),
            "servers".to_string(),
            "settings".to_string(),
            "servidores".to_string(),
            "externos".to_string(),
            "configuracion".to_string(),
            "configuración".to_string(),
        ],
        enabled: true,
        action: PaletteAction::OpenExternalMcpSettings,
    }
}

fn arg_default(args: &[CommandArgSpec], name: &str) -> Option<String> {
    args.iter()
        .find(|a| a.name == name)
        .and_then(|a| a.default_value.clone())
}

/// Formats a platform-agnostic shortcut string (e.g. `"Mod+Z"`) for display.
pub fn format_shortcut_display(raw: &str) -> String {
    if cfg!(target_os = "macos") {
        raw.replace("Mod+", "⌘").replace("Shift+", "⇧")
    } else {
        raw.replace("Mod+", "Ctrl+")
    }
}

/// Deterministic Unicode-safe fuzzy subsequence scorer.
///
/// Returns `Some(score)` when every character of `query` appears in order inside `candidate`
/// (case-insensitive), with higher scores rewarding exact matches, prefixes, contiguous runs,
/// and word-boundary hits. Returns `None` when `query` is not a subsequence of `candidate`.
pub fn fuzzy_match_score(query: &str, candidate: &str) -> Option<i64> {
    let q_lower = query.trim().to_lowercase();
    if q_lower.is_empty() {
        return Some(0);
    }
    let c_lower = candidate.to_lowercase();

    let q_chars: Vec<char> = q_lower.chars().collect();
    let c_chars: Vec<char> = c_lower.chars().collect();
    if q_chars.len() > c_chars.len() {
        return None;
    }

    // Reverse subsequence pass: compute the latest feasible position in `c_chars` for each
    // query char so forward boundary selection can never strand remaining query characters.
    let mut latest_pos = vec![0usize; q_chars.len()];
    let mut rev_cursor = c_chars.len();
    for qi in (0..q_chars.len()).rev() {
        let qc = *q_chars.get(qi)?;
        let mut found = None;
        for idx in (0..rev_cursor).rev() {
            if c_chars.get(idx).copied() == Some(qc) {
                found = Some(idx);
                break;
            }
        }
        let pos = found?;
        if let Some(slot) = latest_pos.get_mut(qi) {
            *slot = pos;
        }
        rev_cursor = pos;
    }

    // Greedy left-to-right subsequence match bounded by `latest_pos[qi]` so every chosen
    // boundary or consecutive position guarantees the remaining query still matches.
    let mut score: i64 = 0;
    let mut prev_match_idx: Option<usize> = None;
    let mut search_from: usize = 0;

    for (qi, &qc) in q_chars.iter().enumerate() {
        let max_idx = *latest_pos.get(qi)?;
        let mut best_pos: Option<(usize, i64)> = None;

        for (idx, &cc) in c_chars
            .iter()
            .enumerate()
            .skip(search_from)
            .take(max_idx.saturating_sub(search_from) + 1)
        {
            if cc == qc {
                let is_consecutive = prev_match_idx.is_some_and(|p| p + 1 == idx);
                let is_boundary = idx == 0
                    || c_chars
                        .get(idx.saturating_sub(1))
                        .is_some_and(|prev| !prev.is_alphanumeric());

                let mut char_bonus: i64 = 10;
                if is_consecutive {
                    char_bonus += 120;
                }
                if is_boundary {
                    char_bonus += 150;
                }
                if let Some(p) = prev_match_idx {
                    let gap = idx.saturating_sub(p + 1) as i64;
                    char_bonus -= gap.min(20) * 4;
                } else {
                    char_bonus -= (idx as i64).min(30) * 2;
                }

                if best_pos.is_none_or(|(_, best_bonus)| char_bonus > best_bonus) {
                    best_pos = Some((idx, char_bonus));
                }
                // Stop scanning once we hit a consecutive match — optimal local choice.
                if is_consecutive {
                    break;
                }
            }
        }

        let (final_idx, final_bonus) = best_pos?;
        score += final_bonus;
        prev_match_idx = Some(final_idx);
        search_from = final_idx + 1;
    }

    if c_lower == q_lower {
        score += 10_000;
    } else if c_lower.starts_with(&q_lower) {
        score += 5_000;
    } else if c_lower.contains(&q_lower) {
        score += 2_500;
    }

    // Prefer shorter candidates on equal match quality so exact commands outrank long paths.
    score -= (c_chars.len().saturating_sub(q_chars.len()) as i64).min(200);
    Some(score)
}

fn score_token_against_item(token: &str, item: &PaletteItem) -> Option<i64> {
    let mut best: Option<i64> = None;
    let mut consider = |candidate: Option<i64>, field_bonus: i64| {
        if let Some(s) = candidate {
            let total = s + field_bonus;
            if best.is_none_or(|cur| total > cur) {
                best = Some(total);
            }
        }
    };

    consider(fuzzy_match_score(token, &item.title), 600);
    for kw in &item.keywords {
        consider(fuzzy_match_score(token, kw), 250);
    }
    if let Some(sub) = &item.subtitle {
        consider(fuzzy_match_score(token, sub), 120);
    }
    consider(fuzzy_match_score(token, &item.category), 100);
    consider(fuzzy_match_score(token, &item.id), 80);

    best
}

/// Filters and deterministically ranks `items` against `query`.
///
/// Empty/whitespace queries return all items with enabled actions first, preserving deterministic
/// ordering. Non-empty queries require every whitespace-separated token to fuzzy-match at least
/// one searchable field, breaking ties deterministically by `(score DESC, enabled DESC, title ASC, id ASC)`.
pub fn filter_palette_items(items: &[PaletteItem], query: &str) -> Vec<PaletteMatch> {
    let tokens: Vec<&str> = query.split_whitespace().collect();
    if tokens.is_empty() {
        let mut results: Vec<PaletteMatch> = items
            .iter()
            .cloned()
            .map(|item| {
                let score = if item.enabled { 100 } else { 0 };
                PaletteMatch { item, score }
            })
            .collect();
        results.sort_by(|a, b| {
            b.score
                .cmp(&a.score)
                .then_with(|| b.item.enabled.cmp(&a.item.enabled))
                .then_with(|| a.item.title.cmp(&b.item.title))
                .then_with(|| a.item.id.cmp(&b.item.id))
        });
        return results;
    }

    let mut matches = Vec::new();
    for item in items {
        let mut total_score: i64 = 0;
        let mut all_matched = true;
        for token in &tokens {
            if let Some(token_score) = score_token_against_item(token, item) {
                total_score += token_score;
            } else {
                all_matched = false;
                break;
            }
        }

        // Also reward whole-query matches (e.g. multi-word title substring).
        if all_matched {
            if let Some(full_title) = fuzzy_match_score(query, &item.title) {
                total_score += full_title / 2;
            }
            if item.enabled {
                total_score += 40;
            }
            matches.push(PaletteMatch {
                item: item.clone(),
                score: total_score,
            });
        }
    }

    matches.sort_by(|a, b| {
        match b.score.cmp(&a.score) {
            Ordering::Equal => {}
            other => return other,
        }
        b.item
            .enabled
            .cmp(&a.item.enabled)
            .then_with(|| a.item.title.cmp(&b.item.title))
            .then_with(|| a.item.id.cmp(&b.item.id))
    });

    matches
}

/// Interactive keyboard state machine for the Command Palette overlay.
#[derive(Debug, Clone, Default)]
pub struct PaletteState {
    open: bool,
    items: Vec<PaletteItem>,
    query: String,
    filtered: Vec<PaletteMatch>,
    selected_index: usize,
}

impl PaletteState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn open(&mut self, items: Vec<PaletteItem>) {
        self.open = true;
        self.query.clear();
        self.items = items;
        self.filtered = filter_palette_items(&self.items, "");
        self.selected_index = 0;
    }

    pub fn close(&mut self) {
        self.open = false;
        self.query.clear();
        self.filtered.clear();
        self.selected_index = 0;
    }

    pub fn set_items(&mut self, items: Vec<PaletteItem>) {
        let prev_selected_id = self.selected_item().map(|item| item.id.clone());
        self.items = items;
        if self.open {
            self.filtered = filter_palette_items(&self.items, &self.query);
            self.selected_index = prev_selected_id
                .and_then(|id| self.filtered.iter().position(|m| m.item.id == id))
                .unwrap_or(0);
        }
    }

    pub fn set_query(&mut self, query: &str) {
        if self.query == query && !self.filtered.is_empty() {
            return;
        }
        self.query = query.to_string();
        if self.open {
            self.filtered = filter_palette_items(&self.items, &self.query);
            self.selected_index = 0;
        }
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn filtered(&self) -> &[PaletteMatch] {
        &self.filtered
    }

    pub fn selected_index(&self) -> usize {
        self.selected_index
    }

    pub fn selected_item(&self) -> Option<&PaletteItem> {
        self.filtered.get(self.selected_index).map(|m| &m.item)
    }

    pub fn move_down(&mut self) {
        let len = self.filtered.len();
        if len == 0 {
            self.selected_index = 0;
            return;
        }
        self.selected_index = (self.selected_index + 1) % len;
    }

    pub fn move_up(&mut self) {
        let len = self.filtered.len();
        if len == 0 {
            self.selected_index = 0;
            return;
        }
        self.selected_index = if self.selected_index == 0 {
            len - 1
        } else {
            self.selected_index - 1
        };
    }

    /// Confirms the currently selected item if it exists and is enabled.
    ///
    /// Returns `Some(action)` and closes the palette on success; returns `None` and leaves the
    /// palette open when the selection is empty or disabled.
    pub fn confirm_selected(&mut self) -> Option<PaletteAction> {
        let action = self
            .filtered
            .get(self.selected_index)
            .filter(|m| m.item.enabled)
            .map(|m| m.item.action.clone())?;
        self.close();
        Some(action)
    }

    /// Selects and confirms a specific visible row index (used on pointer click).
    pub fn confirm_index(&mut self, index: usize) -> Option<PaletteAction> {
        if index >= self.filtered.len() {
            return None;
        }
        self.selected_index = index;
        self.confirm_selected()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fuzzy_scorer_handles_unicode_prefixes_and_subsequences() {
        let exact = fuzzy_match_score("deshacer", "Deshacer").expect("exact");
        let prefix = fuzzy_match_score("desh", "Deshacer").expect("prefix");
        let subseq = fuzzy_match_score("dhcr", "Deshacer").expect("subseq");
        assert!(exact > prefix);
        assert!(prefix > subseq);
        assert!(fuzzy_match_score("espa", "Cambiar idioma: Español (es)").is_some());
        assert!(fuzzy_match_score("xyz", "Deshacer").is_none());
        // Boundary character after feasible match must not strand remaining query chars.
        assert!(
            fuzzy_match_score("zb", "Xzb Zx").is_some(),
            "query `zb` must match `Xzb Zx` without getting stranded at the second `Z`"
        );
    }

    #[test]
    fn locale_without_display_name_uses_tag_instead_of_english_fallback() {
        let catalog = I18nCatalog::from_sources([
            ("en", include_str!("../locales/en/shell.ftl")),
            ("es", include_str!("../locales/es/shell.ftl")),
            ("fr", "app-brand-name = Zonda\n"),
        ])
        .expect("build 3-locale catalog");
        let items = build_palette_items(&catalog, None, &[], None);
        let fr_item = items
            .iter()
            .find(|i| i.id == "locale.switch:fr")
            .expect("fr locale item");
        assert!(
            !fr_item.title.contains("English"),
            "French locale without locale-display-name must not fall back to English, got: {}",
            fr_item.title
        );
        assert!(
            fr_item.title.contains("FR"),
            "French locale without locale-display-name should use tag fallback, got: {}",
            fr_item.title
        );
    }

    #[test]
    fn set_items_preserves_selected_item_by_id_across_refresh() {
        let catalog = I18nCatalog::bundled().expect("bundled");
        let initial_items = build_palette_items(&catalog, None, &[], None);
        let mut state = PaletteState::new();
        state.open(initial_items);

        // Initially `project.create` is disabled (offline), so `settings.external_mcp` sorts at
        // index 0 and `locale.switch:en` at index 1. Select `locale.switch:en` explicitly.
        assert_eq!(
            state.selected_item().map(|i| i.id.as_str()),
            Some(PALETTE_CMD_EXTERNAL_MCP_ID)
        );
        state.move_down();
        assert_eq!(
            state.selected_item().map(|i| i.id.as_str()),
            Some("locale.switch:en")
        );

        // When daemon commands arrive enabling `project.create`, it sorts ahead of `locale.switch:en`,
        // shifting its index down, but selection must follow `locale.switch:en` by ID.
        let mut refreshed = build_palette_items(&catalog, None, &[], None);
        if let Some(create) = refreshed.iter_mut().find(|i| i.id == "project.create") {
            create.enabled = true;
        }
        state.set_items(refreshed);
        assert_eq!(
            state.selected_item().map(|i| i.id.as_str()),
            Some("locale.switch:en")
        );

        // If the selected item disappears, selection resets explicitly to index 0.
        let without_en: Vec<PaletteItem> = build_palette_items(&catalog, None, &[], None)
            .into_iter()
            .filter(|i| i.id != "locale.switch:en")
            .collect();
        state.set_items(without_en);
        assert_eq!(state.selected_index(), 0);
    }

    #[test]
    fn multi_token_query_matches_across_title_and_keywords() {
        let catalog = I18nCatalog::bundled().expect("bundled");
        let items = build_palette_items(&catalog, None, &[], None);
        let results = filter_palette_items(&items, "locale es");
        assert!(
            results
                .first()
                .is_some_and(|m| m.item.action == PaletteAction::SwitchLocale {
                    tag: "es".to_string()
                }),
            "expected Spanish locale switch first, got {results:?}"
        );
    }

    #[test]
    fn confirm_index_ignores_out_of_bounds_and_disabled() {
        let catalog = I18nCatalog::bundled().expect("bundled");
        let items = build_palette_items(&catalog, None, &[], None);
        let mut state = PaletteState::new();
        state.open(items);
        assert!(state.confirm_index(999).is_none());
        assert!(state.is_open());
    }

    #[test]
    fn offline_palette_disables_snapshot_restore_items_even_with_active_project() {
        let catalog = I18nCatalog::bundled().expect("bundled");
        let snaps = vec![TimeTravelSnapshot {
            snapshot_id: "snap-1".to_string(),
            label: "Saved Cut".to_string(),
            kind: TimeTravelSnapshotKind::Named,
            created_at: "2026-12-15T12:00:00Z".to_string(),
            revision: 1,
            uncompressed_bytes: 512,
            compressed_bytes: 256,
            payload_sha256: "a".repeat(64),
        }];
        let items = build_palette_items_with_snapshots(
            &catalog,
            None,
            &[],
            Some(Path::new("/tmp/project")),
            &snaps,
        );
        let restore_item = items
            .iter()
            .find(|i| matches!(i.action, PaletteAction::RestoreTimeTravelSnapshot { .. }))
            .expect("restore snapshot item");
        assert!(
            !restore_item.enabled,
            "snapshot restore items must be disabled when zondad registry is offline"
        );
    }

    #[test]
    fn offline_palette_matches_spanish_snapshot_keywords_and_caps_snapshot_expansion() {
        let mut catalog = I18nCatalog::bundled().expect("bundled");
        catalog.set_locale("es").expect("set es");

        let snaps: Vec<TimeTravelSnapshot> = (0..200u64)
            .map(|i| TimeTravelSnapshot {
                snapshot_id: format!("snap-{i:04}"),
                label: format!("Punto {i}"),
                kind: TimeTravelSnapshotKind::Named,
                created_at: "2026-12-15T12:00:00Z".to_string(),
                revision: i,
                uncompressed_bytes: 512,
                compressed_bytes: 256,
                payload_sha256: "a".repeat(64),
            })
            .collect();

        let items = build_palette_items_with_snapshots(&catalog, None, &[], None, &snaps);
        let restore_count = items
            .iter()
            .filter(|i| matches!(i.action, PaletteAction::RestoreTimeTravelSnapshot { .. }))
            .count();
        assert_eq!(
            restore_count, MAX_PALETTE_SNAPSHOT_ITEMS,
            "palette must cap expanded snapshot restore entries to preserve 120Hz filtering"
        );

        let by_instantanea = filter_palette_items(&items, "instantanea");
        assert!(
            by_instantanea
                .iter()
                .any(|m| m.item.id == "snapshot.open" && m.item.action == PaletteAction::OpenTimeTravel),
            "offline Spanish query `instantanea` must find snapshot.open"
        );
        assert!(
            by_instantanea.iter().any(|m| {
                m.item.id == "snapshot.create"
                    && m.item.action == PaletteAction::CreateTimeTravelSnapshot
            }),
            "offline Spanish query `instantanea` must find snapshot.create"
        );

        let by_historial = filter_palette_items(&items, "historial");
        assert!(
            by_historial.iter().any(|m| m.item.id == "snapshot.open"),
            "offline Spanish query `historial` must find snapshot.open"
        );
    }
}
