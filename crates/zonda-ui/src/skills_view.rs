use rune::{Color, El, ScrollSpec, Tx, col, el, row, text};
use rune_kit_core::{
    Button, CalloutVariant, ControlSize, ListRow, ScrollBar, Switch,
};

use crate::i18n::FluentArgs;
use crate::kit::{
    zonda_button_quiet, zonda_button_secondary, zonda_callout_banner, zonda_scroll_bar_style,
    zonda_selectable,
};
use crate::shell::ShellState;
use crate::skills::{SkillToggleScope, allocate_unique_skill_key_segments};
use crate::theme::DirectionCTheme;

fn ellipsize_button(button: Button, label: String, color: Option<Color>) -> Button {
    button.label_with(move |font, ink| {
        text(label)
            .min_w(0.0)
            .truncate()
            .font(font)
            .color(match color {
                Some(color) => color,
                None => ink,
            })
    })
}

/// Renders the Left Sidebar Skills panel: the persistence scope switch and manual Reload control
/// on one line, then each Skill with its enable/disable switch and its localized provenance
/// (`built-in`, `global`, `project override`).
pub(crate) fn view_skills_sidebar_panel(s: &ShellState, _overlays: &mut Vec<El>) -> El {
    let t = s.theme;
    let has_project = s.active_mirror.is_some();
    let is_connected = s.is_daemon_connected();
    let active_locale = s.catalog.active_locale_tag();
    let reloading = s.skills_panel.is_reload_in_flight();

    let heading_label = s.catalog.lookup("skills-panel-heading");
    let reload_label = if reloading {
        s.catalog.lookup("skills-reloading-btn")
    } else {
        s.catalog.lookup("skills-reload-btn")
    };
    let reload_tooltip = s.catalog.lookup("skills-reload-tooltip");
    let can_reload = is_connected && !reloading;

    let mut reload_btn = ellipsize_button(
        zonda_button_quiet(reload_label.clone(), &s.kit),
        reload_label,
        (!can_reload).then_some(t.text_muted),
    )
    .help(reload_tooltip)
    .disabled(!can_reload);

    if can_reload {
        reload_btn = reload_btn.on_press(|s: &mut ShellState, tx: &mut Tx| {
            tx.instant();
            s.trigger_reload_plugins();
        });
    }

    let reload_btn = reload_btn
        .build(&s.kit)
        .key("btn-reload-skills")
        .shrink()
        .min_w(0.0);

    let active_scope = s.skills_panel.toggle_scope();
    let global_label = s.catalog.lookup(SkillToggleScope::Global.label_key());
    let global_tip = s.catalog.lookup(SkillToggleScope::Global.tooltip_key());
    let project_label = s.catalog.lookup(SkillToggleScope::Project.label_key());
    let project_tip = s.catalog.lookup(SkillToggleScope::Project.tooltip_key());

    let global_selected = active_scope == SkillToggleScope::Global;
    let project_selected = active_scope == SkillToggleScope::Project && has_project;

    let scope_global_base = if global_selected {
        zonda_button_secondary(global_label.clone(), &s.kit)
    } else {
        zonda_button_quiet(global_label.clone(), &s.kit)
    };
    let scope_global_btn = ellipsize_button(
        scope_global_base,
        global_label,
        global_selected.then_some(t.accent_amber),
    )
    .help(global_tip)
    .pressed(global_selected)
    .on_press(|s: &mut ShellState, tx: &mut Tx| {
        tx.instant();
        s.set_skills_toggle_scope(SkillToggleScope::Global);
    })
    .build(&s.kit)
    .key("btn-skills-scope-global")
    .shrink()
    .min_w(0.0);

    let scope_project_base = if project_selected {
        zonda_button_secondary(project_label.clone(), &s.kit)
    } else {
        zonda_button_quiet(project_label.clone(), &s.kit)
    };
    let scope_project_color = if project_selected {
        Some(t.accent_amber)
    } else if has_project {
        None
    } else {
        Some(t.text_muted)
    };
    let mut scope_project_btn = ellipsize_button(
        scope_project_base,
        project_label,
        scope_project_color,
    )
    .help(project_tip)
    .pressed(project_selected)
    .disabled(!has_project);

    if has_project {
        scope_project_btn = scope_project_btn.on_press(|s: &mut ShellState, tx: &mut Tx| {
            tx.instant();
            s.set_skills_toggle_scope(SkillToggleScope::Project);
        });
    }

    let scope_project_btn = scope_project_btn
        .build(&s.kit)
        .key("btn-skills-scope-project")
        .shrink()
        .min_w(0.0);

    let scope_bar = row()
        .key("skills-scope-bar")
        .grow(1.0)
        .min_w(0.0)
        .items_center()
        .gap(2.0)
        .child(scope_global_btn)
        .child(scope_project_btn);

    // One toolbar line: where toggles are saved on the left, Reload on the right.
    let header = row()
        .key("skills-header")
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(8.0)
        .child(scope_bar)
        .child(reload_btn);

    let mut panel = col()
        .key("skills-panel")
        .label(heading_label)
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .child(header);

    if let Some(err_msg) = s.skills_panel.error_message() {
        panel = panel.child(zonda_callout_banner(
            "skills-error-banner",
            CalloutVariant::Danger,
            err_msg.to_string(),
            &s.kit,
        ));
    } else if let Some(notice) = s.skills_panel.status_notice() {
        panel = panel.child(zonda_callout_banner(
            "skills-status-notice",
            CalloutVariant::Success,
            notice.to_string(),
            &s.kit,
        ));
    }

    let warning_count = s.skills_panel.warning_count();
    if warning_count > 0 {
        let mut warn_args = FluentArgs::new();
        warn_args.set("count", warning_count as i64);
        let warn_text = s.catalog.lookup_args("skills-warnings-count", &warn_args);
        panel = panel.child(zonda_callout_banner(
            "skills-warnings-banner",
            CalloutVariant::Warning,
            warn_text,
            &s.kit,
        ));
    }

    let skills = s.skills_panel.skills();
    if skills.is_empty() {
        let empty_text = s.catalog.lookup("skills-empty");
        return panel.child(
            el().key("skills-empty")
                .w_full()
                .min_w(0.0)
                .child(
                    text(empty_text)
                        .w_full()
                        .min_w(0.0)
                        .wrap()
                        .font(DirectionCTheme::sans(11.5, 400.0).lh(16.0))
                        .color(t.text_muted),
                ),
        );
    }

    let enabled_label = s.catalog.lookup("skills-toggle-enabled");
    let disabled_label = s.catalog.lookup("skills-toggle-disabled");
    let pending_label = s.catalog.lookup("skills-toggle-pending");

    let skill_ids: Vec<&str> = skills.iter().map(|sk| sk.id.as_str()).collect();
    let segments = allocate_unique_skill_key_segments(&skill_ids);

    let mut list_col = col()
        .key("skills-list")
        .w_full()
        .min_w(0.0)
        .max_h(360.0)
        .gap(8.0);

    for (skill, seg) in skills.iter().zip(segments) {
        let display_name = skill.localized_name(&active_locale).to_string();
        let is_pending = s.skills_panel.is_toggle_pending(&skill.id);
        let can_toggle = is_connected && !reloading && !is_pending;

        let toggle_text = if is_pending {
            pending_label.clone()
        } else if skill.enabled {
            enabled_label.clone()
        } else {
            disabled_label.clone()
        };

        let mut tip_args = FluentArgs::new();
        tip_args.set("name", display_name.clone());
        let toggle_tip = if skill.enabled {
            s.catalog
                .lookup_args("skills-toggle-disable-tooltip", &tip_args)
        } else {
            s.catalog
                .lookup_args("skills-toggle-enable-tooltip", &tip_args)
        };

        // The switch reads as on while the Skill is enabled, and as unavailable while its change
        // is being saved.
        let mut toggle = Switch::new(skill.enabled)
            .label(toggle_text)
            .flat()
            .disabled(!can_toggle);
        if can_toggle {
            let toggle_skill_id = skill.id.clone();
            toggle = toggle.on_toggle_tx(move |s: &mut ShellState, tx: &mut Tx| {
                tx.instant();
                s.trigger_toggle_skill(toggle_skill_id.clone());
            });
        }
        let toggle_btn = toggle
            .build(&s.kit)
            .key(format!("skill-toggle-{seg}"))
            .help(toggle_tip);

        let title_row = row()
            .key(format!("skill-title-row-{seg}"))
            .w_full()
            .min_w(0.0)
            .items_center()
            .justify_between()
            .gap(6.0)
            .child(zonda_selectable(
                text(display_name.clone())
                    .key(format!("skill-name-{seg}"))
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate()
                    .font(DirectionCTheme::sans(12.0, 500.0))
                    .color(if skill.enabled {
                        t.text_primary
                    } else {
                        t.text_muted
                    }),
                &s.kit,
            ));

        let provenance_label = s.catalog.lookup(skill.source.badge_key());
        let provenance_badge = el()
            .key(format!("skill-source-{seg}"))
            .shrink()
            .child(zonda_selectable(
                text(provenance_label)
                    .min_w(0.0)
                    .truncate()
                    .font(DirectionCTheme::sans(11.0, 400.0))
                    .color(t.text_muted),
                &s.kit,
            ));

        let meta_row = row()
            .key(format!("skill-meta-row-{seg}"))
            .w_full()
            .min_w(0.0)
            .items_center()
            // Keyed placeholder kept in the element tree; it draws nothing.
            .child(
                el().key(format!("skill-toggle-dot-{seg}"))
                    .size(0.0, 0.0)
                    .a11y_hidden(),
            )
            .child(provenance_badge);

        let title_block = col()
            .w_full()
            .min_w(0.0)
            .gap(2.0)
            .selection_group(true)
            .child(title_row)
            .child(meta_row);

        let entry = ListRow::new(display_name)
            .key(format!("skill-item-{seg}"))
            .control_size(ControlSize::Small)
            .title_with(move |_font, _ink| title_block)
            .trailing(toggle_btn)
            .build(&s.kit);

        list_col = list_col.child(entry);
    }

    let list_col = list_col
        .scroll(ScrollSpec::default())
        .scroll_bar_styled(zonda_scroll_bar_style(&s.kit, &t));

    panel.child(list_col)
}
