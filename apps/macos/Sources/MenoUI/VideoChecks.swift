#if os(macOS)
import AVFoundation
import MenoEngine

@MainActor
enum VideoChecks {
    /// No credentials or network. Exercise model selection and the on-disk
    /// library independently of system voice availability on CI machines.
    static func run(client: EngineClient, course: CourseSummary) async throws {
        let astra = HostedModel.astra.id
        let sol = "gpt-6.2-sol"
        let plan = try SettingsStore.videoConfig(token: "test", available: [sol, astra], preferred: sol)
        let fallback = try SettingsStore.videoConfig(token: "test", available: [sol], preferred: astra)
        guard plan.model == astra, plan.provider == .chatGpt, plan.serviceTier == nil,
              !plan.refusalFallback, fallback.model == sol, fallback.provider == .chatGpt,
              (try? SettingsStore.videoConfig(token: "test", available: [], preferred: sol)) == nil,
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
        let json = try await client.read { try $0.videoLesson(id: id, kc: nil, review: false, config: nil) }
        let lesson = try JSONDecoder().decode(VideoLesson.self, from: Data(json.utf8))
        let starts = lesson.scenes.indices.map { Double($0) * 2 }
        func fixture(_ revision: String) throws -> SavedVideo {
            let video = SavedVideo(id: UUID(), kind: .overview, revision: revision, created: .now,
                                   model: "Offline sample", lesson: lesson, starts: starts)
            let temp = FileManager.default.temporaryDirectory.appendingPathComponent(video.id.uuidString)
            defer { try? FileManager.default.removeItem(at: temp) }
            try Data("movie placeholder".utf8).write(to: temp)
            try library.save(video, from: temp)
            return video
        }
        let old = try fixture("prior")
        guard try await studio.saved(id).outdated.first?.id == old.id else { throw VideoError("Outdated movie was shown.") }
        let new = try fixture(version)
        guard try await studio.saved(id).current.first?.id == new.id, new.sceneIndex(at: 2) == 1,
              !FileManager.default.fileExists(atPath: library.movie(old.id).path) else {
            throw VideoError("Movie replacement or scene lookup failed.")
        }
        studio.create(.review, page: VideoPage(course: course), settings: SettingsStore(demo: true))
        studio.cancel()
        try library.remove(new)
        guard try library.list().isEmpty, try client.engine.engineReplay() == history else {
            throw VideoError("Preview changed the sample study history or left a movie behind.")
        }
    }
}

extension Snapshots {
    /// Render the built-in course through the same coordinator as the UI.
    /// Only an explicit --with-chatgpt uses the signed-in plan for a sample.
    public static func videoSample(to url: URL, usePlan: Bool) async throws -> String {
        let model = AppModel(demo: true)
        await model.start()
        defer { model.shutdown() }
        await model.refreshMap()
        guard let course = model.active, let concept = model.map?.nodes.first(where: { $0.kc.slug == "quorum-intersection" })?.kc,
              let library = model.videos.library(course.id) else { throw VideoError("Couldn’t open the sample course.") }
        let settings = usePlan ? SettingsStore(demo: false) : model.settings
        let page = VideoPage(course: course, concept: concept)
        model.videos.create(.concept(concept.id), page: page, settings: settings)
        await model.videos.waitForCompletion()
        if let failure = model.videos.failure { throw VideoError(failure.message) }
        guard let sample = try await model.videos.saved(course.id).current.first,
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
