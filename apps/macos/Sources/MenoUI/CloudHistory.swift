import CloudKit
import Foundation
import MenoEngine

struct HistoryChange: Sendable {
    let digest: String
    let tag: String?
    let deleted: Bool
}

struct HistoryPage: Sendable {
    let changes: [HistoryChange]
    let cursor: String
    let more: Bool
}

enum HistoryFailure: LocalizedError {
    case expired, account, wrongOwner, incomplete, integrity, stale, space, changed
    var errorDescription: String? {
        switch self {
        case .space: "Free space on this device, then review and retry. Completed transfers are kept."
        case .changed: "The local library changed. Review the new counts before syncing."
        case .expired: "The iCloud cursor expired. Retry to refresh history."
        case .wrongOwner: "This library is linked to a different iCloud account."
        case .account: "The iCloud account changed or is unavailable. Sync stopped."
        case .incomplete: "An iCloud version is incomplete or unsupported. Local history was kept."
        case .integrity: "An iCloud version failed its integrity check."
        case .stale: "This sync session is no longer current."
        }
    }
}

// Test seams stop at the CloudKit boundary. The same code drives both stores.
protocol HistoryZone: Sendable {
    func identity() async throws -> String
    func prepare(owner: String) async throws -> Bool
    func page(since: String?) async throws -> HistoryPage
    func asset(_ change: HistoryChange) async throws -> Data
    func save(_ data: Data, digest: String, owner: String) async throws -> String
}

// Conservative working-space estimate, not a guarantee about SQLite, CK
// temporary downloads, filesystem compression or concurrent writers.
enum HistorySpace {
    static func check(free: Int64, bytes: Int64) throws {
        let reserve: Int64 = 16 * 1024 * 1024
        guard free >= reserve, bytes >= 0, bytes <= (free - reserve) / 2 else {
            throw HistoryFailure.space
        }
    }

    static func readFile(_ url: URL, free: Int64) throws -> Data {
        let info = try url.resourceValues(forKeys: [.fileSizeKey, .isRegularFileKey])
        guard info.isRegularFile == true, let length = info.fileSize else { throw HistoryFailure.incomplete }
        try check(free: free, bytes: Int64(length))
        let data = try Data(contentsOf: url, options: .mappedIfSafe)
        guard data.count == length else { throw HistoryFailure.incomplete }
        return data
    }
}

private actor PrivateHistoryZone: HistoryZone {
    private let available: @Sendable () throws -> Int64

    init(available: @escaping @Sendable () throws -> Int64) {
        self.available = available
    }
    private let container = CKContainer(identifier: "iCloud.app.meno.Meno")
    private let zone = CKRecordZone(zoneName: "MenoHistoryV1")
    private let type = "MenoRevision"

    func identity() async throws -> String {
        guard try await container.accountStatus() == .available else { throw HistoryFailure.account }
        return try await container.userRecordID().recordName
    }

    func prepare(owner: String) async throws -> Bool {
        let db = container.privateCloudDatabase
        do {
            _ = try await db.recordZone(for: zone.zoneID)
            return false
        } catch let error as CKError where error.code == .zoneNotFound {
            guard try await identity() == owner else { throw HistoryFailure.account }
            try Task.checkCancellation()
            _ = try await db.save(zone)
            return true
        }
    }

    // Only metadata in the change feed. Read at most one history asset at a
    // time and check its tag again in case the record changed between calls.
    func page(since cursor: String?) async throws -> HistoryPage {
        var token: CKServerChangeToken?
        if let cursor {
            guard cursor.hasPrefix("ck1."), let bytes = Data(base64Encoded: String(cursor.dropFirst(4))),
                  let restored = try? NSKeyedUnarchiver.unarchivedObject(ofClass: CKServerChangeToken.self, from: bytes)
            else { throw HistoryFailure.expired }
            token = restored
        }
        do {
            let result = try await container.privateCloudDatabase.recordZoneChanges(
                inZoneWith: zone.zoneID, since: token, desiredKeys: [], resultsLimit: 32)
            var changes: [HistoryChange] = []
            for (id, entry) in result.modificationResultsByID {
                let record = try entry.get().record
                guard record.recordType == type else { throw HistoryFailure.incomplete }
                changes.append(HistoryChange(digest: id.recordName, tag: record.recordChangeTag, deleted: false))
            }
            for deletion in result.deletions {
                guard deletion.recordType == type else { throw HistoryFailure.incomplete }
                changes.append(HistoryChange(digest: deletion.recordID.recordName, tag: nil, deleted: true))
            }
            let bytes = try NSKeyedArchiver.archivedData(withRootObject: result.changeToken, requiringSecureCoding: true)
            return HistoryPage(changes: changes, cursor: "ck1." + bytes.base64EncodedString(), more: result.moreComing)
        } catch let error as CKError where error.code == .changeTokenExpired {
            throw HistoryFailure.expired
        }
    }

    private func bytes(_ record: CKRecord) throws -> Data {
        guard record.recordType == type, let url = (record["history"] as? CKAsset)?.fileURL else {
            throw HistoryFailure.incomplete
        }
        return try HistorySpace.readFile(url, free: available())
    }

    func asset(_ change: HistoryChange) async throws -> Data {
        let id = CKRecord.ID(recordName: change.digest, zoneID: zone.zoneID)
        let record = try await container.privateCloudDatabase.record(for: id)
        guard change.tag == nil || record.recordChangeTag == change.tag else { throw HistoryFailure.stale }
        return try bytes(record)
    }

    func save(_ data: Data, digest: String, owner: String) async throws -> String {
        let db = container.privateCloudDatabase
        let file = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: file) }
        try data.write(to: file, options: .atomic)
        let id = CKRecord.ID(recordName: digest, zoneID: zone.zoneID)
        let record = CKRecord(recordType: type, recordID: id)
        record["history"] = CKAsset(fileURL: file)
        guard try await identity() == owner else { throw HistoryFailure.account }
        try Task.checkCancellation()
        do {
            let saved = try await db.save(record)
            return saved.recordChangeTag ?? ""
        } catch let error as CKError where error.code == .serverRecordChanged {
            // A previous upload may have succeeded just before a crash.
            let existing = try await db.record(for: id)
            guard try bytes(existing) == data else { throw HistoryFailure.integrity }
            return existing.recordChangeTag ?? ""
        }
    }
}

/// Explicit foreground sync, independent of push subscriptions. The token and
/// projection commit together. Each successful upload gets its own receipt.
actor CloudHistory {
    private let zone: any HistoryZone
    private let available: @Sendable () throws -> Int64
    private var committed: (String, String)?

    init(zone: (any HistoryZone)? = nil, available: @escaping @Sendable () throws -> Int64 = {
        let path = FileManager.default.temporaryDirectory.path
        guard let n = try FileManager.default.attributesOfFileSystem(forPath: path)[.systemFreeSize] as? NSNumber
        else { throw HistoryFailure.space }
        return n.int64Value
    }) {
        self.available = available
        self.zone = zone ?? PrivateHistoryZone(available: available)
    }

    // Allow headroom for staging, SQLite journals and one asset. Downloads
    // have unknown size until CloudKit hands us the file. Recheck per record.
    func requireSpace(_ bytes: Int64 = 0) throws {
        try HistorySpace.check(free: available(), bytes: bytes)
    }

    func target() async throws -> String {
        let owner = try await zone.identity()
        try Task.checkCancellation()
        guard !owner.isEmpty else { throw HistoryFailure.account }
        return owner
    }

    private func check(_ owner: String) async throws {
        try Task.checkCancellation()
        guard try await target() == owner else { throw HistoryFailure.account }
    }

    func pull(_ client: EngineClient, owner: String) async throws -> SyncResult {
        committed = nil
        try await check(owner)
        try requireSpace()
        // Bind before creating a zone. A different account cannot start a pass.
        let pass = try await client.study { try $0.syncBegin(account: owner, reset: false) }
        try await check(owner)
        let created = try await zone.prepare(owner: owner)
        if !created || pass.cursor == nil {
            do { return try await read(client, owner: owner, pass: pass) }
            catch HistoryFailure.expired where pass.cursor != nil { /* one full rescan */ }
        }
        try await check(owner)
        let fresh = try await client.study { try $0.syncBegin(account: owner, reset: true) }
        return try await read(client, owner: owner, pass: fresh)
    }

    private func read(_ client: EngineClient, owner: String, pass: SyncPass) async throws -> SyncResult {
        var visited = Set<String>()
        var cursor = pass.cursor
        var sizes = [String: Int64]()
        var staged: Int64 = 0
        func reserve(_ digest: String, _ size: Int64) throws {
            let previous = sizes.updateValue(size, forKey: digest) ?? 0
            let (next, overflow) = (staged - previous).addingReportingOverflow(size)
            guard !overflow else { throw HistoryFailure.space }
            try requireSpace(next)
            staged = next
        }
        if let cursor { visited.insert(cursor) }
        while true {
            try await check(owner)
            try requireSpace()
            let page = try await zone.page(since: cursor)
            try await check(owner)
            guard !page.cursor.isEmpty, !page.more || visited.insert(page.cursor).inserted else { throw HistoryFailure.stale }
            for change in page.changes {
                try Task.checkCancellation()
                let raw: String?
                if change.deleted {
                    try reserve(change.digest, 0)
                    raw = nil // A physical removal is never a course tombstone.
                } else {
                    if let tag = change.tag, try await client.study({
                        try $0.syncEcho(account: owner, nonce: pass.nonce, digest: change.digest, tag: tag)
                    }) { continue }
                    try requireSpace(staged)
                    if let tag = change.tag, !tag.isEmpty {
                        let reused = try await client.study {
                            try $0.syncDownload(account: owner, nonce: pass.nonce, digest: change.digest,
                                                tag: tag, payload: nil)
                        }
                        if reused > 0 {
                            try reserve(change.digest, reused)
                            continue
                        }
                    }
                    let data = try await zone.asset(change)
                    try reserve(change.digest, Int64(data.count))
                    try await check(owner)
                    guard let value = String(data: data, encoding: .utf8) else { throw HistoryFailure.integrity }
                    if let tag = change.tag, !tag.isEmpty {
                        _ = try await client.study {
                            try $0.syncDownload(account: owner, nonce: pass.nonce, digest: change.digest,
                                                tag: tag, payload: value)
                        }
                        continue
                    }
                    raw = value // Untagged records must be fetched again on retry.
                }
                try await client.study {
                    try $0.syncStage(account: owner, nonce: pass.nonce, digest: change.digest, payload: raw)
                }
            }
            cursor = page.cursor
            if !page.more {
                try await check(owner)
                try requireSpace(staged)
                let result = try await client.study {
                    try $0.syncFinish(account: owner, nonce: pass.nonce, cursor: page.cursor)
                }
                committed = (owner, pass.nonce)
                return result
            }
        }
    }

    func push(_ client: EngineClient) async throws {
        guard let (owner, nonce) = committed else { throw HistoryFailure.stale }
        while let item = try await client.study({ try $0.syncNextAsset(account: owner, nonce: nonce) }) {
            try await check(owner)
            try requireSpace(Int64(item.payload.utf8.count))
            let tag = try await zone.save(Data(item.payload.utf8), digest: item.digest, owner: owner)
            try await check(owner)
            try await client.study { try $0.syncAck(account: owner, nonce: nonce, digest: item.digest, tag: tag) }
        }
        try await check(owner)
        try await client.study { try $0.syncSuccess(account: owner, nonce: nonce) }
        committed = nil
    }
}
