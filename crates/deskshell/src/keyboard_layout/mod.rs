//! A keyboard layout for each window and typing panel, and layout 0 for PINs and passwords.

mod memory;
mod plug;
mod store;

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use deskshell_hypr::{
    ActiveWindow, Address, Client, Devices, Error, LOCK_LAYOUT_MARKER, LockState, Notice,
};
use tokio::sync::broadcast::{self, error::RecvError, error::TryRecvError};
use tokio::sync::watch;
use tokio::time::{Instant, sleep};
use tracing::{debug, info, warn};

use crate::panels::Panel;
use memory::{Cause, Look, Memory, Step};

/// `0` turns the module off.
pub const ENV: &str = "DESKSHELL_KEYBOARD_LAYOUT";

/// Hyprland rebuilds the keymaps right after it sends `configreloaded`, and each starts in 0.
const RELOAD_SETTLE: Duration = Duration::from_millis(200);
/// How long the lock may take to switch or to give the layout back.
const LOCK_WAIT: Duration = Duration::from_secs(2);
const LOCK_POLL: Duration = Duration::from_millis(50);

pub fn enabled(value: Option<&OsStr>) -> bool {
    value.is_none_or(|value| value != "0")
}

/// What has the keyboard, as far as the shell knows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Holder {
    #[default]
    Window,
    Typing(Panel),
    /// Always layout 0.
    Pin,
    /// Starts in layout 0.
    Password(Prompt),
    Other,
}

/// The number tells one prompt from the next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Prompt {
    Keyring(u64),
    Wifi(u64),
}

#[derive(Debug, Clone, Copy, Default)]
struct Input {
    holder: Holder,
    locks: u64,
}

/// Dropping it stops the module.
#[derive(Debug)]
pub struct Link(watch::Sender<Input>);

impl Link {
    pub fn hold(&self, holder: Holder) {
        self.0
            .send_if_modified(|input| std::mem::replace(&mut input.holder, holder) != holder);
    }

    /// The session was locked or unlocked. After an unlock the focus can come back to the same
    /// window without an event from Hyprland.
    pub fn lock_changed(&self) {
        self.0
            .send_modify(|input| input.locks += 1);
    }
}

#[derive(Debug, Clone, Default)]
pub struct Paths {
    pub file: Option<PathBuf>,
    pub lock_marker: Option<PathBuf>,
}

impl Paths {
    pub fn in_runtime_dir(dir: Option<&OsStr>) -> Self {
        let Some(dir) = dir
            .filter(|dir| !dir.is_empty())
            .map(Path::new)
        else {
            return Self::default();
        };
        Self {
            file: Some(dir.join("deskshell/layouts.json")),
            lock_marker: Some(dir.join(LOCK_LAYOUT_MARKER)),
        }
    }
}

/// Needs the runtime's context. `notices` must be from before the store's first connect.
pub fn start(client: Client, notices: broadcast::Receiver<Notice>, paths: Paths) -> Link {
    let (sender, input) = watch::channel(Input::default());
    tokio::spawn(run(client, notices, input, paths));
    Link(sender)
}

/// What happened since the last look that went through.
#[derive(Debug, Default)]
struct Pending {
    look: bool,
    reapply: bool,
    reloaded: bool,
    lock: bool,
    /// Windows may have closed unseen.
    windows: bool,
    named: Option<String>,
}

struct Module {
    client: Client,
    paths: Paths,
    instance: String,
    memory: Memory,
    pending: Pending,
    locks: u64,
    /// While the lock's marker holds the next step back.
    waiting: Option<Instant>,
}

async fn run(
    client: Client,
    mut notices: broadcast::Receiver<Notice>,
    mut input: watch::Receiver<Input>,
    paths: Paths,
) {
    let instance = client
        .paths()
        .request
        .parent()
        .and_then(Path::file_name)
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let stored = paths
        .file
        .as_deref()
        .and_then(|file| store::load(file, &instance));
    info!(
        restored = stored.is_some(),
        "keyboard layouts per window"
    );
    let mut module = Module {
        client,
        paths,
        instance,
        memory: Memory::new(stored),
        pending: Pending::default(),
        locks: 0,
        waiting: None,
    };
    loop {
        if module.waiting.is_some() {
            sleep(LOCK_POLL).await;
        } else {
            tokio::select! {
                changed = input.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    module.pending.look = true;
                }
                notice = notices.recv() => match notice {
                    Ok(notice) => module.note(notice),
                    Err(RecvError::Lagged(_)) => module.resync(),
                    Err(RecvError::Closed) => return,
                },
            }
        }
        loop {
            match notices.try_recv() {
                Ok(notice) => module.note(notice),
                Err(TryRecvError::Lagged(_)) => module.resync(),
                Err(TryRecvError::Empty | TryRecvError::Closed) => {
                    if !std::mem::take(&mut module.pending.reloaded) {
                        break;
                    }
                    sleep(RELOAD_SETTLE).await;
                }
            }
        }
        let now = *input.borrow_and_update();
        module.pending.lock |= std::mem::replace(&mut module.locks, now.locks) != now.locks;
        module.look(now.holder).await;
    }
}

impl Module {
    fn note(&mut self, notice: Notice) {
        match notice {
            Notice::Synced => self.resync(),
            Notice::ConfigReloaded => {
                self.memory.retry_refused();
                self.pending.look = true;
                self.pending.reapply = true;
                self.pending.reloaded = true;
            }
            Notice::Focus => self.pending.look = true,
            Notice::Layout(keyboard) => {
                self.pending.look = true;
                self.pending.named = Some(keyboard);
            }
            Notice::WindowClosed(window) => {
                if self.memory.forget(window) {
                    self.save();
                }
            }
            Notice::Urgent(_)
            | Notice::OpenLayer(_)
            | Notice::CloseLayer(_)
            | Notice::Custom(_) => {}
        }
    }

    /// Events were missed, so nothing that differs now can be told from a switch by the user.
    fn resync(&mut self) {
        self.memory.retry_refused();
        self.pending.look = true;
        self.pending.reapply = true;
        self.pending.windows = true;
    }

    /// Keeps `pending` when Hyprland does not answer, so the next look still knows the cause.
    async fn look(&mut self, holder: Holder) {
        let pending = &self.pending;
        if !pending.look && !pending.lock {
            return;
        }
        if self.memory.single() && !pending.reapply {
            self.pending = Pending::default();
            return;
        }
        let state = match Snapshot::fetch(&self.client, pending.windows).await {
            Ok(state) => state,
            Err(err) => {
                warn!(%err, "cannot read the keyboards, their layouts stay as they are");
                self.waiting = None;
                return;
            }
        };
        if state.locked {
            self.waiting = None;
            self.pending =
                Pending { lock: true, windows: self.pending.windows, ..Pending::default() };
            return;
        }
        if self.lock_is_busy() {
            return;
        }
        self.waiting = None;
        let pending = std::mem::take(&mut self.pending);
        let mut save = state.open.is_some_and(|open| {
            self.memory
                .keep_windows(|window| open.contains(&ActiveWindow { address: Some(window) }))
        });
        let step = self.memory.step(
            Look {
                window: state.window,
                keyboards: &state.devices.keyboards,
                just_plugged: &plug::just_plugged,
            },
            holder,
            Cause { reapply: pending.reapply || pending.lock, named: pending.named.as_deref() },
        );
        save |= step.save;
        if save {
            self.save();
        }
        self.switch(step).await;
    }

    /// The lock writes its marker, then switches every keyboard to 0. It removes the marker once it
    /// has given the layout back after the unlock. Both switches would look like the user's.
    fn lock_is_busy(&mut self) -> bool {
        let written = self
            .paths
            .lock_marker
            .as_deref()
            .and_then(|marker| marker.metadata().ok())
            .and_then(|marker| marker.modified().ok());
        let Some(written) = written else {
            return false;
        };
        let new = SystemTime::now()
            .duration_since(written)
            .map_or(true, |age| age < LOCK_WAIT);
        if !new && !self.pending.lock {
            return false;
        }
        self.waiting
            .get_or_insert_with(Instant::now)
            .elapsed()
            < LOCK_WAIT
    }

    async fn switch(&mut self, step: Step) {
        if step.switch.is_empty() {
            return;
        }
        let layout = step.layout;
        let commands: Vec<String> = step
            .switch
            .iter()
            .map(|(_, name)| format!("/switchxkblayout {name} {layout}"))
            .collect();
        let commands: Vec<&str> = commands
            .iter()
            .map(String::as_str)
            .collect();
        debug!(
            layout,
            keyboards = commands.len(),
            "switching the layout"
        );
        match self.client.batch(&commands).await {
            Ok(replies) => {
                for ((address, name), reply) in step.switch.iter().zip(replies.parts()) {
                    let reply = reply.trim();
                    if reply != "ok" {
                        warn!(keyboard = %name, layout, reply, "Hyprland did not switch this keyboard");
                        self.memory.refuse(*address);
                    }
                }
            }
            Err(err) => {
                warn!(%err, layout, "cannot switch the keyboard layout");
                self.pending.reapply = true;
            }
        }
    }

    fn save(&self) {
        let Some(file) = &self.paths.file else {
            return;
        };
        if let Err(err) = store::save(
            file,
            &self.instance,
            self.memory.layouts(),
            self.memory.saved(),
        ) {
            warn!(file = %file.display(), %err, "cannot keep the keyboard layouts for a restart");
        }
    }
}

struct Snapshot {
    locked: bool,
    window: Option<Address>,
    devices: Devices,
    open: Option<Vec<ActiveWindow>>,
}

impl Snapshot {
    async fn fetch(client: &Client, windows: bool) -> Result<Self, Error> {
        const COMMANDS: [&str; 4] = ["j/locked", "j/activewindow", "j/devices", "j/clients"];
        let commands = if windows { &COMMANDS[..] } else { &COMMANDS[..3] };
        let batch = client.batch(commands).await?;
        let mut parts = batch.parts();
        let mut next = || parts.next().unwrap_or_default();
        let lock: LockState = serde_json::from_str(next())?;
        // Plain text or `{}` when no window is active.
        let window = serde_json::from_str::<ActiveWindow>(next())
            .ok()
            .and_then(|window| window.address);
        let devices = serde_json::from_str(next())?;
        let open = if windows { Some(serde_json::from_str(next())?) } else { None };
        Ok(Self { locked: lock.locked, window, devices, open })
    }
}

#[cfg(test)]
mod tests;
