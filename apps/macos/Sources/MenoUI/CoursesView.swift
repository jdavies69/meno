import MenoEngine
import SwiftUI
import UniformTypeIdentifiers

/// Add material, and move between the courses already built.
struct CoursesView: View {
    @Bindable var model: AppModel
    private var text: String {
        get { model.sourceText }
        nonmutating set { model.sourceText = newValue }
    }
    private var attachedFiles: [URL] {
        get { model.sourceFiles }
        nonmutating set { model.sourceFiles = newValue }
    }
    @State private var isDropTargeted = false
    @State private var pickingFiles = false
    private var materialTypes: [UTType] {
        var types: [UTType] = [.text,.pdf,.rtf]
        #if os(macOS)
        types += [.html,.rtfd]
        types += ["docx","odt","doc","webarchive"].compactMap { UTType(filenameExtension:$0) }
        #endif
        return types
    }

    private var running: Bool {
        if case .running = model.ingest { return true }
        return false
    }

    var body: some View {
        if let review = model.questionReview {
            QuestionReviewView(model:model,review:review)
        } else {
            sourceForm
        }
    }

    private var sourceForm: some View {
        VStack(alignment: .leading, spacing: 16) {
            if model.courses.isEmpty && model.archived.isEmpty {
                VStack(alignment: .leading, spacing: 5) {
                    Text("What do you want to learn?").font(.ui(20, weight: .semibold)).tracking(-0.3)
                    #if os(iOS) || MENO_PAD_CHECK
                    Text("Choose a file or paste your notes. You can also start with a topic or a link.")
                        .foregroundStyle(Palette.muted)
                        .fixedSize(horizontal: false, vertical: true)
                    #else
                    Text("Type a topic, paste a link or your notes, or drop in a file. Meno turns it into questions and brings each one back when you are about to forget it.")
                        .foregroundStyle(Palette.muted)
                        .fixedSize(horizontal: false, vertical: true)
                    #endif
                }
                .padding(.top, 28)
                .padding(.bottom, 2)
            }
            IngestBox(
                model: model,
                text: Binding(get: { text }, set: { text = $0 }),
                attachedFiles: Binding(get: { attachedFiles }, set: { attachedFiles = $0 }),
                isDropTargeted: isDropTargeted
            )
            Button { pickingFiles = true } label: {
                Label("Choose files", systemImage: "folder")
            }
            .buttonStyle(SecondaryButtonStyle())
            .disabled(running || model.submittingSource)
            .fileImporter(isPresented: $pickingFiles, allowedContentTypes: materialTypes, allowsMultipleSelection: true) { result in
                model.receiveFiles(result)
            }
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
            if !model.building && text.isEmpty && attachedFiles.isEmpty { model.addingTo = nil }
            model.addedNote = nil
        }
        .frame(maxWidth: .infinity, minHeight: model.courses.isEmpty ? 360 : nil, alignment: .top)
        .contentShape(Rectangle())
        .onDrop(of: MaterialInput.dropTypes, isTargeted: $isDropTargeted, perform: handleDrop)
    }

    private func handleDrop(_ providers: [NSItemProvider]) -> Bool {
        guard !running, !model.submittingSource else { return false }
        let revision = model.sourceRevision
        Task {
            let dropped = await MaterialInput.loadDropped(providers)
            await MainActor.run {
                guard revision == model.sourceRevision, !model.submittingSource, !running else { return }
                if !dropped.files.isEmpty { model.receiveFiles(.success(dropped.files)) }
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
                    .frame(width: Metrics.touchHeight(16), height: Metrics.touchHeight(16))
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
            if let packet = model.packet, !running { review(packet) }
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
            #if os(macOS) && !MENO_PAD_CHECK
            if new.count > old.count { focused = true }
            #endif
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
                                .frame(width: Metrics.touchHeight(14), height: Metrics.touchHeight(14))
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
                    #if os(iOS) || MENO_PAD_CHECK
                    Text("Paste notes or enter a topic…").foregroundStyle(Palette.faint).allowsHitTesting(false)
                    #else
                    AnimatedTopicPlaceholder(active: !running, showCaret: !focused)
                        .allowsHitTesting(false)
                        .accessibilityHidden(true)
                    #endif
                } else {
                    #if os(iOS) || MENO_PAD_CHECK
                    Text("Add notes (optional)").foregroundStyle(Palette.faint).allowsHitTesting(false)
                    #else
                    Text("Press Return to review, or drop more files…")
                        .font(.ui(14.5))
                        .foregroundStyle(Palette.faint)
                        .allowsHitTesting(false)
                        .accessibilityHidden(true)
                #endif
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
                #if os(iOS) || MENO_PAD_CHECK
                .accessibilityHint("Choose files, review the included text, then create a course or add material.")
                #else
                .accessibilityHint("Type a topic, paste a link or notes, or drop a file, then press Return.")
                #endif
        }
        .onChange(of: model.addingTo, initial: true) { _, to in
            if to != nil { focused = true }
        }
        .padding(.horizontal, 16)
        .padding(.top, attachedFiles.isEmpty ? 16 : 10)
        .padding(.bottom, identified == nil ? 16 : 10)
    }

    private func review(_ packet: StudyPacket) -> some View {
        Card(padding: 14) {
            VStack(alignment: .leading, spacing: 10) {
                Text("Review material").font(.headline)
                Text("\(packet.included.count) included · \(packet.words) words · \(packet.items.count - packet.included.count) skipped")
                    .font(.subheadline)
                ForEach(Array(packet.items.enumerated()), id: \.offset) { _, item in
                    HStack(alignment:.top,spacing:8) {
                        Image(systemName:item.issue == nil ? "checkmark.circle" : "minus.circle")
                            .foregroundStyle(item.issue == nil ? Palette.success : Palette.warning)
                        VStack(alignment:.leading,spacing:3) {
                            Text(item.name).font(.ui(14,weight:.medium))
                            Text(item.issue.map { "Skipped · " + $0 } ?? "Included · \(item.words) words")
                                .font(.ui(13)).foregroundStyle(Palette.muted)
                            if let detail = item.detail {
                                Text(detail).font(.ui(13)).foregroundStyle(item.partial ? Palette.warning : Palette.muted)
                            }
                        }
                    }.accessibilityElement(children:.combine)
                }
                if !packet.included.isEmpty {
                    DisclosureGroup("Check extracted text") {
                        ScrollView {
                            Text(verbatim:packet.text).textSelection(.enabled)
                                .frame(maxWidth:.infinity,alignment:.leading)
                        }.frame(height:180)
                    }
                }
                if packet.requiresPartialConsent {
                    Toggle("Use only readable PDF pages",isOn:Binding(
                        get: { model.packet?.acceptsPartial == true },
                        set: { model.acceptPartial(packet.id,$0) }))
                }
                if model.canReviewQuestions { questionButton }
                if let problem = packet.problem {
                    if !model.canReviewQuestions || packet.words >= MaterialInput.minNotesWords {
                        Text(problem).foregroundStyle(Palette.warning)
                    }
                } else if !model.structuredNotes {
                    Text("Questions use facts from the included text. Sync can include source text and filenames.")
                        .foregroundStyle(Palette.muted)
                    Button(target == nil ? "Create course" : "Add material", action:submit)
                        .buttonStyle(PrimaryButtonStyle())
                        .keyboardShortcut(.return, modifiers:.command)
                        .disabled(model.submittingSource)
                }
                Button("Read files again") {
                    model.changedSource()
                    submit()
                }.buttonStyle(SecondaryButtonStyle())
                Button("Cancel review") { model.changedSource() }.buttonStyle(SubtleButtonStyle())
            }.fixedSize(horizontal:false,vertical:true)
        }
    }

    private var questionButton: some View {
        VStack(alignment:.leading,spacing:6) {
            Button { model.reviewQuestions() } label: {
                Label("Review questions",systemImage:"list.bullet.clipboard")
            }.buttonStyle(SecondaryButtonStyle())
            Text("Use Q: and A: on adjacent lines, Term: definition, or write a question from a passage.")
                .font(.footnote).foregroundStyle(Palette.muted)
        }
    }

    private func identifiedFooter(_ material: IdentifiedMaterial) -> some View {
        VStack(alignment:.leading,spacing:8) {
            if case .topic(let note) = material {
                let remaining = MaterialInput.minNotesWords - MaterialInput.wordCount(note)
                if !model.useTopic {
                    if !model.canReviewQuestions {
                        Text("Short note · Add \(remaining) more words or choose a file. Your note will be included.")
                    }
                    if !model.settings.offlineNotes {
                        Button("Use as a topic with my tutor") { model.useTopic = true }
                            .buttonStyle(SecondaryButtonStyle())
                    }
                } else {
                    Text("Your connected tutor will write the source.")
                    Button("Keep as notes") { model.useTopic = false }.buttonStyle(SubtleButtonStyle())
                }
            } else {
                Text(material.label).font(.ui(13,weight:.medium))
            }
            if model.settings.offlineNotes {
                Text("Offline tutor · Uses simple facts in notes. Topics and links need a connection.")
                    .font(.ui(12)).foregroundStyle(Palette.muted)
            } else {
                Text("Your connected tutor receives the material when you start.").font(.ui(12))
                Button("Use offline tutor for all courses") { model.setOfflineNotes(true) }
                    .buttonStyle(SecondaryButtonStyle()).disabled(running || model.working || model.syncing)
            }
            if model.packet == nil && model.canReviewQuestions { questionButton }
            if model.packet == nil, canSubmit(material), !model.structuredNotes {
                Button(action:submit) {
                    if case .files = material { Text("Review files") }
                    else { Text(target == nil ? "Create course" : "Add material") }
                }.buttonStyle(PrimaryButtonStyle())
                    .disabled(running || model.submittingSource)
                    .keyboardShortcut(.return, modifiers:.command)
            }
        }
        .fixedSize(horizontal:false,vertical:true)
        .frame(maxWidth:.infinity,alignment:.leading)
        .padding(.horizontal,14).padding(.bottom,10)
    }

    private func canSubmit(_ material: IdentifiedMaterial) -> Bool {
        if case .topic = material { return model.useTopic && !model.settings.offlineNotes }
        if case .url = material { return !model.settings.offlineNotes }
        return true
    }

    private func symbol(for file: URL) -> String {
        if file.hasDirectoryPath { return "folder" }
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
        guard !running, let material = identified, canSubmit(material) else { return }
        let epoch = model.inputEpoch, revision = model.sourceRevision
        let approval = model.packet?.id
        Task {
            guard epoch == model.inputEpoch, revision == model.sourceRevision, identified == material else { return }
            await model.submitSource(approval:approval)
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
            ProblemRow(model: model, problem: problem, note: target == nil ? "No course was created." : "The course is unchanged.")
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
    @Environment(\.padCompact) private var compact
    @State private var renaming = false
    @State private var newTitle = ""
    @State private var confirmingDelete = false
    @State private var confirmingArchive = false

    private func requestArchive() {
        if model.drafts.contains(course.id) { confirmingArchive = true }
        else { Task { await model.archive(course:course.id) } }
    }

    var body: some View {
        let layout = compact ? AnyLayout(VStackLayout(alignment: .leading, spacing: 10)) : AnyLayout(HStackLayout(spacing: 14))
        layout {
            VStack(alignment: .leading, spacing: 6) {
                HStack(spacing: 8) {
                    Text(course.title).font(.ui(14.5, weight: .semibold)).lineLimit(compact ? nil : 1)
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
                    if !compact {
                        GeometryReader { bar in
                        ZStack(alignment: .leading) {
                            Capsule().fill(Palette.secondary)
                            Capsule().fill(Palette.success).frame(width: bar.size.width * fraction)
                        }
                    }
                        .frame(width: 92, height: 4)
                    }
                    Text(course.exam ? "Exam readiness · " + meta : meta).font(.ui(12)).foregroundStyle(Palette.muted)
                }
            }
            if !compact { Spacer(minLength: 8) }
            let actions = compact ? AnyLayout(FlowRow(spacing: 8)) : AnyLayout(HStackLayout(spacing: 8))
            actions {
            #if os(macOS) && !MENO_PAD_CHECK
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
            #if os(iOS) || MENO_PAD_CHECK
            Menu {
                Picker("Study goal", selection: Binding(get: { course.exam }, set: { value in
                    Task { await model.changeGoal(course, exam: value) }
                })) {
                    Text("Deeper understanding").tag(false)
                    Text("Exam readiness").tag(true)
                }
            } label: { Label("Goal", systemImage: "target").frame(minHeight: 44) }
            .buttonStyle(.plain).disabled(model.working)
            .accessibilityValue(course.exam ? "Exam readiness" : "Deeper understanding")
            #endif
            Menu {
                #if os(macOS) && !MENO_PAD_CHECK
                Picker("Study goal", selection: Binding(
                    get: { course.exam },
                    set: { value in Task { await model.changeGoal(course, exam: value) } }
                )) {
                    Text("Deeper understanding").tag(false)
                    Text("Exam readiness").tag(true)
                }
                .disabled(model.working)
                Divider()
                #endif
                Button("Add to this course…") { model.add(to: course) }
                    .disabled(model.building)
                Divider()
                Button("Rename…") {
                    newTitle = course.title
                    renaming = true
                }
                Button("Archive",action:requestArchive)
                Divider()
                Button("Delete…", role: .destructive) { confirmingDelete = true }
            } label: {
                Image(systemName: "ellipsis")
                    .font(.system(size: 12, weight: .semibold))
                    .foregroundStyle(Palette.muted)
                    .frame(width: Metrics.touchHeight(26), height: Metrics.touchHeight(26))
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
        }
        .alert("Rename course", isPresented: $renaming) {
            TextField("Name", text: $newTitle)
            Button("Rename") { Task { await model.rename(course: course.id, to: newTitle) } }
                .disabled(newTitle.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            Button("Cancel", role: .cancel) {}
        }
        .alert("Discard the unsent answer?",isPresented:$confirmingArchive) {
            Button("Archive and discard",role:.destructive) { Task { await model.archive(course:course.id) } }
            Button("Cancel",role:.cancel) {}
        } message: {
            Text("Archiving keeps your study history. The local draft in this course will be removed.")
        }
        .deleteConfirmation(title: course.title, isPresented: $confirmingDelete, archiveInstead: requestArchive) {
            Task { await model.delete(course: course.id) }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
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
