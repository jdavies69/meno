//! The model boundary. One trait, one call shape: a system prompt, a user
//! message and a JSON Schema in, a JSON value out. Every call is stateless.

pub mod anthropic;
pub mod openai;
pub mod schema;

use serde_json::Value;
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Role {
    Primer,
    Extractor,
    Prober,
    Grader,
}

impl Role {
    pub fn name(self) -> &'static str {
        match self {
            Role::Primer => "primer",
            Role::Extractor => "extractor",
            Role::Prober => "prober",
            Role::Grader => "grader",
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
    Config(String),
    Http(String),
    Refused(String),
    Truncated,
    BadJson(String),
}

impl fmt::Display for LlmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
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
    fn complete(&self, req: &Request) -> Result<Value, LlmError>;
    fn describe(&self) -> String;
}

/// Pick a provider from the environment.
pub fn from_env() -> Result<Box<dyn Llm>, LlmError> {
    let var = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
    let provider = var("ELENCHUS_PROVIDER").unwrap_or_else(|| {
        if var("ANTHROPIC_API_KEY").is_some() || var("OPENAI_API_KEY").is_none() { "anthropic".into() } else { "openai".into() }
    });
    match provider.as_str() {
        "anthropic" => Ok(Box::new(anthropic::Anthropic::from_env()?)),
        "openai" => Ok(Box::new(openai::OpenAiCompatible::from_env()?)),
        other => Err(LlmError::Config(format!("ELENCHUS_PROVIDER is '{other}'; expected 'anthropic' or 'openai'"))),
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
