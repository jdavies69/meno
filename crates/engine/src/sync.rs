//! Immutable, content-addressed course revisions. SQLite remains authoritative offline.
//! Only a complete, replayable graph can replace the local projection. Versions are
//! never overwritten and recovery always forks a new course.
use super::*;
use meno_core::{EventKind, KcGraph};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS sync_revision(hash TEXT PRIMARY KEY, root TEXT NOT NULL, payload TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS sync_root ON sync_revision(root);
CREATE TABLE IF NOT EXISTS sync_course(root TEXT PRIMARY KEY, local INTEGER UNIQUE, fingerprint TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS sync_event(seq INTEGER PRIMARY KEY, uid TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS sync_identity(slot INTEGER PRIMARY KEY CHECK(slot=1), account TEXT NOT NULL);
";

#[derive(Clone, Serialize, Deserialize, PartialEq)]
struct Entry {
    uid: String,
    event: Event,
    transcript: Option<(String, Option<String>, Option<String>)>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Snapshot {
    created: Ts,
    archived: bool,
    content: CourseContent,
    cfg: EngineCfg,
    params: Vec<f32>,
    entries: Vec<Entry>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Revision {
    version: u32,
    root: String,
    parents: Vec<String>,
    // None is a permanent delete marker. A recovered copy gets a new root.
    snapshot: Option<Snapshot>,
}

type Graph = BTreeMap<String, Revision>;

fn hash(data: &str) -> String {
    format!("{:x}", Sha256::digest(data.as_bytes()))
}

fn fingerprint(snapshot: &Snapshot) -> Res<String> {
    Ok(hash(&serde_json::to_string(snapshot)?))
}

fn heads(graph: &Graph) -> Res<Vec<String>> {
    let mut tips: BTreeSet<_> = graph.keys().cloned().collect();
    for r in graph.values() {
        for parent in &r.parents {
            if !graph.contains_key(parent) {
                return Err(
                    "Incomplete iCloud history. Retry when the remaining versions arrive.".into(),
                );
            }
            tips.remove(parent);
        }
    }
    Ok(tips.into_iter().collect())
}

impl Snapshot {
    fn replay(&self) -> Res<Vec<(usize, ReviewRecord)>> {
        Ok(self.fold()?.1)
    }

    fn fold(&self) -> Res<(meno_core::State, Vec<(usize, ReviewRecord)>)> {
        let c = &self.content;
        if c.kcs.is_empty()
            || c.kcs.len() > crate::guards::max_kcs()
            || c.kcs.iter().any(|k| {
                k.rubric.iter().any(|p| p.chunk >= c.chunks.len())
                    || k.anchors.iter().any(|a| {
                        c.chunks
                            .get(a.chunk)
                            .and_then(|ch| ch.text.get(a.start..a.end))
                            .is_none()
                    })
            })
        {
            return Err("Invalid synced course or source reference".into());
        }
        let mut seen = BTreeSet::new();
        for e in &self.entries {
            if e.uid.is_empty() || !seen.insert(&e.uid) {
                return Err("Duplicate event identity".into());
            }
            if e.transcript.is_some() && !matches!(e.event.kind, EventKind::ProbeIssued { .. }) {
                return Err("Transcript does not belong to a question".into());
            }
        }
        let engine = meno_core::Engine::new(KcGraph::new(c.kcs.len(), &c.edges)?, self.cfg.clone());
        let events: Vec<_> = self.entries.iter().map(|e| e.event.clone()).collect();
        Ok(engine.replay_indexed(&self.params, &events)?)
    }
}

// Deterministic across delivery orders. A whole branch is the unit of replay,
// never a timestamp-sorted interleaving of unrelated probes and responses.
fn resolve(graph: &Graph) -> Res<(Option<Snapshot>, bool)> {
    let tips = heads(graph)?;
    if graph.values().any(|v| v.snapshot.is_none()) {
        return Ok((None, false));
    }
    let mut branches: Vec<_> = tips
        .iter()
        .map(|h| (h, graph[h].snapshot.as_ref().unwrap()))
        .collect();
    branches.sort_by_key(|(h, s)| (s.entries.len(), *h));
    let mut result = branches.pop().ok_or("Missing course revision")?.1.clone();
    let mut conflict = false;
    for (_, other) in branches.into_iter().rev() {
        if result.content != other.content || result.archived != other.archived {
            conflict = true;
        }
        if result.content.kcs != other.content.kcs
            || result.content.edges != other.content.edges
            || result.content.chunks != other.content.chunks
            || result.cfg != other.cfg
            || result.params != other.params
        {
            continue;
        }
        let known: BTreeMap<_, _> = result.entries.iter().map(|e| (&e.uid, e)).collect();
        let mut extra = vec![];
        for e in &other.entries {
            if let Some(old) = known.get(&e.uid) {
                if old.event != e.event {
                    return Err("Conflicting data for the same event".into());
                }
                if *old != e {
                    conflict = true;
                }
            } else {
                extra.push(e.clone());
            }
        }
        if extra.is_empty() {
            continue;
        }
        // Divergent answers to the very same open probe, placement paths,
        // changes of goal and regrades must not be attributed to another question.
        let mut candidate = result.clone();
        let questions: BTreeSet<_> = result
            .entries
            .iter()
            .filter_map(|e| e.transcript.as_ref().map(|t| crate::guards::tokens(&t.0)))
            .collect();
        let repeated = extra.iter().any(|e| {
            e.transcript
                .as_ref()
                .is_some_and(|t| questions.contains(&crate::guards::tokens(&t.0)))
        });
        let common = result
            .entries
            .iter()
            .zip(&other.entries)
            .take_while(|(a, b)| a.uid == b.uid)
            .count();
        let mut ancestor = result.clone();
        ancestor.entries.truncate(common);
        let safe_base = ancestor
            .fold()
            .is_ok_and(|(state, _)| state.mode == meno_core::state::Mode::Tutoring);
        let simple = |e: &Entry| {
            matches!(
                e.event.kind,
                EventKind::ProbeIssued { .. }
                    | EventKind::AttemptGraded { .. }
                    | EventKind::GaveUp { .. }
                    | EventKind::Told { .. }
            )
        };
        let clean = safe_base
            && !repeated
            && result.entries[common..].iter().all(simple)
            && matches!(extra[0].event.kind, EventKind::ProbeIssued { depth: 0, .. })
            && extra.iter().all(simple);
        if clean {
            candidate.entries.extend(extra);
            if candidate.replay().is_ok() {
                result = candidate;
                continue;
            }
        }
        conflict = true;
    }
    Ok((Some(result), conflict))
}

impl Store {
    fn graph(&self, root: &str) -> Res<Graph> {
        let mut stmt = self
            .db
            .prepare("SELECT hash,payload FROM sync_revision WHERE root=?")?;
        let mut graph = Graph::new();
        for row in stmt.query_map([root], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })? {
            let (id, raw) = row?;
            let revision: Revision = serde_json::from_str(&raw)?;
            if hash(&raw) != id || revision.version != 1 || revision.root != root {
                return Err("Damaged or unsupported local revision".into());
            }
            graph.insert(id, revision);
        }
        Ok(graph)
    }

    fn remember(&self, revision: &Revision) -> Res<()> {
        let raw = serde_json::to_string(revision)?;
        self.db.execute(
            "INSERT OR IGNORE INTO sync_revision VALUES(?,?,?)",
            params![hash(&raw), revision.root, raw],
        )?;
        Ok(())
    }

    fn capture(&self, local: i64) -> Res<String> {
        let course = self.load_course(local)?;
        let (root, previous): (String, String) = self
            .db
            .query_row(
                "SELECT root,fingerprint FROM sync_course WHERE local=?",
                [local],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .unwrap_or((
                self.db
                    .query_row("SELECT lower(hex(randomblob(16)))", [], |r| r.get(0))?,
                String::new(),
            ));
        let created =
            self.db
                .query_row("SELECT created_ms FROM course WHERE id=?", [local], |r| {
                    r.get(0)
                })?;
        self.db.execute("INSERT OR IGNORE INTO sync_event SELECT seq,lower(hex(randomblob(16))) FROM event WHERE course_id=? AND kind!='init'",[local])?;
        let mut stmt = self.db.prepare("SELECT uid,question,answer,grade FROM sync_event LEFT JOIN transcript USING(seq) WHERE seq=?")?;
        let mut entries = vec![];
        for (seq, event) in self.events(local)? {
            let (uid, question, answer, grade): (
                String,
                Option<String>,
                Option<String>,
                Option<String>,
            ) = stmt.query_row([seq], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
            entries.push(Entry {
                uid,
                event,
                transcript: question.map(|q| (q, answer, grade)),
            });
        }
        let snapshot = Snapshot {
            created,
            archived: self.is_archived(local)?,
            content: course.content,
            cfg: course.cfg,
            params: course.params,
            entries,
        };
        let digest = fingerprint(&snapshot)?;
        if digest != previous {
            snapshot.replay()?;
            self.remember(&Revision {
                version: 1,
                parents: heads(&self.graph(&root)?)?,
                root: root.clone(),
                snapshot: Some(snapshot),
            })?;
            self.db.execute(
                "INSERT OR REPLACE INTO sync_course VALUES(?,?,?)",
                params![root, local, digest],
            )?;
        }
        Ok(root)
    }

    pub(super) fn note_deletion(&self, id: i64) -> Res<()> {
        if self
            .db
            .prepare("SELECT 1 FROM sync_course WHERE local=?")?
            .exists([id])?
        {
            let root = self.capture(id)?;
            self.remember(&Revision {
                version: 1,
                parents: heads(&self.graph(&root)?)?,
                root: root.clone(),
                snapshot: None,
            })?;
            self.db.execute(
                "UPDATE sync_course SET local=NULL,fingerprint='' WHERE root=?",
                [root],
            )?;
        }
        self.db.execute(
            "DELETE FROM sync_event WHERE seq IN (SELECT seq FROM event WHERE course_id=?)",
            [id],
        )?;
        Ok(())
    }

    fn materialize(&self, local: Option<i64>, s: &Snapshot) -> Res<i64> {
        let reviews = s.replay()?;
        let id = Store::insert_course(&self.db, local, &s.content, &s.cfg, &s.params, s.created)?;
        self.set_archived(id, s.archived, s.created)?;
        let mut seqs = vec![];
        for e in &s.entries {
            let seq = self.append(id, &e.event)?;
            self.db
                .execute("INSERT INTO sync_event VALUES(?,?)", params![seq, e.uid])?;
            if let (EventKind::ProbeIssued { kc, .. }, Some((q, a, g))) =
                (&e.event.kind, &e.transcript)
            {
                self.save_transcript(id, seq, *kc, q, a.as_deref(), g.as_deref())?;
            }
            seqs.push(seq);
        }
        for (i, r) in reviews {
            self.cache_review(id, seqs[i], &r)?;
        }
        crate::reports::verify(self, &self.load_course(id)?)?;
        Ok(id)
    }

    /// Capture local work before applying remote versions, in one transaction.
    /// A failed transfer can resend every immutable record, including deletes.
    pub fn exchange(&self, account: &str, incoming: Vec<String>) -> Res<(Vec<String>, bool, u32)> {
        if account.trim().is_empty() {
            return Err("Missing iCloud account".into());
        }
        let tx = self.db.unchecked_transaction()?;
        tx.execute("INSERT OR IGNORE INTO sync_identity VALUES(1,?)", [account])?;
        if !tx
            .prepare("SELECT 1 FROM sync_identity WHERE account=?")?
            .exists([account])?
        {
            return Err(
                "This database belongs to a different iCloud account. Sync stopped.".into(),
            );
        }
        for (id, _, _) in self.courses()?.into_iter().chain(self.archived_courses()?) {
            self.capture(id)?;
        }
        let mut changed = false;
        let mut conflicts = 0;
        let mut roots = BTreeSet::new();
        for raw in incoming {
            let id = hash(&raw);
            if tx
                .prepare("SELECT 1 FROM sync_revision WHERE hash=?")?
                .exists([&id])?
            {
                continue;
            }
            let rev: Revision = serde_json::from_str(&raw)?;
            if rev.version != 1
                || rev.root.len() != 32
                || !rev.root.bytes().all(|b| b.is_ascii_hexdigit())
            {
                return Err("Unsupported iCloud revision. Update Meno before syncing.".into());
            }
            if let Some(s) = &rev.snapshot {
                s.replay()?;
            }
            tx.execute(
                "INSERT INTO sync_revision VALUES(?,?,?)",
                params![id, rev.root, raw],
            )?;
            roots.insert(rev.root);
        }
        for root in roots {
            let graph = self.graph(&root)?;
            let (snapshot, conflict) = resolve(&graph)?;
            conflicts += u32::from(conflict);
            let previous: Option<(Option<i64>, String)> = tx
                .query_row(
                    "SELECT local,fingerprint FROM sync_course WHERE root=?",
                    [&root],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            let digest = snapshot
                .as_ref()
                .map(fingerprint)
                .transpose()?
                .unwrap_or_default();
            if previous.as_ref().is_some_and(|(_, d)| *d == digest) {
                continue;
            }
            let local = previous.and_then(|p| p.0);
            if let Some(id) = local {
                // The exact pre-merge course is already immutable in sync_revision.
                tx.execute(
                    "DELETE FROM sync_event WHERE seq IN (SELECT seq FROM event WHERE course_id=?)",
                    [id],
                )?;
                Store::remove_course(&tx, id)?;
            }
            let id = snapshot
                .as_ref()
                .map(|s| self.materialize(local, s))
                .transpose()?;
            tx.execute(
                "INSERT OR REPLACE INTO sync_course VALUES(?,?,?)",
                params![root, id, digest],
            )?;
            changed = true;
        }
        let all = tx
            .prepare("SELECT payload FROM sync_revision ORDER BY rowid")?
            .query_map([], |r| r.get(0))?
            .collect::<Result<Vec<String>, _>>()?;
        tx.commit()?;
        Ok((all, changed, conflicts))
    }

    pub fn versions(&self) -> Res<Vec<(String, String, u64, Ts)>> {
        let mut versions = vec![];
        let mut stmt = self
            .db
            .prepare("SELECT hash,payload FROM sync_revision ORDER BY rowid DESC")?;
        for row in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
            let (id, raw) = row?;
            if let Some(s) = serde_json::from_str::<Revision>(&raw)?.snapshot {
                versions.push((
                    id,
                    s.content.title,
                    s.entries.len() as u64,
                    s.entries.last().map_or(s.created, |e| e.event.ts),
                ));
            }
        }
        Ok(versions)
    }

    pub fn recover_version(&self, id: &str) -> Res<i64> {
        let tx = self.db.unchecked_transaction()?;
        let raw: String = tx.query_row(
            "SELECT payload FROM sync_revision WHERE hash=?",
            [id],
            |r| r.get(0),
        )?;
        let rev: Revision = serde_json::from_str(&raw)?;
        if hash(&raw) != id || rev.version != 1 {
            return Err("Invalid recovery version".into());
        }
        let mut s = rev
            .snapshot
            .ok_or("Choose a version from before deletion")?;
        s.archived = false;
        s.content.title = format!("{} (recovered)", s.content.title);
        let local = self.materialize(None, &s)?;
        tx.commit()?;
        Ok(local)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{course, offline, reports};
    use meno_core::{Attempt, ProbeKind};

    fn seed() -> Store {
        let mut store = Store::in_memory().unwrap();
        let id = course::save(&mut store, &offline::sample_course(), 1).unwrap();
        store
            .append(
                id,
                &Event {
                    ts: 2,
                    kind: EventKind::DiagSkipped,
                },
            )
            .unwrap();
        store
    }
    fn transfer(s: &Store, input: &[String]) -> Vec<String> {
        s.exchange("test", input.to_vec()).unwrap().0
    }
    fn answer(s: &Store, kc: usize, ts: i64) {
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
        s.save_transcript(1, seq, kc, &format!("Q {kc}"), Some("plain answer"), None)
            .unwrap();
        s.append(
            1,
            &Event {
                ts: ts + 1,
                kind: EventKind::AttemptGraded {
                    kc,
                    attempt: Attempt {
                        evidence: crate::guards::chosen(true, None),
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
    fn events(s: &Store) -> Vec<Event> {
        s.events(1).unwrap().into_iter().map(|e| e.1).collect()
    }
    #[test]
    fn offline_peers_converge_and_replay_after_duplicates_and_reordering() {
        let a = seed();
        let b = Store::in_memory().unwrap();
        let base = transfer(&a, &[]);
        transfer(&b, &base);
        answer(&a, 0, 30);
        answer(&b, 1, 20);
        let left = transfer(&a, &[]);
        let right = transfer(&b, &[]);
        let mut merged = transfer(&a, &right);
        transfer(&b, &left);
        assert_eq!(events(&a), events(&b));
        assert_eq!(events(&a).len(), 5);
        assert_eq!(merged.len(), 3);
        merged.reverse();
        let c = Store::in_memory().unwrap();
        transfer(&c, &merged);
        merged.extend(merged.clone());
        assert!(!c.exchange("test", merged).unwrap().1);
        for peer in [&a, &b, &c] {
            assert_eq!(events(peer), events(&a));
            assert_eq!(
                reports::verify(peer, &peer.load_course(1).unwrap())
                    .unwrap()
                    .reviews,
                2
            );
            assert_eq!(peer.prior_questions(1, 0).unwrap(), ["Q 0"]);
            assert_eq!(transfer(peer, &[]).len(), 3);
        }
        answer(&c, 0, 40);
        let next = transfer(&c, &[]);
        transfer(&a, &next);
        assert_eq!(events(&a), events(&c));
        assert_eq!(events(&a).len(), 7);
    }

    #[test]
    fn deletion_wins_even_against_offline_progress_and_recovery_forks() {
        let mut a = seed();
        let b = Store::in_memory().unwrap();
        let before = transfer(&a, &[]);
        transfer(&b, &before);
        answer(&b, 0, 5);
        a.delete_course(1).unwrap();
        let deleted = transfer(&a, &[]);
        let concurrent = transfer(&b, &[]);
        transfer(&a, &concurrent);
        transfer(&b, &deleted);
        for s in [&a, &b] {
            transfer(s, &before);
            assert!(s.courses().unwrap().is_empty());
            let id = s
                .recover_version(&hash(concurrent.last().unwrap()))
                .unwrap();
            assert_eq!(s.events(id).unwrap().len(), 3);
            assert_eq!(transfer(s, &deleted).len(), 4);
            assert_eq!(s.courses().unwrap().len(), 1);
        }
    }

    #[test]
    fn interrupted_import_rolls_back_and_retries_after_reopening() {
        let source = seed();
        let first = transfer(&source, &[]);
        answer(&source, 0, 7);
        let all = transfer(&source, &[]);
        let path = std::env::temp_dir().join(format!(
            "meno-sync-{}-{}.db",
            std::process::id(),
            crate::now()
        ));
        {
            let s = Store::open(&path).unwrap();
            assert!(s.exchange("test", all[1..].to_vec()).is_err());
            transfer(&s, &first);
            s.db.execute_batch("CREATE TEMP TRIGGER interrupt BEFORE INSERT ON review BEGIN SELECT RAISE(ABORT,'simulated interruption'); END;").unwrap();
            assert!(s.exchange("test", all.clone()).is_err());
            assert_eq!(events(&s).len(), 1);
            assert_eq!(s.versions().unwrap().len(), 1);
        }
        let s = Store::open(&path).unwrap();
        assert_eq!(events(&s).len(), 1);
        transfer(&s, &all);
        assert_eq!(events(&s), events(&source));
        assert!(s.exchange("other", vec![]).is_err());
        for bad in [
            "{".to_owned(),
            first[0].replace("\"version\":1", "\"version\":99"),
        ] {
            assert!(s.exchange("test", vec![bad]).is_err());
        }
        assert_eq!(s.versions().unwrap().len(), 2);
        drop(s);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn conflicting_answers_and_duplicate_questions_never_double_count() {
        let a = seed();
        let b = Store::in_memory().unwrap();
        transfer(&b, &transfer(&a, &[]));
        answer(&a, 0, 5);
        answer(&b, 0, 7);
        let left = transfer(&a, &[]);
        let right = transfer(&b, &[]);
        assert_eq!(a.exchange("test", right.clone()).unwrap().2, 1);
        assert_eq!(b.exchange("test", left).unwrap().2, 1);
        assert_eq!(events(&a), events(&b));
        assert_eq!(events(&a).len(), 3);
        assert_eq!(a.versions().unwrap().len(), 3);

        let mut bad: Revision = serde_json::from_str(&right[1]).unwrap();
        let rows = &mut bad.snapshot.as_mut().unwrap().entries;
        rows.push(rows[0].clone());
        assert!(
            a.exchange("test", vec![serde_json::to_string(&bad).unwrap()])
                .is_err()
        );
        assert_eq!(events(&a), events(&b));
    }

    #[test]
    fn two_answers_to_the_same_open_probe_keep_both_versions() {
        let a = seed();
        let b = Store::in_memory().unwrap();
        let seq = a
            .append(
                1,
                &Event {
                    ts: 3,
                    kind: EventKind::ProbeIssued {
                        kc: 0,
                        probe: ProbeKind::Predict,
                        depth: 0,
                    },
                },
            )
            .unwrap();
        a.save_transcript(1, seq, 0, "Question?", None, None)
            .unwrap();
        transfer(&b, &transfer(&a, &[]));
        for (peer, correct) in [(&a, true), (&b, false)] {
            let seq = peer.events(1).unwrap().last().unwrap().0;
            peer.save_transcript(
                1,
                seq,
                0,
                "Question?",
                Some(if correct { "yes" } else { "no" }),
                None,
            )
            .unwrap();
            peer.append(
                1,
                &Event {
                    ts: 4,
                    kind: EventKind::AttemptGraded {
                        kc: 0,
                        attempt: Attempt {
                            evidence: crate::guards::chosen(correct, None),
                            options: 4,
                            latency_ms: 1000,
                            confidence: None,
                            answer_chars: 0,
                        },
                    },
                },
            )
            .unwrap();
        }
        let left = transfer(&a, &[]);
        let right = transfer(&b, &[]);
        assert_eq!(a.exchange("test", right).unwrap().2, 1);
        assert_eq!(b.exchange("test", left).unwrap().2, 1);
        assert_eq!(events(&a), events(&b));
        assert_eq!(events(&a).len(), 3);
        assert_eq!(a.versions().unwrap().len(), 3);
        assert_eq!(
            a.recent_exchanges(1, 0, 1).unwrap(),
            b.recent_exchanges(1, 0, 1).unwrap()
        );
    }

    #[test]
    fn old_history_and_archived_course_survive_sync() {
        let mut s = Store::in_memory().unwrap();
        let id = course::save(&mut s, &offline::sample_course(), 1).unwrap();
        offline::study_history(&s, &s.load_course(id).unwrap(), 1_800_000_000_000).unwrap();
        let original = events(&s);
        s.set_archived(id, true, 10).unwrap();
        let b = Store::in_memory().unwrap();
        transfer(&b, &transfer(&s, &[]));
        assert!(b.is_archived(id).unwrap());
        assert_eq!(events(&b), original);
        assert!(
            reports::verify(&b, &b.load_course(id).unwrap())
                .unwrap()
                .reviews
                > 10
        );
        b.set_archived(id, false, 11).unwrap();
        transfer(&s, &transfer(&b, &[]));
        assert!(!s.is_archived(id).unwrap());
        assert_eq!(events(&s), original);
    }
}
