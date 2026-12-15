import Foundation
import MenoEngine
import Observation
import SwiftUI

public enum Appearance: String, CaseIterable, Identifiable, Sendable {
    case system, light, dark

    public var id: String { rawValue }

    var label: String {
        switch self {
        case .system: "System"
        case .light: "Light"
        case .dark: "Dark"
        }
    }

    var scheme: ColorScheme? {
        switch self {
        case .system: nil
        case .light: .light
        case .dark: .dark
        }
    }
}

/// Which hosted model to use. The offline sample is not offered here; it is
/// what `--demo` runs on.
enum ProviderChoice: String, CaseIterable, Identifiable {
    case anthropic, openAI, anthropicHosted, openAIHosted, chatGPT

    var id: String { rawValue }

    static let hostedAPI: [Self] = [.openAIHosted, .anthropicHosted]
    static let advancedAPI: [Self] = [.openAI, .anthropic]

    static func detect(key: String) -> Self? {
        let key = key.trimmingCharacters(in: .whitespacesAndNewlines)
        if key.hasPrefix("sk-ant-api") { return .anthropicHosted }
        if key.hasPrefix("sk-proj-") || key.hasPrefix("sk-svcacct-") { return .openAIHosted }
        return nil
    }

    var label: String {
        switch self {
        case .anthropic: "Anthropic (manual)"
        case .openAI: "OpenAI-compatible"
        case .anthropicHosted: "Anthropic"
        case .openAIHosted: "OpenAI"
        case .chatGPT: "ChatGPT plan"
        }
    }

    var engineProvider: Provider {
        switch self {
        case .anthropic, .anthropicHosted: .anthropic
        case .openAI: .openAiCompatible
        case .openAIHosted: .openAi
        case .chatGPT: .chatGpt
        }
    }

    var keyAccount: String? {
        switch self {
        case .anthropic: "anthropic-api-key"
        case .openAI: "openai-api-key"
        case .anthropicHosted: "anthropic-hosted-api-key"
        case .openAIHosted: "openai-hosted-api-key"
        case .chatGPT: nil
        }
    }

    var environmentKey: String? {
        switch self {
        case .anthropic, .anthropicHosted: "ANTHROPIC_API_KEY"
        case .openAI, .openAIHosted: "OPENAI_API_KEY"
        case .chatGPT: nil
        }
    }
}

/// Preferences. Everything but the API keys is kept in user defaults; the
/// keys are kept in the keychain.
@MainActor
@Observable
public final class SettingsStore {
    private let defaults: UserDefaults
    /// The demo neither reads nor writes anything outside its own run.
    let demo: Bool
    let chatGPT: ChatGPTAccounts

    var offlineNotes: Bool { didSet { save("offlineNotes", offlineNotes) } }
    var provider: ProviderChoice { didSet { save("provider", provider.rawValue) } }
    var chatGPTAccountID: String? { didSet { save("chatGPTAccountID", chatGPTAccountID) } }
    private var hostedSelections: [String: HostedModelOptions] {
        didSet { save("hostedSelections", try? JSONEncoder().encode(hostedSelections)) }
    }
    var modelOverride: String { didSet { save("model", modelOverride) } }
    var baseURL: String { didSet { save("baseURL", baseURL) } }
    var refusalFallback: Bool { didSet { save("refusalFallback", refusalFallback) } }
    var databasePath: String { didSet { save("databasePath", databasePath) } }
    var showConfidence: Bool { didSet { save("showConfidence", showConfidence) } }
    /// Questions come with answers to choose from.
    var multipleChoice: Bool { didSet { save("multipleChoice", multipleChoice) } }
    var returnChecksAnswer: Bool { didSet { save("returnChecksAnswer", returnChecksAnswer) } }
    var appearance: Appearance { didSet { save("appearance", appearance.rawValue) } }
    #if os(macOS)
    var narration: NarrationOptions {
        didSet { save("videoNarration", try? JSONEncoder().encode(narration)) }
    }
    #endif
    /// Show how many reviews are due on the Dock icon.
    var dockBadge: Bool { didSet { save("dockBadge", dockBadge) } }
    /// The parts of the last broad topic asked for, kept so they can be started later.
    var syllabus: AppModel.Syllabus? { didSet { save("syllabus", syllabus.flatMap { try? JSONEncoder().encode($0) }) } }
    /// The course to open on launch.
    var lastCourse: Int64? { didSet { save("lastCourse", lastCourse) } }

    /// Whether a key is stored, per provider.
    private(set) var hasStoredKey: [ProviderChoice: Bool] = [:]
    /// What the keychain answered this run: the key, or nil if macOS would
    /// not hand it over. Each provider is asked once at most, because every
    /// ask can put a permission prompt in front of the learner.
    private var asked: [ProviderChoice: String?] = [:]

    public init(demo: Bool, defaults: UserDefaults = .standard) {
        self.demo = demo
        offlineNotes = demo || defaults.bool(forKey: "offlineNotes")
        self.defaults = defaults
        chatGPT = ChatGPTAccounts(demo: demo, defaults: defaults)
        let env = ProcessInfo.processInfo.environment
        func string(_ key: String) -> String? { demo ? nil : defaults.string(forKey: key) }
        let manual = ["MENO_PROVIDER", "MENO_MODEL", "OPENAI_BASE_URL"].contains { env[$0] != nil }
            || string("model") != nil || string("baseURL") != nil
            || (!demo && ProviderChoice.anthropic.keyAccount.map(Keychain.exists) == true)
        let legacy: ProviderChoice = env["MENO_PROVIDER"] == "openai" ? .openAI : .anthropic
        let hosted: ProviderChoice = env["OPENAI_API_KEY"] != nil && env["ANTHROPIC_API_KEY"] == nil ? .openAIHosted : .anthropicHosted
        provider = string("provider").flatMap(ProviderChoice.init) ?? (manual ? legacy : hosted)
        chatGPTAccountID = string("chatGPTAccountID")
        if !demo, let saved = defaults.data(forKey: "hostedSelections"),
           let selections = try? JSONDecoder().decode([String: HostedModelOptions].self, from: saved) {
            hostedSelections = selections
        } else {
            hostedSelections = [:]
        }
        modelOverride = string("model") ?? env["MENO_MODEL"] ?? ""
        baseURL = string("baseURL") ?? env["OPENAI_BASE_URL"] ?? ""
        refusalFallback = demo || defaults.object(forKey: "refusalFallback") == nil ? env["MENO_NO_FALLBACK"] == nil : defaults.bool(forKey: "refusalFallback")
        #if os(iOS)
        databasePath = URL.applicationSupportDirectory.appendingPathComponent("Meno/meno.db").path
        #else
        databasePath = string("databasePath") ?? defaultDatabasePath()
        #endif
        showConfidence = demo || defaults.object(forKey: "showConfidence") == nil ? true : defaults.bool(forKey: "showConfidence")
        multipleChoice = !demo && defaults.bool(forKey: "multipleChoice")
        returnChecksAnswer = !demo && defaults.bool(forKey: "returnChecksAnswer")
        appearance = string("appearance").flatMap(Appearance.init) ?? .system
        #if os(macOS)
        narration = demo ? NarrationOptions() : defaults.data(forKey: "videoNarration")
            .flatMap { try? JSONDecoder().decode(NarrationOptions.self, from: $0) } ?? NarrationOptions()
        #endif
        lastCourse = demo ? nil : defaults.object(forKey: "lastCourse") as? Int64
        dockBadge = demo || defaults.object(forKey: "dockBadge") == nil ? true : defaults.bool(forKey: "dockBadge")
        syllabus = demo ? nil : defaults.data(forKey: "syllabus").flatMap { try? JSONDecoder().decode(AppModel.Syllabus.self, from: $0) }
        if !demo {
            for choice in ProviderChoice.allCases {
                if let account = choice.keyAccount { hasStoredKey[choice] = Keychain.exists(account) }
            }
        }
    }

    private func save(_ key: String, _ value: Any?) {
        guard !demo else { return }
        defaults.set(value, forKey: key)
    }

    /// Put a key in the keychain, or remove it when `key` is empty.
    func storeKey(_ key: String, for choice: ProviderChoice) -> Bool {
        guard !demo, let account = choice.keyAccount, Keychain.write(account, key) else { return false }
        let trimmed = key.trimmingCharacters(in: .whitespacesAndNewlines)
        hasStoredKey[choice] = !trimmed.isEmpty
        asked[choice] = trimmed.isEmpty ? nil : .some(trimmed)
        return true
    }

    private var environmentKey: String? {
        guard !demo, let name = provider.environmentKey, let key = ProcessInfo.processInfo.environment[name], !key.isEmpty else { return nil }
        return key
    }

    var usingEnvironmentKey: Bool {
        environmentKey != nil && (ProviderChoice.advancedAPI.contains(provider) || hasStoredKey[provider] != true)
    }

    /// A key is stored, but macOS would not let this build read it.
    var storedKeyUnreadable: Bool {
        guard !usingEnvironmentKey, hasStoredKey[provider] == true, let answer = asked[provider] else { return false }
        return answer == nil
    }

    private func key() -> String? {
        if usingEnvironmentKey { return environmentKey }
        guard hasStoredKey[provider] == true, let account = provider.keyAccount else { return nil }
        if let answer = asked[provider] { return answer }
        let answer = Keychain.read(account)
        asked[provider] = .some(answer)
        return answer
    }

    private func hostedSelectionKey(for choice: ProviderChoice, accountID: String?) -> String {
        if choice == .chatGPT, let id = accountID ?? chatGPTAccountID { return "chatGPT.\(id)" }
        return choice.rawValue
    }

    func hostedOptions(for choice: ProviderChoice, accountID: String? = nil) -> HostedModelOptions {
        hostedSelections[hostedSelectionKey(for: choice, accountID: accountID)] ?? .defaults(for: choice)
    }

    func setHostedOptions(_ options: HostedModelOptions, for choice: ProviderChoice) {
        hostedSelections[hostedSelectionKey(for: choice, accountID: nil)] = options
    }

    func modelConfig(for choice: ProviderChoice, credential: String?, manualModel: String? = nil,
                     manualBase: String? = nil, accountID: String? = nil) -> ModelConfig {
        let hosted = !ProviderChoice.advancedAPI.contains(choice)
        let options = hostedOptions(for: choice, accountID: accountID)
        let openAI = choice == .chatGPT || choice == .openAIHosted
        return ModelConfig(provider: choice.engineProvider, apiKey: credential, model: hosted ? options.model : manualModel,
                           baseUrl: manualBase, refusalFallback: refusalFallback,
                           reasoningEffort: openAI && options.reasoning != .automatic ? options.reasoning.rawValue : nil,
                           serviceTier: openAI ? options.speed.rawValue : nil)
    }

    func modelConfig() -> ModelConfig {
        if offlineNotes || demo {
            return ModelConfig(provider: .offline, apiKey: nil, model: nil, baseUrl: nil, refusalFallback: true,
                               reasoningEffort: nil, serviceTier: nil)
        }
        if provider == .chatGPT {
            let credentials = chatGPT.account(chatGPTAccountID)?.credentials
            let token = credentials.flatMap { $0.expiresAt > Date() ? $0.accessToken : nil }
            return modelConfig(for: .chatGPT, credential: token)
        }
        let manual = ProviderChoice.advancedAPI.contains(provider)
        return modelConfig(for: provider, credential: key(),
                           manualModel: manual ? modelOverride : nil, manualBase: manual ? baseURL : nil)
    }
}
