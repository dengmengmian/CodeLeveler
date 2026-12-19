// Local-only fixture for computer_document.rs. The UI and the offline movie
// reader run in different processes. Neither accepts desktop action commands.
import AppKit
import Vision

if CommandLine.arguments[1] == "--read-frames" {
    for path in CommandLine.arguments.dropFirst(2) {
        try autoreleasepool {
            let request = VNRecognizeTextRequest()
            request.recognitionLanguages = ["en-US"]
            request.recognitionLevel = .accurate
            request.usesLanguageCorrection = false
            try VNImageRequestHandler(url: URL(fileURLWithPath: path)).perform([request])
            print((request.results ?? []).compactMap { $0.topCandidates(1).first?.string }
                    .joined(separator: " "))
        }
    }
    exit(0)
}

let root = URL(fileURLWithPath: CommandLine.arguments[1], isDirectory: true)
let app = NSApplication.shared

final class Document: NSObject {
    let panel: NSPanel
    let url: URL
    let field: NSTextField
    let status = NSTextField(labelWithString: "Ready")
    let original: String

    init(directory: String, x: CGFloat) throws {
        url = root.appendingPathComponent(directory).appendingPathComponent("Document.txt")
        original = try String(contentsOf: url, encoding: .utf8)
        field = NSTextField(string: original)
        panel = NSPanel(contentRect: NSRect(x: x, y: 65, width: 410, height: 174),
                        styleMask: [.titled, .nonactivatingPanel], backing: .buffered, defer: false)
        super.init()
        panel.hidesOnDeactivate = false
        panel.isReleasedWhenClosed = false
        panel.animationBehavior = .none
        panel.title = url.lastPathComponent
        panel.appearance = NSAppearance(named: .aqua)
        panel.backgroundColor = .white
        field.frame = NSRect(x: 20, y: 108, width: 365, height: 48)
        field.font = .systemFont(ofSize: 32, weight: .medium)
        field.setAccessibilityIdentifier("document-field")
        panel.contentView!.addSubview(field)
        let button = NSButton(title: "Save document", target: self, action: #selector(save))
        button.frame = NSRect(x: 17, y: 15, width: 180, height: 38)
        button.setAccessibilityIdentifier("save-document")
        panel.contentView!.addSubview(button)
        status.frame = NSRect(x: 20, y: 60, width: 350, height: 40)
        status.font = .systemFont(ofSize: 26, weight: .bold)
        panel.contentView!.addSubview(status)
        panel.orderBack(nil)
        panel.display()
    }

    func refresh() {
        if status.stringValue == "Ready" && field.stringValue != original {
            status.stringValue = "Edited"
            panel.display()
        }
    }

    @objc func save() {
        do {
            try field.stringValue.write(to: url, atomically: true, encoding: .utf8)
            status.stringValue = "Saved"
        } catch {
            status.stringValue = "Failed"
        }
        panel.display()
    }
}

final class Delegate: NSObject, NSApplicationDelegate {
    func applicationDidFinishLaunching(_ notification: Notification) {
        let target = try! Document(directory: "target", x: 40)
        let sibling = try! Document(directory: "sibling", x: 470)
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.1) {
            if app.isActive { app.deactivate() }
        }
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.3) {
            self.monitor(target, sibling)
        }
    }

    func monitor(_ target: Document, _ sibling: Document) {
        let front = NSWorkspace.shared.frontmostApplication?.processIdentifier
        let pointer = NSEvent.mouseLocation
        let deadline = ProcessInfo.processInfo.systemUptime + 45
        var state = "background"
        var last = ""
        Timer.scheduledTimer(withTimeInterval: 0.025, repeats: true) { _ in
            if !FileManager.default.fileExists(atPath: root.path) ||
                FileManager.default.fileExists(atPath: root.appendingPathComponent("quit").path) ||
                ProcessInfo.processInfo.systemUptime > deadline {
                target.panel.close()
                sibling.panel.close()
                app.terminate(nil)
                return
            }
            if app.isActive || front == nil || front == getpid() ||
                NSWorkspace.shared.frontmostApplication?.processIdentifier != front {
                state = "front-changed"
            } else if NSEvent.mouseLocation != pointer {
                state = "pointer-moved"
            }
            target.refresh()
            sibling.refresh()
            let values = [String(getpid()), String(target.panel.windowNumber),
                          String(sibling.panel.windowNumber), state, target.status.stringValue,
                          sibling.status.stringValue, sibling.field.stringValue]
            let summary = values.joined(separator: " ")
            if summary != last {
                try? summary.write(to: root.appendingPathComponent("observation"),
                                   atomically: true, encoding: .utf8)
                last = summary
            }
        }
    }
}

let delegate = Delegate()
app.delegate = delegate
app.run()
