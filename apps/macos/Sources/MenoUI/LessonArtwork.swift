#if os(macOS)
import CoreGraphics
import CoreText
import Foundation

/// Pure, seekable drawing in Quartz coordinates. All sizes are in a 1280 × 720
/// design space so recording and previewing a scene use the same layout.
enum LessonArtwork {
    static func draw(in context: CGContext, size: CGSize, scene: VideoLesson.Scene,
                     index: Int, count: Int, progress: Double) {
        context.saveGState()
        let matrix = context.textMatrix
        defer {
            context.textMatrix = matrix
            context.restoreGState()
        }
        context.textMatrix = .identity
        context.scaleBy(x: size.width / 1280, y: size.height / 720)
        context.setLineCap(.round)
        context.draw(background, in: CGRect(x: 0, y: 0, width: 1280, height: 720))
        let frame = Frame(c: context, items: Array(scene.items.prefix(colors.count)), time: min(1, max(0, progress)))
        frame.text(scene.title, in: CGRect(x: 56, y: 542, width: 1168, height: 143),
                   size: 58, color: white)
        switch scene.visual {
        case "compare" where scene.items.count == 2: frame.compare()
        case "split" where scene.items.count == 2: frame.split()
        case "bars": frame.bars()
        case "steps": frame.steps()
        default: frame.flow()
        }
        if count > 1 {
            let width = 1280 / CGFloat(count)
            context.setFillColor(white.copy(alpha: 0.13)!)
            context.fill(CGRect(x: 0, y: 0, width: 1280, height: 5))
            context.setFillColor(colors[0])
            context.fill(CGRect(x: 0, y: 0, width: (CGFloat(index) + frame.time) * width, height: 5))
        }
    }

    private static let white = CGColor(gray: 0.985, alpha: 1)
    private static let paper = CGColor(srgbRed: 0.81, green: 0.87, blue: 0.93, alpha: 1)
    private static let colors = [
        CGColor(srgbRed: 0.40, green: 0.91, blue: 0.84, alpha: 1),
        CGColor(srgbRed: 1.00, green: 0.73, blue: 0.44, alpha: 1),
        CGColor(srgbRed: 0.76, green: 0.68, blue: 1.00, alpha: 1),
        CGColor(srgbRed: 0.48, green: 0.79, blue: 1.00, alpha: 1),
    ]

    // Paint the large gradient only once, regardless of the movie length.
    private static let background: CGImage = {
        let rgb = CGColorSpaceCreateDeviceRGB()
        let c = CGContext(data: nil, width: 1280, height: 720, bitsPerComponent: 8,
                          bytesPerRow: 0, space: rgb, bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue)!
        let wash = CGGradient(colorSpace: rgb, colorComponents: [
            0.072, 0.155, 0.218, 1, 0.027, 0.061, 0.118, 1,
        ], locations: [0, 1], count: 2)!
        let origin = CGPoint(x: 300, y: 460)
        c.drawRadialGradient(wash, startCenter: origin, startRadius: 0,
                             endCenter: origin, endRadius: 950, options: .drawsAfterEndLocation)
        return c.makeImage()!
    }()

    private struct Frame {
        let c: CGContext
        let items: [VideoLesson.Item]
        let time: CGFloat

        /// A dim outline shows the overall structure from the first frame.
        /// Each item takes its turn in focus and stays legible afterwards.
        private func reveal(_ i: Int) -> CGFloat {
            let a = min(1, max(0, (time - 0.67 * CGFloat(i) / CGFloat(items.count)) * 5))
            return a * a * (3 - 2 * a)
        }

        private func circle(_ p: CGPoint, radius: CGFloat, color: CGColor) {
            c.setFillColor(color)
            c.fillEllipse(in: CGRect(x: p.x - radius, y: p.y - radius, width: radius * 2, height: radius * 2))
        }

        private func line(from: CGPoint, to: CGPoint, width: CGFloat, color: CGColor) {
            c.setLineWidth(width)
            c.setStrokeColor(color)
            c.move(to: from)
            c.addLine(to: to)
            c.strokePath()
        }

        private func number(_ value: Double, in rect: CGRect, size: CGFloat, color: CGColor, centered: Bool = true) {
            let style = FloatingPointFormatStyle<Double>.number.precision(.significantDigits(1...6))
            let string = value.formatted(value > 9999 ? style.notation(.compactName) : style)
            text(string, in: rect, size: size, color: color, centered: centered, singleLine: true)
        }

        private func node(_ i: Int, at p: CGPoint, radius r: CGFloat) {
            let a = reveal(i), color = colors[i]
            circle(p, radius: r + 8 + 14 * a, color: color.copy(alpha: 0.05 + 0.15 * sin(.pi * a))!)
            circle(p, radius: r, color: color.copy(alpha: 0.35 + 0.65 * a)!)
            circle(p, radius: r - 3, color: CGColor(srgbRed: 0.05, green: 0.10, blue: 0.17, alpha: 1))
            text(String(i + 1), in: CGRect(x: p.x - r, y: p.y - r, width: r * 2, height: r * 2),
                 size: r * 1.13, color: color)
        }

        func flow() {
            let spacing = 1200 / CGFloat(items.count)
            let centerY: CGFloat = 420
            for (i, item) in items.enumerated() {
                let x = 40 + (CGFloat(i) + 0.5) * spacing
                let center = CGPoint(x: x, y: centerY)
                if i > 0 {
                    let from = CGPoint(x: x - spacing + 90, y: centerY)
                    let end = CGPoint(x: x - 90, y: centerY)
                    let tip = CGPoint(x: from.x + (end.x - from.x) * reveal(i), y: centerY)
                    line(from: from, to: end, width: 4, color: paper.copy(alpha: 0.25)!)
                    line(from: from, to: tip, width: 4, color: colors[i - 1])
                    for dy: CGFloat in [-12, 12] {
                        line(from: CGPoint(x: tip.x - 15, y: centerY + dy), to: tip,
                             width: 4, color: colors[i - 1])
                    }
                }
                node(i, at: center, radius: 53)
                let width = spacing - 26
                text(item.label, in: CGRect(x: x - width / 2, y: 224, width: width, height: 102),
                     size: 39, color: colors[i], vertical: 0)
                detail(item, i, in: CGRect(x: x - width / 2, y: 49, width: width, height: 156),
                       centered: true, vertical: 1)
            }
        }

        func steps() {
            let height = min(174, 464 / CGFloat(items.count))
            let top = 290 + height * CGFloat(items.count - 1) / 2
            for (i, item) in items.enumerated() {
                let y = top - CGFloat(i) * height
                if i > 0 {
                    let start = CGPoint(x: 125, y: y + height - 35)
                    let end = CGPoint(x: 125, y: y + 35)
                    line(from: start, to: end, width: 3, color: paper.copy(alpha: 0.25)!)
                    line(from: start, to: CGPoint(x: 125, y: start.y - (height - 70) * reveal(i)),
                         width: 3, color: colors[i - 1])
                }
                node(i, at: CGPoint(x: 125, y: y), radius: 33)
                let bottom = y - (height - 12) / 2
                text(item.label, in: CGRect(x: 200, y: bottom, width: 395, height: height - 12),
                     size: 38, color: colors[i], centered: false)
                detail(item, i, in: CGRect(x: 635, y: bottom, width: 570, height: height - 12))
            }
        }

        func compare() {
            let joint = CGPoint(x: 640, y: 482)
            for (i, item) in items.enumerated() {
                let a = reveal(i), x: CGFloat = i == 0 ? 348 : 932
                let color = colors[i]
                c.setLineWidth(4)
                c.setStrokeColor(color.copy(alpha: 0.38 + 0.62 * a)!)
                c.move(to: joint)
                c.addCurve(to: CGPoint(x: x, y: 370), control1: CGPoint(x: 640, y: 390),
                           control2: CGPoint(x: x, y: 462))
                c.strokePath()
                // Follow that same Bézier while the branch comes into focus.
                if a > 0 && a < 1 {
                    let b = 1 - a
                    let y = joint.y * b * b * b + 3 * 390 * b * b * a + 3 * 462 * b * a * a + 370 * a * a * a
                    let dot = CGPoint(x: 640 + (x - 640) * a * a * (3 - 2 * a), y: y)
                    circle(dot, radius: 17, color: color.copy(alpha: 0.19)!)
                    circle(dot, radius: 7, color: color)
                }
                let p = CGPoint(x: x, y: 370)
                circle(p, radius: 17 + 8 * a, color: color.copy(alpha: 0.15)!)
                circle(p, radius: 10, color: color)
                let box = CGRect(x: x - 258, y: 218, width: 516, height: 106)
                text(item.label, in: box, size: 46, color: color, vertical: 0)
                detail(item, i, in: CGRect(x: box.minX, y: 67, width: box.width, height: 132),
                       centered: true, vertical: 1)
            }
            circle(joint, radius: 12, color: white)
        }

        func bars() {
            let maximum = items.map(\.value).max() ?? 0
            guard maximum > 0 else { steps(); return }
            let height = min(182, 494 / CGFloat(items.count))
            let top = 290 + height * CGFloat(items.count - 1) / 2
            for (i, item) in items.enumerated() {
                let y = top - CGFloat(i) * height
                let color = colors[i]
                text(item.label, in: CGRect(x: 72, y: y + 10, width: 478, height: height / 2 - 16),
                     size: 35, color: white, centered: false, vertical: 0)
                detail(item, i, in: CGRect(x: 72, y: y - height / 2, width: 478, height: height / 2 + 5),
                       vertical: 1)
                let length = 432 * CGFloat(item.value / maximum)
                let bar = CGRect(x: 587, y: y - 20, width: length, height: 40)
                c.setFillColor(color.copy(alpha: 0.20)!)
                c.fill(bar)
                c.setFillColor(color)
                c.fill(CGRect(x: bar.minX, y: bar.minY, width: length * reveal(i), height: bar.height))
                number(item.value, in: CGRect(x: bar.maxX + 22, y: y - 42, width: 1192 - bar.maxX, height: 84),
                       size: 46, color: color, centered: false)
            }
        }

        func split() {
            let sum = items[0].value + items[1].value
            guard sum.isFinite, sum > 0 else { compare(); return }
            let center = CGPoint(x: 325, y: 289)
            let radius: CGFloat = 179
            var start: CGFloat = .pi / 2
            for (i, item) in items.enumerated() {
                let span = 2 * .pi * CGFloat(item.value / sum)
                let gap = min(0.022, span / 6)
                let color = colors[i]
                let a = reveal(i)
                // For small integer partitions, each point represents one unit.
                let discrete = sum <= 16 && items.allSatisfy { $0.value.rounded() == $0.value && $0.value > 0 }
                c.setLineCap(.butt)
                c.setLineWidth(48)
                for (fraction, opacity): (CGFloat, CGFloat) in [(1, 0.40), (a, 1)] where fraction > 0 {
                    c.setStrokeColor(color.copy(alpha: opacity)!)
                    c.addArc(center: center, radius: radius, startAngle: start - gap,
                             endAngle: start - gap - (span - 2 * gap) * fraction, clockwise: true)
                    c.strokePath()
                }
                if discrete {
                    for unit in 0..<Int(item.value) {
                        let angle = start - (CGFloat(unit) + 0.5) * span / CGFloat(item.value)
                        let p = CGPoint(x: center.x + radius * cos(angle), y: center.y + radius * sin(angle))
                        circle(p, radius: 10, color: CGColor(gray: 0.09, alpha: 0.78))
                    }
                }
                start -= span
                let y: CGFloat = i == 0 ? 396 : 182
                number(item.value, in: CGRect(x: 559, y: y - 70, width: 171, height: 140),
                       size: 82, color: color)
                text(item.label, in: CGRect(x: 757, y: y + 4, width: 450, height: 90),
                     size: 40, color: color, centered: false, vertical: 0)
                detail(item, i, in: CGRect(x: 757, y: y - 100, width: 450, height: 94), vertical: 1)
            }
            number(sum, in: CGRect(x: center.x - 125, y: center.y - 81, width: 250, height: 162),
                   size: 110, color: white)
        }

        private func detail(_ item: VideoLesson.Item, _ i: Int, in box: CGRect,
                            centered: Bool = false, vertical: CGFloat = 0.5) {
            let a = reveal(i)
            text(item.detail, in: box.offsetBy(dx: 0, dy: -9 * (1 - a)), size: 32,
                 color: paper.copy(alpha: 0.64 + 0.36 * a)!, centered: centered, vertical: vertical, bold: false)
        }

        /// Use the typesetter’s actual breaks (including fallback fonts) for
        /// course text that can vary from a short number to several lines.
        func text(_ string: String, in rect: CGRect, size: CGFloat, color: CGColor,
                  centered: Bool = true, vertical: CGFloat = 0.5, bold: Bool = true, singleLine: Bool = false) {
            guard !string.isEmpty else { return }
            var pointSize = size
            while pointSize >= 8 {
                let font = CTFontCreateWithName((bold ? "AvenirNext-DemiBold" : "AvenirNext-Medium") as CFString,
                                                pointSize, nil)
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
                        c.textPosition = CGPoint(x: centered ? rect.midX - row.width / 2 : rect.minX,
                                                 y: baseline - CGFloat(n) * advance)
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
