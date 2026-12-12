// Compiled alongside the staged bindings. Never part of an application target.
@main
struct EngineSmoke {
    static func main() throws {
        let model = ModelConfig(provider: .offline, apiKey: nil, model: nil, baseUrl: nil,
                                refusalFallback: true, reasoningEffort: nil, serviceTier: nil)
        let engine = try Engine.open(config: EngineConfig(dbPath: nil, model: model))
        guard engine.isTemporary(), try engine.courseList().isEmpty else {
            fatalError("Expected an empty temporary engine")
        }
        let sample = try engine.courseAddSample(history: true)
        guard try engine.courseList().map(\.id) == [sample.id] else {
            fatalError("Rust course did not round trip")
        }
        print("PASS Swift → UniFFI → Rust · temporary sample", sample.title)
    }
}
