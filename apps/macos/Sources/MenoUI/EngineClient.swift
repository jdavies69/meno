import Foundation
import MenoEngine

/// Runs engine calls off the main thread. Every call blocks until the engine
/// has an answer, and a study call can take as long as a model takes.
final class EngineClient: @unchecked Sendable {
    let engine: Engine
    /// Study calls, one at a time, in the order they were made.
    private let studying = DispatchQueue(label: "app.meno.study", qos: .userInitiated)
    /// Everything else. These never wait on a model unless they say so.
    private let reading = DispatchQueue(label: "app.meno.read", qos: .userInitiated, attributes: .concurrent)

    init(engine: Engine) {
        self.engine = engine
    }

    static func open(databasePath: String?, model: ModelConfig) async throws -> EngineClient {
        try await withCheckedThrowingContinuation { done in
            DispatchQueue.global(qos: .userInitiated).async {
                done.resume(with: Result { EngineClient(engine: try Engine.open(config: EngineConfig(dbPath: databasePath, model: model))) })
            }
        }
    }

    private func run<T>(on queue: DispatchQueue, _ work: @escaping (Engine) throws -> T) async throws -> T {
        let engine = engine
        return try await withCheckedThrowingContinuation { done in
            queue.async { done.resume(with: Result { try work(engine) }) }
        }
    }

    func study<T>(_ work: @escaping (Engine) throws -> T) async throws -> T {
        try await run(on: studying, work)
    }

    func read<T>(_ work: @escaping (Engine) throws -> T) async throws -> T {
        try await run(on: reading, work)
    }
}

/// Passes course-building progress back to the main actor.
final class IngestRelay: IngestListener, @unchecked Sendable {
    private let onEvent: @MainActor (IngestProgress) -> Void

    init(_ onEvent: @escaping @MainActor (IngestProgress) -> Void) {
        self.onEvent = onEvent
    }

    func progress(event: IngestProgress) {
        let onEvent = onEvent
        Task { @MainActor in onEvent(event) }
    }
}
