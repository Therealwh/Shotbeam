import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Meta from 'gi://Meta';

import * as Main from 'resource:///org/gnome/shell/ui/main.js';

export const METRICS = {};

let keyboard;

export function init() {
    const path = GLib.getenv('SHOTBEAM_FOCUS_DIR');
    if (!path)
        throw new Error('Missing private focus directory');

    // A headless seat needs a keyboard to send wl_keyboard.enter on focus changes.
    const seat = global.stage.context.get_backend().get_default_seat();
    keyboard = seat.create_virtual_device(Clutter.InputDeviceType.KEYBOARD_DEVICE);
    const request = Gio.File.new_for_path(GLib.build_filenamev([path, 'request']));
    const response = GLib.build_filenamev([path, 'response']);
    const decoder = new TextDecoder();
    GLib.timeout_add(GLib.PRIORITY_DEFAULT, 50, () => {
        if (!request.query_exists(null))
            return GLib.SOURCE_CONTINUE;
        const [, bytes] = request.load_contents(null);
        request.delete(null);
        try {
            const { pid, title } = JSON.parse(decoder.decode(bytes));
            const selection = global.display.get_selection();
            const png = (selection.get_mimetypes(Meta.SelectionType.CLIPBOARD) ?? []).includes('image/png');
            const windows = global.get_window_actors().map(actor => actor.meta_window);
            const window = windows.find(candidate => candidate.get_pid() === pid && candidate.get_title() === title);
            if (window && (global.display.get_focus_window() !== window || Main.overview.visible))
                Main.activateWindow(window, global.display.get_current_time_roundtrip());
            const focus = global.display.get_focus_window();
            const focused = Boolean(window && focus === window && !Main.overview.visible);
            if (focused) {
                keyboard.notify_keyval(GLib.get_monotonic_time(), Clutter.KEY_Shift_L, Clutter.KeyState.PRESSED);
                keyboard.notify_keyval(GLib.get_monotonic_time(), Clutter.KEY_Shift_L, Clutter.KeyState.RELEASED);
            }
            GLib.file_set_contents(response, JSON.stringify({
                focused,
                focus: focus?.get_title(),
                overview: Main.overview.visible,
                windows: windows.map(candidate => [candidate.get_pid(), candidate.get_title()]),
                png,
                keyboard: keyboard !== null,
            }));
        } catch (error) {
            GLib.file_set_contents(response, JSON.stringify({ error: String(error) }));
        }
        return GLib.SOURCE_CONTINUE;
    });
}

export async function run() {
    // The test harness owns the compositor lifetime.
    await new Promise(() => {});
}
