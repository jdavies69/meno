import Foundation
import Darwin
import PDFKit
#if os(macOS)
import AppKit
#else
import UIKit
#endif

/// A preview owns exactly the text that will be submitted. URLs, bookmarks,
/// folder names and provider errors never become engine metadata.
struct StudyPacket: Sendable {
    let id = UUID()
    struct Item: Sendable {
        let name: String
        let issue: String?
        let words: Int
        var detail: String? = nil
        var partial = false
    }
    private(set) var items: [Item] = []
    private var sections: [String] = []
    private var remainingBytes = 32 * 1024 * 1024
    var text: String { sections.joined(separator: "\n\n") }
    var words: Int { items.reduce(0) { $0 + $1.words } }
    var included: [String] { items.filter { $0.issue == nil }.map(\.name) }
    var namedSections: [(String,String)] { Array(zip(included,sections)) }
    var origin: String { included.joined(separator: ", ") }
    var title: String? {
        guard let first = included.first, first != "Pasted notes" else { return nil }
        return (first as NSString).deletingPathExtension.replacingOccurrences(of: "-", with: " ").replacingOccurrences(of: "_", with: " ")
    }
    var acceptsPartial = false
    var requiresPartialConsent: Bool { items.contains { $0.partial } }
    var problem: String? {
        if sections.isEmpty { return "No readable text. Choose another file or paste your notes." }
        if words < MaterialInput.minNotesWords { return "Add \(MaterialInput.minNotesWords - words) more words or another file to study these notes." }
        if text.unicodeScalars.count > 400_000 { return "Over 400,000 characters. Remove a file or split the notes." }
        if requiresPartialConsent && !acceptsPartial { return "Confirm the readable pages or choose another PDF." }
        return nil
    }

    struct Access: Sendable {
        var start: @Sendable (URL) -> Bool = { $0.startAccessingSecurityScopedResource() }
        var stop: @Sendable (URL) -> Void = { $0.stopAccessingSecurityScopedResource() }
        #if MENO_PRIVATE_REVIEW
        var didRead: (@Sendable (URL) -> Void)?
        #endif
    }

    private struct Issue: Error {
        let message: String
        init(_ message: String) { self.message = message }
    }
    private static let unavailable = "Can’t open this item. Download a local copy, check access and select it again."
    private static let oversized = "Over 8 MiB. Split this file into smaller parts."
    private static let unsupported = "Unsupported format. Export as UTF-8 text, Markdown, RTF or a text PDF."

    static func read(_ urls: [URL], notes: String?, access: Access = Access()) throws -> Self {
        var result = Self()
        for url in urls {
            try Task.checkCancellation()
            if result.items.count >= 32 { result.limit(); break }
            try result.readSelection(url, access: access)
        }
        if let notes, !notes.isEmpty { result.include("Pasted notes", notes) }
        return result
    }

    private mutating func limit() {
        if items.last?.name != "Additional files" {
            skip("Additional files", "Review up to 32 items at once. Choose the rest separately.")
        }
    }

    private mutating func skip(_ name: String, _ reason: String) {
        items.append(Item(name: name, issue: reason, words: 0))
    }

    private mutating func include(_ name: String, _ raw: String, detail: String? = nil, partial: Bool = false) {
        let body = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !body.isEmpty else { return skip(name,"No text. Add notes or export a text copy.") }
        guard body.unicodeScalars.count <= 400_000 else { return skip(name,"Over 400,000 characters. Split this item.") }
        guard !sections.contains(body) else { return skip(name,"Duplicate text. Included once.") }
        sections.append(body)
        items.append(Item(name: name, issue: nil, words: MaterialInput.wordCount(body), detail:detail, partial:partial))
    }

    private mutating func readSelection(_ url: URL, access: Access) throws {
        let name = url.lastPathComponent
        guard url.isFileURL, (url.host ?? "").isEmpty || url.host == "localhost" else {
            return skip(name,Self.unavailable)
        }
        let granted = access.start(url)
        defer { if granted { access.stop(url) } }
        // Ordinary local files can be readable without a security scope.
        let flags = O_RDONLY | O_CLOEXEC | O_NOFOLLOW | O_NONBLOCK
        let fd = open(url.path, flags)
        guard fd >= 0 else { return skip(name,errno == ELOOP ? "Link skipped. Select the original file directly." : Self.unavailable) }
        defer { close(fd) }
        var info = stat()
        guard fstat(fd,&info) == 0 else { return skip(name,Self.unavailable) }
        if info.st_mode & S_IFMT != S_IFDIR {
            return try readFile(fd, url, access)
        }
        if url.pathExtension.lowercased() == "rtfd" {
            #if os(macOS)
            let body = openat(fd,"TXT.rtf",flags)
            guard body >= 0 else { return skip(name,"Missing RTFD text. Export as plain text.") }
            defer { close(body) }
            return try readFile(body,url,access,package:true)
            #else
            return skip(name,Self.unsupported)
            #endif
        }
        // Pin the selected directory. Only direct entries, never symlinks,
        // nested folders or paths looked up after the scope is released.
        let copy = dup(fd)
        guard copy >= 0 else { return skip(name,Self.unavailable) }
        guard let directory = fdopendir(copy) else { close(copy); return skip(name,Self.unavailable) }
        defer { closedir(directory) }
        var children: [String] = []
        while true {
            try Task.checkCancellation()
            errno = 0
            guard let entry = readdir(directory) else {
                if errno != 0 { return skip(name,Self.unavailable) }
                break
            }
            let child = withUnsafeBytes(of: entry.pointee.d_name) { bytes in
                String(bytes: bytes.prefix(while: { $0 != 0 }), encoding: .utf8)
            }
            guard let child else { return skip(name,"Rename unreadable file names and retry.") }
            if child.hasPrefix(".") { continue }
            guard children.count < 32 else { return skip(name,"More than 32 items. Select a smaller group of files.") }
            children.append(child)
        }
        if children.isEmpty { return skip(name,"Empty folder. Select files directly.") }
        for child in children.sorted() {
            try Task.checkCancellation()
            guard items.count < 32 else { limit(); return }
            let childFD = openat(fd,child,flags)
            guard childFD >= 0 else { skip(child,errno == ELOOP ? "Link skipped. Select the original file directly." : Self.unavailable); continue }
            defer { close(childFD) }
            try readFile(childFD,url.appendingPathComponent(child, isDirectory:false),access)
        }
    }

    private mutating func readFile(_ fd: Int32, _ url: URL, _ access: Access, package: Bool = false) throws {
        let name = url.lastPathComponent
        let ext = package ? "rtf" : url.pathExtension.lowercased()
        var info = stat()
        guard fstat(fd,&info) == 0, info.st_mode & S_IFMT == S_IFREG else {
            return skip(name,"Only regular files are read. Select files inside folders separately.")
        }
        var formats = ["txt","text","md","markdown","rtf","pdf","csv","tsv"]
        #if os(macOS)
        formats += ["docx","odt","html","htm","webarchive"]
        if ext == "doc" { return skip(name,"Legacy Word file. Save as .docx or export plain text.") }
        if ext == "rtfd" { return skip(name,"Select the RTFD package directly or export plain text.") }
        #endif
        guard formats.contains(ext) else {
            return skip(name,Self.unsupported)
        }
        guard info.st_size <= 8 * 1024 * 1024 else { return skip(name,Self.oversized) }
        guard info.st_size <= remainingBytes else { return skip(name,"Packet exceeds 32 MiB. Select this file separately.") }
        let file = FileHandle(fileDescriptor:fd, closeOnDealloc:false)
        var data = Data()
        do {
            while true {
                try Task.checkCancellation()
                guard let part = try file.read(upToCount: 64 * 1024), !part.isEmpty else { break }
                guard data.count + part.count <= info.st_size else { throw Issue("File changed. Read it again.") }
                data.append(part)
                remainingBytes -= part.count
                #if MENO_PRIVATE_REVIEW
                access.didRead?(url)
                #endif
            }
            guard data.count == info.st_size else { throw Issue("Incomplete file. Download it and retry.") }
            try Task.checkCancellation()
            let text: String
            var detail: String?
            var partial = false
            switch ext {
            #if os(macOS)
            case "docx","odt","html","htm","webarchive":
                do { text = try LocalDocument.extract(data,ext:ext) }
                catch let error as LocalDocument.Failure { throw Issue(error.localizedDescription) }
                detail = "Body text only. Check lists and tables. Images, headers and footnotes may be missing."
            #endif
            case "pdf":
                guard let doc = PDFDocument(data:data) else { throw Issue("Unreadable PDF. Export a new PDF.") }
                guard !doc.isLocked, doc.allowsCopying else { throw Issue("Locked PDF. Choose an unlocked copy that permits text extraction.") }
                guard doc.pageCount <= 300 else { throw Issue("Over 300 pages. Split the PDF.") }
                var pages = [String](), missing = [String]()
                var size = 0
                for index in 0..<doc.pageCount {
                    try Task.checkCancellation()
                    guard let source = doc.page(at:index) else { throw Issue("Damaged PDF. Export it again.") }
                    let page = source.string?.trimmingCharacters(in:.whitespacesAndNewlines) ?? ""
                    guard !page.isEmpty else { missing.append(String(index+1)); continue }
                    size += page.unicodeScalars.count
                    guard size <= 400_000 else { throw Issue("Too much text. Split the PDF.") }
                    pages.append(page)
                }
                guard !pages.isEmpty else { throw Issue("No readable text. Export with OCR or paste notes.") }
                partial = !missing.isEmpty
                detail = "\(pages.count) of \(doc.pageCount) pages readable."
                if partial {
                    let label = missing.count == 1 ? "page" : "pages"
                    detail = (detail ?? "") + " No text on \(label) " + missing.joined(separator:", ") + ". Check for scans or blank pages. No OCR was performed."
                }
                text = pages.joined(separator:"\n\n")
            case "rtf":
                let controls = String(decoding:data,as:UTF8.self).lowercased()
                guard !["\\object","\\field","\\filetbl","\\deleted","\\pict","\\nextgraphic"].contains(where: controls.contains) else {
                    throw Issue("RTF contains fields, revisions or attachments. Export plain text.")
                }
                if package { detail = "Package text only. Attachments are excluded." }
                // No URL-based document sniffing or HTML importer.
                guard data.starts(with: Data("{\\rtf".utf8)),
                      let rich = try? NSAttributedString(data:data, options:[.documentType: NSAttributedString.DocumentType.rtf], documentAttributes:nil) else {
                    throw Issue("Unreadable RTF. Export as plain text.")
                }
                text = rich.string
            default:
                guard let plain = String(data:data,encoding:.utf8), !plain.contains("\0") else {
                    throw Issue("Unreadable text. Save as UTF-8.")
                }
                text = plain
            }
            try Task.checkCancellation()
            include(name,text,detail:detail,partial:partial)
        } catch is CancellationError { throw CancellationError() }
        catch let problem as Issue { skip(name,problem.message) }
        catch { skip(name,Self.unavailable) }
    }
}
