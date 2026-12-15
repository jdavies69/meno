import Foundation

struct HostedModel: Identifiable {
    let id: String
    let title: String

    static let astra = Self(id: "gpt-6.3-astra", title: "GPT‑6.3 Astra")
    static let openAI = [
        Self(id: "gpt-6.2-sol", title: "GPT‑6.2 Sol"),
        Self(id: "gpt-6.2-astra", title: "GPT‑6.2 Astra"),
        astra
    ]
    static let anthropic = [
        Self(id: "claude-opus-5-5", title: "Claude Opus 5.5"),
        Self(id: "claude-sonnet-5-5", title: "Claude Sonnet 5.5"),
        Self(id: "claude-haiku-5-5", title: "Claude Haiku 5.5")
    ]
}

enum OpenAIReasoning: String, CaseIterable, Identifiable, Codable {
    case automatic, low, medium, high, xhigh, max
    var id: String { rawValue }
    var title: String {
        if self == .xhigh { return "Extra High" }
        return rawValue.capitalized
    }
}

enum OpenAISpeed: String, CaseIterable, Identifiable, Codable {
    case standard = "default"
    case fast, ultrafast
    var id: String { rawValue }
    var title: String { self == .standard ? "Standard" : rawValue.capitalized }
}

struct HostedModelOptions: Codable {
    var model: String
    var reasoning: OpenAIReasoning = .automatic
    var speed: OpenAISpeed = .standard

    var speeds: [OpenAISpeed] {
        model == HostedModel.astra.id ? [.standard, .fast] : OpenAISpeed.allCases
    }

    static func defaults(for provider: ProviderChoice) -> Self {
        Self(model: (provider == .anthropicHosted ? HostedModel.anthropic : HostedModel.openAI)[0].id,
             speed: provider == .chatGPT ? .ultrafast : .standard)
    }
}
