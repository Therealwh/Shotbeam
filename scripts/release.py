"""Validate release inputs and assemble the exact Shotbeam preview asset set."""

import argparse
import hashlib
import json
from pathlib import Path
import re
import shutil
import sys
import tomllib

ROOT = Path(__file__).resolve().parents[1]
DESKTOP = ROOT / "apps/desktop"
SEMVER = re.compile(
    r"(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)"
    r"(?:-([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?"
)

# Relative paths emitted by Tauri 2.13 and their public release names.
PACKAGES = {
    "windows-x64": {
        "nsis/Shotbeam_{version}_x64-setup.exe": "Shotbeam-Setup-{version}-x64.exe",
    },
    "macos-arm64": {
        "dmg/Shotbeam_{version}_aarch64.dmg": "Shotbeam-{version}-arm64.dmg",
    },
    "linux-x64": {
        "deb/Shotbeam_{version}_amd64.deb": "Shotbeam-{version}-amd64.deb",
        "appimage/Shotbeam_{version}_amd64.AppImage": "Shotbeam-{version}-x86_64.AppImage",
    },
}


def validate_version(version: str) -> re.Match[str]:
    match = SEMVER.fullmatch(version)
    if not match or any(
        part.isdigit() and len(part) > 1 and part[0] == "0"
        for part in (match[4] or "").split(".")
    ):
        raise ValueError("Expected a SemVer version without build metadata or leading zeroes.")
    if any(int(part) > 65535 for part in match.groups()[:3]):
        raise ValueError("Each version component must fit the Windows installer version field.")
    return match


def preview_notes(tag: str, version: str) -> tuple[str, str]:
    if tag != f"v{version}":
        raise ValueError("The release tag must match the app version exactly (including prerelease identifiers).")
    if validate_version(version)[4] is None:
        raise ValueError("Stable releases are blocked until signing and signed update verification are implemented.")
    notes = []
    for language in ("en", "ru"):
        path = ROOT / "docs/releases" / f"{tag}.{language}.md"
        if not path.is_file() or not (text := path.read_text(encoding="utf-8").strip()):
            raise ValueError(f"Missing release notes in {path.relative_to(ROOT)}.")
        notes.append(text)
    if notes[0] == notes[1]:
        raise ValueError("English and Russian release notes must be distinct.")
    return notes[0], notes[1]


def read_json(path: Path) -> dict:
    return json.loads(path.read_text(encoding="utf-8"))


def preflight(tag: str | None) -> None:
    if tag is not None:
        if not tag.startswith("v"):
            raise ValueError("Expected a tag in the form vMAJOR.MINOR.PATCH[-PRERELEASE].")
        if validate_version(tag[1:])[4] is None:
            raise ValueError("Stable releases are blocked until signing and signed update verification are implemented.")

    package = read_json(DESKTOP / "package.json")
    lock = read_json(DESKTOP / "package-lock.json")
    tauri = read_json(DESKTOP / "src-tauri/tauri.conf.json")
    cargo = tomllib.loads((DESKTOP / "src-tauri/Cargo.toml").read_text(encoding="utf-8"))["package"]
    cargo_lock = tomllib.loads((DESKTOP / "src-tauri/Cargo.lock").read_text(encoding="utf-8"))
    version = tauri["version"]
    validate_version(version)
    locked_versions = [item["version"] for item in cargo_lock["package"] if item["name"] == cargo["name"]]
    if any(value != version for value in (package["version"], lock["version"], lock["packages"][""]["version"], cargo["version"])) or locked_versions != [version]:
        raise ValueError("Align the app version in Tauri, npm, and Cargo manifests and lockfiles.")
    if tag is not None:
        preview_notes(tag, version)
    print(version)


def verify_package(path: Path) -> None:
    if path.is_symlink() or not path.is_file() or path.stat().st_size < 1024:
        raise ValueError(f"Missing, empty, or truncated package: {path}")
    with path.open("rb") as file:
        header = file.read(64)
        match path.suffix:
            case ".exe":
                file.seek(int.from_bytes(header[60:64], "little"))
                # NSIS uses an x86 or x64 installer stub regardless of payload architecture.
                valid = header.startswith(b"MZ") and file.read(4) == b"PE\0\0"
            case ".dmg":
                file.seek(-512, 2)
                valid = file.read(4) == b"koly"
            case ".deb":
                valid = header.startswith(b"!<arch>\ndebian-binary")
            case ".AppImage":
                valid = (
                    header.startswith(b"\x7fELF\x02\x01")
                    and header[8:11] == b"AI\x02"
                    and header[18:20] == b"\x3e\x00"
                )
            case _:
                valid = False
    if not valid:
        raise ValueError(f"Unexpected package format: {path}")


def stage(version: str, platform: str, bundle: Path, output: Path) -> None:
    validate_version(version)
    output.mkdir()
    for relative, filename in PACKAGES[platform].items():
        source = bundle / relative.format(version=version)
        verify_package(source)
        shutil.copyfile(source, output / filename.format(version=version))


def assemble(version: str, attempt: str, downloads: Path, output: Path, tag: str | None) -> None:
    validate_version(version)
    notes = preview_notes(tag, version) if tag is not None else None
    directories = {f"preview-{platform}-{attempt}": platform for platform in PACKAGES}
    if {entry.name for entry in downloads.iterdir()} != set(directories):
        raise ValueError("Expected exactly one artifact for each required platform from this run attempt.")

    files = []
    for name, platform in directories.items():
        directory = downloads / name
        expected = {filename.format(version=version) for filename in PACKAGES[platform].values()}
        if directory.is_symlink() or {entry.name for entry in directory.iterdir()} != expected:
            raise ValueError(f"Expected exactly these files in {name}: {', '.join(sorted(expected))}")
        for filename in expected:
            path = directory / filename
            verify_package(path)
            files.append(path)

    output.mkdir()
    sums = []
    for source in sorted(files, key=lambda path: path.name):
        destination = output / source.name
        shutil.copyfile(source, destination)
        with destination.open("rb") as file:
            sums.append(f"{hashlib.file_digest(file, 'sha256').hexdigest()}  {destination.name}\n")
    (output / "SHA256SUMS.txt").write_text("".join(sums), encoding="ascii", newline="\n")
    if notes is not None:
        names = "\n".join(f"- `{source.name}`" for source in sorted(files, key=lambda path: path.name))
        text = f"""## English

{notes[0]}

### Downloads and checksums

The Windows x64 installer is a preview. The macOS 14+ Apple Silicon and Linux x64 (built on Ubuntu 24.04) packages are experimental. These packages have no production signatures or Apple notarization. Automatic updates are disabled. Use `SHA256SUMS.txt` to check the download's integrity.

{names}

## Русский

{notes[1]}

### Загрузки и контрольные суммы

Установщик для Windows x64 — предварительная версия. Пакеты для macOS 14+ на Apple Silicon и Linux x64 (собраны на Ubuntu 24.04) экспериментальные. У пакетов нет производственных цифровых подписей и нотарификации Apple. Автоматические обновления отключены. Для проверки целостности скачанного файла используйте `SHA256SUMS.txt`.

{names}
"""
        (output / "release-notes.md").write_text(text, encoding="utf-8", newline="\n")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("preflight").add_argument("--tag")
    stage_args = commands.add_parser("stage")
    stage_args.add_argument("version")
    stage_args.add_argument("platform", choices=PACKAGES)
    stage_args.add_argument("bundle", type=Path)
    stage_args.add_argument("output", type=Path)
    assemble_args = commands.add_parser("assemble")
    assemble_args.add_argument("version")
    assemble_args.add_argument("attempt")
    assemble_args.add_argument("downloads", type=Path)
    assemble_args.add_argument("output", type=Path)
    assemble_args.add_argument("--tag")
    args = vars(parser.parse_args())
    command = args.pop("command")
    try:
        {"preflight": preflight, "stage": stage, "assemble": assemble}[command](**args)
    except (OSError, ValueError) as error:
        sys.exit(f"Release verification failed: {error}")


if __name__ == "__main__":
    main()
