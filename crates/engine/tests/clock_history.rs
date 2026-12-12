//! Synthetic clocks only. No providers or real accounts.
use meno_core::{Action, EngineCfg, EventKind, Rating, evidence::Verdict, fit};
use meno_engine::{
    controller::{Controller, Cx, Step, replay},
    llm::{Llm, LlmError, Request, Role},
    offline::sample_course,
    reports,
    store::{Course, Store},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
const T: i64 = 1_780_000_000_000;
const H: i64 = 3_600_000;
const D: i64 = 24 * H;
const FUTURE: i64 = T + 3650 * D;
const OWNER: &str = "synthetic";
const Q: [&str; 6] = [
    "What connects two winning groups in this election?",
    "Why can both teams not succeed simultaneously?",
    "Which constraint stops a second winner here?",
    "How do the two sets of ballots interact?",
    "What blocks a second election victory in this round?",
    "Which rule binds a member during this contest?",
];
const A: [&str; 6] = [
    "They share a voter.",
    "Each person votes once.",
    "A common member cannot back both.",
    "The groups overlap.",
    "One ballot per person.",
    "It can only vote once.",
];
struct Tutor(usize, bool);
impl Llm for Tutor {
    fn describe(&self) -> String {
        "local script".into()
    }
    fn complete(&self, r: &Request) -> Result<Value, LlmError> {
        match r.role {
            Role::Prober => Ok(json!({"question":Q[self.0]})),
            Role::Grader => {
                assert!(r.user.contains(&format!(
                    "Question:\n{}\n\n<answer>\n{}\n</answer>",
                    Q[self.0], A[self.0]
                )));
                Ok(
                    json!({"question_checks":[{"criterion":"Election consequence","learner_quote":if self.1{A[self.0]}else{""}}],
            "rubric_hits":[],"contradiction":"","misconception_hit":null,"correctness":if self.1{"correct"}else{"partial"},
            "reasoning_depth":2,"answer_completeness":if self.1{1.0}else{0.0},"needs_narrower_probe":!self.1}),
                )
            }
            _ => panic!(),
        }
    }
}
macro_rules! cx {
    ($s:expr,$c:expr,$t:expr,$llm:expr) => {
        &mut Cx {
            store: $s,
            course: $c,
            clock: &mut || $t,
            llm: $llm,
        }
    };
}
fn seed(db: &mut Store) -> Course {
    let mut data = sample_course();
    data.kcs.truncate(1);
    data.edges.clear();
    let mut cfg = EngineCfg::default();
    cfg.diag.enabled = false;
    let id = db.create_course(&data, &cfg, &[], T - D).unwrap();
    db.load_course(id).unwrap()
}
fn ask(ctl: &mut Controller, s: &Store, c: &Course, i: usize, t: i64) {
    ctl.choices = false;
    let Step::Probe(p) = ctl.practise(cx!(s, c, t, &Tutor(i, true)), 0).unwrap() else {
        panic!()
    };
    assert_eq!(p.question, Q[i]);
}
fn answer(ctl: &mut Controller, s: &Store, c: &Course, i: usize, t: i64, conf: u8) {
    let r = ctl
        .answer(cx!(s, c, t, &Tutor(i, true)), A[i], Some(conf), 16000)
        .unwrap();
    assert_eq!(r.verdict, Verdict::Pass);
}
fn study(s: &Store, c: &Course, i: usize, t: i64, conf: u8) {
    let mut ctl = Controller::open(s, c).unwrap();
    ask(&mut ctl, s, c, i, t);
    answer(&mut ctl, s, c, i, t, conf);
    assert_eq!(ctl.state, replay(s, c).unwrap().1);
    reports::verify(s, c).unwrap();
}
fn send(s: &Store) -> Vec<String> {
    s.exchange(OWNER, vec![]).unwrap().0
}
fn receive(s: &Store, delta: bool, wire: &[String]) -> meno_engine::Res<u32> {
    if !delta {
        return Ok(s.exchange(OWNER, wire.to_vec())?.2);
    }
    let (nonce, _) = s.delta_begin(OWNER, false)?;
    for raw in wire {
        s.delta_stage(
            OWNER,
            &nonce,
            &format!("{:x}", Sha256::digest(raw.as_bytes())),
            Some(raw),
        )?;
    }
    Ok(s.delta_finish(OWNER, &nonce, "local-token")?.1)
}
fn inspect(s: &Store, c: &Course, now: i64) -> Value {
    reports::verify(s, c).unwrap();
    let (e, st, records) = replay(s, c).unwrap();
    let k = &st.kcs[0];
    let events = s
        .events(c.id)
        .unwrap()
        .into_iter()
        .map(|(_, ev)| ev)
        .collect::<Vec<_>>();
    json!({"events":events,"transcripts":s.recent_exchanges(c.id,0,20).unwrap(),"reviews":records,
 "level":k.level,"streak":k.exam_streak,"attempts":st.attempts,"unprompted":k.unprompted,
 "due":st.due_at(0,c.cfg.target_r),"next":format!("{:?}",e.next_action(&st,now))})
}
#[test]
fn backwards_training() {
    let mut db = Store::in_memory().unwrap();
    let c = seed(&mut db);
    study(&db, &c, 0, T + 6 * H, 4);
    study(&db, &c, 1, T, 1);
    let (_, st, r) = replay(&db, &c).unwrap();
    let (items, _) = fit::training_items(&reports::fsrs_history(&r));
    let history = &items[0].reviews;
    let order: Vec<_> = history.iter().map(|v| v.rating).collect();
    println!(
        "Replay {:?}; fit {order:?}; elapsed replay {} fit {} days; due {:?}",
        r.iter().map(|v| v.rating).collect::<Vec<_>>(),
        r[1].elapsed_days,
        history[1].delta_t,
        st.due_at(0, c.cfg.target_r)
    );
    assert_eq!(r[0].rating, Rating::Good);
    assert_eq!(r[1].rating, Rating::Hard);
    assert_eq!(order, [3, 2]);
    assert_eq!(history[1].delta_t, 0.);
}
#[test]
fn reveal_then_clock_reset() {
    let mut db = Store::in_memory().unwrap();
    let c = seed(&mut db);
    let mut ctl = Controller::open(&db, &c).unwrap();
    ask(&mut ctl, &db, &c, 0, FUTURE);
    ctl.give_up(cx!(&db, &c, FUTURE, &Tutor(0, true)), 2000)
        .unwrap();
    assert!(matches!(
        ctl.next(cx!(&db, &c, FUTURE, &Tutor(1, true))).unwrap(),
        Step::Tell { .. }
    ));
    assert!(matches!(
        ctl.next(cx!(&db, &c, FUTURE, &Tutor(1, true))).unwrap(),
        Step::Probe(_)
    ));
    answer(&mut ctl, &db, &c, 1, FUTURE, 4);
    let (e, st, _) = replay(&db, &c).unwrap();
    println!(
        "Future review at {FUTURE}, now {T}, automatic {:?}, manual {:?}",
        e.next_action(&st, T),
        e.practise(&st, 0)
    );
    assert!(matches!(e.next_action(&st,T),Action::Idle{until:Some(t)} if t>FUTURE));
    study(&db, &c, 2, T, 4);
    let slower = send(&db);
    let fast = Store::in_memory().unwrap();
    receive(&fast, true, &slower).unwrap();
    let other = fast.load_course(1).unwrap();
    study(&fast, &other, 3, FUTURE + 60_000, 4);
    assert_eq!(replay(&fast, &other).unwrap().1.kcs[0].unprompted, 0);
    study(&db, &c, 3, T + 60_000, 4);
    assert_eq!(replay(&db, &c).unwrap().1.kcs[0].unprompted, 0);
    study(&db, &c, 4, T + D, 4);
    let (_, st, r) = replay(&db, &c).unwrap();
    let k = &st.kcs[0];
    println!(
        "After correction and 3 passes: reveal {:?}, unprompted {}, level {}, due {:?}, reviews {}",
        k.told_at,
        k.unprompted,
        k.level,
        st.due_at(0, c.cfg.target_r),
        r.len()
    );
    assert_eq!(k.told_at, Some(FUTURE));
    assert_eq!(k.unprompted, 1);
    assert!(k.level >= 4);
}
#[test]
fn equal_and_dst() {
    // New York noon to noon, 2026-03-07/08 and 2026-10-31/11-01 (UTC offsets change).
    for (start, ms) in [
        (T, 0),
        (T, 213),
        (1_772_902_800_000, 23 * H),
        (1_793_462_400_000, 25 * H),
    ] {
        let mut db = Store::in_memory().unwrap();
        let c = seed(&mut db);
        study(&db, &c, 0, start, 4);
        study(&db, &c, 1, start + ms, 4);
        let (e, st, r) = replay(&db, &c).unwrap();
        assert_eq!(r.len(), 2);
        assert_eq!(st.attempts, 2);
        assert!((r[1].elapsed_days - ms as f64 / D as f64).abs() < 1e-10);
        let due = st.due_at(0, c.cfg.target_r).unwrap();
        println!(
            "Gap {ms} ms = {:.8} days, due {due}, action at due {:?}",
            r[1].elapsed_days,
            e.next_action(&st, due)
        );
        assert!(matches!(e.next_action(&st, due), Action::Probe { .. }));
    }
}

const ORDERS: [[usize; 3]; 6] = [
    [0, 1, 2],
    [0, 2, 1],
    [1, 0, 2],
    [1, 2, 0],
    [2, 0, 1],
    [2, 1, 0],
];
fn permute(raw: &[String], order: [usize; 3]) -> Vec<String> {
    let mut out = order.map(|i| raw[i].clone()).to_vec();
    out.push(out[0].clone());
    out
}
#[test]
fn correction_before_grade_on_clock_and_wire() {
    let mut s = Store::in_memory().unwrap();
    let c = seed(&mut s);
    send(&s);
    let mut ctl = Controller::open(&s, &c).unwrap();
    ask(&mut ctl, &s, &c, 0, T + H);
    assert_eq!(
        ctl.answer(cx!(&s, &c, T + H, &Tutor(0, false)), A[0], None, 25000)
            .unwrap()
            .verdict,
        Verdict::Vague
    );
    let before = send(&s);
    let corrected = ctl
        .dispute(cx!(&s, &c, T, &Tutor(0, true)), Some("Check overlap."))
        .unwrap()
        .unwrap();
    assert_eq!(corrected.verdict, Verdict::Pass);
    let raw = send(&s);
    assert_eq!(raw.len(), 3);
    let expected = inspect(&s, &c, T + 2 * H);
    let (_, st, r) = replay(&s, &c).unwrap();
    assert_eq!(
        (st.attempts, r.len(), r[0].ts, r[0].rating),
        (1, 1, T + H, Rating::Good)
    );
    assert_eq!(expected["events"][2]["ts"], T);
    assert!(
        expected["transcripts"][0][2]
            .as_str()
            .unwrap()
            .contains("second_marking")
    );
    assert_eq!(expected["transcripts"][0][1], A[0]);
    for delta in [false, true] {
        for order in ORDERS {
            let peer = Store::in_memory().unwrap();
            let wires = permute(&raw, order);
            for _ in 0..2 {
                assert_eq!(receive(&peer, delta, &wires).unwrap(), 0);
                assert_eq!(
                    inspect(&peer, &peer.load_course(1).unwrap(), T + 2 * H),
                    expected
                );
            }
            let versions = peer.versions().unwrap();
            assert_eq!(versions.len(), 3);
            let old = format!("{:x}", Sha256::digest(before[1].as_bytes()));
            let id = peer.recover_version(&old).unwrap();
            assert_eq!(peer.recent_exchanges(id, 0, 1).unwrap()[0].1, A[0]);
            assert_eq!(peer.events(id).unwrap().len(), 2);
            assert_eq!(
                inspect(&peer, &peer.load_course(1).unwrap(), T + 2 * H),
                expected
            );
        }
        let late = Store::in_memory().unwrap();
        receive(&late, delta, &raw[..1]).unwrap();
        assert!(receive(&late, delta, &raw[2..]).is_err());
        assert!(late.events(1).unwrap().is_empty());
        receive(&late, delta, &raw).unwrap();
        assert_eq!(
            inspect(&late, &late.load_course(1).unwrap(), T + 2 * H),
            expected
        );
    }
    println!(
        "Correction at {T} replaces grade dated {}, single review at {}, due {}, old version reachable. Both paths x six orders + retry.",
        T + H,
        r[0].ts,
        expected["due"]
    );
}
#[test]
fn parallel_study() {
    for shift in [0, 213, 6 * H, -6 * H] {
        let mut root = Store::in_memory().unwrap();
        seed(&mut root);
        let base = send(&root);
        let mut wire = base.clone();
        for (i, t) in [(0, T), (1, T + shift)] {
            let db = Store::in_memory().unwrap();
            receive(&db, true, &base).unwrap();
            study(&db, &db.load_course(1).unwrap(), i, t, 4);
            wire.push(send(&db)[1].clone());
        }
        let mut oracle = None;
        for delta in [false, true] {
            for order in ORDERS {
                let db = Store::in_memory().unwrap();
                let batch = permute(&wire, order);
                for _ in 0..2 {
                    assert_eq!(receive(&db, delta, &batch).unwrap(), 0);
                    let c = db.load_course(1).unwrap();
                    let snap = inspect(&db, &c, T + 12 * H);
                    let ev = db.events(1).unwrap();
                    assert_eq!(ev.len(), 4);
                    let pairs = db.recent_exchanges(1, 0, 8).unwrap();
                    assert_eq!(pairs.len(), 2);
                    for (i, t) in [(0, T), (1, T + shift)] {
                        let pos = pairs.iter().position(|v| v.0 == Q[i]).unwrap();
                        assert_eq!(pairs[pos].1, A[i]);
                        assert_eq!(ev[pos * 2 + 1].1.ts, t);
                        assert!(matches!(
                            ev[pos * 2 + 1].1.kind,
                            EventKind::AttemptGraded { .. }
                        ));
                    }
                    assert_eq!(snap["attempts"], 2);
                    assert_eq!(snap["reviews"].as_array().unwrap().len(), 2);
                    if let Some(ref expected) = oracle {
                        assert_eq!(&snap, expected)
                    } else {
                        println!(
                            "Offline skew {shift} ms, replay times {} {}, due {}, next {}",
                            ev[1].1.ts, ev[3].1.ts, snap["due"], snap["next"]
                        );
                        oracle = Some(snap);
                    }
                }
            }
        }
    }
}
#[test]
fn identical_stamp_different_answers() {
    let mut s = Store::in_memory().unwrap();
    let c = seed(&mut s);
    let mut ctl = Controller::open(&s, &c).unwrap();
    ask(&mut ctl, &s, &c, 0, T);
    let mut raw = send(&s);
    for pass in [true, false] {
        let p = Store::in_memory().unwrap();
        receive(&p, true, &raw[..1]).unwrap();
        let c = p.load_course(1).unwrap();
        let mut ctl = Controller::open(&p, &c).unwrap();
        assert!(matches!(
            ctl.next(cx!(&p, &c, T, &Tutor(0, true))).unwrap(),
            Step::Probe(_)
        ));
        if pass {
            answer(&mut ctl, &p, &c, 0, T, 4)
        } else {
            ctl.give_up(cx!(&p, &c, T, &Tutor(0, true)), 5000).unwrap();
        }
        raw.push(send(&p)[1].clone());
    }
    for delta in [false, true] {
        for order in ORDERS {
            let p = Store::in_memory().unwrap();
            assert_eq!(receive(&p, delta, &permute(&raw, order)).unwrap(), 1);
            assert_eq!(p.events(1).unwrap().len(), 2);
            let branches = p
                .versions()
                .unwrap()
                .into_iter()
                .filter(|v| v.conflict)
                .collect::<Vec<_>>();
            assert_eq!(branches.len(), 2);
            let mut answers = vec![];
            for b in branches {
                assert_eq!(b.timestamp, T);
                let fork = p.recover_version(&b.hash).unwrap();
                let x = p.recent_exchanges(fork, 0, 2).unwrap();
                assert_eq!(x[0].0, Q[0]);
                answers.push(x[0].1.clone());
            }
            answers.sort();
            assert_eq!(answers, ["", A[0]]);
        }
    }
    println!("Equal-ms branches: explicit conflict, two recoverable answers, one active branch.");
}

#[test]
fn disk_and_peer_resume_exam() {
    use meno_engine::offline::OfflineTutor;
    let dir = std::env::temp_dir().join(format!("meno-clock-exam-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let file = dir.join("airplane.sqlite");
    let mut db = Store::open(&file).unwrap();
    let c = seed(&mut db);
    let mut ctl = Controller::open(&db, &c).unwrap();
    ctl.set_goal(cx!(&db, &c, T, &OfflineTutor), true).unwrap();
    ctl.choices = true;
    let mut entries = vec![];
    for (i, ts) in [T, T, T + 213, T - 6 * H].into_iter().enumerate() {
        let Step::Probe(shown) = ctl.practise(cx!(&db, &c, ts, &OfflineTutor), 0).unwrap() else {
            panic!()
        };
        let key = include_str!("../src/exam.txt")
            .lines()
            .filter_map(|s| s.split_once('|'))
            .find(|(q, _)| *q == shown.question)
            .unwrap()
            .1
            .split('|')
            .next()
            .unwrap();
        let option = shown.options.iter().position(|s| s == key).unwrap();
        let raw = send(&db);
        drop(ctl);
        drop(db);
        db = Store::open(&file).unwrap();
        let peer = Store::in_memory().unwrap();
        receive(&peer, true, &raw).unwrap();
        for store in [&peer, &db] {
            let course = store.load_course(1).unwrap();
            let mut session = Controller::open(store, &course).unwrap();
            let Step::Probe(resumed) = session
                .next(cx!(store, &course, ts - H, &OfflineTutor))
                .unwrap()
            else {
                panic!()
            };
            assert_eq!(
                (&resumed.question, &resumed.options),
                (&shown.question, &shown.options)
            );
            assert_eq!(
                session
                    .choose(
                        cx!(store, &course, ts, &OfflineTutor),
                        option,
                        Some(4),
                        8400
                    )
                    .unwrap()
                    .verdict,
                Verdict::Pass
            );
            assert_eq!(session.state.kcs[0].exam_streak as usize, i + 1);
            assert!(
                session
                    .choose(
                        cx!(store, &course, ts, &OfflineTutor),
                        option,
                        Some(4),
                        8400
                    )
                    .is_err()
            );
        }
        let expected = inspect(&db, &c, T);
        assert_eq!(expected, inspect(&peer, &peer.load_course(1).unwrap(), T));
        entries.push((shown.question, key));
        ctl = Controller::open(&db, &c).unwrap();
        ctl.choices = true;
    }
    assert_eq!(
        (
            ctl.state.kcs[0].exam_streak,
            ctl.state.kcs[0].level,
            ctl.state.attempts
        ),
        (4, 4, 4)
    );
    let exchanges = db.recent_exchanges(1, 0, 9).unwrap();
    for (i, (question, key)) in entries.iter().enumerate() {
        assert_eq!(exchanges[i].0, *question);
        assert_eq!(exchanges[i].1, *key);
    }
    let wire = send(&db);
    let peer = Store::in_memory().unwrap();
    for _ in 0..2 {
        receive(&peer, true, &wire).unwrap();
    }
    let c2 = peer.load_course(1).unwrap();
    assert_eq!(inspect(&peer, &c2, T), inspect(&db, &c, T));
    let due = ctl.state.due_at(0, c.cfg.target_r).unwrap();
    let next = |s: &Store, c: &Course| {
        let mut ctl = Controller::open(s, c).unwrap();
        ctl.choices = true;
        let Step::Probe(q) = ctl.next(cx!(s, c, due + 60_000, &OfflineTutor)).unwrap() else {
            panic!()
        };
        (q.question, q.options)
    };
    let q = next(&db, &c);
    assert_eq!(q, next(&peer, &c2));
    println!(
        "Exam disk + peer: 4 distinct attempts, streak 4, due {due}, next {}",
        q.0
    );
    drop(db);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn legacy_cache_is_exact_and_read_only() {
    let mut db = Store::in_memory().unwrap();
    let c = seed(&mut db);
    let mut ctl = Controller::open(&db, &c).unwrap();
    ask(&mut ctl, &db, &c, 0, FUTURE);
    ctl.give_up(cx!(&db, &c, FUTURE, &Tutor(0, true)), 1000)
        .unwrap();
    ctl.next(cx!(&db, &c, FUTURE, &Tutor(1, true))).unwrap();
    ctl.next(cx!(&db, &c, FUTURE, &Tutor(1, true))).unwrap();
    answer(&mut ctl, &db, &c, 1, FUTURE, 4);
    study(&db, &c, 2, T, 4);
    study(&db, &c, 3, T + D, 4);
    let events = db
        .events(1)
        .unwrap()
        .into_iter()
        .map(|(_, e)| e)
        .collect::<Vec<_>>();
    let legacy = ctl.engine.legacy_clock_reviews(&c.params, &events).unwrap();
    let (engine, st, current) = replay(&db, &c).unwrap();
    assert_eq!(legacy.last().unwrap().level_after, 3);
    assert_eq!(current.last().unwrap().level_after, 4);
    let snap = inspect(&db, &c, T + D);
    let wire = send(&db);
    let original = db.cached_reviews(1).unwrap();
    for ((seq, _), r) in original.iter().zip(&legacy) {
        db.cache_review(1, *seq, r).unwrap();
    }
    let old = db.cached_reviews(1).unwrap();
    assert_ne!(original, old);
    assert_eq!(inspect(&db, &c, T + D), snap);
    assert_eq!(send(&db), wire);
    assert_eq!(db.cached_reviews(1).unwrap(), old);
    assert_eq!(engine.replay(&c.params, &events).unwrap().0, st);
    study(&db, &c, 4, T + 2 * D, 4);
    let mut forged = legacy.last().unwrap().clone();
    forged.ts += 1;
    db.cache_review(1, old.last().unwrap().0, &forged).unwrap();
    assert!(reports::verify(&db, &c).is_err());
    println!(
        "Exact legacy cache accepted, no revision changed, mixed cache verified and 1 ms corruption rejected."
    );
}
