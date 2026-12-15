//! OpenAI Responses API using either an API key or a ChatGPT plan token.

use super::{Llm, LlmError, Request, Role};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read};
use std::sync::Mutex;
use std::time::Duration;

pub const DEFAULT_MODEL: &str = "gpt-6.2-sol";
pub const VIDEO_MODEL: &str = "gpt-6.3-astra";
const ENDPOINT: &str = "https://api.openai.com/v1/responses";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Speed {
    #[default]
    Standard,
    Fast,
    Ultrafast,
}

impl Speed {
    pub fn from_setting(value: Option<&str>) -> Option<Self> {
        match value {
            Some("default") => Some(Self::Standard),
            Some("fast") => Some(Self::Fast),
            Some("ultrafast") => Some(Self::Ultrafast),
            _ => None,
        }
    }

    fn request_value(self) -> &'static str {
        match self {
            Self::Standard => "default",
            Self::Fast => "fast",
            Self::Ultrafast => "ultrafast",
        }
    }

    fn from_response(value: &Value) -> Option<Self> {
        match value.as_str()? {
            "default" => Some(Self::Standard),
            "priority" | "fast" => Some(Self::Fast),
            "ultrafast" => Some(Self::Ultrafast),
            _ => None,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Standard => "Standard",
            Self::Fast => "Fast",
            Self::Ultrafast => "Ultrafast",
        }
    }
}

#[derive(Default)]
pub struct Options {
    pub speed: Option<Speed>,
    pub reasoning: Option<String>,
}

#[derive(Default)]
struct ServiceState {
    rejection: Option<String>,
    last_served: Option<Speed>,
}

pub struct OpenAiResponses {
    credential: String,
    model: String,
    chatgpt_plan: bool,
    options: Options,
    service: Mutex<ServiceState>,
    agent: ureq::Agent,
    #[cfg(test)]
    pub(crate) fixture: Option<fn(&Request) -> Value>,
}

impl OpenAiResponses {
    /// Videos always use a dedicated ChatGPT client, independent of the tutor.
    /// The OAuth token is opaque. Reject empty credentials and known API key
    /// formats locally. OpenAI verifies the token and its plan permission.
    pub fn for_video(token: &str, model: &str) -> Result<Self, LlmError> {
        Self::check_video_config(token, model, true)?;
        Ok(Self::new(token, Some(VIDEO_MODEL), true, Options::default(), super::MODEL_TIMEOUT))
    }

    fn check_video_config(token: &str, model: &str, plan: bool) -> Result<(), LlmError> {
        if !plan || model != VIDEO_MODEL || token.is_empty() || token.starts_with("sk-") || !token.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(LlmError::video_config());
        }
        Ok(())
    }

    pub fn new(credential: &str, model: Option<&str>, chatgpt_plan: bool, options: Options, timeout: Duration) -> Self {
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(timeout))
            .http_status_as_error(false)
            .max_redirects(0)
            .build()
            .into();
        Self { credential: credential.into(), model: model.unwrap_or(DEFAULT_MODEL).into(), chatgpt_plan,
               options, service: Mutex::default(), agent,
               #[cfg(test)]
               fixture: None }
    }

    fn body(&self, req: &Request, speed: Option<Speed>) -> Value {
        let mut body = json!({
            "model": self.model,
            "instructions": req.system,
            "input": [{ "role": "user", "content": req.user }],
            "store": false,
            "stream": true,
            "text": {
                "format": { "type": "json_schema", "name": req.role.name(), "strict": true, "schema": req.schema },
            },
        });
        if let Some(speed) = speed {
            body["service_tier"] = json!(speed.request_value());
        }
        let automatic = || match self.model.as_str() {
            DEFAULT_MODEL | "gpt-6.2-astra" | VIDEO_MODEL => Some(if matches!(req.role, Role::Extractor | Role::Video) { "medium" } else { "low" }),
            _ => None,
        };
        if let Some(effort) = self.options.reasoning.as_deref().or_else(automatic) {
            body["reasoning"] = json!({ "effort": effort });
        }
        body
    }
}

fn read_response(reader: impl Read) -> Result<Value, LlmError> {
    let mut data = String::new();
    for line in BufReader::new(reader).lines() {
        let line = line.map_err(|_| LlmError::Http("Could not read the OpenAI response.".into()))?;
        if let Some(payload) = line.strip_prefix("data:") {
            data.push_str(payload.trim_start());
            data.push('\n');
        } else if line.is_empty() && !data.is_empty() {
            let mut event: Value = serde_json::from_str(&data)
                .map_err(|_| LlmError::BadJson("Invalid OpenAI stream event.".into()))?;
            data.clear();
            match event["type"].as_str() {
                Some("response.completed") => return Ok(event["response"].take()),
                Some("response.incomplete") if event["response"]["incomplete_details"]["reason"] == "max_output_tokens" => {
                    return Err(LlmError::Truncated);
                }
                Some("response.incomplete") if event["response"]["incomplete_details"]["reason"] == "content_filter" => {
                    return Err(LlmError::Refused("OpenAI content filter".into()));
                }
                Some("response.failed" | "error") if event["response"]["error"]["code"] == "subscription_sharing_usage_limit_exceeded"
                    || event["code"] == "subscription_sharing_usage_limit_exceeded" => {
                    return Err(plan_limit());
                }
                Some("response.failed" | "response.incomplete" | "error") => {
                    return Err(LlmError::Http("OpenAI could not finish the response.".into()));
                }
                _ => {}
            }
        }
    }
    Err(LlmError::Http("The OpenAI response ended before it completed.".into()))
}

fn plan_limit() -> LlmError {
    LlmError::Config("ChatGPT usage is limited for this account or app. Open Manage usage in Meno’s Settings.".into())
}

fn rejects_speed(status: u16, error: &Value) -> bool {
    matches!(status, 400 | 403)
        && error["error"]["param"] == "service_tier"
}

fn tier_rejection(status: u16, body: &Value, request_id: Option<&str>) -> String {
    fn identifier(value: &str) -> bool {
        !value.is_empty() && value.len() <= 96
            && value.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    }
    let mut detail = format!("HTTP {status}");
    if let Some(code) = body["error"]["code"].as_str().filter(|code| identifier(code)) {
        detail.push_str(&format!(" · {code}"));
    }
    if let Some(id) = request_id.filter(|id| identifier(id)) {
        detail.push_str(&format!(" · request {id}"));
    }
    detail
}

fn completed(response: &Value, role: Role) -> Result<Value, LlmError> {
    if role.is_video() && response["model"].as_str() != Some(VIDEO_MODEL) {
        return Err(LlmError::Http("OpenAI did not confirm GPT-6.3 Astra. This response was discarded.".into()));
    }
    let mut text = String::new();
    for message in response["output"].as_array().into_iter().flatten() {
        if message["type"] != "message" {
            continue;
        }
        for part in message["content"].as_array().into_iter().flatten() {
            match part["type"].as_str() {
                Some("refusal") => return Err(LlmError::Refused("OpenAI declined the request.".into())),
                Some("output_text") => text.push_str(part["text"].as_str().unwrap_or_default()),
                _ => {}
            }
        }
    }
    serde_json::from_str(&text).map_err(|e| LlmError::BadJson(e.to_string()))
}

impl Llm for OpenAiResponses {
    fn complete(&self, req: &Request) -> Result<Value, LlmError> {
        let mut request_speed = if req.role.is_video() {
            Self::check_video_config(&self.credential, &self.model, self.chatgpt_plan)?;
            None
        } else {
            self.options.speed.filter(|_| self.service.lock().unwrap().rejection.is_none())
        };
        #[cfg(test)]
        if let Some(fixture) = self.fixture {
            return completed(&fixture(req), req.role);
        }
        loop {
            let mut resp = self.agent.post(ENDPOINT)
                .header("authorization", format!("Bearer {}", self.credential))
                .send_json(self.body(req, request_speed))
                .map_err(|_| LlmError::Http("Could not connect to OpenAI.".into()))?;
            let status = resp.status().as_u16();
            if status == 200 {
                let response = read_response(resp.body_mut().as_reader())?;
                self.service.lock().unwrap().last_served = Speed::from_response(&response["service_tier"]);
                return completed(&response, req.role);
            }
            let body = if matches!(status, 400 | 403) {
                resp.body_mut().read_json::<Value>().unwrap_or_default()
            } else { Value::Null };
            if request_speed.is_some() && rejects_speed(status, &body) {
                let request_id = resp.headers().get("x-request-id").and_then(|id| id.to_str().ok());
                self.service.lock().unwrap().rejection = Some(tier_rejection(status, &body, request_id));
                request_speed = None;
                continue;
            }
            return self.error(status, &body);
        }
    }

    fn describe(&self) -> String {
        let provider = if self.chatgpt_plan { "ChatGPT plan" } else { "OpenAI" };
        let service = self.service.lock().unwrap();
        let base = format!("{provider} · {}", self.model);
        if let Some(speed @ (Speed::Fast | Speed::Ultrafast)) = self.options.speed {
            if let Some(reason) = &service.rejection {
                let fallback = service.last_served.map(|tier| format!(" · {} served", tier.label())).unwrap_or_default();
                return format!("{base} · OpenAI rejected {} ({reason}){fallback}", speed.label());
            }
            if let Some(actual) = service.last_served.filter(|actual| *actual != speed) {
                return format!("{base} · {} requested, {} served by OpenAI", speed.label(), actual.label());
            }
        }
        if let Some(actual) = service.last_served {
            return format!("{base} · {} last used", actual.label());
        }
        if let Some(speed @ (Speed::Fast | Speed::Ultrafast)) = self.options.speed {
            return format!("{base} · {} requested", speed.label());
        }
        base
    }
}

impl OpenAiResponses {
    fn error(&self, status: u16, body: &Value) -> Result<Value, LlmError> {
        match status {
            401 if self.chatgpt_plan => Err(LlmError::Config("Reconnect your ChatGPT account in Settings.".into())),
            403 if self.chatgpt_plan => {
                let message = match body["error"]["code"].as_str() {
                    Some("subscription_sharing_user_not_eligible") => "This ChatGPT account or workspace is ineligible for plan usage in Meno.",
                    _ => "ChatGPT plan access was denied. Check the permission and workspace in ChatGPT settings.",
                };
                Err(LlmError::Config(message.into()))
            }
            429 if self.chatgpt_plan => Err(plan_limit()),
            _ => Err(LlmError::Http(format!("HTTP {status}: OpenAI rejected the request."))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_roles_reject_other_models_providers_and_keys_before_sending() {
        let timeout = Duration::from_secs(1);
        for role in [Role::Video, Role::VideoAsk] {
            let req = Request { role, system: "test", user: "test", schema: &json!({}) };
            let rejected = |model: &dyn Llm| assert!(matches!(model.complete(&req), Err(LlmError::Config(_))));
            rejected(&crate::offline::OfflineTutor::new());
            rejected(&super::super::anthropic::Anthropic::with_timeout("test", None, false, None, timeout));
            rejected(&super::super::openai::OpenAiCompatible::with_timeout(None, Some("test"), Some(VIDEO_MODEL), timeout).unwrap());
            for (token, model, plan) in [
                ("test", VIDEO_MODEL, false), ("test", DEFAULT_MODEL, true),
                ("test", "gpt-6.2-astra", true), ("test", "gpt-6.3-astra-extended", true),
                ("", VIDEO_MODEL, true), ("  ", VIDEO_MODEL, true), ("sk-proj-test", VIDEO_MODEL, true),
            ] {
                rejected(&OpenAiResponses::new(token, Some(model), plan, Options::default(), timeout));
            }
        }
    }

    #[test]
    fn video_roles_require_the_confirmed_astra_id_in_the_completed_event() {
        for role in [Role::Video, Role::VideoAsk] {
            let mut response = json!({"output":[{"type":"message","content":[{"type":"output_text","text":"{}"}]}]});
            assert!(completed(&response, role).is_err());
            for model in [json!(null), json!("gpt-6.2-astra"), json!("gpt-6.3-astra-unknown"), json!("gpt-6.3-astra-2026-12-10"), json!(VIDEO_MODEL)] {
                response["model"] = model.clone();
                let event = json!({"type":"response.completed", "response":response});
                let received = read_response(format!("data: {event}\n\n").as_bytes()).unwrap();
                assert_eq!(completed(&received, role).is_ok(), model == VIDEO_MODEL);
                assert!(completed(&received, Role::Prober).is_ok());
            }
        }
    }

    #[test]
    fn astra_video_uses_structured_streaming_and_reports_plan_limits() {
        let llm = OpenAiResponses::new("test", Some("gpt-6.3-astra"), true, Options::default(), Duration::from_secs(1));
        let req = Request { role: Role::Video, system: "test", user: "test", schema: &json!({}) };
        let body = llm.body(&req, None);
        assert_eq!(body["model"], "gpt-6.3-astra");
        assert_eq!(body["reasoning"]["effort"], "medium");
        assert_eq!(body["store"], false);
        assert_eq!(body["stream"], true);
        assert_eq!(body["text"]["format"]["strict"], true);
        assert!(body.get("service_tier").is_none());
        let failed = b"data: {\"type\":\"response.failed\",\"response\":{\"error\":{\"code\":\"subscription_sharing_usage_limit_exceeded\"}}}\n\n";
        assert!(matches!(read_response(&failed[..]), Err(LlmError::Config(message)) if message.contains("Manage usage")));
    }

    #[test]
    fn requests_selected_speed_and_reasoning_and_reports_the_served_tier() {
        let llm = OpenAiResponses::new("test", Some("gpt-6.2-astra"), true, Options {
            speed: Some(Speed::Ultrafast),
            reasoning: Some("high".into()),
        }, Duration::from_secs(1));
        let req = Request { role: Role::Grader, system: "test", user: "test", schema: &json!({}) };
        let body = llm.body(&req, llm.options.speed);
        assert_eq!(body["model"], "gpt-6.2-astra");
        assert_eq!(body["service_tier"], "ultrafast");
        assert_eq!(body["reasoning"]["effort"], "high");
        assert!(llm.describe().ends_with("Ultrafast requested"));
        assert!(llm.body(&req, None).get("service_tier").is_none());
        llm.service.lock().unwrap().last_served = Speed::from_response(&json!("default"));
        assert!(llm.describe().ends_with("Ultrafast requested, Standard served by OpenAI"));
        llm.service.lock().unwrap().rejection = Some(tier_rejection(
            400, &json!({"error": {"code": "subscription_sharing_unsupported_capability"}}), Some("req_test"),
        ));
        assert!(llm.describe().ends_with("OpenAI rejected Ultrafast (HTTP 400 · subscription_sharing_unsupported_capability · request req_test) · Standard served"));
    }

    #[test]
    fn only_an_explicit_tier_rejection_allows_a_retry_without_the_tier() {
        let error = json!({"error": {"code": "subscription_sharing_unsupported_capability", "param": "service_tier"}});
        assert!(rejects_speed(400, &error));
        assert!(!rejects_speed(429, &error));
        assert!(!rejects_speed(400, &json!({"error": {"param": "text.format"}})));
    }

    #[test]
    fn reads_only_a_completed_structured_response() {
        let delta = "data: {\"type\":\"response.output_text.delta\",\"delta\":\"partial\"}\r\n\r\n";
        let complete = "event: response.completed\ndata: {\"type\":\"response.completed\",\ndata: \"response\":{\"output\":[{\"type\":\"message\",\"content\":[{\"type\":\"output_text\",\"text\":\"{\\\"ok\\\":true}\"}]}]}}\n\n";
        let stream = format!("{delta}{complete}");
        assert_eq!(completed(&read_response(stream.as_bytes()).unwrap(), Role::Grader).unwrap(), json!({"ok": true}));
        assert!(matches!(read_response(delta.as_bytes()), Err(LlmError::Http(_))));
    }

    #[test]
    fn distinguishes_refusals_and_truncation() {
        let refusal = b"data: {\"type\":\"response.completed\",\"response\":{\"output\":[{\"type\":\"message\",\"content\":[{\"type\":\"refusal\"}]}]}}\n\n";
        let truncated = b"data: {\"type\":\"response.incomplete\",\"response\":{\"incomplete_details\":{\"reason\":\"max_output_tokens\"}}}\n\n";
        assert!(matches!(completed(&read_response(&refusal[..]).unwrap(), Role::Grader), Err(LlmError::Refused(_))));
        assert!(matches!(read_response(&truncated[..]), Err(LlmError::Truncated)));
    }
}
