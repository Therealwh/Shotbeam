#!/usr/bin/env bash
# Run in a private D-Bus session on a disposable Linux runner.
set -euo pipefail

app=$1
logs=$2
[[ $(uname -s) == Linux && $EUID -ne 0 && -x $app ]]
: "${DBUS_SESSION_BUS_ADDRESS:?run with dbus-run-session}"
mkdir -p "$logs"
work=$(mktemp -d)
pids=()
cleanup() {
    local status=$? log
    trap - EXIT
    for ((i=${#pids[@]}-1; i>=0; i--)); do
        kill "${pids[i]}" 2>/dev/null || true
    done
    wait || true
    if ((status)); then
        for log in "$logs"/*.log; do
            [[ -f $log ]] || continue
            printf '\n%s\n' "${log##*/}" >&2
            tail -n 35 "$log" >&2
        done
    fi
    # The Documents portal is D-Bus activated and can outlive these children.
    local documents="$work/runtime/doc"
    if mountpoint -q -- "$documents"; then
        fusermount3 -uz -- "$documents" || status=1
    fi
    rm -rf -- "$work" || status=1
    exit "$status"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

export LC_ALL=C.UTF-8 XDG_CURRENT_DESKTOP=GNOME XDG_SESSION_TYPE=wayland
export XDG_RUNTIME_DIR="$work/runtime" XDG_CONFIG_HOME="$work/config"
export XDG_CACHE_HOME="$work/cache" XDG_DATA_HOME="$work/data"
export GDK_BACKEND=wayland GSETTINGS_BACKEND=memory NO_AT_BRIDGE=0 GTK_A11Y=atspi
export LIBGL_ALWAYS_SOFTWARE=1 WEBKIT_DISABLE_DMABUF_RENDERER=1
unset DISPLAY WAYLAND_DISPLAY WAYLAND_SOCKET PIPEWIRE_REMOTE PIPEWIRE_RUNTIME_DIR AT_SPI_BUS_ADDRESS
mkdir -m 700 "$XDG_RUNTIME_DIR"

wait_for() {
    local label=$1 attempt
    shift
    for ((attempt=0; attempt<100; attempt++)); do
        if "$@"; then return; fi
        sleep 0.15
    done
    printf 'Timed out waiting for %s\n' "$label" >&2
    return 1
}

bus_name() {
    gdbus call --session --timeout 1 --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
        --method org.freedesktop.DBus.NameHasOwner "$1" | grep -qx '(true,)'
}

pipewire > "$logs/pipewire.log" 2>&1 &
pids+=("$!")
pipewire_ready() { timeout 1 pw-cli info 0 >/dev/null 2>&1; }
wait_for PipeWire pipewire_ready
wireplumber > "$logs/wireplumber.log" 2>&1 &
pids+=("$!")

# Start the private accessibility bus before Shell loads its ATK bridge.
dbus-update-activation-environment XDG_RUNTIME_DIR XDG_CONFIG_HOME XDG_DATA_HOME \
    XDG_CACHE_HOME XDG_CURRENT_DESKTOP XDG_SESSION_TYPE GDK_BACKEND NO_AT_BRIDGE GTK_A11Y
reply=$(gdbus call --session --timeout 5 --dest org.a11y.Bus \
    --object-path /org/a11y/bus --method org.a11y.Bus.GetAddress)
address=${reply#*\'}
export AT_SPI_BUS_ADDRESS=${address%%\'*}
[[ $AT_SPI_BUS_ADDRESS == unix:* ]]
[[ $(gnome-shell --version) =~ ^GNOME\ Shell\ 50([.]|$) ]]
dbus-update-activation-environment AT_SPI_BUS_ADDRESS
gdbus call --session --timeout 5 --dest org.a11y.Bus --object-path /org/a11y/bus \
    --method org.freedesktop.DBus.Properties.Set org.a11y.Status IsEnabled '<true>' >/dev/null

gnome-shell --wayland --headless --no-x11 --virtual-monitor 1280x900 > "$logs/gnome-shell.log" 2>&1 &
shell_pid=$!
pids+=("$shell_pid")
wayland_socket() {
    local socket
    for socket in "$XDG_RUNTIME_DIR"/wayland-*; do
        if [[ -S $socket ]]; then
            export WAYLAND_DISPLAY=${socket##*/}
            return 0
        fi
    done
    return 1
}
wait_for 'GNOME Wayland socket' wayland_socket
wait_for 'Mutter ScreenCast service' bus_name org.gnome.Mutter.ScreenCast

dbus-update-activation-environment WAYLAND_DISPLAY

/usr/libexec/xdg-desktop-portal-gnome --verbose > "$logs/gnome-portal.log" 2>&1 &
portal_pid=$!
pids+=("$portal_pid")
wait_for 'GNOME portal backend' bus_name org.freedesktop.impl.portal.desktop.gnome
backend_screencast_ready() {
    gdbus call --session --timeout 1 --dest org.freedesktop.impl.portal.desktop.gnome \
        --object-path /org/freedesktop/portal/desktop --method org.freedesktop.DBus.Properties.Get \
        org.freedesktop.impl.portal.ScreenCast version > "$logs/backend-probe.log" 2>&1
}
wait_for 'ScreenCast interface on the GNOME backend' backend_screencast_ready
/usr/libexec/xdg-desktop-portal --verbose > "$logs/desktop-portal.log" 2>&1 &
pids+=("$!")
wait_for 'desktop portal' bus_name org.freedesktop.portal.Desktop
screencast_ready() {
    local sources pattern='^\(<uint32 ([0-9]+)>,\)$'
    sources=$(gdbus call --session --timeout 1 --dest org.freedesktop.portal.Desktop \
        --object-path /org/freedesktop/portal/desktop --method org.freedesktop.DBus.Properties.Get \
        org.freedesktop.portal.ScreenCast AvailableSourceTypes 2> "$logs/portal-probe.log") || return
    printf '%s\n' "$sources" > "$logs/portal-probe.log"
    [[ $sources =~ $pattern ]] && (( (10#${BASH_REMATCH[1]} & 2) == 2 ))
}
wait_for 'GNOME ScreenCast support' screencast_ready
bus_pid() {
    gdbus call --session --timeout 5 --dest org.freedesktop.DBus \
        --object-path /org/freedesktop/DBus --method org.freedesktop.DBus.GetConnectionUnixProcessID "$1"
}
[[ $(bus_pid org.gnome.Mutter.ScreenCast) == "(uint32 $shell_pid,)" ]]
[[ $(bus_pid org.freedesktop.impl.portal.desktop.gnome) == "(uint32 $portal_pid,)" ]]
printf 'Private GNOME 50 Wayland session ready (Shell PID %s, portal PID %s)\n' "$shell_pid" "$portal_pid"

dbus-monitor --session \
    "interface='org.freedesktop.portal.ScreenCast'" \
    "interface='org.freedesktop.portal.Request',member='Response'" \
    "interface='org.freedesktop.portal.Session',member='Close'" \
    "interface='org.gnome.Mutter.ScreenCast.Session'" \
    > "$logs/portal-trace.log" 2>&1 &
pids+=("$!")
driver="$(dirname -- "${BASH_SOURCE[0]}")/smoke-gnome-wayland.py"
/usr/bin/python3 -I "$driver" fixture > "$logs/fixture.log" 2>&1 &
fixture_pid=$!
pids+=("$fixture_pid")
"$app" > "$logs/shotbeam.log" 2>&1 &
app_pid=$!
pids+=("$app_pid")
/usr/bin/python3 -I "$driver" "$app_pid" "$portal_pid" "$shell_pid" "$fixture_pid" "$logs"
