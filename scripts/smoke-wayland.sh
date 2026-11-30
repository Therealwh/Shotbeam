#!/usr/bin/env bash
# Run as a regular user on a disposable Linux test host.
set -euo pipefail

root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)
[[ $(uname -s) == Linux && $EUID -ne 0 ]] || {
    printf '%s\n' 'Run this test as a regular user on Linux.' >&2
    exit 2
}
case ${1:-} in
    ''|--ui) exec dbus-run-session -- bash "$0" --private-session "$@" ;;
    --private-session) shift; : "${DBUS_SESSION_BUS_ADDRESS:?run through dbus-run-session}" ;;
    *) exit 2 ;;
esac
ui=0
ui_case=default
if (($#)); then
    if [[ $# -lt 2 || $# -gt 3 || $1 != --ui || $2 != /* || ! -x $2 ]]; then
        printf 'Usage: %s [--ui /absolute/path/to/shotbeam [default|screenshot|screencast-timeout]]\n' "$0" >&2
        exit 2
    fi
    ui=1
    app=$2
    ui_case=${3:-default}
    case $ui_case in
        default|screencast-timeout) ;;
        screenshot)
            [[ -x $root/scripts/smoke-wayland-pointer ]] || {
                printf '%s\n' 'The Screenshot case needs the smoke-wayland-pointer helper.' >&2
                exit 2
            }
            # xdpw 0.8.5 writes a fixed filename. Use this case in a disposable
            # job container and refuse to overwrite an existing file.
            [[ ! -e /tmp/out.png && ! -L /tmp/out.png ]] || {
                printf '%s\n' 'The Screenshot case requires an unused /tmp/out.png.' >&2
                exit 2
            }
            ;;
        *) printf 'Unknown Wayland UI case: %s\n' "$ui_case" >&2; exit 2 ;;
    esac
fi

work=$(mktemp -d /tmp/shotbeam-wayland.XXXXXXXX)
pids=()
cleanup() {
    local status=$? index log
    trap - EXIT
    for ((index=${#pids[@]} - 1; index >= 0; index--)); do
        kill "${pids[index]}" 2>/dev/null || true
    done
    if ((status != 0)); then
        for log in "$work"/*.log; do
            [[ -f $log ]] || continue
            printf '\n%s\n' "${log##*/}" >&2
            tail -n 40 "$log" >&2
        done
    fi
    wait || true
    if [[ $ui_case == screenshot && -O /tmp/out.png ]]; then
        rm -f -- /tmp/out.png
    fi
    rm -rf -- "$work"
    exit "$status"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

export XDG_RUNTIME_DIR="$work/runtime" XDG_CONFIG_HOME="$work/config"
export XDG_CACHE_HOME="$work/cache" XDG_DATA_HOME="$work/data"
export XDG_CURRENT_DESKTOP=sway XDG_SESSION_TYPE=wayland
export WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=1 WLR_RENDERER=pixman
export WLR_LIBINPUT_NO_DEVICES=1 SHOTBEAM_WAYLAND_SMOKE_DIR="$work"
export SHOTBEAM_WAYLAND_SMOKE_CASE="$ui_case"
unset DISPLAY WAYLAND_DISPLAY WAYLAND_SOCKET SWAYSOCK PIPEWIRE_REMOTE PIPEWIRE_RUNTIME_DIR
mkdir -m 700 -- "$XDG_RUNTIME_DIR"
mkdir -p -- "$XDG_CONFIG_HOME/xdg-desktop-portal"
if ((ui)); then
    export WLR_HEADLESS_OUTPUTS=2 GDK_BACKEND=wayland NO_AT_BRIDGE=0
    export LC_ALL=C.UTF-8 GSETTINGS_BACKEND=memory
fi

python3 - "$work/pattern.png" <<'PY'
import struct
import sys
import zlib
from pathlib import Path


def chunk(kind, data):
    return struct.pack('!I', len(data)) + kind + data + struct.pack('!I', zlib.crc32(kind + data))


red, green, blue, white = bytes((255, 0, 0)), bytes((0, 255, 0)), bytes((0, 0, 255)), bytes((255, 255, 255))
top = b'\0' + red * 320 + green * 320
bottom = b'\0' + blue * 320 + white * 320
pattern = Path(sys.argv[1])
for path, rows in (
    (pattern, top * 240 + bottom * 240),
    (pattern.with_name('alternate.png'), top * 239 + bottom * 241),
):
    with path.open('wb') as output:
        output.write(b'\x89PNG\r\n\x1a\n')
        output.write(chunk(b'IHDR', struct.pack('!2I5B', 640, 480, 8, 2, 0, 0, 0)))
        output.write(chunk(b'IDAT', zlib.compress(rows)))
        output.write(chunk(b'IEND', b''))
PY

printf '%s\n' 'xwayland disable' 'output * mode 640x480 scale 1 transform normal' \
    'for_window [title="^Shotbeam Wayland fixture$"] floating enable, border none, move position center' \
    "output * bg $work/pattern.png stretch" > "$work/sway.conf"
if ((ui)); then
    # Only the synthetic scene occupies HEADLESS-1. The app and chooser use HEADLESS-2.
    printf '%s\n' 'output HEADLESS-1 position 0 0' \
        'output HEADLESS-2 mode 1280x900 position 640 0' \
        'workspace 1 output HEADLESS-1' 'workspace 2 output HEADLESS-2' \
        'assign [title="^Shotbeam Wayland fixture$"] workspace 1' \
        'assign [title="^Shotbeam$"] workspace 2' \
        'assign [title="^Shotbeam Quick Shelf$"] workspace 2' \
        'assign [title="^Shotbeam Smoke Source Chooser$"] workspace 2' \
        'for_window [title="^Shotbeam Smoke Source Chooser$"] floating enable, move position center' >> "$work/sway.conf"
fi
cat > "$XDG_CONFIG_HOME/xdg-desktop-portal/sway-portals.conf" <<'CONF'
[preferred]
default=none
org.freedesktop.impl.portal.ScreenCast=wlr
CONF
if [[ $ui_case == screenshot ]]; then
    # The desktop portal needs an Access implementation to expose Screenshot.
    # The interactive request itself goes to wlr, which waits for real slurp input.
    printf '%s\n' 'org.freedesktop.impl.portal.Access=gtk' \
        'org.freedesktop.impl.portal.Screenshot=wlr' \
        >> "$XDG_CONFIG_HOME/xdg-desktop-portal/sway-portals.conf"
fi
cat > "$work/choose-output" <<'CHOOSER'
#!/usr/bin/env bash
set -euo pipefail
work=${SHOTBEAM_WAYLAND_SMOKE_DIR:?}
mapfile -t offered
choice=$(<"$work/choice")
case $choice in
    monitor) label='Monitor: HEADLESS-' ;;
    window) label='Window: Shotbeam Wayland fixture (' ;;
    cancel) printf '%s\n' "$choice" >> "$work/chosen.log"; exit 0 ;;
    *) exit 1 ;;
esac
matches=()
for source in "${offered[@]}"; do
    [[ $source == "$label"* ]] && matches+=("$source")
done
if [[ ${#matches[@]} -ne 1 ]] || [[ $choice == window && ${#offered[@]} -ne 1 ]]; then
    printf 'Unexpected sources for %s: %s\n' "$choice" "${offered[*]}" >> "$work/chosen.log"
    exit 1
fi
printf '%s\n' "$choice" >> "$work/chosen.log"
printf '%s\n' "${matches[0]}"
CHOOSER
chmod 700 "$work/choose-output"
printf '[screencast]\nchooser_type=dmenu\nchooser_cmd=%s\nmax_fps=5\n' \
    "$work/choose-output" > "$work/wlr.conf"
if ((ui)); then
    # xdg-desktop-portal-wlr runs chooser_cmd through sh. Use the private,
    # whitespace-free work directory and keep the dmenu stdin/stdout protocol.
    cp -- "$root/scripts/smoke-wayland-ui.py" "$work/ui.py"
    printf '[screencast]\nchooser_type=dmenu\nchooser_cmd=exec /usr/bin/python3 -I %s chooser\nmax_fps=5\n' \
        "$work/ui.py" > "$work/wlr.conf"
fi

wait_for() {
    local label=$1 attempt
    shift
    for ((attempt=0; attempt<100; attempt++)); do
        if "$@"; then return; fi
        sleep 0.1
    done
    printf 'Timed out waiting for %s\n' "$label" >&2
    return 1
}

sway --config "$work/sway.conf" > "$work/sway.log" 2>&1 &
pids+=("$!")
sway_ready() {
    local socket ipc="$XDG_RUNTIME_DIR/sway-ipc.$UID.${pids[0]}.sock"
    [[ -S $ipc ]] || return 1
    for socket in "$XDG_RUNTIME_DIR"/wayland-*; do
        if [[ -S $socket ]]; then
            export WAYLAND_DISPLAY=${socket##*/} SWAYSOCK=$ipc
            return 0
        fi
    done
    return 1
}
wait_for Sway sway_ready
pattern_ready() {
    local output=()
    if ((ui)); then output=(-o HEADLESS-1); fi
    timeout 2 grim "${output[@]}" "$work/ready.png" >/dev/null 2>&1 && python3 - "$work/ready.png" <<'PY'
import sys
from PIL import Image

with Image.open(sys.argv[1]) as image:
    rgb = image.convert('RGB')
    if rgb.size != (640, 480):
        sys.exit(1)
    points = [(80, 60), (560, 60), (80, 420), (560, 420)]
    colors = [(255, 0, 0), (0, 255, 0), (0, 0, 255), (255, 255, 255)]
    sys.exit([rgb.getpixel(point) for point in points] != colors)
PY
}
wait_for 'Sway test pattern' pattern_ready

GDK_BACKEND=wayland python3 - <<'PY' > "$work/window.log" 2>&1 &
import gi

gi.require_version('Gtk', '3.0')
from gi.repository import GLib, Gtk

WIDTH, HEIGHT = 256, 160
COLORS = [(1, 1, 0), (0, 1, 1), (1, 0, 1), (0, 0, 0)]
shift = 0


def draw(_widget, cr):
    split = HEIGHT // 2 + shift
    for (x, y, height), color in zip(
        [(0, 0, split), (WIDTH // 2, 0, split),
         (0, split, HEIGHT - split), (WIDTH // 2, split, HEIGHT - split)],
        COLORS,
    ):
        cr.set_source_rgb(*color)
        cr.rectangle(x, y, WIDTH // 2, height)
        cr.fill()


def repaint():
    global shift
    shift = 1 - shift
    area.queue_draw()
    return GLib.SOURCE_CONTINUE


window = Gtk.Window(title='Shotbeam Wayland fixture', decorated=False, resizable=False)
area = Gtk.DrawingArea()
area.set_size_request(WIDTH, HEIGHT)
area.connect('draw', draw)
window.add(area)
window.connect('destroy', Gtk.main_quit)
window.show_all()
GLib.timeout_add(500, repaint)
Gtk.main()
PY
pids+=("$!")
window_ready() {
    timeout 2 swaymsg -t get_tree | python3 -c '
import json
import sys


def walk(node):
    yield node
    for child in node["nodes"] + node["floating_nodes"]:
        yield from walk(child)


sys.exit(not any(
    node["name"] == "Shotbeam Wayland fixture" and node["shell"] == "xdg_shell"
    and (node["rect"]["width"], node["rect"]["height"]) == (256, 160)
    for node in walk(json.load(sys.stdin))
))'
}
wait_for 'Wayland test window' window_ready

pipewire > "$work/pipewire.log" 2>&1 &
pids+=("$!")
pipewire_ready() { timeout 1 pw-cli info 0 >/dev/null 2>&1; }
wait_for PipeWire pipewire_ready
wireplumber > "$work/wireplumber.log" 2>&1 &
pids+=("$!")

if ((ui)); then
    # GTK and WebKit need to use the same private accessibility bus.
    a11y_reply=$(gdbus call --session --timeout 5 --dest org.a11y.Bus \
        --object-path /org/a11y/bus --method org.a11y.Bus.GetAddress)
    a11y_address=${a11y_reply#*\'}
    export AT_SPI_BUS_ADDRESS=${a11y_address%%\'*}
    [[ $AT_SPI_BUS_ADDRESS == unix:* ]]
    gdbus call --session --timeout 5 --dest org.a11y.Bus --object-path /org/a11y/bus \
        --method org.freedesktop.DBus.Properties.Set org.a11y.Status IsEnabled '<true>' >/dev/null
fi

portal_dir=${SHOTBEAM_PORTAL_LIBEXEC:-/usr/libexec}
portal_wlr=${SHOTBEAM_PORTAL_WLR:-$portal_dir/xdg-desktop-portal-wlr}
dbus-update-activation-environment XDG_RUNTIME_DIR XDG_CONFIG_HOME XDG_DATA_HOME \
    XDG_CACHE_HOME XDG_CURRENT_DESKTOP XDG_SESSION_TYPE WAYLAND_DISPLAY
# xdpw's interactive Screenshot path launches slurp, which reads optional
# geometry from stdin before it maps its overlay. Give it EOF, like a daemon.
"$portal_wlr" --loglevel TRACE --config "$work/wlr.conf" </dev/null > "$work/portal-wlr.log" 2>&1 &
pids+=("$!")
portal_name() {
    gdbus call --session --timeout 1 --dest org.freedesktop.DBus \
        --object-path /org/freedesktop/DBus --method org.freedesktop.DBus.NameHasOwner \
        "$1" 2>/dev/null | grep -qx '(true,)'
}
wait_for 'wlroots portal backend' portal_name org.freedesktop.impl.portal.desktop.wlr
"$portal_dir/xdg-desktop-portal" > "$work/portal.log" 2>&1 &
pids+=("$!")
wait_for 'desktop portal bus name' portal_name org.freedesktop.portal.Desktop
portal_ready() {
    local reply
    reply=$(gdbus call --session --timeout 1 --dest org.freedesktop.portal.Desktop \
        --object-path /org/freedesktop/portal/desktop --method org.freedesktop.DBus.Properties.Get \
        org.freedesktop.portal.ScreenCast AvailableSourceTypes 2> "$work/portal-probe.log") || return 1
    printf '%s\n' "$reply" > "$work/portal-probe.log"
    # Require both monitor (bit 0) and window (bit 1) capture.
    local mask='^\(<uint32 ([0-9]{1,10})>,\)$'
    [[ $reply =~ $mask ]] && (( (10#${BASH_REMATCH[1]} & 3) == 3 ))
}
wait_for 'ScreenCast monitor and window sources' portal_ready
if [[ $ui_case == screenshot ]]; then
    screenshot_ready() {
        local reply
        reply=$(gdbus call --session --timeout 1 --dest org.freedesktop.portal.Desktop \
            --object-path /org/freedesktop/portal/desktop --method org.freedesktop.DBus.Properties.Get \
            org.freedesktop.portal.Screenshot version 2> "$work/screenshot-probe.log") || return 1
        printf '%s\n' "$reply" > "$work/screenshot-probe.log"
        local version='^\(<uint32 ([0-9]{1,10})>,\)$'
        [[ $reply =~ $version ]] && ((10#${BASH_REMATCH[1]} >= 2))
    }
    wait_for 'interactive Screenshot portal' screenshot_ready
fi

# Keep the virtual output repainting while preserving the four sample colors.
# Some compositors defer capture of an unchanged output until the next repaint.
(
    while :; do
        for pattern in alternate.png pattern.png; do
            swaymsg output '*' bg "$work/$pattern" stretch >/dev/null
            sleep 0.5
        done
    done
) > "$work/repaint.log" 2>&1 &
pids+=("$!")

if ((ui)); then
    if [[ $ui_case == screencast-timeout ]]; then
        dbus-monitor --session \
            "type='method_call',interface='org.freedesktop.portal.Request',member='Close'" \
            "type='method_call',interface='org.freedesktop.portal.Session',member='Close'" \
            > "$work/portal-close.log" 2>&1 &
        pids+=("$!")
    fi
    # GitHub's job container can block WebKit's nested bubblewrap namespaces.
    # Only the disposable, unprivileged app with its bundled frontend needs this.
    WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS=1 WEBKIT_DISABLE_DMABUF_RENDERER=1 \
        LIBGL_ALWAYS_SOFTWARE=1 "$app" > "$work/shotbeam.log" 2>&1 &
    pids+=("$!")
    ui_timeout=120
    if [[ $ui_case == screencast-timeout ]]; then ui_timeout=170; fi
    timeout -k 5 "$ui_timeout" /usr/bin/python3 -I "$work/ui.py" drive "${pids[-1]}" "$ui_case" \
        "$root/scripts/smoke-wayland-pointer"
else
    timeout 180 cargo test --locked --manifest-path "$root/apps/desktop/src-tauri/platform-core/Cargo.toml" \
        --test wayland_screencast -- --ignored --nocapture
fi
