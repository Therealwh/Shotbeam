use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
};

use crate::{
    desktop::Desktop,
    publication_history::{ComparisonSource, History, Publication, now_ms, valid_capture_id},
};
use arboard::Clipboard;
use shotbeam_cloud_core::{
    Capabilities, CloudClient, CloudError, Session, ShareOptions, UploadReceipt,
};
use tauri::{AppHandle, Emitter, Manager, async_runtime, ipc::Channel};

type UploadAbort = Box<dyn Fn() + Send>;

#[derive(Default)]
pub(crate) struct Clients {
    origins: Mutex<HashMap<String, Arc<OriginClient>>>,
    uploads: Mutex<HashMap<String, UploadAbort>>,
    history: Mutex<()>,
    // Keep ownership of the copied text available to clipboard clients on Linux.
    clipboard: Mutex<Option<Clipboard>>,
}

struct OriginClient {
    origin: String,
    client: CloudClient,
    // Serialize changes to the authenticated account with operations that use it.
    session: async_runtime::Mutex<OriginSession>,
}

#[derive(Default)]
struct OriginSession {
    account_id: Option<String>,
    links: HashMap<String, PublicationLink>,
    receipts: HashMap<String, HashSet<String>>,
    pending: HashMap<(String, String), Publication>,
}

impl OriginSession {
    fn require_account(&self, expected: &str) -> Result<(), CloudFailure> {
        if self.account_id.as_deref() == Some(expected) {
            Ok(())
        } else {
            Err(CloudFailure::HistorySignInRequired)
        }
    }

    fn set_account(&mut self, account_id: Option<String>) {
        if self.account_id != account_id {
            self.links.clear();
            self.receipts.clear();
            self.account_id = account_id;
        }
    }

    fn request_error(&mut self, error: CloudError) -> CloudFailure {
        let failure = CloudFailure::from(error);
        if matches!(failure, CloudFailure::SignInRequired) {
            self.set_account(None);
        }
        failure
    }
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum CloudFailure {
    InvalidOrigin,
    IncompatibleServer,
    SignInRequired,
    Rejected,
    RequestFailed,
    StorageFailed,
    UploadCancelled,
    InvalidShareExpiry,
    InvalidSharePassword,
    ClipboardFailed,
    HistorySignInRequired,
    HistoryUnavailable,
}

impl From<CloudError> for CloudFailure {
    fn from(error: CloudError) -> Self {
        match error {
            CloudError::InvalidOrigin => Self::InvalidOrigin,
            CloudError::IncompatibleCapabilities => Self::IncompatibleServer,
            CloudError::MissingToken | CloudError::Api { status: 401, .. } => Self::SignInRequired,
            CloudError::Api {
                code: Some(code), ..
            } if code == "invalid_share_expiry" => Self::InvalidShareExpiry,
            CloudError::Api {
                code: Some(code), ..
            } if code == "invalid_share_password" => Self::InvalidSharePassword,
            CloudError::InvalidSharePassword => Self::InvalidSharePassword,
            CloudError::Api { .. } => Self::Rejected,
            _ => Self::RequestFailed,
        }
    }
}

fn canonical_origin(input: &str) -> Result<String, CloudFailure> {
    let input = input.trim();
    let (_, authority) = input.split_once("://").ok_or(CloudFailure::InvalidOrigin)?;
    let authority = authority.strip_suffix('/').unwrap_or(authority);
    if input.len() > 512
        || authority.is_empty()
        || authority.contains(['/', '\\', '@', '?', '#'])
        || input.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(CloudFailure::InvalidOrigin);
    }
    let url = tauri::Url::parse(input).map_err(|_| CloudFailure::InvalidOrigin)?;
    if url.host().is_none() || !matches!(url.scheme(), "https" | "http") {
        return Err(CloudFailure::InvalidOrigin);
    }
    Ok(url.origin().ascii_serialization())
}

fn client(app: &AppHandle, input: &str) -> Result<Arc<OriginClient>, CloudFailure> {
    let origin = canonical_origin(input)?;
    let state = app.state::<Clients>();
    let mut clients = state
        .origins
        .lock()
        .map_err(|_| CloudFailure::RequestFailed)?;
    if let Some(client) = clients.get(&origin) {
        return Ok(client.clone());
    }
    let client = Arc::new(OriginClient {
        client: if cfg!(debug_assertions) {
            CloudClient::new_allow_loopback_http(&origin)?
        } else {
            CloudClient::new(&origin)?
        },
        origin: origin.clone(),
        session: async_runtime::Mutex::default(),
    });
    clients.insert(origin, client.clone());
    Ok(client)
}

async fn with_history<T: Send + 'static>(
    app: AppHandle,
    work: impl FnOnce(&std::path::Path) -> std::io::Result<T> + Send + 'static,
) -> Result<T, CloudFailure> {
    async_runtime::spawn_blocking(move || {
        let path = app
            .path()
            .app_local_data_dir()
            .map_err(|_| CloudFailure::HistoryUnavailable)?
            .join("publication-history.json");
        let state = app.state::<Clients>();
        let _guard = state
            .history
            .lock()
            .map_err(|_| CloudFailure::HistoryUnavailable)?;
        work(&path).map_err(|_| CloudFailure::HistoryUnavailable)
    })
    .await
    .map_err(|_| CloudFailure::HistoryUnavailable)?
}

async fn save_publication(
    app: AppHandle,
    client: &OriginClient,
    session: &mut OriginSession,
    account_id: String,
    row: Publication,
) -> bool {
    let key = (account_id.clone(), row.share_id.clone());
    let origin = client.origin.clone();
    let snapshot = row.clone();
    let saved = with_history(app, move |path| {
        History::save(path, &origin, &account_id, snapshot)
    })
    .await
    .is_ok();
    if saved {
        session.pending.remove(&key);
    } else {
        session.pending.insert(key, row);
    }
    saved
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CloudStatus {
    capabilities: Capabilities,
    signed_in: bool,
    account_id: Option<String>,
}

#[tauri::command]
pub(crate) async fn cloud_probe(
    app: AppHandle,
    origin: String,
) -> Result<CloudStatus, CloudFailure> {
    let client = client(&app, &origin)?;
    let capabilities = client.client.probe_capabilities().await?;
    let session = client.session.lock().await;
    Ok(CloudStatus {
        capabilities,
        signed_in: client.client.has_token().await?,
        account_id: session.account_id.clone(),
    })
}

#[tauri::command]
pub(crate) async fn cloud_sign_in(
    app: AppHandle,
    origin: String,
    email: String,
    password: String,
    register: bool,
) -> Result<Session, CloudFailure> {
    let client = client(&app, &origin)?;
    let mut session = client.session.lock().await;
    client.client.probe_capabilities().await?;
    let result = if register {
        client.client.register(&email, &password).await?
    } else {
        client.client.login(&email, &password).await?
    };
    session.set_account(Some(result.user.id.clone()));
    Ok(result)
}

#[tauri::command]
pub(crate) async fn cloud_sign_out(app: AppHandle, origin: String) -> Result<(), CloudFailure> {
    let client = client(&app, &origin)?;
    let mut session = client.session.lock().await;
    session.set_account(None);
    Ok(client.client.clear_token().await?)
}

#[tauri::command]
pub(crate) async fn cloud_upload(
    app: AppHandle,
    origin: String,
    id: String,
    account_id: Option<String>,
    idempotency_key: String,
    attempt_id: String,
    ready: Channel<()>,
) -> Result<UploadReceipt, CloudFailure> {
    let client = client(&app, &origin)?;
    let state = app.state::<Clients>();
    let worker_app = app.clone();
    let local_id = id.clone();
    let task = {
        let mut uploads = state
            .uploads
            .lock()
            .map_err(|_| CloudFailure::RequestFailed)?;
        if attempt_id.len() != 36 || uploads.contains_key(&attempt_id) {
            return Err(CloudFailure::Rejected);
        }
        let task = async_runtime::spawn(async move {
            let bytes = async_runtime::spawn_blocking(move || {
                worker_app.state::<Desktop>().storage.read_image(&id)
            })
            .await
            .map_err(|_| CloudFailure::StorageFailed)?
            .map_err(|_| CloudFailure::StorageFailed)?;
            let mut session = client.session.lock().await;
            if session.account_id != account_id {
                return Err(CloudFailure::HistorySignInRequired);
            }
            match client.client.upload(bytes, &idempotency_key).await {
                Ok(upload) => {
                    if account_id.is_some() {
                        session
                            .receipts
                            .entry(local_id)
                            .or_default()
                            .insert(upload.id.clone());
                    }
                    Ok(upload)
                }
                Err(error) => Err(session.request_error(error)),
            }
        });
        let abort = task.inner().abort_handle();
        uploads.insert(attempt_id.clone(), Box::new(move || abort.abort()));
        task
    };
    // Enable Cancel only once the abort handle is registered. A dropped webview
    // should not keep requesting work if readiness could not be delivered.
    if ready.send(()).is_err() {
        task.abort();
    }
    let result = task.await;
    state
        .uploads
        .lock()
        .map_err(|_| CloudFailure::RequestFailed)?
        .remove(&attempt_id);
    match result {
        Ok(result) => result,
        Err(tauri::Error::JoinError(error)) if error.is_cancelled() => {
            Err(CloudFailure::UploadCancelled)
        }
        Err(_) => Err(CloudFailure::RequestFailed),
    }
}

#[tauri::command]
pub(crate) fn cloud_cancel_upload(app: AppHandle, attempt_id: String) -> Result<(), CloudFailure> {
    let state = app.state::<Clients>();
    let uploads = state
        .uploads
        .lock()
        .map_err(|_| CloudFailure::RequestFailed)?;
    if let Some(abort) = uploads.get(&attempt_id) {
        // Dropping the HTTP future stops waiting locally. A server that received
        // the original may already have committed it under the idempotency key.
        abort();
    }
    Ok(())
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PublicationEntry {
    publication: Publication,
    link: Option<PublicationLink>,
    saved: bool,
}

#[derive(Clone, serde::Serialize)]
struct PublicationLink {
    url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    download_url: Option<String>,
    password_protected: bool,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PublicationHistory {
    entries: Vec<PublicationEntry>,
    storage_unavailable: bool,
}

#[tauri::command]
pub(crate) async fn local_published_capture_ids(
    app: AppHandle,
) -> Result<Vec<String>, CloudFailure> {
    with_history(app, |path| Ok(History::load(path)?.published_capture_ids())).await
}

#[tauri::command]
pub(crate) async fn cloud_publication_history(
    app: AppHandle,
    origin: String,
    account_id: String,
) -> Result<PublicationHistory, CloudFailure> {
    let client = client(&app, &origin)?;
    let session = client.session.lock().await;
    session.require_account(&account_id)?;
    let scope = client.origin.clone();
    let account = account_id.clone();
    let stored = with_history(app, move |path| {
        Ok(History::load(path)?
            .list(&scope, &account)
            .map(|row| (row.share_id.clone(), row.clone()))
            .collect::<HashMap<_, _>>())
    })
    .await;
    let storage_unavailable = stored.is_err();
    let mut rows = stored.unwrap_or_default();
    for ((owner, id), row) in &session.pending {
        if owner == &account_id {
            rows.insert(id.clone(), row.clone());
        }
    }
    let mut entries: Vec<_> = rows
        .into_values()
        .map(|publication| PublicationEntry {
            link: session.links.get(&publication.share_id).cloned(),
            saved: !session
                .pending
                .contains_key(&(account_id.clone(), publication.share_id.clone())),
            publication,
        })
        .collect();
    entries.sort_by(|a, b| {
        b.publication
            .created_at_ms
            .cmp(&a.publication.created_at_ms)
            .then_with(|| a.publication.share_id.cmp(&b.publication.share_id))
    });
    Ok(PublicationHistory {
        entries,
        storage_unavailable,
    })
}

#[tauri::command]
pub(crate) async fn cloud_share(
    app: AppHandle,
    origin: String,
    account_id: String,
    local_id: String,
    upload_id: String,
    expires_at: Option<String>,
    password: Option<String>,
) -> Result<PublicationEntry, CloudFailure> {
    if !valid_capture_id(&local_id) {
        return Err(CloudFailure::Rejected);
    }
    let client = client(&app, &origin)?;
    let mut session = client.session.lock().await;
    session.require_account(&account_id)?;
    let share = client
        .client
        .create_share_with_options(
            &upload_id,
            ShareOptions {
                expires_at: expires_at.as_deref(),
                password: password.as_deref(),
            },
        )
        .await
        .map_err(|error| session.request_error(error))?;
    let publication = Publication {
        share_id: share.id.clone(),
        upload_id: share.upload_id.clone(),
        local_id,
        comparison_right: None,
        created_at_ms: now_ms(),
        expires_at: share.expires_at,
        revoked_at_ms: None,
    };
    let link = PublicationLink {
        url: share.url,
        download_url: Some(share.download_url),
        password_protected: share.password_protected,
    };
    Ok(record_share(app, &client, &mut session, account_id, publication, link).await)
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ComparisonRequest {
    origin: String,
    account_id: String,
    left_local_id: String,
    right_local_id: String,
    left_upload_id: String,
    right_upload_id: String,
    expires_at: Option<String>,
    password: Option<String>,
}

#[tauri::command]
pub(crate) async fn cloud_share_comparison(
    app: AppHandle,
    request: ComparisonRequest,
) -> Result<PublicationEntry, CloudFailure> {
    let ComparisonRequest {
        origin,
        account_id,
        left_local_id,
        right_local_id,
        left_upload_id,
        right_upload_id,
        expires_at,
        password,
    } = request;
    if left_local_id == right_local_id
        || !valid_capture_id(&left_local_id)
        || !valid_capture_id(&right_local_id)
    {
        return Err(CloudFailure::Rejected);
    }
    let client = client(&app, &origin)?;
    let mut session = client.session.lock().await;
    session.require_account(&account_id)?;
    for (local_id, upload_id) in [
        (&left_local_id, &left_upload_id),
        (&right_local_id, &right_upload_id),
    ] {
        if !session
            .receipts
            .get(local_id)
            .is_some_and(|ids| ids.contains(upload_id))
        {
            return Err(CloudFailure::Rejected);
        }
    }
    let share = client
        .client
        .create_comparison_share(
            &left_upload_id,
            &right_upload_id,
            ShareOptions {
                expires_at: expires_at.as_deref(),
                password: password.as_deref(),
            },
        )
        .await
        .map_err(|error| session.request_error(error))?;
    let publication = Publication {
        share_id: share.id,
        upload_id: left_upload_id,
        local_id: left_local_id,
        comparison_right: Some(ComparisonSource {
            local_id: right_local_id,
            upload_id: right_upload_id,
        }),
        created_at_ms: now_ms(),
        expires_at: share.expires_at,
        revoked_at_ms: None,
    };
    let link = PublicationLink {
        url: share.url,
        download_url: None,
        password_protected: share.password_protected,
    };
    Ok(record_share(app, &client, &mut session, account_id, publication, link).await)
}

async fn record_share(
    app: AppHandle,
    client: &OriginClient,
    session: &mut OriginSession,
    account_id: String,
    publication: Publication,
    link: PublicationLink,
) -> PublicationEntry {
    let saved = save_publication(
        app.clone(),
        client,
        session,
        account_id,
        publication.clone(),
    )
    .await;
    if saved {
        let _ = app.emit_to("main", "publication-history-changed", ());
    }
    session
        .links
        .insert(publication.share_id.clone(), link.clone());
    PublicationEntry {
        publication,
        link: Some(link),
        saved,
    }
}

#[tauri::command]
pub(crate) async fn cloud_copy_share_link(
    app: AppHandle,
    origin: String,
    account_id: String,
    share_id: String,
) -> Result<(), CloudFailure> {
    let client = client(&app, &origin)?;
    let session = client.session.lock().await;
    session.require_account(&account_id)?;
    let url = session
        .links
        .get(&share_id)
        .ok_or(CloudFailure::ClipboardFailed)?
        .url
        .clone();
    client
        .client
        .validate_share_url(&url)
        .map_err(|_| CloudFailure::ClipboardFailed)?;
    async_runtime::spawn_blocking(move || {
        let state = app.state::<Clients>();
        let mut clipboard = state
            .clipboard
            .lock()
            .map_err(|_| CloudFailure::ClipboardFailed)?;
        let clipboard = match clipboard.as_mut() {
            Some(clipboard) => clipboard,
            None => clipboard.insert(Clipboard::new().map_err(|_| CloudFailure::ClipboardFailed)?),
        };
        clipboard
            .set_text(url)
            .map_err(|_| CloudFailure::ClipboardFailed)
    })
    .await
    .map_err(|_| CloudFailure::ClipboardFailed)?
}

#[tauri::command]
pub(crate) async fn cloud_revoke(
    app: AppHandle,
    origin: String,
    account_id: String,
    share_id: String,
) -> Result<PublicationEntry, CloudFailure> {
    let client = client(&app, &origin)?;
    let mut session = client.session.lock().await;
    session.require_account(&account_id)?;
    let mut publication = match session.pending.get(&(account_id.clone(), share_id.clone())) {
        Some(row) => row.clone(),
        None => {
            let scope = client.origin.clone();
            let account = account_id.clone();
            let id = share_id.clone();
            with_history(app.clone(), move |path| {
                Ok(History::load(path)?
                    .list(&scope, &account)
                    .find(|row| row.share_id == id)
                    .cloned())
            })
            .await?
            .ok_or(CloudFailure::Rejected)?
        }
    };
    if publication.revoked_at_ms.is_none() {
        client
            .client
            .revoke_share(&share_id)
            .await
            .map_err(|error| session.request_error(error))?;
        publication.revoked_at_ms = Some(now_ms());
        session.links.remove(&share_id);
    }
    let saved = save_publication(app, &client, &mut session, account_id, publication.clone()).await;
    Ok(PublicationEntry {
        publication,
        link: None,
        saved,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origin_scope_matches_url_canonicalization() {
        let canonical = canonical_origin(" https://SHOTBEAM.example:443/ ").ok();
        assert_eq!(canonical.as_deref(), Some("https://shotbeam.example"));
        assert_ne!(
            canonical_origin("https://shotbeam.example:8443").ok(),
            canonical
        );
        assert!(canonical_origin("https://shotbeam.example/a").is_err());
        assert!(canonical_origin("https://secret@shotbeam.example").is_err());
    }

    #[test]
    fn restored_or_different_account_cannot_access_history() {
        let mut session = OriginSession::default();
        assert!(session.require_account("owner").is_err());
        session.set_account(Some("owner".into()));
        assert!(session.require_account("owner").is_ok());
        assert!(session.require_account("other").is_err());
        session.set_account(None);
        assert!(session.require_account("owner").is_err());
    }
}
