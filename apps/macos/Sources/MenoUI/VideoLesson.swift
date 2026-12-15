#if os(macOS)
import CryptoKit
import Foundation

/// The engine supplies a bounded storyboard and resolves each citation to
/// the actual course passage. The renderer only consumes data, never code.
struct VideoLesson: Codable, Sendable {
    let title: String
    let scenes: [Scene]
    let question: String
    let answer: String

    struct Scene: Codable, Sendable {
        let title: String
        let narration: String
        let visual: String
        let items: [Item]
        let source: String
    }

    struct Item: Codable, Sendable {
        let label: String
        let detail: String
        let value: Double
    }
}

enum VideoKind: Codable, Hashable, Sendable {
    case overview, review, concept(UInt32)

    var kc: UInt32? {
        if case .concept(let id) = self { return id }
        return nil
    }

    var stem: String {
        switch self {
        case .overview: "overview"
        case .review: "review"
        case .concept(let id): "concept-\(id)"
        }
    }
}

struct SavedVideo: Codable, Identifiable, Sendable {
    let id: UUID
    let kind: VideoKind
    let revision: String
    let created: Date
    let model: String
    /// Absent on older recordings that predate the Meno artwork and model check.
    let dark: Bool?
    let lesson: VideoLesson
    let starts: [Double]
    var narration: NarrationOptions? = nil

    var isAstraRecording: Bool { model == HostedModel.astra.id && dark != nil }

    func isCurrent(for revision: String) -> Bool {
        self.revision == revision && isAstraRecording
    }

    func sceneIndex(at seconds: Double) -> Int {
        starts.lastIndex { $0 <= seconds } ?? 0
    }
}

/// Local to this Mac, scoped to a database and course. A changed source or
/// study plan invalidates its videos. A new review never erases an old one
/// until the movie is complete and the new index has been published.
struct VideoLibrary: Sendable {
    let directory: URL

    init(root: URL, course: Int64) {
        directory = root.appendingPathComponent(String(course), isDirectory: true)
    }

    static func root(for database: String, demo: Bool) -> URL {
        if demo {
            return FileManager.default.temporaryDirectory.appendingPathComponent("MenoDemoVideos-\(UUID())")
        }
        let path = URL(fileURLWithPath: database).standardizedFileURL.path
        let digest = SHA256.hash(data: Data(path.utf8)).map { String(format: "%02x", $0) }.joined()
        return URL.applicationSupportDirectory.appendingPathComponent("Meno/Videos/\(digest)")
    }

    func movie(_ id: UUID) -> URL { directory.appendingPathComponent("\(id).mp4") }
    private func index(_ kind: VideoKind) -> URL { directory.appendingPathComponent("\(kind.stem).json") }

    func prepare() throws {
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true,
                                                attributes: [.posixPermissions: 0o700])
    }

    private func read(_ url: URL) -> SavedVideo? {
        guard let data = try? Data(contentsOf: url),
              let saved = try? JSONDecoder().decode(SavedVideo.self, from: data),
              url.lastPathComponent == index(saved.kind).lastPathComponent,
              !saved.starts.isEmpty, saved.starts.count == saved.lesson.scenes.count,
              saved.starts.first == 0, saved.starts == saved.starts.sorted(),
              FileManager.default.fileExists(atPath: movie(saved.id).path)
        else { return nil }
        return saved
    }

    func list() throws -> [SavedVideo] {
        guard FileManager.default.fileExists(atPath: directory.path) else { return [] }
        let files = try FileManager.default.contentsOfDirectory(at: directory, includingPropertiesForKeys: nil)
        return files.filter { $0.pathExtension == "json" }.compactMap(read)
            .sorted { $0.created > $1.created }
    }

    func save(_ video: SavedVideo, from rendered: URL, replacing expectedID: UUID? = nil) throws {
        guard video.isAstraRecording else { throw VideoError("Only GPT‑6.3 Astra lessons can be saved.") }
        try prepare()
        let file = index(video.kind)
        let previous = read(file)
        if let expectedID, previous?.id != expectedID {
            throw VideoError("The original video changed. Reopen Videos and try again.")
        }
        let data = try JSONEncoder().encode(video)
        try FileManager.default.moveItem(at: rendered, to: movie(video.id))
        do { try data.write(to: file, options: .atomic) }
        catch {
            try? FileManager.default.removeItem(at: movie(video.id))
            throw error
        }
        if let previous, previous.id != video.id { try? FileManager.default.removeItem(at: movie(previous.id)) }
    }

    func remove(_ video: SavedVideo) throws {
        let file = index(video.kind)
        guard read(file)?.id == video.id else { return }
        try FileManager.default.removeItem(at: movie(video.id))
        try FileManager.default.removeItem(at: file)
    }

    func removeAll() throws {
        if FileManager.default.fileExists(atPath: directory.path) {
            try FileManager.default.removeItem(at: directory)
        }
    }
}
#endif
