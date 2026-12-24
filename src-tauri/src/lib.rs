pub mod alerts;
pub mod api;
pub mod cache;
pub mod credentials;
pub mod history;
pub mod i18n;
pub mod model;
pub mod pace;
pub mod poller;
pub mod popup;
pub mod settings;
pub mod tray;
pub mod tray_icon;
pub mod updater;
pub mod view;

use alerts::FiredSet;
use i18n::Strings;
use model::AppState;
use settings::Settings;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::Mutex;
use std::time::Instant;
use tauri::{AppHandle, Manager, RunEvent};
use tauri_plugin_notification::NotificationExt;

/// State shared between the tray, the poller and the popup.
pub struct Shared {
    pub state: Mutex<AppState>,
    pub settings: Settings,
    pub strings: Strings,
    pub fired: Mutex<FiredSet>,
    pub refresh: tokio::sync::Notify,
    pub history_refresh: tokio::sync::Notify,
    pub popup_open: AtomicBool,
    /// A check or an installation of a new version is running.
    pub updating: AtomicBool,
    /// Last manual refresh, for the 10 s throttle.
    pub last_manual: Mutex<Option<Instant>>,
    /// When the popup was last closed (a tray click right after a blur-close must not reopen it).
    pub popup_closed_at: Mutex<Option<Instant>>,
    /// The positioner plugin knows where the tray icon is.
    pub tray_pos_known: AtomicBool,
    pub dark_panel: bool,
    /// Where the last numbers are kept between runs.
    pub cache_dir: Option<PathBuf>,
}

/// State and already announced thresholds as they were before the last exit.
fn restore(cached: cache::Cached, settings: &Settings) -> (AppState, FiredSet) {
    let mut fired = FiredSet::default();
    if let Some(snap) = &cached.snapshot {
        // Without a previous snapshot this only marks thresholds, it alerts nothing.
        let _ = alerts::evaluate(None, snap, &mut fired, settings, snap.fetched_at);
    }
    let state = AppState {
        snapshot: cached.snapshot,
        last_error: cached
            .retry_at
            .map(|_| model::ApiError::RateLimited { retry_after: None }),
        retry_at: cached.retry_at,
        ..AppState::default()
    };
    (state, fired)
}

/// Shows a system notification titled with the app name.
pub fn notify(app: &AppHandle, body: &str) {
    let title = app.state::<Shared>().strings.t("app_name").to_string();
    let _ = app.notification().builder().title(title).body(body).show();
}

pub fn run() {
    let (settings, settings_err) = settings::load_from(&settings::search_dirs());
    let lang = i18n::resolve_lang(&settings.language, sys_locale::get_locale().as_deref());
    let context = tauri::generate_context!();
    let cache_dir = cache::dir(&context.config().identifier);
    let cached = cache_dir
        .as_deref()
        .map(|d| cache::load(d, time::OffsetDateTime::now_utc()))
        .unwrap_or_default();
    let (state, fired) = restore(cached, &settings);
    let shared = Shared {
        state: Mutex::new(state),
        settings,
        strings: Strings::new(lang),
        fired: Mutex::new(fired),
        refresh: tokio::sync::Notify::new(),
        history_refresh: tokio::sync::Notify::new(),
        popup_open: AtomicBool::new(false),
        updating: AtomicBool::new(false),
        last_manual: Mutex::new(None),
        popup_closed_at: Mutex::new(None),
        tray_pos_known: AtomicBool::new(false),
        dark_panel: tray_icon::panel_is_dark(),
        cache_dir,
    };

    tauri::Builder::default()
        // Must be the first plugin: a second launch just opens the popup of the first.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            popup::show(app)
        }))
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            None,
        ))
        .plugin(tauri_plugin_positioner::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(shared)
        .invoke_handler(tauri::generate_handler![
            popup::get_state,
            popup::get_strings,
            popup::refresh,
            popup::close_popup,
            popup::fit_popup
        ])
        .setup(move |app| {
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);

            let handle = app.handle().clone();
            if let Err(e) = tray::create(&handle) {
                eprintln!("claude-usage-tray: system tray is not available: {e}");
                notify(&handle, &format!("System tray is not available: {e}"));
                std::process::exit(1);
            }
            if let Some(msg) = settings_err {
                let text = view::fill(
                    handle.state::<Shared>().strings.t("err_settings"),
                    &[("msg", &msg)],
                );
                notify(&handle, &text);
            }
            history::spawn(handle.clone());
            updater::spawn(handle.clone());
            poller::spawn(handle);
            Ok(())
        })
        .build(context)
        .expect("error while building tauri application")
        .run(|_app, event| {
            // Closing the popup must not quit the tray app.
            if let RunEvent::ExitRequested {
                code: None, api, ..
            } = event
            {
                api.prevent_exit();
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use model::{ApiError, Period, Quota, Snapshot};
    use time::{macros::datetime, Duration};

    #[test]
    fn restart_keeps_numbers_and_pause_without_repeating_alerts() {
        let now = datetime!(2026-11-04 12:00 UTC);
        let snap = |utilization| Snapshot {
            quotas: vec![Quota {
                key: "five_hour".into(),
                utilization,
                resets_at: Some(now + Duration::hours(2)),
                period: Period::FiveHour,
            }],
            fetched_at: now,
        };
        let s = Settings::default();
        let cached = cache::Cached {
            snapshot: Some(snap(85.0)),
            retry_at: Some(now + Duration::minutes(30)),
        };
        let (state, mut fired) = restore(cached, &s);
        assert!(state.paused(now));
        assert!(matches!(
            state.last_error,
            Some(ApiError::RateLimited { .. })
        ));
        let prev = state.snapshot.as_ref();
        assert!(alerts::evaluate(prev, &snap(86.0), &mut fired, &s, now).is_empty());
        assert_eq!(
            alerts::evaluate(prev, &snap(96.0), &mut fired, &s, now).len(),
            1
        );
    }

    #[test]
    fn first_start_is_empty() {
        let (state, _) = restore(cache::Cached::default(), &Settings::default());
        assert_eq!(state, AppState::default());
    }
}
