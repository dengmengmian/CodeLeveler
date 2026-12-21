import AppKit
import Carbon
import Foundation
import UserNotifications

// One JSON request in, one JSON response out.
//
// This is a real application bundle started through LaunchServices. A plain
// executable started from a terminal is not a registered app, so macOS refuses
// UserNotifications and attributes Apple Events to the terminal instead of to
// CodeLeveler. The bundle is installed once by the Rust adapter, never created
// per call.
//
// Request:  a JSON file (argv[1]) or stdin when no path is given.
// Response: a JSON file (argv[2]) or stdout when no path is given.

struct Request: Decodable {
    var op: String
    var id: String?
    var at: Double?
    var title: String?
    var body: String?
    var ask: Bool?
    var script: String?
    var payload_dir: String?
    var timeout_secs: Double?
}

let arguments = CommandLine.arguments
// LaunchServices opens the app without a request when the user opens it
// from Finder. Keep the host alive while the desktop permission guide runs.
if arguments.count == 1 && Bundle.main.bundleURL.pathExtension == "app" {
    let desktop = Bundle.main.bundleURL.appendingPathComponent("Contents/MacOS/leveler-desktop-host")
    if FileManager.default.isExecutableFile(atPath: desktop.path) {
        let guide = Process()
        guide.executableURL = desktop
        guide.arguments = ["setup"]
        try guide.run()
        guide.waitUntilExit()
        exit(guide.terminationStatus)
    }
}
let requestPath = arguments.count > 1 && !arguments[1].isEmpty ? arguments[1] : nil
let responsePath = arguments.count > 2 && !arguments[2].isEmpty ? arguments[2] : nil

func emit(_ fields: [String: Any]) {
    var object = fields
    object["ok"] = fields["ok"] ?? true
    guard let data = try? JSONSerialization.data(withJSONObject: object) else { return }
    if let responsePath {
        try? data.write(to: URL(fileURLWithPath: responsePath), options: .atomic)
    } else {
        FileHandle.standardOutput.write(data)
        FileHandle.standardOutput.write(Data([0x0A]))
    }
}

func permissionName(_ status: UNAuthorizationStatus) -> String {
    switch status {
    case .authorized, .provisional, .ephemeral:
        return "authorized"
    case .denied:
        return "denied"
    case .notDetermined:
        return "not_determined"
    @unknown default:
        return "unknown"
    }
}

func readRequest() -> Request? {
    if let requestPath {
        guard let data = try? Data(contentsOf: URL(fileURLWithPath: requestPath)) else {
            return nil
        }
        return try? JSONDecoder().decode(Request.self, from: data)
    }
    let data = FileHandle.standardInput.readDataToEndOfFile()
    return try? JSONDecoder().decode(Request.self, from: data)
}

let app = NSApplication.shared
app.setActivationPolicy(.accessory)

let center = UNUserNotificationCenter.current()
let timeout = DispatchWorkItem {
    emit([
        "ok": false,
        "permission": "unknown",
        "delivery": "unavailable",
        "accepted": false,
        "identifier": "",
        "detail": "the system did not answer the request in time",
    ])
    exit(3)
}
DispatchQueue.main.asyncAfter(deadline: .now() + 300, execute: timeout)

func finish(_ fields: [String: Any]) {
    timeout.cancel()
    emit(fields)
    exit(0)
}

guard let request = readRequest() else {
    finish([
        "ok": false,
        "permission": "unknown",
        "delivery": "unavailable",
        "accepted": false,
        "identifier": "",
        "detail": "the helper received a request it could not read",
    ])
    exit(2)
}

func consentMarkerURL() -> URL? {
    guard let home = ProcessInfo.processInfo.environment["HOME"], !home.isEmpty else {
        return nil
    }
    return URL(fileURLWithPath: home)
        .appendingPathComponent("Library/Application Support/CodeLeveler/Companion")
        .appendingPathComponent("mail-consent.json")
}

/// A prior successful Apple Events action is the evidence a later background
/// run needs. `AEDeterminePermissionToAutomateTarget` reports `not_determined`
/// for some contexts even after the user approved, so the marker avoids a
/// false refusal. It never grants anything: the actual script still runs under
/// the system's consent.
func writeConsentMarker() {
    guard let url = consentMarkerURL() else { return }
    try? FileManager.default.createDirectory(
        at: url.deletingLastPathComponent(),
        withIntermediateDirectories: true
    )
    let body: [String: Any] = [
        "target": "com.apple.mail",
        "granted_at": ISO8601DateFormatter().string(from: Date()),
    ]
    if let data = try? JSONSerialization.data(withJSONObject: body) {
        try? data.write(to: url, options: .atomic)
    }
}

func removeConsentMarker() {
    guard let url = consentMarkerURL() else { return }
    try? FileManager.default.removeItem(at: url)
}

func hasConsentMarker() -> Bool {
    guard let url = consentMarkerURL() else { return false }
    return FileManager.default.fileExists(atPath: url.path)
}

// Apple Events consent is held by this bundle, not by the process that runs
// `leveler`. The scheduled dispatcher can therefore send an email after every
// client exits, as long as this app was granted once from a user surface.
func automationPermission(ask: Bool) -> (String, String) {
    // A background helper cannot rely on the Carbon probe: while TCC has no
    // answer it can wait on a prompt that a launchd job cannot show. A prior
    // approved action is enough evidence to try; the script itself still runs
    // under the system's consent and a revoked grant fails it.
    if !ask && hasConsentMarker() {
        return ("granted", "granted by a prior approved Apple Events action")
    }
    if ask {
        // A benign script launches Mail and shows the consent prompt if macOS
        // has not decided yet. It is not a send and reads no message.
        // Reading the account list is the first action that needs Apple
        // Events consent. Asking with it keeps the helper alive while the
        // system prompt is shown; `get name` alone can succeed under an older
        // grant without ever asking for the account access a send needs.
        let result = runOsascript(
            "tell application \"Mail\" to get email addresses of every account",
            nil,
            timeout: 110
        )
        if result.started && !result.timedOut && result.exitCode == 0 {
            writeConsentMarker()
            return ("granted", "granted")
        }
    }
    var target = AEAddressDesc()
    let bundle = "com.apple.mail"
    let created = bundle.withCString { pointer in
        AECreateDesc(typeApplicationBundleID, pointer, strlen(pointer), &target)
    }
    guard created == noErr else {
        return ("unknown", "could not describe Mail to the automation system (\(created))")
    }
    defer { AEDisposeDesc(&target) }
    let status = AEDeterminePermissionToAutomateTarget(
        &target,
        AEEventClass(typeWildCard),
        AEEventID(typeWildCard),
        ask
    )
    switch status {
    case noErr:
        writeConsentMarker()
        return ("granted", "granted")
    case OSStatus(errAEEventNotPermitted):
        removeConsentMarker()
        return ("denied", "automation permission for Mail was denied")
    case OSStatus(errAEEventWouldRequireUserConsent):
        return ("not_determined", "automation consent has not been determined")
    case OSStatus(procNotFound):
        return ("application_not_running", "Mail is not running")
    default:
        return ("unknown", "AEDeterminePermissionToAutomateTarget returned \(status)")
    }
}

struct ScriptResult {
    var started: Bool
    var exitCode: Int32?
    var stdout: String
    var stderr: String
    var timedOut: Bool
    var detail: String
}

func runOsascript(_ script: String, _ payloadDir: String?, timeout: Double) -> ScriptResult {
    let process = Process()
    process.executableURL = URL(fileURLWithPath: "/usr/bin/osascript")
    var arguments = ["-e", script]
    if let payloadDir, !payloadDir.isEmpty {
        arguments.append(payloadDir)
    }
    process.arguments = arguments
    let out = Pipe()
    let err = Pipe()
    process.standardOutput = out
    process.standardError = err
    do {
        try process.run()
    } catch {
        return ScriptResult(
            started: false,
            exitCode: nil,
            stdout: "",
            stderr: "",
            timedOut: false,
            detail: error.localizedDescription
        )
    }
    let deadline = Date().addingTimeInterval(max(1, timeout))
    var timedOut = false
    while process.isRunning {
        if Date() > deadline {
            timedOut = true
            process.terminate()
            break
        }
        Thread.sleep(forTimeInterval: 0.05)
    }
    if timedOut {
        // `terminate()` is a polite SIGTERM. An AppleScript waiting on a
        // non-responsive application can ignore it and outlive the helper; the
        // orphan then blocks every later script. Always follow with SIGKILL.
        Thread.sleep(forTimeInterval: 0.5)
        kill(process.processIdentifier, SIGKILL)
    }
    process.waitUntilExit()
    let stdout = String(data: out.fileHandleForReading.readDataToEndOfFile(), encoding: .utf8) ?? ""
    let stderr = String(data: err.fileHandleForReading.readDataToEndOfFile(), encoding: .utf8) ?? ""
    return ScriptResult(
        started: true,
        exitCode: process.terminationStatus,
        stdout: stdout,
        stderr: stderr,
        timedOut: timedOut,
        detail: timedOut ? "the script did not finish before its deadline" : ""
    )
}

func perform() {
    switch request.op {
    case "permission":
        center.getNotificationSettings { settings in
            let name = permissionName(settings.authorizationStatus)
            finish([
                "ok": true,
                "permission": name,
                "delivery": "unavailable",
                "accepted": false,
                "identifier": "",
                "detail": name,
            ])
        }
    case "request":
        center.requestAuthorization(options: [.alert, .sound]) { granted, error in
            center.getNotificationSettings { settings in
                let name = permissionName(settings.authorizationStatus)
                let detail = error?.localizedDescription ?? name
                finish([
                    "ok": error == nil,
                    "permission": name,
                    "delivery": "unavailable",
                    "accepted": false,
                    "identifier": "",
                    "detail": detail,
                ])
            }
        }
    case "schedule", "deliver":
        let identifier = request.id ?? ""
        let title = request.title ?? ""
        let body = request.body ?? ""
        if identifier.isEmpty || title.isEmpty {
            finish([
                "ok": false,
                "permission": "unknown",
                "delivery": "unavailable",
                "accepted": false,
                "identifier": identifier,
                "detail": "a notification needs an identifier and a title",
            ])
            return
        }
        center.getNotificationSettings { settings in
            let name = permissionName(settings.authorizationStatus)
            if name != "authorized" {
                finish([
                    "ok": false,
                    "permission": name,
                    "delivery": "unavailable",
                    "accepted": false,
                    "identifier": identifier,
                    "detail": name == "denied"
                        ? "system notifications are turned off for CodeLeveler"
                        : "system notifications have not been allowed yet",
                ])
                return
            }
            let content = UNMutableNotificationContent()
            content.title = title
            content.body = body
            content.sound = .default
            let trigger: UNNotificationTrigger?
            if request.op == "deliver" {
                trigger = nil
            } else {
                let fire = request.at ?? 0
                let interval = fire - Date().timeIntervalSince1970
                if interval < 1 {
                    finish([
                        "ok": false,
                        "permission": name,
                        "delivery": "unavailable",
                        "accepted": false,
                        "identifier": identifier,
                        "detail": "the notification time is not in the future",
                    ])
                    return
                }
                trigger = UNTimeIntervalNotificationTrigger(timeInterval: interval, repeats: false)
            }
            let note = UNNotificationRequest(identifier: identifier, content: content, trigger: trigger)
            center.add(note) { error in
                if let error {
                    finish([
                        "ok": false,
                        "permission": name,
                        "delivery": "unavailable",
                        "accepted": false,
                        "identifier": identifier,
                        "detail": error.localizedDescription,
                    ])
                    return
                }
                let fields: [String: Any] = [
                    "ok": true,
                    "permission": name,
                    "delivery": request.op == "deliver" ? "submitted" : "os_scheduled",
                    "accepted": true,
                    "identifier": identifier,
                    "detail": request.op == "deliver"
                        ? "the system accepted an immediate notification"
                        : "the system accepted a scheduled local notification",
                ]
                if request.op == "deliver" {
                    // An immediate notification is presented on behalf of the
                    // running application. Keep the helper alive briefly so
                    // the process does not disappear before the system
                    // presents the banner.
                    timeout.cancel()
                    emit(fields)
                    DispatchQueue.main.asyncAfter(deadline: .now() + 3) { exit(0) }
                } else {
                    finish(fields)
                }
            }
        }
    case "mail.permission":
        let (state, detail) = automationPermission(ask: request.ask ?? false)
        finish([
            "ok": true,
            "permission": state,
            "delivery": "unavailable",
            "accepted": false,
            "identifier": "",
            "detail": detail,
        ])
    case "mail.run":
        guard let script = request.script, !script.isEmpty else {
            finish([
                "ok": false,
                "permission": "unknown",
                "delivery": "unavailable",
                "accepted": false,
                "identifier": "",
                "detail": "mail.run needs a script",
            ])
            return
        }
        let result = runOsascript(
            script,
            request.payload_dir,
            timeout: request.timeout_secs ?? 120
        )
        if result.started && !result.timedOut {
            let denied = result.stderr.contains("Not authorized")
                || result.stderr.contains("-1743")
                || result.exitCode == 1743
            if denied {
                removeConsentMarker()
            } else if result.exitCode == 0 {
                writeConsentMarker()
            }
        }
        finish([
            "ok": result.started,
            "permission": "unknown",
            "delivery": "unavailable",
            "accepted": false,
            "identifier": "",
            "detail": result.detail,
            "exit_code": result.exitCode.map { Int($0) } ?? NSNull(),
            "stdout": result.stdout,
            "stderr": result.stderr,
            "timed_out": result.timedOut,
        ])
    case "cancel":
        let identifier = request.id ?? ""
        if identifier.isEmpty {
            finish([
                "ok": false,
                "permission": "unknown",
                "delivery": "unavailable",
                "accepted": false,
                "identifier": "",
                "detail": "cancel needs an identifier",
            ])
            return
        }
        center.removePendingNotificationRequests(withIdentifiers: [identifier])
        center.removeDeliveredNotifications(withIdentifiers: [identifier])
        finish([
            "ok": true,
            "permission": "unknown",
            "delivery": "unavailable",
            "accepted": true,
            "identifier": identifier,
            "detail": "pending notification removed",
        ])
    case "pending":
        center.getPendingNotificationRequests { pending in
            let ids = pending.map(\.identifier).joined(separator: "\n")
            finish([
                "ok": true,
                "permission": "unknown",
                "delivery": "unavailable",
                "accepted": true,
                "identifier": "",
                "detail": ids,
            ])
        }
    default:
        finish([
            "ok": false,
            "permission": "unknown",
            "delivery": "unavailable",
            "accepted": false,
            "identifier": "",
            "detail": "unknown helper operation",
        ])
    }
}

DispatchQueue.main.async {
    perform()
}
app.run()
