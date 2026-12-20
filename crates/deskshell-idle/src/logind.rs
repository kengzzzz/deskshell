//! logind on the system bus: the session, its signals, the sleep delay and the suspend.

use std::os::fd::OwnedFd;

use rustix::io::FdFlags;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tracing::{debug, warn};
use zbus::export::futures_core::Stream;
use zbus::fdo::PropertiesProxy;
use zbus::proxy::CacheProperties;
use zbus::{Connection, ObjectPath, OwnedObjectPath};

pub const SERVICE: &str = "org.freedesktop.login1";
pub const PATH: &str = "/org/freedesktop/login1";
pub const MANAGER: &str = "org.freedesktop.login1.Manager";

#[zbus::proxy(
    interface = "org.freedesktop.login1.Manager",
    default_service = "org.freedesktop.login1",
    default_path = "/org/freedesktop/login1"
)]
trait Manager {
    #[zbus(name = "GetSessionByPID")]
    async fn get_session_by_pid(&self, pid: u32) -> zbus::Result<OwnedObjectPath>;
    #[zbus(name = "GetUserByPID")]
    async fn get_user_by_pid(&self, pid: u32) -> zbus::Result<OwnedObjectPath>;
    async fn inhibit(
        &self,
        what: &str,
        who: &str,
        why: &str,
        mode: &str,
    ) -> zbus::Result<zbus::OwnedFd>;
    async fn suspend(&self, interactive: bool) -> zbus::Result<()>;
    #[zbus(signal)]
    async fn prepare_for_sleep(&self, start: bool) -> zbus::Result<()>;
    #[zbus(property)]
    fn block_inhibited(&self) -> zbus::Result<String>;
}

#[zbus::proxy(
    interface = "org.freedesktop.login1.Session",
    default_service = "org.freedesktop.login1"
)]
trait Session {
    #[zbus(property)]
    fn id(&self) -> zbus::Result<String>;
    #[zbus(signal)]
    async fn lock(&self) -> zbus::Result<()>;
    #[zbus(signal)]
    async fn unlock(&self) -> zbus::Result<()>;
}

#[zbus::proxy(
    interface = "org.freedesktop.login1.User",
    default_service = "org.freedesktop.login1"
)]
trait User {
    #[zbus(property)]
    fn display(&self) -> zbus::Result<(String, OwnedObjectPath)>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Signal {
    Lock,
    Unlock,
    PrepareForSleep(bool),
    IdleBlocked(bool),
    /// `BlockInhibited` changed without its value. The reader never waits on a read itself.
    IdleStale,
    /// A stream ended, so the system bus is gone.
    Lost,
}

pub fn blocks_idle(block_inhibited: &str) -> bool {
    block_inhibited
        .split(':')
        .any(|what| what == "idle")
}

#[derive(Clone)]
pub struct Logind {
    conn: Connection,
    manager: ManagerProxy<'static>,
    session: SessionProxy<'static>,
    id: String,
}

impl Logind {
    /// The process's session, else its user's display session, as the polkit agent finds it. A
    /// user service runs outside any session.
    pub async fn connect(conn: &Connection, pid: u32) -> Result<Self, String> {
        let manager = ManagerProxy::builder(conn)
            .cache_properties(CacheProperties::No)
            .build()
            .await
            .map_err(|err| err.to_string())?;
        let path = match manager.get_session_by_pid(pid).await {
            Ok(path) => path,
            Err(err) => {
                debug!(%err, pid, "no session for the process, trying the display session");
                display_session(conn, &manager, pid).await?
            }
        };
        let session = SessionProxy::builder(conn)
            .path(path)
            .cache_properties(CacheProperties::No)
            .build()
            .await
            .map_err(|err| err.to_string())?;
        let id = session
            .id()
            .await
            .map_err(|err| err.to_string())?;
        Ok(Self { conn: conn.clone(), manager, session, id })
    }

    pub fn session_id(&self) -> &str {
        &self.id
    }

    pub fn session_path(&self) -> &ObjectPath<'_> {
        self.session.inner().path()
    }

    pub async fn idle_blocked(&self) -> zbus::Result<bool> {
        Ok(blocks_idle(
            &self.manager.block_inhibited().await?,
        ))
    }

    /// Every match is in place when this returns. A task forwards the signals, so the streams
    /// are read all the time and a full zbus queue never stalls the connection.
    pub async fn subscribe(
        &self,
    ) -> zbus::Result<(mpsc::UnboundedReceiver<Signal>, JoinHandle<()>)> {
        let mut lock = self.session.receive_lock().await?;
        let mut unlock = self.session.receive_unlock().await?;
        let mut sleep = self
            .manager
            .receive_prepare_for_sleep()
            .await?;
        let properties = PropertiesProxy::builder(&self.conn)
            .destination(SERVICE)
            .path(PATH)
            .cache_properties(CacheProperties::No)
            .build()
            .await?;
        let mut changed = properties
            .receive_properties_changed_with_args(&[(0, MANAGER)])
            .await?;
        let (tx, rx) = mpsc::unbounded_channel();
        let task = tokio::spawn(async move {
            loop {
                let signal = tokio::select! {
                    signal = next(&mut lock) => signal.map(|_| Signal::Lock),
                    signal = next(&mut unlock) => signal.map(|_| Signal::Unlock),
                    signal = next(&mut sleep) => match signal {
                        Some(signal) => match signal.args() {
                            Ok(args) => Some(Signal::PrepareForSleep(args.start)),
                            Err(err) => {
                                warn!(%err, "a PrepareForSleep that does not parse");
                                continue;
                            }
                        },
                        None => None,
                    },
                    signal = next(&mut changed) => match signal {
                        Some(signal) => match block_inhibited(&signal) {
                            Some(signal) => Some(signal),
                            None => continue,
                        },
                        None => None,
                    },
                };
                match signal {
                    Some(signal) => {
                        if tx.send(signal).is_err() {
                            return;
                        }
                    }
                    None => {
                        let _ = tx.send(Signal::Lost);
                        return;
                    }
                }
            }
        });
        Ok((rx, task))
    }

    /// zbus receives the fd without close-on-exec. Nothing here starts a child, so this is a
    /// second guard.
    pub async fn inhibit_sleep(&self) -> zbus::Result<OwnedFd> {
        let fd: OwnedFd = self
            .manager
            .inhibit(
                "sleep",
                "deskshell",
                "Lock the screen before sleep",
                "delay",
            )
            .await?
            .into();
        let flags = rustix::io::fcntl_getfd(&fd).map_err(io_error)?;
        rustix::io::fcntl_setfd(&fd, flags | FdFlags::CLOEXEC).map_err(io_error)?;
        Ok(fd)
    }

    pub async fn suspend(&self) -> zbus::Result<()> {
        self.manager.suspend(false).await
    }
}

async fn display_session(
    conn: &Connection,
    manager: &ManagerProxy<'_>,
    pid: u32,
) -> Result<OwnedObjectPath, String> {
    let path = manager
        .get_user_by_pid(pid)
        .await
        .map_err(|err| format!("no session for pid {pid}: {err}"))?;
    let user = UserProxy::builder(conn)
        .path(path)
        .cache_properties(CacheProperties::No)
        .build()
        .await
        .map_err(|err| err.to_string())?;
    let (id, path) = user
        .display()
        .await
        .map_err(|err| err.to_string())?;
    if id.is_empty() {
        return Err(format!(
            "no session for pid {pid}: the user has no display session"
        ));
    }
    Ok(path)
}

fn block_inhibited(signal: &zbus::fdo::PropertiesChanged) -> Option<Signal> {
    let args = signal.args().ok()?;
    if let Some(value) = args
        .changed_properties()
        .get("BlockInhibited")
    {
        return <&str>::try_from(value)
            .ok()
            .map(|list| Signal::IdleBlocked(blocks_idle(list)));
    }
    args.invalidated_properties()
        .contains(&"BlockInhibited")
        .then_some(Signal::IdleStale)
}

fn io_error(err: rustix::io::Errno) -> zbus::Error {
    zbus::Error::InputOutput(std::sync::Arc::new(err.into()))
}

async fn next<S: Stream + Unpin>(stream: &mut S) -> Option<S::Item> {
    std::future::poll_fn(|cx| std::pin::Pin::new(&mut *stream).poll_next(cx)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_is_one_item_of_the_list() {
        assert!(blocks_idle("idle"));
        assert!(blocks_idle("sleep:idle:shutdown"));
        assert!(blocks_idle("handle-lid-switch:idle"));
        assert!(!blocks_idle(""));
        assert!(!blocks_idle("sleep:shutdown"));
        assert!(!blocks_idle("idlex:xidle"));
    }
}
