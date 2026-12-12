//! Serialized, offline growth fixture. Run with a single test thread.
use meno_core::{Attempt, Event, EventKind, ProbeKind};
use meno_engine::{course, guards, offline, store::Store};
// Sequence numbers are SQLite-local. Compare the ordered event bodies,
// question/answer evidence and the replayed state instead.
fn same(a: &Store, b: &Store) {
    let events = |s: &Store| {
        s.events(1)
            .unwrap()
            .into_iter()
            .map(|(_, e)| e)
            .collect::<Vec<_>>()
    };
    assert_eq!(events(a), events(b));
    let replay = |s: &Store| {
        meno_engine::controller::replay(s, &s.load_course(1).unwrap())
            .unwrap()
            .1
    };
    assert_eq!(replay(a), replay(b));
    for kc in 0..3 {
        assert_eq!(
            a.recent_exchanges(1, kc, 10000).unwrap(),
            b.recent_exchanges(1, kc, 10000).unwrap()
        );
    }
}
fn seed() -> Store {
    let mut s = Store::in_memory().unwrap();
    let id = course::save(&mut s, &offline::sample_course(), 1).unwrap();
    s.append(
        id,
        &Event {
            ts: 2,
            kind: EventKind::DiagSkipped,
        },
    )
    .unwrap();
    s
}
fn study(s: &Store, day: usize, peer: usize) {
    for j in 0..6 {
        let kc = (day + j + peer) % 3;
        let ts =
            1_800_000_000_000 + (day as i64) * 86_400_000 + j as i64 * 30_000 + peer as i64 * 50;
        let seq = s
            .append(
                1,
                &Event {
                    ts,
                    kind: EventKind::ProbeIssued {
                        kc,
                        probe: ProbeKind::Predict,
                        depth: 0,
                    },
                },
            )
            .unwrap();
        let text = format!(
            "District {peer}, session {day}, case {j}. Which committee can decide this quorum dispute when three seats are vacant?"
        );
        let grade = serde_json::json!({"score":{"hits":1,"points":1},"choice":{"options":["A majority of all seats","Only two members","The moderator alone","Any remaining voter"],"correct":0,"picked":0},"evidence":guards::chosen(true,None)});
        s.save_transcript(
            1,
            seq,
            kc,
            &text,
            Some("A majority of all seats"),
            Some(&grade.to_string()),
        )
        .unwrap();
        s.append(
            1,
            &Event {
                ts: ts + 8000,
                kind: EventKind::AttemptGraded {
                    kc,
                    attempt: Attempt {
                        evidence: guards::chosen(true, None),
                        options: 4,
                        latency_ms: 8000,
                        confidence: None,
                        answer_chars: 0,
                    },
                },
            },
        )
        .unwrap();
    }
}
#[cfg(target_os = "macos")]
fn micros() -> u64 {
    unsafe extern "C" {
        fn clock() -> u64;
    }
    unsafe { clock() }
}
#[cfg(not(target_os = "macos"))]
fn micros() -> u64 {
    0
}
fn size(v: &[String]) -> usize {
    v.iter().map(String::len).sum()
}
fn log(
    mode: &str,
    phase: &str,
    n: usize,
    down: &[String],
    up: &[String],
    bridge: usize,
    start: u64,
) {
    println!(
        "COST {mode} {phase} {n} {} {} {} {} {} {}",
        down.len(),
        size(down),
        up.len(),
        size(up),
        bridge,
        micros() - start
    );
}
fn legacy(s: &Store, remote: &[String]) -> (Vec<String>, usize) {
    // The old Swift path already suppressed uploads of records in the fetched zone.
    let first = s.exchange("mock", vec![]).unwrap().0;
    let all = s.exchange("mock", remote.to_vec()).unwrap().0;
    let bridge = size(&first) + size(&all) + size(remote);
    (
        all.into_iter().filter(|v| !remote.contains(v)).collect(),
        bridge,
    )
}
fn days() -> usize {
    let n = std::env::var("SYNC_DAYS")
        .unwrap_or("4".into())
        .parse()
        .unwrap();
    assert!((2..=64).contains(&n));
    n
}
#[test]
fn legacy_cost() {
    let a = seed();
    let mut zone = vec![];
    for n in 1..=days() {
        study(&a, n, 0);
        let start = micros();
        let (up, b) = legacy(&a, &zone);
        log("old", "edit", n, &zone, &up, b, start);
        assert_eq!(up.len(), 1);
        zone.extend(up);
    }
    let n = days();
    let b = Store::in_memory().unwrap();
    let start = micros();
    let (up, v) = legacy(&b, &zone);
    log("old", "join", n, &zone, &up, v, start);
    for _ in 0..5 {
        let start = micros();
        let (up, v) = legacy(&b, &zone);
        log("old", "idle", n, &zone, &up, v, start);
        assert!(up.is_empty());
    }
    study(&a, n + 1, 0);
    study(&b, n + 1, 1);
    let (up, _) = legacy(&a, &zone);
    zone.extend(up);
    let start = micros();
    let (up, v) = legacy(&b, &zone);
    log("old", "diverge", n, &zone, &up, v, start);
    zone.extend(up);
    let start = micros();
    let (up, v) = legacy(&b, &zone);
    log("old", "retry", n, &zone, &up, v, start);
    legacy(&a, &zone);
    same(&a, &b);
    for i in 2..=4 {
        study(&a, n + i, 0);
        a.exchange("mock", vec![]).unwrap();
    }
    let start = micros();
    let (up, v) = legacy(&a, &zone);
    assert_eq!(up.len(), 3);
    log("old", "partial", n, &zone, &up[..1], v, start);
    zone.push(up[0].clone());
    let start = micros();
    let (up, v) = legacy(&a, &zone);
    assert_eq!(up.len(), 2);
    log("old", "resume", n, &zone, &up, v, start);
    zone.extend(up);
    let start = micros();
    let (up, v) = legacy(&b, &zone);
    log("old", "merged", n, &zone, &up, v, start);
    same(&a, &b);
}

use sha2::{Digest, Sha256};
fn digest(s: &str) -> String {
    format!("{:x}", Sha256::digest(s))
}
#[derive(Default)]
struct Zone {
    records: Vec<(String, String)>,
}
impl Zone {
    fn run(&mut self, s: &Store, name: &str, n: usize, budget: usize) -> (usize, usize) {
        let start = micros();
        let (pass, cursor) = s.delta_begin("mock", false).unwrap();
        let offset = cursor.map(|v| v.parse().unwrap()).unwrap_or(0);
        let mut down = vec![];
        for (i, (id, raw)) in self.records.iter().enumerate().skip(offset) {
            if s.delta_echo("mock", &pass, id, &i.to_string()).unwrap() {
                continue;
            }
            s.delta_stage("mock", &pass, id, Some(raw)).unwrap();
            down.push(raw.clone());
        }
        s.delta_finish("mock", &pass, &self.records.len().to_string())
            .unwrap();
        let mut up = vec![];
        while up.len() < budget {
            let Some((id, raw)) = s.delta_next("mock", &pass).unwrap() else {
                break;
            };
            assert!(!self.records.iter().any(|(seen, _)| seen == &id));
            let tag = self.records.len().to_string();
            self.records.push((id.clone(), raw.clone()));
            up.push(raw);
            s.delta_ack("mock", &pass, &id, &tag).unwrap();
        }
        log("delta", name, n, &down, &up, size(&down) + size(&up), start);
        (down.len(), up.len())
    }
}
#[test]
fn delta_cost() {
    let a = seed();
    let mut zone = Zone::default();
    for n in 1..=days() {
        study(&a, n, 0);
        assert_eq!(zone.run(&a, "edit", n, usize::MAX), (0, 1));
    }
    let n = days();
    let b = Store::in_memory().unwrap();
    assert_eq!(zone.run(&b, "join", n, usize::MAX), (n, 0));
    for _ in 0..5 {
        assert_eq!(zone.run(&b, "idle", n, usize::MAX), (0, 0));
    }
    study(&a, n + 1, 0);
    study(&b, n + 1, 1);
    assert_eq!(zone.run(&a, "branch", n, usize::MAX), (0, 1));
    assert_eq!(zone.run(&b, "diverge", n, usize::MAX), (1, 1));
    assert_eq!(zone.run(&b, "retry", n, usize::MAX), (0, 0));
    assert_eq!(zone.run(&a, "catchup", n, usize::MAX), (1, 0));
    same(&a, &b);
    assert_eq!(a.versions().unwrap().len(), n + 2);
    for i in 2..=4 {
        study(&a, n + i, 0);
        zone.run(&a, "offline", n, 0);
    }
    assert_eq!(zone.run(&a, "partial", n, 1), (0, 1));
    assert_eq!(zone.run(&a, "resume", n, usize::MAX), (0, 2));
    assert_eq!(zone.run(&b, "merged", n, usize::MAX), (3, 0));
    same(&a, &b);
}
#[test]
fn mixed_clients_delayed_parents_and_unrecognized_records() {
    let a = seed();
    let b = Store::in_memory().unwrap();
    study(&a, 1, 0);
    let root = a.exchange("mock", vec![]).unwrap().0;
    study(&a, 2, 1);
    let all = a.exchange("mock", vec![]).unwrap().0;
    let (pass, token) = b.delta_begin("mock", false).unwrap();
    assert_eq!(token, None);
    let child = &all[1];
    b.delta_stage("mock", &pass, &digest(child), Some(child))
        .unwrap();
    assert!(b.delta_finish("mock", &pass, "skip").is_err());
    assert!(b.courses().unwrap().is_empty());
    let (retry, token) = b.delta_begin("mock", false).unwrap();
    assert_eq!(token, None);
    assert!(b.delta_finish("mock", &pass, "old").is_err());
    for raw in all.iter().rev().chain(root.iter()) {
        b.delta_stage("mock", &retry, &digest(raw), Some(raw))
            .unwrap();
    }
    assert!(b.delta_finish("mock", &retry, "ok").unwrap().0);
    same(&a, &b);
    assert_eq!(b.versions().unwrap().len(), 2);
    assert!(b.delta_begin("other", false).is_err());
    let (pass, token) = b.delta_begin("mock", false).unwrap();
    assert_eq!(token.as_deref(), Some("ok"));
    let future = child.replacen("\"version\":1", "\"version\":98", 1);
    assert_ne!(future, *child);
    b.delta_stage("mock", &pass, &digest(&future), Some(&future))
        .unwrap();
    assert!(b.delta_finish("mock", &pass, "unknown").is_err());
    let (pass, token) = b.delta_begin("mock", false).unwrap();
    assert_eq!(token.as_deref(), Some("ok"));
    assert!(
        b.delta_stage("mock", &pass, &digest(child), Some("damaged"))
            .is_err()
    );
    assert!(b.delta_stage("other", &pass, &digest(child), None).is_err());
    b.set_archived(1, true, 123).unwrap();
    b.delta_finish("mock", &pass, "new").unwrap();
    let (id, archived) = b.delta_next("mock", &pass).unwrap().unwrap();
    assert!(b.delta_ack("other", &pass, &id, "tag").is_err());
    assert!(b.delta_ack("mock", &pass, &digest(child), "tag").is_err());
    b.delta_ack("mock", &pass, &id, "tag").unwrap();
    let (_, changed, _) = a.exchange("mock", vec![archived]).unwrap();
    assert!(changed && a.is_archived(1).unwrap());
    a.set_archived(1, false, 500).unwrap();
    let new = a.exchange("mock", vec![]).unwrap().0;
    let (pass, _) = b.delta_begin("mock", false).unwrap();
    assert!(b.delta_echo("mock", &pass, &id, "tag").unwrap());
    assert!(!b.delta_echo("mock", &pass, &id, "tag-changed").unwrap());
    for raw in &new {
        b.delta_stage("mock", &pass, &digest(raw), Some(raw))
            .unwrap();
    }
    b.delta_finish("mock", &pass, "restore").unwrap();
    assert!(!b.is_archived(1).unwrap());
    assert_eq!(b.versions().unwrap().len(), 4);
    // Run the v1 path against the upgraded database, then re-enter v2.
    b.rename_course(1, "Offline old client").unwrap();
    let v1 = b.exchange("mock", vec![]).unwrap().0;
    assert_eq!(v1.len(), 5);
    let (pass, _) = b.delta_begin("mock", false).unwrap();
    b.delta_finish("mock", &pass, "again").unwrap();
    assert_eq!(b.delta_next("mock", &pass).unwrap().unwrap().1, v1[4]);
    let copy = b.recover_version(&digest(&root[0])).unwrap();
    assert_eq!(b.events(copy).unwrap().len(), 13);
}
#[test]
fn crash_before_commit_and_legacy_database() {
    let dir = std::env::temp_dir().join(format!("meno-delta-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("fixture.db");
    let a = seed();
    study(&a, 1, 0);
    let raw = a.exchange("mock", vec![]).unwrap().0.remove(0);
    {
        let mut old = Store::open(&path).unwrap();
        course::save(&mut old, &offline::sample_course(), 1).unwrap();
        study_base(&old);
        study(&old, 1, 1);
    }
    {
        let legacy = rusqlite::Connection::open(&path).unwrap();
        legacy.execute_batch("DROP TABLE sync_identity; DROP TABLE sync_course; DROP TABLE sync_event; DROP TABLE sync_revision;
   DROP TABLE sync_pass_v2; DROP TABLE sync_echo_v2; DROP TABLE sync_nodes_v2; DROP TABLE sync_stage_v2; DROP TABLE sync_conflicts_v2;
   ALTER TABLE course DROP COLUMN archived_ms; ALTER TABLE kc DROP COLUMN area;").unwrap();
    }
    {
        let s = Store::open(&path).unwrap();
        let (p, _) = s.delta_begin("mock", false).unwrap();
        s.delta_finish("mock", &p, "seed").unwrap();
        let (p, _) = s.delta_begin("mock", false).unwrap();
        s.delta_stage("mock", &p, &digest(&raw), Some(&raw))
            .unwrap();
        // Drop the connection after the last stage, before finish.
    }
    let s = Store::open(&path).unwrap();
    let (p, t) = s.delta_begin("mock", false).unwrap();
    assert_eq!(t.as_deref(), Some("seed"));
    assert_eq!(s.courses().unwrap().len(), 1);
    assert_eq!(s.events(1).unwrap().len(), 13);
    s.delta_stage("mock", &p, &digest(&raw), Some(&raw))
        .unwrap();
    let fail = rusqlite::Connection::open(&path).unwrap();
    fail.execute_batch("CREATE TRIGGER crash BEFORE UPDATE OF token ON sync_pass_v2 BEGIN SELECT RAISE(ABORT,'crash'); END;").unwrap();
    assert!(s.delta_finish("mock", &p, "never").is_err());
    assert_eq!(s.courses().unwrap().len(), 1);
    fail.execute_batch("DROP TRIGGER crash").unwrap();
    drop(fail);
    let (p, t) = s.delta_begin("mock", false).unwrap();
    assert_eq!(t.as_deref(), Some("seed"));
    s.delta_stage("mock", &p, &digest(&raw), Some(&raw))
        .unwrap();
    s.delta_finish("mock", &p, "retry").unwrap();
    assert_eq!(s.courses().unwrap().len(), 2);
    assert_eq!(s.events(1).unwrap().len(), 13);
    drop(s);
    std::fs::remove_dir_all(dir).unwrap();
}
fn study_base(s: &Store) {
    s.append(
        1,
        &Event {
            ts: 2,
            kind: EventKind::DiagSkipped,
        },
    )
    .unwrap();
}

#[test]
fn delayed_parent_cost() {
    let source = seed();
    let mut history = vec![];
    for day in 1..=days() {
        study(&source, day, 0);
        let (p, _) = source.delta_begin("mock", false).unwrap();
        source.delta_finish("mock", &p, "preparing").unwrap();
        let (id, raw) = source.delta_next("mock", &p).unwrap().unwrap();
        source.delta_ack("mock", &p, &id, "saved").unwrap();
        history.push(raw);
    }
    let n = history.len();
    assert!(n >= 2);
    let mut reversed = history.clone();
    reversed.reverse();
    let missing = &reversed[..n - 1];
    for mode in ["old", "delta"] {
        let s = Store::in_memory().unwrap();
        for (step, batch) in [("missing", missing), ("delayed", reversed.as_slice())] {
            let start = micros();
            let ok = if mode == "old" {
                s.exchange("mock", vec![]).unwrap();
                s.exchange("mock", batch.to_vec()).is_ok()
            } else {
                let (p, t) = s.delta_begin("mock", false).unwrap();
                assert!(t.is_none());
                for raw in batch {
                    s.delta_stage("mock", &p, &digest(raw), Some(raw)).unwrap();
                }
                s.delta_finish("mock", &p, "end").is_ok()
            };
            log(
                mode,
                step,
                n,
                batch,
                &[],
                size(batch) * (1 + usize::from(ok && mode == "old")),
                start,
            );
            assert_eq!(ok, step == "delayed");
            if !ok {
                assert!(s.courses().unwrap().is_empty());
            }
        }
        same(&s, &source);
    }
}

#[test]
fn local_recovery_survives_failed_pull_and_edits_during_pull() {
    let s = seed();
    s.rename_course(1, "Before outage").unwrap();
    let (p, _) = s.delta_begin("mock", false).unwrap();
    assert!(
        s.delta_stage("mock", &p, &"0".repeat(64), Some("broken"))
            .is_err()
    );
    s.rename_course(1, "Before retry").unwrap();
    let (p, _) = s.delta_begin("mock", false).unwrap();
    s.rename_course(1, "While fetching").unwrap();
    s.delta_finish("mock", &p, "1").unwrap();
    let versions = s.versions().unwrap();
    assert_eq!(versions.len(), 3);
    for v in versions {
        assert_eq!(v.current, v.title == "While fetching");
        let id = s.recover_version(&v.hash).unwrap();
        assert_eq!(
            s.load_course(id).unwrap().content.title,
            format!("{} (recovered)", v.title)
        );
    }
}
