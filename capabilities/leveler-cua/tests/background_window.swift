// Isolated, nonactivating fixture. The mismatched button is in the target
// tree but exposes its sibling as AXWindow, simulating a stale/reparented node.
import AppKit

final class ForeignButton: NSButton {
    weak var foreign: NSWindow?
    override func accessibilityWindow() -> Any? { foreign }
}

final class ReparentedField: NSTextField {
    weak var foreign: NSWindow?
    override func accessibilityWindow() -> Any? {
        stringValue == "moved" ? foreign : super.accessibilityWindow()
    }
}

final class Panel: NSObject {
    let window: NSWindow
    let field = ReparentedField(string: "untouched")
    var count = 0

    init(x: CGFloat) {
        window = NSPanel(contentRect: NSRect(x: x, y: 60, width: 240, height: 135),
                          styleMask: [.titled, .nonactivatingPanel], backing: .buffered, defer: false)
        super.init()
        window.hidesOnDeactivate = false
        window.title = "CodeLeveler AX fixture"
        window.animationBehavior = .none
        window.isReleasedWhenClosed = false
        field.frame = NSRect(x: 10, y: 90, width: 200, height: 26)
        field.setAccessibilityIdentifier("fixture-field")
        window.contentView!.addSubview(field)
        let button = NSButton(title: "Increment", target: self, action: #selector(pressed))
        button.frame = NSRect(x: 10, y: 53, width: 150, height: 30)
        window.contentView!.addSubview(button)
    }

    @objc func pressed() { count += 1 }
}

let app = NSApplication.shared

final class Delegate: NSObject, NSApplicationDelegate {
    func applicationDidFinishLaunching(_ notification: Notification) {
        prepare()
    }
}

func prepare() {
    let target = Panel(x: 40)
    let sibling = Panel(x: 310)
    target.field.foreign = sibling.window
    let foreign = ForeignButton(title: "Mismatch", target: sibling, action: #selector(Panel.pressed))
    foreign.foreign = sibling.window
    foreign.frame = NSRect(x: 10, y: 15, width: 150, height: 30)
    target.window.contentView!.addSubview(foreign)
    target.window.orderBack(nil)
    sibling.window.orderBack(nil)

    // AppKit can activate a new process even with open -g. Relinquish
    // startup focus before any test action and sample the inactive state.
    DispatchQueue.main.asyncAfter(deadline: .now() + 0.1) {
        if app.isActive { app.deactivate() }
    }
    DispatchQueue.main.asyncAfter(deadline: .now() + 0.25) {
        observe(target, sibling)
    }
}

func observe(_ target: Panel, _ sibling: Panel) {
    let root = URL(fileURLWithPath: CommandLine.arguments[1])
    let front = NSWorkspace.shared.frontmostApplication?.processIdentifier
    let point = NSEvent.mouseLocation
    let deadline = ProcessInfo.processInfo.systemUptime + 15.0
    var status = "background"
    Timer.scheduledTimer(withTimeInterval: 0.025, repeats: true) { _ in
        let fm = FileManager.default
        if ProcessInfo.processInfo.systemUptime >= deadline ||
           !fm.fileExists(atPath: root.path) ||
           fm.fileExists(atPath: root.appendingPathComponent("quit").path) {
            target.window.close()
            sibling.window.close()
            app.terminate(nil)
            return
        }
        if app.isActive || NSWorkspace.shared.frontmostApplication?.processIdentifier == getpid() {
            status = "activated"
        } else if front == nil || front == getpid() || front != NSWorkspace.shared.frontmostApplication?.processIdentifier {
            status = "front-changed"
        } else if point != NSEvent.mouseLocation {
            status = "pointer-moved"
        }
        let request = root.appendingPathComponent("inspect")
        guard let token = try? String(contentsOf: request, encoding: .utf8) else { return }
        let summary = [token, String(target.window.windowNumber), String(getpid()),
                       target.field.stringValue, String(target.count),
                       sibling.field.stringValue, String(sibling.count),
                       status]
        try! summary.joined(separator: " ").write(to: root.appendingPathComponent("result"),
                                                  atomically: true, encoding: .utf8)
    }
}

let delegate = Delegate()
app.delegate = delegate
app.run()
