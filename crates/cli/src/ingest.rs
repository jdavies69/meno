//! Getting a source into numbered, span-indexed chunks.

use crate::store::Chunk;
use std::io::Read;
use std::time::Duration;

/// Above this the source is refused, not truncated: a course built from the
/// first part of a text would silently miss the rest.
pub const MAX_SOURCE_CHARS: usize = 60_000;
const MIN_SOURCE_WORDS: usize = 40;
const MAX_FETCH_BYTES: u64 = 5_000_000;
const TARGET_CHUNK: usize = 900;
const MAX_CHUNK: usize = 1600;

pub enum Source {
    Url(String),
    File(String),
    Topic(String),
}

impl Source {
    pub fn detect(arg: &str) -> Source {
        if arg.starts_with("http://") || arg.starts_with("https://") {
            Source::Url(arg.to_string())
        } else if std::path::Path::new(arg).is_file() {
            Source::File(arg.to_string())
        } else {
            Source::Topic(arg.to_string())
        }
    }
}

type Res<T> = Result<T, Box<dyn std::error::Error>>;

/// Fetch a page and reduce it to its article text.
pub fn fetch(url: &str) -> Res<(String, String)> {
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(30))).build().into();
    let mut resp = agent.get(url).header("user-agent", concat!("elenchus/", env!("CARGO_PKG_VERSION"))).call()?;
    let mut html = String::new();
    resp.body_mut().as_reader().take(MAX_FETCH_BYTES).read_to_string(&mut html)?;
    readable(&html, url)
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
            "the source is {chars} characters; the limit is {MAX_SOURCE_CHARS}. Pick a section of it and try again: \
             a course built from a truncated source would miss the rest without saying so."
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
mod tests {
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
        assert!(check_size(&"word ".repeat(20_000)).unwrap_err().contains("limit"));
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
}
