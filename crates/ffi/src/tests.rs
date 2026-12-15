use super::*;
use meno_engine::llm::Request;
use std::sync::atomic::{AtomicI64, Ordering};

const DAY: i64 = 86_400_000;
const T0: i64 = 1_800_000_000_000;

const QUORUM: &str = "Any two majorities of the same cluster always share at least one server, and because each server grants only one vote in a term that shared server cannot back both candidates.";
const HALF_QUORUM: &str = "Two majorities of the same cluster always share a server.";

fn model(provider: Provider) -> ModelConfig {
    ModelConfig { provider, api_key: None, model: None, base_url: None, refusal_fallback: true,
                  reasoning_effort: None, service_tier: None }
}

/// An engine on a clock the test moves. Each reading advances it 20 seconds.
fn engine(db_path: Option<String>) -> (Arc<Engine>, Arc<AtomicI64>) {
    let t = Arc::new(AtomicI64::new(T0));
    let clock = t.clone();
    let config = EngineConfig { db_path, model: model(Provider::Offline) };
    let e = Engine::with_clock(config, Box::new(move || clock.fetch_add(20_000, Ordering::SeqCst) + 20_000)).unwrap();
    (e, t)
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("meno-ffi-{name}-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn probe(step: StudyStep) -> ProbeView {
    match step {
        StudyStep::Probe { probe } => probe,
        other => panic!("expected a question, got {other:?}"),
    }
}

fn closed(result: SubmitResult) -> ClosedEpisode {
    match result.outcome {
        SubmitOutcome::Closed { episode } => episode,
        other => panic!("expected a closed episode, got {other:?}"),
    }
}

fn next(result: SubmitResult) -> StudyStep {
    match result.outcome {
        SubmitOutcome::Next { step } => step,
        other => panic!("expected a next step, got {other:?}"),
    }
}

/// A fresh sample course with placement already skipped.
fn started() -> (Arc<Engine>, Arc<AtomicI64>, ProbeView) {
    let (e, t) = engine(None);
    e.course_add_sample(false).unwrap();
    assert!(matches!(e.study_next().unwrap(), StudyStep::Placement { .. }));
    let first = probe(e.study_skip_placement().unwrap());
    (e, t, first)
}

#[test]
fn nothing_can_be_studied_before_there_is_a_course() {
    let (e, _) = engine(None);
    assert_eq!(e.course_list().unwrap(), vec![]);
    assert!(matches!(e.study_next(), Err(MenoError::Failed { .. })));
    assert!(matches!(e.map_get(), Err(MenoError::Failed { .. })));
    assert!(e.model_status().ready);
}

#[test]
fn placement_asks_without_feedback_and_then_gives_way_to_study() {
    let (e, _) = engine(None);
    let course = e.course_add_sample(false).unwrap();
    assert!(course.placement && course.active && !course.started);
    assert_eq!((course.title.as_str(), course.provenance, course.components), ("Raft consensus", Provenance::Source, 6));

    let StudyStep::Placement { probe: q, number, limit } = e.study_next().unwrap() else { panic!("expected placement") };
    assert_eq!((q.purpose, number, limit), (Purpose::Placement, 1, 12));
    // Asking again does not issue a second question.
    assert_eq!(e.study_next().unwrap(), StudyStep::Placement { probe: q, number, limit });

    // An answer in placement is not marked, and the next question follows.
    let r = e.study_submit(QUORUM.into(), Some(5), 9_000).unwrap();
    assert_eq!((r.attempt.clone(), r.placement.clone()), (None, None));
    assert!(matches!(next(r), StudyStep::Placement { number: 2, .. }));

    // Not knowing, all the way down, settles it: nothing is known, so study opens with the source.
    let mut settled = None;
    for _ in 0..12 {
        let r = e.study_give_up(2_000).unwrap();
        if let Some(p) = r.placement.clone() {
            settled = Some((p, next(r)));
            break;
        }
    }
    let (placed, step) = settled.expect("placement ends within its limit");
    assert_eq!(placed.components, 6);
    assert!(matches!(step, StudyStep::Tell { .. } | StudyStep::Probe { .. }), "{step:?}");
    assert!(!e.course_list().unwrap()[0].placement);
}

#[test]
fn an_episode_runs_question_source_retest_and_reports_what_changed() {
    let (e, _, q) = started();
    assert_eq!((q.kc.slug.as_str(), q.purpose, q.depth, q.retest, q.kc.level, q.kc.recall), ("quorum-intersection", Purpose::Introduce, 0, false, 0, None));
    assert_eq!(q.kc.title, "Quorum intersection");
    assert_eq!(probe(e.study_next().unwrap()), q, "an unanswered question is returned again, not reissued");

    // "I don't know" leads to the source, which stays on screen until acknowledged.
    let r = e.study_give_up(4_000).unwrap();
    assert_eq!(r.attempt, None);
    let StudyStep::Tell { tell } = next(r) else { panic!("expected the source") };
    assert_eq!((tell.reason, tell.rubric.len(), tell.triggered.clone()), (TellReason::GaveUp, 2, None));
    assert_eq!(tell.turns.len(), 1);
    assert_eq!((tell.turns[0].verdict, tell.turns[0].question.as_str()), (Verdict::GaveUp, q.question.as_str()));
    assert_eq!(e.study_next().unwrap(), StudyStep::Tell { tell: tell.clone() });

    // The passage is the source's own words, whole sentences, with the evidence marked.
    let map = e.map_get().unwrap();
    assert!(!tell.source.is_empty());
    for p in &tell.source {
        let text: String = p.segments.iter().map(|s| s.text.as_str()).collect();
        assert!(text.ends_with(['.', '!', '?']) && text.starts_with(char::is_uppercase), "{text:?}");
        assert!(p.segments.iter().any(|s| s.evidence));
        assert_eq!(map.nodes[0].source.iter().filter(|m| m.segments == p.segments).count(), 1);
    }
    assert!(!map.nodes[0].source_locked, "a source that has been shown is no longer a spoiler");

    // The retest asks from another angle; passing it still closes as a lapse.
    let retest = probe(e.study_ack_tell().unwrap());
    assert!(retest.retest && retest.question != q.question && retest.turns.len() == 1);
    let r = e.study_submit(QUORUM.into(), Some(4), 30_000).unwrap();
    assert_eq!(r.attempt, Some(AttemptView { correction: None, verdict: Verdict::Pass, hits: 2, points: 2 }));
    let ep = closed(r);
    assert_eq!((ep.rating, ep.recalled, ep.told, ep.level_before, ep.level_after), (Rating::Again, false, true, 0, 1));
    assert_eq!(ep.kc.level_label, "Heard of it");
    assert_eq!((ep.question.as_str(), ep.answer.as_deref()), (retest.question.as_str(), Some(QUORUM)));
    assert!(ep.rubric.iter().all(|c| c.hit && c.point.is_some()), "the source was shown, so the rubric can be spelt out");
    assert!(ep.source.is_empty(), "the passage was already shown in the reveal");
    // A lapse comes back within minutes, not days.
    assert!(ep.next_due_ms.is_some_and(|d| (d - ep.now_ms).abs() < 10 * 60_000), "{:?} vs {}", ep.next_due_ms, ep.now_ms);
    assert_eq!(ep.progress.outcomes, vec![false]);
    assert_eq!(ep.turns.len(), 1, "the earlier exchange, without the closing answer");

    let summary = e.study_end().unwrap();
    // Three questions were put: the placement one that was skipped, the first, and the retest.
    assert_eq!((summary.questions, summary.episodes, summary.recalled, summary.components), (3, 1, 0, 6));
    assert_eq!(e.study_end().unwrap().episodes, 0, "ending a sitting starts the count afresh");
}

#[test]
fn a_partial_answer_is_narrowed_and_a_pass_unlocks_the_source() {
    let (e, t, _) = started();
    closed(e.study_submit(QUORUM.into(), None, 30_000).unwrap());
    t.fetch_add(3 * DAY, Ordering::SeqCst);
    let q = probe(e.study_practise(0).unwrap());
    assert_eq!((q.purpose, q.depth, q.max_depth), (Purpose::Review, 0, 2));
    assert!(q.kc.recall.is_some_and(|r| r > 0.5 && r < 1.0));

    let r = e.study_submit(HALF_QUORUM.into(), Some(2), 20_000).unwrap();
    assert_eq!(r.attempt, Some(AttemptView { correction: None, verdict: Verdict::Vague, hits: 1, points: 2 }));
    let narrower = probe(next(r));
    assert_eq!((narrower.depth, narrower.retest), (1, false));
    assert_eq!(narrower.turns, vec![Turn { question: q.question.clone(), answer: HALF_QUORUM.into(), verdict: Verdict::Vague, hits: 1, points: 2 }]);

    let ep = closed(e.study_submit(QUORUM.into(), None, 20_000).unwrap());
    assert_eq!((ep.rating, ep.recalled, ep.told), (Rating::Hard, true, false));
    assert_eq!(ep.rubric.iter().map(|c| c.hit).collect::<Vec<_>>(), vec![true, true]);
    assert!(!ep.source.is_empty(), "recalled without a reveal, so the passage can now be shown");
    assert_eq!(ep.progress.outcomes, vec![true, true]);
}

#[test]
fn a_model_that_cannot_be_reached_loses_nothing() {
    let (e, _, q) = started();
    // No key: the status says so, and the call that needs the model fails with the same words.
    let status = e.set_model(model(Provider::Anthropic));
    assert!(!status.ready && status.problem.as_deref().is_some_and(|p| p.contains("API key")));
    let events = |e: &Engine| e.engine_replay().unwrap().events;
    let before = events(&e);
    let err = e.study_submit(QUORUM.into(), None, 5_000).unwrap_err();
    assert_eq!(err, MenoError::NotConfigured { message: status.problem.unwrap() });
    assert_eq!(events(&e), before, "a failed grade records nothing");
    assert_eq!(probe(e.study_next().unwrap()), q, "the question still waits");

    // A server that is not there is a model failure, and still nothing is recorded.
    let mut local = model(Provider::OpenAiCompatible);
    assert!(!e.set_model(local.clone()).ready, "an OpenAI-compatible server needs a model name");
    local.model = Some("local-model".into());
    local.base_url = Some("http://127.0.0.1:9/v1".into());
    assert!(e.set_model(local).ready);
    assert!(matches!(e.study_submit(QUORUM.into(), None, 5_000), Err(MenoError::Model { .. })));
    assert_eq!(events(&e), before);

    // With a model again, the same answer goes through.
    assert_eq!(e.set_model(model(Provider::Offline)).description, offline::DESCRIPTION);
    let ep = closed(e.study_submit(QUORUM.into(), None, 5_000).unwrap());
    assert!(ep.recalled);

    // The answer is kept even if the following question cannot be written.
    e.set_model(model(Provider::Anthropic));
    assert!(matches!(e.study_next(), Err(MenoError::NotConfigured { .. })));
}

#[test]
fn the_map_shows_every_state_and_what_may_be_practised() {
    let (e, _) = engine(None);
    let course = e.course_add_sample(true).unwrap();
    assert!(course.started && !course.placement);
    assert_eq!((course.mastered, course.due, course.ready_new, course.unstarted), (2, 3, 1, 1));

    let map = e.map_get().unwrap();
    let status = |slug: &str| map.nodes.iter().find(|n| n.kc.slug == slug).unwrap();
    assert_eq!(status("quorum-intersection").status, NodeStatus::Mastered);
    assert_eq!(status("term-numbers").status, NodeStatus::Inferred);
    assert_eq!(status("log-matching").status, NodeStatus::Due);
    assert_eq!(status("commit-current-term").status, NodeStatus::New);

    // Prerequisites come before dependents, and layers follow the edges.
    assert_eq!(map.edges.len(), 7);
    let node = |id: u32| map.nodes.iter().find(|n| n.kc.id == id).unwrap();
    for edge in &map.edges {
        assert!(node(edge.prereq).order < node(edge.dependent).order && node(edge.prereq).layer < node(edge.dependent).layer);
        assert!(edge.weight > 0.0 && edge.weight <= 1.0);
    }
    assert_eq!(status("quorum-intersection").layer, 0);

    // What has not been studied keeps its source locked; an inferred component has a belief to show.
    let inferred = status("term-numbers");
    assert!(inferred.source_locked && inferred.kc.inferred && inferred.belief.is_some_and(|b| b > 0.8));
    assert!(status("commit-current-term").source_locked && !status("log-matching").source_locked);
    let mastered = status("quorum-intersection");
    assert!(mastered.gates.unprompted && mastered.stability_days.is_some_and(|s| s > 5.0) && mastered.due_ms.is_some_and(|d| d > map.now_ms));
    assert!(map.nodes.iter().all(|n| !n.source.is_empty()));
    assert!(map.log_loss.is_some() && map.scored > 0 && map.fire_trust.is_some());
    assert!((map.target_recall - 0.9).abs() < 1e-6);

    // Practising a component out of turn asks about that component.
    assert!(status("log-matching").can_practise);
    let q = probe(e.study_practise(status("log-matching").kc.id).unwrap());
    assert_eq!((q.kc.slug.as_str(), q.purpose), ("log-matching", Purpose::Review));
    assert!(matches!(e.study_practise(99), Err(MenoError::Failed { .. })));

    // The engine's reports on itself.
    let cal = e.engine_calibrate().unwrap();
    assert!(cal.scored > 0 && cal.log_loss.is_some() && cal.bins.iter().map(|b| b.n).sum::<u32>() == cal.scored);
    let fit = e.engine_optimise().unwrap();
    assert_eq!((fit.outcome, fit.needed), (OptimiseOutcome::TooFew, 400));
    let replayed = e.engine_replay().unwrap();
    assert!(replayed.events > 30 && replayed.reviews > 10);
}

#[test]
fn a_dependent_that_is_passed_refreshes_its_prerequisites() {
    let (e, _) = engine(None);
    e.course_add_sample(true).unwrap();
    let map = e.map_get().unwrap();
    let id = |slug: &str| map.nodes.iter().find(|n| n.kc.slug == slug).unwrap().kc.id;
    probe(e.study_practise(id("leader-completeness")).unwrap());
    let course = offline::sample_course();
    let answer = course.kcs[id("leader-completeness") as usize].rubric.iter().map(|r| r.point.as_str()).collect::<Vec<_>>().join(" ");
    let r = e.study_submit(answer, None, 20_000).unwrap();
    let ep = closed(r);
    assert!(ep.recalled, "{ep:?}");
    let mut credited: Vec<&str> = ep.credited.iter().map(|c| c.title.as_str()).collect();
    credited.sort_unstable();
    assert!(credited.contains(&"Log matching") && credited.contains(&"Quorum intersection"), "{credited:?}");
    assert!(ep.credited.iter().all(|c| c.fraction > 0.0 && c.fraction <= 1.0));
}

struct Heard(Mutex<Vec<IngestProgress>>);

impl IngestListener for Heard {
    fn progress(&self, event: IngestProgress) {
        self.0.lock().unwrap().push(event);
    }
}

#[test]
fn a_file_becomes_a_course_in_a_database_that_outlives_the_engine() {
    let dir = scratch("file");
    let db = dir.join("nested").join("meno.db");
    let notes = dir.join("boiling-water.md");
    std::fs::write(
        &notes,
        "Water boils when its vapour pressure equals the pressure of the air around it. \
         Air pressure falls as you climb, so water boils at a lower temperature on a mountain than at the coast. \
         Food therefore takes longer to cook at altitude, because the water never gets as hot. \
         A pressure cooker raises the pressure inside the pot, which raises the boiling point and shortens cooking time.",
    )
    .unwrap();

    let heard = Arc::new(Heard(Mutex::new(Vec::new())));
    let first_question = {
        let (e, _) = engine(Some(db.to_string_lossy().into()));
        assert!(!e.is_temporary() && e.database_path() == db.to_string_lossy());
        e.course_add_sample(false).unwrap();
        let course = e.course_create(CourseSource::File { path: notes.to_string_lossy().into() }, heard.clone()).unwrap();
        assert_eq!((course.title.as_str(), course.components, course.provenance, course.active), ("boiling water", 4, Provenance::Source, true));
        let seen = heard.0.lock().unwrap().clone();
        assert!(matches!(seen[0], IngestProgress::Reading { .. }));
        assert_eq!(seen.last(), Some(&IngestProgress::Verified { components: 4, links: 3 }));

        // The offline model cannot write a source, and a file that is not text is refused; neither leaves a course behind.
        let err = e.course_create(CourseSource::Topic { topic: "how rainbows form".into() }, heard.clone()).unwrap_err();
        assert!(matches!(err, MenoError::NotConfigured { .. }), "{err:?}");
        let err = e.course_create(CourseSource::File { path: dir.join("missing.txt").to_string_lossy().into() }, heard.clone()).unwrap_err();
        assert!(matches!(err, MenoError::Failed { .. }));
        let list = e.course_list().unwrap();
        assert_eq!(list.iter().map(|c| (c.title.as_str(), c.active)).collect::<Vec<_>>(), vec![("Raft consensus", false), ("boiling water", true)]);

        // Study the new course a little: a partial answer, left hanging.
        e.study_next().unwrap();
        let q = probe(e.study_skip_placement().unwrap());
        let r = e.study_submit("Water boils when vapour pressure equals the air pressure".into(), None, 8_000).unwrap();
        (q.question, r)
    };

    // A new engine on the same file finds everything, mid-episode included.
    assert!(db.exists());
    let (e, _) = engine(Some(db.to_string_lossy().into()));
    let list = e.course_list().unwrap();
    assert_eq!(list.len(), 2);
    assert!(list[1].active, "the newest course is the one opened");
    let replayed = e.engine_replay().unwrap();
    assert!(replayed.events >= 3);
    if !matches!(first_question.1.outcome, SubmitOutcome::Closed { .. }) {
        let again = e.study_next().unwrap();
        let turns = match &again {
            StudyStep::Probe { probe } => &probe.turns,
            StudyStep::Tell { tell } => &tell.turns,
            other => panic!("{other:?}"),
        };
        assert_eq!(turns.last().map(|t| t.question.as_str()), Some(first_question.0.as_str()), "the open episode's exchanges are read back");
    }

    // Switching course switches what is studied.
    let raft = e.course_select(list[0].id).unwrap();
    assert!(raft.active && raft.placement);
    assert!(matches!(e.study_next().unwrap(), StudyStep::Placement { .. }));
    assert_eq!(e.map_get().unwrap().course.title, "Raft consensus");
    assert!(e.course_select(999).is_err());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_temporary_database_goes_with_its_engine() {
    let (e, _) = engine(None);
    e.course_add_sample(true).unwrap();
    e.study_next().unwrap();
    let path = PathBuf::from(e.database_path());
    assert!(e.is_temporary() && path.exists());
    drop(e);
    assert!(!path.exists());
    assert!(!PathBuf::from(format!("{}-wal", path.display())).exists());
}

#[test]
fn when_everything_is_done_the_sitting_idles_with_a_summary() {
    let (e, _) = engine(None);
    e.course_add_sample(true).unwrap();
    let full = |q: &ProbeView| -> String {
        let course = offline::sample_course();
        course.kcs[q.kc.id as usize].rubric.iter().map(|r| r.point.as_str()).collect::<Vec<_>>().join(" ")
    };
    let mut idle = None;
    let mut step = e.study_next().unwrap();
    for _ in 0..60 {
        step = match step {
            StudyStep::Idle { idle: i } => {
                idle = Some(i);
                break;
            }
            StudyStep::Tell { .. } => e.study_ack_tell().unwrap(),
            StudyStep::Probe { probe } | StudyStep::Placement { probe, .. } => match e.study_submit(full(&probe), Some(4), 10_000).unwrap().outcome {
                SubmitOutcome::Closed { .. } => e.study_next().unwrap(),
                SubmitOutcome::Next { step } => step,
                SubmitOutcome::NextFailed { message } => panic!("{message}"),
            },
        };
    }
    let idle = idle.expect("the queue empties");
    assert!(idle.summary.episodes >= 3 && idle.summary.recalled >= 3);
    assert_eq!(idle.progress.outcomes.len() as u32, idle.summary.episodes);
    assert!(idle.until_ms.is_some_and(|u| u > idle.now_ms));
    assert_eq!(idle.progress.due, 0);
}

#[test]
fn direct_text_builds_a_grounded_source_course() {
    let (e, _) = engine(None);
    let heard = Arc::new(Heard(Mutex::new(Vec::new())));
    let course = e
        .course_create(
            CourseSource::Text {
                title: Some("Boiling notes".into()),
                origin: "Pasted notes".into(),
                text: "Water boils when its vapour pressure equals the pressure of the air around it. \
                       Air pressure falls as you climb, so water boils at a lower temperature on a mountain than at the coast. \
                       Food therefore takes longer to cook at altitude, because the water never gets as hot. \
                       A pressure cooker raises the pressure inside the pot, which raises the boiling point and shortens cooking time."
                    .into(),
            },
            heard.clone(),
        )
        .unwrap();
    assert_eq!((course.title.as_str(), course.origin.as_str(), course.provenance, course.components, course.active), ("Boiling notes", "Pasted notes", Provenance::Source, 4, true));
    let seen = heard.0.lock().unwrap().clone();
    assert!(matches!(seen.first(), Some(IngestProgress::Chunked { .. })));
    assert_eq!(seen.last(), Some(&IngestProgress::Verified { components: 4, links: 3 }));
}

/// The offline tutor, slowed down, counting the questions it writes while the
/// thread that drives the engine waits for them.
struct Watched {
    driver: std::thread::ThreadId,
    waited_for: std::sync::atomic::AtomicUsize,
}

impl Llm for Watched {
    fn offline_notes(&self) -> bool { true }
    fn complete(&self, req: &Request) -> Result<serde_json::Value, LlmError> {
        if req.role == Role::Prober {
            if std::thread::current().id() == self.driver {
                self.waited_for.fetch_add(1, Ordering::SeqCst);
            }
            // Long enough for the answer to arrive while the question is still being written.
            std::thread::sleep(Duration::from_millis(20));
        }
        OfflineTutor::new().complete(req)
    }

    fn describe(&self) -> String {
        "watched".into()
    }
}

#[test]
fn the_next_question_is_written_while_the_learner_answers() {
    // Sit the same scripted session with and without questions written ahead.
    let sit = |ahead: bool| {
        let (e, _) = engine(None);
        e.course_add_sample(false).unwrap();
        let watched = Arc::new(Watched { driver: std::thread::current().id(), waited_for: Default::default() });
        e.llm.write().unwrap().0 = watched.clone();
        let waited = || watched.waited_for.load(Ordering::SeqCst);
        let full = |q: &ProbeView| -> String {
            let course = offline::sample_course();
            course.kcs[q.kc.id as usize].rubric.iter().map(|r| r.point.as_str()).collect::<Vec<_>>().join(" ")
        };

        let mut shown = vec![e.study_next().unwrap()];
        if !ahead {
            lock(&e.study).as_mut().unwrap().ctl.ahead = None;
        }
        let mut waited_in_placement = 0;
        for turn in 0..30 {
            let step = match shown.last().unwrap() {
                StudyStep::Idle { .. } => break,
                StudyStep::Tell { .. } => e.study_ack_tell().unwrap(),
                StudyStep::Probe { probe } | StudyStep::Placement { probe, .. } => {
                    let r = if turn % 3 == 0 { e.study_give_up(2_000) } else { e.study_submit(full(probe), None, 9_000) };
                    match r.unwrap().outcome {
                        SubmitOutcome::Closed { .. } => e.study_next().unwrap(),
                        SubmitOutcome::Next { step } => step,
                        SubmitOutcome::NextFailed { message } => panic!("{message}"),
                    }
                }
            };
            if matches!(step, StudyStep::Placement { .. }) {
                waited_in_placement = waited();
            }
            shown.push(step);
        }
        (shown, waited_in_placement, waited())
    };

    let (with, in_placement, in_all) = sit(true);
    let (without, every_placement_question, every_question) = sit(false);
    assert!(with.iter().filter(|s| matches!(s, StudyStep::Placement { .. })).count() >= 3, "{with:?}");
    assert_eq!(with, without, "writing ahead changes nothing that is shown");
    assert_eq!(in_placement, 1, "after the first, every placement question was ready when its answer came in");
    assert!(every_placement_question >= 3 && in_all < every_question, "{in_all} of {every_question}");
}

/// The offline tutor with no grader to reach: anything that asks for an
/// answer to be marked by a model fails.
struct NoGrader;

impl Llm for NoGrader {
    fn complete(&self, req: &Request) -> Result<serde_json::Value, LlmError> {
        if req.role == Role::Grader {
            return Err(LlmError::Http("no grader".into()));
        }
        OfflineTutor::new().complete(req)
    }

    fn describe(&self) -> String {
        "no grader".into()
    }
}

#[test]
fn an_answer_can_be_picked_and_is_marked_without_a_model() {
    let sit = |option: u32| {
        let (e, _, first) = started();
        assert!(first.options.is_empty());
        e.set_multiple_choice(true);
        // The question already waiting was asked for a written answer, and stays that way.
        assert!(e.study_choose(0, None, 1_000).is_err());
        closed(e.study_submit(QUORUM.into(), None, 9_000).unwrap());

        let q = probe(e.study_next().unwrap());
        assert_eq!(q.options.len(), 4, "{q:?}");
        e.llm.write().unwrap().0 = Arc::new(NoGrader);
        assert!(e.study_choose(4, None, 1_000).is_err(), "only what was offered can be picked");
        let result = e.study_choose(option, Some(4), 5_000).unwrap();
        (e, q, result)
    };

    let mut right = 0;
    for option in 0..4 {
        let (e, q, result) = sit(option);
        let picked = q.options[option as usize].clone();
        let attempt = result.attempt.clone().expect("a pick is marked");
        if attempt.verdict == Verdict::Pass {
            right += 1;
            let episode = closed(result);
            // Recognising the answer is not explaining it: Good, never Easy.
            assert_eq!((episode.rating, episode.recalled, episode.answer), (Rating::Good, true, Some(picked)));
            assert_eq!((attempt.hits, attempt.points), (1, 1));
            // Turned off, the next question is one to write an answer to.
            e.set_multiple_choice(false);
            assert!(probe(e.study_next().unwrap()).options.is_empty());
        } else {
            assert_eq!((attempt.verdict, attempt.hits, attempt.points), (Verdict::Wrong, 0, 1));
            // A new concept got wrong goes to the source, which shows the words of the answer picked.
            let StudyStep::Tell { tell } = next(result) else { panic!("expected the source") };
            assert_eq!((tell.kc.id, tell.turns.last().map(|t| t.answer.clone())), (q.kc.id, Some(picked)));
        }
    }
    assert_eq!(right, 1, "exactly one of the four is right");
}

const BOILING: &str = "Water boils when its vapour pressure equals the pressure of the air around it. \
     Air pressure falls as you climb, so water boils at a lower temperature on a mountain than at the coast. \
     Food therefore takes longer to cook at altitude, because the water never gets as hot. \
     A pressure cooker raises the pressure inside the pot, which raises the boiling point and shortens cooking time.";

fn boiling() -> CourseSource {
    CourseSource::Text { title: Some("Boiling".into()), origin: "Pasted notes".into(), text: BOILING.into() }
}

#[test]
fn a_course_is_renamed_archived_restored_and_deleted() {
    let dir = scratch("manage");
    let db = dir.join("meno.db");
    let heard = Arc::new(Heard(Mutex::new(Vec::new())));
    let titles = |e: &Engine| e.course_list().unwrap().into_iter().map(|c| (c.title, c.active)).collect::<Vec<_>>();
    let (raft, boil) = {
        let (e, _) = engine(Some(db.to_string_lossy().into()));
        let raft = e.course_add_sample(false).unwrap().id;
        let boil = e.course_create(boiling(), heard.clone()).unwrap().id;

        // A sitting is open on the course being renamed; it goes on under the new name.
        e.study_next().unwrap();
        let asked = probe(e.study_skip_placement().unwrap()).question;
        let renamed = e.course_rename(boil, "  Boiling  at altitude ".into()).unwrap();
        assert_eq!((renamed.title.as_str(), renamed.active), ("Boiling at altitude", true));
        assert_eq!(e.map_get().unwrap().course.title, "Boiling at altitude");
        assert_eq!(probe(e.study_next().unwrap()).question, asked, "the waiting question is still waiting");
        assert!(e.course_rename(boil, "   ".into()).is_err() && e.course_rename(999, "x".into()).is_err());

        // Archiving the active course hands over to the newest one left.
        e.course_archive(boil).unwrap();
        assert_eq!(titles(&e), vec![("Raft consensus".to_string(), true)]);
        assert_eq!(e.course_archived().unwrap(), vec![ArchivedCourse { id: boil, title: "Boiling at altitude".into(), origin: "Pasted notes".into() }]);
        assert!(matches!(e.study_next().unwrap(), StudyStep::Placement { .. }), "study moved to the remaining course");
        assert!(e.course_select(boil).unwrap_err().to_string().contains("archived"));
        (raft, boil)
    };

    // The archive outlives the engine, and an archived course is not the one opened.
    let (e, _) = engine(Some(db.to_string_lossy().into()));
    assert_eq!(titles(&e), vec![("Raft consensus".to_string(), true)]);
    // Restored, it is as it was left: placement skipped, one question asked.
    let back = e.course_restore(boil).unwrap();
    assert!(!back.active && !back.placement);
    assert_eq!(e.course_list().unwrap().len(), 2);
    assert!(e.course_archived().unwrap().is_empty());

    // Deleting the active course removes it and its history, and nothing else.
    e.course_select(boil).unwrap();
    e.study_next().unwrap();
    e.course_delete(boil).unwrap();
    assert_eq!(titles(&e), vec![("Raft consensus".to_string(), true)]);
    assert!(e.course_delete(boil).is_err() && e.course_restore(boil).is_err());
    assert!(e.engine_replay().unwrap().events >= 1, "the other course's log is intact");

    // With the last course gone there is nothing to study, and a restored one steps in.
    e.course_archive(raft).unwrap();
    assert!(e.course_list().unwrap().is_empty() && e.study_next().is_err());
    assert!(e.course_restore(raft).unwrap().active);
    e.study_next().unwrap();
    std::fs::remove_dir_all(&dir).ok();
}

/// The offline model, held at the door of every extraction until it is let in.
struct Gated {
    open: Mutex<bool>,
    changed: std::sync::Condvar,
    waiting: std::sync::atomic::AtomicUsize,
}

impl Gated {
    fn new() -> Arc<Self> {
        Arc::new(Self { open: Mutex::new(false), changed: Default::default(), waiting: Default::default() })
    }

    fn wait_until_asked(&self) {
        while self.waiting.load(Ordering::SeqCst) == 0 {
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn let_in(&self) {
        *self.open.lock().unwrap() = true;
        self.changed.notify_all();
    }
}

impl Llm for Gated {
    fn offline_notes(&self) -> bool { true }
    fn complete(&self, req: &Request) -> Result<serde_json::Value, LlmError> {
        if req.role == Role::Extractor {
            self.waiting.fetch_add(1, Ordering::SeqCst);
            let mut open = self.open.lock().unwrap();
            while !*open {
                open = self.changed.wait(open).unwrap();
            }
        }
        OfflineTutor::new().complete(req)
    }

    fn describe(&self) -> String {
        "gated".into()
    }
}

#[test]
fn a_course_builds_while_another_is_studied_and_does_not_take_its_place() {
    let (e, _, first) = started();
    let gate = Gated::new();
    e.llm.write().unwrap().0 = gate.clone();
    let heard = Arc::new(Heard(Mutex::new(Vec::new())));

    let builder = {
        let (e, heard) = (e.clone(), heard.clone());
        std::thread::spawn(move || e.course_build(boiling(), heard))
    };
    gate.wait_until_asked();

    // The build is with the model. Study goes on, and reads are answered.
    let r = e.study_submit(QUORUM.into(), None, 9_000).unwrap();
    assert_eq!(r.attempt.map(|a| a.verdict), Some(Verdict::Pass), "{}", first.question);
    assert_eq!(e.course_list().unwrap().len(), 1);
    e.map_get().unwrap();

    gate.let_in();
    let built = builder.join().unwrap().unwrap();
    assert_eq!((built.title.as_str(), built.active), ("Boiling", false), "the course being studied stays the active one");
    assert_eq!(e.course_list().unwrap().iter().map(|c| (c.title.as_str(), c.active)).collect::<Vec<_>>(), vec![("Raft consensus", true), ("Boiling", false)]);
    assert_eq!(e.map_get().unwrap().course.title, "Raft consensus");
    assert!(matches!(heard.0.lock().unwrap().last(), Some(IngestProgress::Verified { .. })));

    // With no course to interrupt, a built course is the one studied.
    let (fresh, _) = engine(None);
    assert!(fresh.course_build(boiling(), heard).unwrap().active);
    fresh.study_next().unwrap();
}

#[test]
fn a_cancelled_build_stores_nothing() {
    let (e, _, _) = started();
    let gate = Gated::new();
    e.llm.write().unwrap().0 = gate.clone();
    let heard = Arc::new(Heard(Mutex::new(Vec::new())));
    let build = |e: &Arc<Engine>| {
        let (e, heard) = (e.clone(), heard.clone());
        std::thread::spawn(move || e.course_build(boiling(), heard))
    };

    // Called off while the model is writing: the answer arrives and is dropped.
    let first = build(&e);
    gate.wait_until_asked();
    e.course_build_cancel();
    gate.let_in();
    let err = first.join().unwrap().unwrap_err();
    assert!(err.to_string().contains("cancelled"), "{err}");
    assert_eq!(e.course_list().unwrap().len(), 1, "nothing was stored");
    assert!(!heard.0.lock().unwrap().iter().any(|p| matches!(p, IngestProgress::Verified { .. })));

    // Cancelling when nothing is being built does no harm, and the next build goes through.
    e.course_build_cancel();
    assert_eq!(build(&e).join().unwrap().unwrap().title, "Boiling");
    assert_eq!(e.course_list().unwrap().len(), 2);

    // Called off before it reaches the model: a part-way source is never sent.
    struct CancelOnChunked(Arc<Engine>);
    impl IngestListener for CancelOnChunked {
        fn progress(&self, event: IngestProgress) {
            if matches!(event, IngestProgress::Chunked { .. }) {
                self.0.course_build_cancel();
            }
        }
    }
    let asked = gate.waiting.load(Ordering::SeqCst);
    assert!(e.course_build(boiling(), Arc::new(CancelOnChunked(e.clone()))).is_err());
    assert_eq!(gate.waiting.load(Ordering::SeqCst), asked, "the model was not called");
    assert_eq!(e.course_list().unwrap().len(), 2);
}

/// The offline tutor, except that a second marking passes any answer that
/// says the majorities share a server.
struct Lenient;

impl Llm for Lenient {
    fn offline_notes(&self) -> bool { true }
    fn complete(&self, req: &Request) -> Result<serde_json::Value, LlmError> {
        if req.role == Role::Grader && req.user.contains("Second marking.") && req.user.contains("share a server") {
            return Ok(serde_json::json!({
                "question_checks": [{ "criterion": "The two majorities overlap.", "learner_quote": "share a server" }],
                "rubric_hits": [{ "point": 0, "learner_quote": "share a server" }], "contradiction": "", "misconception_hit": null,
                "correctness": "correct", "reasoning_depth": 2, "answer_completeness": 1.0, "needs_narrower_probe": false,
            }));
        }
        OfflineTutor::new().complete(req)
    }

    fn describe(&self) -> String {
        "lenient".into()
    }
}

#[test]
fn a_disputed_grade_is_marked_again_and_a_pass_rewrites_the_episode_by_appending() {
    // A review marked partial, then passed on the narrower question: Hard.
    let harsh = |lenient: bool| {
        let dir = scratch(if lenient { "dispute-upheld" } else { "dispute-stands" });
        let (e, t) = engine(Some(dir.join("meno.db").to_string_lossy().into()));
        e.course_add_sample(false).unwrap();
        e.study_next().unwrap();
        e.study_skip_placement().unwrap();
        if lenient {
            e.llm.write().unwrap().0 = Arc::new(Lenient);
        }
        let first = closed(e.study_submit(QUORUM.into(), None, 30_000).unwrap());
        assert!(!first.can_dispute && first.can_explain, "a pass leaves nothing to dispute");
        assert!(matches!(e.study_dispute(None), Err(MenoError::Failed { .. })));
        t.fetch_add(3 * DAY, Ordering::SeqCst);
        let q = probe(e.study_practise(0).unwrap());
        next(e.study_submit(HALF_QUORUM.into(), Some(4), 20_000).unwrap());
        assert!(matches!(e.study_dispute(None), Err(MenoError::Failed { .. })), "offered once the episode has closed");
        let ep = closed(e.study_submit(QUORUM.into(), None, 20_000).unwrap());
        assert_eq!((ep.rating, ep.can_dispute, ep.turns.len(), ep.progress.outcomes.clone()), (Rating::Hard, true, 1, vec![true, true]));
        (e, q, ep, dir)
    };

    // The second marking agrees with the first: nothing changes, and it is not offered twice.
    let (e, _, _, dir) = harsh(false);
    let standing = |e: &Engine| e.map_get().unwrap().nodes.iter().map(|n| (n.kc.level, n.due_ms, n.lapses)).collect::<Vec<_>>();
    let before = (standing(&e), e.engine_replay().unwrap());
    assert_eq!(e.study_dispute(Some("  I covered both points  ".into())).unwrap(), DisputeResult::Unchanged);
    assert_eq!((standing(&e), e.engine_replay().unwrap()), before);
    assert!(matches!(e.study_dispute(None), Err(MenoError::Failed { .. })));
    drop(e);
    std::fs::remove_dir_all(dir).ok();

    // The second marking passes it: the episode ends at that answer, as a first-time pass.
    let (e, q, hard, dir) = harsh(true);
    let events = e.engine_replay().unwrap().events;
    let DisputeResult::Changed { episode: ep } = e.study_dispute(None).unwrap() else { panic!("expected the grade to change") };
    assert_eq!((ep.rating, ep.recalled, ep.verdict, ep.can_dispute), (Rating::Good, true, Some(Verdict::Pass), false));
    assert_eq!((ep.question.as_str(), ep.answer.as_deref(), ep.turns.len()), (q.question.as_str(), Some(HALF_QUORUM), 0), "the follow-up no longer counts");
    assert_eq!((ep.level_before, ep.progress.outcomes.clone()), (hard.level_before, vec![true, true]));
    assert!(ep.next_due_ms > hard.next_due_ms, "a pass is reviewed later than a pass with help");
    // One event more, one review as before, and the log still reproduces the cache.
    let replay = e.engine_replay().unwrap();
    assert_eq!((replay.events, replay.reviews), (events + 1, 2));
    assert!(matches!(e.study_dispute(None), Err(MenoError::Failed { .. })));
    // Study goes on from the new state, and a reopened engine agrees with it.
    let level = e.map_get().unwrap().nodes.iter().find(|n| n.kc.id == 0).unwrap().kc.level;
    assert!(matches!(e.study_next().unwrap(), StudyStep::Probe { .. } | StudyStep::Tell { .. }));
    let path = e.database_path();
    drop(e);
    let (again, _) = engine(Some(path));
    assert_eq!(again.map_get().unwrap().nodes.iter().find(|n| n.kc.id == 0).unwrap().kc.level, level);
    assert_eq!(again.engine_replay().unwrap().reviews, 2);
    drop(again);
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn a_source_is_put_another_way_only_once_it_has_been_seen() {
    let (e, _, first) = started();
    let hidden = e.study_explain(first.kc.id, ExplainStyle::Analogy).unwrap_err();
    assert!(hidden.to_string().contains("hidden"), "{hidden}");
    assert!(e.study_explain(99, ExplainStyle::Analogy).is_err());

    // Shown the source: now it can be explained, and what comes back rests on the source's own words.
    let StudyStep::Tell { tell } = next(e.study_give_up(4_000).unwrap()) else { panic!("expected the source") };
    let before = e.engine_replay().unwrap().events;
    let out = e.study_explain(tell.kc.id, ExplainStyle::WorkedExample).unwrap();
    let passage: String = tell.source.iter().flat_map(|p| p.segments.iter().map(|s| s.text.as_str())).collect();
    assert!(!out.text.is_empty() && out.grounding.iter().all(|g| passage.contains(g.as_str())) && !out.grounding.is_empty());
    assert_eq!(e.engine_replay().unwrap().events, before, "an explanation is not an event");
    // The retest is still what comes next.
    assert!(probe(e.study_ack_tell().unwrap()).retest);
}

#[test]
fn a_question_is_answered_from_the_source_once_it_has_been_seen_or_not_at_all() {
    let (e, _, first) = started();
    let hidden = e.study_ask(first.kc.id, "What is a majority?".into()).unwrap_err();
    assert!(hidden.to_string().contains("hidden"), "{hidden}");
    assert!(e.study_ask(99, "What is a majority?".into()).is_err());
    assert!(e.study_ask(first.kc.id, "   ".into()).is_err());
    assert!(e.study_ask(first.kc.id, "x".repeat(501)).is_err());

    let StudyStep::Tell { tell } = next(e.study_give_up(4_000).unwrap()) else { panic!("expected the source") };
    let before = e.engine_replay().unwrap().events;
    let passage: String = tell.source.iter().flat_map(|p| p.segments.iter().map(|s| s.text.as_str())).collect();
    let AskResult::Answered { answer } = e.study_ask(tell.kc.id, "Why do two majorities always share a server?".into()).unwrap() else { panic!("expected an answer") };
    assert!(!answer.text.is_empty() && !answer.grounding.is_empty() && answer.grounding.iter().all(|g| passage.contains(g.as_str())));
    // Something the source does not speak to is not answered from anywhere else.
    assert_eq!(e.study_ask(tell.kc.id, "Who invented Paxos?".into()).unwrap(), AskResult::NotInSource);
    assert_eq!(e.engine_replay().unwrap().events, before, "asking is not an event");
    assert!(probe(e.study_ack_tell().unwrap()).retest);
}

#[test]
fn a_topic_is_split_only_when_the_model_says_it_is_too_broad() {
    let (e, _) = engine(None);
    // The offline sample offers one course whatever is named, and a single idea is never sent to a model.
    assert_eq!(e.topic_modules("The bar exam".into()).unwrap(), vec![]);
    e.llm.write().unwrap().0 = Arc::new(Unconfigured("no model".into()));
    assert_eq!(e.topic_modules("How does an LLM work".into()).unwrap(), vec![]);
    assert!(matches!(e.topic_modules("I need to pass the LSAT".into()), Err(MenoError::NotConfigured { .. })));
}

const OUTLINE: &str = "Exam content. Area one, boiling and pressure, approximately 15% of the exam: vapour pressure, air pressure, the boiling point. \
     Area two, cooking at altitude, approximately 10% of the exam: cooking times, pressure cookers, adjusting recipes. \
     Area three, kitchen practice, approximately 5% of the exam: lids, salt, simmering, steam and burns.";

const WRITTEN: &str = "Water boils when its vapour pressure equals the pressure of the air around it. \
     Air pressure falls as you climb, so water boils at a lower temperature on a mountain than at the coast. \
     Food therefore takes longer to cook at altitude, because the water never gets as hot. \
     A pressure cooker raises the pressure inside the pot, which raises the boiling point and shortens cooking time. \
     Salt dissolved in the water raises its boiling point slightly, though far too little to change how long pasta takes. \
     A lid keeps the steam in and so the water reaches the boil sooner, although the boiling point itself is unchanged. \
     Bubbles in boiling water are water vapour and not air, which is why they keep forming for as long as heat is supplied. \
     Once water is boiling, turning the heat up makes it boil away faster without making it any hotter than before. \
     Simmering holds the water just under the boil, where a few small bubbles rise and most of the surface stays calm. \
     Steam at the boiling point carries more energy than water at the same temperature, which is why a steam burn is worse.";

/// The offline model, with a writer: it sees an outline for what it is, and
/// writes source text when asked to.
struct Writer;

impl Llm for Writer {
    fn complete(&self, req: &Request) -> Result<serde_json::Value, LlmError> {
        match req.role {
            Role::Extractor if req.user.contains("approximately 15% of the exam") => {
                assert!(req.user.contains("added to a course that already exists") && req.user.contains("Components the course already has"), "{}", req.user);
                Ok(serde_json::json!({ "title": "", "kcs": [], "edges": [] }))
            }
            Role::Primer => {
                assert!(req.user.contains("What it already teaches:") && (req.user.contains("The learner asks:") || req.user.contains("approximately 15%")), "{}", req.user);
                Ok(serde_json::json!({ "title": "Boiling", "text": WRITTEN }))
            }
            _ => OfflineTutor::new().complete(req),
        }
    }

    fn describe(&self) -> String {
        "writer".into()
    }
}

#[test]
fn material_added_to_a_course_keeps_what_it_had_and_the_history_with_it() {
    let dir = scratch("extend");
    let db = dir.join("meno.db").to_string_lossy().to_string();
    let (e, _) = engine(Some(db.clone()));
    let id = e.course_add_sample(false).unwrap().id;
    e.study_next().unwrap();
    let first = probe(e.study_skip_placement().unwrap());
    let r = e.study_submit(QUORUM.into(), None, 9_000).unwrap();
    assert_eq!(r.attempt.map(|a| a.verdict), Some(Verdict::Pass), "{}", first.question);
    let waiting = e.study_next().unwrap();
    let before = e.map_get().unwrap();
    let heard = Arc::new(Heard(Mutex::new(Vec::new())));

    // Notes that teach are read as a source, and the course stays the learner's own.
    let grown = e.course_extend(id, boiling(), heard.clone()).unwrap();
    assert_eq!((grown.title.as_str(), grown.components, grown.provenance, grown.active), ("Raft consensus", 10, Provenance::Source, true));
    assert_eq!(heard.0.lock().unwrap().last(), Some(&IngestProgress::Verified { components: 4, links: 3 }));
    // The sitting keeps its place: the same step is still the one on screen.
    assert_eq!(e.study_next().unwrap(), waiting);
    let after = e.map_get().unwrap();
    assert_eq!(after.nodes.len(), 10);
    let standing = |m: &SkillMap| m.nodes.iter().take(6).map(|n| (n.kc.slug.clone(), n.kc.level, n.status, n.stability_days, n.lapses)).collect::<Vec<_>>();
    assert_eq!(standing(&after), standing(&before));
    assert!(after.nodes[6..].iter().all(|n| n.stability_days.is_none()));

    // A direction in the learner's words has the model write what is missing.
    e.llm.write().unwrap().0 = Arc::new(Writer);
    let directed = e.course_extend(id, CourseSource::Topic { topic: "more on what changes the boiling point".into() }, heard.clone()).unwrap();
    assert!(directed.components > 10 && directed.provenance == Provenance::Mixed, "{directed:?}");
    assert!(heard.0.lock().unwrap().iter().any(|p| matches!(p, IngestProgress::WritingSource { .. })));

    // The log replays against the course as it was at each point.
    drop(e);
    let (again, _) = engine(Some(db));
    let map = again.map_get().unwrap();
    assert_eq!(map.nodes.len(), directed.components as usize);
    assert_eq!(standing(&map), standing(&before));
    again.study_next().unwrap();
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn an_outline_directs_what_is_written_and_placement_ends_when_a_course_grows() {
    let (e, _) = engine(None);
    let id = e.course_add_sample(false).unwrap().id;
    assert!(matches!(e.study_next().unwrap(), StudyStep::Placement { .. }));
    e.llm.write().unwrap().0 = Arc::new(Writer);
    let heard = Arc::new(Heard(Mutex::new(Vec::new())));

    let outline = CourseSource::Text { title: None, origin: "Pasted notes".into(), text: OUTLINE.into() };
    let grown = e.course_extend(id, outline, heard.clone()).unwrap();
    assert!(grown.components > 6 && grown.provenance == Provenance::Mixed, "{grown:?}");
    // The outline was read, found to teach nothing, and used to direct the writing.
    let heard = heard.0.lock().unwrap();
    let written = heard.iter().position(|p| matches!(p, IngestProgress::WritingSource { .. })).expect("the model wrote");
    assert!(matches!(heard[written - 1], IngestProgress::Extracting { .. }) && matches!(heard.last(), Some(IngestProgress::Verified { .. })));
    assert!(!matches!(e.study_next().unwrap(), StudyStep::Placement { .. }), "placement measured the course as it was");

    // An archived course is not added to.
    e.course_archive(id).unwrap();
    assert!(e.course_extend(id, boiling(), Arc::new(Heard(Mutex::new(Vec::new())))).unwrap_err().to_string().contains("archived"));
}

#[test]
fn part_of_a_course_is_set_aside_and_brought_back_with_what_was_learned() {
    let dir = scratch("plan");
    let db = dir.join("meno.db").to_string_lossy().to_string();
    let (e, _) = engine(Some(db.clone()));
    let id = e.course_add_sample(false).unwrap().id;
    e.study_next().unwrap();
    let first = probe(e.study_skip_placement().unwrap());
    assert_eq!(first.kc.area, "Elections");
    closed(e.study_submit(QUORUM.into(), None, 9_000).unwrap());
    let before = e.map_get().unwrap();
    let areas = |m: &SkillMap| m.areas.iter().map(|a| (a.name.clone(), a.components, a.set_aside, a.unstarted)).collect::<Vec<_>>();
    assert_eq!(areas(&before), [("Elections".to_string(), 3, 0, 2), ("The log".to_string(), 3, 0, 3)]);

    // A question is waiting in the area that is set aside.
    let waiting = probe(e.study_next().unwrap());
    let area = waiting.kc.area.clone();
    let aside: Vec<u32> = before.nodes.iter().filter(|n| n.kc.area == area).map(|n| n.kc.id).collect();
    assert!(aside.contains(&first.kc.id), "the area holds what has been studied so far");
    let trimmed = e.course_plan(id, aside.clone()).unwrap();
    assert_eq!((trimmed.components, trimmed.set_aside, trimmed.unstarted, trimmed.due), (3, 3, 3, 0));
    let asked = probe(e.study_next().unwrap());
    assert_ne!(asked.kc.area, area, "the waiting question was dropped with its area");
    assert_eq!(asked.turns, vec![]);

    let map = e.map_get().unwrap();
    assert_eq!(areas(&map), [("Elections".to_string(), 0, 3, 0), ("The log".to_string(), 3, 0, 3)]);
    for n in &map.nodes {
        assert_eq!(n.aside, aside.contains(&n.kc.id));
        if n.aside {
            assert!(!n.can_practise && n.practise_blocked.as_deref() == Some("it is set aside; bring it back first"));
        }
    }
    // What was learned is still there to see, and to come back to.
    let standing = |m: &SkillMap, kc: u32| m.nodes.iter().find(|n| n.kc.id == kc).map(|n| (n.kc.level, n.stability_days, n.lapses));
    assert_eq!(standing(&map, first.kc.id), standing(&before, first.kc.id));

    // The same plan again records nothing; one that leaves nothing, or names what is not there, is refused.
    let events = e.engine_replay().unwrap().events;
    e.course_plan(id, aside.clone()).unwrap();
    assert_eq!(e.engine_replay().unwrap().events, events);
    assert!(e.course_plan(id, (0..6).collect()).is_err() && e.course_plan(id, vec![99]).is_err());
    assert_eq!(probe(e.study_next().unwrap()), asked, "a refused plan leaves the sitting where it was");

    // The plan is in the log: another engine on the same database finds it,
    // and changes it with no sitting open.
    drop(e);
    let (again, _) = engine(Some(db));
    assert_eq!(areas(&again.map_get().unwrap()), areas(&map));
    let whole = again.course_plan(id, vec![]).unwrap();
    assert_eq!((whole.components, whole.set_aside), (6, 0));
    let back = again.map_get().unwrap();
    assert_eq!(standing(&back, first.kc.id), standing(&before, first.kc.id));
    assert!(back.nodes.iter().all(|n| !n.aside));
    again.engine_replay().unwrap();
    std::fs::remove_dir_all(&dir).ok();
}

/// The offline model, with a sorter that puts every component it is given in
/// one area. It keeps what the extractor was asked.
struct Sorting(Mutex<Vec<String>>);

impl Llm for Sorting {
    fn complete(&self, req: &Request) -> Result<serde_json::Value, LlmError> {
        match req.role {
            Role::Sorter => {
                let given: Vec<u32> = req.user.lines().filter_map(|l| l.split_once(": ")?.0.parse().ok()).collect();
                Ok(serde_json::json!({ "areas": [{ "name": "Boiling point", "components": given }] }))
            }
            Role::Extractor => {
                self.0.lock().unwrap().push(req.user.to_string());
                OfflineTutor::new().complete(req)
            }
            _ => OfflineTutor::new().complete(req),
        }
    }

    fn describe(&self) -> String {
        "sorting".into()
    }
}

#[test]
fn a_course_with_no_areas_is_sorted_once_and_what_is_added_is_told_the_areas() {
    let (e, _) = engine(None);
    let heard = || Arc::new(Heard(Mutex::new(Vec::new())));
    // The sample comes sorted, so nothing is asked of a model that could not answer.
    let sample = e.course_add_sample(false).unwrap().id;
    e.course_sort_areas(sample).unwrap();
    // A course the offline model built has no areas, and it cannot sort one.
    let id = e.course_build(boiling(), heard()).unwrap().id;
    assert!(e.course_sort_areas(id).is_err());

    let sorting = Arc::new(Sorting(Mutex::new(Vec::new())));
    e.llm.write().unwrap().0 = sorting.clone();
    let sorted = e.course_sort_areas(id).unwrap();
    e.course_select(id).unwrap();
    let map = e.map_get().unwrap();
    assert_eq!(map.areas.iter().map(|a| (a.name.as_str(), a.components)).collect::<Vec<_>>(), [("Boiling point", sorted.components)]);
    assert!(map.nodes.iter().all(|n| n.kc.area == "Boiling point"));

    // Material added later is read with the course's areas in front of it.
    let more = CourseSource::Text { title: None, origin: "Pasted notes".into(), text: WRITTEN.into() };
    let grown = e.course_extend(id, more, heard()).unwrap();
    assert!(grown.components > sorted.components);
    assert!(sorting.0.lock().unwrap().last().unwrap().contains("Areas in use: Boiling point."));
    // What it added has no area yet, and sorting gives it one without touching the rest.
    assert!(e.map_get().unwrap().areas.iter().any(|a| a.name.is_empty()));
    e.course_sort_areas(id).unwrap();
    assert_eq!(e.map_get().unwrap().areas.len(), 1);
}

#[test]
fn exam_is_per_course_and_survives_reopen_without_rewriting_legacy_levels() {
    let dir = scratch("goals");
    let db = dir.join("study.db").to_string_lossy().into_owned();
    let (e, _) = engine(Some(db.clone()));
    let other = e.course_add_sample(true).unwrap();
    let c = e.course_add_sample(false).unwrap();
    assert!(!c.exam);
    e.study_next().unwrap();
    e.study_skip_placement().unwrap();
    let plain = "The two majorities share a server, and it can only vote once per term.";
    assert_eq!(closed(e.study_submit(plain.into(), None, 9000).unwrap()).level_after, 3);
    let baseline = e.map_get().unwrap().nodes[0].kc.level;
    assert!(e.course_goal(c.id, true).unwrap().exam);
    assert!(!e.course_list().unwrap().iter().find(|x| x.id == other.id).unwrap().exam);
    for (i, key) in ["4", "Only the six", "Two voters", "Disjoint winners in one round"].iter().enumerate() {
        let q = probe(e.study_next().unwrap());
        assert_eq!(q.options.len(), 4);
        let pick = q.options.iter().position(|x| x == key).unwrap();
        let ep = closed(e.study_choose(pick as u32, None, 7000).unwrap());
        assert_eq!(ep.level_after, if i < 3 { 3 } else { 4 });
    }
    drop(e);
    let (e, _) = engine(Some(db));
    let current = e.course_select(c.id).unwrap();
    assert!(current.exam);
    assert_eq!(current.mastered, 1);
    e.course_goal(c.id, false).unwrap();
    assert_eq!(e.map_get().unwrap().nodes[0].kc.level, baseline);
    assert_eq!(e.course_goal(c.id, true).unwrap().mastered, 1);
    assert_eq!(e.course_select(other.id).unwrap().mastered, other.mastered);
}

#[test]
fn exam_miss_gets_a_correction_and_fresh_uncredited_retry() {
    let (e, _, _) = started();
    let id = e.active_id().unwrap();
    e.course_goal(id, true).unwrap();
    let first = probe(e.study_next().unwrap());
    let wrong = first.options.iter().position(|x| x != "4").unwrap();
    let r = e.study_choose(wrong as u32, None, 1000).unwrap();
    assert_eq!(r.attempt.as_ref().unwrap().correction.as_deref(), Some(first.kc.statement.as_str()));
    let retry = probe(next(r));
    assert_ne!(retry.question, first.question);
    let key = retry.options.iter().position(|x| x == "Only the six").unwrap();
    assert!(closed(e.study_choose(key as u32, None, 9000).unwrap()).level_after < 4);
    assert_eq!(lock(&e.study).as_ref().unwrap().ctl.state.kcs[0].exam_streak, 0);
}

#[test]
fn low_confidence_and_placement_do_not_supply_exam_mastery() {
    let (e, _) = engine(None);
    let course = e.course_add_sample(false).unwrap();
    e.course_goal(course.id, true).unwrap();
    let StudyStep::Placement { probe: q, .. } = e.study_next().unwrap() else { panic!() };
    assert_eq!(q.options.len(), 4);
    e.study_choose(0, None, 9000).unwrap();
    assert!(lock(&e.study).as_ref().unwrap().ctl.state.kcs.iter().all(|k| k.exam_streak == 0));
    let (e, _, _) = started();
    e.course_goal(e.active_id().unwrap(), true).unwrap();
    let q = probe(e.study_next().unwrap());
    let correct = q.options.iter().position(|x| x == "4").unwrap();
    closed(e.study_choose(correct as u32, Some(1), 8000).unwrap());
    assert_eq!(lock(&e.study).as_ref().unwrap().ctl.state.kcs[0].exam_streak, 0);
}

fn astra_plan() -> ModelConfig {
    ModelConfig { api_key: Some("test-token".into()), model: Some("gpt-6.3-astra".into()),
                  refusal_fallback: false, ..model(Provider::ChatGpt) }
}

#[test]
fn video_and_scene_questions_never_fall_back_to_the_tutor_or_an_api_key() {
    let (e, _) = engine(None);
    let id = e.course_add_sample(true).unwrap().id;
    let second = e.course_add_sample(false).unwrap();
    let waiting = e.study_next().unwrap();
    let before = lock(&e.store).events(id).unwrap();
    let status = e.model_status();
    let mut invalid = vec![
        None,
        Some(ModelConfig { api_key: None, ..astra_plan() }),
        Some(ModelConfig { api_key: Some(" ".into()), ..astra_plan() }),
        Some(ModelConfig { api_key: Some("sk-proj-fake".into()), ..astra_plan() }),
        Some(ModelConfig { model: None, ..astra_plan() }),
        Some(ModelConfig { model: Some("gpt-6.2-astra".into()), ..astra_plan() }),
        Some(ModelConfig { model: Some("gpt-6.3-astra ".into()), ..astra_plan() }),
        Some(ModelConfig { base_url: Some("https://example.com/".into()), ..astra_plan() }),
    ];
    for provider in [Provider::Offline, Provider::OpenAi, Provider::OpenAiCompatible, Provider::Anthropic] {
        invalid.push(Some(ModelConfig { provider, ..astra_plan() }));
    }
    for config in invalid {
        for (kc, review) in [(None, false), (None, true), (Some(0), false)] {
            assert!(matches!(e.video_lesson(id, kc, review, config.clone()), Err(MenoError::NotConfigured { .. })));
        }
        assert!(matches!(e.video_ask(id, "passage".into(), "Why?".into(), config), Err(MenoError::NotConfigured { .. })));
    }
    let selected = Engine::video_model(Some(astra_plan())).unwrap();
    assert_eq!(selected.describe(), "ChatGPT plan · gpt-6.3-astra");
    assert!(matches!(e.video_lesson(id, Some(6), false, Some(astra_plan())), Err(MenoError::Failed { .. })));
    assert!(matches!(e.video_ask(id, "invented".into(), "Why?".into(), Some(astra_plan())), Err(MenoError::Failed { .. })));
    assert_eq!(e.model_status(), status);
    assert_eq!(lock(&e.store).events(id).unwrap(), before);
    assert_eq!(e.active_id().unwrap(), second.id);
    assert_eq!(e.study_next().unwrap(), waiting);
}

#[test]
fn video_cache_keys_track_course_material_plan_and_goal_only() {
    let (e, _, _) = started();
    let id = e.active_id().unwrap();
    let original = e.video_revision(id).unwrap();
    assert_eq!(original.len(), 64);
    e.course_rename(id, "New name".into()).unwrap();
    e.study_submit(QUORUM.into(), None, 9_000).unwrap();
    assert_eq!(e.video_revision(id).unwrap(), original);
    e.course_plan(id, vec![1, 2]).unwrap();
    assert_ne!(e.video_revision(id).unwrap(), original);
    assert!(matches!(e.video_lesson(id, Some(1), false, Some(astra_plan())), Err(MenoError::Failed { .. })));
    e.course_plan(id, vec![]).unwrap();
    e.course_goal(id, true).unwrap();
    assert_ne!(e.video_revision(id).unwrap(), original);
    e.course_goal(id, false).unwrap();
    assert_eq!(e.video_revision(id).unwrap(), original);
    e.course_extend(id, boiling(), Arc::new(Heard(Mutex::new(Vec::new())))).unwrap();
    assert_ne!(e.video_revision(id).unwrap(), original);
    e.course_delete(id).unwrap();
    assert!(e.video_revision(id).is_err());
    let new_id = e.course_add_sample(false).unwrap().id;
    assert_ne!(e.video_revision(new_id).unwrap(), original);
}

#[test]
fn checked_answer_requires_the_exact_course_and_order_and_is_consumed_once() {
    let (e, _, _) = started();
    let id = e.active_id().unwrap();
    e.course_goal(id, true).unwrap();
    let step = e.study_next().unwrap();
    let mut q = probe(step.clone());
    let index = q.options.iter().position(|s| s == "4").unwrap() as u32;
    let check = |course, shown| e.study_checked(course, shown, None, Some(index), None, 5000);
    assert!(check(id + 1, step.clone()).is_err());
    q.options.rotate_right(1);
    assert!(check(id, StudyStep::Probe { probe: q.clone() }).is_err());
    q.options.rotate_left(1);
    q.question.push('?');
    assert!(check(id, StudyStep::Probe { probe: q }).is_err());
    assert_eq!(e.study_next().unwrap(), step);
    let episode = closed(check(id, step.clone()).unwrap());
    assert_eq!(episode.question, probe(step.clone()).question);
    assert_eq!(episode.answer.as_deref(), Some("4"));
    assert_eq!(episode.verdict, Some(Verdict::Pass));
    assert!(check(id, step).is_err());
}

#[test]
fn enrollment_preview_is_unbound_exact_and_completion_requires_current_receipts() {
    let (e, _) = engine(None);
    let old = e.course_add_sample(true).unwrap();
    e.course_archive(old.id).unwrap();
    let live = e.course_add_sample(false).unwrap();
    e.course_rename(live.id, "Café – 気候".into()).unwrap();
    let summary = e.library_summary(Some("preview".into())).unwrap();
    assert_eq!((summary.active, summary.archived, summary.pending), (1, 1, 2));
    assert!(summary.transcripts > 0 && summary.source_bytes > 0 && !summary.bound);
    assert!(e.history_versions().unwrap().is_empty());
    let owner = || "confirmed".to_owned();
    let first = e.sync_begin(owner(), false).unwrap().nonce;
    assert!(!e.library_summary(Some("preview".into())).unwrap().matches);
    assert!(e.sync_begin("preview".into(), false).is_err());
    let pass = e.sync_begin(owner(), false).unwrap().nonce;
    assert!(e.sync_finish(owner(), first.clone(), "bad".into()).is_err());
    e.sync_finish(owner(), pass.clone(), "cursor".into()).unwrap();
    assert!(e.sync_success(owner(), pass.clone()).is_err());
    let mut sent = 0;
    while let Some(asset) = e.sync_next_asset(owner(), pass.clone()).unwrap() {
        sent += asset.payload.len() as i64;
        e.sync_ack(owner(), pass.clone(), asset.digest, "tag".into()).unwrap();
    }
    assert_eq!(sent, summary.upload_bytes);
    assert!(e.sync_success(owner(), first).is_err());
    assert!(e.sync_success("other".into(), pass.clone()).is_err());
    e.sync_success(owner(), pass).unwrap();
    let done = e.library_summary(None).unwrap();
    assert!(done.completed.is_some() && !done.unfinished && done.pending == 0);
    e.course_rename(live.id, "Pending edits".into()).unwrap();
    let edited = e.library_summary(None).unwrap();
    assert_eq!(edited.pending, 1);
    assert_eq!(edited.completed, done.completed);
    e.sync_begin(owner(), false).unwrap();
    let interrupted = e.library_summary(None).unwrap();
    assert!(interrupted.unfinished);
    assert_eq!(interrupted.completed, done.completed);
}

#[test]
fn offline_note_retry_is_unscored_then_persists_the_exact_checked_question() {
    let dir = scratch("scoped-note");
    let db = dir.join("learner.db").to_string_lossy().into_owned();
    let (e, _) = engine(Some(db.clone()));
    let c = e.course_create(boiling(), Arc::new(Heard(Mutex::new(vec![])))).unwrap();
    let placement = e.study_next().unwrap();
    let waiting = e.study_skip_placement().unwrap();
    let q = probe(waiting.clone());
    assert_eq!(q.kc.slug, "water-boils-vapour");
    assert_eq!(q.kc.title, "When water boils");
    assert_eq!(q.question, "When does water boil?");
    let events = e.engine_replay().unwrap().events;
    assert!(e.study_checked(c.id, placement, Some("It boils".into()), None, None, 8000).is_err());
    let err = e.study_checked(c.id, waiting.clone(), Some("Water pressure".into()), None, None, 8000).unwrap_err();
    assert!(matches!(err, MenoError::Model { .. }) && err.to_string().contains("No grade was saved"));
    assert_eq!(e.engine_replay().unwrap().events, events);
    assert_eq!(e.study_next().unwrap(), waiting);
    let words = "When atmospheric pressure equals the vapor pressure";
    let result = e.study_checked(c.id, waiting, Some(words.into()), None, None, 8000).unwrap();
    assert_eq!(result.attempt.as_ref().unwrap().verdict, Verdict::Pass);
    let episode = closed(result);
    assert_eq!(episode.question, q.question);
    assert_eq!(episode.answer.as_deref(), Some(words));
    let events = e.engine_replay().unwrap().events;
    let nodes = e.map_get().unwrap().nodes;
    drop(e);
    let (again, _) = engine(Some(db));
    assert_eq!(again.engine_replay().unwrap().events, events);
    let restored = again.map_get().unwrap().nodes;
    for (before, after) in nodes.iter().zip(&restored) {
        assert_eq!(before.kc.slug, after.kc.slug);
        assert_eq!(before.kc.level, after.kc.level);
        assert_eq!(before.due_ms, after.due_ms);
    }
    drop(again);
    std::fs::remove_dir_all(dir).unwrap();
}

// Commit with a second connection after the first reader has checked the
// screen, while its offline grader is still computing the result.
struct DuringGrade {
    once: std::sync::Once,
    peer: Arc<Engine>,
    correction: bool,
    accept: bool,
}

impl Llm for DuringGrade {
    fn offline_notes(&self) -> bool { true }
    fn describe(&self) -> String { "scripted concurrent reader".into() }
    fn complete(&self, req: &Request) -> Result<serde_json::Value, LlmError> {
        assert_eq!(req.role, Role::Grader);
        self.once.call_once(|| if self.correction {
            probe(self.peer.study_practise(0).unwrap());
        } else {
            closed(self.peer.study_submit(QUORUM.into(), None, 5_000).unwrap());
        });
        if self.accept { Lenient.complete(req) } else { OfflineTutor::new().complete(req) }
    }
}

#[test]
fn another_reader_commits_during_grading_or_either_second_marking() {
    for (correction, accept) in [(false, false), (true, false), (true, true)] {
        let dir = scratch("two-writers");
        let path = dir.join("lesson.db").to_string_lossy().into_owned();
        let (e, t) = engine(Some(path.clone()));
        let id = e.course_add_sample(false).unwrap().id;
        e.study_next().unwrap();
        let step = e.study_skip_placement().unwrap();
        if correction {
            closed(e.study_submit(QUORUM.into(), None, 30_000).unwrap());
            t.fetch_add(3 * DAY, Ordering::SeqCst);
            probe(e.study_practise(0).unwrap());
            next(e.study_submit(HALF_QUORUM.into(), Some(4), 20_000).unwrap());
            assert!(closed(e.study_submit(QUORUM.into(), None, 20_000).unwrap()).can_dispute);
        }
        let (peer, _) = engine(Some(path.clone()));
        if !correction { assert_eq!(peer.study_next().unwrap(), step); }
        let exchanges = || lock(&peer.store).recent_exchanges(id, 0, 10).unwrap();
        let before = exchanges();
        let history = peer.engine_replay().unwrap();
        e.llm.write().unwrap().0 = Arc::new(DuringGrade { once: std::sync::Once::new(), peer: peer.clone(), correction, accept });
        let err = if correction {
            e.study_dispute(None).unwrap_err()
        } else {
            e.study_checked(id, step, Some(HALF_QUORUM.into()), None, None, 5_000).unwrap_err()
        };
        assert!(err.to_string().contains("another session"), "{err}");
        let after = peer.engine_replay().unwrap();
        assert_eq!(after.events, history.events + 1);
        assert_eq!(after.reviews, history.reviews + u32::from(!correction));
        if correction {
            assert_eq!(exchanges(), before);
        } else {
            assert_eq!(exchanges()[0].1, QUORUM);
        }
        drop(e);
        drop(peer);
        let (again, _) = engine(Some(path));
        assert_eq!(again.engine_replay().unwrap(), after);
        drop(again);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
