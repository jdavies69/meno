//! Immutable, content-addressed course revisions. SQLite remains authoritative offline.
//! Only a complete, replayable graph can replace the local projection. Versions are
//! never overwritten and recovery always forks a new course.
use super::*;
use meno_core::{EventKind, KcGraph};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

#[path = "delta.rs"]
pub(super) mod delta;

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

impl Entry {
    fn preserves(&self, previous: &Entry) -> bool {
        self.uid == previous.uid
            && self.event == previous.event
            && match (&previous.transcript, &self.transcript) {
                (None, _) => true,
                (Some(_), None) => false,
                (Some((question, answer, grade)), Some((q, a, g))) => {
                    question == q
                        && (answer.is_none() || answer == a)
                        && (grade.is_none() || g.is_some())
                }
            }
    }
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

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Revision {
    version: u32,
    root: String,
    parents: Vec<String>,
    // None is a permanent delete marker. A recovered copy gets a new root.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    snapshot: Option<Snapshot>,
}

pub struct Version {
    pub hash: String,
    pub title: String,
    pub events: u64,
    pub timestamp: Ts,
    pub exam: bool,
    pub current: bool,
    pub conflict: bool,
    pub deleted: bool,
}

// CloudKit delivers records in arbitrary order. Even a relayed, interrupted
// upload must leave each child reachable from an already uploaded parent.
fn upload_order(graph: &Graph) -> Res<Vec<String>> {
    heads(graph)?;
    let mut pending = BTreeMap::new();
    let mut children = BTreeMap::<_, Vec<_>>::new();
    let mut ready = std::collections::VecDeque::new();
    for (id, rev) in graph {
        if rev.parents.is_empty() {
            if rev.snapshot.is_none() || !ready.is_empty() {
                return Err("Invalid course origin".into());
            }
            ready.push_back(id);
        }
        pending.insert(id, rev.parents.len());
        for parent in &rev.parents {
            children.entry(parent).or_default().push(id);
        }
        if let Some(child) = &rev.snapshot {
            // The chosen branch is append-only. Transcripts may gain an answer
            // or a regrade without changing the original event.
            if let Some(base) = rev
                .parents
                .iter()
                .max_by_key(|p| (graph[*p].snapshot.as_ref().map(|s| s.entries.len()), *p))
            {
                let base = graph[base]
                    .snapshot
                    .as_ref()
                    .ok_or("Deleted history cannot be extended")?;
                if rev.parents.iter().any(|p| graph[p].snapshot.is_none())
                    || child.entries.len() < base.entries.len()
                    || base
                        .entries
                        .iter()
                        .zip(&child.entries)
                        .any(|(a, b)| !b.preserves(a))
                {
                    return Err("Incomplete or rewritten course history".into());
                }
            }
        }
    }
    let mut order = Vec::new();
    while let Some(id) = ready.pop_front() {
        order.push(id.clone());
        for child in children.get(id).into_iter().flatten() {
            let count = pending.get_mut(child).unwrap();
            *count -= 1;
            if *count == 0 {
                ready.push_back(child);
            }
        }
    }
    if order.len() != graph.len() {
        return Err("Circular course history".into());
    }
    Ok(order)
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

const UNCONFIRMED: &str = "Sync paused: unconfirmed answer or correction. Keep both libraries and check safety copies before continuing.";

// Replay consumes events, not the answer stored on the earlier probe.
// Check live transfer candidates separately so backups, version inspection
// and recovery can still preserve the original evidence.
impl Snapshot {
    fn check_submissions(&self) -> Res<()> {
        let mut pending = None;
        let mut correction = None;
        let mut index = 0;
        for entry in &self.entries {
            match &entry.event.kind {
                EventKind::ProbeIssued { kc, depth, .. } => {
                    if pending.is_some() || (*depth == 0 && correction.is_some()) {
                        return Err(UNCONFIRMED.into());
                    }
                    if *depth == 0 {
                        index = 0;
                    }
                    if let Some((_, Some(_), log)) = &entry.transcript {
                        let gave_up = log.as_deref() == Some("gave_up");
                        pending = Some((*kc, gave_up));
                        // Old logs need not have structured marking metadata.
                        // Only an explicit changed marking promises another event.
                        if log.as_deref().is_some_and(|raw| {
                            raw.contains("second_marking")
                                && serde_json::from_str::<serde_json::Value>(raw)
                                    .ok().is_some_and(|v| v["second_marking"]["changed"] == true)
                        }) {
                            if correction.is_some() {
                                return Err(UNCONFIRMED.into());
                            }
                            correction = Some((*kc, index));
                        }
                    }
                }
                EventKind::AttemptGraded { kc, attempt } => {
                    // Placement and post-reveal Give Up use a zero-input grade.
                    if let Some((target, gave_up)) = pending.take()
                        && (target != *kc || (gave_up && (attempt.answer_chars != 0 || attempt.options != 0)))
                    {
                        return Err(UNCONFIRMED.into());
                    }
                    index += 1;
                }
                EventKind::GaveUp { kc } => {
                    if pending.take().is_some_and(|p| p != (*kc, true)) {
                        return Err(UNCONFIRMED.into());
                    }
                }
                EventKind::Regraded { kc, index, .. } => {
                    if correction == Some((*kc, *index)) {
                        correction = None;
                    }
                }
                EventKind::Told { .. } | EventKind::DiagSkipped | EventKind::StudyGoal { .. } => {
                    if pending.is_some() {
                        return Err(UNCONFIRMED.into());
                    }
                    if correction.is_none() {
                        index = 0;
                    }
                }
                _ => {}
            }
        }
        if pending.is_some() || correction.is_some() {
            return Err(UNCONFIRMED.into());
        }
        Ok(())
    }
}

// Check competing tips before longest-branch selection. Historical parents
// remain immutable and readable, including after a later successful retry.
fn transfer_projection(graph: &Graph) -> Res<(Option<Snapshot>, bool)> {
    for tip in heads(graph)? {
        if let Some(s) = &graph[&tip].snapshot {
            s.check_submissions()?;
        }
    }
    resolve(graph)
}

// Deterministic across delivery orders. A whole branch is the unit of replay,
// never a timestamp-sorted interleaving of unrelated probes and responses.
fn resolve(graph: &Graph) -> Res<(Option<Snapshot>, bool)> {
    let tips = heads(graph)?;
    if graph.values().any(|v| v.snapshot.is_none()) {
        return Ok((None, tips.iter().any(|h| graph[h].snapshot.is_some())));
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
            conflict = true;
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

// V1 records all tips as parents after study, even when resolve could
// only project one branch. Keep those competing versions discoverable.
// Re-evaluate the parent frontier, not later edits or a recovery fork.
fn review_join(rev: &Revision, mut load: impl FnMut(&str) -> Res<Revision>) -> Res<bool> {
    if rev.parents.len() < 2 || rev.snapshot.is_none() {
        return Ok(false);
    }
    let mut parents = Graph::new();
    for id in &rev.parents {
        let mut parent = load(id)?;
        parent.parents.clear();
        parents.insert(id.clone(), parent);
    }
    Ok(resolve(&parents)?.1)
}

fn historical(graph: &Graph) -> Res<BTreeSet<String>> {
    let mut flagged = BTreeSet::new();
    for rev in graph.values() {
        if review_join(rev, |id| Ok(graph.get(id).ok_or("Missing parent")?.clone()))? {
            flagged.extend(rev.parents.iter().cloned());
        }
    }
    Ok(flagged)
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

    fn capture(&self, local: i64, transfer: bool) -> Res<String> {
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
        if transfer {
            snapshot.check_submissions()?;
        }
        let digest = fingerprint(&snapshot)?;
        if digest != previous {
            snapshot.replay()?;
            self.remember(&Revision {
                version: 1,
                parents: self.indexed_heads(&root)?,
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
            let root = self.capture(id, false)?;
            self.remember(&Revision {
                version: 1,
                parents: self.indexed_heads(&root)?,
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

    fn bind_owner(&self, account: &str) -> Res<()> {
        if account.trim().is_empty() {
            return Err("Missing iCloud account".into());
        }
        let tx = &self.db;
        tx.execute("INSERT OR IGNORE INTO sync_identity VALUES(1,?)", [account])?;
        if !tx
            .prepare("SELECT 1 FROM sync_identity WHERE account=?")?
            .exists([account])?
        {
            return Err(
                "This database belongs to a different iCloud account. Sync stopped.".into(),
            );
        }
        Ok(())
    }

    fn project(&self, tx: &Connection, root: &str, snapshot: Option<Snapshot>) -> Res<bool> {
        let previous: Option<(Option<i64>, String)> = tx
            .query_row(
                "SELECT local,fingerprint FROM sync_course WHERE root=?",
                [root],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let digest = snapshot
            .as_ref()
            .map(fingerprint)
            .transpose()?
            .unwrap_or_default();
        if previous.as_ref().is_some_and(|(_, d)| *d == digest) {
            return Ok(false);
        }
        let local = previous.and_then(|p| p.0);
        if let Some(id) = local {
            // The exact pre-merge course is already immutable in sync_revision.
            tx.execute(
                "DELETE FROM sync_event WHERE seq IN (SELECT seq FROM event WHERE course_id=?)",
                [id],
            )?;
            Store::remove_course(tx, id)?;
        }
        let id = snapshot
            .as_ref()
            .map(|s| self.materialize(local, s))
            .transpose()?;
        tx.execute(
            "INSERT OR REPLACE INTO sync_course VALUES(?,?,?)",
            params![root, id, digest],
        )?;
        Ok(true)
    }

    /// Capture local work before applying remote versions, in one transaction.
    /// A failed transfer can resend every immutable record, including deletes.
    pub fn exchange(&self, account: &str, incoming: Vec<String>) -> Res<(Vec<String>, bool, u32)> {
        let tx = self.db.unchecked_transaction()?;
        self.bind_owner(account)?;
        for (id, _, _) in self.courses()?.into_iter().chain(self.archived_courses()?) {
            self.capture(id, true)?;
        }
        let mut changed = false;
        let mut conflicts = 0;
        let mut all = vec![];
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
        }
        // Re-evaluate outstanding conflicts even on a duplicate-only retry.
        let roots = tx
            .prepare("SELECT DISTINCT root FROM sync_revision ORDER BY root")?
            .query_map([], |r| r.get(0))?
            .collect::<Result<Vec<String>, _>>()?;
        let mut payload = tx.prepare("SELECT payload FROM sync_revision WHERE hash=?")?;
        for root in roots {
            let graph = self.graph(&root)?;
            for id in upload_order(&graph)? {
                all.push(payload.query_row([id], |r| r.get(0))?);
            }
            let (snapshot, conflict) = transfer_projection(&graph)?;
            conflicts += u32::from(conflict || !historical(&graph)?.is_empty());
            changed |= self.project(&tx, &root, snapshot)?;
        }
        drop(payload);
        tx.commit()?;
        Ok((all, changed, conflicts))
    }

    pub fn versions(&self) -> Res<Vec<Version>> {
        let mut versions = vec![];
        let unindexed = self
            .db
            .prepare(
                "SELECT 1 FROM sync_revision r WHERE NOT EXISTS(
             SELECT 1 FROM sync_review_v4 n WHERE n.hash=r.hash)",
            )?
            .exists([])?;
        if !unindexed {
            let mut stmt = self.db.prepare(
                "SELECT n.hash,n.title,n.events,n.stamp,n.exam,n.digest=c.fingerprint,
                (n.tip AND f.conflict) OR a.flagged,c.local IS NULL FROM sync_nodes_v2 n
                JOIN sync_review_v4 a USING(hash) JOIN sync_course c USING(root) JOIN sync_conflicts_v2 f USING(root)
                WHERE n.events IS NOT NULL ORDER BY n.root,n.hash",
            )?;
            let records = stmt.query_map([], |r| {
                Ok(Version {
                    hash: r.get(0)?,
                    title: r.get(1)?,
                    events: r.get::<_, i64>(2)? as u64,
                    timestamp: r.get(3)?,
                    exam: r.get(4)?,
                    current: r.get(5)?,
                    conflict: r.get(6)?,
                    deleted: r.get(7)?,
                })
            })?;
            for row in records {
                versions.push(row?);
            }
            versions.sort_by_key(|v| std::cmp::Reverse((v.conflict, !v.current, v.timestamp)));
            return Ok(versions);
        }
        let mut stmt = self
            .db
            .prepare("SELECT root,fingerprint,local IS NULL FROM sync_course ORDER BY root")?;
        for row in stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, bool>(2)?,
            ))
        })? {
            let (root, digest, deleted) = row?;
            let graph = self.graph(&root)?;
            let tips = heads(&graph)?;
            let conflict = resolve(&graph)?.1;
            let flagged = historical(&graph)?;
            for (id, rev) in graph {
                if let Some(s) = rev.snapshot {
                    versions.push(Version {
                        conflict: flagged.contains(&id) || (conflict && tips.contains(&id)),
                        current: fingerprint(&s)? == digest,
                        deleted,
                        exam: s.fold()?.0.exam,
                        events: s.entries.len() as u64,
                        timestamp: s.entries.last().map_or(s.created, |e| e.event.ts),
                        title: s.content.title,
                        hash: id,
                    });
                }
            }
        }
        versions.sort_by_key(|v| std::cmp::Reverse((v.conflict, !v.current, v.timestamp)));
        Ok(versions)
    }

    /// Inspect one immutable V1 revision without materializing or indexing it.
    /// Counts include all closed reviews, even when recall was unsuccessful.
    pub fn preview_version(&self, id: &str) -> Option<(u64, u64, bool, bool)> {
        let (root, raw): (String, String) = self.db.query_row(
            "SELECT root,payload FROM sync_revision WHERE hash=?",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        ).ok()?;
        if hash(&raw) != id {
            return None;
        }
        let rev: Revision = serde_json::from_str(&raw).ok()?;
        if rev.version != 1 || rev.root != root {
            return None;
        }
        let s = rev.snapshot?;
        let reviews = s.replay().ok()?;
        let limited = s.entries.iter().any(|entry| {
            if !matches!(entry.event.kind, EventKind::ProbeIssued { .. }) {
                return false;
            }
            match &entry.transcript {
                None | Some((_, Some(_), None)) => true,
                Some((_, Some(_), Some(log))) if log != "gave_up" => {
                    !serde_json::from_str::<serde_json::Value>(log).is_ok_and(|v| v.is_object())
                }
                _ => false,
            }
        });
        Some((
            reviews.len() as u64,
            reviews.iter().filter(|(_, r)| r.recalled).count() as u64,
            s.check_submissions().is_err(),
            limited,
        ))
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
    fn switch(s: &Store, exam: bool, ts: i64) {
        s.append(
            1,
            &Event {
                ts,
                kind: EventKind::StudyGoal { exam },
            },
        )
        .unwrap();
    }

    #[test]
    fn depth_omitted_snapshot_is_not_a_tombstone() {
        let a = seed();
        let base = transfer(&a, &[]);
        let rev: Revision = serde_json::from_str(&base[0]).unwrap();
        let incomplete =
            serde_json::json!({"version":1,"root":rev.root,"parents":[hash(&base[0])]});
        let rejected = a.exchange("test", vec![incomplete.to_string()]).is_err();
        assert_eq!(
            a.courses().unwrap().len(),
            1,
            "missing field erased the course"
        );
        assert!(rejected);
    }

    #[test]
    fn depth_truncated_child_cannot_replace_parent_history() {
        let a = seed();
        answer(&a, 0, 10);
        let old = transfer(&a, &[]);
        let mut child: Revision = serde_json::from_str(&old[0]).unwrap();
        child.parents.push(hash(&old[0]));
        child.snapshot.as_mut().unwrap().entries.truncate(1);
        let rejected = a
            .exchange("test", vec![serde_json::to_string(&child).unwrap()])
            .is_err();
        assert_eq!(events(&a).len(), 3);
        assert!(rejected);
    }

    #[test]
    fn depth_relay_upload_prefix_is_replayable_after_reverse_delivery() {
        let a = seed();
        transfer(&a, &[]);
        switch(&a, true, 5);
        transfer(&a, &[]);
        answer(&a, 0, 7);
        let mut all = transfer(&a, &[]);
        all.reverse();
        let relay = Store::in_memory().unwrap();
        let out = transfer(&relay, &all);
        let late = Store::in_memory().unwrap();
        for i in 1..=out.len() {
            late.exchange("test", out[..i].to_vec())
                .expect("a partial upload left a dangling child");
            assert!(!late.exchange("test", out[..i].to_vec()).unwrap().1);
        }
        assert_eq!(events(&late), events(&a));
    }

    #[test]
    fn depth_switches_converge_and_conflict_survives_retry() {
        let a = seed();
        let b = Store::in_memory().unwrap();
        transfer(&b, &transfer(&a, &[]));
        switch(&a, true, 4);
        answer(&a, 0, 5);
        switch(&b, true, 10);
        switch(&b, false, 11);
        let aa = transfer(&a, &[]);
        let bb = transfer(&b, &[]);
        for (peer, other) in [(&a, &bb), (&b, &aa)] {
            let (_, _, conflicts) = peer.exchange("test", other.clone()).unwrap();
            assert_eq!(conflicts, 1);
            let (_, changed, repeated) = peer.exchange("test", other.clone()).unwrap();
            assert!(!changed);
            assert_eq!(repeated, 1, "retry hid an unresolved conflict");
            let (.., state, _) =
                crate::controller::replay(peer, &peer.load_course(1).unwrap()).unwrap();
            assert!(state.exam);
            assert_eq!(state.kcs[0].exam_streak, 1);
            let copy = peer.recover_version(&hash(&bb[1])).unwrap();
            let (_, restored, _) =
                crate::controller::replay(peer, &peer.load_course(copy).unwrap()).unwrap();
            assert!(!restored.exam);
            assert_eq!(restored.kcs[0].exam_streak, 0);
            assert_eq!(events(peer).len(), 4);
        }
        assert_eq!(events(&a), events(&b));
    }

    #[test]
    fn depth_stale_delete_warns_and_recovery_survives_redelivery() {
        let mut a = seed();
        let b = Store::in_memory().unwrap();
        let base = transfer(&a, &[]);
        transfer(&b, &base);
        a.delete_course(1).unwrap();
        switch(&b, true, 8);
        answer(&b, 0, 9);
        let updates = transfer(&b, &[]);
        let deletion = transfer(&a, &[]);
        let (_, _, conflicts) = b.exchange("test", deletion.clone()).unwrap();
        assert_eq!(conflicts, 1, "deletion concealed newer offline work");
        assert!(b.courses().unwrap().is_empty());
        let copy = b.recover_version(&hash(&updates[1])).unwrap();
        transfer(&b, &base);
        transfer(&b, &deletion);
        assert_eq!(b.events(copy).unwrap().len(), 4);
        assert_eq!(b.courses().unwrap().len(), 1);
        reports::verify(&b, &b.load_course(copy).unwrap()).unwrap();
    }

    #[test]
    fn depth_restore_legacy_database_and_recover_after_restart() {
        let dir =
            std::env::temp_dir().join(format!("restore-{}-{}", std::process::id(), crate::now()));
        std::fs::create_dir(&dir).unwrap();
        let old = dir.join("old.db");
        let restored = dir.join("restored.db");
        let original = {
            let mut s = Store::open(&old).unwrap();
            let id = course::save(&mut s, &offline::sample_course(), 1).unwrap();
            offline::study_history(&s, &s.load_course(id).unwrap(), 1_800_000_000_000).unwrap();
            s.db.execute_batch("DROP TABLE sync_event; DROP TABLE sync_identity; DROP TABLE sync_course; DROP TABLE sync_revision; ALTER TABLE course DROP COLUMN archived_ms; ALTER TABLE kc DROP COLUMN area; PRAGMA wal_checkpoint(TRUNCATE);").unwrap();
            events(&s)
        };
        assert!(original.len() > 10);
        std::fs::copy(&old, &restored).unwrap();
        let copy = {
            let s = Store::open(&restored).unwrap();
            assert_eq!(events(&s), original);
            let old = transfer(&s, &[]);
            assert!(!s.versions().unwrap()[0].exam);
            switch(&s, true, 1_800_000_000_001);
            transfer(&s, &old);
            s.recover_version(&hash(&old[0])).unwrap()
        };
        let s = Store::open(&restored).unwrap();
        assert_eq!(
            s.events(copy)
                .unwrap()
                .into_iter()
                .map(|e| e.1)
                .collect::<Vec<_>>(),
            original
        );
        for (id, exam) in [(1, true), (copy, false)] {
            let course = s.load_course(id).unwrap();
            reports::verify(&s, &course).unwrap();
            assert_eq!(crate::controller::replay(&s, &course).unwrap().1.exam, exam);
        }
        drop(s);
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn depth_reject_lost_transcript_and_unparented_deletion() {
        let a = seed();
        answer(&a, 0, 7);
        let original = transfer(&a, &[]);
        let mut child: Revision = serde_json::from_str(&original[0]).unwrap();
        child.parents.push(hash(&original[0]));
        child.snapshot.as_mut().unwrap().entries[1].transcript = None;
        assert!(
            a.exchange("test", vec![serde_json::to_string(&child).unwrap()])
                .is_err()
        );
        child.parents.clear();
        child.snapshot = None;
        assert!(
            a.exchange("test", vec![serde_json::to_string(&child).unwrap()])
                .is_err()
        );
        assert_eq!(a.prior_questions(1, 0).unwrap(), ["Q 0"]);
        assert_eq!(transfer(&a, &[]), original);
    }

    #[test]
    fn depth_equal_length_different_goal_histories_converge_across_delivery_orders() {
        let a = seed();
        let b = Store::in_memory().unwrap();
        transfer(&b, &transfer(&a, &[]));
        switch(&a, true, 10);
        switch(&a, false, 11);
        // A parallel offline session instead answers a question.
        answer(&b, 0, 10);
        let mut outgoing = transfer(&a, &[]);
        outgoing.extend(transfer(&b, &[]));
        let mut expected = None;
        for _ in 0..outgoing.len() {
            outgoing.rotate_left(1);
            let receiver = Store::in_memory().unwrap();
            let (_, changed, conflicts) = receiver.exchange("test", outgoing.clone()).unwrap();
            assert!(changed);
            assert_eq!(conflicts, 1);
            let versions = receiver.versions().unwrap();
            assert_eq!(versions.iter().filter(|v| v.conflict).count(), 2);
            assert_eq!(versions.iter().filter(|v| v.current).count(), 1);
            assert_eq!(
                events(&receiver),
                *expected.get_or_insert_with(|| events(&receiver))
            );
            assert_eq!(events(&receiver).len(), 3);
        }
    }
}

#[cfg(test)]
#[path = "branch_matrix.rs"]
mod branch_matrix;
