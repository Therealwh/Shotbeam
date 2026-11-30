//! Explicit one-shot Wayland capture through the ScreenCast portal and PipeWire.

use std::{
    collections::HashMap,
    future::{Future, pending},
    os::fd::OwnedFd,
    time::{Duration, Instant},
};

#[path = "pipewire_frame.rs"]
mod pipewire_frame;

use futures_util::{
    FutureExt, StreamExt,
    future::{self, Either},
    pin_mut,
};
use zbus::{
    Connection, Proxy,
    proxy::SignalStream,
    zvariant::{OwnedFd as BusFd, OwnedObjectPath, OwnedValue, Type, Value},
};

use crate::{
    CaptureError, CapturedFrame, CursorPolicy,
    linux::{self, portal, run_portal},
    native, remaining,
};
use portal::{DESKTOP, DESTINATION, REQUEST, SESSION, close_session, owned_proxy};

const SCREENCAST: &str = "org.freedesktop.portal.ScreenCast";
const UNAVAILABLE: &str = "The Wayland ScreenCast portal is unavailable";
const MONITOR: u32 = 1;
const WINDOW: u32 = 2;

type Options<'a> = HashMap<&'static str, Value<'a>>;
type Results = HashMap<String, OwnedValue>;

/// Source classes offered in the compositor's chooser. The user picks one source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Monitor,
    Window,
    MonitorOrWindow,
}

impl Source {
    fn mask(self) -> u32 {
        match self {
            Self::Monitor => MONITOR,
            Self::Window => WINDOW,
            Self::MonitorOrWindow => MONITOR | WINDOW,
        }
    }
}

/// Keeps the portal session alive while a consumer uses its restricted remote.
/// Taking the file descriptor does not transfer ownership of the portal session.
#[must_use = "keep the session alive until the PipeWire consumer has stopped"]
pub struct Session {
    remote_fd: Option<OwnedFd>,
    guard: SessionGuard,
    target: StreamTarget,
}

#[derive(Debug, PartialEq, Eq)]
struct StreamTarget {
    node_id: u32,
    serial: Option<u64>,
}

impl Session {
    /// Transfer the FD once to a PipeWire client that connects using this FD.
    pub fn take_remote_fd(&mut self) -> Option<OwnedFd> {
        self.remote_fd.take()
    }

    /// PipeWire node ID from the portal's one selected stream.
    pub fn node_id(&self) -> u32 {
        self.target.node_id
    }

    /// If supplied, prefer this serial as `PW_KEY_TARGET_OBJECT` over the node ID.
    pub fn pipewire_serial(&self) -> Option<u64> {
        self.target.serial
    }

    /// Release the portal session with bounded cleanup. Stop the consumer first.
    pub async fn close(mut self) {
        drop(self.remote_fd.take());
        self.guard.close().await;
    }
}

/// Whether the current desktop session should use Wayland capture paths.
/// This does not probe the portal or request permission.
pub fn is_wayland_session() -> bool {
    linux::is_wayland()
}

/// Capture one frame from a source selected in the Wayland ScreenCast chooser.
/// Call on a blocking worker after an explicit user action. The same timeout
/// covers the chooser and PipeWire acquisition. Cleanup and PNG encoding can
/// extend the call. Portal errors and denial are terminal.
pub fn capture(
    source: Source,
    cursor: CursorPolicy,
    timeout: Duration,
) -> Result<CapturedFrame, CaptureError> {
    let deadline = Instant::now()
        .checked_add(timeout)
        .filter(|_| !timeout.is_zero())
        .ok_or(CaptureError::InvalidTimeout)?;
    let frame = run_portal(async {
        let mut session = open(source, cursor, "", deadline, pending()).await?;
        let result = match session.take_remote_fd() {
            Some(fd) => {
                pipewire_frame::read(fd, session.node_id(), session.pipewire_serial(), deadline)
            }
            None => Err(CaptureError::FrameUnavailable),
        };
        session.close().await;
        result
    })?;
    frame.encode()
}

/// Open a single-source ScreenCast session from an explicit user action. Run
/// on a Tokio runtime with I/O and time enabled and keep it alive through use
/// and close. `parent_window` is a portal window identifier or the empty string.
/// The caller's deadline covers the entire negotiation, including the chooser.
/// Resolving `stop` returns `Cancelled` after bounded cleanup. Explicit denial,
/// cancellation and failure are terminal and do not try another capture path.
pub async fn open(
    source: Source,
    cursor: CursorPolicy,
    parent_window: &str,
    deadline: Instant,
    stop: impl Future<Output = ()> + Send,
) -> Result<Session, CaptureError> {
    if !linux::is_wayland() {
        return Err(CaptureError::CaptureUnavailable(UNAVAILABLE));
    }
    let budget = remaining(deadline)?;
    let mut guard = SessionGuard {
        runtime: tokio::runtime::Handle::current(),
        session: None,
        pending: None,
    };
    let result = tokio::time::timeout(budget, async {
        let negotiation = negotiate(source, cursor, parent_window, &mut guard);
        pin_mut!(stop, negotiation);
        match future::select(stop, negotiation).await {
            Either::Left(_) => Err(CaptureError::Cancelled),
            Either::Right((result, _)) => result,
        }
    })
    .await
    .unwrap_or(Err(CaptureError::Timeout));

    match result {
        Ok((remote_fd, target)) => Ok(Session {
            remote_fd: Some(remote_fd),
            guard,
            target,
        }),
        Err(error) => {
            guard.close().await;
            Err(error)
        }
    }
}

async fn negotiate(
    source: Source,
    cursor: CursorPolicy,
    parent_window: &str,
    guard: &mut SessionGuard,
) -> Result<(OwnedFd, StreamTarget), CaptureError> {
    let bus = Connection::session()
        .await
        .map_err(|err| native("connect to session D-Bus", err))?;
    let sender = bus
        .unique_name()
        .ok_or(CaptureError::CaptureUnavailable(UNAVAILABLE))?
        .as_str()
        .trim_start_matches(':')
        .replace('.', "_");
    let nonce =
        getrandom::u64().map_err(|err| native("generate ScreenCast portal handle token", err))?;
    let token = format!("shotbeam_{nonce:016x}");

    // Start the portal on demand, then pin calls and signal subscriptions to
    // its unique owner. Read capabilities from that same owner.
    let activation = owned_proxy(&bus, DESTINATION.into(), DESKTOP.into(), SCREENCAST)
        .await
        .map_err(|err| bus_error("open ScreenCast portal", err))?;
    version(&activation).await?;
    let owner = portal::owner(&bus)
        .await
        .map_err(|err| bus_error("find ScreenCast portal owner", err))?;
    let desktop = owned_proxy(&bus, owner.clone(), DESKTOP.into(), SCREENCAST)
        .await
        .map_err(|err| bus_error("open ScreenCast portal", err))?;
    let version = version(&desktop).await?;
    let advertised: u32 = desktop
        .get_property("AvailableSourceTypes")
        .await
        .map_err(|err| bus_error("read ScreenCast source types", err))?;
    let types = source.mask() & advertised;
    if types == 0 {
        return Err(CaptureError::UnsupportedSource);
    }
    if let Some(mode) = cursor_mode(cursor) {
        if version < 2 {
            return Err(CaptureError::UnsupportedCursorPolicy);
        }
        let available: u32 = desktop
            .get_property("AvailableCursorModes")
            .await
            .map_err(|err| bus_error("read ScreenCast cursor modes", err))?;
        if available & mode == 0 {
            return Err(CaptureError::UnsupportedCursorPolicy);
        }
    }

    let session = owned_proxy(
        &bus,
        owner,
        format!("{DESKTOP}/session/{sender}/{token}"),
        SESSION,
    )
    .await
    .map_err(|err| bus_error("open ScreenCast session handle", err))?;
    guard.session = Some(session.clone());
    let mut closed = session
        .receive_signal("Closed")
        .await
        .map_err(|err| bus_error("subscribe to ScreenCast session closure", err))?;
    let mut owner_changed = desktop
        .receive_owner_changed()
        .await
        .map_err(|err| bus_error("watch ScreenCast portal owner", err))?;
    let request_prefix = format!("{DESKTOP}/request/{sender}");
    let ended = future::select(closed.next(), owner_changed.next());
    let work = start(
        &desktop,
        &session,
        &request_prefix,
        &token,
        (types, source_options(version, types, cursor)),
        parent_window,
        guard,
    );
    pin_mut!(work);
    let terminated = |reason| {
        CaptureError::CaptureUnavailable(match reason {
            Either::Left(_) => "The compositor closed the ScreenCast session",
            Either::Right(_) => UNAVAILABLE,
        })
    };
    // A declined chooser can send its Response immediately before Closed.
    // Prefer a ready request error, but never hand off a closed session.
    match future::select(work, ended).await {
        Either::Left((Err(error), _)) => Err(error),
        Either::Left((Ok(remote), ended)) => match ended.now_or_never() {
            Some(reason) => Err(terminated(reason)),
            None => Ok(remote),
        },
        Either::Right((reason, _)) => Err(terminated(reason)),
    }
}

async fn version(desktop: &Proxy<'_>) -> Result<u32, CaptureError> {
    let version = desktop
        .get_property::<u32>("version")
        .await
        .map_err(|err| bus_error("probe ScreenCast portal", err))?;
    if version == 0 {
        return Err(CaptureError::CaptureUnavailable(UNAVAILABLE));
    }
    Ok(version)
}

async fn start(
    desktop: &Proxy<'static>,
    session: &Proxy<'static>,
    request_prefix: &str,
    token: &str,
    (types, options): (u32, Options<'static>),
    parent_window: &str,
    guard: &mut SessionGuard,
) -> Result<(OwnedFd, StreamTarget), CaptureError> {
    let path = session.path();
    let create_token = format!("{token}_create");
    let create = Options::from([
        ("handle_token", Value::from(create_token.as_str())),
        ("session_handle_token", Value::from(token)),
    ]);
    let result = request(
        desktop,
        guard,
        request_prefix,
        &create_token,
        "CreateSession",
        async { desktop.call("CreateSession", &create).await },
    )
    .await?;
    if !result
        .get("session_handle")
        .is_some_and(|handle| portal::session_handle_matches(handle, path.as_str()))
    {
        return Err(native("CreateSession", "invalid ScreenCast session handle"));
    }

    let select_token = format!("{token}_select");
    let mut options = options;
    options.insert("handle_token", Value::from(select_token.as_str()));
    request(
        desktop,
        guard,
        request_prefix,
        &select_token,
        "SelectSources",
        async { desktop.call("SelectSources", &(path, options)).await },
    )
    .await?;

    let start_token = format!("{token}_start");
    let options = Options::from([("handle_token", Value::from(start_token.as_str()))]);
    let result = request(
        desktop,
        guard,
        request_prefix,
        &start_token,
        "Start",
        async { desktop.call("Start", &(path, parent_window, options)).await },
    )
    .await?;
    let stream = parse_stream(result, types)?;
    let fd: BusFd = desktop
        .call("OpenPipeWireRemote", &(path, Options::new()))
        .await
        .map_err(|err| bus_error("OpenPipeWireRemote", err))?;
    Ok((fd.into(), stream))
}

async fn request(
    desktop: &Proxy<'static>,
    guard: &mut SessionGuard,
    prefix: &str,
    token: &str,
    operation: &'static str,
    call: impl Future<Output = zbus::Result<OwnedObjectPath>>,
) -> Result<Results, CaptureError> {
    let request = owned_proxy(
        desktop.connection(),
        desktop.destination().to_string(),
        format!("{prefix}/{token}"),
        REQUEST,
    )
    .await
    .map_err(|err| bus_error(operation, err))?;
    // Subscribe before sending the call because the response can arrive first.
    let mut responses: SignalStream<'_> = request
        .receive_signal("Response")
        .await
        .map_err(|err| bus_error(operation, err))?;
    guard.pending = Some(request.clone());
    let handle = call.await.map_err(|err| bus_error(operation, err))?;
    if handle.as_str() != request.path().as_str() {
        return Err(native(operation, "unexpected ScreenCast request handle"));
    }
    let response = responses
        .next()
        .await
        .ok_or(CaptureError::CaptureUnavailable(UNAVAILABLE))?;
    let (status, results): (u32, Results) = response
        .body()
        .deserialize()
        .map_err(|err| bus_error(operation, err))?;
    guard.pending = None;
    match status {
        0 => Ok(results),
        1 => Err(CaptureError::Cancelled),
        // The portal protocol does not distinguish denial from other failures here.
        code => Err(native(
            operation,
            format_args!("ScreenCast portal response {code}"),
        )),
    }
}

struct SessionGuard {
    runtime: tokio::runtime::Handle,
    session: Option<Proxy<'static>>,
    pending: Option<Proxy<'static>>,
}

impl SessionGuard {
    async fn close(&mut self) {
        if let Some(session) = self.session.as_ref() {
            close_session(session, self.pending.as_ref()).await;
            self.session = None;
            self.pending = None;
        }
    }
}

impl Drop for SessionGuard {
    fn drop(&mut self) {
        if let Some(session) = self.session.take() {
            let pending = self.pending.take();
            // Use the original runtime even if the consumer drops the session
            // on a PipeWire thread. Runtime shutdown drops the dedicated bus.
            self.runtime
                .spawn(async move { close_session(&session, pending.as_ref()).await });
        }
    }
}

fn bus_error(operation: &'static str, error: zbus::Error) -> CaptureError {
    portal::map_error(operation, UNAVAILABLE, error)
}

fn cursor_mode(cursor: CursorPolicy) -> Option<u32> {
    match cursor {
        CursorPolicy::SystemDefault => None,
        CursorPolicy::Include => Some(2), // Embedded in frames.
        CursorPolicy::Exclude => Some(1), // Hidden.
    }
}

fn source_options(version: u32, types: u32, cursor: CursorPolicy) -> Options<'static> {
    let mut options = Options::from([
        ("types", Value::from(types)),
        ("multiple", Value::from(false)),
    ]);
    // Older versions have no persistence option and always create a transient session.
    if version >= 4 {
        options.insert("persist_mode", Value::from(0_u32));
    }
    if let Some(mode) = cursor_mode(cursor) {
        options.insert("cursor_mode", Value::from(mode));
    }
    options
}

type Stream = (u32, Results);

fn parse_stream(mut result: Results, requested_types: u32) -> Result<StreamTarget, CaptureError> {
    let invalid = || native("Start", "invalid ScreenCast stream response");
    let value = result
        .remove("streams")
        .ok_or(CaptureError::FrameUnavailable)?;
    if value.value_signature() != Vec::<Stream>::SIGNATURE {
        return Err(invalid());
    }
    let mut streams = Vec::<Stream>::try_from(value).map_err(|_| invalid())?;
    if streams.len() != 1 {
        return Err(invalid());
    }
    let (node_id, properties) = streams.pop().ok_or_else(invalid)?;
    // PW_ID_CORE is 0 and PW_ID_ANY is u32::MAX. Neither names a source node.
    if node_id == 0 || node_id == u32::MAX {
        return Err(invalid());
    }
    if let Some(value) = properties.get("source_type") {
        let source_type = u32::try_from(value).map_err(|_| invalid())?;
        if !matches!(source_type, MONITOR | WINDOW) || source_type & requested_types == 0 {
            return Err(invalid());
        }
    }
    let serial = properties
        .get("pipewire-serial")
        .map(u64::try_from)
        .transpose()
        .map_err(|_| invalid())?;
    Ok(StreamTarget { node_id, serial })
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::zvariant::{OwnedValue, Value};

    #[test]
    fn requests_one_source_with_no_restore_and_disables_persistence_where_supported() {
        for version in [1, 3, 4, 6] {
            let options = source_options(version, 3, CursorPolicy::SystemDefault);
            assert_eq!(options.get("types"), Some(&Value::from(3_u32)));
            assert_eq!(options.get("multiple"), Some(&Value::from(false)));
            assert_eq!(
                options.get("persist_mode"),
                (version >= 4).then_some(&Value::from(0_u32))
            );
            assert!(!options.contains_key("restore_token"));
            assert!(!options.contains_key("cursor_mode"));
        }
    }

    #[test]
    fn accepts_one_typed_stream_and_preserves_the_optional_target_serial() {
        let result = |properties| streams(Value::from(vec![(42_u32, properties)]));
        assert_eq!(
            parse_stream(result(Results::new()), 1).unwrap(),
            StreamTarget {
                node_id: 42,
                serial: None
            },
        );
        let properties = Results::from([
            ("source_type".into(), OwnedValue::from(2_u32)),
            ("pipewire-serial".into(), OwnedValue::from(9_001_u64)),
        ]);
        assert_eq!(
            parse_stream(result(properties), 3).unwrap(),
            StreamTarget {
                node_id: 42,
                serial: Some(9_001)
            },
        );
    }

    #[test]
    fn rejects_missing_malformed_multiple_and_unrequested_streams() {
        let one = |node, properties| streams(Value::from(vec![(node, properties)]));
        for result in [
            Results::new(),
            streams(Value::from(vec![42_u32])),
            streams(Value::from(Vec::<(u32, Results)>::new())),
            streams(Value::from(vec![
                (42_u32, Results::new()),
                (43, Results::new()),
            ])),
            one(u32::MAX, Results::new()),
            one(42, Results::from([("source_type".into(), 2_u32.into())])),
            one(42, Results::from([("source_type".into(), 1_u64.into())])),
            one(
                42,
                Results::from([("pipewire-serial".into(), 17_u32.into())]),
            ),
        ] {
            assert!(parse_stream(result, 1).is_err());
        }
    }

    fn streams(value: Value<'_>) -> Results {
        Results::from([("streams".into(), OwnedValue::try_from(value).unwrap())])
    }
}
