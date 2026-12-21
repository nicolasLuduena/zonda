use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use zonda_plugin::{MediaToolKind, PluginRegistry};

use crate::error::DaemonError;

/// Schema version for `GET /v1/commands` responses.
pub const COMMAND_REGISTRY_SCHEMA_VERSION: u32 = 1;

const MAX_COMMAND_KEY_LEN: usize = 128;
const MAX_COMMAND_KEYWORDS: usize = 32;
const MAX_COMMAND_KEYWORD_BYTES: usize = 128;
const MAX_COMMAND_ARG_DEFAULT_BYTES: usize = 512;
const MAX_PACK_ID_BYTES: usize = 128;
const MAX_PACK_NAME_BYTES: usize = 256;
const MAX_DYNAMIC_PACK_COMMANDS_PER_KIND: usize = 128;
const CANONICAL_PRESET_ORDER: [&str; 4] = ["9:16", "4:5", "1:1", "16:9"];

/// Typed argument kinds advertised by [`CommandArgSpec`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommandArgKind {
    String,
    Path,
    Bcp47Locale,
}

/// Structured argument metadata advertised for a registered command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandArgSpec {
    pub name: String,
    pub label_key: String,
    pub kind: CommandArgKind,
    pub required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_value: Option<String>,
}

impl CommandArgSpec {
    fn validate(&self) -> Result<(), DaemonError> {
        if !is_valid_identifier(&self.name) {
            return Err(DaemonError::InvalidCommandDescriptor {
                field: "args.name",
                reason: "argument name must be a non-empty lowercase ASCII identifier",
            });
        }
        if self.label_key.trim().is_empty() || self.label_key.len() > MAX_COMMAND_KEY_LEN {
            return Err(DaemonError::InvalidCommandDescriptor {
                field: "args.label_key",
                reason: "argument label_key must be non-empty and within length bounds",
            });
        }
        if let Some(val) = &self.default_value
            && (val.len() > MAX_COMMAND_ARG_DEFAULT_BYTES || val.contains('\0'))
        {
            return Err(DaemonError::InvalidCommandDescriptor {
                field: "args.default_value",
                reason: "argument default_value exceeds byte bounds or contains NUL",
            });
        }
        Ok(())
    }
}

/// Extensible descriptor for an executable command advertised by `zondad`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandDescriptor {
    pub id: String,
    pub title_key: String,
    pub category_key: String,
    #[serde(default)]
    pub keywords: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shortcut: Option<String>,
    pub enabled: bool,
    pub requires_project: bool,
    #[serde(default)]
    pub args: Vec<CommandArgSpec>,
}

impl CommandDescriptor {
    /// Validates descriptor invariants before registration.
    pub fn validate(&self) -> Result<(), DaemonError> {
        let Self {
            id,
            title_key,
            category_key,
            keywords,
            shortcut,
            enabled: _,
            requires_project: _,
            args,
        } = self;

        if !is_valid_command_id(id) {
            return Err(DaemonError::InvalidCommandDescriptor {
                field: "id",
                reason: "command id must use lowercase ASCII letters, digits, '.', '_', or '-' without '..'",
            });
        }
        if title_key.trim().is_empty() || title_key.len() > MAX_COMMAND_KEY_LEN {
            return Err(DaemonError::InvalidCommandDescriptor {
                field: "title_key",
                reason: "title_key must be non-empty and within length bounds",
            });
        }
        if category_key.trim().is_empty() || category_key.len() > MAX_COMMAND_KEY_LEN {
            return Err(DaemonError::InvalidCommandDescriptor {
                field: "category_key",
                reason: "category_key must be non-empty and within length bounds",
            });
        }
        if keywords.len() > MAX_COMMAND_KEYWORDS {
            return Err(DaemonError::InvalidCommandDescriptor {
                field: "keywords",
                reason: "keywords exceed maximum allowed count",
            });
        }
        if keywords
            .iter()
            .any(|k| k.trim().is_empty() || k.len() > MAX_COMMAND_KEYWORD_BYTES || k.contains('\0'))
        {
            return Err(DaemonError::InvalidCommandDescriptor {
                field: "keywords",
                reason: "keywords must be non-empty, NUL-free, and within byte bounds",
            });
        }
        if let Some(sc) = shortcut
            && sc.trim().is_empty()
        {
            return Err(DaemonError::InvalidCommandDescriptor {
                field: "shortcut",
                reason: "shortcut cannot be empty when present",
            });
        }
        for arg in args {
            arg.validate()?;
        }
        Ok(())
    }
}

/// One searchable Project advertised alongside commands by `GET /v1/commands`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchableProject {
    pub path: String,
    pub title: String,
    pub last_opened: String,
    pub is_active: bool,
}

/// Authenticated response returned by `GET /v1/commands`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommandRegistryResponse {
    pub schema_version: u32,
    pub active_project: Option<String>,
    pub commands: Vec<CommandDescriptor>,
    pub projects: Vec<SearchableProject>,
}

/// Extensible daemon command registry holding validated [`CommandDescriptor`] entries.
///
/// Ships only actions that exist on `main` today (`project.create`, `project.switch`, `edit.undo`,
/// `edit.redo`, `brand_kit.apply`, `platform_preset.apply`, `snapshot.open`, `snapshot.create`,
/// `snapshot.restore`); later slices (`U3e`, `U4e`) register additional descriptors via
/// [`CommandRegistry::register`] without stubbing unbuilt features.
#[derive(Debug, Clone, Default)]
pub struct CommandRegistry {
    commands: BTreeMap<String, CommandDescriptor>,
}

impl CommandRegistry {
    pub fn new() -> Self {
        Self {
            commands: BTreeMap::new(),
        }
    }

    /// Populates the baseline built-in commands that are implemented on `main`.
    pub fn with_builtin_commands() -> Self {
        let mut reg = Self::new();
        let builtins = [
            CommandDescriptor {
                id: "project.create".to_string(),
                title_key: "cmd-project-create-title".to_string(),
                category_key: "cmd-category-project".to_string(),
                keywords: vec![
                    "new".to_string(),
                    "project".to_string(),
                    "create".to_string(),
                    "workspace".to_string(),
                    "nuevo".to_string(),
                    "proyecto".to_string(),
                    "crear".to_string(),
                ],
                shortcut: None,
                enabled: true,
                requires_project: false,
                args: vec![CommandArgSpec {
                    name: "name".to_string(),
                    label_key: "cmd-arg-project-name".to_string(),
                    kind: CommandArgKind::String,
                    required: false,
                    default_value: None,
                }],
            },
            CommandDescriptor {
                id: "project.switch".to_string(),
                title_key: "cmd-project-switch-title".to_string(),
                category_key: "cmd-category-project".to_string(),
                keywords: vec![
                    "switch".to_string(),
                    "open".to_string(),
                    "project".to_string(),
                    "recent".to_string(),
                    "cambiar".to_string(),
                    "abrir".to_string(),
                    "proyecto".to_string(),
                ],
                shortcut: None,
                enabled: false,
                requires_project: false,
                args: vec![CommandArgSpec {
                    name: "path".to_string(),
                    label_key: "cmd-arg-project-path".to_string(),
                    kind: CommandArgKind::Path,
                    required: true,
                    default_value: None,
                }],
            },
            CommandDescriptor {
                id: "edit.undo".to_string(),
                title_key: "cmd-edit-undo-title".to_string(),
                category_key: "cmd-category-edit".to_string(),
                keywords: vec![
                    "undo".to_string(),
                    "revert".to_string(),
                    "back".to_string(),
                    "deshacer".to_string(),
                    "volver".to_string(),
                ],
                shortcut: Some("Mod+Z".to_string()),
                enabled: false,
                requires_project: true,
                args: Vec::new(),
            },
            CommandDescriptor {
                id: "edit.redo".to_string(),
                title_key: "cmd-edit-redo-title".to_string(),
                category_key: "cmd-category-edit".to_string(),
                keywords: vec![
                    "redo".to_string(),
                    "reapply".to_string(),
                    "forward".to_string(),
                    "rehacer".to_string(),
                    "repetir".to_string(),
                ],
                shortcut: Some("Mod+Shift+Z".to_string()),
                enabled: false,
                requires_project: true,
                args: Vec::new(),
            },
            CommandDescriptor {
                id: "brand_kit.apply".to_string(),
                title_key: "cmd-brand-kit-apply-title".to_string(),
                category_key: "cmd-category-brand-kit".to_string(),
                keywords: vec![
                    "brand".to_string(),
                    "kit".to_string(),
                    "apply".to_string(),
                    "palette".to_string(),
                    "color".to_string(),
                    "marca".to_string(),
                    "aplicar".to_string(),
                    "paleta".to_string(),
                ],
                shortcut: None,
                enabled: true,
                requires_project: true,
                args: vec![CommandArgSpec {
                    name: "brand_kit_id".to_string(),
                    label_key: "cmd-arg-brand-kit-id".to_string(),
                    kind: CommandArgKind::String,
                    required: true,
                    default_value: None,
                }],
            },
            CommandDescriptor {
                id: "platform_preset.apply".to_string(),
                title_key: "cmd-platform-preset-apply-title".to_string(),
                category_key: "cmd-category-platform-preset".to_string(),
                keywords: vec![
                    "platform".to_string(),
                    "preset".to_string(),
                    "apply".to_string(),
                    "aspect".to_string(),
                    "ratio".to_string(),
                    "resize".to_string(),
                    "preajuste".to_string(),
                    "plataforma".to_string(),
                    "aplicar".to_string(),
                    "formato".to_string(),
                ],
                shortcut: None,
                enabled: true,
                requires_project: true,
                args: vec![
                    CommandArgSpec {
                        name: "preset_id".to_string(),
                        label_key: "cmd-arg-preset-id".to_string(),
                        kind: CommandArgKind::String,
                        required: true,
                        default_value: None,
                    },
                    CommandArgSpec {
                        name: "composition_id".to_string(),
                        label_key: "cmd-arg-composition-id".to_string(),
                        kind: CommandArgKind::String,
                        required: false,
                        default_value: None,
                    },
                ],
            },
            CommandDescriptor {
                id: "snapshot.open".to_string(),
                title_key: "cmd-snapshot-open-title".to_string(),
                category_key: "cmd-category-history".to_string(),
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
                shortcut: Some("Mod+Shift+H".to_string()),
                enabled: true,
                requires_project: true,
                args: Vec::new(),
            },
            CommandDescriptor {
                id: "snapshot.create".to_string(),
                title_key: "cmd-snapshot-create-title".to_string(),
                category_key: "cmd-category-history".to_string(),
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
                shortcut: None,
                enabled: true,
                requires_project: true,
                args: vec![CommandArgSpec {
                    name: "label".to_string(),
                    label_key: "cmd-arg-snapshot-label".to_string(),
                    kind: CommandArgKind::String,
                    required: false,
                    default_value: None,
                }],
            },
            CommandDescriptor {
                id: "snapshot.restore".to_string(),
                title_key: "cmd-snapshot-restore-title".to_string(),
                category_key: "cmd-category-history".to_string(),
                keywords: vec![
                    "snapshot".to_string(),
                    "restore".to_string(),
                    "revert".to_string(),
                    "jump".to_string(),
                    "checkpoint".to_string(),
                    "history".to_string(),
                    "restaurar".to_string(),
                    "instantanea".to_string(),
                    "volver".to_string(),
                ],
                shortcut: None,
                enabled: true,
                requires_project: true,
                args: vec![CommandArgSpec {
                    name: "snapshot_id".to_string(),
                    label_key: "cmd-arg-snapshot-id".to_string(),
                    kind: CommandArgKind::String,
                    required: true,
                    default_value: None,
                }],
            },
            CommandDescriptor {
                id: "plugins.reload".to_string(),
                title_key: "cmd-plugins-reload-title".to_string(),
                category_key: "cmd-category-plugins".to_string(),
                keywords: vec![
                    "reload".to_string(),
                    "plugins".to_string(),
                    "skills".to_string(),
                    "refresh".to_string(),
                    "brand".to_string(),
                    "presets".to_string(),
                    "recargar".to_string(),
                    "complementos".to_string(),
                    "habilidades".to_string(),
                    "actualizar".to_string(),
                ],
                shortcut: None,
                enabled: true,
                requires_project: false,
                args: Vec::new(),
            },
            CommandDescriptor {
                id: "layer.remove_background".to_string(),
                title_key: "cmd-layer-remove-background-title".to_string(),
                category_key: "cmd-category-layer".to_string(),
                keywords: vec![
                    "remove".to_string(),
                    "background".to_string(),
                    "cutout".to_string(),
                    "matte".to_string(),
                    "segment".to_string(),
                    "transparent".to_string(),
                    "alpha".to_string(),
                    "quitar".to_string(),
                    "fondo".to_string(),
                    "recorte".to_string(),
                    "transparente".to_string(),
                ],
                shortcut: None,
                enabled: false,
                requires_project: true,
                args: Vec::new(),
            },
        ];

        for desc in builtins {
            let _ = reg.register(desc);
        }
        reg
    }

    /// Registers a new validated [`CommandDescriptor`], rejecting duplicates or malformed metadata.
    pub fn register(&mut self, descriptor: CommandDescriptor) -> Result<(), DaemonError> {
        descriptor.validate()?;
        if self.commands.contains_key(&descriptor.id) {
            return Err(DaemonError::InvalidCommandDescriptor {
                field: "id",
                reason: "command id is already registered",
            });
        }
        self.commands.insert(descriptor.id.clone(), descriptor);
        Ok(())
    }

    /// Returns registered descriptors in deterministic sorted ID order.
    pub fn descriptors(&self) -> Vec<CommandDescriptor> {
        self.commands.values().cloned().collect()
    }

    /// Produces a dynamic [`CommandRegistryResponse`] reflecting current active project state,
    /// Undo/Redo availability, and searchable Projects.
    pub fn snapshot(
        &self,
        active_project: Option<String>,
        can_undo: bool,
        can_redo: bool,
        projects: Vec<SearchableProject>,
    ) -> CommandRegistryResponse {
        let has_composition = active_project.is_some();
        self.snapshot_with_plugins(
            active_project,
            has_composition,
            can_undo,
            can_redo,
            projects,
            None,
        )
    }

    /// Produces a dynamic [`CommandRegistryResponse`] reflecting active project/composition state,
    /// Undo/Redo availability, searchable Projects, and concrete per-pack Brand Kit and Platform
    /// Preset commands discovered in `plugin_registry`.
    pub fn snapshot_with_plugins(
        &self,
        active_project: Option<String>,
        has_composition: bool,
        can_undo: bool,
        can_redo: bool,
        projects: Vec<SearchableProject>,
        plugin_registry: Option<&PluginRegistry>,
    ) -> CommandRegistryResponse {
        let has_active = active_project.is_some();
        let has_projects = !projects.is_empty();

        let mut merged: BTreeMap<String, CommandDescriptor> = BTreeMap::new();
        for desc in self.commands.values().cloned() {
            let mut desc = desc;
            desc.enabled = match desc.id.as_str() {
                "edit.undo" => has_active && can_undo,
                "edit.redo" => has_active && can_redo,
                "project.switch" => has_projects,
                "brand_kit.apply" => has_active,
                "platform_preset.apply" => has_active && has_composition,
                "layer.remove_background" => {
                    has_active
                        && plugin_registry.is_some_and(|p| {
                            !p.media_tools_by_kind(MediaToolKind::MatteSegment).is_empty()
                        })
                }
                _ => desc.enabled && (!desc.requires_project || has_active),
            };
            merged.insert(desc.id.clone(), desc);
        }

        if let Some(plugins) = plugin_registry {
            let mut added_kits = 0usize;
            for kit in plugins.brand_kits() {
                if added_kits >= MAX_DYNAMIC_PACK_COMMANDS_PER_KIND {
                    break;
                }
                let raw_id = &kit.brand_kit.id;
                if !is_valid_pack_id(raw_id) {
                    continue;
                }
                let Some(cmd_id) =
                    allocate_unique_command_id(&merged, "brand_kit.apply.", raw_id)
                else {
                    continue;
                };
                let bounded_name = truncate_utf8_bytes(&kit.brand_kit.name, MAX_PACK_NAME_BYTES);
                if bounded_name.trim().is_empty() || bounded_name.contains('\0') {
                    continue;
                }
                let keywords = dedup_non_empty_keywords([
                    "brand",
                    "kit",
                    "apply",
                    "palette",
                    "color",
                    "marca",
                    "aplicar",
                    "paleta",
                    raw_id.as_str(),
                    bounded_name,
                ]);
                let desc = CommandDescriptor {
                    id: cmd_id.clone(),
                    title_key: "cmd-brand-kit-apply-item".to_string(),
                    category_key: "cmd-category-brand-kit".to_string(),
                    keywords,
                    shortcut: None,
                    enabled: has_active,
                    requires_project: true,
                    args: vec![
                        CommandArgSpec {
                            name: "brand_kit_id".to_string(),
                            label_key: "cmd-arg-brand-kit-id".to_string(),
                            kind: CommandArgKind::String,
                            required: true,
                            default_value: Some(raw_id.clone()),
                        },
                        CommandArgSpec {
                            name: "brand_kit_name".to_string(),
                            label_key: "cmd-arg-brand-kit-name".to_string(),
                            kind: CommandArgKind::String,
                            required: false,
                            default_value: Some(bounded_name.to_string()),
                        },
                    ],
                };
                if desc.validate().is_ok() {
                    merged.insert(cmd_id, desc);
                    added_kits += 1;
                }
            }

            let mut sorted_presets = plugins.platform_presets();
            sorted_presets.sort_by(|a, b| {
                let rank_a = CANONICAL_PRESET_ORDER
                    .iter()
                    .position(|&c| c == a.preset.id)
                    .unwrap_or(CANONICAL_PRESET_ORDER.len());
                let rank_b = CANONICAL_PRESET_ORDER
                    .iter()
                    .position(|&c| c == b.preset.id)
                    .unwrap_or(CANONICAL_PRESET_ORDER.len());
                rank_a.cmp(&rank_b).then_with(|| a.preset.id.cmp(&b.preset.id))
            });

            let mut added_presets = 0usize;
            for resolved in sorted_presets {
                if added_presets >= MAX_DYNAMIC_PACK_COMMANDS_PER_KIND {
                    break;
                }
                let preset = &resolved.preset;
                if !is_valid_pack_id(&preset.id) {
                    continue;
                }
                let Some(cmd_id) =
                    allocate_unique_command_id(&merged, "platform_preset.apply.", &preset.id)
                else {
                    continue;
                };
                let bounded_name = truncate_utf8_bytes(&preset.name, MAX_PACK_NAME_BYTES);
                if bounded_name.trim().is_empty() || bounded_name.contains('\0') {
                    continue;
                }
                let bounded_ratio = truncate_utf8_bytes(&preset.aspect_ratio, MAX_PACK_ID_BYTES);
                let dims = format!("{}x{}", preset.width, preset.height);
                let mut kw_owned: Vec<String> = vec![
                    "platform".to_string(),
                    "preset".to_string(),
                    "apply".to_string(),
                    "aspect".to_string(),
                    "ratio".to_string(),
                    "resize".to_string(),
                    "preajuste".to_string(),
                    "plataforma".to_string(),
                    "aplicar".to_string(),
                    preset.id.clone(),
                    bounded_ratio.to_string(),
                    bounded_name.to_string(),
                    dims.clone(),
                ];
                kw_owned.extend(
                    preset
                        .platforms
                        .iter()
                        .take(MAX_COMMAND_KEYWORDS)
                        .map(|p| truncate_utf8_bytes(p, MAX_COMMAND_KEYWORD_BYTES).to_string()),
                );
                let keywords = dedup_non_empty_keywords(kw_owned.iter().map(String::as_str));

                let desc = CommandDescriptor {
                    id: cmd_id.clone(),
                    title_key: "cmd-platform-preset-apply-item".to_string(),
                    category_key: "cmd-category-platform-preset".to_string(),
                    keywords,
                    shortcut: None,
                    enabled: has_active && has_composition,
                    requires_project: true,
                    args: vec![
                        CommandArgSpec {
                            name: "preset_id".to_string(),
                            label_key: "cmd-arg-preset-id".to_string(),
                            kind: CommandArgKind::String,
                            required: true,
                            default_value: Some(preset.id.clone()),
                        },
                        CommandArgSpec {
                            name: "preset_name".to_string(),
                            label_key: "cmd-arg-preset-name".to_string(),
                            kind: CommandArgKind::String,
                            required: false,
                            default_value: Some(bounded_name.to_string()),
                        },
                        CommandArgSpec {
                            name: "dimensions".to_string(),
                            label_key: "cmd-arg-preset-dimensions".to_string(),
                            kind: CommandArgKind::String,
                            required: false,
                            default_value: Some(dims),
                        },
                    ],
                };
                if desc.validate().is_ok() {
                    merged.insert(cmd_id, desc);
                    added_presets += 1;
                }
            }
        }

        CommandRegistryResponse {
            schema_version: COMMAND_REGISTRY_SCHEMA_VERSION,
            active_project,
            commands: merged.into_values().collect(),
            projects,
        }
    }
}

fn sanitize_command_id_segment(raw: &str) -> String {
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

fn allocate_unique_command_id(
    existing: &BTreeMap<String, CommandDescriptor>,
    prefix: &str,
    raw_id: &str,
) -> Option<String> {
    let seg = sanitize_command_id_segment(raw_id);
    let max_seg_len = MAX_COMMAND_KEY_LEN.saturating_sub(prefix.len());
    let base_seg: String = seg.chars().take(max_seg_len).collect();
    let candidate = format!("{prefix}{base_seg}");
    if !existing.contains_key(&candidate) {
        return Some(candidate);
    }
    for suffix_idx in 2u32..=999 {
        let suffix = format!("-{suffix_idx}");
        let trunc_len = MAX_COMMAND_KEY_LEN.saturating_sub(prefix.len() + suffix.len());
        let trunc: String = base_seg.chars().take(trunc_len).collect();
        let next = format!("{prefix}{trunc}{suffix}");
        if !existing.contains_key(&next) {
            return Some(next);
        }
    }
    None
}

fn is_valid_pack_id(id: &str) -> bool {
    if id.is_empty() || id.len() > MAX_PACK_ID_BYTES {
        return false;
    }
    if id.contains("..") || id.starts_with('.') || id.ends_with('.') {
        return false;
    }
    if id.contains('/') || id.contains('\\') {
        return false;
    }
    !id
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || c == '\0')
}

fn truncate_utf8_bytes(raw: &str, max_bytes: usize) -> &str {
    if raw.len() <= max_bytes {
        return raw;
    }
    let mut end = max_bytes;
    while end > 0 && !raw.is_char_boundary(end) {
        end -= 1;
    }
    raw.get(..end).unwrap_or("")
}

fn dedup_non_empty_keywords<'a>(iter: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for raw in iter {
        if out.len() >= MAX_COMMAND_KEYWORDS {
            break;
        }
        let trimmed = truncate_utf8_bytes(raw.trim(), MAX_COMMAND_KEYWORD_BYTES).trim();
        if trimmed.is_empty() || trimmed.contains('\0') {
            continue;
        }
        let lower = trimmed.to_lowercase();
        if seen.insert(lower) {
            out.push(trimmed.to_string());
        }
    }
    out
}

fn is_valid_command_id(id: &str) -> bool {
    if id.is_empty() || id.len() > MAX_COMMAND_KEY_LEN || id.contains("..") {
        return false;
    }
    let mut bytes = id.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    if !first.is_ascii_lowercase() {
        return false;
    }
    bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-'))
}

fn is_valid_identifier(name: &str) -> bool {
    if name.is_empty() || name.len() > MAX_COMMAND_KEY_LEN {
        return false;
    }
    let mut bytes = name.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    if !first.is_ascii_lowercase() {
        return false;
    }
    bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_computes_dynamic_enabled_flags_deterministically() {
        let reg = CommandRegistry::with_builtin_commands();
        let snap = reg.snapshot(Some("/tmp/a".to_string()), true, false, vec![]);
        assert_eq!(snap.schema_version, COMMAND_REGISTRY_SCHEMA_VERSION);
        let undo = snap
            .commands
            .iter()
            .find(|c| c.id == "edit.undo")
            .expect("undo");
        let redo = snap
            .commands
            .iter()
            .find(|c| c.id == "edit.redo")
            .expect("redo");
        let switch = snap
            .commands
            .iter()
            .find(|c| c.id == "project.switch")
            .expect("switch");
        assert!(undo.enabled);
        assert!(!redo.enabled);
        assert!(!switch.enabled);
    }

    #[test]
    fn custom_command_requiring_project_respects_active_project_presence() {
        let mut reg = CommandRegistry::new();
        reg.register(CommandDescriptor {
            id: "canvas.center".to_string(),
            title_key: "cmd-canvas-center".to_string(),
            category_key: "cmd-category-view".to_string(),
            keywords: vec!["center".to_string()],
            shortcut: None,
            enabled: true,
            requires_project: true,
            args: vec![],
        })
        .expect("register custom");

        let without_proj = reg.snapshot(None, false, false, vec![]);
        assert!(!without_proj.commands[0].enabled);

        let with_proj = reg.snapshot(Some("/tmp/p".to_string()), false, false, vec![]);
        assert!(with_proj.commands[0].enabled);
    }

    #[test]
    fn allocate_unique_command_id_disambiguates_collisions_and_never_overwrites_on_exhaustion() {
        let dummy = |id: String| CommandDescriptor {
            id,
            title_key: "cmd-valid".to_string(),
            category_key: "cmd-cat".to_string(),
            keywords: vec![],
            shortcut: None,
            enabled: true,
            requires_project: false,
            args: vec![],
        };

        let mut map = BTreeMap::new();
        let first = allocate_unique_command_id(&map, "platform_preset.apply.", "9:16")
            .expect("first slot");
        assert_eq!(first, "platform_preset.apply.9-16");
        map.insert(first.clone(), dummy(first));

        let second = allocate_unique_command_id(&map, "platform_preset.apply.", "9-16")
            .expect("disambiguated slot");
        assert_eq!(second, "platform_preset.apply.9-16-2");
        map.insert(second.clone(), dummy(second));

        // Exhaust all 2..=999 suffixes and verify None is returned rather than overwriting `9-16`.
        for idx in 3u32..=999 {
            let id = format!("platform_preset.apply.9-16-{idx}");
            map.insert(id.clone(), dummy(id));
        }
        assert_eq!(
            allocate_unique_command_id(&map, "platform_preset.apply.", "9/16"),
            None
        );
    }

    #[test]
    fn command_validation_and_plugin_snapshot_enforce_string_and_pack_id_bounds() {
        // Oversized keyword, too many keywords, and oversized arg default_value are rejected.
        let oversized_kw = CommandDescriptor {
            id: "test.oversized".to_string(),
            title_key: "cmd-title".to_string(),
            category_key: "cmd-cat".to_string(),
            keywords: vec!["k".repeat(MAX_COMMAND_KEYWORD_BYTES + 1)],
            shortcut: None,
            enabled: true,
            requires_project: false,
            args: vec![],
        };
        assert!(oversized_kw.validate().is_err());

        let too_many_kws = CommandDescriptor {
            id: "test.many".to_string(),
            title_key: "cmd-title".to_string(),
            category_key: "cmd-cat".to_string(),
            keywords: (0..=MAX_COMMAND_KEYWORDS)
                .map(|i| format!("kw-{i}"))
                .collect(),
            shortcut: None,
            enabled: true,
            requires_project: false,
            args: vec![],
        };
        assert!(too_many_kws.validate().is_err());

        let oversized_arg = CommandDescriptor {
            id: "test.arg".to_string(),
            title_key: "cmd-title".to_string(),
            category_key: "cmd-cat".to_string(),
            keywords: vec![],
            shortcut: None,
            enabled: true,
            requires_project: false,
            args: vec![CommandArgSpec {
                name: "brand_kit_name".to_string(),
                label_key: "cmd-arg-brand-kit-name".to_string(),
                kind: CommandArgKind::String,
                required: false,
                default_value: Some("x".repeat(MAX_COMMAND_ARG_DEFAULT_BYTES + 1)),
            }],
        };
        assert!(oversized_arg.validate().is_err());

        // Leading-dot and >128-byte pack IDs are rejected by is_valid_pack_id.
        assert!(!is_valid_pack_id(".brand.kit"));
        assert!(!is_valid_pack_id("brand.kit."));
        assert!(!is_valid_pack_id(&"a".repeat(MAX_PACK_ID_BYTES + 1)));
        assert!(is_valid_pack_id("zonda.brand.studio-ember"));
        assert!(is_valid_pack_id("9:16"));

        // snapshot_with_plugins bounds huge names and skips unsafe/oversized pack IDs.
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let plugins_dir = tmp.path().join("plugins");

        let leading_dot_dir = plugins_dir.join("leading-dot");
        std::fs::create_dir_all(&leading_dot_dir).expect("mkdir leading-dot");
        std::fs::write(
            leading_dot_dir.join("brand-kit.json"),
            serde_json::json!({
                "schema_version": 1,
                "id": ".leading.dot",
                "name": "Leading Dot Kit",
                "version": "1.0.0",
                "palette": { "primary": "#112233" }
            })
            .to_string(),
        )
        .expect("write leading-dot");

        let huge_id_dir = plugins_dir.join("huge-id");
        std::fs::create_dir_all(&huge_id_dir).expect("mkdir huge-id");
        std::fs::write(
            huge_id_dir.join("brand-kit.json"),
            serde_json::json!({
                "schema_version": 1,
                "id": "b".repeat(MAX_PACK_ID_BYTES + 10),
                "name": "Oversized ID Kit",
                "version": "1.0.0",
                "palette": { "primary": "#112233" }
            })
            .to_string(),
        )
        .expect("write huge-id");

        let huge_name_dir = plugins_dir.join("huge-name");
        std::fs::create_dir_all(&huge_name_dir).expect("mkdir huge-name");
        std::fs::write(
            huge_name_dir.join("brand-kit.json"),
            serde_json::json!({
                "schema_version": 1,
                "id": "valid.huge.name",
                "name": "É".repeat(4000),
                "version": "1.0.0",
                "palette": { "primary": "#112233" }
            })
            .to_string(),
        )
        .expect("write huge-name");

        let plugin_reg =
            PluginRegistry::discover(Some(tmp.path()), None).expect("discover plugins");
        let cmd_reg = CommandRegistry::with_builtin_commands();
        let snap = cmd_reg.snapshot_with_plugins(
            Some("/tmp/proj".to_string()),
            true,
            false,
            false,
            vec![],
            Some(&plugin_reg),
        );

        assert!(
            !snap
                .commands
                .iter()
                .any(|c| c.args.iter().any(|a| a.default_value.as_deref() == Some(".leading.dot"))),
            "leading-dot pack ID must not appear in GET /v1/commands"
        );
        assert!(
            !snap
                .commands
                .iter()
                .any(|c| c.id.contains(&"b".repeat(50))),
            "oversized >128-byte pack ID must not appear in GET /v1/commands"
        );

        let bounded_cmd = snap
            .commands
            .iter()
            .find(|c| c.id == "brand_kit.apply.valid.huge.name")
            .expect("valid pack with huge name should be bounded, not dropped");
        assert!(bounded_cmd.validate().is_ok());
        let name_default = bounded_cmd
            .args
            .iter()
            .find(|a| a.name == "brand_kit_name")
            .and_then(|a| a.default_value.as_deref())
            .expect("brand_kit_name");
        assert!(name_default.len() <= MAX_PACK_NAME_BYTES);
        assert!(bounded_cmd.keywords.len() <= MAX_COMMAND_KEYWORDS);
        assert!(
            bounded_cmd
                .keywords
                .iter()
                .all(|k| k.len() <= MAX_COMMAND_KEYWORD_BYTES)
        );
    }
}
