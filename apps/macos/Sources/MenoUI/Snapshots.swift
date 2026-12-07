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

        func id(_ slug: String) -> UInt32? {
            model.map?.nodes.first { $0.kc.slug == slug }?.kc.id
        }
        await model.refreshMap()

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
        }

        model.tab = .courses
        await model.refreshCourses()
        await shot("13-courses")

        // A new course starts with placement.
        await model.addSample()
        await shot("14-study-placement")

        for dark in [false, true] {
            model.settings.appearance = dark ? .dark : .light
            await render(SettingsView(model: model), size: CGSize(width: 540, height: 640), dark: dark, to: out.appendingPathComponent("15-settings-\(dark ? "dark" : "light").png"))
        }
        model.shutdown()
        return failures
    }

    /// Drive the engine through the bindings on a database file, with the
    /// offline model: build it, study, close it, open it again, and check the
    /// log still reproduces everything. Returns a report, or throws.
    public static func selfTest(databasePath: String) async throws -> String {
        let offline = ModelConfig(provider: .offline, apiKey: nil, model: nil, baseUrl: nil, refusalFallback: true)
        var lines: [String] = []
        do {
            let client = try await EngineClient.open(databasePath: databasePath, model: offline)
            let course = try await client.read { try $0.courseAddSample(history: true) }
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
