//! Keep sync serialized with study. Invalidate prefetched state only after commit.
use super::*;

#[derive(uniffi::Record)]
pub struct SyncResult {
    pub revisions: Vec<String>,
    pub changed: bool,
    pub conflicts: u32,
}

#[derive(uniffi::Record)]
pub struct HistoryVersion {
    pub hash: String,
    pub title: String,
    pub events: u64,
    pub timestamp: i64,
}

#[uniffi::export]
impl Engine {
    pub fn sync_exchange(
        &self,
        account: String,
        incoming: Vec<String>,
    ) -> Result<SyncResult, MenoError> {
        let mut study = lock(&self.study);
        let store = lock(&self.store);
        let (revisions, changed, conflicts) = store.exchange(&account, incoming)?;
        if changed {
            *study = None;
            self.shelf.clear();
            let mut active = lock(&self.active);
            if !active.is_some_and(|id| store.is_archived(id).ok() == Some(false)) {
                *active = store.latest_course()?;
            }
        }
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
            .map(|(hash, title, events, timestamp)| HistoryVersion {
                hash,
                title,
                events,
                timestamp,
            })
            .collect())
    }

    pub fn recover_history(&self, hash: String) -> Result<i64, MenoError> {
        Ok(lock(&self.store).recover_version(&hash)?)
    }
}
