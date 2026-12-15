import MenoEngine
import SwiftUI
import UniformTypeIdentifiers

/// Add material, and move between the courses already built.
struct CoursesView: View {
    @Bindable var model: AppModel
    @State private var text = ""
    @State private var attachedFiles: [URL] = []
    @State private var isDropTargeted = false
    @State private var pickingFiles = false

    private var running: Bool {
        if case .running = model.ingest { return true }
        return false
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            if model.courses.isEmpty && model.archived.isEmpty {
                VStack(alignment: .leading, spacing: 5) {
                    Text("What do you want to learn?").font(.ui(20, weight: .semibold)).tracking(-0.3)
                    Text("Type a topic, paste a link or your notes, or drop in a file. Meno turns it into questions and brings each one back when you are about to forget it.")
                        .foregroundStyle(Palette.muted)
                        .fixedSize(horizontal: false, vertical: true)
                }
                .padding(.top, 28)
                .padding(.bottom, 2)
            }
            IngestBox(
                model: model,
                text: $text,
                attachedFiles: $attachedFiles,
                isDropTargeted: isDropTargeted
            )
            #if os(iOS) || MENO_PAD_CHECK
            Button { pickingFiles = true } label: {
                Label("Choose files", systemImage: "folder")
            }
            .disabled(running)
            .fileImporter(isPresented: $pickingFiles, allowedContentTypes: [.text, .pdf, .rtf], allowsMultipleSelection: true) { result in
                do {
                    for url in try result.get() where !attachedFiles.contains(url) { attachedFiles.append(url) }
                } catch {
                    model.courseProblem = AppModel.Problem(error)
                }
            }
            #endif
            if let syllabus = model.syllabus {
                SyllabusPicker(model: model, syllabus: syllabus)
            }
            if let note = model.addedNote {
                HStack(spacing: 7) {
                    Image(systemName: "checkmark").font(.system(size: 10, weight: .bold)).foregroundStyle(Palette.success)
                    Text(note).font(.ui(12.5)).foregroundStyle(Palette.muted)
                }
                .padding(.horizontal, 2)
            }
            if let problem = model.courseProblem {
                ProblemRow(model: model, problem: problem)
            }
            if !model.courses.isEmpty {
                VStack(spacing: 10) {
                    ForEach(model.courses, id: \.id) { course in
                        CourseCard(model: model, course: course)
                    }
                }
            }
            if !model.understood.isEmpty {
                UnderstoodConcepts(concepts: model.understood)
            }
            if !model.archived.isEmpty {
                ArchivedCourses(model: model)
            }
        }
        .onAppear {
            model.built = nil
            model.builtAdded = nil
        }
        .onDisappear {
            // Coming back for something else starts from a new course.
            if !model.building { model.addingTo = nil }
            model.addedNote = nil
        }
        .frame(maxWidth: .infinity, minHeight: model.courses.isEmpty ? 360 : nil, alignment: .top)
        .contentShape(Rectangle())
        .onDrop(of: MaterialInput.dropTypes, isTargeted: $isDropTargeted, perform: handleDrop)
    }

    private func handleDrop(_ providers: [NSItemProvider]) -> Bool {
        guard !running else { return false }
        Task {
            let dropped = await MaterialInput.loadDropped(providers)
            await MainActor.run {
                if !dropped.files.isEmpty {
                    for url in dropped.files where !attachedFiles.contains(url) {
                        attachedFiles.append(url)
                    }
                }
                if !dropped.urls.isEmpty {
                    let joined = dropped.urls.joined(separator: "\n")
                    text = text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                        ? joined
                        : "\(text)\n\(joined)"
                }
                if !dropped.texts.isEmpty {
                    let joined = dropped.texts.joined(separator: "\n\n")
                    text = text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                        ? joined
                        : "\(text)\n\n\(joined)"
                }
            }
        }
        return true
    }
}

// MARK: - Ingest

private struct IngestBox: View {
    @Bindable var model: AppModel
    @Binding var text: String
    @Binding var attachedFiles: [URL]
    let isDropTargeted: Bool
    @FocusState private var focused: Bool

    private var running: Bool {
        if case .running = model.ingest { return true }
        return false
    }

    private var identified: IdentifiedMaterial? {
        MaterialInput.identify(text: text, files: attachedFiles)
    }

    /// The course this box adds to, when it is not making a new one.
    private var target: CourseSummary? {
        model.addingTo.flatMap { id in model.courses.first { $0.id == id } }
    }

    private func targetRow(_ course: CourseSummary) -> some View {
        HStack(spacing: 6) {
            Text("Adding to \(course.title)")
                .font(.ui(12, weight: .medium))
                .foregroundStyle(Palette.muted)
                .lineLimit(1)
                .truncationMode(.tail)
            Button {
                model.addingTo = nil
            } label: {
                Image(systemName: "xmark")
                    .font(.system(size: 8.5, weight: .bold))
                    .foregroundStyle(Palette.muted)
                    .frame(width: 16, height: 16)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .disabled(running)
            .help("Make a new course instead")
            .accessibilityLabel("Make a new course instead")
            Spacer(minLength: 0)
        }
        .padding(.horizontal, 16)
        .padding(.top, 12)
        .padding(.bottom, -6)
    }

    private var borderColor: Color {
        if isDropTargeted { return Palette.primary }
        if focused { return Palette.primary.opacity(0.55) }
        return Palette.border
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            inputSurface
            if let status = model.modelStatus, !status.ready, let problem = status.problem {
                ProblemRow(model: model, problem: .init(message: problem, needsSettings: true))
            }
            progress
        }
    }

    private var inputSurface: some View {
        VStack(alignment: .leading, spacing: 0) {
            if let target {
                targetRow(target)
            }
            if !attachedFiles.isEmpty {
                fileChips
            }
            editorArea
            if let identified {
                identifiedFooter(identified)
                    .transition(.opacity)
            }
        }
        .background {
            let shape = RoundedRectangle(cornerRadius: Metrics.radius, style: .continuous)
            shape.fill(Palette.card)
                .overlay {
                    if isDropTargeted {
                        shape.fill(Palette.primary.opacity(0.05))
                    }
                }
        }
        .overlay(
            RoundedRectangle(cornerRadius: Metrics.radius, style: .continuous)
                .strokeBorder(borderColor, lineWidth: isDropTargeted ? 1.5 : 1)
        )
        .contentShape(RoundedRectangle(cornerRadius: Metrics.radius, style: .continuous))
        .onTapGesture {
            if !running { focused = true }
        }
        .onChange(of: text) { _, _ in clearFailure() }
        .onChange(of: attachedFiles) { old, new in
            clearFailure()
            if new.count > old.count { focused = true }
        }
        .animation(.easeOut(duration: 0.14), value: isDropTargeted)
        .animation(.easeOut(duration: 0.14), value: identified != nil)
    }

    private var fileChips: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 6) {
                ForEach(attachedFiles, id: \.self) { file in
                    HStack(spacing: 5) {
                        Image(systemName: symbol(for: file))
                            .font(.system(size: 11, weight: .medium))
                            .foregroundStyle(Palette.muted)
                        Text(file.lastPathComponent)
                            .font(.ui(12, weight: .medium))
                            .lineLimit(1)
                            .truncationMode(.middle)
                        Button {
                            attachedFiles.removeAll { $0 == file }
                        } label: {
                            Image(systemName: "xmark")
                                .font(.system(size: 9, weight: .bold))
                                .foregroundStyle(Palette.muted)
                                .frame(width: 14, height: 14)
                                .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                        .disabled(running)
                        .accessibilityLabel("Remove \(file.lastPathComponent)")
                    }
                    .padding(.leading, 8)
                    .padding(.trailing, 5)
                    .padding(.vertical, 5)
                    .background(Palette.secondary, in: RoundedRectangle(cornerRadius: 7, style: .continuous))
                }
            }
            .padding(.horizontal, 14)
            .padding(.top, 12)
        }
    }

    private var editorArea: some View {
        ZStack(alignment: .topLeading) {
            if text.isEmpty {
                if isDropTargeted {
                    Text("Drop files, links, or notes…")
                        .font(.ui(14.5))
                        .foregroundStyle(Palette.primary)
                        .allowsHitTesting(false)
                        .accessibilityHidden(true)
                } else if attachedFiles.isEmpty, target != nil {
                    Text("Add notes, a link or a file, or say what else it should cover…")
                        .font(.ui(14.5))
                        .foregroundStyle(Palette.faint)
                        .allowsHitTesting(false)
                        .accessibilityHidden(true)
                } else if attachedFiles.isEmpty {
                    AnimatedTopicPlaceholder(active: !running, showCaret: !focused)
                        .allowsHitTesting(false)
                        .accessibilityHidden(true)
                } else {
                    Text("Press Return to start, or drop more files…")
                        .font(.ui(14.5))
                        .foregroundStyle(Palette.faint)
                        .allowsHitTesting(false)
                        .accessibilityHidden(true)
                }
            }
            TextField("", text: $text, axis: .vertical)
                .textFieldStyle(.plain)
                .font(.ui(14.5))
                .lineLimit(1...10)
                .focused($focused)
                .onSubmit(submit)
                .disabled(running)
                .accessibilityLabel(target.map { "Add to \($0.title)" } ?? "Add study material")
                .accessibilityHint("Type a topic, paste a link or notes, or drop a file, then press Return.")
        }
        .onChange(of: model.addingTo, initial: true) { _, to in
            if to != nil { focused = true }
        }
        .padding(.horizontal, 16)
        .padding(.top, attachedFiles.isEmpty ? 16 : 10)
        .padding(.bottom, identified == nil ? 16 : 10)
    }

    private func identifiedFooter(_ material: IdentifiedMaterial) -> some View {
        HStack(spacing: 8) {
            HStack(spacing: 5) {
                Image(systemName: material.symbol)
                    .font(.system(size: 11, weight: .medium))
                Text(material.label)
                    .font(.ui(11.5))
                    .lineLimit(1)
                    .truncationMode(.middle)
            }
            .foregroundStyle(Palette.muted)
            Spacer(minLength: 8)
            Button(action: submit) {
                Image(systemName: "arrow.up")
                    .font(.system(size: 11, weight: .semibold))
                    .foregroundStyle(.white)
                    .frame(width: 24, height: 24)
                    .background(Palette.primary.opacity(running ? 0.4 : 1), in: Circle())
                    .contentShape(Circle())
            }
            .buttonStyle(.plain)
            .disabled(running)
            .help("Start (Return)")
            .accessibilityLabel("Start")
        }
        .padding(.horizontal, 14)
        .padding(.bottom, 10)
    }

    private func symbol(for file: URL) -> String {
        var isDir: ObjCBool = false
        if FileManager.default.fileExists(atPath: file.path, isDirectory: &isDir),
           isDir.boolValue,
           file.pathExtension.lowercased() != "rtfd" {
            return "folder"
        }
        switch file.pathExtension.lowercased() {
        case "pdf": return "doc.richtext"
        default: return "doc.text"
        }
    }

    private func clearFailure() {
        if case .failed = model.ingest {
            model.ingest = .idle
        }
    }

    private func submit() {
        guard !running, let material = identified else { return }
        Task {
            // A topic split into parts has been taken up too: the parts are on screen.
            if await model.addMaterial(material) || model.syllabus?.topic == text.trimmingCharacters(in: .whitespacesAndNewlines) {
                text = ""
                attachedFiles = []
            }
        }
    }

    @ViewBuilder
    private var progress: some View {
        switch model.ingest {
        case .idle:
            EmptyView()
        case .running(let lines):
            Card(padding: 14) {
                HStack(alignment: .top, spacing: 12) {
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
                    if model.active != nil {
                        Text("This can take a few minutes. You can keep studying while it builds.")
                            .font(.ui(12))
                            .foregroundStyle(Palette.faint)
                            .padding(.top, 2)
                            .padding(.leading, 20)
                    }
                }
                Spacer(minLength: 8)
                Button("Cancel") { model.cancelIngest() }
                    .buttonStyle(SubtleButtonStyle())
                    .help("Stop building this course. Nothing is saved.")
                }
            }
        case .failed(let problem):
            ProblemRow(model: model, problem: problem, note: "No course was created.")
        }
    }
}

/// Cycles through popular study prompts with a quiet typewriter animation.
private struct AnimatedTopicPlaceholder: View {
    let active: Bool
    let showCaret: Bool

    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var index = 0
    @State private var visibleCount = AnimatedTopicPlaceholder.topics[0].count
    @State private var textOpacity: Double = 1
    @State private var caretOn = true

    static let topics = [
        "How does an LLM work...",
        "I am studying for my final exam, here are all of my notes...",
        "I need to pass the LSAT...",
        "Explain how options pricing works...",
        "Teach me organic chemistry reaction mechanisms...",
    ]

    private var displayedText: String {
        let prompt = Self.topics[index]
        if reduceMotion { return prompt }
        return String(prompt.prefix(visibleCount))
    }

    var body: some View {
        HStack(spacing: 1.5) {
            Text(displayedText)
                .font(.ui(14.5))
                .foregroundStyle(Palette.faint)
                .lineLimit(1)
                .truncationMode(.tail)
            if showCaret && !reduceMotion && active {
                RoundedRectangle(cornerRadius: 0.75)
                    .fill(Palette.faint.opacity(caretOn ? 0.65 : 0.12))
                    .frame(width: 1.5, height: 15)
                    .animation(.easeInOut(duration: 0.25), value: caretOn)
            }
        }
        .opacity(textOpacity)
        .task(id: active) {
            guard active else { return }
            await animatePrompts()
        }
        .task(id: active && showCaret && !reduceMotion) {
            guard active && showCaret && !reduceMotion else { return }
            while !Task.isCancelled {
                try? await Task.sleep(for: .milliseconds(560))
                guard !Task.isCancelled else { break }
                caretOn.toggle()
            }
        }
    }

    @MainActor
    private func animatePrompts() async {
        // Hold the opening prompt so the box is immediately legible on arrival.
        try? await Task.sleep(for: .milliseconds(reduceMotion ? 3200 : 2200))
        while !Task.isCancelled {
            withAnimation(.easeOut(duration: 0.22)) {
                textOpacity = 0
            }
            try? await Task.sleep(for: .milliseconds(240))
            guard !Task.isCancelled else { break }

            index = (index + 1) % Self.topics.count
            let prompt = Self.topics[index]

            if reduceMotion {
                visibleCount = prompt.count
                withAnimation(.easeIn(duration: 0.22)) {
                    textOpacity = 1
                }
                try? await Task.sleep(for: .milliseconds(3400))
                continue
            }

            visibleCount = 0
            textOpacity = 1
            try? await Task.sleep(for: .milliseconds(120))
            guard !Task.isCancelled else { break }

            for (offset, char) in prompt.enumerated() {
                guard !Task.isCancelled else { break }
                visibleCount = offset + 1
                let pause = (char == "," || char == ".") ? 75 : 36
                try? await Task.sleep(for: .milliseconds(pause))
            }
            guard !Task.isCancelled else { break }
            try? await Task.sleep(for: .milliseconds(2300))
        }
    }
}

// MARK: - Syllabus

/// A subject too big for one course, as parts to start from one at a time.
private struct SyllabusPicker: View {
    let model: AppModel
    let syllabus: AppModel.Syllabus

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(alignment: .top, spacing: 12) {
                VStack(alignment: .leading, spacing: 3) {
                    Text("That is a lot for one course").font(.ui(14.5, weight: .semibold))
                    Text("Pick a part of “\(syllabus.topic)” to start with. You can come back for the others.")
                        .font(.ui(12.5))
                        .foregroundStyle(Palette.muted)
                        .fixedSize(horizontal: false, vertical: true)
                }
                Spacer(minLength: 8)
                Button {
                    model.syllabus = nil
                } label: {
                    Image(systemName: "xmark")
                        .font(.system(size: 10, weight: .semibold))
                        .foregroundStyle(Palette.muted)
                        .frame(width: 22, height: 22)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .help("Dismiss")
                .accessibilityLabel("Dismiss these parts")
            }
            .padding(16)

            ForEach(Array(syllabus.modules.enumerated()), id: \.offset) { _, module in
                Hairline()
                HStack(alignment: .center, spacing: 12) {
                    VStack(alignment: .leading, spacing: 3) {
                        Text(module.title).font(.ui(13.5, weight: .medium))
                        Text(module.covers)
                            .font(.ui(12))
                            .foregroundStyle(Palette.muted)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                    Spacer(minLength: 8)
                    if model.started(module) {
                        Text("Added").font(.ui(12)).foregroundStyle(Palette.muted)
                    } else {
                        Button("Start") { Task { await model.addCourse(.topic(topic: module.topic)) } }
                            .buttonStyle(SecondaryButtonStyle())
                            .disabled(model.building)
                    }
                }
                .padding(.horizontal, 16)
                .padding(.vertical, 11)
            }

            Hairline()
            Button("Cover the whole subject briefly instead") {
                let topic = syllabus.topic
                Task {
                    if await model.addCourse(.topic(topic: topic)) { model.syllabus = nil }
                }
            }
            .buttonStyle(SubtleButtonStyle())
            .disabled(model.building)
            .padding(.horizontal, 8)
            .padding(.vertical, 8)
        }
        .background(Palette.card, in: RoundedRectangle(cornerRadius: Metrics.radius, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: Metrics.radius, style: .continuous).strokeBorder(Palette.border, lineWidth: 1))
    }
}

// MARK: - Course list

private struct CourseCard: View {
    let model: AppModel
    let course: CourseSummary
    @State private var renaming = false
    @State private var newTitle = ""
    @State private var confirmingDelete = false

    var body: some View {
        HStack(alignment: .center, spacing: 14) {
            VStack(alignment: .leading, spacing: 6) {
                HStack(spacing: 8) {
                    Text(course.title).font(.ui(14.5, weight: .semibold)).lineLimit(1)
                    if course.provenance == .modelGenerated {
                        Tag(text: "AI-written source", tone: .warning)
                            .help("You gave a topic rather than a source, so a model wrote one. Every question rests on that text, not on something you chose.")
                    }
                    if course.provenance == .mixed {
                        Tag(text: "Part AI-written", tone: .warning)
                            .help("Some of this course rests on material you gave, and some on text a model wrote to cover what you asked for.")
                    }
                }
                Text(course.origin)
                    .font(.ui(12))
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
                    Text(course.exam ? "Exam readiness · " + meta : meta).font(.ui(12)).foregroundStyle(Palette.muted)
                }
            }
            Spacer(minLength: 8)
            #if os(macOS)
            Button {
                model.videos.page = VideoPage(course: course)
            } label: {
                Label("Videos", systemImage: "play.rectangle")
            }
            .buttonStyle(SubtleButtonStyle())
            .fixedSize()
            .accessibilityLabel("Videos for \(course.title)")
            #endif
            if course.active {
                Button("Resume") { open() }.buttonStyle(PrimaryButtonStyle())
            } else {
                Button("Open") { open() }.buttonStyle(SecondaryButtonStyle())
            }
            Menu {
                Picker("Study goal", selection: Binding(
                    get: { course.exam },
                    set: { value in Task { await model.changeGoal(course, exam: value) } }
                )) {
                    Text("Deeper understanding").tag(false)
                    Text("Exam readiness").tag(true)
                }
                .disabled(model.working)
                Divider()
                Button("Add to this course…") { model.add(to: course) }
                    .disabled(model.building)
                Divider()
                Button("Rename…") {
                    newTitle = course.title
                    renaming = true
                }
                Button("Archive") { Task { await model.archive(course: course.id) } }
                Divider()
                Button("Delete…", role: .destructive) { confirmingDelete = true }
            } label: {
                Image(systemName: "ellipsis")
                    .font(.system(size: 12, weight: .semibold))
                    .foregroundStyle(Palette.muted)
                    .frame(width: 26, height: 26)
                    .contentShape(Rectangle())
            }
            #if os(macOS)
            .menuStyle(.button)
            #endif
            .buttonStyle(.plain)
            .menuIndicator(.hidden)
            .fixedSize()
            .help("Change study goal, add to, rename, archive or delete")
            .accessibilityLabel("More for \(course.title)")
        }
        .alert("Rename course", isPresented: $renaming) {
            TextField("Name", text: $newTitle)
            Button("Rename") { Task { await model.rename(course: course.id, to: newTitle) } }
                .disabled(newTitle.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            Button("Cancel", role: .cancel) {}
        }
        .deleteConfirmation(title: course.title, isPresented: $confirmingDelete, archiveInstead: { Task { await model.archive(course: course.id) } }) {
            Task { await model.delete(course: course.id) }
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
        let mastered = "\(course.mastered) of \(course.components) mastered"
        // Said only when something has been set aside.
        let aside = course.setAside > 0 ? " · \(course.setAside) set aside" : ""
        if course.placement { return "\(mastered) · placement to do\(aside)" }
        let ready = course.due + course.readyNew
        if ready > 0 { return "\(mastered) · \(ready) ready\(aside)" }
        if let next = course.nextDueMs {
            let now = Int64(Date().timeIntervalSince1970 * 1000)
            return "\(mastered) · next review in \(Format.span(ms: next - now))\(aside)"
        }
        return mastered + aside
    }
}

// MARK: - What you understand

/// Every concept shown to be understood, whichever course it was learned in.
/// A new course starts from these. Collapsed until asked for.
private struct UnderstoodConcepts: View {
    let concepts: [UnderstoodView]
    @State private var shown = false

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            Button {
                shown.toggle()
            } label: {
                HStack(spacing: 5) {
                    Image(systemName: shown ? "chevron.down" : "chevron.right")
                        .font(.system(size: 9, weight: .semibold))
                        .frame(width: 10)
                    Text("What you understand (\(concepts.count))").font(.ui(12.5, weight: .medium))
                }
                .foregroundStyle(Palette.muted)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityHint(shown ? "Hide the concepts you understand" : "Show the concepts you understand")

            if shown {
                Text("Concepts you have been tested on and can do independently, across all your courses. A new course starts from these, and still checks them.")
                    .font(.ui(12.5))
                    .foregroundStyle(Palette.muted)
                    .fixedSize(horizontal: false, vertical: true)
                VStack(spacing: 0) {
                    ForEach(Array(concepts.enumerated()), id: \.offset) { index, concept in
                        if index > 0 { Hairline() }
                        VStack(alignment: .leading, spacing: 3) {
                            HStack(alignment: .firstTextBaseline, spacing: 8) {
                                Text(concept.title).font(.ui(13.5, weight: .medium)).lineLimit(1)
                                Spacer(minLength: 8)
                                Text(concept.archived ? "\(concept.courseTitle) (archived)" : concept.courseTitle)
                                    .font(.ui(12))
                                    .foregroundStyle(Palette.faint)
                                    .lineLimit(1)
                                    .truncationMode(.middle)
                            }
                            Text(concept.statement)
                                .font(.ui(12.5))
                                .foregroundStyle(Palette.muted)
                                .fixedSize(horizontal: false, vertical: true)
                                .textSelection(.enabled)
                        }
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(.horizontal, 16)
                        .padding(.vertical, 11)
                    }
                }
                .background(Palette.card, in: RoundedRectangle(cornerRadius: Metrics.radius, style: .continuous))
                .overlay(RoundedRectangle(cornerRadius: Metrics.radius, style: .continuous).strokeBorder(Palette.border, lineWidth: 1))
            }
        }
        .padding(.top, 6)
    }
}

// MARK: - Archived courses

/// Courses put away. Collapsed until asked for: they are out of the way on purpose.
private struct ArchivedCourses: View {
    let model: AppModel
    @State private var shown = false
    @State private var deleting: ArchivedCourse?

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            Button {
                shown.toggle()
            } label: {
                HStack(spacing: 5) {
                    Image(systemName: shown ? "chevron.down" : "chevron.right")
                        .font(.system(size: 9, weight: .semibold))
                        .frame(width: 10)
                    Text("Archived (\(model.archived.count))").font(.ui(12.5, weight: .medium))
                }
                .foregroundStyle(Palette.muted)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityHint(shown ? "Hide archived courses" : "Show archived courses")

            if shown {
                VStack(spacing: 0) {
                    ForEach(Array(model.archived.enumerated()), id: \.element.id) { index, course in
                        if index > 0 { Hairline() }
                        HStack(spacing: 12) {
                            VStack(alignment: .leading, spacing: 3) {
                                Text(course.title).font(.ui(13.5, weight: .medium)).lineLimit(1)
                                Text(course.origin).font(.ui(12)).foregroundStyle(Palette.muted).lineLimit(1).truncationMode(.middle)
                            }
                            Spacer(minLength: 8)
                            Button("Restore") { Task { await model.restore(course: course.id) } }
                                .buttonStyle(SecondaryButtonStyle())
                            Button("Delete…") { deleting = course }
                                .buttonStyle(SubtleButtonStyle())
                        }
                        .padding(.horizontal, 16)
                        .padding(.vertical, 11)
                    }
                }
                .background(Palette.card, in: RoundedRectangle(cornerRadius: Metrics.radius, style: .continuous))
                .overlay(RoundedRectangle(cornerRadius: Metrics.radius, style: .continuous).strokeBorder(Palette.border, lineWidth: 1))
            }
        }
        .padding(.top, 6)
        .deleteConfirmation(
            title: deleting?.title ?? "",
            isPresented: Binding(get: { deleting != nil }, set: { if !$0 { deleting = nil } }),
            archiveInstead: nil
        ) {
            if let id = deleting?.id { Task { await model.delete(course: id) } }
        }
    }
}

private extension View {
    /// Deleting cannot be undone, so it is always asked about, and archiving
    /// is offered where it has not been done already.
    func deleteConfirmation(title: String, isPresented: Binding<Bool>, archiveInstead: (() -> Void)?, delete: @escaping () -> Void) -> some View {
        confirmationDialog("Delete “\(title)”?", isPresented: isPresented, titleVisibility: .visible) {
            Button("Delete course", role: .destructive, action: delete)
            if let archiveInstead {
                Button("Archive instead", action: archiveInstead)
            }
            Button("Cancel", role: .cancel) {}
        } message: {
            #if os(macOS)
            Text("This removes the course and its videos from this Mac. Deletion travels on the next sync. Earlier synced course versions remain recoverable in Settings.")
            #else
            Text("Unsynced courses are permanently removed. For synced courses, deletion travels on the next sync and earlier versions remain recoverable in Settings.")
            #endif
        }
    }
}
