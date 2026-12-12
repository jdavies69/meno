//! Keep sync serialized with study. Invalidate prefetched state only after commit.
use super::*;

#[derive(uniffi::Record)]
pub struct SyncResult {
    pub revisions: Vec<String>,
    pub changed: bool,
    pub conflicts: u32,
}

#[derive(uniffi::Record)]
pub struct HistoryEvidence {
    pub reviews: u64,
    pub recalled: u64,
    pub unconfirmed: bool,
    pub limited: bool,
}

#[derive(uniffi::Record)]
pub struct HistoryVersion {
    pub hash: String,
    pub title: String,
    pub events: u64,
    pub timestamp: i64,
    pub exam: bool,
    pub current: bool,
    pub conflict: bool,
    pub deleted: bool,
}

#[derive(uniffi::Record)]
pub struct SyncPass {
    pub nonce: String,
    pub cursor: Option<String>,
}
#[derive(uniffi::Record)]
pub struct SyncAsset {
    pub digest: String,
    pub payload: String,
}

impl Engine {
    fn after_import(
        &self,
        study: &mut Option<Session>,
        store: &Store,
        changed: bool,
    ) -> Result<(), MenoError> {
        if changed {
            *study = None;
            self.shelf.clear();
            let mut active = lock(&self.active);
            if !active.is_some_and(|id| store.is_archived(id).ok() == Some(false)) {
                *active = store.latest_course()?;
            }
        }
        Ok(())
    }
}

#[derive(uniffi::Record)]
pub struct LibrarySummary {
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

#[uniffi::export]
impl Engine {
    pub fn library_summary(&self, account: Option<String>) -> Result<LibrarySummary, MenoError> {
        let s = lock(&self.store).local_summary(account.as_deref())?;
        Ok(LibrarySummary {
            active: s.active, archived: s.archived, transcripts: s.transcripts,
            source_bytes: s.source_bytes, pending: s.pending, upload_bytes: s.upload_bytes,
            bound: s.bound, matches: s.matches, completed: s.completed, unfinished: s.unfinished,
        })
    }

    pub fn sync_success(&self, account: String, nonce: String) -> Result<(), MenoError> {
        Ok(lock(&self.store).delta_success(&account, &nonce, (self.clock)())?)
    }

    pub fn sync_begin(&self, account: String, reset: bool) -> Result<SyncPass, MenoError> {
        let (nonce, cursor) = lock(&self.store).delta_begin(&account, reset)?;
        Ok(SyncPass { nonce, cursor })
    }
    pub fn sync_download(
        &self,
        account: String,
        nonce: String,
        digest: String,
        tag: String,
        payload: Option<String>,
    ) -> Result<i64, MenoError> {
        Ok(lock(&self.store).delta_download(&account, &nonce, &digest, &tag, payload.as_deref())?)
    }
    pub fn sync_stage(
        &self,
        account: String,
        nonce: String,
        digest: String,
        payload: Option<String>,
    ) -> Result<(), MenoError> {
        Ok(lock(&self.store).delta_stage(&account, &nonce, &digest, payload.as_deref())?)
    }
    pub fn sync_finish(
        &self,
        account: String,
        nonce: String,
        cursor: String,
    ) -> Result<SyncResult, MenoError> {
        let mut study = lock(&self.study);
        let store = lock(&self.store);
        let (changed, conflicts) = store.delta_finish(&account, &nonce, &cursor)?;
        self.after_import(&mut study, &store, changed)?;
        Ok(SyncResult {
            revisions: vec![],
            changed,
            conflicts,
        })
    }
    pub fn sync_next_asset(
        &self,
        account: String,
        nonce: String,
    ) -> Result<Option<SyncAsset>, MenoError> {
        Ok(lock(&self.store)
            .delta_next(&account, &nonce)?
            .map(|(digest, payload)| SyncAsset { digest, payload }))
    }
    pub fn sync_echo(
        &self,
        account: String,
        nonce: String,
        digest: String,
        tag: String,
    ) -> Result<bool, MenoError> {
        Ok(lock(&self.store).delta_echo(&account, &nonce, &digest, &tag)?)
    }
    pub fn sync_ack(
        &self,
        account: String,
        nonce: String,
        digest: String,
        tag: String,
    ) -> Result<(), MenoError> {
        Ok(lock(&self.store).delta_ack(&account, &nonce, &digest, &tag)?)
    }

    pub fn sync_exchange(
        &self,
        account: String,
        incoming: Vec<String>,
    ) -> Result<SyncResult, MenoError> {
        let mut study = lock(&self.study);
        let store = lock(&self.store);
        let (revisions, changed, conflicts) = store.exchange(&account, incoming)?;
        self.after_import(&mut study, &store, changed)?;
        Ok(SyncResult {
            revisions,
            changed,
            conflicts,
        })
    }

    pub fn history_versions(&self) -> Result<Vec<HistoryVersion>, MenoError> {
        Ok(lock(&self.store)
            .versions()?
            .into_iter()
            .map(|v| HistoryVersion {
                hash: v.hash,
                title: v.title,
                events: v.events,
                timestamp: v.timestamp,
                exam: v.exam,
                current: v.current,
                conflict: v.conflict,
                deleted: v.deleted,
            })
            .collect())
    }

    pub fn history_evidence(&self, hash: String) -> Option<HistoryEvidence> {
        let (reviews, recalled, unconfirmed, limited) = lock(&self.store).preview_version(&hash)?;
        Some(HistoryEvidence { reviews, recalled, unconfirmed, limited })
    }

    pub fn recover_history(&self, hash: String) -> Result<i64, MenoError> {
        Ok(lock(&self.store).recover_version(&hash)?)
    }
}
