# Platforms and capture

| Platform | Requirements and verification |
| --- | --- |
| Windows x64 | Windows Graphics Capture is the primary path. Desktop Duplication is available for supported SDR displays. Both matched reference pixels on one virtual display on Windows Server 2025, and WGC recovered after a forced timeout. Physical multi-monitor, mixed-DPI, and HDR setups need further checks. [WGC recovery run](https://github.com/Therealwh/Shotbeam/actions/runs/46565747503) |
| Linux X11 | The Ubuntu Desktop build passes in CI. The capture adapter uses RandR and has passed pixel and display-bound checks on a dedicated Xvfb display. |
| Linux Wayland | Requires a compatible compositor and portal backend. Sway CI exercises Screenshot Portal and PipeWire ScreenCast capture. GNOME Shell 50.1 closed the native chooser after two consecutive timeouts without saving a frame. An earlier GNOME Portal 46.2 run crashed during timeout cleanup. The active capture indicator still needs verification. [GNOME 50 run](https://github.com/Therealwh/Shotbeam/actions/runs/46561424987) · [GNOME Portal 46.2 run](https://github.com/Therealwh/Shotbeam/actions/runs/46558262024) |
| macOS | The published Apple Silicon preview captured a 1024 × 768 screen on macOS 26.7.2 with Screen Recording permission already granted. The first permission prompt, denial, and revocation still need verification. Gatekeeper rejected this preview in distribution checks. [macOS capture and assessment](https://github.com/Therealwh/Shotbeam/actions/runs/46559338810) |

The [GitHub preview release](https://github.com/Therealwh/Shotbeam/releases/tag/v0.1.0-preview.1) includes Windows x64 NSIS and experimental Apple Silicon and Linux x64 packages. The [Desktop README](../apps/desktop/README.md) lists build dependencies. The [Desktop workflow](https://github.com/Therealwh/Shotbeam/actions/workflows/desktop.yml) shows the latest checks.
