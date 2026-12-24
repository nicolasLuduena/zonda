"""High-level input client talking to a desk's persistent desk-input Wayland daemon."""

from __future__ import annotations

import json
import pathlib
import socket
import time
from typing import Any

import runtime

MOD_ALIASES = {
    "ctrl": "Control_L",
    "control": "Control_L",
    "shift": "Shift_L",
    "alt": "Alt_L",
    "altgr": "ISO_Level3_Shift",
    "super": "Super_L",
    "meta": "Super_L",
}


class InputClient:
    def __init__(self, meta: dict[str, Any]) -> None:
        self.meta = meta
        self.sock_path = str(pathlib.Path(meta["rt"]) / "input.sock")
        self._extent_cache: tuple[int, int] | None = None

    def send(self, *lines: str) -> None:
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as s:
            s.settimeout(10.0)
            s.connect(self.sock_path)
            payload = "".join(line + "\n" for line in lines).encode("utf-8")
            s.sendall(payload)
            s.shutdown(socket.SHUT_WR)
            resp = b""
            while True:
                chunk = s.recv(4096)
                if not chunk:
                    break
                resp += chunk
        replies = resp.decode("utf-8", errors="replace").splitlines()
        for line, rep in zip(lines, replies):
            if not rep.startswith("OK"):
                raise RuntimeError(f"input '{line}' failed: {rep}")
        if len(replies) != len(lines):
            raise RuntimeError(
                f"input protocol short reply ({len(replies)}/{len(lines)}): {replies}"
            )

    def output_logical_size(self) -> tuple[int, int]:
        if self._extent_cache is not None:
            return self._extent_cache
        outs = json.loads(runtime.swaymsg(self.meta, "-t", "get_outputs"))
        if outs and "rect" in outs[0]:
            w = int(outs[0]["rect"]["width"])
            h = int(outs[0]["rect"]["height"])
            self._extent_cache = (w, h)
            return w, h
        w_s, h_s = self.meta["size"].split("x")
        scale = float(self.meta.get("scale", 1))
        self._extent_cache = (max(1, int(round(int(w_s) / scale))), max(1, int(round(int(h_s) / scale))))
        return self._extent_cache

    def layout(self, spec: str) -> None:
        lay, var = runtime._parse_layout(spec)
        # Apply full XKB keymap directly on the virtual keyboard device.
        self.send(f"layout {lay} {var or '-'} compose:ralt")
        # Also mirror layout to Sway's seat keyboard when no empty variant is required.
        try:
            runtime.swaymsg(self.meta, "input", "type:keyboard", "xkb_layout", lay)
            if var:
                runtime.swaymsg(self.meta, "input", "type:keyboard", "xkb_variant", var)
        except Exception:
            pass
        self.send("sync")

    def key_down(self, key: str) -> None:
        self.send(f"key_down {key}")

    def key_up(self, key: str) -> None:
        self.send(f"key_up {key}")

    def press(self, chord: str) -> None:
        parts = [p.strip() for p in chord.split("+") if p.strip()]
        if not parts:
            raise ValueError("empty key chord")
        if len(parts) == 1:
            self.send(f"key_tap {parts[0]}")
            return
        mods = [MOD_ALIASES.get(m.lower(), m) for m in parts[:-1]]
        key = parts[-1]
        cmds = [f"key_down {m}" for m in mods]
        cmds.append(f"key_tap {key}")
        cmds.extend(f"key_up {m}" for m in reversed(mods))
        self.send(*cmds)

    def hold(self, key: str, duration_s: float) -> None:
        self.key_down(key)
        try:
            time.sleep(duration_s)
        finally:
            self.key_up(key)

    def type_text(self, text: str) -> None:
        self.send(f"type_hex {text.encode('utf-8').hex()}")

    def move(self, x: float, y: float) -> None:
        ew, eh = self.output_logical_size()
        # Clamp absolute move to [0, extent-1], then apply relative overshoot if outside output.
        cx = max(0, min(ew - 1, int(round(x))))
        cy = max(0, min(eh - 1, int(round(y))))
        ox = x - cx
        oy = y - cy
        cmds = [f"ptr_abs {cx} {cy} {ew} {eh}"]
        if abs(ox) > 0.5 or abs(oy) > 0.5:
            cmds.append(f"ptr_rel {ox:.2f} {oy:.2f}")
        self.send(*cmds)

    def move_rel(self, dx: float, dy: float) -> None:
        self.send(f"ptr_rel {dx:.2f} {dy:.2f}")

    def button_down(self, button: str = "left") -> None:
        self.send(f"ptr_btn {button} 1")

    def button_up(self, button: str = "left") -> None:
        self.send(f"ptr_btn {button} 0")

    def click(
        self,
        x: float,
        y: float,
        *,
        button: str = "left",
        mods: list[str] | None = None,
        count: int = 1,
    ) -> None:
        self.move(x, y)
        held = [MOD_ALIASES.get(m.lower(), m) for m in (mods or [])]
        for m in held:
            self.key_down(m)
        try:
            for i in range(count):
                if i > 0:
                    time.sleep(0.05)
                self.button_down(button)
                time.sleep(0.015)
                self.button_up(button)
        finally:
            for m in reversed(held):
                self.key_up(m)

    def drag(
        self,
        x1: float,
        y1: float,
        x2: float,
        y2: float,
        *,
        button: str = "left",
        steps: int = 16,
        mods: list[str] | None = None,
    ) -> None:
        self.move(x1, y1)
        held = [MOD_ALIASES.get(m.lower(), m) for m in (mods or [])]
        for m in held:
            self.key_down(m)
        self.button_down(button)
        try:
            steps = max(1, steps)
            for i in range(1, steps + 1):
                t = i / steps
                nx = x1 + (x2 - x1) * t
                ny = y1 + (y2 - y1) * t
                self.move(nx, ny)
                time.sleep(0.01)
        finally:
            self.button_up(button)
            for m in reversed(held):
                self.key_up(m)

    def scroll(
        self,
        direction: str,
        amount: float,
        *,
        smooth: bool = False,
        mods: list[str] | None = None,
        steps: int = 8,
    ) -> None:
        d = direction.lower()
        if d in ("up", "down"):
            axis = "vert"
            sign = -1 if d == "up" else 1
        elif d in ("left", "right"):
            axis = "horiz"
            sign = -1 if d == "left" else 1
        else:
            raise ValueError(f"invalid scroll direction: {direction}")

        held = [MOD_ALIASES.get(m.lower(), m) for m in (mods or [])]
        for m in held:
            self.key_down(m)
        try:
            if smooth:
                n = max(1, steps)
                per = (sign * amount) / n
                for i in range(n):
                    stop = 1 if i == n - 1 else 0
                    self.send(f"ptr_smooth {axis} {per:.3f} {stop}")
                    time.sleep(0.01)
            else:
                notches = max(1, int(round(abs(amount))))
                for _ in range(notches):
                    self.send(f"ptr_wheel {axis} {sign} {sign * 15.0:.2f}")
                    time.sleep(0.015)
        finally:
            for m in reversed(held):
                self.key_up(m)
