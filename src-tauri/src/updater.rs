//! Updates from the latest GitHub release. The plugin accepts only files signed with the
//! key whose public half is in `tauri.conf.json`; drafts and pre-releases are never "latest".

use crate::view::fill;
use crate::{notify, Shared};
use std::sync::atomic::Ordering;
use std::time::Duration;
use tauri::{AppHandle, Manager};
use tauri_plugin_updater::UpdaterExt;

const FIRST_CHECK: Duration = Duration::from_secs(60);
const EVERY: Duration = Duration::from_secs(24 * 3600);
const POPUP_POLL: Duration = Duration::from_secs(5);

/// A .deb or .rpm belongs to the package manager, so there the app only tells about
/// a new version. An AppImage, like the Windows and macOS installs, replaces itself.
fn can_install(linux: bool, appimage: bool) -> bool {
    !linux || appimage
}

pub fn spawn(app: AppHandle) {
    // A development build must not replace itself with a release.
    if cfg!(debug_assertions) || !app.state::<Shared>().settings.auto_update {
        return;
    }
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(FIRST_CHECK).await;
        loop {
            // No network is not worth a notification, the next check comes by itself.
            if let Err(e) = guarded(&app, false).await {
                eprintln!("claude-usage-tray: update check failed: {e}");
            }
            tokio::time::sleep(EVERY).await;
        }
    });
}

/// The menu item: also answers when there is nothing new or something went wrong.
pub fn check_now(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if let Err(e) = guarded(&app, true).await {
            tell(&app, "update_failed", "msg", &e.to_string());
        }
    });
}

fn tell(app: &AppHandle, key: &str, name: &str, value: &str) {
    let text = fill(app.state::<Shared>().strings.t(key), &[(name, value)]);
    notify(app, &text);
}

/// Runs one check at a time.
async fn guarded(app: &AppHandle, manual: bool) -> tauri_plugin_updater::Result<()> {
    let shared = app.state::<Shared>();
    if shared.updating.swap(true, Ordering::AcqRel) {
        return Ok(());
    }
    let result = update(app, manual).await;
    shared.updating.store(false, Ordering::Release);
    result
}

async fn update(app: &AppHandle, manual: bool) -> tauri_plugin_updater::Result<()> {
    let Some(update) = app.updater()?.check().await? else {
        if manual {
            let version = app.package_info().version.to_string();
            tell(app, "update_latest", "version", &version);
        }
        return Ok(());
    };
    let appimage = std::env::var_os("APPIMAGE").is_some();
    if !can_install(cfg!(target_os = "linux"), appimage) {
        tell(app, "update_available", "version", &update.version);
        return Ok(());
    }
    // Checks the signature too.
    let bytes = update.download(|_, _| {}, || {}).await?;
    while app.state::<Shared>().popup_open.load(Ordering::Relaxed) {
        tokio::time::sleep(POPUP_POLL).await;
    }
    // On Windows the installer ends this process and starts the new version.
    update.install(bytes)?;
    app.restart();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packages_are_left_to_the_package_manager() {
        assert!(can_install(false, false));
        assert!(can_install(true, true));
        assert!(!can_install(true, false));
    }
}
