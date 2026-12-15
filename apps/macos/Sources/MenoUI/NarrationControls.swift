#if os(macOS)
import AVFoundation
import NaturalLanguage
import SwiftUI

/// Use the movie renderer even for a short audition. A voice which can
/// speak live may not be able to produce audio for a recording.
@MainActor @Observable
final class NarrationPreview {
    private(set) var active = false
    private(set) var error: String?
    @ObservationIgnored private var task: Task<Void, Never>?
    @ObservationIgnored private var player: AVAudioPlayer?

    func stop() {
        task?.cancel()
        task = nil
        player?.stop()
        player = nil
        active = false
        error = nil
    }

    func play(_ text: String, options: NarrationOptions) {
        stop()
        active = true
        task = Task {
            do {
                let audio = try await LessonSpeech.preview(text, options: options)
                try Task.checkCancellation()
                let sound = try AVAudioPlayer(data: audio)
                guard sound.play() else { throw VideoError("Couldn’t play the preview. Check your audio output.") }
                player = sound
                try await Task.sleep(for: .seconds(sound.duration + 0.1))
                try Task.checkCancellation()
                stop()
            } catch {
                guard !Task.isCancelled else { return }
                stop()
                self.error = describe(error)
            }
        }
    }
}

struct NarrationControls: View {
    @Binding var options: NarrationOptions
    var lesson: VideoLesson?
    @State private var voices: [LessonVoice] = []
    @State private var lessonLanguage: String?
    @State private var preview = NarrationPreview()
    @State private var openFailed = false

    private var choice: LessonVoice? { voices.first { $0.matches(options.voiceID) } }
    private var unavailable: Bool { !options.voiceID.isEmpty && choice == nil }
    private var language: String { lessonLanguage ?? choice?.language ?? AVSpeechSynthesisVoice.currentLanguageCode() }
    private var sample: String {
        guard let opening = lesson?.scenes.first?.narration else { return LessonVoices.sample(for: language) }
        let lines = LessonSpeech.phrases(opening).prefix(2).map(\.text)
        return lines.joined(separator: " ").count <= 180 ? lines.joined(separator: " ") : lines.first ?? opening
    }
    private var automatic: LessonVoice? {
        LessonVoices.select(from: voices, language: language, systemID: AVSpeechSynthesisVoice(language: language)?.identifier)
    }
    private var selected: Binding<String> {
        Binding(get: { choice?.id ?? options.voiceID }, set: { options = NarrationOptions(voiceID: $0, pace: options.pace) })
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 11) {
            HStack(spacing: 10) {
                Text("Voice").frame(width: 58, alignment: .leading).foregroundStyle(Palette.muted)
                Picker("Narrator", selection: selected) {
                    Text("Automatic").tag("")
                    if unavailable { Text("Unavailable · Using Automatic").tag(options.voiceID) }
                    Divider()
                    ForEach(voices) { voice in Text(voice.title).tag(voice.id) }
                }
                .labelsHidden().frame(maxWidth: .infinity, alignment: .leading)
                Button {
                    if preview.active { preview.stop() }
                    else {
                        preview.play(sample, options: NarrationOptions(voiceID: choice?.id ?? automatic?.id ?? "", pace: options.pace))
                    }
                } label: {
                    Label(preview.active ? "Stop" : "Preview", systemImage: preview.active ? "stop.fill" : "play.fill")
                        .frame(minWidth: 68)
                }
                .buttonStyle(SecondaryButtonStyle()).disabled(voices.isEmpty)
            }
            HStack(spacing: 10) {
                Text("Pace").frame(width: 58, alignment: .leading).foregroundStyle(Palette.muted)
                Picker("Narration pace", selection: Binding(get: { options.pace }, set: {
                    options = NarrationOptions(voiceID: options.voiceID, pace: $0)
                })) {
                    ForEach([0.8, 0.9, 1.0, 1.1, 1.2], id: \.self) { speed in
                        Text("\(speed.formatted())×").tag(speed)
                    }
                }
                .labelsHidden().pickerStyle(.segmented)
            }
            if let error = preview.error { Text(error).foregroundStyle(Palette.destructive) }
            if lesson != nil, let narrator = choice ?? automatic {
                Text("Hear the opening of this lesson with \(narrator.title).").foregroundStyle(Palette.muted)
            } else if unavailable {
                Text("Your saved voice is unavailable. Meno will choose a voice for the lesson language.")
                    .foregroundStyle(Palette.warning)
            } else if let choice {
                Text("Meno uses \(choice.name) for \(choice.languageName) lessons and chooses a matching voice for other languages.")
                    .foregroundStyle(Palette.muted)
            } else if let automatic {
                Text("Automatic prefers Premium and Enhanced voices in the lesson language. Preview uses \(automatic.title).")
                    .foregroundStyle(Palette.muted)
            } else {
                Text("Download a voice for your language to hear a preview.").foregroundStyle(Palette.muted)
            }
            HStack(spacing: 6) {
                Button("More voices…") {
                    preview.stop()
                    let url = URL(string: "x-apple.systempreferences:com.apple.Accessibility-Settings.extension?SpokenContent")!
                    openFailed = !NSWorkspace.shared.open(url)
                }
                .buttonStyle(.link)
                Text("Read & Speak → System voice ⓘ").foregroundStyle(Palette.muted)
            }
            if openFailed {
                Text("Open Accessibility in System Settings to download voices.").foregroundStyle(Palette.muted)
            }
        }
        .font(.ui(12.5))
        .fixedSize(horizontal: false, vertical: true)
        .onAppear { refresh() }
        .onReceive(NotificationCenter.default.publisher(for: NSApplication.didBecomeActiveNotification)) { _ in refresh() }
        .onReceive(NotificationCenter.default.publisher(for: AVSpeechSynthesizer.availableVoicesDidChangeNotification)) { _ in refresh() }
        .onChange(of: options) { _, _ in preview.stop() }
        .onDisappear { preview.stop() }
    }

    private func refresh() {
        var current = LessonVoices.installed()
        if let lesson {
            lessonLanguage = NLLanguageRecognizer.dominantLanguage(for: lesson.scenes.map(\.narration).joined(separator: " "))?.rawValue
            if let lessonLanguage {
                current = LessonVoices.compatible(current, language: lessonLanguage)
                if !options.voiceID.isEmpty && !current.contains(where: { $0.matches(options.voiceID) }) {
                    options = NarrationOptions(pace: options.pace)
                }
            }
        }
        if current != voices { preview.stop(); voices = current }
    }
}

struct NarrationSheet: View {
    @State var options: NarrationOptions
    let video: SavedVideo?
    let apply: (NarrationOptions) -> Void
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            Text("Video narration").font(.ui(16, weight: .semibold))
            Card(padding: 14) { NarrationControls(options: $options, lesson: video?.lesson) }
            if let video {
                Text("Update the voice and timing of “\(video.lesson.title)” on this Mac. The lesson stays the same and uses no additional ChatGPT requests.")
                    .fixedSize(horizontal: false, vertical: true)
            } else {
                Text("Applies to new videos. To change a saved video, choose Change narration from its ••• menu.")
                    .fixedSize(horizontal: false, vertical: true)
            }
            HStack {
                Spacer()
                Button("Cancel") { dismiss() }.keyboardShortcut(.cancelAction).buttonStyle(SecondaryButtonStyle())
                Button(video == nil ? "Save" : "Update narration") {
                    dismiss()
                    apply(options)
                }.keyboardShortcut(.defaultAction).buttonStyle(PrimaryButtonStyle())
            }
        }
        .frame(width: 444, alignment: .leading)
        .padding(20)
        .background(Palette.page)
        .font(.ui(13))
        .foregroundStyle(Palette.foreground)
    }
}
#endif
