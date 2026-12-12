import Foundation
import SQLite3
import CryptoKit
import MenoEngine
import SwiftUI

// Only value rows cross this boundary. Never copy a database file, its WAL,
// arbitrary SQL, sync sessions, identity, cached downloads or preferences.
private enum Field: Codable, Equatable {
    case number(Int64), decimal(Double), text(String), empty
    var string: String? { if case .text(let s) = self { return s }; return nil }
    var integer: Int64? { if case .number(let n) = self { return n }; return nil }
}

enum CopyFault: LocalizedError {
    case integrity, privacy, capacity, draft, busy
    var errorDescription: String? {
        switch self {
        case .privacy: "A source or saved version may contain a local path or credential. No copy was made."
        case .capacity: "This library exceeds the local rehearsal limit or there isn’t enough space."
        case .draft: "A draft changed, expired or could not be verified. Check the draft or copy without drafts."
        case .busy: "Finish the current operation first."
        case .integrity: "The history could not be verified. Keep the original and try another copy."
        }
    }
}

private final class LocalRows {
    static let tables = [
        ("course","id,title,created_ms,origin,provenance,archived_ms"),
        ("chunk","course_id,idx,byte_start,byte_end,text"),
        ("kc","course_id,idx,slug,statement,kind,rubric,misconceptions,area"),
        ("edge","course_id,prereq,dependent,weight"),
        ("anchor","course_id,kc,chunk,byte_start,byte_end"),
        ("event","seq,course_id,ts_ms,kind,kc,payload"),
        ("review","seq,course_id,kc,ts_ms,record"),
        ("transcript","seq,course_id,kc,question,answer,grade"),
        ("sync_course","root,local,fingerprint"),
        ("sync_event","seq,uid"),
        ("sync_revision","hash,root,payload")
    ]
    let db: OpaquePointer
    init(_ path: String, write: Bool = false) throws {
        var h: OpaquePointer?
        guard sqlite3_open_v2(path,&h,write ? SQLITE_OPEN_READWRITE : SQLITE_OPEN_READONLY,nil) == SQLITE_OK, let h else {
            sqlite3_close(h); throw CopyFault.integrity
        }
        db = h
        sqlite3_busy_timeout(h,1500)
        try exec("PRAGMA trusted_schema=OFF; BEGIN")
    }
    deinit { sqlite3_close(db) }
    func exec(_ sql: String) throws {
        guard sqlite3_exec(db,sql,nil,nil,nil) == SQLITE_OK else { throw CopyFault.integrity }
    }
    func scalar(_ sql: String) throws -> String {
        var q: OpaquePointer?
        defer { sqlite3_finalize(q) }
        guard sqlite3_prepare_v2(db,sql,-1,&q,nil) == SQLITE_OK, sqlite3_step(q) == SQLITE_ROW,
              let bytes = sqlite3_column_text(q,0) else { throw CopyFault.integrity }
        return String(cString:bytes)
    }
    func validate() throws {
        guard try scalar("PRAGMA quick_check") == "ok" else { throw CopyFault.integrity }
        let missing = [
            "course c WHERE (SELECT count(*) FROM event e WHERE e.course_id=c.id AND e.kind='init')<>1",
            "event e LEFT JOIN course c ON c.id=e.course_id WHERE c.id IS NULL",
            "transcript t LEFT JOIN event e ON e.seq=t.seq WHERE e.seq IS NULL OR t.course_id<>e.course_id OR t.kc IS NOT e.kc OR e.kind<>'probe_issued'",
            """
            event e WHERE e.kind='attempt_graded' AND NOT EXISTS (
                SELECT 1 FROM transcript t WHERE t.seq=(SELECT max(p.seq) FROM event p
                    WHERE p.course_id=e.course_id AND p.kind='probe_issued' AND p.seq<e.seq)
                AND t.kc=e.kc AND t.answer IS NOT NULL AND t.grade IS NOT NULL)
            """,
            "review r LEFT JOIN event e ON e.seq=r.seq WHERE e.seq IS NULL OR r.course_id<>e.course_id",
            "sync_course c WHERE NOT EXISTS(SELECT 1 FROM sync_revision r WHERE r.root=c.root) OR (c.local IS NOT NULL AND NOT EXISTS(SELECT 1 FROM course WHERE id=c.local))",
            "sync_revision r WHERE NOT EXISTS(SELECT 1 FROM sync_course c WHERE c.root=r.root)",
            "sync_nodes_v2 n WHERE NOT EXISTS(SELECT 1 FROM sync_revision r WHERE r.hash=n.hash)"
        ]
        for query in missing {
            guard try scalar("SELECT EXISTS(SELECT 1 FROM " + query + ")") == "0" else { throw CopyFault.integrity }
        }
    }
    func read() throws -> [String:[[Field]]] {
        try validate()
        var result = [String:[[Field]]]()
        var budget = 24 * 1024 * 1024
        for (name,columns) in Self.tables {
            let filter = name == "sync_event" ? " WHERE seq IN (SELECT seq FROM event)" : ""
            var q: OpaquePointer?
            defer { sqlite3_finalize(q) }
            guard sqlite3_prepare_v2(db,"SELECT \(columns) FROM \(name)\(filter) ORDER BY rowid",-1,&q,nil) == SQLITE_OK else { throw CopyFault.integrity }
            var rows = [[Field]]()
            while true {
                try Task.checkCancellation()
                let rc = sqlite3_step(q)
                if rc == SQLITE_DONE { break }
                guard rc == SQLITE_ROW else { throw CopyFault.integrity }
                var row = [Field]()
                for col in 0..<sqlite3_column_count(q) {
                    budget -= 48 + Int(sqlite3_column_bytes(q,col))
                    guard budget >= 0 else { throw CopyFault.capacity }
                    switch sqlite3_column_type(q,col) {
                    case SQLITE_INTEGER: row.append(.number(sqlite3_column_int64(q,col)))
                    case SQLITE_FLOAT: row.append(.decimal(sqlite3_column_double(q,col)))
                    case SQLITE_NULL: row.append(.empty)
                    case SQLITE_TEXT:
                        guard let p = sqlite3_column_text(q,col),
                              let text = String(bytes:UnsafeBufferPointer(start:p,count:Int(sqlite3_column_bytes(q,col))),encoding:.utf8),
                              !text.utf8.contains(0) else { throw CopyFault.integrity }
                        row.append(.text(text))
                    default: throw CopyFault.integrity
                    }
                }
                rows.append(row)
            }
            result[name] = rows
        }
        return result
    }
    func insert(_ tables: [String:[[Field]]]) throws {
        guard tables.count == Self.tables.count else { throw CopyFault.integrity }
        for (name,columns) in Self.tables {
            let count = columns.split(separator:",").count
            let values = Array(repeating:"?",count:count).joined(separator:",")
            var q: OpaquePointer?
            defer { sqlite3_finalize(q) }
            guard let rows = tables[name],
                  sqlite3_prepare_v2(db,"INSERT INTO \(name)(\(columns)) VALUES(\(values))",-1,&q,nil) == SQLITE_OK else { throw CopyFault.integrity }
            for row in rows {
                try Task.checkCancellation()
                guard row.count == count else { throw CopyFault.integrity }
                for (i,v) in row.enumerated() {
                    let col = Int32(i+1)
                    let rc: Int32
                    switch v {
                    case .empty: rc = sqlite3_bind_null(q,col)
                    case .text(let s): rc = sqlite3_bind_text(q,col,s,-1,unsafeBitCast(-1,to:sqlite3_destructor_type.self))
                    case .number(let n): rc = sqlite3_bind_int64(q,col,n)
                    case .decimal(let d): rc = sqlite3_bind_double(q,col,d)
                    }
                    guard rc == SQLITE_OK else { throw CopyFault.integrity }
                }
                guard sqlite3_step(q) == SQLITE_DONE, sqlite3_reset(q) == SQLITE_OK else { throw CopyFault.integrity }
            }
        }
        try exec("COMMIT")
    }
}

private struct Parked: Codable {
    let course: Int64
    let evidence: String
    let text: String
    let pick: UInt32?
    let date: Date
}
private struct ImageRows: Codable {
    let schema: Int
    let created: Date
    let data: [String:[[Field]]]
    let drafts: [Parked]
}

// Only the disposable engine is passed here, after all copy and draft checks.
struct CopyReplay: Sendable {
    enum Outcome: String, Sendable {
        case matched = "Matched", issue = "Replay differs", unchecked = "Unchecked"
    }
    let outcomes: [Outcome] // Same order as CopyReport.titles, including archives.
    var issues: Int { outcomes.filter { $0 == .issue }.count }
    var unchecked: Int { outcomes.filter { $0 == .unchecked }.count }
    var heading: String {
        if outcomes.isEmpty { return "Study replay · No courses to check" }
        if issues > 0 { return "Study replay · Differences found" }
        if unchecked == outcomes.count { return "Study replay · Not checked" }
        if unchecked > 0 { return "Study replay · Partly checked" }
        return "Study replay · All course logs matched"
    }
    var counts: String {
        "\(outcomes.count - issues - unchecked) matched · \(issues) differed · \(unchecked) unchecked"
    }

    static func check(_ engine: Engine, active: [Int64], archived: [Int64]) throws -> CopyReplay {
        var results = [Outcome]()
        for (index, id) in (active + archived).enumerated() {
            try Task.checkCancellation()
            do {
                // courseSelect rejects archives. Only change this temporary database.
                if index >= active.count { _ = try engine.courseRestore(id:id) }
                guard try engine.courseSelect(id:id).id == id else {
                    results.append(.unchecked)
                    continue
                }
                do {
                    _ = try engine.engineReplay()
                    results.append(.matched)
                } catch MenoError.Failed(let message) {
                    // V150 has no typed mismatch. Unknown failures cannot establish a difference.
                    let differs = message == "two replays of the same log disagree" ||
                        message.range(of: #"\Areplay produced [0-9]+ reviews, the cache has [0-9]+; first difference at review [0-9]+\z"#, options:.regularExpression) != nil
                    results.append(differs ? .issue : .unchecked)
                }
            } catch is CancellationError { throw CancellationError() }
            catch { results.append(.unchecked) }
        }
        try Task.checkCancellation()
        return CopyReplay(outcomes:results)
    }
}

#if os(macOS)
// Structural evidence only. Events carry no transcript ID or answer digest.
// Use the restored sequence, never device time, question text or review count.
struct AnswerLinks: Sendable {
    var linked = 0, unconfirmed = 0, corrections = 0
    var warning: Bool { unconfirmed + corrections > 0 }
    var counts: String {
        "\(linked) linked · \(unconfirmed) unconfirmed · Unconfirmed corrections · \(corrections)"
    }

    private struct Detail: Decodable {
        struct Attempt: Decodable {
            struct Evidence: Decodable { let correctness: String }
            let evidence: Evidence
            let answer_chars: Int
            let options: Int?
        }
        let kind: String
        let kc: Int64?
        let depth, index: Int?
        let attempt: Attempt?
    }
    private struct Mark: Decodable {
        struct Second: Decodable { let changed: Bool }
        let second_marking: Second?
    }

    fileprivate static func check(_ rows: [String:[[Field]]], courses: [Int64]) throws -> [AnswerLinks] {
        let events = Dictionary(grouping: rows["event"] ?? []) { $0[1].integer }
        let transcripts = Dictionary(grouping: rows["transcript"] ?? []) { $0[1].integer }
        let closed = Set((rows["review"] ?? []).compactMap { $0[0].integer })
        let decoder = JSONDecoder()
        return try courses.map { id in
            var result = AnswerLinks()
            var answered = [Int64:[Field]]()
            for t in transcripts[id] ?? [] where t[4] != .empty {
                if let seq = t[0].integer { answered[seq] = t }
            }
            var current: Int64?
            var actions = [Int64:[Detail]]()
            var attempts = [Int64?]()
            var episodeEnded = false
            var corrections = [Int64:Int]()
            for e in events[id] ?? [] {
                try Task.checkCancellation()
                let kind = e[3].string
                // A source introduction after a completed episode starts a new
                // attempt index even when its first prompt is a depth-one retest.
                if kind == "told" && episodeEnded { attempts.removeAll() }
                if kind == "probe_issued" || kind == "told" { episodeEnded = false }
                if let seq = e[0].integer, closed.contains(seq) { episodeEnded = true }
                if ["probe_issued","diag_skipped","study_goal","told"].contains(kind) { current = nil }
                if ["diag_skipped","study_goal","planned","grew"].contains(kind) { attempts.removeAll() }
                guard ["probe_issued","attempt_graded","gave_up","regraded"].contains(kind),
                      let raw = e[5].string,
                      let detail = try? decoder.decode(Detail.self,from:Data(raw.utf8)),
                      detail.kind == kind, detail.kc == e[4].integer else { continue }
                switch detail.kind {
                case "probe_issued":
                    if detail.depth == 0 { attempts.removeAll() }
                    current = e[0].integer
                case "attempt_graded", "gave_up":
                    if let current { actions[current,default:[]].append(detail) }
                    if kind == "attempt_graded" { attempts.append(current) }
                case "regraded":
                    // Index counts graded attempts in this episode, not prompts.
                    if let i = detail.index, attempts.indices.contains(i), let seq = attempts[i],
                       detail.kc == answered[seq]?[2].integer, let attempt = detail.attempt,
                       let text = answered[seq]?[4].string, attempt.answer_chars == text.unicodeScalars.count {
                        corrections[seq,default:0] += 1
                    }
                default: break
                }
            }
            for (seq,t) in answered {
                try Task.checkCancellation()
                let gaveUp = t[5].string == "gave_up"
                let mark = t[5].string.flatMap { try? decoder.decode(Mark.self,from:Data($0.utf8)) }
                // An upheld challenge only changes the transcript. A changed
                // marking needs its own event, even when the first grade exists.
                if mark?.second_marking?.changed == true && corrections[seq] != 1 {
                    result.corrections += 1
                }
                guard let matches = actions[seq], matches.count == 1, let action = matches.first,
                      action.kc == t[2].integer, let answer = t[4].string else {
                    result.unconfirmed += 1
                    continue
                }
                let linked: Bool
                if gaveUp {
                    // Placement and a retest after a reveal use a zero-input attempt.
                    linked = answer.isEmpty && (action.kind == "gave_up" ||
                        (action.attempt?.answer_chars == 0 && (action.attempt?.options ?? 0) == 0 &&
                         action.attempt?.evidence.correctness == "incorrect"))
                } else if let attempt = action.attempt, action.kind == "attempt_graded" {
                    // Rust counts Unicode scalars. Picks have no typed characters.
                    let picked = (attempt.options ?? 0) > 0
                    linked = mark != nil && !answer.isEmpty &&
                        attempt.answer_chars == (picked ? 0 : answer.unicodeScalars.count)
                } else {
                    linked = false
                }
                if linked { result.linked += 1 } else { result.unconfirmed += 1 }
            }
            return result
        }
    }
}
#endif

struct CopyReport: Sendable {
    #if os(macOS)
    var links = [AnswerLinks]()
    var totals: AnswerLinks {
        links.reduce(into:AnswerLinks()) { sum, item in
            sum.linked += item.linked
            sum.unconfirmed += item.unconfirmed
            sum.corrections += item.corrections
        }
    }
    #endif
    let replay: CopyReplay
    let date: Date
    let active, archived, events, answered, corrections, versions, conflicts, drafts: Int
    let titles: [String]
    let recent: [String]
    let pending: [String]
    let prompts, flagged: [String]
    let identity: UUID
}

struct SafetyItem: Identifiable, Sendable {
    let id: String
    let date: Date
    let size: Int
}

actor LocalSafety {
    private let path: String
    private let folder: URL
    private let fm = FileManager.default
    private let limit = 32 * 1024 * 1024
    #if MENO_SAFETY_TEST
    var hook: ((String) throws -> Void)?
    func intercept(_ run: @escaping (String) throws -> Void) { hook = run }
    #endif

    init(path: String) {
        self.path = path
        let url = URL(fileURLWithPath:path)
        #if MENO_PRIVATE_REVIEW
        let root = url.deletingLastPathComponent()
        #else
        let root = URL.applicationSupportDirectory.appendingPathComponent("Meno")
        #endif
        #if os(iOS)
        let name = url.lastPathComponent
        #else
        let name = url.standardizedFileURL.path
        #endif
        folder = root.deletingLastPathComponent().resolvingSymlinksInPath().appendingPathComponent(root.lastPathComponent).appendingPathComponent("Safety-v1").appendingPathComponent(DraftFiles.digest([name]))
    }

    private func protect(_ dir: URL) throws {
        var url = dir
        guard dir.resolvingSymlinksInPath().standardizedFileURL.path == dir.standardizedFileURL.path else { throw CopyFault.integrity }
        try fm.createDirectory(at:url,withIntermediateDirectories:true,attributes:[.posixPermissions:0o700])
        var info = stat()
        guard lstat(url.path,&info)==0, info.st_uid==geteuid(), info.st_mode & S_IFMT == S_IFDIR,
              info.st_mode & 0o077 == 0 else { throw CopyFault.integrity }
        var flags = URLResourceValues()
        flags.isExcludedFromBackup = true
        try url.setResourceValues(flags)
        #if os(iOS)
        try fm.setAttributes([.protectionKey:FileProtectionType.complete],ofItemAtPath:url.path)
        #endif
    }

    // Only our generated staging names, with an exclusive lock shared by
    // every scene. A killed writer cannot publish a partial copy.
    private func acquire() throws -> Int32 {
        try protect(folder)
        let fd = open(folder.appendingPathComponent(".lock").path,O_RDWR|O_CREAT|O_NOFOLLOW|O_EXLOCK|O_NONBLOCK,0o600)
        guard fd >= 0 else { throw CopyFault.busy }
        do {
            for file in try fm.contentsOfDirectory(at:folder,includingPropertiesForKeys:nil) {
                let name = file.deletingPathExtension().lastPathComponent
                guard ["partial","check"].contains(file.pathExtension), name.hasPrefix("stage-"),
                      UUID(uuidString:String(name.dropFirst(6))) != nil else { continue }
                try fm.removeItem(at:file)
            }
            return fd
        } catch { close(fd); throw error }
    }

    private func entry(_ id: String) throws -> (URL,SafetyItem) {
        guard id.count == 64, id.allSatisfy({$0.isHexDigit}) else { throw CopyFault.integrity }
        let file = folder.appendingPathComponent(id+".safety")
        var info = stat()
        guard lstat(file.path,&info)==0, info.st_uid==geteuid(), info.st_mode & S_IFMT == S_IFREG,
              info.st_nlink==1, info.st_mode & 0o077 == 0, info.st_size <= limit else { throw CopyFault.integrity }
        return (file,SafetyItem(id:id,date:Date(timeIntervalSince1970:Double(info.st_mtimespec.tv_sec)),size:Int(info.st_size)))
    }

    func list() throws -> [SafetyItem] {
        guard fm.fileExists(atPath:folder.path) else { return [] }
        let lease = try acquire()
        defer { close(lease) }
        return try fm.contentsOfDirectory(at:folder,includingPropertiesForKeys:nil)
            .filter{$0.pathExtension=="safety"}.compactMap{try? entry($0.deletingPathExtension().lastPathComponent).1}
            .sorted{$0.date>$1.date}
    }

    private func digest(_ data: Data) -> String {
        SHA256.hash(data:data).map{String(format:"%02x",$0)}.joined()
    }

    private func capture(_ include: Bool) throws -> ImageRows {
        let identity = try DraftFiles(path:path).directory
        let source = try LocalRows(path)
        let tables = try source.read()
        #if MENO_SAFETY_TEST
        try hook?("read")
        #endif
        var drafts = [Parked]()
        if include {
            let files = try DraftFiles(path:path)
            for row in tables["course"] ?? [] {
                guard let id = row.first?.integer, row.last == .empty else { continue }
                let url = files.file(id)
                var st = stat()
                if lstat(url.path,&st) != 0 {
                    if errno == ENOENT { continue }
                    throw CopyFault.draft
                }
                guard st.st_mode & S_IFMT == S_IFREG, st.st_nlink == 1, st.st_size <= 256*1024,
                      let ticket = try files.ticket(id,from:source.db),
                      let saved = try? PropertyListDecoder().decode(AnswerDraft.self,from:Data(contentsOf:url)),
                      saved.matches(ticket) else { throw CopyFault.draft }
                drafts.append(Parked(course:id,evidence:ticket.evidence,text:saved.text,pick:saved.pick,date:saved.saved))
            }
        }
        guard try DraftFiles(path:path).directory == identity else { throw CopyFault.busy }
        return ImageRows(schema:1,created:Date(),data:tables,drafts:drafts)
    }

    func save(includeDrafts: Bool) throws -> CopyReport {
        guard !path.isEmpty else { throw CopyFault.busy }
        let lease = try acquire()
        defer { close(lease) }
        let image = try capture(includeDrafts)
        try checkContent(image)
        let data = try JSONEncoder().encode(image)
        guard data.count <= limit else { throw CopyFault.capacity }
        let hash = digest(data)
        let temp = folder.appendingPathComponent("stage-"+UUID().uuidString+".partial")
        defer { try? fm.removeItem(at:temp) }
        #if os(iOS)
        try data.write(to:temp,options:[.withoutOverwriting,.completeFileProtection])
        #else
        try data.write(to:temp,options:.withoutOverwriting)
        #endif
        try fm.setAttributes([.posixPermissions:0o600],ofItemAtPath:temp.path)
        let handle = try FileHandle(forWritingTo:temp)
        try handle.synchronize()
        try handle.close()
        #if MENO_SAFETY_TEST
        try hook?("staged")
        #endif
        let result = try verify(temp,hash)
        try Task.checkCancellation()
        let final = folder.appendingPathComponent(hash+".safety")
        guard renamex_np(temp.path,final.path,UInt32(RENAME_EXCL)) == 0 else { throw CopyFault.integrity }
        return result
    }

    func inspect(_ id: String) throws -> CopyReport {
        let lease = try acquire()
        defer { close(lease) }
        return try verify(entry(id).0,id)
    }

    func remove(_ id: String) throws {
        let lease = try acquire()
        defer { close(lease) }
        guard unlink(try entry(id).0.path)==0 else { throw CopyFault.integrity }
    }

    private func checkContent(_ image: ImageRows) throws {
        // Do not rewrite legacy provenance inside hashed history. Refuse it.
        let privateText = try NSRegularExpression(pattern:
            #"(?i)(file:/{1,3}|/(users|home|private|volumes|var|tmp|library|applications)/|[a-z]:\\|~/|https?://[^\s]*[?@]|\b(?:bearer\s+|sk-[a-z0-9_-]{12,}|api[_-]?key\s*[:=]|access_token\s*[:=]))"#)
        func check(_ s: String) throws {
            let plain = s.replacingOccurrences(of:"\\/",with:"/")
            if privateText.firstMatch(in:plain,range:NSRange(plain.startIndex...,in:plain)) != nil { throw CopyFault.privacy }
        }
        func origin(_ s: String) throws {
            try check(s)
            guard !s.hasPrefix("/"), !s.contains("\\"), !s.contains("://") else { throw CopyFault.privacy }
        }
        for table in image.data.values {
            for row in table {
                for value in row { if let s = value.string { try check(s) } }
            }
        }
        for d in image.drafts { try check(d.text) }
        for row in image.data["course"] ?? [] {
            guard row.count==6, let value=row[3].string else { throw CopyFault.integrity }
            try origin(value)
        }
        for row in image.data["sync_revision"] ?? [] {
            guard row.count==3, let raw=row[2].string, digest(Data(raw.utf8))==row[0].string,
                  let revision=try JSONSerialization.jsonObject(with: Data(raw.utf8)) as? [String:Any] else { throw CopyFault.integrity }
            if let snap=revision["snapshot"] as? [String:Any], let content=snap["content"] as? [String:Any],
               let value=content["origin"] as? String { try origin(value) }
        }
    }

    private func verify(_ file: URL,_ hash: String) throws -> CopyReport {
        let bytes = try Data(contentsOf:file)
        guard bytes.count<=limit, digest(bytes)==hash else { throw CopyFault.integrity }
        let image = try JSONDecoder().decode(ImageRows.self,from:bytes)
        guard image.schema==1 else { throw CopyFault.integrity }
        try checkContent(image)
        let uuid = UUID()
        let dir = folder.appendingPathComponent("stage-"+uuid.uuidString+".check")
        guard mkdir(dir.path,0o700)==0 else { throw CopyFault.integrity }
        defer { try? fm.removeItem(at:dir) }
        try protect(dir)
        return try rehearse(image,dir,uuid)
    }

    private func rehearse(_ image: ImageRows,_ dir: URL,_ uuid: UUID) throws -> CopyReport {
        let path = dir.appendingPathComponent("check.sqlite").path
        let config = EngineConfig(dbPath:path,model:ModelConfig(provider:.offline,apiKey:nil,model:nil,baseUrl:nil,
            refusalFallback:true,reasoningEffort:nil,serviceTier:nil))
        // Only the installed engine creates schema. No SQL from the copy runs.
        try autoreleasepool { _ = try Engine.open(config:config) }
        try LocalRows(path,write:true).insert(image.data)
        let restored = try LocalRows(path).read()
        guard restored == image.data else { throw CopyFault.integrity }
        let engine = try Engine.open(config:config)
        #if MENO_SAFETY_TEST
        try hook?("restored:"+path)
        #endif
        let versions = try engine.historyVersions()
        let summary = try engine.librarySummary(account:nil)
        guard !summary.bound, !summary.unfinished, summary.completed==nil else { throw CopyFault.integrity }
        let courses = try engine.courseList()
        let archived = try engine.courseArchived()
        let files = try DraftFiles(path:path,rehearsalRoot:dir)
        var pending = [String](), prompts = [String]()
        for d in image.drafts {
            guard let t = try files.ticket(d.course), t.evidence==d.evidence else { throw CopyFault.draft }
            if Date().timeIntervalSince(d.date) >= 7*86400 { continue }
            let record = AnswerDraft(key:t.key,text:d.text,pick:d.pick,saved:d.date)
            try files.save(record,for:t)
            guard try files.read(t)==record else { throw CopyFault.draft }
            guard let question = restored["transcript"]?.last(where:{$0[1].integer==d.course})?[3].string else { throw CopyFault.draft }
            prompts.append(question)
            pending.append(d.pick.map{"Option \($0+1)"} ?? d.text)
        }
        let transcript = restored["transcript"] ?? []
        let answered = transcript.filter{$0[4].string != nil && $0[5].string != "gave_up"}
        let events = restored["event"] ?? []
        let replay = try CopyReplay.check(engine,active:courses.map(\.id),archived:archived.map(\.id))
        var report = CopyReport(replay:replay,date:image.created,active:courses.count,archived:archived.count,events:events.count,
            answered:answered.count,corrections:events.filter{$0[3].string=="regraded"}.count,
            versions:versions.count,conflicts:versions.filter(\.conflict).count,drafts:image.drafts.count,
            titles:courses.map(\.title)+archived.map{"Archived · "+$0.title},
            recent:answered.suffix(3).reversed().map{($0[3].string ?? "")+"\n"+($0[4].string ?? "")},
            pending:pending,prompts:prompts,flagged:versions.filter(\.conflict).map{"\($0.title) · \($0.events) events"},identity:uuid)
        #if os(macOS)
        report.links = try AnswerLinks.check(restored,courses:courses.map(\.id)+archived.map(\.id))
        #endif
        return report
    }
}

@MainActor
struct LocalSafetyView: View {
    let vault: LocalSafety
    var canSave = true
    var prepare: (Bool) throws -> Void = { _ in }
    @State private var copies = [SafetyItem]()
    @State private var include = false
    @State private var job: Task<Void,Never>?
    @State private var notice = ""
    @State private var deleting: SafetyItem?
    @State private var details = false
    @State var report: CopyReport?
    #if MENO_SAFETY_TEST
    var exerciseID: String? = nil
    var exerciseDetails = false
    #endif

    var body: some View {
        VStack(alignment:.leading,spacing:14) {
            Text("Local safety copies").font(.title2.bold())
            Text("Save a separate copy on this device before syncing. It includes source text, answers, grades, corrections, archives and saved versions, including deleted history.")
            Text("Excludes account settings, videos and unfinished transfers. Meno keeps copies out of iCloud backup. They aren’t encrypted by Meno. People with file access can read them.")
                .font(.callout).foregroundStyle(.secondary)
            Text("Local checks only · Up to 32 MiB encoded. This won’t protect against losing the device.").font(.footnote)
            Toggle("Include saved answer drafts",isOn:$include)
            if include {
                Text("This copy keeps unsent text and choices even if you clear them later. Drafts can be rehearsed for seven days from typing. Delete the copy to remove its contents.")
                    .font(.callout)
            }
            Button("Save and verify a new copy") {
                let selected = include
                run {
                    try prepare(selected)
                    report = try await vault.save(includeDrafts:selected)
                    include = false
                    notice = "Copy saved on this device."
                }
            }.buttonStyle(.borderedProminent).disabled(job != nil || !canSave)
            if !canSave { Text("Library unavailable. You can still check an earlier copy.") }
            if let job {
                HStack { ProgressView(); Button("Stop") { job.cancel() } }
            }
            if !notice.isEmpty { Text(notice).font(.callout).accessibilityLabel(notice) }
            if let r = report {
                VStack(alignment:.leading,spacing:8) {
                    Label("Copy integrity verified",systemImage:"doc.on.doc").font(.headline)
                    Label(r.replay.heading,systemImage:r.replay.issues + r.replay.unchecked > 0
                          ? "exclamationmark.triangle" : "list.bullet").font(.headline)
                    Text(r.replay.counts)
                    Text("Replay compares course logs with saved reviews, including archived courses. Separate saved versions and drafts are outside this check.")
                        .font(.callout)
                    #if os(macOS)
                    let links = r.totals
                    Label(links.warning ? "Answer history · Check needed" :
                        (links.linked == 0 ? "Answer history · No recorded answers" : "Answer history · Events found"),
                        systemImage:links.warning ? "exclamationmark.triangle" : "list.bullet").font(.headline)
                    Text(links.counts)
                    Text("Checks submitted answers and Give Up against course events. A link cannot prove the exact answer or credit. Drafts and separate saved versions are excluded.").font(.callout)
                    if links.warning {
                        Text("An answer or changed marking could not be confirmed, even if replay matched. Keep the original and this copy. Pause study and sync. Check private study details before retrying. Nothing was repaired.")
                    }
                    #endif
                    if r.replay.issues + r.replay.unchecked > 0 {
                        Text("Keep the original and this copy. Pause sync and study. See private study details below for affected courses. Check with the same or a newer reader before continuing. Nothing was repaired.")
                    }
                    Text(r.date.formatted(date:.abbreviated,time:.standard))
                    Text("\(r.active) active · \(r.archived) archived · \(r.events) events")
                    Text("\(r.answered) answered · Corrections \(r.corrections)")
                    Text("Drafts available · \(r.pending.count) of \(r.drafts)")
                    Text("\(r.versions) recoverable versions · \(r.conflicts) flagged")
                    DisclosureGroup("Show private study details",isExpanded:$details) {
                        VStack(alignment:.leading,spacing:8) {
                            ForEach(r.titles.indices,id:\.self) { index in
                                Text(verbatim:"\(r.replay.outcomes[index].rawValue) · \(r.titles[index])").bold()
                                #if os(macOS)
                                Text(r.links[index].counts).font(.callout)
                                #endif
                            }
                            ForEach(r.flagged.indices,id:\.self) { Text(verbatim:"Flagged · "+r.flagged[$0]) }
                            ForEach(r.recent.indices,id:\.self) { Text(verbatim:r.recent[$0]) }
                            ForEach(r.pending.indices,id:\.self) { Text(verbatim:r.prompts[$0]+"\nUnsent · "+r.pending[$0]) }
                        }
                    }
                }.fixedSize(horizontal:false,vertical:true).padding().background(.quaternary,in:RoundedRectangle(cornerRadius:12))
            }
            Divider()
            Text("Each check uses a temporary offline library. Archived courses are opened only there. Nothing is merged, uploaded or restored over your library.").font(.callout)
            ForEach(copies) { item in
                VStack(alignment:.leading) {
                    Text(item.date.formatted(date:.abbreviated,time:.standard)+" · "+ByteCountFormatter.string(fromByteCount:Int64(item.size),countStyle:.file))
                    HStack {
                        Button("Check copy") { run { report = try await vault.inspect(item.id) } }
                        Button("Delete…",role:.destructive) { deleting = item }
                    }
                }.disabled(job != nil)
            }
        }.task {
            #if MENO_SAFETY_TEST
            if let exerciseID {
                run { report = try await vault.inspect(exerciseID); details = exerciseDetails }
                return
            }
            #endif
            reload()
        }.onDisappear { job?.cancel() }
        .alert("Delete this local safety copy?",isPresented:Binding(get:{deleting != nil},set:{if !$0 {deleting=nil}}),presenting:deleting) { item in
            Button("Delete copy",role:.destructive) { run { try await vault.remove(item.id) } }
            Button("Cancel",role:.cancel) {}
        } message: { item in
            Text(item.date.formatted(date:.abbreviated,time:.standard)+" · Your study library stays unchanged.")
        }
    }

    private func reload() { run {} }
    private func run(_ action: @escaping @MainActor () async throws -> Void) {
        guard job==nil else { return }
        details=false; notice=""; report=nil
        job=Task {
            defer { job=nil }
            do {
                try await action()
                copies = try await vault.list()
            } catch is CancellationError { notice="Stopped. Check the list before retrying." }
            catch let error as CopyFault { notice=error.localizedDescription }
            catch { notice="Couldn’t verify the copy. Check device storage and try again. The original is unchanged." }
        }
    }
}
