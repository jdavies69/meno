//! The terminal loop. It owns no decisions: the engine says what to do, the
//! roles produce and judge text, and every state change is an appended event.

use crate::guards;
use crate::llm::{Llm, LlmError};
use crate::roles::{self, ProbeCtx};
use crate::store::{Course, Store};
use elenchus_core::evidence::Verdict;
use elenchus_core::state::Mode;
use elenchus_core::{Action, Attempt, Engine, Event, EventKind, Kc, KcGraph, ProbeKind, Purpose, ReviewRecord, State, Ts};
use std::io::{BufRead, Write};

type Res<T> = Result<T, Box<dyn std::error::Error>>;

/// A review due this soon is waited for instead of ending the sitting.
const SHORT_WAIT_MS: i64 = 10 * 60_000;

pub fn engine_for(course: &Course) -> Res<Engine> {
    let graph = KcGraph::new(course.content.kcs.len(), &course.content.edges).map_err(|e| format!("stored course graph is invalid: {e}"))?;
    Ok(Engine::new(graph, course.cfg.clone()))
}

/// Rebuild learner state from the log.
pub fn replay(store: &Store, course: &Course) -> Res<(Engine, State, Vec<ReviewRecord>)> {
    let engine = engine_for(course)?;
    let events: Vec<Event> = store.events(course.id)?.into_iter().map(|e| e.1).collect();
    let (state, records) = engine.replay(&course.params, &events)?;
    Ok((engine, state, records))
}

#[derive(Debug, Default, PartialEq)]
pub struct Summary {
    pub questions: usize,
    pub episodes: usize,
    /// Questions where the model's attempts were all rejected and a template was used.
    pub fallback_probes: usize,
    /// Model questions rejected by the checks before one passed.
    pub rejected_probes: usize,
    /// Grades cut down because the grader claimed more than it could quote.
    pub overclaims: usize,
}

pub struct Session<'a> {
    store: &'a Store,
    course: &'a Course,
    llm: &'a dyn Llm,
    clock: Box<dyn FnMut() -> Ts + 'a>,
    /// Let this many milliseconds pass.
    pause: Box<dyn FnMut(i64) + 'a>,
    pub engine: Engine,
    pub state: State,
    /// Rubric points the last answer on a KC showed, for narrowing.
    last_hits: Option<(Kc, Vec<usize>)>,
    pub summary: Summary,
}

enum Reply {
    Answer(String),
    GiveUp,
    SkipPlacement,
    Quit,
}

pub fn human(ms: i64) -> String {
    let s = ms.max(0) as f64 / 1000.0;
    if s < 90.0 {
        format!("{s:.0} seconds")
    } else if s < 5400.0 {
        format!("{:.0} minutes", s / 60.0)
    } else if s < 129_600.0 {
        format!("{:.1} hours", s / 3600.0)
    } else {
        format!("{:.1} days", s / 86_400.0)
    }
}

fn kind_label(kind: ProbeKind) -> &'static str {
    match kind {
        ProbeKind::Predict => "predict",
        ProbeKind::ExplainWhy => "explain why",
        ProbeKind::DebugFlaw => "find the flaw",
        ProbeKind::EdgeCase => "edge case",
        ProbeKind::DevilsAdvocate => "devil's advocate",
        ProbeKind::Connect => "connect",
    }
}

fn purpose_label(p: Purpose) -> &'static str {
    match p {
        Purpose::Placement => "placement",
        Purpose::Introduce => "new",
        Purpose::Review => "review",
        Purpose::Remediate => "prerequisite check",
    }
}

/// The skill map: every component, prerequisites first.
pub fn map(engine: &Engine, state: &State, course: &Course, now: Ts, out: &mut dyn Write) -> std::io::Result<()> {
    let width = course.content.kcs.iter().map(|k| k.slug.len()).max().unwrap_or(8).min(44);
    writeln!(out, "{:width$}  level    recall  next review", "component")?;
    for &k in engine.graph.topo() {
        let st = &state.kcs[k];
        let kc = &course.content.kcs[k];
        let bar: String = (0..5).map(|i| if i < st.level { '#' } else { '.' }).collect();
        let recall = state.retrievability(k, now).map_or("   -".to_string(), |r| format!("{:3.0}%", r * 100.0));
        let due = match state.due_at(k, engine.cfg.target_r) {
            Some(t) if t <= now => "due now".to_string(),
            Some(t) => format!("in {}", human(t - now)),
            None if st.belief.is_some_and(|b| b <= engine.cfg.diag.lo) => "to learn".to_string(),
            None => "not started".to_string(),
        };
        let mut notes = String::new();
        if st.inferred {
            notes.push_str("  (inferred from placement, untested)");
        }
        for &m in &st.misconceptions {
            if let Some(mc) = kc.misconceptions.get(m as usize) {
                notes.push_str(&format!("  ! {}", mc.id));
            }
        }
        let slug: String = kc.slug.chars().take(width).collect();
        writeln!(out, "{slug:width$}  [{bar}]  {recall}  {due}{notes}")?;
    }
    let learned = state.kcs.iter().filter(|s| s.level >= engine.cfg.mastery_level).count();
    writeln!(out, "{learned} of {} at level {} or above.", state.kcs.len(), engine.cfg.mastery_level)?;
    if engine.cfg.fire && state.kcs.iter().any(|s| s.mem_credit.is_some()) {
        writeln!(out, "Trust that practising a topic also refreshes its prerequisites: {:.0}%.", state.fire_trust() * 100.0)?;
    }
    Ok(())
}

impl<'a> Session<'a> {
    pub fn open(
        store: &'a Store,
        course: &'a Course,
        llm: &'a dyn Llm,
        clock: Box<dyn FnMut() -> Ts + 'a>,
        pause: Box<dyn FnMut(i64) + 'a>,
    ) -> Res<Self> {
        let (engine, state, _) = replay(store, course)?;
        Ok(Self { store, course, llm, clock, pause, engine, state, last_hits: None, summary: Summary::default() })
    }

    fn now(&mut self) -> Ts {
        (self.clock)()
    }

    /// Apply an event and, only if the engine accepts it, append it.
    fn record(&mut self, kind: EventKind) -> Res<(i64, Option<ReviewRecord>)> {
        let ev = Event { ts: self.now(), kind };
        let closed = self.engine.apply(&mut self.state, &ev)?;
        let seq = self.store.append(self.course.id, &ev)?;
        if let Some(r) = &closed {
            self.store.cache_review(self.course.id, seq, r)?;
            self.summary.episodes += 1;
        }
        Ok((seq, closed))
    }

    fn read(&mut self, input: &mut dyn BufRead, out: &mut dyn Write, placement: bool) -> Res<Reply> {
        loop {
            write!(out, "> ")?;
            out.flush()?;
            let mut line = String::new();
            if input.read_line(&mut line)? == 0 {
                return Ok(Reply::Quit);
            }
            let line = line.trim();
            match line {
                ":q" | ":quit" => return Ok(Reply::Quit),
                ":map" => {
                    let now = self.now();
                    map(&self.engine, &self.state, self.course, now, out)?;
                }
                ":skip" if placement => return Ok(Reply::SkipPlacement),
                ":help" | ":?" => {
                    writeln!(out, "Type your answer and press enter. \"idk\" or an empty line: you don't know. :map shows progress, :q stops{}.", if placement { ", :skip ends placement" } else { "" })?;
                }
                _ if guards::is_give_up(line) => return Ok(Reply::GiveUp),
                _ => return Ok(Reply::Answer(line.to_string())),
            }
        }
    }

    fn confidence(&mut self, input: &mut dyn BufRead, out: &mut dyn Write) -> Res<Option<u8>> {
        write!(out, "How sure are you, 1 (guess) to 5 (certain)? Enter to skip: ")?;
        out.flush()?;
        let mut line = String::new();
        input.read_line(&mut line)?;
        Ok(line.trim().parse::<u8>().ok().filter(|c| (1..=5).contains(c)))
    }

    fn after_close(&mut self, r: &ReviewRecord, out: &mut dyn Write) -> Res<()> {
        if r.purpose == Purpose::Placement {
            return Ok(());
        }
        let now = self.now();
        let next = self.state.due_at(r.kc, self.engine.cfg.target_r).map_or(String::new(), |t| format!(", next review in {}", human(t - now)));
        writeln!(out, "  {} — level {} of 5{next}", self.course.content.kcs[r.kc].slug, r.level_after)?;
        if r.recalled && !r.told {
            // The episode is over, so the source can no longer give anything away.
            for span in self.course.content.kcs[r.kc].spans(&self.course.content.chunks) {
                writeln!(out, "  source: \"{span}\"")?;
            }
        }
        Ok(())
    }

    fn tell(&mut self, kc: Kc, out: &mut dyn Write) -> Res<()> {
        let content = &self.course.content.kcs[kc];
        writeln!(out, "\nHere is what the source says:")?;
        for span in content.spans(&self.course.content.chunks) {
            writeln!(out, "  \"{span}\"")?;
        }
        writeln!(out, "A complete answer covers:")?;
        for r in &content.rubric {
            writeln!(out, "  - {}", r.point)?;
        }
        for &m in &self.state.kcs[kc].misconceptions {
            if let Some(mc) = content.misconceptions.get(m as usize) {
                writeln!(out, "Watch for this belief, which the source does not support: {}", mc.belief)?;
            }
        }
        let (_, closed) = self.record(EventKind::Told { kc })?;
        if let Some(r) = closed {
            self.after_close(&r, out)?;
        }
        Ok(())
    }

    fn probe_ctx_and_ask(&mut self, kc: Kc, kind: ProbeKind, depth: u8) -> Res<Result<roles::Probe, LlmError>> {
        let content = &self.course.content.kcs[kc];
        let st = &self.state.kcs[kc];
        let prior = self.store.prior_questions(self.course.id, kc)?;
        let told = self.state.episode.as_ref().is_some_and(|ep| ep.kc == kc && ep.told);
        let narrower = depth > 0 && !told;
        let shown: &[usize] = match &self.last_hits {
            Some((k, hits)) if *k == kc && narrower => hits,
            _ => &[],
        };
        let missing: Vec<&str> = if narrower {
            content.rubric.iter().enumerate().filter(|(i, _)| !shown.contains(i)).map(|(_, r)| r.point.as_str()).collect()
        } else {
            Vec::new()
        };
        let now = (self.clock)();
        let ctx = ProbeCtx {
            kc: content,
            chunks: &self.course.content.chunks,
            kind,
            prerequisites: self.engine.graph.parents(kc).iter().map(|&(p, _)| self.course.content.kcs[p].statement.as_str()).collect(),
            active_misconceptions: st.misconceptions.iter().filter_map(|&m| content.misconceptions.get(m as usize)).map(|m| m.id.as_str()).collect(),
            narrower,
            missing,
            retest: told,
            level: st.level,
            stability_days: st.mem.as_ref().map(|m| m.s),
            retrievability: self.state.retrievability(kc, now),
            lapses: st.lapses,
            prior: &prior,
        };
        Ok(roles::probe(self.llm, &ctx))
    }

    /// Run until nothing is due, the learner stops, or `limit` questions have been asked.
    pub fn run(&mut self, input: &mut dyn BufRead, out: &mut dyn Write, limit: Option<usize>) -> Res<()> {
        loop {
            if limit.is_some_and(|l| self.summary.questions >= l) {
                writeln!(out, "\nSession limit reached.")?;
                return Ok(());
            }
            let now = self.now();
            match self.engine.next_action(&self.state, now) {
                Action::Idle { until } => {
                    match until {
                        // Something just missed comes back within minutes: that is part of this sitting.
                        Some(t) if t > now && t - now <= SHORT_WAIT_MS => {
                            write!(out, "\nNext question in {}. Press enter to wait for it (:q to stop). ", human(t - now))?;
                            out.flush()?;
                            let mut line = String::new();
                            if input.read_line(&mut line)? == 0 || matches!(line.trim(), ":q" | ":quit") {
                                return Ok(());
                            }
                            let remaining = t - self.now();
                            if remaining > 0 {
                                (self.pause)(remaining);
                            }
                            continue;
                        }
                        Some(t) if t > now => writeln!(out, "\nNothing is due. Next review in {}.", human(t - now))?,
                        Some(_) => writeln!(out, "\nNothing more can be asked right now. Come back in a minute.")?,
                        None => writeln!(out, "\nNothing is scheduled.")?,
                    }
                    return Ok(());
                }
                Action::Tell { kc } => {
                    self.tell(kc, out)?;
                    write!(out, "Press enter when you have read it (:q to stop). ")?;
                    out.flush()?;
                    let mut line = String::new();
                    if input.read_line(&mut line)? == 0 || matches!(line.trim(), ":q" | ":quit") {
                        return Ok(());
                    }
                }
                Action::Probe { kc, probe, depth, purpose } => {
                    let asked = match self.probe_ctx_and_ask(kc, probe, depth)? {
                        Ok(p) => p,
                        Err(e) => {
                            writeln!(out, "\nCould not get a question: {e}\nNothing was recorded. Run study again to continue.")?;
                            return Ok(());
                        }
                    };
                    self.summary.rejected_probes += usize::from(!asked.rejected.is_empty());
                    self.summary.fallback_probes += usize::from(asked.fallback);
                    let was_placement = self.state.mode == Mode::Placement;
                    let (probe_seq, closed) = self.record(EventKind::ProbeIssued { kc, probe, depth })?;
                    if let Some(r) = closed {
                        self.after_close(&r, out)?;
                    }
                    self.store.save_transcript(self.course.id, probe_seq, kc, &asked.question, None, None)?;
                    self.summary.questions += 1;

                    let after_reveal = self.state.episode.as_ref().is_some_and(|ep| ep.told);
                    let tag = match (after_reveal, depth > 0 && purpose != Purpose::Placement) {
                        (true, _) => ", after reading the source",
                        (false, true) => ", follow-up",
                        (false, false) => "",
                    };
                    writeln!(out, "\n[{} · {}{tag}]", purpose_label(purpose), kind_label(probe))?;
                    writeln!(out, "{}", asked.question)?;
                    let shown_at = self.now();
                    let answer = match self.read(input, out, was_placement)? {
                        Reply::Quit => return Ok(()),
                        Reply::SkipPlacement => {
                            self.record(EventKind::DiagSkipped)?;
                            writeln!(out, "Placement skipped. Everything will be treated as new.")?;
                            continue;
                        }
                        Reply::GiveUp => None,
                        Reply::Answer(a) => Some(a),
                    };
                    let latency_ms = (self.now() - shown_at).clamp(0, i64::from(u32::MAX)) as u32;

                    let Some(answer) = answer else {
                        self.store.save_transcript(self.course.id, probe_seq, kc, &asked.question, Some(""), Some("gave_up"))?;
                        let episode_told = self.state.episode.as_ref().is_some_and(|ep| ep.told);
                        let closed = if was_placement || episode_told {
                            // No second reveal: record it as a failed attempt.
                            let attempt = Attempt { evidence: guards::no_answer(), latency_ms, answer_chars: 0, confidence: None };
                            self.record(EventKind::AttemptGraded { kc, attempt })?.1
                        } else {
                            self.record(EventKind::GaveUp { kc })?.1
                        };
                        if let Some(r) = closed {
                            self.after_close(&r, out)?;
                        }
                        self.announce_placement_end(was_placement, out)?;
                        continue;
                    };

                    let confidence = if was_placement { None } else { self.confidence(input, out)? };
                    let content = &self.course.content.kcs[kc];
                    let pass = self.engine.cfg.rating.pass_completeness;
                    let (graded, raw) = match roles::grade(self.llm, &asked.question, &answer, content, &self.course.content.chunks, pass) {
                        Ok(g) => g,
                        Err(e) => {
                            writeln!(out, "\nCould not grade that: {e}\nYour answer was not recorded. Run study again to continue.")?;
                            return Ok(());
                        }
                    };
                    self.summary.overclaims += usize::from(graded.overclaimed);
                    let verdict = graded.evidence.verdict(&self.engine.cfg.rating);
                    let log = serde_json::json!({ "evidence": graded.evidence, "hits": graded.hits, "struck": graded.notes, "grader": raw });
                    self.store.save_transcript(self.course.id, probe_seq, kc, &asked.question, Some(&answer), Some(&log.to_string()))?;
                    let attempt = Attempt { evidence: graded.evidence.clone(), latency_ms, answer_chars: answer.chars().count() as u32, confidence };
                    let (_, closed) = self.record(EventKind::AttemptGraded { kc, attempt })?;
                    self.last_hits = Some((kc, graded.hits.clone()));

                    if !was_placement {
                        let total = content.rubric.len();
                        match verdict {
                            Verdict::Pass => writeln!(out, "Yes. {} of {total} points shown in your words.", graded.hits.len())?,
                            Verdict::Vague => writeln!(out, "Not there yet: {} of {total} points shown in your words.", graded.hits.len())?,
                            Verdict::Wrong => writeln!(out, "No.")?,
                        }
                    } else {
                        writeln!(out, "Noted.")?;
                    }
                    if let Some(r) = closed {
                        self.after_close(&r, out)?;
                    }
                    self.announce_placement_end(was_placement, out)?;
                }
            }
        }
    }

    fn announce_placement_end(&mut self, was_placement: bool, out: &mut dyn Write) -> Res<()> {
        if was_placement && self.state.mode == Mode::Tutoring {
            let known = self.state.kcs.iter().filter(|s| s.mem.is_some()).count();
            writeln!(out, "\nPlacement done. {known} of {} components look known; they will be checked as they come due. The rest start from the source.", self.state.kcs.len())?;
        }
        Ok(())
    }
}

/// Result of checking that the stored log reproduces the stored reviews.
#[derive(Debug, PartialEq)]
pub struct Verification {
    pub events: usize,
    pub reviews: usize,
}

/// Replay the log twice from nothing and compare against what was cached as
/// the session ran. Any difference means the state is not a function of the log.
pub fn verify(store: &Store, course: &Course) -> Res<Verification> {
    let engine = engine_for(course)?;
    let stored = store.events(course.id)?;
    let events: Vec<Event> = stored.iter().map(|e| e.1.clone()).collect();
    let (a, records) = engine.replay(&course.params, &events)?;
    let (b, again) = engine.replay(&course.params, &events)?;
    if a != b || records != again {
        return Err("two replays of the same log disagree".into());
    }
    let replayed: Vec<String> = records.iter().map(serde_json::to_string).collect::<Result<_, _>>()?;
    let cached: Vec<String> = store.cached_reviews(course.id)?.into_iter().map(|r| r.1).collect();
    if replayed != cached {
        let at = replayed.iter().zip(&cached).position(|(x, y)| x != y).unwrap_or(replayed.len().min(cached.len()));
        return Err(format!("replay produced {} reviews, the cache has {}; first difference at review {at}", replayed.len(), cached.len()).into());
    }
    Ok(Verification { events: events.len(), reviews: records.len() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::schema::{GradeCorrectness, GradeOut, RubricHit};
    use crate::llm::{Request, Role};
    use crate::store::tests::sample;
    use elenchus_core::EngineCfg;
    use serde_json::{Value, json};
    use std::cell::{Cell, RefCell};
    use std::collections::VecDeque;
    use std::io::Read;
    use std::rc::Rc;

    const GOOD: &str = "I think point one holds here";

    /// A model with no judgement: questions from a list, grades from keywords
    /// in the answer. Every prompt it is sent is kept.
    struct Scripted {
        prompts: RefCell<Vec<(Role, String)>>,
        asked: Cell<usize>,
        /// Questions to hand back before the well-formed ones.
        bad_questions: RefCell<VecDeque<String>>,
    }

    impl Scripted {
        fn new() -> Self {
            Self { prompts: RefCell::new(Vec::new()), asked: Cell::new(0), bad_questions: RefCell::new(VecDeque::new()) }
        }

        fn question(&self) -> String {
            let things = ["kettle", "submarine", "greenhouse", "bicycle pump", "espresso machine", "weather balloon", "syringe", "geyser"];
            let places = ["Lhasa", "a mine shaft", "the Dead Sea shore", "a jet cabin", "the Moon", "Death Valley", "a deep cave", "Denver"];
            let i = self.asked.get();
            self.asked.set(i + 1);
            format!("Suppose a {} were carried to {} for trial {i}: what would you expect to observe, and what makes it so?", things[i % 8], places[(i / 8 + i) % 8])
        }
    }

    impl Llm for Scripted {
        fn complete(&self, req: &Request) -> Result<Value, LlmError> {
            self.prompts.borrow_mut().push((req.role, req.user.to_string()));
            match req.role {
                Role::Prober => {
                    let q = self.bad_questions.borrow_mut().pop_front().unwrap_or_else(|| self.question());
                    Ok(json!({ "question": q }))
                }
                Role::Grader => {
                    let answer = req.user.split("<answer>").nth(1).and_then(|a| a.split("</answer>").next()).unwrap_or("").trim().to_string();
                    let (correctness, hits, narrower) = if answer.contains("point one holds") {
                        (GradeCorrectness::Correct, vec![RubricHit { point: 0, learner_quote: "point one holds".into() }], false)
                    } else if answer.contains("flatter") {
                        // Claims a pass on the strength of words the learner never wrote.
                        (GradeCorrectness::Correct, vec![RubricHit { point: 0, learner_quote: "boils at a lower temperature".into() }], false)
                    } else if answer.contains("sort of") {
                        (GradeCorrectness::Partial, vec![], true)
                    } else {
                        (GradeCorrectness::Incorrect, vec![], false)
                    };
                    let out = GradeOut {
                        answer_completeness: hits.len() as f32,
                        rubric_hits: hits,
                        contradiction: String::new(),
                        misconception_hit: None,
                        correctness,
                        reasoning_depth: 2,
                        needs_narrower_probe: narrower,
                    };
                    Ok(serde_json::to_value(out).unwrap())
                }
                _ => Err(LlmError::Config("not scripted".into())),
            }
        }

        fn describe(&self) -> String {
            "scripted".into()
        }
    }

    /// A learner at the other end of the terminal: reads what has been printed
    /// and replies to whichever prompt is waiting.
    struct Learner<F: FnMut(&str) -> String> {
        screen: Rc<RefCell<Vec<u8>>>,
        pending: VecDeque<u8>,
        answer: F,
    }

    impl<F: FnMut(&str) -> String> Read for Learner<F> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.pending.is_empty() {
                let screen = String::from_utf8_lossy(&self.screen.borrow()).to_string();
                let reply = if screen.ends_with("Enter to skip: ") {
                    "4".to_string()
                } else if screen.ends_with("(:q to stop). ") {
                    String::new()
                } else {
                    (self.answer)(&screen)
                };
                self.pending.extend(reply.bytes());
                self.pending.push_back(b'\n');
            }
            let n = buf.len().min(self.pending.len());
            for b in buf.iter_mut().take(n) {
                *b = self.pending.pop_front().unwrap();
            }
            Ok(n)
        }
    }

    struct Screen(Rc<RefCell<Vec<u8>>>);

    impl Write for Screen {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.borrow_mut().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    struct Rig {
        store: Store,
        course: Course,
        llm: Scripted,
        clock: Rc<Cell<Ts>>,
        screen: Rc<RefCell<Vec<u8>>>,
    }

    impl Rig {
        fn new(cfg: EngineCfg) -> Rig {
            let mut store = Store::in_memory().unwrap();
            let id = store.create_course(&sample(), &cfg, &[], 0).unwrap();
            let course = store.load_course(id).unwrap();
            Rig { store, course, llm: Scripted::new(), clock: Rc::new(Cell::new(1_000)), screen: Rc::new(RefCell::new(Vec::new())) }
        }

        /// One sitting. Every clock reading is 20 seconds after the last.
        fn sit(&self, limit: usize, answer: impl FnMut(&str) -> String) -> (Summary, State) {
            let clock = self.clock.clone();
            let tick = move || {
                clock.set(clock.get() + 20_000);
                clock.get()
            };
            let waited = self.clock.clone();
            let pause = move |ms: i64| waited.set(waited.get() + ms);
            let mut session = Session::open(&self.store, &self.course, &self.llm, Box::new(tick), Box::new(pause)).unwrap();
            let mut input = std::io::BufReader::new(Learner { screen: self.screen.clone(), pending: VecDeque::new(), answer });
            session.run(&mut input, &mut Screen(self.screen.clone()), Some(limit)).unwrap();
            (std::mem::take(&mut session.summary), session.state.clone())
        }

        fn screen(&self) -> String {
            String::from_utf8_lossy(&self.screen.borrow()).to_string()
        }

        fn spans(&self) -> Vec<String> {
            let c = &self.course.content;
            c.kcs.iter().flat_map(|k| k.spans(&c.chunks)).map(str::to_string).collect()
        }
    }

    fn in_placement(screen: &str) -> bool {
        screen.rfind("[placement").is_some_and(|p| screen[p..].matches('[').count() == 1)
    }

    /// Source text reaches the screen only in a reveal, or after the episode
    /// it belongs to has closed with a pass.
    fn assert_no_premature_source(rig: &Rig) {
        let screen = rig.screen();
        let lines: Vec<&str> = screen.lines().collect();
        for span in rig.spans() {
            for (i, line) in lines.iter().enumerate().filter(|(_, l)| l.contains(span.as_str())) {
                // The nearest line above that is not itself a quoted span is the reveal's heading.
                let in_reveal = lines[..i].iter().rev().find(|l| !l.starts_with("  \"")).is_some_and(|l| l.contains("Here is what the source says"));
                assert!(in_reveal || line.starts_with("  source: "), "source text shown outside a reveal: {line}\n{screen}");
            }
        }
    }

    #[test]
    fn a_whole_course_runs_through_the_terminal_and_replays_exactly() {
        let rig = Rig::new(EngineCfg::default());
        // Knows nothing at placement, then answers well once taught.
        let learner = |screen: &str| if in_placement(screen) { "idk".to_string() } else { GOOD.to_string() };
        let mut last = None;
        for _ in 0..12 {
            let (_, state) = rig.sit(40, learner);
            last = Some(state);
            rig.clock.set(rig.clock.get() + 3 * 86_400_000);
        }
        let state = last.unwrap();
        let screen = rig.screen();
        assert!(screen.contains("Placement done"), "{screen}");
        assert!(screen.contains("Here is what the source says"), "unknown material is introduced from the source");
        assert_no_premature_source(&rig);

        // What is in the database reproduces the session's state and its review cache.
        let v = verify(&rig.store, &rig.course).unwrap();
        assert!(v.events > 10 && v.reviews > 4, "{v:?}");
        let (engine, replayed, records) = replay(&rig.store, &rig.course).unwrap();
        assert_eq!(replayed, state);

        // Mastery came from spaced, unprompted passes, and every review that
        // followed a reveal was rated a lapse.
        assert!(engine.mastered(&state), "{:?}", state.kcs.iter().map(|k| k.level).collect::<Vec<_>>());
        for st in &state.kcs {
            assert!(st.checks >= 2 && st.unprompted >= 1);
        }
        assert!(records.iter().filter(|r| r.told).all(|r| !r.recalled));
        assert!(records.iter().any(|r| r.predicted_r.is_some()), "later reviews carry a prediction to score");
    }

    #[test]
    fn the_grader_is_told_nothing_about_the_learner() {
        let rig = Rig::new(EngineCfg::default());
        rig.sit(12, |screen: &str| if in_placement(screen) { "idk".to_string() } else { GOOD.to_string() });
        let prompts = rig.llm.prompts.borrow();
        let graded: Vec<&String> = prompts.iter().filter(|p| p.0 == Role::Grader).map(|p| &p.1).collect();
        assert!(!graded.is_empty());
        for p in graded {
            for word in ["Memory state", "of 5", "stability", "lapses", "predicted recall", "placement", "confidence", "How sure", "Already asked"] {
                assert!(!p.contains(word), "grader prompt mentions '{word}':\n{p}");
            }
            assert!(p.contains(GOOD) && p.contains("Rubric:"));
        }
        // The prober, by contrast, is given the memory state and what was asked before.
        assert!(prompts.iter().any(|p| p.0 == Role::Prober && p.1.contains("Memory state:")));
    }

    #[test]
    fn a_question_that_gives_the_answer_away_is_never_shown() {
        let rig = Rig::new(EngineCfg { diag: elenchus_core::diagnostic::DiagCfg { enabled: false, ..Default::default() }, ..EngineCfg::default() });
        let leak = "Given that water boils at 100 C at sea level, what would you say about a kettle in Lima?";
        let hint = "What does a kettle do in Lima? Hint: think about the coast.";
        let double = "What does a kettle do in Lima? And why?";
        rig.llm.bad_questions.borrow_mut().extend([leak, hint, double].map(String::from));
        let (summary, _) = rig.sit(1, |_: &str| GOOD.to_string());
        let screen = rig.screen();
        for bad in [leak, hint, double] {
            assert!(!screen.contains(bad), "{screen}");
        }
        assert_eq!((summary.fallback_probes, summary.rejected_probes), (1, 1));
        assert!(screen.contains("boiling point"), "the template names the topic and nothing else: {screen}");
        assert_no_premature_source(&rig);
        // The rejections were explained to the model.
        let prompts = rig.llm.prompts.borrow();
        assert!(prompts.iter().any(|p| p.0 == Role::Prober && p.1.contains("rejected by an automatic check")));
    }

    #[test]
    fn a_flattering_grade_does_not_move_the_learner_forward() {
        let rig = Rig::new(EngineCfg { diag: elenchus_core::diagnostic::DiagCfg { enabled: false, ..Default::default() }, ..EngineCfg::default() });
        let (summary, state) = rig.sit(3, |_: &str| "flatter me".to_string());
        assert!(summary.overclaims >= 1);
        // Graded "correct" every time; never once counted as a pass.
        assert!(state.kcs.iter().all(|k| k.checks == 0 && k.level <= 1), "{:?}", state.kcs);
        let grader_calls = rig.llm.prompts.borrow().iter().filter(|p| p.0 == Role::Grader).count();
        assert!(grader_calls >= 2 * summary.overclaims, "an overclaim is retried once with the reason");
        assert!(rig.screen().contains("0 of 1 points shown in your words"));
        verify(&rig.store, &rig.course).unwrap();
    }

    #[test]
    fn not_knowing_leads_to_the_source_and_a_failed_model_call_records_nothing() {
        let rig = Rig::new(EngineCfg { diag: elenchus_core::diagnostic::DiagCfg { enabled: false, ..Default::default() }, ..EngineCfg::default() });
        // First question: give up. The source is shown, and the retest is answered well.
        let mut turn = 0;
        let (_, state) = rig.sit(2, |_: &str| {
            turn += 1;
            if turn == 1 { "idk".to_string() } else { GOOD.to_string() }
        });
        let events: Vec<Event> = rig.store.events(rig.course.id).unwrap().into_iter().map(|e| e.1).collect();
        let kinds: Vec<&str> = events
            .iter()
            .map(|e| match e.kind {
                EventKind::ProbeIssued { .. } => "probe",
                EventKind::GaveUp { .. } => "gave_up",
                EventKind::Told { .. } => "told",
                EventKind::AttemptGraded { .. } => "graded",
                _ => "other",
            })
            .collect();
        assert_eq!(kinds, ["probe", "gave_up", "told", "probe", "graded"]);
        assert_eq!((state.kcs[0].level, state.kcs[0].lapses), (1, 1), "passing a retest after a reveal is still a lapse");
        assert_no_premature_source(&rig);

        // A model that cannot be reached: the session stops and the log is untouched.
        struct Down;
        impl Llm for Down {
            fn complete(&self, _: &Request) -> Result<Value, LlmError> {
                Err(LlmError::Http("connection refused".into()))
            }
            fn describe(&self) -> String {
                "down".into()
            }
        }
        let before = rig.store.events(rig.course.id).unwrap().len();
        let mut session = Session::open(&rig.store, &rig.course, &Down, Box::new(|| 10_000_000), Box::new(|_| {})).unwrap();
        let mut out = Vec::new();
        session.run(&mut std::io::empty(), &mut out, None).unwrap();
        assert!(String::from_utf8_lossy(&out).contains("Nothing was recorded"));
        assert_eq!(rig.store.events(rig.course.id).unwrap().len(), before);
    }

    #[test]
    fn durations_read_naturally() {
        assert_eq!(human(45_000), "45 seconds");
        assert_eq!(human(600_000), "10 minutes");
        assert_eq!(human(3 * 3_600_000), "3.0 hours");
        assert_eq!(human(4 * 86_400_000 + 43_200_000), "4.5 days");
    }
}
