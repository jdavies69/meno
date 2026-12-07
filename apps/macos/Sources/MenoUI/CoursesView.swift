import MenoEngine
import SwiftUI
import UniformTypeIdentifiers

/// Add material, and move between the courses already built.
struct CoursesView: View {
    @Bindable var model: AppModel

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            IngestBar(model: model)
            if model.courses.isEmpty {
                Text("No courses yet. Whatever you add first opens here.")
                    .font(.ui(13))
                    .foregroundStyle(Palette.muted)
                    .padding(.top, 4)
            } else {
                VStack(spacing: 10) {
                    ForEach(model.courses, id: \.id) { course in
                        CourseCard(model: model, course: course)
                    }
                }
            }
        }
    }
}

// MARK: - Ingest

private enum SourceKind: String, CaseIterable {
    case url = "URL"
    case file = "File"
    case topic = "Topic"

    var hint: String {
        switch self {
        case .url: "Grounded in verbatim spans"
        case .file: "Local file · span-indexed"
        case .topic: "Marked as model-generated source"
        }
    }

    var placeholder: String {
        switch self {
        case .url: "https://raft.github.io/raft.pdf or any article URL"
        case .file: "Choose a text or Markdown file"
        case .topic: "A topic, e.g. how rainbows form"
        }
    }
}

private struct IngestBar: View {
    @Bindable var model: AppModel
    @State private var kind: SourceKind = .url
    @State private var url = ""
    @State private var topic = ""
    @State private var file: URL?
    @State private var choosing = false

    private var running: Bool {
        if case .running = model.ingest { return true }
        return false
    }

    private var source: CourseSource? {
        switch kind {
        case .url:
            let value = url.trimmingCharacters(in: .whitespacesAndNewlines)
            return value.isEmpty ? nil : .url(url: value)
        case .file:
            return file.map { .file(path: $0.path) }
        case .topic:
            let value = topic.trimmingCharacters(in: .whitespacesAndNewlines)
            return value.isEmpty ? nil : .topic(topic: value)
        }
    }

    var body: some View {
        Card {
            VStack(alignment: .leading, spacing: 11) {
                EyebrowRow(title: "Add study material", trailing: kind.hint)
                HStack(spacing: 8) {
                    kinds
                    input
                    Button("Extract KCs", action: extract)
                        .buttonStyle(PrimaryButtonStyle())
                        .disabled(source == nil || running)
                }
                if let status = model.modelStatus, !status.ready, let problem = status.problem {
                    ProblemRow(model: model, problem: .init(message: problem, needsSettings: true))
                }
                progress
            }
        }
        .fileImporter(isPresented: $choosing, allowedContentTypes: [.plainText, .text, .sourceCode, .data]) { result in
            if case .success(let chosen) = result { file = chosen }
        }
    }

    private func extract() {
        guard let source else { return }
        Task { await model.addCourse(source) }
    }

    private var kinds: some View {
        HStack(spacing: 2) {
            ForEach(SourceKind.allCases, id: \.self) { option in
                let on = kind == option
                Button {
                    kind = option
                } label: {
                    Text(option.rawValue)
                        .font(.ui(12, weight: on ? .medium : .regular))
                        .foregroundStyle(on ? Palette.foreground : Palette.muted)
                        .padding(.horizontal, 9)
                        .frame(height: 24)
                        .background(on ? Palette.card : .clear, in: RoundedRectangle(cornerRadius: 6, style: .continuous))
                        .overlay(RoundedRectangle(cornerRadius: 6, style: .continuous).strokeBorder(on ? Palette.border : .clear, lineWidth: 1))
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityAddTraits(on ? .isSelected : [])
            }
        }
        .padding(3)
        .background(Palette.secondary, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
        .accessibilityLabel("Source type")
    }

    @ViewBuilder
    private var input: some View {
        Group {
            switch kind {
            case .url:
                TextField("Article URL", text: $url, prompt: Text(kind.placeholder).foregroundStyle(Palette.faint)).onSubmit(extract)
            case .topic:
                TextField("Topic", text: $topic, prompt: Text(kind.placeholder).foregroundStyle(Palette.faint)).onSubmit(extract)
            case .file:
                Button {
                    choosing = true
                } label: {
                    HStack {
                        Text(file?.lastPathComponent ?? kind.placeholder)
                            .foregroundStyle(file == nil ? Palette.faint : Palette.foreground)
                            .lineLimit(1)
                            .truncationMode(.middle)
                        Spacer(minLength: 6)
                        Text("Choose…").font(.ui(12, weight: .medium)).foregroundStyle(Palette.primary)
                    }
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
            }
        }
        .textFieldStyle(.plain)
        .font(.ui(13))
        .padding(.horizontal, 10)
        .frame(height: 30)
        .background(Palette.page, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: 8, style: .continuous).strokeBorder(Palette.border, lineWidth: 1))
        .disabled(running)
    }

    @ViewBuilder
    private var progress: some View {
        switch model.ingest {
        case .idle:
            EmptyView()
        case .running(let lines):
            VStack(alignment: .leading, spacing: 6) {
                ForEach(Array(lines.enumerated()), id: \.offset) { index, line in
                    let last = index == lines.count - 1
                    HStack(spacing: 8) {
                        if last {
                            ProgressView().controlSize(.mini).frame(width: 12)
                        } else {
                            Image(systemName: "checkmark").font(.system(size: 9, weight: .bold)).foregroundStyle(Palette.success).frame(width: 12)
                        }
                        Text(line).font(.ui(12.5)).foregroundStyle(last ? Palette.foreground : Palette.muted).lineLimit(2)
                    }
                }
                if lines.isEmpty {
                    HStack(spacing: 8) {
                        ProgressView().controlSize(.mini).frame(width: 12)
                        Text("Starting…").font(.ui(12.5)).foregroundStyle(Palette.muted)
                    }
                }
            }
            .padding(.top, 2)
        case .failed(let problem):
            ProblemRow(model: model, problem: problem, note: "No course was created.")
        }
    }
}

// MARK: - Course list

private struct CourseCard: View {
    let model: AppModel
    let course: CourseSummary

    var body: some View {
        HStack(alignment: .center, spacing: 14) {
            VStack(alignment: .leading, spacing: 6) {
                HStack(spacing: 8) {
                    Text(course.title).font(.ui(14.5, weight: .semibold)).lineLimit(1)
                    if course.provenance == .modelGenerated {
                        Tag(text: "Model-generated source", tone: .warning)
                            .help("No source was supplied, so a model wrote one. Every question is grounded in that text, not in something you chose.")
                    } else {
                        Tag(text: "Source-verified")
                            .help("Every component and rubric point quotes this source word for word.")
                    }
                }
                Text("\(course.origin) · \(course.chunks) chunk\(course.chunks == 1 ? "" : "s")")
                    .font(.mono(11))
                    .foregroundStyle(Palette.muted)
                    .lineLimit(1)
                    .truncationMode(.middle)
                HStack(spacing: 9) {
                    GeometryReader { bar in
                        ZStack(alignment: .leading) {
                            Capsule().fill(Palette.secondary)
                            Capsule().fill(Palette.success).frame(width: bar.size.width * fraction)
                        }
                    }
                    .frame(width: 92, height: 4)
                    Text(meta).font(.ui(12)).foregroundStyle(Palette.muted)
                }
            }
            Spacer(minLength: 8)
            if course.active {
                Button("Resume") { open() }.buttonStyle(PrimaryButtonStyle())
            } else {
                Button("Open") { open() }.buttonStyle(SecondaryButtonStyle())
            }
        }
        .padding(16)
        .background(Palette.card, in: RoundedRectangle(cornerRadius: Metrics.radius, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: Metrics.radius, style: .continuous)
                .strokeBorder(course.active ? Palette.primary.opacity(0.45) : Palette.border, lineWidth: 1)
        )
    }

    private func open() {
        Task { await model.select(course) }
    }

    private var fraction: CGFloat {
        course.components == 0 ? 0 : CGFloat(course.mastered) / CGFloat(course.components)
    }

    private var meta: String {
        let mastered = "\(course.mastered)/\(course.components) mastered"
        if course.placement { return "\(mastered) · placement to do" }
        let ready = course.due + course.readyNew
        if ready > 0 { return "\(mastered) · \(ready) ready" }
        if let next = course.nextDueMs {
            let now = Int64(Date().timeIntervalSince1970 * 1000)
            return "\(mastered) · next review in \(Format.span(ms: next - now))"
        }
        return mastered
    }
}
