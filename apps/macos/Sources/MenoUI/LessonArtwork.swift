#if os(macOS)
import AppKit
import CoreText
import SwiftUI

/// Seekable Quartz drawing. The 640 × 360 layout is in Meno's logical points,
/// drawn at twice that resolution for a 720p movie.
enum LessonArtwork {
    static func draw(in context: CGContext, size: CGSize, scene: VideoLesson.Scene,
                     index: Int, count: Int, progress: Double, dark: Bool) {
        context.saveGState()
        let matrix = context.textMatrix
        defer {
            context.textMatrix = matrix
            context.restoreGState()
        }
        context.textMatrix = .identity
        context.scaleBy(x: size.width / 640, y: size.height / 360)
        context.setLineCap(.round)
        let frame = Frame(c: context, ink: dark ? night : day,
                          items: Array(scene.items.prefix(4)), time: min(1, max(0, progress)))
        frame.page(scene.title, index: index, count: count)
        guard !frame.items.isEmpty else { return }
        switch scene.visual {
        case "compare" where scene.items.count == 2: frame.compare()
        case "split" where scene.items.count == 2: frame.split()
        case "bars": frame.bars()
        case "steps": frame.steps()
        default: frame.flow()
        }
    }

    /// Resolve the same dynamic colours as Theme.swift once per appearance.
    /// Encoding runs off the main thread, without a SwiftUI view environment.
    private static let day = Ink.make(.aqua)
    private static let night = Ink.make(.darkAqua)
    private struct Ink {
        let page, card, border, hairline, foreground, muted, primary, info, success: CGColor

        static func make(_ name: NSAppearance.Name) -> Ink {
            let appearance = NSAppearance(named: name) ?? NSAppearance.currentDrawing()
            var ink: Ink!
            appearance.performAsCurrentDrawingAppearance {
                func resolve(_ color: Color) -> CGColor {
                    let native = NSColor(color)
                    return (native.usingColorSpace(.sRGB) ?? native).cgColor
                }
                ink = Ink(page: resolve(Palette.page), card: resolve(Palette.card),
                          border: resolve(Palette.border), hairline: resolve(Palette.hairline),
                          foreground: resolve(Palette.foreground), muted: resolve(Palette.muted),
                          primary: resolve(Palette.primary), info: resolve(Palette.info),
                          success: resolve(Palette.success))
            }
            return ink
        }
    }

    private struct Frame {
        let c: CGContext
        let ink: Ink
        let items: [VideoLesson.Item]
        let time: CGFloat

        func page(_ title: String, index: Int, count: Int) {
            c.setFillColor(ink.page)
            c.fill(CGRect(x: 0, y: 0, width: 640, height: 360))
            mark()
            text("Meno", in: CGRect(x: 47, y: 323, width: 70, height: 26),
                 size: 14, color: ink.foreground, centered: false)
            text("Scene \(index + 1) of \(count)", in: CGRect(x: 490, y: 323, width: 128, height: 26),
                 size: 12.5, color: ink.muted, centered: false, right: true, weight: .medium)
            line(from: CGPoint(x: 0, y: 312.5), to: CGPoint(x: 640, y: 312.5), width: 1, color: ink.hairline)

            // Match the segmented SessionRail. The current segment fills as the scene plays.
            let width = 599 / CGFloat(max(1, count)) - 3
            for i in 0..<count {
                let box = CGRect(x: 22 + CGFloat(i) * (width + 3), y: 293, width: width, height: 3)
                capsule(box, color: i < index ? ink.success : ink.border)
                if i == index {
                    capsule(box, color: ink.primary.copy(alpha: 0.22)!)
                    capsule(CGRect(x: box.minX, y: box.minY, width: max(3, width * time), height: 3), color: ink.primary)
                }
            }
            text(title, in: CGRect(x: 22, y: 235, width: 596, height: 56),
                 size: 22, color: ink.foreground, centered: false)
            let card = CGRect(x: 22.5, y: 22.5, width: 595, height: 209)
            let r = Metrics.radius - 0.5
            c.addPath(CGPath(roundedRect: card, cornerWidth: r, cornerHeight: r, transform: nil))
            c.setFillColor(ink.card)
            c.setStrokeColor(ink.border)
            c.setLineWidth(1)
            c.drawPath(using: .fillStroke)
        }

        /// MenoMark's original 64-unit drawing, with the vertical axis reversed for Quartz.
        private func mark() {
            c.saveGState()
            defer { c.restoreGState() }
            c.translateBy(x: 22, y: 345)
            c.scaleBy(x: 18 / 64, y: -18 / 64)
            let square = CGRect(x: 7, y: 7, width: 50, height: 50)
            let diamond = CGMutablePath()
            diamond.addLines(between: [CGPoint(x: 32, y: 7), CGPoint(x: 57, y: 32),
                                        CGPoint(x: 32, y: 57), CGPoint(x: 7, y: 32)])
            diamond.closeSubpath()
            let faint = ink.foreground.copy(alpha: ink.foreground.alpha * 0.18)!
            line(from: CGPoint(x: 32, y: 7), to: CGPoint(x: 32, y: 57), width: 1.4, color: faint)
            line(from: CGPoint(x: 7, y: 32), to: CGPoint(x: 57, y: 32), width: 1.4, color: faint)
            c.saveGState()
            c.clip(to: square)
            c.addPath(diamond)
            c.setFillColor(ink.hairline)
            c.setStrokeColor(ink.foreground)
            c.setLineWidth(3.4)
            c.drawPath(using: .fillStroke)
            line(from: CGPoint(x: 7, y: 32), to: CGPoint(x: 32, y: 7), width: 3.6,
                 color: CGColor(srgbRed: 0x25 / 255, green: 0x63 / 255, blue: 0xEB / 255, alpha: 1))
            c.restoreGState()
            c.setStrokeColor(ink.foreground)
            c.stroke(square, width: 4)
        }

        private func reveal(_ i: Int) -> CGFloat {
            let a = min(1, max(0, (time - 0.67 * CGFloat(i) / CGFloat(items.count)) * 5))
            return a * a * (3 - 2 * a)
        }

        private func circle(_ p: CGPoint, radius: CGFloat, color: CGColor) {
            c.setFillColor(color)
            c.fillEllipse(in: CGRect(x: p.x - radius, y: p.y - radius, width: radius * 2, height: radius * 2))
        }

        private func capsule(_ rect: CGRect, color: CGColor) {
            let radius = min(rect.width, rect.height) / 2
            c.setFillColor(color)
            c.addPath(CGPath(roundedRect: rect, cornerWidth: radius, cornerHeight: radius, transform: nil))
            c.fillPath()
        }

        private func line(from: CGPoint, to: CGPoint, width: CGFloat, color: CGColor) {
            c.setLineWidth(width)
            c.setStrokeColor(color)
            c.move(to: from)
            c.addLine(to: to)
            c.strokePath()
        }

        private func number(_ value: Double, in rect: CGRect, size: CGFloat, color: CGColor) {
            let style = FloatingPointFormatStyle<Double>.number.precision(.significantDigits(1...6))
            let string = value.formatted(value > 9999 ? style.notation(.compactName) : style)
            text(string, in: rect, size: size, color: color, singleLine: true)
        }

        private func node(_ i: Int, at p: CGPoint, radius r: CGFloat) {
            let a = reveal(i)
            circle(p, radius: r + 2 * sin(.pi * a), color: ink.primary.copy(alpha: 0.06 + 0.07 * a)!)
            text(String(i + 1), in: CGRect(x: p.x - r, y: p.y - r, width: r * 2, height: r * 2),
                 size: r * 0.97, color: ink.primary, weight: .medium, mono: true)
        }

        func flow() {
            let spacing = 574 / CGFloat(items.count)
            let y: CGFloat = 180
            for (i, item) in items.enumerated() {
                let x = 33 + (CGFloat(i) + 0.5) * spacing
                if i > 0 {
                    let start = CGPoint(x: x - spacing + 33, y: y)
                    let end = CGPoint(x: x - 33, y: y)
                    let tip = CGPoint(x: start.x + (end.x - start.x) * reveal(i), y: y)
                    line(from: start, to: end, width: 1.5, color: ink.border)
                    line(from: start, to: tip, width: 1.5, color: ink.primary)
                    for dy: CGFloat in [-4, 4] {
                        line(from: CGPoint(x: tip.x - 5, y: y + dy), to: tip, width: 1.5, color: ink.primary)
                    }
                }
                node(i, at: CGPoint(x: x, y: y), radius: 20)
                let width = spacing - 16
                text(item.label, in: CGRect(x: x - width / 2, y: 104, width: width, height: 46),
                     size: 17, color: ink.foreground, vertical: 0)
                detail(item, i, in: CGRect(x: x - width / 2, y: 34, width: width, height: 64),
                       centered: true, vertical: 1)
            }
        }

        func steps() {
            let height = min(74, 190 / CGFloat(items.count))
            let top = 127 + height * CGFloat(items.count - 1) / 2
            for (i, item) in items.enumerated() {
                let y = top - CGFloat(i) * height
                if i > 0 {
                    let start = CGPoint(x: 57, y: y + height - 14)
                    let end = CGPoint(x: 57, y: y + 14)
                    line(from: start, to: end, width: 1.5, color: ink.border)
                    line(from: start, to: CGPoint(x: 57, y: start.y - (height - 28) * reveal(i)),
                         width: 1.5, color: ink.primary)
                }
                node(i, at: CGPoint(x: 57, y: y), radius: 14)
                let bottom = y - (height - 5) / 2
                text(item.label, in: CGRect(x: 83, y: bottom, width: 188, height: height - 5),
                     size: 16, color: ink.foreground, centered: false)
                detail(item, i, in: CGRect(x: 290, y: bottom, width: 302, height: height - 5))
            }
        }

        func compare() {
            let joint = CGPoint(x: 320, y: 205)
            for (i, item) in items.enumerated() {
                let a = reveal(i), x: CGFloat = i == 0 ? 177 : 463
                let color = i == 0 ? ink.primary : ink.info
                c.setLineWidth(1.5)
                c.setStrokeColor(color.copy(alpha: 0.32 + 0.68 * a)!)
                c.move(to: joint)
                c.addCurve(to: CGPoint(x: x, y: 157), control1: CGPoint(x: 320, y: 168),
                           control2: CGPoint(x: x, y: 194))
                c.strokePath()
                // Follow the same Bézier as each branch comes into focus.
                if a > 0 && a < 1 {
                    let b = 1 - a
                    let y = joint.y * b * b * b + 3 * 168 * b * b * a + 3 * 194 * b * a * a + 157 * a * a * a
                    let dot = CGPoint(x: 320 + (x - 320) * a * a * (3 - 2 * a), y: y)
                    circle(dot, radius: 8, color: color.copy(alpha: 0.13)!)
                    circle(dot, radius: 3, color: color)
                }
                let p = CGPoint(x: x, y: 157)
                circle(p, radius: 6 + 3 * a, color: color.copy(alpha: 0.13)!)
                circle(p, radius: 4, color: color)
                let box = CGRect(x: x - 127, y: 99, width: 254, height: 44)
                text(item.label, in: box, size: 18, color: ink.foreground, vertical: 0)
                detail(item, i, in: CGRect(x: box.minX, y: 38, width: box.width, height: 55),
                       centered: true, vertical: 1)
            }
            circle(joint, radius: 4, color: ink.foreground)
        }

        func bars() {
            let maximum = items.map(\.value).max() ?? 0
            guard maximum > 0 else { steps(); return }
            let height = min(79, 196 / CGFloat(items.count))
            let top = 127 + height * CGFloat(items.count - 1) / 2
            for (i, item) in items.enumerated() {
                let y = top - CGFloat(i) * height
                text(item.label, in: CGRect(x: 42, y: y + 4, width: 250, height: height / 2 - 5),
                     size: 15.5, color: ink.foreground, centered: false, vertical: 0)
                detail(item, i, in: CGRect(x: 42, y: y - height / 2, width: 250, height: height / 2 + 2),
                       vertical: 1)
                let length = 186 * CGFloat(item.value / maximum)
                let bar = CGRect(x: 313, y: y - 7, width: length, height: 14)
                capsule(bar, color: ink.primary.copy(alpha: 0.13)!)
                capsule(CGRect(x: bar.minX, y: bar.minY, width: length * reveal(i), height: bar.height),
                        color: ink.primary)
                number(item.value, in: CGRect(x: 510, y: y - 21, width: 86, height: 42),
                       size: 19, color: ink.foreground)
            }
        }

        func split() {
            let sum = items[0].value + items[1].value
            guard sum.isFinite, sum > 0 else { compare(); return }
            let center = CGPoint(x: 153, y: 127)
            let radius: CGFloat = 71
            var start: CGFloat = .pi / 2
            // For small integer partitions, each point represents one unit.
            let discrete = sum <= 16 && items.allSatisfy { $0.value.rounded() == $0.value && $0.value > 0 }
            c.setLineCap(.butt)
            c.setLineWidth(17)
            for (i, item) in items.enumerated() {
                let span = 2 * .pi * CGFloat(item.value / sum)
                let gap = min(0.022, span / 6)
                let color = i == 0 ? ink.primary : ink.info
                for (fraction, opacity): (CGFloat, CGFloat) in [(1, 0.30), (reveal(i), 1)] where fraction > 0 {
                    c.setStrokeColor(color.copy(alpha: opacity)!)
                    c.addArc(center: center, radius: radius, startAngle: start - gap,
                             endAngle: start - gap - (span - 2 * gap) * fraction, clockwise: true)
                    c.strokePath()
                }
                if discrete {
                    for unit in 0..<Int(item.value) {
                        let angle = start - (CGFloat(unit) + 0.5) * span / CGFloat(item.value)
                        let p = CGPoint(x: center.x + radius * cos(angle), y: center.y + radius * sin(angle))
                        circle(p, radius: 3.5, color: ink.card)
                    }
                }
                start -= span
                let y: CGFloat = i == 0 ? 173 : 81
                number(item.value, in: CGRect(x: 253, y: y - 28, width: 78, height: 56),
                       size: 32, color: color)
                text(item.label, in: CGRect(x: 345, y: y + 3, width: 249, height: 40),
                     size: 17, color: ink.foreground, centered: false, vertical: 0)
                detail(item, i, in: CGRect(x: 345, y: y - 41, width: 249, height: 40), vertical: 1)
            }
            number(sum, in: CGRect(x: center.x - 51, y: center.y - 40, width: 102, height: 80),
                   size: 44, color: ink.foreground)
        }

        private func detail(_ item: VideoLesson.Item, _ i: Int, in box: CGRect,
                            centered: Bool = false, vertical: CGFloat = 0.5) {
            let a = reveal(i)
            text(item.detail, in: box.offsetBy(dx: 0, dy: -3 * (1 - a)), size: 14.5,
                 color: ink.foreground.copy(alpha: ink.muted.alpha + 0.25 * a)!,
                 centered: centered, vertical: vertical, weight: .regular)
        }

        /// Core Text selects fallback fonts and wraps the actual course text.
        func text(_ string: String, in rect: CGRect, size: CGFloat, color: CGColor,
                  centered: Bool = true, right: Bool = false, vertical: CGFloat = 0.5,
                  weight: NSFont.Weight = .semibold, mono: Bool = false, singleLine: Bool = false) {
            guard !string.isEmpty else { return }
            var pointSize = size
            while pointSize >= 6 {
                let font = (mono ? NSFont.monospacedSystemFont(ofSize: pointSize, weight: weight)
                                 : NSFont.systemFont(ofSize: pointSize, weight: weight)) as CTFont
                let attributed = NSAttributedString(string: string, attributes: [
                    NSAttributedString.Key(kCTFontAttributeName as String): font,
                    NSAttributedString.Key(kCTForegroundColorAttributeName as String): color,
                ])
                let setter = CTTypesetterCreateWithAttributedString(attributed)
                var lines = [(line: CTLine, width: CGFloat)]()
                var offset = 0
                let advance = pointSize * 1.22
                while offset < attributed.length && CGFloat(lines.count + 1) * advance <= rect.height {
                    let length = singleLine ? attributed.length : CTTypesetterSuggestLineBreak(setter, offset, rect.width - 2)
                    guard length > 0 else { break }
                    let line = CTTypesetterCreateLine(setter, CFRange(location: offset, length: length))
                    let width = CTLineGetTypographicBounds(line, nil, nil, nil) - CTLineGetTrailingWhitespaceWidth(line)
                    guard width < rect.width else { break }
                    lines.append((line, width))
                    offset += length
                }
                if offset == attributed.length {
                    let height = CGFloat(lines.count) * advance
                    let top = rect.minY + height + (rect.height - height) * vertical
                    let baseline = top - (advance + CTFontGetCapHeight(font)) / 2
                    for (n, row) in lines.enumerated() {
                        let x = right ? rect.maxX - row.width : centered ? rect.midX - row.width / 2 : rect.minX
                        c.textPosition = CGPoint(x: x, y: baseline - CGFloat(n) * advance)
                        CTLineDraw(row.line, c)
                    }
                    return
                }
                pointSize *= 0.90
            }
        }
    }
}
#endif
