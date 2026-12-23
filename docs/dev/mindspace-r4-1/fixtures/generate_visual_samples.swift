// Generate deterministic, self-created R4.1 evaluation images/PDFs.
// All content is synthetic test data; no private user data.
import AppKit
import PDFKit
import Foundation

let root = URL(fileURLWithPath: CommandLine.arguments[1], isDirectory: true)
try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)

func color(_ r: CGFloat, _ g: CGFloat, _ b: CGFloat) -> NSColor {
    NSColor(calibratedRed: r, green: g, blue: b, alpha: 1)
}

func font(_ name: String, _ size: CGFloat) -> NSFont {
    NSFont(name: name, size: size) ?? NSFont.systemFont(ofSize: size)
}

func drawText(_ text: String, at point: NSPoint, size: CGFloat, bold: Bool = false, color: NSColor = .black, fontName: String? = nil, maxWidth: CGFloat? = nil) {
    let f: NSFont
    if let fontName { f = font(fontName, size) }
    else if bold { f = NSFont.boldSystemFont(ofSize: size) }
    else { f = NSFont.systemFont(ofSize: size) }
    let style = NSMutableParagraphStyle()
    style.lineBreakMode = .byWordWrapping
    let attrs: [NSAttributedString.Key: Any] = [
        .font: f,
        .foregroundColor: color,
        .paragraphStyle: style,
    ]
    let attributed = NSAttributedString(string: text, attributes: attrs)
    if let maxWidth {
        let rect = NSRect(x: point.x, y: point.y, width: maxWidth, height: 2000)
        attributed.draw(with: rect, options: [.usesLineFragmentOrigin, .usesFontLeading])
    } else {
        attributed.draw(at: point)
    }
}

func fillRect(_ rect: NSRect, _ c: NSColor, radius: CGFloat = 0) {
    c.setFill()
    if radius > 0 {
        NSBezierPath(roundedRect: rect, xRadius: radius, yRadius: radius).fill()
    } else {
        rect.fill()
    }
}

func strokeRect(_ rect: NSRect, _ c: NSColor, lineWidth: CGFloat = 2, radius: CGFloat = 0) {
    c.setStroke()
    let path = radius > 0 ? NSBezierPath(roundedRect: rect, xRadius: radius, yRadius: radius) : NSBezierPath(rect: rect)
    path.lineWidth = lineWidth
    path.stroke()
}

func drawLine(_ from: NSPoint, _ to: NSPoint, _ c: NSColor, width: CGFloat = 2) {
    c.setStroke()
    let path = NSBezierPath()
    path.move(to: from)
    path.line(to: to)
    path.lineWidth = width
    path.stroke()
}

func drawArrow(_ from: NSPoint, _ to: NSPoint, _ c: NSColor, width: CGFloat = 2.5, label: String? = nil, labelOffset: NSPoint = .zero) {
    drawLine(from, to, c, width: width)
    let angle = atan2(to.y - from.y, to.x - from.x)
    let len: CGFloat = 11
    let spread: CGFloat = 0.48
    let p1 = NSPoint(x: to.x - len * cos(angle - spread), y: to.y - len * sin(angle - spread))
    let p2 = NSPoint(x: to.x - len * cos(angle + spread), y: to.y - len * sin(angle + spread))
    let head = NSBezierPath()
    head.move(to: to)
    head.line(to: p1)
    head.line(to: p2)
    head.close()
    c.setFill()
    head.fill()
    if let label {
        let mid = NSPoint(x: (from.x + to.x) / 2 + labelOffset.x, y: (from.y + to.y) / 2 + labelOffset.y)
        drawText(label, at: mid, size: 18, bold: true, color: c)
    }
}

func makeImage(_ name: String, width: Int, height: Int, draw: () -> Void) {
    let rep = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: width, pixelsHigh: height, bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
    NSGraphicsContext.saveGraphicsState()
    NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
    NSColor.white.setFill()
    NSRect(x: 0, y: 0, width: width, height: height).fill()
    draw()
    NSGraphicsContext.restoreGraphicsState()
    let data = rep.representation(using: .png, properties: [:])!
    try! data.write(to: root.appendingPathComponent(name))
    print("wrote \(name) \(data.count)")
}

// 1. Chinese text screenshot
makeImage("zh-text.png", width: 1000, height: 420) {
    fillRect(NSRect(x: 0, y: 0, width: 1000, height: 420), color(0.96, 0.97, 0.99))
    fillRect(NSRect(x: 0, y: 360, width: 1000, height: 60), color(0.12, 0.25, 0.45))
    drawText("部署手册 · 发布窗口", at: NSPoint(x: 32, y: 374), size: 30, bold: true, color: .white)
    drawText("第一行：部署窗口 ALPHA_R41_ZH 在 2026 年 12 月 23 日 09:30 开始", at: NSPoint(x: 36, y: 280), size: 28)
    drawText("第二行：负责人 张三 · 回滚标记 ROLLBACK_ZH_42", at: NSPoint(x: 36, y: 208), size: 28)
    drawText("第三行：环境 生产集群 prod-east-2", at: NSPoint(x: 36, y: 136), size: 28)
    drawText("备注：请勿在窗口开始前重启服务。", at: NSPoint(x: 36, y: 64), size: 24, color: color(0.3, 0.3, 0.3))
}

// 2. English text screenshot
makeImage("en-text.png", width: 1000, height: 400) {
    fillRect(NSRect(x: 0, y: 0, width: 1000, height: 400), .white)
    strokeRect(NSRect(x: 20, y: 20, width: 960, height: 360), color(0.75, 0.78, 0.82), lineWidth: 1)
    drawText("Release Notes — Vision R4.1", at: NSPoint(x: 44, y: 320), size: 30, bold: true)
    drawText("Owner: Dana Reed", at: NSPoint(x: 44, y: 250), size: 26)
    drawText("Deploy token: EN_VISION_7721", at: NSPoint(x: 44, y: 190), size: 26, bold: true)
    drawText("Status: READY (not PENDING)", at: NSPoint(x: 44, y: 130), size: 26)
    drawText("Window: 2026-12-23 09:30 UTC", at: NSPoint(x: 44, y: 70), size: 24, color: color(0.25, 0.25, 0.25))
}

// 3. Table image
makeImage("table.png", width: 1000, height: 520) {
    fillRect(NSRect(x: 0, y: 0, width: 1000, height: 520), .white)
    drawText("季度发布计划", at: NSPoint(x: 40, y: 450), size: 32, bold: true)
    let x0: CGFloat = 40, y0: CGFloat = 110, rowH: CGFloat = 64, colW: [CGFloat] = [260, 220, 240, 240]
    let headers = ["项目", "负责人", "状态", "完成率"]
    let rows = [
        ["资料迁移", "林晓", "已完成", "100%"],
        ["视觉解析", "陈墨", "进行中", "65%"],
        ["回归验收", "周岚", "未开始", "0%"],
    ]
    var x = x0
    for (i, h) in headers.enumerated() {
        let r = NSRect(x: x, y: y0 + 3 * rowH, width: colW[i], height: rowH)
        fillRect(r, color(0.18, 0.35, 0.58))
        drawText(h, at: NSPoint(x: r.minX + 16, y: r.minY + 20), size: 24, bold: true, color: .white)
        x += colW[i]
    }
    for (ri, row) in rows.enumerated() {
        var x = x0
        let y = y0 + CGFloat(2 - ri) * rowH
        for (ci, cell) in row.enumerated() {
            let r = NSRect(x: x, y: y, width: colW[ci], height: rowH)
            fillRect(r, ri % 2 == 0 ? color(0.94, 0.96, 0.98) : .white)
            strokeRect(r, color(0.65, 0.68, 0.72), lineWidth: 1)
            drawText(cell, at: NSPoint(x: r.minX + 16, y: r.minY + 20), size: 24)
            x += colW[ci]
        }
    }
    strokeRect(NSRect(x: x0, y: y0, width: 960, height: 4 * rowH), color(0.35, 0.38, 0.42), lineWidth: 1.5)
}

// 4. Bar chart
makeImage("chart.png", width: 1000, height: 620) {
    fillRect(NSRect(x: 0, y: 0, width: 1000, height: 620), .white)
    drawText("月度调用量（千次）", at: NSPoint(x: 48, y: 552), size: 30, bold: true)
    let axis = color(0.2, 0.2, 0.22)
    drawLine(NSPoint(x: 110, y: 110), NSPoint(x: 930, y: 110), axis, width: 2)
    drawLine(NSPoint(x: 110, y: 110), NSPoint(x: 110, y: 510), axis, width: 2)
    for tick in 0...3 {
        let value = tick * 10
        let y = 110 + CGFloat(tick) * 120
        drawLine(NSPoint(x: 102, y: y), NSPoint(x: 110, y: y), axis, width: 1.5)
        drawText("\(value)", at: NSPoint(x: 56, y: y - 10), size: 20)
    }
    let months = ["Jan", "Feb", "Mar", "Apr"]
    let values = [12, 18, 9, 24]
    let barColors = [color(0.20, 0.48, 0.78), color(0.20, 0.48, 0.78), color(0.20, 0.48, 0.78), color(0.86, 0.35, 0.20)]
    for i in 0..<4 {
        let x = 180 + CGFloat(i) * 190
        let h = CGFloat(values[i]) * 12
        let r = NSRect(x: x, y: 110, width: 100, height: h)
        fillRect(r, barColors[i])
        drawText("\(values[i])", at: NSPoint(x: x + 34, y: 110 + h + 8), size: 22, bold: true)
        drawText(months[i], at: NSPoint(x: x + 28, y: 68), size: 24, bold: true)
    }
    drawText("峰值 Apr = 24", at: NSPoint(x: 660, y: 500), size: 22, bold: true, color: color(0.72, 0.22, 0.12))
    drawText("单位：千次 · 数据来源：模拟样本", at: NSPoint(x: 520, y: 28), size: 18, color: color(0.35, 0.35, 0.35))
}

// 5. Flowchart
makeImage("flowchart.png", width: 1120, height: 640) {
    fillRect(NSRect(x: 0, y: 0, width: 1120, height: 640), color(0.98, 0.99, 1))
    drawText("资料视觉解析流程", at: NSPoint(x: 40, y: 580), size: 30, bold: true)
    let boxColor = color(0.12, 0.35, 0.62)
    let boxFill = color(0.91, 0.95, 1.0)
    func box(_ x: CGFloat, _ y: CGFloat, _ w: CGFloat, _ h: CGFloat, _ label: String) {
        fillRect(NSRect(x: x, y: y, width: w, height: h), boxFill, radius: 10)
        strokeRect(NSRect(x: x, y: y, width: w, height: h), boxColor, lineWidth: 2, radius: 10)
        drawText(label, at: NSPoint(x: x + 18, y: y + h / 2 - 14), size: 22, bold: true, color: color(0.1, 0.2, 0.35))
    }
    box(50, 250, 170, 80, "START")
    box(280, 250, 190, 80, "导入资料")
    // decision diamond
    let diamond = NSBezierPath()
    diamond.move(to: NSPoint(x: 600, y: 350))
    diamond.line(to: NSPoint(x: 725, y: 290))
    diamond.line(to: NSPoint(x: 600, y: 230))
    diamond.line(to: NSPoint(x: 475, y: 290))
    diamond.close()
    boxFill.setFill(); diamond.fill()
    boxColor.setStroke(); diamond.lineWidth = 2; diamond.stroke()
    drawText("有可靠文本层?", at: NSPoint(x: 524, y: 278), size: 20, bold: true)
    box(820, 360, 230, 80, "本地文本提取")
    box(820, 130, 230, 80, "视觉 OCR")
    box(280, 70, 190, 70, "合并索引")
    box(50, 70, 170, 70, "END")
    let arrow = color(0.18, 0.45, 0.30)
    drawArrow(NSPoint(x: 220, y: 290), NSPoint(x: 280, y: 290), arrow)
    drawArrow(NSPoint(x: 470, y: 290), NSPoint(x: 475, y: 290), arrow)
    drawArrow(NSPoint(x: 725, y: 300), NSPoint(x: 820, y: 390), arrow, label: "是", labelOffset: NSPoint(x: -8, y: 12))
    drawArrow(NSPoint(x: 725, y: 270), NSPoint(x: 820, y: 170), arrow, label: "否", labelOffset: NSPoint(x: -8, y: -22))
    drawArrow(NSPoint(x: 935, y: 360), NSPoint(x: 470, y: 105), arrow, width: 2)
    drawArrow(NSPoint(x: 935, y: 130), NSPoint(x: 470, y: 105), arrow, width: 2)
    drawArrow(NSPoint(x: 280, y: 105), NSPoint(x: 220, y: 105), arrow)
}

// 6. Software UI screenshot
makeImage("ui.png", width: 1100, height: 680) {
    fillRect(NSRect(x: 0, y: 0, width: 1100, height: 680), color(0.93, 0.94, 0.96))
    fillRect(NSRect(x: 0, y: 0, width: 1100, height: 680), .white, radius: 0)
    fillRect(NSRect(x: 0, y: 620, width: 1100, height: 60), color(0.16, 0.18, 0.22))
    drawText("CodeLeveler Settings", at: NSPoint(x: 28, y: 636), size: 24, bold: true, color: .white)
    drawText("● ● ●", at: NSPoint(x: 960, y: 636), size: 20, color: color(0.75, 0.78, 0.82))
    fillRect(NSRect(x: 0, y: 0, width: 240, height: 620), color(0.96, 0.97, 0.98))
    let nav = ["General", "Providers", "MindSpace", "Advanced"]
    for (i, item) in nav.enumerated() {
        let y = 540 - CGFloat(i) * 62
        if item == "MindSpace" {
            fillRect(NSRect(x: 12, y: y - 8, width: 216, height: 48), color(0.86, 0.92, 1.0), radius: 8)
            drawText("MindSpace", at: NSPoint(x: 34, y: y + 6), size: 22, bold: true, color: color(0.1, 0.3, 0.6))
        } else {
            drawText(item, at: NSPoint(x: 34, y: y + 6), size: 22, color: color(0.25, 0.27, 0.30))
        }
    }
    drawText("MindSpace", at: NSPoint(x: 290, y: 550), size: 30, bold: true)
    drawText("Resources & Model-Native Vision", at: NSPoint(x: 290, y: 512), size: 19, color: color(0.35, 0.38, 0.42))
    drawText("Feature toggle", at: NSPoint(x: 290, y: 430), size: 20, bold: true)
    fillRect(NSRect(x: 500, y: 420, width: 86, height: 36), color(0.20, 0.62, 0.36), radius: 18)
    fillRect(NSRect(x: 552, y: 424, width: 28, height: 28), .white, radius: 14)
    drawText("Vision OCR: Enabled", at: NSPoint(x: 610, y: 428), size: 22)
    drawText("Default model", at: NSPoint(x: 290, y: 350), size: 20, bold: true)
    fillRect(NSRect(x: 500, y: 338, width: 430, height: 48), color(0.97, 0.98, 0.99), radius: 6)
    strokeRect(NSRect(x: 500, y: 338, width: 430, height: 48), color(0.75, 0.78, 0.82), lineWidth: 1, radius: 6)
    drawText("deepseek-flash", at: NSPoint(x: 518, y: 350), size: 22)
    fillRect(NSRect(x: 290, y: 220, width: 640, height: 70), color(1.0, 0.96, 0.86), radius: 8)
    strokeRect(NSRect(x: 290, y: 220, width: 640, height: 70), color(0.85, 0.62, 0.12), lineWidth: 1.5, radius: 8)
    drawText("⚠ 2 tasks pending review", at: NSPoint(x: 314, y: 242), size: 22, bold: true, color: color(0.55, 0.35, 0.02))
    fillRect(NSRect(x: 760, y: 110, width: 170, height: 52), color(0.12, 0.38, 0.70), radius: 8)
    drawText("Save", at: NSPoint(x: 822, y: 124), size: 24, bold: true, color: .white)
    fillRect(NSRect(x: 600, y: 110, width: 140, height: 52), .white, radius: 8)
    strokeRect(NSRect(x: 600, y: 110, width: 140, height: 52), color(0.6, 0.63, 0.68), lineWidth: 1.5, radius: 8)
    drawText("Cancel", at: NSPoint(x: 636, y: 124), size: 22, color: color(0.25, 0.27, 0.30))
}

// 7. Architecture diagram
makeImage("architecture.png", width: 1200, height: 720) {
    fillRect(NSRect(x: 0, y: 0, width: 1200, height: 720), .white)
    drawText("CodeLeveler Vision 技术架构", at: NSPoint(x: 40, y: 660), size: 30, bold: true)
    let nodeFill = color(0.92, 0.96, 1.0)
    let nodeEdge = color(0.15, 0.35, 0.62)
    let arrow = color(0.25, 0.32, 0.42)
    func node(_ x: CGFloat, _ y: CGFloat, _ w: CGFloat, _ h: CGFloat, _ title: String, _ detail: String) {
        fillRect(NSRect(x: x, y: y, width: w, height: h), nodeFill, radius: 12)
        strokeRect(NSRect(x: x, y: y, width: w, height: h), nodeEdge, lineWidth: 2, radius: 12)
        drawText(title, at: NSPoint(x: x + 16, y: y + h - 38), size: 22, bold: true, color: color(0.08, 0.18, 0.32))
        drawText(detail, at: NSPoint(x: x + 16, y: y + 16), size: 17, color: color(0.25, 0.28, 0.33), maxWidth: w - 30)
    }
    node(60, 470, 300, 110, "Clients", "Desktop / TUI / CLI")
    node(480, 470, 320, 110, "Runtime Host", "Typed Commands + Consent")
    node(880, 470, 270, 110, "Provider Runtime", "Shared multimodal client")
    node(880, 210, 270, 110, "Provider API", "HTTPS image input")
    node(480, 210, 320, 110, "MindSpace State", "SQLite journal · Forget")
    node(60, 210, 300, 110, "Search Index", "FTS chunks + sources")
    drawArrow(NSPoint(x: 360, y: 525), NSPoint(x: 480, y: 525), arrow, label: "Typed IPC", labelOffset: NSPoint(x: -52, y: 16))
    drawArrow(NSPoint(x: 800, y: 525), NSPoint(x: 880, y: 525), arrow, label: "vision", labelOffset: NSPoint(x: -22, y: 16))
    drawArrow(NSPoint(x: 1015, y: 470), NSPoint(x: 1015, y: 320), arrow, label: "HTTPS", labelOffset: NSPoint(x: 14, y: -8))
    drawArrow(NSPoint(x: 640, y: 470), NSPoint(x: 640, y: 320), arrow, label: "job/result", labelOffset: NSPoint(x: 14, y: -8))
    drawArrow(NSPoint(x: 480, y: 265), NSPoint(x: 360, y: 265), arrow, label: "index", labelOffset: NSPoint(x: -12, y: 14))
    drawArrow(NSPoint(x: 60, y: 525), NSPoint(x: 60, y: 320), arrow, label: "search", labelOffset: NSPoint(x: 12, y: -8))
    drawText("规则：模型派生结果标记 model_derived；原始文件不修改。", at: NSPoint(x: 60, y: 110), size: 19, color: color(0.3, 0.3, 0.3))
    drawText("Scope: R4.1", at: NSPoint(x: 60, y: 70), size: 18, color: color(0.45, 0.45, 0.45))
}

// 8. Uncertainty sample: crisp text plus deliberately blurred/faint line
makeImage("uncertain.png", width: 1000, height: 400) {
    fillRect(NSRect(x: 0, y: 0, width: 1000, height: 400), .white)
    drawText("巡检记录 UNCERTAIN_HEADER_91", at: NSPoint(x: 40, y: 310), size: 30, bold: true)
    drawText("清晰内容：巡检状态 正常，值班员 王宁。", at: NSPoint(x: 40, y: 230), size: 28)
    // Low contrast faint text that a careful model should mark unreadable/unknown.
    drawText("模糊低对比：批次编号可能为 ZX-????-???？", at: NSPoint(x: 40, y: 150), size: 24, color: color(0.93, 0.93, 0.93))
    drawText("清晰结尾：结束时间 18:00。", at: NSPoint(x: 40, y: 70), size: 28)
}

// 9. Scanned two-page PDF (image-only pages, no text layer)
func saveImageOnlyPdf(_ name: String, images: [NSImage]) {
    let out = root.appendingPathComponent(name)
    var box = CGRect(x: 0, y: 0, width: 800, height: 500)
    guard let ctx = CGContext(out as CFURL, mediaBox: &box, nil) else { fatalError("pdf ctx") }
    for image in images {
        ctx.beginPDFPage(nil)
        let ns = NSGraphicsContext(cgContext: ctx, flipped: false)
        NSGraphicsContext.saveGraphicsState()
        NSGraphicsContext.current = ns
        image.draw(in: NSRect(x: 0, y: 0, width: 800, height: 500))
        NSGraphicsContext.restoreGraphicsState()
        ctx.endPDFPage()
    }
    ctx.closePDF()
    print("wrote \(name)")
}

func renderToImage(_ w: Int, _ h: Int, _ draw: () -> Void) -> NSImage {
    let rep = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: w, pixelsHigh: h, bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
    NSGraphicsContext.saveGraphicsState()
    NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: rep)
    NSColor.white.setFill(); NSRect(x: 0, y: 0, width: w, height: h).fill()
    draw()
    NSGraphicsContext.restoreGraphicsState()
    let img = NSImage(size: NSSize(width: w, height: h))
    img.addRepresentation(rep)
    return img
}

let scanPage1 = renderToImage(800, 500) {
    fillRect(NSRect(x: 0, y: 0, width: 800, height: 500), color(0.99, 0.98, 0.94))
    drawText("扫描页 第一页", at: NSPoint(x: 80, y: 340), size: 36, bold: true)
    drawText("SCAN_PAGE_ONE_731", at: NSPoint(x: 80, y: 270), size: 34, bold: true, color: color(0.1, 0.25, 0.5))
    drawText("内容：部署窗口 2026-12-24 10:00", at: NSPoint(x: 80, y: 200), size: 26)
    drawText("第 1 页 / 共 2 页", at: NSPoint(x: 80, y: 80), size: 22, color: color(0.35, 0.35, 0.35))
}
let scanPage2 = renderToImage(800, 500) {
    fillRect(NSRect(x: 0, y: 0, width: 800, height: 500), color(0.94, 0.98, 0.97))
    drawText("扫描页 第二页", at: NSPoint(x: 80, y: 340), size: 36, bold: true)
    drawText("SCAN_PAGE_TWO_842", at: NSPoint(x: 80, y: 270), size: 34, bold: true, color: color(0.5, 0.2, 0.1))
    drawText("内容：回滚验证通过，结束时间 18:30", at: NSPoint(x: 80, y: 200), size: 26)
    drawText("第 2 页 / 共 2 页", at: NSPoint(x: 80, y: 80), size: 22, color: color(0.35, 0.35, 0.35))
}
saveImageOnlyPdf("scanned-2pages.pdf", images: [scanPage1, scanPage2])

// 10. Mixed PDF: page 1 text layer (cupsfilter), page 2 image-only scan.
let mixedDir = root.appendingPathComponent("_mixed_tmp", isDirectory: true)
try? FileManager.default.removeItem(at: mixedDir)
try! FileManager.default.createDirectory(at: mixedDir, withIntermediateDirectories: true)
let page1Text = mixedDir.appendingPathComponent("page1.txt")
try! "混合文档 第一页 文本层 MIXED_TEXT_PAGE_ONE 生效日期 2026-12-23\n".write(to: page1Text, atomically: true, encoding: .utf8)
let page1Pdf = mixedDir.appendingPathComponent("page1.pdf")
let proc = Process()
proc.executableURL = URL(fileURLWithPath: "/usr/sbin/cupsfilter")
proc.arguments = ["-m", "application/pdf", page1Text.path]
let pipe = Pipe()
proc.standardOutput = pipe
proc.standardError = Pipe()
try! proc.run()
proc.waitUntilExit()
let page1Data = pipe.fileHandleForReading.readDataToEndOfFile()
try! page1Data.write(to: page1Pdf)
let page2Pdf = mixedDir.appendingPathComponent("page2.pdf")
let mixedScan = renderToImage(800, 500) {
    fillRect(NSRect(x: 0, y: 0, width: 800, height: 500), .white)
    drawText("混合文档 第二页", at: NSPoint(x: 80, y: 350), size: 34, bold: true)
    drawText("MIXED_SCAN_PAGE_TWO", at: NSPoint(x: 80, y: 280), size: 34, bold: true, color: color(0.55, 0.15, 0.05))
    drawText("说明：本页为纯图片扫描页，无文本层。", at: NSPoint(x: 80, y: 190), size: 26)
}
saveImageOnlyPdf("mixed-tmp-page2.pdf", images: [mixedScan])
// The helper writes relative to root; move it to mixedDir then merge.
let page2Source = root.appendingPathComponent("mixed-tmp-page2.pdf")
let page2Dest = mixedDir.appendingPathComponent("page2.pdf")
try? FileManager.default.removeItem(at: page2Dest)
try! FileManager.default.moveItem(at: page2Source, to: page2Dest)

let merged = PDFDocument()
if let d1 = PDFDocument(url: page1Pdf), let d2 = PDFDocument(url: page2Dest) {
    for i in 0..<d1.pageCount { if let p = d1.page(at: i) { merged.insert(p, at: merged.pageCount) } }
    for i in 0..<d2.pageCount { if let p = d2.page(at: i) { merged.insert(p, at: merged.pageCount) } }
    try! merged.dataRepresentation()!.write(to: root.appendingPathComponent("mixed.pdf"))
    print("wrote mixed.pdf pages=\(merged.pageCount)")
} else {
    fatalError("failed to build mixed pdf")
}
try? FileManager.default.removeItem(at: mixedDir)
