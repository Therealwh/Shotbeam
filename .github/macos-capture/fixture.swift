import AppKit
import CoreGraphics
import Darwin

final class ColorFixture: NSView {
    override var isOpaque: Bool { true }
    override var isFlipped: Bool { true }

    override func draw(_ dirtyRect: NSRect) {
        let width = bounds.width / 2
        let height = bounds.height / 2
        let tiles: [(CGFloat, CGFloat, NSColor)] = [
            (0, 0, NSColor(srgbRed: 1, green: 0, blue: 0, alpha: 1)),
            (width, 0, NSColor(srgbRed: 0, green: 1, blue: 0, alpha: 1)),
            (0, height, NSColor(srgbRed: 0, green: 0, blue: 1, alpha: 1)),
            (width, height, NSColor(srgbRed: 1, green: 1, blue: 1, alpha: 1)),
        ]
        for (x, y, color) in tiles {
            color.setFill()
            NSRect(x: x, y: y, width: width, height: height).fill()
        }
    }
}

let application = NSApplication.shared
application.setActivationPolicy(.accessory)
let display = CGMainDisplayID()
guard let screen = NSScreen.screens.first(where: {
    ($0.deviceDescription[NSDeviceDescriptionKey("NSScreenNumber")] as? NSNumber)?.uint32Value == display
}) else {
    fputs("No AppKit screen for the primary display\n", stderr)
    exit(1)
}

let window = NSWindow(contentRect: screen.frame, styleMask: .borderless, backing: .buffered, defer: false)
window.setFrame(screen.frame, display: false)
window.contentView = ColorFixture(frame: NSRect(origin: .zero, size: screen.frame.size))
window.level = .floating
window.orderFrontRegardless()
window.displayIfNeeded()

DispatchQueue.main.asyncAfter(deadline: .now() + .milliseconds(500)) {
    let windows = CGWindowListCopyWindowInfo(.optionOnScreenOnly, kCGNullWindowID) as? [[String: Any]]
    let visible = windows?.contains {
        ($0[kCGWindowOwnerPID as String] as? NSNumber)?.int32Value == getpid()
            && ($0[kCGWindowNumber as String] as? NSNumber)?.intValue == window.windowNumber
    } ?? false
    guard visible else {
        fputs("Fixture window is missing from the WindowServer on-screen list\n", stderr)
        exit(1)
    }
    print("fixture_ready pid=\(getpid()) display=\(display) window=\(window.windowNumber) bounds=\(screen.frame)")
    fflush(stdout)
}
application.run()
