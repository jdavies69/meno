//! Getting a source into numbered, span-indexed chunks.

use crate::store::Chunk;
use std::io::Read;
use std::time::Duration;

/// Above this the source is refused, not truncated: a course built from the
/// first part of a text would silently miss the rest. Anything up to here is
/// read whole, a section at a time (see `roles::extract_with`); the ceiling is
/// where the course would outgrow the number of components one can hold.
pub const MAX_SOURCE_CHARS: usize = 400_000;
pub(crate) const MIN_SOURCE_WORDS: usize = 40;
const MAX_FETCH_BYTES: u64 = 40_000_000;
const TARGET_CHUNK: usize = 900;
const MAX_CHUNK: usize = 1600;

pub enum Source {
    Url(String),
    File(String),
    /// Text supplied directly by the learner (pasted notes or extracted document text).
    Text { title: Option<String>, origin: String, text: String },
    Topic(String),
}

impl Source {
    pub fn detect(arg: &str) -> Source {
        let trimmed = arg.trim();
        if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
            Source::Url(trimmed.to_string())
        } else if std::path::Path::new(trimmed).is_file() {
            Source::File(trimmed.to_string())
        } else if trimmed.split_whitespace().count() >= MIN_SOURCE_WORDS {
            Source::Text { title: None, origin: "Pasted notes".to_string(), text: trimmed.to_string() }
        } else {
            Source::Topic(trimmed.to_string())
        }
    }
}

use crate::Res;

/// Fetch a page and reduce it to its article text, or a PDF and reduce it to
/// the text on its pages. Returns a title, which may be empty, and the text.
pub fn fetch(url: &str) -> Res<(String, String)> {
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(60))).build().into();
    let mut resp = agent.get(url).header("user-agent", concat!("meno/", env!("CARGO_PKG_VERSION"))).call().map_err(|e| format!("could not fetch {url}: {e}"))?;
    let declared_pdf = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).is_some_and(|t| t.to_ascii_lowercase().contains("application/pdf"));
    let mut body = Vec::new();
    resp.body_mut().as_reader().take(MAX_FETCH_BYTES + 1).read_to_end(&mut body)?;
    if body.len() as u64 > MAX_FETCH_BYTES {
        return Err(format!("{url} is larger than {} MB, which is more than Meno will download", MAX_FETCH_BYTES / 1_000_000).into());
    }
    if declared_pdf || is_pdf(&body) {
        let text = pdf_text(&body).map_err(|e| format!("{url}: {e}"))?;
        return Ok((url_stem(url), text));
    }
    readable(&String::from_utf8_lossy(&body), url)
}

/// The last path segment of a URL without its extension, as a title of last resort.
fn url_stem(url: &str) -> String {
    let path = url.split(['?', '#']).next().unwrap_or(url).trim_end_matches('/');
    let name = path.rsplit('/').next().unwrap_or("");
    let stem = name.rsplit_once('.').map_or(name, |p| p.0);
    if path.matches('/').count() < 3 { String::new() } else { stem.replace(['-', '_'], " ").replace("%20", " ") }
}

pub fn is_pdf(bytes: &[u8]) -> bool {
    // The marker may sit a little way in, after a byte-order mark or junk.
    bytes[..bytes.len().min(1024)].windows(5).any(|w| w == b"%PDF-")
}

/// The text of a PDF's pages. A scan has none, and says so.
pub fn pdf_text(bytes: &[u8]) -> Result<String, String> {
    // The parser panics on some malformed files; that must not take the caller down.
    let parsed = std::panic::catch_unwind(|| pdf_extract::extract_text_from_mem(bytes));
    let raw = match parsed {
        Ok(Ok(text)) => text,
        Ok(Err(e)) => return Err(format!("the PDF could not be read ({e})")),
        Err(_) => return Err("the PDF could not be read: its structure is damaged or unsupported".into()),
    };
    let text = unwrap_pdf_lines(&raw);
    if text.split_whitespace().count() < MIN_SOURCE_WORDS {
        return Err("no text could be extracted from the PDF. If it is a scan, convert it to text first.".into());
    }
    Ok(text)
}

/// A PDF's text comes out a printed line at a time. Join words that were
/// hyphenated across a line break, so a quote of the word can be found, and
/// drop the form feeds and soft hyphens that mean nothing outside the page.
fn unwrap_pdf_lines(raw: &str) -> String {
    // Ligatures are a printer's matter too: a quote of "efficient" must find "efﬁcient".
    let raw = raw.replace(['\u{c}', '\u{ad}'], "").replace('ﬁ', "fi").replace('ﬂ', "fl").replace('ﬀ', "ff").replace('ﬃ', "ffi").replace('ﬄ', "ffl");
    let lines: Vec<&str> = raw.lines().map(str::trim_end).collect();
    let mut out = String::with_capacity(raw.len());
    for (i, line) in lines.iter().enumerate() {
        let next = lines.get(i + 1).map_or("", |l| l.trim_start());
        let broken_word = line.ends_with('-')
            && line[..line.len() - 1].chars().next_back().is_some_and(char::is_alphabetic)
            && next.chars().next().is_some_and(char::is_lowercase);
        if broken_word {
            out.push_str(&line[..line.len() - 1]);
            // The rest of the word is the start of the next line; keep the break after it.
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    // A joined word left the following line without its leading space removed.
    out.lines().map(str::trim_start).collect::<Vec<_>>().join("\n")
}

pub fn readable(html: &str, url: &str) -> Res<(String, String)> {
    let cfg = dom_smoothie::Config { text_mode: dom_smoothie::TextMode::Formatted, ..Default::default() };
    let mut reader = dom_smoothie::Readability::new(html, Some(url), Some(cfg))?;
    let article = reader.parse()?;
    Ok((article.title.to_string(), article.text_content.to_string()))
}

/// Normalise line endings and trailing space. Offsets refer to this text.
pub fn clean(text: &str) -> String {
    let unix = text.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = unix.lines().map(str::trim_end).collect();
    lines.join("\n").trim().to_string()
}

pub fn check_size(text: &str) -> Result<(), String> {
    let chars = text.chars().count();
    if chars > MAX_SOURCE_CHARS {
        return Err(format!(
            "the source is {chars} characters, and the most one course can hold is {MAX_SOURCE_CHARS} (about {} pages). \
             Split it into parts, such as one course per chapter, and add each on its own: \
             a course built from a truncated source would miss the rest without saying so.",
            MAX_SOURCE_CHARS / 3_000
        ));
    }
    if text.split_whitespace().count() < MIN_SOURCE_WORDS {
        return Err(format!("the source has under {MIN_SOURCE_WORDS} words of readable text; there is nothing to build a course from"));
    }
    Ok(())
}

/// Byte ranges of the paragraphs: runs of non-blank lines.
fn paragraphs(text: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    let mut end = 0;
    let mut pos = 0;
    for line in text.split_inclusive('\n') {
        let body = line.trim_end_matches('\n');
        if body.trim().is_empty() {
            if let Some(s) = start.take() {
                out.push((s, end));
            }
        } else {
            start.get_or_insert(pos);
            end = pos + body.len();
        }
        pos += line.len();
    }
    if let Some(s) = start {
        out.push((s, end));
    }
    out
}

/// Cut an over-long paragraph at sentence ends, or at spaces if it has none.
fn split_long(text: &str, start: usize, end: usize, out: &mut Vec<(usize, usize)>) {
    let mut from = start;
    while end - from > MAX_CHUNK {
        let window = &text[from..end];
        let limit = window.char_indices().map(|(i, _)| i).take_while(|&i| i <= MAX_CHUNK).last().unwrap_or(0);
        let head = &window[..limit];
        let cut = head
            .rmatch_indices(['.', '!', '?'])
            .map(|(i, _)| i + 1)
            .find(|&i| i >= TARGET_CHUNK / 2 && window[i..].starts_with(char::is_whitespace))
            .or_else(|| head.rfind(char::is_whitespace))
            .unwrap_or(limit)
            .max(1);
        out.push((from, from + window[..cut].trim_end().len()));
        from += cut;
        from += text[from..end].len() - text[from..end].trim_start().len();
    }
    if from < end {
        out.push((from, end));
    }
}

/// Split into chunks of a few sentences to a few paragraphs. Deterministic,
/// and every chunk is an exact slice of the input: `chunk.text == text[start..end]`.
pub fn chunk(text: &str) -> Vec<Chunk> {
    let mut pieces = Vec::new();
    for (s, e) in paragraphs(text) {
        split_long(text, s, e, &mut pieces);
    }
    // Merge short neighbours up to the target size.
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for (s, e) in pieces {
        match merged.last_mut() {
            Some(last) if last.1 - last.0 < TARGET_CHUNK && e - last.0 <= MAX_CHUNK => last.1 = e,
            _ => merged.push((s, e)),
        }
    }
    merged.into_iter().map(|(start, end)| Chunk { start, end, text: text[start..end].to_string() }).collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn check(text: &str) -> Vec<Chunk> {
        let chunks = chunk(text);
        let mut last = 0;
        for c in &chunks {
            assert_eq!(c.text, &text[c.start..c.end], "a chunk is an exact slice");
            assert!(c.start >= last, "chunks are ordered and disjoint");
            assert!(!c.text.trim().is_empty());
            assert!(c.text.len() <= MAX_CHUNK, "chunk of {} bytes", c.text.len());
            last = c.end;
        }
        // Nothing but whitespace is left out.
        let squeeze = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
        let kept: String = chunks.iter().map(|c| squeeze(&c.text)).collect();
        assert_eq!(kept, squeeze(text));
        chunks
    }

    #[test]
    fn chunks_are_exact_slices_that_cover_the_text() {
        let para = "Water boils when its vapour pressure equals the pressure around it. That is why altitude matters. ";
        let text = clean(&format!("{}\n\n{}\n\nShort.\n\n{}", para.repeat(3), para.repeat(30), para.repeat(2)));
        let chunks = check(&text);
        assert!(chunks.len() >= 4);
        assert_eq!(chunk(&text), chunks, "chunking is deterministic");
    }

    #[test]
    fn text_without_sentences_or_spaces_still_chunks() {
        check(&"word ".repeat(2000));
        check(&"é".repeat(5000));
        check("one line only");
        assert!(chunk("  \n\n ").is_empty());
    }

    #[test]
    fn small_paragraphs_merge_and_large_sources_are_refused() {
        let text = clean("First idea here.\n\nSecond idea here.\r\n\r\nThird idea here.");
        assert_eq!(check(&text).len(), 1);
        assert!(check_size(&"word ".repeat(20_000)).is_ok(), "a long study guide is accepted");
        assert!(check_size(&"word ".repeat(100_000)).unwrap_err().contains("Split it"));
        assert!(check_size("too short").is_err());
        assert!(check_size(&"enough words to make a course from ".repeat(10)).is_ok());
    }

    #[test]
    fn an_article_is_extracted_from_html() {
        let body = "<p>Water boils when its vapour pressure equals the surrounding pressure, which is why a pot boils at a lower temperature on a mountain than at the coast.</p>".repeat(8);
        let html = format!("<html><head><title>Boiling</title></head><body><nav>Home | About</nav><article><h1>Boiling</h1>{body}</article><footer>Copyright</footer></body></html>");
        let (title, text) = readable(&html, "https://example.com/boiling").unwrap();
        assert!(title.contains("Boiling"));
        assert!(text.contains("vapour pressure") && !text.contains("Copyright"));
    }

    /// A one-page PDF with the given lines of text, as bytes.
    pub(crate) fn tiny_pdf(lines: &[&str]) -> Vec<u8> {
        let mut content = String::from("BT /F1 11 Tf 14 TL 72 720 Td\n");
        for line in lines {
            content.push_str(&format!("({}) Tj T*\n", line.replace('\\', "\\\\").replace('(', "\\(").replace(')', "\\)")));
        }
        content.push_str("ET");
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_string(),
            format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_string(),
        ];
        let mut pdf = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        for (i, body) in objects.iter().enumerate() {
            offsets.push(pdf.len());
            pdf.extend(format!("{} 0 obj\n{body}\nendobj\n", i + 1).bytes());
        }
        let xref = pdf.len();
        pdf.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).bytes());
        for o in offsets {
            pdf.extend(format!("{o:010} 00000 n \n").bytes());
        }
        pdf.extend(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1).bytes());
        pdf
    }

    #[test]
    fn text_is_extracted_from_a_pdf_and_a_scan_is_refused_with_a_reason() {
        let lines = [
            "Raft is a consensus algorithm for managing a repli-",
            "cated log. It elects a leader, and the leader accepts",
            "log entries from clients and replicates them on the other",
            "servers, telling them when it is safe to apply the entries",
            "to their state machines. A candidate wins an election when",
            "it receives votes from a majority of the servers in the",
            "full cluster for the same term, and each server votes once.",
        ];
        let pdf = tiny_pdf(&lines);
        assert!(is_pdf(&pdf) && !is_pdf(b"<html><body>A page about PDF files</body></html>"));
        let text = pdf_text(&pdf).unwrap();
        assert!(text.contains("managing a replicated log"), "a word broken across lines is whole again: {text}");
        assert!(text.contains("majority of the servers"));
        assert!(check_size(&clean(&text)).is_ok());

        assert!(pdf_text(&tiny_pdf(&[])).unwrap_err().contains("scan"));
        assert!(pdf_text(b"%PDF-1.4 not really").unwrap_err().contains("could not be read"));
    }

    /// Needs the network: `cargo test -p meno-engine -- --ignored remote_pdf`.
    #[test]
    #[ignore]
    fn a_remote_pdf_is_fetched_and_read() {
        let (title, text) = fetch("https://raft.github.io/raft.pdf").unwrap();
        let text = clean(&text);
        assert_eq!(title, "raft");
        assert!(text.contains("consensus algorithm"), "{}", &text[..400.min(text.len())]);
        check_size(&text).unwrap();
        eprintln!("{} characters, {} chunks\n{}", text.chars().count(), chunk(&text).len(), text.chars().take(1500).collect::<String>());
    }

    #[test]
    fn a_url_gives_a_title_of_last_resort() {
        assert_eq!(url_stem("https://raft.github.io/raft.pdf"), "raft");
        assert_eq!(url_stem("https://example.com/papers/in-search_of.pdf?download=1"), "in search of");
        assert_eq!(url_stem("https://example.com"), "");
    }
}
