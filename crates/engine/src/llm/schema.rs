//! The wire contracts for each role, and the normaliser that makes a
//! `schemars` schema acceptable to strict structured-output modes.

use schemars::{JsonSchema, schema_for};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

// ---------------------------------------------------------------- Primer

/// Topic-only mode: there is no source, so the model writes one. It is stored
/// like any other source and marked as model-written.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PrimerOut {
    pub title: String,
    pub text: String,
}

// ---------------------------------------------------------------- Scoper

/// One part of a subject too large for a single course.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ScopeModule {
    pub title: String,
    /// What the learner can do after it, in one sentence.
    pub covers: String,
    /// A self-contained topic a course can be written from.
    pub topic: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ScopeOut {
    /// One short course could only skim what was named.
    pub broad: bool,
    /// Empty unless `broad`.
    pub modules: Vec<ScopeModule>,
}

// ------------------------------------------------------------- Explainer

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ExplainOut {
    pub explanation: String,
    /// Verbatim quotes from the passage that the explanation rests on.
    pub grounding: Vec<String>,
}

/// An answer to a question the learner asked about a passage.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AnswerOut {
    /// Whether the passage answers the question.
    pub in_passage: bool,
    pub answer: String,
    /// Verbatim quotes from the passage that the answer rests on.
    pub grounding: Vec<String>,
}

// ---------------------------------------------------------------- Video

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VideoOut {
    pub title: String,
    pub scenes: Vec<VideoScene>,
    pub question: String,
    pub answer: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VideoScene {
    pub title: String,
    pub narration: String,
    pub visual: Visual,
    pub items: Vec<VisualItem>,
    /// The numeric id of a passage in the request. Meno supplies the actual quotation.
    pub source: u32,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Visual {
    Flow,
    Compare,
    Bars,
    Steps,
    Split,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VisualItem {
    pub label: String,
    pub detail: String,
    pub value: f64,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VideoAnswer {
    pub answer: String,
}

// ------------------------------------------------------------- Extractor

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum KcKind {
    Fact,
    Procedure,
    MentalModel,
}

impl KcKind {
    pub fn as_str(self) -> &'static str {
        match self {
            KcKind::Fact => "fact",
            KcKind::Procedure => "procedure",
            KcKind::MentalModel => "mental_model",
        }
    }
}

/// A verbatim quote from one numbered chunk of the source.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Quote {
    pub chunk: u32,
    pub quote: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ExRubric {
    /// One thing a complete answer must contain.
    pub point: String,
    pub chunk: u32,
    /// The verbatim source text that makes this point true.
    pub quote: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ExMisconception {
    pub id: String,
    /// The wrong belief, stated as the learner would hold it.
    pub belief: String,
    /// What an answer that holds this belief says.
    pub tell: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ExKc {
    pub slug: String,
    pub statement: String,
    pub kind: KcKind,
    /// The part of the subject it belongs to, in one to four words.
    #[serde(default)]
    pub area: String,
    pub anchors: Vec<Quote>,
    pub rubric: Vec<ExRubric>,
    pub misconceptions: Vec<ExMisconception>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ExEdge {
    pub prereq: String,
    pub dependent: String,
    /// How much of the prerequisite is exercised by using the dependent, 0 to 1.
    pub weight: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ExtractOut {
    pub title: String,
    pub kcs: Vec<ExKc>,
    pub edges: Vec<ExEdge>,
}

// ---------------------------------------------------------------- Sorter

/// One part of a course's subject, and the components that belong to it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AreaGroup {
    /// One to four plain words.
    pub name: String,
    /// The numbers of the components in it.
    pub components: Vec<u32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AreasOut {
    pub areas: Vec<AreaGroup>,
}

// --------------------------------------------------------------- Matcher

/// A component of a new course and something the learner already holds that
/// says the same thing.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Match {
    /// The number of the new component.
    pub component: u32,
    /// The number of the statement already held.
    pub known: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MatchOut {
    pub matches: Vec<Match>,
}

// ---------------------------------------------------------------- Prober

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ProbeOut {
    pub question: String,
}

/// A wrong answer offered beside the right one.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Distractor {
    pub text: String,
    /// Id of the listed misconception that leads to this answer, or null.
    pub misconception: Option<String>,
}

/// A question with answers to choose from, for a learner who asked for them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ChoiceProbeOut {
    pub question: String,
    /// The right answer.
    pub correct: String,
    /// Three wrong ones.
    pub distractors: Vec<Distractor>,
}

/// A question that asks for a procedure to be carried out, with the case
/// worked through. The learner sees the working only after answering.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ApplyProbeOut {
    pub question: String,
    /// The case worked through, in order, one step to an entry.
    pub steps: Vec<String>,
    /// What the steps arrive at, and nothing else.
    pub result: String,
}

// ---------------------------------------------------------------- Grader

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GradeCorrectness {
    Correct,
    Partial,
    Incorrect,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RubricHit {
    /// Index of the rubric point.
    pub point: u32,
    /// The learner's words that satisfy it, copied verbatim from the answer.
    pub learner_quote: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct QuestionCheck {
    /// A requirement of this particular question.
    pub criterion: String,
    /// A quote showing the criterion, or an empty string if it was missed.
    pub learner_quote: String,
}

/// Evidence first, judgement after: the quotes are what Rust verifies.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct GradeOut {
    /// Older recordings and the offline demo use the lesson rubric alone.
    #[serde(default)]
    pub question_checks: Vec<QuestionCheck>,
    pub rubric_hits: Vec<RubricHit>,
    /// The learner's words that assert a material factual error, verbatim, or empty.
    pub contradiction: String,
    /// Id of the listed misconception the answer shows, or null.
    pub misconception_hit: Option<String>,
    pub correctness: GradeCorrectness,
    /// 0 none, 1 restates, 2 gives a reason, 3 gives the mechanism.
    pub reasoning_depth: u8,
    /// Fraction of the question's requirements satisfied, 0 to 1.
    pub answer_completeness: f32,
    pub needs_narrower_probe: bool,
}

// ------------------------------------------------------------ Normaliser

/// Keywords strict structured-output modes reject. Rust enforces the ranges
/// itself when it deserialises and verifies the output.
const DROPPED: [&str; 14] = [
    "$schema", "title", "format", "minimum", "maximum", "exclusiveMinimum", "exclusiveMaximum", "multipleOf",
    "minLength", "maxLength", "pattern", "minItems", "maxItems", "default",
];

/// Make a schema strict: every object closed, every property required,
/// unsupported keywords removed, `oneOf` and nullable type lists as `anyOf`.
pub fn strictify(mut schema: Value) -> Value {
    walk(&mut schema, true);
    schema
}

fn walk(node: &mut Value, is_schema: bool) {
    match node {
        Value::Array(items) => items.iter_mut().for_each(|v| walk(v, is_schema)),
        Value::Object(map) => {
            if !is_schema {
                // A map of names to schemas ("properties", "$defs").
                map.values_mut().for_each(|v| walk(v, true));
                return;
            }
            for k in DROPPED {
                map.remove(k);
            }
            if let Some(one_of) = map.remove("oneOf") {
                map.insert("anyOf".into(), one_of);
            }
            // {"type": ["string", "null"], ...} -> anyOf of the two.
            if let Some(Value::Array(types)) = map.get("type").cloned() {
                let mut rest: Map<String, Value> = std::mem::take(map);
                rest.remove("type");
                let description = rest.remove("description");
                let alternatives: Vec<Value> = types
                    .into_iter()
                    .map(|t| {
                        let mut alt = if t == "null" { Map::new() } else { rest.clone() };
                        alt.insert("type".into(), t);
                        Value::Object(alt)
                    })
                    .collect();
                map.insert("anyOf".into(), Value::Array(alternatives));
                if let Some(d) = description {
                    map.insert("description".into(), d);
                }
            }
            if let Some(Value::Object(props)) = map.get("properties") {
                let names: Vec<Value> = props.keys().cloned().map(Value::String).collect();
                map.insert("required".into(), Value::Array(names));
                map.insert("additionalProperties".into(), json!(false));
            }
            for (k, v) in map.iter_mut() {
                match k.as_str() {
                    "properties" | "$defs" | "definitions" => walk(v, false),
                    "items" | "anyOf" | "allOf" | "additionalProperties" => walk(v, true),
                    _ => {}
                }
            }
        }
        _ => {}
    }
}

pub fn primer() -> Value {
    strictify(schema_for!(PrimerOut).to_value())
}
pub fn scope() -> Value {
    strictify(schema_for!(ScopeOut).to_value())
}
pub fn explain() -> Value {
    strictify(schema_for!(ExplainOut).to_value())
}
pub fn answer() -> Value {
    strictify(schema_for!(AnswerOut).to_value())
}
pub fn video() -> Value {
    strictify(schema_for!(VideoOut).to_value())
}
pub fn video_ask() -> Value {
    strictify(schema_for!(VideoAnswer).to_value())
}
pub fn extract() -> Value {
    strictify(schema_for!(ExtractOut).to_value())
}
pub fn areas() -> Value {
    strictify(schema_for!(AreasOut).to_value())
}
pub fn matches() -> Value {
    strictify(schema_for!(MatchOut).to_value())
}
pub fn probe() -> Value {
    strictify(schema_for!(ProbeOut).to_value())
}
pub fn probe_with_choices() -> Value {
    strictify(schema_for!(ChoiceProbeOut).to_value())
}
pub fn probe_with_solution() -> Value {
    strictify(schema_for!(ApplyProbeOut).to_value())
}
pub fn grade() -> Value {
    strictify(schema_for!(GradeOut).to_value())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every rule the strict modes impose, checked over the whole tree.
    fn assert_strict(node: &Value, path: &str) {
        match node {
            Value::Array(a) => a.iter().enumerate().for_each(|(i, v)| assert_strict(v, &format!("{path}[{i}]"))),
            Value::Object(m) => {
                for k in DROPPED.iter().chain(&["oneOf"]) {
                    // A property may be *named* "title" or "pattern"; only keyword positions matter.
                    let under_properties = path.ends_with("/properties") || path.ends_with("/$defs");
                    assert!(under_properties || !m.contains_key(*k), "{path} still has '{k}'");
                }
                assert!(!m.get("type").is_some_and(Value::is_array), "{path} has a type list");
                if let Some(Value::Object(props)) = m.get("properties") {
                    assert_eq!(m.get("additionalProperties"), Some(&json!(false)), "{path} is an open object");
                    let required: Vec<&str> = m["required"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
                    for name in props.keys() {
                        assert!(required.contains(&name.as_str()), "{path}.{name} is optional");
                    }
                }
                m.iter().for_each(|(k, v)| assert_strict(v, &format!("{path}/{k}")));
            }
            _ => {}
        }
    }

    #[test]
    fn every_role_schema_is_strict() {
        for (name, s) in [("primer", primer()), ("scope", scope()), ("explain", explain()), ("video", video()), ("video_ask", video_ask()), ("extract", extract()), ("areas", areas()), ("probe", probe()), ("choices", probe_with_choices()), ("grade", grade())] {
            assert_eq!(s["type"], "object", "{name}");
            assert_strict(&s, name);
        }
    }

    #[test]
    fn the_grader_contract_has_the_five_judgement_fields() {
        let s = grade();
        let props = s["properties"].as_object().unwrap();
        for f in ["correctness", "reasoning_depth", "misconception_hit", "answer_completeness", "needs_narrower_probe"] {
            assert!(props.contains_key(f), "missing {f}");
        }
        // Nullable, as two alternatives.
        let alts = props["misconception_hit"]["anyOf"].as_array().unwrap();
        assert!(alts.contains(&json!({ "type": "string" })) && alts.contains(&json!({ "type": "null" })));
    }

    #[test]
    fn output_that_matches_the_schema_deserialises_and_out_of_range_does_not() {
        let good = json!({
            "rubric_hits": [{ "point": 0, "learner_quote": "lower pressure" }],
            "contradiction": "", "misconception_hit": null, "correctness": "partial",
            "reasoning_depth": 2, "answer_completeness": 0.5, "needs_narrower_probe": true
        });
        assert!(serde_json::from_value::<GradeOut>(good.clone()).is_ok());
        let mut bad = good;
        bad["reasoning_depth"] = json!(300);
        assert!(serde_json::from_value::<GradeOut>(bad).is_err());
    }
}
