// Only this test's private window records drag events. Exit on parent EOF.
import AppKit

class DragSurface: NSView {
    @objc func verifyMenu(_ sender: Any?) {
        print("menu action received")
        fflush(stdout)
    }

    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    func report(_ phase: String, _ event: NSEvent) {
        let position = event.locationInWindow
        print(phase, Int(position.x.rounded()), Int(position.y.rounded()))
        fflush(stdout)
    }

    override func mouseDown(with event: NSEvent) { report("down", event) }
    override func mouseDragged(with event: NSEvent) { report("drag", event) }
    override func mouseUp(with event: NSEvent) { report("up", event) }
}

let app = NSApplication.shared
app.setActivationPolicy(.regular)
let frame = NSRect(x: 0, y: 0, width: 420, height: 240)
let window = NSWindow(contentRect: frame, styleMask: [.titled, .resizable], backing: .buffered, defer: false)
window.contentView = DragSurface(frame: frame)
let bar = NSMenu()
let appItem = bar.addItem(withTitle: "Application", action: nil, keyEquivalent: "")
appItem.submenu = NSMenu(title: "Application")
let fixtureItem = bar.addItem(withTitle: "Fixture", action: nil, keyEquivalent: "")
let submenu = NSMenu(title: "Fixture")
let command = submenu.addItem(withTitle: "Verify", action: #selector(DragSurface.verifyMenu(_:)), keyEquivalent: "")
command.target = window.contentView
fixtureItem.submenu = submenu
app.mainMenu = bar
window.title = "CodeLeveler drag fixture"
window.isReleasedWhenClosed = false
window.animationBehavior = .none
window.collectionBehavior = [.moveToActiveSpace, .fullScreenAuxiliary]
window.setFrameOrigin(NSPoint(x: 120, y: 140))
window.makeKeyAndOrderFront(nil)
window.display()
DispatchQueue.main.async {
    app.activate()
    window.setFrameOrigin(NSPoint(x: 120, y: 140))
    print(window.windowNumber)
    fflush(stdout)
}
DispatchQueue.global().async {
    _ = readLine()
    DispatchQueue.main.async {
        window.close()
        app.terminate(nil)
    }
}
app.run()
