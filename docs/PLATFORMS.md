# Platforms and capture

| Platform | Requirements and verification |
| --- | --- |
| Windows x64 | Preview tested on Windows 10 x64 with WebView2. Windows Graphics Capture is the primary path. Desktop Duplication is available for supported SDR displays. HDR and mixed-DPI display combinations need further checks. |
| Linux X11 | The Ubuntu Desktop build passes in CI. The capture adapter uses RandR and has passed pixel and display-bound checks on a dedicated Xvfb display. |
| Linux Wayland | Requires a compatible compositor and portal backend. The main capture action uses Screenshot Portal. The ScreenCast action uses PipeWire. An automated Sway test covers monitor and window capture, cancellation, and retry. |
| macOS | The app builds and platform tests pass on macOS 15 in CI. The adapter uses ScreenCaptureKit. The interactive Screen Recording permission and capture flow is pending verification. |

The [GitHub preview release](https://github.com/Therealwh/Shotbeam/releases/tag/v0.1.0-preview.1) includes Windows x64 NSIS and experimental Apple Silicon and Linux x64 packages. The [Desktop README](../apps/desktop/README.md) lists build dependencies. The [Desktop workflow](https://github.com/Therealwh/Shotbeam/actions/workflows/desktop.yml) shows the latest checks.
