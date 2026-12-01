# Install Shotbeam

## Windows x64 preview

1. Download `Shotbeam-Setup-0.1.0-preview.1-x64.exe` and `SHA256SUMS.txt` from the [GitHub preview release](https://github.com/Therealwh/Shotbeam/releases/tag/v0.1.0-preview.1).
2. In PowerShell, run `Get-FileHash .\Shotbeam-Setup-0.1.0-preview.1-x64.exe -Algorithm SHA256` from the download folder. Compare the result with the matching entry in `SHA256SUMS.txt` before running the installer.
3. Run the installer and launch Shotbeam. The installer targets the current Windows user. The app uses Microsoft Edge WebView2.
4. Press `Ctrl+Shift+S` for your first capture.

The downloadable preview is unsigned and has been tested on Windows 10 x64. Use **Settings → Storage** to locate the capture folder. If you plan to reinstall, leave the Windows uninstaller’s option to remove application data unchecked.

## Linux and macOS

The GitHub preview includes experimental packages for Apple Silicon macOS 14+ (`.dmg`) and Linux x64 (`.deb` and `.AppImage`, built on Ubuntu 24.04). Download the matching package and `SHA256SUMS.txt` from the [preview release](https://github.com/Therealwh/Shotbeam/releases/tag/v0.1.0-preview.1). Run `shasum -a 256 <filename>` on macOS or `sha256sum <filename>` on Linux and compare the result with the matching entry before opening the package. Gatekeeper rejected the macOS preview in the macOS 26.7.2 distribution check. The app bundle has an ad hoc signature and lacks Apple notarization. Use the platform guide for verified capture configurations and the Desktop README for source builds. [macOS assessment](https://github.com/Therealwh/Shotbeam/actions/runs/46559338810) · [Platform guide](PLATFORMS.md) · [Desktop README](../apps/desktop/README.md)

## Updates

Install preview updates manually from [GitHub Releases](https://github.com/Therealwh/Shotbeam/releases). Builds with an update channel show its status under **Settings → Updates** and require confirmation before installation.
