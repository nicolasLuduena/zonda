# 0006. A widget says its name right after it is declared, and `apps/probe` drives every app

- **Status:** Accepted
- **Date:** 2026-12-23

> **Note:** `tools/compare-ui` was removed in `816f4fe0` when the Rust workspace was retired, and
> `probe_demo --compare` was removed afterwards. The decision below is kept as a historical record;
> widget naming (`probe.name` / `apps/probe`) remains active for headless tests, `--tree`/`--snap`
> inspection, and scripts, while live-window GUI checks and side-by-side comparisons now use
> `tools/desk`.

## Context

The Rust version is checked without a screen: a script finds elements by key, and `--tree` writes what is
where. The scripts in `scripts/ui-flows/` and the comparison of both versions need the same keys in
Blood. But `ui` turns the key of a widget into a hash and forgets the text, the hash depends on
everything around the widget, and `ui` declares some nodes of its own in between. So a widget needs a
name besides its `ui` key. More than fifteen panels will give names, so there has to be one way to do it.

## Decision

**One line after the widget, or first thing inside a container:**

```
ui.kit.button(mut v, "save", "Save", ui.kit.ButtonStyle {}, theme, Msg.Save)
probe.name(mut v, "btn-save")

v.row("bar", ui.Box { w: .Fill }) { mut v =>
    probe.name(mut v, "top-chrome-bar")
    ...
}
```

- **The name is Rust's key, letter by letter:** `btn-open-export-drawer`, `row-$i`. It is unique in
  the window; the tree warns about one that isn't.
- **What needs a name:** everything that has a key in Rust. A new element gets one when a script or a
  test touches it.
- **A widget of `apps/kit` names itself.** It takes one key, passes it to `ui` and calls
  `probe.name(mut v, key)` as its last line, so a panel that uses the kit writes no naming calls. A
  panel calls `probe.name` only for what it builds from `ui` directly.
- `probe.note(mut v, .Role | .Label | .Help | .Description, text)`, at the same place, adds what Rust's
  tree says and `ui` has no word for.
- `probe.name_id(mut v, id, name)` is for the two cases without a "just before": a node that a `ui`
  widget declares inside itself (`ui.kit.menu_with`), and `v.scope_id()` for the container that is
  open when something was already declared in it (the body of `ui.kit.dialog`). Kit widgets hide both.

**How the name travels.** It is a `Mark` in the frame's own declaration that sets no flag and holds no
value, with the text beside it. `ui` ignores such a mark, but copies it when it reuses a part of the
last frame, so `v.memo` works. A test holds this. Names are there in release builds too, because those are what is compared.

**One command line for every app.** `main` calls `probe.plan()` and, when `plan.headless`,
`probe.run(plan, look, mut app) { .. }`. That gives an app the flags of `zonda-ui`. Time moves one frame
per step, so runs are equal. A script step this can't play is an error, as is a click on something
that can't be seen.

**`tools/compare-ui` compares by name.** Nesting differs between the versions, so elements without a
name count only through their text and are reported as a number. Tolerances have no usual value in the
code, the script uses 0, and the output shows them with how much they covered. An intended difference is listed with
a reason, and fails once it is gone.

## Alternatives rejected

- *A map from hash to name, filled beside the view:* it misses parts that `v.memo` replays, or needs
  cleaning up, and it is a global or one more parameter for every view function.
- *Finding a widget by the hash of its path:* every script would know the nesting, which differs from Rust's.
- *A wrapper, `probe.named("btn-save") { v.button(..) }`:* one more level of closures around everything, and
  one more borrow of `v`.
- *A name parameter in `ui`, or keeping its keys as text:* the cleanest result, but a patch to every widget
  that we would carry across upstream versions.
- *Using the label or the accessibility text as the name:* it is translated and changes.

## Consequences

- `apps/kit` and every panel depend on `probe`. Its manifest line needs
  `allow_ffi: true` and `caps: [.Stdio, .Env, .Fs, .Clock]`.
- `apps/probe/name.blood` reaches into `ui`'s declaration (`v.decl.marks`, `v.decl.bytes`, `v.open`).
  An update of `ui` can break it. Only that file writes there, and its tests fail then.
- A forgotten name shows up as "missing" in `compare-ui`, not at build time.
- The comparer's program is a mode of `apps/probe_demo`, because Blood lets only the entry of a package open files.
- `blood test probe` is refused, since `ui` has functions of that name. Write `blood test apps/probe`.
