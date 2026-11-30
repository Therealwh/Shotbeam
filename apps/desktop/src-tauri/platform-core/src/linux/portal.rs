use std::{
    collections::HashMap,
    fs::OpenOptions,
    io::{BufReader, Cursor, Read},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use futures_util::StreamExt;
use zbus::{
    Connection, DBusError, Proxy,
    proxy::{Builder, CacheProperties},
    zvariant::{OwnedObjectPath, OwnedValue, Value},
};

use crate::{CaptureError, CapturedFrame, native, pixels::portal_png, remaining};

pub(crate) const DESTINATION: &str = "org.freedesktop.portal.Desktop";
pub(crate) const DESKTOP: &str = "/org/freedesktop/portal/desktop";
pub(crate) const REQUEST: &str = "org.freedesktop.portal.Request";
pub(crate) const SESSION: &str = "org.freedesktop.portal.Session";
const CLOSE_TIMEOUT: Duration = Duration::from_millis(250);
const SCREENSHOT: &str = "org.freedesktop.portal.Screenshot";
const MAX_FILE_BYTES: u64 = 160 * 1024 * 1024;

pub(crate) async fn owned_proxy(
    bus: &Connection,
    destination: String,
    path: String,
    interface: &'static str,
) -> zbus::Result<Proxy<'static>> {
    Builder::new(bus)
        .destination(destination)?
        .path(path)?
        .interface(interface)?
        .cache_properties(CacheProperties::No)
        .build()
        .await
}

pub(crate) async fn owner(bus: &Connection) -> zbus::Result<String> {
    let owner = zbus::fdo::DBusProxy::new(bus)
        .await?
        .get_name_owner(DESTINATION.try_into().map_err(zbus::Error::from)?)
        .await?;
    Ok(owner.as_str().to_owned())
}

pub(crate) async fn close_session(session: &Proxy<'static>, pending: Option<&Proxy<'static>>) {
    let _ = tokio::time::timeout(CLOSE_TIMEOUT, async {
        let _ = futures_util::future::join(
            async {
                if let Some(request) = pending {
                    let _ = request.call_noreply("Close", &()).await;
                }
            },
            session.call_noreply("Close", &()),
        )
        .await;
        let _ = session.connection().clone().close().await;
    })
    .await;
}

pub(crate) fn session_handle_matches(handle: &OwnedValue, path: &str) -> bool {
    // Existing portals encode this handle as a string. Accept either wire
    // type, while requiring the path derived from our sender and token.
    let handle = <&str>::try_from(handle).ok().or_else(|| {
        <&zbus::zvariant::ObjectPath<'_>>::try_from(handle)
            .ok()
            .map(|path| path.as_str())
    });
    handle == Some(path)
}

async fn proxy<'a>(bus: &Connection, path: &'a str, interface: &'a str) -> zbus::Result<Proxy<'a>> {
    Builder::new(bus)
        .destination(DESTINATION)?
        .path(path)?
        .interface(interface)?
        .cache_properties(CacheProperties::No)
        .build()
        .await
}

pub(super) async fn probe() -> Result<(), CaptureError> {
    tokio::time::timeout(super::PROBE_TIMEOUT, async {
        let bus = Connection::session()
            .await
            .map_err(|err| native("connect to session D-Bus", err))?;
        let screenshot = proxy(&bus, DESKTOP, SCREENSHOT)
            .await
            .map_err(|err| portal_error("open Screenshot portal", err))?;
        require_interactive_portal(&screenshot).await
    })
    .await
    .map_err(|_| CaptureError::Timeout)?
}

async fn require_interactive_portal(screenshot: &Proxy<'_>) -> Result<(), CaptureError> {
    let version = screenshot
        .get_property::<u32>("version")
        .await
        .map_err(|err| portal_error("probe Screenshot portal", err))?;
    if version < 2 {
        return Err(CaptureError::CaptureUnavailable(
            "Interactive capture requires Screenshot portal version 2 or later",
        ));
    }
    Ok(())
}

pub(super) async fn screenshot(deadline: Instant) -> Result<PathBuf, CaptureError> {
    let (screenshot, request, token) = tokio::time::timeout(remaining(deadline)?, async {
        let bus = Connection::session()
            .await
            .map_err(|err| native("connect to session D-Bus", err))?;
        let sender = bus.unique_name().ok_or(CaptureError::CaptureUnavailable(
            "Session D-Bus did not assign a unique name",
        ))?;
        let sender = sender.as_str().trim_start_matches(':').replace('.', "_");
        let nonce = getrandom::u64()
            .map_err(|err| native("generate Screenshot portal handle token", err))?;
        let token = format!("shotbeam_{nonce:016x}");
        let path = format!("{DESKTOP}/request/{sender}/{token}");
        let screenshot = proxy(&bus, DESKTOP, SCREENSHOT)
            .await
            .map_err(|err| portal_error("open Screenshot portal", err))?;
        // The owned path makes this proxy independent of the setup scope.
        let request: Proxy<'static> = Builder::new(&bus)
            .destination(DESTINATION)
            .and_then(|builder| builder.path(path))
            .and_then(|builder| builder.interface(REQUEST))
            .map_err(|err| portal_error("build Screenshot request", err))?
            .cache_properties(CacheProperties::No)
            .build()
            .await
            .map_err(|err| portal_error("open Screenshot request", err))?;
        Ok::<_, CaptureError>((screenshot, request, token))
    })
    .await
    .map_err(|_| CaptureError::Timeout)??;

    let response = tokio::time::timeout(remaining(deadline)?, async {
        // Subscribe before calling Screenshot, which can respond immediately.
        let mut signals = request
            .receive_signal("Response")
            .await
            .map_err(|err| portal_error("subscribe to Screenshot response", err))?;
        let options = HashMap::from([
            ("handle_token", Value::from(token.as_str())),
            ("interactive", Value::from(true)),
        ]);
        let handle: OwnedObjectPath = screenshot
            .call("Screenshot", &("", options))
            .await
            .map_err(|err| portal_error("request Screenshot", err))?;
        if handle.as_str() != request.path().as_str() {
            // This phase requires token-derived handles. Late subscription on
            // a legacy path can miss the response, so close it and fail clearly.
            let unexpected = proxy(request.connection(), handle.as_str(), REQUEST)
                .await
                .map_err(|err| portal_error("open legacy Screenshot request", err))?;
            close(&unexpected).await;
            return Err(CaptureError::CaptureUnavailable(
                "Screenshot portal returned a legacy request handle",
            ));
        }
        let signal = signals.next().await.ok_or(CaptureError::FrameUnavailable)?;
        let (status, results): (u32, HashMap<String, OwnedValue>) = signal
            .body()
            .deserialize()
            .map_err(|err| native("decode Screenshot response", err))?;
        response_status(status)?;
        let uri = results
            .get("uri")
            .and_then(|value| <&str>::try_from(value).ok())
            .ok_or(CaptureError::FrameUnavailable)?;
        local_path(uri)
    })
    .await;

    match response {
        Ok(result) => result,
        Err(_) => {
            close(&request).await;
            Err(CaptureError::Timeout)
        }
    }
}

async fn close(request: &Proxy<'_>) {
    let _ = tokio::time::timeout(CLOSE_TIMEOUT, request.call_noreply("Close", &())).await;
}

fn portal_error(operation: &'static str, error: zbus::Error) -> CaptureError {
    map_error(
        operation,
        "The desktop Screenshot portal is unavailable",
        error,
    )
}

pub(crate) fn map_error(
    operation: &'static str,
    unavailable: &'static str,
    error: zbus::Error,
) -> CaptureError {
    let name = match &error {
        zbus::Error::MethodError(name, _, _) => Some(name.inner().clone()),
        zbus::Error::FDO(error) => Some(error.name()),
        _ => None,
    };
    if let Some(name) = name {
        match name.as_str() {
            "org.freedesktop.DBus.Error.AccessDenied"
            | "org.freedesktop.DBus.Error.AuthFailed"
            | "org.freedesktop.portal.Error.NotAllowed" => {
                return CaptureError::PermissionDenied { operation };
            }
            "org.freedesktop.portal.Error.Cancelled" => return CaptureError::Cancelled,
            "org.freedesktop.DBus.Error.ServiceUnknown"
            | "org.freedesktop.DBus.Error.UnknownInterface"
            | "org.freedesktop.DBus.Error.UnknownMethod"
            | "org.freedesktop.DBus.Error.UnknownProperty"
            | "org.freedesktop.portal.Error.NotAvailable" => {
                return CaptureError::CaptureUnavailable(unavailable);
            }
            _ => {}
        }
    }
    native(operation, error)
}

fn response_status(status: u32) -> Result<(), CaptureError> {
    match status {
        0 => Ok(()),
        1 => Err(CaptureError::Cancelled),
        // The protocol does not say whether code 2 was permission denial.
        code => Err(native("Screenshot portal response", code)),
    }
}

fn local_path(uri: &str) -> Result<PathBuf, CaptureError> {
    let unsupported =
        || CaptureError::UnsupportedImage("The Screenshot portal must supply a local file URI");
    let url = url::Url::parse(uri).map_err(|_| unsupported())?;
    if url.scheme() != "file"
        || url.host_str().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(unsupported());
    }
    let path = url.to_file_path().map_err(|_| unsupported())?;
    if !path.is_absolute() {
        return Err(unsupported());
    }
    Ok(path)
}

pub(super) fn read_png(path: &Path) -> Result<CapturedFrame, CaptureError> {
    // The portal protocol does not transfer file ownership. Read only and do
    // not unlink or truncate the path; a Documents portal export may back it.
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .map_err(|err| match err.kind() {
            std::io::ErrorKind::PermissionDenied => CaptureError::PermissionDenied {
                operation: "open portal screenshot",
            },
            _ => native("open portal screenshot", err),
        })?;
    let metadata = file
        .metadata()
        .map_err(|err| native("inspect portal screenshot", err))?;
    if !metadata.is_file() {
        return Err(CaptureError::UnsupportedImage(
            "The portal screenshot is not a regular file",
        ));
    }
    if metadata.len() > MAX_FILE_BYTES {
        return Err(CaptureError::FrameTooLarge);
    }
    let mut encoded = crate::pixels::buffer(metadata.len() as usize)?;
    BufReader::new(file)
        .take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut encoded)
        .map_err(|err| native("read portal screenshot", err))?;
    if encoded.len() as u64 > MAX_FILE_BYTES {
        return Err(CaptureError::FrameTooLarge);
    }
    portal_png(Cursor::new(encoded))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_local_file_uris() {
        assert_eq!(
            local_path("file:///tmp/a%20b.png").unwrap(),
            Path::new("/tmp/a b.png")
        );
        for uri in [
            "https://example.org/s.png",
            "file://example.org/s.png",
            "/tmp/s.png",
            "file:///tmp/s.png?x=1",
            "file:///tmp/s.png#part",
        ] {
            assert!(matches!(
                local_path(uri),
                Err(CaptureError::UnsupportedImage(_))
            ));
        }
    }

    #[test]
    fn cancellation_is_distinct_from_generic_failure() {
        assert!(response_status(0).is_ok());
        assert!(matches!(response_status(1), Err(CaptureError::Cancelled)));
        assert!(matches!(
            response_status(2),
            Err(CaptureError::Native { .. })
        ));
    }
}
