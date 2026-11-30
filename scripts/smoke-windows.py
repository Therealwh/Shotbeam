"""Interactive smoke test for a debug build with a separate smoke identifier."""

import ctypes
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import time
import tkinter as tk

from PIL import Image


user32 = ctypes.windll.user32
user32.FindWindowW.restype = ctypes.c_void_p
user32.PostMessageW.argtypes = (ctypes.c_void_p, ctypes.c_uint, ctypes.c_size_t, ctypes.c_ssize_t)
user32.SetProcessDPIAware()
SMOKE_TITLE = "Shotbeam Smoke Test"


def app_window(process):
    window = user32.FindWindowW(None, SMOKE_TITLE)
    if window:
        owner = ctypes.c_ulong()
        user32.GetWindowThreadProcessId(ctypes.c_void_p(window), ctypes.byref(owner))
        if owner.value == process.pid:
            return window
    return None


def wait_for(check, label, seconds=12):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        result = check()
        if result:
            return result
        time.sleep(0.1)
    raise RuntimeError(f"Timed out: {label}")


def main():
    executable = Path(sys.argv[1]).resolve(strict=True)
    directory = Path(os.environ["LOCALAPPDATA"]) / "app.shotbeam.smoke" / "shotbeam-storage"
    database = directory / "library.sqlite3"

    def captures():
        if not database.exists():
            return []
        with sqlite3.connect(database) as connection:
            return connection.execute("SELECT id, width, height FROM captures ORDER BY rowid").fetchall()

    assert not user32.FindWindowW(None, "Shotbeam"), "Close Shotbeam before the interactive smoke test"

    def hotkey_taken():
        if user32.RegisterHotKey(None, 117, 6, 0x53):
            user32.UnregisterHotKey(None, 117)
            return False
        return ctypes.windll.kernel32.GetLastError() == 1409

    assert not hotkey_taken(), "Ctrl+Shift+S is already registered"
    app = subprocess.Popen([str(executable)])
    scene = None
    try:
        window = wait_for(lambda: app_window(app), "isolated smoke build window")
        wait_for(hotkey_taken, "application registered Ctrl+Shift+S")
        initial = set(captures())
        user32.PostMessageW(window, 0x0010, 0, 0)
        wait_for(lambda: not user32.IsWindowVisible(ctypes.c_void_p(window)), "close to tray")
        assert app.poll() is None, "closing the window must keep the tray process alive"
        scene = tk.Tk()
        scene.configure(background="#2864a8")
        scene.attributes("-fullscreen", True)
        scene.attributes("-topmost", True)
        scene.update()
        scene.focus_force()
        scene.update()
        dwm = ctypes.windll.dwmapi
        dwm.DwmFlush()
        time.sleep(0.4)
        keys = (0x11, 0x10, 0x53)
        for key in keys:
            user32.keybd_event(key, 0, 0, 0)
            time.sleep(0.12)
        for key in reversed(keys):
            user32.keybd_event(key, 0, 2, 0)
            time.sleep(0.05)
        new = wait_for(lambda: set(captures()) - initial, "hotkey capture and SQLite commit")
        assert len(new) == 1
        capture_id, width, height = new.pop()
        with Image.open(directory / "images" / f"capture-{capture_id}.png") as image:
            assert image.size == (width, height)
            assert image.convert("RGB").getpixel((width // 2, height // 2)) == (40, 100, 168)
        scene.destroy()
        scene = None
        second = subprocess.Popen([str(executable)])
        try:
            wait_for(lambda: user32.IsWindowVisible(ctypes.c_void_p(window)), "existing instance reopened")
            second.wait(timeout=12)
        finally:
            if second.poll() is None:
                second.terminate()
                second.wait(timeout=10)
        app.terminate()
        app.wait(timeout=10)
        app = subprocess.Popen([str(executable)])
        wait_for(lambda: app_window(app), "restart")
        assert (capture_id, width, height) in captures(), "capture was lost after restart"
        print(f"Smoke passed: close to tray, hotkey capture ({width}x{height}), reopen, restart persistence")
    finally:
        if scene is not None:
            scene.destroy()
        if app.poll() is None:
            app.terminate()
            app.wait(timeout=10)


if __name__ == "__main__":
    main()
