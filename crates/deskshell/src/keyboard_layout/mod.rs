//! A keyboard layout for each window and typing panel, and layout 0 for PINs and passwords.

mod memory;
mod plug;
mod store;

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use deskshell_hypr::{
    ActiveWindow, Address, Batch, Client, Devices, Error, LOCK_LAYOUT_MARKER, LockState, Notice,
};
use tokio::sync::broadcast::{self, error::RecvError, error::TryRecvError};
use tokio::sync::watch;
use tokio::time::{Instant, sleep, sleep_until};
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
/// The next look finds the session locked and switches nothing, so this cannot be left to it.
const BACK_TRIES: u32 = 3;
/// After Hyprland did not answer. The first doubles up to the second.
const RETRY: [Duration; 2] = [Duration::from_millis(250), Duration::from_secs(5)];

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
    /// Counts the changes of `holder`, so one that went away and came back is seen.
    changes: u64,
    locks: u64,
}

/// Dropping it stops the module.
#[derive(Debug)]
pub struct Link(watch::Sender<Input>);

impl Link {
    pub fn hold(&self, holder: Holder) {
        self.0.send_if_modified(|input| {
            let changed = std::mem::replace(&mut input.holder, holder) != holder;
            input.changes += u64::from(changed);
            changed
        });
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
    /// What differs now may not be a switch by the user, so nothing is saved.
    reapply: bool,
    reloaded: bool,
    rebuilt: bool,
    lock: bool,
    /// Windows may have closed unseen.
    windows: bool,
    named: Option<String>,
}

#[derive(Debug, Clone, Copy)]
struct Retry {
    at: Instant,
    delay: Duration,
}

struct Module {
    client: Client,
    paths: Paths,
    instance: String,
    memory: Memory,
    /// The active one of the last look.
    window: Option<Address>,
    pending: Pending,
    seen: Input,
    retry: Option<Retry>,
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
        window: None,
        pending: Pending::default(),
        seen: Input::default(),
        retry: None,
        waiting: None,
    };
    loop {
        let wake = module.wake_at();
        tokio::select! {
            changed = input.changed() => {
                if changed.is_err() {
                    return;
                }
            }
            notice = notices.recv() => match notice {
                Ok(notice) => module.note(notice),
                Err(RecvError::Lagged(_)) => module.resync(),
                Err(RecvError::Closed) => return,
            },
            () = sleep_until(wake.unwrap_or_else(Instant::now)), if wake.is_some() => {}
        }
        module.drain(&mut notices);
        while std::mem::take(&mut module.pending.reloaded) {
            sleep(RELOAD_SETTLE).await;
            module.drain(&mut notices);
        }
        // Whatever woke this, the watch counts as read now, so the change is noted here.
        let now = *input.borrow_and_update();
        let seen = std::mem::replace(&mut module.seen, now);
        if seen.locks != now.locks {
            module.news();
            module.pending.lock = true;
            module.memory.start_over();
        }
        if seen.changes != now.changes {
            module.news();
            module.pending.reapply = true;
            module.memory.start_over();
        }
        module.look(&input, &mut notices).await;
    }
}

impl Module {
    /// When to look again without an event.
    fn wake_at(&self) -> Option<Instant> {
        if !self.pending.look {
            return None;
        }
        Some(match (self.waiting, self.retry) {
            (Some(_), _) => Instant::now() + LOCK_POLL,
            (None, Some(retry)) => retry.at,
            (None, None) => Instant::now(),
        })
    }

    /// Something that matters happened, so a failed look is tried again at once.
    fn news(&mut self) {
        self.pending.look = true;
        self.retry = None;
    }

    fn drain(&mut self, notices: &mut broadcast::Receiver<Notice>) {
        loop {
            match notices.try_recv() {
                Ok(notice) => self.note(notice),
                Err(TryRecvError::Lagged(_)) => self.resync(),
                Err(TryRecvError::Empty | TryRecvError::Closed) => return,
            }
        }
    }

    fn note(&mut self, notice: Notice) {
        match notice {
            // A reload may be among what the connection missed.
            Notice::Synced => {
                self.resync();
                self.pending.rebuilt = true;
            }
            Notice::ConfigReloaded => {
                self.memory.retry_refused();
                self.news();
                self.pending.reapply = true;
                self.pending.reloaded = true;
                self.pending.rebuilt = true;
            }
            // The same window may be back already, with a switch made in the one between.
            Notice::Focus => {
                self.news();
                self.pending.reapply = true;
            }
            Notice::Layout(keyboard) => {
                self.news();
                self.pending.named = Some(keyboard);
            }
            Notice::WindowClosed(window) => {
                if self.memory.forget(window) {
                    self.save();
                }
                if self.window == Some(window) {
                    self.news();
                }
            }
            Notice::Urgent(_)
            | Notice::OpenLayer(_)
            | Notice::CloseLayer(_)
            | Notice::Custom(_) => {}
        }
    }

    /// Does not count as a rebuild: with many keyboards the switches for one could cause the next lag.
    fn resync(&mut self) {
        self.memory.retry_refused();
        self.news();
        self.pending.reapply = true;
        self.pending.windows = true;
    }

    /// Keeps `pending` until a look goes through, so the next one still knows the cause.
    async fn look(
        &mut self,
        input: &watch::Receiver<Input>,
        notices: &mut broadcast::Receiver<Notice>,
    ) {
        let pending = &self.pending;
        if !pending.look
            || self
                .retry
                .is_some_and(|retry| Instant::now() < retry.at)
        {
            return;
        }
        // A layout event can come from a new keyboard with more layouts.
        let same_keyboards = !pending.rebuilt && !pending.windows && pending.named.is_none();
        if self.memory.single() && same_keyboards {
            self.pending = Pending::default();
            self.waiting = None;
            self.retry = None;
            return;
        }
        // Before and after, because the lock can give the layout back or start in between.
        let marker = self.marker();
        let state = match Snapshot::fetch(&self.client, pending.windows).await {
            Ok(state) => state,
            Err(err) => {
                warn!(%err, "cannot read the keyboards");
                self.waiting = None;
                self.try_again();
                return;
            }
        };
        if state.locked {
            self.waiting = None;
            self.retry = None;
            self.memory.start_over();
            self.pending.lock = true;
            self.pending.look = false;
            return;
        }
        if self.lock_is_busy(marker.or_else(|| self.marker())) {
            return;
        }
        self.waiting = None;
        self.window = state.window;
        // What came in meanwhile may be about the time before or after the reply, so look again.
        self.pending.look = false;
        self.drain(notices);
        let outdated = std::mem::replace(&mut self.pending.look, true);
        if outdated || input.has_changed().unwrap_or(false) {
            return;
        }
        let pending = std::mem::take(&mut self.pending);
        let mut save = state.open.is_some_and(|open| {
            self.memory
                .keep_windows(|window| open.contains(&ActiveWindow { address: Some(window) }))
        });
        let step = self.memory.step(
            Look {
                window: state.window,
                keyboards: &state.devices.keyboards,
                plugged: &plug::just_plugged(),
            },
            self.seen.holder,
            Cause {
                reapply: pending.reapply || pending.lock,
                rebuilt: pending.rebuilt,
                named: pending.named.as_deref(),
            },
        );
        save |= step.save;
        if save {
            self.save();
        }
        match self
            .switch(&step, pending.rebuilt)
            .await
        {
            Ok(()) => self.retry = None,
            Err(err) => {
                warn!(%err, layout = step.layout, "cannot switch the keyboard layout");
                self.pending.look = true;
                self.pending.reapply = true;
                self.pending.rebuilt = pending.rebuilt;
                self.try_again();
            }
        }
    }

    fn try_again(&mut self) {
        let [first, last] = RETRY;
        let delay = self
            .retry
            .map_or(first, |retry| (retry.delay * 2).min(last));
        self.retry = Some(Retry { at: Instant::now() + delay, delay });
    }

    /// When the lock wrote its marker.
    fn marker(&self) -> Option<SystemTime> {
        self.paths
            .lock_marker
            .as_deref()?
            .metadata()
            .ok()?
            .modified()
            .ok()
    }

    /// The lock writes its marker, then switches every keyboard to 0. It removes the marker once it
    /// has given the layout back after the unlock. Both switches would look like the user's.
    fn lock_is_busy(&mut self, marker: Option<SystemTime>) -> bool {
        let Some(written) = marker else {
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

    async fn switch(&mut self, step: &Step, rebuilt: bool) -> Result<(), Error> {
        if step.switch.is_empty() {
            return Ok(());
        }
        let layout = step.layout;
        debug!(
            layout,
            keyboards = step.switch.len(),
            "switching the layout"
        );
        let to = |layout: u32| {
            step.switch
                .iter()
                .map(move |(_, name)| format!("/switchxkblayout {name} {layout}"))
        };
        // After a rebuild Hyprland still counts the old layout as sent, so going straight back to it
        // tells the programs nothing. One batch, so no key comes between.
        let detour = if rebuilt && layout != 0 { step.switch.len() } else { 0 };
        let mut commands = Vec::with_capacity(detour + step.switch.len() + 1);
        commands.extend(to(0).take(detour));
        commands.extend(to(layout));
        commands.push(String::from("j/locked"));
        let replies = self.batch(&commands).await?;
        let mut replies = replies.parts().skip(detour);
        for ((address, name), reply) in step.switch.iter().zip(&mut replies) {
            let reply = reply.trim();
            if reply != "ok" {
                warn!(keyboard = %name, layout, reply, "Hyprland did not switch this keyboard");
                self.memory.refuse(*address);
            }
        }
        // The session was locked between the look and the switch, and the lock may not notice.
        let locked = replies
            .next()
            .and_then(|reply| serde_json::from_str::<LockState>(reply).ok())
            .is_some_and(|lock| lock.locked);
        if locked && layout != 0 {
            let back: Vec<String> = to(0).collect();
            for _ in 0..BACK_TRIES {
                match self.batch(&back).await {
                    Ok(_) => break,
                    Err(err) => warn!(%err, "cannot switch the layout back under the lock"),
                }
            }
        }
        Ok(())
    }

    async fn batch(&self, commands: &[String]) -> Result<Batch, Error> {
        let commands: Vec<&str> = commands
            .iter()
            .map(String::as_str)
            .collect();
        self.client.batch(&commands).await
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
