//! Nothing a model says is taken on trust. Every quote is looked up in the
//! text it claims to come from, and every judgement is capped by the evidence
//! that survived the lookup.

use crate::llm::schema::{ExtractOut, GradeCorrectness, GradeOut};
use crate::store::{Anchor, Chunk, KcContent, Misconception, RubricPoint};
use meno_core::diagnostic::MAX_KCS;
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

const STOPWORDS: [&str; 44] = [
    "a", "an", "the", "of", "to", "in", "on", "at", "by", "for", "with", "and", "or", "is", "are", "was", "be", "it",
    "its", "this", "that", "these", "those", "as", "if", "then", "than", "what", "why", "how", "when", "which", "who",
    "does", "do", "did", "would", "will", "can", "could", "you", "your", "from", "not",
];

fn content_set(s: &str) -> BTreeSet<String> {
    tokens(s).into_iter().filter(|t| !STOPWORDS.contains(&t.as_str())).collect()
}

// ------------------------------------------------------------ extraction

const MIN_ANCHOR_WORDS: usize = 4;
const MIN_RUBRIC_QUOTE_WORDS: usize = 3;
const MAX_RUBRIC_POINTS: usize = 5;

/// An extraction that passed every check.
#[derive(Debug, PartialEq)]
pub struct Extraction {
    pub title: String,
    pub kcs: Vec<KcContent>,
    pub edges: Vec<Edge>,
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
        });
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

const HINT_MARKERS: [&str; 14] = [
    "hint", "remember that", "recall that", "keep in mind", "note that", "as a reminder", "the answer is",
    "the key is", "the trick is", "in other words", "i.e.", "that is to say", "as you know", "as we saw",
];

/// Faults in a generated question. Empty means it may be shown.
///
/// These are lexical checks. They catch a question that quotes the source, the
/// rubric or the component itself, gives a hint, offers options, or repeats
/// itself. They cannot catch an answer given away in different words; that is
/// what the live evaluation is for.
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

// ----------------------------------------------------------------- grade

const MIN_HIT_WORDS: usize = 2;

/// A grade after verification.
#[derive(Clone, Debug, PartialEq)]
pub struct Graded {
    pub evidence: Evidence,
    /// Rubric points backed by the learner's own words.
    pub hits: Vec<usize>,
    /// The grader claimed more than its quotes support. Worth one retry.
    pub overclaimed: bool,
    /// What was struck out, for the transcript.
    pub notes: Vec<String>,
}

/// Reduce a grader's output to what can be checked against the answer.
///
/// A rubric point counts only if the grader quoted words that are in the
/// answer and were not simply handed to the learner by the question.
/// Completeness is recounted from those, and correctness cannot exceed them.
pub fn verify_grade(out: &GradeOut, question: &str, answer: &str, kc: &KcContent, pass_completeness: f32) -> Graded {
    let mut notes = Vec::new();
    let answer_words = tokens(answer);
    let question_words = tokens(question);

    let mut hits = BTreeSet::new();
    for h in &out.rubric_hits {
        let quote = tokens(&h.learner_quote);
        let point = h.point as usize;
        if point >= kc.rubric.len() {
            notes.push(format!("hit on rubric point {point}, which does not exist"));
        } else if quote.len() < MIN_HIT_WORDS {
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
    let completeness = if kc.rubric.is_empty() { 0.0 } else { hits.len() as f32 / kc.rubric.len() as f32 };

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
    let supported = completeness >= pass_completeness && !contradicted && misconception.is_none();
    let overclaimed = claimed == Correctness::Correct && !supported;
    let correctness = if overclaimed {
        notes.push(format!(
            "graded correct, but verified evidence covers {} of {} rubric points{}",
            hits.len(),
            kc.rubric.len(),
            if contradicted { " and the answer contradicts the source" } else { "" }
        ));
        Correctness::Partial
    } else {
        claimed
    };

    let mut depth = out.reasoning_depth.min(3);
    if hits.is_empty() {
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
    fn giving_up_is_recognised_and_an_answer_is_not() {
        for a in ["", "idk", "I don't know.", " no idea ", ":tell", "Pass"] {
            assert!(is_give_up(a), "{a:?}");
        }
        for a in ["I don't know, maybe pressure?", "pass the salt", "it falls"] {
            assert!(!is_give_up(a), "{a:?}");
        }
    }
}
