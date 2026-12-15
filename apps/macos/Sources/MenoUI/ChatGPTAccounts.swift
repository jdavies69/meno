import Darwin
import Foundation
import Observation

@MainActor
@Observable
final class ChatGPTAccounts {
    private static let keychainAccount = "chatgpt-connections"
    private let defaults: UserDefaults
    private let demo: Bool
    private var accounts: [String: ChatGPTAccount] = [:]
    @ObservationIgnored private var refreshes: [String: Task<String, Error>] = [:]
    @ObservationIgnored private var signingOut: Set<String> = []

    init(demo: Bool, defaults: UserDefaults) {
        self.demo = demo
        self.defaults = defaults
        if !demo, let stored = Keychain.read(Self.keychainAccount),
           let decoded = try? JSONDecoder().decode([String: ChatGPTAccount].self, from: Data(stored.utf8)) {
            accounts = decoded
        }
    }

    var saved: [ChatGPTAccount] { accounts.values.sorted { $0.label < $1.label } }

    func account(_ id: String?) -> ChatGPTAccount? {
        id.flatMap { accounts[$0] }
    }

    func authorize(previous: ChatGPTAccount?, open: (URL) async -> Bool) async throws -> ChatGPTAccount {
        guard !demo else { throw ChatGPTError.reconnect }
        let setting = "chatGPTHostID"
        let hostID = defaults.string(forKey: setting) ?? "urn:uuid:\(UUID().uuidString.lowercased())"
        defaults.set(hostID, forKey: setting)
        return try await ChatGPTAuth.authorize(hostID: hostID, previous: previous, open: open)
    }

    func save(_ account: ChatGPTAccount) async throws {
        try await withStoreLock {
            try reload()
            try store(account)
        }
    }

    private func reload() throws {
        guard Keychain.exists(Self.keychainAccount) else { accounts = [:]; return }
        guard let stored = Keychain.read(Self.keychainAccount),
              let decoded = try? JSONDecoder().decode([String: ChatGPTAccount].self, from: Data(stored.utf8)) else {
            throw ChatGPTError("Meno could not read the saved ChatGPT connections from Keychain.")
        }
        accounts = decoded
    }

    private func store(_ account: ChatGPTAccount) throws {
        var updated = accounts
        updated[account.id] = account
        let data = try JSONEncoder().encode(updated)
        guard !demo, Keychain.write(Self.keychainAccount, String(decoding: data, as: UTF8.self), label: "Meno ChatGPT connections") else {
            throw ChatGPTError("Meno could not save the ChatGPT session to Keychain.")
        }
        accounts = updated
    }

    func accessToken(for id: String) async throws -> String {
        guard !signingOut.contains(id), let account = accounts[id], let credentials = account.credentials else {
            throw ChatGPTError.reconnect
        }
        if credentials.expiresAt.timeIntervalSinceNow > 120 { return credentials.accessToken }
        if let pending = refreshes[id] { return try await pending.value }

        // A refresh token rotates. Share the exchange across simultaneous callers.
        let pending = Task {
            try await withStoreLock {
                try reload()
                guard var updated = accounts[id], let current = updated.credentials else { throw ChatGPTError.reconnect }
                if current.expiresAt.timeIntervalSinceNow > 120 { return current.accessToken }
                do {
                    let credentials = try await ChatGPTAuth.refresh(updated)
                    updated.credentials = credentials
                    try store(updated)
                    return credentials.accessToken
                } catch let error as ChatGPTError where error.needsReauthorization {
                    updated.credentials = nil
                    try store(updated)
                    throw error
                }
            }
        }
        refreshes[id] = pending
        defer { refreshes[id] = nil }
        return try await pending.value
    }

    func signOut(_ id: String) async throws -> Bool {
        signingOut.insert(id)
        defer { signingOut.remove(id) }
        if let pending = refreshes[id] { _ = try? await pending.value }
        return try await withStoreLock {
            try reload()
            guard var account = accounts[id] else { return true }
            let revoked = await ChatGPTAuth.revoke(account)
            account.credentials = nil
            try store(account)
            return revoked
        }
    }

    /// Serialize rotating token exchanges across app instances. The lock file holds no credentials.
    private func withStoreLock<T>(_ work: () async throws -> T) async throws -> T {
        guard !demo else { throw ChatGPTError.reconnect }
        let manager = FileManager.default
        let support = try manager.url(for: .applicationSupportDirectory, in: .userDomainMask, appropriateFor: nil, create: true)
        let directory = support.appendingPathComponent("Meno", isDirectory: true)
        try manager.createDirectory(at: directory, withIntermediateDirectories: true)
        let lock = directory.appendingPathComponent("chatgpt-session.lock")
        let fd = Darwin.open(lock.path, O_CREAT | O_RDWR | O_CLOEXEC | O_NOFOLLOW, S_IRUSR | S_IWUSR)
        guard fd >= 0 else { throw ChatGPTError("Meno could not open its local ChatGPT session lock.") }
        defer { Darwin.close(fd) }
        let clock = ContinuousClock()
        let deadline = clock.now.advanced(by: .seconds(25))
        while flock(fd, LOCK_EX | LOCK_NB) == -1 {
            guard errno == EWOULDBLOCK, clock.now < deadline else {
                throw ChatGPTError("Another Meno window is updating the ChatGPT connection. Try again.")
            }
            try await Task.sleep(for: .milliseconds(100))
        }
        try Task.checkCancellation()
        return try await work()
    }
}
