# Shotbeam release workflow

The Release workflow builds unsigned previews. A branch run produces GitHub Actions artifacts. A protected prerelease tag in `Therealwh/Shotbeam` can create a **draft prerelease** after the Desktop CI and package checks pass. Only the draft job has permission to write releases.

## Preview packages

| GitHub-hosted runner | Package | Status |
| --- | --- | --- |
| Windows Server 2025 x64 | NSIS `Shotbeam-Setup-<version>-x64.exe` | Windows x64 preview |
| macOS 15 Apple Silicon | `Shotbeam-<version>-arm64.dmg` | Experimental, requires macOS 14 or newer |
| Ubuntu 24.04 x64 | `Shotbeam-<version>-amd64.deb` and `Shotbeam-<version>-x86_64.AppImage` | Experimental, built against Ubuntu 24.04 |

Every package in the table is required. The workflow checks package names and format headers, verifies GitHub artifact digests, and generates `SHA256SUMS.txt` for the four installers. These checks cover file integrity. Use installed-app smoke tests to check functionality and platform compatibility before distribution.

### Test packaging on a branch

Changes to the release workflow, `scripts/release.py`, or `apps/desktop/` on `work/release-workflow` trigger the packaging smoke. Once the workflow is on the default branch, maintainers can also run **Actions → Release → Run workflow** against a branch. Both options use the version already in source and produce a `verified-preview-<attempt>` Actions artifact containing packages and checksums. Branch runs need no signing credentials, release notes, tag, or prior Desktop CI result. They cannot create releases.

### Prepare a tagged draft

1. Protect `v*.*.*` tags with a GitHub tag ruleset in the official repository. Restrict creation to authorized release maintainers and restrict tag updates and deletions. The workflow requires the protected ref and checks that the tagged commit is on the default branch.
2. Set the same prerelease version, for example `0.1.0-beta.1`, in `apps/desktop/package.json`, `apps/desktop/package-lock.json`, `apps/desktop/src-tauri/tauri.conf.json`, `apps/desktop/src-tauri/Cargo.toml`, and `apps/desktop/src-tauri/Cargo.lock`. In the lockfiles, update the npm root metadata and the `shotbeam` Cargo entry. Tags add a leading `v`. The workflow accepts SemVer prereleases without build metadata, with major, minor, and patch each fitting the Windows installer version field (0–65535).
3. Add `docs/releases/v0.1.0-beta.1.en.md` and `docs/releases/v0.1.0-beta.1.ru.md` for that version. Describe what changed since the previous release and use headings for highlights, new features, improvements, fixes, performance, security, compatibility, and known issues as applicable. The workflow adds the download names, signature and update status, and checksum instructions in both languages.
4. Merge the release commit to the default branch and wait for a successful **Desktop** workflow run on that exact commit. If the path filters skip it, run **Desktop** manually on the default branch while it points to the release commit. Create the matching protected tag only after CI passes. GitHub builds the packages from the tagged commit, checks the complete set, and then creates the draft.
5. Review the draft and test the installers. To check downloaded files, keep all four packages beside `SHA256SUMS.txt` and run `sha256sum --check --strict SHA256SUMS.txt` from that directory. A draft or release that already uses the tag must be reviewed in GitHub. The workflow leaves it alone. If a packaging run fails, rerun **all jobs** so every package comes from the same run attempt.

### Verify a published preview

Run **Actions → Published package smoke** with the published tag. The workflow downloads the public installer for each platform and checks its SHA-256 against the release manifest before running it. Use the individual jobs to review NSIS installation and removal, DEB installation and launch, AppImage launch, and launching a temporary copy of Shotbeam.app from the DMG.

## Stable release and updates

Tags such as `v0.1.0` fail before packaging. Stable releases require a reviewed signing and verification flow for the supported packages, including Windows Authenticode and Apple Developer ID signing and notarization. The updater also needs a production public key and HTTPS endpoint, signed updater assets and metadata, and an installed-app update test. Keep signing credentials in protected release jobs when that flow is implemented. A flag or version change alone cannot enable the stable channel.

Preview builds disable the in-app updater and omit updater assets and metadata. Do not add unsigned packages to a public updater feed. Drafts stay unpublished until a maintainer makes a separate distribution decision.
