# Install Shotbeam

## Windows x64 preview

1. Download the NSIS installer from the [official download page](https://shotbeam.online/download/).
2. Check its SHA-256 against the value on the download page. In PowerShell, run `Get-FileHash .\Shotbeam_0.1.0_x64-setup.exe -Algorithm SHA256` from the download folder.
3. Run the installer and launch Shotbeam. The installer targets the current Windows user. The app uses Microsoft Edge WebView2.
4. Press `Ctrl+Shift+S` for your first capture.

The downloadable preview is unsigned and has been tested on Windows 10 x64. Use **Settings → Storage** to locate the capture folder. If you plan to reinstall, leave the Windows uninstaller’s option to remove application data unchecked.

## Linux and macOS

Build instructions and current capture requirements are in the [Desktop README](../apps/desktop/README.md) and [platform guide](PLATFORMS.md).

## Updates

The website preview requires manual installation of updates. Builds with an update channel show its status under **Settings → Updates** and require confirmation before installation. The [GitHub release page](https://github.com/Therealwh/Shotbeam/releases) lists packages as they are published.
