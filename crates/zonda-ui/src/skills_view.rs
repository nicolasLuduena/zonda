use rune::{El, Spring, Tx, col, el, row, text};

use crate::i18n::FluentArgs;
use crate::shell::ShellState;
use crate::skills::{SkillToggleScope, allocate_unique_skill_key_segments};
use crate::theme::DirectionCTheme;

/// Renders the Left Sidebar Skills panel: the persistence scope switch and manual Reload control
/// on one line, then each Skill with its enable/disable switch and its localized provenance
/// (`built-in`, `global`, `project override`).
pub(crate) fn view_skills_sidebar_panel(s: &ShellState) -> El {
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

    let mut reload_btn = el()
        .key("btn-reload-skills")
        .role("button")
        .label(reload_label.clone())
        .help(reload_tooltip)
        .focusable(can_reload)
        .h(24.0)
        .px(8.0)
        .fill(t.bg_surface)
        .hover_fill(if can_reload {
            t.bg_surface_hover
        } else {
            t.bg_surface
        })
        .center()
        .motion(Spring::NONE)
        .child(
            text(reload_label)
                .font(DirectionCTheme::sans(11.5, 500.0))
                .color(if can_reload {
                    t.text_secondary
                } else {
                    t.text_muted
                }),
        );

    if can_reload {
        reload_btn = reload_btn.on_press(|s: &mut ShellState, tx: &mut Tx| {
            tx.instant();
            s.trigger_reload_plugins();
        });
    }

    let active_scope = s.skills_panel.toggle_scope();
    let global_label = s.catalog.lookup(SkillToggleScope::Global.label_key());
    let global_tip = s.catalog.lookup(SkillToggleScope::Global.tooltip_key());
    let project_label = s.catalog.lookup(SkillToggleScope::Project.label_key());
    let project_tip = s.catalog.lookup(SkillToggleScope::Project.tooltip_key());

    let global_selected = active_scope == SkillToggleScope::Global;
    let project_selected = active_scope == SkillToggleScope::Project && has_project;

    let scope_global_btn = el()
        .key("btn-skills-scope-global")
        .role("button")
        .label(global_label.clone())
        .help(global_tip)
        .focusable(true)
        .focus_selected(global_selected)
        .shrink()
        .h(24.0)
        .px(8.0)
        .fill(if global_selected {
            t.bg_surface_raised
        } else {
            t.bg_surface
        })
        .hover_fill(t.bg_surface_hover)
        .center()
        .motion(Spring::NONE)
        .on_press(|s: &mut ShellState, tx: &mut Tx| {
            tx.instant();
            s.set_skills_toggle_scope(SkillToggleScope::Global);
        })
        .child(
            text(global_label)
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::sans(
                    11.5,
                    if global_selected { 600.0 } else { 500.0 },
                ))
                .color(if global_selected {
                    t.accent_amber
                } else {
                    t.text_secondary
                }),
        );

    let project_fill = if project_selected {
        t.bg_surface_raised
    } else {
        t.bg_surface
    };
    let mut scope_project_btn = el()
        .key("btn-skills-scope-project")
        .role("button")
        .label(project_label.clone())
        .help(project_tip)
        .focusable(has_project)
        .focus_selected(project_selected)
        .shrink()
        .h(24.0)
        .px(8.0)
        .fill(project_fill)
        .hover_fill(if has_project {
            t.bg_surface_hover
        } else {
            project_fill
        })
        .center()
        .motion(Spring::NONE)
        .child(
            text(project_label)
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::sans(
                    11.5,
                    if project_selected { 600.0 } else { 500.0 },
                ))
                .color(if project_selected {
                    t.accent_amber
                } else if has_project {
                    t.text_secondary
                } else {
                    t.text_muted
                }),
        );

    if has_project {
        scope_project_btn = scope_project_btn.on_press(|s: &mut ShellState, tx: &mut Tx| {
            tx.instant();
            s.set_skills_toggle_scope(SkillToggleScope::Project);
        });
    }

    let scope_bar = row()
        .key("skills-scope-bar")
        .grow(1.0)
        .min_w(0.0)
        .items_center()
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
        panel = panel.child(
            el().key("skills-error-banner")
                .w_full()
                .min_w(0.0)
                .px(10.0)
                .py(6.0)
                .fill(t.status_error_soft)
                .border_sides([0.0, 0.0, 0.0, 2.0], t.status_error)
                .child(
                    text(err_msg.to_string())
                        .w_full()
                        .min_w(0.0)
                        .wrap()
                        .font(DirectionCTheme::sans(11.5, 400.0).lh(16.0))
                        .color(t.text_primary),
                ),
        );
    } else if let Some(notice) = s.skills_panel.status_notice() {
        panel = panel.child(
            el().key("skills-status-notice")
                .w_full()
                .min_w(0.0)
                .px(10.0)
                .py(6.0)
                .fill(t.status_ok_soft)
                .border_sides([0.0, 0.0, 0.0, 2.0], t.status_ok)
                .child(
                    text(notice.to_string())
                        .w_full()
                        .min_w(0.0)
                        .wrap()
                        .font(DirectionCTheme::sans(11.5, 400.0).lh(16.0))
                        .color(t.text_primary),
                ),
        );
    }

    let warning_count = s.skills_panel.warning_count();
    if warning_count > 0 {
        let mut warn_args = FluentArgs::new();
        warn_args.set("count", warning_count as i64);
        let warn_text = s.catalog.lookup_args("skills-warnings-count", &warn_args);
        panel = panel.child(
            el().key("skills-warnings-banner")
                .w_full()
                .min_w(0.0)
                .px(10.0)
                .py(6.0)
                .fill(t.accent_amber_soft)
                .border_sides([0.0, 0.0, 0.0, 2.0], t.accent_amber)
                .child(
                    text(warn_text)
                        .w_full()
                        .min_w(0.0)
                        .wrap()
                        .font(DirectionCTheme::sans(11.5, 400.0).lh(16.0))
                        .color(t.text_primary),
                ),
        );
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
        let (toggle_fill, toggle_fg) = if is_pending {
            (t.bg_surface, t.text_muted)
        } else if skill.enabled {
            (t.bg_surface_raised, t.text_primary)
        } else {
            (t.bg_surface, t.text_muted)
        };

        let mut toggle_btn = row()
            .key(format!("skill-toggle-{seg}"))
            .role("switch")
            .label(toggle_text.clone())
            .help(toggle_tip)
            .focusable(can_toggle)
            .focus_selected(skill.enabled)
            .h(24.0)
            .px(8.0)
            .fill(toggle_fill)
            .hover_fill(if can_toggle {
                t.bg_surface_hover
            } else {
                toggle_fill
            })
            .items_center()
            .motion(Spring::NONE)
            // Keyed placeholder kept in the element tree; it draws nothing.
            .child(
                el().key(format!("skill-toggle-dot-{seg}"))
                    .size(0.0, 0.0)
                    .a11y_hidden(),
            )
            .child(
                text(toggle_text)
                    .font(DirectionCTheme::sans(11.0, 500.0))
                    .color(toggle_fg),
            );

        if can_toggle {
            let toggle_skill_id = skill.id.clone();
            toggle_btn = toggle_btn.on_press(move |s: &mut ShellState, tx: &mut Tx| {
                tx.instant();
                s.trigger_toggle_skill(toggle_skill_id.clone());
            });
        }

        let title_row = row()
            .key(format!("skill-title-row-{seg}"))
            .w_full()
            .min_w(0.0)
            .items_center()
            .justify_between()
            .gap(6.0)
            .child(
                text(display_name)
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
            )
            .child(toggle_btn);

        let provenance_label = s.catalog.lookup(skill.source.badge_key());
        let provenance_badge = el().key(format!("skill-source-{seg}")).shrink().child(
            text(provenance_label)
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::sans(11.0, 400.0))
                .color(t.text_muted),
        );

        let meta_row = row()
            .key(format!("skill-meta-row-{seg}"))
            .w_full()
            .min_w(0.0)
            .items_center()
            .child(provenance_badge);

        let entry = col()
            .key(format!("skill-item-{seg}"))
            .w_full()
            .min_w(0.0)
            .child(title_row)
            .child(meta_row);

        list_col = list_col.child(entry);
    }

    panel.child(list_col)
}
