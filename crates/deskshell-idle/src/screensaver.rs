//! The `org.freedesktop.ScreenSaver` server on the session bus.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tokio::sync::{mpsc, oneshot};
use tracing::{debug, info, warn};
use zbus::export::futures_core::Stream;
use zbus::fdo::{self, DBusProxy, RequestNameFlags, RequestNameReply};
use zbus::message::Header;
use zbus::names::{OwnedUniqueName, UniqueName};
use zbus::object_server::SignalEmitter;
use zbus::{Connection, interface};

pub const NAME: &str = "org.freedesktop.ScreenSaver";
pub const PATHS: [&str; 2] = ["/org/freedesktop/ScreenSaver", "/ScreenSaver"];
pub const PER_CLIENT: usize = 64;
pub const TOTAL: usize = 1024;
const LOG_CHARS: usize = 64;
const CHECK_LIMIT: Duration = Duration::from_secs(2);

#[derive(Debug)]
pub enum Input {
    Inhibit {
        sender: OwnedUniqueName,
        app: String,
        reason: String,
        reply: oneshot::Sender<fdo::Result<u32>>,
    },
    UnInhibit {
        sender: OwnedUniqueName,
        cookie: u32,
        done: oneshot::Sender<()>,
    },
    Gone(OwnedUniqueName),
    Checked {
        sender: OwnedUniqueName,
        present: bool,
    },
    /// The NameOwnerChanged stream ended, so the session bus is gone.
    Lost,
}

/// `spawn = false` keeps calls in the order they arrive.
struct Server {
    inputs: mpsc::UnboundedSender<Input>,
    active: Arc<AtomicBool>,
}

fn stopped<T>(_: T) -> fdo::Error {
    fdo::Error::Failed(String::from("the idle service stopped"))
}

fn sender(header: &Header<'_>) -> fdo::Result<OwnedUniqueName> {
    header
        .sender()
        .map(|sender| sender.to_owned().into())
        .ok_or_else(|| fdo::Error::Failed(String::from("the call has no sender")))
}

#[interface(name = "org.freedesktop.ScreenSaver", spawn = false)]
impl Server {
    async fn inhibit(
        &self,
        #[zbus(header)] header: Header<'_>,
        application_name: String,
        reason_for_inhibit: String,
    ) -> fdo::Result<u32> {
        let sender = sender(&header)?;
        let (reply, answer) = oneshot::channel();
        self.inputs
            .send(Input::Inhibit {
                sender,
                app: application_name,
                reason: reason_for_inhibit,
                reply,
            })
            .map_err(stopped)?;
        answer.await.map_err(stopped)?
    }

    #[zbus(name = "UnInhibit")]
    async fn un_inhibit(&self, #[zbus(header)] header: Header<'_>, cookie: u32) -> fdo::Result<()> {
        let sender = sender(&header)?;
        let (done, finished) = oneshot::channel();
        self.inputs
            .send(Input::UnInhibit { sender, cookie, done })
            .map_err(stopped)?;
        finished.await.map_err(stopped)
    }

    fn get_active(&self) -> bool {
        self.active.load(Ordering::Relaxed)
    }

    #[zbus(signal)]
    async fn active_changed(emitter: &SignalEmitter<'_>, new_value: bool) -> zbus::Result<()>;
}

#[derive(Debug)]
struct Cookie {
    id: u32,
    owner: OwnedUniqueName,
    app: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    PerClient,
    Total,
    Exhausted,
}

#[derive(Debug, Default)]
pub struct Cookies {
    last: u32,
    held: Vec<Cookie>,
}

impl Cookies {
    pub fn len(&self) -> usize {
        self.held.len()
    }

    pub fn is_empty(&self) -> bool {
        self.held.is_empty()
    }

    fn refusal(&self, owner: &UniqueName<'_>) -> Option<Refused> {
        if self.held.len() >= TOTAL {
            return Some(Refused::Total);
        }
        if self
            .held
            .iter()
            .filter(|cookie| cookie.owner == *owner)
            .count()
            >= PER_CLIENT
        {
            return Some(Refused::PerClient);
        }
        (self.last == u32::MAX).then_some(Refused::Exhausted)
    }

    /// Cookies start at 1 and are never 0 or reused.
    fn add(&mut self, owner: &UniqueName<'_>, app: String) -> Result<&Cookie, Refused> {
        if let Some(refused) = self.refusal(owner) {
            return Err(refused);
        }
        self.last += 1;
        self.held
            .push(Cookie { id: self.last, owner: owner.to_owned().into(), app });
        Ok(&self.held[self.held.len() - 1])
    }

    fn remove(&mut self, owner: &UniqueName<'_>, id: u32) -> Result<Cookie, &'static str> {
        let index = self
            .held
            .iter()
            .position(|cookie| cookie.id == id)
            .ok_or("unknown cookie")?;
        if self.held[index].owner != *owner {
            return Err("cookie of another client");
        }
        Ok(self.held.swap_remove(index))
    }

    fn drop_owner(&mut self, owner: &UniqueName<'_>) -> usize {
        let before = self.held.len();
        self.held
            .retain(|cookie| cookie.owner != *owner);
        before - self.held.len()
    }
}

pub struct ScreenSaver {
    conn: Connection,
    inputs: mpsc::UnboundedSender<Input>,
    active: Arc<AtomicBool>,
    cookies: Cookies,
    changes: mpsc::UnboundedSender<bool>,
}

impl ScreenSaver {
    /// Subscribes to NameOwnerChanged, exports both objects, then queues for the name, so a
    /// program that holds it now hands it over when it leaves.
    pub async fn start(conn: &Connection) -> zbus::Result<(Self, mpsc::UnboundedReceiver<Input>)> {
        let (inputs, receiver) = mpsc::unbounded_channel();
        let dbus = DBusProxy::new(conn).await?;
        let mut gone = dbus
            .receive_name_owner_changed_with_args(&[(2, "")])
            .await?;
        let mut acquired = dbus
            .receive_name_acquired_with_args(&[(0, NAME)])
            .await?;
        let active = Arc::new(AtomicBool::new(false));
        for path in PATHS {
            conn.object_server()
                .at(
                    path,
                    Server { inputs: inputs.clone(), active: Arc::clone(&active) },
                )
                .await?;
        }
        let queued = match conn
            .request_name_with_flags(NAME, RequestNameFlags::empty())
            .await?
        {
            RequestNameReply::InQueue => {
                warn!("another program owns {NAME}, waiting until it leaves");
                true
            }
            RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner => false,
            RequestNameReply::Exists => return Err(zbus::Error::NameTaken),
        };
        let forward = inputs.clone();
        tokio::spawn(async move {
            let mut queued = queued;
            loop {
                tokio::select! {
                    signal = next(&mut gone) => {
                        let Some(signal) = signal else { break };
                        let Ok(args) = signal.args() else { continue };
                        if let zbus::names::BusName::Unique(name) = args.name()
                            && args.new_owner().is_none()
                            && forward.send(Input::Gone(name.to_owned().into())).is_err()
                        {
                            return;
                        }
                    }
                    signal = next(&mut acquired) => {
                        if signal.is_none() {
                            break;
                        }
                        if std::mem::take(&mut queued) {
                            info!("the other program left, {NAME} is ours now");
                        }
                    }
                }
            }
            let _ = forward.send(Input::Lost);
        });
        let (changes, mut changed) = mpsc::unbounded_channel::<bool>();
        let emitter = SignalEmitter::new(conn, PATHS[0])?.into_owned();
        tokio::spawn(async move {
            while let Some(active) = changed.recv().await {
                if let Err(err) = Server::active_changed(&emitter, active).await {
                    warn!(%err, "cannot emit ActiveChanged");
                }
            }
        });
        let saver =
            Self { conn: conn.clone(), inputs, active, cookies: Cookies::default(), changes };
        Ok((saver, receiver))
    }

    pub fn cookies(&self) -> &Cookies {
        &self.cookies
    }

    pub fn set_active(&self, active: bool) {
        self.active
            .store(active, Ordering::Relaxed);
    }

    /// Stores the state and emits `ActiveChanged`, in order.
    pub fn active_changed(&self, active: bool) {
        self.set_active(active);
        let _ = self.changes.send(active);
    }

    /// Applies one input in order and returns whether a cookie is held, when that changed.
    pub fn handle(&mut self, input: Input) -> Option<bool> {
        let held = !self.cookies.is_empty();
        match input {
            Input::Inhibit { sender, app, reason, reply } => {
                let reason = clean(&reason);
                let result = match self.cookies.add(&sender, clean(&app)) {
                    Ok(cookie) => {
                        info!(cookie = cookie.id, app = cookie.app, reason, client = %sender, "ScreenSaver inhibit");
                        Ok(cookie.id)
                    }
                    Err(refused) => {
                        warn!(?refused, app = clean(&app), client = %sender, "ScreenSaver inhibit refused");
                        Err(fdo::Error::LimitsExceeded(format!(
                            "too many inhibitors ({refused:?})"
                        )))
                    }
                };
                let stored = result.is_ok();
                let _ = reply.send(result);
                if stored {
                    self.check(sender);
                }
            }
            Input::UnInhibit { sender, cookie, done } => {
                match self.cookies.remove(&sender, cookie) {
                    Ok(removed) => info!(cookie, app = removed.app, "ScreenSaver uninhibit"),
                    Err(why) => debug!(cookie, client = %sender, why, "UnInhibit ignored"),
                }
                let _ = done.send(());
            }
            Input::Gone(name) => {
                let dropped = self.cookies.drop_owner(&name);
                if dropped > 0 {
                    info!(client = %name, dropped, "a client left the bus, its cookies went");
                }
            }
            Input::Checked { sender, present } => {
                if !present {
                    let dropped = self.cookies.drop_owner(&sender);
                    if dropped > 0 {
                        info!(client = %sender, dropped, "a client left before its reply, its cookies went");
                    }
                }
            }
            Input::Lost => {}
        }
        let now = !self.cookies.is_empty();
        (now != held).then_some(now)
    }

    fn check(&self, sender: OwnedUniqueName) {
        let conn = self.conn.clone();
        let inputs = self.inputs.clone();
        tokio::spawn(async move {
            let present = owner_present(|| async {
                tokio::time::timeout(CHECK_LIMIT, async {
                    DBusProxy::new(&conn)
                        .await?
                        .name_has_owner(sender.as_ref().into())
                        .await
                })
                .await
                .ok()
                .and_then(Result::ok)
            })
            .await;
            let _ = inputs.send(Input::Checked { sender, present });
        });
    }
}

/// A check that fails or does not answer is asked once more. A second failure counts as the
/// sender gone, so its cookie goes and the screen can lock.
async fn owner_present<F, A>(mut ask: F) -> bool
where
    F: FnMut() -> A,
    A: Future<Output = Option<bool>>,
{
    match ask().await {
        Some(present) => present,
        None => ask().await == Some(true),
    }
}

fn clean(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control())
        .take(LOG_CHARS)
        .collect()
}

async fn next<S: Stream + Unpin>(stream: &mut S) -> Option<S::Item> {
    std::future::poll_fn(|cx| std::pin::Pin::new(&mut *stream).poll_next(cx)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(text: &str) -> UniqueName<'_> {
        UniqueName::try_from(text).unwrap()
    }

    fn add(cookies: &mut Cookies, owner: &UniqueName<'_>) -> Result<u32, Refused> {
        cookies
            .add(owner, String::new())
            .map(|cookie| cookie.id)
    }

    #[test]
    fn cookies_start_at_one_and_are_never_reused() {
        let mut cookies = Cookies::default();
        let a = name(":1.1");
        assert_eq!(add(&mut cookies, &a), Ok(1));
        assert_eq!(add(&mut cookies, &a), Ok(2));
        assert!(cookies.remove(&a, 2).is_ok());
        assert_eq!(add(&mut cookies, &a), Ok(3));
    }

    #[test]
    fn only_the_owner_removes_a_cookie() {
        let mut cookies = Cookies::default();
        let (a, b) = (name(":1.1"), name(":1.2"));
        let id = add(&mut cookies, &a).unwrap();
        assert!(cookies.remove(&b, id).is_err());
        assert!(cookies.remove(&a, 99).is_err());
        assert!(cookies.remove(&a, id).is_ok());
        assert!(cookies.is_empty());
    }

    #[test]
    fn limits_per_client_and_in_all() {
        let mut cookies = Cookies::default();
        let a = name(":1.1");
        for _ in 0..PER_CLIENT {
            add(&mut cookies, &a).unwrap();
        }
        assert_eq!(add(&mut cookies, &a), Err(Refused::PerClient));
        let mut client = 2;
        while cookies.len() < TOTAL {
            let owner = format!(":1.{client}");
            for _ in 0..PER_CLIENT {
                add(&mut cookies, &name(&owner)).unwrap();
            }
            client += 1;
        }
        let owner = format!(":1.{client}");
        assert_eq!(
            add(&mut cookies, &name(&owner)),
            Err(Refused::Total)
        );
        assert_eq!(cookies.drop_owner(&a), PER_CLIENT);
        assert!(add(&mut cookies, &a).is_ok());
    }

    #[test]
    fn exhausted_cookies_are_refused_not_wrapped() {
        let mut cookies = Cookies { last: u32::MAX, held: Vec::new() };
        assert_eq!(
            add(&mut cookies, &name(":1.1")),
            Err(Refused::Exhausted)
        );
    }

    /// Each answer in turn, and how many checks ran.
    fn checked(answers: &[Option<bool>]) -> (bool, usize) {
        let mut asked = 0;
        let present = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(owner_present(|| {
                asked += 1;
                std::future::ready(answers[asked - 1])
            }));
        (present, asked)
    }

    #[test]
    fn a_failed_owner_check_is_asked_once_more_then_counts_as_gone() {
        assert_eq!(checked(&[Some(true)]), (true, 1));
        assert_eq!(checked(&[Some(false)]), (false, 1));
        assert_eq!(checked(&[None, Some(true)]), (true, 2));
        assert_eq!(checked(&[None, Some(false)]), (false, 2));
        assert_eq!(checked(&[None, None]), (false, 2));
    }

    #[test]
    fn clean_cuts_and_strips_control_characters() {
        assert_eq!(clean("Firefox\n\u{1b}[31mred"), "Firefox[31mred");
        assert_eq!(clean(&"x".repeat(100)).len(), LOG_CHARS);
        assert_eq!(clean("видео"), "видео");
    }
}
