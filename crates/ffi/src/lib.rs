//! The engine as a native app sees it. One object, called in process: there
//! is no server and no child process, so the same library links into a macOS
//! or an iPadOS app. Every call blocks until it has an answer; the host runs
//! them off its main thread.
//!
//! Nothing is decided here. Each method asks the engine crates, and turns the
//! result into records that say what to show.

mod views;

pub use views::*;

use meno_core::evidence::{Evidence, Verdict as CoreVerdict};
use meno_core::{Kc, Ts};
use meno_engine::controller::{Closed, Controller, Cx, SHORT_WAIT_MS, Step, StudyError, replay};
use meno_engine::course::{self, Progress};
use meno_engine::llm::anthropic::Anthropic;
use meno_engine::llm::openai::OpenAiCompatible;
use meno_engine::llm::{Llm, LlmError, Request};
use meno_engine::offline::{self, OfflineTutor};
use meno_engine::store::{Course, Store};
use meno_engine::{guards, ingest, reports};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, RwLock};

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

#[derive(Clone, Debug, PartialEq, uniffi::Enum)]
pub enum CourseSource {
    Url { url: String },
    File { path: String },
    /// No source: a model writes one, and the course is marked as such.
    Topic { topic: String },
}

#[derive(Clone, Debug, PartialEq, uniffi::Enum)]
pub enum IngestProgress {
    Fetching { url: String },
    Reading { path: String },
    WritingSource { model: String },
    Chunked { chars: u32, chunks: u32 },
    /// `rejected` is how many faults the previous attempt was turned down for.
    Extracting { attempt: u32, of: u32, rejected: u32, model: String },
    Verified { components: u32, links: u32 },
}

impl From<Progress> for IngestProgress {
    fn from(p: Progress) -> Self {
        match p {
            Progress::Fetching { url } => Self::Fetching { url },
            Progress::Reading { path } => Self::Reading { path },
            Progress::WritingSource { model } => Self::WritingSource { model },
            Progress::Chunked { chars, chunks } => Self::Chunked { chars: chars as u32, chunks: chunks as u32 },
            Progress::Extracting { attempt, of, rejected, model } => Self::Extracting { attempt: attempt as u32, of: of as u32, rejected: rejected as u32, model },
            Progress::Verified { components, links } => Self::Verified { components: components as u32, links: links as u32 },
        }
    }
}

/// Told what is happening while a course is built. Called on the thread that
/// called `course_create`.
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
    let given = |v: &Option<String>| v.as_deref().map(str::trim).filter(|v| !v.is_empty()).map(str::to_string);
    let (key, model, base) = (given(&config.api_key), given(&config.model), given(&config.base_url));
    let built: Result<SharedLlm, String> = match config.provider {
        Provider::Offline => Ok(Arc::new(OfflineTutor::new())),
        Provider::Anthropic => match key {
            Some(key) => Ok(Arc::new(Anthropic::new(&key, model.as_deref(), config.refusal_fallback, base.as_deref()))),
            None => Err("Add an Anthropic API key in Settings to ask and grade questions.".into()),
        },
        Provider::OpenAiCompatible => match OpenAiCompatible::new(base.as_deref(), key.as_deref(), model.as_deref()) {
            Ok(llm) => Ok(Arc::new(llm)),
            Err(LlmError::Config(e)) => Err(e),
            Err(e) => Err(e.to_string()),
        },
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
    course: Course,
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
    /// Something has been shown in this sitting.
    begun: bool,
}

impl Session {
    fn open(store: Store, course: Course) -> Result<Self, MenoError> {
        let ctl = Controller::open(&store, &course)?;
        let mut s = Self { store, course, ctl, current: None, question: None, turns: Vec::new(), turns_kc: None, shown: Vec::new(), last_misconception: None, outcomes: Vec::new(), begun: false };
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
            let (verdict, hits) = match &log {
                Some(log) => {
                    let hits: Vec<usize> = serde_json::from_value(log["hits"].clone()).unwrap_or_default();
                    let verdict = serde_json::from_value::<Evidence>(log["evidence"].clone()).map_or(CoreVerdict::Vague, |e| e.verdict(rating));
                    (Verdict::from(verdict), hits)
                }
                None => (Verdict::GaveUp, Vec::new()),
            };
            self.turns.push(Turn { question, answer, verdict, hits: hits.len() as u32, points });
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
    active: Mutex<Option<i64>>,
    /// Held for the length of a study call, model call included. When both
    /// are needed, this is taken before `store`.
    study: Mutex<Option<Session>>,
    clock: Box<dyn Fn() -> Ts + Send + Sync>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    // A panic elsewhere must not make every later call panic too.
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Engine {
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
            active: Mutex::new(active),
            study: Mutex::new(None),
            clock,
        }))
    }

    fn model(&self) -> SharedLlm {
        self.llm.read().unwrap_or_else(|e| e.into_inner()).0.clone()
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
            *slot = Some(Session::open(store, course)?);
        }
        Ok(slot.as_mut().expect("just set"))
    }

    /// Run one controller call with the model and the clock.
    fn drive<T>(&self, s: &mut Session, f: impl FnOnce(&mut Controller, &mut Cx) -> Result<T, StudyError>) -> Result<T, MenoError> {
        let llm = self.model();
        let mut clock = || (self.clock)();
        let mut cx = Cx { store: &s.store, course: &s.course, llm: &*llm, clock: &mut clock };
        Ok(f(&mut s.ctl, &mut cx)?)
    }

    /// Turn what the controller did into what to show, and remember it.
    fn present(&self, s: &mut Session, step: Step) -> StudyStep {
        let now = (self.clock)();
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
                    max_depth: if intro { cfg.max_narrow_intro } else { cfg.max_narrow },
                    retest: asked.after_reveal,
                    question: asked.question.clone(),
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

    /// After an answer or a concession: show the closed episode, or go on.
    fn settle(&self, s: &mut Session, placement: bool, finished: bool, closed: Option<Closed>, answer: Option<&str>, attempt: Option<AttemptView>) -> SubmitResult {
        let placement_result = finished.then(|| PlacementResult {
            known: s.ctl.state.kcs.iter().filter(|k| k.inferred).count() as u32,
            components: s.ctl.state.kcs.len() as u32,
        });
        let outcome = match closed {
            Some(c) if !placement => {
                s.outcomes.push(c.record.recalled);
                let (last, earlier) = s.turns.split_last().map_or(("", &[][..]), |(last, earlier)| (last.question.as_str(), earlier));
                let episode = s.scene((self.clock)()).closed(&c, last, answer, &s.shown, earlier, &s.outcomes);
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
        SubmitResult { attempt, placement: placement_result, outcome }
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
        status
    }

    pub fn model_status(&self) -> ModelStatus {
        self.llm.read().unwrap_or_else(|e| e.into_inner()).1.clone()
    }

    // ---- courses

    pub fn course_list(&self) -> Result<Vec<CourseSummary>, MenoError> {
        let active = *lock(&self.active);
        let store = lock(&self.store);
        store.course_ids()?.into_iter().map(|id| self.summarise(&store, id, active)).collect()
    }

    /// Build a course from a source and make it the active one. This takes as
    /// long as the model takes; `listener` hears each stage as it starts.
    pub fn course_create(&self, source: CourseSource, listener: Arc<dyn IngestListener>) -> Result<CourseSummary, MenoError> {
        let source = match source {
            CourseSource::Url { url } => ingest::Source::Url(url.trim().to_string()),
            CourseSource::File { path } => ingest::Source::File(path),
            CourseSource::Topic { topic } => ingest::Source::Topic(topic.trim().to_string()),
        };
        let llm = self.model();
        // The database is not touched until the content has passed every check.
        let content = course::build(&*llm, &source, &mut |p| listener.progress(p.into()))?;
        let id = course::save(&mut lock(&self.store), &content, (self.clock)())?;
        self.course_select(id)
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
        let summary = self.summarise(&store, id, Some(id))?;
        if study.as_ref().is_some_and(|s| s.course.id != id) {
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
        match &s.current {
            Some(step) => Ok(step.clone()),
            None => self.advance(s),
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
        let (kc, question) = Self::waiting(s)?;
        let graded = self.drive(s, |ctl, cx| ctl.answer(cx, &answer, confidence, latency_ms))?;
        s.current = None;
        s.question = None;
        let (hits, points) = (graded.hits.len() as u32, graded.rubric_points as u32);
        s.turns.push(Turn { question, answer: answer.clone(), verdict: graded.verdict.into(), hits, points });
        s.shown.extend(graded.hits.iter().copied());
        s.last_misconception = graded.misconception.map(|m| (kc, m));
        // Placement gives no feedback.
        let attempt = (!graded.placement).then(|| AttemptView { verdict: graded.verdict.into(), hits, points });
        Ok(self.settle(s, graded.placement, graded.placement_finished, graded.closed, Some(&answer), attempt))
    }

    /// "I don't know." Leads to the source, or closes the episode as a miss
    /// where there is no reveal to give.
    pub fn study_give_up(&self, latency_ms: u32) -> Result<SubmitResult, MenoError> {
        let mut study = lock(&self.study);
        let s = self.session(&mut study)?;
        let (kc, question) = Self::waiting(s)?;
        let conceded = self.drive(s, |ctl, cx| ctl.give_up(cx, latency_ms))?;
        s.current = None;
        s.question = None;
        let points = s.course.content.kcs[kc].rubric.len() as u32;
        s.turns.push(Turn { question, answer: String::new(), verdict: Verdict::GaveUp, hits: 0, points });
        Ok(self.settle(s, conceded.placement, conceded.placement_finished, conceded.closed, None, None))
    }

    /// The source has been read; go on to the retest.
    pub fn study_ack_tell(&self) -> Result<StudyStep, MenoError> {
        let mut study = lock(&self.study);
        let s = self.session(&mut study)?;
        if matches!(s.current, Some(StudyStep::Tell { .. })) {
            s.current = None;
        }
        match &s.current {
            Some(step) => Ok(step.clone()),
            None => self.advance(s),
        }
    }

    /// End placement early and treat everything as new.
    pub fn study_skip_placement(&self) -> Result<StudyStep, MenoError> {
        let mut study = lock(&self.study);
        let s = self.session(&mut study)?;
        self.drive(s, |ctl, cx| ctl.skip_placement(cx))?;
        s.current = None;
        s.question = None;
        s.clear_episode();
        self.advance(s)
    }

    /// Study one component now, out of turn. The engine refuses if its
    /// prerequisites are not in place.
    pub fn study_practise(&self, kc: u32) -> Result<StudyStep, MenoError> {
        let mut study = lock(&self.study);
        let s = self.session(&mut study)?;
        let step = self.drive(s, |ctl, cx| ctl.practise(cx, kc as Kc))?;
        s.current = None;
        s.question = None;
        Ok(self.present(s, step))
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
    matches!(provider, Provider::Anthropic).then(|| meno_engine::llm::anthropic::DEFAULT_MODEL.to_string())
}

#[cfg(test)]
mod tests;
