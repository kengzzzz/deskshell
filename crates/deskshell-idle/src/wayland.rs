//! The Wayland thread: step notifications, the wake watcher and the lock notify.

use std::io;
use std::os::fd::OwnedFd;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use rustix::event::{EventfdFlags, PollFd, PollFlags};
use rustix::io::Errno;
use tokio::sync::mpsc;
use tracing::{debug, info};
use wayland_client::backend::WaylandError;
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_callback::{self, WlCallback};
use wayland_client::protocol::wl_registry::WlRegistry;
use wayland_client::protocol::wl_seat::WlSeat;
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, delegate_noop};
use wayland_protocols::ext::idle_notify::v1::client::ext_idle_notification_v1::{
    self, ExtIdleNotificationV1,
};
use wayland_protocols::ext::idle_notify::v1::client::ext_idle_notifier_v1::ExtIdleNotifierV1;
use wayland_protocols_hyprland::lock_notify::v1::client::hyprland_lock_notification_v1::{
    self, HyprlandLockNotificationV1,
};
use wayland_protocols_hyprland::lock_notify::v1::client::hyprland_lock_notifier_v1::HyprlandLockNotifierV1;

use crate::machine::Step;

/// Idles at once and sends `resumed` on the next input, so no input after "off" is missed.
pub const WAKE_TIMEOUT_MS: u32 = 1;
/// The thread wakes at least this often, so the watchdog can tell it is alive.
const POLL: Duration = Duration::from_secs(1);

/// Seconds per step. 0 makes no notification.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timeouts {
    pub lock: u32,
    pub display_off: u32,
    pub suspend: u32,
}

impl Timeouts {
    fn of(&self, step: Step) -> u32 {
        match step {
            Step::Lock => self.lock,
            Step::DisplayOff => self.display_off,
            Step::Suspend => self.suspend,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Arm { generation: u64 },
    WatchWake { id: u64 },
    EndWake { id: u64 },
    Sync { id: u64 },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Ready { lock_notify: bool, input_idle: bool, locked: bool },
    Idled { generation: u64, step: Step },
    Resumed { generation: u64, step: Step },
    WakeIdled { id: u64 },
    WakeResumed { id: u64 },
    Locked,
    Unlocked,
    Synced { id: u64 },
    Lost(String),
}

pub struct Commands {
    tx: mpsc::UnboundedSender<Command>,
    wake: Option<Arc<OwnedFd>>,
}

impl Commands {
    /// A sender with no thread behind it, for driving the event loop by hand.
    pub fn channel() -> (Self, mpsc::UnboundedReceiver<Command>) {
        let (tx, rx) = mpsc::unbounded_channel();
        (Self { tx, wake: None }, rx)
    }

    pub fn send(&self, command: Command) {
        if self.tx.send(command).is_ok()
            && let Some(wake) = &self.wake
        {
            let _ = rustix::io::write(&**wake, &1u64.to_ne_bytes());
        }
    }
}

#[derive(Clone, Default)]
pub struct Alive(Arc<AtomicU64>);

impl Alive {
    pub fn count(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }

    fn beat(&self) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}

pub struct Worker {
    pub commands: Commands,
    pub alive: Alive,
    _thread: JoinHandle<()>,
}

/// The thread ends with [`Event::Lost`] when the connection breaks or a global is missing.
pub fn spawn(timeouts: Timeouts, events: mpsc::UnboundedSender<Event>) -> io::Result<Worker> {
    let wake = Arc::new(rustix::event::eventfd(
        0,
        EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK,
    )?);
    let (tx, rx) = mpsc::unbounded_channel();
    let alive = Alive::default();
    let thread_wake = Arc::clone(&wake);
    let thread_alive = alive.clone();
    let thread = thread::Builder::new()
        .name(String::from("wayland"))
        .spawn(move || {
            let reason = match Session::connect(timeouts, events.clone()) {
                Ok(mut session) => session.run(rx, &thread_wake, &thread_alive),
                Err(reason) => reason,
            };
            let _ = events.send(Event::Lost(reason));
        })?;
    Ok(Worker { commands: Commands { tx, wake: Some(wake) }, alive, _thread: thread })
}

#[derive(Clone, Copy, Debug)]
enum Tag {
    Step { generation: u64, step: Step },
    Wake { id: u64 },
}

struct State {
    events: mpsc::UnboundedSender<Event>,
    ready: bool,
    locked: bool,
}

struct Session {
    connection: Connection,
    queue: EventQueue<State>,
    state: State,
    notifier: ExtIdleNotifierV1,
    seat: WlSeat,
    timeouts: Timeouts,
    steps: Vec<ExtIdleNotificationV1>,
    wake: Option<(u64, ExtIdleNotificationV1)>,
    _lock_notification: Option<HyprlandLockNotificationV1>,
}

impl Session {
    fn connect(timeouts: Timeouts, events: mpsc::UnboundedSender<Event>) -> Result<Self, String> {
        let connection = Connection::connect_to_env().map_err(|err| err.to_string())?;
        let (globals, mut queue) =
            registry_queue_init::<State>(&connection).map_err(|err| err.to_string())?;
        let handle = queue.handle();
        let notifier: ExtIdleNotifierV1 = globals
            .bind(&handle, 1..=2, ())
            .map_err(|err| format!("ext_idle_notifier_v1: {err}"))?;
        let seat: WlSeat = globals
            .bind(&handle, 1..=1, ())
            .map_err(|err| format!("wl_seat: {err}"))?;
        let lock_notification =
            match globals.bind::<HyprlandLockNotifierV1, _, _>(&handle, 1..=1, ()) {
                Ok(notifier) => Some(notifier.get_lock_notification(&handle, ())),
                Err(err) => {
                    info!(%err, "no hyprland_lock_notifier_v1, the lock state is unknown");
                    None
                }
            };
        let mut state = State { events, ready: false, locked: false };
        // Hyprland reports an existing lock as soon as the notification is made.
        queue
            .roundtrip(&mut state)
            .map_err(|err| err.to_string())?;
        state.ready = true;
        let input_idle = notifier.version() >= 2;
        let _ = state.events.send(Event::Ready {
            lock_notify: lock_notification.is_some(),
            input_idle,
            locked: state.locked,
        });
        Ok(Self {
            connection,
            queue,
            state,
            notifier,
            seat,
            timeouts,
            steps: Vec::with_capacity(Step::ALL.len()),
            wake: None,
            _lock_notification: lock_notification,
        })
    }

    fn run(
        &mut self,
        mut commands: mpsc::UnboundedReceiver<Command>,
        wake: &OwnedFd,
        alive: &Alive,
    ) -> String {
        let timeout = rustix::event::Timespec::try_from(POLL).ok();
        loop {
            alive.beat();
            loop {
                match commands.try_recv() {
                    Ok(command) => self.apply(command),
                    Err(mpsc::error::TryRecvError::Empty) => break,
                    Err(mpsc::error::TryRecvError::Disconnected) => {
                        return String::from("the event loop ended");
                    }
                }
            }
            if let Err(err) = self.connection.flush()
                && !matches!(&err, WaylandError::Io(io) if io.kind() == io::ErrorKind::WouldBlock)
            {
                return err.to_string();
            }
            let Some(guard) = self.queue.prepare_read() else {
                if let Err(err) = self
                    .queue
                    .dispatch_pending(&mut self.state)
                {
                    return err.to_string();
                }
                continue;
            };
            let (wayland, woken) = {
                let connection_fd = guard.connection_fd();
                let mut fds =
                    [PollFd::new(&connection_fd, PollFlags::IN), PollFd::new(wake, PollFlags::IN)];
                match rustix::event::poll(&mut fds, timeout.as_ref()) {
                    Ok(_) | Err(Errno::INTR) => {}
                    Err(err) => return format!("poll: {err}"),
                }
                (
                    !fds[0].revents().is_empty(),
                    !fds[1].revents().is_empty(),
                )
            };
            if wayland {
                if let Err(err) = guard.read()
                    && !matches!(&err, WaylandError::Io(io) if io.kind() == io::ErrorKind::WouldBlock)
                {
                    return err.to_string();
                }
            } else {
                drop(guard);
            }
            if woken {
                let mut buffer = [0u8; 8];
                let _ = rustix::io::read(wake, &mut buffer);
            }
            if let Err(err) = self
                .queue
                .dispatch_pending(&mut self.state)
            {
                return err.to_string();
            }
        }
    }

    fn apply(&mut self, command: Command) {
        let handle = self.queue.handle();
        match command {
            Command::Arm { generation } => {
                for notification in self.steps.drain(..) {
                    notification.destroy();
                }
                for step in Step::ALL {
                    let secs = self.timeouts.of(step);
                    if secs == 0 {
                        continue;
                    }
                    let notification = self.notifier.get_idle_notification(
                        secs.saturating_mul(1000),
                        &self.seat,
                        &handle,
                        Tag::Step { generation, step },
                    );
                    self.steps.push(notification);
                }
                debug!(generation, "step notifications made");
            }
            Command::WatchWake { id } => {
                if let Some((_, old)) = self.wake.take() {
                    old.destroy();
                }
                let tag = Tag::Wake { id };
                let watcher = if self.notifier.version() >= 2 {
                    self.notifier
                        .get_input_idle_notification(WAKE_TIMEOUT_MS, &self.seat, &handle, tag)
                } else {
                    self.notifier
                        .get_idle_notification(WAKE_TIMEOUT_MS, &self.seat, &handle, tag)
                };
                self.wake = Some((id, watcher));
            }
            Command::Sync { id } => {
                self.connection
                    .display()
                    .sync(&handle, id);
            }
            Command::EndWake { id } => {
                if self
                    .wake
                    .as_ref()
                    .is_some_and(|(current, _)| *current == id)
                    && let Some((_, watcher)) = self.wake.take()
                {
                    watcher.destroy();
                }
            }
        }
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        _state: &mut Self,
        _registry: &WlRegistry,
        _event: <WlRegistry as Proxy>::Event,
        _data: &GlobalListContents,
        _connection: &Connection,
        _queue: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlCallback, u64> for State {
    fn event(
        state: &mut Self,
        _callback: &WlCallback,
        event: wl_callback::Event,
        id: &u64,
        _connection: &Connection,
        _queue: &QueueHandle<Self>,
    ) {
        if let wl_callback::Event::Done { .. } = event {
            let _ = state
                .events
                .send(Event::Synced { id: *id });
        }
    }
}

delegate_noop!(State: ExtIdleNotifierV1);
delegate_noop!(State: HyprlandLockNotifierV1);
delegate_noop!(State: ignore WlSeat);

impl Dispatch<HyprlandLockNotificationV1, ()> for State {
    fn event(
        state: &mut Self,
        _notification: &HyprlandLockNotificationV1,
        event: hyprland_lock_notification_v1::Event,
        _data: &(),
        _connection: &Connection,
        _queue: &QueueHandle<Self>,
    ) {
        let locked = match event {
            hyprland_lock_notification_v1::Event::Locked => true,
            hyprland_lock_notification_v1::Event::Unlocked => false,
            _ => return,
        };
        if !state.ready {
            state.locked = locked;
            return;
        }
        let _ = state
            .events
            .send(if locked { Event::Locked } else { Event::Unlocked });
    }
}

impl Dispatch<ExtIdleNotificationV1, Tag> for State {
    fn event(
        state: &mut Self,
        _notification: &ExtIdleNotificationV1,
        event: ext_idle_notification_v1::Event,
        tag: &Tag,
        _connection: &Connection,
        _queue: &QueueHandle<Self>,
    ) {
        let idled = match event {
            ext_idle_notification_v1::Event::Idled => true,
            ext_idle_notification_v1::Event::Resumed => false,
            _ => return,
        };
        let event = match (*tag, idled) {
            (Tag::Step { generation, step }, true) => Event::Idled { generation, step },
            (Tag::Step { generation, step }, false) => Event::Resumed { generation, step },
            (Tag::Wake { id }, true) => Event::WakeIdled { id },
            (Tag::Wake { id }, false) => Event::WakeResumed { id },
        };
        let _ = state.events.send(event);
    }
}
