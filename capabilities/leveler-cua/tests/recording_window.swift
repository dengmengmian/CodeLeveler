// Standalone, nonactivating test window. Only its window ID and owning PID are
// used by the opt-in native recording test. EOF closes the child automatically.
import AppKit

let app = NSApplication.shared
app.setActivationPolicy(.accessory)
let window = NSWindow(contentRect: NSRect(x: 50, y: 40, width: 300, height: 180),
                      styleMask: .borderless, backing: .buffered, defer: false)
window.isReleasedWhenClosed = false
window.isOpaque = true
window.hasShadow = false
window.ignoresMouseEvents = true
window.backgroundColor = .red
window.orderBack(nil)
window.display()
print(window.windowNumber)
fflush(stdout)
DispatchQueue.global().async {
    while let command = readLine() {
        DispatchQueue.main.async {
            window.backgroundColor = command == "blue" ? .blue : .red
            window.display()
        }
    }
    DispatchQueue.main.async {
        window.close()
        app.terminate(nil)
    }
}
app.run()
