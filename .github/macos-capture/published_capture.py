"""Trigger the packaged app's default capture shortcut once on the hosted fixture."""

from contextlib import closing
import os
from pathlib import Path
import runpy
import sqlite3
import subprocess
import sys
import time
import uuid


SMOKE = runpy.run_path(str(Path(__file__).resolve().parents[2] / "scripts/smoke-published-unix.py"))


def outcome(message):
    print(message, flush=True)
    with Path(os.environ["GITHUB_STEP_SUMMARY"]).open("a", encoding="utf-8") as summary:
        summary.write(message + "\n")


def capture_rows(database):
    with closing(sqlite3.connect(database.as_uri() + "?mode=ro", uri=True, timeout=2)) as conn:
        return conn.execute("SELECT id, width, height, byte_len FROM captures").fetchall()


def wait_for(app, seconds, check):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        if app.poll() is not None:
            raise RuntimeError(f"Published Shotbeam exited with status {app.returncode}")
        result = check()
        if result:
            return result
        time.sleep(0.25)
    return None


def run(work, executable):
    profile = work / "profile"
    profile.mkdir(mode=0o700)
    storage = profile / "Library" / "Application Support" / SMOKE["IDENTIFIER"] / "shotbeam-storage"
    database = storage / "library.sqlite3"
    visible = SMOKE["mac_window_probe"]()
    env = dict(os.environ, HOME=str(profile), CFFIXED_USER_HOME=str(profile))
    log = work / "published-capture.log"
    with log.open("wb") as stream:
        app = subprocess.Popen(
            [str(executable)], cwd=work / "run", env=env,
            stdin=subprocess.DEVNULL, stdout=stream, stderr=subprocess.STDOUT,
            start_new_session=True,
        )
    try:
        if not wait_for(app, 35, lambda: database.is_file() and visible(app.pid)):
            raise RuntimeError("The published app did not create a visible window and SQLite library")
        SMOKE["check_database"](database)
        if capture_rows(database):
            raise RuntimeError("Expected a fresh, empty Shotbeam library")
        print(f"Published Shotbeam PID {app.pid} has a visible window and an empty, valid SQLite library.", flush=True)
        shortcut = subprocess.run([str(work / "fixture"), "shortcut"], timeout=5)
        if shortcut.returncode == 2:
            outcome("**Published app capture blocked.** macOS did not grant the helper event-posting access for the capture shortcut.")
            return
        shortcut.check_returncode()
        print("Posted Shotbeam’s default Command+Shift+S shortcut once.", flush=True)
        rows = wait_for(app, 8, lambda: capture_rows(database))
        if rows is None:
            outcome("**Published app capture unverified.** The shortcut was posted, but no image was saved within 8 seconds. No app-specific Screen Recording result was observed.")
            return
        [(image_id, width, height, byte_len)] = rows
        if str(uuid.UUID(image_id)) != image_id:
            raise RuntimeError("Unexpected capture ID")
        image = storage / "images" / f"capture-{image_id}.png"
        if image.stat().st_size != byte_len:
            raise RuntimeError("Saved image size does not match SQLite")
        print(f"Published Shotbeam saved one capture: {width}x{height}, {byte_len} bytes.", flush=True)
        (work / "capture-path").write_text(str(image), encoding="utf-8")
    finally:
        SMOKE["stop_app"](app)
        with log.open("rb") as stream:
            stream.seek(max(0, log.stat().st_size - 8192))
            contents = stream.read().decode(errors="replace").strip()
            if contents:
                print(contents, file=sys.stderr)


if __name__ == "__main__":
    run(Path(sys.argv[1]), Path(sys.argv[2]))
