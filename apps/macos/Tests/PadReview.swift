#if MENO_PRIVATE_REVIEW && (MENO_PAD_CHECK || MENO_PACKET_MAC)
import SQLite3
import AppKit
import SwiftUI
import MenoEngine
import PDFKit

private struct Failure: Error { let reason: String }
private func require(_ condition: Bool, _ reason: String) throws {
    if !condition { throw Failure(reason: reason) }
}

@MainActor private struct Surface: View {
    let model: AppModel
    let large: Bool
    var body: some View {
        RootView(model: model)
            .environment(\.dynamicTypeSize, large ? .accessibility2 : .large)
            .preferredColorScheme(.light)
    }
}

@main @MainActor
final class PadReview: NSObject, NSApplicationDelegate {
    static let delegate = PadReview()
    let folder = FileManager.default.temporaryDirectory.appendingPathComponent("PadReview-" + UUID().uuidString)
    var window: NSWindow!
    var model: AppModel!
    private var host: NSHostingView<Surface>!
    let test = CommandLine.arguments.contains("--self-test")

    static func main() {
        let app = NSApplication.shared
        app.delegate = delegate
        app.run()
    }
    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { true }
    func applicationWillTerminate(_ notification: Notification) { clean() }
    func clean() {
        model?.shutdown()
        try? FileManager.default.removeItem(at: folder)
    }
    func applicationDidFinishLaunching(_ notification: Notification) {
        Task {
            do { try await run() }
            catch { print("FAIL", error); clean(); exit(1) }
        }
    }

    func fixture() throws -> (URL, URL) {
        let text = folder.appendingPathComponent("Alpine-kitchen.txt")
        let pdf = folder.appendingPathComponent("Harbour-notes.pdf")
        let notes = [
            "Water boils when its vapour pressure equals the pressure of the air around it.",
            "Air pressure falls as you climb, so water boils at a lower temperature on a mountain than at the coast.",
            "Food therefore takes longer to cook at altitude, because the water never gets as hot.",
            "A pressure cooker raises the pressure inside the pot, which raises the boiling point and shortens cooking time."
        ]
        try notes.joined(separator: " ").write(to: text, atomically: true, encoding: .utf8)
        var rect = CGRect(x: 0, y: 0, width: 840, height: 350)
        guard let ctx = CGContext(pdf as CFURL, mediaBox: &rect, nil) else { throw Failure(reason: "PDF") }
        ctx.beginPDFPage(nil)
        let fieldNotes = [
            "The red rescue boat holds six people.",
            "The emergency beacon uses a bright blue lamp.",
            "The first aid kit contains two rolls of gauze.",
            "The green supply box weighs 4 kilograms.",
            "The spare tank holds 12 litres.",
            "The boat’s radio uses a rechargeable battery."
        ]
        for (i, line) in fieldNotes.enumerated() {
            let value = NSAttributedString(string: line, attributes: [.font: NSFont.systemFont(ofSize: 12)])
            ctx.textPosition = CGPoint(x: 25,y: 310 - i * 30)
            CTLineDraw(CTLineCreateWithAttributedString(value), ctx)
        }
        ctx.endPDFPage()
        ctx.closePDF()
        return (text,pdf)
    }

    func resize(_ width: Int, _ height: Int, large: Bool = false) async throws {
        host.rootView = Surface(model: model, large: large)
        window.setContentSize(NSSize(width: width, height: height))
        try await Task.sleep(for: .milliseconds(380))
        host.layoutSubtreeIfNeeded()
        try require(Int(host.bounds.width) == width, "Width changed to \(host.bounds.width)")
    }

    func save(_ name: String, _ view: NSView? = nil) throws {
        let v = view ?? host!
        v.layoutSubtreeIfNeeded()
        guard let bitmap = v.bitmapImageRepForCachingDisplay(in: v.bounds) else { throw Failure(reason: "Bitmap") }
        v.cacheDisplay(in: v.bounds, to: bitmap)
        let url = URL(fileURLWithPath:"captures/" + name + ".png")
        try bitmap.representation(using:.png, properties:[:])!.write(to: url, options:.atomic)
        print("CAPTURE",name,v.bounds.size)
    }

    func key(_ text: String, _ code: UInt16, _ flags: NSEvent.ModifierFlags = []) async throws {
        let e = NSEvent.keyEvent(with: .keyDown, location:.zero, modifierFlags:flags,
            timestamp:ProcessInfo.processInfo.systemUptime, windowNumber:window.windowNumber,
            context:nil, characters:text, charactersIgnoringModifiers:text, isARepeat:false, keyCode:code)!
        try require(window.performKeyEquivalent(with:e), "Unhandled key \(code)")
        try await Task.sleep(for:.milliseconds(350))
    }

    func run() async throws {
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: false, attributes: [.posixPermissions: 0o700])
        let (text,pdf) = try fixture()
        let branches = test && CommandLine.arguments.contains("--branches")
        let cards = test && CommandLine.arguments.contains("--cards")
        let drafts = test && CommandLine.arguments.contains("--drafts")
        let reopen = (branches || drafts || cards) && CommandLine.arguments.contains("--reopen")
        let fixture = URL(fileURLWithPath:ProcessInfo.processInfo.environment["MENO_FIXTURE_DIR"] ?? ".", isDirectory:true)
        let profile = (branches || drafts || cards) ? fixture.appendingPathComponent("branch-fiction.sqlite") : folder.appendingPathComponent("learner.sqlite")
        if branches || drafts || cards {
            try require(profile.deletingLastPathComponent().lastPathComponent.hasPrefix("MenoFixture-") && FileManager.default.fileExists(atPath:profile.path) == reopen, "Use a dedicated empty fixture directory")
        }
        let m = AppModel(reviewPath: profile.path)
        model = m
        m.reviewZone = MockZone()
        await m.start()
        try require((reopen || (m.courses.isEmpty && m.tab == .courses)) && m.settings.modelConfig().provider == .offline, "Initial state")
        host = NSHostingView(rootView: Surface(model:m,large:false))
        host.sizingOptions = []
        window = NSWindow(contentRect:NSRect(x:0,y:0,width:768,height:940),styleMask:[.titled,.closable,.resizable],backing:.buffered,defer:false)
        window.contentView = host
        window.isReleasedWhenClosed = false
        window.title = "Meno · Offline tablet review"
        if !test {
            m.receiveFiles(.success([text]))
            window.contentMinSize = NSSize(width:320,height:440)
            NSApp.setActivationPolicy(.regular)
            window.center()
            window.makeKeyAndOrderFront(nil)
            NSApp.activate(ignoringOtherApps:true)
            return
        }
        window.setFrameOrigin(NSPoint(x:-20000,y:-20000))
        window.orderBack(nil)
        #if BEFORE_PAD
        try await resize(320,740)
        try save("before-empty")
        try require(await m.addMaterial(.files([text],notes:nil)), "Text import: \(m.ingest)")
        try await resize(320,740)
        try save("before-study")
        m.tab = .courses
        try await resize(375,740)
        try save("before-courses")
        #else
        if cards {
            try await cardsRun(m,profile,reopen:reopen)
            print("PASS cards",reopen ? "read" : "write")
            clean()
            exit(0)
        }
        if drafts {
            try await draftRun(m,text,pdf,profile,reopen:reopen)
            print("PASS draft phase",reopen ? "read" : "write")
            if !reopen { try? FileManager.default.removeItem(at:folder); fflush(stdout); _exit(0) }
            clean()
            exit(0)
        }
        if CommandLine.arguments.contains("--packet") {
            try await packetRun(m, text, pdf, profile)
            clean()
            print("PASS packet")
            exit(0)
        }
        if branches {
            if reopen {
                await m.loadVersions()
                try require(m.courses.count == 1 && m.versions.filter { $0.conflict }.count == 3, "Missing saved branches")
                print("PASS cold restart", m.versions.map { ($0.hash, $0.events, $0.conflict) })
                try await recover(m, count: 1)
            } else {
                let zone = MockZone()
                m.reviewZone = zone
                let rows = try JSONDecoder().decode([String].self, from: Data(contentsOf:URL(fileURLWithPath:"branches.json")))
                for raw in rows.reversed() { await zone.insert(Data(raw.utf8)) }
                await m.reviewSync()
                guard let id = m.approvalID else { throw Failure(reason:m.syncNote) }
                try require(m.courses.isEmpty, "Imported before approval")
                await m.confirmSync(id)
                print("MOCK",m.syncNote)
                try require(m.syncNote.contains("conflicted") && m.versions.count == rows.count, "Missing conflict warning")
            }
            clean()
            print("PASS branch exercise")
            exit(0)
        }
        let fixtureDir = URL(fileURLWithPath: "Fixtures", isDirectory: true)
        try FileManager.default.createDirectory(at: fixtureDir, withIntermediateDirectories: true)
        for file in [text,pdf] {
            try Data(contentsOf: file).write(to: fixtureDir.appendingPathComponent(file.lastPathComponent), options: .atomic)
        }
        try await exercise(m,text,pdf)
        #endif
        clean()
        print("PASS complete")
        exit(0)
    }
}

#if !BEFORE_PAD
@MainActor
private extension PadReview {
    func exercise(_ m: AppModel, _ text: URL, _ pdf: URL) async throws {
        try await resize(320,740)
        try save("empty")
        m.sourceText = "https://example.invalid/blocked"
        try require(!(await m.submitSource()) && m.courses.isEmpty, "Offline review accepted a network source")
        m.sourceText = ""
        m.receiveFiles(.success([folder.appendingPathComponent("No-longer-available.pdf")]))
        let failed = await m.submitSource()
        try require(!failed && m.sourceFiles.count == 1 && m.courses.isEmpty, "Failed import discarded input")
        m.sourceFiles.removeAll()
        print("PASS missing file leaves input and store intact")
        m.receiveFiles(.success([text,text]))
        m.receiveFiles(.failure(CocoaError(.userCancelled)))
        m.sourceText = "Field notes"
        try require(MaterialInput.identify(text: m.sourceText, files: m.sourceFiles) == .files([text],notes:"Field notes"),"Short notes lost")
        m.tab = .map
        try await resize(768,960)
        m.tab = .courses
        try await resize(375,780)
        try require(m.sourceFiles == [text] && m.sourceText == "Field notes", "File selection changed after tabs")
        try save("selected")
        var gate: CheckedContinuation<Void,Never>?
        m.afterExtraction = { await withCheckedContinuation { gate = $0 } }
        let interrupted = Task { await m.submitSource() }
        for _ in 0..<120 {
            if gate != nil { break }
            try await Task.sleep(for:.milliseconds(15))
        }
        try require(gate != nil && m.building, "Extraction gate")
        try require(!(await m.submitSource()), "Duplicate while reading")
        m.cancelIngest()
        gate?.resume()
        m.afterExtraction = nil
        try require(!(await interrupted.value) && m.sourceFiles == [text] && m.courses.isEmpty, "Cancelled import mutated store")
        try await Task.sleep(for:.milliseconds(330))
        try await key("\r",36,.command)
        try require(m.packet != nil && m.courses.isEmpty, "Review before creation")
        try await key("\r",36,.command)
        guard let first = m.active, case .step(.placement) = m.phase else { throw Failure(reason:"Import failed: \(m.ingest), \(m.phase)") }
        try require(m.courses.count == 1 && m.sourceFiles.isEmpty && m.sourceText.isEmpty && first.origin == text.lastPathComponent + ", Pasted notes",
                    "Unexpected text import \(first.origin)")
        print("PASS Files result, cancelled picker, rotation and tab retention, interrupted extraction, re-entry blocked, native Command-Return retry")
        try await resize(320,740)
        guard case .step(.placement(let place, _, _)) = m.phase else { throw Failure(reason:"Missing placement") }
        print("PLACEMENT",place.kc.slug,place.kc.title,place.question)
        try require(place.question == "Why does food take longer to cook at altitude?" && place.kc.slug == "food-therefore-takes", "Placement scope")
        try save("placement")
        m.draft = "Pressure depends on altitude."
        let stale = m.inputEpoch
        m.tab = .courses
        await m.select(first)
        await m.start()
        try require(m.draft == "Pressure depends on altitude." && stale != m.inputEpoch, "Same course resume or scene lost draft")
        await m.changeGoal(first, exam:true)
        try require(m.active?.exam == false && !m.draft.isEmpty, "Goal consumed draft")
        m.draft = ""
        await m.skipPlacement()
        guard case .step(.probe(let q)) = m.phase else { throw Failure(reason:"Study failed: \(m.phase)") }
        print("STUDY",q.kc.slug,q.kc.title,q.question)
        try require(q.question == "When does water boil?" && q.kc.slug == "water-boils-vapour","Study scope")
        let wording = "When vapor pressure matches atmospheric pressure."
        m.draft = wording
        try await resize(375,820,large:true)
        try save("large")
        try await resize(1024,768)
        try save("wide")
        try require(m.draft == wording, "Resize lost answer")
        let pending = m.presentation
        m.draft = "Water pressure."
        try await key("\r",36,.shift)
        try require(m.presentation == pending && m.submitProblem?.needsSettings == false && m.draft == "Water pressure.", "Uncertain wording changed study state")
        try await resize(375,820)
        try save("unscored")
        print("PASS unscored near miss keeps draft and question")
        m.draft = wording
        var marks = 0
        m.afterAnswer = { _ in marks += 1 }
        let snapshot = m.presentation
        let press = NSEvent.keyEvent(with:.keyDown, location:.zero, modifierFlags:.shift, timestamp:0, windowNumber:window.windowNumber, context:nil, characters:"\r", charactersIgnoringModifiers:"\r", isARepeat:false,keyCode:36)!
        try require(window.performKeyEquivalent(with:press), "Shift Return unhandled")
        m.tab = .map
        m.tab = .study
        try await Task.sleep(for:.milliseconds(300))
        try require(marks == 0 && snapshot == m.presentation && m.draft == wording, "Stale keyboard task marked after tab round trip")
        try await key("\r",36,.shift)
        try require(marks == 1 && snapshot != m.presentation, "Grade failed: \(String(describing:m.submitProblem))")
        print("PASS placement and study on imported file, same-course resume, second scene, protected goal, rejected queued shortcut, one Shift-Return Rust mark")
        try await resize(375,860)
        try save("feedback")
        guard case .evaluated(let episode) = m.phase else { throw Failure(reason:"Paraphrase did not close") }
        do {
            try require(episode.question == q.question && episode.answer == wording && episode.verdict == .pass,"Wrong answer graded")
            try await key("\r",36,.command)
            try require(m.phase != .evaluated(episode), "Missing next action")
            print("PASS exact graded question, Command-Return next")
        }
        m.tab = .map
        await m.refreshMap()
        try require(m.map?.course.id == first.id, "Wrong map")
        try await resize(320,760)
        try save("map")
        try await resize(768,960)
        try save("graph")
        m.tab = .courses
        m.receiveFiles(.success([pdf,pdf]))
        try await resize(375,780)
        try save("pdf")
        await m.submitSource()
        guard let approval = m.packet?.id else { throw Failure(reason:"Missing PDF preview") }
        let one = Task { await m.submitSource(approval:approval) }
        let two = Task { await m.submitSource(approval:approval) }
        let statuses = [await one.value, await two.value]
        guard let other = m.active, other.id != first.id, statuses.filter({ $0 }).count == 1,
              m.courses.count == 2, other.origin == pdf.lastPathComponent else { throw Failure(reason:"PDF import \(m.ingest) \(statuses)") }
        try require(other.components >= 3,"Missing PDF concepts")
        guard case .step(.placement(let pad, _, _)) = m.phase else { throw Failure(reason:"PDF placement") }
        print("PDF",pad.kc.slug,pad.kc.title,pad.question,pad.kc.statement)
        try require(!pad.template && pad.question.hasSuffix("?"), "PDF fallback")
        if pad.kc.slug == "rescue-boat-holds" {
            try require(pad.question == "How many people does the red rescue boat hold?", "PDF quantity scope")
        }
        try await resize(375,780)
        try save("pdf-study")
        m.draft = "Remember this answer for the PDF"
        await m.select(first)
        try require(m.draft.isEmpty && m.active?.id == first.id, "Cross-course draft")
        await m.select(other)
        try require(m.draft == "Remember this answer for the PDF", "Draft missing on return")
        m.draft = ""
        m.tab = .courses
        await m.changeGoal(other,exam:true)
        try require(m.active?.exam == true && m.courses.first(where: { $0.id == first.id })?.exam == false, "Goal scope")
        try await resize(375,850)
        try save("courses")
        print("PASS PDFKit + engine, duplicate start, draft restored to exact course, isolated goal")
        await m.addSample()
        guard let sample = m.active else { throw Failure(reason:"No sample") }
        if case .step(.placement) = m.phase { await m.skipPlacement() }
        guard case .step(.probe(let choice)) = m.phase, choice.options.count == 4 else { throw Failure(reason:"Missing sample choices \(m.phase)") }
        try await resize(320,900)
        try await key("2",19)
        try require(m.picked == 1, "Number key")
        try save("choices")
        try await resize(320,740,large:true)
        try save("scroll")
        try require(m.picked == 1, "Selection lost at accessibility size")
        try await resize(768,1024,large:true)
        try save("choices-large")
        m.picked = nil
        await m.changeGoal(sample,exam:true)
        try await resize(1180,820)
        try save("exam")
        try await resize(1024,768)
        try save("exam-1024")
        guard case .step(.probe(let issued)) = m.phase else { throw Failure(reason:"Missing exam prompt") }
        await m.start()
        m.shutdown()
        await m.start()
        guard case .step(.probe(let resumed)) = m.phase, m.active?.id == sample.id,
              issued.question == resumed.question, issued.options == resumed.options, m.active?.exam == true else { throw Failure(reason:"Reopen changed question") }
        print("PASS ordered choices, scene attach, offline close and reopen", resumed.options)
        await m.reviewSync()
        guard let id = m.approvalID else { throw Failure(reason:m.syncNote) }
        await m.confirmSync(id)
        guard !m.versions.isEmpty else { throw Failure(reason:m.syncNote) }
        try await recover(m, count: 3)
    }
    func recover(_ m: AppModel, count: Int) async throws {
        try await resize(768,960)
        m.showSettings = true
        try await Task.sleep(for:.milliseconds(600))
        guard let sheet = window.attachedSheet, let content = sheet.contentView else { throw Failure(reason:"No native settings sheet") }
        try save("settings",content)
        try require(m.showSettings && !m.canAnswer(m.presentation), "Settings failed to block study shortcuts")
        func send(_ symbol:String, _ code:UInt16, _ flags:NSEvent.ModifierFlags) async throws {
            let event = NSEvent.keyEvent(with:.keyDown,location:.zero,modifierFlags:flags,timestamp:0,windowNumber:sheet.windowNumber,context:nil,characters:symbol,charactersIgnoringModifiers:symbol,isARepeat:false,keyCode:code)!
            try require(sheet.performKeyEquivalent(with:event),"Sheet key \(code)")
            try await Task.sleep(for:.milliseconds(360))
        }
        try await send("r",15,[.shift,.command])
        if count == 1 {
            try save("conflicts",content)
            try await send("r",15,.command)
            try await send("\u{1b}",53,[])
            try require(m.courses.count == 1 && m.showSettings, "Cancel changed library")
            print("PASS cancelled, recovering",m.versions.first!.hash)
        }
        try await send("r",15,.command)
        try save("recover",content)
        try await send("\r",36,[])
        try require(m.courses.count == count + 1 && m.courses.contains { $0.title.contains("(recovered)") }, "Recovery failed \(m.syncNote)")
        m.showSettings = false
        try await Task.sleep(for:.milliseconds(370))
        m.tab = .courses
        try await resize(768,1024)
        try save("restored")
        print("PASS Settings sheet, mock history, keyboard recovery preview, offline fork and return")
    }
}
#endif

#endif

#if MENO_PRIVATE_REVIEW && (MENO_PAD_CHECK || MENO_PACKET_MAC)
private final class ScopeTrace: @unchecked Sendable {
    // Written only by the reader. Inspect after awaiting task completion.
    var log = [String]()
    let reading = DispatchSemaphore(value:0)
    let proceed = DispatchSemaphore(value:0)
    func started() -> Bool { reading.wait(timeout:.now()) == .success }
    func access(pause: Bool) -> StudyPacket.Access {
        StudyPacket.Access(start: { self.log.append("open " + $0.lastPathComponent); return true },
                           stop: { self.log.append("close " + $0.lastPathComponent) },
                           didRead: { url in
            self.log.append("read " + url.lastPathComponent)
            if pause {
                self.reading.signal()
                _ = self.proceed.wait(timeout:.now()+3)
            }
        })
    }
}

@MainActor private extension PadReview {
    func cardsRun(_ m:AppModel, _ profile:URL, reopen:Bool) async throws {
        #if MENO_PAD_CHECK
        let width = 375
        #else
        let width = 920
        #endif
        func capture(_ name:String,_ height:Int = 940) async throws {
            try await resize(width,height)
            try save(name)
        }
        func number(_ path:String,_ sql:String) throws -> Int {
            var db:OpaquePointer?, q:OpaquePointer?
            defer { sqlite3_finalize(q); sqlite3_close(db) }
            guard sqlite3_open_v2(path,&db,SQLITE_OPEN_READONLY,nil) == SQLITE_OK,
                  sqlite3_prepare_v2(db,sql,-1,&q,nil) == SQLITE_OK,sqlite3_step(q) == SQLITE_ROW
            else { throw Failure(reason:"Scratch query") }
            return Int(sqlite3_column_int64(q,0))
        }
        let first = "Which tool spreads ink across the plate?"
        if !reopen {
            m.sourceText = "Q: What rotates on the press?\nA: A cylinder"
            try require(!(await m.submitSource()) && m.questionReview?.rows.count == 1 && m.courses.isEmpty,"Short Q/A became a topic")
            guard let stale = m.questionReview else { throw Failure(reason:"No pasted review") }
            stale.use(0)
            m.sourceText = ""
            try require(!(await m.createReviewed(stale.revision)) && m.courses.isEmpty,"Stale approval")
            let press = folder.appendingPathComponent("Press.txt")
            let notes = """
            Q: Which tool spreads ink across the plate?
            A: A brayer
            Deckle edge: The rough edge of handmade paper
            Registration pins keep successive colours aligned.
            The brass roller weighs 850 grams.
            The proof rack holds 18 sheets of paper.
            Blanket thickness — 2.5 mm
            Q: How wide is the copper plate?
            A: 24 cm
            Q: How wide is the copper plate?
            A: 42 cm
            Q: Which tool spreads ink across the plate?
            A: A brayer
            It is sometimes lighter.
            """
            try notes.write(to:press,atomically:true,encoding:.utf8)
            m.receiveFiles(.success([press]))
            m.sourceText = "Correction: Copper plate width confirmed at 24 cm.\nQ: Which colour dries first?\nA: Red or blue\nPrivate margin note 7921."
            await m.submitSource()
            guard let packet=m.packet else { throw Failure(reason:"No packet review") }
            try require(m.courses.isEmpty, "Unexpected commit")
            await m.submitSource(approval:packet.id)
            guard let review=m.questionReview, review.rows.count == 13 else { throw Failure(reason:"Missing question review") }
            for i in review.rows.indices { print("ROW",i,review.rows[i].question,review.rows[i].answer,review.issues[i]) }
            try require(review.issues[6].hasPrefix("Conflict") && review.issues[7].hasPrefix("Conflict") && review.issues[8].hasPrefix("Duplicate"),"Conflict or duplicate missed")
            try require(review.rows[2].question.isEmpty && !review.issues[11].isEmpty && review.rows[5].question.isEmpty,"Ambiguous item marked ready")
            try await capture("review",1100)
            review.filter = 1
            try await capture("flagged",1290)
            review.use(6)
            review.use(7)
            try require(!review.included.contains(7) && review.problem != nil,"Conflicting keys selected")
            review.use(0)
            review.use(8)
            try require(!review.included.contains(8),"Duplicate key selected")
            review.use(1)
            let staleEdit = review.revision
            review.edit(2)
            review.question = "What keeps successive colours aligned?"
            review.answer = "Registration pins"
            try await capture("edit",750)
            review.use(2)
            review.edit(5)
            review.question = "Which blanket is 2.5 mm thick?"
            review.use(5)
            try require(review.problem != nil && review.editing == 5,"Answer leak accepted")
            try await capture("leak",800)
            review.question = "How thick is the press blanket?"
            review.use(5)
            review.filter = 2
            try require(review.chosen.count == 5 && review.origin == "Press.txt","Incorrect selections")
            try require(!(await m.createReviewed(staleEdit)) && m.courses.isEmpty,"Stale edit created a course")
            try require(try number(profile.path,"SELECT count(*) FROM course") == 0,"Preview wrote course")
            try await capture("selected",1290)
            try FileManager.default.removeItem(at:press)
            let token = review.revision
            let x = Task { await m.createReviewed(token) }, y = Task { await m.createReviewed(token) }
            let result = [await x.value,await y.value]
            try require(result.filter({$0}).count == 1 && m.courses.count == 1 && m.active?.components == 5,"Duplicate or lost course")
            print("PASS source and edit approval, conflict and duplicate, no answer in prompt, 5 chosen from 13, exactly one commit")
            if case .step(.placement) = m.phase { await m.skipPlacement() }
            guard case .step(.probe(let probe)) = m.phase else { throw Failure(reason:"Missing approved prompt") }
            print("FIRST",probe.question)
            try require(probe.question == first && probe.options.isEmpty && !probe.kc.title.contains("brayer"),"Displayed an unapproved question")
            try await capture("study",780)
            for attempt in ["A palette knife","An ink roller","A brayer or a sponge"] {
                m.draft = attempt
                await m.submit()
                try require(m.submitProblem != nil && m.draft == attempt,"Unexpected mark")
            }
            try require(try number(profile.path,"SELECT count(*) FROM transcript WHERE answer IS NOT NULL") == 0,"Nonmatch became a grade")
            try await capture("uncertain",840)
            m.draft = "A brayer"
            await m.submit()
            guard case .evaluated(let episode) = m.phase, episode.question == first, episode.verdict == .pass, episode.rubric.map(\.hit) == [true] else { throw Failure(reason:"Expected approved pass") }
            try await capture("pass",980)
            print("PASS exact approved answer graded, legitimate distractor and uncertain paraphrase unscored")
            await m.practise(3)
            guard case .step(.probe(let measurement)) = m.phase, measurement.question == "How thick is the press blanket?" else { throw Failure(reason:"Measurement missing") }
            m.draft = "2.5 cm"
            await m.submit()
            try require(m.submitProblem != nil && m.draft == "2.5 cm","Wrong unit passed")
            m.draft = "2.5"
            m.suspendInput()
            try require(m.drafts.saved,"Edited question draft")
            return
        }
        guard case .step(.probe(let measure)) = m.phase, measure.question == "How thick is the press blanket?", m.drafts.offer?.text == "2.5" else { throw Failure(reason:"Restart did not match edited key") }
        try await capture("restart",780)
        m.restoreDraft(m.presentation)
        m.draft += " mm"
        await m.submit()
        guard case .evaluated(let measured) = m.phase, measured.verdict == .pass, measured.rubric.map(\.hit) == [true] else { throw Failure(reason:"Exact measurement") }
        print("PASS rejected cm, fresh process restored mm prompt and draft, exact unit graded")
        guard let zone = m.reviewZone as? MockZone else { throw Failure(reason:"No mock") }
        func sync(_ model:AppModel) async throws {
            await model.reviewSync()
            guard let id = model.approvalID else { throw Failure(reason:"Mock approval") }
            await model.confirmSync(id)
            try require(model.syncNote.hasPrefix("Synced"),"Mock exchange")
        }
        try await sync(m)
        let otherURL = folder.appendingPathComponent("peer.sqlite")
        let peer = AppModel(reviewPath:otherURL.path)
        peer.reviewZone = zone
        await peer.start()
        try await sync(peer)
        guard let course = peer.active, course.components == 5 else { throw Failure(reason:"Peer course") }
        try require(try number(otherURL.path,"SELECT count(*) FROM chunk WHERE text LIKE '%7921%' OR text LIKE '%42 cm%' OR text LIKE '%Red or blue%'") == 0,"Skipped source reached peer")
        try require(try number(otherURL.path,"SELECT count(*) FROM chunk WHERE text LIKE '%Registration pins keep successive colours aligned.%' AND text LIKE '%Student answer%'") == 1,"Original missing")
        try require(try number(otherURL.path,"SELECT count(*) FROM sync_revision WHERE payload LIKE '%7921%' OR payload LIKE '%42 cm%' OR payload LIKE '%palette knife%'") == 0,"Rejected data reached revisions")
        model = peer
        peer.tab = .study
        await peer.practise(2)
        guard case .step(.probe(let edited)) = peer.phase, edited.question == "What keeps successive colours aligned?" else { throw Failure(reason:"Edited question on peer") }
        peer.draft = "Registration pins"
        await peer.submit()
        guard case .evaluated(let graded) = peer.phase, graded.verdict == .pass, graded.rubric.map(\.hit) == [true] else { throw Failure(reason:"Peer grade") }
        try await capture("peer",930)
        try await sync(peer)
        try await sync(m)
        try await sync(m)
        for path in [profile.path,otherURL.path] {
            try require(try number(path,"SELECT count(*) FROM transcript WHERE (question='Which tool spreads ink across the plate?' AND answer='A brayer') OR (question='How thick is the press blanket?' AND answer='2.5 mm') OR (question='What keeps successive colours aligned?' AND answer='Registration pins')") == 3,"Changed association")
            try require(try number(path,"SELECT count(*) FROM event WHERE kind='attempt_graded'") == 3,"Duplicated mark")
        }
        print("PASS all three exact answers show 1/1, peer learned an edited question, merged back, duplicate sync, both stores have 3 exact associations and no rejected source")
        peer.shutdown()
        m.shutdown()
    }

    func draftRun(_ m: AppModel, _ text: URL, _ pdf: URL, _ profile: URL, reopen: Bool) async throws {
        #if MENO_PAD_CHECK
        let width = 375
        #else
        let width = 920
        #endif
        let fm = FileManager.default
        let answer = "When vapor pressure matches atmospheric pressure."
        let fragment = "When vapor pressure matches"
        let privateMarker = "Fictional unsent margin note 90817"
        let files = try DraftFiles(path:profile.path)
        func read(_ sql: String) throws -> String {
            var db: OpaquePointer?, query: OpaquePointer?
            defer { sqlite3_finalize(query); sqlite3_close(db) }
            guard sqlite3_open_v2(profile.path,&db,SQLITE_OPEN_READONLY,nil) == SQLITE_OK,
                  sqlite3_prepare_v2(db,sql,-1,&query,nil) == SQLITE_OK,
                  sqlite3_step(query) == SQLITE_ROW, let value = sqlite3_column_text(query,0)
            else { throw Failure(reason:"Fixture query") }
            return String(cString:value)
        }
        func importNotes() async throws {
            m.tab = .courses
            m.sourceFiles = [text]
            await m.submitSource()
            guard let id = m.packet?.id else { throw Failure(reason:"Packet") }
            try require(await m.submitSource(approval:id),"Course creation")
        }
        if !reopen {
            try await importNotes()
            guard let first = m.active, case .step(.placement) = m.phase else { throw Failure(reason:"No placement") }
            m.draft = privateMarker
            m.suspendInput()
            try require(m.drafts.saved,"Placement write")
            m.shutdown()
            await m.start()
            try require(m.drafts.offer?.text == privateMarker && m.draft.isEmpty,"Placement did not reopen")
            m.restoreDraft(m.presentation)
            try require(m.draft == privateMarker,"Placement recovery")
            await m.skipPlacement()
            guard case .step(.probe(let p)) = m.phase, p.question == "When does water boil?",
                  !fm.fileExists(atPath:files.file(first.id).path), m.draft.isEmpty else { throw Failure(reason:"Skipped placement leaked") }
            m.draft = privateMarker
            let epoch = m.inputEpoch
            m.tab = .courses
            m.receiveFiles(.success([pdf]))
            await m.submitSource()
            try require(m.packet != nil && m.drafts.saved && m.inputEpoch != epoch,"Files review")
            m.changedSource()
            m.sourceFiles = []
            await m.select(first)
            await m.start()
            try require(m.draft == privateMarker && !m.canSync,"Same course or scene")
            await m.endSitting()
            await m.next()
            try require(m.draft == privateMarker,"Pause")
            m.clearDraft(m.presentation)
            try require(m.draft.isEmpty && !fm.fileExists(atPath:files.file(first.id).path),"Clear")
            try fm.removeItem(at:files.directory)
            try Data().write(to:files.directory)
            m.draft = fragment
            m.suspendInput()
            try require(!m.drafts.saved && m.drafts.warning != nil && m.draft == fragment,"Disk fault")
            try await resize(width,820)
            try save("fault")
            try fm.removeItem(at:files.directory)
            m.drafts.flush(retry:true)
            let attrs = try fm.attributesOfItem(atPath:files.file(first.id).path)
            let dir = try fm.attributesOfItem(atPath:files.directory.path)
            let excluded = try files.directory.resourceValues(forKeys:[.isExcludedFromBackupKey]).isExcludedFromBackup
            try require(m.drafts.saved && attrs[.posixPermissions] as? Int == 0o600 && dir[.posixPermissions] as? Int == 0o700 && excluded == true,"File protection")
            let tmp = folder.appendingPathComponent("alternate.sqlite")
            let other = AppModel(reviewPath:tmp.path)
            await other.start()
            await other.addSample()
            try require(other.active?.id == first.id && other.drafts.offer == nil && other.draft.isEmpty,"Profile isolation")
            other.shutdown()
            try require(try read("SELECT COUNT(*) FROM transcript WHERE answer IS NOT NULL") == "0","Premature answer")
            print("PASS placement restart and skip, Files, tabs, second scene, pause, clear, disk fault and retry, 0700/0600, backup excluded, isolated profile")
            try await resize(width,820)
            try save("local")
            // Runner exits without shutdown after the scene transition.
            m.suspendInput()
            return
        }

        guard let first = m.active, m.draft.isEmpty, m.drafts.offer?.text == fragment else { throw Failure(reason:"Cold launch did not offer text") }
        try await resize(width,820)
        try save("offer")
        await m.submit()
        await m.giveUp()
        try require(try read("SELECT COUNT(*) FROM transcript WHERE answer IS NOT NULL") == "0","Recovery submitted")
        m.restoreDraft(m.presentation)
        try require(m.draft == fragment && m.drafts.offer == nil,"Restore")
        try await resize(width,820)
        try save("restored")
        m.draft = answer
        var marks = 0
        m.afterAnswer = { _ in marks += 1 }
        m.beforeAnswer = {
            await m.archive(course:first.id)
            m.cancelAnswer()
        }
        await m.submit()
        m.beforeAnswer = nil
        try require(marks == 0 && m.draft == answer && m.active?.id == first.id,"Cancellation or archive race")
        let old = m.presentation
        let interruptedWrite = try Data(contentsOf:files.file(first.id))
        let a = Task { await m.submit() }, b = Task { await m.submit() }
        await a.value
        await b.value
        m.afterAnswer = nil
        try require(marks == 1 && !m.canAnswer(old) && !fm.fileExists(atPath:files.file(first.id).path),"Duplicated grade")
        try require(try read("SELECT COUNT(*) FROM event WHERE kind='attempt_graded'") == "1","Actual mark count")
        try require(try read("SELECT answer FROM transcript WHERE question='When does water boil?'") == answer,"Wrong mark")
        // Simulate termination between SQLite commit and local unlink.
        try interruptedWrite.write(to:files.file(first.id))
        m.shutdown()
        await m.start()
        try require(m.drafts.offer == nil && m.draft.isEmpty && !fm.fileExists(atPath:files.file(first.id).path),"Committed answer offered twice")
        print("PASS process restart, restore without submission, cancel before dispatch, archive blocked, double submit produced one associated mark, post-commit stale file pruned")
        await m.addSample()
        if case .step(.placement) = m.phase { await m.skipPlacement() }
        guard let sample = m.active, case .step(.probe(let choice)) = m.phase, choice.options.count == 4 else { throw Failure(reason:"Sample choice") }
        try await resize(width,980)
        try await key("2",19)
        await m.select(first)
        try require(m.picked == nil && m.draft.isEmpty,"Choice crossed courses")
        await m.select(sample)
        try require(m.picked == 1,"Parked choice")
        m.shutdown()
        await m.start()
        guard case .step(.probe(let same)) = m.phase, same.options == choice.options, m.picked == nil, m.drafts.offer?.pick == 1 else { throw Failure(reason:"Cold choice") }
        m.restoreDraft(m.presentation)
        try require(m.picked == 1,"Choice restore")
        try await resize(width,980)
        try save("choice")
        func modified(_ question:String, _ options:[String]) -> ProbeView {
            ProbeView(kc:same.kc,purpose:same.purpose,kind:same.kind,depth:same.depth,maxDepth:same.maxDepth,
                      retest:same.retest,question:question,options:options,template:same.template,turns:same.turns,progress:same.progress)
        }
        var reordered = same.options
        reordered.swapAt(0,1)
        var changed = modified(same.question,reordered)
        try require(try files.ticket(sample.id,step:.probe(probe:changed)) == nil,"Reordered prompt")
        changed = modified(same.question + " Again?",same.options)
        try require(try files.ticket(sample.id,step:.probe(probe:changed)) == nil,"Reworded prompt")
        await m.choose()
        try require(try read("SELECT answer FROM transcript WHERE course_id=\(sample.id) AND answer IS NOT NULL ORDER BY seq DESC LIMIT 1") == choice.options[1],"Wrong option")
        print("PASS number key, switch, restart, exact option order, mismatched prompt rejected, selected option recorded once")

        await m.select(first)
        if case .step(.tell) = m.phase { await m.acknowledgeSource() }
        guard case .step(.probe) = m.phase else { throw Failure(reason:"Need another question") }
        m.draft = privateMarker
        await m.select(sample)
        guard let zone = m.reviewZone as? MockZone else { throw Failure(reason:"Missing mock") }
        func exchange() async throws {
            await m.reviewSync()
            guard let id = m.approvalID else { throw Failure(reason:"Review unavailable") }
            await m.confirmSync(id)
            try require(m.syncNote.hasPrefix("Synced"),"Mock merge failed")
        }
        try await exchange()
        let remote = try await EngineClient.open(databasePath:nil,model:m.settings.modelConfig())
        let cloud = CloudHistory(zone:zone)
        _ = try await cloud.pull(remote,owner:"owner-a")
        let peer = try remote.engine.courseList().first { $0.title == first.title }
        guard let peer else { throw Failure(reason:"Missing remote branch") }
        let wire = try remote.engine.syncExchange(account:"owner-a",incoming:[]).revisions.joined()
        try require(!wire.contains(privateMarker) && !wire.contains("Drafts-v1"),"Draft leaked to V1")
        try require(m.drafts.contains(first.id),"Unchanged sync discarded parked draft")
        _ = try remote.engine.courseGoal(id:peer.id,exam:true)
        _ = try await cloud.pull(remote,owner:"owner-a")
        try await cloud.push(remote)
        try await exchange()
        try require(m.syncNote.contains("local draft was removed") && m.courses.first(where:{$0.id == first.id})?.exam == true && !m.drafts.contains(first.id) && !fm.fileExists(atPath:files.file(first.id).path),"Replaced history reused a draft")
        print("PASS independent mock history, no V1 draft, remote replacement under same course ID invalidated local branch")
        await m.addSample()
        if case .step(.placement) = m.phase { await m.skipPlacement() }
        guard let end = m.active else { throw Failure(reason:"Archive fixture") }
        m.picked = 0
        m.suspendInput()
        try require(m.drafts.saved,"Archive setup")
        await m.archive(course:end.id)
        try require(!fm.fileExists(atPath:files.file(end.id).path),"Archive left local draft")
        await m.restore(course:end.id)
        if let restored = m.courses.first(where:{$0.id == end.id}) { await m.select(restored) }
        try require(m.picked == nil && m.drafts.offer == nil,"Archive restore reused selection")
        await m.archive(course:end.id)
        await m.delete(course:end.id)
        print("PASS archive, restore and deletion")
        try await importNotes()
        await m.skipPlacement()
        guard let testCourse = m.active else { throw Failure(reason:"Dispute setup") }
        m.draft = "Its vapour pressure does not equal the surrounding air pressure."
        await m.submit()
        for _ in 0..<6 {
            if case .evaluated = m.phase { break }
            if case .step(.tell) = m.phase { await m.acknowledgeSource() }
            else { await m.giveUp() }
        }
        guard case .evaluated(let closed) = m.phase, closed.canDispute else { throw Failure(reason:"Expected disputable marked answer") }
        await m.dispute(reason:"Please review the original question.")
        try require(m.secondMarking != nil && !m.drafts.contains(testCourse.id),"Regrade restored a draft")
        try require(try read("SELECT count(*) FROM transcript WHERE course_id=\(testCourse.id) AND grade LIKE '%second_marking%' AND question='When does water boil?'") == "1","Wrong regrade association")
        print("PASS offline second marking on original question, no draft revived")

        await m.addSample()
        if case .step(.placement) = m.phase { await m.skipPlacement() }
        guard let repeatCourse = m.active, let token = m.drafts.current else { throw Failure(reason:"Missing draft fixture") }
        m.picked = 2
        try await Task.sleep(for:.milliseconds(490))
        try require(m.drafts.saved,"Idle save")
        let path = files.file(repeatCourse.id)
        m.shutdown()
        let expired = AnswerDraft(key:token.key,text:"",pick:2,saved:Date(timeIntervalSinceNow:-8*86400))
        try PropertyListEncoder().encode(expired).write(to:path)
        await m.start()
        try require(m.drafts.offer == nil && !fm.fileExists(atPath:path.path),"Expired choice")
        m.picked = 2
        m.shutdown()
        try Data([0,1,2]).write(to:path)
        await m.start()
        try require(m.drafts.warning != nil && m.picked == nil && m.drafts.offer == nil,"Corrupt choice")
        m.clearDraft(m.presentation)
        try require(!fm.fileExists(atPath:path.path),"Corrupt file persisted")
        m.picked = 2
        m.shutdown()
        try fm.removeItem(at:path)
        await m.start()
        try require(m.drafts.offer == nil && m.picked == nil,"Missing choice")
        m.picked = 2
        m.shutdown()
        await m.start()
        try require(m.drafts.offer?.pick == 2,"Discard setup")
        m.clearDraft(m.presentation)
        m.shutdown()
        await m.start()
        try require(m.drafts.offer == nil && m.picked == nil,"Discard survived restart")
        print("PASS debounce, expiry, corrupt and missing files, explicit discard")
        m.picked = 2
        m.shutdown()
        let copy = folder.appendingPathComponent("copy.sqlite")
        try fm.copyItem(at:profile,to:copy)
        let clone = try DraftFiles(path:copy.path)
        try require(clone.directory != files.directory,"Copied library reused storage")
        let moved = profile.deletingLastPathComponent().appendingPathComponent("moved.sqlite")
        try fm.moveItem(at:profile,to:moved)
        try fm.copyItem(at:copy,to:profile)
        let replacement = try DraftFiles(path:profile.path)
        try require(replacement.directory != files.directory,"Replacement at identical path reused storage")
        print("PASS database copy and same-path replacement isolated")

    }

    func packetRun(_ m: AppModel, _ text: URL, _ pdf: URL, _ profile: URL) async throws {
        #if MENO_PAD_CHECK
        let width = 375
        #else
        let width = 920
        #endif
        let fm = FileManager.default
        let dir = folder.appendingPathComponent("provider-private-112",isDirectory:true)
        try fm.createDirectory(at:dir,withIntermediateDirectories:false)
        func item(_ name:String) -> URL { dir.appendingPathComponent(name) }
        let log = item("1 Alpine.txt"), rich = item("2 Station.rtf"), chart = item("3 Harbour.pdf")
        let first = "Water boils when its vapour pressure equals the pressure of the air around it. Food therefore takes longer to cook at altitude, because the water never gets as hot."
        try first.write(to:log,atomically:true,encoding:.utf8)
        let station = "The yellow station canister holds 12 litres of fresh water. The white supply crate weighs 8 kilograms."
        let bold = NSAttributedString(string:station,attributes:[.font:NSFont.boldSystemFont(ofSize:15)])
        try bold.data(from:NSRange(location:0,length:bold.length),documentAttributes:[.documentType:NSAttributedString.DocumentType.rtf]).write(to:rich)
        try fm.copyItem(at:pdf,to:chart)
        let packetFiles = URL(fileURLWithPath:"packet-files",isDirectory:true)
        try fm.createDirectory(at:packetFiles,withIntermediateDirectories:true)
        for file in [log,rich,chart] {
            try Data(contentsOf:file).write(to:packetFiles.appendingPathComponent(file.lastPathComponent),options:.atomic)
        }
        try fm.createSymbolicLink(at:item("4 Link.txt"),withDestinationURL:text)
        try fm.copyItem(at:log,to:item("5 Copy.md"))
        try Data([0xff,0xff]).write(to:item("6 Broken.txt"))
        try Data().write(to:item("7 Empty.md"))
        try Data("<img src='https://example.invalid/private'>".utf8).write(to:item("8 Remote.html"))
        let big = item("9 Big.txt")
        try Data().write(to:big)
        let handle = try FileHandle(forWritingTo:big)
        try handle.truncate(atOffset:8*1024*1024+1)
        try handle.close()
        let blank = PDFDocument()
        blank.insert(PDFPage(),at:0)
        try require(blank.write(to:item("Blank.pdf")),"Blank fixture")
        guard let locked = PDFDocument(url:pdf) else { throw Failure(reason:"PDF fixture") }
        try require(locked.write(to:item("Locked.pdf"),withOptions:[.userPasswordOption:"fiction",.ownerPasswordOption:"fiction-owner"]),"Lock fixture")
        let scoped = ScopeTrace()
        let selection = try StudyPacket.read([dir,item("Missing.txt")],notes:nil,access:scoped.access(pause:false))
        for row in selection.items { print("ITEM",row.name,row.issue ?? "accepted") }
        try require(selection.included == [log,rich,chart].map(\.lastPathComponent) && selection.items.count == 12, "Unexpected selection")
        try require(scoped.log.first == "open provider-private-112" && scoped.log.contains("read 3 Harbour.pdf") && scoped.log.suffix(3) == ["close provider-private-112","open Missing.txt","close Missing.txt"] && !scoped.log.contains("read 4 Link.txt"),"Scope leaked")
        print("PASS directory",scoped.log)
        try require(selection.items.contains { $0.issue?.contains("Locked PDF") == true } && selection.items.contains { $0.issue?.contains("OCR") == true }, "PDF reasons")
        m.sourceText = "The mountain station stores six spare lamps."
        try require(!(await m.submitSource()) && !m.building && m.courses.isEmpty, "Short note started a build")
        try await resize(width,800)
        try save("short")
        m.sourceText = ""
        let enhanced = CommandLine.arguments.contains("--rich")
        var sources = [log,rich,chart]
        if enhanced {
            let fixtures = URL(fileURLWithPath:"fixtures",isDirectory:true)
            func sample(_ name:String) -> URL { fixtures.appendingPathComponent(name) }
            let expected = ["Table.docx":"Field team\nNorth\nMass\n14 kg","Notes.odt":"Coast\nBlue boat",
                "Saved.webarchive":"Red boat","Bundle.rtfd":"Dock notes",
                "Board.html":"The east pier contains six mooring posts.\nEach post weighs 24 kilograms."]
            for name in expected.keys.sorted() + ["Legacy.doc","External.docx","Large.docx","Locked.odt","Broken.docx","Entity.html","Frame.html","Attached.rtf"] {
                let check = try StudyPacket.read([sample(name)],notes:nil)
                print("FORMAT",name,check.items.first?.issue ?? check.text)
                try require(check.text == (expected[name] ?? "") && check.included.count == (expected[name] == nil ? 0 : 1),"Format: \(name) \(check.text) \(check.items)")
            }
            let word = sample("Alpine.docx"), odt = sample("Station.odt"), partial = sample("Harbour.pdf")
            let alpine = NSAttributedString(string:first)
            try alpine.data(from:NSRange(location:0,length:alpine.length),documentAttributes:[.documentType:NSAttributedString.DocumentType.officeOpenXML]).write(to:word)
            try bold.data(from:NSRange(location:0,length:bold.length),documentAttributes:[.documentType:NSAttributedString.DocumentType.openDocument]).write(to:odt)
            let page = sample("Last.pdf")
            var bounds = CGRect(x:0,y:0,width:640,height:240)
            guard let context = CGContext(page as CFURL,mediaBox:&bounds,nil) else { throw Failure(reason:"Separator page") }
            context.beginPDFPage(nil)
            context.textPosition = CGPoint(x:20,y:150)
            CTLineDraw(CTLineCreateWithAttributedString(NSAttributedString(string:"The lighthouse has a copper roof.",attributes:[.font:NSFont.systemFont(ofSize:14)])),context)
            context.endPDFPage()
            context.closePDF()
            guard let document = PDFDocument(url:chart), let last = PDFDocument(url:page)?.page(at:0) else { throw Failure(reason:"Page fixture") }
            document.insert(PDFPage(),at:1)
            document.insert(last,at:2)
            try require(document.write(to:partial),"Separator fixture")
            sources = [word,odt,sample("Board.html"),partial]
            for file in sources { try fm.copyItem(at:file,to:packetFiles.appendingPathComponent(file.lastPathComponent)) }
        }
        m.receiveFiles(.success([sources[0]]))
        let pause = ScopeTrace()
        m.fileAccess = pause.access(pause:true)
        let interrupted = Task { await m.submitSource() }
        for _ in 0..<100 {
            if pause.started() { break }
            try await Task.sleep(for:.milliseconds(10))
        }
        m.cancelIngest()
        pause.proceed.signal()
        try require(!(await interrupted.value) && pause.log == ["open ","read ","close "].map({ $0 + sources[0].lastPathComponent }) && m.packet == nil,"Cancel read")
        m.fileAccess = StudyPacket.Access()
        m.afterExtraction = { m.sourceFiles = [chart] }
        await m.submitSource()
        m.afterExtraction = nil
        try require(m.packet == nil && m.courses.isEmpty && m.sourceFiles == [chart],"Late extraction survived selection")
        m.sourceFiles = [log]
        await m.submitSource()
        try require(m.packet?.problem != nil && m.packet?.words == 29, "Short file not blocked")
        if let id = m.packet?.id {
            try require(!(await m.submitSource(approval:id)) && m.courses.isEmpty, "Short file was treated as topic")
        }
        m.sourceFiles = [log,rich,chart,item("5 Copy.md"),item("Locked.pdf")]
        await m.submitSource()
        guard let preview = m.packet else { throw Failure(reason:"No review") }
        try require(preview.included.count == 3 && preview.problem == nil && preview.text.contains(station),"Packet missing source")
        try await resize(width,1100)
        try save("mixed")
        m.changedSource()
        try require(!(await m.submitSource(approval:preview.id)) && m.courses.isEmpty,"Cancelled approval replay")
        let pasted = "The coast station records the tide every morning."
        m.sourceFiles = sources
        if enhanced {
            m.sourceText = pasted
            await m.submitSource()
            guard let pending = m.packet, pending.requiresPartialConsent, pending.problem != nil,
                  pending.included.count == 5, pending.text.hasSuffix(pasted), pending.text.contains("copper roof"), pending.text.contains("rescue boat"), pending.text.hasPrefix(first), pending.text.contains(station),
                  !pending.text.contains("EXCLUDED"), pending.items.first(where: { $0.name == "Harbour.pdf" })?.detail?.contains("2 of 3") == true
            else { throw Failure(reason:"Unexpected partial review \(String(describing:m.packet?.items))") }
            try require(!(await m.submitSource(approval:pending.id)) && m.courses.isEmpty,"Partial without consent")
            try await resize(width,1390)
            try save("partial")
            m.acceptPartial(pending.id,true)
            m.changedSource()
            await m.submitSource()
            m.acceptPartial(pending.id,true)
            try require(m.packet?.problem != nil && m.packet?.acceptsPartial == false,"Stale page consent")
            if let id = m.packet?.id { m.acceptPartial(id,true) }
            try require(m.packet?.problem == nil,"Partial still blocked")
            print("PASS scope cancellation, readable 2/3, unapproved blocked, stale consent rejected, new approval")
        } else {
            await m.submitSource()
        }
        guard let choice = m.packet else { throw Failure(reason:"Retry") }
        try await resize(width,enhanced ? 1460 : 1000)
        try save("ready")
        let backup = try Data(contentsOf:sources[0])
        try fm.removeItem(at:sources[0])
        final class CancelExtraction: IngestListener, @unchecked Sendable {
            let engine:Engine
            init(_ engine:Engine) { self.engine = engine }
            func progress(event:IngestProgress) {
                if case .extracting = event { engine.courseBuildCancel() }
            }
        }
        let isolated = try Engine.open(config:EngineConfig(dbPath:nil,model:m.settings.modelConfig()))
        let attempted = try? isolated.courseBuild(source:.text(title:choice.title,origin:choice.origin,text:choice.text),listener:CancelExtraction(isolated))
        let noCourses = try isolated.courseList().isEmpty
        try require(attempted == nil && noCourses,"Cancelled Rust extraction committed")
        print("PASS synchronous cancellation at Rust extracting progress")

        // A storage abort on the real disposable SQLite connection, after extraction.
        func database(_ sql:String) throws {
            var db:OpaquePointer?
            try require(sqlite3_open_v2(profile.path,&db,SQLITE_OPEN_READWRITE,nil) == SQLITE_OK,"Scratch open")
            defer { sqlite3_close(db) }
            try require(sqlite3_exec(db,sql,nil,nil,nil) == SQLITE_OK,"Scratch injection")
        }
        try database("CREATE TRIGGER no_room BEFORE INSERT ON course BEGIN SELECT RAISE(ABORT, 'database or disk is full'); END")
        try require(!(await m.submitSource(approval:choice.id)) && m.courses.isEmpty && m.packet?.id == choice.id,"Storage failure consumed review")
        guard case .failed(let storage) = m.ingest, storage.message.contains("storage") else { throw Failure(reason:"No storage advice") }
        print("STORE",m.ingest)
        try database("DROP TRIGGER no_room")
        let a = Task { await m.submitSource(approval:choice.id) }
        let b = Task { await m.submitSource(approval:choice.id) }
        let created = [await a.value,await b.value]
        guard let original = m.active, created.filter({ $0 }).count == 1, m.courses.count == 1, original.origin == choice.origin else { throw Failure(reason:"Create \(m.ingest) \(created)") }
        print("PASS stale selection, storage retry, immutable bytes, duplicate create",original.origin)
        await m.skipPlacement()
        guard case .step(.probe(let question)) = m.phase, question.question == "When does water boil?" else { throw Failure(reason:"First probe \(m.phase)") }
        let correct = "When vapor pressure matches atmospheric pressure."
        m.draft = correct
        try await resize(width,850)
        try save("question")
        await m.submit()
        guard case .evaluated(let result) = m.phase, result.verdict == .pass, result.question == question.question else { throw Failure(reason:"Paraphrase") }
        try await resize(width,880)
        try save("pass")
        print("PASS",question.question,correct)
        func transcript(_ path: String) throws -> [String] {
            var db:OpaquePointer?
            try require(sqlite3_open_v2(path,&db,SQLITE_OPEN_READONLY,nil) == SQLITE_OK,"Inspect scratch")
            defer { sqlite3_close(db) }
            var statement:OpaquePointer?
            try require(sqlite3_prepare_v2(db,"SELECT question,answer,grade FROM transcript WHERE answer IS NOT NULL ORDER BY seq",-1,&statement,nil) == SQLITE_OK,"Inspect transcript")
            defer { sqlite3_finalize(statement) }
            var rows = [String]()
            while sqlite3_step(statement) == SQLITE_ROW {
                for i in 0..<3 { rows.append(String(cString:sqlite3_column_text(statement,Int32(i)))) }
            }
            return rows
        }
        let before = try transcript(profile.path)
        try require(before.count == 3 && before[0] == question.question && before[1] == correct,"Initial grade")
        let extra = folder.appendingPathComponent("Extension.md")
        let more = "The coastal weather tower measures 42 metres. The observation barn holds 14 people. The portable research cabin weighs 600 kilograms. The coastal patrol uses a yellow survey boat. The island research shelter has four windows and a small storage room for equipment."
        try more.write(to:extra,atomically:true,encoding:.utf8)
        try more.write(to:packetFiles.appendingPathComponent(extra.lastPathComponent),atomically:true,encoding:.utf8)
        m.add(to:original)
        m.sourceFiles = [extra]
        await m.submitSource()
        guard let extensionID = m.packet?.id else { throw Failure(reason:"Missing extension review") }
        m.afterSave = { m.cancelIngest() }
        let x = Task { await m.submitSource(approval:extensionID) }
        let y = Task { await m.submitSource(approval:extensionID) }
        let extended = [await x.value,await y.value]
        m.afterSave = nil
        guard let grown = m.active, grown.id == original.id, grown.components > original.components, extended.filter({ $0 }).count == 1, m.courses.count == 1, m.sourceFiles.isEmpty else { throw Failure(reason:"Extend \(m.ingest) \(extended)") }
        print("PASS commit raced Cancel, extended once",original.components,grown.components)
        m.shutdown()
        let config = m.settings.modelConfig()
        func history() throws -> [String] {
            let e = try Engine.open(config:EngineConfig(dbPath:profile.path,model:config))
            return try e.syncExchange(account:"fixture",incoming:[]).revisions
        }
        let records = try history()
        let replicaPath = folder.appendingPathComponent("receipt.sqlite").path
        let replica = try Engine.open(config:EngineConfig(dbPath:replicaPath,model:config))
        _ = try replica.syncExchange(account:"fixture",incoming:records)
        _ = try replica.syncExchange(account:"fixture",incoming:records)
        let copied = try replica.courseList()
        try require(copied.count == 1 && copied[0].components == grown.components && copied[0].origin == choice.origin,"Independent import")
        let preserved = try transcript(profile.path)
        let peerRows = try transcript(replicaPath)
        try require(preserved == before && peerRows == before,"Changed earlier transcript or grade")
        print("PASS byte-identical earlier question, answer and grade after extension and duplicate V1 import on an independent store")
        let wire = records.joined()
        if enhanced {
            try require(wire.contains(pasted) && wire.contains("mooring posts") && wire.contains("copper roof") && wire.contains(station),"Lost packet text")
        }
        try require(!wire.contains("EXCLUDED") && !wire.contains(folder.path) && !wire.contains("provider-private") && !wire.contains("example.invalid") && wire.contains(correct) && wire.contains(question.question) && wire.contains("42 metres"),"History or path leakage")
        await m.start()
        try require(m.active?.id == original.id && m.active?.components == grown.components && m.courses.count == 1,"Restart")
        print("PASS cold engine reopen, V1 grade, question, extension, no provider path")
        m.shutdown()
        let other = AppModel(reviewPath:folder.appendingPathComponent("other.sqlite").path)
        model = other
        await other.start()
        try backup.write(to:sources[0])
        other.sourceFiles = sources
        if enhanced { other.sourceText = pasted }
        await other.submitSource()
        guard let single = other.packet else { throw Failure(reason:"Single preview") }
        if enhanced { other.acceptPartial(single.id,true) }
        try require(await other.submitSource(approval:single.id),"Parallel fictional history")
        await other.skipPlacement()
        guard case .step(.probe(let q)) = other.phase, q.question == question.question else { throw Failure(reason:"Single probe") }
        var verdict:Verdict?
        other.afterAnswer = { verdict = $0.attempt?.verdict }
        other.draft = "Its vapour pressure does not equal the surrounding air pressure."
        await other.submit()
        try require(verdict == .wrong,"Contradiction")
        try await resize(width,900)
        try save("wrong")
        print("PASS clear contradiction marked wrong on",q.question)
        other.shutdown()
    }
}
#endif
