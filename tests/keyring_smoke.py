# Copyright (C) 2026 Pursi Media Oy
# SPDX-License-Identifier: AGPL-3.0-only
"""Check on Linux that SIECode keeps API keys in the desktop's keyring. A stand-in for the keyring
runs on a bus of its own, so the user's own keys are not touched. Needs dbus-run-session and PyGObject."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile

SECRET = "org.freedesktop.Secret"
INTERFACES = f"""<node>
<interface name="{SECRET}.Service">
 <method name="OpenSession"><arg direction="in" type="s"/><arg direction="in" type="v"/><arg direction="out" type="v"/><arg direction="out" type="o"/></method>
 <method name="SearchItems"><arg direction="in" type="a{{ss}}"/><arg direction="out" type="ao"/><arg direction="out" type="ao"/></method>
 <method name="Unlock"><arg direction="in" type="ao"/><arg direction="out" type="ao"/><arg direction="out" type="o"/></method>
 <method name="GetSecrets"><arg direction="in" type="ao"/><arg direction="in" type="o"/><arg direction="out" type="a{{o(oayays)}}"/></method>
 <method name="ReadAlias"><arg direction="in" type="s"/><arg direction="out" type="o"/></method>
 <method name="CreateCollection"><arg direction="in" type="a{{sv}}"/><arg direction="in" type="s"/><arg direction="out" type="o"/><arg direction="out" type="o"/></method>
</interface>
<interface name="{SECRET}.Collection">
 <method name="CreateItem"><arg direction="in" type="a{{sv}}"/><arg direction="in" type="(oayays)"/><arg direction="in" type="b"/><arg direction="out" type="o"/><arg direction="out" type="o"/></method>
</interface>
<interface name="{SECRET}.Item"><method name="Delete"><arg direction="out" type="o"/></method></interface>
<interface name="{SECRET}.Prompt">
 <method name="Prompt"><arg direction="in" type="s"/></method>
 <signal name="Completed"><arg type="b"/><arg type="v"/></signal>
</interface></node>"""


def keyring(lock):
    """Answer as a keyring does: unused at first, and its first question is closed by the user."""
    from gi.repository import Gio, GLib

    interfaces = {info.name: info for info in Gio.DBusNodeInfo.new_for_xml(INTERFACES).interfaces}
    items, prompts = {}, []
    state = {"exists": False, "locked": False}
    collection = "/org/freedesktop/secrets/collection/one"

    def offer(connection, path, name):
        connection.register_object(path, interfaces[f"{SECRET}.{name}"], called, None, None)

    def ask(connection, act):
        path = f"/org/freedesktop/secrets/prompt/p{len(prompts)}"
        prompts.append(act)
        offer(connection, path, "Prompt")
        return path

    def create():
        state["exists"] = True
        return GLib.Variant("o", collection)

    def unlock():
        state["locked"] = False
        return GLib.Variant("ao", [collection])

    def called(connection, sender, path, interface, method, given, answer):
        if lock.exists():
            lock.unlink()
            state["locked"] = True
        given, result = given.unpack(), None
        if method == "OpenSession":
            assert given[0] == "plain"
            result = GLib.Variant("(vo)", (GLib.Variant("s", ""), "/session"))
        elif method == "SearchItems":
            found = [item for item, (about, _) in items.items() if given[0].items() <= about.items()]
            result = GLib.Variant("(aoao)", ([], found) if state["locked"] else (found, []))
        elif method == "Unlock":
            if state["locked"]:
                result = GLib.Variant("(aoo)", ([], ask(connection, unlock)))
            else:
                result = GLib.Variant("(aoo)", (given[0], "/"))
        elif method == "GetSecrets":
            assert not state["locked"] and given[1] == "/session"
            secrets = {item: ("/session", b"", items[item][1], "text/plain") for item in given[0]}
            result = GLib.Variant("(a{o(oayays)})", (secrets,))
        elif method == "ReadAlias":
            result = GLib.Variant("(o)", (collection if state["exists"] else "/",))
        elif method == "CreateCollection":
            result = GLib.Variant("(oo)", ("/", ask(connection, create)))
        elif method == "CreateItem":
            assert not state["locked"] and path == collection and given[2]
            about = given[0][f"{SECRET}.Item.Attributes"]
            same = [item for item, (known, _) in items.items() if known == about]
            item = same[0] if same else f"{collection}/i{len(items)}"
            items[item] = (about, bytes(given[1][2]))
            if not same:
                offer(connection, item, "Item")
            result = GLib.Variant("(oo)", (item, "/"))
        elif method == "Delete":
            del items[path]
            result = GLib.Variant("(o)", ("/",))
        elif method == "Prompt":
            number = int(path.rsplit("p", 1)[1])
            refused = number == 0
            value = GLib.Variant("s", "") if refused else prompts[number]()
            signal = GLib.Variant("(bv)", (refused, value))
            connection.emit_signal(None, path, f"{SECRET}.Prompt", "Completed", signal)
        answer.return_value(result)

    bus = Gio.bus_get_sync(Gio.BusType.SESSION)
    offer(bus, "/org/freedesktop/secrets", "Service")
    offer(bus, collection, "Collection")
    Gio.bus_own_name_on_connection(bus, "org.freedesktop.secrets", 0, lambda *_: print("ready", flush=True), None)
    GLib.MainLoop().run()


if sys.argv[1:2] == ["keyring"]:
    keyring(Path(sys.argv[2]))
elif sys.argv[1:] == ["inside"]:
    with tempfile.TemporaryDirectory() as folder:
        lock = Path(folder) / "lock"
        served = subprocess.Popen([sys.executable, __file__, "keyring", str(lock)], stdout=subprocess.PIPE, text=True)
        try:
            assert served.stdout.readline() == "ready\n"
            test = "platform::unix::credentials::tests::a_key_belongs"
            env = dict(os.environ, SIECODE_TEST_LOCK=str(lock))
            sys.exit(subprocess.run(["cargo", "test", "--locked", "--quiet", test, "--", "--ignored"], env=env).returncode)
        finally:
            served.terminate()
            served.wait()
else:
    sys.exit(subprocess.run(["dbus-run-session", "--", sys.executable, __file__, "inside"], timeout=100).returncode)
