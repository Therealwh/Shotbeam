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
export WAYLAND_DISPLAY=wayland-shotbeam

# GNOME Shell can auto-activate the portals while it starts.
dbus-update-activation-environment XDG_RUNTIME_DIR XDG_CONFIG_HOME XDG_DATA_HOME \
    XDG_CACHE_HOME XDG_CURRENT_DESKTOP XDG_SESSION_TYPE WAYLAND_DISPLAY GDK_BACKEND \
    NO_AT_BRIDGE GTK_A11Y GSETTINGS_BACKEND LIBGL_ALWAYS_SOFTWARE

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

reply=$(gdbus call --session --timeout 5 --dest org.a11y.Bus \
    --object-path /org/a11y/bus --method org.a11y.Bus.GetAddress)
address=${reply#*\'}
export AT_SPI_BUS_ADDRESS=${address%%\'*}
[[ $AT_SPI_BUS_ADDRESS == unix:* ]]
dbus-update-activation-environment AT_SPI_BUS_ADDRESS
gdbus call --session --timeout 5 --dest org.a11y.Bus --object-path /org/a11y/bus \
    --method org.freedesktop.DBus.Properties.Set org.a11y.Status IsEnabled '<true>' >/dev/null

gnome-shell --wayland --headless --no-x11 --wayland-display "$WAYLAND_DISPLAY" \
    --virtual-monitor 1280x900 > "$logs/gnome-shell.log" 2>&1 &
pids+=("$!")
wait_for 'GNOME Wayland socket' test -S "$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY"
wait_for 'Mutter ScreenCast service' bus_name org.gnome.Mutter.ScreenCast

activate_service() {
    gdbus call --session --timeout 10 --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
        --method org.freedesktop.DBus.StartServiceByName "$1" 0
}

backend=org.freedesktop.impl.portal.desktop.gnome
activate_service "$backend" > "$logs/gnome-portal.log"
wait_for 'GNOME portal backend' bus_name "$backend"
backend_screencast_ready() {
    gdbus call --session --timeout 1 --dest "$backend" \
        --object-path /org/freedesktop/portal/desktop --method org.freedesktop.DBus.Properties.Get \
        org.freedesktop.impl.portal.ScreenCast version > "$logs/backend-probe.log" 2>&1
}
wait_for 'ScreenCast interface on the GNOME backend' backend_screencast_ready
pid_reply=$(gdbus call --session --timeout 5 --dest org.freedesktop.DBus \
    --object-path /org/freedesktop/DBus --method org.freedesktop.DBus.GetConnectionUnixProcessID "$backend")
pid_pattern='^\(uint32 ([0-9]+),\)$'
[[ $pid_reply =~ $pid_pattern ]]
portal_pid=${BASH_REMATCH[1]}
[[ $(readlink -f "/proc/$portal_pid/exe") == /usr/libexec/xdg-desktop-portal-gnome ]]
printf 'GNOME portal owner PID: %s\n' "$portal_pid" >> "$logs/gnome-portal.log"
activate_service org.freedesktop.portal.Desktop > "$logs/desktop-portal.log"
wait_for 'desktop portal' bus_name org.freedesktop.portal.Desktop
screencast_ready() {
    local sources pattern='^\(<uint32 ([0-9]+)>,\)$'
    sources=$(gdbus call --session --timeout 1 --dest org.freedesktop.portal.Desktop \
        --object-path /org/freedesktop/portal/desktop --method org.freedesktop.DBus.Properties.Get \
        org.freedesktop.portal.ScreenCast AvailableSourceTypes 2> "$logs/portal-probe.log") || return
    printf '%s\n' "$sources" > "$logs/portal-probe.log"
    [[ $sources =~ $pattern ]] && (( (10#${BASH_REMATCH[1]} & 1) == 1 ))
}
wait_for 'GNOME ScreenCast monitor support' screencast_ready
printf 'GNOME Shell, native portal, and PipeWire are ready\n'

dbus-monitor --session \
    "type='method_call',interface='org.freedesktop.portal.Request',member='Close'" \
    "type='method_call',interface='org.freedesktop.portal.Session',member='Close'" \
    > "$logs/portal-close.log" 2>&1 &
pids+=("$!")
"$app" > "$logs/shotbeam.log" 2>&1 &
app_pid=$!
pids+=("$app_pid")
/usr/bin/python3 -I "$(dirname -- "${BASH_SOURCE[0]}")/smoke-gnome-wayland.py" \
    "$app_pid" "$portal_pid" "$logs/portal-close.log"
