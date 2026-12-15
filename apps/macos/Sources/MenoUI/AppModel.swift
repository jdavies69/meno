import Foundation
import MenoEngine
import Observation

#if canImport(AppKit)
import AppKit
#endif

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
        case synced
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
            needsSettings = error is ChatGPTError || ((error as? MenoError)?.needsSettings ?? false)
        }

        init(message: String, needsSettings: Bool = false) {
            self.message = message
            self.needsSettings = needsSettings
        }
    }

    /// A source put another way, for the component it was asked about.
    struct Explained: Equatable {
        let kc: UInt32
        let style: ExplainStyle
        let view: ExplanationView
    }

    /// A question the learner asked about the source on screen, and what came back.
    struct Asked: Equatable {
        let kc: UInt32
        let question: String
        let result: AskResult
    }

    /// What asking for a second marking came to.
    enum SecondMarking: Equatable {
        case changed, unchanged
    }

    /// A topic too broad for one course, split into the parts to pick from.
    struct Syllabus: Equatable, Codable {
        struct Module: Equatable, Codable {
            let title: String
            let covers: String
            let topic: String
        }

        let topic: String
        let modules: [Module]
    }

    enum Ingest: Equatable {
        case idle
        /// What has happened so far, latest last.
        case running([String])
        case failed(Problem)
    }

    public let settings: SettingsStore
    public let demo: Bool
    #if os(macOS)
    let videos = VideoStudio()
    #endif
    private var client: EngineClient?
    private var configuredChatGPTToken: String?

    private(set) var inputEpoch: UInt64 = 0
    public var tab: Tab = .study {
        didSet { if tab != oldValue { drafts.flush(); inputEpoch &+= 1 } }
    }
    var courses: [CourseSummary] = []
    var modelStatus: ModelStatus?
    /// The database could not be opened.
    var startupError: String?
    var databasePath = ""

    // Study
    private(set) var presentation: UInt64 = 0
    var phase: Phase = .loading {
        didSet {
            drafts.detach()
            presentation &+= 1
            replaceInput(nil)
            confidence = nil
        }
    }
    private(set) var preparingAnswer = false
    #if MENO_PRIVATE_REVIEW
    var beforeAnswer: (() async -> Void)?
    var afterAnswer: ((SubmitResult) async -> Void)?
    var reviewZone: (any HistoryZone)?
    init(reviewPath: String) {
        demo = false
        settings = SettingsStore(demo: true)
        settings.databasePath = reviewPath
        settings.multipleChoice = true
        syllabus = nil
    }
    #endif
    let drafts = DraftBook()
    private var replacingInput = false
    var draft = "" {
        didSet { if !replacingInput && oldValue != draft { drafts.edit(draft,picked) } }
    }
    private func replaceInput(_ record: AnswerDraft?) {
        replacingInput = true
        draft = record?.text ?? ""
        picked = record?.pick
        replacingInput = false
    }
    func restoreDraft(_ id: UInt64) {
        guard canAnswer(id), let record = drafts.restore() else { return }
        replaceInput(record)
        inputEpoch &+= 1
    }
    func clearDraft(_ id: UInt64) {
        guard canAnswer(id), let course = active?.id else { return }
        drafts.discard(course)
        replaceInput(nil)
        inputEpoch &+= 1
    }
    func suspendInput() {
        drafts.flush()
        inputEpoch &+= 1
        if preparingAnswer { cancelAnswer() }
    }
    var sourceText = "" { didSet { if oldValue != sourceText { changedSource() } } }
    var sourceFiles: [URL] = [] { didSet { if oldValue != sourceFiles { changedSource() } } }
    var useTopic = false
    private(set) var sourceRevision: UInt64 = 0
    private(set) var packet: StudyPacket?
    var questionReview: QuestionReview?
    var canReviewQuestions: Bool {
        guard settings.offlineNotes, addingTo == nil, !building, !syncing, !submittingSource,
              !showSettings, tab == .courses, let material = MaterialInput.identify(text:sourceText,files:sourceFiles) else { return false }
        switch material {
        case .url: return false
        case .files:
            guard let packet else { return false }
            return !packet.included.isEmpty && (!packet.requiresPartialConsent || packet.acceptsPartial)
        case .topic, .notes: return true
        }
    }

    var structuredNotes: Bool {
        guard canReviewQuestions else { return false }
        let content = packet?.text ?? sourceText
        return content.range(of:#"(?im)^\s*(?:[-*] )?(?:(?:q|question|answer|a):|[^:\n]{1,50}(?:: | — ))"#,options:.regularExpression) != nil
    }

    func reviewQuestions() {
        guard canReviewQuestions, questionReview == nil else { return }
        courseProblem = nil
        do {
            let sections = packet?.namedSections ?? [("Pasted notes",sourceText)]
            questionReview = try QuestionReview(sections:sections,packetID:packet?.id)
        } catch {
            courseProblem = Problem(message:"Review up to 48 short passages at once. Split these notes into smaller sections.")
        }
    }

    @discardableResult
    func createReviewed(_ token: UUID) async -> Bool {
        guard canReviewQuestions, !working, !Task.isCancelled, let review = questionReview,
              review.revision == token, review.editing == nil, review.packetID == packet?.id,
              !review.included.isEmpty else { return false }
        let revision = sourceRevision
        submittingSource = true
        defer { submittingSource = false }
        let saved = await addCourse(.reviewed(origin:review.origin,rows:review.chosen))
        if saved {
            if sourceRevision == revision {
                questionReview = nil
                sourceText = ""
                sourceFiles = []
            }
        } else if case .failed(let problem) = ingest { review.problem = problem.message }
        return saved
    }

    func acceptPartial(_ id: UUID, _ choice: Bool) {
        guard packet?.id == id, !submittingSource, !building else { return }
        if !choice { questionReview = nil }
        packet?.acceptsPartial = choice
    }
    private var reading: Task<StudyPacket,Error>?
    private(set) var submittingSource = false
    #if MENO_PRIVATE_REVIEW
    var afterExtraction: (() async -> Void)?
    var fileAccess = StudyPacket.Access()
    var afterSave: (() -> Void)?
    #endif

    func setOfflineNotes(_ on: Bool) {
        guard !settings.demo, !building, !working, !syncing else { return }
        settings.offlineNotes = on
        changedSource()
        applyModel(retryStudy:false)
    }

    func changedSource() {
        sourceRevision &+= 1
        if submittingSource && building { cancelIngest() }
        packet = nil
        questionReview = nil
        useTopic = false
        courseProblem = nil
        if case .failed = ingest { ingest = .idle }
    }

    func receiveFiles(_ result: Result<[URL], Error>) {
        guard !building, !submittingSource else { return }
        do {
            courseProblem = nil
            for url in try result.get() {
                if sourceFiles.contains(where: { $0.standardizedFileURL == url.standardizedFileURL }) {
                    courseProblem = Problem(message:"Already selected. This file will be included once.")
                } else { sourceFiles.append(url) }
            }
        } catch let error as CocoaError where error.code == .userCancelled {
            return
        } catch { courseProblem = Problem(message:"Couldn’t open the selection. Download a copy and choose it again.") }
    }

    @discardableResult
    func submitSource(approval: UUID? = nil) async -> Bool {
        guard !submittingSource, !building, !syncing, tab == .courses, !showSettings,
              questionReview == nil, approval == packet?.id,
              let material = MaterialInput.identify(text: sourceText, files: sourceFiles) else { return false }
        if structuredNotes { reviewQuestions(); return false }
        if case .url = material, settings.offlineNotes {
            courseProblem = Problem(message:"Offline study uses local files and notes. Paste the article text instead.")
            return false
        }
        if case .topic = material, !useTopic || settings.offlineNotes { return false }
        submittingSource = true
        defer { submittingSource = false }
        courseProblem = nil
        if !sourceFiles.isEmpty, MaterialInput.detectLocalFiles(sourceText) != nil {
            courseProblem = Problem(message:"Select the file instead of pasting a file path with attachments.")
            return false
        }
        let revision = sourceRevision
        if case .files(let urls, let notes) = material, packet == nil {
            ingestRun += 1
            let run = ingestRun
            ingest = .running(["Reading selected files"])
            #if MENO_PRIVATE_REVIEW
            let access = fileAccess
            #else
            let access = StudyPacket.Access()
            #endif
            let task = Task.detached(priority:.utility) { try StudyPacket.read(urls,notes:notes,access:access) }
            reading = task
            defer { reading = nil }
            do {
                let result = try await withTaskCancellationHandler(operation: { try await task.value }, onCancel: { task.cancel() })
                #if MENO_PRIVATE_REVIEW
                await afterExtraction?()
                #endif
                guard run == ingestRun, revision == sourceRevision else { return false }
                ingest = .idle
                if !Task.isCancelled { packet = result }
            } catch {
                if run == ingestRun { ingest = .idle }
            }
            return false
        }
        guard !Task.isCancelled else { return false }
        let text = sourceText, files = sourceFiles
        let added = await addMaterial(material)
        guard added || (files.isEmpty && useTopic && syllabus?.topic == text.trimmingCharacters(in: .whitespacesAndNewlines))
        else { return false }
        if text == sourceText && files == sourceFiles {
            sourceText = ""
            sourceFiles = []
        }
        return true
    }
    var confidence: UInt8?
    /// The answer picked, where the question came with answers to choose from.
    var picked: UInt32? {
        didSet { if !replacingInput && oldValue != picked { drafts.edit(draft,picked) } }
    }
    /// A study call is in flight: a question is being written or an answer marked.
    var working = false { didSet { if working { invalidateReview() } } }
    /// Marking failed. The draft is left as it was.
    var submitProblem: Problem?
    var correction: String?
    /// The case the last question set, worked through, to show with its result or the source.
    var worked: WorkedView?
    var placed: PlacementResult?
    private var shownAt = Date()
    private var wake: Task<Void, Never>?
    /// The source on screen put another way, once asked for.
    var explanation: Explained?
    /// An explanation is being written, in this style.
    var explaining: ExplainStyle?
    var explainProblem: Problem?
    /// The last question asked about the source on screen, answered.
    var asked: Asked?
    /// A question about the source is being answered.
    var asking = false
    var askProblem: Problem?
    /// A second marking is under way.
    var disputing = false
    var secondMarking: SecondMarking?
    var disputeProblem: Problem?

    // Skill map
    var map: SkillMap?
    var mapProblem: Problem?
    var selected: UInt32?
    /// Locked sources the learner chose to look at anyway.
    var peeked: Set<UInt32> = []
    /// Concepts are being set aside or brought back.
    var planning = false { didSet { if planning { invalidateReview() } } }
    /// Courses that sorting into areas has been tried on since the app opened.
    private var sortingTried: Set<Int64> = []

    // Courses
    var ingest: Ingest = .idle { didSet { if building { invalidateReview() } } }
    /// The parts of the last broad topic asked for, to start courses from.
    var syllabus: Syllabus? { didSet { settings.syllabus = syllabus } }
    private var dueWatch: Task<Void, Never>?
    /// Courses put away: out of the lists, with their history kept.
    var archived: [ArchivedCourse] = []
    /// Every concept shown to be understood, in any course.
    var understood: [UnderstoodView] = []
    /// A course that finished building while another was being studied, and
    /// has not been opened yet.
    var built: CourseSummary?
    /// `built` is a course that was added to, by this many concepts, not a new one.
    var builtAdded: Int?
    /// The course that what is put in the box is added to. Nil makes a new course.
    var addingTo: Int64? { didSet { if oldValue != addingTo { changedSource() } } }
    /// What the last addition came to, said on the Courses page until something else is started.
    var addedNote: String?
    /// Renaming, archiving, restoring or deleting a course failed.
    var courseProblem: Problem?
    /// Which build the progress on screen belongs to. A build that finds
    /// another number here was cancelled, and its result is dropped.
    private var ingestRun = 0

    // Settings
    public var showSettings = false {
        didSet { if showSettings != oldValue { inputEpoch &+= 1 } }
    }
    var syncing = false
    var syncNote = ""
    var versions: [HistoryVersion] = []

    var canSync: Bool {
        opening == nil && !demo && !working && !disputing && !syncing && !planning && !building && !submittingSource && !reportRunning &&
        draft.isEmpty && picked == nil && drafts.offer == nil && client != nil
    }

    private var opening: UUID?
    private var transfer: Task<Void, Never>?
    private var readID = UUID()
    private var approval: (id: UUID, owner: String, cloud: CloudHistory, summary: LibrarySummary)?
    var approvalID: UUID? { approval?.id }
    private(set) var library: LibrarySummary?
    private(set) var checkingAccount = false
    private(set) var stopping = false
    #if MENO_PRIVATE_REVIEW
    var reviewSpace: (@Sendable () throws -> Int64)?
    #endif

    func loadVersions() async {
        guard let client, !demo else { return }
        let id = UUID()
        readID = id
        do {
            let (local, history) = try await client.study {
                (try $0.librarySummary(account: nil), try $0.historyVersions())
            }
            guard self.client === client, id == readID else { return }
            library = local
            versions = history
        } catch {
            guard self.client === client, id == readID else { return }
            library = nil
            syncNote = "Couldn’t read local history. Check free space and try again."
        }
    }

    #if os(macOS)
    func previewHistory(_ hash: String) async -> HistoryEvidence? {
        guard let client, !demo else { return nil }
        let evidence = try? await client.study { $0.historyEvidence(hash: hash) }
        guard self.client === client else { return nil }
        return evidence
    }
    #endif

    func recover(_ version: HistoryVersion) async {
        guard let client, canSync else { return }
        approval = nil
        syncing = true
        defer { if self.client === client { syncing = false } }
        do {
            _ = try await client.study { try $0.recoverHistory(hash: version.hash) }
            guard self.client === client else { return }
            await refreshCourses()
            guard self.client === client else { return }
            syncNote = "Recovered a separate copy in Courses. Archive it to back out."
            await loadVersions()
        } catch {
            if self.client === client { syncNote = "Recovery failed. Check storage, then retry." }
        }
    }

    private func invalidateReview() {
        guard approval != nil else { return }
        approval = nil
        syncNote = HistoryFailure.changed.localizedDescription
    }

    var canCancelTransfer: Bool { transfer != nil }

    func cancelSync() {
        approval = nil
        if let transfer {
            stopping = true
            syncNote = "Stopping after the current operation…"
            transfer.cancel()
        } else {
            syncNote = "Review cancelled. Nothing transferred."
        }
    }

    /// Only this explicit action may look up the private account. It does not
    /// create a zone, bind the database, enumerate remote records or upload.
    func reviewSync() async {
        guard let client, canSync, approval == nil else { return }
        #if MENO_PRIVATE_REVIEW
        guard let reviewZone else { return }
        let cloud = reviewSpace.map { CloudHistory(zone: reviewZone, available: $0) } ?? CloudHistory(zone: reviewZone)
        #else
        let cloud = CloudHistory()
        #endif
        readID = UUID()
        checkingAccount = true
        syncing = true
        syncNote = "Checking the iCloud account on this device…"
        let task = Task { @MainActor in
            do {
                let owner = try await cloud.target()
                let local = try await client.study { try $0.librarySummary(account: owner) }
                try Task.checkCancellation()
                guard self.client === client else { return }
                self.library = local
                guard local.matches else { throw HistoryFailure.wrongOwner }
                try await cloud.requireSpace()
                try Task.checkCancellation()
                guard self.client === client else { return }
                self.approval = (UUID(), owner, cloud, local)
                self.syncNote = ""
            } catch {
                guard self.client === client else { return }
                self.syncNote = Self.syncFailure(error, review: true)
            }
            self.finishTransfer(client)
        }
        transfer = task
        await task.value
    }

    /// The button captures this particular review. A queued click from another
    /// scene cannot approve a later review or another account.
    func confirmSync(_ id: UUID) async {
        guard let client, canSync, let approved = approval, approved.id == id else { return }
        approval = nil
        syncing = true
        syncNote = "Checking for changes on your other devices…"
        let task = Task { @MainActor in
            await self.exchange(client, cloud: approved.cloud, owner: approved.owner, summary: approved.summary)
            self.finishTransfer(client)
        }
        transfer = task
        await task.value
    }

    private func finishTransfer(_ client: EngineClient) {
        guard self.client === client else { return }
        transfer = nil
        stopping = false
        checkingAccount = false
        syncing = false
    }

    private static func syncFailure(_ error: Error, review: Bool) -> String {
        // Never display raw CloudKit errors, account identifiers or payloads.
        if Task.isCancelled {
            return review ? "Review cancelled. Nothing transferred." :
                "Stopped. Completed imports and uploads are kept. Review again to resume."
        }
        let prefix = review ? "" : "Sync incomplete. "
        if case MenoError.Failed(let message) = error,
           message == "Sync paused: unconfirmed answer or correction. Keep both libraries and check safety copies before continuing." {
            return "Sync paused. An answer or changed marking could not be confirmed. Keep both libraries. Pause study and check local safety copies before trying again."
        }
        if case HistoryFailure.wrongOwner = error {
            return "Different iCloud account. Switch back to the original account and review again. This library will stay separate."
        }
        if case HistoryFailure.account = error {
            return prefix + "Check iCloud in device settings. Use the original account for a linked library, then review again."
        }
        if case HistoryFailure.space = error { return prefix + HistoryFailure.space.localizedDescription }
        if case HistoryFailure.changed = error { return prefix + HistoryFailure.changed.localizedDescription }
        return prefix + "Local history is safe. Check iCloud, connectivity and free space, then review again."
    }

    private func exchange(_ client: EngineClient, cloud: CloudHistory, owner: String, summary: LibrarySummary) async {
        do {
            let current = try await client.study { try $0.librarySummary(account: owner) }
            guard current == summary else { throw HistoryFailure.changed }
            try Task.checkCancellation()
            guard self.client === client else { return }
            #if os(macOS)
            let before = Set(courses.map(\.id) + archived.map(\.id))
            #endif
            var videoCleanupFailed = false
            var retiredDraft = false
            let result = try await cloud.pull(client, owner: owner)
            // A cancelled pass may already have committed its atomic import.
            guard self.client === client else { return }
            if result.changed {
                retiredDraft = drafts.reconcile()
                wake?.cancel()
                clearAsides()
                await refreshCourses()
                guard self.client === client else { return }
                #if os(macOS)
                let after = Set(courses.map(\.id) + archived.map(\.id))
                for id in before.subtracting(after) {
                    do { try videos.forget(id) } catch { videoCleanupFailed = true }
                }
                #endif
                settings.lastCourse = active?.id
                map = nil
                placed = nil
                selected = nil
                correction = nil
                worked = nil
                confidence = nil
                submitProblem = nil
                phase = active == nil ? .empty : .synced
            }
            try Task.checkCancellation()
            syncNote = "Sending pending versions to your private iCloud library…"
            try await cloud.push(client)
            guard self.client === client else { return }
            syncNote = result.conflicts > 0
                ? "Synced. Some edits conflicted. Earlier versions are available below."
                : "Synced"
            if retiredDraft { syncNote += " A local draft was removed because its question changed." }
            if videoCleanupFailed { syncNote += " Some local videos could not be removed." }
        } catch {
            guard self.client === client else { return }
            syncNote = Self.syncFailure(error, review: false)
        }
        await loadVersions()
    }
    var report: String?
    var reportRunning = false

    public init(demo: Bool) {
        self.demo = demo
        settings = SettingsStore(demo: demo)
        syllabus = settings.syllabus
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
        opening = nil
        drafts.close()
        cancelIngest()
        sourceText = ""
        sourceFiles = []
        packet = nil
        questionReview = nil
        transfer?.cancel()
        transfer = nil
        checkingAccount = false
        stopping = false
        syncing = false
        syncNote = ""
        library = nil
        approval = nil
        versions = []
        wake?.cancel()
        dueWatch?.cancel()
        #if os(macOS)
        videos.shutdown()
        #endif
        presentation &+= 1
        working = false
        preparingAnswer = false
        picked = nil
        draft = ""
        clearAsides()
        client = nil
        configuredChatGPTToken = nil
    }

    public func start() async {
        // WindowGroup uses one model. Attaching another scene must not close
        // a running study session or replace a sync in progress.
        guard opening == nil, client == nil else { return }
        let id = UUID()
        opening = id
        defer { if opening == id { opening = nil } }
        startupError = nil
        phase = .loading
        do {
            let config = settings.modelConfig()
            let client = try await EngineClient.open(databasePath: demo ? nil : settings.databasePath, model: config)
            guard opening == id else { return }
            self.client = client
            #if os(macOS)
            videos.connect(client, demo: settings.demo)
            #endif
            configuredChatGPTToken = config.provider == .chatGpt ? config.apiKey : nil
            databasePath = client.engine.databasePath()
            if !demo { drafts.open(databasePath) }
            client.engine.setMultipleChoice(on: settings.multipleChoice)
            modelStatus = client.engine.modelStatus()
            if demo {
                _ = try await client.read { try $0.courseAddSample(history: true) }
            } else if let last = settings.lastCourse {
                // The course may have gone with an old database; the newest stands in.
                _ = try? await client.read { try $0.courseSelect(id: last) }
            }
            await refreshCourses()
            guard opening == id else { return }
            // With nothing to study yet, open on the box that adds something.
            if courses.isEmpty { tab = .courses }
            await next()
            if opening == id { watchDue() }
        } catch {
            guard opening == id else { return }
            shutdown()
            startupError = describe(error)
        }
    }

    /// Reviews come due while the app sits in the background; look again
    /// every few minutes so the course menu and the Dock icon keep up.
    private func watchDue() {
        dueWatch?.cancel()
        guard !settings.demo else { return }
        dueWatch = Task { [weak self] in
            while !Task.isCancelled {
                try? await Task.sleep(for: .seconds(300))
                guard !Task.isCancelled else { return }
                await self?.refreshCourses()
            }
        }
    }

    /// Reviews due now across every course.
    var dueEverywhere: Int {
        courses.reduce(0) { $0 + Int($1.due) }
    }

    /// Show how many reviews are due on the Dock icon, if that is wanted.
    func updateDockBadge() {
        #if canImport(AppKit)
        guard !settings.demo else { return }
        let due = settings.dockBadge ? dueEverywhere : 0
        NSApp?.dockTile.badgeLabel = due > 0 ? "\(due)" : nil
        #endif
    }

    /// Hand the engine the model settings as they now stand.
    func applyModel(retryStudy: Bool = true) {
        guard let client else { return }
        let config = settings.modelConfig()
        modelStatus = client.engine.setModel(config: config)
        configuredChatGPTToken = config.provider == .chatGpt ? config.apiKey : nil
        if retryStudy, !working, case .failed = phase {
            Task { await next() }
        }
    }

    /// Hand the engine the answering preference as it now stands. A question
    /// already on screen stays as it was asked.
    func applyAnswering() {
        client?.engine.setMultipleChoice(on: settings.multipleChoice)
    }

    func refreshModelStatus() {
        modelStatus = client?.engine.modelStatus()
    }

    /// Renew the ChatGPT session before a request that can invoke the tutor.
    private func prepareModel(using client: EngineClient) async throws {
        guard !settings.offlineNotes, settings.provider == .chatGPT, let id = settings.chatGPTAccountID else { return }
        let token: String
        do {
            token = try await settings.chatGPT.accessToken(for: id)
        } catch let error as ChatGPTError where error.needsReauthorization {
            if self.client === client, !settings.offlineNotes, settings.provider == .chatGPT, settings.chatGPTAccountID == id {
                applyModel(retryStudy: false)
            }
            throw error
        }
        guard self.client === client, !settings.offlineNotes, settings.provider == .chatGPT, settings.chatGPTAccountID == id else {
            throw CancellationError()
        }
        if token != configuredChatGPTToken {
            modelStatus = client.engine.setModel(config: settings.modelConfig(for: .chatGPT, credential: token))
            configuredChatGPTToken = token
        }
    }

    var canChangeConnection: Bool {
        if case .running = ingest { return false }
        return !working
    }

    func refreshCourses() async {
        guard let client else { return }
        if let list = try? await client.read({ try $0.courseList() }), self.client === client {
            courses = list
            updateDockBadge()
        }
        if let away = try? await client.read({ try $0.courseArchived() }), self.client === client {
            archived = away
        }
        if let record = try? await client.read({ try $0.recordUnderstood() }) {
            understood = record
        }
    }

    // MARK: Study

    /// Forget what was asked for beside the last step: it belonged to that step.
    private func clearAsides() {
        explanation = nil
        explainProblem = nil
        asked = nil
        askProblem = nil
        secondMarking = nil
        disputeProblem = nil
    }

    private func show(_ step: StudyStep, answered: Bool = false) {
        wake?.cancel()
        correction = nil
        worked = nil
        if !answered, case .step(let old) = phase, old == step,
           drafts.current == nil || drafts.verified { return }
        clearAsides()
        phase = .step(step)
        switch step {
        case .probe, .placement:
            shownAt = Date()
            if let course = active?.id { replaceInput(drafts.attach(course:course,step:step)) }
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
        guard !working, !syncing, let client else { return }
        guard active != nil else {
            phase = .empty
            if courses.isEmpty { tab = .courses }
            return
        }
        working = true
        defer { if self.client === client { working = false } }
        do {
            try await prepareModel(using: client)
            let step = try await client.study { try $0.studyNext() }
            guard self.client === client else { return }
            show(step)
        } catch {
            if self.client === client { phase = .failed(Problem(error)) }
        }
    }

    private func latency() -> UInt32 {
        UInt32(min(max(Date().timeIntervalSince(shownAt) * 1000, 0), Double(UInt32.max)))
    }

    private func settle(_ result: SubmitResult) async {
        if let course = drafts.current?.course { drafts.discard(course) }
        replaceInput(nil)
        confidence = nil
        submitProblem = nil
        let origin = client
        if let placement = result.placement {
            placed = placement
        }
        switch result.outcome {
        case .closed(let episode):
            wake?.cancel()
            clearAsides()
            phase = .evaluated(episode)
            await refreshCourses()
        case .next(let step):
            show(step, answered: true)
        case .nextFailed(let message):
            phase = .failed(Problem(message: message))
        }
        if client === origin {
            correction = result.attempt?.correction
            worked = result.worked
        }
    }

    func canAnswer(_ id: UInt64) -> Bool {
        guard presentation == id, tab == .study, !showSettings, !working,
              !syncing, !planning, !disputing else { return false }
        switch phase {
        case .step(.probe), .step(.placement): return true
        default: return false
        }
    }

    // Cancel preparation only. Once dispatched, a mark may already be durable.
    func cancelAnswer() {
        guard preparingAnswer || canAnswer(presentation) else { return }
        presentation &+= 1
        if !preparingAnswer { picked = nil }
    }

    func submit() async {
        let text = draft.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty else { return }
        await mark(answer: text)
    }

    func choose() async {
        guard let picked else { return }
        await mark(option: picked)
    }

    func giveUp() async { await mark() }

    private func mark(answer: String? = nil, option: UInt32? = nil) async {
        let id = presentation, epoch = inputEpoch
        guard canAnswer(id), let client, let course = active?.id, case .step(let step) = phase else { return }
        guard drafts.offer == nil else { return }
        drafts.flush()
        let (confidence, latency) = (settings.showConfidence ? confidence : nil, latency())
        working = true
        preparingAnswer = true
        defer {
            if self.client === client { working = false; preparingAnswer = false }
        }
        do {
            #if MENO_PRIVATE_REVIEW
            await beforeAnswer?()
            #endif
            guard presentation == id else { return }
            try await prepareModel(using: client)
            guard presentation == id, inputEpoch == epoch, self.client === client, tab == .study, !showSettings,
                  active?.id == course, !Task.isCancelled else { return }
            guard drafts.verified else {
                submitProblem = Problem(message:"This question could not be verified. Reopen the course before checking.")
                return
            }
            preparingAnswer = false
            let result = try await client.study {
                try $0.studyChecked(course: course, displayed: step, answer: answer, option: option,
                                    confidence: confidence, latencyMs: latency)
            }
            #if MENO_PRIVATE_REVIEW
            await afterAnswer?(result)
            #endif
            guard presentation == id, self.client === client, active?.id == course else { return }
            await settle(result)
        } catch {
            if presentation == id { submitProblem = Problem(error) }
        }
    }

    private func move(_ call: @escaping (Engine) throws -> StudyStep) async {
        guard let client, !working, !syncing else { return }
        working = true
        defer { if self.client === client { working = false } }
        do {
            try await prepareModel(using: client)
            let step = try await client.study(call)
            guard self.client === client else { return }
            if let id = drafts.current?.course { drafts.discard(id) }
            show(step)
        } catch {
            if self.client === client { phase = .failed(Problem(error)) }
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
        guard let client, !working, !syncing else { return }
        working = true
        defer { if self.client === client { working = false } }
        do {
            try await prepareModel(using: client)
            let step = try await client.study { try $0.studyPractise(kc: kc) }
            guard self.client === client else { return }
            if let id = drafts.current?.course { drafts.discard(id) }
            replaceInput(nil)
            confidence = nil
            submitProblem = nil
            tab = .study
            show(step)
        } catch {
            mapProblem = Problem(error)
        }
    }

    /// Ask for the answer that cost this episode its grade to be marked a
    /// second time. If that passes it, the episode is shown as it now stands.
    func dispute(reason: String) async {
        guard let client, !working, !syncing, !disputing, case .evaluated(let shown) = phase, shown.canDispute else { return }
        let id = presentation
        disputing = true
        disputeProblem = nil
        defer { disputing = false }
        do {
            try await prepareModel(using: client)
            guard id == presentation, self.client === client else { return }
            let why = reason.trimmingCharacters(in: .whitespacesAndNewlines)
            let result = try await client.study { try $0.studyDispute(reason: why.isEmpty ? nil : why) }
            // The learner may have moved on while it was being marked.
            guard id == presentation, self.client === client, case .evaluated(let now) = phase, now == shown else { return }
            switch result {
            case .changed(let episode):
                phase = .evaluated(episode)
                secondMarking = .changed
                await refreshCourses()
            case .unchanged:
                secondMarking = .unchanged
            }
        } catch {
            if id == presentation { disputeProblem = Problem(error) }
        }
    }

    /// Ask for the source of `kc` to be put another way. The source itself
    /// stays on screen and stays what counts.
    func explain(_ kc: UInt32, style: ExplainStyle) async {
        guard let client, explaining == nil else { return }
        let id = presentation
        explaining = style
        explainProblem = nil
        defer { explaining = nil }
        do {
            try await prepareModel(using: client)
            let view = try await client.read { try $0.studyExplain(kc: kc, style: style) }
            guard presentation == id, self.client === client else { return }
            explanation = Explained(kc: kc, style: style, view: view)
        } catch {
            if presentation == id { explainProblem = Problem(error) }
        }
    }

    /// Ask a question about the source of `kc`. It is answered from that
    /// source or not at all, and changes nothing about the sitting. Returns
    /// whether it was answered, so the field can be cleared.
    func ask(_ kc: UInt32, question: String) async -> Bool {
        let question = question.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let client, !asking, !question.isEmpty else { return false }
        asking = true
        askProblem = nil
        defer { asking = false }
        do {
            try await prepareModel(using: client)
            let result = try await client.read { try $0.studyAsk(kc: kc, question: question) }
            asked = Asked(kc: kc, question: question, result: result)
            return true
        } catch {
            askProblem = Problem(error)
            return false
        }
    }

    func endSitting() async {
        guard let client, !working, !syncing, !planning else { return }
        working = true
        defer { if self.client === client { working = false } }
        wake?.cancel()
        if let summary = try? await client.study({ try $0.studyEnd() }), self.client === client {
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
            guard self.client === client, active?.id == fresh.course.id else { return }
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
            sortAreas(of: fresh)
        } catch {
            mapProblem = Problem(error)
        }
    }

    /// A course whose concepts have not all been sorted into areas is sorted
    /// the first time its map is opened, in the background. That asks the
    /// model once, so nothing is said if it cannot be done.
    private func sortAreas(of map: SkillMap) {
        let id = map.course.id
        guard !settings.demo, let client, modelStatus?.ready == true, map.nodes.contains(where: { $0.kc.area.isEmpty }),
              sortingTried.insert(id).inserted else { return }
        Task { [weak self] in
            guard let self else { return }
            do {
                try await self.prepareModel(using: client)
                _ = try await client.read { try $0.courseSortAreas(id: id) }
            } catch {
                return
            }
            if self.map?.course.id == id { await self.refreshMap() }
        }
    }

    /// The concept the step on the Study page is about, if it is about one.
    private var onScreen: UInt32? {
        guard case .step(let step) = phase else { return nil }
        switch step {
        case .probe(let probe), .placement(let probe, _, _): return probe.kc.id
        case .tell(let tell): return tell.kc.id
        case .idle: return nil
        }
    }

    /// Set concepts aside, or bring them back. Nothing is asked about a
    /// concept that is set aside, and what was learned about it is kept.
    func plan(_ ids: [UInt32], aside: Bool) async {
        guard let client, let map, !working, !syncing, !planning, !ids.isEmpty else { return }
        planning = true
        defer { planning = false }
        var out = Set(map.nodes.filter(\.aside).map(\.kc.id))
        if aside { out.formUnion(ids) } else { out.subtract(ids) }
        let course = map.course.id
        let list = out.sorted()
        do {
            _ = try await client.read { try $0.coursePlan(id: course, aside: list) }
        } catch {
            mapProblem = Problem(error)
            return
        }
        await refreshMap()
        await refreshCourses()
        guard self.client === client else { return }
        // The Study page may be showing a question about something that has
        // gone, or saying there is nothing to do when now there is.
        var stale = onScreen.map(out.contains) ?? false
        if case .step(.idle) = phase { stale = true }
        if stale {
            drafts.discard(course)
            replaceInput(nil)
            await next()
        }
    }

    // MARK: Courses

    func select(_ course: CourseSummary) async {
        guard let client, !working, !syncing, !planning else { return }
        working = true
        defer { if self.client === client { working = false } }
        if active?.id == course.id, case .step = phase {
            tab = .study
            return
        }
        do { _ = try await client.study { try $0.courseSelect(id: course.id) } }
        catch { courseProblem = Problem(error); return }
        guard self.client === client else { return }
        phase = .loading
        submitProblem = nil
        settings.lastCourse = course.id
        if built?.id == course.id { built = nil }
        draft = ""
        placed = nil
        map = nil
        await refreshCourses()
        guard self.client === client else { return }
        tab = .study
        working = false
        await next()
    }

    private static func line(_ event: IngestProgress, adding: Bool = false) -> String {
        switch event {
        case .fetching(let url): "Fetching \(url)"
        case .reading(let path): "Reading \((path as NSString).lastPathComponent)"
        case .writingSource: adding ? "Writing what the course is missing" : "Writing a source for this topic"
        case .chunked(let chars, _): "Read \(chars.formatted()) characters"
        case .extracting(let part, let parts, let attempt, let of, _, _):
            if attempt > 1 {
                "Some of that did not match the source, so trying again (attempt \(attempt) of \(of))"
            } else if parts > 1 {
                // A long source is read a part at a time.
                "Finding the key concepts (part \(part) of \(parts))"
            } else {
                "Finding the key concepts"
            }
        case .verified(let components, let links):
            "Found \(components) concepts and \(links) links between them, each checked against the source"
        }
    }

    var building: Bool {
        if case .running = ingest { return true }
        return false
    }

    /// Start from a topic. One idea becomes a course at once. A whole exam or
    /// subject is first split into parts to choose from, since one short
    /// course could only skim it. Returns whether a course was built.
    @discardableResult
    func addTopic(_ topic: String) async -> Bool {
        guard !syncing, !building, let client else { return false }
        ingestRun += 1
        let run = ingestRun
        ingest = .running(["Working out how much there is to cover"])
        // If this cannot be worked out, building the course says why.
        try? await prepareModel(using: client)
        let modules = (try? await client.read { try $0.topicModules(topic: topic) }) ?? []
        // Cancelled while that was being worked out.
        guard run == ingestRun else { return false }
        guard !modules.isEmpty else { return await runCourseCreate(.topic(topic: topic), run: run) }
        syllabus = Syllabus(topic: topic, modules: modules.map { .init(title: $0.title, covers: $0.covers, topic: $0.topic) })
        ingest = .idle
        return false
    }

    /// A course has already been built from this part of the syllabus.
    func started(_ module: Syllabus.Module) -> Bool {
        courses.contains { $0.origin == module.topic }
    }

    private func importProblem(_ error: Error) -> Problem {
        let reason = describe(error).lowercased()
        if ["disk is full","disk i/o","readonly database","unable to open database"].contains(where: reason.contains) {
            return Problem(message:"Couldn’t save to this device. Free up storage or restore write access, then retry your selection.")
        }
        return Problem(error)
    }

    /// Resolve auto-identified study material (extracting text from dropped files
    /// when needed) and build a course from it.
    @discardableResult
    func addMaterial(_ material: IdentifiedMaterial) async -> Bool {
        guard !syncing, !building else { return false }
        if case .files = material, packet == nil { return false }
        addedNote = nil
        let target = addingTo.flatMap { id in courses.first { $0.id == id } }
        guard addingTo == nil || target != nil else {
            courseProblem = Problem(message:"The destination is no longer available. Select a course again or start a new one.")
            return false
        }
        // A few words added to a course say what else it should cover; there is nothing to split.
        if case .topic(let topic) = material, target == nil { return await addTopic(topic) }
        ingestRun += 1
        let run = ingestRun
        ingest = .running([])
        do {
            let source: CourseSource
            if case .files = material, let packet {
                guard packet.problem == nil else { ingest = .idle; return false }
                source = .text(title:packet.title,origin:packet.origin,text:packet.text)
            } else {
                source = try await MaterialInput.resolve(material)
            }
            guard run == ingestRun else { return false }
            if let target { return await runCourseExtend(target, with: source, run: run) }
            return await runCourseCreate(source, run: run)
        } catch {
            if run == ingestRun { ingest = .failed(importProblem(error)) }
            return false
        }
    }

    /// Build a course from a source. This runs for as long as the model takes.
    @discardableResult
    func addCourse(_ source: CourseSource) async -> Bool {
        guard !syncing, !building else { return false }
        ingestRun += 1
        ingest = .running([])
        return await runCourseCreate(source, run: ingestRun)
    }

    /// Stop the course being built. Nothing of it is kept. A request already
    /// with the model cannot be recalled, so the engine drops its answer.
    func cancelIngest() {
        guard building else { return }
        ingestRun += 1
        reading?.cancel()
        client?.engine.courseBuildCancel()
        ingest = .idle
    }

    /// The build does not hold up study: the learner can go back to a course
    /// they already have, and the new one waits for them when it is ready.
    private func runCourseCreate(_ source: CourseSource, run: Int) async -> Bool {
        guard let client else {
            ingest = .idle
            return false
        }
        let relay = IngestRelay { [weak self] event in
            guard let self, run == self.ingestRun, case .running(let lines) = self.ingest else { return }
            self.ingest = .running(lines + [Self.line(event)])
        }
        do {
            try await prepareModel(using: client)
            guard run == ingestRun else { return false }
            let course = try await client.read { try $0.courseBuild(source: source, listener: relay) }
            guard self.client === client else { return false }
            #if MENO_PRIVATE_REVIEW
            afterSave?()
            #endif
            // A cancellation may race a successful SQLite commit. Reflect a
            // committed course so a retry cannot silently duplicate it.
            guard run == ingestRun else {
                await refreshCourses()
                built = course
                return true
            }
            ingest = .idle
            await refreshCourses()
            if (tab == .courses && !working) || course.active {
                // The learner waited for it, or has nothing else to study.
                await select(course)
            } else {
                built = course
                builtAdded = nil
            }
            return true
        } catch {
            if run == ingestRun { ingest = .failed(importProblem(error)) }
            return false
        }
    }

    /// Add to a course that exists. Like a build, it does not hold up study,
    /// and the course keeps everything the learner has done in it.
    private func runCourseExtend(_ target: CourseSummary, with source: CourseSource, run: Int) async -> Bool {
        guard let client else {
            ingest = .idle
            return false
        }
        let relay = IngestRelay { [weak self] event in
            guard let self, run == self.ingestRun, case .running(let lines) = self.ingest else { return }
            self.ingest = .running(lines + [Self.line(event, adding: true)])
        }
        do {
            try await prepareModel(using: client)
            guard run == ingestRun else { return false }
            let course = try await client.read { try $0.courseExtend(id: target.id, source: source, listener: relay) }
            guard self.client === client else { return false }
            #if MENO_PRIVATE_REVIEW
            afterSave?()
            #endif
            // A returned extension already committed, even if Cancel raced the callback.
            if run == ingestRun { ingest = .idle }
            if addingTo == target.id { addingTo = nil }
            let count = Int(course.components) - Int(target.components)
            await refreshCourses()
            if map?.course.id == course.id { map = nil }
            if tab == .courses {
                addedNote = "Added \(count) \(count == 1 ? "concept" : "concepts") to \(course.title)."
            } else {
                built = course
                builtAdded = count
            }
            // The step on screen stays as it is unless the course's first questions were still being asked.
            if course.active, !working { await next() }
            if self.client === client { drafts.reconcile() }
            return true
        } catch {
            if run == ingestRun { ingest = .failed(importProblem(error)) }
            return false
        }
    }

    /// Point the box at a course, so that what is put in it is added there.
    func add(to course: CourseSummary) {
        guard !syncing, !building, !submittingSource else { return }
        addingTo = course.id
        addedNote = nil
        if case .failed = ingest { ingest = .idle }
        tab = .courses
    }

    // MARK: Managing courses

    /// Run a change to the course list, then show the list as it now stands.
    private func manage(_ change: @escaping (Engine) throws -> Void) async -> Bool {
        // A study call in flight is part-way through a course; let it finish.
        guard let client, !working, !syncing, !planning else { return false }
        working = true
        defer { if self.client === client { working = false } }
        courseProblem = nil
        let was = active?.id
        do {
            try await client.read(change)
        } catch {
            courseProblem = Problem(error)
            return false
        }
        guard self.client === client else { return false }
        await refreshCourses()
        guard self.client === client else { return false }
        if let ready = built {
            // Renamed, or no longer there to open.
            built = courses.first { $0.id == ready.id }
        }
        if active?.id != was {
            phase = .loading
            // The course being studied went; the engine chose what follows.
            wake?.cancel()
            settings.lastCourse = active?.id
            draft = ""
            placed = nil
            map = nil
            selected = nil
            working = false
            await next()
        }
        return self.client === client
    }

    func changeGoal(_ course: CourseSummary, exam: Bool) async {
        guard exam != course.exam, !working, !syncing, !planning, let client else { return }
        if (active?.id == course.id && (!draft.isEmpty || picked != nil)) || drafts.contains(course.id) {
            courseProblem = Problem(message: "Finish or clear the answer in this course before changing its goal.")
            return
        }
        courseProblem = nil
        working = true
        defer { if self.client === client { working = false } }
        do {
            _ = try await client.study { try $0.courseGoal(id: course.id, exam: exam) }
            await refreshCourses()
            guard self.client === client else { return }
            if active?.id == course.id {
                map = nil
                draft = ""
                picked = nil
                confidence = nil
                submitProblem = nil
                placed = nil
                correction = nil
                worked = nil
                phase = .loading
                working = false
                await next()
            }
        } catch { courseProblem = Problem(error) }
    }

    @discardableResult
    func rename(course id: Int64, to title: String) async -> Bool {
        let renamed = await manage { _ = try $0.courseRename(id: id, title: title) }
        if renamed, map?.course.id == id { map = nil }
        return renamed
    }

    /// Put a course away. It keeps its history and can be restored.
    func archive(course id: Int64) async {
        if await manage({ try $0.courseArchive(id: id) }) { drafts.discard(id) }
    }

    func restore(course id: Int64) async {
        _ = await manage { _ = try $0.courseRestore(id: id) }
    }

    /// Remove a course and its history for good.
    func delete(course id: Int64) async {
        guard await manage({ try $0.courseDelete(id: id) }) else { return }
        drafts.discard(id)
        #if os(macOS)
        do { try videos.forget(id) }
        catch { courseProblem = Problem(message: "The course was deleted, but its videos couldn’t be removed. " + describe(error)) }
        #endif
    }

    func addSample() async {
        guard let client, !working, !syncing else { return }
        working = true
        defer { if self.client === client { working = false } }
        do {
            let course = try await client.study { try $0.courseAddSample(history: false) }
            guard self.client === client else { return }
            phase = .loading
            draft = ""
            placed = nil
            submitProblem = nil
            settings.lastCourse = course.id
            map = nil
            await refreshCourses()
            guard self.client === client else { return }
            tab = .study
            working = false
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
            // How far passing a component is trusted to refresh its prerequisites.
            let trust = (try? engine.mapGet().fireTrust).map { "FIRe trust in implicit prerequisite credit: κ = \(Format.percent($0))." }
            guard c.scored > 0, let loss = c.logLoss, let baseline = c.baselineLogLoss, let predicted = c.meanPredicted, let observed = c.observed else {
                let none = "\(c.episodes) closed episodes, none with a prediction to score yet. A prediction exists from a component's second review."
                return [none, trust].compactMap { $0 }.joined(separator: "\n")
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
            if let trust { lines.append(trust) }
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
