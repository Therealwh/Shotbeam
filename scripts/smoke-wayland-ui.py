#!/usr/bin/env python3
"""Drive the Shotbeam capture controls and portal selectors on private Sway."""

from contextlib import closing
from io import BytesIO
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
SCREENSHOT = "Choose what to capture"
TIMEOUT_MESSAGE = "No frame arrived in time. Try again."
TIMEOUT_RELEASE = WORK / "release-stalled-chooser"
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

    stall = (
        os.environ.get("SHOTBEAM_WAYLAND_SMOKE_CASE") == "screencast-timeout"
        and not TIMEOUT_RELEASE.exists()
    )
    if stall:
        # Leave the chooser open until the driver observes Shotbeam's own deadline.
        def release():
            if not TIMEOUT_RELEASE.exists():
                return GLib.SOURCE_CONTINUE
            finish(window, "released after app timeout")
            return GLib.SOURCE_REMOVE

        GLib.timeout_add(100, release)
    GLib.timeout_add_seconds(95 if stall else 25, expire)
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


def has_timeout_message():
    for node in accessible_nodes("Shotbeam"):
        if TIMEOUT_MESSAGE in (node.get_name() or ""):
            return True
        text = node.get_text_iface()
        if text is not None and TIMEOUT_MESSAGE in (Atspi.Text.get_text(text, 0, -1) or ""):
            return True
    return False


def portal_close_calls():
    trace = (WORK / "portal-close.log").read_text(encoding="utf-8")
    request = re.search(
        r"path=/org/freedesktop/portal/desktop/request/([^/]+)/(shotbeam_[0-9a-f]{16})_(?:select|start); "
        r"interface=org\.freedesktop\.portal\.Request; member=Close\b",
        trace,
    )
    if request is None:
        return False
    sender, token = request.groups()
    return (
        f"path=/org/freedesktop/portal/desktop/session/{sender}/{token}; "
        "interface=org.freedesktop.portal.Session; member=Close"
    ) in trace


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


def slurp_visible():
    # slurp's translucent white overlay changes the red corner of HEADLESS-1.
    from PIL import Image

    png = subprocess.check_output(["grim", "-o", "HEADLESS-1", "-"], timeout=2)
    with Image.open(BytesIO(png)) as image:
        red, green, blue = image.convert("RGB").getpixel((80, 60))
        return red == 255 and 50 <= green <= 80 and green == blue


def drive(pid, case, pointer):
    if Atspi.init() != 0:
        raise RuntimeError("Could not connect to the private accessibility bus")
    Atspi.set_timeout(800, 1500)
    profile = Path(os.environ["XDG_DATA_HOME"]) / "app.shotbeam.desktop" / "shotbeam-storage"
    expected = []
    previous_rows = []
    chosen_labels = []

    def capture_button(enabled=True):
        return accessible_button("Shotbeam", lambda name: name == CAPTURE, enabled=enabled)

    def start_screencast():
        activate(wait_for("enabled Shotbeam ScreenCast button", capture_button))
        wait_for("disabled Shotbeam ScreenCast button", lambda: capture_button(enabled=False))
        wait_for("visible GTK chooser on HEADLESS-2", lambda: mapped(CHOOSER, "HEADLESS-2"))

    def chooser_gone():
        return not any(node["name"] == CHOOSER for node, _ in windows())

    def check_choices():
        log = WORK / "gtk-choices.log"
        actual = log.read_text(encoding="utf-8").splitlines() if log.exists() else []
        if actual != chosen_labels:
            raise RuntimeError(f"Unexpected chooser actions: {actual}; expected {chosen_labels}")

    def check_result(result):
        nonlocal previous_rows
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

    def capture(label, prefix=False, result=None):
        print(f"ScreenCast via Shotbeam: {label}", flush=True)
        start_screencast()
        button = wait_for(
            f"source button {label!r}",
            lambda: accessible_button(
                CHOOSER, lambda name: name.startswith(label + " ") if prefix else name == label
            ),
            seconds=6,
        )
        chosen_labels.append(button.get_name() if result else "cancel")
        activate(button)
        wait_for("chooser dismissal", chooser_gone)
        wait_for("Shotbeam to finish capture", capture_button, seconds=22)
        check_result(result)
        check_choices()

    def screencast_timeout():
        print("ScreenCast via Shotbeam: wait for the app deadline", flush=True)
        start = time.monotonic()
        start_screencast()
        wait_for("ScreenCast button re-enabled after timeout", capture_button, seconds=75)
        elapsed = time.monotonic() - start
        if not 58 <= elapsed <= 78:
            raise RuntimeError(f"ScreenCast returned after {elapsed:.1f}s, expected the 60s deadline")
        if chooser_gone():
            raise RuntimeError("The chooser closed before Shotbeam's timeout was observed")

        print(f"Shotbeam returned after {elapsed:.1f}s with the chooser still open", flush=True)
        wait_for("matching Request.Close and Session.Close calls", portal_close_calls)
        print("Shotbeam sent Request.Close and Session.Close for the same ScreenCast attempt", flush=True)
        settings = wait_for("Settings button", lambda: accessible_button("Shotbeam", lambda name: name == "Settings"))
        activate(settings)
        wait_for("timeout message in Settings", has_timeout_message)
        close_settings = wait_for(
            "Close settings button", lambda: accessible_button("Shotbeam", lambda name: name == "Close settings")
        )
        activate(close_settings)
        print("Settings displayed the capture timeout message", flush=True)
        check_choices()
        check_result(None)
        # xdpw waits synchronously for its chooser. Release it without selecting
        # anything after the app timeout, then exercise a fresh request.
        TIMEOUT_RELEASE.touch()
        wait_for("stalled chooser to close", chooser_gone)
        release = "released after app timeout"
        wait_for(
            "stalled chooser to exit without choosing a source",
            lambda: (WORK / "gtk-choices.log").exists()
            and (WORK / "gtk-choices.log").read_text(encoding="utf-8").splitlines() == [release],
        )
        chosen_labels.append(release)

    def screenshot_capture():
        def screenshot_button():
            return accessible_button("Shotbeam", lambda name: name == SCREENSHOT)

        print("Screenshot portal via Shotbeam: select a region in slurp", flush=True)
        activate(wait_for("enabled Shotbeam Screenshot button", screenshot_button))
        wait_for("real slurp overlay on HEADLESS-1", slurp_visible)
        if capture_button() is not None or Path("/tmp/out.png").exists():
            raise RuntimeError("The Screenshot request did not wait for a region selection")
        check_result(None)
        # Select across all four fixture colors, with sample points outside the
        # centered GTK window. slurp includes both endpoints in its dimensions.
        subprocess.run([pointer, "40", "40", "599", "439", "1920", "900"], check=True, timeout=5)
        wait_for("Shotbeam to finish the Screenshot request", screenshot_button, seconds=22)
        if not Path("/tmp/out.png").is_file():
            raise RuntimeError("The wlroots Screenshot backend did not write its PNG")
        check_result(((560, 400), monitor[1]))
        check_choices()

    wait_for("visible Shotbeam main window on HEADLESS-2", lambda: mapped("Shotbeam", "HEADLESS-2", pid), 25)
    wait_for("Shotbeam ScreenCast control", capture_button, 25)
    wait_for("GTK fixture on HEADLESS-1", lambda: mapped(FIXTURE, "HEADLESS-1"))
    verify_library(profile, expected)

    monitor = ((640, 480), [(255, 0, 0), (0, 255, 0), (0, 0, 255), (255, 255, 255)])
    fixture = ((256, 160), [(255, 255, 0), (0, 255, 255), (255, 0, 255), (0, 0, 0)])
    if case == "screenshot":
        screenshot_capture()
        print("Wayland GUI smoke passed: interactive Screenshot portal", flush=True)
    elif case == "screencast-timeout":
        screencast_timeout()
        capture(WINDOW, prefix=True, result=fixture)
        print("Wayland GUI smoke passed: Shotbeam ScreenCast timeout and GTK window retry", flush=True)
    elif case == "default":
        capture(MONITOR, prefix=True, result=monitor)
        capture("Cancel")
        capture(WINDOW, prefix=True, result=fixture)
        print("Wayland GUI smoke passed: monitor, cancel, and GTK window retry", flush=True)
    else:
        raise ValueError(f"Unknown Wayland UI case: {case}")


if __name__ == "__main__":
    if sys.argv[1:] == ["chooser"]:
        choose()
    elif len(sys.argv) == 5 and sys.argv[1] == "drive":
        drive(int(sys.argv[2]), sys.argv[3], sys.argv[4])
    else:
        raise SystemExit("Expected chooser or drive <shotbeam-pid> <case> <pointer-helper>")
