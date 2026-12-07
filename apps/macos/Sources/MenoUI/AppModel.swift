import Foundation
import MenoEngine
import Observation

/// What the app is showing, and the calls that change it. Every decision
/// about what to study, how an answer is marked and when something is due is
/// the engine's; this only holds what it returned.
@MainActor
@Observable
public final class AppModel {
    public enum Tab: Hashable {
        case study, map, courses
    }

    enum Phase: Equatable {
        case loading
        /// No course yet.
        case empty
        case step(StudyStep)
        case evaluated(ClosedEpisode)
        case paused(SessionSummary)
        /// The next step could not be fetched. Nothing was lost.
        case failed(Problem)
    }

    struct Problem: Equatable {
        let message: String
        /// The fix is in Settings.
        let needsSettings: Bool

        init(_ error: Error) {
            message = describe(error)
            needsSettings = (error as? MenoError)?.needsSettings ?? false
        }

        init(message: String, needsSettings: Bool = false) {
            self.message = message
            self.needsSettings = needsSettings
        }
    }

    enum Ingest: Equatable {
        case idle
        /// What has happened so far, latest last.
        case running([String])
        case failed(Problem)
    }

    public let settings: SettingsStore
    public let demo: Bool
    private var client: EngineClient?

    public var tab: Tab = .study
    var courses: [CourseSummary] = []
    var modelStatus: ModelStatus?
    /// The database could not be opened.
    var startupError: String?
    var databasePath = ""

    // Study
    var phase: Phase = .loading
    var draft = ""
    var confidence: UInt8?
    /// A study call is in flight: a question is being written or an answer marked.
    var working = false
    /// Marking failed. The draft is left as it was.
    var submitProblem: Problem?
    var placed: PlacementResult?
    private var shownAt = Date()
    private var wake: Task<Void, Never>?

    // Skill map
    var map: SkillMap?
    var mapProblem: Problem?
    var selected: UInt32?
    /// Locked sources the learner chose to look at anyway.
    var peeked: Set<UInt32> = []

    // Courses
    var ingest: Ingest = .idle

    // Settings
    public var showSettings = false
    var report: String?
    var reportRunning = false

    public init(demo: Bool) {
        self.demo = demo
        settings = SettingsStore(demo: demo)
    }

    var active: CourseSummary? { courses.first(where: \.active) }

    /// A sitting is under way, so there is something to end.
    var studying: Bool {
        switch phase {
        case .step(.probe), .step(.placement), .step(.tell), .evaluated: true
        default: false
        }
    }

    // MARK: Starting up

    /// Let go of the engine. A temporary database is deleted when its engine
    /// goes, and quitting does not otherwise run that.
    public func shutdown() {
        wake?.cancel()
        client = nil
    }

    public func start() async {
        startupError = nil
        phase = .loading
        // An engine being replaced must go first, or two would hold the file.
        shutdown()
        do {
            let client = try await EngineClient.open(databasePath: demo ? nil : settings.databasePath, model: settings.modelConfig())
            self.client = client
            databasePath = client.engine.databasePath()
            modelStatus = client.engine.modelStatus()
            if demo {
                _ = try await client.read { try $0.courseAddSample(history: true) }
            } else if let last = settings.lastCourse {
                // The course may have gone with an old database; the newest stands in.
                _ = try? await client.read { try $0.courseSelect(id: last) }
            }
            await refreshCourses()
            await next()
        } catch {
            startupError = describe(error)
        }
    }

    /// Hand the engine the model settings as they now stand.
    func applyModel() {
        guard let client else { return }
        modelStatus = client.engine.setModel(config: settings.modelConfig())
        if case .failed = phase {
            Task { await next() }
        }
    }

    func refreshCourses() async {
        guard let client else { return }
        if let list = try? await client.read({ try $0.courseList() }) {
            courses = list
        }
    }

    // MARK: Study

    private func show(_ step: StudyStep) {
        wake?.cancel()
        if case .step(let old) = phase, old == step { return }
        phase = .step(step)
        switch step {
        case .probe, .placement:
            shownAt = Date()
        case .idle(let idle):
            // A review due within minutes is waited for rather than ending the sitting.
            if idle.shortWait, let until = idle.untilMs {
                let delay = max(until - idle.nowMs, 1_000)
                wake = Task { [weak self] in
                    try? await Task.sleep(for: .milliseconds(delay))
                    guard !Task.isCancelled else { return }
                    await self?.next()
                }
            }
        case .tell:
            break
        }
    }

    /// Ask the engine what to show now.
    func next() async {
        guard let client else { return }
        guard active != nil else {
            phase = .empty
            return
        }
        working = true
        defer { working = false }
        do {
            show(try await client.study { try $0.studyNext() })
        } catch {
            phase = .failed(Problem(error))
        }
    }

    private func latency() -> UInt32 {
        UInt32(min(max(Date().timeIntervalSince(shownAt) * 1000, 0), Double(UInt32.max)))
    }

    private func settle(_ result: SubmitResult) async {
        draft = ""
        confidence = nil
        submitProblem = nil
        if let placement = result.placement {
            placed = placement
        }
        switch result.outcome {
        case .closed(let episode):
            wake?.cancel()
            phase = .evaluated(episode)
            await refreshCourses()
        case .next(let step):
            show(step)
        case .nextFailed(let message):
            phase = .failed(Problem(message: message))
        }
    }

    /// Send the draft to be marked. If that fails the draft stays put.
    func submit() async {
        guard let client, !working else { return }
        let answer = draft.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !answer.isEmpty else { return }
        let (confidence, latency) = (settings.showConfidence ? confidence : nil, latency())
        working = true
        defer { working = false }
        do {
            await settle(try await client.study { try $0.studySubmit(answer: answer, confidence: confidence, latencyMs: latency) })
        } catch {
            submitProblem = Problem(error)
        }
    }

    func giveUp() async {
        guard let client, !working else { return }
        let latency = latency()
        working = true
        defer { working = false }
        do {
            await settle(try await client.study { try $0.studyGiveUp(latencyMs: latency) })
        } catch {
            submitProblem = Problem(error)
        }
    }

    private func move(_ call: @escaping (Engine) throws -> StudyStep) async {
        guard let client, !working else { return }
        working = true
        defer { working = false }
        do {
            show(try await client.study(call))
        } catch {
            phase = .failed(Problem(error))
        }
    }

    func acknowledgeSource() async {
        await move { try $0.studyAckTell() }
    }

    func skipPlacement() async {
        await move { try $0.studySkipPlacement() }
        placed = nil
        await refreshCourses()
    }

    /// Study one component now. The engine may refuse.
    func practise(_ kc: UInt32) async {
        guard let client, !working else { return }
        working = true
        defer { working = false }
        do {
            let step = try await client.study { try $0.studyPractise(kc: kc) }
            draft = ""
            confidence = nil
            submitProblem = nil
            tab = .study
            show(step)
        } catch {
            mapProblem = Problem(error)
        }
    }

    func endSitting() async {
        guard let client else { return }
        wake?.cancel()
        if let summary = try? await client.study({ try $0.studyEnd() }) {
            phase = .paused(summary)
        }
        await refreshCourses()
    }

    // MARK: Skill map

    func refreshMap() async {
        guard let client else { return }
        guard active != nil else {
            map = nil
            return
        }
        do {
            let fresh = try await client.read { try $0.mapGet() }
            if map?.course.id != fresh.course.id {
                peeked = []
                selected = nil
            }
            map = fresh
            mapProblem = nil
            if selected == nil {
                // Open on something worth looking at: what is due, else the first.
                selected = (fresh.nodes.first { $0.status == .due } ?? fresh.nodes.first)?.kc.id
            }
        } catch {
            mapProblem = Problem(error)
        }
    }

    // MARK: Courses

    func select(_ course: CourseSummary) async {
        guard let client else { return }
        _ = try? await client.read { try $0.courseSelect(id: course.id) }
        settings.lastCourse = course.id
        draft = ""
        placed = nil
        map = nil
        await refreshCourses()
        tab = .study
        await next()
    }

    private static func line(_ event: IngestProgress) -> String {
        switch event {
        case .fetching(let url): "Fetching \(url)"
        case .reading(let path): "Reading \((path as NSString).lastPathComponent)"
        case .writingSource(let model): "No source given, so \(model) is writing one"
        case .chunked(let chars, let chunks): "Read \(chars.formatted()) characters in \(chunks) chunk\(chunks == 1 ? "" : "s")"
        case .extracting(let attempt, let of, let rejected, let model):
            attempt == 1
                ? "Extracting knowledge components with \(model)"
                : "Attempt \(attempt) of \(of): the last proposal failed \(rejected) grounding check\(rejected == 1 ? "" : "s")"
        case .verified(let components, let links):
            "Verified \(components) components and \(links) prerequisite links against the source"
        }
    }

    /// Build a course from a source. This runs for as long as the model takes.
    func addCourse(_ source: CourseSource) async {
        guard let client, ingest != .running([]) else { return }
        if case .running = ingest { return }
        ingest = .running([])
        let relay = IngestRelay { [weak self] event in
            guard let self, case .running(let lines) = self.ingest else { return }
            self.ingest = .running(lines + [Self.line(event)])
        }
        do {
            let course = try await client.read { try $0.courseCreate(source: source, listener: relay) }
            settings.lastCourse = course.id
            ingest = .idle
            map = nil
            placed = nil
            await refreshCourses()
            tab = .study
            await next()
        } catch {
            ingest = .failed(Problem(error))
        }
    }

    func addSample() async {
        guard let client else { return }
        do {
            let course = try await client.read { try $0.courseAddSample(history: false) }
            settings.lastCourse = course.id
            map = nil
            await refreshCourses()
            tab = .study
            await next()
        } catch {
            ingest = .failed(Problem(error))
        }
    }

    // MARK: The engine on itself

    private func runReport(_ work: @escaping (Engine) throws -> String) async {
        guard let client, !reportRunning else { return }
        reportRunning = true
        defer { reportRunning = false }
        do {
            report = try await client.read(work)
        } catch {
            report = describe(error)
        }
    }

    func checkCalibration() async {
        await runReport { engine in
            let c = try engine.engineCalibrate()
            guard c.scored > 0, let loss = c.logLoss, let baseline = c.baselineLogLoss, let predicted = c.meanPredicted, let observed = c.observed else {
                return "\(c.episodes) closed episodes, none with a prediction to score yet. A prediction exists from a component's second review."
            }
            var lines = [
                "\(c.scored) of \(c.episodes) episodes carried a prediction.",
                "Predicted recall \(Format.percent(predicted)), observed \(Format.percent(observed)).",
                String(format: "Log loss %.3f (always guessing the base rate: %.3f).", loss, baseline),
            ]
            if let rmse = c.rmseBins {
                lines.append(String(format: "RMSE across bins %.3f.", rmse))
            }
            if let fsrs = c.fsrsLogLoss {
                lines.append(String(format: "FSRS on its own: log loss %.3f over %d items.", fsrs, c.fsrsItems))
            }
            return lines.joined(separator: "\n")
        }
    }

    func optimise() async {
        await runReport { engine in
            let o = try engine.engineOptimise()
            switch o.outcome {
            case .tooFew:
                return "\(o.items) review items so far. A fit needs \(o.needed) to reliably beat the defaults, so nothing was changed."
            case .noBetter:
                return String(format: "Fitted to %d items. Log loss %.4f before, %.4f after: no better, so nothing was changed.", o.items, o.logLossBefore ?? 0, o.logLossAfter ?? 0)
            case .applied:
                return String(format: "Fitted to %d items. Log loss %.4f → %.4f. The new parameters are recorded in the event log.", o.items, o.logLossBefore ?? 0, o.logLossAfter ?? 0)
            }
        }
        await refreshCourses()
    }

    func verifyReplay() async {
        await runReport { engine in
            let r = try engine.engineReplay()
            return "Replayed \(r.events) events twice. Both runs agree, and reproduce all \(r.reviews) stored reviews."
        }
    }
}
