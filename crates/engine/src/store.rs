//! SQLite. Course content is written once; learner history is an append-only
//! event log, and everything else about the learner is derived from it.

use meno_core::{Edge, EngineCfg, Event, ReviewRecord, Ts};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::path::Path;

pub const ENGINE_VERSION: &str = env!("CARGO_PKG_VERSION");

#[path = "sync.rs"]
pub mod sync;

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS course (
  id INTEGER PRIMARY KEY, title TEXT NOT NULL, created_ms INTEGER NOT NULL,
  origin TEXT NOT NULL, provenance TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS chunk (
  course_id INTEGER NOT NULL, idx INTEGER NOT NULL,
  byte_start INTEGER NOT NULL, byte_end INTEGER NOT NULL, text TEXT NOT NULL,
  PRIMARY KEY (course_id, idx)
);
CREATE TABLE IF NOT EXISTS kc (
  course_id INTEGER NOT NULL, idx INTEGER NOT NULL,
  slug TEXT NOT NULL, statement TEXT NOT NULL, kind TEXT NOT NULL,
  rubric TEXT NOT NULL, misconceptions TEXT NOT NULL,
  area TEXT NOT NULL DEFAULT '',
  PRIMARY KEY (course_id, idx)
);
CREATE TABLE IF NOT EXISTS anchor (
  course_id INTEGER NOT NULL, kc INTEGER NOT NULL, chunk INTEGER NOT NULL,
  byte_start INTEGER NOT NULL, byte_end INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS edge (
  course_id INTEGER NOT NULL, prereq INTEGER NOT NULL, dependent INTEGER NOT NULL,
  weight REAL NOT NULL,
  PRIMARY KEY (course_id, prereq, dependent)
);
CREATE TABLE IF NOT EXISTS event (
  seq INTEGER PRIMARY KEY AUTOINCREMENT,
  course_id INTEGER NOT NULL, ts_ms INTEGER NOT NULL,
  kind TEXT NOT NULL, kc INTEGER, payload TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS event_course ON event (course_id, seq);
CREATE TRIGGER IF NOT EXISTS event_no_update BEFORE UPDATE ON event
  BEGIN SELECT RAISE(ABORT, 'event log is append-only'); END;
CREATE TABLE IF NOT EXISTS review (
  seq INTEGER PRIMARY KEY, course_id INTEGER NOT NULL, kc INTEGER NOT NULL,
  ts_ms INTEGER NOT NULL, record TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS transcript (
  seq INTEGER PRIMARY KEY, course_id INTEGER NOT NULL, kc INTEGER NOT NULL,
  question TEXT NOT NULL, answer TEXT, grade TEXT
);
"#;

const EVENT_NO_DELETE: &str = "CREATE TRIGGER IF NOT EXISTS event_no_delete BEFORE DELETE ON event
  BEGIN SELECT RAISE(ABORT, 'event log is append-only'); END;";

const MAX_TITLE_CHARS: usize = 120;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RubricPoint {
    pub point: String,
    pub chunk: usize,
    pub quote: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Misconception {
    pub id: String,
    pub belief: String,
    pub tell: String,
}

/// A source span a KC is tied to: byte range within one chunk.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Anchor {
    pub chunk: usize,
    pub start: usize,
    pub end: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct KcContent {
    pub slug: String,
    pub statement: String,
    pub kind: String,
    pub rubric: Vec<RubricPoint>,
    pub misconceptions: Vec<Misconception>,
    pub anchors: Vec<Anchor>,
    /// The part of the subject it belongs to, shared with the components
    /// that go with it. Empty until it has been given one.
    pub area: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Chunk {
    pub start: usize,
    pub end: usize,
    pub text: String,
}

/// A course that has passed every grounding check and is ready to be stored.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CourseContent {
    pub title: String,
    pub origin: String,
    pub provenance: String,
    pub chunks: Vec<Chunk>,
    pub kcs: Vec<KcContent>,
    pub edges: Vec<Edge>,
}

#[derive(Serialize, Deserialize)]
struct Init {
    engine_version: String,
    cfg: EngineCfg,
    params: Vec<f32>,
}

pub struct Course {
    pub id: i64,
    pub content: CourseContent,
    pub cfg: EngineCfg,
    pub params: Vec<f32>,
}

impl KcContent {
    /// The verbatim source text this KC is anchored to.
    pub fn spans<'a>(&self, chunks: &'a [Chunk]) -> Vec<&'a str> {
        self.anchors.iter().filter_map(|a| chunks.get(a.chunk)?.text.get(a.start..a.end)).collect()
    }
}

pub struct Store {
    db: Connection,
}

use crate::Res;

impl Store {
    pub fn open(path: &Path) -> Res<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let db = Connection::open(path)?;
        db.execute_batch("PRAGMA journal_mode = WAL; PRAGMA foreign_keys = ON;")?;
        // The app keeps more than one connection to the file; a writer waits
        // for another instead of failing.
        db.busy_timeout(std::time::Duration::from_secs(5))?;
        Self::prepare(&db)?;
        Ok(Self { db })
    }

    pub fn in_memory() -> Res<Self> {
        let db = Connection::open_in_memory()?;
        Self::prepare(&db)?;
        Ok(Self { db })
    }

    fn prepare(db: &Connection) -> Res<()> {
        db.execute_batch(SCHEMA)?;
        db.execute_batch(EVENT_NO_DELETE)?;
        db.execute_batch(sync::SCHEMA)?;
        db.execute_batch(sync::delta::SCHEMA)?;
        // Databases made before courses could be archived lack the column.
        let has_archived = db.prepare("SELECT 1 FROM pragma_table_info('course') WHERE name = 'archived_ms'")?.exists([])?;
        if !has_archived {
            db.execute_batch("ALTER TABLE course ADD COLUMN archived_ms INTEGER")?;
        }
        // And those made before components were sorted into areas.
        let has_area = db.prepare("SELECT 1 FROM pragma_table_info('kc') WHERE name = 'area'")?.exists([])?;
        if !has_area {
            db.execute_batch("ALTER TABLE kc ADD COLUMN area TEXT NOT NULL DEFAULT ''")?;
        }
        Ok(())
    }

    pub fn create_course(&mut self, c: &CourseContent, cfg: &EngineCfg, params: &[f32], now: Ts) -> Res<i64> {
        let tx = self.db.transaction()?;
        let id = Self::insert_course(&tx, None, c, cfg, params, now)?;
        tx.commit()?;
        Ok(id)
    }

    fn insert_course(tx: &Connection, local: Option<i64>, c: &CourseContent, cfg: &EngineCfg, params: &[f32], now: Ts) -> Res<i64> {
        tx.execute(
            "INSERT INTO course (id, title, created_ms, origin, provenance) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![local, c.title, now, c.origin, c.provenance],
        )?;
        let id = tx.last_insert_rowid();
        for (i, ch) in c.chunks.iter().enumerate() {
            tx.execute(
                "INSERT INTO chunk VALUES (?1, ?2, ?3, ?4, ?5)",
                params![id, i as i64, ch.start as i64, ch.end as i64, ch.text],
            )?;
        }
        for (i, kc) in c.kcs.iter().enumerate() {
            tx.execute(
                "INSERT INTO kc VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    id,
                    i as i64,
                    kc.slug,
                    kc.statement,
                    kc.kind,
                    serde_json::to_string(&kc.rubric)?,
                    serde_json::to_string(&kc.misconceptions)?,
                    kc.area
                ],
            )?;
            for a in &kc.anchors {
                tx.execute(
                    "INSERT INTO anchor VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![id, i as i64, a.chunk as i64, a.start as i64, a.end as i64],
                )?;
            }
        }
        for e in &c.edges {
            tx.execute(
                "INSERT INTO edge VALUES (?1, ?2, ?3, ?4)",
                params![id, e.prereq as i64, e.dependent as i64, f64::from(e.weight)],
            )?;
        }
        let init = Init { engine_version: ENGINE_VERSION.into(), cfg: cfg.clone(), params: params.to_vec() };
        tx.execute(
            "INSERT INTO event (course_id, ts_ms, kind, kc, payload) VALUES (?1, ?2, 'init', NULL, ?3)",
            params![id, now, serde_json::to_string(&init)?],
        )?;
        Ok(id)
    }

    /// Add to a course: `c` is the course with more chunks and components
    /// after the `chunks` and `kcs` it has. What it has is left as it is, and
    /// the log records that the course grew, so everything before still
    /// replays against the course as it then was.
    pub fn extend_course(&mut self, id: i64, c: &CourseContent, chunks: usize, kcs: usize, now: Ts) -> Res<Event> {
        let tx = self.db.transaction()?;
        let count = |table: &str| tx.query_row(&format!("SELECT COUNT(*) FROM {table} WHERE course_id = ?1"), [id], |r| r.get::<_, i64>(0));
        if (count("chunk")? as usize, count("kc")? as usize) != (chunks, kcs) || c.chunks.len() < chunks || c.kcs.len() <= kcs {
            return Err("The course changed while this was being added. Nothing was added; try again.".into());
        }
        for (i, ch) in c.chunks.iter().enumerate().skip(chunks) {
            tx.execute("INSERT INTO chunk VALUES (?1, ?2, ?3, ?4, ?5)", params![id, i as i64, ch.start as i64, ch.end as i64, ch.text])?;
        }
        for (i, kc) in c.kcs.iter().enumerate().skip(kcs) {
            tx.execute(
                "INSERT INTO kc VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![id, i as i64, kc.slug, kc.statement, kc.kind, serde_json::to_string(&kc.rubric)?, serde_json::to_string(&kc.misconceptions)?, kc.area],
            )?;
            for a in &kc.anchors {
                tx.execute("INSERT INTO anchor VALUES (?1, ?2, ?3, ?4, ?5)", params![id, i as i64, a.chunk as i64, a.start as i64, a.end as i64])?;
            }
        }
        for e in &c.edges {
            tx.execute("INSERT OR IGNORE INTO edge VALUES (?1, ?2, ?3, ?4)", params![id, e.prereq as i64, e.dependent as i64, f64::from(e.weight)])?;
        }
        tx.execute("UPDATE course SET provenance = ?2 WHERE id = ?1", params![id, c.provenance])?;
        let ev = Event { ts: now, kind: meno_core::EventKind::Grew { kcs } };
        tx.execute(
            "INSERT INTO event (course_id, ts_ms, kind, kc, payload) VALUES (?1, ?2, 'grew', NULL, ?3)",
            params![id, now, serde_json::to_string(&ev)?],
        )?;
        tx.commit()?;
        Ok(ev)
    }

    /// The courses in use, oldest first. Archived ones are left out.
    pub fn courses(&self) -> Res<Vec<(i64, String, String)>> {
        self.listed(false)
    }

    /// The courses put away, oldest first.
    pub fn archived_courses(&self) -> Res<Vec<(i64, String, String)>> {
        self.listed(true)
    }

    fn listed(&self, archived: bool) -> Res<Vec<(i64, String, String)>> {
        let mut q = self.db.prepare("SELECT id, title, origin FROM course WHERE (archived_ms IS NOT NULL) = ?1 ORDER BY id")?;
        let rows = q.query_map([archived], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Every course id in use, oldest first.
    pub fn course_ids(&self) -> Res<Vec<i64>> {
        let mut q = self.db.prepare("SELECT id FROM course WHERE archived_ms IS NULL ORDER BY id")?;
        let rows = q.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The newest course in use.
    pub fn latest_course(&self) -> Res<Option<i64>> {
        Ok(self.db.query_row("SELECT max(id) FROM course WHERE archived_ms IS NULL", [], |r| r.get(0))?)
    }

    fn must_exist(&self, id: i64, changed: usize) -> Res<()> {
        if changed == 0 { Err(format!("no course with id {id}").into()) } else { Ok(()) }
    }

    /// Give a course another name. Nothing else about it changes.
    pub fn rename_course(&self, id: i64, title: &str) -> Res<()> {
        let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
        if title.is_empty() {
            return Err("a course needs a name".into());
        }
        if title.chars().count() > MAX_TITLE_CHARS {
            return Err(format!("a course name can be at most {MAX_TITLE_CHARS} characters").into());
        }
        let changed = self.db.execute("UPDATE course SET title = ?1 WHERE id = ?2", params![title, id])?;
        self.must_exist(id, changed)
    }

    /// Give the components of a course that have no area the one named for
    /// them in `areas`, which has one entry for each component. One that
    /// already has an area keeps it. Returns how many were given one.
    pub fn set_areas(&mut self, id: i64, areas: &[String]) -> Res<usize> {
        let tx = self.db.transaction()?;
        let kcs: i64 = tx.query_row("SELECT COUNT(*) FROM kc WHERE course_id = ?1", [id], |r| r.get(0))?;
        if kcs as usize != areas.len() {
            return Err("The course changed while it was being sorted into areas. Nothing was changed.".into());
        }
        let mut changed = 0;
        for (i, area) in areas.iter().enumerate().filter(|(_, a)| !a.is_empty()) {
            changed += tx.execute("UPDATE kc SET area = ?3 WHERE course_id = ?1 AND idx = ?2 AND area = ''", params![id, i as i64, area])?;
        }
        tx.commit()?;
        Ok(changed)
    }

    /// Put a course away, or bring it back. An archived course keeps its
    /// content and its whole history; it is only left out of the lists.
    pub fn set_archived(&self, id: i64, archived: bool, now: Ts) -> Res<()> {
        let changed = self.db.execute("UPDATE course SET archived_ms = ?1 WHERE id = ?2", params![archived.then_some(now), id])?;
        self.must_exist(id, changed)
    }

    pub fn is_archived(&self, id: i64) -> Res<bool> {
        let at: Option<Option<Ts>> = self.db.query_row("SELECT archived_ms FROM course WHERE id = ?1", [id], |r| r.get(0)).optional()?;
        Ok(at.ok_or_else(|| format!("no course with id {id}"))?.is_some())
    }

    /// Remove a course and everything recorded about it, for good. This is
    /// the one place the event log loses rows: the log is append-only for as
    /// long as its course exists, and goes with it, whole, when it is deleted.
    pub fn delete_course(&mut self, id: i64) -> Res<()> {
        let tx = self.db.unchecked_transaction()?;
        self.note_deletion(id)?;
        Self::remove_course(&tx, id)?;
        tx.commit()?;
        Ok(())
    }

    fn remove_course(tx: &Connection, id: i64) -> Res<()> {
        let changed = tx.execute("DELETE FROM course WHERE id = ?1", [id])?;
        if changed == 0 {
            return Err(format!("no course with id {id}").into());
        }
        for table in ["chunk", "kc", "anchor", "edge", "review", "transcript"] {
            tx.execute(&format!("DELETE FROM {table} WHERE course_id = ?1"), [id])?;
        }
        // Schema changes are part of the transaction: if anything here fails,
        // the guard is back exactly as it was.
        tx.execute_batch("DROP TRIGGER event_no_delete")?;
        tx.execute("DELETE FROM event WHERE course_id = ?1", [id])?;
        tx.execute_batch(EVENT_NO_DELETE)?;
        Ok(())
    }

    /// Creation time survives sync but changes when a deleted row id is reused.
    pub fn course_created(&self, id: i64) -> Res<Ts> {
        Ok(self.db.query_row("SELECT created_ms FROM course WHERE id = ?1", [id], |r| r.get(0))?)
    }

    pub fn load_course(&self, id: i64) -> Res<Course> {
        let (title, origin, provenance): (String, String, String) = self
            .db
            .query_row("SELECT title, origin, provenance FROM course WHERE id = ?1", [id], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .optional()?
            .ok_or_else(|| format!("no course with id {id}"))?;

        let mut q = self.db.prepare("SELECT byte_start, byte_end, text FROM chunk WHERE course_id = ?1 ORDER BY idx")?;
        let chunks: Vec<Chunk> = q
            .query_map([id], |r| {
                Ok(Chunk { start: r.get::<_, i64>(0)? as usize, end: r.get::<_, i64>(1)? as usize, text: r.get(2)? })
            })?
            .collect::<Result<_, _>>()?;

        let mut q = self.db.prepare(
            "SELECT idx, slug, statement, kind, rubric, misconceptions, area FROM kc WHERE course_id = ?1 ORDER BY idx",
        )?;
        let rows: Vec<(i64, String, String, String, String, String, String)> = q
            .query_map([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)))?
            .collect::<Result<_, _>>()?;
        let mut kcs = Vec::with_capacity(rows.len());
        for (idx, slug, statement, kind, rubric, misconceptions, area) in rows {
            let mut q = self
                .db
                .prepare("SELECT chunk, byte_start, byte_end FROM anchor WHERE course_id = ?1 AND kc = ?2 ORDER BY rowid")?;
            let anchors = q
                .query_map(params![id, idx], |r| {
                    Ok(Anchor {
                        chunk: r.get::<_, i64>(0)? as usize,
                        start: r.get::<_, i64>(1)? as usize,
                        end: r.get::<_, i64>(2)? as usize,
                    })
                })?
                .collect::<Result<_, _>>()?;
            kcs.push(KcContent {
                slug,
                statement,
                kind,
                rubric: serde_json::from_str(&rubric)?,
                misconceptions: serde_json::from_str(&misconceptions)?,
                anchors,
                area,
            });
        }

        let mut q = self.db.prepare("SELECT prereq, dependent, weight FROM edge WHERE course_id = ?1 ORDER BY prereq, dependent")?;
        let edges: Vec<Edge> = q
            .query_map([id], |r| {
                Ok(Edge {
                    prereq: r.get::<_, i64>(0)? as usize,
                    dependent: r.get::<_, i64>(1)? as usize,
                    weight: r.get::<_, f64>(2)? as f32,
                })
            })?
            .collect::<Result<_, _>>()?;

        let init: String = self.db.query_row(
            "SELECT payload FROM event WHERE course_id = ?1 AND kind = 'init' ORDER BY seq LIMIT 1",
            [id],
            |r| r.get(0),
        )?;
        let init: Init = serde_json::from_str(&init)?;
        Ok(Course {
            id,
            content: CourseContent { title, origin, provenance, chunks, kcs, edges },
            cfg: init.cfg,
            params: init.params,
        })
    }

    // Local event IDs increase even when sync replaces a course under the same
    // numeric ID. Growth is handled by Controller::grown, which adopts the new
    // component count while keeping an already displayed question.
    pub(crate) fn study_position(&self, course: i64) -> Res<Option<(i64, usize)>> {
        Ok(self.db.query_row(
            "SELECT e.seq, (SELECT count(*) FROM kc WHERE course_id=?1)
             FROM event e JOIN course c ON c.id=e.course_id
             WHERE e.course_id=?1 AND c.archived_ms IS NULL AND e.kind!='grew'
             ORDER BY e.seq DESC LIMIT 1",
            [course], |r| Ok((r.get(0)?, r.get::<_, i64>(1)? as usize)),
        ).optional()?)
    }

    // Scope the transcript, event and optional review to one commit on this connection.
    pub(crate) fn answer_transaction(&self) -> Res<rusqlite::Transaction<'_>> {
        // Reserve the writer before checking the course, never while grading.
        Ok(rusqlite::Transaction::new_unchecked(&self.db, rusqlite::TransactionBehavior::Immediate)?)
    }

    /// Append one learner event. This is the only way learner state changes.
    pub fn append(&self, course: i64, ev: &Event) -> Res<i64> {
        let payload = serde_json::to_value(ev)?;
        let kind = payload["kind"].as_str().unwrap_or("unknown").to_string();
        let kc = payload.get("kc").and_then(|k| k.as_i64());
        self.db.execute(
            "INSERT INTO event (course_id, ts_ms, kind, kc, payload) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![course, ev.ts, kind, kc, payload.to_string()],
        )?;
        Ok(self.db.last_insert_rowid())
    }

    /// Every learner event for a course, in order, with its sequence number.
    pub fn events(&self, course: i64) -> Res<Vec<(i64, Event)>> {
        let mut q = self
            .db
            .prepare("SELECT seq, payload FROM event WHERE course_id = ?1 AND kind != 'init' ORDER BY seq")?;
        let rows: Vec<(i64, String)> = q.query_map([course], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
        rows.into_iter().map(|(seq, p)| Ok((seq, serde_json::from_str(&p)?))).collect()
    }

    /// Cache a closed episode. `seq` is the event that closed it.
    pub fn cache_review(&self, course: i64, seq: i64, r: &ReviewRecord) -> Res<()> {
        self.db.execute(
            "INSERT OR REPLACE INTO review VALUES (?1, ?2, ?3, ?4, ?5)",
            params![seq, course, r.kc as i64, r.ts, serde_json::to_string(r)?],
        )?;
        Ok(())
    }

    /// The cached review rows, as (closing event, serialised record).
    pub fn cached_reviews(&self, course: i64) -> Res<Vec<(i64, String)>> {
        let mut q = self.db.prepare("SELECT seq, record FROM review WHERE course_id = ?1 ORDER BY seq")?;
        let rows = q.query_map([course], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn save_transcript(&self, course: i64, seq: i64, kc: usize, question: &str, answer: Option<&str>, grade: Option<&str>) -> Res<()> {
        self.db.execute(
            "INSERT OR REPLACE INTO transcript VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![seq, course, kc as i64, question, answer, grade],
        )?;
        Ok(())
    }

    /// Never fall back to an older unanswered question after switching goals.
    pub(crate) fn pending_probe(&self, course: i64, kc: usize) -> Res<Option<(i64, String, String)>> {
        Ok(self.db.query_row(
            "SELECT seq, question, grade FROM transcript WHERE course_id=?1 AND kc=?2
             AND answer IS NULL AND grade IS NOT NULL AND seq=(
               SELECT max(seq) FROM event WHERE course_id=?1 AND kind='probe_issued')",
            params![course, kc as i64], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        ).optional()?)
    }

    /// Questions already asked about a KC, oldest first.
    pub fn prior_questions(&self, course: i64, kc: usize) -> Res<Vec<String>> {
        let mut q = self.db.prepare("SELECT question FROM transcript WHERE course_id = ?1 AND kc = ?2 ORDER BY seq")?;
        let rows = q.query_map(params![course, kc as i64], |r| r.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The latest answered questions about a KC, oldest first: the question,
    /// the answer, and what the grader logged.
    pub fn recent_exchanges(&self, course: i64, kc: usize, limit: usize) -> Res<Vec<(String, String, Option<String>)>> {
        let mut q = self.db.prepare(
            "SELECT question, answer, grade FROM (
               SELECT seq, question, answer, grade FROM transcript
               WHERE course_id = ?1 AND kc = ?2 AND answer IS NOT NULL ORDER BY seq DESC LIMIT ?3
             ) ORDER BY seq",
        )?;
        let rows = q.query_map(params![course, kc as i64, limit as i64], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    #[cfg(test)]
    pub fn raw(&self) -> &Connection {
        &self.db
    }
}

/// A two-component course for tests, here and in the crates built on this one.
#[doc(hidden)]
pub mod fixtures {
    use super::*;

    pub fn sample() -> CourseContent {
        let text = "Water boils at 100 C at sea level. At altitude it boils at a lower temperature.";
        CourseContent {
            title: "Boiling".into(),
            origin: "test".into(),
            provenance: "source".into(),
            chunks: vec![Chunk { start: 0, end: text.len(), text: text.into() }],
            kcs: vec![
                KcContent {
                    slug: "boiling-point".into(),
                    statement: "Water boils at 100 C at sea level.".into(),
                    kind: "fact".into(),
                    rubric: vec![RubricPoint { point: "100 C at sea level".into(), chunk: 0, quote: "boils at 100 C at sea level".into() }],
                    misconceptions: vec![],
                    anchors: vec![Anchor { chunk: 0, start: 0, end: 34 }],
                    area: String::new(),
                },
                KcContent {
                    slug: "altitude".into(),
                    statement: "Boiling point falls with altitude.".into(),
                    kind: "mental_model".into(),
                    rubric: vec![RubricPoint { point: "lower at altitude".into(), chunk: 0, quote: "lower temperature".into() }],
                    misconceptions: vec![Misconception { id: "m1".into(), belief: "It rises".into(), tell: "says hotter".into() }],
                    anchors: vec![Anchor { chunk: 0, start: 35, end: text.len() }],
                    area: String::new(),
                },
            ],
            edges: vec![Edge { prereq: 0, dependent: 1, weight: 0.6 }],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fixtures::sample;
    use super::*;
    use meno_core::{Attempt, Correctness, EventKind, Evidence, ProbeKind};

    #[test]
    fn a_course_round_trips() {
        let mut s = Store::in_memory().unwrap();
        let content = sample();
        let cfg = EngineCfg::default();
        let id = s.create_course(&content, &cfg, &[], 42).unwrap();
        let c = s.load_course(id).unwrap();
        assert_eq!(c.content, content);
        assert_eq!(c.cfg, cfg);
        assert_eq!(c.content.kcs[0].spans(&c.content.chunks), vec!["Water boils at 100 C at sea level."]);
        assert_eq!(s.latest_course().unwrap(), Some(id));
    }

    #[test]
    fn the_event_log_cannot_be_rewritten() {
        let mut s = Store::in_memory().unwrap();
        let id = s.create_course(&sample(), &EngineCfg::default(), &[], 0).unwrap();
        let ev = Event { ts: 5, kind: EventKind::ProbeIssued { kc: 0, probe: ProbeKind::Predict, depth: 0 } };
        s.append(id, &ev).unwrap();
        let update = s.raw().execute("UPDATE event SET ts_ms = 0", []);
        assert!(update.unwrap_err().to_string().contains("append-only"));
        let delete = s.raw().execute("DELETE FROM event", []);
        assert!(delete.unwrap_err().to_string().contains("append-only"));
        assert_eq!(s.events(id).unwrap().len(), 1);
    }

    #[test]
    fn a_course_can_be_renamed_archived_restored_and_deleted() {
        let mut s = Store::in_memory().unwrap();
        let cfg = EngineCfg::default();
        let a = s.create_course(&sample(), &cfg, &[], 1).unwrap();
        let b = s.create_course(&sample(), &cfg, &[], 2).unwrap();
        let ev = Event { ts: 5, kind: EventKind::ProbeIssued { kc: 0, probe: ProbeKind::Predict, depth: 0 } };
        s.append(a, &ev).unwrap();
        s.append(b, &ev).unwrap();
        s.save_transcript(b, 1, 0, "q", Some("a"), None).unwrap();

        s.rename_course(a, "  Boiling   at altitude ").unwrap();
        assert_eq!(s.load_course(a).unwrap().content.title, "Boiling at altitude");
        assert!(s.rename_course(a, "   ").unwrap_err().to_string().contains("needs a name"));
        assert!(s.rename_course(a, &"x".repeat(500)).is_err());
        assert!(s.rename_course(99, "x").unwrap_err().to_string().contains("no course"));

        // Archiving hides a course and keeps everything about it.
        s.set_archived(b, true, 9).unwrap();
        assert_eq!(s.course_ids().unwrap(), vec![a]);
        assert_eq!(s.latest_course().unwrap(), Some(a));
        assert_eq!(s.archived_courses().unwrap().iter().map(|c| c.0).collect::<Vec<_>>(), vec![b]);
        assert!(s.is_archived(b).unwrap() && !s.is_archived(a).unwrap());
        assert_eq!((s.load_course(b).unwrap().content, s.events(b).unwrap().len()), (sample(), 1));
        s.set_archived(b, false, 10).unwrap();
        assert_eq!(s.course_ids().unwrap(), vec![a, b]);

        // Deleting takes the course's whole history, and nobody else's.
        s.delete_course(b).unwrap();
        assert!(s.load_course(b).is_err() && s.delete_course(b).is_err());
        for table in ["chunk", "kc", "anchor", "edge", "event", "review", "transcript"] {
            let left: i64 = s.raw().query_row(&format!("SELECT count(*) FROM {table} WHERE course_id = ?1"), [b], |r| r.get(0)).unwrap();
            assert_eq!(left, 0, "{table}");
        }
        assert_eq!(s.events(a).unwrap().len(), 1);
        // The log of a course that still exists is as closed as it was.
        assert!(s.raw().execute("DELETE FROM event", []).unwrap_err().to_string().contains("append-only"));
    }

    #[test]
    fn an_older_database_gains_the_archive_column() {
        let path = std::env::temp_dir().join(format!("meno-migrate-{}-{}.db", std::process::id(), crate::now()));
        {
            let db = Connection::open(&path).unwrap();
            db.execute_batch("CREATE TABLE course (id INTEGER PRIMARY KEY, title TEXT NOT NULL, created_ms INTEGER NOT NULL, origin TEXT NOT NULL, provenance TEXT NOT NULL);
                              INSERT INTO course VALUES (1, 'Old', 0, 'o', 'source');
                              CREATE TABLE kc (course_id INTEGER NOT NULL, idx INTEGER NOT NULL, slug TEXT NOT NULL, statement TEXT NOT NULL, kind TEXT NOT NULL,
                                rubric TEXT NOT NULL, misconceptions TEXT NOT NULL, PRIMARY KEY (course_id, idx));
                              INSERT INTO kc VALUES (1, 0, 'old-idea', 'An old idea.', 'fact', '[]', '[]');").unwrap();
        }
        for _ in 0..2 {
            let s = Store::open(&path).unwrap();
            assert_eq!(s.courses().unwrap(), vec![(1, "Old".to_string(), "o".to_string())]);
            // A component stored before there were areas has none.
            assert_eq!(s.raw().query_row("SELECT area FROM kc WHERE course_id = 1", [], |r| r.get::<_, String>(0)).unwrap(), "");
        }
        for suffix in ["", "-wal", "-shm"] {
            std::fs::remove_file(format!("{}{suffix}", path.display())).ok();
        }
    }

    #[test]
    fn a_component_is_given_an_area_once() {
        let mut s = Store::in_memory().unwrap();
        let mut c = sample();
        c.kcs[0].area = "Sea level".into();
        let id = s.create_course(&c, &EngineCfg::default(), &[], 0).unwrap();
        assert_eq!(s.load_course(id).unwrap().content, c);
        // The one that has an area keeps it; the one that has none is given one.
        assert_eq!(s.set_areas(id, &["Elsewhere".into(), "Altitude".into()]).unwrap(), 1);
        let areas: Vec<String> = s.load_course(id).unwrap().content.kcs.into_iter().map(|k| k.area).collect();
        assert_eq!(areas, ["Sea level", "Altitude"]);
        assert_eq!(s.set_areas(id, &["Elsewhere".into(), "Elsewhere".into()]).unwrap(), 0);
        // A list made for a course of another size is refused whole.
        assert!(s.set_areas(id, &["One".into()]).is_err());
    }

    #[test]
    fn events_come_back_exactly_as_written() {
        let mut s = Store::in_memory().unwrap();
        let id = s.create_course(&sample(), &EngineCfg::default(), &[], 0).unwrap();
        let attempt = Attempt {
            evidence: Evidence { correctness: Correctness::Partial, reasoning_depth: 1, completeness: 0.5, misconception: Some(0), needs_narrower_probe: true },
            latency_ms: 31_000,
            answer_chars: 64,
            confidence: Some(3),
            options: 4,
        };
        let written = vec![
            Event { ts: 1, kind: EventKind::ProbeIssued { kc: 1, probe: ProbeKind::DevilsAdvocate, depth: 0 } },
            Event { ts: 2, kind: EventKind::AttemptGraded { kc: 1, attempt } },
            Event { ts: 3, kind: EventKind::GaveUp { kc: 1 } },
            Event { ts: 4, kind: EventKind::Told { kc: 1 } },
            Event { ts: 5, kind: EventKind::DiagSkipped },
            Event { ts: 6, kind: EventKind::ParamsSet { params: vec![0.5, 1.25] } },
            Event { ts: 7, kind: EventKind::Planned { aside: vec![0] } },
            Event { ts: 8, kind: EventKind::Planned { aside: vec![] } },
        ];
        for e in &written {
            s.append(id, e).unwrap();
        }
        let read: Vec<Event> = s.events(id).unwrap().into_iter().map(|e| e.1).collect();
        assert_eq!(read, written);
    }
}
