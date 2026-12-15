//! Claude, over the Messages API.

use super::{Llm, LlmError, Request, Role, error_text};
use serde_json::{Value, json};
use std::time::Duration;

const DEFAULT_BASE: &str = "https://api.anthropic.com";
const VERSION: &str = "2026-10-21";
const FALLBACK_BETA: &str = "server-side-fallback-2026-07-01";
pub const DEFAULT_MODEL: &str = "claude-opus-5-5";

pub struct Anthropic {
    url: String,
    key: String,
    model: String,
    /// Re-run a request the safety classifiers declined on Anthropic's
    /// recommended substitute model, inside the same call.
    fallbacks: bool,
    agent: ureq::Agent,
}

impl Anthropic {
    pub fn from_env() -> Result<Self, LlmError> {
        let var = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
        let key = var("ANTHROPIC_API_KEY")
            .ok_or_else(|| LlmError::Config("set ANTHROPIC_API_KEY, or see `meno --help` for OpenAI settings. To try Meno without a key, run `meno demo`.".into()))?;
        let fallbacks = std::env::var("MENO_NO_FALLBACK").is_err();
        Ok(Self::new(&key, var("MENO_MODEL").as_deref(), fallbacks, var("ANTHROPIC_BASE_URL").as_deref()))
    }

    /// `model` and `base` fall back to the defaults when absent or blank.
    pub fn new(key: &str, model: Option<&str>, fallbacks: bool, base: Option<&str>) -> Self {
        Self::with_timeout(key, model, fallbacks, base, super::MODEL_TIMEOUT)
    }

    pub fn with_timeout(key: &str, model: Option<&str>, fallbacks: bool, base: Option<&str>, timeout: Duration) -> Self {
        let pick = |v: Option<&str>, default: &str| v.map(str::trim).filter(|v| !v.is_empty()).unwrap_or(default).to_string();
        let url = format!("{}/v1/messages", pick(base, DEFAULT_BASE).trim_end_matches('/'));
        let agent = super::http_agent(timeout);
        Self { url, key: key.trim().to_string(), model: pick(model, DEFAULT_MODEL), fallbacks, agent }
    }

    /// Reading a long source and building a graph is the one hard job; the
    /// other roles are short and are called once per question.
    fn effort(role: Role) -> &'static str {
        match role {
            Role::Extractor => "high",
            Role::Primer | Role::Prober | Role::Grader | Role::Explainer | Role::Matcher => "medium",
            Role::Scoper | Role::Sorter => "low",
            Role::Video | Role::VideoAsk => unreachable!("video requests are rejected before creating the body"),
        }
    }

    fn body(&self, req: &Request) -> Value {
        let mut body = json!({
            "model": self.model,
            "max_tokens": 16000,
            "system": req.system,
            "messages": [{ "role": "user", "content": req.user }],
            "output_config": {
                "effort": Self::effort(req.role),
                "format": { "type": "json_schema", "schema": req.schema },
            },
        });
        if self.fallbacks {
            body["fallbacks"] = json!("default");
        }
        body
    }
}

/// Pull the JSON document out of a Messages API response.
pub(crate) fn parse_response(status: u16, resp: &Value) -> Result<Value, LlmError> {
    if status != 200 {
        return Err(LlmError::Http(error_text(status, resp)));
    }
    match resp["stop_reason"].as_str() {
        Some("refusal") => {
            let why = resp["stop_details"]["category"].as_str().unwrap_or("no category given");
            return Err(LlmError::Refused(why.to_string()));
        }
        Some("max_tokens") => return Err(LlmError::Truncated),
        _ => {}
    }
    // Thinking blocks come first; the document is the last text block.
    let text = resp["content"]
        .as_array()
        .and_then(|blocks| blocks.iter().rev().find(|b| b["type"] == "text"))
        .and_then(|b| b["text"].as_str())
        .ok_or_else(|| LlmError::BadJson("response has no text block".into()))?;
    serde_json::from_str(text).map_err(|e| LlmError::BadJson(e.to_string()))
}

impl Llm for Anthropic {
    fn complete(&self, req: &Request) -> Result<Value, LlmError> {
        if req.role.is_video() {
            return Err(LlmError::video_config());
        }
        let mut call = self
            .agent
            .post(&self.url)
            .header("x-api-key", &self.key)
            .header("anthropic-version", VERSION)
            .header("content-type", "application/json");
        if self.fallbacks {
            call = call.header("anthropic-beta", FALLBACK_BETA);
        }
        let mut resp = call.send_json(self.body(req)).map_err(|e| LlmError::Http(e.to_string()))?;
        let status = resp.status().as_u16();
        let value: Value = resp.body_mut().read_json().map_err(|e| LlmError::Http(format!("HTTP {status}: unreadable body: {e}")))?;
        parse_response(status, &value)
    }

    fn describe(&self) -> String {
        format!("anthropic/{}{}", self.model, if self.fallbacks { " (refusal fallbacks on)" } else { "" })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_document_is_the_last_text_block() {
        let resp = json!({
            "stop_reason": "end_turn",
            "content": [
                { "type": "thinking", "thinking": "" },
                { "type": "text", "text": "{\"question\": \"Why?\"}" }
            ]
        });
        assert_eq!(parse_response(200, &resp).unwrap(), json!({ "question": "Why?" }));
    }

    #[test]
    fn refusals_truncation_and_errors_are_not_read_as_content() {
        let refusal = json!({ "stop_reason": "refusal", "stop_details": { "category": "cyber" }, "content": [] });
        assert!(matches!(parse_response(200, &refusal), Err(LlmError::Refused(c)) if c == "cyber"));
        let cut = json!({ "stop_reason": "max_tokens", "content": [{ "type": "text", "text": "{\"quest" }] });
        assert!(matches!(parse_response(200, &cut), Err(LlmError::Truncated)));
        let err = json!({ "type": "error", "error": { "type": "overloaded_error", "message": "Overloaded" } });
        assert!(matches!(parse_response(529, &err), Err(LlmError::Http(m)) if m == "HTTP 529: Overloaded"));
    }
}
