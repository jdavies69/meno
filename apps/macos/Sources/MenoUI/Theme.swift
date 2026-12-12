import SwiftUI

#if os(macOS)
import AppKit
typealias PlatformColor = NSColor
#else
import UIKit
typealias PlatformColor = UIColor
#endif

/// Colours by role. All follow the system appearance; the four status hues
/// have a text variant that stays legible on its own tint in both modes.
enum Palette {
    #if os(macOS)
    static let page = Color(nsColor: .windowBackgroundColor)
    static let card = Color(nsColor: .controlBackgroundColor)
    static let foreground = Color(nsColor: .labelColor)
    static let muted = Color(nsColor: .secondaryLabelColor)
    static let faint = Color(nsColor: .tertiaryLabelColor)
    static let border = Color(nsColor: .separatorColor)
    /// System blue rather than the accent colour, which greys out whenever
    /// the window is not in front and would take the whole interface with it.
    static let primary = Color(nsColor: .systemBlue)
    #else
    static let page = Color(uiColor: .systemGroupedBackground)
    static let card = Color(uiColor: .secondarySystemGroupedBackground)
    static let foreground = Color(uiColor: .label)
    static let muted = Color(uiColor: .secondaryLabel)
    static let faint = Color(uiColor: .tertiaryLabel)
    static let border = Color(uiColor: .separator)
    static let primary = Color(uiColor: .systemBlue)
    #endif

    /// A quiet fill for wells, tracks and unselected controls.
    static let secondary = Color.primary.opacity(0.06)
    static let hairline = Color.primary.opacity(0.08)

    static let success = dynamic(light: 0x1F7A3A, dark: 0x5BD778)
    static let warning = dynamic(light: 0x9A5A00, dark: 0xFFB54A)
    static let info = dynamic(light: 0x4A45C4, dark: 0xA5A1FF)
    static let destructive = dynamic(light: 0xC0271D, dark: 0xFF7168)

    private static func dynamic(light: UInt32, dark: UInt32) -> Color {
        func rgb(_ hex: UInt32) -> PlatformColor {
            PlatformColor(red: CGFloat((hex >> 16) & 0xFF) / 255, green: CGFloat((hex >> 8) & 0xFF) / 255, blue: CGFloat(hex & 0xFF) / 255, alpha: 1)
        }
        #if os(macOS)
        return Color(nsColor: NSColor(name: nil) { $0.bestMatch(from: [.aqua, .darkAqua]) == .darkAqua ? rgb(dark) : rgb(light) })
        #else
        return Color(uiColor: UIColor { $0.userInterfaceStyle == .dark ? rgb(dark) : rgb(light) })
        #endif
    }
}

extension Color {
    /// The wash behind a pill or callout of this colour.
    var tint: Color { opacity(0.13) }
}

enum Metrics {
    static func touchHeight(_ original: CGFloat) -> CGFloat {
        #if os(iOS) || MENO_PAD_CHECK
        44
        #else
        original
        #endif
    }
    /// The widest the app's content ever gets.
    static let appWidth: CGFloat = 712
    /// The reading column inside it.
    static let stageWidth: CGFloat = 620
    static let radius: CGFloat = 12
}

extension Font {
    static func mono(_ size: CGFloat, weight: Font.Weight = .regular) -> Font {
        .system(size: size, weight: weight, design: .monospaced)
    }

    static func ui(_ size: CGFloat, weight: Font.Weight = .regular) -> Font {
        #if os(iOS)
        .system(size >= 19 ? .title2 : size >= 14 ? .body : size >= 12 ? .subheadline : .caption, weight: weight)
        #else
        .system(size: size, weight: weight)
        #endif
    }
}

// MARK: - Building blocks

/// A bordered surface, the one container shape the app uses.
struct Card<Content: View>: View {
    var padding: CGFloat = 16
    @ViewBuilder var content: Content

    var body: some View {
        content
            .padding(padding)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(Palette.card, in: RoundedRectangle(cornerRadius: Metrics.radius, style: .continuous))
            .overlay(RoundedRectangle(cornerRadius: Metrics.radius, style: .continuous).strokeBorder(Palette.border, lineWidth: 1))
    }
}

/// A small monospaced label in a pill.
struct Tag: View {
    enum Tone {
        case plain, primary, success, warning, info, destructive
    }

    let text: String
    var tone: Tone = .plain

    private var colour: Color {
        switch tone {
        case .plain: Palette.muted
        case .primary: Palette.primary
        case .success: Palette.success
        case .warning: Palette.warning
        case .info: Palette.info
        case .destructive: Palette.destructive
        }
    }

    var body: some View {
        Text(text)
            .font(.mono(11, weight: .medium))
            .foregroundStyle(colour)
            .padding(.horizontal, 8)
            .padding(.vertical, 3)
            .background(tone == .plain ? Palette.secondary : colour.tint, in: Capsule())
            .fixedSize()
    }
}

/// Five dots for the six mastery levels: none filled is level 0.
struct Pips: View {
    let level: UInt8
    var mastered: Bool
    var size: CGFloat = 6

    var body: some View {
        HStack(spacing: size * 0.5) {
            ForEach(0..<5, id: \.self) { i in
                Circle()
                    .fill(i < Int(level) ? (mastered ? Palette.success : Palette.foreground) : Palette.foreground.opacity(0.14))
                    .frame(width: size, height: size)
            }
        }
        .accessibilityElement()
        .accessibilityLabel("Mastery level \(level) of 5")
    }
}

/// A quiet label above a block, worded as a plain phrase.
struct SectionLabel: View {
    let text: String

    var body: some View {
        Text(text)
            .font(.ui(12, weight: .medium))
            .foregroundStyle(Palette.muted)
    }
}

/// A one-point rule between parts of the same surface.
struct Hairline: View {
    var body: some View {
        Rectangle().fill(Palette.hairline).frame(height: 1)
    }
}

/// One labelled figure in a row of them.
struct Stat {
    let label: String
    let value: String
    var help = ""
}

/// Figures side by side, separated by rules rather than boxed.
struct StatColumns: View {
    @Environment(\.padCompact) private var compact
    let stats: [Stat]
    var valueSize: CGFloat = 15

    var body: some View {
        let layout = compact ? AnyLayout(VStackLayout(alignment: .leading, spacing: 10)) : AnyLayout(HStackLayout(alignment: .top, spacing: 0))
        return layout {
            ForEach(Array(stats.enumerated()), id: \.offset) { index, stat in
                if index > 0 && !compact {
                    Rectangle().fill(Palette.hairline).frame(width: 1).padding(.horizontal, 14)
                }
                VStack(alignment: .leading, spacing: 4) {
                    Text(stat.label).font(.ui(11.5)).foregroundStyle(Palette.muted).lineLimit(1)
                    Text(stat.value).font(.ui(valueSize, weight: .semibold)).monospacedDigit().lineLimit(1).minimumScaleFactor(0.8)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .help(stat.help)
                .accessibilityElement(children: .combine)
            }
        }
        .fixedSize(horizontal: false, vertical: true)
    }
}

struct PrimaryButtonStyle: ButtonStyle {
    @Environment(\.isEnabled) private var enabled

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.ui(13, weight: .medium))
            .foregroundStyle(.white)
            .padding(.horizontal, 12)
            .frame(minHeight: Metrics.touchHeight(30))
            .background(Palette.primary.opacity(enabled ? (configuration.isPressed ? 0.8 : 1) : 0.4), in: RoundedRectangle(cornerRadius: 8, style: .continuous))
            .contentShape(Rectangle())
    }
}

struct SecondaryButtonStyle: ButtonStyle {
    @Environment(\.isEnabled) private var enabled

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.ui(13, weight: .medium))
            .foregroundStyle(Palette.foreground.opacity(enabled ? 1 : 0.4))
            .padding(.horizontal, 12)
            .frame(minHeight: Metrics.touchHeight(30))
            .background(configuration.isPressed ? Palette.secondary : Palette.card, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
            .overlay(RoundedRectangle(cornerRadius: 8, style: .continuous).strokeBorder(Palette.border, lineWidth: 1))
            .contentShape(Rectangle())
    }
}

/// Text-only, for the least important action in a row.
struct SubtleButtonStyle: ButtonStyle {
    @Environment(\.isEnabled) private var enabled

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.ui(13))
            .foregroundStyle(Palette.muted.opacity(enabled ? 1 : 0.5))
            .padding(.horizontal, 10)
            .frame(minHeight: Metrics.touchHeight(30))
            .background(configuration.isPressed ? Palette.secondary : .clear, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
            .contentShape(Rectangle())
    }
}

/// The Meno mark: a square with the square of half its area inscribed, one
/// edge of it picked out. Drawn to match assets/icon/meno-mark.svg.
struct MenoMark: View {
    var size: CGFloat = 18

    var body: some View {
        Canvas { context, canvas in
            let s = canvas.width / 64
            func p(_ x: CGFloat, _ y: CGFloat) -> CGPoint { CGPoint(x: x * s, y: y * s) }
            let ink = GraphicsContext.Shading.color(Palette.foreground)
            let square = CGRect(x: 7 * s, y: 7 * s, width: 50 * s, height: 50 * s)
            var diamond = Path()
            diamond.move(to: p(32, 7))
            diamond.addLine(to: p(57, 32))
            diamond.addLine(to: p(32, 57))
            diamond.addLine(to: p(7, 32))
            diamond.closeSubpath()

            var cross = Path()
            cross.move(to: p(32, 7)); cross.addLine(to: p(32, 57))
            cross.move(to: p(7, 32)); cross.addLine(to: p(57, 32))
            context.stroke(cross, with: .color(Palette.foreground.opacity(0.18)), lineWidth: 1.4 * s)
            context.fill(diamond, with: .color(Palette.foreground.opacity(0.07)))

            var inside = context
            inside.clip(to: Path(square))
            inside.stroke(diamond, with: ink, style: StrokeStyle(lineWidth: 3.4 * s, lineJoin: .miter))
            var edge = Path()
            edge.move(to: p(7, 32)); edge.addLine(to: p(32, 7))
            inside.stroke(edge, with: .color(Color(red: 0x25 / 255, green: 0x63 / 255, blue: 0xEB / 255)), lineWidth: 3.6 * s)

            context.stroke(Path(square), with: ink, style: StrokeStyle(lineWidth: 4 * s, lineJoin: .miter))
        }
        .frame(width: size, height: size)
        .accessibilityHidden(true)
    }
}

private struct PadCompactKey: EnvironmentKey { static let defaultValue = false }
extension EnvironmentValues {
    var padCompact: Bool {
        get { self[PadCompactKey.self] }
        set { self[PadCompactKey.self] = newValue }
    }
}
