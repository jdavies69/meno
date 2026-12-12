#if MENO_PRIVATE_REVIEW
import AppKit
import SwiftUI
import MenoEngine
import SQLite3

private struct Check: Error { let message: String; init(_ message: String) { self.message = message } }
private func expect(_ ok: Bool, _ reason: String) throws { if !ok { throw Check(reason) } }

@MainActor
private struct Sample: View {
    @Bindable var model: AppModel
    var body: some View {
        VStack(spacing: 22) {
            HStack {
                Text("Meno · Private review").font(.headline)
                Spacer()
                Text("Offline · fictional course").foregroundStyle(.secondary)
            }
            Divider()
            StudyView(model: model)
            Spacer(minLength: 0)
            Text("Number to choose    Return to check    ⌘. Cancel    ⌘[ Pause    ⌘] Resume")
                .font(.callout).foregroundStyle(.secondary)
        }
        .padding(26).frame(width: 740, height: 710)
        .background(Color(nsColor: .windowBackgroundColor))
    }
}

@main @MainActor
final class PrivateReview: NSObject, NSApplicationDelegate {
    static let delegate = PrivateReview()
    var window: NSWindow!
    var directory: URL!
    let fs = FileManager.default
    static func main() {
        let app = NSApplication.shared
        app.delegate = delegate
        app.run()
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { true }
    func applicationWillTerminate(_ notification: Notification) { cleanup() }
    func cleanup() { if let directory { try? fs.removeItem(at: directory) } }

    func applicationDidFinishLaunching(_ notification: Notification) {
        Task {
            do { try await run() }
            catch { print("FAIL", error); cleanup(); exit(1) }
        }
    }

    func question(_ m: AppModel) throws -> ProbeView {
        guard case .step(.probe(let q)) = m.phase else { throw Check("Expected question, got \(m.phase)") }
        return q
    }

    func seed(_ m: AppModel) async throws {
        m.settings.returnChecksAnswer = true
        m.settings.showConfidence = false
        let appearance = m.settings.appearance
        await m.start()
        try expect(m.startupError == nil && m.courses.isEmpty && m.phase == .empty && !m.demo &&
                   appearance == m.settings.appearance && m.settings.returnChecksAnswer && !m.settings.showConfidence &&
                   m.settings.modelConfig().provider == .offline, "Unexpected startup seed or settings")
        await m.addSample()
        guard let course = m.active else { throw Check("Missing sample") }
        await m.changeGoal(course, exam: true)
        guard case .step(.placement) = m.phase else { throw Check("Expected placement") }
        await m.skipPlacement()
        try expect(try question(m).options.count == 4, "Missing choices")
    }

    func key(_ text: String, _ code: UInt16, _ flags: NSEvent.ModifierFlags = []) async throws {
        let e = NSEvent.keyEvent(with: .keyDown, location: .zero, modifierFlags: flags,
            timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: window.windowNumber,
            context: nil, characters: text, charactersIgnoringModifiers: text, isARepeat: false, keyCode: code)!
        try expect(window.performKeyEquivalent(with: e), "Unhandled key \(code)")
        try await Task.sleep(for: .milliseconds(300))
    }

    func run() async throws {
        let args = CommandLine.arguments
        let test = args.contains("--self-test")
        let seedOnly = args.count == 3 && args[1] == "--fixture"
        let token = seedOnly ? UUID(uuidString: args[2])! : UUID()
        let root = fs.temporaryDirectory.appendingPathComponent("MenoReview-" + token.uuidString)
        let db = root.appendingPathComponent("sample.sqlite").path
        let record = root.appendingPathComponent("display.json")
        let m = AppModel(reviewPath: db)
        if test {
            // The fixture process exits completely before the parent opens SQLite.
            let p = Process()
            p.executableURL = Bundle.main.executableURL
            p.arguments = ["--fixture", token.uuidString]
            try p.run()
            p.waitUntilExit()
            try expect(p.terminationStatus == 0, "Fixture process failed")
            directory = root
            var handle: OpaquePointer?
            try expect(sqlite3_open_v2(db, &handle, SQLITE_OPEN_READWRITE, nil) == SQLITE_OK, "Missing DB")
            let legacy = """
            BEGIN;
            DROP TABLE sync_success_v3; DROP TABLE sync_identity; DROP TABLE sync_course; DROP TABLE sync_event; DROP TABLE sync_revision;
            DROP TABLE sync_pass_v2; DROP TABLE sync_echo_v2; DROP TABLE sync_nodes_v2;
            DROP TABLE sync_stage_v2; DROP TABLE sync_conflicts_v2;
            ALTER TABLE course DROP COLUMN archived_ms; ALTER TABLE kc DROP COLUMN area;
            COMMIT;
            """
            let rc = sqlite3_exec(handle, legacy, nil, nil, nil)
            let msg = String(cString: sqlite3_errmsg(handle))
            sqlite3_close(handle)
            try expect(rc == SQLITE_OK, msg)
            await m.start()
            let q = try question(m)
            let display = try JSONDecoder().decode([String].self, from: Data(contentsOf: record))
            try expect([q.question] + q.options == display && m.active?.exam == true, "Display changed after migration")
            print("PASS separate process quit, legacy migration, reopened exact order", display)
        } else {
            try fs.createDirectory(at: root, withIntermediateDirectories: false, attributes: [.posixPermissions: 0o700])
            directory = root
            try await seed(m)
            if seedOnly {
                let q = try question(m)
                try JSONEncoder().encode([q.question] + q.options).write(to: record)
                print("PASS unseeded startup, explicit fictional course, exam goal and placement")
                m.shutdown()
                exit(0)
            }
        }
        let host = NSHostingView(rootView: Sample(model: m))
        window = NSWindow(contentRect: NSRect(x: 0,y: 0,width: 740,height: 710), styleMask: [.titled,.closable],
                          backing: .buffered, defer: false)
        window.contentView = host
        window.title = "Meno · Offline review only"
        window.isReleasedWhenClosed = false
        if !test {
            m.shutdown()
            try await enrollment(root, test: false)
            NSApp.setActivationPolicy(.regular)
            window.center()
            window.makeKeyAndOrderFront(nil)
            NSApp.activate(ignoringOtherApps: true)
            return
        }
        window.setFrameOrigin(NSPoint(x: -20000,y: -20000))
        window.orderBack(nil)
        try await Task.sleep(for: .milliseconds(650))
        let q = try question(m)
        guard q.question.contains("seven members"), let index = q.options.firstIndex(of: "4") else { throw Check(q.question) }
        let number = String(index + 1), code = UInt16(18 + index)
        try await key(number, code)
        try expect(m.picked == UInt32(index), "Shortcut selection")
        host.layoutSubtreeIfNeeded()
        let bitmap = host.bitmapImageRepForCachingDisplay(in: host.bounds)!
        host.cacheDisplay(in: host.bounds, to: bitmap)
        try bitmap.representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: "sample.png"), options: .atomic)
        var release: CheckedContinuation<Void, Never>?
        m.beforeAnswer = { await withCheckedContinuation { release = $0 } }
        try await key("\r",36)
        try expect(m.preparingAnswer && release != nil, "Missing preflight")
        m.reviewZone = MockZone()
        await m.reviewSync()
        try expect(m.approvalID == nil && !m.syncing, "Sync allowed during grade")
        try await key(".",47,.command)
        release?.resume(); release = nil
        m.beforeAnswer = nil
        try await Task.sleep(for: .milliseconds(350))
        try expect(try question(m) == q && !m.working, "Cancelled answer advanced")
        let oldID = m.presentation
        try await key("[",33,.command)
        guard case .paused = m.phase else { throw Check("Pause failed") }
        try await key("]",30,.command)
        try expect(try question(m).options == q.options && m.picked == nil && !m.canAnswer(oldID), "Back leaked selection")
        m.showSettings = true
        try expect(!m.canAnswer(m.presentation), "Hidden answer shortcut")
        m.showSettings = false
        print("PASS native number, Return, Cmd-period before dispatch, Cmd-[ pause, Cmd-] resume")
        let zone = MockZone()
        m.reviewZone = zone
        try await confirmed(m)
        try expect(m.syncNote.hasPrefix("Synced"), m.syncNote)
        let peer = AppModel(reviewPath: root.appendingPathComponent("peer.sqlite").path)
        peer.reviewZone = zone
        await peer.start()
        try await confirmed(peer)
        guard let other = peer.active else { throw Check(peer.syncNote) }
        await peer.changeGoal(other, exam: false)
        try await confirmed(peer)
        try await key(number,code)
        var recorded: ClosedEpisode?
        m.afterAnswer = { result in
            if case .closed(let episode) = result.outcome { recorded = episode }
            await withCheckedContinuation { release = $0 }
        }
        try await key("\r",36)
        try expect(release != nil && m.working, "Delayed commit missing \(String(describing: m.submitProblem))")
        try expect(recorded?.question == q.question && recorded?.answer == "4" && recorded?.verdict == .pass,
                   "Different question graded: \(String(describing: recorded))")
        print("PASS exact recorded turn", recorded!.question, "key", number, "answer", recorded!.answer!, recorded!.verdict!)
        await m.changeGoal(m.active!, exam: false)
        try expect(m.active?.exam == true, "Busy goal switch raced")
        m.shutdown()
        await m.start()
        let current = m.phase
        release?.resume(); release = nil
        m.afterAnswer = nil
        try await Task.sleep(for: .milliseconds(300))
        try expect(current == m.phase && !m.working, "Late callback overwrote restarted controller")
        print("PASS delayed grade across controller restart, busy goal switch blocked")
        await zone.hideLast(true)
        try await confirmed(m)
        try expect(m.syncNote.hasPrefix("Sync incomplete") && m.active?.exam == true, "Partial pull lost local goal: \(m.syncNote)")
        await zone.hideLast(false)
        try await confirmed(m)
        try await confirmed(peer)
        try expect(m.syncNote.hasPrefix("Synced") && m.active?.exam == peer.active?.exam, m.syncNote)
        guard let previous = m.versions.first(where: { $0.conflict && !$0.current }) else { throw Check("Missing conflict \(m.versions)") }
        let original = m.active!
        await m.recover(previous)
        try expect(m.courses.count == 2 && m.courses.contains { $0.id == original.id && $0.exam == original.exam } &&
                   m.courses.contains { $0.id != original.id && $0.exam == previous.exam }, "Recovery overwrote course")
        print("PASS interrupted pull, retry, converged goals, recovered separate copy", original.exam, previous.exam)
        peer.shutdown()
        m.shutdown()
        let twins = AppModel(reviewPath: root.appendingPathComponent("twins.sqlite").path)
        try await seed(twins)
        let first = twins.active!, firstQuestion = try question(twins)
        await twins.addSample()
        await twins.changeGoal(twins.active!, exam: true)
        await twins.skipPlacement()
        try expect(try question(twins).options == firstQuestion.options && twins.active?.id != first.id, "Twin setup")
        twins.picked = 2
        let stale = twins.presentation
        await twins.select(first)
        try expect(try question(twins).question == firstQuestion.question && twins.picked == nil &&
                   !twins.canAnswer(stale) && twins.active?.id == first.id, "Selection leaked between matching prompts")
        twins.shutdown()
        print("PASS identical prompts in two courses invalidate pending action and selection")
        try await enrollment(root, test: true)
        try await HistoryHarness.main()
        cleanup()
        print("PASS complete")
        exit(0)
    }
}
private struct EnrollmentSample: View {
    let first: AppModel
    let second: AppModel
    @State var other = false
    @State private var reviewing = false

    var body: some View {
        let model = other ? second : first
        VStack(alignment: .leading, spacing: 14) {
            HStack {
                Text("Meno · Library sync").font(.title2.bold())
                Spacer()
                Label("Offline simulation", systemImage: "lock.fill").foregroundStyle(.secondary)
            }
            Picker("Device", selection: $other) {
                Text("Mac · first device").tag(false)
                Text("iPad · second device").tag(true)
            }.pickerStyle(.segmented).disabled(model.syncing || model.approvalID != nil)
            ScrollView {
                LibraryEnrollment(model: model, reviewing: $reviewing)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(3)
            }.id(other)
            Divider()
            Text("Fictional courses and a simulated account. Close to discard both stores.")
                .foregroundStyle(.secondary).font(.callout)
        }
        .padding(24).frame(width: 560, height: 720)
        .background(Color(nsColor: .windowBackgroundColor))
    }
}

@MainActor
private func confirmed(_ model: AppModel) async throws {
    await model.reviewSync()
    guard let id = model.approvalID else { throw Check("Review blocked: \(model.syncNote)") }
    await model.confirmSync(id)
}

@MainActor
private extension PrivateReview {
    func fixtures(_ root: URL) async throws -> (AppModel, AppModel, MockZone) {
        let zone = MockZone()
        let first = AppModel(reviewPath: root.appendingPathComponent("mac.sqlite").path)
        let second = AppModel(reviewPath: root.appendingPathComponent("ipad.sqlite").path)
        do {
            let e = try Engine.open(config: EngineConfig(dbPath: first.settings.databasePath, model: first.settings.modelConfig()))
            for title in ["Fall seminar", "Consensus lab", "Distributed systems"] {
                let c = try e.courseAddSample(history: true)
                _ = try e.courseRename(id: c.id, title: title)
                if title == "Fall seminar" { try e.courseArchive(id: c.id) }
            }
        }
        first.reviewZone = zone
        second.reviewZone = zone
        let attach = Task { await first.start() }
        await first.start()
        await attach.value
        await second.start()
        await first.loadVersions()
        await second.loadVersions()
        return (first, second, zone)
    }

    // Reopen the real SQLite file before Study has a chance to append
    // scheduling events or issue another probe. Compare the entire preview.
    func verifyRestart(_ model: AppModel) throws {
        guard let expected = model.library else { throw Check("No local summary") }
        let titles = model.courses.map(\.title).sorted()
        let history = model.versions.map(\.hash).sorted()
        model.shutdown()
        let e = try Engine.open(config: EngineConfig(dbPath: model.settings.databasePath, model: model.settings.modelConfig()))
        let stored = try e.librarySummary(account: nil)
        try expect(stored == expected, "Restart mismatch: \(expected) -> \(stored)")
        try expect(try e.courseList().map(\.title).sorted() == titles, "Restart changed course identities")
        try expect(try e.historyVersions().map(\.hash).sorted() == history, "Restart changed recovery versions")
        print("PASS independent reopen before study", stored.pending, "pending,", stored.transcripts, "transcript entries")
    }

    func enrollment(_ root: URL, test: Bool) async throws {
        let (a,b,zone) = try await fixtures(root)
        var host = NSHostingView(rootView: EnrollmentSample(first: a, second: b))
        window.contentView = host
        window.setContentSize(NSSize(width: 560, height: 720))
        window.title = "Meno · Private enrollment review"
        guard test else { return }
        func capture(_ name: String) throws {
            host.layoutSubtreeIfNeeded()
            guard let rep = host.bitmapImageRepForCachingDisplay(in: host.bounds) else { throw Check("Display") }
            host.cacheDisplay(in: host.bounds, to: rep)
            try rep.representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: name + ".png"), options: .atomic)
        }
        func waitForPage() async throws {
            for _ in 0..<150 {
                if await zone.waiting() { return }
                try await Task.sleep(for: .milliseconds(20))
            }
            throw Check("Expected delayed response")
        }
        guard let local = a.library else { throw Check(a.syncNote) }
        try expect(local.active == 2 && local.archived == 1 && local.pending == 3 && !local.bound &&
                   local.transcripts > 0 && local.uploadBytes > local.sourceBytes, "Unexpected summary \(local)")
        try expect(await zone.identityReads == 0, "Silent account check")
        print("PASS local aggregates", local.active, local.archived, local.transcripts, local.sourceBytes, local.uploadBytes)
        try await Task.sleep(for: .milliseconds(450))
        try await key("i",34,[.command,.shift])
        guard let stale = a.approvalID else { throw Check("No native review: \(a.syncNote)") }
        try expect(await zone.totals() == [0,0,0,0], "Review transferred data")
        try capture("enrollment")
        try await key("\u{1b}",53)
        try expect(a.approvalID == nil, "Cancel retained consent")
        await a.reviewSync()
        await a.confirmSync(stale)
        try expect(await zone.totals() == [0,0,0,0], "Stale confirmation")
        await zone.switchAccount()
        await a.confirmSync(a.approvalID!)
        try expect(a.library?.bound == false && !a.syncNote.contains("owner-"), "Bound changed target")
        try expect(await zone.totals() == [0,0,0,0], "Account changed before confirmation")
        await zone.restoreOwner()
        a.reviewSpace = { 0 }
        await a.reviewSync()
        try expect(a.approvalID == nil && a.syncNote.contains("Free space"), "Insufficient space")
        a.reviewSpace = nil
        await zone.interruptAfterOne()
        await a.reviewSync()
        try await Task.sleep(for: .milliseconds(280))
        try await key("s",1,[.command,.shift])
        try expect(a.library?.unfinished == true && a.library?.completed == nil && a.library?.pending == 2, a.syncNote)
        try capture("retry")
        try verifyRestart(a)
        await a.start()
        await a.loadVersions()
        // Opening Study can issue a newly due probe. A new transcript is
        // legitimately pending even when the earlier receipt is intact.
        guard let reopened = a.library else { throw Check(a.syncNote) }
        let newEntries = reopened.transcripts - local.transcripts
        try expect(reopened.unfinished && (0...1).contains(newEntries) && reopened.pending == 2 + newEntries,
                   "Unexpected work on restart: \(reopened)")
        print("PASS restart", reopened.pending, "pending including", newEntries, "new transcript entries")
        await zone.switchAccount()
        await a.reviewSync()
        try expect(a.approvalID == nil && !a.syncNote.contains("owner-"), "Different account accepted")
        try expect(await zone.saved == 1, "Cross-owner save")
        await zone.restoreOwner()
        try await confirmed(a)
        try expect(await zone.saved == 1 + Int(reopened.pending), "Retry count did not match review")
        try expect(await zone.repeatedSaves == 0, "Retry resent accepted upload")
        guard let success = a.library?.completed else { throw Check(a.syncNote) }
        try expect(a.library?.pending == 0 && a.library?.unfinished == false, "Completion status")
        print("PASS native review, Escape, stale consent, account change, space, interrupted upload, restart and receipt retry")
        try await Task.sleep(for: .milliseconds(250))
        try capture("complete")
        host = NSHostingView(rootView: EnrollmentSample(first: a, second: b, other: true))
        window.contentView = host
        await zone.holdPage()
        await b.reviewSync()
        try await Task.sleep(for: .milliseconds(350))
        try capture("second")
        let id = b.approvalID!
        let delayed = Task { await b.confirmSync(id) }
        try await waitForPage()
        let phase = b.phase
        await b.start()
        await b.confirmSync(id)
        await b.addSample()
        try expect(b.syncing && b.phase == phase && b.courses.isEmpty, "New scene replaced import")
        try await Task.sleep(for: .milliseconds(260))
        try await key("\u{1b}",53)
        try expect(b.stopping, "Stop button did not cancel")
        await zone.releasePage()
        await delayed.value
        try expect(b.courses.isEmpty && b.library?.completed == nil && b.library?.unfinished == true, "Cancelled import published")
        b.reviewSpace = { 16 * 1024 * 1024 }
        try await confirmed(b)
        try expect(b.courses.isEmpty && b.syncNote.contains("Free space"), "Insufficient staging space")
        b.reviewSpace = nil
        await zone.holdPage()
        let late = Task { try await confirmed(b) }
        try await waitForPage()
        b.shutdown()
        await b.start()
        await zone.releasePage()
        try await late.value
        try expect(!b.syncing && b.courses.isEmpty && b.syncNote.isEmpty, "Late response leaked across restart")
        try await confirmed(b)
        try expect(b.courses.count == 2 && b.archived.count == 1 && b.library?.transcripts == reopened.transcripts,
                   "Import lost history: \(b.syncNote)")
        print("PASS duplicate scene and consent, busy edit blocked, cancelled and late page, mid-import space, full retry")
        try await Task.sleep(for: .milliseconds(300))
        try capture("imported")
        await zone.goOffline(true)
        await b.reviewSync()
        try expect(b.approvalID == nil, "Offline account accepted")
        guard let version = b.versions.first(where: { $0.current && !$0.deleted }) else { throw Check("No recovery") }
        await b.recover(version)
        try expect(b.courses.count + b.archived.count == 4 && b.library?.pending == 1, "Offline recovery failed")
        try await Task.sleep(for: .milliseconds(280))
        try capture("recovered")
        let recovered = b.library!
        let originalIDs = Set(b.courses.map(\.id))
        try verifyRestart(b)
        await b.start()
        await b.loadVersions()
        guard let restored = b.library else { throw Check(b.syncNote) }
        try expect(Set(b.courses.map(\.id)) == originalIDs && b.archived.count == 1 &&
                   restored.completed == recovered.completed && restored.transcripts >= recovered.transcripts &&
                   (1...2).contains(restored.pending), "Offline recovery lost \(restored)")
        print("PASS controller reopened recovered courses,", restored.pending, "versions pending after Study opened")
        await zone.goOffline(false)
        a.picked = 1
        await a.reviewSync()
        try expect(a.approvalID == nil, "Study selection allowed sync")
        a.picked = nil
        await a.reviewSync()
        let oldApproval = a.approvalID!
        await a.changeGoal(a.active!, exam: true)
        await a.confirmSync(oldApproval)
        try expect(a.approvalID == nil && a.syncNote.contains("changed"), "Edit retained consent")
        await zone.changeOwner(page: false)
        try await confirmed(a)
        try expect(a.library?.completed == success && a.library?.unfinished == true, "Late account change recorded success")
        await a.reviewSync()
        try expect(a.approvalID == nil, "Linked account switched")
        await zone.restoreOwner()
        try await confirmed(a)
        try expect(a.library?.pending == 0 && a.library?.unfinished == false, a.syncNote)
        a.shutdown()
        b.shutdown()
        print("PASS offline recovery and reopen, blocked study selection, account change after save retained last success, original-account repair")
    }
}

#endif
