#!/usr/bin/env python3
"""Private fake XDG Desktop Portal for testing blood/vendor/blood/pkg/ui/linux/dialog_linux.c.

Runs only on a private dbus-daemon (DBUS_SESSION_BUS_ADDRESS); never touches a user's live
session. Implements org.freedesktop.portal.{FileChooser,OpenURI,Request} plus a test control
interface org.zonda.FakePortalControl to program answers and inspect every received request.
"""
import json
import os
import sys

import dbus
import dbus.mainloop.glib
import dbus.service
from gi.repository import GLib

PORTAL_BUS = "org.freedesktop.portal.Desktop"
PORTAL_PATH = "/org/freedesktop/portal/desktop"
IFACE_CHOOSER = "org.freedesktop.portal.FileChooser"
IFACE_OPEN_URI = "org.freedesktop.portal.OpenURI"
IFACE_REQUEST = "org.freedesktop.portal.Request"
IFACE_CTRL = "org.zonda.FakePortalControl"
CTRL_PATH = "/org/zonda/FakePortalControl"


def to_py(val):
    if isinstance(val, dbus.Boolean):
        return bool(val)
    if isinstance(val, (dbus.Int16, dbus.Int32, dbus.Int64, dbus.UInt16, dbus.UInt32, dbus.UInt64, dbus.Byte)):
        return int(val)
    if isinstance(val, dbus.String):
        return str(val)
    if isinstance(val, dbus.Array):
        if val.signature == "y":
            return bytes(int(b) for b in val).decode("utf-8", errors="replace")
        return [to_py(x) for x in val]
    if isinstance(val, dbus.Struct):
        return [to_py(x) for x in val]
    if isinstance(val, dbus.Dictionary):
        return {str(k): to_py(v) for k, v in val.items()}
    return val


def sender_path_part(sender):
    return sender.lstrip(":").replace(".", "_")


class FakeRequest(dbus.service.Object):
    def __init__(self, bus, path, portal):
        super().__init__(bus, path)
        self.path = path
        self.portal = portal
        self.closed = False
        self.emitted = False

    @dbus.service.method(IFACE_REQUEST, in_signature="", out_signature="")
    def Close(self):
        self.closed = True
        self.portal.closed_count += 1
        self.portal.last_closed_path = self.path

    @dbus.service.signal(IFACE_REQUEST, signature="ua{sv}")
    def Response(self, response, results):
        pass

    def send_response(self, response, results):
        if self.emitted:
            return
        self.emitted = True
        self.Response(dbus.UInt32(response), results)


class FakePortal(dbus.service.Object):
    def __init__(self, bus, loop):
        super().__init__(bus, PORTAL_PATH)
        self.bus = bus
        self.loop = loop
        self.scenario = {"response": 0, "uris": ["file:///tmp/default.mp4"]}
        self.requests = {}
        self.pending_delayed = []
        self.last_request = {}
        self.request_count = 0
        self.closed_count = 0
        self.last_closed_path = ""
        self.seq = 0

    def _make_request_path(self, sender, options):
        self.seq += 1
        token = str(options.get("handle_token", f"t{self.seq}"))
        if self.scenario.get("request_path_override"):
            return str(self.scenario["request_path_override"])
        if self.scenario.get("oversized_request_path"):
            return f"/org/freedesktop/portal/desktop/request/{sender_path_part(sender)}/{'a' * 260}_{self.seq}"
        if self.scenario.get("custom_request_path"):
            return f"/org/freedesktop/portal/desktop/request/{sender_path_part(sender)}/alt_{self.seq}"
        return f"/org/freedesktop/portal/desktop/request/{sender_path_part(sender)}/{token}"

    def _build_results(self, sc):
        results = dbus.Dictionary({}, signature="sv")
        if sc.get("omit_uris"):
            return results
        if sc.get("wrong_uri_type"):
            results["uris"] = dbus.String("file:///tmp/wrong_type.mp4")
            return results
        if sc.get("oversized_count"):
            n = int(sc["oversized_count"])
            uris = [f"file:///tmp/file_{i}.mp4" for i in range(n)]
            results["uris"] = dbus.Array([dbus.String(u) for u in uris], signature="s")
            return results
        if sc.get("oversized_bytes"):
            # Many moderately long valid paths totaling > 16 MiB
            chunk = "a" * 8000
            uris = [f"file:///tmp/{i:04d}_{chunk}.mp4" for i in range(2200)]
            results["uris"] = dbus.Array([dbus.String(u) for u in uris], signature="s")
            return results
        uris = sc.get("uris", [])
        results["uris"] = dbus.Array([dbus.String(u) for u in uris], signature="s")
        return results

    def _schedule_chooser_response(self, req, sc):
        if sc.get("silent"):
            return
        if sc.get("wait_for_trigger"):
            self.pending_delayed.append((req, sc))
            return
        delay_ms = int(sc.get("delay_ms", 0))
        response = int(sc.get("response", 0))
        results = self._build_results(sc)

        def emit():
            req.send_response(response, results)
            return False

        GLib.timeout_add(max(delay_ms, 1), emit)

    def _handle_chooser(self, method, parent_window, title, options, sender):
        self.request_count += 1
        sc = dict(self.scenario)
        self.last_request = {
            "method": method,
            "parent_window": str(parent_window),
            "title": str(title),
            "options": to_py(options),
            "request_count": self.request_count,
        }
        if sc.get("dbus_error"):
            raise dbus.exceptions.DBusException(
                sc.get("dbus_error_msg", "injected portal error"),
                name=str(sc["dbus_error"]),
            )
        req_path = self._make_request_path(sender, options)
        old = self.requests.pop(req_path, None)
        if old is not None:
            old.remove_from_connection()
        req = FakeRequest(self.bus, req_path, self)
        self.requests[req_path] = req
        self._schedule_chooser_response(req, sc)
        return dbus.ObjectPath(req_path)

    @dbus.service.method(
        IFACE_CHOOSER,
        in_signature="ssa{sv}",
        out_signature="o",
        sender_keyword="sender",
    )
    def OpenFile(self, parent_window, title, options, sender=None):
        return self._handle_chooser("OpenFile", parent_window, title, options, sender)

    @dbus.service.method(
        IFACE_CHOOSER,
        in_signature="ssa{sv}",
        out_signature="o",
        sender_keyword="sender",
    )
    def SaveFile(self, parent_window, title, options, sender=None):
        return self._handle_chooser("SaveFile", parent_window, title, options, sender)

    @dbus.service.method(
        IFACE_OPEN_URI,
        in_signature="ssa{sv}",
        out_signature="o",
        sender_keyword="sender",
    )
    def OpenURI(self, parent_window, uri, options, sender=None):
        self.request_count += 1
        sc = dict(self.scenario)
        self.last_request = {
            "method": "OpenURI",
            "parent_window": str(parent_window),
            "uri": str(uri),
            "options": to_py(options),
            "request_count": self.request_count,
        }
        if sc.get("dbus_error"):
            raise dbus.exceptions.DBusException(
                sc.get("dbus_error_msg", "injected OpenURI error"),
                name=str(sc["dbus_error"]),
            )
        req_path = self._make_request_path(sender, options)
        return dbus.ObjectPath(req_path)

    @dbus.service.method(
        IFACE_OPEN_URI,
        in_signature="sha{sv}",
        out_signature="o",
        sender_keyword="sender",
    )
    def OpenDirectory(self, parent_window, fd, options, sender=None):
        self.request_count += 1
        sc = dict(self.scenario)
        raw_fd = fd.take()
        try:
            fd_path = os.readlink(f"/proc/self/fd/{raw_fd}")
        finally:
            os.close(raw_fd)
        self.last_request = {
            "method": "OpenDirectory",
            "parent_window": str(parent_window),
            "fd_path": fd_path,
            "options": to_py(options),
            "request_count": self.request_count,
        }
        if sc.get("dbus_error"):
            raise dbus.exceptions.DBusException(
                sc.get("dbus_error_msg", "injected OpenDirectory error"),
                name=str(sc["dbus_error"]),
            )
        req_path = self._make_request_path(sender, options)
        return dbus.ObjectPath(req_path)


class Control(dbus.service.Object):
    def __init__(self, bus, portal, loop):
        super().__init__(bus, CTRL_PATH)
        self.portal = portal
        self.loop = loop

    @dbus.service.method(IFACE_CTRL, in_signature="s", out_signature="")
    def SetScenario(self, payload):
        self.portal.scenario = json.loads(str(payload))

    @dbus.service.method(IFACE_CTRL, in_signature="", out_signature="s")
    def LastRequest(self):
        data = dict(self.portal.last_request)
        data["request_count"] = self.portal.request_count
        data["closed_count"] = self.portal.closed_count
        data["last_closed_path"] = self.portal.last_closed_path
        return json.dumps(data)

    @dbus.service.method(IFACE_CTRL, in_signature="", out_signature="i")
    def TriggerDelayed(self):
        n = 0
        pending = list(self.portal.pending_delayed)
        self.portal.pending_delayed.clear()
        for req, sc in pending:
            response = int(sc.get("response", 0))
            results = self.portal._build_results(sc)
            req.send_response(response, results)
            n += 1
        return n

    @dbus.service.method(IFACE_CTRL, in_signature="", out_signature="")
    def Reset(self):
        self.portal.last_request = {}
        self.portal.request_count = 0
        self.portal.closed_count = 0
        self.portal.last_closed_path = ""
        self.portal.pending_delayed.clear()

    @dbus.service.method(IFACE_CTRL, in_signature="", out_signature="")
    def Quit(self):
        GLib.idle_add(self.loop.quit)


def main():
    if "DBUS_SESSION_BUS_ADDRESS" not in os.environ:
        sys.stderr.write("fake_portal.py: DBUS_SESSION_BUS_ADDRESS must be set to a private daemon\n")
        return 2
    dbus.mainloop.glib.DBusGMainLoop(set_as_default=True)
    bus = dbus.SessionBus()
    loop = GLib.MainLoop()
    _bus_name = dbus.service.BusName(PORTAL_BUS, bus, do_not_queue=True)
    _ctrl_name = dbus.service.BusName(IFACE_CTRL, bus, do_not_queue=True)
    portal = FakePortal(bus, loop)
    _ctrl = Control(bus, portal, loop)
    sys.stdout.write("READY\n")
    sys.stdout.flush()
    loop.run()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
