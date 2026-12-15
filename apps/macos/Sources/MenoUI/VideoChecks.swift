#if os(macOS)
import AppKit
import AVFoundation
import MenoEngine

@MainActor
enum VideoChecks {
    /// No credentials or network. Exercise model selection and the on-disk
    /// library independently of system voice availability on CI machines.
    static func run(client: EngineClient, course: CourseSummary) async throws {
        try checkNarration()
        let astra = HostedModel.astra.id
        let sol = "gpt-6.2-sol"
        let plan = try SettingsStore.videoConfig(token: "test", available: [sol, astra])
        guard plan.model == "gpt-6.3-astra", plan.provider == .chatGpt, plan.serviceTier == nil,
              !plan.refusalFallback, plan.baseUrl == nil,
              (try? SettingsStore.videoConfig(token: "test", available: [sol, "gpt-6.2-astra"])) == nil,
              (try? SettingsStore.videoConfig(token: "test", available: [])) == nil,
              (try? SettingsStore.videoConfig(token: " ", available: [astra])) == nil,
              !HostedModelOptions(model: astra).speeds.contains(.ultrafast) else {
            throw VideoError("Unexpected model or billing source for video lessons.")
        }

        let studio = VideoStudio()
        studio.connect(client, demo: true)
        defer { studio.shutdown() }
        let id = course.id
        guard let library = studio.library(id) else { throw VideoError("No sample library.") }
        let history = try client.engine.engineReplay()
        let version = try client.engine.videoRevision(id: id)
        guard (try? client.engine.videoLesson(id: id, kc: nil, review: false, config: nil)) == nil else {
            throw VideoError("The engine allowed a video without a ChatGPT plan.")
        }
        // Inspect still frames and index placeholder bytes without creating a video.
        let items = ["First", "Second"].map { VideoLesson.Item(label: $0, detail: "Detail", value: 0) }
        let scene = VideoLesson.Scene(title: "Chapter", narration: "", visual: "steps", items: items, source: "")
        try checkArtwork(scene)
        let lesson = VideoLesson(title: "Index test", scenes: [scene, scene], question: "", answer: "")
        let starts = lesson.scenes.indices.map { Double($0) * 2 }
        func fixture(_ revision: String, model: String, dark: Bool?) throws -> SavedVideo {
            let video = SavedVideo(id: UUID(), kind: .overview, revision: revision, created: .now,
                                   model: model, dark: dark, lesson: lesson, starts: starts)
            let temp = FileManager.default.temporaryDirectory.appendingPathComponent(video.id.uuidString)
            defer { try? FileManager.default.removeItem(at: temp) }
            try Data("movie placeholder".utf8).write(to: temp)
            try library.save(video, from: temp)
            return video
        }
        guard (try? fixture(version, model: sol, dark: true)) == nil,
              (try? fixture(version, model: astra, dark: nil)) == nil else {
            throw VideoError("Unverified recording accepted.")
        }
        let old = try fixture("prior", model: astra, dark: false)
        guard try await studio.saved(id).outdated.first?.id == old.id else { throw VideoError("Outdated movie was shown.") }
        let new = try fixture(version, model: astra, dark: true)
        guard let saved = try await studio.saved(id).current.first, saved.id == new.id, saved.dark == true,
              saved.model == astra, saved.narration == nil, saved.sceneIndex(at: 2) == 1,
              !FileManager.default.fileExists(atPath: library.movie(old.id).path) else {
            throw VideoError("Movie replacement or scene lookup failed.")
        }
        studio.create(.review, page: VideoPage(course: course), settings: SettingsStore(demo: true), dark: false)
        await studio.waitForCompletion()
        guard studio.failure?.message.contains("Astra") == true, studio.finished == nil else {
            throw VideoError("The offline demo did not block video creation.")
        }
        studio.updateNarration(old, page: VideoPage(course: course), narration: NarrationOptions())
        await studio.waitForCompletion()
        guard studio.failure != nil, studio.finished == nil, try library.list().first?.id == new.id else {
            throw VideoError("A stale lesson was allowed to replace the current recording.")
        }
        try library.remove(new)
        guard try library.list().isEmpty, try client.engine.engineReplay() == history else {
            throw VideoError("Preview changed the sample study history or left a movie behind.")
        }
    }

    private static func checkNarration() throws {
        let local = LessonVoice(id: "local", name: "Local", language: "en-US", quality: .default)
        let enhanced = LessonVoice(id: "enhanced", name: "Enhanced", language: "en-US", quality: .enhanced)
        let premium = LessonVoice(id: "premium", name: "Premium", language: "en-GB", quality: .premium)
        let other = LessonVoice(id: "other", name: "Other", language: "fr-FR", quality: .premium)
        let voices = [local, enhanced, premium, other]
        let options = NarrationOptions(voiceID: local.id, pace: 1.1)
        let encoded = try JSONEncoder().encode(options)
        guard LessonVoices.select(from: voices, language: "en-US", systemID: local.id) == premium,
              LessonVoices.select(from: [local, enhanced], language: "en", preferredID: "removed") == enhanced,
              LessonVoices.select(from: voices, language: "en", preferredID: local.id) == local,
              LessonVoices.select(from: voices, language: "fr", preferredID: premium.id) == other,
              LessonVoices.select(from: voices, language: "es") == nil,
              try JSONDecoder().decode(NarrationOptions.self, from: encoded) == options,
              NarrationOptions(voiceID: "", pace: -2).pace == 0.8,
              NarrationOptions(voiceID: "", pace: 10).pace == 1.2 else {
            throw VideoError("Unexpected narrator, language or pace.")
        }
        let phrases = LessonSpeech.phrases("Look closely. Is it 3.5? Try again.")
        guard phrases.map(\.text) == ["Look closely.", "Is it 3.5?", "Try again."],
              phrases[1].pause > phrases[0].pause, phrases[2].pause > phrases[1].pause else {
            throw VideoError("Narration split a number or lost a pause.")
        }
    }

    private static func checkArtwork(_ scene: VideoLesson.Scene) throws {
        func frame(dark: Bool, progress: Double) throws -> Data {
            guard let cg = CGContext(data: nil, width: 320, height: 180, bitsPerComponent: 8, bytesPerRow: 1280,
                                     space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue),
                  let pixels = cg.data else { throw VideoError("Could not prepare a test frame.") }
            LessonArtwork.draw(in: cg, size: CGSize(width: 320, height: 180), scene: scene,
                               index: 0, count: 2, progress: progress, dark: dark)
            return Data(bytes: pixels, count: cg.bytesPerRow * cg.height)
        }
        let light = try frame(dark: false, progress: 1)
        let dark = try frame(dark: true, progress: 1)
        guard light[0] > 180, dark[0] < 100, light[3] == 255, dark[3] == 255,
              light != (try frame(dark: false, progress: 0)), dark != (try frame(dark: true, progress: 0)) else {
            throw VideoError("Lesson artwork did not follow the selected appearance and scene timing.")
        }
    }
}

extension Snapshots {
    /// Render the built-in course through the same coordinator as the UI.
    /// Only an explicit --with-chatgpt uses the signed-in plan for a sample.
    public static func videoSample(to url: URL) async throws -> String {
        let model = AppModel(demo: true)
        await model.start()
        defer { model.shutdown() }
        await model.refreshMap()
        guard let course = model.active, let concept = model.map?.nodes.first(where: { $0.kc.slug == "quorum-intersection" })?.kc,
              let library = model.videos.library(course.id) else { throw VideoError("Couldn’t open the sample course.") }
        let settings = SettingsStore(demo: false)
        let systemDark = NSApp.effectiveAppearance.bestMatch(from: [.aqua, .darkAqua]) == .darkAqua
        let dark = settings.appearance == .system ? systemDark : settings.appearance == .dark
        let page = VideoPage(course: course, concept: concept)
        model.videos.create(.concept(concept.id), page: page, settings: settings, dark: dark)
        await model.videos.waitForCompletion()
        if let failure = model.videos.failure { throw VideoError(failure.message) }
        guard let sample = try await model.videos.saved(course.id).current.first,
              sample.model == HostedModel.astra.id, sample.dark == dark,
              sample.starts.count >= 2, sample.starts == Array(Set(sample.starts)).sorted() else {
            throw VideoError("Couldn’t reload the saved video and scene times.")
        }
        let movie = library.movie(sample.id)
        let asset = AVURLAsset(url: movie)
        guard let picture = try await asset.loadTracks(withMediaType: .video).first,
              let sound = try await asset.loadTracks(withMediaType: .audio).first,
              try await picture.load(.naturalSize) == CGSize(width: 1280, height: 720),
              try await picture.load(.nominalFrameRate) == 24 else {
            throw VideoError("The video is missing narration or expected frames.")
        }
        let length = try await picture.load(.timeRange).duration.seconds
        let narration = try await sound.load(.timeRange).duration.seconds
        guard length > sample.starts.last!, abs(length - narration) < 0.2 else {
            throw VideoError("Video and narration durations differ.")
        }
        try FileManager.default.copyItem(at: movie, to: url)
        return "\(sample.model) · \(sample.lesson.title) · \(sample.starts.count) scenes · \(Int(length.rounded())) seconds · 1280 × 720 at 24 fps with audio"
    }
}
#endif
