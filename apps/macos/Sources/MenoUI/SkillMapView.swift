import MenoEngine
import SwiftUI

/// The course as a graph of what depends on what, with the learner's state
/// on every node. Layers and order come from the engine; this only places them.
struct SkillMapView: View {
    @Bindable var model: AppModel

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            if let map = model.map {
                MapStats(map: map)
                if let problem = model.mapProblem {
                    ProblemRow(model: model, problem: problem)
                }
                Graph(map: map, selected: $model.selected)
                if let node = map.nodes.first(where: { $0.kc.id == model.selected }) {
                    Inspector(model: model, map: map, node: node)
                }
            } else if let problem = model.mapProblem {
                ProblemRow(model: model, problem: problem)
            } else if model.active == nil {
                Card(padding: 20) {
                    VStack(alignment: .leading, spacing: 8) {
                        Text("No course to map yet").font(.ui(18, weight: .semibold))
                        Text("Add a course and its components appear here, linked by what depends on what.").foregroundStyle(Palette.muted)
                        Button("Add a course") { model.tab = .courses }.buttonStyle(PrimaryButtonStyle()).padding(.top, 4)
                    }
                }
            } else {
                HStack(spacing: 9) {
                    ProgressView().controlSize(.small)
                    Text("Reading the map…").foregroundStyle(Palette.muted)
                }
                .frame(maxWidth: .infinity, minHeight: 160)
            }
        }
    }
}

extension NodeStatus {
    var colour: Color {
        switch self {
        case .mastered: Palette.success
        case .due: Palette.warning
        case .inferred: Palette.info
        case .new, .learning: Palette.faint
        }
    }

    var label: String {
        switch self {
        case .mastered: "Mastered"
        case .due: "Due"
        case .inferred: "Inferred, untested"
        case .new: "New"
        case .learning: "Learning"
        }
    }
}

// MARK: - Summary line

private struct MapStats: View {
    let map: SkillMap

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 12) {
            (Text("\(map.course.mastered) / \(map.course.components)").fontWeight(.semibold).foregroundColor(Palette.foreground)
                + Text(" at Level \(map.course.masteryLevel)+ · FIRe credit trust ")
                + Text(map.fireTrust.map { "κ = \(Format.percent($0))" } ?? "κ —").fontWeight(.semibold).foregroundColor(Palette.foreground)
                + Text(" · Calibration ")
                + Text(map.logLoss.map { String(format: "%.2f", $0) } ?? "—").fontWeight(.semibold).foregroundColor(Palette.foreground)
                + Text(map.logLoss == nil ? " (no predictions scored yet)" : " log loss"))
                .font(.ui(12.5))
                .foregroundStyle(Palette.muted)
                .help("κ is how far the engine trusts that passing a component also refreshes its prerequisites. Log loss scores its recall predictions over \(map.scored) reviews; lower is better.")
            Spacer(minLength: 8)
            HStack(spacing: 11) {
                legend("Mastered", .mastered)
                legend("Due", .due)
                legend("Inferred", .inferred)
                legend("New", .new)
            }
        }
    }

    private func legend(_ text: String, _ status: NodeStatus) -> some View {
        HStack(spacing: 5) {
            Circle().fill(status.colour).frame(width: 7, height: 7)
            Text(text).font(.ui(11.5)).foregroundStyle(Palette.muted)
        }
    }
}

// MARK: - Graph

private enum GraphMetrics {
    static let nodeHeight: CGFloat = 72
    /// Nodes narrow to fit the layers side by side, down to this.
    static let nodeWidths: ClosedRange<CGFloat> = 138...180
    static let columnGap: CGFloat = 44
    static let rowGap: CGFloat = 28
    static let inset: CGFloat = 20
}

/// Where each node sits: one column per layer, prerequisites to the left.
private struct GraphLayout {
    let frames: [UInt32: CGRect]
    let size: CGSize

    /// The height does not depend on the width, so it can be known first.
    static func height(of map: SkillMap) -> CGFloat {
        let tallest = CGFloat(Dictionary(grouping: map.nodes, by: \.layer).values.map(\.count).max() ?? 1)
        return GraphMetrics.inset * 2 + tallest * GraphMetrics.nodeHeight + (tallest - 1) * GraphMetrics.rowGap
    }

    init(map: SkillMap, available: CGFloat) {
        let m = GraphMetrics.self
        let columns = Dictionary(grouping: map.nodes, by: \.layer).mapValues { $0.sorted { $0.order < $1.order } }
        let layers = CGFloat((columns.keys.max() ?? 0) + 1)
        let fitted = (available - m.inset * 2 - (layers - 1) * m.columnGap) / layers
        let nodeWidth = min(max(fitted, m.nodeWidths.lowerBound), m.nodeWidths.upperBound)
        let content = layers * nodeWidth + (layers - 1) * m.columnGap
        let height = Self.height(of: map)
        // Centred when there is room to spare; scrolled when there is not.
        let left = max((available - content) / 2, m.inset)
        var frames: [UInt32: CGRect] = [:]
        for (layer, nodes) in columns {
            let own = CGFloat(nodes.count) * m.nodeHeight + CGFloat(nodes.count - 1) * m.rowGap
            let top = (height - own) / 2
            for (row, node) in nodes.enumerated() {
                frames[node.kc.id] = CGRect(
                    x: left + CGFloat(layer) * (nodeWidth + m.columnGap),
                    y: top + CGFloat(row) * (m.nodeHeight + m.rowGap),
                    width: nodeWidth,
                    height: m.nodeHeight
                )
            }
        }
        self.frames = frames
        size = CGSize(width: max(content + m.inset * 2, available), height: height)
    }
}

private struct Graph: View {
    let map: SkillMap
    @Binding var selected: UInt32?

    var body: some View {
        GeometryReader { space in
            let layout = GraphLayout(map: map, available: space.size.width)
            ScrollView(.horizontal, showsIndicators: false) {
                ZStack(alignment: .topLeading) {
                    Edges(map: map, layout: layout, selected: selected)
                    ForEach(map.nodes, id: \.kc.id) { node in
                        if let frame = layout.frames[node.kc.id] {
                            NodeView(node: node, selected: selected == node.kc.id) { selected = node.kc.id }
                                .frame(width: frame.width, height: frame.height)
                                .offset(x: frame.minX, y: frame.minY)
                        }
                    }
                }
                .frame(width: layout.size.width, height: layout.size.height, alignment: .topLeading)
            }
        }
        .frame(height: GraphLayout.height(of: map))
        .background(Palette.card, in: RoundedRectangle(cornerRadius: Metrics.radius, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: Metrics.radius, style: .continuous).strokeBorder(Palette.border, lineWidth: 1))
        .accessibilityLabel("Prerequisite graph for \(map.course.title)")
    }
}

/// Directed curves from each prerequisite to what depends on it. The edges
/// of the selected node are picked out and carry their weights.
private struct Edges: View {
    let map: SkillMap
    let layout: GraphLayout
    let selected: UInt32?

    var body: some View {
        Canvas { context, _ in
            let touching = { (edge: KcEdge) in edge.prereq == selected || edge.dependent == selected }
            // Quiet edges first, so the highlighted ones lie on top.
            for edge in map.edges.sorted(by: { !touching($0) && touching($1) }) {
                guard let from = layout.frames[edge.prereq], let to = layout.frames[edge.dependent] else { continue }
                let start = CGPoint(x: from.maxX, y: from.midY)
                let end = CGPoint(x: to.minX - 3, y: to.midY)
                let bend = max((end.x - start.x) * 0.5, 24)
                var curve = Path()
                curve.move(to: start)
                curve.addCurve(to: end, control1: CGPoint(x: start.x + bend, y: start.y), control2: CGPoint(x: end.x - bend, y: end.y))
                let lit = touching(edge)
                let colour = lit ? Palette.primary : Palette.foreground.opacity(0.22)
                context.stroke(curve, with: .color(colour), style: StrokeStyle(lineWidth: lit ? 1.6 : 1.1, lineCap: .round))

                var head = Path()
                head.move(to: CGPoint(x: end.x + 3, y: end.y))
                head.addLine(to: CGPoint(x: end.x - 4, y: end.y - 3.6))
                head.addLine(to: CGPoint(x: end.x - 4, y: end.y + 3.6))
                head.closeSubpath()
                context.fill(head, with: .color(colour))

                if lit {
                    // The curve's midpoint, where the label will not sit on a node.
                    let mid = CGPoint(x: (start.x + end.x) / 2, y: (start.y + end.y) / 2)
                    let label = context.resolve(Text(String(format: "%.2f", edge.weight)).font(.mono(10, weight: .medium)).foregroundColor(Palette.primary))
                    let size = label.measure(in: CGSize(width: 80, height: 20))
                    let plate = CGRect(x: mid.x - size.width / 2 - 4, y: mid.y - size.height / 2 - 1.5, width: size.width + 8, height: size.height + 3)
                    context.fill(Path(roundedRect: plate, cornerRadius: 4), with: .color(Palette.card))
                    context.stroke(Path(roundedRect: plate, cornerRadius: 4), with: .color(Palette.primary.opacity(0.35)), lineWidth: 0.75)
                    context.draw(label, at: mid)
                }
            }
        }
        .frame(width: layout.size.width, height: layout.size.height)
        .allowsHitTesting(false)
        .accessibilityHidden(true)
    }
}

private struct NodeView: View {
    let node: KcNode
    let selected: Bool
    let select: () -> Void

    var body: some View {
        Button(action: select) {
            VStack(alignment: .leading, spacing: 0) {
                HStack(alignment: .firstTextBaseline, spacing: 6) {
                    Circle().fill(node.status.colour).frame(width: 7, height: 7).alignmentGuide(.firstTextBaseline) { $0[.bottom] - 1 }
                    Text(node.kc.title).font(.ui(11.5, weight: .semibold)).lineLimit(2).multilineTextAlignment(.leading)
                }
                Spacer(minLength: 0)
                HStack(alignment: .center) {
                    Pips(level: node.kc.level, mastered: node.status == .mastered, size: 5.4)
                    Spacer(minLength: 4)
                    Text(detail).font(.mono(10)).foregroundStyle(Palette.muted)
                }
            }
            .padding(.horizontal, 11)
            .padding(.vertical, 10)
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
            .background {
                let shape = RoundedRectangle(cornerRadius: 10, style: .continuous)
                ZStack {
                    shape.fill(Palette.card)
                    if selected { shape.fill(Palette.primary.opacity(0.08)) }
                    shape.strokeBorder(stroke, style: StrokeStyle(lineWidth: selected ? 2 : 1.2, dash: node.status == .inferred && !selected ? [4, 3] : []))
                }
            }
            .contentShape(RoundedRectangle(cornerRadius: 10))
        }
        .buttonStyle(.plain)
        .accessibilityLabel("\(node.kc.title), \(node.status.label), level \(node.kc.level) of 5")
        .accessibilityAddTraits(selected ? .isSelected : [])
    }

    private var stroke: Color {
        if selected { return Palette.primary }
        switch node.status {
        case .mastered: return Palette.success.opacity(0.7)
        case .due: return Palette.warning.opacity(0.85)
        case .inferred: return Palette.info.opacity(0.85)
        case .new, .learning: return Palette.border
        }
    }

    private var detail: String {
        if let recall = node.kc.recall, let stability = node.stabilityDays {
            return "\(Format.percent(recall)) · \(String(format: stability < 10 ? "%.1fd" : "%.0fd", stability))"
        }
        return "new"
    }
}

// MARK: - Inspector

private struct Inspector: View {
    let model: AppModel
    let map: SkillMap
    let node: KcNode

    var body: some View {
        Card {
            VStack(alignment: .leading, spacing: 14) {
                HStack(alignment: .firstTextBaseline, spacing: 8) {
                    Text(node.kc.title).font(.ui(16, weight: .semibold)).tracking(-0.2)
                    Tag(text: node.kc.kind.label)
                    if node.status == .due { Tag(text: "Due", tone: .warning) }
                    if node.kc.inferred { Tag(text: "Inferred", tone: .info) }
                    Spacer(minLength: 8)
                    Button("Practice") { Task { await model.practise(node.kc.id) } }
                        .buttonStyle(PrimaryButtonStyle())
                        .disabled(!node.canPractise || model.working)
                        .help(node.practiseBlocked.map { "Not yet: \($0)." } ?? "Ask about this now")
                }
                Text(node.kc.statement)
                    .foregroundStyle(Palette.foreground.opacity(0.85))
                    .fixedSize(horizontal: false, vertical: true)
                    .textSelection(.enabled)

                HStack(spacing: 10) {
                    cell("Mastery (\(node.kc.levelLabel))", "Level \(node.kc.level) / 5")
                    if node.kc.inferred, let belief = node.belief {
                        cell("Placement belief", Format.percent(Double(belief)))
                    } else {
                        cell("Predicted recall", node.kc.recall.map(Format.percent) ?? "—")
                    }
                    cell("FSRS stability", node.stabilityDays.map(Format.days) ?? "—")
                    cell("Next review", node.dueMs == nil ? "—" : Format.due(at: node.dueMs, now: map.nowMs))
                }

                FlowRow(spacing: 6) {
                    gate("Unprompted pass", node.gates.unprompted)
                    gate("Edge-case gate", node.gates.edgeCase)
                    gate("Explain-why gate", node.gates.explainWhy)
                    Tag(text: prerequisites)
                    if node.lapses > 0 { Tag(text: "\(node.lapses) lapse\(node.lapses == 1 ? "" : "s")") }
                }
                .help("Level 5 needs all three gates: a pass with no help, a pass on an edge case, and a pass on an explain-why question.")

                ForEach(node.misconceptions, id: \.id) { trap in
                    (Text("Shown before: ").fontWeight(.semibold) + Text(trap.belief))
                        .font(.ui(13))
                        .foregroundStyle(Palette.warning)
                        .fixedSize(horizontal: false, vertical: true)
                        .padding(.horizontal, 12)
                        .padding(.vertical, 9)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .background(Palette.warning.tint, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
                }

                if node.sourceLocked && !model.peeked.contains(node.kc.id) {
                    HStack(spacing: 9) {
                        Image(systemName: "lock").font(.system(size: 11)).foregroundStyle(Palette.muted)
                        Text("Source passage hidden so your first recall stays unprompted.").font(.ui(12.5)).foregroundStyle(Palette.muted)
                        Spacer(minLength: 8)
                        Button("Peek anyway") { model.peeked.insert(node.kc.id) }.buttonStyle(SubtleButtonStyle())
                    }
                    .padding(.leading, 12)
                    .padding(.trailing, 4)
                    .padding(.vertical, 4)
                    .background(Palette.secondary, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
                } else if !node.source.isEmpty {
                    EyebrowRow(title: "Verbatim source passage", trailing: SourceQuote.citation(node.source))
                    SourceQuote(passages: node.source)
                }
            }
        }
    }

    private func cell(_ label: String, _ value: String) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(label).font(.ui(11.5)).foregroundStyle(Palette.muted).lineLimit(1)
            Text(value).font(.ui(14, weight: .semibold)).monospacedDigit().lineLimit(1).minimumScaleFactor(0.8)
        }
        .padding(.horizontal, 11)
        .padding(.vertical, 9)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Palette.secondary, in: RoundedRectangle(cornerRadius: 9, style: .continuous))
    }

    private func gate(_ name: String, _ passed: Bool) -> some View {
        HStack(spacing: 5) {
            Image(systemName: passed ? "checkmark" : "circle").font(.system(size: 8.5, weight: .bold))
            Text(name).font(.mono(11, weight: .medium))
        }
        .foregroundStyle(passed ? Palette.success : Palette.muted)
        .padding(.horizontal, 8)
        .padding(.vertical, 3)
        .background(passed ? Palette.success.tint : Palette.secondary, in: Capsule())
        .fixedSize()
        .accessibilityLabel("\(name): \(passed ? "passed" : "not yet")")
    }

    private var prerequisites: String {
        let parents = map.edges.filter { $0.dependent == node.kc.id }.sorted { $0.weight > $1.weight }
        guard !parents.isEmpty else { return "Root concept" }
        let names = parents.compactMap { edge in
            map.nodes.first { $0.kc.id == edge.prereq }.map { "\($0.kc.title) (\(String(format: "%.2f", edge.weight)))" }
        }
        return "Prereqs: " + names.joined(separator: ", ")
    }
}

/// Lays children out in rows, wrapping when a row is full.
struct FlowRow: Layout {
    var spacing: CGFloat = 6

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        arrange(width: proposal.width ?? .infinity, subviews: subviews).size
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        for (subview, origin) in zip(subviews, arrange(width: bounds.width, subviews: subviews).origins) {
            subview.place(at: CGPoint(x: bounds.minX + origin.x, y: bounds.minY + origin.y), proposal: .unspecified)
        }
    }

    private func arrange(width: CGFloat, subviews: Subviews) -> (origins: [CGPoint], size: CGSize) {
        var origins: [CGPoint] = []
        var (x, y, rowHeight, widest): (CGFloat, CGFloat, CGFloat, CGFloat) = (0, 0, 0, 0)
        for subview in subviews {
            let size = subview.sizeThatFits(.unspecified)
            if x > 0 && x + size.width > width {
                x = 0
                y += rowHeight + spacing
                rowHeight = 0
            }
            origins.append(CGPoint(x: x, y: y))
            x += size.width + spacing
            rowHeight = max(rowHeight, size.height)
            widest = max(widest, x - spacing)
        }
        return (origins, CGSize(width: widest, height: y + rowHeight))
    }
}
