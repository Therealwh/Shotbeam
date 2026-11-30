//! One compositor-managed shortcut on a dedicated, process-owned portal session.

use std::{collections::HashMap, fmt, future::Future, time::Duration};

use futures_util::{StreamExt, future, pin_mut};
use zbus::{
    Connection, Message, Proxy,
    zvariant::{OwnedObjectPath, OwnedValue, Structure, Value},
};

use crate::linux::portal::{
    DESKTOP, DESTINATION, REQUEST, SESSION, close_session, owned_proxy as proxy, owner,
    session_handle_matches,
};

const GLOBAL_SHORTCUTS: &str = "org.freedesktop.portal.GlobalShortcuts";
const CAPTURE_ID: &str = "capture";
const SETUP_TIMEOUT: Duration = Duration::from_secs(3);
const BIND_TIMEOUT: Duration = Duration::from_secs(60);

type Options<'a> = HashMap<&'static str, Value<'a>>;
type Results = HashMap<String, OwnedValue>;

#[derive(Debug)]
pub enum Error {
    Unavailable,
    Cancelled,
    TimedOut,
    NotBound,
    Bus(zbus::Error),
}

impl From<zbus::Error> for Error {
    fn from(error: zbus::Error) -> Self {
        Self::Bus(error)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable => f.write_str("The Wayland GlobalShortcuts portal is unavailable"),
            Self::Cancelled => f.write_str("The shortcut request was cancelled"),
            Self::TimedOut => f.write_str("The shortcut request timed out"),
            Self::NotBound => f.write_str("The compositor did not assign a capture shortcut"),
            Self::Bus(error) => write!(f, "GlobalShortcuts portal: {error}"),
        }
    }
}

impl std::error::Error for Error {}

/// Session detection only. Does not contact the portal or request permission.
pub fn is_wayland() -> bool {
    crate::linux::is_wayland()
}

/// Call only from an explicit user action. The compositor chooses the trigger.
/// `on_bound` runs once after the compositor confirms the binding. `on_capture`
/// runs only for a matched activation and must return without doing capture I/O.
/// Finishing `stop` requests bounded cleanup, including during the bind dialog.
pub async fn run(
    description: &str,
    stop: impl Future<Output = ()> + Send,
    on_bound: impl FnOnce() + Send,
    on_capture: impl FnMut() + Send,
) -> Result<(), Error> {
    if !is_wayland() {
        return Err(Error::Unavailable);
    }
    pin_mut!(stop);
    let prepare = timed(SETUP_TIMEOUT, Portal::connect());
    pin_mut!(prepare);
    let (portal, stop) = match future::select(stop, prepare).await {
        future::Either::Left(_) => return Ok(()),
        future::Either::Right((portal, stop)) => (portal?, stop),
    };

    let mut pending = None;
    let result = {
        let listen = portal.listen(description, &mut pending, on_bound, on_capture);
        pin_mut!(listen);
        match future::select(stop, listen).await {
            future::Either::Left(_) => Ok(()),
            future::Either::Right((result, _)) => result,
        }
    };
    // Request.Close dismisses a pending portal interaction. Session.Close
    // releases the binding. Disconnect the dedicated bus as a final fallback.
    close_session(&portal.session, pending).await;
    result
}

struct Portal {
    desktop: Proxy<'static>,
    session: Proxy<'static>,
    create: Proxy<'static>,
    bind: Proxy<'static>,
    token: String,
}

impl Portal {
    async fn connect() -> Result<Self, Error> {
        let bus = Connection::session().await?;
        let sender = bus
            .unique_name()
            .ok_or(Error::Unavailable)?
            .as_str()
            .trim_start_matches(':')
            .replace('.', "_");
        let nonce = getrandom::u64().map_err(|_| Error::Unavailable)?;
        let token = format!("shotbeam_{nonce:016x}");
        // The version read can start the portal on demand. Pin subsequent calls
        // and subscriptions to its unique sender so a restart cannot reuse this session.
        let desktop = proxy(&bus, DESTINATION.into(), DESKTOP.into(), GLOBAL_SHORTCUTS).await?;
        if desktop.get_property::<u32>("version").await? < 1 {
            return Err(Error::Unavailable);
        }
        let owner = owner(&bus).await?;
        Ok(Self {
            desktop: proxy(&bus, owner.clone(), DESKTOP.into(), GLOBAL_SHORTCUTS).await?,
            session: proxy(
                &bus,
                owner.clone(),
                format!("{DESKTOP}/session/{sender}/{token}"),
                SESSION,
            )
            .await?,
            create: proxy(
                &bus,
                owner.clone(),
                format!("{DESKTOP}/request/{sender}/{token}_create"),
                REQUEST,
            )
            .await?,
            bind: proxy(
                &bus,
                owner,
                format!("{DESKTOP}/request/{sender}/{token}_bind"),
                REQUEST,
            )
            .await?,
            token,
        })
    }

    async fn listen<'a>(
        &'a self,
        description: &str,
        pending: &mut Option<&'a Proxy<'static>>,
        on_bound: impl FnOnce(),
        mut on_capture: impl FnMut(),
    ) -> Result<(), Error> {
        let (mut closed, mut owner) = timed(SETUP_TIMEOUT, async {
            Ok((
                self.session.receive_signal("Closed").await?,
                self.desktop.receive_owner_changed().await?,
            ))
        })
        .await?;
        let ended = future::select(closed.next(), owner.next());
        let work = async {
            self.bind(description, pending).await?;
            let mut activated = timed(SETUP_TIMEOUT, async {
                Ok(self.desktop.receive_signal("Activated").await?)
            })
            .await?;
            on_bound();
            while let Some(message) = activated.next().await {
                if is_capture_activation(
                    &message,
                    self.desktop.destination().as_str(),
                    self.session.path().as_str(),
                ) {
                    on_capture();
                }
            }
            Err(Error::Unavailable)
        };
        pin_mut!(work);
        match future::select(ended, work).await {
            future::Either::Left(_) => Err(Error::Unavailable),
            future::Either::Right((result, _)) => result,
        }
    }

    async fn bind<'a>(
        &'a self,
        description: &str,
        pending: &mut Option<&'a Proxy<'static>>,
    ) -> Result<(), Error> {
        let create_token = format!("{}_create", self.token);
        let options = Options::from([
            ("handle_token", Value::from(create_token.as_str())),
            ("session_handle_token", Value::from(self.token.as_str())),
        ]);
        *pending = Some(&self.create);
        let result = timed(SETUP_TIMEOUT, async {
            let mut responses = self.create.receive_signal("Response").await?;
            let handle = self.desktop.call("CreateSession", &options).await?;
            check_request_handle(handle, &self.create)?;
            response(responses.next().await)
        })
        .await?;
        *pending = None;
        let handle = result.get("session_handle").ok_or(Error::Unavailable)?;
        if !session_handle_matches(handle, self.session.path().as_str()) {
            return Err(Error::Unavailable);
        }

        let bind_token = format!("{}_bind", self.token);
        let options = Options::from([("handle_token", Value::from(bind_token.as_str()))]);
        let shortcuts = [(
            CAPTURE_ID,
            Options::from([("description", Value::from(description))]),
        )];
        *pending = Some(&self.bind);
        let result = timed(BIND_TIMEOUT, async {
            let mut responses = self.bind.receive_signal("Response").await?;
            // The empty parent identifier is supported by the portal protocol.
            let handle = self
                .desktop
                .call(
                    "BindShortcuts",
                    &(self.session.path(), shortcuts.as_slice(), "", options),
                )
                .await?;
            check_request_handle(handle, &self.bind)?;
            response(responses.next().await)
        })
        .await?;
        *pending = None;
        if !has_capture_binding(result) {
            return Err(Error::NotBound);
        }
        Ok(())
    }
}

fn has_capture_binding(mut result: Results) -> bool {
    result
        .remove("shortcuts")
        .and_then(|value| Vec::<Structure<'_>>::try_from(value).ok())
        .is_some_and(|shortcuts| {
            shortcuts.iter().any(|shortcut| {
                matches!(shortcut.fields(), [Value::Str(id), Value::Dict(_)] if id.as_str() == CAPTURE_ID)
            })
        })
}

async fn timed<T>(
    timeout: Duration,
    task: impl Future<Output = Result<T, Error>>,
) -> Result<T, Error> {
    tokio::time::timeout(timeout, task)
        .await
        .map_err(|_| Error::TimedOut)?
}

fn check_request_handle(handle: OwnedObjectPath, request: &Proxy<'_>) -> Result<(), Error> {
    if handle.as_str() != request.path().as_str() {
        return Err(Error::Unavailable);
    }
    Ok(())
}

fn response(message: Option<Message>) -> Result<Results, Error> {
    let (status, result): (u32, Results) =
        message.ok_or(Error::Unavailable)?.body().deserialize()?;
    match status {
        0 => Ok(result),
        1 => Err(Error::Cancelled),
        _ => Err(Error::Unavailable),
    }
}

fn is_capture_activation(message: &Message, owner: &str, session: &str) -> bool {
    let header = message.header();
    header.message_type() == zbus::message::Type::Signal
        && header
            .sender()
            .is_some_and(|sender| sender.as_str() == owner)
        && header.path().is_some_and(|path| path.as_str() == DESKTOP)
        && header
            .interface()
            .is_some_and(|interface| interface.as_str() == GLOBAL_SHORTCUTS)
        && header
            .member()
            .is_some_and(|member| member.as_str() == "Activated")
        && message
            .body()
            .deserialize::<(OwnedObjectPath, String, u64, Results)>()
            .is_ok_and(|(path, id, _, _)| path.as_str() == session && id == CAPTURE_ID)
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::zvariant::ObjectPath;

    const OWNER: &str = ":1.5";
    const OWNED_SESSION: &str = "/org/freedesktop/portal/desktop/session/1_32/shotbeam_01";

    #[test]
    fn activation_requires_the_portal_sender_path_interface_member_and_owned_capture_id() {
        let signal = |owner, path, interface, member, session, id| {
            Message::signal(path, interface, member)
                .unwrap()
                .sender(owner)
                .unwrap()
                .build(&(
                    ObjectPath::try_from(session).unwrap(),
                    id,
                    1_u64,
                    Results::new(),
                ))
                .unwrap()
        };
        for (owner, path, interface, member, session, id, expected) in [
            (
                OWNER,
                DESKTOP,
                GLOBAL_SHORTCUTS,
                "Activated",
                OWNED_SESSION,
                CAPTURE_ID,
                true,
            ),
            (
                ":1.6",
                DESKTOP,
                GLOBAL_SHORTCUTS,
                "Activated",
                OWNED_SESSION,
                CAPTURE_ID,
                false,
            ),
            (
                OWNER,
                "/other",
                GLOBAL_SHORTCUTS,
                "Activated",
                OWNED_SESSION,
                CAPTURE_ID,
                false,
            ),
            (
                OWNER,
                DESKTOP,
                SESSION,
                "Activated",
                OWNED_SESSION,
                CAPTURE_ID,
                false,
            ),
            (
                OWNER,
                DESKTOP,
                GLOBAL_SHORTCUTS,
                "Deactivated",
                OWNED_SESSION,
                CAPTURE_ID,
                false,
            ),
            (
                OWNER,
                DESKTOP,
                GLOBAL_SHORTCUTS,
                "Activated",
                "/other",
                CAPTURE_ID,
                false,
            ),
            (
                OWNER,
                DESKTOP,
                GLOBAL_SHORTCUTS,
                "Activated",
                OWNED_SESSION,
                "other",
                false,
            ),
        ] {
            let message = signal(owner, path, interface, member, session, id);
            assert_eq!(
                is_capture_activation(&message, OWNER, OWNED_SESSION),
                expected
            );
        }
        let malformed = Message::signal(DESKTOP, GLOBAL_SHORTCUTS, "Activated")
            .unwrap()
            .sender(OWNER)
            .unwrap()
            .build(&(OWNED_SESSION, CAPTURE_ID))
            .unwrap();
        assert!(!is_capture_activation(&malformed, OWNER, OWNED_SESSION));
    }

    #[test]
    fn binding_requires_the_capture_id_in_the_compositor_response() {
        let shortcuts = |ids: &[&str]| {
            let entries: Vec<_> = ids.iter().map(|id| (*id, Options::new())).collect();
            Results::from([(
                "shortcuts".into(),
                OwnedValue::try_from(Value::from(entries)).unwrap(),
            )])
        };
        assert!(has_capture_binding(shortcuts(&[CAPTURE_ID])));
        assert!(!has_capture_binding(shortcuts(&["other"])));
        assert!(!has_capture_binding(shortcuts(&[])));
        assert!(!has_capture_binding(Results::new()));
    }

    #[test]
    fn portal_response_distinguishes_user_cancellation() {
        let message = |code: u32| {
            Message::signal(DESKTOP, REQUEST, "Response")
                .unwrap()
                .build(&(code, Results::new()))
                .unwrap()
        };
        assert!(response(Some(message(0))).is_ok());
        assert!(matches!(response(Some(message(1))), Err(Error::Cancelled)));
        assert!(matches!(
            response(Some(message(2))),
            Err(Error::Unavailable)
        ));
    }

    #[test]
    fn listener_future_is_send() {
        fn requires_send<T: Send>(_: T) {}
        requires_send(run("Shotbeam", future::pending(), || {}, || {}));
    }
}
