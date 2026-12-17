"""Optional Wayland session services. A tray click only activates the window."""
import os
import sys
import secrets
import dbus
import dbus.service
from dbus.mainloop.glib import DBusGMainLoop
from gi.repository import GLib

DBusGMainLoop(set_as_default=True)
bus = dbus.SessionBus()
loop = GLib.MainLoop()
desktop = "org.freedesktop.portal.Desktop"
root = "/org/freedesktop/portal/desktop"
def portal(interface):
    obj = bus.get_object(desktop, root, introspect=False)
    return dbus.Interface(obj, interface)


shortcuts = "org.freedesktop.portal.GlobalShortcuts"
item = "org.kde.StatusNotifierItem"
watcher = "org.kde.StatusNotifierWatcher"


def request(method, args, options, callback):
    token = "v" + secrets.token_hex(12)
    sender = bus.get_unique_name()[1:].replace(".", "_")
    path = f"{root}/request/{sender}/{token}"

    def response(code, result):
        match.remove()
        callback(code, result)

    match = bus.add_signal_receiver(response, "Response", "org.freedesktop.portal.Request",
                                    bus_name=desktop, path=path)
    options["handle_token"] = token
    method(*args, dbus.Dictionary(options, signature="sv"))


def screenshot(code, result):
    if code == 0:
        print(result["uri"])
    loop.quit()


class Tray(dbus.service.Object):
    props = {"Category": "ApplicationStatus", "Id": "vesper", "Title": "Vesper",
             "Status": "Active", "IconName": "dev.vesper.Desktop", "ItemIsMenu": False,
             "Menu": dbus.ObjectPath("/NO_DBUSMENU")}

    @dbus.service.method(dbus.PROPERTIES_IFACE, in_signature="s", out_signature="a{sv}")
    def GetAll(self, interface):
        return self.props if interface == item else {}

    @dbus.service.method(dbus.PROPERTIES_IFACE, in_signature="ss", out_signature="v")
    def Get(self, interface, prop):
        return self.GetAll(interface)[prop]

    @dbus.service.method(item, in_signature="ii")
    def Activate(self, x, y):
        print("activate")

    @dbus.service.method(item, in_signature="ii")
    def SecondaryActivate(self, x, y):
        print("capture")


def register(owner):
    if owner:
        try:
            obj = bus.get_object(watcher, "/StatusNotifierWatcher", introspect=False)
            dbus.Interface(obj, watcher).RegisterStatusNotifierItem(dbus.String("/StatusNotifierItem"))
        except dbus.DBusException:
            pass


def created(code, result):
    if code:
        print("denied")
        return
    session = dbus.ObjectPath(result["session_handle"])

    def activated(handle, action, timestamp, options):
        if handle == session and action in ("capture", "screenshot"):
            print(action)

    bus.add_signal_receiver(activated, "Activated", shortcuts, bus_name=desktop, path=root)
    keys = dbus.Array([
        ("capture", {"description": "Quick Capture", "preferred_trigger": "CTRL+ALT+n"}),
        ("screenshot", {"description": "Screenshot to Chat", "preferred_trigger": "CTRL+ALT+s"}),
    ], signature="(sa{sv})")
    try:
        request(api.BindShortcuts, [session, keys, ""], {},
                lambda code, result: print("denied") if code else None)
    except dbus.DBusException:
        print("denied")


if sys.argv[1] == "screenshot":
    request(portal("org.freedesktop.portal.Screenshot").Screenshot,
            [""], {"interactive": True}, screenshot)
else:
    GLib.io_add_watch(0, GLib.IO_HUP | GLib.IO_ERR, lambda *_: loop.quit())
    tray = Tray(bus, "/StatusNotifierItem")
    watch = bus.watch_name_owner(watcher, register)
    if os.getenv("VESPER_GLOBAL_SHORTCUTS") == "1":
        try:
            api = portal(shortcuts)
            request(api.CreateSession, [], {"session_handle_token": "v" + secrets.token_hex(12)}, created)
        except dbus.DBusException:
            print("denied")
loop.run()
