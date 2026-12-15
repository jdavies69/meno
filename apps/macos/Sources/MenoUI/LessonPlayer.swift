#if os(macOS)
import AVKit
import MenoEngine
import SwiftUI

/// Use AVKit directly so a Mac build links AVPlayerView even on systems
/// where the SwiftUI video overlay doesn't load its superclass.
private struct MovieView: NSViewRepresentable {
    let player: AVPlayer

    func makeNSView(context: Context) -> AVPlayerView {
        let view = AVPlayerView()
        view.controlsStyle = .inline
        view.showsFullScreenToggleButton = true
        view.player = player
        return view
    }

    func updateNSView(_ view: AVPlayerView, context: Context) {
        if view.player !== player { view.player = player }
    }

    static func dismantleNSView(_ view: AVPlayerView, coordinator: ()) {
        view.player = nil
    }
}

/// The saved scene times are derived from the actual narration. Native
/// playback, chapter navigation and the course passage share the same clock.
struct LessonPlayer: View {
    let model: AppModel
    let course: CourseSummary
    let video: SavedVideo
    let url: URL
    let autoplay: Bool
    var editingNarration = false

    private enum Panel: String, CaseIterable {
        case transcript = "Transcript"
        case source = "Source"
        case ask = "Ask"
        case check = "Self-check"
    }

    @State private var player = AVPlayer()
    @State private var observer: Any?
    @State private var chapter = 0
    @State private var panel = Panel.transcript
    @State private var question = ""
    @State private var answer: String?
    @State private var error: String?
    @State private var asking: Task<Void, Never>?
    @State private var draft = ""
    @State private var revealed = false
    @State private var playbackFailed = false
    @State private var started = false

    private var scene: VideoLesson.Scene { video.lesson.scenes[chapter] }
    private var trimmed: String { question.trimmingCharacters(in: .whitespacesAndNewlines) }
    private var canAsk: Bool { !trimmed.isEmpty && trimmed.unicodeScalars.count <= 500 && asking == nil }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Color.black
                .aspectRatio(16 / 9, contentMode: .fit)
                .overlay { MovieView(player: player).accessibilityLabel(video.lesson.title) }
                .overlay {
                    if playbackFailed {
                        Text("Can’t play the saved movie. You can read the transcript or make a new version.")
                            .foregroundStyle(.white).padding().background(.black)
                    } else if !started {
                        Button {
                            started = true
                            player.play()
                        } label: {
                            ZStack(alignment: .top) {
                                LessonPoster(video: video, chapter: chapter)
                                Label("Play lesson", systemImage: "play.fill")
                                    .font(.ui(13, weight: .medium)).foregroundStyle(.white)
                                    .padding(.horizontal, 12).frame(height: 30)
                                    .background(Palette.primary, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
                                    .padding(.top, 9)
                            }
                            .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                    }
                }
                .clipShape(RoundedRectangle(cornerRadius: 10))
                .layoutPriority(1)
            HStack(spacing: 12) {
                Menu {
                    ForEach(video.lesson.scenes.indices, id: \.self) { index in
                        Button {
                            player.seek(to: CMTime(seconds: video.starts[index], preferredTimescale: 600),
                                        toleranceBefore: .zero, toleranceAfter: .zero)
                            chapter = index
                            panel = .transcript
                        } label: {
                            let label = "\(Self.timestamp(video.starts[index]))   \(video.lesson.scenes[index].title)"
                            if index == chapter { Label(label, systemImage: "checkmark") }
                            else { Text(label) }
                        }
                    }
                } label: {
                    Text("\(chapter + 1) / \(video.starts.count)   \(scene.title)")
                        .lineLimit(1).truncationMode(.tail)
                }
                .help("Jump to a scene")
                Picker("Lesson notes", selection: $panel) {
                    ForEach(Panel.allCases.filter { $0 != .ask || !model.demo }, id: \.self) { tab in
                        Text(tab.rawValue).tag(tab)
                    }
                }
                .labelsHidden().pickerStyle(.segmented).fixedSize()
            }
            ScrollView {
                VStack(alignment: .leading, spacing: 8) {
                    switch panel {
                    case .transcript:
                        Text(scene.narration).lineSpacing(4).textSelection(.enabled)
                    case .source:
                        Text(course.provenance == .source ? "From your course" : "From your course · includes AI-written material")
                            .font(.ui(12, weight: .medium)).foregroundStyle(Palette.muted)
                        Text(scene.source).font(.system(size: 15, design: .serif)).lineSpacing(4).textSelection(.enabled)
                    case .ask:
                        followUp
                    case .check:
                        selfCheck
                    }
                }
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(3)
            }
            .id(panel == .check ? "check" : "\(panel.rawValue)-\(chapter)")
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        }
        .padding(18)
        .onAppear {
            let item = AVPlayerItem(url: url)
            player.replaceCurrentItem(with: item)
            started = autoplay
            if autoplay { player.play() }
            observer = player.addPeriodicTimeObserver(forInterval: CMTime(value: 1, timescale: 5), queue: .main) { time in
                let index = video.sceneIndex(at: time.seconds)
                if index != chapter { chapter = index }
            }
        }
        .onReceive(player.publisher(for: \.currentItem).compactMap { $0 }.map { $0.publisher(for: \.status) }.switchToLatest()) {
            playbackFailed = $0 == .failed
        }
        .onReceive(player.publisher(for: \.rate)) { if $0 > 0 { started = true } }
        .onReceive(NotificationCenter.default.publisher(for: AVPlayerItem.didPlayToEndTimeNotification)) { event in
            if let item = event.object as? AVPlayerItem, item === player.currentItem { panel = .check }
        }
        .onChange(of: editingNarration) { _, editing in
            if editing { player.pause() }
        }
        .onChange(of: panel) { _, selected in
            if selected != .transcript { player.pause() }
        }
        .onChange(of: chapter) { _, _ in
            asking?.cancel()
            asking = nil
            question = ""
            error = nil
            answer = nil
        }
        .onDisappear {
            player.pause()
            if let observer { player.removeTimeObserver(observer) }
            observer = nil
            player.replaceCurrentItem(with: nil)
            asking?.cancel()
        }
    }

    private static func timestamp(_ seconds: Double) -> String {
        let total = Int(min(86400, max(0, seconds.rounded(.down))))
        return String(format: "%d:%02d", total / 60, total % 60)
    }

    @ViewBuilder private var followUp: some View {
        if model.settings.hasVideoAccount {
            HStack {
                TextField("Ask about this scene…", text: $question)
                    .textFieldStyle(.roundedBorder).onSubmit { ask() }.disabled(asking != nil)
                if asking != nil { ProgressView().controlSize(.small) }
                Button("Ask") { ask() }.buttonStyle(PrimaryButtonStyle()).disabled(!canAsk)
            }
            HStack {
                Text("Ask GPT‑6.3 Astra about this scene’s source using your ChatGPT plan.").font(.ui(12)).foregroundStyle(Palette.muted)
                Spacer()
                if trimmed.unicodeScalars.count > 400 {
                    Text("\(trimmed.unicodeScalars.count) / 500").font(.mono(12)).foregroundStyle(Palette.muted)
                }
            }
            if let answer { Text(answer).lineSpacing(3).textSelection(.enabled) }
            if let error { Text(error).foregroundStyle(Palette.destructive).textSelection(.enabled) }
        } else {
            Text("Connect a ChatGPT plan with GPT‑6.3 Astra in Settings to ask questions. The transcript and self-check work offline.")
        }
    }

    private func ask() {
        guard canAsk else { return }
        player.pause()
        error = nil
        answer = nil
        let passage = scene
        let prompt = trimmed
        asking = Task {
            defer { if !Task.isCancelled { asking = nil } }
            do {
                let response = try await model.videos.ask(course: course.id, scene: passage, question: prompt, settings: model.settings)
                if !Task.isCancelled { answer = response }
            } catch {
                if !Task.isCancelled { self.error = describe(error) }
            }
        }
    }

    private var selfCheck: some View {
        VStack(alignment: .leading, spacing: 9) {
            Text(video.lesson.question).font(.ui(14.5, weight: .medium)).textSelection(.enabled)
            TextField("Try it in your own words…", text: $draft, axis: .vertical)
                .lineLimit(1...4).textFieldStyle(.roundedBorder)
            HStack {
                Button(revealed ? "Hide answer" : "Show answer") { revealed.toggle() }
                    .buttonStyle(SecondaryButtonStyle())
                Text("Ungraded. Your answer stays here until you close the video.")
                    .font(.ui(12)).foregroundStyle(Palette.muted)
            }
            if revealed { Text(video.lesson.answer).lineSpacing(3).textSelection(.enabled) }
        }
    }
}

/// Show the complete first diagram while a newly generated video waits for
/// a click. No media decoding, duplicate poster files or extra model calls.
struct LessonPoster: View {
    let video: SavedVideo
    let chapter: Int

    var body: some View {
        Canvas { graphics, size in
            graphics.withCGContext { cg in
                cg.translateBy(x: 0, y: size.height)
                cg.scaleBy(x: 1, y: -1)
                LessonArtwork.draw(in: cg, size: size, scene: video.lesson.scenes[chapter],
                                   index: chapter, count: video.lesson.scenes.count, progress: 1, dark: video.dark == true)
            }
        }
        .accessibilityHidden(true)
    }
}
#endif
