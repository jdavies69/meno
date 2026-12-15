//! Everything meno does that is not pure and not presentation: storage, the
//! model boundary and its guards, course building, and the session controller.
//! The terminal and the native app are both thin shells over this crate.

pub mod controller;
pub mod course;
pub mod guards;
pub mod ingest;
pub mod llm;
pub mod offline;
pub mod record;
pub mod reports;
pub mod roles;
pub mod store;
pub mod video;

use meno_core::Ts;
use std::path::PathBuf;

pub type Res<T> = Result<T, Box<dyn std::error::Error>>;

/// Wall-clock time in milliseconds since the Unix epoch.
pub fn now() -> Ts {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as Ts)
}

/// Where the database lives when nothing says otherwise.
pub fn default_db_path() -> PathBuf {
    if let Some(p) = std::env::var_os("MENO_DB").filter(|p| !p.is_empty()) {
        return PathBuf::from(p);
    }
    let base = std::env::var_os("XDG_DATA_HOME")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("meno").join("meno.db")
}

pub fn human(ms: i64) -> String {
    let s = ms.max(0) as f64 / 1000.0;
    if s < 90.0 {
        format!("{s:.0} seconds")
    } else if s < 5400.0 {
        format!("{:.0} minutes", s / 60.0)
    } else if s < 129_600.0 {
        format!("{:.1} hours", s / 3600.0)
    } else {
        format!("{:.1} days", s / 86_400.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_read_naturally() {
        assert_eq!(human(45_000), "45 seconds");
        assert_eq!(human(600_000), "10 minutes");
        assert_eq!(human(3 * 3_600_000), "3.0 hours");
        assert_eq!(human(4 * 86_400_000 + 43_200_000), "4.5 days");
    }
}
