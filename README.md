<p align="center"><img src="assets/logo.png" width="84" height="84" alt="Shotbeam logo"></p>
<h1 align="center">Shotbeam</h1>
<p align="center"><strong>Capture. Edit. Share.</strong></p>
<p align="center"><a href="README.ru.md">Русский</a> · <a href="https://shotbeam.online/">Official website</a> · <a href="https://github.com/Therealwh/Shotbeam/releases/tag/v0.1.0-preview.1">Download preview</a></p>
<p align="center"><a href="https://github.com/Therealwh/Shotbeam/actions/workflows/desktop.yml"><img src="https://github.com/Therealwh/Shotbeam/actions/workflows/desktop.yml/badge.svg?branch=main" alt="Desktop CI"></a> <a href="docs/PLATFORMS.md"><img src="https://img.shields.io/badge/Windows-x64_preview-2563eb" alt="Windows x64 preview"></a> <a href="docs/PLATFORMS.md"><img src="https://img.shields.io/badge/macOS-Apple_Silicon_experimental-475569" alt="macOS Apple Silicon experimental"></a> <a href="docs/PLATFORMS.md"><img src="https://img.shields.io/badge/Linux-x64_experimental-475569" alt="Linux x64 experimental"></a></p>
<p align="center"><a href="https://v2.tauri.app/"><img src="https://img.shields.io/badge/Tauri-2-0891b2" alt="Tauri 2"></a> <a href="https://www.rust-lang.org/"><img src="https://img.shields.io/badge/Rust-desktop_core-92400e" alt="Rust desktop core"></a> <a href="https://github.com/Therealwh/Shotbeam/releases/tag/v0.1.0-preview.1"><img src="https://img.shields.io/github/v/release/Therealwh/Shotbeam?include_prereleases&amp;label=Preview" alt="0.1.0-preview.1"></a> <a href="https://github.com/Therealwh/Shotbeam/releases"><img src="https://img.shields.io/github/downloads/Therealwh/Shotbeam/total" alt="GitHub downloads"></a></p>

Shotbeam is a local-first screenshot app for work and games. Capture what's on screen, mark up the details, and find the original later in your library. Create a share link when you choose.

[Preview](#preview) · [Features](#features) · [Platforms](#platforms) · [Quick start](#quick-start) · [Privacy](#privacy) · [Documentation](#documentation) · [Releases and support](#releases-and-support)

## Preview

![Shotbeam editor with an arrow, a circle, and a numbered annotation on a contour drawing](assets/screenshots/editor.png)

The editor keeps annotations in an editable project alongside the original PNG.

| Library | Settings |
| --- | --- |
| ![Shotbeam library with two test captures](assets/screenshots/library.png) | ![Shotbeam settings](assets/screenshots/settings.png) |

[See the Wayland source picker](assets/screenshots/wayland-source-picker.png) from the [Sway integration test](https://github.com/Therealwh/Shotbeam/actions/runs/46479648873).

## Features

| Workflow | What you can do |
| --- | --- |
| Capture | On Windows, capture a display, a window, or a selected region. Repeat a region and customize shortcuts. |
| Edit | Add arrows, shapes, text, highlights, blur, and pixelation. Crop, undo changes, and export PNG, JPEG, or WebP. |
| Organize | Find recent captures in Quick Shelf or search the library by name and tags. Use favorites and collections. |
| Play | Use a configurable game shortcut, browse captures by game session, and compare images side by side. Turn on Frame Rewind explicitly to save a recent frame or clip. |
| Review sensitive text | On Windows, run local OCR and review suggested redactions before exporting a separate image. |
| Share | Upload selected captures to a compatible server. Add a password or expiration date and revoke links from the library. |

## Platforms

| Platform | Status |
| --- | --- |
| Windows x64 | Downloadable preview tested on Windows 10 with WebView2. |
| Linux x64 | Ubuntu build and automated X11 and Wayland capture checks run in CI. Desktop acceptance is in progress. |
| macOS | The app builds and platform tests pass on macOS 15 in CI. Interactive Screen Recording checks are pending. |

See system requirements and capture limits in the [platform guide](docs/PLATFORMS.md).

## Quick start

1. Install the [Windows x64 preview](https://github.com/Therealwh/Shotbeam/releases/tag/v0.1.0-preview.1).
2. Press `Ctrl+Shift+S` to capture a display or `Ctrl+Shift+W` for the foreground window. Choose **Select region** to capture part of the display.
3. Open the capture in the editor. Add annotations, then copy or export the result.

Open **Settings → Hotkeys** to view and change your shortcuts. See the [shortcut reference](docs/KEYBOARD_SHORTCUTS.md).

## Privacy

Captures and editable projects live on your device. Sharing requires an upload action. OCR runs locally. OCR indexing, redaction approval, and Frame Rewind each have their own controls. See the [feature guide](docs/FEATURES.md) and [security policy](SECURITY.md).

## Documentation

- [Installation](docs/INSTALLATION.md)
- [Features](docs/FEATURES.md)
- [Keyboard shortcuts](docs/KEYBOARD_SHORTCUTS.md)
- [Platform status](docs/PLATFORMS.md)
- [FAQ](docs/FAQ.md)
- [Build from source](apps/desktop/README.md)

## Releases and support

The first GitHub preview includes Windows x64 NSIS, Apple Silicon DMG, and Linux x64 DEB and AppImage packages with `SHA256SUMS.txt`. The installers are unsigned and the macOS and Linux packages are experimental. [Release notes and downloads](https://github.com/Therealwh/Shotbeam/releases/tag/v0.1.0-preview.1) · [Changelog](CHANGELOG.md)

For help or a compatibility report, see [Support](SUPPORT.md). For development, see [Contributing](CONTRIBUTING.md).
