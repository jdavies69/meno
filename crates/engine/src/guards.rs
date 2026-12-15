//! Nothing a model says is taken on trust. Every quote is looked up in the
//! text it claims to come from, and every judgement is capped by the evidence
//! that survived the lookup.

use crate::llm::schema::{ApplyProbeOut, ChoiceProbeOut, ExtractOut, GradeCorrectness, GradeOut};
use crate::store::{Anchor, Chunk, KcContent, Misconception, RubricPoint};
use meno_core::diagnostic::MAX_KCS;
use meno_core::rng::Rng;
use meno_core::{Correctness, Edge, Evidence, KcGraph};
use std::collections::{BTreeMap, BTreeSet};

// ------------------------------------------------------------------ text

/// Lower-cased words with their byte ranges. Punctuation, case and spacing do
/// not take part in matching; the words and their order do.
pub(crate) fn spans(s: &str) -> Vec<(usize, usize, String)> {
    let mut out = Vec::new();
    let mut start = None;
    for (i, c) in s.char_indices() {
        match (c.is_alphanumeric(), start) {
            (true, None) => start = Some(i),
            (false, Some(b)) => {
                out.push((b, i, s[b..i].to_lowercase()));
                start = None;
            }
            _ => {}
        }
    }
    if let Some(b) = start {
        out.push((b, s.len(), s[b..].to_lowercase()));
    }
    out
}

pub fn tokens(s: &str) -> Vec<String> {
    spans(s).into_iter().map(|t| t.2).collect()
}

fn find_run(hay: &[String], needle: &[String]) -> Option<usize> {
    if needle.is_empty() || needle.len() > hay.len() {
        return None;
    }
    (0..=hay.len() - needle.len()).find(|&i| hay[i..i + needle.len()] == *needle)
}

/// Length of the longest word sequence the two share.
fn longest_common_run(a: &[String], b: &[String]) -> usize {
    let mut best = 0;
    let mut prev = vec![0usize; b.len() + 1];
    for x in a {
        let mut cur = vec![0usize; b.len() + 1];
        for (j, y) in b.iter().enumerate() {
            if x == y {
                cur[j + 1] = prev[j] + 1;
                best = best.max(cur[j + 1]);
            }
        }
        prev = cur;
    }
    best
}

/// Where `quote` occurs in `text`, as a byte range of `text`.
pub fn locate(text: &str, quote: &str) -> Option<(usize, usize)> {
    let hay = spans(text);
    let needle = tokens(quote);
    let words: Vec<String> = hay.iter().map(|t| t.2.clone()).collect();
    let i = find_run(&words, &needle)?;
    Some((hay[i].0, hay[i + needle.len() - 1].1))
}

/// Widen a byte range of `text` to whole sentences. A sentence ends after
/// `.`, `!` or `?` followed by white space, or at a blank line.
fn sentence_bounds(text: &str, start: usize, end: usize) -> (usize, usize) {
    // Where the sentence ending at this character stops, if one does.
    let stop = |i: usize, c: char| -> Option<usize> {
        let after = i + c.len_utf8();
        let rest = &text[after..];
        if matches!(c, '.' | '!' | '?') && rest.chars().next().is_none_or(char::is_whitespace) {
            Some(after)
        } else if c == '\n' && rest.starts_with('\n') {
            Some(i)
        } else {
            None
        }
    };
    let from = text[..start].char_indices().rev().find(|&(i, c)| stop(i, c).is_some()).map_or(0, |(i, c)| i + c.len_utf8());
    let from = start - text[from..start].trim_start().len();
    // The range may itself end with the full stop, so look from its last character.
    let last = text[..end].char_indices().next_back().map_or(end, |(i, _)| i).max(start);
    let to = text[last..].char_indices().find_map(|(i, c)| stop(last + i, c)).unwrap_or(text.len());
    (from, to.max(end))
}

/// Source sentences shared by the study view and the video tutor. All
/// ranges, including the highlighted evidence, are relative to the chunk.
pub struct Passage {
    pub chunk: usize,
    pub start: usize,
    pub end: usize,
    pub marks: Vec<(usize, usize)>,
}

pub fn passages(kc: &KcContent, chunks: &[Chunk]) -> Vec<Passage> {
    let mut out = Vec::new();
    for (c, chunk) in chunks.iter().enumerate() {
        let text = chunk.text.as_str();
        let evidence: Vec<(usize, usize)> = kc.rubric.iter().filter(|r| r.chunk == c).filter_map(|r| locate(text, &r.quote)).collect();
        let cited = kc.anchors.iter().filter(|a| a.chunk == c && a.start < a.end && a.end <= text.len() && text.is_char_boundary(a.start) && text.is_char_boundary(a.end)).map(|a| (a.start, a.end));
        let mut spans: Vec<(usize, usize)> = cited.chain(evidence.iter().copied()).map(|(s, e)| sentence_bounds(text, s, e)).collect();
        spans.sort_unstable();
        let mut merged: Vec<(usize, usize)> = Vec::new();
        for (s, e) in spans {
            match merged.last_mut() {
                Some(last) if s <= last.1 || text[last.1..s].trim().is_empty() => last.1 = last.1.max(e),
                _ => merged.push((s, e)),
            }
        }
        for (s, e) in merged {
            let mut marks: Vec<(usize, usize)> = evidence.iter().filter(|m| m.0 >= s && m.1 <= e).copied().collect();
            marks.sort_unstable();
            out.push(Passage { chunk: c, start: s, end: e, marks });
        }
    }
    out
}

const STOPWORDS: [&str; 44] = [
    "a", "an", "the", "of", "to", "in", "on", "at", "by", "for", "with", "and", "or", "is", "are", "was", "be", "it",
    "its", "this", "that", "these", "those", "as", "if", "then", "than", "what", "why", "how", "when", "which", "who",
    "does", "do", "did", "would", "will", "can", "could", "you", "your", "from", "not",
];

fn content_set(s: &str) -> BTreeSet<String> {
    tokens(s).into_iter().filter(|t| !STOPWORDS.contains(&t.as_str())).collect()
}

/// Words that carry no idea of their own, beyond the stopwords: left out
/// when asking whether two texts say the same thing.
const FILLER: [&str; 40] = [
    "more", "most", "less", "there", "their", "they", "them", "has", "have", "had", "been", "being", "only", "so", "because", "also", "while", "where",
    "each", "must", "may", "might", "should", "into", "about", "between", "both", "any", "all", "such", "no", "but", "very", "just", "some", "one", "we",
    "i", "he", "she",
];

/// A word reduced far enough that its inflections meet: boils, boiled and
/// boiling are one word here, as are rise and rises. Not a linguistic stem;
/// the two sides of a comparison only have to be cut the same way.
fn stem(word: &str) -> String {
    let mut w = word;
    for suffix in ["ing", "ed", "es", "ly"] {
        if w.len() > suffix.len() + 2 && w.is_char_boundary(w.len() - suffix.len()) && w.ends_with(suffix) {
            w = &w[..w.len() - suffix.len()];
            break;
        }
    }
    if w.len() > 3 && w.ends_with('s') && !w.ends_with("ss") {
        w = &w[..w.len() - 1];
    }
    if w.len() > 3 && w.ends_with('e') {
        w = &w[..w.len() - 1];
    }
    w.to_string()
}

/// The ideas in a text, as a set: its words without stopwords, filler,
/// inflection or order.
fn stems(s: &str) -> BTreeSet<String> {
    tokens(s).iter().filter(|t| !STOPWORDS.contains(&t.as_str()) && !FILLER.contains(&t.as_str())).map(|t| stem(t)).collect()
}

/// Whether two statements have an idea in common, by their words. Two
/// statements a model calls the same that share none are not taken as a match.
pub fn share_an_idea(a: &str, b: &str) -> bool {
    !stems(a).is_disjoint(&stems(b))
}

// ------------------------------------------------------------ extraction

const MIN_ANCHOR_WORDS: usize = 4;
const MIN_RUBRIC_QUOTE_WORDS: usize = 3;
const MAX_RUBRIC_POINTS: usize = 5;

/// The most areas one course is sorted into.
pub const MAX_AREAS: usize = 12;
const MAX_AREA_CHARS: usize = 48;

/// An area's name as it is stored: on one line and not too long.
pub fn area_name(s: &str) -> String {
    let joined = s.split_whitespace().collect::<Vec<_>>().join(" ");
    joined.chars().take(MAX_AREA_CHARS).collect::<String>().trim_end().to_string()
}

/// `area` as it is already spelt in `known`, if it is there in other
/// capitals; otherwise as given, and now known.
pub fn same_area(known: &mut Vec<String>, area: String) -> String {
    if area.is_empty() {
        return area;
    }
    match known.iter().find(|k| k.to_lowercase() == area.to_lowercase()) {
        Some(k) => k.clone(),
        None => {
            known.push(area.clone());
            area
        }
    }
}

/// An extraction that passed every check.
#[derive(Debug, PartialEq)]
pub struct Extraction {
    pub title: String,
    pub kcs: Vec<KcContent>,
    pub edges: Vec<Edge>,
}

/// The most components one course can hold.
pub const fn max_kcs() -> usize {
    MAX_KCS
}

fn is_slug(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !s.starts_with('-')
        && !s.ends_with('-')
}

/// Check an extraction against the source. Returns every fault found, so the
/// model can be shown all of them at once.
pub fn verify_extraction(out: &ExtractOut, chunks: &[Chunk]) -> Result<Extraction, Vec<String>> {
    let mut faults = Vec::new();
    if out.kcs.is_empty() {
        faults.push("no knowledge components were extracted".to_string());
    }
    if out.kcs.len() > MAX_KCS {
        faults.push(format!("{} knowledge components; the limit is {MAX_KCS}", out.kcs.len()));
    }

    let mut index: BTreeMap<&str, usize> = BTreeMap::new();
    let mut areas: Vec<String> = Vec::new();
    let mut kcs = Vec::with_capacity(out.kcs.len());
    for (i, kc) in out.kcs.iter().enumerate() {
        let name = if kc.slug.is_empty() { format!("kc #{i}") } else { format!("'{}'", kc.slug) };
        if !is_slug(&kc.slug) {
            faults.push(format!("{name}: slug must be lower-case kebab-case"));
        } else if index.insert(kc.slug.as_str(), i).is_some() {
            faults.push(format!("{name}: slug is used twice"));
        }
        if kc.statement.trim().is_empty() {
            faults.push(format!("{name}: empty statement"));
        }

        // Find a quote in the chunk it cites, or say why it cannot be found.
        let quote = |what: &str, chunk: u32, text: &str, min_words: usize| -> Result<Anchor, String> {
            let c = chunks.get(chunk as usize).ok_or_else(|| format!("{name}: {what} cites chunk {chunk}, which does not exist"))?;
            if tokens(text).len() < min_words {
                return Err(format!("{name}: {what} quote \"{text}\" is under {min_words} words"));
            }
            let (start, end) = locate(&c.text, text).ok_or_else(|| format!("{name}: {what} quote \"{text}\" is not in chunk {chunk}"))?;
            Ok(Anchor { chunk: chunk as usize, start, end })
        };

        let mut anchors = Vec::new();
        for a in &kc.anchors {
            match quote("anchor", a.chunk, &a.quote, MIN_ANCHOR_WORDS) {
                Ok(found) => anchors.push(found),
                Err(fault) => faults.push(fault),
            }
        }
        let mut rubric = Vec::new();
        for r in &kc.rubric {
            if r.point.trim().is_empty() {
                faults.push(format!("{name}: empty rubric point"));
            }
            match quote("rubric", r.chunk, &r.quote, MIN_RUBRIC_QUOTE_WORDS) {
                // Stored as the source's own bytes, not the model's copy of them.
                Ok(a) => rubric.push(RubricPoint { point: r.point.trim().to_string(), chunk: a.chunk, quote: chunks[a.chunk].text[a.start..a.end].to_string() }),
                Err(fault) => faults.push(fault),
            }
        }
        if kc.anchors.is_empty() {
            faults.push(format!("{name}: no anchor; every component must cite the source"));
        }
        if kc.rubric.is_empty() || kc.rubric.len() > MAX_RUBRIC_POINTS {
            faults.push(format!("{name}: {} rubric points; 1 to {MAX_RUBRIC_POINTS} are required", kc.rubric.len()));
        }

        let mut seen = BTreeSet::new();
        for m in &kc.misconceptions {
            if m.id.trim().is_empty() || m.belief.trim().is_empty() {
                faults.push(format!("{name}: misconception with an empty id or belief"));
            } else if !seen.insert(m.id.as_str()) {
                faults.push(format!("{name}: misconception id '{}' is used twice", m.id));
            }
        }
        kcs.push(KcContent {
            slug: kc.slug.clone(),
            statement: kc.statement.trim().to_string(),
            kind: kc.kind.as_str().to_string(),
            rubric,
            misconceptions: kc
                .misconceptions
                .iter()
                .map(|m| Misconception { id: m.id.clone(), belief: m.belief.clone(), tell: m.tell.clone() })
                .collect(),
            anchors,
            // One spelling for each area, the first one used.
            area: same_area(&mut areas, area_name(&kc.area)),
        });
    }
    if areas.len() > MAX_AREAS {
        faults.push(format!("{} areas; use at most {MAX_AREAS}, and give components that belong together the same area", areas.len()));
    }

    let mut edges = Vec::new();
    let mut seen = BTreeSet::new();
    for e in &out.edges {
        let (Some(&p), Some(&d)) = (index.get(e.prereq.as_str()), index.get(e.dependent.as_str())) else {
            faults.push(format!("edge {} -> {}: names a slug that is not a component", e.prereq, e.dependent));
            continue;
        };
        if p == d {
            faults.push(format!("edge {} -> {}: a component cannot be its own prerequisite", e.prereq, e.dependent));
        } else if !(e.weight > 0.0 && e.weight <= 1.0) {
            faults.push(format!("edge {} -> {}: weight {} is outside (0, 1]", e.prereq, e.dependent, e.weight));
        } else if !seen.insert((p, d)) {
            faults.push(format!("edge {} -> {}: listed twice", e.prereq, e.dependent));
        } else {
            edges.push(Edge { prereq: p, dependent: d, weight: e.weight });
        }
    }
    if faults.is_empty()
        && let Err(e) = KcGraph::new(kcs.len(), &edges) {
            faults.push(format!("the prerequisite edges are not a valid acyclic graph: {e}"));
        }
    if faults.is_empty() { Ok(Extraction { title: out.title.trim().to_string(), kcs, edges }) } else { Err(faults) }
}

// ----------------------------------------------------------------- probe

const MAX_QUESTION_CHARS: usize = 700;
/// A shared word sequence this long is a quotation, not a coincidence.
const QUOTED_RUN: usize = 7;
const REPEAT_OVERLAP: f64 = 0.8;

const HINT_MARKERS: [&str; 22] = [
    "hint", "remember that", "recall that", "keep in mind", "note that", "as a reminder", "the answer is",
    "the key is", "the trick is", "in other words", "i.e.", "that is to say", "as you know", "as we saw",
    "bearing in mind", "bear in mind", "don't forget", "do not forget", "as you learned", "you learned that", "as you read", "we know that",
];

/// Openings that hand the learner a premise. They also set up honest
/// situations ("given that the cluster has five servers"), so they count only
/// when what follows covers much of a rubric point.
const PREMISE_MARKERS: [&str; 8] =
    ["given that", "knowing that", "considering that", "seeing that", "the fact that", "now that you know", "assuming that", "it is known that"];

/// A rubric point this much covered by the question has been stated by it.
const RESTATED: (usize, usize) = (4, 5);
/// After a premise marker, less is needed.
const RESTATED_AS_PREMISE: (usize, usize) = (3, 5);
/// Below this many distinct ideas a point is too short to compare as a set:
/// any question about the topic would cover it.
const MIN_POINT_IDEAS: usize = 4;

/// Faults in a generated question. Empty means it may be shown.
///
/// These are lexical checks. They catch a question that quotes the source, the
/// rubric or the component itself, gives a hint, offers options, or repeats
/// itself; and one that restates a rubric point with its words reordered or
/// inflected differently, hands it over as a premise, or names the figure it
/// turns on. They cannot catch a point given away in words it shares nothing
/// with: "thinner air" for "lower atmospheric pressure" gets through. The
/// grader does not credit words the question supplied (`verify_grade`), so
/// such a leak cannot earn rubric hits by being repeated back; it can still
/// make the question easier than it should be.
pub fn check_probe(question: &str, kc: &KcContent, chunks: &[Chunk], prior: &[String]) -> Vec<String> {
    let mut faults = Vec::new();
    let q = question.trim();
    let words = tokens(q);
    if words.len() < 4 {
        faults.push("the question is empty or too short to be a question".to_string());
        return faults;
    }
    if q.chars().count() > MAX_QUESTION_CHARS {
        faults.push(format!("the question is over {MAX_QUESTION_CHARS} characters"));
    }
    match q.matches('?').count() {
        1 if q.ends_with('?') => {}
        1 => faults.push("the question mark must end the text; nothing may follow the question".to_string()),
        0 => faults.push("there is no question".to_string()),
        n => faults.push(format!("{n} questions were asked; ask exactly one")),
    }

    let lower = q.to_lowercase();
    for m in HINT_MARKERS {
        if lower.contains(m) {
            faults.push(format!("contains \"{m}\", which reads as a hint"));
        }
    }
    let options = ["a)", "b)", "(a)", "(b)", "a.", "b."].iter().filter(|o| lower.contains(&format!(" {o} "))).count();
    if options >= 2 || lower.contains("true or false") || lower.contains("which of the following") {
        faults.push("offers options to choose from; the learner must produce the answer".to_string());
    }

    // The answer, in the forms Rust knows it.
    let mut leak = |what: &str, text: &str, whole_counts: bool| {
        let t = tokens(text);
        let run = longest_common_run(&words, &t);
        let most_of_it = whole_counts && t.len() >= 4 && run >= t.len().saturating_mul(4).div_ceil(5).max(4);
        if run >= QUOTED_RUN || most_of_it {
            faults.push(format!("repeats {run} consecutive words of {what}"));
        }
    };
    leak("the component statement", &kc.statement, true);
    for r in &kc.rubric {
        leak("a rubric point", &r.point, true);
        leak("the source text behind a rubric point", &r.quote, true);
    }
    for span in kc.spans(chunks) {
        leak("the source text", span, false);
    }

    // The same point in another order or inflection. Only the rubric is held
    // to this: a question may name its topic, so the component's statement is
    // not, but each rubric point is something the answer has to supply.
    let asked = stems(q);
    let premise = PREMISE_MARKERS.iter().find(|m| lower.contains(**m));
    let at_least = |covered: usize, of: usize, (num, den): (usize, usize)| covered * den >= of * num;
    for (i, r) in kc.rubric.iter().enumerate() {
        for (what, text) in [("rubric point", r.point.as_str()), ("the source text behind rubric point", r.quote.as_str())] {
            let point = stems(text);
            let covered = point.intersection(&asked).count();
            let n = point.len();
            // A figure the point turns on, with enough of the rest to show it is that figure.
            let figure = point.iter().find(|w| w.len() >= 2 && w.chars().all(|c| c.is_ascii_digit()) && asked.contains(*w));
            if n >= MIN_POINT_IDEAS && at_least(covered, n, RESTATED) {
                faults.push(format!("states {what} {i} in other words: {covered} of its {n} key words are in the question"));
            } else if let Some(m) = premise.filter(|_| (n >= MIN_POINT_IDEAS && at_least(covered, n, RESTATED_AS_PREMISE)) || (n == 3 && covered == 3)) {
                faults.push(format!("gives {what} {i} away as a premise (\"{m}\", then {covered} of its {n} key words)"));
            } else if let Some(f) = figure.filter(|_| n >= 3 && at_least(covered - 1, n - 1, (1, 2))) {
                faults.push(format!("contains \"{f}\", the figure {what} {i} turns on"));
            } else {
                continue;
            }
            break;
        }
    }

    let mine = content_set(q);
    for (i, p) in prior.iter().enumerate() {
        let theirs = content_set(p);
        let union = mine.union(&theirs).count();
        if union > 0 && mine.intersection(&theirs).count() as f64 / union as f64 >= REPEAT_OVERLAP {
            faults.push(format!("is nearly the same as earlier question #{}", i + 1));
        }
    }
    faults
}

/// Spelling a small integer out must not bypass the existing exam key guard.
/// Limit normalization to standalone English numerals to preserve prose answers.
pub(crate) fn exam_key(text: &str) -> Vec<String> {
    let mut words = tokens(text);
    if words.len() == 1 {
        let numbers = ["zero", "one", "two", "three", "four", "five", "six", "seven",
            "eight", "nine", "ten", "eleven", "twelve"];
        if let Some(n) = numbers.iter().position(|&s| s == words[0]) {
            words[0] = n.to_string();
        }
    }
    words
}

/// Tighten the exam gate for inflected, reordered or padded stems. Keep
/// quantities and negation, and avoid fuzzy matching on very short prompts.
pub(crate) fn repeated_exam_stem(question: &str, prior: &[String]) -> bool {
    let concepts = |s: &str| {
        tokens(s).into_iter().filter(|w| {
            matches!(w.as_str(), "not" | "no" | "one") ||
                (!STOPWORDS.contains(&w.as_str()) && !FILLER.contains(&w.as_str()))
        }).map(|w| stem(&w)).collect::<BTreeSet<_>>()
    };
    let mine = concepts(question);
    mine.len() >= 4 && prior.iter().any(|old| {
        let theirs = concepts(old);
        let common = mine.intersection(&theirs).count();
        common >= 4 && (mine == theirs ||
            (common == mine.len().min(theirs.len()) && mine.len().abs_diff(theirs.len()) <= 2))
    })
}

// --------------------------------------------------------------- choices

/// Answers offered with a question: the right one and this many wrong ones.
pub const DISTRACTORS: usize = 3;
const MAX_OPTION_CHARS: usize = 280;

const OPTION_MARKERS: [&str; 6] = ["all of the above", "none of the above", "both of the above", "neither of the above", "both a and b", "the other options"];

/// The answers on offer with a question, in the order they are shown.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Choices {
    pub options: Vec<String>,
    /// Which of them is right.
    pub correct: usize,
    /// For each option, the listed misconception that leads to it.
    pub misconceptions: Vec<Option<u16>>,
}

/// Check the answers a model offered with its question, and put them in the
/// order they will be shown. Returns every fault found.
///
/// Like the question checks these are lexical. They catch options that are
/// missing, repeated, lifted from the source, given away by the question, or
/// picked out by their shape. Whether a distractor is really wrong, and the
/// right answer really right, rests on the model.
pub fn verify_choices(out: &ChoiceProbeOut, kc: &KcContent, chunks: &[Chunk]) -> Result<Choices, Vec<String>> {
    let mut faults = Vec::new();
    if out.distractors.len() != DISTRACTORS {
        faults.push(format!("{} distractors; exactly {DISTRACTORS} are required", out.distractors.len()));
    }
    let texts: Vec<&str> = std::iter::once(out.correct.as_str()).chain(out.distractors.iter().map(|d| d.text.as_str())).map(str::trim).collect();
    let name = |i: usize| if i == 0 { "the correct option".to_string() } else { format!("distractor {i}") };
    let words: Vec<Vec<String>> = texts.iter().map(|t| tokens(t)).collect();
    for (i, text) in texts.iter().enumerate() {
        if words[i].is_empty() {
            faults.push(format!("{} is empty", name(i)));
            continue;
        }
        if text.chars().count() > MAX_OPTION_CHARS {
            faults.push(format!("{} is over {MAX_OPTION_CHARS} characters", name(i)));
        }
        let lower = text.to_lowercase();
        for m in OPTION_MARKERS {
            if lower.contains(m) {
                faults.push(format!("{} says \"{m}\"; each option must stand on its own", name(i)));
            }
        }
        if let Some(j) = (0..i).find(|&j| words[j] == words[i]) {
            faults.push(format!("{} repeats {}", name(i), name(j)));
        }
        // Recognising the source's wording is not knowing the idea.
        for span in kc.spans(chunks) {
            let run = longest_common_run(&words[i], &tokens(span));
            if run >= QUOTED_RUN {
                faults.push(format!("{} repeats {run} consecutive words of the source text; put it in other words", name(i)));
            }
        }
    }
    // The right answer must not be the one that looks different.
    let length = |i: usize| texts[i].chars().count();
    let wrong = 1..texts.len();
    if let (Some(longest), Some(shortest)) = (wrong.clone().map(length).max(), wrong.map(length).min())
        && shortest > 0
    {
        if length(0) > longest * 2 + 20 {
            faults.push("the correct option is much longer than every distractor, which gives it away".to_string());
        } else if length(0) * 2 + 20 < shortest {
            faults.push("the correct option is much shorter than every distractor, which gives it away".to_string());
        }
    }
    let question = tokens(&out.question);
    let run = longest_common_run(&question, &words[0]);
    if run >= QUOTED_RUN || (words[0].len() >= 4 && run >= words[0].len().saturating_mul(4).div_ceil(5).max(4)) {
        faults.push(format!("the question repeats {run} consecutive words of the correct option"));
    }
    if !faults.is_empty() {
        return Err(faults);
    }

    // An id that is not one of the component's is dropped, as it is for the grader.
    let misconception = |id: &Option<String>| id.as_deref().and_then(|id| kc.misconceptions.iter().position(|m| m.id == id)).map(|i| i as u16);
    let mut order: Vec<(String, bool, Option<u16>)> = vec![(texts[0].to_string(), true, None)];
    order.extend(out.distractors.iter().zip(&texts[1..]).map(|(d, text)| (text.to_string(), false, misconception(&d.misconception))));
    // Shuffled by the question's own text, so the same question always shows
    // its options in the same order, whenever and wherever it was written.
    let seed = out.question.trim().bytes().fold(0xCBF2_9CE4_8422_2325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01B3));
    let mut rng = Rng::new(seed);
    for i in (1..order.len()).rev() {
        order.swap(i, rng.below(i + 1));
    }
    Ok(Choices {
        correct: order.iter().position(|o| o.1).expect("the correct option is among them"),
        misconceptions: order.iter().map(|o| o.2).collect(),
        options: order.into_iter().map(|o| o.0).collect(),
    })
}

/// The evidence in an option picked, recorded without consulting a model.
/// Picking the right answer shows it was recognised: no more than that it
/// could be stated, and nothing of the reasoning behind it.
pub fn chosen(right: bool, misconception: Option<u16>) -> Evidence {
    if right {
        Evidence { correctness: Correctness::Correct, reasoning_depth: 1, completeness: 1.0, misconception: None, needs_narrower_probe: false }
    } else {
        Evidence { misconception, ..no_answer() }
    }
}

// ---------------------------------------------------------------- worked

const MAX_STEPS: usize = 6;
const MAX_STEP_CHARS: usize = 280;
const MAX_RESULT_CHARS: usize = 200;

/// The case an apply question sets, worked through. It is written with the
/// question, kept from the learner until they have answered, and given to
/// the marker as the reference.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Worked {
    pub steps: Vec<String>,
    /// What the steps arrive at.
    pub result: String,
}

/// Check the working a model gave with its apply question. Returns every
/// fault found. A narrower question may be settled in one step; any other
/// takes at least two, or it is not a procedure being carried out.
///
/// These checks are about form. Whether the working is right rests on the
/// model, as the right answer among a set of options does.
pub fn verify_worked(out: &ApplyProbeOut, narrower: bool) -> Result<Worked, Vec<String>> {
    let mut faults = Vec::new();
    let steps: Vec<String> = out.steps.iter().map(|s| s.trim().to_string()).collect();
    let least = if narrower { 1 } else { 2 };
    if !(least..=MAX_STEPS).contains(&steps.len()) {
        faults.push(format!("{} steps in the worked solution; give {least} to {MAX_STEPS}", steps.len()));
    }
    for (i, step) in steps.iter().enumerate() {
        if tokens(step).is_empty() {
            faults.push(format!("step {} of the worked solution is empty", i + 1));
        } else if step.chars().count() > MAX_STEP_CHARS {
            faults.push(format!("step {} of the worked solution is over {MAX_STEP_CHARS} characters", i + 1));
        }
    }
    let result = out.result.trim().to_string();
    let words = tokens(&result);
    if words.is_empty() {
        faults.push("the worked solution has no result".to_string());
    } else if result.chars().count() > MAX_RESULT_CHARS {
        faults.push(format!("the result is over {MAX_RESULT_CHARS} characters; give only what the steps arrive at"));
    }
    let run = longest_common_run(&tokens(&out.question), &words);
    if run >= QUOTED_RUN || (words.len() >= 4 && run >= words.len().saturating_mul(4).div_ceil(5).max(4)) {
        faults.push(format!("the question repeats {run} consecutive words of the result"));
    }
    if faults.is_empty() { Ok(Worked { steps, result }) } else { Err(faults) }
}

const NUMBER_WORDS: [&str; 21] = [
    "zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "eleven", "twelve", "thirteen", "fourteen", "fifteen",
    "sixteen", "seventeen", "eighteen", "nineteen", "twenty",
];

/// The numbers written in `s` as digits: "1,200" is 1200 and "3.5" is 3.5.
/// A number that only counts off a line of a list ("2. Then...") is left out.
fn figures(s: &str) -> Vec<f64> {
    let c: Vec<char> = s.chars().collect();
    let digit = |i: usize| c.get(i).is_some_and(char::is_ascii_digit);
    let mut out = Vec::new();
    let mut i = 0;
    while i < c.len() {
        if !digit(i) {
            i += 1;
            continue;
        }
        let start = i;
        let mut text = String::new();
        let mut point = false;
        while i < c.len() {
            if digit(i) {
                text.push(c[i]);
            } else if c[i] == ',' && (1..=3).all(|n| digit(i + n)) && !digit(i + 4) {
                // A thousands separator.
            } else if c[i] == '.' && !point && digit(i + 1) {
                point = true;
                text.push('.');
            } else {
                break;
            }
            i += 1;
        }
        let opens_line = c[..start].iter().rev().take_while(|&&ch| ch != '\n').all(|ch| ch.is_whitespace());
        let counts_off = opens_line && matches!(c.get(i), Some('.' | ')')) && c.get(i + 1).is_none_or(|ch| ch.is_whitespace());
        if let Some(n) = text.parse::<f64>().ok().filter(|_| !counts_off) {
            out.push(n);
        }
    }
    out
}

/// The same figure, to within rounding, or as a percentage of the other.
fn same_figure(a: f64, b: f64) -> bool {
    let close = |a: f64, b: f64| (a - b).abs() <= 0.01 * a.abs().max(b.abs());
    close(a, b) || close(a * 100.0, b) || close(a, b * 100.0)
}

/// Hold an answer to an apply question to the figure its worked solution
/// arrives at. This can only remove credit.
///
/// The figures the result holds that the question did not supply are the
/// ones that had to be worked out. An answer marked correct that gives
/// figures of its own and none of those has arrived somewhere else, and is
/// cut to partial. An answer with no figures of its own is left to the
/// marker: it may give the result in words, or the case may not come to a
/// number at all. A result put in another form ("a fifth" for 20%) is not
/// recognised.
pub fn check_result(graded: &mut Graded, worked: &Worked, question: &str, answer: &str) {
    if graded.evidence.correctness != Correctness::Correct {
        return;
    }
    let given = figures(question);
    let supplied = |n: &f64| given.iter().any(|g| (g - n).abs() <= 1e-9 * g.abs().max(1.0));
    let wanted: Vec<f64> = figures(&worked.result).into_iter().filter(|n| !supplied(n)).collect();
    let own: Vec<f64> = figures(answer).into_iter().filter(|n| !supplied(n)).collect();
    if wanted.is_empty() || own.is_empty() {
        return;
    }
    // A small number may be written as a word.
    let spelled = tokens(answer).into_iter().filter_map(|w| NUMBER_WORDS.iter().position(|n| *n == w)).map(|n| n as f64);
    let reached = own.iter().copied().chain(spelled).any(|a| wanted.iter().any(|&w| same_figure(a, w)));
    if !reached {
        graded.evidence.correctness = Correctness::Partial;
        graded.evidence.needs_narrower_probe = true;
        graded.missing.push("the result the case comes to".to_string());
        graded.notes.push(format!("graded correct, but the answer's figures do not include the result of the worked solution ({})", worked.result));
    }
}

// ----------------------------------------------------------------- grade

const MIN_HIT_WORDS: usize = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct QuestionScore {
    pub hits: usize,
    pub points: usize,
}

/// A grade after verification.
#[derive(Clone, Debug, PartialEq)]
pub struct Graded {
    pub evidence: Evidence,
    /// Rubric points backed by the learner's own words.
    pub hits: Vec<usize>,
    pub score: QuestionScore,
    /// Requirements of this question the answer did not show.
    pub missing: Vec<String>,
    /// The grader claimed more than its quotes support. Worth one retry.
    pub overclaimed: bool,
    /// What was struck out, for the transcript.
    pub notes: Vec<String>,
}

/// Check the protocol, not the meaning of a requirement. In particular,
/// one sentence can legitimately support more than one distinct criterion.
pub fn check_grade_shape(out: &GradeOut) -> Result<(), &'static str> {
    if !(1..=4).contains(&out.question_checks.len()) {
        return Err("Supply one to four checks for the actual question, even for a wrong answer.");
    }
    let mut seen = BTreeSet::new();
    for check in &out.question_checks {
        let name = &check.criterion;
        let key = tokens(name);
        if key.is_empty() || name.chars().any(|c| c.is_control() || matches!(c,
            '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')) {
            return Err("Give each question check a readable, nonempty criterion on one line.");
        }
        if !seen.insert(key) {
            return Err("Use distinct question criteria. Do not count the same requirement twice.");
        }
    }
    if !(0.0..=1.0).contains(&out.answer_completeness) || out.reasoning_depth > 3 {
        return Err("Report completeness from 0 to 1 and reasoning depth from 0 to 3.");
    }
    Ok(())
}

/// Reduce a grader's output to what can be checked against the answer.
///
/// The question score determines correctness. Lesson hits separately track
/// what the learner demonstrated about the topic as a whole.
pub fn verify_grade(out: &GradeOut, question: &str, answer: &str, kc: &KcContent, pass_completeness: f32) -> Graded {
    if let Err(reason) = check_grade_shape(out) {
        // Defensive result for direct callers. Study rejects the whole mark
        // before recording an attempt; this is not evidence of a wrong answer.
        return Graded {
            evidence: Evidence { correctness: Correctness::Partial, reasoning_depth: 0, completeness: 0.0,
                misconception: None, needs_narrower_probe: true },
            hits: vec![], score: QuestionScore { hits: 0, points: 0 }, missing: vec![],
            overclaimed: true, notes: vec![reason.into()],
        };
    }
    verify_evidence(out, question, answer, kc, pass_completeness)
}

/// Only for explicit lesson-only fixtures and the built-in sample tutor.
/// An empty list from a connected grader is never a request for this mode.
pub fn verify_legacy_grade(out: &GradeOut, question: &str, answer: &str, kc: &KcContent, pass_completeness: f32) -> Graded {
    if !out.question_checks.is_empty() {
        return verify_grade(out, question, answer, kc, pass_completeness);
    }
    verify_evidence(out, question, answer, kc, pass_completeness)
}

fn verify_evidence(out: &GradeOut, question: &str, answer: &str, kc: &KcContent, pass_completeness: f32) -> Graded {
    let mut notes = Vec::new();
    let answer_words = tokens(answer);
    let question_words = tokens(question);

    let mut hits = BTreeSet::new();
    for h in &out.rubric_hits {
        let quote = tokens(&h.learner_quote);
        let point = h.point as usize;
        if point >= kc.rubric.len() {
            notes.push(format!("hit on rubric point {point}, which does not exist"));
        } else if quote.len() < MIN_HIT_WORDS
            // A student key can itself be a single word. Still require
            // the entire literal answer and run the anti-copy check below.
            && !(kc.kind == crate::offline::cards::KIND && quote.len() == 1
                && kc.statement == question && kc.rubric.len() == 1 && h.learner_quote == answer
                && kc.rubric[point].point.split_whitespace().eq(answer.split_whitespace()))
        {
            notes.push(format!("hit on point {point} quotes under {MIN_HIT_WORDS} words"));
        } else if find_run(&answer_words, &quote).is_none() {
            notes.push(format!("hit on point {point} quotes \"{}\", which the learner did not write", h.learner_quote));
        } else if find_run(&question_words, &quote).is_some() {
            notes.push(format!("hit on point {point} quotes words the question supplied"));
        } else {
            hits.insert(point);
        }
    }
    let hits: Vec<usize> = hits.into_iter().collect();
    let question_scoped = !out.question_checks.is_empty();
    let mut missing = Vec::new();
    let score = if question_scoped {
        let mut earned = 0;
        for check in &out.question_checks {
            let quote = tokens(&check.learner_quote);
            if find_run(&answer_words, &quote).is_some() && find_run(&question_words, &quote).is_none() {
                earned += 1;
            } else {
                missing.push(check.criterion.clone());
                if !check.learner_quote.is_empty() {
                    notes.push(format!("question criterion '{}' has no valid quote from the answer", check.criterion));
                }
            }
        }
        QuestionScore { hits: earned, points: out.question_checks.len() }
    } else {
        // Older grader recordings and the offline tutor only report lesson hits.
        missing.extend(kc.rubric.iter().enumerate().filter(|(i, _)| !hits.contains(i)).map(|(_, item)| item.point.clone()));
        QuestionScore { hits: hits.len(), points: kc.rubric.len() }
    };
    let completeness = if score.points == 0 { 0.0 } else { score.hits as f32 / score.points as f32 };

    let misconception = out.misconception_hit.as_deref().filter(|id| !id.trim().is_empty()).and_then(|id| {
        let found = kc.misconceptions.iter().position(|m| m.id == id);
        if found.is_none() {
            notes.push(format!("misconception '{id}' is not one of this component's"));
        }
        found.map(|i| i as u16)
    });

    let contradiction = tokens(&out.contradiction);
    let contradicted = !contradiction.is_empty() && find_run(&answer_words, &contradiction).is_some();
    if !contradiction.is_empty() && !contradicted {
        notes.push("the quoted contradiction is not in the answer".to_string());
    }

    let claimed = match out.correctness {
        GradeCorrectness::Correct => Correctness::Correct,
        GradeCorrectness::Partial => Correctness::Partial,
        GradeCorrectness::Incorrect => Correctness::Incorrect,
    };
    let needed = if question_scoped { 1.0 } else { pass_completeness };
    let supported = completeness >= needed && !contradicted && misconception.is_none();
    let overclaimed = claimed == Correctness::Correct && !supported;
    if overclaimed {
        notes.push(format!(
            "graded correct, but verified evidence covers {} of {} required points{}",
            score.hits,
            score.points,
            if contradicted { " and the answer contains a quoted factual error" } else { "" }
        ));
    }
    let correctness = if question_scoped && contradicted {
        Correctness::Incorrect
    } else if overclaimed {
        Correctness::Partial
    } else {
        claimed
    };

    let mut depth = out.reasoning_depth.min(3);
    if score.hits == 0 {
        depth = depth.min(1);
    }
    Graded {
        evidence: Evidence {
            correctness,
            reasoning_depth: depth,
            completeness,
            misconception,
            needs_narrower_probe: out.needs_narrower_probe || correctness == Correctness::Partial,
        },
        hits,
        score,
        missing,
        overclaimed,
        notes,
    }
}

/// The evidence for "I don't know", recorded without consulting a model.
pub fn no_answer() -> Evidence {
    Evidence { correctness: Correctness::Incorrect, reasoning_depth: 0, completeness: 0.0, misconception: None, needs_narrower_probe: false }
}

/// Whether the learner declined to answer.
pub fn is_give_up(answer: &str) -> bool {
    let a = answer.trim().to_lowercase();
    let a = a.trim_end_matches(['.', '!', '?']);
    matches!(a, "" | "idk" | "i don't know" | "i dont know" | "dont know" | "don't know" | "no idea" | "not sure" | "pass" | "skip" | ":tell" | "tell me")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solved(question: &str, steps: &[&str], result: &str) -> ApplyProbeOut {
        ApplyProbeOut { question: question.into(), steps: steps.iter().map(|s| s.to_string()).collect(), result: result.into() }
    }

    #[test]
    fn working_needs_steps_and_a_result_the_question_does_not_give() {
        let q = "A plan costs $10 a month and has 100 subscribers, and raising it to $12 loses 10 of them. What is the monthly revenue after the change?";
        let steps = ["Subscribers left: 100 - 10 = 90.", "Revenue: 90 x $12 = $1,080."];
        let ok = verify_worked(&solved(q, &steps, " $1,080 a month "), false).unwrap();
        assert_eq!((ok.steps.len(), ok.result.as_str()), (2, "$1,080 a month"));

        // One step is not a procedure carried out, unless the question was a narrower one.
        assert!(verify_worked(&solved(q, &steps[..1], "$1,080 a month"), false).unwrap_err()[0].contains("1 steps"));
        assert!(verify_worked(&solved(q, &steps[..1], "$1,080 a month"), true).is_ok());
        assert!(verify_worked(&solved(q, &[steps[0]; 7], "$1,080 a month"), false).is_err());
        assert!(verify_worked(&solved(q, &[steps[0], "  "], "$1,080 a month"), false).unwrap_err()[0].contains("step 2"));
        assert!(verify_worked(&solved(q, &steps, ""), false).unwrap_err()[0].contains("no result"));

        let leaked = "Raising the plan to $12 leaves ninety subscribers paying twelve dollars each. What is the monthly revenue after the change?";
        let faults = verify_worked(&solved(leaked, &steps, "ninety subscribers paying twelve dollars each"), false).unwrap_err();
        assert!(faults[0].contains("consecutive words of the result"), "{faults:?}");
    }

    #[test]
    fn figures_are_read_as_numbers_and_list_numbering_is_not_one() {
        assert_eq!(figures("It comes to $1,200, or 3.5 each. Then 7."), [1200.0, 3.5, 7.0]);
        assert_eq!(figures("indexes 1,2,3 and 12,5"), [1.0, 2.0, 3.0, 12.0, 5.0]);
        assert_eq!(figures("1. Count them\n 2) Multiply to get 40\n3 of them remain"), [40.0, 3.0]);
        assert!(same_figure(20.0, 0.2) && same_figure(33.3, 33.33) && !same_figure(1080.0, 1200.0));
    }

    #[test]
    fn a_different_figure_is_not_the_result_and_no_figure_is_left_to_the_marker() {
        let q = "A plan costs $10 a month and has 100 subscribers, and raising it to $12 loses 10 of them. What is the monthly revenue after the change?";
        let worked = Worked { steps: vec!["90 are left.".into(), "90 x 12 = 1,080.".into()], result: "$1,080 a month".into() };
        let marked = |answer: &str, correctness| {
            let evidence = Evidence { correctness, reasoning_depth: 2, completeness: 1.0, misconception: None, needs_narrower_probe: false };
            let mut g = Graded { evidence, hits: vec![], score: QuestionScore { hits: 1, points: 1 }, missing: vec![], overclaimed: false, notes: vec![] };
            check_result(&mut g, &worked, q, answer);
            g
        };
        let right = marked("90 subscribers paying 12 each is 1080 a month.", Correctness::Correct);
        assert_eq!((right.evidence.correctness, right.notes.len()), (Correctness::Correct, 0));

        // Arrived somewhere else: the figures given in the question do not count as the learner's own.
        let other = marked("100 subscribers at 12 is 1200 a month.", Correctness::Correct);
        assert_eq!((other.evidence.correctness, other.evidence.needs_narrower_probe), (Correctness::Partial, true));
        assert_eq!(other.missing, ["the result the case comes to"]);
        assert!(other.notes[0].contains("$1,080 a month"));

        // Nothing to compare: in words, or only what the question supplied.
        assert_eq!(marked("Revenue goes up a little, because few leave.", Correctness::Correct).evidence.correctness, Correctness::Correct);
        assert_eq!(marked("Losing 10 of 100 at $12 still earns more.", Correctness::Correct).evidence.correctness, Correctness::Correct);
        // Credit is only ever removed.
        assert_eq!(marked("1080", Correctness::Partial).evidence.correctness, Correctness::Partial);

        // A percentage in either form, and a small number as a word.
        let share = Worked { steps: vec![], result: "20% of them".into() };
        let mut g = marked("x", Correctness::Correct);
        check_result(&mut g, &share, "Of 50 users, 10 leave. What share is that?", "10 of 50 is 0.2");
        assert_eq!(g.evidence.correctness, Correctness::Correct);
        let votes = Worked { steps: vec![], result: "3 votes".into() };
        check_result(&mut g, &votes, "Five servers vote. How many votes win?", "1. Count the servers.\n2. More than 2.5 are needed, so three.");
        assert_eq!(g.evidence.correctness, Correctness::Correct);
        check_result(&mut g, &votes, "Five servers vote. How many votes win?", "It takes 4 of them.");
        assert_eq!(g.evidence.correctness, Correctness::Partial);
    }

    #[test]
    fn quotes_are_located_by_their_words() {
        let text = "Water boils at 100 °C at sea level.\nAt altitude, it boils at a lower temperature.";
        let (s, e) = locate(text, "at altitude it  BOILS at a lower temperature").unwrap();
        assert_eq!(&text[s..e], "At altitude, it boils at a lower temperature");
        assert_eq!(locate(text, "boils at a higher temperature"), None);
        assert_eq!(locate(text, ""), None);
    }

    #[test]
    fn common_runs_are_measured_in_words() {
        let a = tokens("why does the boiling point of water fall as you climb");
        let b = tokens("The boiling point of water falls with altitude.");
        assert_eq!(longest_common_run(&a, &b), 5);
    }

    #[test]
    fn offered_answers_are_checked_and_shown_in_an_order_the_question_fixes() {
        use crate::llm::schema::Distractor;
        use meno_core::evidence::{RatingCfg, Verdict};

        let course = crate::offline::sample_course();
        let kc = &course.kcs[0];
        let offer = |correct: &str, wrong: [&str; 3]| ChoiceProbeOut {
            question: "A five-server cluster is cut into a group of three and a group of two. Can both groups elect a leader for term 7?".into(),
            correct: correct.into(),
            distractors: wrong.iter().enumerate().map(|(i, t)| Distractor { text: t.to_string(), misconception: (i == 0).then(|| "two-leaders-one-term".to_string()) }).collect(),
        };
        let right = "No. Only the group of three is a majority, and a server votes once per term.";
        let wrong = ["Yes. Each group elects its own leader for the term.", "Yes, but the smaller group's leader steps down after one heartbeat.", "No. Elections are suspended until the groups can talk again."];
        let good = offer(right, wrong);
        let choices = verify_choices(&good, kc, &course.chunks).unwrap();
        assert_eq!(choices.options.len(), 4);
        assert_eq!(choices.options[choices.correct], right);
        assert_eq!(verify_choices(&good, kc, &course.chunks).unwrap(), choices, "the same question shows the same order");
        // The distractor built on a listed misconception carries it; nothing else does.
        let belief = choices.options.iter().position(|o| o == wrong[0]).unwrap();
        assert_eq!(choices.misconceptions.iter().flatten().count(), 1);
        assert_eq!(choices.misconceptions[belief], Some(0));
        // Across questions the right answer does not sit in one place.
        let places: BTreeSet<usize> = (0..20).map(|i| verify_choices(&ChoiceProbeOut { question: format!("Question number {i}, what happens?"), ..good.clone() }, kc, &course.chunks).unwrap().correct).collect();
        assert!(places.len() >= 3, "{places:?}");

        let faults = |o: ChoiceProbeOut| verify_choices(&o, kc, &course.chunks).unwrap_err().join("; ");
        let mut short = good.clone();
        short.distractors.pop();
        assert!(faults(short).contains("exactly 3"));
        assert!(faults(offer(right, [wrong[0], wrong[0], wrong[2]])).contains("repeats distractor 1"));
        assert!(faults(offer(right, [wrong[0], "All of the above.", wrong[2]])).contains("stand on its own"));
        assert!(faults(offer(right, [wrong[0], "  ", wrong[2]])).contains("is empty"));
        assert!(faults(offer("Because any two majorities of the same cluster share at least one server.", wrong)).contains("source text"));
        let long = "No. Only the group of three is a majority of the five, and since every server hands out a single vote in a term, the two servers on the far side can never gather the three votes that winning takes, however long they keep trying.";
        assert!(faults(offer(long, ["Yes.", "Sometimes.", "Never."])).contains("much longer"));
        assert!(faults(offer("can both groups elect a leader for term 7", wrong)).contains("the question repeats"));

        // A pick is marked from what it was, with no model.
        let cfg = RatingCfg::default();
        assert_eq!(chosen(true, None).verdict(&cfg), Verdict::Pass);
        assert_eq!((chosen(true, Some(0)).misconception, chosen(true, None).reasoning_depth), (None, 1));
        assert_eq!((chosen(false, Some(0)).verdict(&cfg), chosen(false, Some(0)).misconception), (Verdict::Wrong, Some(0)));
        assert_eq!(chosen(false, None), no_answer());
    }

    #[test]
    fn an_area_keeps_its_first_spelling_and_a_course_has_only_so_many() {
        use crate::llm::schema::{ExKc, ExRubric, KcKind, Quote};
        let sentences: Vec<String> = (0..14).map(|i| format!("Rule number {i} says that valve {i} must be closed before pump {i} starts.")).collect();
        let text = sentences.join(" ");
        let chunks = vec![Chunk { start: 0, end: text.len(), text }];
        let kc = |i: usize, area: &str| ExKc {
            slug: format!("rule-{i}"),
            statement: sentences[i].clone(),
            kind: KcKind::Fact,
            area: area.into(),
            anchors: vec![Quote { chunk: 0, quote: sentences[i].clone() }],
            rubric: vec![ExRubric { point: "The valve is closed first.".into(), chunk: 0, quote: sentences[i].clone() }],
            misconceptions: vec![],
        };
        let out = ExtractOut { title: "Valves".into(), kcs: vec![kc(0, "Valves"), kc(1, "  valves "), kc(2, "Pump   start-up"), kc(3, "")], edges: vec![] };
        let areas: Vec<String> = verify_extraction(&out, &chunks).unwrap().kcs.into_iter().map(|k| k.area).collect();
        assert_eq!(areas, ["Valves", "Valves", "Pump start-up", ""]);

        let many = ExtractOut { title: "Valves".into(), kcs: (0..14).map(|i| kc(i, &format!("Area {i}"))).collect(), edges: vec![] };
        let faults = verify_extraction(&many, &chunks).unwrap_err();
        assert!(faults.iter().any(|f| f.starts_with("14 areas")), "{faults:?}");
    }

    #[test]
    fn inflections_meet_and_filler_is_dropped() {
        for (a, b) in [("boils", "boiling"), ("boiled", "boil"), ("rises", "rise"), ("takes", "taking"), ("pressures", "pressure"), ("slowly", "slow")] {
            assert_eq!(stem(a), stem(b), "{a} / {b}");
        }
        assert_ne!(stem("lower"), stem("higher"));
        assert_eq!(stem("gas"), "gas");
        assert_eq!(stems("Water only boils when there is more of it."), stems("when it boiled: water"));
    }

    #[test]
    fn a_question_that_restates_a_rubric_point_is_rejected_however_it_is_worded() {
        let text = "Atmospheric pressure falls as altitude rises, so water boils at a lower temperature on a mountain than at sea level. \
                    At sea level water boils at 100 degrees Celsius, and a pressure cooker raises that by about 20 degrees.";
        let chunks = vec![Chunk { start: 0, end: text.len(), text: text.into() }];
        let point = |point: &str, quote: &str| RubricPoint { point: point.into(), chunk: 0, quote: quote.into() };
        let kc = KcContent {
            slug: "altitude".into(),
            statement: "Water boils at a lower temperature at altitude.".into(),
            kind: "mental_model".into(),
            rubric: vec![
                point("Atmospheric pressure is lower at higher altitude.", "Atmospheric pressure falls as altitude rises"),
                point("Lower pressure makes water boil at a lower temperature.", "water boils at a lower temperature"),
                point("At sea level water boils at 100 degrees Celsius.", "At sea level water boils at 100 degrees Celsius"),
            ],
            misconceptions: vec![],
            area: String::new(),
            anchors: vec![Anchor { chunk: 0, start: 0, end: text.len() }],
        };
        let faults = |q: &str| check_probe(q, &kc, &chunks, &[]).join("; ");

        // Fresh situations that name the topic are shown.
        for q in [
            "A climber at 5,000 metres drops an egg into vigorously boiling water and times it as they would at home. What will they find when they crack it open?",
            "If you sealed the pot so tightly that the pressure inside doubled, what would happen to the temperature at which the water starts to bubble?",
            "Given that the hut's stove is at 4,000 metres and the guests want pasta, what should the cook expect to change?",
            "I'd say a pressure cooker is pointless on a mountain, since the water is already boiling as hard as it can; where does that argument break down?",
        ] {
            assert_eq!(faults(q), "", "{q}");
        }

        // The point with its words moved about and inflected differently.
        assert!(faults("When the altitude gets higher and the pressure of the atmospheric air is lowered, what follows for a kettle?").contains("rubric point 0 in other words"));
        assert!(faults("Why would boiling water have a lowered temperature once the pressure on it is made lower?").contains("rubric point 1 in other words"));
        // The point as a premise, where fewer of its words are needed to give it away.
        assert!(faults("Knowing that pressure gets lower with altitude, what happens to a pan of soup in La Paz?").contains("away as a premise"));
        // The figure a point turns on.
        assert!(faults("Why does a kettle at sea level switch off when the water reaches 100 degrees and not sooner?").contains("the figure"));
        // What it cannot see: the same point in words it shares nothing with.
        assert_eq!(faults("Since the air is thinner up a mountain, what does that do to a pan of soup in La Paz?"), "");
    }

    #[test]
    fn giving_up_is_recognised_and_an_answer_is_not() {
        for a in ["", "idk", "I don't know.", " no idea ", ":tell", "Pass"] {
            assert!(is_give_up(a), "{a:?}");
        }
        for a in ["I don't know, maybe pressure?", "pass the salt", "it falls"] {
            assert!(!is_give_up(a), "{a:?}");
        }
    }
}
