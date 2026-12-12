//! Explicitly selected written questions. The key is learner-supplied,
//! never inferred from an edited prompt or reconstructed from its slug.
use super::source;
use crate::guards;
use crate::llm::{
    LlmError,
    schema::{GradeCorrectness, GradeOut, QuestionCheck},
};
use crate::store::{Anchor, Chunk, CourseContent, KcContent, RubricPoint};

pub const KIND: &str = "student_question_v1";
pub const LIMIT: usize = 48;

#[derive(Clone, Debug)]
pub struct Card {
    pub excerpt: String,
    pub question: String,
    pub answer: String,
}

fn label<'a>(line: &'a str, names: &[&str]) -> Option<&'a str> {
    let (prefix, body) = line.split_once(':')?;
    names
        .iter()
        .any(|n| prefix.trim().eq_ignore_ascii_case(n))
        .then(|| body.trim())
}

/// One item per line, except adjacent Q/A lines. No joining across files.
pub fn suggest(text: &str) -> Vec<Card> {
    let mut rows = Vec::new();
    let mut lines = text.lines().map(str::trim).peekable();
    while let Some(line) = lines.next() {
        if line.is_empty() {
            continue;
        }
        let plain = line
            .strip_prefix("- ")
            .or_else(|| line.strip_prefix("* "))
            .unwrap_or(line);
        if let Some(q) = label(plain, &["q", "question"]) {
            let mut excerpt = line.to_string();
            let mut answer = String::new();
            if let Some(a) = lines.peek().and_then(|s| label(s, &["a", "answer"])) {
                answer = a.to_string();
                excerpt.push('\n');
                excerpt.push_str(lines.next().unwrap());
            }
            rows.push(Card {
                excerpt,
                question: q.into(),
                answer,
            });
        } else if let Some((term, definition)) =
            plain.split_once(": ").or_else(|| plain.split_once(" — "))
        {
            let words = guards::tokens(term);
            let clear = (1..=5).contains(&words.len())
                && !term.contains(['?', ':'])
                && !words.iter().any(|s| {
                    matches!(
                        s.as_str(),
                        "a" | "answer"
                            | "note"
                            | "notes"
                            | "correction"
                            | "errata"
                            | "it"
                            | "this"
                            | "that"
                            | "they"
                            | "warning"
                            | "example"
                            | "distractor"
                            | "tip"
                            | "todo"
                    )
                });
            rows.push(Card {
                excerpt: line.into(),
                question: if clear && !definition.chars().any(char::is_numeric) {
                    format!("What does “{}” mean?", term.trim())
                } else {
                    String::new()
                },
                answer: if clear {
                    definition.trim().into()
                } else {
                    String::new()
                },
            });
        } else {
            for sentence in source::sentences(plain) {
                let (question, answer) = source::parse(sentence)
                    .map(|f| (f.question, f.answer))
                    .unwrap_or_default();
                rows.push(Card {
                    excerpt: sentence.into(),
                    question,
                    answer,
                });
                if rows.len() > LIMIT {
                    break;
                }
            }
        }
        if rows.len() > LIMIT {
            break;
        }
    }
    rows
}

fn key(q: &str) -> Vec<String> {
    guards::tokens(q)
}

fn issue(card: &Card) -> Option<&'static str> {
    let Card {
        excerpt,
        question: q,
        answer: a,
    } = card;
    if excerpt.trim().is_empty() || excerpt.len() > 2000 {
        return Some("Split this passage into shorter lines.");
    }
    if q.trim().is_empty() || a.trim().is_empty() {
        return Some("Add a question and one accepted answer.");
    }
    if q.len() > 240 || a.len() > 300 || q.chars().chain(a.chars()).any(char::is_control) {
        return Some("Use a short question and a single line for the answer.");
    }
    let words = key(q);
    let mut answer = key(a);
    if !matches!(
        words.first().map(String::as_str),
        Some("which" | "what" | "how" | "who" | "where" | "when" | "why" | "whose")
    ) || !q.ends_with('?')
        || q.matches('?').count() != 1
        || words.len() < 3
        || words.iter().any(|x| {
            matches!(
                x.as_str(),
                "it" | "its" | "they" | "this" | "that" | "these" | "those" | "or"
            )
        })
    {
        return Some("Name the subject in one clear question ending in ?.");
    }
    if guards::is_give_up(a)
        || a.contains(['?', ';', '|', '…'])
        || a.contains('/')
        || answer.iter().any(|x| {
            matches!(
                x.as_str(),
                "or" | "maybe"
                    | "perhaps"
                    | "unknown"
                    | "either"
                    | "possibly"
                    | "unsure"
                    | "probably"
                    | "tbd"
            )
        })
        || matches!(
            answer.first().map(String::as_str),
            Some("it" | "this" | "they" | "that" | "yes" | "no" | "its" | "these" | "those")
        )
    {
        return Some("Give one definite answer without guesses or alternatives.");
    }
    if matches!(answer.first().map(String::as_str), Some("a" | "an" | "the")) {
        answer.remove(0);
    }
    if answer.is_empty()
        || words.windows(answer.len()).any(|w| w == answer)
        || answer
            .iter()
            .any(|n| n.chars().any(char::is_numeric) && words.contains(n))
    {
        return Some("Remove the answer from the question.");
    }
    None
}

pub fn issues(cards: &[Card]) -> Vec<String> {
    cards
        .iter()
        .enumerate()
        .map(|(i, c)| {
            if let Some(message) = issue(c) {
                return message.to_owned();
            }
            let mut duplicate = false;
            for (j, other) in cards.iter().enumerate() {
                if i == j || key(&other.question) != key(&c.question) {
                    continue;
                }
                if other.answer.trim() != c.answer.trim() {
                    return "Conflict · Same question, different answers.".into();
                }
                duplicate |= j < i;
            }
            if duplicate {
                "Duplicate · Keep one copy.".into()
            } else {
                String::new()
            }
        })
        .collect()
}

pub fn build(cards: Vec<Card>, origin: String) -> crate::Res<CourseContent> {
    if cards.is_empty() || cards.len() > LIMIT || issues(&cards).iter().any(|s| !s.is_empty()) {
        return Err(
            "Check each selected question and resolve duplicates before creating the course."
                .into(),
        );
    }
    let mut chunks = Vec::new();
    let mut kcs = Vec::new();
    let mut start = 0;
    for (i, card) in cards.into_iter().enumerate() {
        let evidence = format!(
            "Original note\n{}\n\nStudent question\n{}\nStudent answer\n{}",
            card.excerpt, card.question, card.answer
        );
        let end = start + evidence.len();
        let quote = format!("Student answer\n{}", card.answer);
        let anchors = vec![Anchor {
            chunk: i,
            start: 0,
            end: evidence.len(),
        }];
        chunks.push(Chunk {
            start,
            end,
            text: evidence,
        });
        start = end + 2;
        kcs.push(KcContent {
            slug: format!("student-question-{}", i + 1),
            statement: card.question,
            kind: KIND.into(),
            rubric: vec![RubricPoint {
                point: card.answer,
                chunk: i,
                quote,
            }],
            misconceptions: vec![],
            anchors,
            area: "Student questions".into(),
        });
    }
    Ok(CourseContent {
        title: "My study questions".into(),
        origin,
        provenance: crate::course::SOURCE.into(),
        chunks,
        kcs,
        edges: vec![],
    })
}

// No punctuation stripping, token bag, unit folding, inferred synonyms or
// substring credit. A different expression might still be correct.
fn literal(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(crate) fn grade(kc: &KcContent, question: &str, answer: &str) -> Result<GradeOut, LlmError> {
    let [point] = kc.rubric.as_slice() else {
        return Err(LlmError::Unscored("Missing question key.".into()));
    };
    if question != kc.statement || literal(answer) != literal(&point.point) {
        return Err(LlmError::Unscored("This wording does not match your saved answer exactly. No grade was saved. Check the wording, case and units, or choose “I don’t know” to review.".into()));
    }
    Ok(GradeOut {
        question_checks: vec![QuestionCheck {
            criterion: point.point.clone(),
            learner_quote: answer.into(),
        }],
        rubric_hits: vec![crate::llm::schema::RubricHit {
            point: 0,
            learner_quote: answer.into(),
        }],
        contradiction: String::new(),
        misconception_hit: None,
        correctness: GradeCorrectness::Correct,
        reasoning_depth: 1,
        answer_completeness: 1.0,
        needs_narrower_probe: false,
    })
}
