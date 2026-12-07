//! SQLite. Course content is written once; learner history is an append-only
//! event log, and everything else about the learner is derived from it.

use meno_core::{Edge, EngineCfg, Event, ReviewRecord, Ts};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::path::Path;

pub const ENGINE_VERSION: &str = env!("CARGO_PKG_VERSION");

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
CREATE TRIGGER IF NOT EXISTS event_no_delete BEFORE DELETE ON event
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
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Anchor {
    pub chunk: usize,
    pub start: usize,
    pub end: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct KcContent {
    pub slug: String,
    pub statement: String,
    pub kind: String,
    pub rubric: Vec<RubricPoint>,
    pub misconceptions: Vec<Misconception>,
    pub anchors: Vec<Anchor>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Chunk {
    pub start: usize,
    pub end: usize,
    pub text: String,
}

/// A course that has passed every grounding check and is ready to be stored.
#[derive(Clone, Debug, PartialEq)]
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
        db.execute_batch(SCHEMA)?;
        Ok(Self { db })
    }

    pub fn in_memory() -> Res<Self> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(SCHEMA)?;
        Ok(Self { db })
    }

    pub fn create_course(&mut self, c: &CourseContent, cfg: &EngineCfg, params: &[f32], now: Ts) -> Res<i64> {
        let tx = self.db.transaction()?;
        tx.execute(
            "INSERT INTO course (title, created_ms, origin, provenance) VALUES (?1, ?2, ?3, ?4)",
            params![c.title, now, c.origin, c.provenance],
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
                "INSERT INTO kc VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    id,
                    i as i64,
                    kc.slug,
                    kc.statement,
                    kc.kind,
                    serde_json::to_string(&kc.rubric)?,
                    serde_json::to_string(&kc.misconceptions)?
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
        tx.commit()?;
        Ok(id)
    }

    pub fn courses(&self) -> Res<Vec<(i64, String, String)>> {
        let mut q = self.db.prepare("SELECT id, title, origin FROM course ORDER BY id")?;
        let rows = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Every course id, oldest first.
    pub fn course_ids(&self) -> Res<Vec<i64>> {
        let mut q = self.db.prepare("SELECT id FROM course ORDER BY id")?;
        let rows = q.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn latest_course(&self) -> Res<Option<i64>> {
        Ok(self.db.query_row("SELECT max(id) FROM course", [], |r| r.get(0))?)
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
            "SELECT idx, slug, statement, kind, rubric, misconceptions FROM kc WHERE course_id = ?1 ORDER BY idx",
        )?;
        let rows: Vec<(i64, String, String, String, String, String)> = q
            .query_map([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))?
            .collect::<Result<_, _>>()?;
        let mut kcs = Vec::with_capacity(rows.len());
        for (idx, slug, statement, kind, rubric, misconceptions) in rows {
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
                },
                KcContent {
                    slug: "altitude".into(),
                    statement: "Boiling point falls with altitude.".into(),
                    kind: "mental_model".into(),
                    rubric: vec![RubricPoint { point: "lower at altitude".into(), chunk: 0, quote: "lower temperature".into() }],
                    misconceptions: vec![Misconception { id: "m1".into(), belief: "It rises".into(), tell: "says hotter".into() }],
                    anchors: vec![Anchor { chunk: 0, start: 35, end: text.len() }],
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
    fn events_come_back_exactly_as_written() {
        let mut s = Store::in_memory().unwrap();
        let id = s.create_course(&sample(), &EngineCfg::default(), &[], 0).unwrap();
        let attempt = Attempt {
            evidence: Evidence { correctness: Correctness::Partial, reasoning_depth: 1, completeness: 0.5, misconception: Some(0), needs_narrower_probe: true },
            latency_ms: 31_000,
            answer_chars: 64,
            confidence: Some(3),
        };
        let written = vec![
            Event { ts: 1, kind: EventKind::ProbeIssued { kc: 1, probe: ProbeKind::DevilsAdvocate, depth: 0 } },
            Event { ts: 2, kind: EventKind::AttemptGraded { kc: 1, attempt } },
            Event { ts: 3, kind: EventKind::GaveUp { kc: 1 } },
            Event { ts: 4, kind: EventKind::Told { kc: 1 } },
            Event { ts: 5, kind: EventKind::DiagSkipped },
            Event { ts: 6, kind: EventKind::ParamsSet { params: vec![0.5, 1.25] } },
        ];
        for e in &written {
            s.append(id, e).unwrap();
        }
        let read: Vec<Event> = s.events(id).unwrap().into_iter().map(|e| e.1).collect();
        assert_eq!(read, written);
    }
}
