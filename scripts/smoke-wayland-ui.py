#!/usr/bin/env python3
"""Drive Shotbeam and the wlroots portal's GTK dmenu chooser on private Sway."""

from contextlib import closing
import json
import os
from pathlib import Path
import re
import sqlite3
import subprocess
import sys
import time

import gi

gi.require_version("Atspi", "2.0")
from gi.repository import Atspi, GLib

WORK = Path(os.environ["SHOTBEAM_WAYLAND_SMOKE_DIR"])
CHOOSER = "Shotbeam Smoke Source Chooser"
CAPTURE = "Capture via Wayland ScreenCast"
FIXTURE = "Shotbeam Wayland fixture"
MONITOR = "Monitor: HEADLESS-1"
WINDOW = f"Window: {FIXTURE}"


def choose():
    """Display the actual portal options and return only the activated row."""
    gi.require_version("Gtk", "3.0")
    from gi.repository import Gtk

    sources = sys.stdin.read().splitlines()
    if not sources:
        raise RuntimeError("The portal offered no ScreenCast sources")
    window = Gtk.Window(title=CHOOSER, resizable=False)
    box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8, margin=16)
    window.add(box)
    selected = None
    outcome = None

    def finish(_widget, choice, source=None):
        nonlocal selected, outcome
        selected, outcome = source, choice
        Gtk.main_quit()

    for source in sources:
        button = Gtk.Button(label=source)
        button.connect("clicked", finish, source, source)
        box.pack_start(button, False, False, 0)
    cancel = Gtk.Button(label="Cancel")
    cancel.connect("clicked", finish, "cancel")
    box.pack_start(cancel, False, False, 0)

    def close(_widget, _event):
        finish(window, "closed")
        return True

    window.connect("delete-event", close)

    def expire():
        finish(window, "timeout")
        return GLib.SOURCE_REMOVE

    GLib.timeout_add_seconds(25, expire)
    window.show_all()
    Gtk.main()
    if outcome is None:
        raise RuntimeError("The chooser exited without a UI action")
    with (WORK / "gtk-choices.log").open("a", encoding="utf-8") as log:
        log.write(outcome + "\n")
    if selected is not None:
        print(selected, flush=True)


def wait_for(label, predicate, seconds=12):
    deadline = time.monotonic() + seconds
    last_error = None
    while time.monotonic() < deadline:
        try:
            if result := predicate():
                return result
        except (GLib.Error, subprocess.TimeoutExpired) as error:
            # Accessible objects can disappear or be replaced during a render.
            last_error = error
        time.sleep(0.15)
    raise RuntimeError(f"Timed out waiting for {label}") from last_error


def windows():
    tree = json.loads(subprocess.check_output(["swaymsg", "-t", "get_tree"], timeout=2))

    def walk(node, output=None):
        if node["type"] == "output":
            output = node["name"]
        if node.get("shell") == "xdg_shell" and node.get("visible"):
            yield node, output
        for child in node["nodes"] + node["floating_nodes"]:
            yield from walk(child, output)

    return list(walk(tree))


def mapped(title, output, pid=None):
    return any(
        node["name"] == title and screen == output and (pid is None or node["pid"] == pid)
        for node, screen in windows()
    )


def accessible_window(title):
    desktop = Atspi.get_desktop(0)
    for index in range(desktop.get_child_count()):
        app = desktop.get_child_at_index(index)
        if app is None:
            continue
        for child_index in range(app.get_child_count()):
            child = app.get_child_at_index(child_index)
            if child is not None and child.get_name() == title:
                return child
    return None


def accessible_nodes(title):
    root = accessible_window(title)
    if root is not None:
        root.clear_cache()
    yield from descendants(root)


def descendants(root):
    pending = [root] if root is not None else []
    while pending:
        node = pending.pop()
        yield node
        for index in reversed(range(node.get_child_count())):
            child = node.get_child_at_index(index)
            if child is not None:
                pending.append(child)


def accessible_button(title, matches, *, enabled=True):
    for node in accessible_nodes(title):
        if node.get_role() in {Atspi.Role.PUSH_BUTTON, Atspi.Role.TOGGLE_BUTTON} and matches(node.get_name() or ""):
            states = node.get_state_set()
            if states.contains(Atspi.StateType.ENABLED) == enabled:
                return node
    return None


def activate(button):
    action = button.get_action_iface()
    # GTK and WebKit each expose one default action for these push buttons.
    if action is None or action.get_n_actions() != 1 or not action.do_action(0):
        raise RuntimeError(f"Could not activate {button.get_name()!r} through AT-SPI")


def verify_image(path, size, colors):
    from PIL import Image

    with path.open("rb") as png:
        # IHDR stores bit depth and color type at offsets 24 and 25.
        if png.read(26)[24:26] != b"\x08\x02":
            raise RuntimeError(f"Expected an RGB8 PNG for {path.name}")
    with Image.open(path, formats=["PNG"]) as image:
        if image.mode != "RGB" or image.size != size or "srgb" not in image.info:
            raise RuntimeError(f"Unexpected PNG metadata for {path.name}: {image.mode} {image.size}")
        image.verify()
    with Image.open(path, formats=["PNG"]) as image:
        w, h = size
        points = [(w // 8, h // 8), (7 * w // 8, h // 8), (w // 8, 7 * h // 8), (7 * w // 8, 7 * h // 8)]
        actual = [image.getpixel(point) for point in points]
        if actual != colors:
            raise RuntimeError(f"Unexpected pixels in {path.name}: {actual}; expected {colors}")


def verify_library(profile, expected):
    database = profile / "library.sqlite3"
    with closing(sqlite3.connect(database.as_uri() + "?mode=ro", uri=True, timeout=2)) as conn:
        rows = conn.execute("SELECT id, width, height, byte_len FROM captures ORDER BY sequence").fetchall()
    if len(rows) != len(expected):
        raise RuntimeError(f"Expected {len(expected)} captures, found {len(rows)} in SQLite")
    images = profile / "images"
    filenames = set()
    for (capture_id, width, height, byte_len), (size, colors) in zip(rows, expected):
        if (width, height) != size or not re.fullmatch(r"[0-9a-f-]{36}", capture_id):
            raise RuntimeError(f"Unexpected capture metadata: {capture_id!r}, {width}x{height}")
        image = images / f"capture-{capture_id}.png"
        filenames.add(image.name)
        if image.stat().st_size != byte_len:
            raise RuntimeError(f"Wrong size on disk for {image.name}")
        verify_image(image, size, colors)
    if {path.name for path in images.iterdir()} != filenames:
        raise RuntimeError("The capture directory does not match the library rows")
    return rows


def drive(pid):
    if Atspi.init() != 0:
        raise RuntimeError("Could not connect to the private accessibility bus")
    Atspi.set_timeout(800, 1500)
    profile = Path(os.environ["XDG_DATA_HOME"]) / "app.shotbeam.desktop" / "shotbeam-storage"
    expected = []
    previous_rows = []
    chosen_labels = []
    screenshots = os.environ.get("SHOTBEAM_UI_SCREENSHOTS")

    def screenshot(name):
        subprocess.run(
            ["grim", "-o", "HEADLESS-2", Path(screenshots) / f"{name}.png"],
            check=True,
            timeout=5,
        )

    def capture_button(enabled=True):
        return accessible_button("Shotbeam", lambda name: name == CAPTURE, enabled=enabled)

    def capture(label, prefix=False, result=None):
        nonlocal previous_rows
        print(f"ScreenCast via Shotbeam: {label}", flush=True)
        activate(wait_for("enabled Shotbeam ScreenCast button", capture_button))
        wait_for("disabled Shotbeam ScreenCast button", lambda: capture_button(enabled=False))
        wait_for("visible GTK chooser on HEADLESS-2", lambda: mapped(CHOOSER, "HEADLESS-2"))
        button = wait_for(
            f"source button {label!r}",
            lambda: accessible_button(
                CHOOSER, lambda name: name.startswith(label + " ") if prefix else name == label
            ),
            seconds=6,
        )
        chosen_labels.append(button.get_name() if result else "cancel")
        if screenshots and label == MONITOR:
            screenshot("wayland-source-picker")
        activate(button)
        wait_for("chooser dismissal", lambda: not any(node["name"] == CHOOSER for node, _ in windows()))
        wait_for("Shotbeam to finish capture", capture_button, seconds=22)
        if result is not None:
            expected.append(result)
        rows = verify_library(profile, expected)
        if rows[:len(previous_rows)] != previous_rows:
            raise RuntimeError("An existing capture changed during the smoke test")
        previous_rows = rows
        if result is not None:
            (width, height), _ = result
            dimensions = f"{width} × {height}"
            wait_for(
                f"Shotbeam library entry for {dimensions}",
                lambda: accessible_button("Shotbeam", lambda name: dimensions in name),
            )
        actual_choices = (WORK / "gtk-choices.log").read_text(encoding="utf-8").splitlines()
        if actual_choices != chosen_labels:
            raise RuntimeError(f"Unexpected chooser actions: {actual_choices}")

    wait_for("visible Shotbeam main window on HEADLESS-2", lambda: mapped("Shotbeam", "HEADLESS-2", pid), 25)
    wait_for("Shotbeam ScreenCast control", capture_button, 25)
    wait_for("GTK fixture on HEADLESS-1", lambda: mapped(FIXTURE, "HEADLESS-1"))
    verify_library(profile, expected)

    monitor = ((640, 480), [(255, 0, 0), (0, 255, 0), (0, 0, 255), (255, 255, 255)])
    fixture = ((256, 160), [(255, 255, 0), (0, 255, 255), (255, 0, 255), (0, 0, 0)])
    capture(MONITOR, prefix=True, result=monitor)
    capture("Cancel")
    capture(WINDOW, prefix=True, result=fixture)
    if screenshots:
        screenshot("library")
        activate(wait_for("Settings button", lambda: accessible_button("Shotbeam", lambda name: name == "Settings")))
        wait_for("open Settings dialog", lambda: accessible_button("Shotbeam", lambda name: name == "Close settings"))
        screenshot("settings")
    print("Wayland GUI smoke passed: monitor, cancel, and GTK window retry", flush=True)


if __name__ == "__main__":
    if sys.argv[1:] == ["chooser"]:
        choose()
    elif len(sys.argv) == 3 and sys.argv[1] == "drive":
        drive(int(sys.argv[2]))
    else:
        raise SystemExit("Expected chooser or drive <shotbeam-pid>")
