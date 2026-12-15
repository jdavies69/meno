import MenoEngine
import SwiftUI

/// The course as a graph of what depends on what, with the learner's state
/// on every node. Layers and order come from the engine; this only places them.
struct SkillMapView: View {
    @Environment(\.padCompact) private var compact
    @Bindable var model: AppModel
    /// Statuses to pick out. None picked means all of them.
    @State private var statuses: Set<NodeStatus> = []
    @State private var query = ""
    /// The area picked out. Nil is all of them.
    @State private var area: String?
    /// Nil fits the whole graph in view.
    @State private var zoom: CGFloat?

    /// A map this big is found by searching, not by reading every node.
    private static let searchable = 13

    private var asked: String { query.trimmingCharacters(in: .whitespacesAndNewlines) }
    private var filtering: Bool { !statuses.isEmpty || !asked.isEmpty || area != nil }

    private func matches(_ node: KcNode) -> Bool {
        // A concept that is set aside is not due, new or anything else for now.
        guard statuses.isEmpty || (statuses.contains(node.status) && !node.aside) else { return false }
        guard area == nil || node.kc.area == area else { return false }
        return asked.isEmpty || node.kc.title.localizedCaseInsensitiveContains(asked) || node.kc.statement.localizedCaseInsensitiveContains(asked)
    }

    /// Matches in reading order: by column, then down it.
    private func found(in map: SkillMap) -> [KcNode] {
        map.nodes.filter(matches).sorted { ($0.layer, $0.order) < ($1.layer, $1.order) }
    }

    /// Select the match after the selected one, so Return steps through them.
    private func step(in map: SkillMap) {
        let hits = found(in: map)
        guard !hits.isEmpty else { return }
        let at = hits.firstIndex { $0.kc.id == model.selected }
        model.selected = hits[at.map { ($0 + 1) % hits.count } ?? 0].kc.id
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            if let map = model.map {
                if compact {
                    Text("Skill map").font(.title2.bold())
                    Text("Choose a concept to see its prerequisites and practice options.").foregroundStyle(Palette.muted)
                    if map.nodes.count >= Self.searchable { SearchField(text: $query) { step(in: map) } }
                    if found(in: map).isEmpty { Text("No concepts match") }
                    ForEach(found(in: map), id: \.kc.id) { node in
                        let opened = model.selected == node.kc.id
                        Button {
                            model.selected = opened ? nil : node.kc.id
                        } label: {
                            HStack {
                                Text(node.kc.title).multilineTextAlignment(.leading).fixedSize(horizontal: false, vertical: true)
                                Spacer()
                                Pips(level: node.kc.level, mastered: node.kc.level >= 4)
                                Image(systemName: opened ? "chevron.up" : "chevron.down")
                            }
                            .frame(minHeight: 44).contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                        .accessibilityValue(opened ? "Expanded" : "Collapsed")
                        if opened { Inspector(model: model, map: map, node: node) }
                        Hairline()
                    }
                } else {
                MapStats(map: map, statuses: $statuses)
                if map.nodes.count >= Self.searchable {
                    HStack(spacing: 10) {
                        SearchField(text: $query) { step(in: map) }
                        if filtering {
                            let hits = found(in: map).count
                            Text(hits == 0 ? "No concepts match" : "\(hits) of \(map.nodes.count)")
                                .font(.ui(12))
                                .monospacedDigit()
                                .foregroundStyle(Palette.muted)
                            Button("Clear") {
                                query = ""
                                statuses = []
                                area = nil
                            }
                            .buttonStyle(SubtleButtonStyle())
                        }
                        Spacer(minLength: 0)
                    }
                }
                if let problem = model.mapProblem {
                    ProblemRow(model: model, problem: problem)
                }
                // A course that has not been sorted has nothing to list here.
                if map.areas.contains(where: { !$0.name.isEmpty }) {
                    Areas(model: model, map: map, picked: $area)
                }
                Graph(map: map, selected: $model.selected,
                      dimmed: filtering ? Set(map.nodes.filter { !matches($0) }.map(\.kc.id)) : [],
                      zoom: $zoom)
                if let node = map.nodes.first(where: { $0.kc.id == model.selected }) {
                    Inspector(model: model, map: map, node: node)
                }
                }
            } else if let problem = model.mapProblem {
                ProblemRow(model: model, problem: problem)
            } else if model.active == nil {
                Card(padding: 20) {
                    VStack(alignment: .leading, spacing: 8) {
                        Text("No course to map yet").font(.ui(18, weight: .semibold))
                        Text("Add a course and its concepts appear here, linked by what depends on what.").foregroundStyle(Palette.muted)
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
    @Binding var statuses: Set<NodeStatus>

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 12) {
            (Text("\(map.course.mastered) of \(map.course.components)").fontWeight(.semibold).foregroundColor(Palette.foreground)
                + Text(map.course.setAside > 0 ? " mastered · \(map.course.setAside) set aside" : " mastered"))
                .font(.ui(12.5))
                .foregroundStyle(Palette.muted)
                .help("Concepts at level \(map.course.masteryLevel) or above")
            Spacer(minLength: 8)
            HStack(spacing: 2) {
                legend("Due", .due)
                legend("New", .new)
                legend("Learning", .learning)
                legend("Mastered", .mastered)
                legend("Inferred", .inferred)
            }
        }
    }

    /// The key to the colours, and a way to pick one status out of the graph.
    @ViewBuilder
    private func legend(_ text: String, _ status: NodeStatus) -> some View {
        let count = map.nodes.filter { $0.status == status && !$0.aside }.count
        if count > 0 {
            let on = statuses.contains(status)
            Button {
                if on { statuses.remove(status) } else { statuses.insert(status) }
            } label: {
                HStack(spacing: 5) {
                    Circle().fill(status.colour).frame(width: 7, height: 7)
                    Text(text).foregroundStyle(on ? Palette.foreground : Palette.muted)
                    Text("\(count)").monospacedDigit().foregroundStyle(Palette.faint)
                }
                .font(.ui(11.5, weight: on ? .medium : .regular))
                .padding(.horizontal, 7)
                .frame(height: 22)
                .background(on ? Palette.secondary : .clear, in: RoundedRectangle(cornerRadius: 6, style: .continuous))
                .overlay(RoundedRectangle(cornerRadius: 6, style: .continuous).strokeBorder(on ? Palette.border : .clear, lineWidth: 1))
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .help(on ? "Show every concept" : "Pick out the \(count) \(text.lowercased())")
            .accessibilityLabel("\(text), \(count)")
            .accessibilityAddTraits(on ? .isSelected : [])
        }
    }
}

private struct SearchField: View {
    @Binding var text: String
    let submit: () -> Void
    @FocusState private var focused: Bool

    var body: some View {
        HStack(spacing: 6) {
            Image(systemName: "magnifyingglass").font(.system(size: 11, weight: .medium)).foregroundStyle(Palette.muted)
            TextField("Find a concept", text: $text)
                .textFieldStyle(.plain)
                .font(.ui(12.5))
                .focused($focused)
                .onSubmit(submit)
            if !text.isEmpty {
                Button {
                    text = ""
                } label: {
                    Image(systemName: "xmark.circle.fill").font(.system(size: 11)).foregroundStyle(Palette.faint)
                }
                .buttonStyle(.plain)
                .accessibilityLabel("Clear search")
            }
        }
        .padding(.horizontal, 9)
        .frame(width: 230, height: 28)
        .background(Palette.card, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: 8, style: .continuous).strokeBorder(focused ? Palette.primary.opacity(0.55) : Palette.border, lineWidth: 1))
        .help("Return goes to the next match")
    }
}

// MARK: - Areas

/// The parts of the course: where the learner stands in each, and a way to
/// stop studying one or to take it up again.
private struct Areas: View {
    let model: AppModel
    let map: SkillMap
    @Binding var picked: String?

    var body: some View {
        // One to a line: area names are too long to sit side by side.
        VStack(spacing: 0) {
            ForEach(Array(map.areas.enumerated()), id: \.element.name) { index, area in
                if index > 0 { Hairline() }
                row(area)
            }
        }
        .background(Palette.card, in: RoundedRectangle(cornerRadius: Metrics.radius, style: .continuous))
        .clipShape(RoundedRectangle(cornerRadius: Metrics.radius, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: Metrics.radius, style: .continuous).strokeBorder(Palette.border, lineWidth: 1))
    }

    private func row(_ area: AreaSummary) -> some View {
        let on = picked == area.name
        let name = area.name.isEmpty ? "Not sorted yet" : area.name
        let concepts = map.nodes.filter { $0.kc.area == area.name }
        // Something has to be left to study.
        let last = area.components == map.course.components
        return HStack(alignment: .firstTextBaseline, spacing: 10) {
            Button {
                picked = on ? nil : area.name
            } label: {
                Text(name)
                    .font(.ui(13, weight: .medium))
                    .foregroundStyle(area.components == 0 ? Palette.muted : Palette.foreground)
                    .lineLimit(1)
            }
            .buttonStyle(.plain)
            .layoutPriority(1)
            .help(on ? "Show every concept" : "Pick these out in the map")
            .accessibilityAddTraits(on ? .isSelected : [])
            Text(standing(area)).font(.ui(12)).monospacedDigit().foregroundStyle(Palette.muted).lineLimit(1)
            Spacer(minLength: 8)
            if area.components > 0 {
                Button("Set aside") {
                    Task { await model.plan(concepts.filter { !$0.aside }.map(\.kc.id), aside: true) }
                }
                .buttonStyle(SubtleButtonStyle())
                .disabled(model.working || model.planning || last)
                .help(last ? "This is all that is left in the course" : "Stop asking about \(name). What you have learned is kept.")
                .accessibilityLabel("Set aside \(name)")
            } else {
                Button("Bring back") {
                    Task { await model.plan(concepts.map(\.kc.id), aside: false) }
                }
                .buttonStyle(SubtleButtonStyle())
                .disabled(model.working || model.planning)
                .help("Study \(name) again, from where you left it")
                .accessibilityLabel("Bring back \(name)")
            }
        }
        .padding(.leading, 16)
        .padding(.trailing, 10)
        .padding(.vertical, 4)
        .background(on ? Palette.secondary : .clear)
    }

    private func standing(_ area: AreaSummary) -> String {
        if area.components == 0 { return "Set aside" }
        let mastered = "\(area.mastered) of \(area.components) mastered"
        return area.setAside > 0 ? "\(mastered) · \(area.setAside) set aside" : mastered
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

/// Puts each child at its own frame, so the scroll view knows where it is.
private struct Placed: Layout {
    let frames: [CGRect]
    let size: CGSize

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize { size }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        for (subview, frame) in zip(subviews, frames) {
            subview.place(at: CGPoint(x: bounds.minX + frame.minX, y: bounds.minY + frame.minY), proposal: ProposedViewSize(frame.size))
        }
    }
}

private struct Graph: View {
    let map: SkillMap
    @Binding var selected: UInt32?
    /// Nodes a search or filter has set aside.
    let dimmed: Set<UInt32>
    @Binding var zoom: CGFloat?
    @State private var width: CGFloat = Metrics.appWidth

    /// The graph never takes more of the page than this; past it, it scrolls.
    private static let tallest: CGFloat = 540
    private static let stops: [CGFloat] = [0.4, 0.5, 0.65, 0.8, 1, 1.25]

    var body: some View {
        let layout = GraphLayout(map: map, available: width)
        // The scale at which all of it is in view at once.
        // A graph that all but fits is left at full size, to scroll a little.
        let whole = min(width / layout.size.width, Self.tallest / layout.size.height)
        let fit = whole > 0.9 ? 1 : max(0.3, whole)
        let scale = zoom ?? fit
        let scaled = CGSize(width: layout.size.width * scale, height: layout.size.height * scale)
        let viewport = min(scaled.height, Self.tallest)
        let axes: Axis.Set = scaled.height > viewport + 0.5 ? [.horizontal, .vertical] : .horizontal

        ScrollViewReader { proxy in
            ScrollView(axes, showsIndicators: scale > fit) {
                ZStack(alignment: .topLeading) {
                    Edges(map: map, layout: layout, selected: selected, dimmed: dimmed, scale: scale)
                    Placed(frames: map.nodes.map { scaledFrame(layout.frames[$0.kc.id] ?? .zero, scale) }, size: scaled) {
                        ForEach(map.nodes, id: \.kc.id) { node in
                            let frame = layout.frames[node.kc.id] ?? .zero
                            NodeView(node: node, selected: selected == node.kc.id) { selected = node.kc.id }
                                .frame(width: frame.width, height: frame.height)
                                .scaleEffect(scale, anchor: .topLeading)
                                .frame(width: frame.width * scale, height: frame.height * scale, alignment: .topLeading)
                                .opacity(dimmed.contains(node.kc.id) ? 0.25 : node.aside ? 0.5 : 1)
                                .help(scale < 0.8 ? node.kc.title : "")
                                .id(node.kc.id)
                        }
                    }
                }
                .frame(width: scaled.width, height: scaled.height, alignment: .topLeading)
                .frame(minWidth: width, minHeight: viewport)
            }
            .onChange(of: selected) { _, id in
                guard let id, scale > fit else { return }
                withAnimation(.easeOut(duration: 0.2)) { proxy.scrollTo(id, anchor: .center) }
            }
        }
        .frame(height: viewport)
        .background {
            GeometryReader { space in
                Color.clear
                    .onAppear { width = space.size.width }
                    .onChange(of: space.size.width) { _, new in width = new }
            }
        }
        .background(Palette.card, in: RoundedRectangle(cornerRadius: Metrics.radius, style: .continuous))
        .clipShape(RoundedRectangle(cornerRadius: Metrics.radius, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: Metrics.radius, style: .continuous).strokeBorder(Palette.border, lineWidth: 1))
        .overlay(alignment: .bottomTrailing) {
            // Only a graph too big to read whole needs zooming.
            if fit < 1 || zoom != nil {
                ZoomControl(scale: scale, fitted: zoom == nil,
                            smaller: Self.stops.last { $0 < scale - 0.01 },
                            larger: Self.stops.first { $0 > scale + 0.01 }) { zoom = $0 }
                    .padding(10)
            }
        }
        .accessibilityLabel("Prerequisite graph for \(map.course.title)")
    }

    private func scaledFrame(_ frame: CGRect, _ scale: CGFloat) -> CGRect {
        CGRect(x: frame.minX * scale, y: frame.minY * scale, width: frame.width * scale, height: frame.height * scale)
    }
}

private struct ZoomControl: View {
    let scale: CGFloat
    let fitted: Bool
    let smaller: CGFloat?
    let larger: CGFloat?
    let set: (CGFloat?) -> Void

    var body: some View {
        HStack(spacing: 0) {
            button("minus", "Zoom out", to: smaller)
            Text("\(Int((scale * 100).rounded()))%")
                .font(.ui(11, weight: .medium))
                .monospacedDigit()
                .foregroundStyle(Palette.muted)
                .frame(width: 38)
            button("plus", "Zoom in", to: larger)
            Rectangle().fill(Palette.hairline).frame(width: 1, height: 14).padding(.horizontal, 3)
            Button("Fit") { set(nil) }
                .buttonStyle(.plain)
                .font(.ui(11.5, weight: .medium))
                .foregroundStyle(fitted ? Palette.faint : Palette.foreground)
                .padding(.horizontal, 7)
                .frame(height: 24)
                .contentShape(Rectangle())
                .disabled(fitted)
                .help("Show the whole graph")
        }
        .padding(.horizontal, 3)
        .background(Palette.card, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: 8, style: .continuous).strokeBorder(Palette.border, lineWidth: 1))
    }

    private func button(_ symbol: String, _ name: String, to target: CGFloat?) -> some View {
        Button {
            if let target { set(target) }
        } label: {
            Image(systemName: symbol)
                .font(.system(size: 10, weight: .semibold))
                .foregroundStyle(target == nil ? Palette.faint : Palette.foreground)
                .frame(width: 24, height: 24)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(target == nil)
        .help(name)
        .accessibilityLabel(name)
    }
}

/// Directed curves from each prerequisite to what depends on it. The edges
/// of the selected node are picked out and carry their weights.
private struct Edges: View {
    let map: SkillMap
    let layout: GraphLayout
    let selected: UInt32?
    let dimmed: Set<UInt32>
    let scale: CGFloat

    var body: some View {
        Canvas { context, _ in
            context.scaleBy(x: scale, y: scale)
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
                let aside = !lit && (dimmed.contains(edge.prereq) || dimmed.contains(edge.dependent))
                let colour = lit ? Palette.primary : Palette.foreground.opacity(aside ? 0.07 : 0.22)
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
        .frame(width: layout.size.width * scale, height: layout.size.height * scale)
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
                    Text(detail).font(.ui(10.5)).monospacedDigit().foregroundStyle(Palette.muted)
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
        .accessibilityLabel("\(node.kc.title), \(node.aside ? "set aside" : node.status.label), level \(node.kc.level) of 5")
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
        if node.aside { return "Set aside" }
        return node.kc.recall.map(Format.percent) ?? "New"
    }
}

// MARK: - Inspector

private struct Inspector: View {
    @Environment(\.padCompact) private var compact
    let model: AppModel
    let map: SkillMap
    let node: KcNode

    var body: some View {
        Card {
            VStack(alignment: .leading, spacing: 14) {
                let layout = compact ? AnyLayout(VStackLayout(alignment: .leading, spacing: 6)) : AnyLayout(HStackLayout(alignment: .firstTextBaseline, spacing: 8))
                layout {
                    Text(node.kc.title).font(.ui(16, weight: .semibold)).tracking(-0.2)
                    if node.aside {
                        Tag(text: "Set aside").help("Nothing is asked about this. What you have learned is kept.")
                    } else if node.status == .due {
                        Tag(text: "Due", tone: .warning)
                    }
                    if node.kc.inferred {
                        Tag(text: "Inferred", tone: .info).help("Placement suggests you know this already. It has not been asked yet.")
                    }
                    if !compact { Spacer(minLength: 8) }
                    Button(node.aside ? "Bring back" : "Set aside") {
                        Task { await model.plan([node.kc.id], aside: !node.aside) }
                    }
                    .buttonStyle(SubtleButtonStyle())
                    .disabled(model.working || model.planning || (!node.aside && map.course.components <= 1))
                    .help(node.aside ? "Study this again, from where you left it" : "Stop asking about this. What you have learned is kept.")
                    Button("Practice") { Task { await model.practise(node.kc.id) } }
                        .buttonStyle(PrimaryButtonStyle())
                        .disabled(!node.canPractise || model.working)
                        .help(node.practiseBlocked.map { "Not yet: \($0)." } ?? "Ask about this now")
                }
                Text(node.kc.statement)
                    .foregroundStyle(Palette.foreground.opacity(0.85))
                    .fixedSize(horizontal: false, vertical: true)
                    .textSelection(.enabled)

                Hairline()
                StatColumns(stats: stats)
                Hairline()

                VStack(alignment: .leading, spacing: 9) {
                    if !node.kc.area.isEmpty {
                        detail("Area") { Text(node.kc.area) }
                    }
                    detail("Type") { Text(node.kc.kind.label) }
                    detail("Builds on") {
                        if prerequisites.isEmpty {
                            Text("Nothing. This is a starting point.")
                        } else {
                            links(prerequisites)
                        }
                    }
                    if !dependents.isEmpty {
                        detail("Leads to") { links(dependents) }
                    }
                    detail("For level 5") {
                        FlowRow(spacing: 14) {
                            gate("Answered without help", node.gates.unprompted)
                            gate("Handled an edge case", node.gates.edgeCase)
                            gate("Explained why", node.gates.explainWhy)
                        }
                    }
                    if node.lapses > 0 {
                        detail("Forgotten") { Text(node.lapses == 1 ? "Once" : "\(node.lapses) times") }
                    }
                }
                .font(.ui(12.5))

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
                    Hairline()
                    HStack(spacing: 9) {
                        Image(systemName: "lock").font(.system(size: 11)).foregroundStyle(Palette.muted)
                        Text("The source is hidden so your first answer comes from memory.").font(.ui(12.5)).foregroundStyle(Palette.muted)
                        Spacer(minLength: 8)
                        Button("Peek anyway") { model.peeked.insert(node.kc.id) }.buttonStyle(SubtleButtonStyle())
                    }
                    .padding(.vertical, -4)
                } else if !node.source.isEmpty {
                    Hairline()
                    LabelRow(title: "Source", trailing: SourceQuote.citation(node.source))
                    SourceQuote(passages: node.source)
                    #if os(macOS) && !MENO_PAD_CHECK
                    if !node.aside {
                        VideoExplanationButton(model: model, course: map.course, concept: node.kc)
                    }
                    #endif
                }
            }
        }
    }

    private var stats: [Stat] {
        var out = [Stat(label: "Mastery", value: "Level \(node.kc.level) of 5", help: node.kc.levelLabel)]
        if node.kc.inferred, let belief = node.belief {
            out.append(Stat(label: "Placement estimate", value: Format.percent(Double(belief)), help: "How likely it is that you know this already, from your placement answers"))
        } else {
            out.append(Stat(label: "Recall now", value: node.kc.recall.map(Format.percent) ?? "—", help: "Your chance of recalling this right now"))
        }
        out.append(Stat(label: "Stability", value: node.stabilityDays.map(Format.days) ?? "—", help: "How long before your chance of recalling this falls to \(Format.percent(Double(map.targetRecall)))"))
        out.append(Stat(label: "Next review", value: node.dueMs == nil ? "—" : Format.due(at: node.dueMs, now: map.nowMs)))
        return out
    }

    /// A label and what it describes, in two columns.
    private func detail(_ label: String, @ViewBuilder content: () -> some View) -> some View {
        HStack(alignment: .firstTextBaseline, spacing: 10) {
            Text(label).foregroundStyle(Palette.muted).frame(width: 82, alignment: .leading)
            content().frame(maxWidth: .infinity, alignment: .leading)
        }
    }

    private func gate(_ name: String, _ passed: Bool) -> some View {
        HStack(spacing: 5) {
            Image(systemName: passed ? "checkmark" : "circle").font(.system(size: 8.5, weight: .bold))
            Text(name)
        }
        .foregroundStyle(passed ? Palette.success : Palette.muted)
        .fixedSize()
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("\(name): \(passed ? "done" : "not yet")")
    }

    /// Neighbours by name, each a way to go there.
    private func links(_ nodes: [KcNode]) -> some View {
        FlowRow(spacing: 12) {
            ForEach(nodes, id: \.kc.id) { other in
                Button(other.kc.title) { model.selected = other.kc.id }
                    .buttonStyle(.plain)
                    .foregroundStyle(Palette.primary)
                    .help("Show \(other.kc.title)")
            }
        }
    }

    private var prerequisites: [KcNode] {
        map.edges.filter { $0.dependent == node.kc.id }.sorted { $0.weight > $1.weight }
            .compactMap { edge in map.nodes.first { $0.kc.id == edge.prereq } }
    }

    private var dependents: [KcNode] {
        map.edges.filter { $0.prereq == node.kc.id }.sorted { $0.weight > $1.weight }
            .compactMap { edge in map.nodes.first { $0.kc.id == edge.dependent } }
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
        var heights: [CGFloat] = []
        var rowStart = 0
        var (x, y, rowHeight, widest): (CGFloat, CGFloat, CGFloat, CGFloat) = (0, 0, 0, 0)
        // A label beside taller buttons sits level with their text.
        func centreRow() {
            for index in rowStart..<origins.count { origins[index].y += (rowHeight - heights[index]) / 2 }
            rowStart = origins.count
        }
        for subview in subviews {
            let size = subview.sizeThatFits(.unspecified)
            if x > 0 && x + size.width > width {
                centreRow()
                x = 0
                y += rowHeight + spacing
                rowHeight = 0
            }
            origins.append(CGPoint(x: x, y: y))
            heights.append(size.height)
            x += size.width + spacing
            rowHeight = max(rowHeight, size.height)
            widest = max(widest, x - spacing)
        }
        centreRow()
        return (origins, CGSize(width: widest, height: y + rowHeight))
    }
}
