use rune::{El, Spring, Tx, col, el, row, text};

use crate::i18n::FluentArgs;
use crate::shell::ShellState;
use crate::skills::{
    SkillProvenance, SkillToggleScope, allocate_unique_skill_key_segments,
};
use crate::theme::DirectionCTheme;

/// Renders the Left Sidebar Skills panel with localized provenance badges (`built-in`, `global`,
/// `project override`), per-Skill enable/disable toggles, persistence scope selector, and manual
/// Reload control.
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
        .h(20.0)
        .px(7.0)
        .radius(4.0)
        .fill(t.bg_canvas)
        .hover_fill(if can_reload {
            t.bg_surface_hover
        } else {
            t.bg_canvas
        })
        .border(1.0, t.border_subtle)
        .center()
        .motion(Spring::NONE)
        .child(
            text(reload_label)
                .font(DirectionCTheme::mono_tabular(9.5, 600.0))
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

    let header = row()
        .key("skills-header")
        .w_full()
        .min_w(0.0)
        .items_center()
        .justify_between()
        .gap(6.0)
        .child(
            text(heading_label)
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::sans(10.0, 700.0).tracking(0.8))
                .color(t.text_muted),
        )
        .child(reload_btn);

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
        .grow(1.0)
        .min_w(0.0)
        .h(20.0)
        .px(6.0)
        .radius(4.0)
        .fill(if global_selected {
            t.bg_surface_raised
        } else {
            t.bg_canvas
        })
        .hover_fill(t.bg_surface_hover)
        .border(
            1.0,
            if global_selected {
                t.accent_amber.alpha(0.5)
            } else {
                t.border_subtle
            },
        )
        .center()
        .motion(Spring::NONE)
        .on_press(|s: &mut ShellState, tx: &mut Tx| {
            tx.instant();
            s.set_skills_toggle_scope(SkillToggleScope::Global);
        })
        .child(
            text(global_label)
                .truncate()
                .font(DirectionCTheme::mono_tabular(
                    9.5,
                    if global_selected { 600.0 } else { 500.0 },
                ))
                .color(if global_selected {
                    t.accent_amber
                } else {
                    t.text_secondary
                }),
        );

    let mut scope_project_btn = el()
        .key("btn-skills-scope-project")
        .role("button")
        .label(project_label.clone())
        .help(project_tip)
        .focusable(has_project)
        .focus_selected(project_selected)
        .grow(1.0)
        .min_w(0.0)
        .h(20.0)
        .px(6.0)
        .radius(4.0)
        .fill(if project_selected {
            t.bg_surface_raised
        } else {
            t.bg_canvas
        })
        .hover_fill(if has_project {
            t.bg_surface_hover
        } else {
            t.bg_canvas
        })
        .border(
            1.0,
            if project_selected {
                t.accent_amber.alpha(0.5)
            } else {
                t.border_subtle
            },
        )
        .center()
        .motion(Spring::NONE)
        .child(
            text(project_label)
                .truncate()
                .font(DirectionCTheme::mono_tabular(
                    9.5,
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
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(4.0)
        .child(scope_global_btn)
        .child(scope_project_btn);

    let mut panel = col()
        .key("skills-panel")
        .w_full()
        .min_w(0.0)
        .pt(3.0)
        .pb(2.0)
        .gap(5.0)
        .child(header)
        .child(scope_bar);

    if let Some(err_msg) = s.skills_panel.error_message() {
        panel = panel.child(
            el().key("skills-error-banner")
                .w_full()
                .min_w(0.0)
                .px(7.0)
                .py(4.0)
                .radius(5.0)
                .fill(t.status_error_soft)
                .border(1.0, t.status_error.alpha(0.45))
                .child(
                    text(err_msg.to_string())
                        .w_full()
                        .min_w(0.0)
                        .wrap()
                        .font(DirectionCTheme::sans(10.0, 500.0).lh(13.5))
                        .color(t.status_error),
                ),
        );
    } else if let Some(notice) = s.skills_panel.status_notice() {
        panel = panel.child(
            el().key("skills-status-notice")
                .w_full()
                .min_w(0.0)
                .px(7.0)
                .py(3.5)
                .radius(5.0)
                .fill(t.status_emerald_soft)
                .border(1.0, t.status_emerald.alpha(0.35))
                .child(
                    text(notice.to_string())
                        .w_full()
                        .min_w(0.0)
                        .truncate()
                        .font(DirectionCTheme::sans(10.0, 500.0))
                        .color(t.status_emerald),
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
                .px(7.0)
                .py(3.5)
                .radius(5.0)
                .fill(t.accent_amber_soft)
                .border(1.0, t.accent_amber.alpha(0.35))
                .child(
                    text(warn_text)
                        .w_full()
                        .min_w(0.0)
                        .truncate()
                        .font(DirectionCTheme::sans(10.0, 500.0))
                        .color(t.accent_amber),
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
                .px(8.0)
                .py(7.0)
                .radius(6.0)
                .fill(t.bg_canvas)
                .border(1.0, t.border_subtle)
                .child(
                    text(empty_text)
                        .w_full()
                        .min_w(0.0)
                        .truncate()
                        .font(DirectionCTheme::sans(11.0, 400.0))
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
        .gap(5.0);

    for (skill, seg) in skills.iter().zip(segments.into_iter()) {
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

        let (toggle_fill, toggle_border, toggle_fg, dot_color) = if is_pending {
            (
                t.accent_amber_soft,
                t.accent_amber.alpha(0.4),
                t.accent_amber,
                t.accent_amber,
            )
        } else if skill.enabled {
            (
                t.status_emerald_soft,
                t.status_emerald.alpha(0.45),
                t.status_emerald,
                t.status_emerald,
            )
        } else {
            (t.bg_surface, t.border_subtle, t.text_muted, t.text_muted)
        };

        let mut toggle_btn = row()
            .key(format!("skill-toggle-{seg}"))
            .role("switch")
            .label(toggle_text.clone())
            .help(toggle_tip)
            .focusable(can_toggle)
            .focus_selected(skill.enabled)
            .h(19.0)
            .px(6.0)
            .radius(9.5)
            .fill(toggle_fill)
            .hover_fill(if can_toggle {
                t.bg_surface_hover
            } else {
                toggle_fill
            })
            .border(1.0, toggle_border)
            .items_center()
            .gap(4.0)
            .motion(Spring::NONE)
            .child(
                el().key(format!("skill-toggle-dot-{seg}"))
                    .size(5.0, 5.0)
                    .radius(2.5)
                    .fill(dot_color)
                    .a11y_hidden(),
            )
            .child(
                text(toggle_text)
                    .font(DirectionCTheme::mono_tabular(9.0, 600.0))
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
                    .font(DirectionCTheme::sans(
                        11.5,
                        if skill.enabled { 600.0 } else { 500.0 },
                    ))
                    .color(if skill.enabled {
                        t.text_primary
                    } else {
                        t.text_muted
                    }),
            )
            .child(toggle_btn);

        let provenance_label = s.catalog.lookup(skill.source.badge_key());
        let (badge_fill, badge_border, badge_fg) = match skill.source {
            SkillProvenance::Builtin => (t.bg_surface, t.border_subtle, t.text_secondary),
            SkillProvenance::Global => (
                t.status_emerald_soft,
                t.status_emerald.alpha(0.35),
                t.status_emerald,
            ),
            SkillProvenance::Project => (
                t.accent_amber_soft,
                t.accent_amber.alpha(0.45),
                t.accent_amber,
            ),
        };

        let provenance_badge = el()
            .key(format!("skill-source-{seg}"))
            .px(5.0)
            .py(1.5)
            .radius(4.0)
            .fill(badge_fill)
            .border(1.0, badge_border)
            .child(
                text(provenance_label)
                    .truncate()
                    .font(DirectionCTheme::mono_tabular(9.0, 600.0))
                    .color(badge_fg),
            );

        let meta_row = row()
            .key(format!("skill-meta-row-{seg}"))
            .w_full()
            .min_w(0.0)
            .items_center()
            .gap(4.0)
            .child(provenance_badge);

        let card = col()
            .key(format!("skill-item-{seg}"))
            .w_full()
            .min_w(0.0)
            .px(8.0)
            .py(5.0)
            .radius(6.0)
            .fill(if skill.enabled {
                t.bg_canvas
            } else {
                t.bg_surface
            })
            .border(
                1.0,
                if skill.enabled {
                    t.border_subtle
                } else {
                    t.border_subtle.alpha(0.6)
                },
            )
            .gap(4.0)
            .child(title_row)
            .child(meta_row);

        list_col = list_col.child(card);
    }

    panel.child(list_col)
}
