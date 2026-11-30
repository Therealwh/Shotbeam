"""Smoke an already verified published NSIS installer on a GitHub-hosted Windows runner.

Usage: python -I scripts/smoke-published-windows.py <absolute installer> <version without v>
"""

import argparse
from contextlib import closing
import ctypes as ct
from ctypes import wintypes as wt
import os
from pathlib import Path
import re
import shutil
import sqlite3
import stat
import subprocess
import sys
import tempfile
import time

if sys.platform == "win32":
    import winreg

PRODUCT = "Shotbeam"
BUNDLE_ID = "app.shotbeam.desktop"
EXE_NAME = "shotbeam.exe"
UNINSTALL = r"Software\Microsoft\Windows\CurrentVersion\Uninstall"
UNINSTALL_KEY = UNINSTALL + rf"\{PRODUCT}"
PUBLISHER_KEY = r"Software\shotbeam"
RUN_KEY = r"Software\Microsoft\Windows\CurrentVersion\Run"
WEBVIEW_KEY = r"Software\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}"


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def poll(check, description, timeout=45):
    deadline = time.monotonic() + timeout
    while True:
        result = check()
        if result:
            return result
        if time.monotonic() >= deadline:
            raise RuntimeError(f"Timed out waiting for {description}")
        time.sleep(0.25)


def bind(dll, name, result, *args):
    function = getattr(dll, name)
    function.restype = result
    function.argtypes = args
    return function


def registry(hive, view, key):
    try:
        with winreg.OpenKey(hive, key, 0, winreg.KEY_READ | view) as opened:
            return {name.casefold(): (value, kind) for name, value, kind in (
                winreg.EnumValue(opened, i) for i in range(winreg.QueryInfoKey(opened)[1])
            )}
    except FileNotFoundError:
        return None


def registry_subkeys(hive, view, key):
    try:
        with winreg.OpenKey(hive, key, 0, winreg.KEY_READ | view) as opened:
            return [winreg.EnumKey(opened, i) for i in range(winreg.QueryInfoKey(opened)[0])]
    except FileNotFoundError:
        return []


def reg_string(values, name):
    value, kind = values.get(name.casefold(), (None, None))
    return value if kind == winreg.REG_SZ else None


def registry_views():
    return (winreg.KEY_WOW64_64KEY, winreg.KEY_WOW64_32KEY)


def same_path(actual, expected):
    return isinstance(actual, str) and os.path.normcase(actual) == os.path.normcase(str(expected))


def registered_path(values, name, path):
    value = reg_string(values, name)
    return same_path(value, path) or same_path(value, f'"{path}"')


def absent(path):
    return not os.path.lexists(path)


def plain_path(path):
    # NSIS and our cleanup must never traverse a reparse point at an owned path.
    try:
        return not path.lstat().st_file_attributes & stat.FILE_ATTRIBUTE_REPARSE_POINT
    except FileNotFoundError:
        return False


def known_folder(shell, folder_id):
    get_folder = bind(shell, "SHGetFolderPathW", ct.c_long,
                      wt.HWND, ct.c_int, wt.HANDLE, wt.DWORD, wt.LPWSTR)
    path = ct.create_unicode_buffer(260)
    require(get_folder(None, folder_id, None, 0, path) == 0, "Cannot resolve Windows app data folder")
    return Path(path.value).resolve(strict=True)


def process_pids(kernel):
    enum = bind(kernel, "K32EnumProcesses", wt.BOOL,
                ct.POINTER(wt.DWORD), wt.DWORD, ct.POINTER(wt.DWORD))
    size = 1024
    used = wt.DWORD()
    while True:
        pids = (wt.DWORD * size)()
        if not enum(pids, ct.sizeof(pids), ct.byref(used)):
            raise ct.WinError(ct.get_last_error())
        if used.value < ct.sizeof(pids):
            return pids[:used.value // ct.sizeof(wt.DWORD)]
        size *= 2


def process_image(kernel, handle):
    query = bind(kernel, "QueryFullProcessImageNameW", wt.BOOL,
                 wt.HANDLE, wt.DWORD, wt.LPWSTR, ct.POINTER(wt.DWORD))
    image = ct.create_unicode_buffer(32768)
    size = wt.DWORD(len(image))
    if query(handle, 0, image, ct.byref(size)):
        return image.value
    return None


def shotbeam_processes(kernel):
    open_process = bind(kernel, "OpenProcess", wt.HANDLE, wt.DWORD, wt.BOOL, wt.DWORD)
    close = bind(kernel, "CloseHandle", wt.BOOL, wt.HANDLE)
    matches = {}
    for pid in process_pids(kernel):
        handle = open_process(0x1000, False, pid)  # QUERY_LIMITED_INFORMATION
        if handle:
            try:
                image = process_image(kernel, handle)
                if image and Path(image).name.casefold() == EXE_NAME:
                    matches[pid] = image
            finally:
                close(handle)
    return matches


def stop_owned(kernel, pid, exe):
    open_process = bind(kernel, "OpenProcess", wt.HANDLE, wt.DWORD, wt.BOOL, wt.DWORD)
    close = bind(kernel, "CloseHandle", wt.BOOL, wt.HANDLE)
    wait = bind(kernel, "WaitForSingleObject", wt.DWORD, wt.HANDLE, wt.DWORD)
    terminate = bind(kernel, "TerminateProcess", wt.BOOL, wt.HANDLE, wt.UINT)
    handle = open_process(0x101001, False, pid)  # SYNCHRONIZE | QUERY_LIMITED_INFORMATION | TERMINATE
    if not handle:
        if ct.get_last_error() == 87:  # Process already exited.
            return
        raise ct.WinError(ct.get_last_error())
    try:
        if wait(handle, 0) == 0:
            return
        # Check the image using the handle that will be terminated, even if the PID was reused.
        require(same_path(process_image(kernel, handle), exe), f"PID {pid} is outside the owned install path")
        require(terminate(handle, 0) and wait(handle, 10_000) == 0, f"Could not stop owned PID {pid}")
    finally:
        close(handle)


def visible_window(user, dwm, pid):
    callback_type = ct.WINFUNCTYPE(wt.BOOL, wt.HWND, wt.LPARAM)
    enum = bind(user, "EnumWindows", wt.BOOL, callback_type, wt.LPARAM)
    owner = bind(user, "GetWindowThreadProcessId", wt.DWORD, wt.HWND, ct.POINTER(wt.DWORD))
    title = bind(user, "GetWindowTextW", ct.c_int, wt.HWND, wt.LPWSTR, ct.c_int)
    visible = bind(user, "IsWindowVisible", wt.BOOL, wt.HWND)
    iconic = bind(user, "IsIconic", wt.BOOL, wt.HWND)
    monitor = bind(user, "MonitorFromWindow", wt.HANDLE, wt.HWND, wt.DWORD)
    client = bind(user, "GetClientRect", wt.BOOL, wt.HWND, ct.POINTER(wt.RECT))
    attribute = bind(dwm, "DwmGetWindowAttribute", ct.c_long,
                     wt.HWND, wt.DWORD, ct.c_void_p, wt.DWORD)
    matches = []

    @callback_type
    def collect(hwnd, _):
        window_pid = wt.DWORD()
        owner(hwnd, ct.byref(window_pid))
        if window_pid.value == pid and visible(hwnd) and not iconic(hwnd) and monitor(hwnd, 0):
            text, rect, cloaked = ct.create_unicode_buffer(256), wt.RECT(), wt.DWORD()
            if (title(hwnd, text, len(text)) and text.value == PRODUCT
                    and client(hwnd, ct.byref(rect)) and rect.right > 0 and rect.bottom > 0
                    and attribute(hwnd, 14, ct.byref(cloaked), ct.sizeof(cloaked)) == 0
                    and not cloaked.value):  # DWMWA_CLOAKED
                matches.append(hwnd)
        return True

    if not enum(collect, 0):
        raise ct.WinError(ct.get_last_error())
    return next(iter(matches), None)


def run_snapshot():
    return tuple(registry(winreg.HKEY_CURRENT_USER, view, RUN_KEY) for view in registry_views())


def preflight(user, kernel, profiles):
    class Flags(ct.Structure):
        _fields_ = [("inherit", wt.BOOL), ("reserved", wt.BOOL), ("flags", wt.DWORD)]

    station = bind(user, "GetProcessWindowStation", wt.HANDLE)
    query = bind(user, "GetUserObjectInformationW", wt.BOOL,
                 wt.HANDLE, ct.c_int, ct.c_void_p, wt.DWORD, ct.POINTER(wt.DWORD))
    flags, needed = Flags(), wt.DWORD()
    require(query(station(), 1, ct.byref(flags), ct.sizeof(flags), ct.byref(needed)) and flags.flags & 1,
            "Runner has no visible Windows window station")  # UOI_FLAGS / WSF_VISIBLE
    require(all(absent(path) for path in profiles), "Shotbeam app data already exists")
    require(not shotbeam_processes(kernel), "Shotbeam is already running")
    webview_versions = []
    for hive in (winreg.HKEY_CURRENT_USER, winreg.HKEY_LOCAL_MACHINE):
        for view in registry_views():
            require(registry(hive, view, UNINSTALL_KEY) is None
                    and registry(hive, view, PUBLISHER_KEY) is None,
                    "Shotbeam installer registration already exists")
            # NSIS can also detect and remove a previous MSI by its display name.
            for key in registry_subkeys(hive, view, UNINSTALL):
                values = registry(hive, view, UNINSTALL + "\\" + key) or {}
                name = reg_string(values, "DisplayName") or ""
                require(name.casefold() != PRODUCT.casefold(), "An existing Shotbeam installation is registered")
            version = reg_string(registry(hive, view, WEBVIEW_KEY) or {}, "pv")
            if version and version != "0.0.0.0":
                webview_versions.append(version)
    require(webview_versions, "Runner has no registered WebView2 runtime")
    before = run_snapshot()
    require(all(not ({PRODUCT.casefold(), BUNDLE_ID} & (values or {}).keys()) for values in before),
            "Shotbeam already has a startup registration")
    return before


def owned_registration(installed, uninstaller):
    entries = []
    for view in registry_views():
        require(registry(winreg.HKEY_LOCAL_MACHINE, view, UNINSTALL_KEY) is None
                and registry(winreg.HKEY_LOCAL_MACHINE, view, PUBLISHER_KEY) is None,
                "Unexpected machine-wide Shotbeam registration")
        entry = registry(winreg.HKEY_CURRENT_USER, view, UNINSTALL_KEY)
        if entry is not None:
            require(registered_path(entry, "InstallLocation", installed)
                    and registered_path(entry, "UninstallString", uninstaller),
                    "Shotbeam registration points outside the owned install path")
            entries.append(entry)
        publisher = registry(winreg.HKEY_CURRENT_USER, view, PUBLISHER_KEY + rf"\{PRODUCT}")
        if publisher is not None and "" in publisher:
            require(registered_path(publisher, "", installed),
                    "Shotbeam publisher registration points outside the owned install path")
    return entries


def database_ready(database):
    if not database.is_file():
        return False
    require(all(plain_path(path) for path in (database, database.parent, database.parent.parent)),
            "Shotbeam database is outside the fresh profile")
    try:
        with closing(sqlite3.connect(database.as_uri() + "?mode=ro", uri=True, timeout=0.5)) as connection:
            version, = connection.execute("PRAGMA user_version").fetchone()
            tables = {name for (name,) in connection.execute("SELECT name FROM sqlite_schema WHERE type='table'")}
            if version < 1 or not {"captures", "settings"} <= tables:
                return False
            require(connection.execute("PRAGMA quick_check").fetchall() == [("ok",)],
                    "Shotbeam SQLite quick_check failed")
            return version
    except sqlite3.OperationalError as error:
        if error.sqlite_errorcode in (sqlite3.SQLITE_BUSY, sqlite3.SQLITE_LOCKED):
            return False
        raise


def cleanup(kernel, installed, exe, uninstaller, profiles, before, root, env):
    for pid, image in shotbeam_processes(kernel).items():
        if same_path(image, exe):
            stop_owned(kernel, pid, exe)
    entries = owned_registration(installed, uninstaller)
    if not absent(uninstaller):
        require(plain_path(installed) and plain_path(uninstaller) and uninstaller.is_file(),
                "Refusing to run an uninstaller outside the owned install directory")
        require(all(absent(path) or plain_path(path) for path in profiles),
                "Refusing to uninstall with redirected Shotbeam app data")
        subprocess.run([str(uninstaller), "/S", "/DELETEAPPDATA"], cwd=root, env=env, check=True, timeout=90)
    else:
        require(not entries and absent(exe), "The installer left files or registration without an owned uninstaller")

    # The NSIS launcher can exit before the temporary uninstaller finishes.
    poll(lambda: absent(installed) and all(
        registry(winreg.HKEY_CURRENT_USER, view, key) is None
        for view in registry_views() for key in (UNINSTALL_KEY, PUBLISHER_KEY)
    ), "NSIS to remove the owned installation and registration", timeout=60)

    def remove_profiles():
        for path in profiles:
            if not absent(path):
                require(plain_path(path) and path.is_dir(), f"Refusing to remove redirected app data at {path}")
                try:
                    shutil.rmtree(path)
                except (FileNotFoundError, PermissionError):
                    pass  # Allow WebView2 time to release its files.
        return all(absent(path) for path in profiles)

    poll(remove_profiles, "Shotbeam app data cleanup", timeout=30)
    require(run_snapshot() == before, "HKCU Run values changed during the smoke")
    print("Removed the owned installation, registry entries, and app data", flush=True)


def exercise(installer, version, root, profiles, database, before, user, kernel, dwm):
    installed = root / "installed"
    exe, uninstaller = installed / EXE_NAME, installed / "uninstall.exe"
    require(absent(installed), "Temporary installation path must be unused")
    require(not any(char in str(installed) for char in '"\r\n'), "Install path cannot be passed safely to NSIS")
    runtime_temp = root / "runtime-temp"
    runtime_temp.mkdir()
    allowed = {"SYSTEMROOT", "WINDIR", "SYSTEMDRIVE", "PATH", "PATHEXT", "COMSPEC", "PROGRAMFILES",
               "PROGRAMFILES(X86)", "PROGRAMW6432", "PROGRAMDATA", "LOCALAPPDATA", "APPDATA", "USERPROFILE",
               "HOMEDRIVE", "HOMEPATH", "USERNAME", "PROCESSOR_ARCHITECTURE", "NUMBER_OF_PROCESSORS"}
    env = {key: value for key, value in os.environ.items() if key.upper() in allowed}
    env.update(TEMP=str(runtime_temp), TMP=str(runtime_temp))

    try:
        # NSIS requires /D last and unquoted, even for an install path with spaces.
        command = subprocess.list2cmdline([str(installer), "/S", "/NS"]) + f" /D={installed}"
        subprocess.run(command, executable=str(installer), cwd=root, env=env, check=True, timeout=120)
        entries = owned_registration(installed, uninstaller)
        require(entries and all(reg_string(entry, "DisplayVersion") == version for entry in entries),
                f"Expected NSIS registration for Shotbeam {version} at {installed}")
        require(plain_path(installed) and all(plain_path(path) and path.is_file() for path in (exe, uninstaller)),
                "NSIS did not create an executable and uninstaller at the owned path")
        print(f"Installed Shotbeam {version} at {installed}", flush=True)

        app = subprocess.Popen([str(exe)], cwd=installed, env=env)

        def check_startup():
            require(app.poll() is None, f"Shotbeam exited during startup with code {app.returncode}")
            hwnd = visible_window(user, dwm, app.pid)
            schema = database_ready(database) if hwnd else None
            if schema:
                require(same_path(shotbeam_processes(kernel).get(app.pid), exe) and app.poll() is None,
                        "Visible window does not belong to the installed Shotbeam executable")
                return hwnd, schema
            return None

        hwnd, schema = poll(check_startup, "visible Shotbeam main window and readable SQLite library", timeout=60)
        print(f"Verified visible main window {hwnd:#x} from PID {app.pid} and SQLite schema {schema}", flush=True)
    finally:
        cleanup(kernel, installed, exe, uninstaller, profiles, before, root, env)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("installer", type=Path, help="absolute path to the verified published NSIS installer")
    parser.add_argument("version", help="expected registered version without a leading v")
    args = parser.parse_args()
    if not args.installer.is_absolute() or args.installer.suffix.lower() != ".exe":
        parser.error("installer must be an absolute .exe path")
    if not re.fullmatch(r"(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)(?:-[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?",
                        args.version):
        parser.error("version must be a release version without a leading v")
    require(sys.platform == "win32" and os.environ.get("RUNNER_OS") == "Windows"
            and os.environ.get("GITHUB_ACTIONS") == "true"
            and os.environ.get("RUNNER_ENVIRONMENT") == "github-hosted"
            and os.environ.get("RUNNER_ARCH") == "X64",
            "This smoke requires a disposable GitHub-hosted Windows x64 runner")
    installer = args.installer.resolve(strict=True)
    require(installer.is_file(), "Installer must be a file")
    runner_temp = Path(os.environ["RUNNER_TEMP"])
    require(runner_temp.is_absolute(), "RUNNER_TEMP must be absolute")
    runner_temp = runner_temp.resolve(strict=True)
    user = ct.WinDLL("user32", use_last_error=True)
    kernel = ct.WinDLL("kernel32", use_last_error=True)
    shell = ct.WinDLL("shell32", use_last_error=True)
    dwm = ct.WinDLL("dwmapi", use_last_error=True)
    local = known_folder(shell, 0x1C)  # CSIDL_LOCAL_APPDATA
    roaming = known_folder(shell, 0x1A)  # CSIDL_APPDATA
    profiles = (local / BUNDLE_ID, roaming / BUNDLE_ID)
    require(all(absent(path) for path in (local / PRODUCT, local / "Programs" / PRODUCT)),
            "A default Shotbeam installation directory already exists")
    before = preflight(user, kernel, profiles)
    database = profiles[0] / "shotbeam-storage" / "library.sqlite3"
    with tempfile.TemporaryDirectory(prefix="shotbeam-published-", dir=runner_temp) as directory:
        exercise(installer, args.version, Path(directory), profiles, database, before, user, kernel, dwm)
    print(f"PASS published Windows installer for Shotbeam {args.version}", flush=True)


if __name__ == "__main__":
    main()
