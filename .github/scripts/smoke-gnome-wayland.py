#!/usr/bin/env python3
"""Exercise a one-shot capture and GNOME's native consent and sharing UI."""

from contextlib import closing
import os
from pathlib import Path
import re
import shutil
import sqlite3
import sys
import time

import gi

gi.require_version("Atspi", "2.0")
from gi.repository import Atspi, GLib

CONTROL = "Capture via Wayland ScreenCast"
CHOOSER = "Share Screen"
INDICATOR = "Stop Screen Sharing"
FIXTURE = "Shotbeam Wayland fixture"
SIZE = (256, 160)
COLORS = [(255, 255, 0), (0, 255, 255), (255, 0, 255), (0, 0, 0)]


def fixture():
    # Same two-by-two GTK source as scripts/smoke-wayland.sh.
    gi.require_version("Gtk", "3.0")
    from gi.repository import Gtk

    width, height = SIZE
    shift = 0

    def draw(_widget, cr):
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

    window = Gtk.Window(title=FIXTURE, decorated=False, resizable=False)
    area = Gtk.DrawingArea()
    area.set_size_request(width, height)
    area.connect("draw", draw)
    window.add(area)
    window.connect("destroy", Gtk.main_quit)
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


def chooser_action(dialog, label):
    matches = []
    for node in descendants(dialog):
        if node.get_name() != label or not has_state(node, Atspi.StateType.SHOWING):
            continue
        # AdwActionRow and the tab may expose the exact text on a child label.
        while node is not None and node != dialog:
            action = node.get_action_iface()
            if action is not None and action.get_n_actions() == 1:
                if node not in matches:
                    matches.append(node)
                break
            node = node.get_parent()
    if len(matches) > 1:
        raise RuntimeError(f"Ambiguous native chooser control for {label!r}")
    return matches[0] if matches else None


def report_chooser(dialog, logs):
    with (logs / "chooser-atspi.log").open("w", encoding="utf-8") as report:
        for node in descendants(dialog):
            action = node.get_action_iface()
            actions = [action.get_action_name(i) for i in range(action.get_n_actions())] if action else []
            states = [state.value_nick for state in node.get_state_set().get_states()]
            print(node.get_role_name(), repr(node.get_name()), states, actions, file=report)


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
    points = [(x, y) for y in (height // 8, 7 * height // 8) for x in (width // 8, 7 * width // 8)]
    with Image.open(path, formats=["PNG"]) as image:
        pixels = [image.getpixel(point) for point in points]
    if pixels != COLORS:
        raise RuntimeError(f"Wrong fixture pixels: {pixels!r}, expected {COLORS!r}")
    shutil.copyfile(path, logs / "verified-fixture.png")
    print(f"Saved PNG verified: {width}×{height}, RGB/sRGB and all four fixture pixels {pixels}", flush=True)


def drive(app_pid, portal_pid, shell_pid, fixture_pid, logs):
    if Atspi.init() != 0:
        raise RuntimeError("Could not connect to the private accessibility bus")
    Atspi.set_timeout(800, 1500)
    profile = Path(os.environ["XDG_DATA_HOME"]) / "app.shotbeam.desktop" / "shotbeam-storage"
    app = lambda: window(app_pid, "Shotbeam")
    chooser = lambda: window(portal_pid, CHOOSER)
    capture = lambda: button(app(), CONTROL)
    observed_indicator = lambda: indicator_state(shell_pid)

    control = wait_for("enabled Shotbeam ScreenCast control", capture, 30)
    wait_for("visible GTK fixture from its launched PID", lambda: window(fixture_pid, FIXTURE))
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
        tab = wait_for("exact Window tab", lambda: chooser_action(chooser(), "Window"))
        activate(tab)
        wait_for("disabled Share on the Window page", lambda: button(chooser(), "Share", False))
        source = wait_for("exact synthetic fixture row", lambda: chooser_action(chooser(), FIXTURE))
        activate(source)

        def share_if_verified():
            native_dialog = chooser()
            row = chooser_action(native_dialog, FIXTURE)
            if row is None or not has_state(row, Atspi.StateType.SELECTED):
                return None
            share = button(native_dialog, "Share")
            if share is not None and has_state(share, Atspi.StateType.SHOWING):
                return share
            return None

        share = wait_for("selected synthetic fixture and enabled, showing Share", share_if_verified)
        if window(fixture_pid, FIXTURE) is None or observed_indicator() == "SHOWING":
            raise RuntimeError("Synthetic source or pre-consent indicator changed")
        print(f"Verified exact selected {FIXTURE!r} (PID {fixture_pid}) in native chooser (PID {portal_pid}); "
              "activating Share", flush=True)
        activate(share)
    except Exception:
        report_chooser(chooser() or dialog, logs)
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
    verify_png(profile, logs)
    if not indicator_ok:
        raise RuntimeError("Fixture saved, but the full Shell indicator transition was not observed")


if __name__ == "__main__":
    if sys.argv[1:] == ["fixture"]:
        fixture()
    else:
        drive(*(int(arg) for arg in sys.argv[1:5]), Path(sys.argv[5]))
