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

// ---------------------------------------------------------------- Prober

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ProbeOut {
    pub question: String,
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

/// Evidence first, judgement after: the quotes are what Rust verifies.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct GradeOut {
    pub rubric_hits: Vec<RubricHit>,
    /// The learner's words that contradict the source, verbatim, or empty.
    pub contradiction: String,
    /// Id of the listed misconception the answer shows, or null.
    pub misconception_hit: Option<String>,
    pub correctness: GradeCorrectness,
    /// 0 none, 1 restates, 2 gives a reason, 3 gives the mechanism.
    pub reasoning_depth: u8,
    /// Fraction of rubric points satisfied, 0 to 1.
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
pub fn extract() -> Value {
    strictify(schema_for!(ExtractOut).to_value())
}
pub fn probe() -> Value {
    strictify(schema_for!(ProbeOut).to_value())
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
        for (name, s) in [("primer", primer()), ("extract", extract()), ("probe", probe()), ("grade", grade())] {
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
