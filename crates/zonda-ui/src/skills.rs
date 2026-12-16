use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::chat::ActiveSkillBadge;
use crate::i18n::I18nCatalog;

/// Canonical command-registry identifier for reloading discovered Plugins and Markdown Skills.
pub const PALETTE_CMD_RELOAD_PLUGINS_ID: &str = "plugins.reload";

/// Maximum number of discovered Skills retained in a parsed [`SkillsCatalog`].
pub const MAX_CATALOG_SKILLS: usize = 256;

/// Maximum UTF-8 byte length permitted for a canonical Skill identifier.
pub const MAX_SKILL_ID_LEN: usize = 128;

const MAX_RAW_SKILLS_SCAN: usize = 512;
const MAX_SKILL_NAME_BYTES: usize = 256;
const MAX_SKILL_DESCRIPTION_BYTES: usize = 2048;
const MAX_LOCALIZED_VARIANTS_PER_SKILL: usize = 64;
const MAX_LOCALE_TAG_BYTES: usize = 64;
const DEFAULT_SKILL_LOCALE: &str = "en";

/// Discovery tier / source provenance reported by `zondad` for a resolved Markdown Skill.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillProvenance {
    #[serde(rename = "builtin")]
    Builtin,
    Global,
    Project,
}

impl SkillProvenance {
    /// Returns the Fluent `.ftl` key for this provenance tier's display badge.
    pub const fn badge_key(self) -> &'static str {
        match self {
            Self::Builtin => "skills-source-builtin",
            Self::Global => "skills-source-global",
            Self::Project => "skills-source-project",
        }
    }

    /// Returns the canonical wire tag (`"builtin"`, `"global"`, `"project"`).
    pub const fn as_wire_str(self) -> &'static str {
        match self {
            Self::Builtin => "builtin",
            Self::Global => "global",
            Self::Project => "project",
        }
    }
}

/// Target persistence scope used when toggling a Skill's enabled/disabled state via `zondad`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkillToggleScope {
    /// Persists per-user under `<config_dir>/skills-state.json`.
    #[default]
    Global,
    /// Persists per-project inside `zonda.json` `ext["zonda.skills"]`.
    Project,
}

impl SkillToggleScope {
    /// Returns the Fluent `.ftl` key for this scope's segmented control label.
    pub const fn label_key(self) -> &'static str {
        match self {
            Self::Global => "skills-scope-global",
            Self::Project => "skills-scope-project",
        }
    }

    /// Returns the Fluent `.ftl` key for this scope's hover tooltip.
    pub const fn tooltip_key(self) -> &'static str {
        match self {
            Self::Global => "skills-scope-global-tooltip",
            Self::Project => "skills-scope-project-tooltip",
        }
    }
}

/// Localized display metadata for one BCP-47 language variant of a bundled Starter Skill.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillLocalizedMeta {
    pub name: String,
    pub description: Option<String>,
}

/// Read-only UI view model for a discovered Markdown Skill fetched from `zondad`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillItem {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub source: SkillProvenance,
    pub enabled: bool,
    pub disabled_by_global: bool,
    pub disabled_by_project: Option<bool>,
    pub localized: BTreeMap<String, SkillLocalizedMeta>,
}

impl SkillItem {
    /// Resolves the Skill display name for `locale` (exact BCP-47 -> primary subtag -> `"en"` -> base).
    ///
    /// Single-file global and project overrides have an empty `localized` map, so their override
    /// title takes precedence across every locale.
    pub fn localized_name(&self, locale: &str) -> &str {
        if let Some(variant) = self.resolve_localized_variant(locale) {
            return variant.name.as_str();
        }
        self.name.as_str()
    }

    /// Resolves the optional Skill description for `locale` using BCP-47 fallback rules.
    pub fn localized_description(&self, locale: &str) -> Option<&str> {
        if let Some(variant) = self.resolve_localized_variant(locale) {
            return variant.description.as_deref();
        }
        self.description.as_deref()
    }

    /// Converts this Skill into an [`ActiveSkillBadge`] localized for `locale`.
    pub fn to_active_badge(&self, locale: &str) -> ActiveSkillBadge {
        ActiveSkillBadge {
            id: self.id.clone(),
            name: self.localized_name(locale).to_string(),
            source: self.source.as_wire_str().to_string(),
        }
    }

    fn resolve_localized_variant(&self, bcp47_tag: &str) -> Option<&SkillLocalizedMeta> {
        if self.localized.is_empty() {
            return None;
        }
        let normalized = bcp47_tag.trim().replace('_', "-").to_ascii_lowercase();
        if !normalized.is_empty() {
            if let Some(exact) = self.find_localized_exact(&normalized) {
                return Some(exact);
            }
            if let Some((primary, _)) = normalized.split_once('-')
                && let Some(primary_match) = self.find_localized_exact(primary)
            {
                return Some(primary_match);
            }
        }
        self.find_localized_exact(DEFAULT_SKILL_LOCALE)
    }

    fn find_localized_exact(&self, target_lower: &str) -> Option<&SkillLocalizedMeta> {
        self.localized.iter().find_map(|(tag, meta)| {
            if tag.eq_ignore_ascii_case(target_lower) {
                Some(meta)
            } else {
                None
            }
        })
    }
}

/// Decoded Skills catalog returned by `/v1/skills`, `/v1/skills/reload`, `/v1/skills/toggle`,
/// `/v1/plugins`, or `/v1/plugins/reload`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SkillsCatalog {
    pub skills: Vec<SkillItem>,
    pub warning_count: usize,
}

impl SkillsCatalog {
    /// Parses a `zondad` skills or plugins JSON payload into a deterministically ordered,
    /// bounded [`SkillsCatalog`] without panicking on malformed or hostile entries.
    pub fn from_skills_json(value: &Value) -> Result<Self, String> {
        let root = value
            .as_object()
            .ok_or_else(|| "skills payload must be a JSON object".to_string())?;

        let warning_count = root
            .get("warnings")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);

        let mut skills = Vec::new();
        let mut seen_ids = HashSet::new();
        if let Some(skills_val) = root.get("skills") {
            let skills_arr = skills_val
                .as_array()
                .ok_or_else(|| "skills field must be a JSON array".to_string())?;
            skills.reserve(skills_arr.len().min(MAX_CATALOG_SKILLS));
            for entry in skills_arr.iter().take(MAX_RAW_SKILLS_SCAN) {
                if skills.len() >= MAX_CATALOG_SKILLS {
                    break;
                }
                if let Some(item) = parse_skill_entry(entry)
                    && seen_ids.insert(item.id.clone())
                {
                    skills.push(item);
                }
            }
        }
        skills.sort_by(|a, b| a.id.cmp(&b.id));

        Ok(Self {
            skills,
            warning_count,
        })
    }

    /// Returns enabled Skills formatted as localized [`ActiveSkillBadge`] items for `locale`.
    pub fn active_badges(&self, locale: &str) -> Vec<ActiveSkillBadge> {
        self.skills
            .iter()
            .filter(|skill| skill.enabled)
            .map(|skill| skill.to_active_badge(locale))
            .collect()
    }
}

/// Validates a Skill identifier before dispatching toggle or lookup requests to `zondad`.
///
/// Returns a Fluent `.ftl` error key on rejection so error messages never leak raw English text.
pub fn validate_skill_id(id: &str) -> Result<(), &'static str> {
    if id.is_empty() || id.len() > MAX_SKILL_ID_LEN {
        return Err("skills-err-id-bounds");
    }
    if id.contains("..") || id.starts_with('.') || id.ends_with('.') {
        return Err("skills-err-id-traversal");
    }
    if id.contains('/') || id.contains('\\') {
        return Err("skills-err-id-traversal");
    }
    if id
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || c == '\0')
    {
        return Err("skills-err-id-charset");
    }
    Ok(())
}

/// Sanitizes an arbitrary Skill identifier into a stable lowercase Rune element key segment.
pub fn sanitize_skill_key_segment(raw: &str) -> String {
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
        "skill".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Returns the deterministic Rune element key for a Skill card container.
pub fn skill_item_element_key(skill_id: &str) -> String {
    format!("skill-item-{}", sanitize_skill_key_segment(skill_id))
}

/// Returns the deterministic Rune element key for a Skill enable/disable toggle control.
pub fn skill_toggle_element_key(skill_id: &str) -> String {
    format!("skill-toggle-{}", sanitize_skill_key_segment(skill_id))
}

/// Returns the deterministic Rune element key for a Skill provenance badge.
pub fn skill_source_badge_element_key(skill_id: &str) -> String {
    format!("skill-source-{}", sanitize_skill_key_segment(skill_id))
}

/// Allocates deterministic, collision-free Rune element key segments for a slice of Skill IDs.
///
/// Non-colliding IDs keep their exact sanitized segment (`hook-writer` -> `hook-writer`);
/// colliding sanitized segments receive deterministic numeric suffixes (`a-1`, `a-1-2`, ...).
pub fn allocate_unique_skill_key_segments(skill_ids: &[&str]) -> Vec<String> {
    let mut seen = HashSet::with_capacity(skill_ids.len());
    let mut out = Vec::with_capacity(skill_ids.len());
    for raw in skill_ids {
        let base = sanitize_skill_key_segment(raw);
        if seen.insert(base.clone()) {
            out.push(base);
            continue;
        }
        let mut suffix: usize = 2;
        loop {
            let candidate = format!("{base}-{suffix}");
            if seen.insert(candidate.clone()) {
                out.push(candidate);
                break;
            }
            suffix = suffix.saturating_add(1);
        }
    }
    out
}

/// Maps known internal Skills error keys and sentinels into localized Fluent messages.
pub fn localize_skill_error_reason(catalog: &I18nCatalog, reason: &str) -> String {
    let trimmed = reason.trim();
    let stripped = trimmed
        .strip_prefix("mirror diff apply failed:")
        .map(str::trim)
        .unwrap_or(trimmed);
    let key = match stripped {
        "skills-err-id-bounds" => Some("skills-err-id-bounds"),
        "skills-err-id-traversal" => Some("skills-err-id-traversal"),
        "skills-err-id-charset" => Some("skills-err-id-charset"),
        "skills-err-no-active-project"
        | "project skill toggle scope requires `project_dir`"
        | "no active project"
        | "no active project mirror" => Some("skills-err-no-active-project"),
        "skills-err-disconnected" => Some("skills-err-disconnected"),
        _ => None,
    };
    match key {
        Some(ftl_key) => catalog.lookup(ftl_key),
        None => reason.to_string(),
    }
}

/// Pure, deterministic state machine for the Left Sidebar Skills panel.
///
/// Tracks discovered Skills, provenance, persistence toggle scope, in-flight concurrency guards,
/// and monotonic generation / project-directory staleness guards across async daemon responses.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SkillsPanelState {
    skills: Vec<SkillItem>,
    warning_count: usize,
    active_project_dir: Option<PathBuf>,
    toggle_scope: SkillToggleScope,
    generation: u64,
    min_valid_generation: u64,
    last_applied_generation: u64,
    reload_gen: Option<u64>,
    pending_toggles: BTreeMap<String, u64>,
    status_notice: Option<String>,
    error_message: Option<String>,
}

impl SkillsPanelState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn skills(&self) -> &[SkillItem] {
        &self.skills
    }

    pub fn warning_count(&self) -> usize {
        self.warning_count
    }

    pub fn toggle_scope(&self) -> SkillToggleScope {
        self.toggle_scope
    }

    /// Updates the requested toggle persistence scope, clamping `Project` back to `Global` when
    /// no Project is active.
    pub fn set_toggle_scope(&mut self, scope: SkillToggleScope, has_active_project: bool) {
        self.toggle_scope = if has_active_project {
            scope
        } else {
            SkillToggleScope::Global
        };
    }

    /// Resolves the effective persistence scope for toggling `skill_id`.
    ///
    /// Uses `Global` when no Project is active; uses `Project` when the user selected `Project`
    /// scope OR when the Skill already carries a per-project override (`disabled_by_project`)
    /// so clicking the toggle always flips the Skill's effective enabled state.
    pub fn effective_toggle_scope(
        &self,
        skill_id: &str,
        has_active_project: bool,
    ) -> SkillToggleScope {
        if !has_active_project {
            return SkillToggleScope::Global;
        }
        if self.toggle_scope == SkillToggleScope::Project {
            return SkillToggleScope::Project;
        }
        let has_project_override = self
            .skills
            .iter()
            .find(|s| s.id == skill_id)
            .is_some_and(|s| s.disabled_by_project.is_some());
        if has_project_override {
            SkillToggleScope::Project
        } else {
            SkillToggleScope::Global
        }
    }

    pub fn is_reload_in_flight(&self) -> bool {
        self.reload_gen.is_some()
    }

    pub fn is_toggle_pending(&self, skill_id: &str) -> bool {
        self.pending_toggles.contains_key(skill_id)
    }

    pub fn has_pending_toggles(&self) -> bool {
        !self.pending_toggles.is_empty()
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn active_project_dir(&self) -> Option<&Path> {
        self.active_project_dir.as_deref()
    }

    pub fn status_notice(&self) -> Option<&str> {
        self.status_notice.as_deref()
    }

    pub fn error_message(&self) -> Option<&str> {
        self.error_message.as_deref()
    }

    pub fn set_status_notice(&mut self, notice: Option<String>) {
        if notice.is_some() {
            self.error_message = None;
        }
        self.status_notice = notice;
    }

    pub fn set_error_message(&mut self, error: Option<String>) {
        if error.is_some() {
            self.status_notice = None;
        }
        self.error_message = error;
    }

    /// Starts an exclusive manual Reload operation, returning its monotonic request generation or
    /// `None` if a reload is already in flight.
    pub fn begin_reload(&mut self) -> Option<u64> {
        if self.reload_gen.is_some() {
            return None;
        }
        self.generation = self.generation.saturating_add(1);
        self.reload_gen = Some(self.generation);
        self.error_message = None;
        self.status_notice = None;
        Some(self.generation)
    }

    /// Starts an exclusive toggle operation for `skill_id`, returning its monotonic request
    /// generation or `None` if a reload or a toggle for `skill_id` is already in flight.
    pub fn begin_toggle(&mut self, skill_id: &str) -> Option<u64> {
        if self.reload_gen.is_some() || self.pending_toggles.contains_key(skill_id) {
            return None;
        }
        self.generation = self.generation.saturating_add(1);
        self.pending_toggles
            .insert(skill_id.to_string(), self.generation);
        self.error_message = None;
        Some(self.generation)
    }

    /// Applies a refreshed [`SkillsCatalog`] when `project_dir` and `request_gen` match current
    /// active state; silently drops stale cross-project or superseded responses.
    pub fn apply_catalog(
        &mut self,
        project_dir: Option<&Path>,
        request_gen: Option<u64>,
        catalog: SkillsCatalog,
    ) -> bool {
        if project_dir != self.active_project_dir.as_deref() {
            return false;
        }
        if let Some(req_gen) = request_gen {
            if req_gen < self.min_valid_generation || req_gen < self.last_applied_generation {
                return false;
            }
            if let Some(active_reload) = self.reload_gen
                && req_gen < active_reload
            {
                return false;
            }
            self.last_applied_generation = self.last_applied_generation.max(req_gen);
            if self.reload_gen == Some(req_gen) {
                self.reload_gen = None;
            }
        }
        // Unsolicited pushes (`request_gen: None`, e.g. same-project `ProjectsUpdated`) update
        // skills without clearing an in-flight `reload_gen`.
        self.skills = catalog.skills;
        self.warning_count = catalog.warning_count;
        self.error_message = None;
        true
    }

    /// Completes an in-flight reload when `PluginsLoaded` arrives for the active Project,
    /// clearing `reload_gen` even when `catalog` is `None` and applying the refreshed catalog
    /// when present.
    pub fn finish_reload_catalog(
        &mut self,
        project_dir: Option<&Path>,
        catalog: Option<SkillsCatalog>,
    ) -> bool {
        if project_dir != self.active_project_dir.as_deref() {
            return false;
        }
        if let Some(active_reload) = self.reload_gen.take() {
            self.last_applied_generation = self.last_applied_generation.max(active_reload);
        }
        if let Some(cat) = catalog {
            self.skills = cat.skills;
            self.warning_count = cat.warning_count;
            self.error_message = None;
        }
        true
    }

    /// Applies the persisted result of a Skill toggle when `project_dir` and `request_gen` match
    /// the active in-flight toggle; drops stale cross-project or superseded responses.
    pub fn apply_toggle_result(
        &mut self,
        project_dir: Option<&Path>,
        request_gen: u64,
        skill_id: &str,
        catalog: SkillsCatalog,
    ) -> bool {
        if project_dir != self.active_project_dir.as_deref() {
            return false;
        }
        if request_gen < self.min_valid_generation {
            return false;
        }
        if self.pending_toggles.get(skill_id).copied() != Some(request_gen) {
            return false;
        }
        self.pending_toggles.remove(skill_id);
        self.last_applied_generation = self.last_applied_generation.max(request_gen);
        self.skills = catalog.skills;
        self.warning_count = catalog.warning_count;
        self.error_message = None;
        true
    }

    /// Clears in-flight reload state and sets a localized error banner if a reload was pending.
    pub fn fail_reload(&mut self, error: String) {
        if self.reload_gen.take().is_some() {
            self.set_error_message(Some(error));
        }
    }

    /// Clears only the oldest (lowest-generation) in-flight toggle guard on a FIFO daemon toggle
    /// error so concurrent toggles for other Skills can still apply cleanly.
    pub fn fail_oldest_pending_toggle(&mut self, error: String) {
        let oldest_key = self
            .pending_toggles
            .iter()
            .min_by_key(|(_, req_gen)| **req_gen)
            .map(|(skill_id, _)| skill_id.clone());
        if let Some(skill_id) = oldest_key {
            self.pending_toggles.remove(&skill_id);
            self.set_error_message(Some(error));
        }
    }

    /// Clears all in-flight toggle guards and sets a localized error banner if any toggle was pending.
    pub fn fail_pending_toggles(&mut self, error: String) {
        if !self.pending_toggles.is_empty() {
            self.pending_toggles.clear();
            self.set_error_message(Some(error));
        }
    }

    /// Clears skills, transient notices/errors, and in-flight flags on Project switch, advancing
    /// `generation` so any prior-project async responses are rejected.
    pub fn reset_for_project_switch(&mut self, next_project_dir: Option<PathBuf>) {
        self.generation = self.generation.saturating_add(1);
        self.min_valid_generation = self.generation;
        self.last_applied_generation = self.generation;
        self.active_project_dir = next_project_dir;
        if self.active_project_dir.is_none() {
            self.toggle_scope = SkillToggleScope::Global;
        }
        self.skills.clear();
        self.warning_count = 0;
        self.reload_gen = None;
        self.pending_toggles.clear();
        self.status_notice = None;
        self.error_message = None;
    }

    /// Clears skills and transient in-flight state on daemon disconnect, advancing `generation`.
    pub fn reset_for_disconnect(&mut self) {
        self.generation = self.generation.saturating_add(1);
        self.min_valid_generation = self.generation;
        self.last_applied_generation = self.generation;
        self.skills.clear();
        self.warning_count = 0;
        self.reload_gen = None;
        self.pending_toggles.clear();
        self.status_notice = None;
        self.error_message = None;
    }
}

fn bounded_text(raw: &str, max_bytes: usize) -> Option<String> {
    if raw.len() > max_bytes || raw.contains('\0') {
        return None;
    }
    Some(raw.to_string())
}

fn parse_provenance(value: Option<&Value>) -> SkillProvenance {
    match value.and_then(Value::as_str) {
        Some("global") => SkillProvenance::Global,
        Some("project" | "project_local") => SkillProvenance::Project,
        _ => SkillProvenance::Builtin,
    }
}

fn parse_skill_entry(entry: &Value) -> Option<SkillItem> {
    let obj = entry.as_object()?;
    let skill_obj = obj.get("skill")?.as_object()?;
    let id = skill_obj.get("id")?.as_str()?.to_string();
    validate_skill_id(&id).ok()?;
    let name = bounded_text(skill_obj.get("name")?.as_str()?, MAX_SKILL_NAME_BYTES)?;
    if name.trim().is_empty() {
        return None;
    }
    let description = skill_obj
        .get("description")
        .and_then(Value::as_str)
        .and_then(|s| bounded_text(s, MAX_SKILL_DESCRIPTION_BYTES))
        .filter(|s| !s.trim().is_empty());

    let source = parse_provenance(obj.get("source"));
    let enabled = obj.get("enabled").and_then(Value::as_bool).unwrap_or(true);
    let disabled_by_global = obj
        .get("disabled_by_global")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let disabled_by_project = obj.get("disabled_by_project").and_then(Value::as_bool);

    let mut localized = BTreeMap::new();
    if let Some(loc_map) = skill_obj.get("localized").and_then(Value::as_object) {
        for (tag, val) in loc_map.iter().take(MAX_LOCALIZED_VARIANTS_PER_SKILL) {
            if tag.is_empty()
                || tag.len() > MAX_LOCALE_TAG_BYTES
                || tag.contains('\0')
                || tag.chars().any(char::is_control)
            {
                continue;
            }
            let Some(v_obj) = val.as_object() else {
                continue;
            };
            let Some(loc_name) = v_obj
                .get("name")
                .and_then(Value::as_str)
                .and_then(|s| bounded_text(s, MAX_SKILL_NAME_BYTES))
                .filter(|s| !s.trim().is_empty())
            else {
                continue;
            };
            let loc_desc = v_obj
                .get("description")
                .and_then(Value::as_str)
                .and_then(|s| bounded_text(s, MAX_SKILL_DESCRIPTION_BYTES))
                .filter(|s| !s.trim().is_empty());
            localized.insert(
                tag.clone(),
                SkillLocalizedMeta {
                    name: loc_name,
                    description: loc_desc,
                },
            );
        }
    }

    Some(SkillItem {
        id,
        name,
        description,
        source,
        enabled,
        disabled_by_global,
        disabled_by_project,
        localized,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allocate_unique_segments_avoids_suffix_cascade_collisions() {
        let segs = allocate_unique_skill_key_segments(&["a:1", "a-1", "a-1-2", "a/1"]);
        assert_eq!(segs.len(), 4);
        let unique: HashSet<&str> = segs.iter().map(String::as_str).collect();
        assert_eq!(unique.len(), 4, "segments must all be unique: {segs:?}");
        assert_eq!(segs[0], "a-1");
        assert_eq!(segs[1], "a-1-2");
        assert_eq!(segs[2], "a-1-2-2");
        assert_eq!(segs[3], "a-1-3");
    }

    #[test]
    fn effective_toggle_scope_prefers_project_when_project_override_exists() {
        let mut state = SkillsPanelState::new();
        let proj = PathBuf::from("/tmp/zonda/proj");
        state.reset_for_project_switch(Some(proj.clone()));
        let cat = SkillsCatalog {
            skills: vec![
                SkillItem {
                    id: "hook-writer".to_string(),
                    name: "Hook Writer".to_string(),
                    description: None,
                    source: SkillProvenance::Builtin,
                    enabled: false,
                    disabled_by_global: false,
                    disabled_by_project: Some(true),
                    localized: BTreeMap::new(),
                },
                SkillItem {
                    id: "repurposer".to_string(),
                    name: "Repurposer".to_string(),
                    description: None,
                    source: SkillProvenance::Global,
                    enabled: true,
                    disabled_by_global: false,
                    disabled_by_project: None,
                    localized: BTreeMap::new(),
                },
            ],
            warning_count: 0,
        };
        assert!(state.apply_catalog(Some(&proj), None, cat));
        assert_eq!(state.toggle_scope(), SkillToggleScope::Global);
        assert_eq!(
            state.effective_toggle_scope("hook-writer", true),
            SkillToggleScope::Project,
            "skill with project override must toggle in Project scope so effective state flips"
        );
        assert_eq!(
            state.effective_toggle_scope("repurposer", true),
            SkillToggleScope::Global
        );
        assert_eq!(
            state.effective_toggle_scope("hook-writer", false),
            SkillToggleScope::Global
        );
    }

    #[test]
    fn concurrent_toggles_on_distinct_skills_complete_independently() {
        let mut state = SkillsPanelState::new();
        let proj = PathBuf::from("/tmp/zonda/proj");
        state.reset_for_project_switch(Some(proj.clone()));
        let g1 = state.begin_toggle("hook-writer").expect("toggle 1");
        let g2 = state.begin_toggle("repurposer").expect("toggle 2");
        assert!(state.is_toggle_pending("hook-writer"));
        assert!(state.is_toggle_pending("repurposer"));
        assert!(state.begin_toggle("hook-writer").is_none());

        let empty = SkillsCatalog::default();
        assert!(state.apply_toggle_result(Some(&proj), g1, "hook-writer", empty.clone()));
        assert!(!state.is_toggle_pending("hook-writer"));
        assert!(state.is_toggle_pending("repurposer"));

        // Replaying g1 must be rejected now that it completed
        assert!(!state.apply_toggle_result(Some(&proj), g1, "hook-writer", empty.clone()));

        assert!(state.apply_toggle_result(Some(&proj), g2, "repurposer", empty));
        assert!(!state.is_toggle_pending("repurposer"));
    }

    #[test]
    fn validate_skill_id_and_catalog_accept_utf8_and_namespaced_ids_and_reject_invalid() {
        for valid in ["campaña-q4", "guión-reels", "team:qa", "org:brand.v2"] {
            assert!(
                validate_skill_id(valid).is_ok(),
                "expected valid UTF-8/namespaced skill id `{valid}` to pass validation"
            );
        }

        let over_limit = "a".repeat(MAX_SKILL_ID_LEN + 1);
        for invalid in [
            "",
            over_limit.as_str(),
            "../escape",
            "bad..id",
            ".hidden",
            "trailing.",
            "a/b",
            "a\\b",
            "bad id",
            "bad\tid",
            "bad\nid",
            "bad\0id",
        ] {
            assert!(
                validate_skill_id(invalid).is_err(),
                "expected invalid skill id `{invalid:?}` to be rejected"
            );
        }

        let payload = serde_json::json!({
            "skills": [
                {
                    "skill": { "id": "campaña-q4", "name": "Campaña Q4" },
                    "source": "project",
                    "enabled": true
                },
                {
                    "skill": { "id": "team:qa", "name": "Team QA" },
                    "source": "global",
                    "enabled": true
                },
                {
                    "skill": { "id": "../escape", "name": "Invalid" },
                    "source": "project",
                    "enabled": true
                }
            ],
            "warnings": []
        });
        let catalog = SkillsCatalog::from_skills_json(&payload).expect("parse UTF-8/namespaced catalog");
        let ids: Vec<&str> = catalog.skills.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, vec!["campaña-q4", "team:qa"]);
    }

    #[test]
    fn fail_oldest_pending_toggle_preserves_later_concurrent_toggle_result() {
        let mut state = SkillsPanelState::new();
        let proj = PathBuf::from("/tmp/zonda/proj");
        state.reset_for_project_switch(Some(proj.clone()));

        let g1 = state.begin_toggle("skill-a").expect("toggle A starts");
        let g2 = state.begin_toggle("skill-b").expect("toggle B starts");
        assert!(g2 > g1);

        // FIFO error clears only oldest (skill-a), leaving skill-b pending.
        state.fail_oldest_pending_toggle("toggle A failed".to_string());
        assert!(!state.is_toggle_pending("skill-a"));
        assert!(state.is_toggle_pending("skill-b"));
        assert_eq!(state.error_message(), Some("toggle A failed"));

        // Incoming result for skill-b (g2) must still apply and clear the error.
        let updated = SkillsCatalog {
            skills: vec![SkillItem {
                id: "skill-b".to_string(),
                name: "Skill B".to_string(),
                description: None,
                source: SkillProvenance::Builtin,
                enabled: false,
                disabled_by_global: true,
                disabled_by_project: None,
                localized: BTreeMap::new(),
            }],
            warning_count: 0,
        };
        assert!(state.apply_toggle_result(Some(&proj), g2, "skill-b", updated));
        assert!(!state.is_toggle_pending("skill-b"));
        assert_eq!(state.skills().len(), 1);
        assert!(!state.skills()[0].enabled);
        assert_eq!(state.error_message(), None);
    }

    #[test]
    fn unsolicited_catalog_push_preserves_in_flight_reload_until_finish_or_error() {
        let mut state = SkillsPanelState::new();
        let proj = PathBuf::from("/tmp/zonda/proj");
        let other = PathBuf::from("/tmp/zonda/other");
        state.reset_for_project_switch(Some(proj.clone()));

        let reload_gen = state.begin_reload().expect("reload starts");
        assert!(state.is_reload_in_flight());

        // Unsolicited same-project push (`request_gen: None`) updates skills but keeps reload in flight.
        let unsolicited = SkillsCatalog {
            skills: vec![SkillItem {
                id: "hook-writer".to_string(),
                name: "Hook Writer".to_string(),
                description: None,
                source: SkillProvenance::Builtin,
                enabled: true,
                disabled_by_global: false,
                disabled_by_project: None,
                localized: BTreeMap::new(),
            }],
            warning_count: 0,
        };
        assert!(state.apply_catalog(Some(&proj), None, unsolicited));
        assert!(
            state.is_reload_in_flight(),
            "unsolicited catalog push must not clear active reload_gen"
        );
        assert!(
            state.begin_reload().is_none(),
            "duplicate reload must stay blocked while reload is still in flight"
        );

        // Cross-project finish_reload_catalog is ignored.
        assert!(!state.finish_reload_catalog(Some(&other), None));
        assert!(state.is_reload_in_flight());

        // Matching PluginsLoaded with `skills_catalog: None` clears reload_gen cleanly.
        assert!(state.finish_reload_catalog(Some(&proj), None));
        assert!(!state.is_reload_in_flight());

        // Subsequent reload completes via matching generation or fail_reload.
        let reload_gen2 = state.begin_reload().expect("second reload starts");
        assert!(reload_gen2 > reload_gen);
        assert!(state.apply_catalog(Some(&proj), Some(reload_gen2), SkillsCatalog::default()));
        assert!(!state.is_reload_in_flight());

        let _ = state.begin_reload().expect("third reload starts");
        state.fail_reload("reload failed".to_string());
        assert!(!state.is_reload_in_flight());
        assert_eq!(state.error_message(), Some("reload failed"));
    }
}
