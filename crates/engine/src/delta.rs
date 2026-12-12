//! Incremental transport state, local schema v2. Wire records are unchanged v1.
//! The database is pinned to one iCloud owner; a pass nonce fences concurrent
//! sessions. Only finish publishes staged records and advances the zone token.
use super::*;

pub(crate) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS sync_success_v3 (
 slot INTEGER PRIMARY KEY CHECK(slot=1), nonce TEXT NOT NULL, completed_ms INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS sync_pass_v2 (
 slot INTEGER PRIMARY KEY CHECK(slot=1), owner TEXT NOT NULL, nonce TEXT NOT NULL,
 token TEXT, scanning INTEGER NOT NULL, pulling INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS sync_echo_v2 (hash TEXT PRIMARY KEY, tag TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS sync_stage_v2 (hash TEXT PRIMARY KEY, payload TEXT);
CREATE TABLE IF NOT EXISTS sync_download_v5 (
 hash TEXT PRIMARY KEY, tag TEXT NOT NULL, nonce TEXT NOT NULL, payload TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS sync_nodes_v2 (
 hash TEXT PRIMARY KEY, root TEXT NOT NULL, height INTEGER NOT NULL, tip INTEGER NOT NULL,
 present INTEGER NOT NULL, digest TEXT, title TEXT, events INTEGER, stamp INTEGER, exam INTEGER);
CREATE INDEX IF NOT EXISTS sync_heads_v2 ON sync_nodes_v2(root,tip);
CREATE INDEX IF NOT EXISTS sync_out_v2 ON sync_nodes_v2(present,height,hash);
CREATE TABLE IF NOT EXISTS sync_review_v4 (hash TEXT PRIMARY KEY, flagged INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS sync_conflicts_v2 (root TEXT PRIMARY KEY, conflict INTEGER NOT NULL);
";

/// Local aggregates only. No titles, account identifiers or study content cross the bridge.
pub struct LocalSummary {
    pub active: i64,
    pub archived: i64,
    pub transcripts: i64,
    pub source_bytes: i64,
    pub pending: i64,
    pub upload_bytes: i64,
    pub bound: bool,
    pub matches: bool,
    pub completed: Option<i64>,
    pub unfinished: bool,
}

impl Store {
    /// Use the actual V1 encoder, then roll back even the temporary event IDs.
    /// Never enroll a library or invalidate a running exchange during preview.
    pub fn local_summary(&self, account: Option<&str>) -> Res<LocalSummary> {
        let tx = self.db.unchecked_transaction()?;
        let active = self.courses()?;
        let archived = self.archived_courses()?;
        for (id, _, _) in active.iter().chain(&archived) {
            self.capture(*id, false)?;
        }
        let (pending, upload_bytes) = tx.query_row(
            "SELECT count(*),coalesce(sum(length(CAST(payload AS BLOB))),0)
             FROM sync_revision LEFT JOIN sync_nodes_v2 USING(hash) WHERE coalesce(present,0)=0",
            [], |r| Ok((r.get(0)?, r.get(1)?)))?;
        let owner: Option<String> = tx.query_row("SELECT account FROM sync_identity", [], |r| r.get(0)).optional()?;
        let summary = LocalSummary {
            active: active.len() as i64,
            archived: archived.len() as i64,
            transcripts: tx.query_row("SELECT count(*) FROM transcript", [], |r| r.get(0))?,
            source_bytes: tx.query_row("SELECT coalesce(sum(length(CAST(text AS BLOB))),0) FROM chunk", [], |r| r.get(0))?,
            pending, upload_bytes,
            bound: owner.is_some(),
            matches: owner.is_none() || owner.as_deref() == account,
            completed: tx.query_row("SELECT completed_ms FROM sync_success_v3", [], |r| r.get(0)).optional()?,
            unfinished: tx.prepare("SELECT 1 FROM sync_pass_v2 p WHERE NOT EXISTS
                (SELECT 1 FROM sync_success_v3 s WHERE s.nonce=p.nonce)")?.exists([])?,
        };
        tx.rollback()?;
        Ok(summary)
    }

    pub fn delta_success(&self, owner: &str, nonce: &str, now: i64) -> Res<()> {
        let tx = self.db.unchecked_transaction()?;
        self.pass(owner, nonce, false)?;
        if tx.prepare("SELECT 1 FROM sync_nodes_v2 WHERE present=0")?.exists([])? {
            return Err("Unconfirmed uploads".into());
        }
        tx.execute("INSERT OR REPLACE INTO sync_success_v3 VALUES(1,?,?)", params![nonce,now])?;
        tx.commit()?;
        Ok(())
    }


    fn pass(&self, owner: &str, nonce: &str, pulling: bool) -> Res<()> {
        if !self
            .db
            .prepare(
                "SELECT 1 FROM sync_pass_v2 p JOIN sync_identity i ON i.account=p.owner
            WHERE p.owner=? AND p.nonce=? AND p.pulling=?",
            )?
            .exists(params![owner, nonce, pulling])?
        {
            return Err("Stale exchange or changed iCloud account".into());
        }
        Ok(())
    }

    pub fn delta_begin(&self, owner: &str, reset: bool) -> Res<(String, Option<String>)> {
        let tx = self.db.unchecked_transaction()?;
        self.bind_owner(owner)?;
        // Preserve edits in the recovery journal even when the network pass
        // never finishes. Capture again at commit for edits made during I/O.
        for (id, _, _) in self.courses()?.into_iter().chain(self.archived_courses()?) {
            self.capture(id, true)?;
        }
        tx.execute(
            "INSERT OR IGNORE INTO sync_pass_v2 VALUES(1,?,'',NULL,1,1)",
            [owner],
        )?;
        // Keep at most one abandoned pass. No cached payload participates in
        // the next import until its exact header is observed under a new nonce.
        tx.execute("DELETE FROM sync_download_v5 WHERE nonce NOT IN (SELECT nonce FROM sync_pass_v2)", [])?;
        let bound = tx.execute(
            "UPDATE sync_pass_v2 SET nonce=lower(hex(randomblob(16))),
             scanning=(token IS NULL OR ?), pulling=1 WHERE owner=?",
            params![reset, owner],
        )?;
        if bound != 1 {
            return Err("Different iCloud account".into());
        }
        tx.execute("DELETE FROM sync_stage_v2", [])?;
        let result = tx.query_row(
            "SELECT nonce,CASE WHEN scanning THEN NULL ELSE token END FROM sync_pass_v2",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        tx.commit()?;
        Ok(result)
    }

    /// A tagged V1 download is staged once. On retry, the pinned owner, digest,
    /// exact server tag and current pass are all required. Never trust cached bytes
    /// without hashing again. Zero means the transport must fetch the asset.
    pub fn delta_download(&self, owner: &str, nonce: &str, id: &str, tag: &str, raw: Option<&str>) -> Res<i64> {
        let tx = self.db.unchecked_transaction()?;
        self.pass(owner, nonce, true)?;
        if tag.is_empty() { return Err("Missing change tag".into()); }
        let size = if let Some(value) = raw {
            if value.is_empty() || hash(value) != id { return Err("Invalid iCloud asset identity".into()); }
            tx.execute("INSERT OR REPLACE INTO sync_download_v5 VALUES(?,?,?,?)",
                params![id, tag, nonce, value])?;
            value.len()
        } else {
            let cached: Option<String> = tx.query_row(
                "SELECT payload FROM sync_download_v5 WHERE hash=? AND tag=?",
                params![id, tag], |r| r.get(0)).optional()?;
            let Some(value) = cached else { return Ok(0) };
            if hash(&value) != id { return Ok(0); }
            tx.execute("UPDATE sync_download_v5 SET nonce=? WHERE hash=?", params![nonce,id])?;
            value.len()
        };
        tx.execute("DELETE FROM sync_stage_v2 WHERE hash=?", [id])?;
        tx.commit()?;
        Ok(size as i64)
    }

    /// None means a physical record disappeared, never a course deletion.
    pub fn delta_stage(&self, owner: &str, nonce: &str, id: &str, raw: Option<&str>) -> Res<()> {
        let tx = self.db.unchecked_transaction()?;
        self.pass(owner, nonce, true)?;
        if id.len() != 64
            || !id.bytes().all(|b| b.is_ascii_hexdigit())
            || raw.is_some_and(|s| hash(s) != id)
        {
            return Err("Invalid iCloud asset identity".into());
        }
        tx.execute("DELETE FROM sync_download_v5 WHERE hash=?", [id])?;
        tx.execute(
            "INSERT OR REPLACE INTO sync_stage_v2 VALUES(?,?)",
            params![id, raw],
        )?;
        tx.commit()?;
        Ok(())
    }

    fn revision(&self, id: &str) -> Res<Revision> {
        let (raw, root): (String, String) = self.db.query_row(
            "SELECT payload,root FROM sync_revision WHERE hash=?",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let rev: Revision = serde_json::from_str(&raw)?;
        if hash(&raw) != id
            || rev.root != root
            || rev.version != 1
            || root.len() != 32
            || !root.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err("Invalid or unsupported revision. No changes applied.".into());
        }
        Ok(rev)
    }

    fn index_revision(&self, id: &str, rev: Revision) -> Res<()> {
        let mut height = 0;
        let mut best = None;
        for p in &rev.parents {
            let (h, events): (i64, Option<i64>) = self
                .db
                .query_row(
                    "SELECT height,events FROM sync_nodes_v2 WHERE hash=? AND root=?",
                    params![p, rev.root],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?
                .ok_or("Missing parent or wrong course")?;
            if events.is_none() && rev.snapshot.is_some() {
                return Err("Deleted history cannot be extended".into());
            }
            height = height.max(h + 1);
            best = best.max(Some((events, p)));
            self.db
                .execute("UPDATE sync_nodes_v2 SET tip=0 WHERE hash=?", [p])?;
        }
        if height == 0
            && (rev.snapshot.is_none()
                || self
                    .db
                    .prepare("SELECT 1 FROM sync_nodes_v2 WHERE root=?")?
                    .exists([&rev.root])?)
        {
            return Err("Invalid course origin".into());
        }
        if let Some(s) = rev.snapshot {
            if let Some((_, p)) = best {
                let parent = self.revision(p)?.snapshot.ok_or("Missing live parent")?;
                if s.entries.len() < parent.entries.len()
                    || parent
                        .entries
                        .iter()
                        .zip(&s.entries)
                        .any(|(a, b)| !b.preserves(a))
                {
                    return Err("Incomplete or rewritten course history".into());
                }
            }
            let exam = s.fold()?.0.exam;
            self.db.execute(
                "INSERT INTO sync_nodes_v2 VALUES(?,?,?,1,0,?,?,?,?,?)",
                params![
                    id,
                    rev.root,
                    height,
                    fingerprint(&s)?,
                    s.content.title,
                    s.entries.len() as i64,
                    s.entries.last().map_or(s.created, |e| e.event.ts),
                    exam
                ],
            )?;
        } else {
            self.db.execute(
                "INSERT INTO sync_nodes_v2 VALUES(?,?,?,1,0,NULL,NULL,NULL,NULL,NULL)",
                params![id, rev.root, height],
            )?;
        }
        Ok(())
    }

    // Keep only the pending edges in memory. Old-client writes are discovered
    // by missing index rows, even after a downgrade and offline edits.
    fn index_pending(&self) -> Res<BTreeSet<String>> {
        let ids=self.db.prepare("SELECT hash FROM sync_revision r WHERE NOT EXISTS(SELECT 1 FROM sync_nodes_v2 n WHERE n.hash=r.hash)")?
            .query_map([],|r|r.get(0))?.collect::<Result<BTreeSet<String>,_>>()?;
        let mut roots = BTreeSet::new();
        let mut pending = BTreeMap::new();
        let mut children = BTreeMap::<String, Vec<&String>>::new();
        let mut ready = std::collections::VecDeque::new();
        for id in &ids {
            let rev = self.revision(id)?;
            roots.insert(rev.root);
            let mut count = 0;
            for p in rev.parents {
                if ids.contains(&p) {
                    count += 1;
                    children.entry(p).or_default().push(id);
                }
            }
            if count == 0 {
                ready.push_back(id);
            }
            pending.insert(id, count);
        }
        let mut indexed = 0;
        while let Some(id) = ready.pop_front() {
            self.index_revision(id, self.revision(id)?)?;
            indexed += 1;
            for child in children.remove(id).unwrap_or_default() {
                let count = pending.get_mut(child).unwrap();
                *count -= 1;
                if *count == 0 {
                    ready.push_back(child);
                }
            }
        }
        if indexed != ids.len() {
            return Err("Circular iCloud history".into());
        }
        // Local-only audit. Also cover previously indexed V1 histories and
        // writes by older clients. Do not replay old joins on an idle pass.
        let unchecked = self.db.prepare(
            "SELECT hash FROM sync_nodes_v2 n WHERE NOT EXISTS
             (SELECT 1 FROM sync_review_v4 a WHERE a.hash=n.hash) ORDER BY height,hash"
        )?.query_map([], |r| r.get(0))?.collect::<Result<Vec<String>, _>>()?;
        for id in unchecked {
            let rev = self.revision(&id)?;
            roots.insert(rev.root.clone());
            self.db.execute("INSERT INTO sync_review_v4 VALUES(?,0)", [&id])?;
            if review_join(&rev, |p| self.revision(p))? {
                for p in &rev.parents {
                    self.db.execute("UPDATE sync_review_v4 SET flagged=1 WHERE hash=?", [p])?;
                }
            }
        }
        Ok(roots)
    }

    pub(super) fn indexed_heads(&self, root: &str) -> Res<Vec<String>> {
        if self.db.prepare("SELECT 1 FROM sync_revision r WHERE root=? AND NOT EXISTS(SELECT 1 FROM sync_nodes_v2 n WHERE n.hash=r.hash)")?.exists([root])? {
            return heads(&self.graph(root)?);
        }
        Ok(self
            .db
            .prepare("SELECT hash FROM sync_nodes_v2 WHERE root=? AND tip ORDER BY hash")?
            .query_map([root], |r| r.get(0))?
            .collect::<Result<_, _>>()?)
    }

    pub fn delta_finish(&self, owner: &str, nonce: &str, token: &str) -> Res<(bool, u32)> {
        if token.is_empty() {
            return Err("Missing zone cursor".into());
        }
        let tx = self.db.unchecked_transaction()?;
        self.pass(owner, nonce, true)?;
        for (id, _, _) in self.courses()?.into_iter().chain(self.archived_courses()?) {
            self.capture(id, true)?;
        }
        {
            let mut fetch =
                tx.prepare("SELECT hash,payload FROM sync_stage_v2 WHERE payload IS NOT NULL
                    UNION ALL SELECT hash,payload FROM sync_download_v5 WHERE nonce=?")?;
            let mut rows = fetch.query([nonce])?;
            while let Some(row) = rows.next()? {
                let id: String = row.get(0)?;
                let raw: String = row.get(1)?;
                if hash(&raw) != id {
                    return Err("Damaged staged record".into());
                }
                // Never acknowledge a future format or overwrite immutable local bytes.
                if let Some(existing) = tx
                    .query_row(
                        "SELECT payload FROM sync_revision WHERE hash=?",
                        [&id],
                        |r| r.get::<_, String>(0),
                    )
                    .optional()?
                {
                    if existing != raw {
                        return Err("Conflicting immutable record".into());
                    }
                } else {
                    let rev: Revision = serde_json::from_str(&raw)?;
                    tx.execute(
                        "INSERT INTO sync_revision VALUES(?,?,?)",
                        params![id, rev.root, raw],
                    )?;
                }
            }
        }
        let mut changed = false;
        for root in self.index_pending()? {
            let mut graph = Graph::new();
            for id in self.indexed_heads(&root)? {
                let mut rev = self.revision(&id)?;
                // Every ancestor was validated on insertion. Resolve only the
                // live frontier; a delete cannot have a live descendant.
                rev.parents.clear();
                graph.insert(id, rev);
            }
            let (snapshot, conflict) = transfer_projection(&graph)?;
            tx.execute(
                "INSERT OR REPLACE INTO sync_conflicts_v2 VALUES(?,?)",
                params![root, conflict],
            )?;
            changed |= self.project(&tx, &root, snapshot)?;
        }
        let conflicts = tx.query_row(
            "SELECT count(*) FROM (SELECT root FROM sync_conflicts_v2 WHERE conflict
             UNION SELECT root FROM sync_review_v4 JOIN sync_nodes_v2 USING(hash) WHERE flagged)",
            [],
            |r| r.get(0),
        )?;
        if tx.query_row("SELECT scanning FROM sync_pass_v2", [], |r| {
            r.get::<_, bool>(0)
        })? {
            tx.execute("DELETE FROM sync_echo_v2", [])?;
            tx.execute("UPDATE sync_nodes_v2 SET present=0 WHERE present", [])?;
        }
        tx.execute(
            "DELETE FROM sync_echo_v2 WHERE hash IN (SELECT hash FROM sync_stage_v2)",
            [],
        )?;
        tx.execute("UPDATE sync_nodes_v2 SET present=(SELECT payload IS NOT NULL FROM sync_stage_v2 s WHERE s.hash=sync_nodes_v2.hash)
            WHERE hash IN (SELECT hash FROM sync_stage_v2)",[])?;
        tx.execute("DELETE FROM sync_stage_v2", [])?;
        tx.execute("DELETE FROM sync_echo_v2 WHERE hash IN
            (SELECT hash FROM sync_download_v5 WHERE nonce=?)", [nonce])?;
        tx.execute("UPDATE sync_nodes_v2 SET present=1 WHERE hash IN
            (SELECT hash FROM sync_download_v5 WHERE nonce=?)", [nonce])?;
        tx.execute("DELETE FROM sync_download_v5", [])?;
        tx.execute("UPDATE sync_pass_v2 SET token=?,pulling=0", [token])?;
        tx.commit()?;
        Ok((changed, conflicts))
    }

    pub fn delta_next(&self, owner: &str, nonce: &str) -> Res<Option<(String, String)>> {
        let tx = self.db.unchecked_transaction()?;
        self.pass(owner, nonce, false)?;
        let result: Option<(String, String)> = tx
            .query_row(
                "SELECT n.hash,r.payload FROM sync_nodes_v2 n JOIN sync_revision r USING(hash)
            WHERE n.present=0 ORDER BY n.height,n.hash LIMIT 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if result.as_ref().is_some_and(|(id, raw)| hash(raw) != *id) {
            return Err("Corrupt local upload".into());
        }
        tx.commit()?;
        Ok(result)
    }

    // Only skip an exact echo of a confirmed save, never an unknown edit
    // with the same record name, and never during a complete rescan.
    pub fn delta_echo(&self, owner: &str, nonce: &str, id: &str, tag: &str) -> Res<bool> {
        let tx = self.db.unchecked_transaction()?;
        self.pass(owner, nonce, true)?;
        let found=!tag.is_empty() && tx.prepare("SELECT 1 FROM sync_echo_v2 e JOIN sync_pass_v2 p ON p.scanning=0
            WHERE e.hash=? AND e.tag=? AND NOT EXISTS(SELECT 1 FROM sync_stage_v2 s WHERE s.hash=e.hash)
            AND NOT EXISTS(SELECT 1 FROM sync_download_v5 d WHERE d.hash=e.hash AND d.nonce=p.nonce)")?.exists(params![id,tag])?;
        tx.commit()?;
        Ok(found)
    }

    pub fn delta_ack(&self, owner: &str, nonce: &str, id: &str, tag: &str) -> Res<()> {
        let tx = self.db.unchecked_transaction()?;
        self.pass(owner, nonce, false)?;
        let acked = tx.execute(
            "UPDATE sync_nodes_v2 SET present=1 WHERE hash=? AND hash=(
             SELECT hash FROM sync_nodes_v2 WHERE present=0 ORDER BY height,hash LIMIT 1)",
            params![id],
        )?;
        if acked != 1 {
            return Err("Out-of-order upload acknowledgement".into());
        }
        tx.execute(
            "INSERT OR REPLACE INTO sync_echo_v2 VALUES(?,?)",
            params![id, tag],
        )?;
        tx.commit()?;
        Ok(())
    }
}
