//! The engine as a native app sees it. One object, called in process: there
//! is no server and no child process, so the same library links into a macOS
//! or an iPadOS app. Every call blocks until it has an answer; the host runs
//! them off its main thread.
//!
//! Nothing is decided here. Each method asks the engine crates, and turns the
//! result into records that say what to show.

mod ahead;
mod sync;
mod views;

pub use views::*;

use ahead::Shelf;

use meno_core::evidence::{Evidence, Verdict as CoreVerdict};
use meno_core::{Kc, Ts};
use meno_engine::controller::{Attempted, Closed, Controller, Cx, SHORT_WAIT_MS, Step, StudyError, replay};
use meno_engine::course::{self, Progress};
use meno_engine::llm::anthropic::Anthropic;
use meno_engine::llm::openai::OpenAiCompatible;
use meno_engine::llm::responses::{self, OpenAiResponses};
use meno_engine::llm::{Llm, LlmError, Request, Role, MODEL_TIMEOUT};
use meno_engine::offline::{self, OfflineTutor};
use meno_engine::store::{Course, Store};
use meno_engine::{guards, ingest, record, reports, roles, video::VideoContext};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock, TryLockError};
use std::time::Duration;

uniffi::setup_scaffolding!();

// ------------------------------------------------------------------ errors

#[derive(Debug, Clone, PartialEq, uniffi::Error)]
pub enum MenoError {
    /// The model could not be reached or did not answer usably. Nothing was
    /// recorded, so the same call can be made again.
    Model { message: String },
    /// No usable model is set up.
    NotConfigured { message: String },
    Failed { message: String },
}

impl std::fmt::Display for MenoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Model { message } | Self::NotConfigured { message } | Self::Failed { message } => f.write_str(message),
        }
    }
}

impl std::error::Error for MenoError {}

impl From<LlmError> for MenoError {
    fn from(e: LlmError) -> Self {
        match e {
            LlmError::Config(message) => Self::NotConfigured { message },
            other => Self::Model { message: other.to_string() },
        }
    }
}

impl From<StudyError> for MenoError {
    fn from(e: StudyError) -> Self {
        match e {
            StudyError::Model(e) => e.into(),
            StudyError::Other(e) => e.into(),
        }
    }
}

impl From<Box<dyn std::error::Error>> for MenoError {
    fn from(e: Box<dyn std::error::Error>) -> Self {
        match e.downcast::<LlmError>() {
            Ok(llm) => (*llm).into(),
            Err(e) => Self::Failed { message: e.to_string() },
        }
    }
}

fn failed(message: &str) -> MenoError {
    MenoError::Failed { message: message.to_string() }
}

// ------------------------------------------------------------------ config

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum Provider {
    Anthropic,
    OpenAiCompatible,
    /// No model: fixed questions and word-matching grades, for the sample course.
    Offline,
    OpenAi,
    ChatGpt,
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct ModelConfig {
    pub provider: Provider,
    /// Held in memory only; the engine never writes it anywhere.
    pub api_key: Option<String>,
    pub model: Option<String>,
    pub base_url: Option<String>,
    /// Let a refused request fall back to another model (Anthropic only).
    pub refusal_fallback: bool,
    pub reasoning_effort: Option<String>,
    pub service_tier: Option<String>,
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct EngineConfig {
    /// `None` keeps everything in a temporary database that is deleted when
    /// the engine is dropped.
    pub db_path: Option<String>,
    pub model: ModelConfig,
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct ModelStatus {
    pub ready: bool,
    /// The provider and model in use, for display.
    pub description: String,
    /// Why not, when it is not ready.
    pub problem: Option<String>,
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct NoteQuestion {
    pub excerpt: String,
    pub question: String,
    pub answer: String,
}

impl From<NoteQuestion> for offline::cards::Card {
    fn from(row: NoteQuestion) -> Self {
        Self { excerpt: row.excerpt, question: row.question, answer: row.answer }
    }
}

#[uniffi::export]
pub fn suggest_questions(text: String) -> Result<Vec<NoteQuestion>, MenoError> {
    if text.len() > 100_000 { return Err(failed("Split the notes into smaller sections for question review.")); }
    let rows = offline::cards::suggest(&text);
    if rows.len() > offline::cards::LIMIT { return Err(failed("Review up to 48 passages at once. Split the notes and try again.")); }
    Ok(rows.into_iter().map(|c| NoteQuestion { excerpt: c.excerpt, question: c.question, answer: c.answer }).collect())
}

#[uniffi::export]
pub fn question_issues(rows: Vec<NoteQuestion>) -> Vec<String> {
    if rows.len() > offline::cards::LIMIT { return vec!["Split into smaller sections.".into(); rows.len()]; }
    offline::cards::issues(&rows.into_iter().map(Into::into).collect::<Vec<_>>())
}

#[derive(Clone, Debug, PartialEq, uniffi::Enum)]
pub enum CourseSource {
    Reviewed { origin: String, rows: Vec<NoteQuestion> },
    Url { url: String },
    File { path: String },
    /// Text supplied directly: pasted notes or extracted document text.
    Text { title: Option<String>, origin: String, text: String },
    /// No source: a model writes one, and the course is marked as such.
    Topic { topic: String },
}

impl CourseSource {
    fn into_engine(self) -> Result<ingest::Source, MenoError> {
        Ok(match self {
            CourseSource::Reviewed { .. } => return Err(failed("Create a separate course for reviewed questions.")),
            CourseSource::Url { url } => ingest::Source::Url(url.trim().to_string()),
            CourseSource::File { path } => ingest::Source::File(path),
            CourseSource::Text { title, origin, text } => ingest::Source::Text {
                title: title.map(|t| t.trim().to_string()).filter(|t| !t.is_empty()),
                origin: origin.trim().to_string(),
                text,
            },
            CourseSource::Topic { topic } => ingest::Source::Topic(topic.trim().to_string()),
        })
    }
}

#[derive(Clone, Debug, PartialEq, uniffi::Enum)]
pub enum IngestProgress {
    Fetching { url: String },
    Reading { path: String },
    WritingSource { model: String },
    Chunked { chars: u32, chunks: u32 },
    /// Attempt `attempt` of `of` at part `part` of `parts`: a long source is
    /// read a part at a time. `rejected` is how many faults the previous
    /// attempt was turned down for.
    Extracting { part: u32, parts: u32, attempt: u32, of: u32, rejected: u32, model: String },
    Verified { components: u32, links: u32 },
}

impl From<Progress> for IngestProgress {
    fn from(p: Progress) -> Self {
        match p {
            Progress::Fetching { url } => Self::Fetching { url },
            Progress::Reading { path } => Self::Reading { path },
            Progress::WritingSource { model } => Self::WritingSource { model },
            Progress::Chunked { chars, chunks } => Self::Chunked { chars: chars as u32, chunks: chunks as u32 },
            Progress::Extracting { part, parts, attempt, of, rejected, model } => {
                Self::Extracting { part: part as u32, parts: parts as u32, attempt: attempt as u32, of: of as u32, rejected: rejected as u32, model }
            }
            Progress::Verified { components, links } => Self::Verified { components: components as u32, links: links as u32 },
        }
    }
}

/// A course that has been put away: out of the lists, with its content and
/// history kept.
#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct ArchivedCourse {
    pub id: i64,
    pub title: String,
    pub origin: String,
}

/// Told what is happening while a course is built. Called on the thread that
/// called `course_create` or `course_build`.
#[uniffi::export(with_foreign)]
pub trait IngestListener: Send + Sync {
    fn progress(&self, event: IngestProgress);
}

// ------------------------------------------------------------------- model

type SharedLlm = Arc<dyn Llm + Send + Sync>;

/// Stands in until a model is set up, and says what is missing when asked.
struct Unconfigured(String);

impl Llm for Unconfigured {
    fn complete(&self, _: &Request) -> Result<serde_json::Value, LlmError> {
        Err(LlmError::Config(self.0.clone()))
    }

    fn describe(&self) -> String {
        "no model".into()
    }
}

fn build_model(config: &ModelConfig) -> (SharedLlm, ModelStatus) {
    build_model_with_timeout(config, MODEL_TIMEOUT)
}

fn build_model_with_timeout(config: &ModelConfig, timeout: Duration) -> (SharedLlm, ModelStatus) {
    let given = |v: &Option<String>| v.as_deref().map(str::trim).filter(|v| !v.is_empty()).map(str::to_string);
    let (key, model, base) = (given(&config.api_key), given(&config.model), given(&config.base_url));
    let built: Result<SharedLlm, String> = match config.provider {
        Provider::Offline => Ok(Arc::new(OfflineTutor::new())),
        Provider::Anthropic => match key {
            Some(key) => Ok(Arc::new(Anthropic::with_timeout(&key, model.as_deref(), config.refusal_fallback, base.as_deref(), timeout))),
            None => Err("Add an Anthropic API key in Settings to ask and grade questions.".into()),
        },
        Provider::OpenAiCompatible => match OpenAiCompatible::with_timeout(base.as_deref(), key.as_deref(), model.as_deref(), timeout) {
            Ok(llm) => Ok(Arc::new(llm)),
            Err(LlmError::Config(e)) => Err(e),
            Err(e) => Err(e.to_string()),
        },
        Provider::OpenAi | Provider::ChatGpt => {
            let chatgpt_plan = config.provider == Provider::ChatGpt;
            match key {
                Some(key) => {
                    let options = responses::Options {
                        speed: responses::Speed::from_setting(config.service_tier.as_deref()),
                        reasoning: given(&config.reasoning_effort),
                    };
                    Ok(Arc::new(OpenAiResponses::new(&key, model.as_deref(), chatgpt_plan, options, timeout)))
                }
                None if chatgpt_plan => Err("Continue with ChatGPT in Settings to connect your account.".into()),
                None => Err("Add an OpenAI API key in Settings to ask and grade questions.".into()),
            }
        }
    };
    match built {
        Ok(llm) => {
            let status = ModelStatus { ready: true, description: llm.describe(), problem: None };
            (llm, status)
        }
        Err(problem) => (Arc::new(Unconfigured(problem.clone())), ModelStatus { ready: false, description: "No model".into(), problem: Some(problem) }),
    }
}

// ----------------------------------------------------------------- session

/// One sitting on one course. It has its own database connection, so a slow
/// model call here never holds up a read elsewhere.
struct Session {
    store: Store,
    /// Shared with the threads that write questions ahead of time.
    course: Arc<Course>,
    ctl: Controller,
    /// What is on screen and not yet dealt with: an unanswered question or an
    /// unacknowledged reveal. Asking for the next step again returns it.
    current: Option<StudyStep>,
    /// The waiting question.
    question: Option<(Kc, String)>,
    /// Exchanges so far in the open episode, and the rubric points they showed.
    turns: Vec<Turn>,
    turns_kc: Option<Kc>,
    shown: Vec<usize>,
    last_misconception: Option<(Kc, u16)>,
    outcomes: Vec<bool>,
    /// The exchanges of the episode that has just closed, kept while one of
    /// its answers can still be marked a second time.
    closed_turns: Option<Vec<Turn>>,
    /// Something has been shown in this sitting.
    begun: bool,
    /// The clock as it was last read for this session.
    seen: Ts,
}

impl Session {
    fn open(store: Store, course: Course, shelf: Arc<Shelf>) -> Result<Self, MenoError> {
        let mut ctl = Controller::open(&store, &course)?;
        ctl.ahead = Some(shelf);
        let mut s = Self { store, course: Arc::new(course), ctl, current: None, question: None, turns: Vec::new(), turns_kc: None, shown: Vec::new(), last_misconception: None, outcomes: Vec::new(), closed_turns: None, begun: false, seen: 0 };
        s.recover_turns()?;
        Ok(s)
    }

    /// An episode left open by an earlier run: read its exchanges back from
    /// the transcript, so a follow-up question still shows what it follows.
    fn recover_turns(&mut self) -> Result<(), MenoError> {
        let Some(ep) = self.ctl.state.episode.as_ref().filter(|ep| !ep.placement) else { return Ok(()) };
        let answered = ep.attempts.len() + usize::from(ep.gave_up);
        if answered == 0 {
            return Ok(());
        }
        let points = self.course.content.kcs[ep.kc].rubric.len() as u32;
        let rating = &self.ctl.engine.cfg.rating;
        for (question, answer, grade) in self.store.recent_exchanges(self.course.id, ep.kc, answered)? {
            let log: Option<serde_json::Value> = grade.as_deref().and_then(|g| serde_json::from_str(g).ok());
            let (verdict, hits, score) = match &log {
                Some(log) => {
                    let hits: Vec<usize> = serde_json::from_value(log["hits"].clone()).unwrap_or_default();
                    let verdict = serde_json::from_value::<Evidence>(log["evidence"].clone()).map_or(CoreVerdict::Vague, |e| e.verdict(rating));
                    let score = serde_json::from_value(log["score"].clone()).unwrap_or(guards::QuestionScore { hits: hits.len(), points: points as usize });
                    (Verdict::from(verdict), hits, score)
                }
                None => (Verdict::GaveUp, Vec::new(), guards::QuestionScore { hits: 0, points: points as usize }),
            };
            self.turns.push(Turn { question, answer, verdict, hits: score.hits as u32, points: score.points as u32 });
            self.shown.extend(hits);
        }
        self.turns_kc = Some(ep.kc);
        Ok(())
    }

    fn scene(&self, now: Ts) -> Scene<'_> {
        Scene { course: &self.course, engine: &self.ctl.engine, state: &self.ctl.state, now }
    }

    fn clear_episode(&mut self) {
        self.turns.clear();
        self.shown.clear();
        self.turns_kc = None;
        self.last_misconception = None;
    }

    /// An episode dropped because the learner moved on still counts towards
    /// this sitting, unless it was left over from an earlier one.
    fn note(&mut self, abandoned: Option<Closed>) {
        if let Some(c) = abandoned.filter(|c| c.record.purpose != meno_core::Purpose::Placement) {
            if self.begun {
                self.outcomes.push(c.record.recalled);
            }
            self.clear_episode();
        }
        self.begun = true;
    }
}

// ------------------------------------------------------------------ engine

#[derive(uniffi::Object)]
pub struct Engine {
    path: PathBuf,
    /// The database was made for this engine alone and goes with it.
    temporary: bool,
    /// For short reads and writes. Never held across a model call.
    store: Mutex<Store>,
    llm: RwLock<(SharedLlm, ModelStatus)>,
    /// Questions being written, or written and not yet asked.
    shelf: Arc<Shelf>,
    active: Mutex<Option<i64>>,
    /// Held for the length of a study call, model call included. When both
    /// are needed, this is taken before `store`.
    study: Mutex<Option<Session>>,
    /// The learner wants answers to choose from. Kept here as well as in the
    /// session, so it can be set while a study call is running.
    choices: AtomicBool,
    /// Goes up when a course build starts and when one is called off. A
    /// build that finds a number other than its own has been cancelled.
    building: AtomicU64,
    clock: Box<dyn Fn() -> Ts + Send + Sync>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    // A panic elsewhere must not make every later call panic too.
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Engine {
    fn submit_waiting(&self, s: &mut Session, answer: String, confidence: Option<u8>, latency_ms: u32) -> Result<SubmitResult, MenoError> {
        let (kc, question) = Self::waiting(s)?;
        let graded = self.drive(s, |ctl, cx| ctl.answer(cx, &answer, confidence, latency_ms))?;
        Ok(self.marked(s, kc, question, answer, graded))
    }

    fn choose_waiting(&self, s: &mut Session, option: u32, confidence: Option<u8>, latency_ms: u32) -> Result<SubmitResult, MenoError> {
        let (kc, question) = Self::waiting(s)?;
        let offered = match &s.current {
            Some(StudyStep::Probe { probe } | StudyStep::Placement { probe, .. }) => probe.options.as_slice(),
            _ => &[],
        };
        let picked = offered.get(option as usize).cloned().ok_or_else(|| failed("That is not one of the answers to choose from."))?;
        let graded = self.drive(s, |ctl, cx| ctl.choose(cx, option as usize, confidence, latency_ms))?;
        Ok(self.marked(s, kc, question, picked, graded))
    }

    fn give_up_waiting(&self, s: &mut Session, latency_ms: u32) -> Result<SubmitResult, MenoError> {
        let (kc, question) = Self::waiting(s)?;
        let conceded = self.drive(s, |ctl, cx| ctl.give_up(cx, latency_ms))?;
        s.current = None;
        s.question = None;
        let points = s.course.content.kcs[kc].rubric.len() as u32;
        s.turns.push(Turn { question, answer: String::new(), verdict: Verdict::GaveUp, hits: 0, points });
        let result = self.settle(s, conceded.placement, conceded.placement_finished, conceded.closed, None, conceded.worked);
        self.look_ahead(s);
        Ok(result)
    }

    pub fn with_clock(config: EngineConfig, clock: Box<dyn Fn() -> Ts + Send + Sync>) -> Result<Arc<Self>, MenoError> {
        let (path, temporary) = match config.db_path.as_deref().map(str::trim).filter(|p| !p.is_empty()) {
            Some(p) => (PathBuf::from(p), false),
            None => {
                // Unique among engines in this process, and among processes.
                static OPENED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
                let n = OPENED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                (std::env::temp_dir().join(format!("meno-{}-{}-{n}.db", std::process::id(), meno_engine::now())), true)
            }
        };
        let store = Store::open(&path).map_err(|e| MenoError::Failed { message: format!("could not open the database at {}: {e}", path.display()) })?;
        let active = store.latest_course()?;
        Ok(Arc::new(Self {
            path,
            temporary,
            store: Mutex::new(store),
            llm: RwLock::new(build_model(&config.model)),
            shelf: Arc::default(),
            active: Mutex::new(active),
            study: Mutex::new(None),
            choices: AtomicBool::new(false),
            building: AtomicU64::new(0),
            clock,
        }))
    }

    fn model(&self) -> SharedLlm {
        self.llm.read().unwrap_or_else(|e| e.into_inner()).0.clone()
    }

    /// Keep the optional argument for binding compatibility. Never infer a
    /// video provider, credential or model from the running study session.
    fn video_model(config: Option<ModelConfig>) -> Result<OpenAiResponses, MenoError> {
        let Some(ModelConfig { provider: Provider::ChatGpt, api_key: Some(token), model: Some(name), base_url: None, .. }) = config else {
            return Err(LlmError::video_config().into());
        };
        Ok(OpenAiResponses::for_video(&token, &name)?)
    }

    fn active_id(&self) -> Result<i64, MenoError> {
        (*lock(&self.active)).ok_or_else(|| failed("There is no course yet. Add one to begin."))
    }

    fn summarise(&self, store: &Store, id: i64, active: Option<i64>) -> Result<CourseSummary, MenoError> {
        let course = store.load_course(id)?;
        let (engine, state, records) = replay(store, &course)?;
        let scene = Scene { course: &course, engine: &engine, state: &state, now: (self.clock)() };
        Ok(scene.summary(active == Some(id), !records.is_empty()))
    }

    /// The session for the active course, opened if there is none.
    fn session<'a>(&self, slot: &'a mut Option<Session>) -> Result<&'a mut Session, MenoError> {
        let id = self.active_id()?;
        if slot.as_ref().is_none_or(|s| s.course.id != id) {
            let store = Store::open(&self.path)?;
            let course = store.load_course(id)?;
            *slot = Some(Session::open(store, course, self.shelf.clone())?);
        }
        let s = slot.as_mut().expect("just set");
        s.ctl.ensure_current(&s.store, id)?;
        s.ctl.choices = self.choices.load(Ordering::Relaxed);
        Ok(s)
    }

    /// Take a course out of use, by archiving or deleting it, and leave the
    /// engine pointing at one that is still there.
    fn retire(&self, id: i64, change: impl FnOnce(&mut Store, Ts) -> meno_engine::Res<()>) -> Result<(), MenoError> {
        // Taken first, so no study call is part-way through the course.
        let mut study = lock(&self.study);
        let mut store = lock(&self.store);
        // The sitting has a connection of its own to the same file.
        if study.as_ref().is_some_and(|s| s.course.id == id) {
            *study = None;
        }
        change(&mut store, (self.clock)())?;
        let mut active = lock(&self.active);
        if *active == Some(id) {
            *active = store.latest_course()?;
            // Questions written ahead were for the course that has gone.
            self.shelf.clear();
        }
        Ok(())
    }

    /// Run one controller call with the model and the clock.
    fn drive<T>(&self, s: &mut Session, f: impl FnOnce(&mut Controller, &mut Cx) -> Result<T, StudyError>) -> Result<T, MenoError> {
        let llm = self.model();
        let mut clock = || (self.clock)();
        let mut cx = Cx { store: &s.store, course: &s.course, llm: &*llm, clock: &mut clock };
        Ok(f(&mut s.ctl, &mut cx)?)
    }

    /// Start writing whatever will be asked next, so that it is ready when
    /// it is wanted. Nothing depends on this having worked.
    fn look_ahead(&self, s: &Session) {
        if let Ok(plans) = s.ctl.foresee(&s.store, &s.course, s.seen) {
            self.shelf.write(&self.model(), &s.course, plans);
        }
    }

    /// Turn what the controller did into what to show, and remember it.
    fn present(&self, s: &mut Session, step: Step) -> StudyStep {
        let now = (self.clock)();
        s.seen = now;
        match step {
            Step::Idle { now: at, until } => {
                let scene = s.scene(at);
                StudyStep::Idle {
                    idle: IdleView {
                        now_ms: at,
                        until_ms: until,
                        short_wait: until.is_some_and(|u| u - at <= SHORT_WAIT_MS),
                        summary: scene.session(&s.ctl.summary, &s.outcomes),
                        progress: scene.progress(&s.outcomes),
                    },
                }
            }
            Step::Tell { kc, abandoned } => {
                s.note(abandoned);
                if s.turns_kc != Some(kc) {
                    s.clear_episode();
                    s.turns_kc = Some(kc);
                }
                let gave_up = s.ctl.state.episode.as_ref().is_some_and(|ep| ep.gave_up);
                let reason = match (gave_up, s.turns.is_empty()) {
                    (true, _) => TellReason::GaveUp,
                    (false, true) => TellReason::Introduction,
                    (false, false) => TellReason::Missed,
                };
                let scene = s.scene(now);
                let content = &s.course.content.kcs[kc];
                let tell = TellView {
                    kc: scene.brief(kc),
                    reason,
                    source: passages(content, &s.course),
                    rubric: content.rubric.iter().map(|r| r.point.clone()).collect(),
                    triggered: s.last_misconception.filter(|m| m.0 == kc).and_then(|m| scene.misconception(kc, m.1)),
                    watch_for: scene.shown_misconceptions(kc),
                    turns: s.turns.clone(),
                    progress: scene.progress(&s.outcomes),
                };
                s.question = None;
                s.current = Some(StudyStep::Tell { tell });
                s.current.clone().expect("just set")
            }
            Step::Probe(asked) => {
                s.note(asked.abandoned);
                if s.turns_kc != Some(asked.kc) || (asked.depth == 0 && !asked.after_reveal) || asked.placement {
                    s.clear_episode();
                    s.turns_kc = Some(asked.kc);
                }
                let cfg = &s.ctl.engine.cfg;
                let intro = s.ctl.state.episode.as_ref().is_some_and(|ep| ep.intro);
                let scene = s.scene(now);
                let probe = ProbeView {
                    kc: scene.brief(asked.kc),
                    purpose: asked.purpose.into(),
                    kind: asked.probe.into(),
                    depth: asked.depth,
                    max_depth: if s.ctl.state.exam { 1 } else if intro { cfg.max_narrow_intro } else { cfg.max_narrow },
                    retest: asked.after_reveal,
                    question: asked.question.clone(),
                    options: asked.options.clone(),
                    template: asked.fallback,
                    turns: s.turns.clone(),
                    progress: scene.progress(&s.outcomes),
                };
                let step = if asked.placement {
                    let answered = s.ctl.state.diag.as_ref().map_or(0, |d| d.asked());
                    StudyStep::Placement { probe, number: answered + 1, limit: cfg.diag.max_questions }
                } else {
                    StudyStep::Probe { probe }
                };
                s.question = Some((asked.kc, asked.question));
                s.current = Some(step.clone());
                step
            }
        }
    }

    fn advance(&self, s: &mut Session) -> Result<StudyStep, MenoError> {
        let step = self.drive(s, |ctl, cx| ctl.next(cx))?;
        Ok(self.present(s, step))
    }

    /// After an answer has been marked: keep it for the page, and go on.
    fn marked(&self, s: &mut Session, kc: Kc, question: String, answer: String, graded: Attempted) -> SubmitResult {
        s.current = None;
        s.question = None;
        let (hits, points) = (graded.score.hits as u32, graded.score.points as u32);
        s.turns.push(Turn { question, answer, verdict: graded.verdict.into(), hits, points });
        s.shown.extend(graded.hits.iter().copied());
        s.last_misconception = graded.misconception.map(|m| (kc, m));
        // Placement gives no feedback.
        let attempt = (!graded.placement).then(|| AttemptView { correction: (s.ctl.state.exam && graded.verdict != meno_core::evidence::Verdict::Pass)
            .then(|| s.course.content.kcs[kc].statement.clone()), verdict: graded.verdict.into(), hits, points });
        let result = self.settle(s, graded.placement, graded.placement_finished, graded.closed, attempt, graded.worked);
        self.look_ahead(s);
        result
    }

    /// After an answer or a concession: show the closed episode, or go on.
    fn settle(&self, s: &mut Session, placement: bool, finished: bool, closed: Option<Closed>, attempt: Option<AttemptView>, worked: Option<guards::Worked>) -> SubmitResult {
        // Of what is in the plan: the rest was not being placed.
        let placement_result = finished.then(|| PlacementResult {
            known: s.ctl.state.kcs.iter().filter(|k| k.inferred && !k.aside).count() as u32,
            components: s.ctl.state.kcs.iter().filter(|k| !k.aside).count() as u32,
        });
        let outcome = match closed {
            Some(c) if !placement => {
                s.outcomes.push(c.record.recalled);
                s.seen = (self.clock)();
                let mut episode = s.scene(s.seen).closed(&c, &s.shown, &s.turns, &s.outcomes);
                episode.can_dispute = s.ctl.can_dispute();
                s.closed_turns = episode.can_dispute.then(|| s.turns.clone());
                s.clear_episode();
                SubmitOutcome::Closed { episode }
            }
            _ => {
                if placement {
                    s.clear_episode();
                }
                match self.advance(s) {
                    Ok(step) => SubmitOutcome::Next { step },
                    Err(e) => SubmitOutcome::NextFailed { message: e.to_string() },
                }
            }
        };
        let worked = worked.map(|w| WorkedView { steps: w.steps, result: w.result });
        SubmitResult { attempt, worked, placement: placement_result, outcome }
    }

    fn waiting(s: &Session) -> Result<(Kc, String), MenoError> {
        s.question.clone().ok_or_else(|| failed("No question is waiting for an answer."))
    }
}

#[uniffi::export]
impl Engine {
    /// Open the database, creating it if need be.
    #[uniffi::constructor]
    pub fn open(config: EngineConfig) -> Result<Arc<Self>, MenoError> {
        Self::with_clock(config, Box::new(meno_engine::now))
    }

    pub fn database_path(&self) -> String {
        self.path.to_string_lossy().into_owned()
    }

    /// The database is temporary and goes when the engine does.
    pub fn is_temporary(&self) -> bool {
        self.temporary
    }

    // ---- model

    /// Use this model from now on. A missing key is not an error here: the
    /// status says what is missing, and calls that need the model fail with it.
    pub fn set_model(&self, config: ModelConfig) -> ModelStatus {
        let built = build_model(&config);
        let status = built.1.clone();
        *self.llm.write().unwrap_or_else(|e| e.into_inner()) = built;
        // What the last model wrote, or was writing, is not asked from here on.
        self.shelf.clear();
        status
    }

    /// Ask questions with answers to choose from, or go back to written
    /// answers. It applies from the next question: one already waiting stays
    /// as it was asked.
    pub fn set_multiple_choice(&self, on: bool) {
        self.choices.store(on, Ordering::Relaxed);
        // A study call in progress picks this up when the next one starts.
        let mut study = match self.study.try_lock() {
            Ok(study) => study,
            Err(TryLockError::Poisoned(e)) => e.into_inner(),
            Err(TryLockError::WouldBlock) => return,
        };
        if let Some(s) = study.as_mut() {
            s.ctl.choices = on;
            // The questions written ahead were written the other way.
            self.look_ahead(s);
        }
    }

    pub fn model_status(&self) -> ModelStatus {
        let model = self.llm.read().unwrap_or_else(|e| e.into_inner());
        let mut status = model.1.clone();
        if status.ready {
            status.description = model.0.describe();
        }
        status
    }

    // ---- courses

    pub fn course_list(&self) -> Result<Vec<CourseSummary>, MenoError> {
        let active = *lock(&self.active);
        let store = lock(&self.store);
        store.course_ids()?.into_iter().map(|id| self.summarise(&store, id, active)).collect()
    }

    /// Every concept the learner has shown they understand, across all their
    /// courses, archived ones included: tested directly and held at the level
    /// its course counts as mastered. Strongest first. Nothing is stored for
    /// it; it is read from each course's history.
    pub fn record_understood(&self) -> Result<Vec<UnderstoodView>, MenoError> {
        let store = lock(&self.store);
        Ok(record::understood(&store, (self.clock)())?.into_iter().map(Into::into).collect())
    }

    /// The parts a topic should be split into, when it names more than one
    /// short course can teach: a whole exam or subject. Empty when one course
    /// will do, which a request for a single idea gets without the model
    /// being asked. Each part's `topic` can be given to `course_create`.
    pub fn topic_modules(&self, topic: String) -> Result<Vec<TopicModule>, MenoError> {
        let modules = roles::scope(&*self.model(), &topic)?;
        Ok(modules.into_iter().map(|m| TopicModule { title: m.title, covers: m.covers, topic: m.topic }).collect())
    }

    /// Build a course from a source and make it the active one. This takes as
    /// long as the model takes; `listener` hears each stage as it starts.
    pub fn course_create(&self, source: CourseSource, listener: Arc<dyn IngestListener>) -> Result<CourseSummary, MenoError> {
        let built = self.course_build(source, listener)?;
        self.course_select(built.id)
    }

    /// Build a course from a source without leaving the one being studied:
    /// the new course becomes the active one only if there was none. Study
    /// calls go on as usual while this runs. One build runs at a time;
    /// starting another calls off the one before.
    pub fn course_build(&self, source: CourseSource, listener: Arc<dyn IngestListener>) -> Result<CourseSummary, MenoError> {
        let mine = self.building.fetch_add(1, Ordering::SeqCst) + 1;
        let cancelled = || self.building.load(Ordering::SeqCst) != mine;
        let llm = self.model();
        // The database is not touched until the content has passed every check.
        let content = match source {
            CourseSource::Reviewed { origin, rows } => {
                if !llm.offline_notes() { return Err(failed("Switch to offline notes and review again.")); }
                let content = offline::cards::build(rows.into_iter().map(Into::into).collect(), origin)?;
                listener.progress(IngestProgress::Verified { components: content.kcs.len() as u32, links: 0 });
                content
            }
            other => course::build_unless(&*llm, &other.into_engine()?, &mut |p| listener.progress(p.into()), &cancelled)?,
        };
        // What the learner already understands in their other courses, matched
        // to this one before it is stored. The model is asked only if there is
        // something to match against, and without the database held. A match
        // that cannot be made leaves the course starting from nothing.
        let known = record::understood(&lock(&self.store), (self.clock)()).unwrap_or_default();
        let carried = if cancelled() { Vec::new() } else { record::matches(&*llm, &content, &known).unwrap_or_default() };
        let mut store = lock(&self.store);
        // Asked again with the database in hand: after this the course exists.
        if cancelled() {
            return Err(MenoError::Failed { message: course::Cancelled.to_string() });
        }
        let id = course::save(&mut store, &content, (self.clock)())?;
        record::carry(&store, id, &carried, (self.clock)())?;
        let mut active = lock(&self.active);
        let active = *active.get_or_insert(id);
        self.summarise(&store, id, Some(active))
    }

    /// Add to a course that exists, without leaving the one being studied.
    /// Material that teaches is read as a source; a direction in the
    /// learner's own words (a `Topic`) or an outline of what to cover has the
    /// model write what the course is missing. The course keeps every
    /// component it had, and the learner's history with them. Shares the one
    /// build slot with `course_build`, and is called off the same way.
    pub fn course_extend(&self, id: i64, source: CourseSource, listener: Arc<dyn IngestListener>) -> Result<CourseSummary, MenoError> {
        let source = source.into_engine()?;
        let mine = self.building.fetch_add(1, Ordering::SeqCst) + 1;
        let cancelled = || self.building.load(Ordering::SeqCst) != mine;
        let llm = self.model();
        let base = {
            let store = lock(&self.store);
            if store.is_archived(id)? {
                return Err(failed("That course is archived. Restore it to add to it."));
            }
            store.load_course(id)?.content
        };
        let grown = course::extend_unless(&*llm, &base, &source, &mut |p| listener.progress(p.into()), &cancelled)?;
        // Taken first, so no study call is part-way through the course.
        let mut study = lock(&self.study);
        let mut store = lock(&self.store);
        if cancelled() {
            return Err(MenoError::Failed { message: course::Cancelled.to_string() });
        }
        let grew = course::save_extension(&mut store, id, &base, &grown, (self.clock)())?;
        if let Some(s) = study.as_mut().filter(|s| s.course.id == id) {
            let course = store.load_course(id)?;
            // A sitting keeps its place and its waiting question. One in
            // placement is opened again, since placement ends when a course grows.
            if s.ctl.grown(&course, &grew).is_ok() {
                s.course = Arc::new(course);
            } else {
                *study = None;
            }
        }
        self.summarise(&store, id, *lock(&self.active))
    }

    /// Change which of a course's components are being studied: the ones in
    /// `aside` are set aside, and every other one is in the plan. Nothing is
    /// asked about a component that is set aside and it is not counted, but
    /// what was learned about it is kept, and it comes back by leaving it out
    /// of a later call. At least one component has to stay in the plan. An
    /// open sitting keeps its place, unless its waiting question was about a
    /// component that has left the plan.
    pub fn course_plan(&self, id: i64, aside: Vec<u32>) -> Result<CourseSummary, MenoError> {
        let aside: Vec<Kc> = aside.into_iter().map(|k| k as Kc).collect();
        // Taken first, so no study call is part-way through the course.
        let mut study = lock(&self.study);
        if let Some(s) = study.as_mut().filter(|s| s.course.id == id) {
            let abandoned = self.drive(s, |ctl, cx| Ok(ctl.replan(cx, &aside)?))?;
            let on_screen = s.question.as_ref().is_some_and(|q| aside.contains(&q.0)) || s.turns_kc.is_some_and(|k| aside.contains(&k));
            // An answered question that was dropped still counts towards this sitting.
            if let Some(c) = abandoned.as_ref().filter(|c| s.begun && c.record.purpose != meno_core::Purpose::Placement) {
                s.outcomes.push(c.record.recalled);
            }
            if abandoned.is_some() || on_screen {
                s.clear_episode();
                s.current = None;
                s.question = None;
                s.closed_turns = None;
            }
            // Questions written ahead may be about what has left the plan.
            self.shelf.clear();
            self.look_ahead(s);
            return self.summarise(&lock(&self.store), id, *lock(&self.active));
        }
        let store = lock(&self.store);
        if store.is_archived(id)? {
            return Err(failed("That course is archived. Restore it to change what is in it."));
        }
        let course = store.load_course(id)?;
        let mut ctl = Controller::open(&store, &course)?;
        let llm = self.model();
        let mut clock = || (self.clock)();
        ctl.replan(&mut Cx { store: &store, course: &course, llm: &*llm, clock: &mut clock }, &aside)?;
        self.summarise(&store, id, *lock(&self.active))
    }

    /// A goal change ends the pending episode and invalidates prefetched questions.
    pub fn course_goal(&self, id: i64, exam: bool) -> Result<CourseSummary, MenoError> {
        let mut study = lock(&self.study);
        let store = lock(&self.store);
        if store.is_archived(id)? { return Err(failed("Restore this course first.")); }
        let course = store.load_course(id)?;
        let mut ctl = Controller::open(&store, &course)?;
        if exam && course.content.kcs.iter().any(|kc| kc.kind == offline::cards::KIND) {
            return Err(failed("Your written questions use deeper understanding. Exam readiness requires fresh multiple-choice questions."));
        }
        if ctl.state.exam != exam {
            let llm = self.model();
            let mut clock = || (self.clock)();
            ctl.set_goal(&mut Cx { store: &store, course: &course, llm: &*llm, clock: &mut clock }, exam)?;
            if study.as_ref().is_some_and(|s| s.course.id == id) {
                *study = None;
                self.shelf.clear();
            }
        }
        self.summarise(&store, id, *lock(&self.active))
    }

    /// Sort the components of a course that have no area into areas, which
    /// asks the model once. A course whose components all have one is left
    /// as it is, and the model is not asked. Study calls go on while this runs.
    pub fn course_sort_areas(&self, id: i64) -> Result<CourseSummary, MenoError> {
        let content = lock(&self.store).load_course(id)?.content;
        if let Some(areas) = course::sort_into_areas(&*self.model(), &content)? {
            let mut study = lock(&self.study);
            let mut store = lock(&self.store);
            store.set_areas(id, &areas)?;
            // An open sitting holds the course as it was loaded.
            if let Some(s) = study.as_mut().filter(|s| s.course.id == id) {
                let course = store.load_course(id)?;
                s.course = Arc::new(Course { id, content: course.content, cfg: s.course.cfg.clone(), params: s.course.params.clone() });
            }
        }
        self.summarise(&lock(&self.store), id, *lock(&self.active))
    }

    /// Call off the course being built, if one is. Its `course_build` call
    /// fails at its next step, and no course is stored. A request already
    /// with the model cannot be recalled; its answer is dropped.
    pub fn course_build_cancel(&self) {
        self.building.fetch_add(1, Ordering::SeqCst);
    }

    /// Give a course another name.
    pub fn course_rename(&self, id: i64, title: String) -> Result<CourseSummary, MenoError> {
        let mut study = lock(&self.study);
        let store = lock(&self.store);
        store.rename_course(id, &title)?;
        // An open sitting holds the course as it was loaded, old name
        // included. It keeps its place, waiting question and all.
        if let Some(s) = study.as_mut().filter(|s| s.course.id == id) {
            let mut content = s.course.content.clone();
            content.title = store.load_course(id)?.content.title;
            s.course = Arc::new(Course { id, content, cfg: s.course.cfg.clone(), params: s.course.params.clone() });
        }
        self.summarise(&store, id, *lock(&self.active))
    }

    /// The courses that have been put away, oldest first.
    pub fn course_archived(&self) -> Result<Vec<ArchivedCourse>, MenoError> {
        let rows = lock(&self.store).archived_courses()?;
        Ok(rows.into_iter().map(|(id, title, origin)| ArchivedCourse { id, title, origin }).collect())
    }

    /// Put a course away. It leaves the lists and keeps everything: its
    /// content, its event log and where every component stands. If it was the
    /// active course, the newest remaining one takes its place.
    pub fn course_archive(&self, id: i64) -> Result<(), MenoError> {
        self.retire(id, |store, now| store.set_archived(id, true, now))
    }

    /// Bring an archived course back into the lists, as it was left.
    pub fn course_restore(&self, id: i64) -> Result<CourseSummary, MenoError> {
        let store = lock(&self.store);
        store.set_archived(id, false, (self.clock)())?;
        let mut active = lock(&self.active);
        let active = *active.get_or_insert(id);
        self.summarise(&store, id, Some(active))
    }

    /// Remove a course for good: its content, its questions and answers, and
    /// its event log. This cannot be undone. If it was the active course, the
    /// newest remaining one takes its place.
    pub fn course_delete(&self, id: i64) -> Result<(), MenoError> {
        self.retire(id, |store, _| store.delete_course(id))
    }

    /// Add the built-in sample course, which the offline model can teach.
    /// With `history`, it comes with a few days of study already behind it.
    pub fn course_add_sample(&self, history: bool) -> Result<CourseSummary, MenoError> {
        let now = (self.clock)();
        let id = {
            let mut store = lock(&self.store);
            let id = course::save(&mut store, &offline::sample_course(), now)?;
            if history {
                let course = store.load_course(id)?;
                offline::study_history(&store, &course, now)?;
            }
            id
        };
        self.course_select(id)
    }

    pub fn course_select(&self, id: i64) -> Result<CourseSummary, MenoError> {
        let mut study = lock(&self.study);
        let store = lock(&self.store);
        if store.is_archived(id)? {
            return Err(failed("That course is archived. Restore it to study it."));
        }
        let summary = self.summarise(&store, id, Some(id))?;
        if study.as_ref().is_some_and(|s| s.course.id != id || s.ctl.ensure_current(&s.store, id).is_err()) {
            *study = None;
        }
        *lock(&self.active) = Some(id);
        Ok(summary)
    }

    // ---- study

    /// What to show now. Until the learner deals with a question or a reveal,
    /// asking again returns the same one.
    pub fn study_next(&self) -> Result<StudyStep, MenoError> {
        let mut study = lock(&self.study);
        let s = self.session(&mut study)?;
        let step = match &s.current {
            Some(step) => step.clone(),
            None => self.advance(s)?,
        };
        self.look_ahead(s);
        Ok(step)
    }

    /// Compare the entire displayed step (including ordered choices) under the
    /// same session lock as grading. A missing answer and option means give up.
    pub fn study_checked(&self, course: i64, displayed: StudyStep, answer: Option<String>, option: Option<u32>,
                         confidence: Option<u8>, latency_ms: u32) -> Result<SubmitResult, MenoError> {
        let mut study = lock(&self.study);
        let s = self.session(&mut study)?;
        if s.course.id != course || s.current.as_ref() != Some(&displayed) {
            return Err(failed("The question changed. Reopen the course before answering."));
        }
        match (answer, option) {
            (Some(text), None) if !guards::is_give_up(&text) => self.submit_waiting(s, text, confidence, latency_ms),
            (None, Some(index)) => self.choose_waiting(s, index, confidence, latency_ms),
            (_, None) => self.give_up_waiting(s, latency_ms),
            _ => Err(failed("Choose one answer method.")),
        }
    }

    /// Grade an answer to the waiting question. If the model cannot be
    /// reached this fails, nothing is recorded, and the same answer can be
    /// sent again.
    pub fn study_submit(&self, answer: String, confidence: Option<u8>, latency_ms: u32) -> Result<SubmitResult, MenoError> {
        if guards::is_give_up(&answer) {
            return self.study_give_up(latency_ms);
        }
        let mut study = lock(&self.study);
        let s = self.session(&mut study)?;
        self.submit_waiting(s, answer, confidence, latency_ms)
    }

    /// Answer the waiting question with one of the answers it came with,
    /// counted from 0 in the order they were shown. It is marked on the spot,
    /// without the model.
    pub fn study_choose(&self, option: u32, confidence: Option<u8>, latency_ms: u32) -> Result<SubmitResult, MenoError> {
        let mut study = lock(&self.study);
        let s = self.session(&mut study)?;
        self.choose_waiting(s, option, confidence, latency_ms)
    }

    /// "I don't know." Leads to the source, or closes the episode as a miss
    /// where there is no reveal to give.
    pub fn study_give_up(&self, latency_ms: u32) -> Result<SubmitResult, MenoError> {
        let mut study = lock(&self.study);
        let s = self.session(&mut study)?;
        self.give_up_waiting(s, latency_ms)
    }

    /// Mark again the answer that cost the episode just closed its grade.
    /// `reason` is the learner's, if they gave one; it is shown to the second
    /// marker and counts for nothing by itself. If the second marking passes
    /// the answer, that is appended to the log and the episode is returned as
    /// it now stands. Offered once per episode, and only until the next
    /// question is asked. If the model cannot be reached this fails, nothing
    /// is recorded, and it can be asked for again.
    pub fn study_dispute(&self, reason: Option<String>) -> Result<DisputeResult, MenoError> {
        let mut study = lock(&self.study);
        let s = self.session(&mut study)?;
        let nothing = || failed("There is no marked answer to look at again.");
        let turns = s.closed_turns.clone().filter(|t| !t.is_empty() && s.current.is_none() && s.ctl.can_dispute()).ok_or_else(nothing)?;
        let question = s.ctl.disputed_question().ok_or_else(nothing)?.to_string();
        let reason = reason.map(|r| r.trim().to_string()).filter(|r| !r.is_empty());
        let outcome = self.drive(s, |ctl, cx| ctl.dispute(cx, reason.as_deref()))?;
        s.closed_turns = None;
        let Some((again, closed)) = outcome.and_then(|a| a.closed.clone().map(|c| (a, c))) else { return Ok(DisputeResult::Unchanged) };
        // The episode now ends at the answer that passed.
        let at = turns.iter().position(|t| t.question == question).unwrap_or(turns.len() - 1);
        let mut kept = turns[..=at].to_vec();
        if let Some(last) = kept.last_mut() {
            (last.verdict, last.hits, last.points) = (again.verdict.into(), again.score.hits as u32, again.score.points as u32);
        }
        if let Some(last) = s.outcomes.last_mut() {
            *last = closed.record.recalled;
        }
        s.seen = (self.clock)();
        let episode = s.scene(s.seen).closed(&closed, &again.hits, &kept, &s.outcomes);
        // What was being written for the old result may not be what is asked now.
        self.look_ahead(s);
        Ok(DisputeResult::Changed { episode })
    }

    /// Put a component's source another way: an analogy, or a worked
    /// example. Refused for a source the learner has not yet been shown or
    /// recalled, since it would give the answer away. Nothing is recorded:
    /// the source stays what every question and grade rests on.
    pub fn study_explain(&self, kc: u32, style: ExplainStyle) -> Result<ExplanationView, MenoError> {
        let id = self.active_id()?;
        // Read what is needed and let go of the database before the model is asked.
        let course = {
            let store = lock(&self.store);
            let course = store.load_course(id)?;
            let (engine, state, _) = replay(&store, &course)?;
            let scene = Scene { course: &course, engine: &engine, state: &state, now: (self.clock)() };
            if kc as usize >= course.content.kcs.len() {
                return Err(failed("That is not part of this course."));
            }
            if !scene.source_seen(kc as Kc) {
                return Err(failed("The source for this is hidden until you have answered from memory or been shown it."));
            }
            course
        };
        let style = match style {
            ExplainStyle::Analogy => roles::ExplainStyle::Analogy,
            ExplainStyle::WorkedExample => roles::ExplainStyle::WorkedExample,
        };
        let out = roles::explain(&*self.model(), &course.content.kcs[kc as usize], &course.content.chunks, style)?;
        Ok(ExplanationView { text: out.text, grounding: out.grounding })
    }

    /// Answer a question the learner asks about a component's source, from
    /// that source. Refused for a source the learner has not yet been shown
    /// or recalled, since it would give the answer away. If the source does
    /// not answer the question the learner is told so. Nothing is recorded,
    /// and no question or grade is affected.
    pub fn study_ask(&self, kc: u32, question: String) -> Result<AskResult, MenoError> {
        let question = question.trim();
        if question.is_empty() || question.chars().count() > roles::MAX_ASKED_CHARS {
            return Err(failed("Ask a question of up to 500 characters."));
        }
        let id = self.active_id()?;
        // Read what is needed and let go of the database before the model is asked.
        let course = {
            let store = lock(&self.store);
            let course = store.load_course(id)?;
            let (engine, state, _) = replay(&store, &course)?;
            let scene = Scene { course: &course, engine: &engine, state: &state, now: (self.clock)() };
            if kc as usize >= course.content.kcs.len() {
                return Err(failed("That is not part of this course."));
            }
            if !scene.source_seen(kc as Kc) {
                return Err(failed("The source for this is hidden until you have answered from memory or been shown it."));
            }
            course
        };
        Ok(match roles::ask(&*self.model(), &course.content.kcs[kc as usize], &course.content.chunks, question)? {
            roles::Asked::Answered(a) => AskResult::Answered { answer: ExplanationView { text: a.text, grounding: a.grounding } },
            roles::Asked::NotInSource => AskResult::NotInSource,
        })
    }

    /// A cache key for the course material, included concepts and study goal.
    pub fn video_revision(&self, id: i64) -> Result<String, MenoError> {
        let context = VideoContext::load(&lock(&self.store), id)?;
        Ok(context.revision()?)
    }

    /// A concept, course introduction or personalized review, without
    /// changing the active course or recording a study event. The snapshot
    /// releases the database before requesting the structured scene plan.
    pub fn video_lesson(&self, id: i64, kc: Option<u32>, review: bool, config: Option<ModelConfig>) -> Result<String, MenoError> {
        let llm = Self::video_model(config)?;
        let context = VideoContext::load(&lock(&self.store), id)?;
        Ok(context.lesson(&llm, kc.map(|k| k as Kc), review, (self.clock)())?)
    }

    /// Explain a paused scene from its verified passage. No progress credit.
    pub fn video_ask(&self, id: i64, source: String, question: String, config: Option<ModelConfig>) -> Result<String, MenoError> {
        let llm = Self::video_model(config)?;
        let context = VideoContext::load(&lock(&self.store), id)?;
        Ok(context.ask(&llm, &source, &question)?)
    }

    /// The source has been read; go on to the retest.
    pub fn study_ack_tell(&self) -> Result<StudyStep, MenoError> {
        let mut study = lock(&self.study);
        let s = self.session(&mut study)?;
        if matches!(s.current, Some(StudyStep::Tell { .. })) {
            s.current = None;
        }
        let step = match &s.current {
            Some(step) => step.clone(),
            None => self.advance(s)?,
        };
        self.look_ahead(s);
        Ok(step)
    }

    /// End placement early and treat everything as new.
    pub fn study_skip_placement(&self) -> Result<StudyStep, MenoError> {
        let mut study = lock(&self.study);
        let s = self.session(&mut study)?;
        self.drive(s, |ctl, cx| ctl.skip_placement(cx))?;
        s.current = None;
        s.question = None;
        s.clear_episode();
        let step = self.advance(s)?;
        self.look_ahead(s);
        Ok(step)
    }

    /// Study one component now, out of turn. The engine refuses if its
    /// prerequisites are not in place.
    pub fn study_practise(&self, kc: u32) -> Result<StudyStep, MenoError> {
        let mut study = lock(&self.study);
        let s = self.session(&mut study)?;
        let step = self.drive(s, |ctl, cx| ctl.practise(cx, kc as Kc))?;
        s.current = None;
        s.question = None;
        let step = self.present(s, step);
        self.look_ahead(s);
        Ok(step)
    }

    /// Close the sitting and report on it. A question left unanswered stays
    /// waiting for the next one.
    pub fn study_end(&self) -> Result<SessionSummary, MenoError> {
        let mut study = lock(&self.study);
        let s = self.session(&mut study)?;
        let summary = s.scene((self.clock)()).session(&s.ctl.summary, &s.outcomes);
        s.outcomes.clear();
        s.ctl.summary = Default::default();
        Ok(summary)
    }

    // ---- map

    /// The active course as a graph, with the learner's state on every node.
    pub fn map_get(&self) -> Result<SkillMap, MenoError> {
        let id = self.active_id()?;
        let store = lock(&self.store);
        let course = store.load_course(id)?;
        let (engine, state, records) = replay(&store, &course)?;
        let scene = Scene { course: &course, engine: &engine, state: &state, now: (self.clock)() };
        Ok(scene.map(scene.summary(true, !records.is_empty()), &records))
    }

    // ---- the engine on itself

    /// How well the engine's predictions have matched what happened.
    pub fn engine_calibrate(&self) -> Result<CalibrationView, MenoError> {
        let id = self.active_id()?;
        let store = lock(&self.store);
        let report = reports::calibrate(&store, &store.load_course(id)?)?;
        let c = report.calibration.as_ref();
        Ok(CalibrationView {
            episodes: report.episodes as u32,
            scored: report.scored as u32,
            mean_predicted: c.map(|c| c.mean_predicted),
            observed: c.map(|c| c.observed),
            log_loss: c.map(|c| c.log_loss),
            baseline_log_loss: c.map(|c| c.baseline_log_loss),
            rmse_bins: c.map(|c| c.rmse_bins),
            bins: c.map(|c| c.bins.iter().map(|b| CalibrationBin { lo: b.lo, hi: b.hi, n: b.n as u32, mean_predicted: b.mean_predicted, observed: b.observed }).collect()).unwrap_or_default(),
            fsrs_items: report.fsrs.as_ref().map_or(0, |f| f.0 as u32),
            fsrs_log_loss: report.fsrs.as_ref().map(|f| f.1.log_loss),
            fsrs_rmse_bins: report.fsrs.as_ref().map(|f| f.1.rmse_bins),
        })
    }

    /// Fit the memory model to this learner's reviews, and keep the fit only
    /// if it predicts those reviews better.
    pub fn engine_optimise(&self) -> Result<OptimiseView, MenoError> {
        let id = self.active_id()?;
        // A sitting in progress holds state computed with the old parameters.
        let mut study = lock(&self.study);
        let store = lock(&self.store);
        let fitted = reports::optimise(&store, &store.load_course(id)?, (self.clock)())?;
        let needed = reports::MIN_FIT_ITEMS as u32;
        let view = |outcome, items: usize, evals: Option<(&meno_core::fit::FsrsEval, &meno_core::fit::FsrsEval)>| OptimiseView {
            outcome,
            items: items as u32,
            needed,
            log_loss_before: evals.map(|e| e.0.log_loss),
            log_loss_after: evals.map(|e| e.1.log_loss),
            rmse_bins_before: evals.map(|e| e.0.rmse_bins),
            rmse_bins_after: evals.map(|e| e.1.rmse_bins),
        };
        Ok(match &fitted {
            reports::Optimised::TooFew { items } => view(OptimiseOutcome::TooFew, *items, None),
            reports::Optimised::NoBetter { items, before, after } => view(OptimiseOutcome::NoBetter, *items, Some((before, after))),
            reports::Optimised::Applied { items, before, after } => {
                *study = None;
                view(OptimiseOutcome::Applied, *items, Some((before, after)))
            }
        })
    }

    /// Check that replaying the event log reproduces every stored review.
    pub fn engine_replay(&self) -> Result<ReplayView, MenoError> {
        let id = self.active_id()?;
        let store = lock(&self.store);
        let v = reports::verify(&store, &store.load_course(id)?)?;
        Ok(ReplayView { events: v.events as u32, reviews: v.reviews as u32 })
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        if self.temporary {
            for suffix in ["", "-wal", "-shm"] {
                let mut name = self.path.clone().into_os_string();
                name.push(suffix);
                std::fs::remove_file(name).ok();
            }
        }
    }
}

/// Where the database lives unless the host says otherwise.
#[uniffi::export]
pub fn default_database_path() -> String {
    meno_engine::default_db_path().to_string_lossy().into_owned()
}

#[uniffi::export]
pub fn engine_version() -> String {
    meno_engine::store::ENGINE_VERSION.to_string()
}

/// The model a provider uses when none is named, where it has one.
#[uniffi::export]
pub fn default_model(provider: Provider) -> Option<String> {
    match provider {
        Provider::Anthropic => Some(meno_engine::llm::anthropic::DEFAULT_MODEL.into()),
        Provider::OpenAi | Provider::ChatGpt => Some(responses::DEFAULT_MODEL.into()),
        _ => None,
    }
}

/// Verify credentials, model access, and schema support without sending study material.
#[uniffi::export]
pub fn test_model(mut config: ModelConfig) -> Result<String, MenoError> {
    config.refusal_fallback = false;
    let (model, status) = build_model_with_timeout(&config, Duration::from_secs(25));
    if let Some(problem) = status.problem {
        return Err(failed(&problem));
    }
    let schema = serde_json::json!({
        "type": "object",
        "properties": { "ok": { "type": "boolean" } },
        "required": ["ok"],
        "additionalProperties": false
    });
    let result = model.complete(&Request {
        role: Role::Prober,
        system: "This is a connection test.",
        user: "Set ok to true.",
        schema: &schema,
    });
    match result {
        Ok(value) if value == serde_json::json!({"ok": true}) => Ok(model.describe()),
        Err(LlmError::Config(e)) if config.provider == Provider::ChatGpt => Err(failed(&e)),
        Err(LlmError::Http(e)) if e.starts_with("HTTP 401:") || e.starts_with("HTTP 403:") =>
            Err(failed("The provider rejected this credential or its permissions.")),
        Err(LlmError::Http(e)) if e.starts_with("HTTP 404:") =>
            Err(failed("The provider could not find this model. Check that your account has access.")),
        Err(LlmError::Http(e)) if e.starts_with("HTTP 402:") || e.starts_with("HTTP 429:") =>
            Err(failed("Check billing, usage limits, and model access with your provider.")),
        Err(LlmError::Http(e)) if e.starts_with("HTTP 400:") =>
            Err(failed("The provider rejected the test request. Check that this model supports structured output.")),
        Err(LlmError::Http(_)) => Err(failed("The connection test failed. Check your connection and provider status, then try again.")),
        _ => Err(failed("The model did not return the expected structured response.")),
    }
}

#[cfg(test)]
mod tests;
