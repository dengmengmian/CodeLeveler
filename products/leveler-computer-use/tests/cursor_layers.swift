// Read only the test host's click-through windows, never the user's desktop.
import AppKit
import ScreenCaptureKit

_ = NSApplication.shared
let pid = Int32(CommandLine.arguments[1])!
Task {
    do {
        let content = try await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: false)
        var accent = false
        var plain = false
        for window in content.windows where window.owningApplication?.processID == pid &&
            window.isOnScreen && window.frame.origin == .zero && window.windowLayer == 0 {
            let filter = SCContentFilter(desktopIndependentWindow: window)
            let config = SCStreamConfiguration()
            config.width = Int(window.frame.width)
            config.height = Int(window.frame.height)
            config.showsCursor = false
            let image = try await SCScreenshotManager.captureImage(contentFilter: filter, configuration: config)
            guard let crop = image.cropping(to: CGRect(x: 190, y: 190, width: 100, height: 100)) else { continue }
            let pixels = NSBitmapImageRep(cgImage: crop)
            var colored = 0
            var black = 0
            for x in 0..<pixels.pixelsWide {
                for y in 0..<pixels.pixelsHigh {
                    guard let c = pixels.colorAt(x: x, y: y)?.usingColorSpace(.sRGB), c.alphaComponent > 0.5 else { continue }
                    let hi = max(c.redComponent, c.greenComponent, c.blueComponent)
                    let lo = min(c.redComponent, c.greenComponent, c.blueComponent)
                    if hi - lo > 0.22 { colored += 1 }
                    if hi < 0.25 { black += 1 }
                }
            }
            print("accent=\(window.title == "Leveler Cursor Accent") colored=\(colored) black=\(black)")
            if window.title == "Leveler Cursor Accent" {
                // The desktop wing is black. The halo masks the recording stem.
                let wing = pixels.colorAt(x: 61, y: 55)!.usingColorSpace(.sRGB)!
                let stem = pixels.colorAt(x: 59, y: 68)!.usingColorSpace(.sRGB)!
                let edge = pixels.colorAt(x: 31, y: 56)!.alphaComponent
                accent = wing.alphaComponent > 0.9 && wing.blueComponent < 0.25 &&
                    stem.alphaComponent > 0.95 && stem.blueComponent > stem.redComponent + 0.15 &&
                    stem.blueComponent > 0.9 && edge < 0.1
            } else if black > 15 && colored == 0 {
                // The classic recording arrow has a vertical edge and a long stem.
                plain = pixels.colorAt(x: 61, y: 55)!.alphaComponent < 0.05 &&
                    [(51, 63), (59, 68)].allSatisfy { x, y in
                        let c = pixels.colorAt(x: x, y: y)!.usingColorSpace(.sRGB)!
                        return c.alphaComponent > 0.9 && c.blueComponent < 0.25
                    }
            }
        }
        exit(accent && plain ? 0 : 1)
    } catch {
        print(error)
        exit(2)
    }
}
dispatchMain()
