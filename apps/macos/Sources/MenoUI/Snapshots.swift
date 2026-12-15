#if os(macOS)
import AppKit
import MenoEngine
import SwiftUI

/// Renders each screen to a PNG, in light and dark, by driving the real
/// engine through the offline sample. For checking the app by eye without
/// clicking through it.
@MainActor
public enum Snapshots {
    private static var failures = 0

    /// Returns how many screens could not be rendered.
    public static func run(directory: String) async -> Int {
        let out = URL(fileURLWithPath: directory, isDirectory: true)
        try? FileManager.default.createDirectory(at: out, withIntermediateDirectories: true)
        let model = AppModel(demo: true)
        await model.start()

        func shot(_ name: String, height: CGFloat = 780) async {
            for dark in [false, true] {
                model.settings.appearance = dark ? .dark : .light
                await render(RootView(model: model), size: CGSize(width: 880, height: height), dark: dark, to: out.appendingPathComponent("\(name)-\(dark ? "dark" : "light").png"))
            }
        }

        /// A screen put together by hand, in the app's frame but without the
        /// refresh the real one runs, which would replace what was set up.
        func page(_ name: String, height: CGFloat = 780, @ViewBuilder _ content: () -> some View) async {
            for dark in [false, true] {
                model.settings.appearance = dark ? .dark : .light
                let view = VStack(spacing: 0) {
                    TopBar(model: model)
                    ScrollView {
                        content()
                            .frame(maxWidth: Metrics.appWidth)
                            .padding(.horizontal, 24)
                            .padding(.top, 28)
                            .padding(.bottom, 56)
                            .frame(maxWidth: .infinity)
                    }
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .background(Palette.page)
                .font(.ui(14))
                .foregroundStyle(Palette.foreground)
                .preferredColorScheme(model.settings.appearance.scheme)
                await render(view, size: CGSize(width: 880, height: height), dark: dark, to: out.appendingPathComponent("\(name)-\(dark ? "dark" : "light").png"))
            }
        }

        func id(_ slug: String) -> UInt32? {
            model.map?.nodes.first { $0.kc.slug == slug }?.kc.id
        }
        await model.refreshMap()

        if let course = model.active {
            for dark in [false, true] {
                model.settings.appearance = dark ? .dark : .light
                await render(VideoSheet(model: model, page: VideoPage(course: course)),
                             size: CGSize(width: 700, height: 480), dark: dark,
                             to: out.appendingPathComponent("24-videos-\(dark ? "dark" : "light").png"))
            }
        }

        // Whatever the engine puts first. With the sample history that is a
        // new component, which opens with its source.
        await shot("01-study-opening", height: 820)

        // A review, with an answer half written.
        if let kc = id("log-matching") { await model.practise(kc) }
        model.draft = "Matching needs the same index and the same term."
        model.confidence = 3
        await shot("02-study-question")

        // A partial answer is narrowed, and the first exchange stays in view.
        await model.submit()
        await shot("03-study-follow-up")

        // Marking failed: the answer is still in the box.
        model.draft = "The append request carries the preceding entry's index and term, and a mismatch is refused."
        model.submitProblem = .init(message: "request failed: the connection was lost", needsSettings: false)
        await shot("04-study-marking-failed")
        model.submitProblem = nil

        // The follow-up is answered and the episode closes.
        await model.submit()
        await shot("05-study-evaluation", height: 900)

        // The first answer fell short, so it can be marked a second time, and
        // the source can be put another way. The offline marker agrees with itself.
        if case .evaluated(let episode) = model.phase {
            await model.explain(episode.kc.id, style: .analogy)
            await model.dispute(reason: "")
            await shot("19-study-second-marking", height: 1080)
        }

        // Passing a dependent component refreshes its prerequisites.
        if let kc = id("leader-completeness") { await model.practise(kc) }
        model.draft = "A voter refuses a candidate whose log is less up to date than its own. The later last term wins; with equal last terms the longer log wins."
        model.confidence = 4
        await model.submit()
        await shot("06-study-evaluation-credit", height: 900)

        // Not knowing leads to the source, then a retest from another angle.
        if let kc = id("split-vote-prevention") { await model.practise(kc) }
        await model.giveUp()
        await shot("07-study-source", height: 860)
        if case .step(.tell(let tell)) = model.phase {
            await model.explain(tell.kc.id, style: .workedExample)
            await shot("20-study-source-explained", height: 1000)
        }
        await model.acknowledgeSource()
        await shot("08-study-retest")

        // A wrong belief the course anticipated.
        if let kc = id("log-matching") { await model.practise(kc) }
        model.draft = "Matching commands at one index mean the logs are identical."
        await model.submit()
        await shot("09-study-misconception", height: 900)

        await model.endSitting()
        await shot("10-study-paused")

        model.tab = .map
        await model.refreshMap()
        if let map = model.map {
            model.selected = map.nodes.first { $0.kc.slug == "leader-completeness" }?.kc.id
            await shot("11-map", height: 900)
            model.selected = map.nodes.first { $0.status == .inferred }?.kc.id
            await shot("12-map-locked-source", height: 820)

            // Part of the course set aside, then taken up again.
            let elections = map.nodes.filter { $0.kc.area == "Elections" }.map(\.kc.id)
            await model.plan(elections, aside: true)
            model.selected = elections.first
            await shot("12-map-set-aside", height: 900)
            await model.plan(elections, aside: false)
        }

        model.tab = .courses
        await model.refreshCourses()
        await shot("13-courses")

        // A long source being read in parts, with a course put away below. The
        // build does not hold up study, and the top bar says it is running.
        await model.addSample()
        if let extra = model.active?.id { await model.archive(course: extra) }
        model.tab = .courses
        model.ingest = .running(["Fetching https://raft.github.io/raft.pdf", "Read 90,783 characters", "Finding the key concepts (part 1 of 3)"])
        await shot("13-courses-building")
        model.tab = .study
        await shot("13-study-while-building")
        model.ingest = .idle
        for course in model.archived { await model.delete(course: course.id) }

        // The box pointed at a course, to add to it; then the addition done.
        if let course = model.active {
            model.add(to: course)
            await shot("13-courses-adding")
            model.addingTo = nil
            model.addedNote = "Added 12 concepts to \(course.title)."
            await shot("13-courses-added")
            model.addedNote = nil
            model.tab = .study
        }

        // A new course starts with placement.
        await model.addSample()
        await shot("14-study-placement")

        // Answers to choose from: the placement question, then a review with one picked.
        model.settings.multipleChoice = true
        model.applyAnswering()
        await model.giveUp()
        await shot("16-study-placement-choices")
        await model.skipPlacement()
        model.picked = 1
        model.confidence = 4
        await shot("17-study-choices")
        await model.choose()
        await shot("18-study-choice-marked", height: 900)

        for dark in [false, true] {
            model.settings.appearance = dark ? .dark : .light
            await render(SettingsView(model: model), size: CGSize(width: 540, height: 640), dark: dark, to: out.appendingPathComponent("15-settings-\(dark ? "dark" : "light").png"))
        }

        // A course with far more in it than the sample, fitted into view.
        await model.refreshMap()
        if let map = model.map {
            model.map = big(from: map)
            model.selected = 23
            await page("21-map-large", height: 1180) { SkillMapView(model: model) }
        }

        // A subject too broad for one course, split into parts to start from.
        let courses = model.courses
        model.syllabus = .init(topic: "I need to pass the LSAT", modules: [
            .init(title: "Logical reasoning: argument structure", covers: "Premises, conclusions, assumptions and how an argument is put together.", topic: "LSAT logical reasoning: argument structure"),
            .init(title: "Logical reasoning: flaws and fallacies", covers: "The recurring flaws in reasoning and how each one is recognised.", topic: "LSAT logical reasoning: flaws"),
            .init(title: "Conditional logic", covers: "Sufficient and necessary conditions, contrapositives and chains.", topic: "LSAT conditional logic"),
            .init(title: "Reading comprehension", covers: "Passage structure, the author's view and inference questions.", topic: "LSAT reading comprehension"),
        ])
        await page("22-courses-syllabus", height: 900) { CoursesView(model: model) }
        model.syllabus = nil

        // Nothing added yet: the app opens here.
        model.courses = []
        await page("23-first-run") { CoursesView(model: model) }
        model.courses = courses

        model.shutdown()
        return failures
    }

    /// The sample's nodes stood in for a bigger course: 44 concepts in 7 layers.
    private static func big(from map: SkillMap) -> SkillMap {
        let titles = [
            "Clocks and ordering", "Failure models", "Message delivery", "State machines", "Quorums",
            "Leader election", "Terms", "Heartbeats", "Election timeouts", "Vote requests", "Log entries", "Log indexes",
            "Appending entries", "Log matching", "Consistency check", "Follower repair", "Commit index", "Majority commit", "Applying entries", "Client requests",
            "Leader completeness", "Election restriction", "Split votes", "Stale leaders", "Term comparison", "Duplicate requests", "Read-only requests", "Lease reads",
            "Membership changes", "Joint consensus", "Single-server changes", "Learners", "Snapshots", "Log compaction", "Installing snapshots",
            "Linearizability", "Exactly-once semantics", "Session tracking", "Leadership transfer", "Pre-vote",
            "Batching", "Pipelining", "Disk durability", "Recovery",
        ]
        let sizes = [5, 7, 8, 8, 7, 5, 4]
        let areas = ["Clocks and Failure Models", "Elections and Terms", "The Replicated Log", "Committing and Applying Entries", "Safety Arguments", "Membership and Compaction", "Clients and Performance"]
        var nodes: [KcNode] = []
        var edges: [KcEdge] = []
        var starts: [Int] = []
        for (layer, size) in sizes.enumerated() {
            starts.append(nodes.count)
            for row in 0..<size {
                let index = nodes.count
                let like = map.nodes[(index * 5 + layer) % map.nodes.count]
                let kc = KcBrief(id: UInt32(index + 1), slug: "kc-\(index + 1)", title: titles[index], statement: like.kc.statement,
                                 kind: like.kc.kind, area: areas[layer], level: like.kc.level, levelLabel: like.kc.levelLabel, recall: like.kc.recall, inferred: like.kc.inferred)
                nodes.append(KcNode(kc: kc, status: like.status, aside: false, belief: like.belief, stabilityDays: like.stabilityDays, dueMs: like.dueMs,
                                    gates: like.gates, lapses: like.lapses, layer: UInt32(layer), order: UInt32(row), canPractise: like.canPractise,
                                    practiseBlocked: like.practiseBlocked, source: like.source, sourceLocked: like.sourceLocked, misconceptions: []))
                guard layer > 0 else { continue }
                let before = sizes[layer - 1]
                for step in 0..<(row % 3 == 0 ? 2 : 1) {
                    let parent = starts[layer - 1] + (row * before / size + step) % before
                    edges.append(KcEdge(prereq: UInt32(parent + 1), dependent: UInt32(index + 1), weight: step == 0 ? 0.8 : 0.4))
                }
            }
        }
        let standing = areas.map { name in
            let inArea = nodes.filter { $0.kc.area == name }
            return AreaSummary(name: name, components: UInt32(inArea.count), setAside: 0,
                               mastered: UInt32(inArea.filter { $0.status == .mastered }.count), unstarted: UInt32(inArea.filter { $0.status == .new }.count))
        }
        return SkillMap(course: map.course, areas: standing, nodes: nodes, edges: edges, fireTrust: map.fireTrust, logLoss: map.logLoss,
                        scored: map.scored, targetRecall: map.targetRecall, nowMs: map.nowMs)
    }

    /// Drive the engine through the bindings on a database file, with the
    /// offline model: build it, study, close it, open it again, and check the
    /// log still reproduces everything. Returns a report, or throws.
    public static func selfTest(databasePath: String) async throws -> String {
        let offline = ModelConfig(provider: .offline, apiKey: nil, model: nil, baseUrl: nil, refusalFallback: true,
                                  reasoningEffort: nil, serviceTier: nil)
        var lines: [String] = []
        try await ModelConnectionChecks.run()
        lines.append("model connection: verified key detection, loopback state, and signed ChatGPT identity")
        try await MaterialInput.selfCheck()
        lines.append("material input: verified URL, topic, notes, and file auto-identification")
        do {
            let client = try await EngineClient.open(databasePath: databasePath, model: offline)
            let course = try await client.read { try $0.courseAddSample(history: true) }
            try await VideoChecks.run(client: client, course: course)
            lines.append("videos: verified Astra-only plan, offline rejection, voice selection, pacing, appearance, scene lookup, replacement, removal and unchanged history")
            lines.append("created \(course.title): \(course.components) components, \(course.mastered) mastered, \(course.due) due")
            let map = try await client.read { try $0.mapGet() }
            lines.append("map: \(map.nodes.count) nodes, \(map.edges.count) edges, statuses \(map.nodes.map { "\($0.status)" }.joined(separator: " "))")
            guard let due = map.nodes.first(where: { $0.status == .due }) else { throw CocoaError(.featureUnsupported) }
            guard case .probe(let probe) = try await client.study({ try $0.studyPractise(kc: due.kc.id) }) else { throw CocoaError(.featureUnsupported) }
            let result = try await client.study { try $0.studySubmit(answer: "I am not sure, something about the log.", confidence: 2, latencyMs: 9_000) }
            lines.append("asked about \(probe.kc.title); answer marked \(result.attempt.map { "\($0.verdict) \($0.hits)/\($0.points)" } ?? "unmarked")")
        }
        // The first engine is gone. Everything now comes from the file.
        let client = try await EngineClient.open(databasePath: databasePath, model: offline)
        let courses = try await client.read { try $0.courseList() }
        let replay = try await client.read { try $0.engineReplay() }
        lines.append("reopened: \(courses.count) course(s); replayed \(replay.events) events to \(replay.reviews) reviews")
        // A question shown and never answered is asked afresh; that is the engine's rule.
        let step = try await client.study { try $0.studyNext() }
        let shown = switch step {
        case .probe(let probe): "a question on \(probe.kc.title)"
        case .placement: "a placement question"
        case .tell(let tell): "the source for \(tell.kc.title)"
        case .idle: "nothing due"
        }
        lines.append("next after reopening: \(shown)")

        // Setting aside the current question can close a partially answered
        // review and legitimately change its level. Exercise a different area
        // so this checks a plan change with no grading side effects.
        let activeArea: String? = switch step {
        case .probe(let probe), .placement(let probe, _, _): probe.kc.area
        case .tell(let tell): tell.kc.area
        case .idle: nil
        }
        let whole = try await client.read { try $0.mapGet() }
        guard whole.areas.count > 1,
              let area = whole.areas.last(where: { !$0.name.isEmpty && $0.name != activeArea }) else {
            throw CheckError("The sample needs another area to test plan changes.")
        }
        let inArea = whole.nodes.filter { $0.kc.area == area.name }.map(\.kc.id)
        let trimmed = try await client.read { try $0.coursePlan(id: whole.course.id, aside: inArea) }
        let trimmedMap = try await client.read { try $0.mapGet() }
        let restored = try await client.read { try $0.coursePlan(id: whole.course.id, aside: []) }
        let restoredMap = try await client.read { try $0.mapGet() }
        let levels = { (map: SkillMap) in map.nodes.map { "\($0.kc.id):\($0.kc.level)" } }
        guard !inArea.isEmpty, trimmed.setAside == UInt32(inArea.count), trimmed.components + trimmed.setAside == whole.course.components,
              trimmedMap.nodes.filter(\.aside).map(\.kc.id).sorted() == inArea.sorted(),
              restored.setAside == 0, restored.components == whole.course.components,
              levels(trimmedMap) == levels(whole), levels(restoredMap) == levels(whole) else {
            throw CheckError("Changing the plan altered the sample's levels or set aside the wrong concepts.")
        }
        lines.append("plan: set aside \(area.name) (\(inArea.count) of \(whole.course.components) concepts), then brought it back as it was")

        // A second course is built beside the one being studied, then renamed,
        // put away, brought back and deleted. The first is untouched throughout.
        struct CheckError: LocalizedError {
            let errorDescription: String?
            init(_ message: String) { errorDescription = message }
        }
        let notes = "Water boils when its vapour pressure equals the pressure of the air around it. "
            + "Air pressure falls as you climb, so water boils at a lower temperature on a mountain than at the coast. "
            + "Food therefore takes longer to cook at altitude, because the water never gets as hot. "
            + "A pressure cooker raises the pressure inside the pot, which raises the boiling point and shortens cooking time."
        let quiet = IngestRelay { _ in }
        let source = CourseSource.text(title: "Boiling", origin: "Pasted notes", text: notes)
        let built = try await client.read { try $0.courseBuild(source: source, listener: quiet) }
        guard !built.active, try await client.read({ try $0.courseList() }).count == courses.count + 1 else {
            throw CheckError("A course built in the background took the place of the one being studied.")
        }
        // More notes are added to it. It keeps its name and what it had.
        // Use concrete facts the offline extractor can turn into questions.
        // An outline with no supported facts needs a connected model.
        let more = "Condensation occurs when water vapour cools to the dew point. "
            + "Ice forms when liquid water freezes at a sufficiently low temperature. "
            + "Evaporation occurs when molecules escape from the surface of liquid water. "
            + "Water droplets form on the underside of a cool lid above a boiling pot."
        let grown = try await client.read { try $0.courseExtend(id: built.id, source: .text(title: nil, origin: "Pasted notes", text: more), listener: quiet) }
        guard grown.title == built.title, grown.components > built.components, !grown.active else {
            throw CheckError("Adding notes to a course did not add to it.")
        }
        lines.append("courses: added notes to \(built.title), \(built.components) components became \(grown.components)")
        let renamed = try await client.read { try $0.courseRename(id: built.id, title: "Boiling at altitude") }
        try await client.read { try $0.courseArchive(id: built.id) }
        let away = try await client.read { try $0.courseArchived() }
        guard renamed.title == "Boiling at altitude", away.map(\.id) == [built.id],
              try await client.read({ try $0.courseList() }).count == courses.count else {
            throw CheckError("Renaming or archiving a course did not take effect.")
        }
        _ = try await client.read { try $0.courseRestore(id: built.id) }
        try await client.read { try $0.courseDelete(id: built.id) }
        let left = try await client.read { try $0.courseList() }
        let replayAfter = try await client.read { try $0.engineReplay() }
        guard left.map(\.id) == courses.map(\.id), try await client.read({ try $0.courseArchived() }).isEmpty, replayAfter.events >= replay.events else {
            throw CheckError("Deleting a course disturbed another one.")
        }
        lines.append("courses: built \(built.title) in the background (\(built.components) components), renamed, archived, restored and deleted it; \(left.count) course(s) remain")
        // A build that is called off stores nothing.
        client.engine.courseBuildCancel()
        // Called on the engine's own thread, so the build sees it at its next step.
        final class Canceller: IngestListener, @unchecked Sendable {
            let engine: Engine
            init(_ engine: Engine) { self.engine = engine }
            func progress(event: IngestProgress) { engine.courseBuildCancel() }
        }
        let canceller = Canceller(client.engine)
        let cancelled = try? await client.read { try $0.courseBuild(source: source, listener: canceller) }
        guard cancelled == nil, try await client.read({ try $0.courseList() }).count == left.count else {
            throw CheckError("A cancelled course build left a course behind.")
        }
        lines.append("cancel: a build called off part-way stored nothing")
        // No CKContainer or account access. Exercise the generated native bridge
        // on two explicitly temporary databases independent of the supplied file.
        let a = try await EngineClient.open(databasePath: nil, model: offline)
        let b = try await EngineClient.open(databasePath: nil, model: offline)
        let sample = try a.engine.courseAddSample(history: false)
        _ = try a.engine.courseGoal(id: sample.id, exam: true)
        _ = try a.engine.studyNext()
        _ = try a.engine.studySkipPlacement()
        let first = try a.engine.syncExchange(account: "fixture", incoming: [])
        let imported = try b.engine.syncExchange(account: "fixture", incoming: first.revisions)
        guard imported.changed, try b.engine.courseList().first?.exam == true,
              case .probe(let resumed) = try b.engine.studyNext(), resumed.options.count == 4 else {
            throw CheckError("Exam course did not resume on the second device.")
        }
        _ = try b.engine.studyChoose(option: 0, confidence: nil, latencyMs: 3000)
        let reply = try b.engine.syncExchange(account: "fixture", incoming: [])
        let received = try a.engine.syncExchange(account: "fixture", incoming: reply.revisions)
        let repeated = try a.engine.syncExchange(account: "fixture", incoming: reply.revisions)
        guard received.changed, !repeated.changed,
              try a.engine.engineReplay() == b.engine.engineReplay(),
              let version = try a.engine.historyVersions().first else {
            throw CheckError("Synced histories failed replay or duplicate delivery.")
        }
        _ = try a.engine.recoverHistory(hash: version.hash)
        guard try a.engine.courseList().count == 2 else { throw CheckError("Recovery replaced the original.") }
        lines.append("sync: two temporary engines, exam resume, duplicate delivery, replay and recovery passed")
        return lines.joined(separator: "\n")
    }

    private static func render(_ view: some View, size: CGSize, dark: Bool, to url: URL) async {
        let appearance = NSAppearance(named: dark ? .darkAqua : .aqua)
        let host = NSHostingView(rootView: view.frame(width: size.width, height: size.height))
        let window = NSWindow(contentRect: NSRect(origin: .zero, size: size), styleMask: [.borderless], backing: .buffered, defer: false)
        window.appearance = appearance
        window.contentView = host
        host.frame = NSRect(origin: .zero, size: size)
        host.layoutSubtreeIfNeeded()
        // Give SwiftUI a few turns of the run loop to settle state and layout.
        try? await Task.sleep(for: .milliseconds(350))
        host.layoutSubtreeIfNeeded()
        guard let bitmap = host.bitmapImageRepForCachingDisplay(in: host.bounds) else {
            failures += 1
            return
        }
        host.cacheDisplay(in: host.bounds, to: bitmap)
        do {
            guard let png = bitmap.representation(using: .png, properties: [:]) else { throw CocoaError(.fileWriteUnknown) }
            try png.write(to: url)
            print("wrote \(url.path)")
        } catch {
            failures += 1
            print("could not write \(url.path): \(error.localizedDescription)")
        }
        window.contentView = nil
    }
}
#endif
