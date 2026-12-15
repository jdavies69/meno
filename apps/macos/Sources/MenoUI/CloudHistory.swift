import CloudKit
import CryptoKit
import Foundation
import MenoEngine

/// A user-initiated exchange with the private database only. The local Rust
/// journal is the durable outbox. Fetching from the start avoids committing
/// a server cursor ahead of a local SQLite commit.
actor CloudHistory {
    private let container = CKContainer(identifier: "iCloud.app.meno.Meno")
    private let zone = CKRecordZone(zoneName: "MenoHistoryV1")
    private let type = "MenoRevision"
    private var remote = Set<String>()
    private var owner = ""

    struct Failure: LocalizedError {
        let errorDescription: String?
        init(_ message: String) { errorDescription = message }
    }

    private func key(_ data: Data) -> String {
        SHA256.hash(data: data).map { String(format: "%02x", $0) }.joined()
    }

    private func checkAccount() async throws {
        guard try await container.userRecordID().recordName == owner else {
            throw Failure("The iCloud account changed. Sync stopped.")
        }
    }

    func pull(_ client: EngineClient) async throws -> SyncResult {
        guard try await container.accountStatus() == .available else {
            throw Failure("iCloud is unavailable. Study history stays on this device.")
        }
        owner = try await container.userRecordID().recordName
        let account = owner
        // Verify the account binding and journal unsent edits before any upload.
        _ = try await client.study { try $0.syncExchange(account: account, incoming: []) }
        let db = container.privateCloudDatabase
        do {
            _ = try await db.recordZone(for: zone.zoneID)
        } catch let error as CKError where error.code == .zoneNotFound {
            try await checkAccount()
            _ = try await db.save(zone)
        }
        var token: CKServerChangeToken?
        var revisions = [String: String]()
        repeat {
            try Task.checkCancellation()
            let page = try await db.recordZoneChanges(inZoneWith: zone.zoneID, since: token, resultsLimit: 40)
            for (id, result) in page.modificationResultsByID {
                let record = try result.get().record
                guard record.recordType == type,
                      let url = (record["history"] as? CKAsset)?.fileURL else {
                    throw Failure("An iCloud version is incomplete. Retry without replacing local work.")
                }
                let data = try Data(contentsOf: url)
                guard key(data) == id.recordName, let raw = String(data: data, encoding: .utf8) else {
                    throw Failure("An iCloud version failed its integrity check.")
                }
                revisions[id.recordName] = raw
            }
            // Courses use explicit tombstones. Missing assets are never delete instructions.
            for deletion in page.deletions { revisions.removeValue(forKey: deletion.recordID.recordName) }
            token = page.changeToken
            if !page.moreComing { break }
        } while true
        try await checkAccount()
        try Task.checkCancellation()
        remote = Set(revisions.keys)
        let incoming = Array(revisions.values)
        return try await client.study { try $0.syncExchange(account: account, incoming: incoming) }
    }

    func push(_ revisions: [String]) async throws {
        let db = container.privateCloudDatabase
        for raw in revisions {
            let data = Data(raw.utf8)
            let digest = key(data)
            guard !remote.contains(digest) else { continue }
            try Task.checkCancellation()
            try await checkAccount()
            let file = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
            defer { try? FileManager.default.removeItem(at: file) }
            try data.write(to: file, options: .atomic)
            let id = CKRecord.ID(recordName: digest, zoneID: zone.zoneID)
            let record = CKRecord(recordType: type, recordID: id)
            record["history"] = CKAsset(fileURL: file)
            do {
                _ = try await db.save(record)
            } catch let error as CKError where error.code == .serverRecordChanged {
                // A peer may have just uploaded this exact immutable revision.
                let existing = try await db.record(for: id)
                guard let url = (existing["history"] as? CKAsset)?.fileURL,
                      try Data(contentsOf: url) == data else { throw error }
            }
            remote.insert(digest)
        }
    }
}
