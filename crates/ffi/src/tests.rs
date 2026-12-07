use super::*;
use std::sync::atomic::{AtomicI64, Ordering};

const DAY: i64 = 86_400_000;
const T0: i64 = 1_800_000_000_000;

const QUORUM: &str = "Any two majorities of the same cluster always share at least one server, and because each server grants only one vote in a term that shared server cannot back both candidates.";
const HALF_QUORUM: &str = "Two majorities of the same cluster always share a server.";

fn model(provider: Provider) -> ModelConfig {
    ModelConfig { provider, api_key: None, model: None, base_url: None, refusal_fallback: true }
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
    assert_eq!(r.attempt, Some(AttemptView { verdict: Verdict::Pass, hits: 2, points: 2 }));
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
    assert_eq!(r.attempt, Some(AttemptView { verdict: Verdict::Vague, hits: 1, points: 2 }));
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
