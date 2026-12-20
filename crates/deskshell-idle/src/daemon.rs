//! The event loop: one task owns the machine, and every event goes through it in order.

use std::fmt;
use std::os::fd::OwnedFd;
use std::time::Duration;

use deskshell_hypr::Client;
use deskshell_system::systemd::Systemd;
use tokio::sync::mpsc;
use tracing::{debug, info, warn};
use zbus::Connection;

use crate::actions::{self, LOGIND_WAIT};
use crate::logind::{Logind, Signal};
use crate::machine::{Effect, Event, Machine};
use crate::media;
use crate::screensaver::{Input, ScreenSaver};
use crate::wayland::{self, Alive, Command, Commands};

pub struct Io {
    pub session: Connection,
    pub logind: Logind,
    pub wayland: Commands,
    pub wayland_events: mpsc::UnboundedReceiver<wayland::Event>,
    pub alive: Option<Alive>,
    pub hypr: Option<Client>,
    pub limits: Limits,
}

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub lock: Duration,
    pub idle_read: Duration,
    pub idle_retry: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            lock: actions::LOCK_LIMIT,
            idle_read: Duration::from_secs(2),
            idle_retry: Duration::from_secs(5),
        }
    }
}

pub trait Notify {
    fn ready(&mut self);
    fn watchdog(&mut self);
    fn watchdog_interval(&self) -> Option<Duration>;
}

#[derive(Debug)]
pub enum Exit {
    Setup(String),
    Wayland(String),
    SystemBus,
    SessionBus,
}

impl fmt::Display for Exit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Setup(why) => write!(f, "cannot start: {why}"),
            Self::Wayland(why) => write!(f, "lost the Wayland connection: {why}"),
            Self::SystemBus => f.write_str("lost the system bus"),
            Self::SessionBus => f.write_str("lost the session bus"),
        }
    }
}

enum Internal {
    Machine(Event),
    Inhibitor { id: u64, fd: Option<OwnedFd> },
    IdleRead { seq: u64, idle: Result<bool, String> },
    IdleRetry { token: u64 },
}

/// One `BlockInhibited` read at a time. An invalidation during a read discards its answer and
/// reads again after it, and a value from a signal makes the read's answer stale.
struct IdleReads {
    seq: u64,
    reading: bool,
    dirty: bool,
    retry: Option<u64>,
    next_token: u64,
    failures: u32,
}

struct Actions {
    session: Connection,
    systemd: Systemd,
    logind: Logind,
    hypr: Option<Client>,
    wayland: Commands,
    internal: mpsc::UnboundedSender<Internal>,
    fds: Vec<(u64, OwnedFd)>,
    limits: Limits,
}

/// Returns only when the process must exit and start again.
pub async fn run(lock_before_sleep: bool, io: Io, notify: &mut dyn Notify) -> Exit {
    let Io { session, logind, wayland, mut wayland_events, alive, hypr, limits } = io;
    let systemd = match Systemd::new(&session).await {
        Ok(systemd) => systemd,
        Err(err) => return Exit::Setup(format!("the systemd user manager: {err}")),
    };
    let (mut screensaver, mut saver_inputs) = match ScreenSaver::start(&session).await {
        Ok(started) => started,
        Err(err) => return Exit::Setup(format!("the ScreenSaver server: {err}")),
    };
    let (mut signals, _signal_task) = match logind.subscribe().await {
        Ok(subscribed) => subscribed,
        Err(err) => return Exit::Setup(format!("the logind signals: {err}")),
    };
    info!(
        session = logind.session_id(),
        "lock handling for the logind session"
    );

    let mut machine = Machine::new(lock_before_sleep);
    let mut out = Vec::with_capacity(16);
    let (internal_tx, mut internal) = mpsc::unbounded_channel();
    let mut actions = Actions {
        session,
        systemd,
        logind,
        hypr,
        wayland,
        internal: internal_tx,
        fds: Vec::with_capacity(4),
        limits,
    };
    // Read after the subscription, so no change in between is lost. Until it answers, logind
    // holds no idle inhibitor, which errs toward locking.
    let mut idle_reads =
        IdleReads { seq: 0, reading: false, dirty: false, retry: None, next_token: 0, failures: 0 };
    actions.read_idle(&mut idle_reads);
    let mut beat = alive.as_ref().map(Alive::count);
    // The first tick waits a full period, so the thread has had time to beat.
    let mut tick = notify
        .watchdog_interval()
        .map(|period| tokio::time::interval_at(tokio::time::Instant::now() + period, period));

    loop {
        for effect in out.drain(..) {
            actions.apply(effect, notify, &screensaver);
        }
        screensaver.set_active(machine.locked());
        let event = tokio::select! {
            event = wayland_events.recv() => match event {
                Some(wayland::Event::Ready { lock_notify, input_idle, locked }) => {
                    info!(lock_notify, input_idle, locked, "Wayland is ready");
                    Event::Started { locked }
                }
                Some(wayland::Event::Idled { generation, step }) => Event::Idled { generation, step },
                Some(wayland::Event::Resumed { generation, step }) => {
                    Event::Resumed { generation, step }
                }
                Some(wayland::Event::WakeIdled { id }) => Event::WakeIdled { id },
                Some(wayland::Event::WakeResumed { id }) => Event::WakeResumed { id },
                Some(wayland::Event::Locked) => Event::Locked,
                Some(wayland::Event::Unlocked) => Event::Unlocked,
                Some(wayland::Event::Synced { id }) => Event::Synced { id },
                Some(wayland::Event::Lost(why)) => return Exit::Wayland(why),
                None => return Exit::Wayland(String::from("the Wayland thread ended")),
            },
            signal = signals.recv() => match signal {
                Some(Signal::Lock) => Event::SessionLock,
                Some(Signal::Unlock) => Event::SessionUnlock,
                Some(Signal::PrepareForSleep(start)) => Event::PrepareForSleep(start),
                Some(Signal::IdleBlocked(idle)) => {
                    idle_reads.seq += 1;
                    idle_reads.failures = 0;
                    idle_reads.retry = None;
                    Event::LogindIdle(idle)
                }
                Some(Signal::IdleStale) => {
                    if idle_reads.reading {
                        idle_reads.dirty = true;
                    } else {
                        actions.read_idle(&mut idle_reads);
                    }
                    continue;
                }
                Some(Signal::Lost) | None => return Exit::SystemBus,
            },
            input = saver_inputs.recv() => match input {
                Some(Input::Lost) | None => return Exit::SessionBus,
                Some(input) => match screensaver.handle(input) {
                    Some(held) => Event::Cookies(held),
                    None => continue,
                },
            },
            Some(message) = internal.recv() => match message {
                Internal::Machine(event) => event,
                Internal::Inhibitor { id, fd } => {
                    let ok = fd.is_some();
                    if let Some(fd) = fd {
                        actions.fds.push((id, fd));
                    }
                    Event::InhibitorDone { id, ok }
                }
                Internal::IdleRead { seq, idle } => {
                    idle_reads.reading = false;
                    let dirty = std::mem::take(&mut idle_reads.dirty);
                    let fresh = seq == idle_reads.seq;
                    let failed = fresh && idle.is_err();
                    // A failure errs toward locking even when dirty. A dirty success may be stale.
                    let event = (fresh && (failed || !dirty)).then(|| match idle {
                        Ok(idle) => {
                            idle_reads.failures = 0;
                            Event::LogindIdle(idle)
                        }
                        Err(err) => {
                            idle_reads.failures += 1;
                            if idle_reads.failures == 1 {
                                warn!(%err, "cannot read BlockInhibited, it counts as no idle inhibitor until a read works");
                            } else {
                                debug!(%err, failures = idle_reads.failures, "cannot read BlockInhibited");
                            }
                            Event::LogindIdle(false)
                        }
                    });
                    if dirty {
                        actions.read_idle(&mut idle_reads);
                    } else if failed {
                        actions.retry_idle(&mut idle_reads);
                    }
                    match event {
                        Some(event) => event,
                        None => continue,
                    }
                }
                Internal::IdleRetry { token } => {
                    if idle_reads.retry == Some(token) {
                        actions.read_idle(&mut idle_reads);
                    }
                    continue;
                }
            },
            _ = next_tick(tick.as_mut()) => {
                let now = alive.as_ref().map(Alive::count);
                if now.is_some() && now == beat {
                    warn!("the Wayland thread is stuck, no watchdog ping");
                } else {
                    beat = now;
                    notify.watchdog();
                }
                continue;
            }
        };
        machine.handle(event, &mut out);
    }
}

async fn next_tick(tick: Option<&mut tokio::time::Interval>) {
    match tick {
        Some(tick) => {
            tick.tick().await;
        }
        None => std::future::pending().await,
    }
}

impl Actions {
    fn send(internal: &mpsc::UnboundedSender<Internal>, event: Event) {
        let _ = internal.send(Internal::Machine(event));
    }

    /// Bounded and outside the signal reader, so a slow read never holds back `Lock` or
    /// `PrepareForSleep`.
    fn read_idle(&self, reads: &mut IdleReads) {
        reads.reading = true;
        reads.retry = None;
        let seq = reads.seq;
        let limit = self.limits.idle_read;
        let logind = self.logind.clone();
        let internal = self.internal.clone();
        tokio::spawn(async move {
            let idle = match tokio::time::timeout(limit, logind.idle_blocked()).await {
                Ok(Ok(idle)) => Ok(idle),
                Ok(Err(err)) => Err(err.to_string()),
                Err(_) => Err(String::from("no answer in time")),
            };
            let _ = internal.send(Internal::IdleRead { seq, idle });
        });
    }

    /// An invalidation during the wait reads at once and drops this retry.
    fn retry_idle(&self, reads: &mut IdleReads) {
        reads.next_token += 1;
        let token = reads.next_token;
        reads.retry = Some(token);
        let after = self.limits.idle_retry;
        let internal = self.internal.clone();
        tokio::spawn(async move {
            tokio::time::sleep(after).await;
            let _ = internal.send(Internal::IdleRetry { token });
        });
    }

    fn apply(&mut self, effect: Effect, notify: &mut dyn Notify, screensaver: &ScreenSaver) {
        match effect {
            Effect::Ready => notify.ready(),
            Effect::Arm { generation } => self
                .wayland
                .send(Command::Arm { generation }),
            Effect::WatchWake { id } => self
                .wayland
                .send(Command::WatchWake { id }),
            Effect::EndWake { id } => self
                .wayland
                .send(Command::EndWake { id }),
            Effect::Sync { id } => self.wayland.send(Command::Sync { id }),
            Effect::StartLock { id } => {
                let systemd = self.systemd.clone();
                let internal = self.internal.clone();
                let limit = self.limits.lock;
                tokio::spawn(async move {
                    let ok = actions::lock(&systemd, limit).await;
                    Self::send(&internal, Event::LockDone { id, ok });
                });
            }
            Effect::Dpms { id, on } => match &self.hypr {
                Some(client) => {
                    let client = client.clone();
                    let internal = self.internal.clone();
                    tokio::spawn(async move {
                        let ok = actions::dpms(&client, on).await;
                        Self::send(&internal, Event::DpmsDone { id, ok });
                    });
                }
                // Without Hyprland the display step is off, and nothing needs turning on.
                None => Self::send(&self.internal, Event::DpmsDone { id, ok: on }),
            },
            Effect::Suspend => {
                let logind = self.logind.clone();
                tokio::spawn(async move { actions::suspend(&logind).await });
            }
            Effect::QueryMedia { id } => {
                let session = self.session.clone();
                let internal = self.internal.clone();
                tokio::spawn(async move {
                    let playing = media::playing(&session).await;
                    Self::send(&internal, Event::Media { id, playing });
                });
            }
            Effect::TakeInhibitor { id } => {
                let logind = self.logind.clone();
                let internal = self.internal.clone();
                tokio::spawn(async move {
                    let fd = match tokio::time::timeout(LOGIND_WAIT, logind.inhibit_sleep()).await {
                        Ok(Ok(fd)) => {
                            debug!(id, "sleep delay taken");
                            Some(fd)
                        }
                        Ok(Err(err)) => {
                            warn!(%err, "cannot take the sleep delay");
                            None
                        }
                        Err(_) => {
                            warn!("logind did not answer the sleep delay");
                            None
                        }
                    };
                    let _ = internal.send(Internal::Inhibitor { id, fd });
                });
            }
            Effect::ReleaseInhibitor { id } => {
                let before = self.fds.len();
                self.fds.retain(|(held, _)| *held != id);
                if self.fds.len() < before {
                    debug!(id, "sleep delay released");
                }
            }
            Effect::Timer { id, after } => {
                let internal = self.internal.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(after).await;
                    Self::send(&internal, Event::Timer { id });
                });
            }
            Effect::ActiveChanged(active) => screensaver.active_changed(active),
        }
    }
}
