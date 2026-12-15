//! What the learner understands, across every course.
//!
//! Nothing is stored for this. Each course's log already says what was shown
//! in it, so the record is every log replayed and read together. A new
//! course is matched against it once, when it is created: what the learner
//! already holds is written to the new course's log as an observation, and
//! placement starts from there.

use crate::Res;
use crate::controller::replay;
use crate::llm::{Llm, LlmError};
use crate::roles;
use crate::store::{CourseContent, Store};
use meno_core::state::Mode;
use meno_core::{Event, EventKind, Kc, Ts};

/// The most statements a new course is matched against: the strongest first.
pub const MAX_MATCHED_AGAINST: usize = 150;

/// One component the learner has shown they understand.
#[derive(Clone, Debug, PartialEq)]
pub struct Understood {
    pub course: i64,
    pub course_title: String,
    /// The course has been put away. What was learned in it still counts.
    pub archived: bool,
    pub kc: Kc,
    pub slug: String,
    pub statement: String,
    pub area: String,
    /// 4 can do independently, 5 can teach.
    pub level: u8,
    /// Predicted recall now.
    pub recall: Option<f64>,
}

/// Everything the learner understands: the components, in any course, that
/// they have been tested on directly and hold at the level that course counts
/// as mastered. Placement's inferences are left out, since nothing was shown.
/// Strongest first.
pub fn understood(store: &Store, now: Ts) -> Res<Vec<Understood>> {
    let mut out = Vec::new();
    let courses = store.courses()?.into_iter().map(|c| (c, false)).chain(store.archived_courses()?.into_iter().map(|c| (c, true)));
    for ((id, title, _), archived) in courses {
        let course = store.load_course(id)?;
        let (engine, state, _) = replay(store, &course)?;
        for (kc, st) in state.kcs.iter().enumerate() {
            // The goal not being studied keeps a level of its own.
            let level = st.level.max(st.other_level);
            if level < engine.cfg.mastery_level || st.inferred || st.mem.is_none() {
                continue;
            }
            let content = &course.content.kcs[kc];
            out.push(Understood {
                course: id,
                course_title: title.clone(),
                archived,
                kc,
                slug: content.slug.clone(),
                statement: content.statement.clone(),
                area: content.area.clone(),
                level,
                recall: state.retrievability(kc, now),
            });
        }
    }
    out.sort_by(|a, b| b.level.cmp(&a.level).then(b.recall.unwrap_or(0.0).total_cmp(&a.recall.unwrap_or(0.0))).then(a.course.cmp(&b.course)).then(a.kc.cmp(&b.kc)));
    Ok(out)
}

/// A component of a new course, and what the learner holds that matches it.
#[derive(Clone, Debug, PartialEq)]
pub struct Carry {
    pub kc: Kc,
    pub from: Understood,
}

/// Which components of `content`, a course not yet studied, the learner
/// already holds among `known`. The model is asked only if there is anything
/// to match against.
pub fn matches(llm: &dyn Llm, content: &CourseContent, known: &[Understood]) -> Result<Vec<Carry>, LlmError> {
    let known = &known[..known.len().min(MAX_MATCHED_AGAINST)];
    let components: Vec<&str> = content.kcs.iter().map(|k| k.statement.as_str()).collect();
    let held: Vec<&str> = known.iter().map(|u| u.statement.as_str()).collect();
    Ok(roles::match_known(llm, &components, &held)?.into_iter().map(|(kc, k)| Carry { kc, from: known[k].clone() }).collect())
}

/// Write what is carried into a course to its log. Only a course whose
/// placement has not asked anything yet takes it: once the learner has
/// answered, the answers are the evidence. Returns how many were written.
pub fn carry(store: &Store, id: i64, carried: &[Carry], now: Ts) -> Res<usize> {
    if carried.is_empty() {
        return Ok(0);
    }
    let course = store.load_course(id)?;
    let (engine, mut state, _) = replay(store, &course)?;
    if state.mode != Mode::Placement || state.attempts > 0 || state.episode.is_some() {
        return Ok(0);
    }
    let mut written = 0;
    for c in carried {
        // Placement may have been settled by the ones before.
        if state.mode != Mode::Placement {
            break;
        }
        let ev = Event { ts: now, kind: EventKind::Carried { kc: c.kc, level: c.from.level, recall: c.from.recall.unwrap_or(0.0) as f32 } };
        if engine.apply(&mut state, &ev).is_ok() {
            store.append(id, &ev)?;
            written += 1;
        }
    }
    Ok(written)
}

/// Match a course that has just been stored against everything the learner
/// understands in the others, and write what carries over. A model that
/// cannot be reached leaves the course as it is: it starts from nothing,
/// as it would have.
pub fn carry_into(store: &Store, llm: &dyn Llm, id: i64, now: Ts) -> Res<usize> {
    let known: Vec<Understood> = understood(store, now)?.into_iter().filter(|u| u.course != id).collect();
    let content = store.load_course(id)?.content;
    match matches(llm, &content, &known) {
        Ok(found) => carry(store, id, &found, now),
        Err(_) => Ok(0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::controller::{Controller, Cx, Step};
    use crate::llm::{Request, Role};
    use crate::offline::{OfflineTutor, sample_course, study_history};
    use serde_json::{Value, json};
    use std::cell::RefCell;

    const NOW: Ts = 400 * 86_400_000;

    /// Says what it is told to when asked to match, and keeps what it was sent.
    struct Matching(Value, RefCell<Vec<String>>);

    impl Llm for Matching {
        fn complete(&self, req: &Request) -> Result<Value, LlmError> {
            if req.role != Role::Matcher {
                return OfflineTutor::new().complete(req);
            }
            self.1.borrow_mut().push(req.user.to_string());
            Ok(self.0.clone())
        }

        fn describe(&self) -> String {
            "matching".into()
        }
    }

    struct Down;

    impl Llm for Down {
        fn complete(&self, _: &Request) -> Result<Value, LlmError> {
            Err(LlmError::Http("connection refused".into()))
        }

        fn describe(&self) -> String {
            "down".into()
        }
    }

    /// A database with the sample course studied for some days.
    fn studied() -> (Store, i64) {
        let mut store = Store::in_memory().unwrap();
        let id = crate::course::save(&mut store, &sample_course(), NOW - 20 * 86_400_000).unwrap();
        let course = store.load_course(id).unwrap();
        study_history(&store, &course, NOW).unwrap();
        (store, id)
    }

    #[test]
    fn the_record_is_what_was_shown_directly_in_any_course_archived_or_not() {
        let (mut store, id) = studied();
        let record = understood(&store, NOW).unwrap();
        assert!(!record.is_empty());
        let (_, state, _) = replay(&store, &store.load_course(id).unwrap()).unwrap();
        for u in &record {
            let st = &state.kcs[u.kc];
            assert!(u.level >= 4 && st.level == u.level && !st.inferred && u.recall.is_some(), "{u:?}");
            assert_eq!((u.course, u.archived, u.course_title.is_empty()), (id, false, false));
        }
        // Everything at that level is in it, and nothing placement only inferred.
        assert_eq!(record.len(), state.kcs.iter().filter(|k| k.level >= 4 && !k.inferred).count());
        assert!(state.kcs.iter().any(|k| k.inferred), "the sample history leaves one component inferred");
        assert!(record.windows(2).all(|w| w[0].level >= w[1].level));

        // A course never studied adds nothing; one put away still counts.
        let other = crate::course::save(&mut store, &sample_course(), NOW).unwrap();
        assert_eq!(understood(&store, NOW).unwrap(), record);
        store.set_archived(id, true, NOW).unwrap();
        let archived = understood(&store, NOW).unwrap();
        assert!(archived.iter().all(|u| u.archived) && archived.len() == record.len());
        store.delete_course(id).unwrap();
        assert!(understood(&store, NOW).unwrap().is_empty());
        let _ = other;
    }

    #[test]
    fn a_new_course_starts_from_what_is_already_understood_and_is_given_nothing() {
        let (mut store, first) = studied();
        let known = understood(&store, NOW).unwrap();
        let second = crate::course::save(&mut store, &sample_course(), NOW).unwrap();
        let before = replay(&store, &store.load_course(second).unwrap()).unwrap().1;

        // The same course again: each component matches itself. With them, a
        // number that was not given, a second match for one component, and a
        // pair with no idea in common, all of which are dropped.
        let unrelated = (0..6).find(|&k| !crate::guards::share_an_idea(&known[0].statement, &sample_course().kcs[k].statement)).unwrap();
        let mut pairs: Vec<Value> = known.iter().enumerate().map(|(i, u)| json!({ "component": u.kc, "known": i })).collect();
        pairs.push(json!({ "component": 99, "known": 0 }));
        pairs.push(json!({ "component": known[0].kc, "known": known.len() - 1 }));
        if !known.iter().any(|u| u.kc == unrelated) {
            pairs.push(json!({ "component": unrelated, "known": 0 }));
        }
        let llm = Matching(json!({ "matches": pairs }), RefCell::new(Vec::new()));
        assert_eq!(carry_into(&store, &llm, second, NOW).unwrap(), known.len());

        // The model saw the new course's statements and the learner's, and nothing of the course itself.
        {
            let sent = llm.1.borrow();
            assert_eq!(sent.len(), 1);
            assert!(sent[0].contains(&format!("  0. {}", known[0].statement)) && !sent[0].contains(&format!("course {first}")));
        }

        let course = store.load_course(second).unwrap();
        let (_, after, _) = replay(&store, &course).unwrap();
        let belief = |s: &meno_core::State, k: Kc| s.diag.as_ref().unwrap().marginal(k);
        for u in &known {
            assert!(belief(&after, u.kc) > belief(&before, u.kc), "{}", u.slug);
            assert!(after.diag.as_ref().unwrap().was_carried(u.kc));
        }
        // Belief only: nothing has a level or a memory, and placement still asks.
        assert!(after.kcs.iter().all(|k| k.level == 0 && k.mem.is_none()));
        assert_eq!(after.mode, Mode::Placement);
        let carried = store.events(second).unwrap().into_iter().filter(|e| matches!(e.1.kind, EventKind::Carried { .. })).count();
        assert_eq!(carried, known.len());
        assert!(crate::reports::verify(&store, &course).is_ok());

        // Asked a second time, the same matches are written once only in effect,
        // and once the learner has answered, not at all.
        let mut ctl = Controller::open(&store, &course).unwrap();
        let tutor = OfflineTutor::new();
        let mut clock = || NOW + 1;
        let mut cx = Cx { store: &store, course: &course, llm: &tutor, clock: &mut clock };
        assert!(matches!(ctl.next(&mut cx).unwrap(), Step::Probe(_)));
        ctl.give_up(&mut cx, 1_000).unwrap();
        assert_eq!(carry_into(&store, &llm, second, NOW + 2).unwrap(), 0);
    }

    #[test]
    fn nothing_to_match_against_asks_no_model_and_a_model_that_is_down_costs_nothing() {
        // No other course: the model is never asked.
        let mut store = Store::in_memory().unwrap();
        let only = crate::course::save(&mut store, &sample_course(), NOW).unwrap();
        assert_eq!(carry_into(&store, &Down, only, NOW).unwrap(), 0);
        assert!(matches(&Down, &sample_course(), &[]).unwrap().is_empty());

        let (mut store, _) = studied();
        let second = crate::course::save(&mut store, &sample_course(), NOW).unwrap();
        assert_eq!(carry_into(&store, &Down, second, NOW).unwrap(), 0);
        assert!(store.events(second).unwrap().is_empty());
        // And the offline sample matches nothing.
        assert_eq!(carry_into(&store, &OfflineTutor::new(), second, NOW).unwrap(), 0);
    }
}
