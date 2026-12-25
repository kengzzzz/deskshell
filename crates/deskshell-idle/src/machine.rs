//! The idle state machine. Every decision lives here, with no I/O and no clocks.

use std::mem;
use std::time::Duration;

use tracing::{debug, info, warn};

/// The waits after each failed lock start. Five starts never fit in the lock unit's start limit
/// window of 10 s, so the retries never trip it.
pub const LOCK_RETRIES: [Duration; 5] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
    Duration::from_secs(8),
    Duration::from_secs(16),
];
pub const LOCK_RETRY_LATER: Duration = Duration::from_secs(30);
pub const MEDIA_POLL: Duration = Duration::from_secs(30);
/// The waits after a failed DPMS "on" or a refused sleep delay.
pub const SHORT_RETRIES: [Duration; 3] =
    [Duration::from_secs(1), Duration::from_secs(2), Duration::from_secs(4)];
pub const SHORT_RETRY_LATER: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Step {
    Lock,
    DisplayOff,
    Suspend,
}

impl Step {
    pub const ALL: [Self; 3] = [Self::Lock, Self::DisplayOff, Self::Suspend];

    pub fn name(self) -> &'static str {
        match self {
            Self::Lock => "lock",
            Self::DisplayOff => "display off",
            Self::Suspend => "suspend",
        }
    }

    fn index(self) -> usize {
        self as usize
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// The Wayland side is up. `locked` is the lock notify's state at start.
    Started {
        locked: bool,
    },
    Idled {
        generation: u64,
        step: Step,
    },
    Resumed {
        generation: u64,
        step: Step,
    },
    WakeIdled {
        id: u64,
    },
    WakeResumed {
        id: u64,
    },
    Locked,
    Unlocked,
    /// The compositor answered a sync. Every Wayland event sent before it has been delivered.
    Synced {
        id: u64,
    },
    SessionLock,
    SessionUnlock,
    PrepareForSleep(bool),
    LogindIdle(bool),
    Cookies(bool),
    Media {
        id: u64,
        playing: bool,
    },
    LockDone {
        id: u64,
        ok: bool,
    },
    DpmsDone {
        id: u64,
        ok: bool,
    },
    InhibitorDone {
        id: u64,
        ok: bool,
    },
    Timer {
        id: u64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    /// Lock handling is up: the first sleep delay is held or was refused, or none is needed.
    Ready,
    Arm {
        generation: u64,
    },
    StartLock {
        id: u64,
    },
    WatchWake {
        id: u64,
    },
    EndWake {
        id: u64,
    },
    Dpms {
        id: u64,
        on: bool,
    },
    /// Ask the compositor for a sync, answered with [`Event::Synced`].
    Sync {
        id: u64,
    },
    Suspend,
    QueryMedia {
        id: u64,
    },
    TakeInhibitor {
        id: u64,
    },
    ReleaseInhibitor {
        id: u64,
    },
    Timer {
        id: u64,
        after: Duration,
    },
    ActiveChanged(bool),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct StepState {
    idled: bool,
    ran: bool,
    skipped: bool,
    media: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source {
    Idle,
    Session,
    Sleep,
    Resume,
}

#[derive(Debug)]
struct Attempt {
    call: Option<u64>,
    /// The unlock count when the call went out. A success after a later unlock proves nothing.
    call_unlocks: u64,
    timer: Option<u64>,
    failures: usize,
    /// Only idle steps asked for it, so input ends its retries.
    until_input: bool,
    retries: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Display {
    On,
    /// The wake watcher is made. The display goes off once it idles.
    Waiting {
        wake: u64,
    },
    Off {
        wake: u64,
    },
    /// "on" is wanted and has not worked yet. Input sends it again at once.
    Waking {
        wake: u64,
    },
}

/// One DPMS call in flight at a time. When it ends, the latest wanted state goes out if it
/// differs, so an "off" never lands after an "on".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Dpms {
    want_on: bool,
    call: Option<(u64, bool)>,
    retry: Option<u64>,
    failures: usize,
    /// Input sent "on" again during this retry wait. Its result leaves the timer and the backoff.
    hurried: bool,
}

/// The one sleep delay, held or on its way. It closes only during a sleep, on confirmed proof.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Delay {
    id: u64,
    held: bool,
}

/// A sync sent after proof of the lock during a sleep. An `unlocked` before its answer voids it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Barrier {
    id: u64,
    unlocked: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Startup {
    Waiting,
    /// READY waits for the first take to end, after the resume if a sleep came first.
    Taking,
    Done,
}

#[derive(Debug)]
pub struct Machine {
    lock_before_sleep: bool,
    startup: Startup,
    locked: bool,
    /// Locked since before this daemon started, as at boot. Nobody may be there yet to wake the PC,
    /// and the greeter never suspends either.
    never_unlocked: bool,
    generation: u64,
    steps: [StepState; 3],
    skip_pending: bool,
    rearm_query: Option<u64>,
    poll_timer: Option<u64>,
    cookies: bool,
    logind_idle: bool,
    lock: Option<Attempt>,
    unlocks: u64,
    lock_syncs: Vec<u64>,
    suspend_waits: bool,
    display: Display,
    dpms: Dpms,
    delay: Option<Delay>,
    sleeping: bool,
    sleep_proven: bool,
    barrier: Option<Barrier>,
    inhibit_retry: Option<u64>,
    inhibit_failures: usize,
    next_id: u64,
}

fn bump(next: &mut u64) -> u64 {
    *next += 1;
    *next
}

pub fn retry_delay(failures: usize) -> Duration {
    LOCK_RETRIES
        .get(failures)
        .copied()
        .unwrap_or(LOCK_RETRY_LATER)
}

pub fn short_retry(failures: usize) -> Duration {
    SHORT_RETRIES
        .get(failures)
        .copied()
        .unwrap_or(SHORT_RETRY_LATER)
}

impl Machine {
    pub fn new(lock_before_sleep: bool) -> Self {
        Self {
            lock_before_sleep,
            startup: Startup::Waiting,
            locked: false,
            never_unlocked: false,
            generation: 0,
            steps: [StepState::default(); 3],
            skip_pending: false,
            rearm_query: None,
            poll_timer: None,
            cookies: false,
            logind_idle: false,
            lock: None,
            unlocks: 0,
            lock_syncs: Vec::with_capacity(2),
            suspend_waits: false,
            display: Display::On,
            dpms: Dpms { want_on: true, call: None, retry: None, failures: 0, hurried: false },
            delay: None,
            sleeping: false,
            sleep_proven: false,
            barrier: None,
            inhibit_retry: None,
            inhibit_failures: 0,
            next_id: 0,
        }
    }

    pub fn locked(&self) -> bool {
        self.locked
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn handle(&mut self, event: Event, out: &mut Vec<Effect>) {
        match event {
            Event::Started { locked } => self.started(locked, out),
            Event::Idled { generation, step } => self.idled(generation, step, out),
            Event::Resumed { generation, step } => self.resumed(generation, step, out),
            Event::WakeIdled { id } => self.wake_idled(id, out),
            Event::WakeResumed { id } => self.wake_resumed(id, out),
            Event::Locked => self.on_locked(out),
            Event::Unlocked => self.on_unlocked(out),
            Event::Synced { id } => self.synced(id, out),
            Event::SessionLock => self.session_lock(out),
            Event::SessionUnlock => info!("logind sent Unlock, which nothing here acts on"),
            Event::PrepareForSleep(true) => self.before_sleep(out),
            Event::PrepareForSleep(false) => self.after_sleep(out),
            Event::LogindIdle(idle) => self.logind_idle(idle, out),
            Event::Cookies(held) => self.cookies(held, out),
            Event::Media { id, playing } => self.media(id, playing, out),
            Event::LockDone { id, ok } => self.lock_done(id, ok, out),
            Event::DpmsDone { id, ok } => self.dpms_done(id, ok, out),
            Event::InhibitorDone { id, ok } => self.inhibitor_done(id, ok, out),
            Event::Timer { id } => self.timer(id, out),
        }
    }

    fn id(&mut self) -> u64 {
        bump(&mut self.next_id)
    }

    fn busy(&self) -> bool {
        self.cookies || self.logind_idle
    }

    fn started(&mut self, locked: bool, out: &mut Vec<Effect>) {
        if self.startup != Startup::Waiting {
            return;
        }
        self.locked = locked;
        self.never_unlocked = locked;
        self.arm(out);
        // A restart while the display was off must not leave it off.
        self.set_power(true, out);
        self.startup = Startup::Taking;
        self.take_standby(out);
        self.check_ready(out);
    }

    fn check_ready(&mut self, out: &mut Vec<Effect>) {
        if self.startup != Startup::Taking {
            return;
        }
        let ready = !self.lock_before_sleep
            || (!self.sleeping
                && match self.delay {
                    Some(delay) => delay.held,
                    None => self.inhibit_retry.is_some(),
                });
        if ready {
            self.startup = Startup::Done;
            out.push(Effect::Ready);
        }
    }

    fn arm(&mut self, out: &mut Vec<Effect>) {
        self.generation += 1;
        self.steps = [StepState::default(); 3];
        self.skip_pending = false;
        self.rearm_query = None;
        self.poll_timer = None;
        if mem::take(&mut self.suspend_waits) {
            info!("the steps count again from now, so the suspend step stops");
        }
        if matches!(self.display, Display::Waiting { .. }) {
            info!("the steps count again from now, so the display stays on");
            self.end_watcher(out);
        }
        out.push(Effect::Arm { generation: self.generation });
    }

    fn idled(&mut self, generation: u64, step: Step, out: &mut Vec<Effect>) {
        if generation != self.generation {
            debug!(
                generation,
                step = step.name(),
                "idled from an old generation"
            );
            return;
        }
        let state = &mut self.steps[step.index()];
        if state.idled {
            return;
        }
        state.idled = true;
        self.due(step, out);
    }

    fn due(&mut self, step: Step, out: &mut Vec<Effect>) {
        if step == Step::Lock && self.locked {
            debug!("the lock step came due while locked");
            self.steps[step.index()].ran = true;
            return;
        }
        if self.busy() {
            self.skip(step, false, out);
            return;
        }
        let id = self.id();
        self.steps[step.index()].media = Some(id);
        out.push(Effect::QueryMedia { id });
    }

    fn skip(&mut self, step: Step, media: bool, out: &mut Vec<Effect>) {
        info!(
            step = step.name(),
            cookies = self.cookies,
            logind = self.logind_idle,
            media,
            "busy, the step is skipped"
        );
        self.steps[step.index()].skipped = true;
        self.skip_pending = true;
        if media {
            self.poll(out);
        }
    }

    fn poll(&mut self, out: &mut Vec<Effect>) {
        if self.poll_timer.is_some() {
            return;
        }
        let id = self.id();
        self.poll_timer = Some(id);
        out.push(Effect::Timer { id, after: MEDIA_POLL });
    }

    fn media(&mut self, id: u64, playing: bool, out: &mut Vec<Effect>) {
        if let Some(step) = Step::ALL
            .into_iter()
            .find(|step| self.steps[step.index()].media == Some(id))
        {
            self.steps[step.index()].media = None;
            if step == Step::Lock && self.locked {
                self.steps[step.index()].ran = true;
            } else if self.busy() || playing {
                self.skip(step, playing, out);
            } else {
                self.run(step, out);
            }
            return;
        }
        if self.rearm_query != Some(id) {
            return;
        }
        self.rearm_query = None;
        if !self.skip_pending {
            return;
        }
        if playing {
            self.poll(out);
        } else if !self.busy() {
            info!("the busy reasons ended, every step counts again from now");
            self.arm(out);
        }
    }

    fn rearm_check(&mut self, out: &mut Vec<Effect>) {
        if self.rearm_query.is_some() {
            return;
        }
        let id = self.id();
        self.rearm_query = Some(id);
        out.push(Effect::QueryMedia { id });
    }

    fn busy_changed(&mut self, out: &mut Vec<Effect>) {
        if self.skip_pending && !self.busy() {
            self.rearm_check(out);
        }
    }

    fn cookies(&mut self, held: bool, out: &mut Vec<Effect>) {
        if self.cookies == held {
            return;
        }
        self.cookies = held;
        if !held {
            self.busy_changed(out);
        }
    }

    fn logind_idle(&mut self, idle: bool, out: &mut Vec<Effect>) {
        if self.logind_idle == idle {
            return;
        }
        info!(idle, "logind's idle inhibitor changed");
        self.logind_idle = idle;
        if !idle {
            self.busy_changed(out);
        }
    }

    fn run(&mut self, step: Step, out: &mut Vec<Effect>) {
        self.steps[step.index()].ran = true;
        match step {
            Step::Lock => {
                info!("idle, locking");
                self.request_lock(Source::Idle, out);
            }
            Step::DisplayOff => self.display_off(out),
            Step::Suspend if self.lock_before_sleep && !self.locked => {
                info!("idle, locking before the suspend");
                self.suspend_waits = true;
                self.request_lock(Source::Idle, out);
            }
            Step::Suspend if self.never_unlocked => {
                info!("idle, but there was no unlock yet, so no suspend");
            }
            Step::Suspend => {
                info!("idle, suspending");
                out.push(Effect::Suspend);
            }
        }
    }

    fn resumed(&mut self, generation: u64, step: Step, out: &mut Vec<Effect>) {
        if generation != self.generation {
            return;
        }
        self.steps[step.index()] = StepState::default();
        self.input(out);
    }

    fn input(&mut self, out: &mut Vec<Effect>) {
        self.skip_pending = false;
        self.rearm_query = None;
        self.poll_timer = None;
        if mem::take(&mut self.suspend_waits) {
            info!("input, the suspend step stops");
        }
        if let Some(attempt) = &mut self.lock
            && attempt.until_input
        {
            if attempt.call.is_some() {
                attempt.retries = false;
            } else {
                info!("input, the lock retries stop");
                self.lock = None;
            }
        }
        if matches!(self.display, Display::Waiting { .. }) {
            info!("input, the display stays on");
            self.end_watcher(out);
        }
        self.hurry_on(out);
    }

    fn request_lock(&mut self, source: Source, out: &mut Vec<Effect>) {
        let attempt = self.lock.get_or_insert(Attempt {
            call: None,
            call_unlocks: 0,
            timer: None,
            failures: 0,
            until_input: true,
            retries: true,
        });
        attempt.retries = true;
        if source != Source::Idle {
            attempt.until_input = false;
        }
        if attempt.call.is_none() {
            self.start_lock(out);
        }
    }

    fn start_lock(&mut self, out: &mut Vec<Effect>) {
        let id = bump(&mut self.next_id);
        if let Some(attempt) = &mut self.lock {
            attempt.call = Some(id);
            attempt.call_unlocks = self.unlocks;
            attempt.timer = None;
        }
        out.push(Effect::StartLock { id });
    }

    fn lock_done(&mut self, id: u64, ok: bool, out: &mut Vec<Effect>) {
        let Some(attempt) = self
            .lock
            .as_mut()
            .filter(|attempt| attempt.call == Some(id))
        else {
            debug!(id, ok, "a lock start result from an old attempt");
            return;
        };
        attempt.call = None;
        if ok && attempt.call_unlocks != self.unlocks {
            if self.sleeping {
                info!("a lock start from before an unlock proves nothing, starting it again");
                self.start_lock(out);
            } else {
                debug!("a lock start from before an unlock");
                self.lock = None;
            }
            return;
        }
        if ok {
            info!("the lock is up");
            self.lock = None;
            self.sleep_proof(out);
            if mem::take(&mut self.suspend_waits) {
                out.push(Effect::Suspend);
            }
            return;
        }
        if mem::take(&mut self.suspend_waits) {
            warn!("the lock did not come up, so the suspend step does not suspend");
        }
        if !attempt.retries {
            self.lock = None;
            return;
        }
        let after = retry_delay(attempt.failures);
        attempt.failures += 1;
        let timer = bump(&mut self.next_id);
        attempt.timer = Some(timer);
        warn!(
            retry_ms = after.as_millis(),
            "the lock did not come up, trying again"
        );
        out.push(Effect::Timer { id: timer, after });
    }

    fn timer(&mut self, id: u64, out: &mut Vec<Effect>) {
        if self.poll_timer == Some(id) {
            self.poll_timer = None;
            if self.skip_pending && !self.busy() {
                self.rearm_check(out);
            }
            return;
        }
        if self.inhibit_retry == Some(id) {
            self.inhibit_retry = None;
            self.take_standby(out);
            return;
        }
        if self.dpms.retry == Some(id) {
            self.dpms.retry = None;
            self.dpms.hurried = false;
            if self.dpms.want_on && self.dpms.call.is_none() {
                self.send_dpms(out);
            }
            return;
        }
        if self
            .lock
            .as_ref()
            .is_some_and(|attempt| attempt.timer == Some(id))
        {
            self.start_lock(out);
        }
    }

    /// The watcher resets on input before it idles, so the display goes off only once it has
    /// idled. Otherwise the first key could be lost.
    fn display_off(&mut self, out: &mut Vec<Effect>) {
        if matches!(self.display, Display::Waking { .. }) {
            self.end_watcher(out);
        }
        if self.display != Display::On {
            return;
        }
        info!("idle, the display goes off once the wake watcher idles");
        let wake = self.id();
        self.display = Display::Waiting { wake };
        out.push(Effect::WatchWake { id: wake });
    }

    fn wake_idled(&mut self, id: u64, out: &mut Vec<Effect>) {
        if self.display == (Display::Waiting { wake: id }) {
            info!("idle, turning the display off");
            self.display = Display::Off { wake: id };
            self.set_power(false, out);
        }
    }

    fn wake_resumed(&mut self, id: u64, out: &mut Vec<Effect>) {
        match self.display {
            Display::Off { wake } if wake == id => {
                info!("input, turning the display on");
                self.end_watcher(out);
                self.set_power(true, out);
            }
            Display::Waking { wake } if wake == id => self.hurry_on(out),
            Display::Waiting { wake } if wake == id => self.end_watcher(out),
            _ => {}
        }
    }

    fn hurry_on(&mut self, out: &mut Vec<Effect>) {
        if self.dpms.retry.is_some()
            && !self.dpms.hurried
            && self.dpms.want_on
            && self.dpms.call.is_none()
        {
            info!("input, turning the display on again now");
            self.dpms.hurried = true;
            self.send_dpms(out);
        }
    }

    fn end_watcher(&mut self, out: &mut Vec<Effect>) {
        if let Display::Waiting { wake } | Display::Off { wake } | Display::Waking { wake } =
            self.display
        {
            out.push(Effect::EndWake { id: wake });
            self.display = Display::On;
        }
    }

    fn set_power(&mut self, on: bool, out: &mut Vec<Effect>) {
        self.dpms.want_on = on;
        self.dpms.retry = None;
        self.dpms.hurried = false;
        if self.dpms.call.is_none() {
            self.send_dpms(out);
        }
    }

    fn send_dpms(&mut self, out: &mut Vec<Effect>) {
        let id = bump(&mut self.next_id);
        let on = self.dpms.want_on;
        self.dpms.call = Some((id, on));
        out.push(Effect::Dpms { id, on });
    }

    fn dpms_done(&mut self, id: u64, ok: bool, out: &mut Vec<Effect>) {
        let Some((_, on)) = self
            .dpms
            .call
            .filter(|(call, _)| *call == id)
        else {
            return;
        };
        self.dpms.call = None;
        if ok {
            self.dpms.failures = 0;
            self.dpms.retry = None;
            self.dpms.hurried = false;
            if self.dpms.want_on != on {
                self.send_dpms(out);
            } else if on && matches!(self.display, Display::Waking { .. }) {
                self.end_watcher(out);
            }
            return;
        }
        if !on {
            warn!("the display did not turn off, so it turns on");
            self.end_watcher(out);
            self.dpms.want_on = true;
            self.send_dpms(out);
            return;
        }
        if !self.dpms.want_on {
            self.send_dpms(out);
            return;
        }
        if self.dpms.hurried && self.dpms.retry.is_some() {
            return;
        }
        if self.display == Display::On {
            let wake = self.id();
            self.display = Display::Waking { wake };
            out.push(Effect::WatchWake { id: wake });
        }
        let after = short_retry(self.dpms.failures);
        self.dpms.failures += 1;
        let timer = self.id();
        self.dpms.retry = Some(timer);
        warn!(
            retry_ms = after.as_millis(),
            "the display did not turn on, trying again"
        );
        out.push(Effect::Timer { id: timer, after });
    }

    fn on_locked(&mut self, out: &mut Vec<Effect>) {
        if self.locked {
            return;
        }
        info!("the session is locked");
        self.locked = true;
        out.push(Effect::ActiveChanged(true));
        self.sleep_proof(out);
        self.lock = None;
        if mem::take(&mut self.suspend_waits) {
            out.push(Effect::Suspend);
        }
    }

    fn on_unlocked(&mut self, out: &mut Vec<Effect>) {
        self.unlocks += 1;
        if let Some(barrier) = &mut self.barrier {
            barrier.unlocked = true;
        }
        self.sleep_proven = false;
        if !self.locked {
            return;
        }
        info!("the session is unlocked, every step counts again from now");
        self.locked = false;
        self.never_unlocked = false;
        out.push(Effect::ActiveChanged(false));
        self.arm(out);
        if self.sleeping {
            info!("unlocked during a sleep, locking again");
            self.request_lock(Source::Sleep, out);
        }
    }

    /// An unlock may be on its way from the compositor, so each Lock is decided at the answer
    /// of its own sync.
    fn session_lock(&mut self, out: &mut Vec<Effect>) {
        if self.locked {
            info!("logind sent Lock while locked, asking the compositor");
            let id = self.id();
            self.lock_syncs.push(id);
            out.push(Effect::Sync { id });
            return;
        }
        info!("logind sent Lock, locking");
        self.request_lock(Source::Session, out);
    }

    fn synced(&mut self, id: u64, out: &mut Vec<Effect>) {
        if let Some(index) = self
            .lock_syncs
            .iter()
            .position(|sync| *sync == id)
        {
            self.lock_syncs.remove(index);
            if self.locked {
                info!("the session is still locked, so logind's Lock needs nothing");
            } else {
                info!("the session was unlocked meanwhile, locking for logind");
                self.request_lock(Source::Session, out);
            }
            return;
        }
        let Some(barrier) = self
            .barrier
            .filter(|barrier| barrier.id == id)
        else {
            return;
        };
        self.barrier = None;
        if !self.sleeping {
            return;
        }
        if barrier.unlocked {
            info!("an unlock came before the lock was confirmed, so the sleep's delay stays");
            self.request_lock(Source::Sleep, out);
            return;
        }
        info!("the lock is confirmed, the sleep can go on");
        self.sleep_proven = true;
        if let Some(Delay { id, held: true }) = self.delay {
            self.delay = None;
            out.push(Effect::ReleaseInhibitor { id });
        }
    }

    /// Proof of the lock during a sleep closes the delay only once a sync confirms it, so a
    /// queued `unlocked` is seen first.
    fn sleep_proof(&mut self, out: &mut Vec<Effect>) {
        if !self.sleeping
            || self.sleep_proven
            || self
                .barrier
                .is_some_and(|barrier| !barrier.unlocked)
        {
            return;
        }
        let id = self.id();
        self.barrier = Some(Barrier { id, unlocked: false });
        out.push(Effect::Sync { id });
    }

    fn before_sleep(&mut self, out: &mut Vec<Effect>) {
        if !self.lock_before_sleep {
            return;
        }
        self.sleeping = true;
        self.sleep_proven = false;
        self.inhibit_retry = None;
        if self.locked {
            info!("going to sleep while locked, confirming the lock");
            self.sleep_proof(out);
            return;
        }
        info!("going to sleep, locking first");
        self.request_lock(Source::Sleep, out);
    }

    fn after_sleep(&mut self, out: &mut Vec<Effect>) {
        info!("back from sleep, turning the display on and counting every step from now");
        self.sleeping = false;
        self.sleep_proven = false;
        self.barrier = None;
        self.end_watcher(out);
        self.set_power(true, out);
        self.arm(out);
        if self.lock_before_sleep && !self.locked {
            self.request_lock(Source::Resume, out);
        }
        if self
            .delay
            .is_some_and(|delay| delay.held)
        {
            info!("the sleep's delay is still held, it stays as the standby");
        }
        self.inhibit_retry = None;
        self.take_standby(out);
        self.check_ready(out);
    }

    /// Takes the delay held outside a sleep, unless one is held or on its way.
    fn take_standby(&mut self, out: &mut Vec<Effect>) {
        if !self.lock_before_sleep
            || self.sleeping
            || self.delay.is_some()
            || self.inhibit_retry.is_some()
        {
            return;
        }
        let id = self.id();
        self.delay = Some(Delay { id, held: false });
        out.push(Effect::TakeInhibitor { id });
    }

    fn inhibitor_done(&mut self, id: u64, ok: bool, out: &mut Vec<Effect>) {
        match &mut self.delay {
            Some(delay) if delay.id == id => {
                if !ok {
                    self.delay = None;
                    if !self.sleeping {
                        let after = short_retry(self.inhibit_failures);
                        self.inhibit_failures += 1;
                        let timer = self.id();
                        self.inhibit_retry = Some(timer);
                        warn!(
                            retry_ms = after.as_millis(),
                            "no sleep delay is held, trying again"
                        );
                        out.push(Effect::Timer { id: timer, after });
                    }
                } else {
                    delay.held = true;
                    self.inhibit_failures = 0;
                    // The close must rest on a sync sent after the delay landed.
                    let pending = self
                        .barrier
                        .is_some_and(|barrier| !barrier.unlocked);
                    if self.sleeping
                        && (mem::take(&mut self.sleep_proven) || self.locked || pending)
                    {
                        self.barrier = None;
                        self.sleep_proof(out);
                    }
                }
            }
            _ if ok => out.push(Effect::ReleaseInhibitor { id }),
            _ => {}
        }
        self.check_ready(out);
    }

    #[cfg(test)]
    fn held_inhibitors(&self) -> Vec<u64> {
        self.delay
            .iter()
            .filter(|delay| delay.held)
            .map(|delay| delay.id)
            .collect()
    }
}

#[cfg(test)]
mod tests;
