#if os(macOS)
import AppKit
import MenoEngine
import SwiftUI
import UniformTypeIdentifiers

struct VideoExplanationButton: View {
    let model: AppModel
    let course: CourseSummary
    let concept: KcBrief

    var body: some View {
        Button {
            model.videos.page = VideoPage(course: course, concept: concept)
        } label: {
            Label("Watch explanation", systemImage: "play.circle")
        }
        .buttonStyle(SubtleButtonStyle())
    }
}

struct VideoSheet: View {
    private struct NarrationTarget: Identifiable {
        let id = UUID()
        var video: SavedVideo?
    }
    let model: AppModel
    let page: VideoPage
    @Environment(\.dismiss) private var dismiss
    @Environment(\.colorScheme) private var colorScheme
    @State private var saved: [SavedVideo] = []
    @State private var outdated: [SavedVideo] = []
    @State private var clearOutdated = false
    @State private var playing: SavedVideo?
    @State private var autoplay = false
    @State private var loading = true
    @State private var problem: String?
    @State private var deleting: SavedVideo?
    @State private var replacing: SavedVideo?
    @State private var settingsOpen = false
    @State private var narrationTarget: NarrationTarget?

    private var studio: VideoStudio { model.videos }
    private var course: CourseSummary { page.course }
    private var connected: Bool { model.settings.hasVideoAccount }

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 10) {
                if playing != nil {
                    Button { playing = nil } label: {
                        Label("Videos", systemImage: "chevron.left")
                    }
                    .buttonStyle(SubtleButtonStyle())
                }
                Text(playing?.lesson.title ?? "Videos").font(.ui(16, weight: .semibold))
                    .lineLimit(1).truncationMode(.tail)
                Spacer()
                Button { narrationTarget = NarrationTarget(video: playing) } label: {
                    Label("Narration", systemImage: "waveform")
                }
                .buttonStyle(SubtleButtonStyle()).fixedSize()
                .disabled(studio.job != nil)
                .help(playing == nil ? "Choose a voice and pace for new videos" : "Change this video’s narration")
                if let video = playing {
                    Button { export(video) } label: { Label("Save a copy", systemImage: "square.and.arrow.down") }
                        .buttonStyle(SubtleButtonStyle()).fixedSize()
                }
                Button(studio.job != nil && playing == nil ? "Keep studying" : "Done") { dismiss() }
                    .buttonStyle(SecondaryButtonStyle()).keyboardShortcut(.cancelAction).fixedSize()
            }
            .padding(.horizontal, 18).padding(.vertical, 12)
            Hairline()
            if let problem {
                HStack {
                    Text(problem).font(.ui(12.5)).foregroundStyle(Palette.destructive).textSelection(.enabled)
                    Spacer()
                    Button("Dismiss") { self.problem = nil }
                }.padding(12)
            }
            if let video = playing, let library = studio.library(course.id) {
                LessonPlayer(model: model, course: course, video: video, url: library.movie(video.id),
                             autoplay: autoplay, editingNarration: narrationTarget != nil)
                    .id(video.id)
            } else if loading {
                ProgressView("Finding saved videos…").frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                library
            }
        }
        .frame(width: 700, height: playing == nil ? 480 : 690)
        .background(Palette.page)
        .font(.ui(14))
        .preferredColorScheme(model.settings.appearance.scheme)
        .sheet(isPresented: $settingsOpen) { SettingsView(model: model) }
        .sheet(item: $narrationTarget) { target in
            NarrationSheet(options: target.video?.narration ?? model.settings.narration, video: target.video) { options in
                if let video = target.video {
                    playing = nil
                    problem = nil
                    studio.updateNarration(video, page: page, narration: options)
                } else {
                    model.settings.narration = options
                }
            }
        }
        .task(id: studio.finished?.video.id) {
            do {
                let videos = try await studio.saved(course.id)
                guard !Task.isCancelled else { return }
                saved = videos.current
                outdated = videos.outdated
                if loading, playing == nil, let focus = page.focus, let video = saved.first(where: { $0.kind == focus }) {
                    autoplay = true
                    playing = video
                }
            } catch { problem = describe(error) }
            loading = false
        }
        .onChange(of: studio.finished?.video.id) { _, _ in
            guard let result = studio.finished, result.course == course.id else { return }
            if playing?.kind == result.video.kind || (playing == nil && (page.focus == nil || page.focus == result.video.kind)) {
                autoplay = false
                playing = result.video
            }
        }
        .confirmationDialog("Delete this video from your Mac?", isPresented: present($deleting), titleVisibility: .visible, presenting: deleting) { deleting in
            Button("Delete video", role: .destructive) {
                do {
                    try studio.library(course.id)?.remove(deleting)
                    saved.removeAll { $0.id == deleting.id }
                } catch { problem = describe(error) }
            }
        } message: { _ in Text("Your course and study history will stay as they are.") }
        .confirmationDialog("Make a new version?", isPresented: present($replacing), titleVisibility: .visible, presenting: replacing) { replacing in
            Button("Replace video") { create(replacing.kind) }
        } message: { _ in
            Text("Meno will use GPT‑6.3 Astra on your ChatGPT plan. This copy stays available until the new one is ready.")
        }
        .confirmationDialog("Remove older videos from this Mac?", isPresented: $clearOutdated, titleVisibility: .visible) {
            Button("Remove older videos", role: .destructive) {
                do {
                    for video in outdated {
                        try studio.library(course.id)?.remove(video)
                        outdated.removeAll { $0.id == video.id }
                    }
                } catch { problem = describe(error) }
            }
        } message: { Text("These videos use older course material, a previous study plan or an earlier video format.") }
    }

    private func present(_ item: Binding<SavedVideo?>) -> Binding<Bool> {
        Binding(get: { item.wrappedValue != nil }, set: { if !$0 { item.wrappedValue = nil } })
    }

    private var library: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 17) {
                Text(page.concept?.title ?? course.title).font(.ui(22, weight: .semibold)).tracking(-0.45)
                    .fixedSize(horizontal: false, vertical: true)
                if let job = studio.job {
                    Card(padding: 14) {
                        VStack(alignment: .leading, spacing: 9) {
                            HStack {
                                if studio.progress == nil { ProgressView().controlSize(.small) }
                                VStack(alignment: .leading, spacing: 4) {
                                    if job.page.course.id != course.id {
                                        Text(job.page.course.title).font(.ui(13, weight: .medium)).lineLimit(1)
                                    }
                                    Text(studio.stage).font(.ui(13))
                                }
                                Spacer()
                                if let fraction = studio.progress {
                                    Text(Format.percent(fraction)).monospacedDigit().foregroundStyle(Palette.muted)
                                }
                                Button("Cancel") { studio.cancel() }.buttonStyle(SecondaryButtonStyle())
                            }
                            if let fraction = studio.progress { ProgressView(value: fraction) }
                            Text("You can keep studying while Meno makes the video.").font(.ui(12)).foregroundStyle(Palette.muted)
                        }
                    }
                } else if let failure = studio.failure, failure.course == course.id {
                    Text(failure.message).font(.ui(13)).foregroundStyle(Palette.destructive)
                        .fixedSize(horizontal: false, vertical: true).textSelection(.enabled)
                }
                if page.focus == nil && (course.placement || answering) {
                    Label("Videos may reveal answers. Try the current questions from memory first.", systemImage: "lightbulb")
                        .foregroundStyle(Palette.warning).font(.ui(12.5))
                }
                Card(padding: 0) {
                    VStack(spacing: 0) {
                        if let focus = page.focus {
                            row(focus, title: "Video explanation", detail: "A short worked example based on this concept and your practice so far.", symbol: "play.circle")
                        } else {
                            row(.overview, title: "Course overview", detail: "See how the main ideas fit together in a narrated lesson.", symbol: "rectangle.stack")
                            Hairline()
                            row(.review, title: course.exam ? "Exam review" : "Personalized review",
                                detail: course.started ? "Revisit difficult concepts and common mistakes from your practice." : "Start with key concepts. As you study, new reviews adapt to your progress.",
                                symbol: "arrow.triangle.2.circlepath")
                        }
                    }
                }
                if page.focus == nil {
                    let concepts = saved.filter { $0.kind.kc != nil }
                    if concepts.isEmpty {
                        Text("For a single concept, choose Watch explanation in the Skill Map or beside a source during study.")
                            .foregroundStyle(Palette.muted).font(.ui(13)).fixedSize(horizontal: false, vertical: true)
                    } else {
                        Text("Concept videos").font(.ui(14, weight: .semibold))
                        Card(padding: 0) {
                            VStack(spacing: 0) {
                                ForEach(concepts) { video in
                                    if video.id != concepts.first?.id { Hairline() }
                                    row(video.kind, title: video.lesson.title, detail: "", symbol: "play.circle")
                                }
                            }
                        }
                    }
                }
                connection
                if !outdated.isEmpty && page.focus == nil {
                    Button("Remove older videos (\(outdated.count))…") { clearOutdated = true }
                        .disabled(studio.job != nil).buttonStyle(.link).font(.ui(12))
                }
            }
            .padding(22)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
    }

    private var answering: Bool {
        guard model.active?.id == course.id else { return false }
        switch model.phase {
        case .step(.probe), .step(.placement): return true
        default: return false
        }
    }

    private func row(_ kind: VideoKind, title: String, detail: String, symbol: String) -> some View {
        let existing = saved.first { $0.kind == kind }
        return HStack(spacing: 14) {
            if let existing {
                LessonPoster(video: existing, chapter: 0).frame(width: 96, height: 54).clipShape(RoundedRectangle(cornerRadius: 5))
            } else {
                Image(systemName: symbol).font(.system(size: 20, weight: .medium)).foregroundStyle(Palette.primary)
                    .frame(width: 28)
            }
            VStack(alignment: .leading, spacing: 5) {
                Text(title).font(.ui(14.5, weight: .semibold)).lineLimit(2)
                if let existing {
                    Text("\(HostedModel.astra.title) · \(existing.created.formatted(date: .abbreviated, time: .shortened)) · \(existing.starts.count) scenes")
                        .font(.ui(12)).foregroundStyle(Palette.muted)
                } else {
                    Text(detail).font(.ui(12.5)).lineSpacing(2).foregroundStyle(Palette.muted)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            Spacer()
            if let existing {
                Button { autoplay = true; playing = existing } label: { Label("Play", systemImage: "play.fill") }
                    .buttonStyle(PrimaryButtonStyle()).fixedSize()
                Menu {
                    Button("Change narration…") { narrationTarget = NarrationTarget(video: existing) }
                        .disabled(studio.job != nil)
                    Button("Make a new version…") { replacing = existing }.disabled(!connected || studio.job != nil)
                    Button("Save a copy…") { export(existing) }
                    Divider()
                    Button("Delete video…", role: .destructive) { deleting = existing }.disabled(studio.job != nil)
                } label: { Image(systemName: "ellipsis").frame(width: 24, height: 24).contentShape(Rectangle()) }
                    .menuStyle(.button).buttonStyle(.plain).menuIndicator(.hidden).fixedSize()
                    .accessibilityLabel("More for \(title)")
            } else {
                Button("Create video") { create(kind) }
                    .buttonStyle(PrimaryButtonStyle()).fixedSize()
                    .disabled(!connected || studio.job != nil)
                    .accessibilityLabel("Create video for \(title)")
            }
        }
        .padding(16)
    }

    @ViewBuilder private var connection: some View {
        VStack(alignment: .leading, spacing: 7) {
            if model.demo {
                Text("Videos require GPT‑6.3 Astra on your ChatGPT plan. Open Meno outside the offline demo to connect.")
            } else if connected {
                HStack {
                    Text("GPT‑6.3 Astra · ChatGPT plan").fontWeight(.medium)
                    Link("Manage usage", destination: URL(string: "https://chatgpt.com/settings/usage")!)
                }
                Text("Meno sends selected passages and study cues only to GPT‑6.3 Astra. Your Mac narrates the lesson and saves it in Meno’s current appearance.")
            } else {
                Text("Connect a ChatGPT plan with GPT‑6.3 Astra to create videos. Saved videos play offline.")
                Button("Open Settings") { settingsOpen = true }.buttonStyle(SecondaryButtonStyle())
            }
        }
        .font(.ui(12)).foregroundStyle(Palette.muted).lineSpacing(2)
        .fixedSize(horizontal: false, vertical: true)
    }

    private func create(_ kind: VideoKind) {
        problem = nil
        studio.create(kind, page: page, settings: model.settings, dark: colorScheme == .dark)
    }

    private func export(_ video: SavedVideo) {
        guard let url = studio.library(course.id)?.movie(video.id) else { return }
        let panel = NSSavePanel()
        panel.allowedContentTypes = [.mpeg4Movie]
        let name = video.lesson.title.replacingOccurrences(of: "/", with: "-").replacingOccurrences(of: ":", with: "-")
        panel.nameFieldStringValue = name + ".mp4"
        guard panel.runModal() == .OK, let destination = panel.url else { return }
        do { try Data(contentsOf: url, options: .mappedIfSafe).write(to: destination, options: .atomic) }
        catch { problem = describe(error) }
    }
}
#endif
