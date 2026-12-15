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

enum MaterialError: LocalizedError {
    case emptyDirectory(String)
    case emptyPDF(String)
    case unreadableFile(String)

    var errorDescription: String? {
        switch self {
        case .emptyDirectory(let name):
            "No readable study files were found in “\(name)”."
        case .emptyPDF(let name):
            "Could not extract text from \(name). If it is a scanned PDF, convert it to text first."
        case .unreadableFile(let name):
            "\(name) is not a supported text or document file. Meno reads text, Markdown, PDF, RTF, HTML, and Word files."
        }
    }
}

/// Auto-identifies URLs, local files, pasted study notes, and topics,
/// and extracts plain text from dropped documents.
enum MaterialInput {
    /// Matches `MIN_SOURCE_WORDS` in the Rust engine: anything shorter cannot
    /// be ingested verbatim as a source and is treated as a topic instead.
    static let minNotesWords = 40

    private static let richDocumentExtensions: Set<String> = [
        "rtf", "rtfd", "doc", "docx", "odt", "html", "htm", "webarchive",
    ]

    static func identify(text: String, files: [URL]) -> IdentifiedMaterial? {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        let words = wordCount(trimmed)

        if !files.isEmpty {
            return .files(files, notes: words >= minNotesWords ? trimmed : nil)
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
           url.isFileURL,
           FileManager.default.fileExists(atPath: url.path) {
            return url.standardizedFileURL
        }

        guard candidate.hasPrefix("/") || candidate.hasPrefix("~/") || candidate.hasPrefix("./") else {
            return nil
        }
        let unescaped = unescapeShellPath(candidate)
        let expanded = (unescaped as NSString).expandingTildeInPath
        guard FileManager.default.fileExists(atPath: expanded) else { return nil }
        return URL(fileURLWithPath: expanded).standardizedFileURL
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
            let resolvedFiles = try expandFiles(urls)
            // On iPad extract while the scoped file URL is still available.
            #if os(macOS)
            // Single plain UTF-8 file with no extra notes: hand straight to the engine.
            if resolvedFiles.count == 1,
               extraNotes == nil,
               let only = resolvedFiles.first,
               !isSpecialDocument(only),
               isReadableUTF8(only) {
                return .file(path: only.path)
            }
            #endif

            var sections: [String] = []
            for file in resolvedFiles {
                let extracted = try await extractText(from: file)
                let cleaned = extracted.trimmingCharacters(in: .whitespacesAndNewlines)
                if !cleaned.isEmpty {
                    sections.append(cleaned)
                }
            }
            if let extraNotes, !extraNotes.isEmpty {
                sections.append(extraNotes)
            }
            let combined = sections.joined(separator: "\n\n")
            let title: String? = resolvedFiles.count == 1
                ? resolvedFiles[0]
                    .deletingPathExtension()
                    .lastPathComponent
                    .replacingOccurrences(of: "-", with: " ")
                    .replacingOccurrences(of: "_", with: " ")
                : nil
            let origin = formatOrigin(resolvedFiles)
            return .text(title: title, origin: origin, text: combined)
        }
    }

    private static func formatOrigin(_ files: [URL]) -> String {
        switch files.count {
        case 0:
            return "Dropped files"
        case 1:
            return files[0].lastPathComponent
        case 2...3:
            return files.map(\.lastPathComponent).joined(separator: ", ")
        default:
            let head = files.prefix(2).map(\.lastPathComponent).joined(separator: ", ")
            return "\(files.count) files (\(head), …)"
        }
    }

    private static func isSpecialDocument(_ url: URL) -> Bool {
        let ext = url.pathExtension.lowercased()
        return ext == "pdf" || richDocumentExtensions.contains(ext)
    }

    private static func isReadableUTF8(_ url: URL) -> Bool {
        let accessed = url.startAccessingSecurityScopedResource()
        defer { if accessed { url.stopAccessingSecurityScopedResource() } }
        guard let data = try? Data(contentsOf: url) else { return false }
        return String(data: data, encoding: .utf8) != nil
    }

    private static func expandFiles(_ urls: [URL]) throws -> [URL] {
        var result: [URL] = []
        let fm = FileManager.default
        for url in urls {
            let accessed = url.startAccessingSecurityScopedResource()
            defer { if accessed { url.stopAccessingSecurityScopedResource() } }
            var isDir: ObjCBool = false
            guard fm.fileExists(atPath: url.path, isDirectory: &isDir) else {
                result.append(url)
                continue
            }
            if isDir.boolValue && url.pathExtension.lowercased() != "rtfd" {
                let children = (try? fm.contentsOfDirectory(
                    at: url,
                    includingPropertiesForKeys: [.isRegularFileKey],
                    options: [.skipsHiddenFiles]
                )) ?? []
                let files = children
                    .filter { (try? $0.resourceValues(forKeys: [.isRegularFileKey]).isRegularFile) == true }
                    .sorted { $0.lastPathComponent.localizedStandardCompare($1.lastPathComponent) == .orderedAscending }
                guard !files.isEmpty else {
                    throw MaterialError.emptyDirectory(url.lastPathComponent)
                }
                result.append(contentsOf: files)
            } else {
                result.append(url)
            }
        }
        return result
    }

    @MainActor
    private static func extractText(from url: URL) async throws -> String {
        let ext = url.pathExtension.lowercased()
        let name = url.lastPathComponent

        if ext == "pdf" {
            return try await Task.detached(priority: .userInitiated) {
                let accessed = url.startAccessingSecurityScopedResource()
                defer { if accessed { url.stopAccessingSecurityScopedResource() } }
                #if canImport(PDFKit)
                guard let doc = PDFDocument(url: url) else {
                    throw MaterialError.unreadableFile(name)
                }
                let text = (0..<doc.pageCount)
                    .compactMap { doc.page(at: $0)?.string }
                    .joined(separator: "\n\n")
                    .trimmingCharacters(in: .whitespacesAndNewlines)
                guard !text.isEmpty else {
                    throw MaterialError.emptyPDF(name)
                }
                return text
                #else
                throw MaterialError.unreadableFile(name)
                #endif
            }.value
        }

        if richDocumentExtensions.contains(ext) {
            let accessed = url.startAccessingSecurityScopedResource()
            defer { if accessed { url.stopAccessingSecurityScopedResource() } }
            if let attr = try? NSAttributedString(url: url, options: [:], documentAttributes: nil) {
                return attr.string
            }
            throw MaterialError.unreadableFile(name)
        }

        return try await Task.detached(priority: .userInitiated) {
            let accessed = url.startAccessingSecurityScopedResource()
            defer { if accessed { url.stopAccessingSecurityScopedResource() } }
            guard let data = try? Data(contentsOf: url),
                  let text = String(data: data, encoding: .utf8) else {
                throw MaterialError.unreadableFile(name)
            }
            return text
        }.value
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
                result.files.append(url.standardizedFileURL)
            } else if provider.hasItemConformingToTypeIdentifier(UTType.url.identifier),
                      let url = await loadURL(from: provider, typeIdentifier: UTType.url.identifier) {
                if url.isFileURL {
                    result.files.append(url.standardizedFileURL)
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
        guard case .file(path: let resolvedPath) = try await resolve(.files(detectedFiles, notes: nil)),
              resolvedPath == noteFile.standardizedFileURL.path else {
            throw CheckError("Failed to resolve single plain-text file.")
        }
    }
}
