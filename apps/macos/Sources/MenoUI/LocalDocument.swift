#if os(macOS)
import Foundation
import MenoArchive
import libxml2

/// Read only selected bytes. No URL, web view, file wrapper, stylesheet,
/// relationship resolver or temporary unpack directory is involved.
enum LocalDocument {
    struct Failure: LocalizedError {
        let errorDescription: String?
        init(_ reason: String) { errorDescription = reason + " Export a text copy or a searchable PDF." }
    }
    private static let invalid = Failure("Incomplete or unreadable document.")
    private static let locked = Failure("Encrypted document. Unlock it first.")
    private static let complex = Failure("Document is too large or complex.")
    private static let linked = Failure("This document requires embedded or linked content.")
    private static let limit = 4 * 1024 * 1024

    /// libarchive validates the ZIP structure and verifies CRCs as entries
    /// are drained. Only the body and format markers are decompressed.
    private static func body(_ bytes: Data, word: Bool) throws -> Data {
        guard bytes.starts(with: [0x50,0x4b,3,4]) else {
            if bytes.starts(with: [0xd0,0xcf,0x11,0xe0]) { throw Failure("Encrypted or legacy Office file.") }
            throw invalid
        }
        let main = word ? "word/document.xml" : "content.xml"
        let markers = word ? ["[Content_Types].xml"] : ["mimetype","META-INF/manifest.xml"]
        return try bytes.withUnsafeBytes { input in
            guard let reader = archive_read_new() else { throw invalid }
            defer { archive_read_free(reader) }
            guard archive_read_support_format_zip_seekable(reader) == 0,
                  archive_read_open_memory(reader,input.baseAddress,input.count) == 0 else { throw invalid }
            var parts: [String:Data] = [:]
            var seen = Set<String>()
            var buffer = [UInt8](repeating:0,count:32768)
            while true {
                try Task.checkCancellation()
                var entry: OpaquePointer?
                let status = archive_read_next_header(reader,&entry)
                if status == 1 { break } // ARCHIVE_EOF
                guard status == 0, let entry, let path = archive_entry_pathname_utf8(entry),
                      let name = String(validatingUTF8:path), seen.insert(name).inserted else { throw invalid }
                guard seen.count <= 1024 else { throw complex }
                if archive_entry_is_encrypted(entry) != 0 { throw locked }
                guard name == main || markers.contains(name) else { continue }
                let size = archive_entry_size(entry)
                guard size >= 0 && size <= limit else { throw complex }
                var data = Data()
                while true {
                    try Task.checkCancellation()
                    let n = buffer.withUnsafeMutableBytes { archive_read_data(reader,$0.baseAddress,$0.count) }
                    guard n >= 0 && data.count + n <= size else { throw invalid }
                    if n == 0 { break }
                    data.append(contentsOf:buffer.prefix(n))
                }
                guard data.count == size else { throw invalid }
                parts[name] = data
            }
            guard let xml = parts[main], let marker = parts[markers[0]] else { throw invalid }
            if word {
                guard String(decoding:marker,as:UTF8.self).contains("wordprocessingml.document.main+xml") else { throw invalid }
            } else {
                guard String(decoding:marker,as:UTF8.self).trimmingCharacters(in:.whitespacesAndNewlines) == "application/vnd.oasis.opendocument.text",
                      let manifest = parts[markers[1]] else { throw invalid }
                if String(decoding:manifest,as:UTF8.self).contains("encryption-data") { throw locked }
            }
            return xml
        }
    }

    // Foundation's HTML tidy pass drops HTML5 wrappers while retaining
    // their children. Keep those boundaries so navigation stays excluded.
    private static func htmlTree(_ html: String) throws -> Data {
        let flags = HTML_PARSE_NONET.rawValue | HTML_PARSE_NODEFDTD.rawValue |
            HTML_PARSE_IGNORE_ENC.rawValue | HTML_PARSE_NOERROR.rawValue | HTML_PARSE_NOWARNING.rawValue
        guard let tree = htmlReadMemory(html,Int32(html.utf8.count),nil,"UTF-8",Int32(flags)) else { throw invalid }
        defer { xmlFreeDoc(tree) }
        guard let root = xmlDocGetRootElement(tree), let buffer = xmlBufferCreate() else { throw invalid }
        defer { xmlBufferFree(buffer) }
        let n = xmlNodeDump(buffer,tree,root,0,0)
        guard n > 0, n <= limit, let bytes = xmlBufferContent(buffer) else { throw invalid }
        return Data(bytes:bytes,count:Int(n))
    }

    static func extract(_ data: Data, ext: String) throws -> String {
        let word = ext == "docx", odt = ext == "odt"
        var source = data
        if word || odt { source = try body(data,word:word) }
        if ext == "webarchive" {
            guard let plist = try? PropertyListSerialization.propertyList(from:data,format:nil) as? [String:Any],
                  let main = plist["WebMainResource"] as? [String:Any],
                  main["WebResourceMIMEType"] as? String == "text/html",
                  let html = main["WebResourceData"] as? Data else { throw invalid }
            source = html
        }
        guard source.count <= limit else { throw complex }
        guard let raw = String(data:source,encoding:.utf8), !raw.contains("\0") else { throw invalid }
        // Bound tree construction as well as the later traversal. Accept
        // UTF-8 only, including documents with an encoding declaration.
        guard source.lazy.filter({ $0 == 60 }).prefix(100_001).count <= 100_000 else { throw complex }
        if raw.range(of:#"(?i)(?:<\?xml[^<>]*\bencoding|<meta\s[^<>]*?\bcharset)\s*=\s*["']?(?!utf-?8\b|["'\s])"#,options:.regularExpression) != nil {
            throw Failure("Unsupported encoding. Save as UTF-8.")
        }
        let html = !word && !odt
        // Reject DTD/entity declarations before handing any input to Foundation.
        let clean = html ? raw.replacingOccurrences(of:"(?i)<!doctype\\s+html\\s*>",with:"",options:.regularExpression) : raw
        let lower = clean.lowercased()
        guard !lower.contains("<!doctype"), !lower.contains("<!entity"), !lower.contains("<?xml-stylesheet") else { throw linked }
        if word && (lower.contains("includetext") || lower.contains("includepicture")) { throw linked }
        let xml = html ? try htmlTree(clean) : Data(clean.utf8)
        try Task.checkCancellation()
        guard let doc = try? XMLDocument(data:xml,options:[.nodeLoadExternalEntitiesNever]),
              let root = doc.rootElement() else { throw invalid }
        let rootName = word ? "document" : odt ? "document-content" : "html"
        guard root.localName?.lowercased() == rootName,
              let body = root.children?.compactMap({ $0 as? XMLElement }).first(where: { $0.localName == "body" }) else { throw invalid }
        let w = ["http://schemas.openxmlformats.org/wordprocessingml/2006/main","http://purl.oclc.org/ooxml/wordprocessingml/main"]
        let office = "urn:oasis:names:tc:opendocument:xmlns:office:1.0"
        let odText = "urn:oasis:names:tc:opendocument:xmlns:text:1.0"
        if word && !w.contains(body.uri ?? "") { throw invalid }
        if odt && body.uri != office { throw invalid }
        var output = "", count = 0, length = 0, fieldDepth = 0
        func append(_ value: String) throws {
            length += value.utf8.count
            guard length <= 1_600_000 else { throw complex }
            output += value
        }
        func visit(_ node: XMLNode, _ depth: Int, _ text: Bool) throws {
            count += 1
            guard depth < 96, count <= 100_000 else { throw complex }
            try Task.checkCancellation()
            if node.kind == .text, text, fieldDepth == 0 {
                try append(node.stringValue ?? "")
                return
            }
            guard let e = node as? XMLElement, let local = e.localName else { return }
            let tag = local.lowercased()
            var allow = text, block = false
            if word {
                if tag == "alternatecontent" { return }
                guard w.contains(e.uri ?? "") else { return }
                if ["altchunk","subdoc","object"].contains(tag) { throw linked }
                if ["del","movefrom","instrtext","deltext","drawing","pict","fldsimple","txbxcontent","rpr","ppr","sdtpr"].contains(tag) { return }
                if tag == "fldchar" {
                    let kind = e.attributes?.first(where: { $0.localName == "fldCharType" })?.stringValue
                    if kind == "begin" { fieldDepth += 1 }
                    if kind == "end" { fieldDepth -= 1 }
                    guard fieldDepth >= 0 else { throw invalid }
                    return
                }
                if tag == "r", e.children?.contains(where: { n in
                    n.kind == .element && n.localName == "rPr" && n.children?.contains(where: { $0.kind == .element && ["vanish","webHidden"].contains($0.localName ?? "") }) == true
                }) == true { return }
                if ["br","cr","tab"].contains(tag) { try append(tag == "tab" ? "\t" : "\n"); return }
                allow = tag == "t"
                block = ["p","tc","tr"].contains(tag)
            } else if odt {
                if ["section-source","dde-connection","object","object-ole"].contains(tag) { throw linked }
                if ["annotation","tracked-changes","note","deletion","hidden-text","hidden-paragraph","frame","scripts","forms","sequence-decls"].contains(tag) { return }
                if e.uri == odText {
                    if tag == "line-break" || tag == "tab" || tag == "s" {
                        try append(tag == "line-break" ? "\n" : " "); return
                    }
                    block = tag == "p" || tag == "h"
                    allow = block || (text && ["span","a"].contains(tag))
                } else {
                    guard e.uri == office && tag == "text" ||
                          e.uri == "urn:oasis:names:tc:opendocument:xmlns:table:1.0" else { return }
                    allow = false
                }
            } else {
                if ["iframe","frame","embed","object","frameset"].contains(tag) { throw linked }
                if ["script","style","noscript","template","nav","header","footer","aside","form","svg","canvas","img","del","s","strike","button","textarea","select","dialog","title","head","metadata","math","audio","video","datalist","map","output","ruby","rp","rt"].contains(tag) { return }
                let style = (e.attribute(forName:"style")?.stringValue ?? "").lowercased().filter { !$0.isWhitespace }
                if e.attribute(forName:"hidden") != nil || e.attribute(forName:"aria-hidden")?.stringValue == "true" ||
                    style.contains("display:none") || style.contains("visibility:hidden") { return }
                if tag == "br" { try append("\n"); return }
                block = ["p","div","section","article","li","tr","td","th","h1","h2","h3","h4","h5","h6","blockquote","pre","dt","dd"].contains(tag)
                allow = true
            }
            if block { try append("\n") }
            for child in e.children ?? [] { try visit(child,depth+1,allow) }
            if block { try append("\n") }
        }
        if odt {
            guard let content = body.children?.compactMap({ $0 as? XMLElement }).first(where: { $0.uri == office && $0.localName == "text" }) else { throw invalid }
            try visit(content,0,false)
        } else {
            try visit(body,0,false)
        }
        guard fieldDepth == 0 else { throw invalid }
        let result = output.split(whereSeparator: \.isNewline).map {
            $0.split(whereSeparator: \.isWhitespace).joined(separator:" ")
        }.filter { !$0.isEmpty }.joined(separator:"\n")
        guard !result.isEmpty else { throw Failure("No readable body text.") }
        return result
    }
}
#endif
