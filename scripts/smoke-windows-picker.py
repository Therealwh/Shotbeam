"""Run with Python 3 and Pillow on an interactive Windows desktop.

Pass the executable and identifier of a smoke build configured with the
Shotbeam Picker Smoke Test window title. Use a fresh English-language profile.
"""

import base64
import ctypes as ct
from ctypes import wintypes as wt
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import time
import tkinter as tk
import traceback

from PIL import Image

user32 = ct.WinDLL("user32", use_last_error=True)
user32.SetProcessDPIAware()
for name, args, result in (
    ("FindWindowW", [wt.LPCWSTR, wt.LPCWSTR], wt.HWND),
    ("GetForegroundWindow", [], wt.HWND),
    ("GetAncestor", [wt.HWND, wt.UINT], wt.HWND),
    ("GetWindowThreadProcessId", [wt.HWND, ct.POINTER(wt.DWORD)], wt.DWORD),
    ("IsWindowVisible", [wt.HWND], wt.BOOL),
    ("SetForegroundWindow", [wt.HWND], wt.BOOL),
    ("SetWindowPos", [wt.HWND, wt.HWND, ct.c_int, ct.c_int, ct.c_int, ct.c_int, wt.UINT], wt.BOOL),
    ("GetWindowTextW", [wt.HWND, wt.LPWSTR, ct.c_int], ct.c_int),
    ("GetClassNameW", [wt.HWND, wt.LPWSTR, ct.c_int], ct.c_int),
    ("GetClientRect", [wt.HWND, ct.POINTER(wt.RECT)], wt.BOOL),
    ("SetCursorPos", [ct.c_int, ct.c_int], wt.BOOL),
    ("RegisterHotKey", [wt.HWND, ct.c_int, wt.UINT, wt.UINT], wt.BOOL),
    ("UnregisterHotKey", [wt.HWND, ct.c_int], wt.BOOL),
    ("keybd_event", [wt.BYTE, wt.BYTE, wt.DWORD, ct.c_size_t], None),
):
    function = getattr(user32, name)
    function.argtypes = args
    function.restype = result

BLUE = (40, 100, 168)
PINK = (214, 67, 111)
APP_TITLE = "Shotbeam Picker Smoke Test"
SCENE_TITLE = "Shotbeam Synthetic Picker Target"


def window_info(hwnd):
    pid = wt.DWORD()
    user32.GetWindowThreadProcessId(hwnd, ct.byref(pid))
    title = ct.create_unicode_buffer(256)
    kind = ct.create_unicode_buffer(256)
    user32.GetWindowTextW(hwnd, title, len(title))
    user32.GetClassNameW(hwnd, kind, len(kind))
    return hwnd, pid.value, kind.value, title.value


def visible_windows():
    result = []
    callback = ct.WINFUNCTYPE(wt.BOOL, wt.HWND, wt.LPARAM)

    @callback
    def collect(hwnd, _):
        if user32.IsWindowVisible(hwnd):
            result.append(window_info(hwnd))
        return True

    user32.EnumWindows.argtypes = [callback, wt.LPARAM]
    user32.EnumWindows.restype = wt.BOOL
    user32.EnumWindows(collect, 0)
    return result


def uia(hwnd, script):
    script = f"""
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
$root = [System.Windows.Automation.AutomationElement]::FromHandle([IntPtr]{hwnd})
function ByName($name) {{
  $condition = [System.Windows.Automation.PropertyCondition]::new([System.Windows.Automation.AutomationElement]::NameProperty, $name)
  $root.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $condition)
}}
function InvokeButton($element) {{
  $element.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
}}
""" + script
    result = subprocess.run(
        ["powershell.exe", "-NoProfile", "-NonInteractive", "-EncodedCommand", base64.b64encode(script.encode("utf-16le")).decode()],
        capture_output=True, encoding="utf-8", errors="replace", timeout=10,
    )
    if result.returncode:
        raise RuntimeError(result.stdout + result.stderr)
    return result.stdout.strip()


def app_button(hwnd, invoke=False):
    return uia(hwnd, """
$node = ByName 'Choose a window or display'
if (!$node) { 'missing'; exit }
if (!$node.Current.IsEnabled) { 'disabled'; exit }
""" + ("InvokeButton $node\n" if invoke else "") + "'enabled'")


def app_message(hwnd, name):
    return uia(hwnd, f"if (ByName '{name}') {{ 'present' }}") == "present"


def picker_control(hwnd, action):
    return uia(hwnd, f"""
function ById($id) {{
  $condition = [System.Windows.Automation.PropertyCondition]::new([System.Windows.Automation.AutomationElement]::AutomationIdProperty, $id)
  $root.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $condition)
}}
$cancel = ById 'CancelButton'
if (!$cancel -or !$cancel.Current.IsEnabled) {{ 'missing'; exit }}
if ('{action}' -eq 'select') {{
  $target = ByName '{SCENE_TITLE}'
  if (!$target -or $target.Current.ClassName -ne 'ListViewItem') {{ throw 'Synthetic picker item missing' }}
  $target.GetCurrentPattern([System.Windows.Automation.SelectionItemPattern]::Pattern).Select()
  $accept = ById 'AcceptButton'
  if (!$accept -or !$accept.Current.IsEnabled) {{ throw 'Selected target did not enable picker confirmation' }}
  InvokeButton $accept
}}
'ready'
""")


def hotkey_taken():
    if user32.RegisterHotKey(None, 117, 6, 0x57):
        user32.UnregisterHotKey(None, 117)
        return False
    if ct.get_last_error() != 1409:
        raise ct.WinError(ct.get_last_error())
    return True


def send_keys(*keys):
    pressed = []
    try:
        for key in keys:
            user32.keybd_event(key, 0, 0, 0)
            pressed.append(key)
            time.sleep(0.09)
    finally:
        for key in reversed(pressed):
            user32.keybd_event(key, 0, 2, 0)


def main():
    executable = Path(sys.argv[1]).resolve(strict=True)
    identifier = sys.argv[2]
    assert identifier.startswith("app.shotbeam.picker-smoke-") and identifier.encode() in executable.read_bytes()
    storage = Path(os.environ["LOCALAPPDATA"]) / identifier / "shotbeam-storage"
    database = storage / "library.sqlite3"
    root = None

    def wait_for(check, label, seconds=14):
        deadline = time.monotonic() + seconds
        while time.monotonic() < deadline:
            if root:
                root.update()
            result = check()
            if result:
                return result
            time.sleep(0.12)
        raise RuntimeError(f"Timed out waiting for {label}")

    def foreground(hwnd):
        user32.SetForegroundWindow(hwnd)
        if root:
            root.update()
        return user32.GetForegroundWindow() == hwnd

    def rows():
        if not database.exists():
            return []
        with sqlite3.connect(database.as_uri() + "?mode=ro", uri=True) as connection:
            return connection.execute("SELECT id, width, height FROM captures ORDER BY sequence").fetchall()

    def images():
        return {path.name for path in (storage / "images").glob("*.png")}

    def verify_capture(label, baseline):
        result = wait_for(lambda: rows() if len(rows()) > len(baseline) else None, f"{label} SQLite row")
        assert result[:len(baseline)] == baseline and len(result) == len(baseline) + 1, result
        capture_id, width, height = result[-1]
        path = storage / "images" / f"capture-{capture_id}.png"
        with Image.open(path) as image:
            assert image.size == (width, height), (image.size, width, height)
            rgb = image.convert("RGB")
            samples = [rgb.getpixel((x, y)) for y in (height // 2, height * 3 // 4) for x in (width // 4, width * 3 // 4)]
            assert samples == [BLUE, PINK] * 2, samples
            assert abs(width - scene_client[0]) <= 45 and abs(height - scene_client[1]) <= 85, (width, height, scene_client)
        print(f"PASS {label}: {width}x{height}, synthetic pixels {samples}, {path}")
        return result

    def open_picker(app_window):
        wait_for(lambda: foreground(app_window), "Shotbeam foreground")
        wait_for(lambda: app_button(app_window) == "enabled", "enabled picker button")
        before = {info[0] for info in visible_windows()}
        assert app_button(app_window, invoke=True) == "enabled"

        def picker_window():
            hwnd = user32.GetForegroundWindow()
            if hwnd and hwnd not in before:
                info = window_info(hwnd)
                if info[2] == "ApplicationFrameWindow" and APP_TITLE in info[3]:
                    return hwnd

        picker = wait_for(picker_window, "new native foreground picker")
        wait_for(lambda: picker_control(picker, "check") == "ready", "native picker Cancel control")
        return picker

    assert not user32.FindWindowW(None, APP_TITLE), "A picker smoke app is already running"
    assert not hotkey_taken(), "Ctrl+Shift+W was already registered before launch"
    app = subprocess.Popen([str(executable)])
    failures = 0
    try:
        app_window = wait_for(lambda: user32.FindWindowW(None, APP_TITLE), "owned smoke window")
        assert window_info(app_window)[1] == app.pid
        wait_for(database.exists, "isolated SQLite database")
        wait_for(hotkey_taken, "Ctrl+Shift+W registration")
        root = tk.Tk()
        root.title(SCENE_TITLE)
        root.geometry("540x330+85+125")
        canvas = tk.Canvas(root, background="#2864a8", borderwidth=0, highlightthickness=0)
        canvas.pack(fill="both", expand=True)

        def paint(event):
            canvas.delete("all")
            canvas.create_rectangle(event.width // 2, 0, event.width, event.height, fill="#d6436f", width=0)

        canvas.bind("<Configure>", paint)
        root.update()
        scene = user32.GetAncestor(root.winfo_id(), 2)
        assert scene and window_info(scene)[1] == os.getpid()
        rect = wt.RECT()
        assert user32.GetClientRect(scene, ct.byref(rect))
        scene_client = (rect.right, rect.bottom)
        print(f"Scene HWND, PID, class, title: {window_info(scene)}; client {scene_client}")
        user32.SetWindowPos(app_window, None, 650, 40, 790, 700, 0x0014)
        root.focus_force()
        root.update()
        try:
            wait_for(lambda: foreground(scene), "synthetic foreground")
            user32.SetCursorPos(30, 35)
            ct.windll.dwmapi.DwmFlush()
            time.sleep(0.35)
            assert user32.GetForegroundWindow() == scene
            baseline = rows()
            send_keys(0x11, 0x10, 0x57)
            verify_capture("Ctrl+Shift+W active window", baseline)
        except Exception:
            failures += 1
            traceback.print_exc()
        try:
            baseline, files = rows(), images()
            picker = open_picker(app_window)
            assert user32.GetForegroundWindow() == picker
            send_keys(0x1B)
            wait_for(lambda: not user32.IsWindowVisible(picker), "picker closes after Escape")
            wait_for(lambda: app_button(app_window) == "enabled", "picker button re-enabled after dismissal")
            wait_for(lambda: app_message(app_window, "Ready to capture"), "ready status after dismissal")
            assert rows() == baseline and images() == files
            print("PASS picker dismissal: Escape closed picker, ready status restored, no new capture row or PNG")
        except Exception:
            failures += 1
            traceback.print_exc()
        try:
            baseline, files = rows(), images()
            picker = open_picker(app_window)
            assert user32.GetForegroundWindow() == picker
            assert picker_control(picker, "select") == "ready"
            wait_for(lambda: not user32.IsWindowVisible(picker), "picker closes after confirmation")
            wait_for(lambda: app_button(app_window) == "enabled", "picker result")
            if rows() == baseline:
                assert images() == files, "Picker created a PNG without a SQLite row"
                if app_message(app_window, "Could not capture the display. Try again."):
                    raise RuntimeError("Native picker accepted synthetic selection, but Shotbeam reported a capture failure and saved no row or PNG")
            verify_capture("native picker synthetic window selection", baseline)
            wait_for(lambda: app_button(app_window) == "enabled", "picker button re-enabled after selection")
        except Exception:
            failures += 1
            traceback.print_exc()
    finally:
        if root:
            root.destroy()
        if app.poll() is None:
            app.terminate()
            app.wait(timeout=10)
        print(f"Owned app PID {app.pid} exited; smoke rows {rows()}")
    return failures


if __name__ == "__main__":
    sys.exit(main())
