import Observation
import CryptoKit
import Foundation
import MenoEngine
import SQLite3

/// Only the identity comes from the engine. Unsubmitted material never
/// enters an engine table, transcript, preferences, or a history envelope.
struct AnswerDraft: Codable, Equatable {
    let key: String
    let text: String
    let pick: UInt32?
    let saved: Date

    func matches(_ ticket: DraftTicket) -> Bool {
        key == ticket.key && saved <= Date() && Date().timeIntervalSince(saved) < 7 * 86400 &&
        (ticket.options == 0 ? pick == nil && !text.isEmpty : text.isEmpty && pick.map { Int($0) < ticket.options } == true)
    }
}

struct DraftTicket: Equatable {
    let course: Int64
    let key: String
    let options: Int
    let evidence: String
}

struct DraftFiles {
    private let path: String
    private let library: String
    let directory: URL
    enum Fault: Error { case unavailable }

    static func digest(_ values: [String]) -> String {
        let data = values.map { "\($0.utf8.count):" + $0 }.joined()
        return SHA256.hash(data: Data(data.utf8)).map { String(format:"%02x",$0) }.joined()
    }

    // A replacement file at the same path is a different learner library.
    private static func identity(_ path: String) throws -> String {
        var s = stat()
        guard stat(path,&s) == 0, s.st_mode & S_IFMT == S_IFREG else { throw Fault.unavailable }
        #if os(iOS)
        let name = URL(fileURLWithPath:path).lastPathComponent // container prefix can change
        #else
        let name = URL(fileURLWithPath:path).standardizedFileURL.path
        #endif
        return digest([name,String(s.st_ino),String(s.st_birthtimespec.tv_sec),String(s.st_birthtimespec.tv_nsec)])
    }

    init(path: String, rehearsalRoot: URL? = nil) throws {
        self.path = path
        library = try Self.identity(path)
        #if MENO_PRIVATE_REVIEW
        let root = URL(fileURLWithPath:path).deletingLastPathComponent()
        #else
        let root = URL.applicationSupportDirectory.appendingPathComponent("Meno")
        #endif
        directory = (rehearsalRoot ?? root).appendingPathComponent("Drafts-v1").appendingPathComponent(library)
    }

    // Re-materializing a V1 branch reuses course.id, but inserts a fresh
    // AUTOINCREMENT init and probe sequence. Never match by title or KC alone.
    func ticket(_ course: Int64, step: StudyStep? = nil) throws -> DraftTicket? {
        guard try Self.identity(path) == library else { throw Fault.unavailable }
        var connection: OpaquePointer?
        defer { sqlite3_close(connection) }
        guard sqlite3_open_v2(path,&connection,SQLITE_OPEN_READONLY,nil) == SQLITE_OK else { throw Fault.unavailable }
        return try ticket(course, step: step, from: connection)
    }

    func ticket(_ course: Int64, step: StudyStep? = nil, from connection: OpaquePointer?) throws -> DraftTicket? {
        guard try Self.identity(path) == library else { throw Fault.unavailable }
        let sql = """
        SELECT c.created_ms, (SELECT min(seq) FROM event WHERE course_id=c.id),
               e.seq,e.ts_ms,e.payload,t.kc,t.question,t.grade
        FROM course c JOIN transcript t ON t.course_id=c.id
        JOIN event e ON e.seq=t.seq AND e.course_id=c.id AND e.kind='probe_issued'
        WHERE c.id=? AND c.archived_ms IS NULL AND t.answer IS NULL AND t.grade IS NOT NULL
          AND e.seq=(SELECT max(seq) FROM event WHERE course_id=c.id AND kind='probe_issued')
          AND NOT EXISTS (SELECT 1 FROM event x WHERE x.course_id=c.id AND x.seq>e.seq
            AND x.kind NOT IN ('params_set','grew','planned'))
        """
        var q: OpaquePointer?
        defer { sqlite3_finalize(q) }
        guard sqlite3_prepare_v2(connection,sql,-1,&q,nil) == SQLITE_OK,
              sqlite3_bind_int64(q,1,course) == SQLITE_OK else { throw Fault.unavailable }
        let result = sqlite3_step(q)
        if result == SQLITE_DONE { return nil }
        guard result == SQLITE_ROW else { throw Fault.unavailable }
        let fields = try (0..<8).map { i -> String in
            guard let bytes = sqlite3_column_text(q,Int32(i)) else { throw Fault.unavailable }
            return String(decoding:UnsafeBufferPointer(start:bytes,count:Int(sqlite3_column_bytes(q,Int32(i)))),as:UTF8.self)
        }
        struct Presentation: Decodable {
            struct Choices: Decodable { let options: [String] }
            let pending_version: Int
            let choices: Choices?
        }
        let saved = try JSONDecoder().decode(Presentation.self,from:Data(fields[7].utf8))
        guard saved.pending_version == 1 else { return nil }
        let options = saved.choices?.options ?? []
        if let step {
            let probe: ProbeView
            switch step {
            case .probe(let p), .placement(let p,_,_): probe = p
            default: return nil
            }
            guard String(probe.kc.id) == fields[5], probe.question.utf8.elementsEqual(fields[6].utf8),
                  probe.options.count == options.count,
                  zip(probe.options,options).allSatisfy({ $0.utf8.elementsEqual($1.utf8) }) else { return nil }
        }
        return DraftTicket(course:course,key:Self.digest([library,String(course)] + fields),options:options.count,evidence:Self.digest([String(course)] + fields))
    }

    func file(_ id: Int64) -> URL { directory.appendingPathComponent("\(id).draft") }

    func remove(_ id: Int64) throws {
        if unlink(file(id).path) != 0 && errno != ENOENT { throw Fault.unavailable }
    }

    func read(_ ticket: DraftTicket) throws -> AnswerDraft? {
        let url = file(ticket.course)
        var info = stat()
        if lstat(url.path,&info) != 0 {
            if errno == ENOENT { return nil }
            throw Fault.unavailable
        }
        guard info.st_mode & S_IFMT == S_IFREG, info.st_size <= 256 * 1024 else { throw Fault.unavailable }
        let value = try PropertyListDecoder().decode(AnswerDraft.self,from:Data(contentsOf:url))
        guard value.matches(ticket) else { try remove(ticket.course); return nil }
        return value
    }

    func save(_ record: AnswerDraft, for token: DraftTicket) throws {
        guard record.matches(token), try ticket(token.course) == token else { throw Fault.unavailable }
        var folder = directory
        let fm = FileManager.default
        try fm.createDirectory(at:folder,withIntermediateDirectories:true,attributes:[.posixPermissions:0o700])
        var values = URLResourceValues()
        values.isExcludedFromBackup = true
        try folder.setResourceValues(values)
        let data = try PropertyListEncoder().encode(record)
        guard data.count <= 256 * 1024 else { throw Fault.unavailable }
        #if os(iOS)
        try data.write(to:file(token.course),options:[.atomic,.completeFileProtection])
        #else
        try data.write(to:file(token.course),options:.atomic)
        #endif
        try fm.setAttributes([.posixPermissions:0o600],ofItemAtPath:file(token.course).path)
    }

    @discardableResult func prune() throws -> Bool {
        let fm = FileManager.default
        guard fm.fileExists(atPath:directory.path) else { return false }
        var retired = false, unreadable = false
        for name in try fm.contentsOfDirectory(atPath:directory.path) where name.hasSuffix(".draft") {
            guard let id = Int64(name.dropLast(6)) else { continue }
            do {
                if let key = try ticket(id) {
                    if try read(key) == nil { retired = true }
                } else { try remove(id); retired = true }
            } catch { unreadable = true }
        }
        if unreadable { throw Fault.unavailable }
        return retired
    }
}

/// Owned by the scene-shared model. Only an in-session edit is reattached
/// automatically. A cold open offers recovery with the composer locked.
@MainActor @Observable
final class DraftBook {
    private(set) var files: DraftFiles?
    private(set) var current: DraftTicket?
    private var parked: [Int64:AnswerDraft] = [:]
    private var pending: Task<Void,Never>?
    private(set) var offer: AnswerDraft?
    private(set) var warning: String?
    private(set) var saved = false
    private var enabled = false

    func open(_ path: String) {
        enabled = true
        do {
            files = try DraftFiles(path:path)
            try files?.prune()
        } catch { warning = "Couldn’t check local drafts. Check device storage." }
    }

    func close() {
        detach()
        files = nil
        parked.removeAll()
        warning = nil
        enabled = false
    }

    func detach() {
        flush()
        current = nil
        offer = nil
        saved = false
    }

    @discardableResult func reconcile() -> Bool {
        guard let files else { return false }
        var retired = false
        do {
            retired = try files.prune()
            for (id,record) in parked {
                if try files.ticket(id)?.key != record.key { parked[id] = nil; retired = true }
            }
        } catch { warning = "Couldn’t check local drafts. Reopen after checking storage." }
        return retired
    }

    func attach(course: Int64, step: StudyStep) -> AnswerDraft? {
        guard enabled else { return nil }
        do {
            guard let files, let ticket = try files.ticket(course,step:step) else { throw DraftFiles.Fault.unavailable }
            current = ticket
            if let record = parked[course], record.matches(ticket) {
                saved = (try? files.read(ticket)) == record
                return record
            }
            parked[course] = nil
            offer = try files.read(ticket)
        } catch { warning = "Draft recovery unavailable. Check storage and reopen this course." }
        return nil
    }

    func restore() -> AnswerDraft? {
        guard let offer, let current else { return nil }
        guard offer.matches(current), verified, (try? files?.read(current)) == offer else {
            self.offer = nil
            warning = "This draft has expired or changed. It was not restored."
            return nil
        }
        self.offer = nil
        parked[current.course] = offer
        saved = true
        return offer
    }

    var verified: Bool {
        guard enabled else { return true }
        guard let current, let files else { return false }
        return (try? files.ticket(current.course)) == current
    }

    func contains(_ id: Int64) -> Bool {
        if let record = parked[id], Date().timeIntervalSince(record.saved) < 7 * 86400 { return true }
        guard let files, let token = try? files.ticket(id) else { return false }
        return (try? files.read(token)) != nil
    }

    func edit(_ text: String, _ pick: UInt32?) {
        guard enabled, let current else { return }
        pending?.cancel()
        if text.isEmpty && pick == nil { discard(current.course); return }
        let value = AnswerDraft(key:current.key,text:text,pick:pick,saved:Date())
        parked[current.course] = value
        saved = false
        pending = Task { [weak self] in
            do { try await Task.sleep(for:.milliseconds(350)) } catch { return }
            self?.flush()
        }
    }

    func flush(retry: Bool = false) {
        guard pending != nil || retry else { return }
        pending?.cancel()
        pending = nil
        guard let current, let record = parked[current.course], let files else { return }
        do {
            try files.save(record,for:current)
            saved = true
            warning = nil
        } catch {
            saved = false
            warning = "Latest edit not saved. Keep this window open and check storage."
        }
    }

    func discard(_ course: Int64) {
        if current?.course == course {
            pending?.cancel()
            pending = nil
            saved = false
            offer = nil
        }
        parked[course] = nil
        do { try files?.remove(course); if current?.course == course { warning = nil } }
        catch { warning = "Couldn’t remove a local draft. Check storage and clear it again." }
    }
}
