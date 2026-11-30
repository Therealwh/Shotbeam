//! Native client for the Shotbeam self-hosted API v1.
//!
//! Keep one client for the active origin so memory-only sessions remain available.
//! Uploading and sharing are separate, explicit operations.

use std::{fmt, net::SocketAddr, time::Duration};

use reqwest::{Client, Method, RequestBuilder, Response, StatusCode, multipart};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use thiserror::Error;
use tokio::sync::Mutex;
use url::{Host, Url};
use zeroize::Zeroizing;

const MAX_JSON_BYTES: usize = 64 * 1024;
const KEYRING_SERVICE: &str = "shotbeam.cloud.access-token.v1";

#[derive(Debug, Error)]
pub enum CloudError {
    #[error("Enter an HTTPS origin without a path, credentials, query, or fragment.")]
    InvalidOrigin,
    #[error("Could not initialize the cloud HTTP client.")]
    ClientInitialization,
    #[error("The cloud request failed.")]
    Transport,
    #[error("The cloud request timed out.")]
    Timeout,
    #[error("The cloud server attempted an HTTP redirect ({status}).")]
    Redirect { status: u16 },
    #[error("The cloud server returned HTTP {status}.")]
    Api { status: u16, code: Option<String> },
    #[error("The cloud server returned an unexpected response.")]
    InvalidResponse,
    #[error("The server does not advertise the required Shotbeam API v1 capabilities.")]
    IncompatibleCapabilities,
    #[error("Sign in to this cloud server first.")]
    MissingToken,
    #[error("Could not clear the cloud token from the OS credential store.")]
    CredentialStore,
    #[error("Invalid upload idempotency key.")]
    InvalidIdempotencyKey,
    #[error("Invalid cloud resource ID.")]
    InvalidResourceId,
    #[error("Invalid share password.")]
    InvalidSharePassword,
    #[error("Invalid share URL.")]
    InvalidShareUrl,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Capabilities {
    pub api_version: u32,
    pub auth: AuthCapabilities,
    pub uploads: UploadCapabilities,
    pub shares: ShareCapabilities,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthCapabilities {
    pub scheme: String,
    pub registration: bool,
    pub token_ttl_seconds: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UploadCapabilities {
    pub transport: String,
    pub field: String,
    pub idempotency_key_required: bool,
    pub mime_types: Vec<String>,
    pub max_bytes: u64,
    pub max_width: u32,
    pub max_height: u32,
    pub max_pixels: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShareCapabilities {
    pub secret_links: bool,
    pub revocable: bool,
    pub browser_download: bool,
    #[serde(default)]
    pub expiry: bool,
    #[serde(default)]
    pub password_protection: bool,
    #[serde(default)]
    pub comparison: bool,
}

impl Capabilities {
    fn is_compatible(&self) -> bool {
        self.api_version == 1
            && self.auth.scheme == "Bearer"
            && self.auth.registration
            && self.auth.token_ttl_seconds > 0
            && self.uploads.transport == "multipart"
            && self.uploads.field == "file"
            && self.uploads.idempotency_key_required
            && !self.uploads.mime_types.is_empty()
            && self
                .uploads
                .mime_types
                .iter()
                .all(|mime| is_image_type(mime))
            && self.uploads.max_bytes > 0
            && self.uploads.max_width > 0
            && self.uploads.max_height > 0
            && self.uploads.max_pixels > 0
            && self.shares.secret_links
            && self.shares.revocable
            && self.shares.browser_download
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TokenPersistence {
    OsStore,
    MemoryOnly,
}

#[derive(Debug, Clone, Serialize)]
pub struct Session {
    pub expires_at: String,
    pub user: User,
    pub token_persistence: TokenPersistence,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct User {
    pub id: String,
    pub email: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadReceipt {
    pub id: String,
    pub mime_type: String,
    pub size_bytes: u64,
    pub width: u32,
    pub height: u32,
    pub created_at: String,
}

/// The URL fields are bearer secrets. Give them only to the intended recipient.
#[derive(Clone, Serialize)]
pub struct Share {
    pub id: String,
    pub upload_id: String,
    pub url: String,
    pub download_url: String,
    pub expires_at: Option<String>,
    pub password_protected: bool,
}

/// A comparison has one share page and no single-image download URL.
#[derive(Clone, Serialize)]
pub struct ComparisonShare {
    pub id: String,
    pub url: String,
    pub expires_at: Option<String>,
    pub password_protected: bool,
}

#[derive(Default, Serialize)]
pub struct ShareOptions<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub password: Option<&'a str>,
}

#[derive(Serialize)]
struct ShareRequest<'a> {
    upload_id: &'a str,
    #[serde(flatten)]
    options: ShareOptions<'a>,
}

#[derive(Serialize)]
struct ComparisonShareRequest<'a> {
    kind: &'static str,
    left_upload_id: &'a str,
    right_upload_id: &'a str,
    #[serde(flatten)]
    options: ShareOptions<'a>,
}

impl ShareOptions<'_> {
    fn validate(&self) -> Result<(), CloudError> {
        if self.password.is_some_and(|password| {
            !(12..=72).contains(&password.len()) || password.contains(['\0', '\r', '\n'])
        }) {
            return Err(CloudError::InvalidSharePassword);
        }
        Ok(())
    }
}

impl fmt::Debug for Share {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Share")
            .field("id", &self.id)
            .field("upload_id", &self.upload_id)
            .finish_non_exhaustive()
    }
}

#[derive(Serialize)]
struct Credentials<'a> {
    email: &'a str,
    password: &'a str,
}

#[derive(Deserialize)]
struct Access {
    #[serde(deserialize_with = "deserialize_secret")]
    access_token: Zeroizing<String>,
    token_type: String,
    expires_at: String,
    user: User,
}

fn deserialize_secret<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Zeroizing<String>, D::Error> {
    String::deserialize(deserializer).map(Zeroizing::new)
}

#[derive(Deserialize)]
struct ShareResponse {
    id: String,
    upload_id: String,
    token: String,
    url: String,
    download_url: String,
    expires_at: Option<String>,
    #[serde(default)]
    password_protected: bool,
}

#[derive(Deserialize)]
struct ComparisonShareResponse {
    kind: String,
    id: String,
    left_upload_id: String,
    right_upload_id: String,
    token: String,
    url: String,
    expires_at: Option<String>,
    #[serde(default)]
    password_protected: bool,
}

#[derive(Deserialize)]
struct ErrorEnvelope {
    error: ErrorBody,
}

#[derive(Deserialize)]
struct ErrorBody {
    code: String,
}

/// Async native client pinned to one configured origin.
///
/// There is one saved token per HTTPS origin. Share actions and uploads use the
/// current token for this client. The server is authoritative about token expiry.
/// Share URLs contain a secret and should be handled like credentials.
pub struct CloudClient {
    origin: Url,
    http: Client,
    token: Mutex<TokenState>,
}

#[derive(Default)]
struct TokenState {
    value: Option<Zeroizing<String>>,
    suppress_restore: bool,
}

impl CloudClient {
    /// Configure an HTTPS origin, with an optional port and trailing slash.
    pub fn new(origin: &str) -> Result<Self, CloudError> {
        Self::build(origin, false)
    }

    /// Explicitly allow HTTP for loopback testing. HTTP sessions use memory only.
    pub fn new_allow_loopback_http(origin: &str) -> Result<Self, CloudError> {
        Self::build(origin, true)
    }

    fn build(input: &str, allow_loopback_http: bool) -> Result<Self, CloudError> {
        let (_, authority) = input.split_once("://").ok_or(CloudError::InvalidOrigin)?;
        let authority = authority.strip_suffix('/').unwrap_or(authority);
        if authority.is_empty()
            || authority.contains(['/', '\\', '@', '?', '#'])
            || input.chars().any(|c| c.is_whitespace() || c.is_control())
        {
            return Err(CloudError::InvalidOrigin);
        }

        let origin = Url::parse(input).map_err(|_| CloudError::InvalidOrigin)?;
        let host = origin.host().ok_or(CloudError::InvalidOrigin)?;
        let loopback_http = match origin.scheme() {
            "https" => false,
            "http" if allow_loopback_http && is_loopback(host) => true,
            _ => return Err(CloudError::InvalidOrigin),
        };
        let mut builder = Client::builder()
            .https_only(!loopback_http)
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(120));
        if loopback_http {
            builder = builder.no_proxy();
            // Keep cleartext localhost traffic on loopback even if system DNS/hosts is edited.
            if origin.host_str() == Some("localhost") {
                let ipv4 = SocketAddr::from(([127, 0, 0, 1], 0));
                let ipv6 = SocketAddr::from(([0, 0, 0, 0, 0, 0, 0, 1], 0));
                builder = builder.resolve_to_addrs("localhost", &[ipv4, ipv6]);
            }
        }
        let http = builder
            .build()
            .map_err(|_| CloudError::ClientInitialization)?;
        Ok(Self {
            origin,
            http,
            token: Mutex::default(),
        })
    }

    pub async fn probe_capabilities(&self) -> Result<Capabilities, CloudError> {
        let request = self.request(Method::GET, "/api/v1/capabilities");
        let result: Capabilities = send_json(request, &[StatusCode::OK]).await?;
        if !result.is_compatible() {
            return Err(CloudError::IncompatibleCapabilities);
        }
        Ok(result)
    }

    pub async fn register(&self, email: &str, password: &str) -> Result<Session, CloudError> {
        self.authenticate(
            "/api/v1/auth/register",
            StatusCode::CREATED,
            email,
            password,
        )
        .await
    }

    pub async fn login(&self, email: &str, password: &str) -> Result<Session, CloudError> {
        self.authenticate("/api/v1/auth/login", StatusCode::OK, email, password)
            .await
    }

    async fn authenticate(
        &self,
        path: &str,
        status: StatusCode,
        email: &str,
        password: &str,
    ) -> Result<Session, CloudError> {
        let mut state = self.token.lock().await;
        let request = self
            .request(Method::POST, path)
            .json(&Credentials { email, password });
        let access: Access = send_json(request, &[status]).await?;
        if access.token_type != "Bearer"
            || !is_token(&access.access_token)
            || !is_id(&access.user.id)
        {
            return Err(CloudError::InvalidResponse);
        }

        let token_persistence = if let Some(account) = self.keyring_account() {
            let value = access.access_token.clone();
            let persisted = tokio::task::spawn_blocking(move || {
                keyring::Entry::new(KEYRING_SERVICE, &account)?.set_password(value.as_str())
            })
            .await;
            if matches!(persisted, Ok(Ok(()))) {
                TokenPersistence::OsStore
            } else {
                TokenPersistence::MemoryOnly
            }
        } else {
            TokenPersistence::MemoryOnly
        };
        state.value = Some(access.access_token);
        state.suppress_restore = false;
        Ok(Session {
            expires_at: access.expires_at,
            user: access.user,
            token_persistence,
        })
    }

    /// Check for a local token. This does not call the server or verify expiry.
    pub async fn has_token(&self) -> Result<bool, CloudError> {
        let mut state = self.token.lock().await;
        self.restore_token(&mut state).await?;
        Ok(state.value.is_some())
    }

    /// Clear the local token. The API has no access-token revocation endpoint.
    pub async fn clear_token(&self) -> Result<(), CloudError> {
        let mut state = self.token.lock().await;
        state.value = None;
        state.suppress_restore = true;
        if let Some(account) = self.keyring_account() {
            let result = tokio::task::spawn_blocking(move || {
                keyring::Entry::new(KEYRING_SERVICE, &account)?.delete_credential()
            })
            .await;
            match result {
                Ok(Ok(()) | Err(keyring::Error::NoEntry | keyring::Error::NoDefaultStore)) => (),
                _ => return Err(CloudError::CredentialStore),
            }
        }
        Ok(())
    }

    /// Upload existing bytes as a private original. Use the same key and bytes
    /// when retrying the same logical upload. The client does not retry automatically.
    pub async fn upload(
        &self,
        bytes: Vec<u8>,
        idempotency_key: &str,
    ) -> Result<UploadReceipt, CloudError> {
        if !(1..=128).contains(&idempotency_key.len())
            || !idempotency_key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._~-".contains(&b))
        {
            return Err(CloudError::InvalidIdempotencyKey);
        }
        let request = self
            .authorize(self.request(Method::POST, "/api/v1/uploads"))
            .await?;
        let part = multipart::Part::bytes(bytes)
            .file_name("image")
            .mime_str("application/octet-stream")
            .map_err(|_| CloudError::ClientInitialization)?;
        let request = request
            .header("Idempotency-Key", idempotency_key)
            .multipart(multipart::Form::new().part("file", part));
        let result: UploadReceipt =
            send_json(request, &[StatusCode::CREATED, StatusCode::OK]).await?;
        if !is_id(&result.id)
            || !is_image_type(&result.mime_type)
            || result.size_bytes == 0
            || result.width == 0
            || result.height == 0
        {
            return Err(CloudError::InvalidResponse);
        }
        Ok(result)
    }

    /// Mint an unprotected share link for a previously uploaded image.
    pub async fn create_share(&self, upload_id: &str) -> Result<Share, CloudError> {
        self.create_share_with_options(upload_id, ShareOptions::default())
            .await
    }

    /// Mint a share with optional settings advertised by the server.
    /// Verify the settings were applied before returning a usable link.
    pub async fn create_share_with_options(
        &self,
        upload_id: &str,
        options: ShareOptions<'_>,
    ) -> Result<Share, CloudError> {
        if !is_id(upload_id) {
            return Err(CloudError::InvalidResourceId);
        }
        options.validate()?;
        let expected_expiry = options.expires_at;
        let expected_protection = options.password.is_some();
        let request = self
            .authorize(self.request(Method::POST, "/api/v1/shares"))
            .await?
            .json(&ShareRequest { upload_id, options });
        let share: ShareResponse = send_json(request, &[StatusCode::CREATED]).await?;
        if !is_id(&share.id) || share.upload_id != upload_id || !is_token(&share.token) {
            return Err(CloudError::InvalidResponse);
        }
        let path = format!("/s/{}", share.token);
        let download_path = format!("{path}/download");
        if share.url != path
            || share.download_url != download_path
            || share.expires_at.as_deref() != expected_expiry
            || share.password_protected != expected_protection
        {
            return Err(CloudError::InvalidResponse);
        }
        Ok(Share {
            id: share.id,
            upload_id: share.upload_id,
            url: self.endpoint(&path).into(),
            download_url: self.endpoint(&download_path).into(),
            expires_at: share.expires_at,
            password_protected: share.password_protected,
        })
    }

    /// Mint a single share page for two uploads in left-to-right order.
    pub async fn create_comparison_share(
        &self,
        left_upload_id: &str,
        right_upload_id: &str,
        options: ShareOptions<'_>,
    ) -> Result<ComparisonShare, CloudError> {
        if left_upload_id == right_upload_id || !is_id(left_upload_id) || !is_id(right_upload_id) {
            return Err(CloudError::InvalidResourceId);
        }
        options.validate()?;
        let expected_expiry = options.expires_at;
        let expected_protection = options.password.is_some();
        let request = self
            .authorize(self.request(Method::POST, "/api/v1/shares"))
            .await?
            .json(&ComparisonShareRequest {
                kind: "comparison",
                left_upload_id,
                right_upload_id,
                options,
            });
        let share: ComparisonShareResponse = send_json(request, &[StatusCode::CREATED]).await?;
        let path = format!("/s/{}", share.token);
        if share.kind != "comparison"
            || !is_id(&share.id)
            || share.left_upload_id != left_upload_id
            || share.right_upload_id != right_upload_id
            || !is_token(&share.token)
            || share.url != path
            || share.expires_at.as_deref() != expected_expiry
            || share.password_protected != expected_protection
        {
            return Err(CloudError::InvalidResponse);
        }
        Ok(ComparisonShare {
            id: share.id,
            url: self.endpoint(&path).into(),
            expires_at: share.expires_at,
            password_protected: share.password_protected,
        })
    }

    /// Accept only a canonical share-page URL on this client's configured origin.
    pub fn validate_share_url(&self, value: &str) -> Result<(), CloudError> {
        let origin = self.origin.as_str().trim_end_matches('/');
        let token = value
            .strip_prefix(origin)
            .and_then(|rest| rest.strip_prefix("/s/"))
            .ok_or(CloudError::InvalidShareUrl)?;
        if !is_token(token) {
            return Err(CloudError::InvalidShareUrl);
        }
        Ok(())
    }

    /// Revoke via the 32-character management ID returned by `create_share`.
    pub async fn revoke_share(&self, share_id: &str) -> Result<(), CloudError> {
        if !is_id(share_id) {
            return Err(CloudError::InvalidResourceId);
        }
        let path = format!("/api/v1/shares/{share_id}");
        let request = self.authorize(self.request(Method::DELETE, &path)).await?;
        send(request, &[StatusCode::NO_CONTENT]).await?;
        Ok(())
    }

    fn endpoint(&self, path: &str) -> Url {
        let mut endpoint = self.origin.clone();
        endpoint.set_path(path);
        endpoint
    }

    fn request(&self, method: Method, path: &str) -> RequestBuilder {
        self.http
            .request(method, self.endpoint(path))
            .header("Accept", "application/json")
    }

    async fn authorize(&self, request: RequestBuilder) -> Result<RequestBuilder, CloudError> {
        let mut state = self.token.lock().await;
        self.restore_token(&mut state).await?;
        let token = state.value.as_ref().ok_or(CloudError::MissingToken)?;
        Ok(request.bearer_auth(token.as_str()))
    }

    fn keyring_account(&self) -> Option<String> {
        (self.origin.scheme() == "https").then(|| self.origin.origin().ascii_serialization())
    }

    async fn restore_token(&self, state: &mut TokenState) -> Result<(), CloudError> {
        if state.suppress_restore || state.value.is_some() {
            return Ok(());
        }
        let Some(account) = self.keyring_account() else {
            return Ok(());
        };
        let result = tokio::task::spawn_blocking(move || {
            keyring::Entry::new(KEYRING_SERVICE, &account)?
                .get_password()
                .map(Zeroizing::new)
        })
        .await;
        match result {
            Ok(Ok(token)) if is_token(&token) => state.value = Some(token),
            Ok(Ok(_) | Err(keyring::Error::NoEntry | keyring::Error::NoDefaultStore)) => (),
            // A locked or unavailable store must not prevent starting a new session.
            Ok(Err(_)) => (),
            Err(_) => return Err(CloudError::CredentialStore),
        }
        Ok(())
    }
}

fn is_loopback(host: Host<&str>) -> bool {
    match host {
        Host::Domain(name) => name == "localhost",
        Host::Ipv4(addr) => addr.is_loopback(),
        Host::Ipv6(addr) => addr.is_loopback(),
    }
}

fn is_id(value: &str) -> bool {
    value.len() == 32
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn is_token(value: &str) -> bool {
    value.len() == 43
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
}

fn is_image_type(value: &str) -> bool {
    matches!(value, "image/png" | "image/jpeg" | "image/webp")
}

fn transport_error(error: reqwest::Error) -> CloudError {
    if error.is_timeout() {
        CloudError::Timeout
    } else {
        CloudError::Transport
    }
}

async fn send(request: RequestBuilder, expected: &[StatusCode]) -> Result<Response, CloudError> {
    let response = request.send().await.map_err(transport_error)?;
    let status = response.status();
    if expected.contains(&status) {
        return Ok(response);
    }
    if status.is_redirection() {
        return Err(CloudError::Redirect {
            status: status.as_u16(),
        });
    }
    if status.is_success() {
        return Err(CloudError::InvalidResponse);
    }
    let code = read_json::<ErrorEnvelope>(response)
        .await
        .ok()
        .map(|envelope| envelope.error.code)
        .filter(|code| is_api_error_code(code));
    Err(CloudError::Api {
        status: status.as_u16(),
        code,
    })
}

async fn send_json<T: DeserializeOwned>(
    request: RequestBuilder,
    expected: &[StatusCode],
) -> Result<T, CloudError> {
    read_json(send(request, expected).await?).await
}

async fn read_json<T: DeserializeOwned>(mut response: Response) -> Result<T, CloudError> {
    if response
        .content_length()
        .is_some_and(|len| len > MAX_JSON_BYTES as u64)
    {
        return Err(CloudError::InvalidResponse);
    }
    let mut body = Zeroizing::new(Vec::new());
    while let Some(chunk) = response.chunk().await.map_err(transport_error)? {
        if body.len() + chunk.len() > MAX_JSON_BYTES {
            return Err(CloudError::InvalidResponse);
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).map_err(|_| CloudError::InvalidResponse)
}

// A server can return arbitrary error text. Only the OpenAPI's known static
// codes may cross into user-visible errors or logs.
fn is_api_error_code(code: &str) -> bool {
    matches!(
        code,
        "email_in_use"
            | "idempotency_conflict"
            | "image_dimensions_exceeded"
            | "internal_error"
            | "invalid_credentials"
            | "invalid_credentials_input"
            | "invalid_idempotency_key"
            | "invalid_image"
            | "invalid_json"
            | "invalid_multipart"
            | "invalid_share_expiry"
            | "invalid_share_password"
            | "invalid_token"
            | "invalid_upload_id"
            | "method_not_allowed"
            | "not_found"
            | "request_too_large"
            | "unsupported_image_type"
            | "unsupported_media_type"
            | "upload_too_large"
    )
}

#[cfg(test)]
mod tests;
