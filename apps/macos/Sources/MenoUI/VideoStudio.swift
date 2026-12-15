#if os(macOS)
import Foundation
import MenoEngine
import Observation

struct VideoPage: Identifiable {
    let id = UUID()
    let course: CourseSummary
    var concept: KcBrief?
    var focus: VideoKind? { concept.map { .concept($0.id) } }
}

extension SettingsStore {
    var hasVideoAccount: Bool {
        !demo && provider == .chatGPT && chatGPT.account(chatGPTAccountID)?.credentials != nil
    }

    /// Video requests always use the plan. They never switch the tutor,
    /// change saved speed preferences, or fall back to API billing.
    func videoConfig() async throws -> ModelConfig {
        guard !demo else { throw VideoError("Video lessons require GPT‑6.3 Astra on a connected ChatGPT plan.") }
        guard hasVideoAccount, let id = chatGPTAccountID else { throw ChatGPTError.reconnect }
        let token = try await chatGPT.accessToken(for: id)
        let catalog = try await ChatGPTAuth.availableModelIDs(accessToken: token)
        try Task.checkCancellation()
        guard provider == .chatGPT, chatGPTAccountID == id, hasVideoAccount else { throw ChatGPTError.reconnect }
        return try Self.videoConfig(token: token, available: catalog)
    }

    static func videoConfig(token: String, available: [String]) throws -> ModelConfig {
        guard !token.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { throw ChatGPTError.reconnect }
        guard available.contains(HostedModel.astra.id) else {
            throw ChatGPTError("Video lessons require GPT‑6.3 Astra. This ChatGPT account doesn’t list it. Choose an account with Astra access in Settings.")
        }
        return ModelConfig(provider: .chatGpt, apiKey: token, model: HostedModel.astra.id, baseUrl: nil,
                           refusalFallback: false, reasoningEffort: nil, serviceTier: nil)
    }
}

/// One user-initiated job can continue while the sheet is closed. Nothing
/// here enters the study queue or awards credit for viewing an explanation.
@MainActor @Observable
final class VideoStudio {
    struct Job {
        let id = UUID()
        let page: VideoPage
        let kind: VideoKind
    }

    var page: VideoPage?
    private(set) var job: Job?
    private(set) var stage = ""
    private(set) var progress: Double?
    private(set) var failure: (course: Int64, message: String)?
    private(set) var finished: (course: Int64, video: SavedVideo)?
    @ObservationIgnored private var task: Task<Void, Never>?
    @ObservationIgnored private weak var client: EngineClient?
    private var root: URL?
    private var demo = false

    func connect(_ client: EngineClient, demo: Bool) {
        self.client = client
        self.demo = demo
        root = VideoLibrary.root(for: client.engine.databasePath(), demo: demo)
    }

    func shutdown() {
        cancel()
        if demo, let root { try? FileManager.default.removeItem(at: root) }
        client = nil
        root = nil
        page = nil
        finished = nil
        failure = nil
    }

    func library(_ id: Int64) -> VideoLibrary? {
        root.map { VideoLibrary(root: $0, course: id) }
    }

    func saved(_ id: Int64) async throws -> (current: [SavedVideo], outdated: [SavedVideo]) {
        guard let client, let library = library(id) else { throw CancellationError() }
        return try await client.read {
            let revision = try $0.videoRevision(id: id)
            let all = try library.list()
            let groups = Dictionary(grouping: all) { $0.isCurrent(for: revision) }
            return (groups[true] ?? [], groups[false] ?? [])
        }
    }

    func forget(_ id: Int64) throws {
        if job?.page.course.id == id { cancel() }
        if finished?.course == id { finished = nil }
        if failure?.course == id { failure = nil }
        try library(id)?.removeAll()
    }

    func cancel() {
        task?.cancel()
        task = nil
        job = nil
        progress = nil
    }

    func waitForCompletion() async { await task?.value }

    private enum Source {
        case newLesson(SettingsStore, dark: Bool)
        case saved(UUID)
    }

    func create(_ kind: VideoKind, page: VideoPage, settings: SettingsStore, dark: Bool) {
        start(kind, page: page, source: .newLesson(settings, dark: dark), narration: settings.narration)
    }

    /// Reuse only the original, verified Astra script. Never send the course again.
    func updateNarration(_ video: SavedVideo, page: VideoPage, narration: NarrationOptions) {
        start(video.kind, page: page, source: .saved(video.id), narration: narration)
    }

    private func start(_ kind: VideoKind, page: VideoPage, source: Source, narration: NarrationOptions) {
        let id = page.course.id
        guard job == nil, let client, let library = library(id) else { return }
        let request = Job(page: page, kind: kind)
        job = request
        failure = nil
        finished = nil
        progress = nil
        stage = "Preparing the lesson…"
        task = Task {
            defer {
                if self.job?.id == request.id {
                    self.job = nil
                    self.task = nil
                }
            }
            do {
                let lesson: VideoLesson, revision: String, dark: Bool, original: SavedVideo?
                switch source {
                case .newLesson(let settings, let appearance):
                    stage = "Checking for GPT‑6.3 Astra on your ChatGPT plan…"
                    let config = try await settings.videoConfig()
                    try Task.checkCancellation()
                    guard config.model == HostedModel.astra.id, config.provider == .chatGpt else {
                        throw VideoError("Video lessons require GPT‑6.3 Astra on a connected ChatGPT plan.")
                    }
                    stage = "Writing the lesson with GPT‑6.3 Astra…"
                    (revision, lesson) = try await client.read { engine in
                        let revision = try engine.videoRevision(id: id)
                        let raw = try engine.videoLesson(id: id, kc: kind.kc, review: kind == .review, config: config)
                        return (revision, try JSONDecoder().decode(VideoLesson.self, from: Data(raw.utf8)))
                    }
                    dark = appearance
                    original = nil
                case .saved(let videoID):
                    guard let saved = try await self.saved(id).current.first(where: { $0.id == videoID && $0.kind == kind }),
                          let appearance = saved.dark else {
                        throw VideoError("This video no longer matches the course. Make a new version to update the lesson.")
                    }
                    original = saved
                    revision = saved.revision
                    lesson = saved.lesson
                    dark = appearance
                }
                try Task.checkCancellation()
                let url = FileManager.default.temporaryDirectory.appendingPathComponent("Meno-\(request.id).mp4")
                defer { try? FileManager.default.removeItem(at: url) }
                stage = "Recording narration and animating the lesson…"
                progress = 0
                let starts = try await LessonMovie.render(lesson, dark: dark, narration: narration, to: url) { [weak self] fraction in
                    Task { @MainActor in
                        guard let self, self.job?.id == request.id else { return }
                        self.progress = max(self.progress ?? 0, min(1, fraction))
                    }
                }
                try Task.checkCancellation()
                guard try await client.read({ try $0.videoRevision(id: id) }) == revision else {
                    throw VideoError("The course changed while the video was being made. Create it again with the new material.")
                }
                try Task.checkCancellation()
                let video = SavedVideo(id: request.id, kind: kind, revision: revision, created: original?.created ?? .now,
                                       model: HostedModel.astra.id, dark: dark, lesson: lesson, starts: starts, narration: narration)
                try library.save(video, from: url, replacing: original?.id)
                finished = (id, video)
            } catch {
                guard !Task.isCancelled, self.job?.id == request.id else { return }
                failure = (id, describe(error))
            }
        }
    }

    func ask(course: Int64, scene: VideoLesson.Scene, question: String, settings: SettingsStore) async throws -> String {
        guard let client, !demo else { throw CancellationError() }
        let config = try await settings.videoConfig()
        try Task.checkCancellation()
        return try await client.read {
            try $0.videoAsk(id: course, source: scene.source, question: question, config: config)
        }
    }
}

struct VideoError: LocalizedError {
    let errorDescription: String?
    init(_ message: String) { errorDescription = message }
}
#endif
