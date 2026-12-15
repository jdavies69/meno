//! The model boundary. One trait, one call shape: a system prompt, a user
//! message and a JSON Schema in, a JSON value out. Every call is stateless.

pub mod anthropic;
pub mod openai;
pub mod responses;
pub mod schema;

use serde_json::Value;
use std::fmt;
use std::time::Duration;

pub const MODEL_TIMEOUT: Duration = Duration::from_secs(600);

pub(crate) fn http_agent(timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .http_status_as_error(false)
        .build()
        .into()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Role {
    Primer,
    Extractor,
    Prober,
    Grader,
    /// Decides whether a topic fits one course, and lays out a syllabus if not.
    Scoper,
    /// Puts a passage the learner has already seen another way.
    Explainer,
    /// Sorts the components of a course into areas.
    Sorter,
    /// Says which components of a new course the learner already holds in another.
    Matcher,
    /// Plans a narrated lesson. The host draws and speaks the scenes.
    Video,
    /// Answers a question using a paused scene's verified source.
    VideoAsk,
}

impl Role {
    pub(crate) fn is_video(self) -> bool {
        matches!(self, Self::Video | Self::VideoAsk)
    }

    pub fn name(self) -> &'static str {
        match self {
            Role::Primer => "primer",
            Role::Extractor => "extractor",
            Role::Prober => "prober",
            Role::Grader => "grader",
            Role::Scoper => "scoper",
            Role::Explainer => "explainer",
            Role::Sorter => "sorter",
            Role::Matcher => "matcher",
            Role::Video => "video",
            Role::VideoAsk => "video_ask",
        }
    }
}

pub struct Request<'a> {
    pub role: Role,
    pub system: &'a str,
    pub user: &'a str,
    /// Already normalised by [`schema::strictify`].
    pub schema: &'a Value,
}

#[derive(Debug)]
pub enum LlmError {
    /// The local grammar cannot establish a grade. Leave the question open.
    Unscored(String),
    Config(String),
    Http(String),
    Refused(String),
    Truncated,
    BadJson(String),
}

impl LlmError {
    pub fn video_config() -> Self {
        Self::Config("Video lessons and questions require GPT-6.3 Astra through ChatGPT. Check your account in Settings.".into())
    }
}

impl fmt::Display for LlmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unscored(e) => f.write_str(e),
            Self::Config(e) => write!(f, "configuration: {e}"),
            Self::Http(e) => write!(f, "request failed: {e}"),
            Self::Refused(e) => write!(f, "the model declined the request: {e}"),
            Self::Truncated => write!(f, "the model ran out of output tokens before finishing"),
            Self::BadJson(e) => write!(f, "the model's output did not match the schema: {e}"),
        }
    }
}

impl std::error::Error for LlmError {}

pub trait Llm {
    /// Only the built-in offline tutor uses the deterministic source grammar.
    fn offline_notes(&self) -> bool { false }

    fn complete(&self, req: &Request) -> Result<Value, LlmError>;
    fn describe(&self) -> String;
}

/// Pick a provider from the environment.
pub fn from_env() -> Result<Box<dyn Llm>, LlmError> {
    let var = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
    let provider = var("MENO_PROVIDER").unwrap_or_else(|| {
        if var("ANTHROPIC_API_KEY").is_some() || var("OPENAI_API_KEY").is_none() { "anthropic".into() } else { "openai".into() }
    });
    match provider.as_str() {
        "anthropic" => Ok(Box::new(anthropic::Anthropic::from_env()?)),
        "openai" => Ok(Box::new(openai::OpenAiCompatible::from_env()?)),
        other => Err(LlmError::Config(format!("MENO_PROVIDER is '{other}'; expected 'anthropic' or 'openai'"))),
    }
}

/// Short, printable form of an HTTP error body.
pub(crate) fn error_text(status: u16, body: &Value) -> String {
    let msg = body["error"]["message"].as_str().map(str::to_string).unwrap_or_else(|| {
        let s = body.to_string();
        s.chars().take(300).collect()
    });
    format!("HTTP {status}: {msg}")
}
