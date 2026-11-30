use std::{sync::LazyLock, time::Duration};

use serde::Serialize;
use tauri::{Manager, Url, WebviewWindow, async_runtime::Mutex};
use tauri_plugin_updater::{Update, UpdaterExt};

static INSTALL_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

#[derive(Serialize)]
pub(crate) struct Status {
    enabled: bool,
    version: String,
}

#[derive(Serialize)]
pub(crate) struct Release {
    version: String,
    notes: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Error {
    Disabled,
    Busy,
    #[cfg(windows)]
    Recording,
    CheckFailed,
    ReleaseChanged,
    InstallFailed,
}

fn secure_url(url: &Url) -> bool {
    url.scheme() == "https"
        && url.has_host()
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
}

fn configuration() -> Option<(&'static str, Url)> {
    if tauri::is_dev() || cfg!(debug_assertions) {
        return None;
    }
    let public_key = option_env!("SHOTBEAM_UPDATE_PUBLIC_KEY")?.trim();
    if public_key.is_empty() {
        return None;
    }
    let endpoint = Url::parse(option_env!("SHOTBEAM_UPDATE_ENDPOINT")?.trim()).ok()?;
    secure_url(&endpoint).then_some((public_key, endpoint))
}

pub(crate) fn enabled() -> bool {
    configuration().is_some()
}

#[tauri::command]
pub(crate) fn update_status(window: WebviewWindow) -> Status {
    Status {
        enabled: window.label() == "main" && enabled(),
        version: window.package_info().version.to_string(),
    }
}

async fn find_update(window: &WebviewWindow) -> Result<Option<Update>, Error> {
    if window.label() != "main" {
        return Err(Error::Disabled);
    }
    let (public_key, endpoint) = configuration().ok_or(Error::Disabled)?;
    let update = window
        .updater_builder()
        .endpoints(vec![endpoint])
        .map_err(|_| Error::CheckFailed)?
        .pubkey(public_key)
        .version_comparator(|current, release| release.version > current)
        .configure_client(|client| {
            client
                .https_only(true)
                .tls_danger_accept_invalid_certs(false)
                .tls_danger_accept_invalid_hostnames(false)
        })
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|_| Error::CheckFailed)?
        .check()
        .await
        .map_err(|_| Error::CheckFailed)?;

    if update.as_ref().is_some_and(|update| {
        !secure_url(&update.download_url) || update.signature.trim().is_empty()
    }) {
        return Err(Error::CheckFailed);
    }
    Ok(update)
}

#[tauri::command]
pub(crate) async fn update_check(window: WebviewWindow) -> Result<Option<Release>, Error> {
    Ok(find_update(&window).await?.map(|update| Release {
        version: update.version,
        notes: update.body.map(|notes| notes.chars().take(4_000).collect()),
    }))
}

#[tauri::command]
pub(crate) async fn update_install(window: WebviewWindow, version: String) -> Result<(), Error> {
    if window.label() != "main" || !enabled() {
        return Err(Error::Disabled);
    }
    let _install = INSTALL_LOCK.try_lock().map_err(|_| Error::Busy)?;
    let mut update = find_update(&window)
        .await?
        .filter(|update| update.version == version)
        .ok_or(Error::ReleaseChanged)?;
    #[cfg(windows)]
    let _recording =
        crate::rewind::try_lock_for_update(window.app_handle()).ok_or(Error::Recording)?;

    update.timeout = Some(Duration::from_secs(180));
    update
        .download_and_install(|_, _| {}, || {})
        .await
        .map_err(|_| Error::InstallFailed)?;

    // The Windows updater exits the app and asks the installer to relaunch it.
    #[cfg(not(windows))]
    window.app_handle().request_restart();
    Ok(())
}
