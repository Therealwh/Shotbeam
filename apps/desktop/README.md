# Shotbeam Desktop

Shotbeam saves captures to a local library. On Windows, use **Capture display** or the default `Ctrl+Shift+S` shortcut. `Ctrl+Shift+W` captures the foreground window and `Ctrl+Shift+M` captures the monitor under the pointer. **Select region** freezes the selected display while you choose an area. **Repeat region** captures that area again until the display layout changes or the app restarts.

Open a capture in the editor to save an editable project or export a PNG, JPEG, or WebP. The library also supports search, tags, favorites, and collections. Use the Windows tray to open or quit the application. Select English or Russian from the language menu.

## Build on Windows x64

Install Node.js 24, stable Rust with the `x86_64-pc-windows-msvc` target, Visual Studio C++ Build Tools, Windows SDK and WebView2. From this directory run:

```powershell
npm ci
npm run tauri -- dev
```

To build a local executable with bundled web assets:

```powershell
npm run tauri -- build --debug --no-bundle -- --locked
```

The executable is at `src-tauri/target/debug/shotbeam.exe`. User data is under `%LOCALAPPDATA%\app.shotbeam.desktop\shotbeam-storage`. PNG files and SQLite metadata are stored separately.

## Build on Linux

On Ubuntu 24.04, install Node.js 24, stable Rust, and the native build dependencies:

```bash
sudo apt-get install build-essential libwebkit2gtk-4.1-dev libxdo-dev libssl-dev librsvg2-dev libdbus-1-dev pkg-config libpipewire-0.3-dev libspa-0.2-dev libclang-dev
npm ci
npm run tauri -- build --debug --no-bundle -- --locked
cargo test --locked --manifest-path src-tauri/platform-core/Cargo.toml
```

In a Wayland session, the **Capture via Wayland ScreenCast** button opens the system chooser and saves a single frame to the local library. The session needs PipeWire and a ScreenCast portal backend for its compositor. The primary capture button uses the Screenshot portal. See the [interactive test checklist](../../docs/wayland-testing.md).

## Checks

```powershell
npm run format:check
npm run lint
npm test
npm run build
cargo clippy --locked --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
cargo test --locked --manifest-path src-tauri/Cargo.toml
cargo test --locked --manifest-path src-tauri/capture-core/Cargo.toml
cargo test --locked --manifest-path src-tauri/storage-core/Cargo.toml
```

The interactive smoke script needs Python with Tk and Pillow, an SDR display, and a free `Ctrl+Shift+S` shortcut. Close any running Shotbeam instance first. The test briefly shows a full-screen color pattern and captures one PNG in a separate app-data directory.

```powershell
npm run tauri -- build --debug --no-bundle --config '{"identifier":"app.shotbeam.smoke","app":{"windows":[{"label":"main","title":"Shotbeam Smoke Test","visible":false}]}}' -- --locked
python ../../scripts/smoke-windows.py src-tauri/target/debug/shotbeam.exe
```

See the [project README](../../README.md) for platform support and preview downloads.
