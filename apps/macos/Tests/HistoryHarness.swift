// Standalone macOS harness. Compiled alongside the production transport and
// engine client as described in the device checklist. Never instantiate a CKContainer.
import Foundation
import CryptoKit
import MenoEngine

private enum Fault: Error { case expected, interrupted, missing, account, corrupted }
private func require(_ condition: Bool, _ message: String) throws {
    if !condition { throw NSError(domain: "HistoryHarness", code: 1, userInfo: [NSLocalizedDescriptionKey: message]) }
}
private func fails(_ block: () async throws -> Void) async throws {
    do { try await block() } catch { return }
    throw Fault.expected
}

actor MockZone: HistoryZone {
    var owner = "owner-a"
    var log: [HistoryChange] = []
    var assets: [String: Data] = [:]
    var saved = 0
    var repeatedSaves = 0
    var loaded = 0
    var scans = 0
    var expire = false
    var unavailable: String?
    var breakAfter: Int?
    var flipOnPage = false
    var flipOnSave = false
    var corrupt = false
    var recreated = false

    var identityReads = 0
    var offline = false
    var hold = false
    var held: CheckedContinuation<Void, Never>?
    func goOffline(_ value: Bool) { offline = value }
    func switchAccount() { owner = "owner-b" }
    func holdPage() { hold = true }
    func waiting() -> Bool { held != nil }
    func releasePage() { held?.resume(); held = nil }
    func identity() -> String {
        identityReads += 1
        return offline ? "" : owner
    }
    func prepare(owner: String) throws -> Bool {
        guard self.owner == owner else { throw Fault.account }
        defer { recreated = false }
        return recreated
    }
    func page(since cursor: String?) async throws -> HistoryPage {
        if hold {
            hold = false
            await withCheckedContinuation { held = $0 }
        }
        if cursor == nil { scans += 1 }
        if expire && cursor != nil { expire = false; throw HistoryFailure.expired }
        if flipOnPage { flipOnPage = false; owner = "owner-b" }
        let start = Int(cursor ?? "0")!
        // A single entry per page makes staging and out-of-order tests explicit.
        let end = min(start + 1, log.count)
        return HistoryPage(changes: Array(log[start..<end]), cursor: String(end), more: end < log.count)
    }
    func asset(_ change: HistoryChange) throws -> Data {
        loaded += 1
        if corrupt { return Data("corrupt".utf8) }
        guard unavailable != change.digest, let data = assets[change.digest] else { throw Fault.missing }
        return data
    }
    func save(_ data: Data, digest: String, owner: String) throws -> String {
        guard self.owner == owner else { throw Fault.account }
        if saved == breakAfter { breakAfter = nil; throw Fault.interrupted }
        if let existing = assets[digest] {
            repeatedSaves += 1
            try require(existing == data, "immutable collision")
            return log.last(where: { $0.digest == digest })!.tag!
        }
        saved += 1
        let tag = insert(data)
        if flipOnSave { flipOnSave = false; self.owner = "owner-b" }
        return tag
    }
    @discardableResult func insert(_ data: Data) -> String {
        let id = SHA256.hash(data: data).map { String(format: "%02x", $0) }.joined()
        let tag = "tag-\(log.count)"
        assets[id] = data
        log.append(HistoryChange(digest: id, tag: tag, deleted: false))
        return tag
    }
    func removeLastAsset() {
        let key = log.last!.digest
        assets[key] = nil
        log.append(HistoryChange(digest: key, tag: nil, deleted: true))
    }
    func recreate() { recreated = true; log = []; assets = [:] }
    func interruptAfterOne() { breakAfter = saved + 1 }
    func changeOwner(page: Bool) { flipOnPage = page; flipOnSave = !page }
    func restoreOwner() { owner = "owner-a" }
    func expireCursor() { expire = true }
    func hideLast(_ yes: Bool) { unavailable = yes ? log.last!.digest : nil }
    func damage(_ yes: Bool) { corrupt = yes }
    func retag() { insert(assets[log.last!.digest]!) }
    func totals() -> [Int] { [saved, loaded, scans, assets.count] }
}

private func client() async throws -> EngineClient {
    let config = ModelConfig(provider: .offline, apiKey: nil, model: nil, baseUrl: nil,
                             refusalFallback: true, reasoningEffort: nil, serviceTier: nil)
    let client = try await EngineClient.open(databasePath: nil, model: config)
    try require(client.engine.isTemporary(), "Expected temporary database")
    return client
}

@discardableResult private func sync(_ client: EngineClient, _ zone: MockZone) async throws -> SyncResult {
    let cloud = CloudHistory(zone: zone)
    let result = try await cloud.pull(client, owner: await zone.identity())
    try require(result.revisions.isEmpty, "Returned a full outbox")
    try await cloud.push(client)
    return result
}

#if !MENO_PRIVATE_REVIEW
@main
#endif
struct HistoryHarness {
    static func main() async throws {
        let zone = MockZone()
        let a = try await client()
        let b = try await client()
        let course = try a.engine.courseAddSample(history: false)
        _ = try a.engine.courseRename(id: course.id, title: "First version")
        try await sync(a, zone)
        try await sync(a, zone)
        try await sync(a, zone)
        try require(await zone.totals() == [1, 0, 1, 1], "Idle pass downloaded a known asset")
        try await sync(b, zone)
        try require(try b.engine.courseList().first?.title == "First version", "Initial import")
        print("PASS no subscriptions, confirmed echo, no-change and independent join")

        _ = try a.engine.courseGoal(id: course.id, exam: true)
        try await sync(a, zone)
        await zone.hideLast(true)
        try await fails { try await sync(b, zone) }
        try require(try b.engine.courseList()[0].exam == false, "Missing asset changed local goal")
        await zone.hideLast(false)
        await zone.damage(true)
        try await fails { try await sync(b, zone) }
        await zone.damage(false)
        try await sync(b, zone)
        try require(try b.engine.courseList()[0].exam, "Cursor skipped a failed asset")
        await zone.expireCursor()
        let scans = await zone.scans
        try await sync(b, zone)
        try require(await zone.scans == scans + 1, "Expired token did not restart")
        let before = await zone.loaded
        await zone.retag()
        try await sync(a, zone)
        try require(await zone.loaded == before + 1, "Changed tag was ignored")
        print("PASS missing and damaged assets, expired cursor, unknown change tag")

        _ = try a.engine.courseRename(id: course.id, title: "Owner A")
        await zone.changeOwner(page: true)
        try await fails { try await sync(a, zone) }
        try await fails { try await sync(a, zone) }
        await zone.restoreOwner()
        await zone.changeOwner(page: false)
        try await fails { try await sync(a, zone) }
        await zone.restoreOwner()
        let saved = await zone.saved
        try await sync(a, zone)
        try require(await zone.saved == saved, "Saved asset uploaded twice")
        try await sync(b, zone)
        try require(try b.engine.courseList()[0].title == "Owner A", "Lost upload after identity switch")
        print("PASS owner switch on page and after save before receipt")

        // Recreating the zone invalidates cached presence even if the old
        // cursor looks plausible. Only an explicit tombstone deletes a course.
        await zone.recreate()
        await zone.interruptAfterOne()
        try await fails { try await sync(a, zone) }
        let partial = await zone.saved
        try await sync(a, zone)
        try require(await zone.saved == partial + 2, "Expected only the two remaining uploads")
        let c = try await client()
        try await sync(c, zone)
        try require(try c.engine.historyVersions().count == 3, "Lost recovery history")
        await zone.removeLastAsset()
        try await sync(a, zone)
        try require(try a.engine.courseList().count == 1, "Physical loss deleted the course")
        try require(await zone.assets.count == 3, "Missing server asset was not repaired")
        print("PASS recreated zone, partial success, receipt retry and physical repair")

        try a.engine.courseArchive(id: course.id)
        try await sync(a, zone)
        try await sync(c, zone)
        try require(try c.engine.courseArchived().count == 1, "Archive lost")
        _ = try c.engine.courseRestore(id: course.id)
        try await sync(c, zone)
        try await sync(a, zone)
        try require(try a.engine.courseList().count == 1, "Restore lost")
        _ = try c.engine.courseRename(id: course.id, title: "Conflicting work")
        try a.engine.courseDelete(id: course.id)
        try await sync(a, zone)
        let result = try await sync(c, zone)
        try require(result.conflicts == 1, "Hidden deletion conflict")
        try require(try c.engine.courseList().isEmpty, "Tombstone was ignored")
        let alternative = try c.engine.historyVersions().first { $0.title == "Conflicting work" && $0.deleted && $0.conflict }!
        _ = try c.engine.recoverHistory(hash: alternative.hash)
        try await sync(c, zone)
        try await sync(a, zone)
        try require(try a.engine.courseList().first?.title == "Conflicting work (recovered)", "Fork lost")
        print("PASS archive, restore, concurrent delete, conflict and recovered fork")

        let older = try await client()
        _ = try older.engine.courseAddSample(history: false)
        let initial = try older.engine.syncExchange(account: "owner-a", incoming: [])
        _ = try older.engine.courseGoal(id: 1, exam: true)
        let updated = try older.engine.syncExchange(account: "owner-a", incoming: [])
        let relay = MockZone()
        await relay.insert(Data(updated.revisions[1].utf8))
        let late = try await client()
        try await fails { try await sync(late, relay) }
        try require(try late.engine.courseList().isEmpty, "Dangling child imported")
        await relay.insert(Data(initial.revisions[0].utf8))
        try await sync(late, relay)
        try require(try late.engine.courseList()[0].exam, "Delayed parent not reconciled")
        print("PASS legacy envelopes, child-first pages, delayed parent and retry")
    }
}
