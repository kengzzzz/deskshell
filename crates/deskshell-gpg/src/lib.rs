//! Proxies gpg-agent's socket and its ssh socket, and serves GPG touch waits to the shell.

pub mod assuan;
pub mod cli;
mod conn;
pub mod grip;
pub mod install;
pub mod keys;
pub mod lock;
pub mod pinentry;
mod relay;
pub mod ssh;
pub mod state;
pub mod sys;
pub mod waits;

#[cfg(test)]
mod test_dir;

use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::net::{UnixListener, UnixStream};
use tokio::sync::watch;
use tokio::task::JoinSet;
use tracing::{debug, error, info, warn};

use crate::conn::Conn;
use crate::install::{Install, Installed, Names, Notes, Point, Proxy, Restored, Retry};
use crate::keys::Keys;
use crate::lock::{Lock, LockError};
use crate::pinentry::Pinentries;
use crate::ssh::SshConn;
use crate::state::StateSocket;
use crate::waits::Waits;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Exit {
    Stopped = 0,
    Failed = 1,
    Usage = 2,
    Daemon = 3,
    NoCardKey = 4,
}

impl Exit {
    pub fn code(self) -> u8 {
        self as u8
    }
}

#[derive(Clone, Debug)]
pub struct Paths {
    pub agent_socket: PathBuf,
    /// Also proxy gpg-agent's ssh socket, `<agent socket>.ssh`.
    pub ssh: bool,
    pub home: PathBuf,
    pub state_socket: PathBuf,
    /// Where ssh signatures look for gpg-agent's pinentry, `/proc` outside tests.
    pub proc_dir: PathBuf,
}

#[derive(Clone, Copy, Debug)]
pub struct Timing {
    pub delay: Duration,
    pub retry: Duration,
    pub check: Duration,
    pub probe: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            delay: Duration::from_millis(400),
            retry: Duration::from_secs(1),
            check: Duration::from_secs(1),
            probe: Duration::from_millis(200),
        }
    }
}

const ACCEPT_BACKOFF: Duration = Duration::from_millis(100);

/// Runs until `shutdown` completes, which restores the agent's sockets, or until it has to exit.
pub async fn run(paths: &Paths, timing: Timing, shutdown: impl Future<Output = ()>) -> Exit {
    run_hooked(paths, timing, shutdown, |_| {}).await
}

/// The agent socket's install calls `hook` between its probes and its renames, where tests move
/// the socket dir.
#[doc(hidden)]
pub async fn run_hooked(
    paths: &Paths,
    timing: Timing,
    shutdown: impl Future<Output = ()>,
    mut hook: impl FnMut(Point) + Send,
) -> Exit {
    info!(
        "agent socket {}, home {}",
        paths.agent_socket.display(),
        paths.home.display()
    );
    let keys = Arc::new(Keys::new(&paths.home));
    match keys.count_card_keys() {
        Ok(0) => {
            error!(
                "no card key in {}, start again after adding one",
                paths.home.display()
            );
            return Exit::NoCardKey;
        }
        Err(err) => {
            error!(%err, "no card key: cannot read {}/private-keys-v1.d", paths.home.display());
            return Exit::NoCardKey;
        }
        Ok(count) => info!("{count} card keys"),
    }
    let dir = install::socket_dir(&paths.agent_socket).display();
    // Before the lock too, which retries for good on a directory it cannot open.
    if let Ok(false) = install::private_dir(&paths.agent_socket) {
        error!("another user can write to {dir}, so this one exits");
        return Exit::Usage;
    }
    let mut shutdown = std::pin::pin!(shutdown);
    let Some(_lock) = lock(&paths.agent_socket, timing, &mut shutdown).await else {
        return Exit::Stopped;
    };
    match install::private_dir(&paths.agent_socket) {
        Ok(true) => {}
        Ok(false) => {
            error!("another user can write to {dir}, so this one exits");
            return Exit::Usage;
        }
        Err(err) => {
            error!(%err, "cannot read {dir}");
            return Exit::Failed;
        }
    }
    let names = Names::new(&paths.agent_socket);
    if install::answers(&names.daemon, timing.probe).await {
        error!("yubikey-touch-detector proxies gpg-agent, so this one exits");
        return Exit::Daemon;
    }
    let state = match StateSocket::bind(&paths.state_socket, timing.probe).await {
        Ok(state) => state,
        Err(err) => {
            error!(%err, "cannot bind {}", paths.state_socket.display());
            return Exit::Failed;
        }
    };
    let (waits, waiting) = waits::spawn(timing.delay);
    let shared = Shared { keys, waits, pinentries: Arc::new(Pinentries::new(&paths.proc_dir)) };
    let ssh_names = paths
        .ssh
        .then(|| Names::ssh(&paths.agent_socket));
    let (stop, stopped) = watch::channel(false);
    let agent = async {
        let exit = proxy(
            &names,
            Protocol::Assuan,
            &shared,
            timing,
            stopped.clone(),
            &mut hook,
        )
        .await;
        stop.send_replace(true);
        exit
    };
    let ssh = async {
        if let Some(names) = &ssh_names {
            let no_hook = &mut |_: Point| {};
            proxy(
                names,
                Protocol::Ssh,
                &shared,
                timing,
                stopped.clone(),
                no_hook,
            )
            .await;
        }
    };
    let signal = async {
        shutdown.as_mut().await;
        stop.send_replace(true);
        std::future::pending::<Exit>().await
    };
    let exit = tokio::select! {
        (exit, ()) = async { tokio::join!(agent, ssh) } => exit,
        exit = signal => exit,
        () = state.serve(waiting) => Exit::Failed,
    };
    state.remove();
    exit
}

pub async fn restore(agent_socket: &Path, timing: Timing) -> Exit {
    let socket = agent_socket.display();
    match install::restore(agent_socket, timing.probe).await {
        Ok(Restored::Done) => info!("restored {socket}"),
        Ok(Restored::Nothing) => debug!("nothing to restore at {socket}"),
        Ok(Restored::Locked) => info!("a running deskshell-gpg owns {socket}, nothing to do"),
        Err(err) => warn!(%err, "cannot restore {socket}"),
    }
    Exit::Stopped
}

async fn lock<S: Future<Output = ()>>(
    agent_socket: &Path,
    timing: Timing,
    shutdown: &mut Pin<&mut S>,
) -> Option<Lock> {
    let socket = agent_socket.display();
    let mut logged = None;
    loop {
        let held = match Lock::try_acquire(agent_socket) {
            Ok(lock) => return Some(lock),
            Err(LockError::Held) => {
                if logged != Some(true) {
                    warn!("another deskshell-gpg holds the lock for {socket}, waiting");
                }
                true
            }
            Err(LockError::Failed(err)) => {
                if logged != Some(false) {
                    warn!(%err, "cannot lock the directory of {socket}, trying again");
                }
                false
            }
        };
        logged = Some(held);
        tokio::select! {
            () = shutdown.as_mut() => return None,
            () = tokio::time::sleep(timing.retry) => {}
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Protocol {
    Assuan,
    Ssh,
}

#[derive(Clone)]
struct Shared {
    keys: Arc<Keys>,
    waits: Waits,
    pinentries: Arc<Pinentries>,
}

async fn stopped(stop: &mut watch::Receiver<bool>) {
    let _ = stop.wait_for(|stop| *stop).await;
}

async fn proxy(
    names: &Names,
    protocol: Protocol,
    shared: &Shared,
    timing: Timing,
    mut stop: watch::Receiver<bool>,
    hook: &mut (dyn FnMut(Point) + Send),
) -> Exit {
    let mut last_retry = None;
    let mut notes = Notes::default();
    loop {
        let retry = match install::install(names, timing.probe, &mut notes, hook).await {
            Install::Daemon if protocol == Protocol::Assuan => {
                error!("yubikey-touch-detector proxies gpg-agent, so this one exits");
                return Exit::Daemon;
            }
            Install::Daemon => Retry::Daemon,
            Install::Proxy(Proxy { listener, installed }) => {
                last_retry = None;
                info!("proxying {}", names.public.display());
                let end = serve(
                    listener, &installed, names, protocol, shared, timing, &mut stop,
                );
                // No tracker reset: the other proxy's waits share it, and every closed
                // connection here already sent its own finish.
                match end.await {
                    End::Stop => {
                        installed.restore(names);
                        return Exit::Stopped;
                    }
                    End::Restart => info!("starting over"),
                }
                continue;
            }
            Install::Retry(retry) => retry,
            Install::Failed(err) => {
                if last_retry != Some(Retry::Failed) {
                    warn!(%err, "cannot put the proxy in front of {}", names.public.display());
                }
                Retry::Failed
            }
        };
        if last_retry != Some(retry) {
            log_retry(retry, names);
            last_retry = Some(retry);
        }
        tokio::select! {
            () = stopped(&mut stop) => return Exit::Stopped,
            () = tokio::time::sleep(timing.retry) => {}
        }
    }
}

/// Logged once per change, so a long wait does not fill the journal.
fn log_retry(retry: Retry, names: &Names) {
    let public = names.public.display();
    match retry {
        Retry::Both => warn!(
            "both {public} and {} answer, another proxy or agent sits there, so its touch waits stay off",
            names.backend.display()
        ),
        Retry::Neither => info!("gpg-agent does not answer at {public}, waiting"),
        Retry::Changed => info!("{public} changed during the takeover, trying again"),
        Retry::Daemon => {
            warn!("yubikey-touch-detector proxies {public}, so its touch waits stay off")
        }
        Retry::Failed => {}
    }
}

enum End {
    Stop,
    Restart,
}

enum Client {
    Refused,
    Relayed,
    BackendDown,
    Busy(io::Error),
}

async fn serve(
    listener: UnixListener,
    installed: &Installed,
    names: &Names,
    protocol: Protocol,
    shared: &Shared,
    timing: Timing,
    stop: &mut watch::Receiver<bool>,
) -> End {
    let backend: Arc<Path> = Arc::from(names.backend.as_path());
    let mut clients = JoinSet::new();
    let mut busy_logged = false;
    let mut check = tokio::time::interval(timing.check);
    check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    check.tick().await;
    let end = loop {
        tokio::select! {
            () = stopped(stop) => break End::Stop,
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => {
                    let task = client(stream, Arc::clone(&backend), protocol, shared.clone());
                    clients.spawn(task);
                }
                Err(err) => {
                    warn!(%err, "proxy accept failed");
                    tokio::time::sleep(ACCEPT_BACKOFF).await;
                }
            },
            Some(done) = clients.join_next(), if !clients.is_empty() => match done {
                Ok(Client::BackendDown) => {
                    warn!("{} stopped answering", names.backend.display());
                    break End::Restart;
                }
                Ok(Client::Busy(err)) => {
                    if !busy_logged {
                        warn!(%err, "cannot connect to {}, dropping clients until it accepts again", names.backend.display());
                        busy_logged = true;
                    }
                }
                Ok(Client::Relayed) => busy_logged = false,
                Ok(Client::Refused) | Err(_) => {}
            },
            _ = check.tick() => if !installed.owns(&names.public) {
                warn!("{} is no longer the proxy's socket", names.public.display());
                break End::Restart;
            },
        }
    };
    drop(listener);
    clients.shutdown().await;
    end
}

async fn client(
    stream: UnixStream,
    backend: Arc<Path>,
    protocol: Protocol,
    shared: Shared,
) -> Client {
    if !stream
        .peer_cred()
        .is_ok_and(|cred| cred.uid() == sys::uid())
    {
        warn!("refused a client of another user");
        return Client::Refused;
    }
    let agent = match UnixStream::connect(&*backend).await {
        Ok(agent) => agent,
        Err(err)
            if matches!(
                err.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
            ) =>
        {
            return Client::BackendDown;
        }
        Err(err) => return Client::Busy(err),
    };
    if !agent
        .peer_cred()
        .is_ok_and(|cred| cred.uid() == sys::uid())
    {
        warn!("refused an agent socket of another user");
        return Client::Refused;
    }
    debug!("proxied connection opened");
    let Shared { keys, waits, pinentries } = &shared;
    match protocol {
        Protocol::Assuan => {
            let conn = Mutex::new(Conn::new(keys, waits));
            relay::relay(&stream, &agent, &conn).await;
        }
        Protocol::Ssh => {
            let conn = Mutex::new(SshConn::new(keys, waits, pinentries));
            relay::relay(&stream, &agent, &conn).await;
        }
    }
    debug!("proxied connection closed");
    Client::Relayed
}
