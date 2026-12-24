//! Poll scheduling: pure timing rules (tested) plus the async polling loop.

use crate::model::{ApiError, Snapshot};
use crate::settings::Settings;
use time::{Duration, OffsetDateTime};

const MIN_DELAY: Duration = Duration::seconds(30);
const POPUP_DELAY: Duration = Duration::seconds(60);
const BACKOFF_START: Duration = Duration::seconds(60);
const BACKOFF_MAX: Duration = Duration::seconds(900);
/// The usage endpoint limits requests strictly, so start slower than for other errors.
const RATE_LIMIT_START: Duration = Duration::minutes(5);
const RATE_LIMIT_MAX: Duration = Duration::hours(1);
/// Upper bound for a pause the server asks for.
const RETRY_AFTER_MAX: Duration = Duration::hours(24);
const ACTIVE_WINDOW: Duration = Duration::minutes(15);
const AFTER_RESET: Duration = Duration::seconds(30);

#[derive(Clone, Debug, PartialEq)]
pub struct PollCtx {
    pub now: OffsetDateTime,
    pub last_change: Option<OffsetDateTime>,
    pub next_reset: Option<OffsetDateTime>,
    pub popup_open: bool,
    pub backoff: Option<Duration>,
}

/// How long to wait before the next usage request.
pub fn next_delay(ctx: &PollCtx, s: &Settings) -> Duration {
    let delay = match ctx.backoff {
        Some(b) => b,
        None => {
            let base = if ctx.popup_open {
                POPUP_DELAY
            } else if ctx
                .last_change
                .is_some_and(|c| ctx.now - c <= ACTIVE_WINDOW)
            {
                Duration::seconds(s.poll_active_secs as i64)
            } else {
                Duration::seconds(s.poll_idle_secs as i64)
            };
            match ctx.next_reset {
                Some(r) => base.min(r + AFTER_RESET - ctx.now),
                None => base,
            }
        }
    };
    delay.max(MIN_DELAY)
}

/// Retry delay after an error; `None` means "use the regular schedule".
pub fn next_backoff(prev: Option<Duration>, err: &ApiError) -> Option<Duration> {
    match err {
        ApiError::AuthExpired => Some(BACKOFF_START),
        ApiError::TokenUnreadable => Some(MIN_DELAY),
        ApiError::RateLimited { retry_after } => {
            let own = prev.map_or(RATE_LIMIT_START, |p| {
                (p * 2_i32).clamp(RATE_LIMIT_START, RATE_LIMIT_MAX)
            });
            // The server may answer "retry after 0" and still refuse the next request.
            let asked = i64::try_from(retry_after.unwrap_or(0)).unwrap_or(i64::MAX);
            Some(own.max(Duration::seconds(asked)).min(RETRY_AFTER_MAX))
        }
        ApiError::Server(_) | ApiError::Network(_) => {
            Some(prev.map_or(BACKOFF_START, |p: Duration| {
                (p * 2_i32).clamp(BACKOFF_START, BACKOFF_MAX)
            }))
        }
        ApiError::NoToken | ApiError::Http(_) | ApiError::Malformed => None,
    }
}

/// Earliest reset time still in the future.
pub fn next_reset(snap: &Snapshot, now: OffsetDateTime) -> Option<OffsetDateTime> {
    snap.quotas
        .iter()
        .filter_map(|q| q.resets_at)
        .filter(|r| *r > now)
        .min()
}

/// True when any quota appeared, disappeared or changed utilization.
pub fn utilization_changed(prev: Option<&Snapshot>, next: &Snapshot) -> bool {
    let Some(prev) = prev else { return true };
    let pairs = |s: &Snapshot| {
        s.quotas
            .iter()
            .map(|q| (q.key.clone(), q.utilization))
            .collect::<Vec<_>>()
    };
    pairs(prev) != pairs(next)
}

/// The profile (e-mail, plan) is a second request, so it is only sent right after a
/// successful usage request, and a failure does not repeat it on every poll.
pub fn profile_due(
    usage_ok: bool,
    last_try: Option<OffsetDateTime>,
    have_profile: bool,
    now: OffsetDateTime,
) -> bool {
    let every = if have_profile {
        PROFILE_EVERY
    } else {
        PROFILE_RETRY
    };
    usage_ok && last_try.is_none_or(|t| now - t >= every)
}

// ---------------------------------------------------------------------------
// Async loop (not unit-tested: it only wires the pure functions above to I/O).

const MANUAL_THROTTLE: std::time::Duration = std::time::Duration::from_secs(10);
const PROFILE_EVERY: Duration = Duration::hours(1);
const PROFILE_RETRY: Duration = Duration::minutes(15);
/// Sleep in slices so a wall-clock jump (system sleep/resume) is noticed promptly.
const SLEEP_SLICE: Duration = Duration::seconds(30);

/// Wakes the polling loop now, at most once per 10 s and never during a rate-limit pause.
pub fn request_refresh(app: &tauri::AppHandle) {
    use tauri::Manager;
    let shared = app.state::<crate::Shared>();
    if shared
        .state
        .lock()
        .unwrap()
        .paused(OffsetDateTime::now_utc())
    {
        return;
    }
    let mut last = shared.last_manual.lock().unwrap();
    if last.is_some_and(|t| t.elapsed() < MANUAL_THROTTLE) {
        return;
    }
    *last = Some(std::time::Instant::now());
    shared.refresh.notify_one();
}

pub fn spawn(app: tauri::AppHandle) {
    tauri::async_runtime::spawn(async move {
        let client = crate::api::Client::new();
        let mut backoff = restored_pause(&app);
        let mut profile_at: Option<OffsetDateTime> = None;
        if backoff.is_some() {
            crate::tray::update(&app);
            wait(&app, backoff).await;
        }
        loop {
            let result = client.fetch_usage().await;
            let now = OffsetDateTime::now_utc();
            let have_profile = {
                use tauri::Manager;
                let shared = app.state::<crate::Shared>();
                let st = shared.state.lock().unwrap();
                st.profile.is_some()
            };
            if profile_due(result.is_ok(), profile_at, have_profile, now) {
                profile_at = Some(now);
                if let Some(p) = client.fetch_profile().await {
                    use tauri::Manager;
                    app.state::<crate::Shared>().state.lock().unwrap().profile = Some(p);
                }
            }
            let alerts = apply(&app, result, &mut backoff);
            for alert in &alerts {
                crate::notify(&app, &alert_text(&app, alert));
            }
            crate::tray::update(&app);
            crate::popup::emit_state(&app);
            wait(&app, backoff).await;
        }
    });
}

/// What is left of a rate-limit pause from before a restart.
fn restored_pause(app: &tauri::AppHandle) -> Option<Duration> {
    use tauri::Manager;
    let now = OffsetDateTime::now_utc();
    let shared = app.state::<crate::Shared>();
    let st = shared.state.lock().unwrap();
    if !st.paused(now) {
        return None;
    }
    st.retry_at.map(|r| r - now)
}

/// Stores a fetch result in the shared state and returns the alerts it triggers.
fn apply(
    app: &tauri::AppHandle,
    result: Result<Vec<crate::model::Quota>, ApiError>,
    backoff: &mut Option<Duration>,
) -> Vec<crate::alerts::Alert> {
    use tauri::Manager;
    let shared = app.state::<crate::Shared>();
    let mut st = shared.state.lock().unwrap();
    let now = OffsetDateTime::now_utc();
    let alerts = match result {
        Ok(quotas) => {
            let snap = Snapshot {
                quotas,
                fetched_at: now,
            };
            if utilization_changed(st.snapshot.as_ref(), &snap) {
                st.last_change = Some(now);
            }
            let mut fired = shared.fired.lock().unwrap();
            let alerts = crate::alerts::evaluate(
                st.snapshot.as_ref(),
                &snap,
                &mut fired,
                &shared.settings,
                now,
            );
            st.snapshot = Some(snap);
            st.last_error = None;
            st.retry_at = None;
            *backoff = None;
            alerts
        }
        Err(e) => {
            *backoff = next_backoff(*backoff, &e);
            st.retry_at = backoff.map(|b| now + b);
            st.last_error = Some(e);
            vec![]
        }
    };
    if let Some(dir) = &shared.cache_dir {
        let cached = crate::cache::Cached {
            snapshot: st.snapshot.clone(),
            retry_at: st.retry_at.filter(|_| st.paused(now)),
        };
        if let Err(e) = crate::cache::save(dir, &cached) {
            eprintln!("claude-usage-tray: cannot save the last numbers: {e}");
        }
    }
    alerts
}

fn alert_text(app: &tauri::AppHandle, alert: &crate::alerts::Alert) -> String {
    use crate::alerts::Alert;
    use crate::i18n::{format_duration, quota_name};
    use crate::view::fill;
    use tauri::Manager;
    let shared = app.state::<crate::Shared>();
    let s = &shared.strings;
    match alert {
        Alert::Threshold {
            key,
            utilization,
            resets_at,
            ..
        } => {
            let time = resets_at
                .map(|r| format_duration(r - OffsetDateTime::now_utc(), s.lang()))
                .unwrap_or_else(|| "—".into());
            let percent = format!("{}", utilization.round().clamp(0.0, 100.0));
            fill(
                s.t("alert_threshold"),
                &[
                    ("name", &quota_name(key, s.lang())),
                    ("percent", &percent),
                    ("time", &time),
                ],
            )
        }
        Alert::Reset { key } => fill(s.t("alert_reset"), &[("name", &quota_name(key, s.lang()))]),
    }
}

/// Sleeps until the next scheduled poll, a manual refresh, or a detected wake from sleep.
async fn wait(app: &tauri::AppHandle, backoff: Option<Duration>) {
    use std::sync::atomic::Ordering;
    use tauri::Manager;
    let shared = app.state::<crate::Shared>();
    let ctx = {
        let st = shared.state.lock().unwrap();
        let now = OffsetDateTime::now_utc();
        PollCtx {
            now,
            last_change: st.last_change,
            next_reset: st.snapshot.as_ref().and_then(|s| next_reset(s, now)),
            popup_open: shared.popup_open.load(Ordering::Relaxed),
            backoff,
        }
    };
    let deadline = ctx.now + next_delay(&ctx, &shared.settings);
    loop {
        let remaining = deadline - OffsetDateTime::now_utc();
        if remaining <= Duration::ZERO {
            return;
        }
        let slice = remaining.min(SLEEP_SLICE).unsigned_abs();
        tokio::select! {
            // Keeps "retry in ..." current in an open popup.
            _ = tokio::time::sleep(slice) => crate::popup::emit_state(app),
            _ = shared.refresh.notified() => {
                // The click may be older than the answer that started the pause.
                let paused = shared.state.lock().unwrap().paused(OffsetDateTime::now_utc());
                if !paused {
                    return;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ApiError, Period, Quota, Snapshot};
    use crate::settings::Settings;
    use time::{macros::datetime, Duration, OffsetDateTime};

    const NOW: OffsetDateTime = datetime!(2026-11-04 12:00 UTC);

    fn ctx() -> PollCtx {
        PollCtx {
            now: NOW,
            last_change: None,
            next_reset: None,
            popup_open: false,
            backoff: None,
        }
    }

    fn snap(items: &[(&str, f64, Option<OffsetDateTime>)]) -> Snapshot {
        Snapshot {
            quotas: items
                .iter()
                .map(|(k, u, r)| Quota {
                    key: k.to_string(),
                    utilization: *u,
                    resets_at: *r,
                    period: Period::from_key(k),
                })
                .collect(),
            fetched_at: NOW,
        }
    }

    #[test]
    fn idle_and_active_intervals() {
        let s = Settings::default();
        assert_eq!(next_delay(&ctx(), &s), Duration::seconds(600));
        let recent = PollCtx {
            last_change: Some(NOW - Duration::minutes(5)),
            ..ctx()
        };
        assert_eq!(next_delay(&recent, &s), Duration::seconds(180));
        let old = PollCtx {
            last_change: Some(NOW - Duration::minutes(20)),
            ..ctx()
        };
        assert_eq!(next_delay(&old, &s), Duration::seconds(600));
    }

    #[test]
    fn popup_open_is_one_minute() {
        let c = PollCtx {
            popup_open: true,
            ..ctx()
        };
        assert_eq!(next_delay(&c, &Settings::default()), Duration::seconds(60));
    }

    #[test]
    fn aligns_to_reset() {
        let c = PollCtx {
            next_reset: Some(NOW + Duration::minutes(2)),
            ..ctx()
        };
        assert_eq!(next_delay(&c, &Settings::default()), Duration::seconds(150));
    }

    #[test]
    fn never_below_30s() {
        let s = Settings::default();
        let past = PollCtx {
            next_reset: Some(NOW - Duration::minutes(1)),
            ..ctx()
        };
        assert_eq!(next_delay(&past, &s), Duration::seconds(30));
        let tiny = PollCtx {
            backoff: Some(Duration::seconds(5)),
            ..ctx()
        };
        assert_eq!(next_delay(&tiny, &s), Duration::seconds(30));
        let fast = Settings {
            poll_active_secs: 1,
            poll_idle_secs: 1,
            ..Settings::default()
        };
        assert_eq!(next_delay(&ctx(), &fast), Duration::seconds(30));
    }

    #[test]
    fn backoff_overrides_base() {
        let c = PollCtx {
            backoff: Some(Duration::seconds(240)),
            popup_open: true,
            ..ctx()
        };
        assert_eq!(next_delay(&c, &Settings::default()), Duration::seconds(240));
    }

    #[test]
    fn backoff_doubles_and_caps() {
        let e = ApiError::Network("x".into());
        assert_eq!(next_backoff(None, &e), Some(Duration::seconds(60)));
        assert_eq!(
            next_backoff(Some(Duration::seconds(60)), &e),
            Some(Duration::seconds(120))
        );
        assert_eq!(
            next_backoff(Some(Duration::seconds(600)), &e),
            Some(Duration::seconds(900))
        );
        assert_eq!(
            next_backoff(None, &ApiError::RateLimited { retry_after: None }),
            Some(Duration::minutes(5))
        );
        assert_eq!(
            next_backoff(None, &ApiError::Server(502)),
            Some(Duration::seconds(60))
        );
    }

    #[test]
    fn retry_after_respected() {
        let e = |n| ApiError::RateLimited {
            retry_after: Some(n),
        };
        // A long pause is kept as is, not cut to the cap for other errors.
        assert_eq!(next_backoff(None, &e(3600)), Some(Duration::hours(1)));
        assert_eq!(next_backoff(None, &e(7200)), Some(Duration::hours(2)));
        // Garbage must not stop the app for good.
        assert_eq!(next_backoff(None, &e(u64::MAX)), Some(Duration::hours(24)));
    }

    #[test]
    fn short_retry_after_does_not_cause_a_request_storm() {
        let e = ApiError::RateLimited {
            retry_after: Some(0),
        };
        assert_eq!(next_backoff(None, &e), Some(Duration::minutes(5)));
        assert_eq!(
            next_backoff(Some(Duration::minutes(5)), &e),
            Some(Duration::minutes(10))
        );
        assert_eq!(
            next_backoff(Some(Duration::minutes(50)), &e),
            Some(Duration::hours(1))
        );
    }

    #[test]
    fn profile_follows_a_successful_usage_request() {
        let ago = |m| Some(NOW - Duration::minutes(m));
        assert!(profile_due(true, None, false, NOW));
        assert!(!profile_due(false, None, false, NOW));
        assert!(!profile_due(true, ago(3), false, NOW));
        assert!(profile_due(true, ago(15), false, NOW));
        assert!(!profile_due(true, ago(15), true, NOW));
        assert!(profile_due(true, ago(60), true, NOW));
    }

    #[test]
    fn auth_expired_retries_in_a_minute() {
        assert_eq!(
            next_backoff(Some(Duration::seconds(900)), &ApiError::AuthExpired),
            Some(Duration::seconds(60))
        );
    }

    #[test]
    fn unreadable_token_retries_soon() {
        assert_eq!(
            next_backoff(Some(Duration::seconds(600)), &ApiError::TokenUnreadable),
            Some(Duration::seconds(30))
        );
    }

    #[test]
    fn no_backoff_for_http() {
        assert_eq!(next_backoff(None, &ApiError::Http(404)), None);
        assert_eq!(
            next_backoff(Some(Duration::seconds(120)), &ApiError::NoToken),
            None
        );
        assert_eq!(next_backoff(None, &ApiError::Malformed), None);
    }

    #[test]
    fn next_reset_is_nearest_future() {
        let s = snap(&[
            ("five_hour", 1.0, Some(NOW + Duration::hours(2))),
            ("seven_day", 1.0, Some(NOW + Duration::days(3))),
            ("seven_day_opus", 1.0, Some(NOW - Duration::hours(1))),
            ("x", 1.0, None),
        ]);
        assert_eq!(next_reset(&s, NOW), Some(NOW + Duration::hours(2)));
    }

    #[test]
    fn change_detection() {
        let a = snap(&[("five_hour", 42.0, None)]);
        assert!(utilization_changed(None, &a));
        assert!(!utilization_changed(Some(&a), &a.clone()));
        assert!(utilization_changed(
            Some(&a),
            &snap(&[("five_hour", 43.0, None)])
        ));
        assert!(utilization_changed(
            Some(&a),
            &snap(&[("seven_day", 42.0, None)])
        ));
    }
}
