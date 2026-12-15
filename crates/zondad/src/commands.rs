use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::error::DaemonError;

/// Schema version for `GET /v1/commands` responses.
pub const COMMAND_REGISTRY_SCHEMA_VERSION: u32 = 1;

const MAX_COMMAND_KEY_LEN: usize = 128;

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
/// `edit.redo`); later slices (`U2a`, `U3d`, `U3e`, `U4e`, `U5d`) register additional descriptors
/// via [`CommandRegistry::register`] without stubbing unbuilt features.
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

    /// Populates the baseline first-use commands that already exist on `main`.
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
        let has_active = active_project.is_some();
        let has_projects = !projects.is_empty();

        let commands = self
            .commands
            .values()
            .cloned()
            .map(|mut desc| {
                desc.enabled = match desc.id.as_str() {
                    "edit.undo" => has_active && can_undo,
                    "edit.redo" => has_active && can_redo,
                    "project.switch" => has_projects,
                    _ => desc.enabled && (!desc.requires_project || has_active),
                };
                desc
            })
            .collect();

        CommandRegistryResponse {
            schema_version: COMMAND_REGISTRY_SCHEMA_VERSION,
            active_project,
            commands,
            projects,
        }
    }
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
}
