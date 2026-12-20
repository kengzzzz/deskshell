//! Fakes of logind, the systemd user manager and Hyprland's request socket.

use std::borrow::Cow;
use std::collections::{HashMap, VecDeque};
use std::os::fd::OwnedFd;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rustix::event::{PollFd, PollFlags};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixListener;
use tokio::sync::Notify;
use zbus::names::InterfaceName;
use zbus::object_server::SignalEmitter;
use zbus::{Connection, ObjectPath, OwnedObjectPath, fdo, interface};

pub const SESSION_PATH: &str = "/org/freedesktop/login1/session/_31";
pub const USER_PATH: &str = "/org/freedesktop/login1/user/_1000";
pub const SESSION_ID: &str = "1";

/// How the fake answers the session lookup.
#[derive(Clone, Copy, Debug)]
pub enum Lookup {
    ByProcess,
    ByDisplay,
    NoSession,
}

#[derive(Default)]
pub struct LogindState {
    pub block_inhibited: String,
    /// The read ends of each `Inhibit` pipe, with its arguments.
    pub inhibits: Vec<(String, OwnedFd)>,
    pub suspends: Vec<bool>,
    pub refuse_inhibit: bool,
    pub block_fail: bool,
    pub block_hang: bool,
    /// A read takes the value when it starts and answers this much later.
    pub block_slow: Duration,
    pub block_reads: usize,
}

pub struct Logind {
    pub conn: Connection,
    pub state: Arc<Mutex<LogindState>>,
    /// Set by the test: a `Suspend` emits `PrepareForSleep(true)` and waits for this before it
    /// replies.
    pub suspend_gate: Arc<Notify>,
}

struct FakeManager {
    lookup: Lookup,
    state: Arc<Mutex<LogindState>>,
    suspend_gate: Arc<Notify>,
    gate_suspend: bool,
}

#[interface(name = "org.freedesktop.login1.Manager")]
impl FakeManager {
    #[zbus(name = "GetSessionByPID")]
    fn get_session_by_pid(&self, _pid: u32) -> fdo::Result<OwnedObjectPath> {
        match self.lookup {
            Lookup::ByProcess => Ok(ObjectPath::try_from(SESSION_PATH)
                .unwrap()
                .into()),
            _ => Err(fdo::Error::Failed(String::from(
                "PID does not belong to any known session",
            ))),
        }
    }

    #[zbus(name = "GetUserByPID")]
    fn get_user_by_pid(&self, _pid: u32) -> fdo::Result<OwnedObjectPath> {
        Ok(ObjectPath::try_from(USER_PATH)
            .unwrap()
            .into())
    }

    fn inhibit(&self, what: &str, who: &str, why: &str, mode: &str) -> fdo::Result<zbus::OwnedFd> {
        let mut state = self.state.lock().unwrap();
        if state.refuse_inhibit {
            return Err(fdo::Error::AccessDenied(String::from("refused")));
        }
        // Close-on-exec, or a dbus-daemon that another test starts now would inherit the write end.
        let (read, write) = rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC).unwrap();
        state
            .inhibits
            .push((format!("{what}|{who}|{why}|{mode}"), read));
        Ok(write.into())
    }

    async fn suspend(
        &self,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        interactive: bool,
    ) -> fdo::Result<()> {
        self.state
            .lock()
            .unwrap()
            .suspends
            .push(interactive);
        if self.gate_suspend {
            Self::prepare_for_sleep(&emitter, true).await?;
            if tokio::time::timeout(
                Duration::from_secs(5),
                self.suspend_gate.notified(),
            )
            .await
            .is_err()
            {
                return Err(fdo::Error::Failed(String::from(
                    "the gate never opened",
                )));
            }
        }
        Ok(())
    }

    #[zbus(signal)]
    async fn prepare_for_sleep(emitter: &SignalEmitter<'_>, start: bool) -> zbus::Result<()>;

    #[zbus(property)]
    async fn block_inhibited(&self) -> fdo::Result<String> {
        let (list, fail, hang, slow) = {
            let mut state = self.state.lock().unwrap();
            state.block_reads += 1;
            (
                state.block_inhibited.clone(),
                state.block_fail,
                state.block_hang,
                state.block_slow,
            )
        };
        if hang {
            tokio::time::sleep(Duration::from_secs(30)).await;
        }
        tokio::time::sleep(slow).await;
        if fail {
            return Err(fdo::Error::Failed(String::from("no answer")));
        }
        Ok(list)
    }
}

struct FakeSession;

#[interface(name = "org.freedesktop.login1.Session")]
impl FakeSession {
    #[zbus(property)]
    fn id(&self) -> String {
        String::from(SESSION_ID)
    }

    #[zbus(signal)]
    async fn lock(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn unlock(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
}

struct FakeUser {
    lookup: Lookup,
}

#[interface(name = "org.freedesktop.login1.User")]
impl FakeUser {
    #[zbus(property)]
    fn display(&self) -> (String, OwnedObjectPath) {
        match self.lookup {
            Lookup::NoSession => (
                String::new(),
                ObjectPath::try_from("/")
                    .unwrap()
                    .into(),
            ),
            _ => (
                String::from(SESSION_ID),
                ObjectPath::try_from(SESSION_PATH)
                    .unwrap()
                    .into(),
            ),
        }
    }
}

impl Logind {
    pub async fn start(conn: Connection, lookup: Lookup, gate_suspend: bool) -> Self {
        let state = Arc::new(Mutex::new(LogindState::default()));
        let suspend_gate = Arc::new(Notify::new());
        let server = conn.object_server();
        server
            .at(
                "/org/freedesktop/login1",
                FakeManager {
                    lookup,
                    state: Arc::clone(&state),
                    suspend_gate: Arc::clone(&suspend_gate),
                    gate_suspend,
                },
            )
            .await
            .unwrap();
        server
            .at(SESSION_PATH, FakeSession)
            .await
            .unwrap();
        server
            .at(USER_PATH, FakeUser { lookup })
            .await
            .unwrap();
        conn.request_name("org.freedesktop.login1")
            .await
            .unwrap();
        Self { conn, state, suspend_gate }
    }

    pub async fn lock(&self) {
        let emitter = SignalEmitter::new(&self.conn, SESSION_PATH).unwrap();
        FakeSession::lock(&emitter)
            .await
            .unwrap();
    }

    pub async fn unlock(&self) {
        let emitter = SignalEmitter::new(&self.conn, SESSION_PATH).unwrap();
        FakeSession::unlock(&emitter)
            .await
            .unwrap();
    }

    pub async fn prepare_for_sleep(&self, start: bool) {
        let emitter = SignalEmitter::new(&self.conn, "/org/freedesktop/login1").unwrap();
        FakeManager::prepare_for_sleep(&emitter, start)
            .await
            .unwrap();
    }

    pub async fn set_block_inhibited(&self, list: &str) {
        self.state
            .lock()
            .unwrap()
            .block_inhibited = list.to_owned();
        let iface = self
            .conn
            .object_server()
            .interface::<_, FakeManager>("/org/freedesktop/login1")
            .await
            .unwrap();
        iface
            .get()
            .await
            .block_inhibited_changed(iface.signal_emitter())
            .await
            .unwrap();
    }

    /// `PropertiesChanged` with `BlockInhibited` invalidated, so the client must read it.
    pub async fn invalidate_block_inhibited(&self) {
        let emitter = SignalEmitter::new(&self.conn, "/org/freedesktop/login1").unwrap();
        fdo::Properties::properties_changed(
            &emitter,
            InterfaceName::from_static_str_unchecked("org.freedesktop.login1.Manager"),
            HashMap::new(),
            Cow::Borrowed(&["BlockInhibited"]),
        )
        .await
        .unwrap();
    }

    pub fn block_reads(&self) -> usize {
        self.state.lock().unwrap().block_reads
    }

    pub fn inhibit_count(&self) -> usize {
        self.state
            .lock()
            .unwrap()
            .inhibits
            .len()
    }

    /// Whether every write end of the `index`th pipe is closed.
    pub fn closed(&self, index: usize) -> bool {
        let state = self.state.lock().unwrap();
        hung_up(&state.inhibits[index].1)
    }

    pub fn suspends(&self) -> usize {
        self.state
            .lock()
            .unwrap()
            .suspends
            .len()
    }
}

pub fn hung_up(fd: &OwnedFd) -> bool {
    let mut fds = [PollFd::new(fd, PollFlags::IN)];
    let zero = rustix::event::Timespec { tv_sec: 0, tv_nsec: 0 };
    rustix::event::poll(&mut fds, Some(&zero)).unwrap();
    fds[0]
        .revents()
        .contains(PollFlags::HUP)
}

#[derive(Default)]
pub struct SystemdState {
    pub starts: Vec<String>,
    /// Job results for the next starts. Empty means `done`.
    pub results: VecDeque<&'static str>,
    /// The next starts never answer.
    pub hang: usize,
    next_job: u32,
}

pub struct Systemd {
    pub conn: Connection,
    pub state: Arc<Mutex<SystemdState>>,
    pub started: Arc<Notify>,
}

struct FakeSystemd {
    state: Arc<Mutex<SystemdState>>,
    started: Arc<Notify>,
}

#[interface(name = "org.freedesktop.systemd1.Manager")]
impl FakeSystemd {
    fn subscribe(&self) {}

    /// `JobRemoved` goes out before the reply, which the client handles as an early end.
    async fn start_unit(
        &self,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
        name: String,
        _mode: String,
    ) -> fdo::Result<OwnedObjectPath> {
        let (id, result, hang) = {
            let mut state = self.state.lock().unwrap();
            state.next_job += 1;
            state.starts.push(name.clone());
            let hang = state.hang > 0;
            state.hang = state.hang.saturating_sub(1);
            (
                state.next_job,
                state
                    .results
                    .pop_front()
                    .unwrap_or("done"),
                hang,
            )
        };
        if hang {
            self.started.notify_waiters();
            tokio::time::sleep(Duration::from_secs(60)).await;
            return Err(fdo::Error::Failed(String::from("hung")));
        }
        let job: OwnedObjectPath =
            ObjectPath::try_from(format!("/org/freedesktop/systemd1/job/{id}"))
                .unwrap()
                .into();
        Self::job_removed(&emitter, id, job.as_ref(), &name, result).await?;
        self.started.notify_waiters();
        Ok(job)
    }

    #[zbus(signal)]
    async fn job_removed(
        emitter: &SignalEmitter<'_>,
        id: u32,
        job: ObjectPath<'_>,
        unit: &str,
        result: &str,
    ) -> zbus::Result<()>;
}

impl Systemd {
    pub async fn start(conn: Connection) -> Self {
        let state = Arc::new(Mutex::new(SystemdState::default()));
        let started = Arc::new(Notify::new());
        conn.object_server()
            .at(
                "/org/freedesktop/systemd1",
                FakeSystemd { state: Arc::clone(&state), started: Arc::clone(&started) },
            )
            .await
            .unwrap();
        conn.request_name("org.freedesktop.systemd1")
            .await
            .unwrap();
        Self { conn, state, started }
    }

    pub fn fail_next(&self, count: usize) {
        let mut state = self.state.lock().unwrap();
        for _ in 0..count {
            state.results.push_back("failed");
        }
    }

    pub fn hang_next(&self, count: usize) {
        self.state.lock().unwrap().hang += count;
    }

    pub fn starts(&self) -> usize {
        self.state.lock().unwrap().starts.len()
    }
}

/// Hyprland's request socket: answers `ok` and records each request.
pub struct Hypr {
    pub requests: Arc<Mutex<Vec<String>>>,
}

impl Hypr {
    pub fn start(dir: &Path) -> Self {
        let listener = UnixListener::bind(dir.join(".socket.sock")).unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&requests);
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut request = Vec::new();
                let _ = stream.read_to_end(&mut request).await;
                seen.lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&request).into_owned());
                let _ = stream.write_all(b"ok").await;
            }
        });
        Self { requests }
    }

    pub fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }
}
