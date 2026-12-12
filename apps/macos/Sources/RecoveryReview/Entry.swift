#if os(macOS)
import AppKit
import SwiftUI
import MenoUI
import MenoEngine

struct Failure: Error { let message: String }

@MainActor
final class Review: ObservableObject {
    let engine: Engine
    let versions: [HistoryVersion]
    let original: Int64
    @Published var copy: Int64?
    @Published var note = "Choose Systems notes to inspect the other device’s edits."
    @Published var backedOut = false

    init() throws {
        let offline = ModelConfig(provider: .offline, apiKey: nil, model: nil, baseUrl: nil,
                                  refusalFallback: true, reasoningEffort: nil, serviceTier: nil)
        let config = EngineConfig(dbPath: nil, model: offline)
        let a = try Engine.open(config: config)
        let b = try Engine.open(config: config)
        guard a.isTemporary(), b.isTemporary() else { throw Failure(message: "Expected temporary stores") }
        let id = try a.courseAddSample(history: false).id
        let seed = try a.syncExchange(account: "fixture", incoming: [])
        _ = try b.syncExchange(account: "fixture", incoming: seed.revisions)
        let other = try b.courseList()[0].id
        _ = try a.courseRename(id: id, title: "Applied systems")
        _ = try a.courseGoal(id: id, exam: true)
        _ = try a.studyNext()
        _ = try a.studySkipPlacement()
        _ = try a.studyChoose(option: 0, confidence: nil, latencyMs: 3000)
        _ = try b.courseRename(id: other, title: "Systems notes")
        _ = try b.courseGoal(id: other, exam: true)
        _ = try b.courseGoal(id: other, exam: false)
        let left = try a.syncExchange(account: "fixture", incoming: [])
        let right = try b.syncExchange(account: "fixture", incoming: [])
        _ = try a.syncExchange(account: "fixture", incoming: right.revisions)
        _ = try b.syncExchange(account: "fixture", incoming: left.revisions)
        let retry = try a.syncExchange(account: "fixture", incoming: right.revisions)
        let versions = try a.historyVersions().filter(\.conflict)
        guard retry.conflicts == 1, !retry.changed, versions.count == 2,
              versions[0].title == "Systems notes", !versions[0].exam, !versions[0].current,
              versions[1].title == "Applied systems", versions[1].exam, versions[1].current,
              try a.engineReplay() == b.engineReplay() else { throw Failure(message: "Divergent replay") }
        self.engine = a
        self.versions = versions
        self.original = id
    }

    func recover(_ version: HistoryVersion) {
        do {
            let id = try engine.recoverHistory(hash: version.hash)
            copy = id
            let rows = try engine.courseList()
            guard rows.count == 2, rows.contains(where: { $0.id == original && $0.exam }),
                  let row = rows.first(where: { $0.id == id && $0.exam == version.exam }) else {
                throw Failure(message: "Recovery mismatch")
            }
            note = "Added “\(row.title)” · \(row.exam ? "Exam readiness" : "Deeper understanding"). Both courses are available."
        } catch { note = String(describing: error) }
    }

    func undo() {
        guard let copy else { return }
        do {
            try engine.courseArchive(id: copy)
            guard try engine.courseList().map(\.id) == [original],
                  try engine.courseArchived().map(\.id) == [copy] else { throw Failure(message: "Archive mismatch") }
            backedOut = true
            note = "Copy archived. Applied systems remains active. The archived course can be restored."
        } catch { note = String(describing: error) }
    }
}

struct ReviewView: View {
    @ObservedObject var review: Review
    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                Label("Recovery rehearsal", systemImage: "clock.arrow.circlepath").font(.largeTitle.bold())
                Text("Two temporary databases · Offline · No iCloud connection").foregroundStyle(.secondary)
                Text("One device renamed the course and answered an exam question. The other renamed it and switched back to deeper understanding. The longer exam history stayed active on both devices.")
                GroupBox {
                    VStack(alignment: .leading, spacing: 10) {
                        Text(review.note).font(.headline)
                        if review.copy != nil && !review.backedOut {
                            Button("Archive recovered copy") { review.undo() }.keyboardShortcut("z")
                        }
                    }.frame(maxWidth: .infinity, alignment: .leading).padding(8)
                }
                RecoveryList(versions: review.versions, enabled: review.copy == nil, recover: review.recover)
                Text("⌘R reviews the alternative. Escape cancels. Return confirms. ⌘Z archives the copy. Reopen the demo to start over.").foregroundStyle(.secondary)
            }.padding(28).frame(maxWidth: .infinity, alignment: .leading)
        }.frame(width: 570, height: 660)
        .background(Color(nsColor: .windowBackgroundColor))
    }
}

@main
@MainActor
final class Entry: NSObject, NSApplicationDelegate {
    static let delegate = Entry()
    var window: NSWindow?
    static func main() {
        let app = NSApplication.shared
        app.delegate = delegate
        app.run()
    }
    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { true }

    func applicationDidFinishLaunching(_ notification: Notification) {
        do {
            let review = try Review()
            let host = NSHostingView(rootView: ReviewView(review: review))
            let w = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 570, height: 660), styleMask: [.titled, .closable], backing: .buffered, defer: false)
            w.contentView = host
            w.setContentSize(NSSize(width: 570,height: 660))
            w.title = "Meno · Recovery review"
            w.isReleasedWhenClosed = false
            window = w
            if CommandLine.arguments.contains("--check") {
                w.setFrameOrigin(NSPoint(x: -20000, y: -20000))
                w.orderBack(nil)
                Task {
                    do {
                        try await check(review, w, host)
                        w.close()
                        exit(0)
                    } catch { print("FAILED", error); exit(1) }
                }
            } else {
                let menu = NSMenu()
                let application = menu.addItem(withTitle: "Recovery Review", action: nil, keyEquivalent: "")
                let commands = NSMenu()
                commands.addItem(withTitle: "Quit Recovery Review", action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q")
                application.submenu = commands
                NSApp.mainMenu = menu
                NSApp.setActivationPolicy(.regular)
                w.center()
                w.makeKeyAndOrderFront(nil)
                NSApp.activate(ignoringOtherApps: true)
            }
        } catch { print("Fixture failed",error); exit(1) }
    }

    func check(_ review: Review, _ w: NSWindow, _ host: NSView) async throws {
        func key(_ text: String, code: UInt16, flags: NSEvent.ModifierFlags = []) async throws {
            let event = NSEvent.keyEvent(with: .keyDown, location: .zero, modifierFlags: flags,
                                         timestamp: 0, windowNumber: w.windowNumber, context: nil,
                                         characters: text, charactersIgnoringModifiers: text,
                                         isARepeat: false, keyCode: code)!
            guard w.performKeyEquivalent(with: event) else { throw Failure(message: "Unhandled key \(code)") }
            try await Task.sleep(for: .milliseconds(400))
        }
        func capture(_ name: String) throws {
            host.layoutSubtreeIfNeeded()
            guard let bitmap = host.bitmapImageRepForCachingDisplay(in: host.bounds) else { throw Failure(message: "No bitmap") }
            host.cacheDisplay(in: host.bounds, to: bitmap)
            try bitmap.representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: name + ".png"))
        }
        try await Task.sleep(for: .seconds(1))
        for v in review.versions { print(v.title, "exam",v.exam,"events",v.events,"current",v.current) }
        try capture("01-conflict")
        try await key("r",code: 15,flags: .command)
        try capture("02-preview")
        try await key("\u{1b}",code: 53)
        guard try review.engine.courseList().count == 1 else { throw Failure(message: "Cancel changed courses") }
        print("Cancelled without creating a course")
        try await key("r",code: 15,flags: .command)
        try await key("\r",code: 36)
        print(review.note)
        guard try review.engine.courseList().count == 2, review.note.contains("Systems notes (recovered)") else {
            throw Failure(message: "Unexpected copy")
        }
        try capture("03-recovered")
        try await key("z",code: 6,flags: .command)
        guard review.backedOut else { throw Failure(message: review.note) }
        print(review.note)
        try capture("04-archived")
        guard let id = review.copy else { throw Failure(message: "Missing archived course") }
        let restored = try review.engine.courseRestore(id: id)
        guard !restored.exam, restored.title == "Systems notes (recovered)",
              try review.engine.courseList().count == 2 else { throw Failure(message: "Restore lost edits") }
        try review.engine.courseArchive(id: id)
        print("Restored the archived copy, verified its title and goal, then archived it again.")
    }
}
#else
@main enum Entry { static func main() {} }
#endif
