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
        provider == .chatGPT && chatGPT.account(chatGPTAccountID)?.credentials != nil
    }

    /// Video requests always use the plan. They never switch the tutor,
    /// change saved speed preferences, or fall back to API billing.
    func videoConfig() async throws -> ModelConfig {
        if demo { return modelConfig() }
        guard hasVideoAccount, let id = chatGPTAccountID else { throw ChatGPTError.reconnect }
        let token = try await chatGPT.accessToken(for: id)
        let catalog = try await ChatGPTAuth.availableModelIDs(accessToken: token)
        try Task.checkCancellation()
        guard provider == .chatGPT, chatGPTAccountID == id, hasVideoAccount else { throw ChatGPTError.reconnect }
        return try Self.videoConfig(token: token, available: catalog, preferred: hostedOptions(for: .chatGPT).model)
    }

    static func videoConfig(token: String, available: [String], preferred: String) throws -> ModelConfig {
        let supported = HostedModel.openAI.map(\.id)
        let choices = [HostedModel.astra.id, preferred] + supported
        guard let model = choices.first(where: { available.contains($0) && supported.contains($0) }) else {
            throw ChatGPTError("This ChatGPT account doesn’t offer a supported video lesson model. Check your account in Settings.")
        }
        return ModelConfig(provider: .chatGpt, apiKey: token, model: model, baseUrl: nil,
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
            return (all.filter { $0.revision == revision }, all.filter { $0.revision != revision })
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

    func create(_ kind: VideoKind, page: VideoPage, settings: SettingsStore) {
        let id = page.course.id
        guard job == nil, let client, let library = library(id) else { return }
        let request = Job(page: page, kind: kind)
        job = request
        failure = nil
        finished = nil
        progress = nil
        stage = demo ? "Preparing the sample lesson…" : "Checking your ChatGPT plan…"
        task = Task {
            defer {
                if self.job?.id == request.id {
                    self.job = nil
                    self.task = nil
                }
            }
            do {
                let config = try await settings.videoConfig()
                try Task.checkCancellation()
                let model = HostedModel.openAI.first { $0.id == config.model }?.title ?? "Offline sample"
                stage = demo ? "Preparing the sample lesson…" : "Writing the lesson with \(model)…"
                let (revision, lesson) = try await client.read { engine in
                    let revision = try engine.videoRevision(id: id)
                    let raw = try engine.videoLesson(id: id, kc: kind.kc, review: kind == .review, config: config)
                    return (revision, try JSONDecoder().decode(VideoLesson.self, from: Data(raw.utf8)))
                }
                try Task.checkCancellation()
                let url = FileManager.default.temporaryDirectory.appendingPathComponent("Meno-\(request.id).mp4")
                defer { try? FileManager.default.removeItem(at: url) }
                stage = "Recording narration and animating the lesson…"
                progress = 0
                let starts = try await LessonMovie.render(lesson, to: url) { [weak self] fraction in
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
                let video = SavedVideo(id: request.id, kind: kind, revision: revision, created: .now,
                                       model: model, lesson: lesson, starts: starts)
                try library.save(video, from: url)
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
