#!/usr/bin/env python3
"""Exercise a one-shot capture and GNOME's native consent and sharing UI."""

from contextlib import closing
from io import BytesIO
import json
import os
from pathlib import Path
import re
import shutil
import sqlite3
import subprocess
import sys
import time

import gi

gi.require_version("Atspi", "2.0")
from gi.repository import Atspi, Gio, GLib

CONTROL = "Capture via Wayland ScreenCast"
CHOOSER = "Share Screen"
INDICATOR = "Stop Screen Sharing"
FIXTURE = "Shotbeam Wayland fixture"
SIZE = (1280, 900)
COLORS = [(255, 255, 0), (0, 255, 255), (255, 0, 255), (0, 0, 0)]


def fixture():
    # Same two-by-two GTK source as scripts/smoke-wayland.sh.
    gi.require_version("Gtk", "3.0")
    from gi.repository import Gtk

    shift = 0

    def draw(widget, cr):
        width, height = widget.get_allocated_width(), widget.get_allocated_height()
        split = height // 2 + shift
        for (x, y, h), rgb in zip(
            [(0, 0, split), (width // 2, 0, split),
             (0, split, height - split), (width // 2, split, height - split)],
            COLORS,
        ):
            cr.set_source_rgb(*(channel / 255 for channel in rgb))
            cr.rectangle(x, y, width // 2, h)
            cr.fill()

    def repaint():
        nonlocal shift
        shift = 1 - shift
        area.queue_draw()
        return GLib.SOURCE_CONTINUE

    window = Gtk.Window(title=FIXTURE, decorated=False)
    window.set_keep_above(True)
    area = Gtk.DrawingArea()
    area.set_size_request(256, 160)
    area.connect("draw", draw)
    window.add(area)
    window.connect("destroy", Gtk.main_quit)
    window.maximize()
    window.show_all()
    GLib.timeout_add(500, repaint)
    Gtk.main()


def wait_for(label, predicate, seconds=12):
    deadline = time.monotonic() + seconds
    last_error = None
    while time.monotonic() < deadline:
        try:
            if result := predicate():
                return result
        except GLib.Error as error:
            last_error = error
        time.sleep(0.1)
    raise RuntimeError(f"Timed out waiting for {label}") from last_error


def children(node):
    for index in range(node.get_child_count()):
        child = node.get_child_at_index(index)
        if child is not None:
            yield child


def descendants(root):
    if root is not None:
        yield root
        for child in children(root):
            yield from descendants(child)


def application(pid):
    for app in children(Atspi.get_desktop(0)):
        if app.get_process_id() == pid:
            app.clear_cache()
            return app
    return None


def has_state(node, state):
    return node.get_state_set().contains(state)


def window(pid, title):
    if (app := application(pid)) is not None:
        for node in children(app):
            if node.get_name() == title and has_state(node, Atspi.StateType.SHOWING):
                return node
    return None


def button(root, label, enabled=True):
    for node in descendants(root):
        if (node.get_role() == Atspi.Role.PUSH_BUTTON and node.get_name() == label
                and has_state(node, Atspi.StateType.ENABLED) == enabled):
            return node
    return None


def activate(node):
    action = node.get_action_iface()
    if action is None or action.get_n_actions() != 1 or not action.do_action(0):
        raise RuntimeError(f"Could not activate {node.get_name()!r} through AT-SPI")


def virtual_monitor(shell_pid):
    bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
    owner_pid, = bus.call_sync(
        "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus",
        "GetConnectionUnixProcessID", GLib.Variant("(s)", ("org.gnome.Mutter.DisplayConfig",)),
        None, Gio.DBusCallFlags.NONE, 2000, None,
    ).unpack()
    if owner_pid != shell_pid:
        raise RuntimeError("The display inventory is not owned by the launched GNOME Shell")
    _, monitors, logical, _ = bus.call_sync(
        "org.gnome.Mutter.DisplayConfig", "/org/gnome/Mutter/DisplayConfig",
        "org.gnome.Mutter.DisplayConfig", "GetCurrentState", None, None,
        Gio.DBusCallFlags.NONE, 2000, None,
    ).unpack()
    if len(monitors) != 1 or len(logical) != 1:
        raise RuntimeError("Expected exactly one private virtual monitor")
    identity, modes, properties = monitors[0]
    connector, vendor, product, serial = identity
    current = [(mode[1], mode[2]) for mode in modes if mode[-1].get("is-current")]
    if (vendor, product, serial) != ("MetaVendor", "MetaVirtualMonitor", "0x00") or current != [SIZE]:
        raise RuntimeError(f"Unexpected monitor identity or mode: {identity!r}, {current!r}")
    label = properties.get("display-name", connector)
    return connector, label


def selected_monitor(dialog, label):
    toggles = [node for node in descendants(dialog) if node.get_role() == Atspi.Role.TOGGLE_BUTTON
               and has_state(node, Atspi.StateType.SHOWING)]
    monitors = [node for node in toggles if node.get_name() == label]
    if len(monitors) > 1:
        raise RuntimeError(f"Ambiguous native monitor control for {label!r}")
    if monitors and has_state(monitors[0], Atspi.StateType.PRESSED):
        return monitors[0]
    return None


def report_chooser(dialog, logs):
    with (logs / "chooser-atspi.log").open("w", encoding="utf-8") as report:
        for node in descendants(dialog):
            action = node.get_action_iface()
            states = [state.value_nick for state in node.get_state_set().get_states()]
            print(node.get_role_name(), repr(node.get_name()), states,
                  action.get_n_actions() if action else 0, file=report)


def indicator_state(shell_pid):
    shell = application(shell_pid)
    if shell is None or shell.get_child_count() == 0:
        raise RuntimeError("GNOME Shell's AT-SPI tree is unavailable")
    matches = [node for node in descendants(shell) if node.get_name() == INDICATOR
               and node.get_role() == Atspi.Role.PUSH_BUTTON]
    if len(matches) > 1:
        raise RuntimeError("Multiple GNOME Shell sharing indicators")
    if not matches:
        return "absent from the Shell AT-SPI tree"
    matches[0].clear_cache()
    if has_state(matches[0], Atspi.StateType.SHOWING):
        return "SHOWING"
    return "present without SHOWING"


def library_rows(profile):
    database = profile / "library.sqlite3"
    with closing(sqlite3.connect(database.as_uri() + "?mode=ro", uri=True)) as conn:
        return conn.execute("SELECT id, width, height, byte_len FROM captures").fetchall()


def color_box(image, color):
    from PIL import Image, ImageChops

    target = Image.new("RGB", image.size, color)
    red, green, blue = ImageChops.difference(image, target).split()
    difference = ImageChops.lighter(ImageChops.lighter(red, green), blue)
    return difference.point([255] + [0] * 255).getbbox()


def verify_png(profile, logs):
    from PIL import Image

    rows = library_rows(profile)
    if len(rows) != 1:
        raise RuntimeError(f"Expected one stored capture after Share, found {len(rows)}")
    capture_id, width, height, byte_len = rows[0]
    if not re.fullmatch(r"[0-9a-f-]{36}", capture_id) or (width, height) != SIZE:
        raise RuntimeError(f"Unexpected stored capture metadata: {width}×{height}, id {capture_id!r}")
    image_dir = profile / "images"
    path = image_dir / f"capture-{capture_id}.png"
    if set(image_dir.iterdir()) != {path} or path.stat().st_size != byte_len:
        raise RuntimeError("Stored PNG does not match Shotbeam's capture row")
    with Image.open(path, formats=["PNG"]) as image:
        if image.mode != "RGB" or image.size != SIZE or "srgb" not in image.info:
            raise RuntimeError(f"Unexpected PNG metadata: {image.mode}, {image.size}, {image.info.keys()}")
        image.verify()
    # The portal can change window placement when it opens its chooser.
    # Locate the three bright fixture blocks in the saved monitor image.
    with Image.open(path, formats=["PNG"]) as image:
        boxes = [color_box(image, color) for color in COLORS[:3]]
        pixels = []
        if all(box is not None for box in boxes):
            yellow, cyan, magenta = boxes
            left = (yellow[0] + yellow[2]) // 2
            right = (cyan[0] + cyan[2]) // 2
            top = (yellow[1] + yellow[3]) // 2
            bottom = (magenta[1] + magenta[3]) // 2
            if right - left >= 100 and bottom - top >= 40:
                pixels = [image.getpixel((x, y)) for y in (top, bottom) for x in (left, right)]
    if pixels != COLORS:
        shutil.copyfile(path, logs / "unexpected-fixture.png")
        raise RuntimeError(f"Wrong fixture pixels: {pixels!r}, expected {COLORS!r}. Block bounds: {boxes!r}")
    shutil.copyfile(path, logs / "verified-fixture.png")
    print(f"Saved PNG verified: {width}×{height}, RGB/sRGB and all four fixture pixels {pixels}", flush=True)
    return path


def receive_wayland_png():
    gi.require_version("Gtk", "3.0")
    gi.require_version("Gdk", "3.0")
    from gi.repository import Gdk, Gtk

    if os.environ.get("DISPLAY") or Gdk.Display.get_default().__gtype__.name != "GdkWaylandDisplay":
        raise RuntimeError("Expected a native Wayland clipboard receiver")
    target = Gdk.Atom.intern("image/png", False)
    clipboard = Gtk.Clipboard.get(Gdk.Atom.intern("CLIPBOARD", False))
    output = None

    def focused(_window, _event):
        GLib.timeout_add(200, request)
        return False

    def request():
        nonlocal output
        selection = clipboard.wait_for_contents(target)
        if selection is None or selection.get_length() <= 0:
            return GLib.SOURCE_CONTINUE
        output = selection.get_data()
        Gtk.main_quit()
        return GLib.SOURCE_REMOVE

    receiver = Gtk.Window(title="Shotbeam clipboard receiver")
    receiver.set_default_size(320, 120)
    receiver.connect("focus-in-event", focused)
    receiver.show_all()
    receiver.present()
    Gtk.main()
    sys.stdout.buffer.write(output)


def shell_clipboard_state(pid=None, title=None):
    directory = Path(os.environ["SHOTBEAM_FOCUS_DIR"])
    request = directory / "request"
    response = directory / "response"
    response.unlink(missing_ok=True)
    pending = directory / "pending"
    command = {"pid": pid, "title": title} if pid is not None else {}
    pending.write_text(json.dumps(command), encoding="utf-8")
    pending.replace(request)
    wait_for("private GNOME Shell focus response", response.is_file, 3)
    result = json.loads(response.read_text(encoding="utf-8"))
    if "error" in result or not result.get("keyboard"):
        raise RuntimeError(f"GNOME Shell clipboard automation failed: {result}")
    return result


def verify_clipboard(app, app_pid, capture_png, backend, logs):
    from PIL import Image

    def read_x11(target):
        return subprocess.run(
            ["xclip", "-selection", "clipboard", "-out", "-target", target],
            capture_output=True, timeout=3,
        )

    def offers_png():
        targets = read_x11("TARGETS")
        return targets.returncode == 0 and b"image/png" in targets.stdout.splitlines()

    def read_wayland():
        with subprocess.Popen([sys.executable, "-I", __file__, "receive-png"],
                              stdout=subprocess.PIPE) as receiver:
            try:
                wait_for("focus in the Wayland clipboard receiver", lambda: (
                    shell_clipboard_state(receiver.pid, "Shotbeam clipboard receiver")["focused"]
                ))
                png, _ = receiver.communicate(timeout=10)
                if receiver.returncode:
                    raise RuntimeError(f"Clipboard receiver exited with {receiver.returncode}")
                return png
            finally:
                if receiver.poll() is None:
                    receiver.kill()

    copy = wait_for("Shotbeam's Copy image button", lambda: button(app(), "Copy image"))
    try:
        state = wait_for("focus in Shotbeam's main window", lambda: (
            current if (current := shell_clipboard_state(app_pid, "Shotbeam"))["focused"] else None
        ))
    except RuntimeError:
        print(f"Shell window state for Shotbeam PID {app_pid}: {shell_clipboard_state()}", flush=True)
        raise
    if state["png"] or (backend == "xwayland" and offers_png()):
        raise RuntimeError("Private clipboard already offered image/png before Copy image")
    with (logs / "shotbeam.log").open("rb") as trace:
        trace.seek(0, os.SEEK_END)
        start = trace.tell()

        def accepted_png():
            trace.seek(start)
            events = trace.read()
            return re.search(rb'wl_data_offer#\d+\.offer\("image/png"\)', events) is not None

        activate(copy)
        wait_for("Wayland to return an image/png selection offer to Shotbeam", accepted_png)
    if backend == "wayland":
        png = read_wayland()
        if not png:
            raise RuntimeError("The focused Wayland receiver found no image/png after Copy image")
    else:
        wait_for("Copy image to offer image/png on the private clipboard", offers_png)
        selection = read_x11("image/png")
        selection.check_returncode()
        png = selection.stdout
    with (Image.open(BytesIO(png), formats=["PNG"]) as actual,
          Image.open(capture_png, formats=["PNG"]) as expected):
        if actual.size != expected.size:
            raise RuntimeError(f"Clipboard PNG size {actual.size} differs from capture {expected.size}")
        if actual.convert("RGBA").tobytes() != expected.convert("RGBA").tobytes():
            raise RuntimeError("Clipboard PNG pixels differ from the verified synthetic capture")
    print(f"Clipboard PNG verified after Copy image: {SIZE[0]}x{SIZE[1]}, all RGBA pixels match", flush=True)


def drive(app_pid, portal_pid, shell_pid, logs, backend):
    if Atspi.init() != 0:
        raise RuntimeError("Could not connect to the private accessibility bus")
    Atspi.set_timeout(800, 1500)
    profile = Path(os.environ["XDG_DATA_HOME"]) / "app.shotbeam.desktop" / "shotbeam-storage"
    app = lambda: window(app_pid, "Shotbeam")
    chooser = lambda: window(portal_pid, CHOOSER)
    capture = lambda: button(app(), CONTROL)
    observed_indicator = lambda: indicator_state(shell_pid)

    connector, label = virtual_monitor(shell_pid)
    print(f"Verified single virtual output {connector!r} named {label!r} at {SIZE}", flush=True)
    control = wait_for("enabled Shotbeam ScreenCast control", capture, 30)
    with (logs / "fixture.log").open("w", encoding="utf-8") as fixture_log:
        process = subprocess.Popen([sys.executable, "-I", __file__, "fixture"],
                                   stdout=fixture_log, stderr=subprocess.STDOUT)
        try:
            capture_png = check_capture(control, capture, chooser, observed_indicator, profile, logs,
                                        shell_pid, portal_pid, process.pid, connector, label)
        finally:
            process.terminate()
            process.wait(timeout=5)
    verify_clipboard(app, app_pid, capture_png, backend, logs)


def check_capture(control, capture, chooser, observed_indicator, profile, logs,
                  shell_pid, portal_pid, fixture_pid, connector, label):
    def fixture_ready():
        node = window(fixture_pid, FIXTURE)
        if node is not None:
            bounds = node.get_component_iface().get_extents(Atspi.CoordType.WINDOW)
            return bounds.width == SIZE[0] and bounds.height >= SIZE[1] - 64
        return False

    wait_for("maximized synthetic GTK fixture from its launched PID", fixture_ready)
    wait_for("GNOME Shell application on AT-SPI", lambda: application(shell_pid))
    before = observed_indicator()
    print(f"Before capture, Shell PID {shell_pid}, {INDICATOR}: {before}", flush=True)
    if before == "SHOWING" or chooser() is not None:
        raise RuntimeError("Unexpected sharing UI before starting Shotbeam capture")
    if library_rows(profile) or any((profile / "images").iterdir()):
        raise RuntimeError("Expected an empty private Shotbeam library")

    activate(control)
    dialog = wait_for("native Share Screen dialog from the launched GNOME portal PID", chooser)
    try:
        def share_if_verified():
            native_dialog = chooser()
            if selected_monitor(native_dialog, label) is None:
                return None
            # GTK4 exposes SENSITIVE here; Shotbeam's WebKit control uses ENABLED.
            buttons = [node for node in descendants(native_dialog)
                       if node.get_role() == Atspi.Role.PUSH_BUTTON and node.get_name() == "Share"
                       and has_state(node, Atspi.StateType.SENSITIVE)
                       and has_state(node, Atspi.StateType.SHOWING)]
            if len(buttons) > 1:
                raise RuntimeError("Multiple actionable Share buttons in the native chooser")
            return buttons[0] if buttons else None

        share = wait_for("pressed virtual monitor toggle and visible enabled Share", share_if_verified)
        if (virtual_monitor(shell_pid) != (connector, label) or window(fixture_pid, FIXTURE) is None
                or observed_indicator() == "SHOWING"):
            raise RuntimeError("Synthetic source or pre-consent indicator changed")
        print(f"Verified selected virtual output {connector!r} ({label!r}) in native chooser PID {portal_pid}. "
              f"The synthetic GTK fixture is PID {fixture_pid}. Activating Share.", flush=True)
        activate(share)
    except Exception:
        try:
            report_chooser(chooser() or dialog, logs)
        except GLib.Error as error:
            print(f"Could not log the chooser tree: {error}", flush=True)
        raise

    try:
        wait_for("Shell's Stop Screen Sharing button showing after Share",
                 lambda: observed_indicator() == "SHOWING", 10)
        print(f"After Share, Shell PID {shell_pid}, {INDICATOR}: SHOWING", flush=True)
        after = wait_for("Shell's sharing indicator to hide", lambda: (
            state if (state := observed_indicator()) != "SHOWING" else None
        ), 65)
        print(f"After sharing, Shell PID {shell_pid}, {INDICATOR}: {after}", flush=True)
        indicator_ok = True
    except RuntimeError as error:
        print(f"Indicator observation incomplete: {error}", flush=True)
        indicator_ok = False

    wait_for("native chooser to close", lambda: chooser() is None)
    wait_for("Shotbeam capture control to re-enable", capture, 65)
    capture_png = verify_png(profile, logs)
    if not indicator_ok:
        raise RuntimeError("Fixture saved, but the full Shell indicator transition was not observed")
    return capture_png


if __name__ == "__main__":
    if sys.argv[1:] == ["fixture"]:
        fixture()
    elif sys.argv[1:] == ["receive-png"]:
        receive_wayland_png()
    else:
        drive(*(int(arg) for arg in sys.argv[1:4]), Path(sys.argv[4]), sys.argv[5])
