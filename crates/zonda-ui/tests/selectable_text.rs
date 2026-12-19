use rune::{Cx, Env, Key, KeyEvent, Mods, Runtime, col, text};
use rune_kit_core::{CalloutVariant, Markdown};

use zonda_ui::kit::{
    zonda_button_primary, zonda_callout_banner, zonda_kit, zonda_markdown_style, zonda_selectable,
};
use zonda_ui::theme::DirectionCTheme;

#[test]
fn callout_banner_text_is_selectable_and_copyable_while_buttons_press_cleanly() {
    #[derive(Default)]
    struct State {
        clicks: usize,
    }

    const ERR_MSG: &str = "Chat request failed: zondad returned HTTP 400: unknown field";

    let mut rt = Runtime::new(
        State::default(),
        |_s: &State, _: &mut Cx<State>| {
            let theme = DirectionCTheme::default();
            let kit = zonda_kit(&theme);
            let retry_btn = zonda_button_primary("Retry", &kit)
                .on_press(|s: &mut State| {
                    s.clicks += 1;
                })
                .build(&kit)
                .key("retry-btn");
            col().w(480.0).child(
                zonda_callout_banner("err-banner", CalloutVariant::Danger, ERR_MSG, &kit)
                    .child(retry_btn),
            )
        },
        (480.0, 240.0),
        Env::new(true, 1.0),
    );
    let clipboard = rune::clipboard::memory();
    rt.use_clipboard(&clipboard);
    rt.frame(0.0);

    // Selecting all inside the banner copies the error text (and skips the button label).
    rt.update(|_, tx| tx.select_all_text("err-banner"));
    rt.frame(1.0 / 60.0);
    rt.key(KeyEvent {
        key: Key::Command('c'),
        mods: Mods {
            cmd: true,
            ..Mods::default()
        },
    });
    rt.frame(1.0 / 60.0);
    assert_eq!(
        clipboard.text().as_deref().map(String::as_str),
        Some(ERR_MSG),
        "callout banner error text must copy cleanly without button labels"
    );

    // Clicking the button inside the banner still triggers its on_press action cleanly.
    rt.click_by_role("button", "Retry");
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.clicks,
        1,
        "button inside selectable callout banner must still press on click"
    );
}

#[test]
fn selectable_text_and_markdown_copy_cleanly() {
    let mut rt = Runtime::new(
        (),
        |_: &(), _: &mut Cx<()>| {
            let theme = DirectionCTheme::default();
            let kit = zonda_kit(&theme);
            col()
                .w(480.0)
                .child(
                    col()
                        .key("turn-group")
                        .selection_group(true)
                        .child(zonda_selectable(text("Prompt line"), &kit))
                        .child(
                            Markdown::new("Assistant **reply** body")
                                .selectable(true)
                                .style(zonda_markdown_style(&kit, &theme))
                                .build(&kit)
                                .key("reply-md"),
                        ),
                )
        },
        (480.0, 240.0),
        Env::new(true, 1.0),
    );
    let clipboard = rune::clipboard::memory();
    rt.use_clipboard(&clipboard);
    rt.frame(0.0);

    rt.update(|_, tx| tx.select_all_text("turn-group"));
    rt.frame(1.0 / 60.0);
    rt.key(KeyEvent {
        key: Key::Command('c'),
        mods: Mods {
            cmd: true,
            ..Mods::default()
        },
    });
    rt.frame(1.0 / 60.0);
    let copied_prompt = clipboard.text().map(|t| t.to_string()).unwrap_or_default();
    assert!(
        copied_prompt.contains("Prompt line"),
        "copied prompt group should include prompt: {copied_prompt:?}"
    );

    // Markdown reply forms its own selection group and copies cleanly as well.
    rt.update(|_, tx| tx.select_all_text("reply-md"));
    rt.frame(1.0 / 60.0);
    rt.key(KeyEvent {
        key: Key::Command('c'),
        mods: Mods {
            cmd: true,
            ..Mods::default()
        },
    });
    rt.frame(1.0 / 60.0);
    let copied_md = clipboard.text().map(|t| t.to_string()).unwrap_or_default();
    assert!(
        copied_md.contains("Assistant reply body"),
        "copied markdown reply should include body: {copied_md:?}"
    );
}
