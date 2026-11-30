"""SB-801. Run through the Windows updater smoke workflow on test/windows-updater-smoke.

Both release builds use the checked-out Shotbeam code. Only the version and
fixture configuration differ. All build inputs generated here live in RUNNER_TEMP.
"""

import ctypes
from ctypes import wintypes
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import re
import shutil
import socket
import ssl
import subprocess
import tempfile
import threading
import time
import uuid
import winreg

REPO = Path(__file__).resolve().parents[1]
RUN_KEY = r"Software\Microsoft\Windows\CurrentVersion\Run"
WEBVIEW_KEY = r"Software\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}"
OLD, NEW = "0.1.0", "0.1.1"
NOTES = "SB-801 disposable signed NSIS update"


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def run(args, cwd, env, timeout=90, private=False):
    result = subprocess.run(
        [str(arg) for arg in args], cwd=cwd, env=env, timeout=timeout,
        stdout=subprocess.DEVNULL if private else None,
        stderr=subprocess.DEVNULL if private else None,
    )
    require(result.returncode == 0, f"{Path(args[0]).name} exited with {result.returncode}")


def once(text, old, new):
    require(text.count(old) == 1, f"Expected one occurrence of {old!r} in fixture input")
    return text.replace(old, new, 1)


def patch(path, old, new):
    path.write_text(once(path.read_text(encoding="utf-8"), old, new), encoding="utf-8")


def write_json(path, data):
    path.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")


def sha(path):
    with path.open("rb") as file:
        return hashlib.file_digest(file, "sha256").hexdigest()


def poll(fn, description, timeout=45):
    until = time.monotonic() + timeout
    while time.monotonic() < until:
        result = fn()
        if result:
            return result
        time.sleep(0.25)
    raise RuntimeError(f"Timed out waiting for {description}")


def reg(key, view=winreg.KEY_WOW64_64KEY, hive=winreg.HKEY_CURRENT_USER):
    try:
        with winreg.OpenKey(hive, key, 0, winreg.KEY_READ | view) as opened:
            return {name: (value, kind) for name, value, kind in (
                winreg.EnumValue(opened, index) for index in range(winreg.QueryInfoKey(opened)[1])
            )}
    except FileNotFoundError:
        return None


def run_snapshot():
    return tuple(reg(RUN_KEY, view) for view in (winreg.KEY_WOW64_64KEY, winreg.KEY_WOW64_32KEY))


def preflight():
    require(os.environ.get("GITHUB_ACTIONS") == "true"
            and os.environ.get("RUNNER_ENVIRONMENT") == "github-hosted"
            and os.environ.get("RUNNER_ARCH") == "X64",
            "This smoke requires a disposable GitHub-hosted Windows x64 runner")
    # UOI_FLAGS / WSF_VISIBLE: refuse a service session with no interactive window station.
    class Flags(ctypes.Structure):
        _fields_ = [("inherit", wintypes.BOOL), ("reserved", wintypes.BOOL), ("flags", wintypes.DWORD)]

    user = ctypes.WinDLL("user32", use_last_error=True)
    user.GetProcessWindowStation.restype = wintypes.HANDLE
    user.GetUserObjectInformationW.argtypes = [
        wintypes.HANDLE, ctypes.c_int, ctypes.c_void_p, wintypes.DWORD, ctypes.POINTER(wintypes.DWORD)
    ]
    info, needed = Flags(), wintypes.DWORD()
    require(user.GetUserObjectInformationW(user.GetProcessWindowStation(), 1, ctypes.byref(info),
                                          ctypes.sizeof(info), ctypes.byref(needed)) and info.flags & 1,
            "Runner has no visible Windows window station for WebView2/NSIS relaunch")
    for hive in (winreg.HKEY_LOCAL_MACHINE, winreg.HKEY_CURRENT_USER):
        for view in (winreg.KEY_WOW64_64KEY, winreg.KEY_WOW64_32KEY):
            version = (reg(WEBVIEW_KEY, view, hive) or {}).get("pv", (None,))[0]
            if version and version != "0.0.0.0":
                print(f"WebView2 runtime {version}", flush=True)
                return
    raise RuntimeError("Runner has no registered WebView2 runtime")


def openssl_path():
    # Git for Windows on the hosted image ships its own OpenSSL, even if off PATH.
    git = shutil.which("git.exe")
    candidates = [shutil.which("openssl.exe"),
                  Path(git).parent.parent / "mingw64/bin/openssl.exe" if git else None,
                  Path(os.environ["ProgramFiles"]) / "Git/mingw64/bin/openssl.exe"]
    found = next((Path(path) for path in candidates if path and Path(path).is_file()), None)
    require(found, "OpenSSL was not found on PATH or in Git for Windows")
    return found


def issue_certificates(keys, env):
    openssl = openssl_path()
    run([openssl, "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-sha256", "-days", "1",
         "-subj", "/CN=SB-801 smoke CA", "-addext", "basicConstraints=critical,CA:TRUE,pathlen:0",
         "-addext", "keyUsage=critical,keyCertSign,cRLSign", "-keyout", "ca.key", "-out", "ca.pem"], keys, env, private=True)
    run([openssl, "req", "-new", "-newkey", "rsa:2048", "-nodes", "-sha256",
         "-subj", "/CN=localhost", "-keyout", "server.key", "-out", "server.csr"], keys, env, private=True)
    (keys / "server.ext").write_text(
        "basicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\n"
        "extendedKeyUsage=serverAuth\nsubjectAltName=IP:127.0.0.1\n", encoding="ascii")
    run([openssl, "x509", "-req", "-in", "server.csr", "-CA", "ca.pem", "-CAkey", "ca.key",
         "-CAcreateserial", "-out", "server.pem", "-days", "1", "-sha256", "-extfile", "server.ext"], keys, env, private=True)
    (keys / "ca.key").unlink()
    tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    tls.load_cert_chain(keys / "server.pem", keys / "server.key")
    (keys / "server.key").unlink()
    return tls


def prepare(desktop, profile, installed, identity, public_key, cdp_port):
    tauri = desktop / "src-tauri"
    config_path = tauri / "tauri.conf.json"
    config = json.loads(config_path.read_text(encoding="utf-8"))
    require(config["plugins"]["updater"]["requireSignedVersion"] is True, "Signed-version policy must stay enabled")
    config.update(productName=identity, mainBinaryName=identity, identifier=f"app.shotbeam.{identity}")
    config["app"]["appDirectoriesOverride"] = str(profile)
    for window in config["app"]["windows"]:
        window.pop("dataDirectory", None)
    main = next(window for window in config["app"]["windows"] if window["label"] == "main")
    main.update(title=identity, additionalBrowserArgs=(
        f"--remote-debugging-port={cdp_port} --remote-debugging-address=127.0.0.1 "
        "--disable-background-networking --no-first-run --no-default-browser-check"
    ))
    # CDP reports the document title, independently of the native window title.
    patch(desktop / "index.html", "<title>Shotbeam</title>", f"<title>{identity}</title>")
    config["bundle"].update(publisher=identity, targets=["nsis"], createUpdaterArtifacts=False)
    config["bundle"]["windows"] = {
        "webviewInstallMode": {"type": "skip"},
        "nsis": {"installerHooks": "nsis-hooks.nsh", "installMode": "currentUser"},
    }
    config["plugins"]["updater"].update(pubkey=public_key)
    # The app's uninstall hook deletes a Run value. Replace it with path guards in the copy.
    (tauri / "nsis-hooks.nsh").write_text("\n".join(
        f'!macro NSIS_HOOK_{stage}\n  ${{If}} $INSTDIR != "{installed}"\n'
        f'    Abort "SB-801 {stage} path mismatch"\n  ${{EndIf}}\n!macroend\n'
        for stage in ("PREINSTALL", "PREUNINSTALL")
    ), encoding="utf-8")
    # Scope trust to the two updater HTTPS clients. Retain TLS verification and the real updater/IPC.
    lock_path = tauri / "Cargo.lock"
    lock = lock_path.read_text(encoding="utf-8")
    reqwest = re.findall(r'(?m)^name = "reqwest"\nversion = "([^"]+)"$', lock)
    require(reqwest == ["0.13.5"], "Review the fixture TLS configuration for the updated reqwest lock")
    patch(tauri / "Cargo.toml", 'tauri-plugin-updater = "=2.14.1"',
          'tauri-plugin-updater = "=2.14.1"\nreqwest = { version = "=0.13.5", default-features = false }')
    match = re.search(r'(?ms)^name = "shotbeam"\n.*?(?=^\[\[package\]\]|\Z)', lock)
    require(match, "Shotbeam package was not found in Cargo.lock")
    package = match.group()
    lock_path.write_text(once(lock, package, once(package, ' "image",\n', ' "image",\n "reqwest",\n')), encoding="utf-8")
    patch(tauri / "src/updates.rs", "            client\n                .https_only(true)",
          """            let ca = reqwest::Certificate::from_pem(include_bytes!("../smoke-ca.pem"))
                .expect("valid SB-801 fixture certificate");
            client
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .tls_certs_only([ca])
                .https_only(true)""")
    return config


def build(desktop, version, config, identity, env, artifacts, node, cli):
    tauri = desktop / "src-tauri"
    config["version"] = version
    write_json(tauri / "tauri.conf.json", config)
    if version == NEW:
        patch(tauri / "Cargo.toml", f'name = "shotbeam"\nversion = "{OLD}"',
              f'name = "shotbeam"\nversion = "{NEW}"')
        patch(tauri / "Cargo.lock", f'name = "shotbeam"\nversion = "{OLD}"',
              f'name = "shotbeam"\nversion = "{NEW}"')
    run([node, cli, "build", "--ci", "--no-sign", "--bundles", "nsis", "--", "--locked"], desktop, env, timeout=1200)
    release = Path(env["CARGO_TARGET_DIR"]) / "release"
    nsis = release / "nsis/x64"
    installer = nsis / "installer.nsi"
    template = installer.read_text(encoding="utf-8-sig")
    defines = {"PRODUCTNAME": identity, "MANUFACTURER": identity, "MAINBINARYNAME": identity,
               "BUNDLEID": f"app.shotbeam.{identity}", "VERSION": version, "INSTALLMODE": "currentUser",
               "MINIMUMWEBVIEW2VERSION": "", "OUTFILE": "nsis-output.exe"}
    for name, value in defines.items():
        require(f'!define {name} "{value}"' in template, f"Unexpected NSIS definition for {name}")
    require('!define INSTALLWEBVIEW2MODE ""' in template, "NSIS must not install or upgrade WebView2")
    # Tauri's generated installer also has a legacy Run deletion. Leave upgrade and relaunch unchanged.
    template = once(template, f'    DeleteRegValue HKCU "{RUN_KEY}" "${{PRODUCTNAME}}"',
                    "    ; SB-801 leaves Windows Run values untouched.")
    require(RUN_KEY not in template and "NSIS_HOOK_PREINSTALL" in template and "NSIS_HOOK_PREUNINSTALL" in template,
            "Review isolation for the changed NSIS template")
    installer.write_text(template, encoding="utf-8-sig")
    cache = Path(env["LOCALAPPDATA"]) / "tauri"
    compilers = sorted(cache.glob("NSIS-*/makensis.exe")) or list(cache.glob("NSIS/makensis.exe"))
    require(len(compilers) == 1, "Cannot identify the makensis executable in the Tauri cache")
    (nsis / "nsis-output.exe").unlink(missing_ok=True)
    run([compilers[0], "/V2", "/DADDITIONALPLUGINSPATH=.", installer], nsis, env, timeout=180)
    setup = artifacts / f"setup-{version}.exe"
    shutil.copyfile(nsis / "nsis-output.exe", setup)
    payload_sha = sha(release / f"{identity}.exe")
    print(f"Built NSIS {version} SHA-256 {sha(setup)}; app SHA-256 {payload_sha}", flush=True)
    return setup, payload_sha


def process_api():
    api = ctypes.WinDLL("kernel32", use_last_error=True)
    api.K32EnumProcesses.argtypes = [ctypes.POINTER(wintypes.DWORD), wintypes.DWORD,
                                    ctypes.POINTER(wintypes.DWORD)]
    api.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
    api.OpenProcess.restype = wintypes.HANDLE
    api.QueryFullProcessImageNameW.argtypes = [
        wintypes.HANDLE, wintypes.DWORD, wintypes.LPWSTR, ctypes.POINTER(wintypes.DWORD)
    ]
    api.CloseHandle.argtypes = [wintypes.HANDLE]
    return api


def process_path(api, handle):
    path = ctypes.create_unicode_buffer(32768)
    size = wintypes.DWORD(len(path))
    if api.QueryFullProcessImageNameW(handle, 0, path, ctypes.byref(size)):
        return path.value
    return None


def processes(exe):
    api = process_api()
    capacity = 1024
    written = wintypes.DWORD()
    while True:
        pids = (wintypes.DWORD * capacity)()
        if not api.K32EnumProcesses(pids, ctypes.sizeof(pids), ctypes.byref(written)):
            raise ctypes.WinError(ctypes.get_last_error())
        if written.value < ctypes.sizeof(pids):
            break
        capacity *= 2
    matches = []
    for pid in pids[:written.value // ctypes.sizeof(wintypes.DWORD)]:
        handle = api.OpenProcess(0x1000, False, pid)  # QUERY_LIMITED_INFORMATION
        if handle:
            try:
                if same_path(process_path(api, handle), exe):
                    matches.append(pid)
            finally:
                api.CloseHandle(handle)
    return matches


def same_path(actual, expected):
    return actual is not None and os.path.normcase(actual) == os.path.normcase(str(expected))


def stop_owned(pid, exe):
    # Query and terminate using the same process handle to avoid terminating a reused PID.
    api = process_api()
    api.TerminateProcess.argtypes = [wintypes.HANDLE, wintypes.UINT]
    api.WaitForSingleObject.argtypes = [wintypes.HANDLE, wintypes.DWORD]
    handle = api.OpenProcess(0x101001, False, pid)  # SYNCHRONIZE | QUERY_LIMITED_INFORMATION | TERMINATE
    if not handle:
        if ctypes.get_last_error() == 87:  # PID already exited
            return
        raise ctypes.WinError(ctypes.get_last_error())
    try:
        if api.WaitForSingleObject(handle, 0) == 0:
            return
        require(same_path(process_path(api, handle), exe),
                "Refusing to terminate a process outside the owned install path")
        require(api.TerminateProcess(handle, 0) and api.WaitForSingleObject(handle, 10_000) == 0,
                f"Could not stop owned app PID {pid}")
    finally:
        api.CloseHandle(handle)


def exercise(root, installed, profile, identity, node, cdp_port, server, builds, requests, env):
    exe, uninstaller = installed / f"{identity}.exe", installed / "uninstall.exe"
    uninstall_key = rf"Software\Microsoft\Windows\CurrentVersion\Uninstall\{identity}"
    publisher_key = rf"Software\{identity}"
    require(not installed.exists() and reg(uninstall_key) is None and reg(publisher_key) is None,
            "Fixture install directory and registration must be unused")
    before = run_snapshot()
    env = dict(env, TEMP=str(root / "runtime-temp"), TMP=str(root / "runtime-temp"))
    (root / "runtime-temp").mkdir()

    def installed_version(version):
        metadata = reg(uninstall_key) or {}
        require(metadata.get("DisplayVersion", (None,))[0] == version, f"NSIS registration is not {version}")
        require(same_path(metadata["InstallLocation"][0].strip('"'), installed)
                and same_path(metadata["UninstallString"][0].strip('"'), uninstaller), "Wrong NSIS install path")
        require(sha(exe) == builds[version][1], f"Installed executable does not match the {version} release")
        print(f"Verified NSIS {version} registration and installed executable hash", flush=True)

    ui = Path(__file__).with_suffix(".mjs")
    thread = threading.Thread(target=server.serve_forever)
    thread.start()
    try:
        # NSIS requires /D last, with the path unquoted even when it contains spaces.
        command = subprocess.list2cmdline([str(builds[OLD][0]), "/S", "/NS"]) + f" /D={installed}"
        subprocess.run(command, cwd=root, env=env, check=True, timeout=60)
        installed_version(OLD)
        old = subprocess.Popen([str(exe)], cwd=root, env=env)
        run([node, ui, cdp_port, "install", OLD, identity, NOTES], root, env, timeout=55)
        require(old.wait(timeout=60) == 0, "Original Shotbeam did not exit cleanly for the update")
        fresh = poll(lambda: next((pid for pid in processes(exe) if pid != old.pid), None),
                     "NSIS to relaunch Shotbeam at the original path")
        print(f"NSIS relaunched PID {fresh} (original PID {old.pid})", flush=True)
        installed_version(NEW)
        run([node, ui, cdp_port, "relaunch", NEW, identity, NOTES], root, env, timeout=55)
        require(any(profile.rglob("library.sqlite3")), "Shotbeam did not create its native database in the disposable profile")
        require(requests == ["/feed", "/feed", "/installer", "/feed"], f"Unexpected HTTPS requests: {requests}")
    finally:
        server.shutdown()
        thread.join()
        for pid in processes(exe):
            stop_owned(pid, exe)
        if uninstaller.is_file():
            run([uninstaller, "/S", "/DELETEAPPDATA"], root, env, timeout=60)
        poll(lambda: not installed.exists() and reg(uninstall_key) is None and reg(publisher_key) is None,
             "owned uninstaller to remove its directory and registration")

        def remove_profile():
            try:
                shutil.rmtree(profile)
            except FileNotFoundError:
                pass
            except PermissionError:
                return False
            return not profile.exists()

        poll(remove_profile, "WebView2 to release the disposable profile", timeout=25)
        require(run_snapshot() == before, "HKCU Run values differ from the preflight snapshot")
        print("Owned install and registration removed. HKCU Run snapshots match.", flush=True)


def main():
    preflight()
    # Start from a narrow runner/toolchain environment. Never forward release/signing variables.
    allowed = {"SYSTEMROOT", "WINDIR", "SYSTEMDRIVE", "PATH", "PATHEXT", "COMSPEC", "PROGRAMFILES",
               "PROGRAMFILES(X86)", "PROGRAMW6432", "PROGRAMDATA", "LOCALAPPDATA", "APPDATA", "USERPROFILE",
               "HOMEDRIVE", "HOMEPATH", "USERNAME", "TEMP", "TMP", "PROCESSOR_ARCHITECTURE", "NUMBER_OF_PROCESSORS",
               "CARGO_HOME", "RUSTUP_HOME", "RUSTUP_TOOLCHAIN"}
    env = {key: value for key, value in os.environ.items() if key.upper() in allowed}
    env.update(CI="true", NO_PROXY="127.0.0.1,localhost")
    identity = f"shotbeam-sb801-{uuid.uuid4().hex[:12]}"
    node = shutil.which("node.exe")
    require(node, "Node.js 24 is required")
    npm = Path(node).parent / "node_modules/npm/bin/npm-cli.js"
    require(npm.is_file(), "npm was not found alongside the setup-node distribution")
    with tempfile.TemporaryDirectory(prefix="sb801-", dir=os.environ["RUNNER_TEMP"]) as directory:
        root = Path(directory)
        require(not any(char in str(root) for char in '$"\r\n'), "Runner temp path cannot be represented safely in NSIS")
        desktop, keys, artifacts = (root / name for name in ("desktop", "keys", "artifacts"))
        keys.mkdir()
        artifacts.mkdir()
        build_temp = root / "build-temp"
        build_temp.mkdir()
        env.update(CARGO_TARGET_DIR=str(root / "target"), TEMP=str(build_temp), TMP=str(build_temp),
                   npm_config_userconfig=str(root / "user.npmrc"),
                   npm_config_globalconfig=str(root / "global.npmrc"), npm_config_cache=str(root / "npm-cache"))
        shutil.copytree(REPO / "apps/desktop", desktop, ignore=shutil.ignore_patterns(
            "target", "node_modules", "dist", ".git", ".env*", ".npmrc", ".vscode", ".cargo"))
        run([node, npm, "ci", "--no-audit", "--no-fund"], desktop, env, timeout=300)
        cli = desktop / "node_modules/@tauri-apps/cli/tauri.js"
        tls = issue_certificates(keys, env)
        shutil.copyfile(keys / "ca.pem", desktop / "src-tauri/smoke-ca.pem")
        run([node, cli, "signer", "generate", "--ci", "--write-keys", "fixture.key"], keys, env, private=True)
        public_key = (keys / "fixture.key.pub").read_text(encoding="ascii").strip()
        requests, responses = [], {}

        class Feed(BaseHTTPRequestHandler):
            def do_GET(self):
                if self.path not in responses:
                    self.send_error(404)
                    return
                kind, body = responses[self.path]
                requests.append(self.path)
                self.send_response(200)
                self.send_header("Content-Type", kind)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)
                print(f"HTTPS GET {self.path} 200 ({len(body)} bytes)", flush=True)

            def log_message(self, *_args):
                pass

        with ThreadingHTTPServer(("127.0.0.1", 0), Feed) as server:
            server.socket = tls.wrap_socket(server.socket, server_side=True)
            base = f"https://127.0.0.1:{server.server_port}"
            with socket.socket() as port:
                port.bind(("127.0.0.1", 0))
                cdp_port = port.getsockname()[1]
            profile, installed = root / "profile", root / "installed"
            config = prepare(desktop, profile, installed, identity, public_key, cdp_port)
            env.update(SHOTBEAM_UPDATE_PUBLIC_KEY=public_key, SHOTBEAM_UPDATE_ENDPOINT=f"{base}/feed")
            builds = {version: build(desktop, version, config, identity, env, artifacts, node, cli)
                      for version in (OLD, NEW)}
            setup = builds[NEW][0]
            try:
                run([node, cli, "signer", "sign", "--private-key-path", keys / "fixture.key",
                     "--app-version", NEW, setup], keys, env, private=True)
            finally:
                (keys / "fixture.key").unlink(missing_ok=True)
            signature = setup.with_suffix(".exe.sig").read_text(encoding="ascii").strip()
            responses["/feed"] = ("application/json", json.dumps({"version": NEW, "notes": NOTES,
                "url": f"{base}/installer", "signature": signature}).encode("utf-8"))
            responses["/installer"] = ("application/octet-stream", setup.read_bytes())
            exercise(root, installed, profile, identity, node, cdp_port, server, builds, requests, env)
    print("SB-801 PASS: real Shotbeam signed NSIS upgrade, relaunch, profile retention, and cleanup", flush=True)


if __name__ == "__main__":
    main()
