use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use zonda_plugin::PluginRegistry;

use crate::error::DaemonError;

/// Schema version for `GET /v1/commands` responses.
pub const COMMAND_REGISTRY_SCHEMA_VERSION: u32 = 1;

const MAX_COMMAND_KEY_LEN: usize = 128;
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
        if keywords.iter().any(|k| k.trim().is_empty()) {
            return Err(DaemonError::InvalidCommandDescriptor {
                field: "keywords",
                reason: "keywords cannot contain empty strings",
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
/// `edit.redo`, `brand_kit.apply`, `platform_preset.apply`); later slices (`U3e`, `U4e`, `U5d`)
/// register additional descriptors via [`CommandRegistry::register`] without stubbing unbuilt
/// features.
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
                _ => desc.enabled && (!desc.requires_project || has_active),
            };
            merged.insert(desc.id.clone(), desc);
        }

        if let Some(plugins) = plugin_registry {
            for kit in plugins
                .brand_kits()
                .into_iter()
                .take(MAX_DYNAMIC_PACK_COMMANDS_PER_KIND)
            {
                let raw_id = &kit.brand_kit.id;
                let Some(cmd_id) =
                    allocate_unique_command_id(&merged, "brand_kit.apply.", raw_id)
                else {
                    continue;
                };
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
                    kit.brand_kit.name.as_str(),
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
                            default_value: Some(kit.brand_kit.name.clone()),
                        },
                    ],
                };
                if desc.validate().is_ok() {
                    merged.insert(cmd_id, desc);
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

            for resolved in sorted_presets
                .into_iter()
                .take(MAX_DYNAMIC_PACK_COMMANDS_PER_KIND)
            {
                let preset = &resolved.preset;
                let Some(cmd_id) =
                    allocate_unique_command_id(&merged, "platform_preset.apply.", &preset.id)
                else {
                    continue;
                };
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
                    preset.aspect_ratio.clone(),
                    preset.name.clone(),
                    dims.clone(),
                ];
                kw_owned.extend(preset.platforms.iter().cloned());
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
                            default_value: Some(preset.name.clone()),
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

fn dedup_non_empty_keywords<'a>(iter: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for raw in iter {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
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
}
