# Testing Wayland ScreenCast

Use a GNOME or KDE Wayland session with PipeWire and a matching `xdg-desktop-portal` backend. Open a test window with known dimensions and colors. Start **Capture via Wayland ScreenCast**, choose the window, and verify that the library contains one PNG with the expected pixels. Check that the system capture indicator disappears. Repeat with a monitor.

Cancel the chooser and confirm that the library is unchanged. Test a timeout, then try another capture. Verify that the ordinary Screenshot portal action still works. Test X11 capture in a separate X11 session.
