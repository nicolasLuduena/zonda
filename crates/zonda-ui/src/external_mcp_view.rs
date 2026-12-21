use rune::{El, Key, KeyEvent, ScrollSpec, Spring, Tx, col, el, row, text};
use rune_kit_core::{CalloutVariant, ControlSize, ListRow, ScrollBar, TextInput};

use crate::external_mcp::{
    EXTERNAL_MCP_ADD_BTN_KEY, EXTERNAL_MCP_ARGS_INPUT_KEY, EXTERNAL_MCP_CLOSE_BTN_KEY,
    EXTERNAL_MCP_DRAWER_KEY, EXTERNAL_MCP_ENDPOINT_INPUT_KEY, EXTERNAL_MCP_LIST_KEY,
    EXTERNAL_MCP_LOOPBACK_BTN_KEY, EXTERNAL_MCP_NAME_INPUT_KEY,
    EXTERNAL_MCP_SECRET_KEY_INPUT_KEY, EXTERNAL_MCP_SECRET_VALUE_INPUT_KEY,
    EXTERNAL_MCP_TRANSPORT_HTTP_BTN_KEY, EXTERNAL_MCP_TRANSPORT_STDIO_BTN_KEY,
    ExternalMcpTransportKind, build_external_mcp_row_view, external_mcp_edit_key,
    external_mcp_remove_key, external_mcp_row_key, external_mcp_toggle_key,
};
use crate::kit::{
    ellipsize_button, zonda_button_primary, zonda_button_quiet, zonda_button_secondary,
    zonda_callout_banner, zonda_scroll_bar_style,
};
use crate::shell::ShellState;
use crate::theme::DirectionCTheme;

const DRAWER_WIDTH: f32 = 440.0;

/// Returns true when `ev` is `Ctrl+,` / `Cmd+,` (External MCP Settings toggle shortcut).
pub(crate) fn is_external_mcp_shortcut(ev: &KeyEvent) -> bool {
    if ev.mods.shift || ev.mods.alt {
        return false;
    }
    ev.is_command(',')
        || ((ev.mods.cmd || ev.mods.ctrl || ev.mods.logo)
            && matches!(&ev.key, Key::Text(s) if s == ","))
}

/// Renders the right-docked External MCP Servers settings drawer over a backdrop scrim.
pub(crate) fn view_external_mcp_drawer(s: &ShellState, overlays: &mut Vec<El>) -> El {
    let t = s.theme;
    let drawer_title = s.catalog.lookup("external-mcp-drawer-title");

    let header = view_drawer_header(s, drawer_title.clone());
    let form = view_add_server_form(s);
    let list = view_servers_list(s);

    let mut body = col()
        .key("external-mcp-body")
        .w_full()
        .min_w(0.0)
        .grow(1.0)
        .min_h(0.0)
        .scroll(ScrollSpec::default())
        .px(16.0)
        .py(12.0)
        .gap(12.0);

    if let Some(err_msg) = s.external_mcp.error() {
        body = body.child(zonda_callout_banner(
            "external-mcp-error-banner",
            CalloutVariant::Danger,
            err_msg.to_string(),
            &s.kit,
        ));
    } else if let Some(notice) = s.external_mcp.notice() {
        body = body.child(zonda_callout_banner(
            "external-mcp-notice-banner",
            CalloutVariant::Success,
            notice.to_string(),
            &s.kit,
        ));
    }

    body = body
        .child(form)
        .child(list)
        .scroll_bar_styled(zonda_scroll_bar_style(&s.kit, &t));

    let drawer = col()
        .key(EXTERNAL_MCP_DRAWER_KEY)
        .role("dialog")
        .label(drawer_title)
        .w(DRAWER_WIDTH)
        .h_full()
        .fill(t.bg_surface)
        .border_sides([0.0, 0.0, 0.0, 1.0], t.border_subtle)
        .motion(Spring::NONE)
        .instant_changes()
        .instant_entrances()
        .on_press(|_: &mut ShellState| {})
        .child(header)
        .child(body);

    let overlay = row()
        .key("external-mcp-backdrop")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .justify_end()
        .fill(t.bg_canvas.alpha(0.56))
        .raise()
        .modal_trap()
        .motion(Spring::NONE)
        .instant_changes()
        .instant_entrances()
        .on_press(|s: &mut ShellState, tx: &mut Tx| {
            tx.instant();
            s.close_external_mcp_drawer();
        })
        .child(drawer);
    overlays.push(overlay);
    el().size(0.0, 0.0).a11y_hidden()
}

fn view_drawer_header(s: &ShellState, drawer_title: String) -> El {
    let t = s.theme;
    let close_label = s.catalog.lookup("external-mcp-close-btn");
    let close_btn = ellipsize_button(
        zonda_button_quiet(close_label.clone(), &s.kit),
        close_label,
        Some(t.text_secondary),
    )
    .control_size(ControlSize::Regular)
    .on_press(|s: &mut ShellState, tx: &mut Tx| {
        tx.instant();
        s.close_external_mcp_drawer();
    })
    .build(&s.kit)
    .key(EXTERNAL_MCP_CLOSE_BTN_KEY);

    row()
        .key("external-mcp-header")
        .w_full()
        .min_w(0.0)
        .pl(16.0)
        .pr(10.0)
        .py(10.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], t.border_subtle)
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            text(drawer_title)
                .grow(1.0)
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::sans(13.5, 600.0))
                .color(t.text_primary),
        )
        .child(close_btn)
}

fn view_labeled_input(
    s: &ShellState,
    label_text: String,
    input: El,
) -> El {
    let t = s.theme;
    col()
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .child(
            text(label_text)
                .w_full()
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::sans(11.0, 500.0))
                .color(t.text_secondary),
        )
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .h(28.0)
                .px(8.0)
                .fill(t.bg_input)
                .items_center()
                .child(input),
        )
}

fn view_add_server_form(s: &ShellState) -> El {
    let t = s.theme;
    let kind = s.external_mcp.transport_kind();
    let heading = s.catalog.lookup("external-mcp-add-heading");
    let name_label = s.catalog.lookup("external-mcp-name-label");
    let http_label = s.catalog.lookup("external-mcp-transport-http");
    let stdio_label = s.catalog.lookup("external-mcp-transport-stdio");
    let endpoint_label = match kind {
        ExternalMcpTransportKind::Http => s.catalog.lookup("external-mcp-url-label"),
        ExternalMcpTransportKind::Stdio => s.catalog.lookup("external-mcp-command-label"),
    };
    let args_label = s.catalog.lookup("external-mcp-args-label");
    let secret_key_label = s.catalog.lookup("external-mcp-secret-key-label");
    let secret_val_label = s.catalog.lookup("external-mcp-secret-value-label");
    let add_btn_label = s.catalog.lookup("external-mcp-add-btn");

    let http_selected = kind == ExternalMcpTransportKind::Http;
    let stdio_selected = kind == ExternalMcpTransportKind::Stdio;

    let http_btn = ellipsize_button(
        if http_selected {
            zonda_button_secondary(http_label.clone(), &s.kit)
        } else {
            zonda_button_quiet(http_label.clone(), &s.kit)
        },
        http_label,
        if http_selected {
            Some(t.accent_amber)
        } else {
            Some(t.text_secondary)
        },
    )
    .control_size(ControlSize::Regular)
    .pressed(http_selected)
    .on_press(|s: &mut ShellState, tx: &mut Tx| {
        tx.instant();
        s.external_mcp
            .set_transport_kind(ExternalMcpTransportKind::Http);
    })
    .build(&s.kit)
    .key(EXTERNAL_MCP_TRANSPORT_HTTP_BTN_KEY);

    let stdio_btn = ellipsize_button(
        if stdio_selected {
            zonda_button_secondary(stdio_label.clone(), &s.kit)
        } else {
            zonda_button_quiet(stdio_label.clone(), &s.kit)
        },
        stdio_label,
        if stdio_selected {
            Some(t.accent_amber)
        } else {
            Some(t.text_secondary)
        },
    )
    .control_size(ControlSize::Regular)
    .pressed(stdio_selected)
    .on_press(|s: &mut ShellState, tx: &mut Tx| {
        tx.instant();
        s.external_mcp
            .set_transport_kind(ExternalMcpTransportKind::Stdio);
    })
    .build(&s.kit)
    .key(EXTERNAL_MCP_TRANSPORT_STDIO_BTN_KEY);

    let name_input = TextInput::new(&s.external_mcp_name_input)
        .label(name_label.clone())
        .placeholder(name_label.clone())
        .text_style(DirectionCTheme::sans(12.0, 400.0))
        .height(26.0)
        .width(None)
        .plain()
        .on_edit(|s: &mut ShellState| &mut s.external_mcp_name_input)
        .build(&s.kit)
        .key(EXTERNAL_MCP_NAME_INPUT_KEY)
        .grow(1.0);

    let endpoint_input = TextInput::new(&s.external_mcp_endpoint_input)
        .label(endpoint_label.clone())
        .placeholder(endpoint_label.clone())
        .text_style(DirectionCTheme::mono_tabular(11.5, 400.0))
        .height(26.0)
        .width(None)
        .plain()
        .on_edit(|s: &mut ShellState| &mut s.external_mcp_endpoint_input)
        .build(&s.kit)
        .key(EXTERNAL_MCP_ENDPOINT_INPUT_KEY)
        .grow(1.0);

    let secret_key_input = TextInput::new(&s.external_mcp_secret_key_input)
        .label(secret_key_label.clone())
        .placeholder(secret_key_label.clone())
        .text_style(DirectionCTheme::mono_tabular(11.5, 400.0))
        .height(26.0)
        .width(None)
        .plain()
        .on_edit(|s: &mut ShellState| &mut s.external_mcp_secret_key_input)
        .build(&s.kit)
        .key(EXTERNAL_MCP_SECRET_KEY_INPUT_KEY)
        .grow(1.0);

    let secret_val_input = TextInput::new(&s.external_mcp_secret_value_input)
        .label(secret_val_label.clone())
        .placeholder(secret_val_label.clone())
        .text_style(DirectionCTheme::mono_tabular(11.5, 400.0))
        .height(26.0)
        .width(None)
        .plain()
        .secure()
        .on_edit(|s: &mut ShellState| &mut s.external_mcp_secret_value_input)
        .build(&s.kit)
        .key(EXTERNAL_MCP_SECRET_VALUE_INPUT_KEY)
        .grow(1.0);

    let can_submit = s.is_daemon_connected() && !s.external_mcp.is_busy();
    let add_base = if can_submit {
        zonda_button_primary(add_btn_label.clone(), &s.kit)
    } else {
        zonda_button_quiet(add_btn_label.clone(), &s.kit).disabled(true)
    };
    let add_ink = if can_submit {
        t.accent_amber_ink
    } else {
        t.text_muted
    };
    let add_btn = ellipsize_button(add_base, add_btn_label, Some(add_ink))
        .control_size(ControlSize::Regular)
        .on_press(move |s: &mut ShellState, tx: &mut Tx| {
            if can_submit {
                tx.instant();
                s.trigger_upsert_external_mcp_server();
            }
        })
        .build(&s.kit)
        .key(EXTERNAL_MCP_ADD_BTN_KEY);

    let mut form_col = col()
        .key("external-mcp-add-form")
        .w_full()
        .min_w(0.0)
        .px(12.0)
        .py(12.0)
        .fill(t.bg_surface_raised)
        .gap(8.0)
        .child(
            text(heading)
                .w_full()
                .min_w(0.0)
                .truncate()
                .font(DirectionCTheme::sans(12.0, 600.0))
                .color(t.text_primary),
        )
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .gap(6.0)
                .child(http_btn)
                .child(stdio_btn),
        )
        .child(view_labeled_input(s, name_label, name_input))
        .child(view_labeled_input(s, endpoint_label, endpoint_input));

    if kind == ExternalMcpTransportKind::Http {
        let loopback_allowed = s.external_mcp.allow_insecure_loopback();
        let loopback_label = s.catalog.lookup("external-mcp-loopback-label");
        let loopback_btn = ellipsize_button(
            if loopback_allowed {
                zonda_button_secondary(loopback_label.clone(), &s.kit)
            } else {
                zonda_button_quiet(loopback_label.clone(), &s.kit)
            },
            loopback_label,
            Some(if loopback_allowed {
                t.accent_amber
            } else {
                t.text_secondary
            }),
        )
        .control_size(ControlSize::Regular)
        .pressed(loopback_allowed)
        .on_press(|s: &mut ShellState, tx: &mut Tx| {
            tx.instant();
            let next = !s.external_mcp.allow_insecure_loopback();
            s.external_mcp.set_allow_insecure_loopback(next);
        })
        .build(&s.kit)
        .key(EXTERNAL_MCP_LOOPBACK_BTN_KEY);
        form_col = form_col.child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .child(loopback_btn),
        );
    }

    if kind == ExternalMcpTransportKind::Stdio {
        let args_input = TextInput::new(&s.external_mcp_args_input)
            .label(args_label.clone())
            .placeholder(args_label.clone())
            .text_style(DirectionCTheme::mono_tabular(11.5, 400.0))
            .height(26.0)
            .width(None)
            .plain()
            .on_edit(|s: &mut ShellState| &mut s.external_mcp_args_input)
            .build(&s.kit)
            .key(EXTERNAL_MCP_ARGS_INPUT_KEY)
            .grow(1.0);
        form_col = form_col.child(view_labeled_input(s, args_label, args_input));
    }

    form_col
        .child(view_labeled_input(s, secret_key_label, secret_key_input))
        .child(view_labeled_input(s, secret_val_label, secret_val_input))
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .justify_end()
                .child(add_btn),
        )
}

fn view_servers_list(s: &ShellState) -> El {
    let t = s.theme;
    let mut list = col()
        .key(EXTERNAL_MCP_LIST_KEY)
        .w_full()
        .min_w(0.0)
        .gap(6.0);

    let servers = s.external_mcp.servers();
    if servers.is_empty() {
        let empty_text = s.catalog.lookup("external-mcp-empty");
        list = list.child(
            text(empty_text)
                .key("external-mcp-empty")
                .w_full()
                .min_w(0.0)
                .wrap()
                .font(DirectionCTheme::sans(11.5, 400.0))
                .color(t.text_muted),
        );
        return list;
    }

    let can_submit = s.is_daemon_connected() && !s.external_mcp.is_busy();
    let edit_label = s.catalog.lookup("external-mcp-edit-btn");

    for entry in servers {
        let row_view = build_external_mcp_row_view(&s.catalog, entry);
        let row_key = external_mcp_row_key(&entry.name);
        let edit_key = external_mcp_edit_key(&entry.name);
        let toggle_key = external_mcp_toggle_key(&entry.name);
        let remove_key = external_mcp_remove_key(&entry.name);

        let entry_for_edit = entry.clone();
        let edit_btn = ellipsize_button(
            zonda_button_quiet(edit_label.clone(), &s.kit).disabled(!can_submit),
            edit_label.clone(),
            Some(if can_submit {
                t.text_secondary
            } else {
                t.text_muted
            }),
        )
        .control_size(ControlSize::Regular)
        .on_press(move |s: &mut ShellState, tx: &mut Tx| {
            if can_submit {
                tx.instant();
                s.begin_edit_external_mcp_server(&entry_for_edit);
            }
        })
        .build(&s.kit)
        .key(edit_key);

        let toggle_name = entry.name.clone();
        let next_enabled = !entry.enabled;
        let toggle_base = if entry.enabled {
            zonda_button_secondary(row_view.toggle_label.clone(), &s.kit)
        } else {
            zonda_button_quiet(row_view.toggle_label.clone(), &s.kit)
        }
        .disabled(!can_submit);
        let toggle_btn = ellipsize_button(
            toggle_base,
            row_view.toggle_label.clone(),
            Some(if !can_submit {
                t.text_muted
            } else if entry.enabled {
                t.status_ok
            } else {
                t.text_muted
            }),
        )
        .control_size(ControlSize::Regular)
        .pressed(entry.enabled)
        .on_press(move |s: &mut ShellState, tx: &mut Tx| {
            if can_submit {
                tx.instant();
                s.trigger_toggle_external_mcp_server(toggle_name.clone(), next_enabled);
            }
        })
        .build(&s.kit)
        .key(toggle_key);

        let remove_name = entry.name.clone();
        let remove_btn = ellipsize_button(
            zonda_button_quiet(row_view.remove_label.clone(), &s.kit).disabled(!can_submit),
            row_view.remove_label.clone(),
            Some(if can_submit {
                t.status_error
            } else {
                t.text_muted
            }),
        )
        .control_size(ControlSize::Regular)
        .on_press(move |s: &mut ShellState, tx: &mut Tx| {
            if can_submit {
                tx.instant();
                s.trigger_delete_external_mcp_server(remove_name.clone());
            }
        })
        .build(&s.kit)
        .key(remove_key);

        let mut details = col()
            .w_full()
            .min_w(0.0)
            .gap(4.0)
            .child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .items_center()
                    .gap(6.0)
                    .child(
                        text(row_view.name.clone())
                            .grow(1.0)
                            .min_w(0.0)
                            .truncate()
                            .font(DirectionCTheme::sans(12.5, 600.0))
                            .color(t.text_primary),
                    )
                    .child(
                        text(row_view.transport_badge)
                            .font(DirectionCTheme::mono_tabular(10.0, 600.0))
                            .color(t.accent_amber),
                    ),
            )
            .child(
                text(row_view.endpoint_summary)
                    .w_full()
                    .min_w(0.0)
                    .truncate()
                    .font(DirectionCTheme::mono_tabular(10.5, 400.0))
                    .color(t.text_secondary),
            );

        for (secret_k, secret_mask) in row_view.masked_secret_entries {
            details = details.child(
                text(format!("{secret_k}: {secret_mask}"))
                    .w_full()
                    .min_w(0.0)
                    .truncate()
                    .font(DirectionCTheme::mono_tabular(10.0, 400.0))
                    .color(t.text_muted),
            );
        }

        let actions = row()
            .items_center()
            .gap(4.0)
            .child(edit_btn)
            .child(toggle_btn)
            .child(remove_btn);

        let row_el = ListRow::new(row_view.name)
            .key(row_key)
            .control_size(ControlSize::Regular)
            .title_with(move |_font, _ink| details)
            .trailing(actions)
            .build(&s.kit)
            .fill(t.bg_surface_raised);

        list = list.child(row_el);
    }

    list
}
