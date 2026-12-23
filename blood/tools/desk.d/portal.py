"""Drive the real xdg-desktop-portal-gtk FileChooser dialog inside a private desk."""

from __future__ import annotations

import pathlib
import time
from typing import Any

import input as desk_input
import observe
import runtime

PORTAL_APP_IDS = ("xdg-desktop-portal-gtk", "org.freedesktop.impl.portal.desktop.gtk")


def _find_portal_window(meta: dict[str, Any]) -> dict[str, Any] | None:
    for w in observe.list_windows(meta):
        aid = (w.get("app_id") or "").lower()
        if any(p in aid for p in PORTAL_APP_IDS):
            return w
    return None


def wait_dialog(meta: dict[str, Any], timeout: float = 8.0) -> dict[str, Any]:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        w = _find_portal_window(meta)
        if w is not None:
            return w
        time.sleep(0.04)
    raise TimeoutError(f"file dialog did not open within {timeout:.1f}s")


def wait_dialog_closed(meta: dict[str, Any], timeout: float = 5.0) -> None:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if _find_portal_window(meta) is None:
            return
        time.sleep(0.04)
    raise TimeoutError(f"file dialog did not close within {timeout:.1f}s")


def choose_file(
    meta: dict[str, Any],
    path: str | pathlib.Path,
    *,
    timeout: float = 8.0,
) -> dict[str, Any]:
    """Wait for the real GTK FileChooser portal dialog, enter `path`, and confirm it."""
    abs_path = str(pathlib.Path(path).resolve())
    win = wait_dialog(meta, timeout=timeout)
    ic = desk_input.InputClient(meta)

    # Ensure dialog window is focused in Sway and keyboard layout is US for literal path typing.
    try:
        runtime.swaymsg(meta, f"[con_id={win['id']}] focus")
    except Exception:
        pass
    r = win["rect"]
    ic.move(r["x"] + r["w"] * 0.5, r["y"] + r["h"] * 0.5)
    time.sleep(0.12)

    # Switch virtual keyboard briefly to US so '/' and ASCII path characters map directly.
    prev_layout = meta.get("layout", "us")
    if prev_layout != "us":
        ic.layout("us")

    try:
        # In GtkFileChooserDialog, Ctrl+L opens & focuses the path location entry (both Open and Save).
        ic.press("Ctrl+l")
        time.sleep(0.15)
        ic.press("Ctrl+a")
        time.sleep(0.05)
        ic.press("BackSpace")
        time.sleep(0.05)
        ic.type_text(abs_path)
        time.sleep(0.12)
        ic.press("Return")

        # Wait for dialog to close; if an autocomplete popup absorbed the first Return, press Return once more.
        try:
            wait_dialog_closed(meta, timeout=1.5)
        except TimeoutError:
            ic.press("Return")
            wait_dialog_closed(meta, timeout=max(2.0, timeout - 1.5))
    finally:
        if prev_layout != "us":
            ic.layout(prev_layout)

    return {"chosen": abs_path, "dialog_title": win.get("name", "")}


def cancel_dialog(meta: dict[str, Any], *, timeout: float = 8.0) -> dict[str, Any]:
    """Wait for the real GTK FileChooser portal dialog and dismiss it with Escape."""
    win = wait_dialog(meta, timeout=timeout)
    try:
        runtime.swaymsg(meta, f"[con_id={win['id']}] focus")
    except Exception:
        pass
    ic = desk_input.InputClient(meta)
    time.sleep(0.1)
    ic.press("Escape")
    wait_dialog_closed(meta, timeout=3.0)
    return {"cancelled": True, "dialog_title": win.get("name", "")}
