// Synthetic secondary-display fixture for manual multi-display acceptance.
// Places one window on a non-main screen (negative or offset coordinates),
// records pointer clicks inside its own content, and exits on "quit".
import AppKit

let root = URL(fileURLWithPath: CommandLine.arguments[1], isDirectory: true)
let app = NSApplication.shared

final class Surface: NSView {
    let root: URL
    init(frame: NSRect, root: URL) {
        self.root = root
        super.init(frame: frame)
    }
    required init?(coder: NSCoder) { fatalError("init(coder:)") }
    override var isFlipped: Bool { true }
    override var acceptsFirstResponder: Bool { true }
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
    override func mouseDown(with event: NSEvent) {
        let p = convert(event.locationInWindow, from: nil)
        let line = "click \(Int(p.x)) \(Int(p.y))\n"
        let url = root.appendingPathComponent("clicks.log")
        let old = (try? String(contentsOf: url, encoding: .utf8)) ?? ""
        try? (old + line).write(to: url, atomically: true, encoding: .utf8)
    }
    override func draw(_ dirtyRect: NSRect) {
        NSColor(calibratedWhite: 0.15, alpha: 1).setFill()
        bounds.fill()
        NSColor.systemGreen.setFill()
        NSRect(x: 40, y: 40, width: bounds.width - 80, height: bounds.height - 80).fill()
    }
}

final class Delegate: NSObject, NSApplicationDelegate {
    let root: URL
    var panel: NSWindow!
    init(root: URL) { self.root = root }
    func applicationDidFinishLaunching(_ notification: Notification) {
        let screens = NSScreen.screens
        guard let second = screens.first(where: { $0 != NSScreen.main }) else {
            print("NO_SECOND_SCREEN")
            fflush(stdout)
            app.terminate(nil)
            return
        }
        let frame = second.frame
        let size = NSSize(width: 420, height: 260)
        let origin = NSPoint(x: frame.origin.x + 24, y: frame.origin.y + 120)
        panel = NSWindow(contentRect: NSRect(origin: origin, size: size),
                         styleMask: [.titled, .closable],
                         backing: .buffered, defer: false)
        panel.title = "Multi Display Fixture"
        panel.isReleasedWhenClosed = false
        panel.animationBehavior = .none
        panel.setFrameOrigin(origin)
        panel.contentView = Surface(frame: NSRect(origin: .zero, size: size), root: root)
        panel.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
        print(panel.windowNumber)
        fflush(stdout)
        Timer.scheduledTimer(withTimeInterval: 0.05, repeats: true) { _ in
            if FileManager.default.fileExists(atPath: self.root.appendingPathComponent("quit").path) {
                app.terminate(nil)
            }
        }
        DispatchQueue.main.asyncAfter(deadline: .now() + 60) { app.terminate(nil) }
    }
}

let delegate = Delegate(root: root)
app.delegate = delegate
app.setActivationPolicy(.regular)
app.run()