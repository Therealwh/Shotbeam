"""Launch a published Shotbeam package in an isolated runner profile."""

from contextlib import closing, suppress
import ctypes as ct
import os
from pathlib import Path
import plistlib
import signal
import sqlite3
import subprocess
import sys
import time


IDENTIFIER = "app.shotbeam.desktop"


def bundle_executable(bundle, version):
    contents = bundle / "Contents"
    with (contents / "Info.plist").open("rb") as file:
        info = plistlib.load(file)
    if info.get("CFBundleIdentifier") != IDENTIFIER:
        raise RuntimeError("Unexpected macOS bundle identifier")
    if info.get("CFBundleShortVersionString") != version:
        raise RuntimeError("macOS bundle version does not match the release")
    name = info.get("CFBundleExecutable")
    if not isinstance(name, str) or Path(name).name != name or name in {"", ".", ".."}:
        raise RuntimeError("Invalid CFBundleExecutable")
    executable = (contents / "MacOS" / name).resolve(strict=True)
    if executable.parent != contents.resolve() / "MacOS":
        raise RuntimeError("macOS bundle executable points outside Contents/MacOS")
    print(executable)


def check_database(database):
    # Read-only URI mode prevents the smoke check itself from creating the file.
    with closing(sqlite3.connect(database.as_uri() + "?mode=ro", uri=True, timeout=2)) as conn:
        if conn.execute("PRAGMA integrity_check").fetchall() != [("ok",)]:
            raise RuntimeError("Shotbeam SQLite integrity check failed")
        if conn.execute("PRAGMA application_id").fetchone() != (0x53424541,):
            raise RuntimeError("SQLite application ID does not match Shotbeam")
        if conn.execute("PRAGMA user_version").fetchone()[0] < 1:
            raise RuntimeError("Shotbeam SQLite schema was not initialized")
        conn.execute("SELECT id, width, height FROM captures LIMIT 1").fetchall()
        conn.execute("SELECT 1 FROM settings LIMIT 1").fetchall()


def x11_window(group):
    matches = subprocess.run(
        ["xdotool", "search", "--onlyvisible", "--name", "^Shotbeam$"],
        capture_output=True, text=True, timeout=3,
    )
    for window in matches.stdout.splitlines():
        owner = subprocess.run(
            ["xdotool", "getwindowpid", window],
            capture_output=True, text=True, timeout=3,
        )
        if owner.returncode == 0 and owner.stdout.strip().isdigit():
            with suppress(ProcessLookupError):
                # AppRun can launch the GTK executable as a child.
                if os.getpgid(int(owner.stdout)) == group:
                    return True
    return False


def mac_window_probe():
    # On-screen window owner, layer and bounds are available without granting
    # Accessibility or Screen Recording access. Window titles can be redacted.
    core = ct.CDLL("/System/Library/Frameworks/CoreFoundation.framework/CoreFoundation")
    graphics = ct.CDLL("/System/Library/Frameworks/CoreGraphics.framework/CoreGraphics")

    class Rect(ct.Structure):
        _fields_ = [("x", ct.c_double), ("y", ct.c_double),
                    ("width", ct.c_double), ("height", ct.c_double)]

    core.CFArrayGetCount.argtypes = [ct.c_void_p]
    core.CFArrayGetCount.restype = ct.c_long
    core.CFArrayGetValueAtIndex.argtypes = [ct.c_void_p, ct.c_long]
    core.CFArrayGetValueAtIndex.restype = ct.c_void_p
    core.CFDictionaryGetValue.argtypes = [ct.c_void_p, ct.c_void_p]
    core.CFDictionaryGetValue.restype = ct.c_void_p
    core.CFNumberGetValue.argtypes = [ct.c_void_p, ct.c_int, ct.c_void_p]
    core.CFNumberGetValue.restype = ct.c_bool
    core.CFRelease.argtypes = [ct.c_void_p]
    core.CFRelease.restype = None
    graphics.CGWindowListCopyWindowInfo.argtypes = [ct.c_uint32, ct.c_uint32]
    graphics.CGWindowListCopyWindowInfo.restype = ct.c_void_p
    graphics.CGRectMakeWithDictionaryRepresentation.argtypes = [ct.c_void_p, ct.POINTER(Rect)]
    graphics.CGRectMakeWithDictionaryRepresentation.restype = ct.c_bool
    owner_key = ct.c_void_p.in_dll(graphics, "kCGWindowOwnerPID")
    layer_key = ct.c_void_p.in_dll(graphics, "kCGWindowLayer")
    bounds_key = ct.c_void_p.in_dll(graphics, "kCGWindowBounds")

    def number(window, key):
        value = core.CFDictionaryGetValue(window, key)
        integer = ct.c_int32()
        if value and core.CFNumberGetValue(value, 3, ct.byref(integer)):  # kCFNumberSInt32Type
            return integer.value
        return None

    def visible(pid):
        # kCGWindowListOptionOnScreenOnly, kCGNullWindowID
        windows = graphics.CGWindowListCopyWindowInfo(1, 0)
        if not windows:
            raise RuntimeError("The macOS runner has no accessible WindowServer session")
        try:
            for index in range(core.CFArrayGetCount(windows)):
                window = core.CFArrayGetValueAtIndex(windows, index)
                if number(window, owner_key) != pid or number(window, layer_key) != 0:
                    continue
                bounds = core.CFDictionaryGetValue(window, bounds_key)
                rect = Rect()
                if bounds and graphics.CGRectMakeWithDictionaryRepresentation(bounds, ct.byref(rect)):
                    if rect.width >= 310 and rect.height >= 260:
                        return True
            return False
        finally:
            core.CFRelease(windows)

    return visible


def stop_app(app):
    # A separate session owns AppRun and the application's WebKit children.
    with suppress(ProcessLookupError):
        os.killpg(app.pid, signal.SIGTERM)
    try:
        app.wait(timeout=5)
    finally:
        with suppress(ProcessLookupError):
            os.killpg(app.pid, signal.SIGKILL)
        app.wait(timeout=5)


def run(format_name, work, executable):
    profile = work / "profile"
    profile.mkdir(mode=0o700)
    env = os.environ.copy()
    env["HOME"] = str(profile)
    if format_name == "dmg":
        env["CFFIXED_USER_HOME"] = str(profile)
        data_dir = profile / "Library" / "Application Support"
        visible = mac_window_probe()
    else:
        for variable in ("WAYLAND_DISPLAY", "WAYLAND_SOCKET"):
            env.pop(variable, None)
        for kind in ("CACHE", "CONFIG", "DATA", "STATE", "RUNTIME"):
            directory = profile / kind.lower()
            directory.mkdir(mode=0o700)
            env[f"XDG_{kind}_HOME" if kind != "RUNTIME" else "XDG_RUNTIME_DIR"] = str(directory)
        env.update(GDK_BACKEND="x11", XDG_SESSION_TYPE="x11")
        data_dir = profile / "data"
        visible = x11_window
    database = data_dir / IDENTIFIER / "shotbeam-storage" / "library.sqlite3"
    log_path = work / "app.log"
    app = None
    try:
        with log_path.open("wb") as log:
            app = subprocess.Popen(
                [str(executable)], cwd=work / "run", env=env,
                stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT,
                start_new_session=True,
            )
        deadline = time.monotonic() + 35
        while time.monotonic() < deadline:
            if app.poll() is not None:
                raise RuntimeError(f"Shotbeam exited during startup with status {app.returncode}")
            if database.is_file() and visible(app.pid):
                check_database(database)
                if app.poll() is not None:
                    raise RuntimeError(f"Shotbeam exited after startup with status {app.returncode}")
                print("Found Shotbeam's visible main window and verified its SQLite library.")
                break
            time.sleep(0.25)
        else:
            raise RuntimeError(f"Timed out waiting for Shotbeam's main window and SQLite library (database exists: {database.is_file()})")
    finally:
        if app is not None:
            stop_app(app)
        if log_path.is_file():
            with log_path.open("rb") as log:
                log.seek(max(0, log_path.stat().st_size - 8192))
                contents = log.read().decode(errors="replace")
            if contents.strip():
                print(contents.rstrip(), file=sys.stderr)


def interrupted(signum, _frame):
    raise SystemExit(128 + signum)


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, interrupted)
    command, *args = sys.argv[1:]
    if command == "bundle":
        bundle_executable(Path(args[0]), args[1])
    elif command == "run":
        run(args[0], Path(args[1]).resolve(strict=True), Path(args[2]))
    else:
        raise SystemExit(f"Unknown smoke command: {command}")
