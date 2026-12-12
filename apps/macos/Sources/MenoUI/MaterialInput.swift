import Foundation
import MenoEngine
import UniformTypeIdentifiers

#if canImport(PDFKit)
import PDFKit
#endif

#if canImport(AppKit)
import AppKit
#elseif canImport(UIKit)
import UIKit
#endif

/// What the learner typed, pasted, or dropped into the course input box.
enum IdentifiedMaterial: Equatable {
    case url(URL, displayHost: String)
    case files([URL], notes: String?)
    case notes(String, wordCount: Int)
    case topic(String)

    var symbol: String {
        switch self {
        case .url: "link"
        case .files: "doc.text"
        case .notes: "text.alignleft"
        case .topic: "sparkles"
        }
    }

    var label: String {
        switch self {
        case .url(_, let host):
            "Article · \(host)"
        case .files(let urls, _):
            urls.count == 1 ? urls[0].lastPathComponent : "\(urls.count) files"
        case .notes(_, let words):
            "Study notes · \(words.formatted()) words"
        case .topic:
            "Topic · Meno writes a source"
        }
    }
}

enum MaterialInput {
    // Rust requires this many words for source text. Shorter additions
    // otherwise invoke a tutor to write new material.
    static let minNotesWords = 40

    static func identify(text: String, files: [URL]) -> IdentifiedMaterial? {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        let words = wordCount(trimmed)

        if !files.isEmpty {
            return .files(files, notes: trimmed.isEmpty ? nil : trimmed)
        }
        guard !trimmed.isEmpty else { return nil }

        if let fileURLs = detectLocalFiles(trimmed) {
            return .files(fileURLs, notes: nil)
        }
        if let (url, host) = detectWebURL(trimmed) {
            return .url(url, displayHost: host)
        }
        if words >= minNotesWords {
            return .notes(trimmed, wordCount: words)
        }
        return .topic(trimmed)
    }

    static func wordCount(_ text: String) -> Int {
        text.split(whereSeparator: \.isWhitespace).count
    }

    static func detectWebURL(_ raw: String) -> (URL, String)? {
        var candidate = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !candidate.isEmpty, !candidate.contains(where: \.isWhitespace) else { return nil }
        if candidate.hasPrefix("<"), candidate.hasSuffix(">"), candidate.count > 2 {
            candidate = String(candidate.dropFirst().dropLast())
        }
        let lower = candidate.lowercased()
        let normalized: String
        if lower.hasPrefix("http://") || lower.hasPrefix("https://") {
            normalized = candidate
        } else if lower.hasPrefix("www.") {
            normalized = "https://\(candidate)"
        } else if looksLikeBareDomainURL(candidate) {
            normalized = "https://\(candidate)"
        } else {
            return nil
        }
        guard let url = URL(string: normalized), let host = url.host, !host.isEmpty else { return nil }
        guard host.contains(".") || host.lowercased() == "localhost" else { return nil }
        let displayHost = host.lowercased().hasPrefix("www.") ? String(host.dropFirst(4)) : host
        return (url, displayHost)
    }

    /// Matches bare domain+path links such as `en.wikipedia.org/wiki/Raft` without
    /// misclassifying topics like `Node.js` or `e.g.`.
    private static func looksLikeBareDomainURL(_ candidate: String) -> Bool {
        guard !candidate.hasPrefix("/"), !candidate.hasPrefix("."), !candidate.contains("://") else { return false }
        guard let slash = candidate.firstIndex(of: "/") else { return false }
        let host = String(candidate[..<slash])
        let labels = host.split(separator: ".", omittingEmptySubsequences: false)
        guard labels.count >= 2 else { return false }
        guard let tld = labels.last, tld.count >= 2, tld.allSatisfy(\.isLetter) else { return false }
        return labels.allSatisfy { label in
            !label.isEmpty && label.allSatisfy { $0.isLetter || $0.isNumber || $0 == "-" }
        }
    }

    static func detectLocalFiles(_ raw: String) -> [URL]? {
        let lines = raw
            .components(separatedBy: .newlines)
            .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
            .filter { !$0.isEmpty }
        guard !lines.isEmpty else { return nil }
        var urls: [URL] = []
        for line in lines {
            guard let url = detectLocalFile(line) else { return nil }
            if !urls.contains(url) { urls.append(url) }
        }
        return urls
    }

    static func detectLocalFile(_ raw: String) -> URL? {
        var candidate = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !candidate.isEmpty, !candidate.contains(where: \.isNewline) else { return nil }
        if (candidate.hasPrefix("\"") && candidate.hasSuffix("\""))
            || (candidate.hasPrefix("'") && candidate.hasSuffix("'")),
           candidate.count > 2 {
            candidate = String(candidate.dropFirst().dropLast())
        }

        if candidate.lowercased().hasPrefix("file://"),
           let url = URL(string: candidate),
           url.isFileURL, (url.host ?? "").isEmpty || url.host == "localhost" {
            return url.standardizedFileURL
        }

        guard candidate.hasPrefix("/") || candidate.hasPrefix("~/") || candidate.hasPrefix("./") else {
            return nil
        }
        let unescaped = unescapeShellPath(candidate)
        let expanded = (unescaped as NSString).expandingTildeInPath
        return URL(fileURLWithPath: expanded, isDirectory: false).standardizedFileURL
    }

    private static func unescapeShellPath(_ raw: String) -> String {
        var out = ""
        out.reserveCapacity(raw.count)
        var escaped = false
        for ch in raw {
            if escaped {
                out.append(ch)
                escaped = false
            } else if ch == "\\" {
                escaped = true
            } else {
                out.append(ch)
            }
        }
        if escaped { out.append("\\") }
        return out
    }

    /// Turn an identified material into the `CourseSource` the engine expects.
    @MainActor
    static func resolve(_ material: IdentifiedMaterial) async throws -> CourseSource {
        switch material {
        case .url(let url, _):
            return .url(url: url.absoluteString)
        case .topic(let topic):
            return .topic(topic: topic)
        case .notes(let text, _):
            return .text(title: nil, origin: "Pasted notes", text: text)
        case .files(let urls, let extraNotes):
            let packet = try await Task.detached(priority:.utility) {
                try StudyPacket.read(urls, notes:extraNotes)
            }.value
            guard packet.problem == nil, packet.included.count == packet.items.count else {
                throw CocoaError(.fileReadCorruptFile)
            }
            return .text(title:packet.title,origin:packet.origin,text:packet.text)
        }
    }
}

// MARK: - Drag and drop decoding

struct DroppedContent {
    var files: [URL] = []
    var urls: [String] = []
    var texts: [String] = []
}

extension MaterialInput {
    static let dropTypes: [UTType] = [.fileURL, .url, .utf8PlainText, .plainText]

    static func loadDropped(_ providers: [NSItemProvider]) async -> DroppedContent {
        var result = DroppedContent()
        for provider in providers {
            if provider.hasItemConformingToTypeIdentifier(UTType.fileURL.identifier),
               let url = await loadURL(from: provider, typeIdentifier: UTType.fileURL.identifier),
               url.isFileURL {
                result.files.append(url)
            } else if provider.hasItemConformingToTypeIdentifier(UTType.url.identifier),
                      let url = await loadURL(from: provider, typeIdentifier: UTType.url.identifier) {
                if url.isFileURL {
                    result.files.append(url)
                } else {
                    result.urls.append(url.absoluteString)
                }
            } else if provider.hasItemConformingToTypeIdentifier(UTType.utf8PlainText.identifier),
                      let text = await loadText(from: provider, typeIdentifier: UTType.utf8PlainText.identifier) {
                result.texts.append(text)
            } else if provider.hasItemConformingToTypeIdentifier(UTType.plainText.identifier),
                      let text = await loadText(from: provider, typeIdentifier: UTType.plainText.identifier) {
                result.texts.append(text)
            }
        }
        return result
    }

    private static func loadURL(from provider: NSItemProvider, typeIdentifier: String) async -> URL? {
        await withCheckedContinuation { continuation in
            provider.loadItem(forTypeIdentifier: typeIdentifier, options: nil) { item, _ in
                if let url = item as? URL {
                    continuation.resume(returning: url)
                } else if let data = item as? Data,
                          let url = URL(dataRepresentation: data, relativeTo: nil) {
                    continuation.resume(returning: url)
                } else if let str = item as? String,
                          let url = URL(string: str.trimmingCharacters(in: .whitespacesAndNewlines)) {
                    continuation.resume(returning: url)
                } else {
                    continuation.resume(returning: nil)
                }
            }
        }
    }

    private static func loadText(from provider: NSItemProvider, typeIdentifier: String) async -> String? {
        await withCheckedContinuation { continuation in
            provider.loadItem(forTypeIdentifier: typeIdentifier, options: nil) { item, _ in
                if let str = item as? String {
                    continuation.resume(returning: str)
                } else if let data = item as? Data,
                          let str = String(data: data, encoding: .utf8) {
                    continuation.resume(returning: str)
                } else {
                    continuation.resume(returning: nil)
                }
            }
        }
    }

    @MainActor
    static func selfCheck() async throws {
        struct CheckError: LocalizedError {
            let errorDescription: String?
            init(_ message: String) { errorDescription = message }
        }

        // URLs (full, www., bare domain+path)
        guard case .url(let u1, let h1) = identify(text: "https://en.wikipedia.org/wiki/Raft", files: []),
              u1.absoluteString == "https://en.wikipedia.org/wiki/Raft", h1 == "en.wikipedia.org" else {
            throw CheckError("Failed to identify https URL.")
        }
        guard case .url(let u2, let h2) = identify(text: "www.paulgraham.com/greatwork.html", files: []),
              u2.absoluteString == "https://www.paulgraham.com/greatwork.html", h2 == "paulgraham.com" else {
            throw CheckError("Failed to identify www URL.")
        }
        guard case .url(let u3, let h3) = identify(text: "raft.github.io/raft.pdf", files: []),
              u3.absoluteString == "https://raft.github.io/raft.pdf", h3 == "raft.github.io" else {
            throw CheckError("Failed to identify bare domain URL.")
        }

        // Topics (must not misclassify Node.js or short prompts)
        guard case .topic("Node.js") = identify(text: "Node.js", files: []) else {
            throw CheckError("Misclassified Node.js topic.")
        }
        guard case .topic("How does an LLM work") = identify(text: "How does an LLM work", files: []) else {
            throw CheckError("Failed to identify short topic.")
        }

        // Pasted study notes (>= 40 words)
        let notes = Array(repeating: "Water boils when its vapour pressure equals ambient air pressure.", count: 6).joined(separator: " ")
        guard case .notes(let identifiedNotes, let count) = identify(text: notes, files: []),
              count >= minNotesWords else {
            throw CheckError("Failed to identify pasted study notes.")
        }
        guard case .text(title: nil, origin: "Pasted notes", text: let resolvedNotes) = try await resolve(.notes(identifiedNotes, wordCount: count)),
              resolvedNotes == notes else {
            throw CheckError("Failed to resolve pasted study notes.")
        }

        // Local file path & dropped files
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("meno-material-check-\(ProcessInfo.processInfo.processIdentifier)", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        let noteFile = dir.appendingPathComponent("exam-notes.md")
        try notes.write(to: noteFile, atomically: true, encoding: .utf8)

        guard case .files(let detectedFiles, nil) = identify(text: noteFile.path, files: []),
              detectedFiles == [noteFile.standardizedFileURL] else {
            throw CheckError("Failed to identify pasted local file path.")
        }
        guard case .text(_, let origin, let content) = try await resolve(.files(detectedFiles, notes: nil)),
              origin == noteFile.lastPathComponent, content == notes else {
            throw CheckError("Failed to resolve single plain-text file.")
        }
    }
}
