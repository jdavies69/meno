//! Local deterministic fixtures. No provider, tutor, account, or profile.
use meno_core::evidence::Verdict;
use meno_core::{Attempt, EngineCfg, Event, EventKind};
use meno_engine::{
    controller::{Asked, Controller, Cx, Step, replay},
    guards,
    llm::{Llm, LlmError, Request, Role},
    offline::sample_course,
    store::{Course, Store},
};
use serde_json::{Value, json};

struct Fixture(Value);
impl Llm for Fixture {
    fn complete(&self, r: &Request) -> Result<Value, LlmError> {
        if self.0.is_null() {
            return Err(LlmError::Http("fixture offline".into()));
        }
        if let Some(q) = self.0.get("expected") {
            assert_eq!(r.role, Role::Grader);
            assert!(r.user.contains(&format!(
                "\nQuestion:\n{}\n\n<answer>\n{}\n</answer>",
                q.as_str().unwrap(),
                self.0["answer"].as_str().unwrap()
            )));
            return Ok(self.0["mark"].clone());
        }
        assert_eq!(r.role, Role::Prober);
        if let Some(stage) = self.0["stage"].as_u64() {
            assert!(r.user.contains(&format!("Exam stage {stage}:")));
        }
        Ok(self.0["draft"].clone())
    }
    fn describe(&self) -> String {
        "fixed transcript".into()
    }
}

fn offer(row: &str, stage: Option<u8>) -> Fixture {
    let f: Vec<_> = row.split('|').collect();
    let wrong:Vec<_>=f[2..].iter().enumerate().map(|(i,text)|json!({"text":text,"misconception":if i==0{Some("two-leaders-one-term")}else{None}})).collect();
    Fixture(json!({"stage":stage,"draft":{"question":f[0],"correct":f[1],"distractors":wrong}}))
}
fn bank() -> Vec<&'static str> {
    include_str!("../src/exam.txt")
        .lines()
        .skip(1)
        .take_while(|l| l.contains('|'))
        .collect()
}
fn setup(exam: bool) -> (Store, Course, Controller) {
    let mut db = Store::in_memory().unwrap();
    let mut cfg = EngineCfg::default();
    cfg.diag.enabled = false;
    let id = db.create_course(&sample_course(), &cfg, &[], 0).unwrap();
    let c = db.load_course(id).unwrap();
    let mut ctl = Controller::open(&db, &c).unwrap();
    if exam {
        ctl.set_goal(
            &mut Cx {
                store: &db,
                course: &c,
                llm: &Fixture(Value::Null),
                clock: &mut || 1,
            },
            true,
        )
        .unwrap();
    }
    ctl.choices = true;
    (db, c, ctl)
}
fn asked(step: Step) -> Asked {
    let Step::Probe(q) = step else {
        panic!("wanted a probe: {step:?}")
    };
    q
}
fn emit(name: &str, rows: Value) {
    println!("PATH {}", json!({"name":name,"rows":rows}));
}
fn row(q: &Asked, answer: &str, result: &str, ctl: &Controller) -> Value {
    let st = &ctl.state.kcs[q.kc];
    json!({"question":q.question,"choices":q.options,"concept":q.kc,"answer":answer,"result":result,
        "goal":if ctl.state.exam{"Exam readiness"}else{"Deeper understanding"},"level":st.level,
        "streak":st.exam_streak,"depth":q.depth,"attempts":ctl.state.attempts})
}
#[test]
fn paths_choice_histories() {
    for (name, exam, picks, ms, confidence) in [
        ("Strong · exam", true, "++++", 7400, None),
        ("Strong · depth", false, "++++", 7400, None),
        ("Improving", true, "-+++++", 5400, None),
        ("Rapid guesses", true, "-+-+-+-", 180, None),
        ("Low confidence", true, "++++", 270, Some(1)),
        ("Fast and correct", true, "++++", 180, None),
    ] {
        let (db, c, mut ctl) = setup(exam);
        let mut trace = vec![];
        let mut t = 100;
        let mut follow = false;
        for (i, pick) in picks.chars().enumerate() {
            t += 86_400_000;
            let fields: Vec<_> = bank()[i].split('|').collect();
            let stage = exam.then_some(ctl.state.kcs[0].exam_streak.min(3) + 1);
            let f = offer(bank()[i], stage);
            let mut cx = Cx {
                store: &db,
                course: &c,
                llm: &f,
                clock: &mut || {
                    t += 1;
                    t
                },
            };
            let q = asked(
                if follow {
                    ctl.next(&mut cx)
                } else {
                    ctl.practise(&mut cx, 0)
                }
                .unwrap(),
            );
            assert_eq!((q.question.as_str(), q.kc), (fields[0], 0));
            assert_eq!(q.depth > 0, follow);
            let answer = if pick == '+' { fields[1] } else { fields[2] };
            let option = q.options.iter().position(|o| o == answer).unwrap();
            let mark = ctl.choose(&mut cx, option, confidence, ms).unwrap();
            assert_eq!(mark.verdict == Verdict::Pass, pick == '+');
            if pick == '-' {
                assert_eq!(mark.misconception, Some(0));
            }
            if follow {
                assert_eq!(ctl.state.kcs[0].exam_streak, 0);
            }
            follow = mark.closed.is_none();
            let mut r = row(&q, answer, &format!("{:?}", mark.verdict), &ctl);
            r["ms"] = json!(ms);
            r["confidence"] = json!(confidence);
            r["stage"] = json!(stage);
            r["tag"] = json!(mark.misconception);
            trace.push(r);
            assert_eq!(replay(&db, &c).unwrap().1, ctl.state);
        }
        emit(name, json!(trace));
        let st = &ctl.state.kcs[0];
        assert_eq!(
            st.level >= 4,
            matches!(
                name,
                "Strong · exam" | "Strong · depth" | "Improving" | "Fast and correct"
            )
        );
        assert!(!st.explain_pass && st.level < 5);
        assert!(ctl.state.kcs[1..].iter().all(|k| k.level == 0));
    }
}
#[test]
fn paths_repeats() {
    let (db, c, mut ctl) = setup(true);
    let mut t = 100;
    let mut trace = vec![];
    let mut rejected = vec![];
    for (i,(draft,expected)) in [
        (bank()[0],true),
        ("HOW MANY BALLOTS ELECT A LEADER AMONG SEVEN MEMBERS?|Four|7|5|3",false),
        ("How many ballots elect a leader among seven members?|Four|3|7|5",false),
        ("How many ballots must elect the leader among all seven members here today?|Four votes|Three votes|Five votes|Seven votes",false),
        ("Among seven members, how many ballots must a leader have to be elected?|Four ballots|Five ballots|Seven ballots|Three ballots",false),
        ("Which count wins a seven-seat council election?|4|3|7|5",false),
        ("What is the winning threshold on a council of seven?|Four|Seven|Five|Three",false),
        (bank()[1],true)
    ].iter().enumerate(){
        t+=86_400_000;
        let fixture=offer(draft,None);
        let mut cx=Cx{store:&db,course:&c,llm:&fixture,clock:&mut ||{t+=1;t}};
        let before=db.events(c.id).unwrap().len();
        let result=ctl.practise(&mut cx,0);
        let ok=result.is_ok();
        let mut record=json!({"question":draft.split('|').next().unwrap(),"choices":draft.split('|').skip(1).collect::<Vec<_>>(),"result":if ok{"Accepted"}else{"Rejected"},"expected":expected,"goal":"Exam readiness","concept":0});
        if ok!=*expected{rejected.push(i)}
        if ok{
            let q=asked(result.unwrap());let key=draft.split('|').nth(1).unwrap();
            let index=q.options.iter().position(|o|o==key).unwrap();
            ctl.choose(&mut cx,index,None,5400).unwrap();
            record["choices"]=json!(q.options);record["answer"]=json!(key);
        }else{assert_eq!(db.events(c.id).unwrap().len(),before);}
        record["streak"]=json!(ctl.state.kcs[0].exam_streak);
        record["level"]=json!(ctl.state.kcs[0].level);
        trace.push(record);
    }
    emit("Memorized prompts", json!(trace));
    assert!(
        rejected.is_empty(),
        "unexpected admission decisions {rejected:?}"
    );
    assert_eq!(ctl.state.kcs[0].exam_streak, 2);
}
#[test]
fn paths_resume_and_scope() {
    let (db, c, mut ctl) = setup(true);
    let f = offer(bank()[0], Some(1));
    let mut t = 10;
    let mut cx = Cx {
        store: &db,
        course: &c,
        llm: &f,
        clock: &mut || {
            t += 1;
            t
        },
    };
    let q = asked(ctl.next(&mut cx).unwrap());
    let before = db.events(c.id).unwrap();
    assert!(ctl.choose(&mut cx, 99, None, 20).is_err());
    drop(ctl);
    let mut ctl = Controller::open(&db, &c).unwrap();
    let mut off = Cx {
        llm: &Fixture(Value::Null),
        ..cx
    };
    let resumed = asked(
        ctl.next(&mut off)
            .expect("restore the displayed question without a new draft"),
    );
    assert_eq!(resumed, q);
    assert_eq!(db.events(c.id).unwrap(), before);
    let mut trace = vec![row(&q, "", "Cancelled · reopened offline", &ctl)];
    let i = q.options.iter().position(|s| s == "4").unwrap();
    let mark = ctl.choose(&mut off, i, None, 5300).unwrap();
    assert_eq!((mark.score.hits, mark.score.points), (1, 1));
    assert!(
        mark.hits.is_empty(),
        "recognition is not evidence of every lesson criterion"
    );
    trace.push(row(
        &q,
        "4",
        "Pass · one question, no unearned rubric hits",
        &ctl,
    ));
    assert!(ctl.choose(&mut off, i, None, 200).is_err());
    let f = offer(bank()[1], Some(2));
    let mut cx = Cx { llm: &f, ..off };
    let pending = asked(ctl.practise(&mut cx, 0).unwrap());
    ctl.set_goal(&mut cx, false).unwrap();
    assert!(ctl.choose(&mut cx, 0, None, 80).is_err());
    trace.push(row(
        &pending,
        "",
        "Goal changed · stale choice rejected",
        &ctl,
    ));
    ctl.set_goal(&mut cx, true).unwrap();
    assert_eq!(ctl.state.kcs[0].exam_streak, 1);
    assert_eq!(ctl.state.attempts, 1);
    trace.push(row(
        &pending,
        "",
        "Exam progress restored · no new answer",
        &ctl,
    ));
    assert_eq!(replay(&db, &c).unwrap().1, ctl.state);
    emit("Cancel and switch", json!(trace));
}
#[test]
fn paths_prerequisites() {
    let (db, c, mut ctl) = setup(false);
    let f = offer(bank()[0], None);
    let mut t = 0;
    let mut cx = Cx {
        store: &db,
        course: &c,
        llm: &f,
        clock: &mut || {
            t += 1;
            t
        },
    };
    let edge = c.content.edges.first().unwrap();
    assert!(ctl.practise(&mut cx, edge.dependent).is_err());
    let q = asked(ctl.next(&mut cx).unwrap());
    assert_eq!(q.kc, 0);
    let bad = Event {
        ts: 100,
        kind: EventKind::AttemptGraded {
            kc: 1,
            attempt: Attempt {
                evidence: guards::chosen(true, None),
                confidence: None,
                options: 4,
                latency_ms: 3000,
                answer_chars: 0,
            },
        },
    };
    let before = ctl.state.clone();
    assert!(ctl.engine.apply(&mut ctl.state, &bad).is_err());
    assert_eq!(ctl.state, before);
    emit(
        "Missing prerequisites",
        json!([{"question":c.content.kcs[edge.dependent].statement,"concept":edge.dependent,"result":"Blocked · prerequisite missing","goal":"Deeper understanding"},row(&q,"","Wrong concept rejected · no state change",&ctl)]),
    );
}
fn recorded(q: &str, a: &str, quotes: &[&str]) -> Fixture {
    let checks: Vec<_> = quotes
        .iter()
        .enumerate()
        .map(|(i, s)| json!({"criterion":format!("Requested point {}",i+1),"learner_quote":s}))
        .collect();
    let partial = quotes.contains(&"");
    Fixture(json!({"expected":q,"answer":a,"mark":{
        "question_checks":checks,"rubric_hits":[],"contradiction":"","misconception_hit":null,
        "correctness":if partial{"partial"}else{"correct"},"reasoning_depth":2,
        "answer_completeness":if partial{0.5}else{1.0},"needs_narrower_probe":partial}}))
}
#[test]
fn paths_exact_question() {
    let (db, c, mut ctl) = setup(false);
    ctl.choices = false;
    let mut t = 200;
    let mut trace = vec![];
    let mut original = None;
    for (i, (q, a, quotes)) in [
        (
            "What connects two winning groups in this election?",
            "They share a server.",
            vec!["share a server"],
        ),
        (
            "Why do winning groups intersect and what prevents a double victory?",
            "They have a machine in common.",
            vec!["machine in common", ""],
        ),
        (
            "What limits that machine's support during this round?",
            "It can vote only once.",
            vec!["vote only once"],
        ),
    ]
    .into_iter()
    .enumerate()
    {
        t += 86_400_000;
        let f = Fixture(json!({"draft":{"question":q}}));
        let mut cx = Cx {
            store: &db,
            course: &c,
            llm: &f,
            clock: &mut || {
                t += 1;
                t
            },
        };
        let shown = asked(
            if i == 2 {
                ctl.next(&mut cx)
            } else {
                ctl.practise(&mut cx, 0)
            }
            .unwrap(),
        );
        assert_eq!(shown.question, q);
        let before = db.events(c.id).unwrap();
        assert!(
            ctl.answer(
                &mut Cx {
                    llm: &Fixture(Value::Null),
                    clock: &mut *cx.clock,
                    ..cx
                },
                a,
                None,
                8000
            )
            .is_err()
        );
        assert_eq!(db.events(c.id).unwrap(), before);
        let fixture = recorded(q, a, &quotes);
        let mut cx = Cx {
            llm: &fixture,
            ..cx
        };
        let mark = ctl.answer(&mut cx, a, None, 8000).unwrap();
        assert_eq!(mark.score.hits, 1);
        assert_eq!(mark.score.points, quotes.len());
        assert_eq!(
            mark.verdict,
            if i == 1 {
                Verdict::Vague
            } else {
                Verdict::Pass
            }
        );
        assert!(mark.hits.is_empty());
        if i == 1 {
            original = Some((shown.clone(), a, fixture));
        }
        trace.push(row(
            &shown,
            a,
            &format!("{:?} · 1/{} requested points", mark.verdict, quotes.len()),
            &ctl,
        ));
    }
    let (shown, a, fixture) = original.unwrap();
    assert_eq!(ctl.disputed_question(), Some(shown.question.as_str()));
    let mut cx = Cx {
        store: &db,
        course: &c,
        llm: &fixture,
        clock: &mut || {
            t += 1;
            t
        },
    };
    let before = db.events(c.id).unwrap();
    assert!(
        ctl.dispute(&mut cx, Some("Please check the first response again."))
            .unwrap()
            .is_none()
    );
    assert_eq!(db.events(c.id).unwrap(), before);
    let rows = db.recent_exchanges(c.id, 0, 3).unwrap();
    for (i, (q, answer, grade)) in rows.iter().enumerate() {
        assert_eq!(&trace[i]["question"], q);
        assert_eq!(&trace[i]["answer"], answer);
        let log: Value = serde_json::from_str(grade.as_ref().unwrap()).unwrap();
        assert_eq!(log.get("second_marking").is_some(), i == 1);
    }
    trace.push(row(&shown, a, "Rechecked original · remains partial", &ctl));
    assert_eq!(replay(&db, &c).unwrap().1, ctl.state);
    emit("Written answers", json!(trace));
}
#[test]
fn paths_single_pick_is_not_lesson_coverage() {
    let (db, c, mut ctl) = setup(true);
    let f = offer(bank()[0], Some(1));
    let mut t = 100;
    let mut cx = Cx {
        store: &db,
        course: &c,
        llm: &f,
        clock: &mut || {
            t += 1;
            t
        },
    };
    let q = asked(ctl.next(&mut cx).unwrap());
    let i = q.options.iter().position(|s| s == "4").unwrap();
    let mark = ctl.choose(&mut cx, i, None, 5300).unwrap();
    assert_eq!((mark.score.hits, mark.score.points), (1, 1));
    assert!(
        mark.hits.is_empty(),
        "one number cannot demonstrate both lesson criteria: {:?}",
        mark.hits
    );
}

#[test]
fn paths_disk_and_peer_resume_after_distractor() {
    let dir = std::env::temp_dir().join(format!("meno-synthetic-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let file = dir.join("learner.sqlite");
    let mut t = 100;
    let (follow, events, wire) = {
        let mut db = Store::open(&file).unwrap();
        let mut cfg = EngineCfg::default();
        cfg.diag.enabled = false;
        let id = db.create_course(&sample_course(), &cfg, &[], 0).unwrap();
        let c = db.load_course(id).unwrap();
        let mut ctl = Controller::open(&db, &c).unwrap();
        let f = offer(bank()[0], Some(1));
        let mut cx = Cx {
            store: &db,
            course: &c,
            llm: &f,
            clock: &mut || {
                t += 1;
                t
            },
        };
        ctl.set_goal(&mut cx, true).unwrap();
        let first = asked(ctl.next(&mut cx).unwrap());
        let wrong = first.options.iter().position(|s| s == "3").unwrap();
        assert_eq!(
            ctl.choose(&mut cx, wrong, None, 180).unwrap().misconception,
            Some(0)
        );
        let f = offer(bank()[1], Some(1));
        let follow = asked(ctl.next(&mut Cx { llm: &f, ..cx }).unwrap());
        assert_eq!(follow.depth, 1);
        assert_ne!(first.question, follow.question);
        (
            follow,
            db.events(id).unwrap().len(),
            db.exchange("synthetic", vec![]).unwrap().0,
        )
    };
    let peer = Store::in_memory().unwrap();
    peer.exchange("synthetic", wire.clone()).unwrap();
    let db = Store::open(&file).unwrap();
    let mut trace = vec![];
    for (engine, label) in [
        (&db, "Same device · disk reopen"),
        (&peer, "Peer · imported snapshot"),
    ] {
        let c = engine.load_course(1).unwrap();
        let mut ctl = Controller::open(engine, &c).unwrap();
        let mut cx = Cx {
            store: engine,
            course: &c,
            llm: &Fixture(Value::Null),
            clock: &mut || {
                t += 1;
                t
            },
        };
        let q = asked(ctl.next(&mut cx).unwrap());
        assert_eq!(q, follow);
        assert_eq!(engine.events(1).unwrap().len(), events);
        trace.push(row(&q, "", label, &ctl));
    }
    let c = peer.load_course(1).unwrap();
    let mut ctl = Controller::open(&peer, &c).unwrap();
    let mut cx = Cx {
        store: &peer,
        course: &c,
        llm: &Fixture(Value::Null),
        clock: &mut || {
            t += 1;
            t
        },
    };
    let q = asked(ctl.next(&mut cx).unwrap());
    let i = q.options.iter().position(|s| s == "Only the six").unwrap();
    assert_eq!(
        ctl.choose(&mut cx, i, None, 5000).unwrap().verdict,
        Verdict::Pass
    );
    let changes = peer.exchange("synthetic", wire).unwrap().0;
    assert!(db.exchange("synthetic", changes.clone()).unwrap().1);
    assert!(!db.exchange("synthetic", changes).unwrap().1);
    assert_eq!(replay(&db, &c).unwrap().1, ctl.state);
    assert_eq!(ctl.state.kcs[0].exam_streak, 0);
    assert_eq!(meno_engine::reports::verify(&db, &c).unwrap().reviews, 1);
    trace.push(row(
        &q,
        "Only the six",
        "Synced once · no independent credit",
        &ctl,
    ));
    emit("Offline handoff", json!(trace));
    drop(db);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn paths_legacy_rows_and_invalid_keys() {
    let (db, c, mut ctl) = setup(true);
    let f = offer(bank()[0], Some(1));
    let mut t = 0;
    let mut cx = Cx {
        store: &db,
        course: &c,
        llm: &f,
        clock: &mut || {
            t += 1;
            t
        },
    };
    let q = asked(ctl.next(&mut cx).unwrap());
    let events = db.events(1).unwrap();
    let seq = events.last().unwrap().0;
    let invalid = json!({"pending_version":1,"purpose":"introduce","fallback":false,
        "choices":{"options":q.options,"correct":9,"misconceptions":[null,null,null,null]}});
    db.save_transcript(1, seq, 0, &q.question, None, Some(&invalid.to_string()))
        .unwrap();
    let mut reopened = Controller::open(&db, &c).unwrap();
    assert!(reopened.next(&mut cx).is_err());
    assert_eq!(db.events(1).unwrap(), events);
    db.save_transcript(1, seq, 0, &q.question, None, None)
        .unwrap();
    let f = offer(bank()[1], Some(1));
    let fresh = asked(reopened.next(&mut Cx { llm: &f, ..cx }).unwrap());
    assert_ne!(fresh.question, q.question);
    assert_eq!(reopened.state.attempts, 0);
}

#[test]
fn paths_goal_isolation_and_recall() {
    let (db, c, mut ctl) = setup(true);
    let mut t = 100;
    let mut trace = vec![];
    for i in 0..4 {
        t += 86_400_000;
        let f = offer(bank()[i], Some((i + 1) as u8));
        let mut cx = Cx {
            store: &db,
            course: &c,
            llm: &f,
            clock: &mut || {
                t += 1;
                t
            },
        };
        let q = asked(ctl.practise(&mut cx, 0).unwrap());
        let key = bank()[i].split('|').nth(1).unwrap();
        let k = q.options.iter().position(|o| o == key).unwrap();
        ctl.choose(&mut cx, k, None, 5000).unwrap();
        trace.push(row(&q, key, "Pass", &ctl));
    }
    let mut cx = Cx {
        store: &db,
        course: &c,
        llm: &Fixture(Value::Null),
        clock: &mut || {
            t += 1;
            t
        },
    };
    let before = replay(&db, &c).unwrap().2;
    assert_eq!(before.len(), 4);
    let predictions = meno_engine::reports::predictions(&before);
    assert_eq!(predictions.len(), 3);
    for ((p, r), rec) in predictions.iter().zip(before.iter().skip(1)) {
        assert_eq!((Some(*p), *r), (rec.predicted_r, rec.recalled));
    }
    for (exam, want) in [(false, 0), (true, 4), (false, 0), (true, 4)] {
        ctl.set_goal(&mut cx, exam).unwrap();
        let (_, state, history) = replay(&db, &c).unwrap();
        assert_eq!(history, before);
        assert_eq!(state.kcs[0].level, want);
        assert_eq!(state.attempts, 4);
        trace.push(json!({"question":"Switch course goal","result":"Same four answers · same four review records","goal":if exam{"Exam readiness"}else{"Deeper understanding"},"concept":0,"attempts":4,"level":want}));
    }
    emit("Goal isolation", json!(trace));
}
