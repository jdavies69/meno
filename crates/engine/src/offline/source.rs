//! A small grammar for source notes. Derive both sides from the same
//! sentence on demand. Nothing here is persisted or inferred from a slug.
use crate::guards;
use crate::llm::LlmError;
use crate::llm::schema::{GradeCorrectness, GradeOut, QuestionCheck};
use crate::store::KcContent;

pub(crate) const UNSUPPORTED: &str = "I couldn't find a clear offline question. Try a short sentence naming the subject and stating a cause, measurement or definition.";
const UNCERTAIN: &str = "I can’t check that wording offline. No grade was saved. Try a short answer using the terms in your notes, or skip this question.";

pub(crate) struct Fact {
    pub title: String,
    pub question: String,
    pub(super) answer: String,
    statement: String,
}

fn lower_first(s: &str) -> String {
    let mut chars = s.chars();
    let first = chars.next().unwrap_or_default();
    if chars.as_str().starts_with(char::is_uppercase) || ["Dr.", "Mr.", "Ms.", "Prof."].iter().any(|x| s.starts_with(x)) {
        return s.into();
    }
    format!("{}{}", first.to_lowercase(), chars.as_str())
}

fn ambiguous(s: &str) -> bool {
    matches!(
        guards::tokens(s).first().map(String::as_str),
        None | Some(
            "it" | "they"
                | "he"
                | "she"
                | "this"
                | "that"
                | "these"
                | "those"
                | "its"
                | "their"
                | "which"
                | "there"
                | "we"
                | "because"
                | "and"
                | "but"
        )
    )
}

fn split<'a>(text: &'a str, marker: &str) -> Option<(&'a str, &'a str)> {
    // ASCII folding preserves byte offsets even for accented names.
    let pos = text.to_ascii_lowercase().find(marker)?;
    Some((text[..pos].trim_end_matches(','), text[pos + marker.len()..].trim()))
}

fn clear_subject(s: &str) -> bool {
    !ambiguous(s)
        && s.split_whitespace().count() <= 6
        && !s.contains([',', ';', ':'])
        && !guards::tokens(s).iter().any(|x| {
            matches!(
                x.as_str(),
                "and"
                    | "or"
                    | "if"
                    | "unless"
                    | "who"
                    | "whose"
                    | "not"
                    | "never"
                    | "also"
                    | "usually"
                    | "always"
                    | "often"
                    | "may"
                    | "might"
                    | "therefore"
                    | "can"
                    | "must"
                    | "will"
            )
        })
}

pub(crate) fn parse(sentence: &str) -> Option<Fact> {
    if sentence.len() > 600 {
        return None;
    }
    let clean = sentence.split_whitespace().collect::<Vec<_>>().join(" ");
    let text = clean.trim_matches(['“', '”', '"']).trim_end_matches(['.', '!']);
    let words = guards::tokens(text);
    if !(4..=60).contains(&words.len())
        || ambiguous(text)
        || text.contains(['?', ';', ':', '…', '“', '”'])
        || words.windows(2).any(|w| w[0] == w[1])
        || words.iter().any(|w| {
            matches!(
                w.as_str(),
                "might" | "perhaps" | "unless" | "possibly" | "maybe" | "either" | "or"
            )
        })
    {
        return None;
    }
    let make = |title: String, question: String, answer: &str| {
        let key = canonical(answer);
        if answer.contains(['%', '$', '€', '<', '>', '±', '/', '×', '='])
            || answer
                .split_whitespace()
                .any(|s| matches!(s, "mW" | "MW" | "mA" | "MA" | "mV" | "MV" | "mg" | "Mg" | "mL" | "ML"))
        {
            return None;
        }
        let cue = canonical(&question);
        let quoted = guards::tokens(answer);
        if key.is_empty()
            || key.len() > 16
            || question.chars().count() > 150
            || title.chars().count() > 60
            || cue.windows(key.len()).any(|w| w == key)
            || guards::tokens(&question)
                .windows(quoted.len().max(1))
                .any(|w| w == quoted)
            || (key.len() == 1 && canonical(&title).contains(&key[0]))
        {
            return None;
        }
        Some(Fact {
            title,
            question,
            answer: answer.into(),
            statement: text.into(),
        })
    };
    if let Some((effect, cause)) = split(text, " because ") {
        if ambiguous(cause) || cause.split_whitespace().count() < 3 || cause.contains(',') {
            return None;
        }
        let effect = effect
            .split_whitespace()
            .filter(|w| !w.eq_ignore_ascii_case("therefore"))
            .collect::<Vec<_>>()
            .join(" ");
        for (verb, aux, base) in [
            ("takes", "does", "take"),
            ("rises", "does", "rise"),
            ("falls", "does", "fall"),
            ("melts", "does", "melt"),
            ("expands", "does", "expand"),
            ("grows", "does", "grow"),
            ("stops", "does", "stop"),
            ("stopped", "did", "stop"),
            ("closed", "did", "close"),
            ("is", "is", ""),
            ("are", "are", ""),
            ("was", "was", ""),
            ("were", "were", ""),
        ] {
            let padded = format!("{effect} ");
            if let Some((subject, tail)) = split(&padded, &format!(" {verb} ")) {
                if !clear_subject(subject) || (base.is_empty() && tail.is_empty()) {
                    return None;
                }
                let predicate = format!("{base} {tail}");
                let title = if let Some((_, where_)) = split(tail, " to cook ") {
                    format!("Cooking time {where_}")
                } else {
                    format!("{subject} · cause")
                };
                return make(
                    title,
                    format!("Why {aux} {} {}?", lower_first(subject), predicate.trim()).replace(" ?", "?"),
                    cause,
                );
            }
        }
        return None;
    }
    if let Some((event, condition)) = split(text, " when ") {
        if (ambiguous(condition) && !condition.to_ascii_lowercase().starts_with("its "))
            || condition.contains(',')
            || condition.split_whitespace().count() < 2
        {
            return None;
        }
        for (suffix, base) in [
            (" forms", "form"),
            (" occurs", "occur"),
            (" dissolves", "dissolve"),
            (" changes", "change"),
            (" boils", "boil"),
            (" freezes", "freeze"),
            (" melts", "melt"),
            (" starts", "start"),
            (" opens", "open"),
            (" closes", "close"),
            (" expands", "expand"),
            (" rings", "ring"),
        ] {
            if event.to_ascii_lowercase().ends_with(suffix) {
                let subject = &event[..event.len() - suffix.len()];
                if !clear_subject(subject) {
                    return None;
                }
                return make(
                    format!("When {}", lower_first(event)),
                    format!("When does {} {base}?", lower_first(subject)),
                    condition,
                );
            }
        }
        return None;
    }
    for verb in ["falls", "rises", "increases", "decreases"] {
        if let Some((subject, rest)) = split(text, &format!(" {verb} as ")) {
            let condition = rest.split(',').next()?;
            if !clear_subject(subject) || ambiguous(condition) || condition.split_whitespace().count() < 2 {
                return None;
            }
            return make(
                subject.into(),
                format!("What happens to {} as {condition}?", lower_first(subject)),
                verb,
            );
        }
    }
    // Named agents are only solicited for an explicit, bounded action.
    for action in ["wrote", "invented", "founded", "designed", "discovered"] {
        if let Some((name, object)) = split(text, &format!(" {action} ")) {
            if !clear_subject(name)
                || !name.starts_with(char::is_uppercase)
                || ambiguous(object)
                || object.split_whitespace().count() > 7
                || object.contains(',')
            {
                return None;
            }
            return make(object.into(), format!("Who {action} {object}?"), name);
        }
    }
    let clause = split(text, ", which ").map_or(text, |p| p.0);
    for (verb, base) in [
        ("raises", "raise"),
        ("lowers", "lower"),
        ("contains", "contain"),
        ("holds", "hold"),
        ("weighs", "weigh"),
        ("measures", "measure"),
        ("costs", "cost"),
        ("uses", "use"),
        ("produces", "produce"),
        ("requires", "require"),
        ("stores", "store"),
        ("absorbs", "absorb"),
        ("stands for", "stand for"),
        ("means", "mean"),
        ("does not contain", "not contain"),
        ("does not need", "not need"),
        ("does not require", "not require"),
        ("does not use", "not use"),
    ] {
        if let Some((subject, object)) = split(clause, &format!(" {verb} ")) {
            if !clear_subject(subject) || ambiguous(object) || object.contains(',') || object.split_whitespace().count() > 9
            {
                return None;
            }
            if matches!(verb, "raises" | "lowers") {
                return make(
                    subject.into(),
                    format!("How does {} change {object}?", lower_first(subject)),
                    verb,
                );
            }
            let (answer, context) =
                split(object, " inside ").map_or((object, String::new()), |(a, b)| (a, format!(" inside {b}")));
            let lead = if matches!(verb, "weighs" | "costs")
                || (verb == "holds" && canonical(answer).last().is_some_and(|unit| unit == "l"))
            {
                "How much"
            } else {
                "What"
            };
            let noun = if subject.starts_with("A ") || subject.starts_with("The ") || subject.starts_with("An ") {
                lower_first(subject)
            } else {
                subject.into()
            };
            if let Some((count, unit)) = answer.split_once(' ') {
                if matches!(unit, "people" | "seats" | "passengers" | "wheels" | "pages")
                    && canonical(count).first().is_some_and(|x| x.parse::<u32>().is_ok())
                {
                    return make(
                        subject.into(),
                        format!("How many {unit} does {noun} {base}{context}?"),
                        answer,
                    );
                }
            }
            return make(subject.into(), format!("{lead} does {noun} {base}{context}?"), answer);
        }
    }
    for verb in ["is called", "is named", "was named", "is", "are"] {
        if let Some((subject, object)) = split(text, &format!(" {verb} ")) {
            if !clear_subject(subject)
                || ambiguous(object)
                || object.contains(',')
                || object.split_whitespace().count() > 9
                || object.to_ascii_lowercase().starts_with("not ")
            {
                return None;
            }
            let (aux, suffix) = verb.split_at(verb.find(' ').unwrap_or(verb.len()));
            let name = if subject.starts_with("The ") || subject.starts_with("A ") || subject.starts_with("An ") {
                lower_first(subject)
            } else {
                subject.to_string()
            };
            return make(subject.into(), format!("What {aux} {name}{suffix}?"), object);
        }
    }
    None
}

pub(crate) fn imported(kc: &KcContent) -> bool {
    let stem = super::note_stem(&kc.statement);
    let prefix = if stem.is_empty() { "idea" } else { &stem };
    let derived = kc.slug == prefix
        || kc
            .slug
            .strip_prefix(prefix)
            .and_then(|s| s.strip_prefix('-'))
            .is_some_and(|s| s.split('-').all(|n| n.parse::<usize>().is_ok()));
    derived
        && kc.kind == "fact"
        && kc.rubric.len() == 1
        && kc.rubric[0].point == kc.statement
        && guards::tokens(&kc.rubric[0].quote) == guards::tokens(&kc.statement)
        && kc.misconceptions.is_empty()
}

fn canonical(text: &str) -> Vec<String> {
    let normalized = text
        .to_lowercase()
        .replace('’', "'")
        .replace("doesn't", "does not")
        .replace("isn't", "is not")
        .replace("does not get as hot", "is cooler")
        .replace("never gets as hot", "is cooler")
        .replace("boils at a lower temperature", "is cooler")
        .replace("gets less hot", "is cooler")
        .replace("is less hot", "is cooler")
        .replace("stays cooler", "is cooler")
        .replace("are equal", "equals")
        .replace("is equal to", "equals")
        .replace("is the same as", "equals")
        .replace("pressure of the air around it", "air pressure")
        .replace("outside air pressure", "air pressure")
        .replace("external air pressure", "air pressure")
        .replace("vapor pressure of water", "vapour pressure")
        .replace("vapour pressure of water", "vapour pressure")
        .replace("water’s vapor pressure", "vapour pressure")
        .replace("water's vapor pressure", "vapour pressure")
        .replace("water's vapour pressure", "vapour pressure")
        .replace("reaches the same pressure as", "equals")
        .replace("does not get as warm", "is cooler")
        .replace("is not as hot", "is cooler")
        .replace("does not reach as high a temperature", "is cooler")
        .replace("pressure of the surrounding air", "air pressure")
        .replace("surrounding air pressure", "air pressure")
        .replace("atmospheric pressure", "air pressure")
        .replace("goes down", "falls")
        .replace("goes up", "rises");
    guards::tokens(&normalized)
        .into_iter()
        .filter_map(|w| {
            Some(
                match w.as_str() {
                    "the" | "a" | "an" | "its" | "it" | "when" | "because" | "of" => return None,
                    "vapor" => "vapour",
                    "matches" | "equal" => "equals",
                    "lowers" | "drops" | "decreases" | "decrease" | "drop" => "falls",
                    "raises" | "increases" | "increase" | "rise" => "rises",
                    "kilogram" | "kilograms" | "kgs" => "kg",
                    "litres" | "liters" | "litre" | "liter" => "l",
                    "metres" | "meters" | "metre" | "meter" => "m",
                    "grams" | "gram" => "g",
                    "minutes" | "minute" => "min",
                    "seconds" | "second" => "s",
                    "one" => "1",
                    "nine" => "9",
                    "ten" => "10",
                    "twelve" => "12",
                    "two" => "2",
                    "three" => "3",
                    "four" => "4",
                    "five" => "5",
                    "six" => "6",
                    "seven" => "7",
                    "eight" => "8",
                    _ => return Some(w),
                }
                .to_string(),
            )
        })
        .collect()
}

impl Fact {
    fn matches(&self, answer: &str) -> Option<bool> {
        if answer.contains("- ") || answer.contains("− ") {
            return None;
        }
        if answer.len() > 700 || answer.contains(['?', '%', '$', '€', '<', '>', '±', '/', '×', '=']) {
            return None;
        }
        let key = canonical(&self.answer);
        let given = canonical(answer);
        if given.is_empty() {
            return None;
        }
        let numbers = |s: &str| {
            s.split(|c: char| !c.is_ascii_digit() && !matches!(c, '.' | '-' | '+' | ',' | '−'))
                .filter(|x| x.chars().any(|c| c.is_ascii_digit()))
                .map(|w| w.trim_end_matches(['.', ',']).replace('−', "-"))
                .collect::<Vec<_>>()
        };
        let expected = numbers(&self.answer);
        let actual = numbers(answer);
        if !expected.is_empty() && !actual.is_empty() && expected != actual {
            if expected.len() != 1 || actual.len() != 1 {
                return None;
            }
            let x = expected[0].parse::<f64>().ok()?;
            let y = actual[0].parse::<f64>().ok()?;
            if x == y
                && key.last() == given.last()
                && key
                    .last()
                    .is_some_and(|u| matches!(u.as_str(), "kg" | "l" | "g" | "s" | "min" | "m"))
                && key[..key.len() - 1]
                    .iter()
                    .chain(&given[..given.len() - 1])
                    .all(|v| v.chars().all(|c| c.is_ascii_digit()))
            {
                return Some(true);
            }
            if x != y {
                // Changing units may be a conversion. Never mark it on magnitude alone.
                return if key.last() == given.last() && !given.last()?.chars().any(char::is_numeric) {
                    Some(false)
                } else {
                    None
                };
            }
        }
        if self.answer.contains(['-', '−']) && expected != actual {
            return None;
        }
        if expected.is_empty() && answer.contains(['-', '−']) && !actual.is_empty() {
            return None;
        }
        if self.question.starts_with("How many ") && key.len() == 2 && given == key[..1] {
            return Some(true);
        }
        if given == key || given == canonical(&self.statement) {
            return Some(true);
        }
        if let Some(pivot) = key.iter().position(|t| t == "equals") {
            let (left, rest) = key.split_at(pivot);
            let right = &rest[1..];
            if !left.is_empty() && !right.is_empty() && given == [right, &rest[..1], left].concat() {
                return Some(true);
            }
        }
        if let Some((_, location)) = split(&self.title, " at ") {
            if given == [key.clone(), canonical(&format!("at {location}"))].concat() {
                return Some(true);
            }
        }
        if given.len() > key.len()
            && given.ends_with(&key)
            && (given[..given.len() - key.len()] == canonical(&self.title) || given[..given.len() - key.len()] == ["is"])
        {
            return Some(true);
        }
        // Do not award any credit for opposing polarity or conflicting quantities.
        if let Some((subject, rest)) = split(&self.statement, " does not ") {
            if let Some((verb, object)) = rest.split_once(' ') {
                if given == canonical(&format!("{subject} {verb}s {object}"))
                    || given == canonical(&format!("{subject} does {verb} {object}"))
                {
                    return Some(false);
                }
                if given == canonical(&format!("{subject} {verb}s no {object}")) {
                    return Some(true);
                }
            }
        }
        let neg = |v: &[String]| {
            v.iter()
                .any(|s| matches!(s.as_str(), "never" | "not" | "no" | "cannot" | "without"))
        };
        if neg(&given) != neg(&key) && given.iter().any(|g| key.contains(g))
            || [
                ("falls", "rises"),
                ("cooler", "hotter"),
                ("lower", "higher"),
                ("equals", "exceeds"),
                ("less", "more"),
            ]
            .iter()
            .any(|(a, b)| {
                key.iter().any(|x| x == a) && given.iter().any(|x| x == b)
                    || key.iter().any(|x| x == b) && given.iter().any(|x| x == a)
            })
        {
            return Some(false);
        }
        // Unrecognised wording, including incomplete answers, stays unscored.
        None
    }

    pub(crate) fn grade(&self, question: &str, answer: &str) -> Result<GradeOut, LlmError> {
        if self.question != question {
            return Err(LlmError::Unscored(
                "This saved question has no matching offline answer key. No grade was saved. Skip it to continue.".into(),
            ));
        }
        let ok = self
            .matches(answer)
            .ok_or_else(|| LlmError::Unscored(UNCERTAIN.into()))?;
        Ok(GradeOut {
            question_checks: vec![QuestionCheck {
                criterion: self.answer.clone(),
                learner_quote: if ok { answer.into() } else { String::new() },
            }],
            rubric_hits: if ok
                && guards::tokens(answer).len() >= 2
                && (!self.statement.contains(',') || canonical(answer) == canonical(&self.statement))
            {
                vec![crate::llm::schema::RubricHit {
                    point: 0,
                    learner_quote: answer.into(),
                }]
            } else {
                vec![]
            },
            contradiction: if ok { String::new() } else { answer.into() },
            misconception_hit: None,
            correctness: if ok {
                GradeCorrectness::Correct
            } else {
                GradeCorrectness::Incorrect
            },
            reasoning_depth: 1,
            answer_completeness: if ok { 1.0 } else { 0.0 },
            needs_narrower_probe: false,
        })
    }
}

pub(super) fn sentences(text: &str) -> Vec<&str> {
    let mut start = 0;
    let mut out = vec![];
    for (i, c) in text.char_indices() {
        if !matches!(c, '.' | '!' | '?') {
            continue;
        }
        let end = i + c.len_utf8();
        let tail = &text[end..];
        if !tail.is_empty() && !tail.starts_with(char::is_whitespace) && !tail.starts_with(['”', '"']) {
            continue;
        }
        let sentence = text[start..end].trim();
        let last = sentence.split_whitespace().last().unwrap_or("");
        if c == '.'
            && (matches!(
                last.to_ascii_lowercase().as_str(),
                "dr." | "mr." | "mrs." | "ms." | "prof." | "e.g." | "i.e."
            ) || last.matches('.').count() > 1 && !last.contains(char::is_numeric)
                || last.len() == 2 && last.starts_with(char::is_uppercase))
        {
            continue;
        }
        out.push(sentence);
        start = end
            + tail
                .chars()
                .next()
                .filter(|c| matches!(c, '”' | '"'))
                .map_or(0, char::len_utf8);
    }
    if !text[start..].trim().is_empty() {
        out.push(text[start..].trim())
    }
    out
}

#[cfg(test)]
#[path = "source_tests.rs"]
mod tests;
