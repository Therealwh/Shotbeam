#!/usr/bin/env bash
set -euo pipefail

if [[ ${GITHUB_ACTIONS:-} != true || ${RUNNER_ENVIRONMENT:-} != github-hosted || $(uname -s):$(uname -m) != Darwin:arm64 ]]; then
    printf '%s\n' 'Run this probe on a GitHub-hosted macOS ARM64 runner.' >&2
    exit 1
fi

probe_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
repo=$(cd -- "$probe_dir/../.." && pwd -P)
work=$(mktemp -d "${RUNNER_TEMP:?}/shotbeam-macos.XXXXXXXX")
fixture_pid=
mountpoint="$work/mount"
mounted=false

cleanup() {
    local result=$?
    if [[ -n $fixture_pid ]]; then
        kill "$fixture_pid" 2>/dev/null || true
        wait "$fixture_pid" 2>/dev/null || true
    fi
    if $mounted; then
        hdiutil detach "$mountpoint" || hdiutil detach -force "$mountpoint" || exit 1
    fi
    rm -rf -- "$work" || result=1
    exit "$result"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

assessment() {
    local result=0
    "$@" || result=$?
    printf '%s exit=%s\n' "${1##*/}" "$result"
}

case "$1" in
    package)
        asset=$2
        version=$3
        [[ $asset == /* && -f $asset && ! -L $asset ]]
        mkdir "$mountpoint" "$work/Applications" "$work/run"
        hdiutil attach -readonly -nobrowse -mountpoint "$mountpoint" "$asset" </dev/null
        mounted=true
        bundle="$work/Applications/Shotbeam.app"
        ditto "$mountpoint/Shotbeam.app" "$bundle"
        hdiutil detach "$mountpoint"
        mounted=false
        executable=$(python3 -I "$repo/scripts/smoke-published-unix.py" bundle "$bundle" "$version")
        lipo "$executable" -verify_arch arm64
        printf 'Published bundle version=%s architecture=%s\n' "$version" "$(lipo -archs "$executable")"
        assessment /usr/bin/codesign --verify --deep --strict --verbose=2 "$bundle"
        assessment /usr/bin/codesign --display --verbose=4 "$bundle"
        assessment /usr/sbin/spctl --assess --type execute --verbose=4 "$bundle"
        assessment /usr/bin/syspolicy_check distribution "$bundle"
        python3 -I "$repo/scripts/smoke-published-unix.py" run dmg "$work" "$executable"
        ;;
    capture)
        platform_core="$repo/apps/desktop/src-tauri/platform-core"
        test_source="$platform_core/tests/macos_capture.rs"
        [[ ! -e $test_source ]]
        cp "$probe_dir/macos_capture.rs" "$test_source"
        manifest="$platform_core/Cargo.toml"
        cargo +stable test --locked --manifest-path "$manifest" --test macos_capture --no-run
        swiftc "$probe_dir/fixture.swift" -o "$work/fixture"
        "$work/fixture" >"$work/fixture.log" 2>&1 &
        fixture_pid=$!
        for _ in {1..50}; do
            if grep -q '^fixture_ready ' "$work/fixture.log"; then
                break
            fi
            if ! kill -0 "$fixture_pid" 2>/dev/null; then
                break
            fi
            sleep 0.2
        done
        grep . "$work/fixture.log" || true
        if ! grep -q '^fixture_ready ' "$work/fixture.log"; then
            printf '%s\n' 'The synthetic fixture did not appear in the WindowServer session.' >&2
            exit 1
        fi
        SHOTBEAM_MACOS_CAPTURE_FIXTURE_PID=$fixture_pid \
            cargo +stable test --locked --manifest-path "$manifest" --test macos_capture -- --ignored --nocapture
        ;;
    *)
        printf '%s\n' 'Expected package or capture.' >&2
        exit 1
        ;;
esac
