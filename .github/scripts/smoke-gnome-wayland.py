#!/usr/bin/env python3
"""Exercise Shotbeam and GNOME's packaged consent dialog through AT-SPI."""

from contextlib import closing
import os
from pathlib import Path
import re
import sqlite3
import sys
import time

import gi

gi.require_version("Atspi", "2.0")
from gi.repository import Atspi, GLib

CONTROL = "Capture via Wayland ScreenCast"
TIMEOUT = "No frame arrived in time. Try again."
CHOOSER = "Share Screen"


def wait_for(label, predicate, seconds=12):
    deadline = time.monotonic() + seconds
    last_error = None
    while time.monotonic() < deadline:
        try:
            if result := predicate():
                return result
        except GLib.Error as error:
            last_error = error
        time.sleep(0.2)
    raise RuntimeError(f"Timed out waiting for {label}") from last_error


def children(node):
    for index in range(node.get_child_count()):
        child = node.get_child_at_index(index)
        if child is not None:
            yield child


def window(pid, title):
    for app in children(Atspi.get_desktop(0)):
        if app.get_process_id() != pid:
            continue
        app.clear_cache()
        for node in children(app):
            if (node.get_name() == title
                    and node.get_state_set().contains(Atspi.StateType.SHOWING)):
                return node
    return None


def descendants(root):
    if root is not None:
        yield root
        for child in children(root):
            yield from descendants(child)


def button(root, label, enabled=True):
    for node in descendants(root):
        if node.get_role() != Atspi.Role.PUSH_BUTTON or node.get_name() != label:
            continue
        if node.get_state_set().contains(Atspi.StateType.ENABLED) == enabled:
            return node
    return None


def activate(node):
    action = node.get_action_iface()
    if action is None or action.get_n_actions() != 1 or not action.do_action(0):
        raise RuntimeError(f"Could not activate {node.get_name()!r} through AT-SPI")


def has_timeout_message(root):
    for node in descendants(root):
        if TIMEOUT in (node.get_name() or ""):
            return True
        text = node.get_text_iface()
        if text is not None and TIMEOUT in (Atspi.Text.get_text(text, 0, -1) or ""):
            return True
    return False


def matching_close_calls(trace):
    log = trace.read_text(encoding="utf-8")
    request = re.search(
        r"path=/org/freedesktop/portal/desktop/request/([^/]+)/(shotbeam_[0-9a-f]{16})_start; "
        r"interface=org\.freedesktop\.portal\.Request; member=Close\b",
        log,
    )
    if request is None:
        return False
    sender, token = request.groups()
    return (
        f"path=/org/freedesktop/portal/desktop/session/{sender}/{token}; "
        "interface=org.freedesktop.portal.Session; member=Close"
    ) in log


def assert_empty_library():
    profile = Path(os.environ["XDG_DATA_HOME"]) / "app.shotbeam.desktop" / "shotbeam-storage"
    database = profile / "library.sqlite3"
    with closing(sqlite3.connect(database.as_uri() + "?mode=ro", uri=True)) as connection:
        count, = connection.execute("SELECT COUNT(*) FROM captures").fetchone()
    if count or any((profile / "images").iterdir()):
        raise RuntimeError("Shotbeam stored a capture without consent")


def drive(app_pid, portal_pid, trace):
    if Atspi.init() != 0:
        raise RuntimeError("Could not connect to the accessibility bus")
    Atspi.set_timeout(800, 1500)

    def app():
        return window(app_pid, "Shotbeam")

    def chooser():
        return window(portal_pid, CHOOSER)

    def capture_control(enabled=True):
        return button(app(), CONTROL, enabled)

    def start_capture():
        control = wait_for("enabled Shotbeam ScreenCast control", capture_control, 30)
        start = time.monotonic()
        activate(control)
        wait_for("disabled Shotbeam ScreenCast control", lambda: capture_control(False))
        dialog = wait_for("visible Share Screen dialog owned by the GNOME portal", chooser)
        if not (button(dialog, "Share") or button(dialog, "Share", enabled=False)):
            raise RuntimeError("Expected a native Share button in the consent dialog")
        return start

    start = start_capture()
    print("GNOME's native Share Screen dialog opened and was left untouched", flush=True)
    # During the wait the driver takes no action on the chooser or its selection.
    # Fail if the chooser or the pending state disappears well before the deadline.
    while time.monotonic() - start < 55:
        if chooser() is None or capture_control(False) is None:
            raise RuntimeError("GNOME's chooser or Shotbeam's pending capture ended early")
        time.sleep(0.5)
    wait_for("Shotbeam capture control to re-enable", capture_control, 25)
    elapsed = time.monotonic() - start
    if not 58 <= elapsed <= 80:
        raise RuntimeError(f"Shotbeam returned after {elapsed:.1f}s, expected its 60s deadline")
    wait_for("timeout feedback in Shotbeam", lambda: has_timeout_message(app()))
    wait_for("matching portal Request.Close and Session.Close calls", lambda: matching_close_calls(trace))
    wait_for("GNOME's native chooser to disappear", lambda: chooser() is None)
    assert_empty_library()
    print(f"Shotbeam timed out after {elapsed:.1f}s, closed GNOME's chooser and saved no capture", flush=True)

    start_capture()
    activate(wait_for("native Cancel button", lambda: button(chooser(), "Cancel")))
    wait_for("GNOME's chooser dismissal after Cancel", lambda: chooser() is None)
    wait_for("Shotbeam capture control to re-enable after Cancel", capture_control)
    assert_empty_library()
    print("A fresh request reopened GNOME's chooser and normal Cancel saved no capture", flush=True)


if __name__ == "__main__":
    drive(int(sys.argv[1]), int(sys.argv[2]), Path(sys.argv[3]))
