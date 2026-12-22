//! The GPU keepalive: a helper process that gives the NVIDIA GPU a tiny job every 5 ms in games.

// Works around NVIDIA/open-gpu-kernel-modules#880, where held GPU work runs once another process submits.

mod gpu;
mod helper;

use std::ffi::OsString;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use deskshell_hypr::State;
use rustix::process::{Pid, Signal};
use tokio::io::AsyncWriteExt;
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::oneshot;
use tokio::sync::watch;
use tracing::warn;

use crate::boost::Scanner;

pub use gpu::{
    Control, Hold, Holds, INTERVAL, LATE, Ring, SLOTS, Tally, WARN_EVERY, Warns, next_tick,
};
pub use helper::{
    EXIT_FAILED, EXIT_INIT, EXIT_NO_GPU, Ended, WATCH_EVERY, Watchdog, apply, commands,
    run as helper,
};

/// One byte on the helper's stdin pauses it, another resumes it. EOF stops it.
pub const PAUSE: u8 = b'p';
pub const RESUME: u8 = b'r';
pub const PAUSED: &str = "--paused";

/// Respawns in one game session, refilled by a helper that ran `Config::healthy`.
const RESPAWNS: u32 = 3;

/// How long a focus read may take before the helper runs anyway.
const READ_WAIT: Duration = Duration::from_millis(100);

/// X servers that show other processes' windows under their own pid.
const DISPLAY_PROXIES: [&[u8]; 2] = [b"Xwayland", b"xwayland-satell"];

#[derive(Debug, Clone)]
pub struct Config {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    /// How long a helper gets to stop before SIGKILL, and to take a control byte.
    pub grace: Duration,
    /// The wait before the first respawn, doubled for each later one.
    pub backoff: Duration,
    /// A helper that ran this long gets the full respawn budget back.
    pub healthy: Duration,
    /// Hyprland's state, for the focus. Without it the helper never pauses.
    pub focus: Option<watch::Receiver<State>>,
}

impl Config {
    pub fn subcommand(focus: Option<watch::Receiver<State>>) -> Self {
        Self {
            program: PathBuf::from("/proc/self/exe"),
            args: vec![OsString::from("keepalive")],
            grace: Duration::from_secs(2),
            backoff: Duration::from_secs(1),
            healthy: Duration::from_mins(1),
            focus,
        }
    }
}

/// Runs one helper while `game` holds true. Returns once its sender is gone.
pub async fn supervise(mut config: Config, mut game: watch::Receiver<bool>, proc_root: PathBuf) {
    let uid = rustix::process::getuid().as_raw();
    let mut focus = Focus::new(config.focus.take(), proc_root, uid);
    loop {
        if game.wait_for(|&on| on).await.is_err() {
            return;
        }
        if session(&config, &mut game, &mut focus).await == Next::Done {
            return;
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Next {
    Session,
    Done,
}

async fn session(config: &Config, game: &mut watch::Receiver<bool>, focus: &mut Focus) -> Next {
    let mut respawns = 0;
    loop {
        let paused = focus.settled().await;
        let started = Instant::now();
        let failure = match Helper::spawn(config, paused) {
            Err(err) => Failure::Spawn(err),
            Ok(mut helper) => match helper
                .watch(game, focus, config.grace)
                .await
            {
                Watch::Ended => {
                    return helper
                        .stop(config.grace, game)
                        .await
                        .next();
                }
                Watch::Closed => return Next::Done,
                Watch::Lost(err) => return lost(&err),
                Watch::Exited(status) => Failure::Exited(status),
                Watch::Deaf(err) => match helper.stop(config.grace, game).await {
                    // A helper that exited on its own reports why, and a pipe error is only the
                    // symptom.
                    Stopped::Exited(status)
                        if status
                            .code()
                            .is_some_and(|code| code != 0) =>
                    {
                        Failure::Exited(status)
                    }
                    Stopped::Exited(_) => Failure::Pipe(err),
                    stopped => return stopped.next(),
                },
            },
        };
        if failure.no_gpu() {
            return end_of(game).await;
        }
        if started.elapsed() >= config.healthy {
            respawns = 0;
        }
        if respawns == RESPAWNS {
            warn!(%failure, "the GPU keepalive failed again, it stays off until the next game");
            return end_of(game).await;
        }
        let wait = config.backoff * 2_u32.pow(respawns);
        respawns += 1;
        warn!(%failure, ?wait, "the GPU keepalive failed, it restarts");
        tokio::select! {
            () = tokio::time::sleep(wait) => {}
            next = end_of(game) => return next,
        }
    }
}

async fn end_of(game: &mut watch::Receiver<bool>) -> Next {
    match game.wait_for(|&on| !on).await {
        Ok(_) => Next::Session,
        Err(_) => Next::Done,
    }
}

/// A helper that may still run never gets a second one beside it.
fn lost(err: &io::Error) -> Next {
    warn!(%err, "cannot wait for the GPU keepalive, it stays off");
    Next::Done
}

enum Watch {
    Ended,
    Closed,
    Exited(ExitStatus),
    /// The helper takes no more bytes on its stdin.
    Deaf(io::Error),
    Lost(io::Error),
}

enum Failure {
    Spawn(io::Error),
    Exited(ExitStatus),
    Pipe(io::Error),
}

impl Failure {
    fn no_gpu(&self) -> bool {
        matches!(self, Self::Exited(status) if status.code() == Some(i32::from(EXIT_NO_GPU)))
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Spawn(err) => write!(f, "cannot start: {err}"),
            Self::Exited(status) => write!(f, "{status}"),
            Self::Pipe(err) => write!(f, "control pipe: {err}"),
        }
    }
}

enum Stopped {
    Exited(ExitStatus),
    Closed,
    Lost(io::Error),
}

impl Stopped {
    fn next(self) -> Next {
        match self {
            Self::Exited(_) => Next::Session,
            Self::Closed => Next::Done,
            Self::Lost(err) => lost(&err),
        }
    }
}

struct Helper {
    child: Child,
    input: Option<ChildStdin>,
    /// The pause state the helper was told last.
    told: bool,
}

impl Helper {
    fn spawn(config: &Config, paused: bool) -> io::Result<Self> {
        let mut command = Command::new(&config.program);
        command.args(&config.args);
        if paused {
            command.arg(PAUSED);
        }
        command
            .env("VK_LOADER_LAYERS_DISABLE", "~all~")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .kill_on_drop(true);
        let parent = rustix::process::getpid();
        // SAFETY: the hook makes only system calls, which are safe between fork and exec.
        unsafe {
            command.pre_exec(move || {
                // The signal follows the spawning thread, a runtime worker that lives as long as
                // the shell.
                rustix::process::set_parent_process_death_signal(Some(Signal::KILL))?;
                // The parent may have died before the death signal was set.
                if rustix::process::getppid() == Some(parent) {
                    Ok(())
                } else {
                    Err(rustix::io::Errno::SRCH.into())
                }
            });
        }
        let mut child = command.spawn()?;
        let input = child.stdin.take();
        Ok(Self { child, input, told: paused })
    }

    /// A control byte waits inside the same select, so a full pipe never hides the game's end,
    /// the service's end or the helper's exit.
    async fn watch(
        &mut self,
        game: &mut watch::Receiver<bool>,
        focus: &mut Focus,
        grace: Duration,
    ) -> Watch {
        let mut want = self.told;
        let mut deadline = None;
        loop {
            let byte = if want { PAUSE } else { RESUME };
            tokio::select! {
                status = self.child.wait() => return match status {
                    Ok(status) => Watch::Exited(status),
                    Err(err) => Watch::Lost(err),
                },
                changed = game.changed() => {
                    if changed.is_err() {
                        return Watch::Closed;
                    }
                    if !*game.borrow_and_update() {
                        return Watch::Ended;
                    }
                }
                paused = focus.changed() => {
                    want = paused;
                    deadline = (want != self.told)
                        .then(|| deadline.unwrap_or_else(|| tokio::time::Instant::now() + grace));
                }
                sent = send(self.input.as_mut(), byte), if deadline.is_some() => match sent {
                    Ok(()) => {
                        self.told = want;
                        deadline = None;
                    }
                    Err(err) => return self.deaf(err),
                },
                () = tokio::time::sleep_until(deadline.unwrap_or_else(tokio::time::Instant::now)),
                    if deadline.is_some() => return self.deaf(io::ErrorKind::TimedOut.into()),
            }
        }
    }

    /// A helper that already exited goes the way of any exit, with its own status.
    fn deaf(&mut self, err: io::Error) -> Watch {
        match self.child.try_wait() {
            Ok(Some(status)) => Watch::Exited(status),
            Ok(None) => Watch::Deaf(err),
            Err(err) => Watch::Lost(err),
        }
    }

    /// SIGTERM, then SIGKILL after `grace`. Returns once the helper is reaped or the service goes.
    async fn stop(mut self, grace: Duration, game: &mut watch::Receiver<bool>) -> Stopped {
        if let Some(pid) = self
            .child
            .id()
            .and_then(|pid| Pid::from_raw(i32::try_from(pid).ok()?))
        {
            let _ = rustix::process::kill_process(pid, Signal::TERM);
        }
        self.input = None;
        let closed = async { while game.changed().await.is_ok() {} };
        tokio::pin!(closed);
        tokio::select! {
            () = &mut closed => return Stopped::Closed,
            exited = tokio::time::timeout(grace, self.child.wait()) => match exited {
                Ok(Ok(status)) => return Stopped::Exited(status),
                Ok(Err(err)) => return Stopped::Lost(err),
                Err(_) => warn!("the GPU keepalive did not stop in time, it gets SIGKILL"),
            },
        }
        // A helper stuck in the driver may never exit, so the service's end must not wait for it.
        let _ = self.child.start_kill();
        tokio::select! {
            () = closed => Stopped::Closed,
            status = self.child.wait() => match status {
                Ok(status) => Stopped::Exited(status),
                Err(err) => Stopped::Lost(err),
            },
        }
    }
}

async fn send(input: Option<&mut ChildStdin>, byte: u8) -> io::Result<()> {
    let Some(input) = input else {
        return std::future::pending().await;
    };
    match input.write(&[byte]).await? {
        0 => Err(io::ErrorKind::WriteZero.into()),
        _ => Ok(()),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focused {
    /// No Hyprland state, no focus or a window not listed yet. Hyprland's store reads an empty
    /// focus and a failed query alike.
    Unknown,
    Window {
        pid: i64,
        steam_app: bool,
    },
}

impl Focused {
    pub fn of(state: &State) -> Self {
        if !state.connected {
            return Self::Unknown;
        }
        state
            .active_window
            .and_then(|active| {
                state
                    .windows
                    .iter()
                    .find(|window| window.address == active)
            })
            .map_or(Self::Unknown, |window| Self::Window {
                pid: window.pid,
                steam_app: steam_app(&window.initial_class) || steam_app(&window.class),
            })
    }

    /// The pid of a window that pauses unless `/proc` says otherwise.
    fn candidate(self) -> Option<u32> {
        match self {
            Self::Window { pid, steam_app: false } => u32::try_from(pid)
                .ok()
                .filter(|&pid| pid > 0),
            _ => None,
        }
    }

    /// Only a readable window of user `uid` outside every game and display proxy pauses. A second
    /// user's window counts as the game, since its display bridge runs outside the game.
    pub fn paused(self, uid: u32, scanner: &mut Scanner) -> bool {
        self.candidate().is_some_and(|pid| {
            scanner.owner(pid) == Some(uid)
                && scanner
                    .comm(pid)
                    .is_some_and(|comm| !DISPLAY_PROXIES.contains(&comm))
                && scanner.in_game(pid) == Some(false)
        })
    }
}

/// Steam's class for a game's window, as Hyprland's window rules match it.
fn steam_app(class: &str) -> bool {
    class
        .strip_prefix("steam_app_")
        .is_some_and(|id| {
            !id.is_empty()
                && id
                    .bytes()
                    .all(|byte| byte.is_ascii_digit())
        })
}

type Request = (Focused, oneshot::Sender<bool>);

/// Reads `/proc` for the focus on a thread of its own. A read of a process stuck in the driver
/// can block, and the shell's runtime has only 2 blocking threads.
fn reader(proc_root: &Path, uid: u32) -> io::Result<mpsc::Sender<Request>> {
    let (tx, rx) = mpsc::channel::<Request>();
    let mut scanner = Scanner::new(proc_root);
    thread::Builder::new()
        .name(String::from("keepalive-focus"))
        .spawn(move || {
            for (focused, answer) in rx {
                let _ = answer.send(focused.paused(uid, &mut scanner));
            }
        })?;
    Ok(tx)
}

/// One read runs at a time, and an answer for an older focus is dropped.
struct Focus {
    hypr: Option<watch::Receiver<State>>,
    proc_root: PathBuf,
    uid: u32,
    reader: Option<mpsc::Sender<Request>>,
    reading: Option<(Focused, oneshot::Receiver<bool>)>,
    /// When a paused helper resumes if the read still runs.
    deadline: tokio::time::Instant,
    seen: Focused,
    paused: bool,
}

impl Focus {
    fn new(hypr: Option<watch::Receiver<State>>, proc_root: PathBuf, uid: u32) -> Self {
        Self {
            hypr,
            proc_root,
            uid,
            reader: None,
            reading: None,
            deadline: tokio::time::Instant::now(),
            seen: Focused::Unknown,
            paused: false,
        }
    }

    /// The pause state for a new helper. It runs while a read is still pending.
    async fn settled(&mut self) -> bool {
        self.update();
        if let Some((focused, answer)) = &mut self.reading {
            let focused = *focused;
            if let Ok(answer) = tokio::time::timeout(READ_WAIT, answer).await {
                self.reading = None;
                self.resolved(focused, answer.ok());
            }
        }
        if self.reading.is_some() {
            self.set(false);
        }
        self.paused
    }

    /// Returns whether the pause state changed.
    fn update(&mut self) -> bool {
        let focused = self
            .hypr
            .as_mut()
            .map_or(Focused::Unknown, |hypr| {
                Focused::of(&hypr.borrow_and_update())
            });
        if focused == self.seen {
            return false;
        }
        self.seen = focused;
        self.resolve()
    }

    fn resolve(&mut self) -> bool {
        if self.seen.candidate().is_none() || (self.reading.is_none() && !self.ask()) {
            return self.set(false);
        }
        false
    }

    fn ask(&mut self) -> bool {
        if self.reader.is_none() {
            match reader(&self.proc_root, self.uid) {
                Ok(reader) => self.reader = Some(reader),
                Err(err) => warn!(%err, "cannot read the focus, the GPU keepalive runs"),
            }
        }
        let Some(reader) = &self.reader else {
            return false;
        };
        let (tx, rx) = oneshot::channel();
        if reader.send((self.seen, tx)).is_err() {
            self.reader = None;
            return false;
        }
        self.reading = Some((self.seen, rx));
        self.deadline = tokio::time::Instant::now() + READ_WAIT;
        true
    }

    /// `None` when the reader thread is gone.
    fn resolved(&mut self, focused: Focused, answer: Option<bool>) -> bool {
        let Some(paused) = answer else {
            self.reader = None;
            return self.set(false);
        };
        if focused == self.seen { self.set(paused) } else { self.resolve() }
    }

    fn set(&mut self, paused: bool) -> bool {
        std::mem::replace(&mut self.paused, paused) != paused
    }

    async fn changed(&mut self) -> bool {
        loop {
            let changed = tokio::select! {
                (focused, answer) = answer(&mut self.reading) => {
                    self.reading = None;
                    self.resolved(focused, answer)
                }
                () = tokio::time::sleep_until(self.deadline),
                    if self.paused && self.reading.is_some() => self.set(false),
                changed = hypr_changed(self.hypr.as_mut()) => {
                    if !changed {
                        self.hypr = None;
                    }
                    self.update()
                }
            };
            if changed {
                return self.paused;
            }
        }
    }
}

async fn answer(
    reading: &mut Option<(Focused, oneshot::Receiver<bool>)>,
) -> (Focused, Option<bool>) {
    match reading {
        Some((focused, answer)) => (*focused, answer.await.ok()),
        None => std::future::pending().await,
    }
}

async fn hypr_changed(hypr: Option<&mut watch::Receiver<State>>) -> bool {
    match hypr {
        Some(hypr) => hypr.changed().await.is_ok(),
        None => std::future::pending().await,
    }
}
