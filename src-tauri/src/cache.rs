//! Last known numbers on disk, so a restart shows them and keeps a pause the server asked for.
//! Holds no token, e-mail or plan.

use crate::model::{Period, Quota, Snapshot};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use time::{Duration, OffsetDateTime};

const FILE: &str = "usage-cache.json";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Cached {
    pub snapshot: Option<Snapshot>,
    /// End of a rate-limit pause that is still running.
    pub retry_at: Option<OffsetDateTime>,
}

#[derive(Serialize, Deserialize)]
struct QuotaRow {
    key: String,
    utilization: f64,
    resets_at: Option<i64>,
}

#[derive(Serialize, Deserialize)]
struct File {
    fetched_at: Option<i64>,
    quotas: Vec<QuotaRow>,
    retry_at: Option<i64>,
}

fn at(ts: i64) -> Option<OffsetDateTime> {
    OffsetDateTime::from_unix_timestamp(ts).ok()
}

pub fn to_json(c: &Cached) -> String {
    let file = File {
        fetched_at: c.snapshot.as_ref().map(|s| s.fetched_at.unix_timestamp()),
        quotas: c
            .snapshot
            .iter()
            .flat_map(|s| &s.quotas)
            .map(|q| QuotaRow {
                key: q.key.clone(),
                utilization: q.utilization,
                resets_at: q.resets_at.map(|r| r.unix_timestamp()),
            })
            .collect(),
        retry_at: c.retry_at.map(|r| r.unix_timestamp()),
    };
    serde_json::to_string(&file).unwrap_or_default()
}

/// Drops everything that is no longer true at `now`: quotas of a finished window,
/// a pause that is over, and times that only a changed clock can explain.
pub fn from_json(s: &str, now: OffsetDateTime) -> Cached {
    let Ok(file) = serde_json::from_str::<File>(s) else {
        return Cached::default();
    };
    let quotas: Vec<Quota> = file
        .quotas
        .into_iter()
        .filter_map(|q| {
            let resets_at = at(q.resets_at?).filter(|r| *r > now)?;
            Some(Quota {
                period: Period::from_key(&q.key),
                key: q.key,
                utilization: q.utilization,
                resets_at: Some(resets_at),
            })
        })
        .collect();
    let snapshot = file
        .fetched_at
        .and_then(at)
        .filter(|f| *f <= now && !quotas.is_empty())
        .map(|fetched_at| Snapshot { quotas, fetched_at });
    let retry_at = file
        .retry_at
        .and_then(at)
        .filter(|r| *r > now && *r - now <= Duration::hours(24));
    Cached { snapshot, retry_at }
}

/// The cache folder of the system, before Tauri itself is running.
pub fn dir(identifier: &str) -> Option<PathBuf> {
    let var = |k: &str| {
        std::env::var_os(k)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    let base = if cfg!(windows) {
        var("LOCALAPPDATA")
    } else if cfg!(target_os = "macos") {
        var("HOME").map(|h| h.join("Library/Caches"))
    } else {
        var("XDG_CACHE_HOME").or_else(|| var("HOME").map(|h| h.join(".cache")))
    };
    base.map(|b| b.join(identifier))
}

pub fn load(dir: &Path, now: OffsetDateTime) -> Cached {
    std::fs::read_to_string(dir.join(FILE))
        .map(|s| from_json(&s, now))
        .unwrap_or_default()
}

/// Written next to the target and renamed, so a crash never leaves half a file.
pub fn save(dir: &Path, c: &Cached) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!("{FILE}.tmp"));
    std::fs::write(&tmp, to_json(c))?;
    std::fs::rename(&tmp, dir.join(FILE))
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::datetime;

    const NOW: OffsetDateTime = datetime!(2026-11-04 12:00 UTC);

    fn quota(key: &str, utilization: f64, resets_at: OffsetDateTime) -> Quota {
        Quota {
            key: key.into(),
            utilization,
            resets_at: Some(resets_at),
            period: Period::from_key(key),
        }
    }

    fn cached() -> Cached {
        Cached {
            snapshot: Some(Snapshot {
                quotas: vec![
                    quota("five_hour", 42.0, NOW + Duration::hours(2)),
                    quota("seven_day", 18.5, NOW + Duration::days(3)),
                ],
                fetched_at: NOW,
            }),
            retry_at: Some(NOW + Duration::hours(1)),
        }
    }

    #[test]
    fn round_trip() {
        assert_eq!(from_json(&to_json(&cached()), NOW), cached());
    }

    #[test]
    fn finished_windows_and_pauses_are_dropped() {
        let c = from_json(&to_json(&cached()), NOW + Duration::hours(3));
        let quotas = c.snapshot.unwrap().quotas;
        assert_eq!(quotas.len(), 1);
        assert_eq!(quotas[0].key, "seven_day");
        assert_eq!(c.retry_at, None);
        assert_eq!(
            from_json(&to_json(&cached()), NOW + Duration::days(4)),
            Cached::default()
        );
    }

    #[test]
    fn times_after_a_clock_change_are_dropped() {
        let c = from_json(&to_json(&cached()), NOW - Duration::days(2));
        assert_eq!(c, Cached::default());
    }

    #[test]
    fn broken_file_is_ignored() {
        assert_eq!(from_json("{oops", NOW), Cached::default());
        assert_eq!(from_json("", NOW), Cached::default());
    }

    #[test]
    fn save_replaces_and_load_reads() {
        let dir = std::env::temp_dir().join(format!("cut-cache-{}", std::process::id()));
        save(&dir, &Cached::default()).unwrap();
        save(&dir, &cached()).unwrap();
        assert_eq!(load(&dir, NOW), cached());
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(load(&dir, NOW), Cached::default());
    }
}
