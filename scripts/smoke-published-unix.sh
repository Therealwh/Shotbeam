#!/usr/bin/env bash
set -euo pipefail

fail() {
    printf '%s\n' "$*" >&2
    exit 1
}

[[ $# == 3 ]] || fail 'Usage: smoke-published-unix.sh <deb|appimage|dmg> <absolute verified file> <version without v>'
[[ ${GITHUB_ACTIONS:-} == true && ${RUNNER_ENVIRONMENT:-} == github-hosted ]] || fail 'Run this smoke check on a GitHub-hosted Actions runner.'
format=$1
asset=$2
version=$3
[[ $asset == /* && -f $asset && ! -L $asset ]] || fail 'Expected an absolute path to a verified package file.'
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z-]+(\.[0-9A-Za-z-]+)*)?$ ]] || fail 'Expected a release version without v.'

case "$format:$(uname -s):$(uname -m)" in
    deb:Linux:x86_64|appimage:Linux:x86_64|dmg:Darwin:arm64) ;;
    *) fail "Unsupported smoke check format or runner architecture: $format" ;;
esac

script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
work=$(mktemp -d "${RUNNER_TEMP:?}/shotbeam-$format.XXXXXXXX")
purge_deb=false
mountpoint="$work/mount"

package_state() {
    dpkg-query -W -f='${db:Status-Status}' shotbeam 2>/dev/null || true
}

is_mounted() {
    /sbin/mount | grep -F " on $mountpoint (" >/dev/null
}

cleanup() {
    local result=$? state
    trap '' INT TERM
    trap - EXIT
    if $purge_deb; then
        state=$(package_state)
        if [[ -n $state && $state != not-installed ]]; then
            if ! sudo -n apt-get -y purge shotbeam; then
                printf '%s\n' 'Could not purge the Shotbeam DEB.' >&2
                result=1
            fi
        fi
        state=$(package_state)
        if [[ ( -n $state && $state != not-installed ) || -e /usr/bin/shotbeam ]]; then
            printf '%s\n' 'The Shotbeam DEB was not fully removed.' >&2
            result=1
        fi
    fi
    if [[ $format == dmg ]] && is_mounted; then
        if ! hdiutil detach "$mountpoint" && ! hdiutil detach -force "$mountpoint"; then
            printf 'Could not detach %s\n' "$mountpoint" >&2
            exit 1
        fi
    fi
    rm -rf -- "$work" || result=1
    if [[ $result == 0 ]]; then
        printf 'Published %s %s smoke passed, including cleanup.\n' "$format" "$version"
    fi
    exit "$result"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

# Give the installed program a clean working directory outside the package and extraction tree.
mkdir "$work/run"
case "$format" in
    deb)
        [[ $(dpkg-deb -f "$asset" Package) == shotbeam ]] || fail 'Unexpected Debian package name.'
        [[ $(dpkg-deb -f "$asset" Architecture) == amd64 ]] || fail 'Unexpected Debian architecture.'
        [[ $(dpkg-deb -f "$asset" Version) == "$version" ]] || fail 'Debian package version does not match the release.'
        state=$(package_state)
        [[ ( -z $state || $state == not-installed ) && ! -e /usr/bin/shotbeam ]] || fail 'Shotbeam is already present on the runner.'
        staged="$work/package.deb"
        cp -- "$asset" "$staged"
        chmod 755 "$work"
        chmod 644 "$staged"
        purge_deb=true
        sudo -n apt-get -y install --no-install-recommends -- "$staged"
        [[ $(package_state) == installed && $(dpkg-query -W -f='${Version}' shotbeam) == "$version" ]] || fail 'Installed Debian package is missing or has the wrong version.'
        executable=/usr/bin/shotbeam
        ;;
    appimage)
        [[ ${asset##*/} == "Shotbeam-$version-x86_64.AppImage" ]] || fail 'AppImage filename does not match the release.'
        mkdir "$work/download" "$work/extracted"
        staged="$work/download/Shotbeam-$version-x86_64.AppImage"
        cp -- "$asset" "$staged"
        chmod u+x "$staged"
        if ! (cd -- "$work/extracted" && "$staged" --appimage-extract) >"$work/extract.log" 2>&1; then
            tail -n 30 "$work/extract.log" >&2
            fail 'Could not extract the AppImage.'
        fi
        executable="$work/extracted/squashfs-root/AppRun"
        export APPIMAGE="$staged" APPDIR="${executable%/*}" OWD="$work/run"
        ;;
    dmg)
        mkdir "$mountpoint" "$work/Applications"
        hdiutil attach -readonly -nobrowse -mountpoint "$mountpoint" "$asset" </dev/null
        bundle="$work/Applications/Shotbeam.app"
        ditto "$mountpoint/Shotbeam.app" "$bundle"
        executable=$(python3 -I "$script_dir/smoke-published-unix.py" bundle "$bundle" "$version")
        lipo "$executable" -verify_arch arm64 || fail 'The macOS executable does not contain arm64.'
        ;;
esac

[[ -f $executable && -x $executable ]] || fail "Missing package executable: $executable"
if [[ $format == dmg ]]; then
    python3 -I "$script_dir/smoke-published-unix.py" run "$format" "$work" "$executable"
else
    xvfb-run -a -s '-screen 0 1280x900x24 -nolisten tcp' \
        dbus-run-session -- python3 -I "$script_dir/smoke-published-unix.py" run "$format" "$work" "$executable"
fi
