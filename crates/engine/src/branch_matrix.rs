use super::*;
use crate::{controller, ingest, offline::OfflineTutor, roles};
use meno_core::{Attempt, ProbeKind};
const OWNER: &str = "fictional";
const DAY: i64 = 86_400_000;
const START: i64 = 1_735_689_600_000;
const TEXT: &str = "Water boils when its vapour pressure equals the pressure of the air around it. Air pressure falls as you climb, so water boils at a lower temperature on a mountain than at the coast. Food therefore takes longer to cook at altitude, because the water never gets as hot. A pressure cooker raises the pressure inside the pot, which raises the boiling point and shortens cooking time.";
fn seed() -> Store {
    history(false)
}
fn history(old: bool) -> Store {
    let mut s = Store::in_memory().unwrap();
    let chunks = ingest::chunk(TEXT);
    let r = roles::extract(&OfflineTutor, &chunks).unwrap();
    let c = CourseContent {
        title: "Alpine kitchen".into(),
        origin: "Synthetic notes".into(),
        provenance: "source".into(),
        chunks,
        kcs: r.kcs,
        edges: r.edges,
    };
    let id = s
        .create_course(&c, &EngineCfg::default(), &[], START)
        .unwrap();
    s.append(
        id,
        &Event {
            ts: START + 1,
            kind: EventKind::DiagSkipped,
        },
    )
    .unwrap();
    mark(&s, 0, 2, old);
    s
}
fn event(s: &Store, t: i64, kind: EventKind) -> i64 {
    s.append(
        1,
        &Event {
            ts: START + t * DAY,
            kind,
        },
    )
    .unwrap()
}
fn answer(s: &Store, kc: usize, t: i64) {
    mark(s, kc, t, false)
}
fn mark(s: &Store, kc: usize, t: i64, old: bool) {
    let c = s.load_course(1).unwrap();
    let q = crate::offline::source::parse(&c.content.kcs[kc].statement)
        .unwrap()
        .question;
    let a = [
        "When vapor pressure matches atmospheric pressure.",
        "It falls.",
        "The water boils at a lower temperature.",
        "It rises.",
    ][kc];
    let (mut grade, raw) = roles::grade(
        &OfflineTutor,
        &q,
        a,
        &c.content.kcs[kc],
        &c.content.chunks,
        0.7,
        None,
    )
    .unwrap();
    let seq = event(
        s,
        t,
        EventKind::ProbeIssued {
            kc,
            probe: ProbeKind::Predict,
            depth: 0,
        },
    );
    if old {
        grade.evidence.correctness = meno_core::Correctness::Incorrect;
        grade.evidence.completeness = 0.;
    }
    let raw = if old {
        serde_json::json!({"historical":true,"evidence":grade.evidence})
    } else {
        serde_json::json!(raw)
    };
    s.save_transcript(
        1,
        seq,
        kc,
        &q,
        Some(a),
        Some(&serde_json::to_string(&raw).unwrap()),
    )
    .unwrap();
    event(
        s,
        t + 1,
        EventKind::AttemptGraded {
            kc,
            attempt: Attempt {
                evidence: grade.evidence,
                latency_ms: 8000,
                options: 0,
                confidence: None,
                answer_chars: a.len() as u32,
            },
        },
    );
    cache_writer(s);
}
fn weights(s: &Store) -> Vec<f32> {
    let (_, state, _) = controller::replay(s, &s.load_course(1).unwrap()).unwrap();
    let mut p = state.model.params().to_vec();
    p[0] += 0.1;
    p[2] += 0.5;
    p
}
fn send(s: &Store) -> Vec<String> {
    s.exchange(OWNER, vec![]).unwrap().0
}
fn receive(s: &Store, delta: bool, raw: &[String]) -> Res<u32> {
    if !delta {
        return Ok(s.exchange(OWNER, raw.to_vec())?.2);
    }
    let (n, _) = s.delta_begin(OWNER, false)?;
    for data in raw {
        s.delta_stage(OWNER, &n, &hash(data), Some(data))?;
    }
    Ok(s.delta_finish(OWNER, &n, "token")?.1)
}
fn peer(raw: &[String]) -> Store {
    let s = Store::in_memory().unwrap();
    receive(&s, false, raw).unwrap();
    s
}
#[test]
fn divergent_settings() {
    let a = seed();
    let root = send(&a);
    let b = peer(&root);
    answer(&a, 1, 4);
    answer(&b, 2, 6);
    let aa = send(&a);
    let bb = send(&b);
    let mut seen = vec![];
    for kind in ["cfg", "params", "live"] {
        let mut r: Revision = serde_json::from_str(bb.last().unwrap()).unwrap();
        let v = r.snapshot.as_mut().unwrap();
        // Compatibility probes only. Current clients append ParamsSet instead.
        match kind {
            "cfg" => v.cfg.target_r = 0.82,
            "params" => v.params = weights(&b),
            _ => {
                event(
                    &b,
                    9,
                    EventKind::ParamsSet {
                        params: weights(&b),
                    },
                );
            }
        }
        let remote = if kind == "live" {
            send(&b)
        } else {
            vec![serde_json::to_string(&r).unwrap()]
        };
        for delta in [false, true] {
            let s = peer(&aa);
            let mut records = aa.clone();
            records.extend_from_slice(&remote);
            let initial = receive(&s, delta, &remote).unwrap();
            assert_eq!(
                s.versions()
                    .unwrap()
                    .into_iter()
                    .map(|v| v.hash)
                    .collect::<BTreeSet<_>>(),
                ids(&records)
            );
            let flags = s.versions().unwrap().iter().filter(|v| v.conflict).count();
            let dup = receive(&s, delta, &remote).unwrap();
            answer(&s, 3, 10);
            let after = receive(&s, delta, &remote).unwrap();
            println!(
                "CASE {kind} delta={delta} initial={initial} flagged={flags} duplicate={dup} after_study={after}"
            );
            seen.push((initial, flags, dup, after));
        }
    }
    assert_eq!(seen, vec![(1, 2, 1, 1); 6]);
}

fn remark(s: &Store) {
    let c = s.load_course(1).unwrap();
    let (seq, q, a, log): (i64, String, String, String) =
        s.db.query_row(
            "SELECT seq,question,answer,grade FROM transcript WHERE course_id=1 AND kc=0",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap();
    let (grade, raw) = roles::regrade(
        &OfflineTutor,
        &q,
        &a,
        &c.content.kcs[0],
        &c.content.chunks,
        0.7,
        None,
        &[],
        None,
    )
    .unwrap();
    assert_eq!(
        grade.evidence.verdict(&c.cfg.rating),
        meno_core::evidence::Verdict::Pass
    );
    let mut log: serde_json::Value = serde_json::from_str(&log).unwrap();
    log["second_marking"] =
        serde_json::json!({"changed":true,"grader":raw,"evidence":grade.evidence});
    s.save_transcript(1, seq, 0, &q, Some(&a), Some(&log.to_string()))
        .unwrap();
    event(
        s,
        4,
        EventKind::Regraded {
            kc: 0,
            index: 0,
            attempt: Attempt {
                evidence: grade.evidence,
                latency_ms: 8000,
                options: 0,
                confidence: None,
                answer_chars: a.len() as u32,
            },
        },
    );
    cache_writer(s);
}

// Oracle from the isolated writer, before another peer arrives. No sync
// resolver or revision folding here. Probe the real controller under rollback.
fn ledger(s: &Store, id: i64) -> serde_json::Value {
    let c = s.load_course(id).unwrap();
    let (engine, state, reviews) = controller::replay(s, &c).unwrap();
    let mut seen = BTreeSet::new();
    let mut rows = vec![];
    for (seq, e) in s.events(id).unwrap() {
        let uid: String =
            s.db.query_row("SELECT uid FROM sync_event WHERE seq=?", [seq], |r| {
                r.get(0)
            })
            .unwrap();
        assert!(seen.insert(uid.clone()));
        let t: Option<(i64, String, String, String)> =
            s.db.query_row(
                "SELECT kc,question,answer,grade FROM transcript WHERE course_id=? AND seq=?",
                params![id, seq],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()
            .unwrap();
        if let Some((kc, ..)) = &t {
            assert!(matches!(e.kind,EventKind::ProbeIssued{kc:k,..} if k as i64==*kc));
        }
        rows.push(serde_json::json!([uid, e, t]));
    }
    let due: Vec<_> = state
        .kcs
        .iter()
        .enumerate()
        .map(|(i, k)| (state.due_at(i, c.cfg.target_r), k.level, k.mem_credit))
        .collect();
    // Previewing can now write a prompt in its own transaction. Rehearse
    // against a disposable copy, restoring archived courses only there.
    let path = std::env::temp_dir().join(format!(
        "preview-{}-{}.sqlite", std::process::id(),
        s.db.query_row("SELECT hex(randomblob(16))", [], |r| r.get::<_, String>(0)).unwrap()
    ));
    std::fs::File::create_new(&path).unwrap();
    s.db.execute("VACUUM INTO ?1", [path.to_str().unwrap()]).unwrap();
    let preview = Store::open(&path).unwrap();
    let s = &preview;
    s.set_archived(id, false, START).unwrap();
    let mut ctl = controller::Controller::open(s, &c).unwrap();
    let mut clock = || START + 90 * DAY;
    let mut cx = controller::Cx {
        store: s,
        course: &c,
        llm: &OfflineTutor,
        clock: &mut clock,
    };
    let next = match ctl.next(&mut cx) {
        Ok(controller::Step::Probe(p)) => serde_json::json!([p.kc, p.question, p.options]),
        Err(e) if state.exam && e.to_string().contains("No fresh four-option") => {
            serde_json::json!(e.to_string())
        }
        Err(e) => panic!("{e}"),
        Ok(other) => serde_json::json!(format!("{other:?}")),
    };
    drop(preview);
    std::fs::remove_file(path).unwrap();
    serde_json::json!({"events":rows,"due_level_credit":due,"reviews":reviews,"exam":state.exam,"weights":state.model.params(),"next":next,"cfg":engine.cfg})
}
fn ids(raw: &[String]) -> BTreeSet<String> {
    raw.iter()
        .filter(|r| {
            serde_json::from_str::<Revision>(r)
                .unwrap()
                .snapshot
                .is_some()
        })
        .map(|r| hash(r))
        .collect()
}
fn check(s: &Store, expected: &serde_json::Value, raw: &[String]) {
    assert_eq!(s.courses().unwrap().len(), 1);
    assert!(s.archived_courses().unwrap().is_empty());
    let id = s.courses().unwrap()[0].0;
    crate::reports::verify(s, &s.load_course(id).unwrap()).unwrap();
    assert_eq!(&ledger(s, id), expected);
    assert_eq!(
        s.versions()
            .unwrap()
            .into_iter()
            .map(|v| v.hash)
            .collect::<BTreeSet<_>>(),
        ids(raw)
    );
}
const ORDERS: [[usize; 3]; 6] = [
    [0, 1, 2],
    [0, 2, 1],
    [1, 0, 2],
    [1, 2, 0],
    [2, 0, 1],
    [2, 1, 0],
];
#[test]
fn three_peers() {
    let root = send(&history(true));
    let a = peer(&root);
    let b = peer(&root);
    let c = peer(&root);
    remark(&a);
    answer(&a, 1, 6);
    answer(&a, 2, 9);
    event(
        &b,
        5,
        EventKind::ParamsSet {
            params: weights(&b),
        },
    );
    answer(&b, 3, 15);
    event(&c, 7, EventKind::StudyGoal { exam: true });
    answer(&c, 2, 11);
    c.set_archived(1, true, START + 14 * DAY).unwrap();
    let streams = [send(&a), send(&b), send(&c)];
    let expected = [ledger(&a, 1), ledger(&b, 1), ledger(&c, 1)];
    let tips: BTreeSet<_> = streams.iter().map(|r| hash(r.last().unwrap())).collect();
    let all = streams.concat();
    let mut deleting = peer(&streams[2]);
    deleting.delete_course(1).unwrap();
    let tomb = send(&deleting);
    for delta in [false, true] {
        for order in ORDERS {
            let s = Store::in_memory().unwrap();
            assert!(receive(&s, delta, &streams[order[0]][1..]).is_err());
            assert!(s.courses().unwrap().is_empty() && s.versions().unwrap().is_empty());
            for (i, n) in order.into_iter().enumerate() {
                let mut bundle = streams[n].clone();
                bundle.reverse();
                for _ in 0..2 {
                    assert_eq!(receive(&s, delta, &bundle).unwrap(), u32::from(i > 0));
                }
            }
            check(&s, &expected[0], &all);
            assert_eq!(
                s.versions()
                    .unwrap()
                    .into_iter()
                    .filter(|v| v.conflict)
                    .map(|v| v.hash)
                    .collect::<BTreeSet<_>>(),
                tips
            );
            for retry in ORDERS {
                let mut batch = retry.map(|n| streams[n].clone()).concat();
                batch.reverse();
                assert_eq!(receive(&s, delta, &batch).unwrap(), 1);
                check(&s, &expected[0], &all);
            }
            let deleted = Store::in_memory().unwrap();
            for n in order {
                let batch = if n == 2 { &tomb } else { &streams[n] };
                receive(&deleted, delta, batch).unwrap();
                receive(&deleted, delta, batch).unwrap();
            }
            assert_eq!(receive(&deleted, delta, &all).unwrap(), 1);
            assert!(
                deleted.courses().unwrap().is_empty()
                    && deleted.archived_courses().unwrap().is_empty()
            );
            let versions = deleted.versions().unwrap();
            assert!(versions.iter().all(|v| v.deleted));
            let flagged: BTreeSet<_> = versions
                .iter()
                .filter(|v| v.conflict)
                .map(|v| v.hash.clone())
                .collect();
            assert_eq!(
                flagged,
                BTreeSet::from([
                    hash(streams[0].last().unwrap()),
                    hash(streams[1].last().unwrap())
                ])
            );
            let copy = deleted
                .recover_version(&hash(streams[2].last().unwrap()))
                .unwrap();
            assert_eq!(ledger(&deleted, copy), expected[2]);
            receive(&deleted, delta, &tomb).unwrap();
            assert_eq!(ledger(&deleted, copy), expected[2]);
            assert_eq!(
                versions
                    .into_iter()
                    .map(|v| v.hash)
                    .collect::<BTreeSet<_>>(),
                ids(&all)
            );
            println!(
                "PASS delivery {order:?} delta={delta} all six retry batches, missing parent, archive, delete"
            );
        }
    }
    for (writer, delta) in [(&a, true), (&b, false), (&c, true)] {
        assert_eq!(receive(writer, delta, &all).unwrap(), 1);
        check(writer, &expected[0], &all);
    }
    answer(&a, 3, 20);
    let joined = send(&a);
    let current = ledger(&a, 1);
    for (writer, delta) in [(&a, false), (&b, true), (&c, false)] {
        assert_eq!(receive(writer, delta, &joined).unwrap(), 1);
        check(writer, &current, &joined);
        assert_eq!(
            writer
                .versions()
                .unwrap()
                .into_iter()
                .filter(|v| v.conflict)
                .map(|v| v.hash)
                .collect::<BTreeSet<_>>(),
            tips
        );
    }
    for delta in [false, true] {
        let path =
            std::env::temp_dir().join(format!("branches-{}-{delta}.sqlite", std::process::id()));
        assert!(!path.exists());
        {
            let s = Store::open(&path).unwrap();
            assert_eq!(receive(&s, delta, &joined).unwrap(), 1);
            check(&s, &current, &joined);
            if delta {
                // Simulate the last build's fully indexed, zero-warning cache.
                s.db.execute_batch(
                    "DROP TABLE sync_review_v4; UPDATE sync_conflicts_v2 SET conflict=0",
                )
                .unwrap();
            }
        }
        let s = Store::open(&path).unwrap();
        assert_eq!(
            s.versions().unwrap().iter().filter(|v| v.conflict).count(),
            3
        );
        assert_eq!(receive(&s, delta, &[]).unwrap(), 1);
        check(&s, &current, &joined);
        for (stream, original) in streams.iter().zip(&expected) {
            let copy = s.recover_version(&hash(stream.last().unwrap())).unwrap();
            assert_eq!(ledger(&s, copy), *original);
            assert!(!s.is_archived(copy).unwrap());
        }
        assert_eq!(receive(&s, delta, &joined).unwrap(), 1);
        assert_eq!(s.courses().unwrap().len(), 4);
        assert_eq!(ledger(&s, 1), current);
        assert!(
            s.exchange("other", joined.clone()).is_err() && s.delta_begin("other", false).is_err()
        );
        assert_eq!(ledger(&s, 1), current);
        drop(s);
        std::fs::remove_file(path).unwrap();
    }
    if let Some(file) = std::env::var_os("MENO_BRANCH_FIXTURE") {
        let path = Path::new(&file);
        std::fs::write(path, serde_json::to_vec(&joined).unwrap()).unwrap();
        std::fs::write(path.with_extension("ledger.json"),serde_json::to_vec_pretty(&serde_json::json!({"writers":expected,"continued":current,"ids":streams.map(|r|hash(r.last().unwrap()))})).unwrap()).unwrap();
    }
}

#[test]
fn partial_upload_and_cancel() {
    let s = seed();
    let (n, _) = s.delta_begin(OWNER, false).unwrap();
    s.delta_finish(OWNER, &n, "initial").unwrap();
    let (id, raw) = s.delta_next(OWNER, &n).unwrap().unwrap();
    s.delta_ack(OWNER, &n, &id, "first").unwrap();
    s.delta_success(OWNER, &n, 10).unwrap();
    let remote = peer(&[raw]);
    answer(&remote, 1, 5);
    let incoming = send(&remote);
    answer(&s, 2, 7);
    let (old, _) = s.delta_begin(OWNER, false).unwrap();
    let r = incoming.last().unwrap();
    s.delta_stage(OWNER, &old, &hash(r), Some(r)).unwrap();
    let before = ledger(&s, 1);
    let (n, token) = s.delta_begin(OWNER, false).unwrap();
    assert_eq!(token.as_deref(), Some("initial"));
    assert!(s.delta_finish(OWNER, &old, "late").is_err());
    assert_eq!(before, ledger(&s, 1));
    answer(&s, 3, 11);
    s.delta_finish(OWNER, &n, "next").unwrap();
    let latest = ledger(&s, 1);
    let (id, _) = s.delta_next(OWNER, &n).unwrap().unwrap();
    s.delta_ack(OWNER, &n, &id, "second").unwrap();
    assert!(s.delta_success(OWNER, &n, 20).is_err());
    let info = s.local_summary(Some(OWNER)).unwrap();
    assert!(info.unfinished && info.completed == Some(10) && info.pending == 1);
    let (retry, _) = s.delta_begin(OWNER, false).unwrap();
    assert!(s.delta_ack(OWNER, &n, &id, "late").is_err());
    s.delta_finish(OWNER, &retry, "retry").unwrap();
    assert_eq!(latest, ledger(&s, 1));
    let (last, _) = s.delta_next(OWNER, &retry).unwrap().unwrap();
    assert_ne!(id, last);
    s.delta_ack(OWNER, &retry, &last, "third").unwrap();
    s.delta_success(OWNER, &retry, 30).unwrap();
    let info = s.local_summary(Some(OWNER)).unwrap();
    assert!(!info.unfinished && info.completed == Some(30) && info.pending == 0);
    assert!(!s.local_summary(Some("other")).unwrap().matches);
    assert!(s.delta_begin("other", false).is_err());
    assert_eq!(receive(&s, true, &incoming).unwrap(), 0);
    let final_rows = ledger(&s, 1);
    let mut combined = latest["events"].as_array().unwrap().clone();
    combined.extend_from_slice(&ledger(&remote, 1)["events"].as_array().unwrap()[3..]);
    assert_eq!(&combined, final_rows["events"].as_array().unwrap());
}
// Hand-authored historical attempts bypass the interactive controller.
// Populate the local writer cache only, never repair imported projections.
fn cache_writer(s: &Store) {
    let c = s.load_course(1).unwrap();
    let (engine, _, _) = controller::replay(s, &c).unwrap();
    let (seqs, events): (Vec<_>, Vec<_>) = s.events(1).unwrap().into_iter().unzip();
    for (i, record) in engine.replay_indexed(&c.params, &events).unwrap().1 {
        s.cache_review(1, seqs[i], &record).unwrap();
    }
}
