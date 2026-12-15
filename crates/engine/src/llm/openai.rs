//! Any server that speaks the OpenAI chat-completions protocol with strict
//! JSON Schema output: hosted models from other vendors, or a local one.

use super::{Llm, LlmError, Request, error_text};
use serde_json::{Value, json};
use std::time::Duration;

const DEFAULT_BASE: &str = "https://api.openai.com/v1";

pub struct OpenAiCompatible {
    base: String,
    key: Option<String>,
    model: String,
    agent: ureq::Agent,
}

impl OpenAiCompatible {
    pub fn from_env() -> Result<Self, LlmError> {
        let var = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
        Self::new(var("OPENAI_BASE_URL").as_deref(), var("OPENAI_API_KEY").as_deref(), var("MENO_MODEL").as_deref())
    }

    /// `base` falls back to OpenAI's own endpoint; a local server may need no key.
    pub fn new(base: Option<&str>, key: Option<&str>, model: Option<&str>) -> Result<Self, LlmError> {
        Self::with_timeout(base, key, model, super::MODEL_TIMEOUT)
    }

    pub fn with_timeout(base: Option<&str>, key: Option<&str>, model: Option<&str>, timeout: Duration) -> Result<Self, LlmError> {
        let given = |v: Option<&str>| v.map(str::trim).filter(|v| !v.is_empty()).map(str::to_string);
        let base = given(base).unwrap_or_else(|| DEFAULT_BASE.into());
        let model = given(model)
            .ok_or_else(|| LlmError::Config("set MENO_MODEL to the model name your OpenAI-compatible server expects".into()))?;
        let agent = super::http_agent(timeout);
        Ok(Self { base: base.trim_end_matches('/').to_string(), key: given(key), model, agent })
    }

    fn body(&self, req: &Request) -> Value {
        json!({
            "model": self.model,
            "messages": [
                { "role": "system", "content": req.system },
                { "role": "user", "content": req.user },
            ],
            "response_format": {
                "type": "json_schema",
                "json_schema": { "name": req.role.name(), "strict": true, "schema": req.schema },
            },
        })
    }
}

pub(crate) fn parse_response(status: u16, resp: &Value) -> Result<Value, LlmError> {
    if status != 200 {
        return Err(LlmError::Http(error_text(status, resp)));
    }
    let choice = &resp["choices"][0];
    if let Some(refusal) = choice["message"]["refusal"].as_str() {
        return Err(LlmError::Refused(refusal.to_string()));
    }
    if choice["finish_reason"] == "length" {
        return Err(LlmError::Truncated);
    }
    let text = choice["message"]["content"].as_str().ok_or_else(|| LlmError::BadJson("response has no message content".into()))?;
    serde_json::from_str(text).map_err(|e| LlmError::BadJson(e.to_string()))
}

impl Llm for OpenAiCompatible {
    fn complete(&self, req: &Request) -> Result<Value, LlmError> {
        if req.role.is_video() {
            return Err(LlmError::video_config());
        }
        let mut call = self.agent.post(format!("{}/chat/completions", self.base)).header("content-type", "application/json");
        if let Some(key) = &self.key {
            call = call.header("authorization", format!("Bearer {key}"));
        }
        let mut resp = call.send_json(self.body(req)).map_err(|e| LlmError::Http(e.to_string()))?;
        let status = resp.status().as_u16();
        let value: Value = resp.body_mut().read_json().map_err(|e| LlmError::Http(format!("HTTP {status}: unreadable body: {e}")))?;
        parse_response(status, &value)
    }

    fn describe(&self) -> String {
        format!("openai-compatible/{} at {}", self.model, self.base)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_refusal_and_truncation() {
        let ok = json!({ "choices": [{ "finish_reason": "stop", "message": { "content": "{\"question\":\"Why?\"}" } }] });
        assert_eq!(parse_response(200, &ok).unwrap(), json!({ "question": "Why?" }));
        let refused = json!({ "choices": [{ "finish_reason": "stop", "message": { "refusal": "no", "content": null } }] });
        assert!(matches!(parse_response(200, &refused), Err(LlmError::Refused(_))));
        let cut = json!({ "choices": [{ "finish_reason": "length", "message": { "content": "{\"q" } }] });
        assert!(matches!(parse_response(200, &cut), Err(LlmError::Truncated)));
    }
}
