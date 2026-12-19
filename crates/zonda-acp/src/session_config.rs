//! Bounded parsing of ACP session configuration (`configOptions`, legacy `models`/`modes`)
//! and fallback permission policy preferences.
//!
//! Everything here originates in an external agent's JSON response, so every list, ID, label,
//! and description is bounded before it is stored or displayed.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::bounds::{
    MAX_CONFIG_CHOICES, MAX_CONFIG_DESC_BYTES, MAX_CONFIG_ID_BYTES, MAX_CONFIG_LABEL_BYTES,
    MAX_CONFIG_OPTIONS,
};

/// Synthetic config option ID representing a legacy ACP `models` selection.
pub const LEGACY_MODEL_CONFIG_ID: &str = "__legacy_model__";
/// Synthetic config option ID representing a legacy ACP `modes` selection.
pub const LEGACY_MODE_CONFIG_ID: &str = "__legacy_mode__";

/// Semantic category of a session config option.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionConfigCategory {
    Model,
    ThoughtLevel,
    Mode,
    Other,
}

/// Which ACP method updates a config option.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionConfigMechanism {
    ConfigOption,
    LegacyModel,
    LegacyMode,
}

/// One selectable value offered by a [`SessionConfigOption`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionConfigChoice {
    pub value: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
}

/// One bounded session configuration option reported by an ACP agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionConfigOption {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub category: SessionConfigCategory,
    pub mechanism: SessionConfigMechanism,
    pub current_value: String,
    #[serde(default)]
    pub options: Vec<SessionConfigChoice>,
}

/// Snapshot of all session configuration options reported by an ACP agent.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionConfigState {
    #[serde(default)]
    pub options: Vec<SessionConfigOption>,
}

/// How a parsed `config_option_update` payload applies to cached session configuration.
pub(crate) enum ParsedConfigUpdate {
    /// A complete `configOptions` array replaces all cached options.
    Replace(SessionConfigState),
    /// A legacy `models`/`modes` payload merges into cached options without wiping siblings.
    Merge(SessionConfigState),
}

/// What Zonda does when an agent asks for permission and no explicit user answer exists.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FallbackPermissionPolicy {
    #[default]
    Ask,
    AutoApprove,
}

impl Serialize for FallbackPermissionPolicy {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str(match self {
            Self::Ask => "ask",
            Self::AutoApprove => "auto_approve",
        })
    }
}

impl<'de> Deserialize<'de> for FallbackPermissionPolicy {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        // Fail closed: any missing, malformed, or future policy value means "ask the person".
        let value = Value::deserialize(deserializer).unwrap_or(Value::Null);
        Ok(match value.as_str() {
            Some("auto_approve") => Self::AutoApprove,
            _ => Self::Ask,
        })
    }
}

impl SessionConfigState {
    /// Returns the active model option, if the agent exposes one.
    pub fn model_option(&self) -> Option<&SessionConfigOption> {
        self.options
            .iter()
            .find(|option| option.category == SessionConfigCategory::Model)
    }

    /// Returns the active reasoning/thought-level effort option, if present.
    pub fn effort_option(&self) -> Option<&SessionConfigOption> {
        self.options
            .iter()
            .find(|option| option.category == SessionConfigCategory::ThoughtLevel)
    }

    /// Returns the active mode option, if the agent exposes one.
    pub fn mode_option(&self) -> Option<&SessionConfigOption> {
        self.options
            .iter()
            .find(|option| option.category == SessionConfigCategory::Mode)
    }

    /// Looks up an option by its ACP config ID.
    pub fn find_option(&self, config_id: &str) -> Option<&SessionConfigOption> {
        self.options.iter().find(|option| option.id == config_id)
    }

    /// Applies a `current_mode_update` notification. Returns `false` when the mode option is
    /// missing or the agent reported a mode it did not earlier offer.
    pub fn apply_current_mode_update(&mut self, mode_id: &str) -> bool {
        if mode_id.is_empty() || mode_id.len() > MAX_CONFIG_ID_BYTES {
            return false;
        }
        let Some(option) = self
            .options
            .iter_mut()
            .find(|option| option.category == SessionConfigCategory::Mode)
        else {
            return false;
        };
        if option.options.iter().any(|choice| choice.value == mode_id) {
            option.current_value = mode_id.to_string();
            true
        } else {
            false
        }
    }

    /// Parses a `session/new` (or legacy agent response) JSON object, preferring modern
    /// `configOptions` over legacy `models`/`modes` for the same category.
    ///
    /// A present `configOptions` key must be a JSON array; a malformed value is rejected rather
    /// than silently falling back to legacy maps in the same payload.
    pub fn parse_from_session_new(result: &Value) -> Self {
        let mut options = match result.get("configOptions") {
            Some(value) if value.is_array() => Self::parse_config_options_array(value),
            Some(_) => return Self { options: Vec::new() },
            None => Vec::new(),
        };

        let has_model = options
            .iter()
            .any(|option| option.category == SessionConfigCategory::Model);
        let has_mode = options
            .iter()
            .any(|option| option.category == SessionConfigCategory::Mode);

        if !has_model
            && options.len() < MAX_CONFIG_OPTIONS
            && let Some(models) = result.get("models").and_then(parse_legacy_models)
        {
            options.push(models);
        }
        if !has_mode
            && options.len() < MAX_CONFIG_OPTIONS
            && let Some(modes) = result.get("modes").and_then(parse_legacy_modes)
        {
            options.push(modes);
        }

        Self { options }
    }

    /// Parses a `config_option_update` payload, returning `None` when it is malformed (including
    /// a present but non-array `configOptions` key, even alongside legacy maps) or carries no
    /// usable configuration.
    pub(crate) fn parse_update(update: &Value) -> Option<ParsedConfigUpdate> {
        if let Some(options_value) = update.get("configOptions") {
            if !options_value.is_array() {
                return None;
            }
            return Some(ParsedConfigUpdate::Replace(Self {
                options: Self::parse_config_options_array(options_value),
            }));
        }
        if let Some(config) = update.get("config") {
            if let Some(options_value) = config.get("configOptions") {
                if !options_value.is_array() {
                    return None;
                }
                return Some(ParsedConfigUpdate::Replace(Self {
                    options: Self::parse_config_options_array(options_value),
                }));
            }
            if let Some(options_value) = config.get("options") {
                if !options_value.is_array() {
                    return None;
                }
                return Some(ParsedConfigUpdate::Replace(Self {
                    options: Self::parse_config_options_array(options_value),
                }));
            }
        }
        let has_legacy_map = update
            .get("models")
            .and_then(Value::as_object)
            .is_some_and(|models| {
                models
                    .get("availableModels")
                    .is_some_and(Value::is_array)
            })
            || update
                .get("modes")
                .and_then(Value::as_object)
                .is_some_and(|modes| {
                    modes.get("availableModes").is_some_and(Value::is_array)
                });
        if !has_legacy_map {
            return None;
        }
        let parsed = Self::parse_from_session_new(update);
        if parsed.options.is_empty() {
            return None;
        }
        Some(ParsedConfigUpdate::Merge(parsed))
    }

    /// Returns `true` when an update carries a complete `configOptions` array that must replace
    /// (rather than merge into) cached session configuration.
    pub(crate) fn update_replaces_config(update: &Value) -> bool {
        if let Some(options_value) = update.get("configOptions") {
            return options_value.is_array();
        }
        if let Some(config) = update.get("config") {
            if let Some(options_value) = config.get("configOptions") {
                return options_value.is_array();
            }
            if let Some(options_value) = config.get("options") {
                return options_value.is_array();
            }
        }
        false
    }

    /// Parses an ACP `configOptions` array with strict count, byte-length, and UTF-8 bounds.
    pub fn parse_config_options_array(value: &Value) -> Vec<SessionConfigOption> {
        let Some(entries) = value.as_array() else {
            return Vec::new();
        };
        let mut options = Vec::new();
        let mut seen_ids = BTreeSet::new();

        for entry in entries {
            if options.len() >= MAX_CONFIG_OPTIONS {
                break;
            }
            let Some(obj) = entry.as_object() else {
                continue;
            };
            let Some(id) = obj
                .get("id")
                .and_then(Value::as_str)
                .and_then(|id| safe_identifier(id, MAX_CONFIG_ID_BYTES))
            else {
                continue;
            };
            let id = id.to_string();
            if !seen_ids.insert(id.clone()) {
                continue;
            }
            let name = obj
                .get("name")
                .and_then(Value::as_str)
                .map(|raw| bounded_text(raw, MAX_CONFIG_LABEL_BYTES))
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| id.clone());
            let description = obj
                .get("description")
                .and_then(Value::as_str)
                .map(|raw| bounded_text(raw, MAX_CONFIG_DESC_BYTES))
                .filter(|description| !description.is_empty());
            let category = parse_category(
                obj.get("category").and_then(Value::as_str),
                &id,
            );
            let choices = parse_choices(obj.get("options"));
            let current_value = obj
                .get("currentValue")
                .and_then(Value::as_str)
                .and_then(|raw| safe_identifier(raw, MAX_CONFIG_ID_BYTES))
                .map(ToOwned::to_owned)
                .or_else(|| choices.first().map(|choice| choice.value.clone()))
                .unwrap_or_default();

            options.push(SessionConfigOption {
                id,
                name,
                description,
                category,
                mechanism: SessionConfigMechanism::ConfigOption,
                current_value,
                options: choices,
            });
        }

        options
    }
}

fn parse_category(explicit: Option<&str>, id: &str) -> SessionConfigCategory {
    match explicit {
        Some("model") => return SessionConfigCategory::Model,
        Some("thought_level") | Some("thoughtLevel") => {
            return SessionConfigCategory::ThoughtLevel;
        }
        Some("mode") => return SessionConfigCategory::Mode,
        _ => {}
    }
    match id {
        "model" => SessionConfigCategory::Model,
        "thought_level" | "reasoning_effort" | "effort" | "thoughtLevel" => {
            SessionConfigCategory::ThoughtLevel
        }
        "mode" => SessionConfigCategory::Mode,
        _ => SessionConfigCategory::Other,
    }
}

fn parse_choices(value: Option<&Value>) -> Vec<SessionConfigChoice> {
    let Some(entries) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut choices = Vec::new();
    let mut seen_values = BTreeSet::new();

    for entry in entries {
        if choices.len() >= MAX_CONFIG_CHOICES {
            break;
        }
        let Some(obj) = entry.as_object() else {
            continue;
        };
        if let Some(nested) = obj.get("options").and_then(Value::as_array) {
            let group = obj
                .get("group")
                .and_then(Value::as_str)
                .map(|raw| bounded_text(raw, MAX_CONFIG_LABEL_BYTES))
                .filter(|group| !group.is_empty());
            for nested_entry in nested {
                if choices.len() >= MAX_CONFIG_CHOICES {
                    break;
                }
                if let Some(choice) =
                    parse_choice(nested_entry, group.as_deref(), &mut seen_values)
                {
                    choices.push(choice);
                }
            }
        } else if let Some(choice) = parse_choice(entry, None, &mut seen_values) {
            choices.push(choice);
        }
    }

    choices
}

fn parse_choice(
    entry: &Value,
    group: Option<&str>,
    seen_values: &mut BTreeSet<String>,
) -> Option<SessionConfigChoice> {
    let obj = entry.as_object()?;
    let value = obj
        .get("value")
        .and_then(Value::as_str)
        .and_then(|value| safe_identifier(value, MAX_CONFIG_ID_BYTES))?;
    if !seen_values.insert(value.to_string()) {
        return None;
    }
    let name = obj
        .get("name")
        .and_then(Value::as_str)
        .map(|raw| bounded_text(raw, MAX_CONFIG_LABEL_BYTES))
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| value.to_string());
    let description = obj
        .get("description")
        .and_then(Value::as_str)
        .map(|raw| bounded_text(raw, MAX_CONFIG_DESC_BYTES))
        .filter(|description| !description.is_empty());
    Some(SessionConfigChoice {
        value: value.to_string(),
        name,
        description,
        group: group.map(ToOwned::to_owned),
    })
}

fn parse_legacy_models(models: &Value) -> Option<SessionConfigOption> {
    let obj = models.as_object()?;
    let available = obj.get("availableModels").and_then(Value::as_array)?;
    let mut choices = Vec::new();
    let mut seen_values = BTreeSet::new();
    for entry in available {
        if choices.len() >= MAX_CONFIG_CHOICES {
            break;
        }
        if let Some(choice) = parse_legacy_choice(entry, "modelId", &mut seen_values) {
            choices.push(choice);
        }
    }
    if choices.is_empty() {
        return None;
    }
    let current_value = obj
        .get("currentModelId")
        .and_then(Value::as_str)
        .and_then(|raw| safe_identifier(raw, MAX_CONFIG_ID_BYTES))
        .map(ToOwned::to_owned)
        .or_else(|| choices.first().map(|choice| choice.value.clone()))
        .unwrap_or_default();
    Some(SessionConfigOption {
        id: LEGACY_MODEL_CONFIG_ID.to_string(),
        name: "Model".to_string(),
        description: None,
        category: SessionConfigCategory::Model,
        mechanism: SessionConfigMechanism::LegacyModel,
        current_value,
        options: choices,
    })
}

fn parse_legacy_modes(modes: &Value) -> Option<SessionConfigOption> {
    let obj = modes.as_object()?;
    let available = obj.get("availableModes").and_then(Value::as_array)?;
    let mut choices = Vec::new();
    let mut seen_values = BTreeSet::new();
    for entry in available {
        if choices.len() >= MAX_CONFIG_CHOICES {
            break;
        }
        if let Some(choice) = parse_legacy_choice(entry, "id", &mut seen_values) {
            choices.push(choice);
        }
    }
    if choices.is_empty() {
        return None;
    }
    let current_value = obj
        .get("currentModeId")
        .and_then(Value::as_str)
        .and_then(|raw| safe_identifier(raw, MAX_CONFIG_ID_BYTES))
        .map(ToOwned::to_owned)
        .or_else(|| choices.first().map(|choice| choice.value.clone()))
        .unwrap_or_default();
    Some(SessionConfigOption {
        id: LEGACY_MODE_CONFIG_ID.to_string(),
        name: "Mode".to_string(),
        description: None,
        category: SessionConfigCategory::Mode,
        mechanism: SessionConfigMechanism::LegacyMode,
        current_value,
        options: choices,
    })
}

fn parse_legacy_choice(
    entry: &Value,
    id_key: &str,
    seen_values: &mut BTreeSet<String>,
) -> Option<SessionConfigChoice> {
    let obj = entry.as_object()?;
    let value = obj
        .get(id_key)
        .and_then(Value::as_str)
        .and_then(|value| safe_identifier(value, MAX_CONFIG_ID_BYTES))?;
    if !seen_values.insert(value.to_string()) {
        return None;
    }
    let name = obj
        .get("name")
        .and_then(Value::as_str)
        .map(|raw| bounded_text(raw, MAX_CONFIG_LABEL_BYTES))
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| value.to_string());
    let description = obj
        .get("description")
        .and_then(Value::as_str)
        .map(|raw| bounded_text(raw, MAX_CONFIG_DESC_BYTES))
        .filter(|description| !description.is_empty());
    Some(SessionConfigChoice {
        value: value.to_string(),
        name,
        description,
        group: None,
    })
}

pub(crate) fn is_unsafe_format_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{00AD}'
            | '\u{061C}'
            | '\u{180E}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{206F}'
            | '\u{FEFF}'
            | '\u{FFF9}'..='\u{FFFB}'
    )
}

/// Accepts an identifier/value only when non-empty, within `max_bytes`, and free of control,
/// whitespace, and bidi/format characters.
pub(crate) fn safe_identifier(raw: &str, max_bytes: usize) -> Option<&str> {
    if raw.is_empty() || raw.len() > max_bytes {
        return None;
    }
    if raw
        .chars()
        .any(|ch| ch.is_control() || ch.is_whitespace() || is_unsafe_format_char(ch))
    {
        return None;
    }
    Some(raw)
}

/// Produces single-line, control-free display text bounded to at most `max_bytes` on a UTF-8
/// char boundary.
pub(crate) fn bounded_text(raw: &str, max_bytes: usize) -> String {
    let mut out = String::new();
    let mut last_was_space = false;
    for ch in raw.chars() {
        if ch.is_whitespace() {
            if !out.is_empty() && !last_was_space && out.len() < max_bytes {
                out.push(' ');
                last_was_space = true;
            }
            continue;
        }
        if ch.is_control() || is_unsafe_format_char(ch) {
            continue;
        }
        if out.len().saturating_add(ch.len_utf8()) > max_bytes {
            break;
        }
        out.push(ch);
        last_was_space = false;
    }
    out.trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn bounded_text_never_splits_utf8_code_points() {
        let raw = "ééééé"; // 10 bytes
        let bounded = bounded_text(raw, 5);
        assert!(bounded.len() <= 5);
        assert!(bounded.is_char_boundary(bounded.len()));
        assert_eq!(bounded, "éé");
    }

    #[test]
    fn category_and_effort_fallbacks_are_deterministic() {
        let parsed = SessionConfigState::parse_config_options_array(&json!([
            { "id": "effort", "name": "Effort", "currentValue": "low", "options": [] },
            { "id": "thought_level", "name": "Thought", "currentValue": "high", "options": [] },
            { "id": "model", "name": "Model", "currentValue": "m", "options": [] },
            { "id": "mode", "name": "Mode", "currentValue": "plan", "options": [] }
        ]));
        assert_eq!(parsed.len(), 4);
        assert_eq!(parsed[0].category, SessionConfigCategory::ThoughtLevel);
        assert_eq!(parsed[1].category, SessionConfigCategory::ThoughtLevel);
        assert_eq!(parsed[2].category, SessionConfigCategory::Model);
        assert_eq!(parsed[3].category, SessionConfigCategory::Mode);
    }

    #[test]
    fn untrusted_config_text_is_sanitized_and_unsafe_ids_are_skipped() {
        let parsed = SessionConfigState::parse_config_options_array(&json!([
            {
                "id": "bad\nid",
                "name": "Bad",
                "currentValue": "a",
                "options": [{ "value": "a", "name": "A" }]
            },
            {
                "id": "model",
                "name": "Mo\u{202e}del\u{1b}[31m\nPick",
                "description": "line1\nline2\u{1b}[0m",
                "currentValue": "safe-1",
                "options": [
                    { "value": "bad value", "name": "Bad" },
                    { "value": "safe-1", "name": "Safe\u{0007}Name" }
                ]
            }
        ]));
        assert_eq!(parsed.len(), 1);
        let option = parsed.first().expect("model option");
        assert_eq!(option.id, "model");
        assert!(!option.name.chars().any(char::is_control));
        assert!(!option.description.as_deref().unwrap_or("").contains('\n'));
        assert_eq!(option.options.len(), 1);
        assert_eq!(option.options.first().map(|c| c.value.as_str()), Some("safe-1"));
        assert_eq!(
            option.options.first().map(|c| c.name.as_str()),
            Some("SafeName")
        );
    }

    #[test]
    fn update_parsing_distinguishes_full_config_options_from_legacy_merge() {
        let full = json!({
            "configOptions": [
                { "id": "model", "name": "Model", "currentValue": "opus-4", "options": [] }
            ]
        });
        assert!(matches!(
            SessionConfigState::parse_update(&full),
            Some(ParsedConfigUpdate::Replace(_))
        ));
        assert!(SessionConfigState::update_replaces_config(&full));

        let models_only = json!({
            "models": {
                "currentModelId": "opus-4",
                "availableModels": [{ "modelId": "opus-4", "name": "Opus 4" }]
            }
        });
        assert!(matches!(
            SessionConfigState::parse_update(&models_only),
            Some(ParsedConfigUpdate::Merge(_))
        ));
        assert!(!SessionConfigState::update_replaces_config(&models_only));

        let malformed_with_legacy = json!({
            "configOptions": { "not": "array" },
            "models": {
                "currentModelId": "opus-4",
                "availableModels": [{ "modelId": "opus-4", "name": "Opus 4" }]
            }
        });
        assert!(SessionConfigState::parse_update(&malformed_with_legacy).is_none());

        let malformed_session_new = SessionConfigState::parse_from_session_new(
            &malformed_with_legacy,
        );
        assert!(
            malformed_session_new.options.is_empty(),
            "non-array configOptions must not fall back to legacy maps"
        );
    }

    #[test]
    fn legacy_mode_update_rejects_unknown_choice_and_accepts_known() {
        let mut state = SessionConfigState::parse_from_session_new(&json!({
            "modes": {
                "currentModeId": "code",
                "availableModes": [
                    { "id": "code", "name": "Code" },
                    { "id": "plan", "name": "Plan" }
                ]
            }
        }));
        assert!(!state.apply_current_mode_update("unknown"));
        assert!(state.apply_current_mode_update("plan"));
        assert_eq!(
            state.mode_option().map(|option| option.current_value.as_str()),
            Some("plan")
        );
    }
}
