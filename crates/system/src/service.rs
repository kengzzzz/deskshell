//! The service: one task per part, state out on a `watch` channel, commands in on an `mpsc`.

use std::collections::VecDeque;
use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::{Interval, MissedTickBehavior};

use crate::boost::{self, Boost, Games, Scanner};
use crate::brightness;
use crate::cpufreq::{self, CpuFreq, Reading, Sysfs};
use crate::ddc::{I2cBuses, Timing};
use crate::display::{self, DisplayBackend, DisplayControl};
use crate::gpu::GpuSensor;
use crate::helpers::{is_reboot_package, update_counts};
use crate::isolation;
use crate::keepalive;
use crate::model::{Command, Effect, NightLight, Peripheral, PowerMode, State, Stats};
use crate::nvml::Nvml;
use crate::peripherals::{self, LowBattery, PeripheralSource, Readings};
use crate::stats::Sampler;
use crate::updates::{Checked, UpdateSource};
use crate::ups::{self, UpsBackend};

#[derive(Debug, Clone)]
pub struct Config {
    pub proc_root: PathBuf,
    pub sys_root: PathBuf,
    pub poll_interval: Duration,
    pub update_interval: Duration,
    pub update_retry: Duration,
    pub ddc_timing: Timing,
    /// How long the first DDC/CI probe waits. It holds NVIDIA's GPU locks, so a probe at the start
    /// delays the first frames. A display refresh starts it at once.
    pub ddc_delay: Duration,
    /// Remembers the monitor's I2C bus. `None` scans every bus at each start.
    pub ddc_bus_state: Option<PathBuf>,
    pub cpu_power_state: Option<PathBuf>,
    pub boost_interval: Duration,
    pub peripheral_interval: Duration,
    pub ups_interval: Duration,
    pub ups_battery_interval: Duration,
    pub ups_power_off_timeout: Duration,
    /// The GPU keepalive while a game runs. `None` starts no helper.
    pub keepalive: Option<keepalive::Config>,
    /// Keeps apps off the CPUs with the large cache. `None` leaves the switch out.
    pub isolation: Option<isolation::Config>,
}

impl Config {
    pub fn new() -> Self {
        Self {
            proc_root: PathBuf::from("/proc"),
            sys_root: PathBuf::from("/sys"),
            poll_interval: Duration::from_secs(5),
            update_interval: Duration::from_mins(30),
            update_retry: Duration::from_mins(5),
            ddc_timing: Timing::default(),
            ddc_delay: Duration::from_secs(5),
            ddc_bus_state: None,
            cpu_power_state: None,
            boost_interval: boost::INTERVAL,
            peripheral_interval: Duration::from_mins(5),
            ups_interval: Duration::from_secs(5),
            ups_battery_interval: Duration::from_secs(2),
            ups_power_off_timeout: Duration::from_secs(10),
            keepalive: None,
            isolation: None,
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self::new()
    }
}

pub struct Backends {
    pub gpu: Box<dyn GpuSensor>,
    /// Without buses nothing touches I2C.
    pub i2c: Option<Arc<dyn I2cBuses>>,
    pub updates: Arc<dyn UpdateSource>,
    pub display: Option<DisplayControl>,
    pub cpu_freq: Option<Arc<dyn CpuFreq>>,
    /// Without a source nothing writes to a hidraw node.
    pub peripherals: Option<Arc<dyn PeripheralSource>>,
    /// Without one nothing opens a serial port. An error is why the config cannot be used.
    pub ups: Option<Result<UpsBackend, String>>,
}

impl Backends {
    pub fn new(updates: Arc<dyn UpdateSource>) -> Self {
        Self {
            gpu: Box::new(Nvml::new()),
            i2c: None,
            updates,
            display: None,
            cpu_freq: None,
            peripherals: None,
            ups: None,
        }
    }
}

pub struct Service {
    commands: mpsc::UnboundedSender<Command>,
    router: Option<JoinHandle<()>>,
    parts: Vec<JoinHandle<()>>,
}

impl Service {
    /// Must be called inside a tokio runtime.
    pub fn start(
        config: Config,
        backends: Backends,
    ) -> (
        Self,
        watch::Receiver<State>,
        mpsc::UnboundedReceiver<Effect>,
    ) {
        let (state, state_rx) = watch::channel(State::default());
        let (effects, effects_rx) = mpsc::unbounded_channel();
        let mut tasks = Vec::new();

        let (stats_tx, stats_rx) = mpsc::unbounded_channel();
        let sampler = Sampler::new(&config.proc_root, &config.sys_root, backends.gpu);
        tasks.push(tokio::spawn(run_stats(
            sampler,
            state.clone(),
            stats_rx,
        )));

        let keepalive = config.keepalive.map(|keepalive| {
            let (tx, rx) = watch::channel(false);
            tasks.push(tokio::spawn(keepalive::supervise(
                keepalive,
                rx,
                config.proc_root.clone(),
            )));
            tx
        });

        let mut uid = None;
        let (isolation_tx, isolation) = config
            .isolation
            .map(|isolation| {
                let (tx, rx) = mpsc::unbounded_channel();
                let (games_tx, games) = watch::channel(None);
                uid = Some(isolation.uid);
                tasks.push(tokio::spawn(isolation::run(
                    isolation,
                    config.proc_root.clone(),
                    config.sys_root.clone(),
                    state.clone(),
                    effects.clone(),
                    games,
                    rx,
                )));
                (tx, games_tx)
            })
            .unzip();

        let (power_tx, power_rx) = mpsc::unbounded_channel();
        let power = Power {
            freq: backends
                .cpu_freq
                .unwrap_or_else(|| Arc::new(Sysfs::new(&config.sys_root))),
            state_file: config.cpu_power_state.map(Arc::from),
            proc_root: config.proc_root.clone(),
            boost_interval: config.boost_interval,
            state: state.clone(),
            effects: effects.clone(),
            stats: stats_tx.clone(),
            keepalive,
            isolation,
            uid,
        };
        tasks.push(tokio::spawn(power.run(power_rx)));

        let (updates_tx, updates_rx) = mpsc::unbounded_channel();
        let updates = UpdateCheck { source: backends.updates, state: state.clone() };
        tasks.push(tokio::spawn(updates.run(
            config.update_interval,
            config.update_retry,
            updates_rx,
        )));

        let brightness_tx = backends.i2c.map(|buses| {
            let (tx, rx) = mpsc::unbounded_channel();
            tasks.push(tokio::spawn(brightness::run(
                buses,
                config.sys_root,
                config.ddc_timing,
                brightness::First { delay: config.ddc_delay, bus_file: config.ddc_bus_state },
                state.clone(),
                rx,
            )));
            tx
        });

        let peripherals_tx = backends.peripherals.map(|source| {
            let (tx, rx) = mpsc::unbounded_channel();
            let check = PeripheralCheck { source, state: state.clone(), effects: effects.clone() };
            tasks.push(tokio::spawn(
                check.run(config.peripheral_interval, rx),
            ));
            tx
        });

        let ups = match backends.ups {
            Some(Err(reason)) => {
                ups::reject(&reason, &state, &effects);
                None
            }
            Some(Ok(backend)) => Some(backend),
            None => None,
        };
        let ups_tx = ups.map(|backend| {
            let (tx, rx) = mpsc::unbounded_channel();
            let timing = ups::Timing {
                mains: config.ups_interval,
                battery: config.ups_battery_interval,
                power_off: config.ups_power_off_timeout,
            };
            tasks.push(tokio::spawn(ups::run(
                backend,
                timing,
                state.clone(),
                effects.clone(),
                rx,
            )));
            tx
        });

        let (display_tx, display_rx) = mpsc::unbounded_channel();
        let display = DisplayPart {
            control: backends
                .display
                .map(|control| DisplayLink {
                    backend: control.backend,
                    state_dir: Arc::from(control.state_dir),
                }),
            state,
            effects,
            brightness: brightness_tx.clone(),
        };
        tasks.push(tokio::spawn(display.run(display_rx)));

        let (commands, rx) = mpsc::unbounded_channel();
        let router = Router {
            stats: stats_tx,
            power: power_tx,
            isolation: isolation_tx,
            updates: updates_tx,
            display: display_tx,
            brightness: brightness_tx,
            peripherals: peripherals_tx,
            ups: ups_tx,
        };
        router.refresh_system();
        router.send_display(DisplayMsg::Start);
        let router = Some(tokio::spawn(router.run(config.poll_interval, rx)));

        (
            Self { commands, router, parts: tasks },
            state_rx,
            effects_rx,
        )
    }

    pub fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }

    pub fn commands(&self) -> mpsc::UnboundedSender<Command> {
        self.commands.clone()
    }

    pub async fn shutdown(mut self) {
        if let Some(router) = self.router.take() {
            router.abort();
            let _ = router.await;
        }
        for part in std::mem::take(&mut self.parts) {
            let _ = part.await;
        }
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        if let Some(router) = &self.router {
            router.abort();
        }
        for part in &self.parts {
            part.abort();
        }
    }
}

async fn wait<T>(run: &mut Option<Task<T>>) -> T {
    match run {
        Some(run) => run.await,
        None => std::future::pending().await,
    }
}

type Task<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// The shell's runtime has 2 blocking threads, and a slow network can hold both for a while, so
/// each scan and each update check gets its own thread.
pub async fn on_thread<T: Send + 'static>(
    name: &str,
    job: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(move || {
            let _ = tx.send(job());
        })
        .ok()?;
    rx.await.ok()
}

/// A trigger while a read runs queues one more run, so a read that started before an action
/// never has the last word.
struct Read<T = io::Result<Vec<u8>>> {
    running: Option<Task<T>>,
    again: bool,
}

impl<T> Default for Read<T> {
    fn default() -> Self {
        Self { running: None, again: false }
    }
}

impl<T> Read<T> {
    fn trigger(&mut self, start: impl FnOnce() -> Task<T>) -> bool {
        if self.running.is_some() {
            self.again = true;
            false
        } else {
            self.running = Some(start());
            true
        }
    }

    async fn finished(&mut self) -> T {
        let output = wait(&mut self.running).await;
        self.running = None;
        output
    }

    fn take_again(&mut self) -> bool {
        std::mem::take(&mut self.again)
    }
}

/// Actions run to their end one after another, so no toggle is cut off halfway and every
/// optimistic flip has a run behind it.
struct Actions<A, T = io::Result<Vec<u8>>> {
    queue: VecDeque<A>,
    running: Option<Task<T>>,
}

impl<A, T> Default for Actions<A, T> {
    fn default() -> Self {
        Self { queue: VecDeque::new(), running: None }
    }
}

impl<A, T> Actions<A, T> {
    fn push(&mut self, action: A, start: impl Fn(A) -> Task<T>) {
        self.queue.push_back(action);
        self.start_next(start);
    }

    fn start_next(&mut self, start: impl Fn(A) -> Task<T>) {
        if self.running.is_none()
            && let Some(action) = self.queue.pop_front()
        {
            self.running = Some(start(action));
        }
    }

    async fn done(&mut self) -> T {
        let output = wait(&mut self.running).await;
        self.running = None;
        output
    }

    fn busy(&self) -> bool {
        self.running.is_some() || !self.queue.is_empty()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StatsMsg {
    Refresh,
    Start,
    Stop,
}

async fn run_stats(
    sampler: Sampler,
    state: watch::Sender<State>,
    mut rx: mpsc::UnboundedReceiver<StatsMsg>,
) {
    let mut sampler = Some(sampler);
    let mut scratch = Some(Stats::default());
    let mut polling = false;
    while let Some(first) = rx.recv().await {
        let mut refresh = false;
        let mut stop = false;
        let mut msg = Some(first);
        while let Some(current) = msg {
            match current {
                StatsMsg::Refresh => refresh = true,
                StatsMsg::Start => {
                    polling = true;
                    stop = false;
                }
                StatsMsg::Stop => {
                    polling = false;
                    stop = true;
                }
            }
            msg = rx.try_recv().ok();
        }
        if !refresh && !stop {
            continue;
        }
        let (Some(mut current), Some(mut stats)) = (sampler.take(), scratch.take()) else {
            break;
        };
        let keep = polling;
        let job = tokio::task::spawn_blocking(move || {
            if stop {
                current.stop();
            }
            if refresh {
                current.sample(&mut stats, keep);
            }
            (current, stats, refresh)
        });
        let Ok((current, stats, sampled)) = job.await else {
            break;
        };
        if sampled {
            state.send_if_modified(|state| {
                let changed = state.stats != stats;
                if changed {
                    state.stats.clone_from(&stats);
                }
                changed
            });
        }
        sampler = Some(current);
        scratch = Some(stats);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PowerAction {
    Set(PowerMode),
    Cycle,
    Restore(PowerMode),
    Boost(PowerMode),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PowerMsg {
    Refresh,
    Action(PowerAction),
    Details,
}

struct Scan {
    scanner: Scanner,
    games: io::Result<Games>,
    live: Option<PowerMode>,
    saved: Option<PowerMode>,
}

/// User picks and the boost's changes share one queue, so they never interleave.
struct Power {
    freq: Arc<dyn CpuFreq>,
    state_file: Option<Arc<Path>>,
    proc_root: PathBuf,
    boost_interval: Duration,
    state: watch::Sender<State>,
    effects: mpsc::UnboundedSender<Effect>,
    stats: mpsc::UnboundedSender<StatsMsg>,
    keepalive: Option<watch::Sender<bool>>,
    /// Whether another user's game runs, `None` until the first scan.
    isolation: Option<watch::Sender<Option<bool>>>,
    /// The desktop user, when it is not this process's.
    uid: Option<u32>,
}

impl Power {
    fn scanner(&self) -> Scanner {
        let scanner = Scanner::new(&self.proc_root);
        match self.uid {
            Some(uid) => scanner.desktop_user(uid),
            None => scanner,
        }
    }

    fn read(&self) -> Task<Option<Reading>> {
        let freq = Arc::clone(&self.freq);
        Box::pin(async move {
            tokio::task::spawn_blocking(move || freq.read().ok())
                .await
                .ok()
                .flatten()
        })
    }

    /// `Some` holds a pick's scan, `None` in it when that failed. The boost's own changes are no
    /// picks.
    fn action(&self, action: PowerAction) -> Task<(Vec<Effect>, Option<Option<bool>>)> {
        let picked = matches!(action, PowerAction::Set(_) | PowerAction::Cycle);
        let freq = Arc::clone(&self.freq);
        let state_file = self.state_file.clone();
        let proc_root = self.proc_root.clone();
        Box::pin(async move {
            let pick_scan = move || {
                Scanner::new(&proc_root)
                    .scan()
                    .ok()
                    .map(|games| games.boost)
            };
            let job = move || match action {
                PowerAction::Set(mode) => {
                    let game = pick_scan();
                    (
                        cpufreq::set(&*freq, state_file.as_deref(), mode).toasts,
                        game,
                    )
                }
                PowerAction::Cycle => {
                    let game = pick_scan();
                    (
                        cpufreq::cycle(&*freq, state_file.as_deref()).toasts,
                        game,
                    )
                }
                PowerAction::Restore(mode) => match freq.apply(mode) {
                    Ok(()) => (Vec::new(), None),
                    Err(error) => (vec![error.toast()], None),
                },
                PowerAction::Boost(mode) => {
                    if let Err(error) = freq.apply(mode) {
                        tracing::warn!(
                            "the game boost cannot apply {}: {error}",
                            mode.as_str()
                        );
                    }
                    (Vec::new(), None)
                }
            };
            let (toasts, game) = tokio::task::spawn_blocking(job)
                .await
                .unwrap_or_default();
            (toasts, picked.then_some(game))
        })
    }

    fn details(&self) {
        let freq = Arc::clone(&self.freq);
        let effects = self.effects.clone();
        tokio::spawn(async move {
            if let Ok(toast) = tokio::task::spawn_blocking(move || cpufreq::details(&*freq)).await {
                let _ = effects.send(toast);
            }
        });
    }

    fn scan(&self, mut scanner: Scanner, start: bool, game: bool) -> Task<Option<Scan>> {
        let freq = Arc::clone(&self.freq);
        let keepalive = self.keepalive.clone();
        let isolation = self.isolation.clone();
        let state_file = start
            .then(|| self.state_file.clone())
            .flatten();
        Box::pin(async move {
            let job = move || {
                let games = scanner.scan();
                // Before the CPU reads, which can block, and the senders drop here, so they hold up
                // neither the parts nor the service's end.
                if let (Ok(games), Some(keepalive)) = (&games, keepalive) {
                    keepalive.send_if_modified(|on| std::mem::replace(on, games.any) != games.any);
                }
                if let (Ok(games), Some(isolation)) = (&games, isolation) {
                    let other = games.other_user;
                    isolation.send_if_modified(|game| game.replace(other) != Some(other));
                }
                let live = games
                    .as_ref()
                    .is_ok_and(|found| start || found.boost != game)
                    .then(|| freq.read().ok()?.mode())
                    .flatten();
                let saved = state_file
                    .as_deref()
                    .and_then(cpufreq::read_saved);
                Scan { scanner, games, live, saved }
            };
            on_thread("game-scan", job).await
        })
    }

    fn publish(&self, reading: Option<Reading>, boosted: bool) {
        let power = reading.map_or_else(cpufreq::unavailable, |reading| {
            reading.cpu_power(boosted)
        });
        self.state.send_if_modified(|state| {
            let changed = state.cpu_power != power;
            state.cpu_power = power;
            changed
        });
    }

    async fn run(self, mut rx: mpsc::UnboundedReceiver<PowerMsg>) {
        let mut status = Read::default();
        let mut actions = Actions::default();
        let start = |action| self.action(action);
        // `None` until the first scan decided. A pick before then cancels its restore.
        let mut boost: Option<Boost> = None;
        let mut picked_early = false;
        // Counts the changes queued and finished. A later scan that saw a change come or go
        // decides nothing, since its live mode may be from before the change.
        let mut changes: u64 = 0;
        let mut scan_changes = changes;
        let mut scanning = Some(self.scan(self.scanner(), true, false));
        let mut scanner = None;
        let mut unlisted = false;
        let mut timer = tokio::time::interval_at(
            tokio::time::Instant::now() + self.boost_interval,
            self.boost_interval,
        );
        timer.set_missed_tick_behavior(MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                msg = rx.recv() => match msg {
                    None => break,
                    Some(PowerMsg::Refresh) => {
                        status.trigger(|| self.read());
                    }
                    Some(PowerMsg::Action(action)) => {
                        match &mut boost {
                            Some(boost) => boost.pick(),
                            None => picked_early = true,
                        }
                        changes += 1;
                        actions.push(action, start);
                    }
                    Some(PowerMsg::Details) => self.details(),
                },
                reading = status.finished() => {
                    self.publish(reading, boost.is_some_and(|boost| boost.boosted()));
                    if status.take_again() {
                        status.trigger(|| self.read());
                    }
                }
                (toasts, pick) = actions.done() => {
                    changes += 1;
                    if let (Some(game), Some(boost)) = (pick, &mut boost) {
                        boost.picked_during(game);
                    }
                    for toast in toasts {
                        let _ = self.effects.send(toast);
                    }
                    let _ = self.stats.send(StatsMsg::Refresh);
                    status.trigger(|| self.read());
                    actions.start_next(start);
                }
                scan = wait(&mut scanning) => {
                    scanning = None;
                    let Some(Scan { scanner: done, games, live, saved }) = scan else {
                        tracing::warn!("the game scan failed, the next one starts over");
                        scanner = Some(self.scanner());
                        continue;
                    };
                    scanner = Some(done);
                    let games = match games {
                        Ok(games) => games,
                        Err(err) => {
                            if !std::mem::replace(&mut unlisted, true) {
                                tracing::warn!(
                                    %err,
                                    "cannot list the processes, the game state holds until a scan can"
                                );
                            }
                            continue;
                        }
                    };
                    if std::mem::take(&mut unlisted) {
                        tracing::info!("the game scan lists the processes again");
                    }
                    let game = games.boost;
                    if boost.is_some() && (actions.busy() || scan_changes != changes) {
                        continue;
                    }
                    let (boosted, apply) = match &mut boost {
                        Some(boost) => {
                            let boosted = boost.boosted();
                            let apply = boost.scan(game, || live).map(PowerAction::Boost);
                            (boosted, apply)
                        }
                        None => {
                            let (mut first, restore) = Boost::start(game, live, saved);
                            let restore = if picked_early {
                                first.pick();
                                None
                            } else {
                                restore.map(PowerAction::Restore)
                            };
                            boost = Some(first);
                            (false, restore)
                        }
                    };
                    if let Some(action) = apply {
                        changes += 1;
                        actions.push(action, start);
                    } else if boost.is_some_and(|boost| boost.boosted() != boosted) {
                        status.trigger(|| self.read());
                    }
                }
                _ = timer.tick(), if scanning.is_none() && scanner.is_some() => {
                    if let Some(next) = scanner.take() {
                        let game = boost.is_some_and(|boost| boost.game());
                        scan_changes = changes;
                        scanning = Some(self.scan(next, boost.is_none(), game));
                    }
                }
            }
        }
    }
}

/// The wait after a failed check before the first good one. It doubles up to `update_retry`,
/// because the session starts before the network is up.
const EARLY_RETRY: Duration = Duration::from_secs(3);

/// For this long after the start a failure before the first good check still reads as checking.
const EARLY_QUIET: Duration = Duration::from_secs(20);

/// When the check started, and its answer.
type Timed = (Instant, Result<Checked, String>);

struct UpdateCheck {
    source: Arc<dyn UpdateSource>,
    state: watch::Sender<State>,
}

impl UpdateCheck {
    fn refresh(&self, check: &mut Read<Timed>) {
        let started = check.trigger(|| {
            let started = Instant::now();
            let run = self.source.check();
            Box::pin(async move { (started, run.await) })
        });
        if started {
            self.state.send_if_modified(|state| {
                let changed = !state.updates.checking;
                state.updates.checking = true;
                changed
            });
        }
    }

    fn apply(&self, (started, output): Timed, again: bool, early: bool) -> bool {
        let failed = output.is_err();
        self.state.send_modify(|state| {
            let updates = &mut state.updates;
            let quiet = failed && early && !updates.ready;
            match output {
                Ok(Checked { mut packages, warning }) => {
                    if let Some(warning) = &warning {
                        tracing::warn!("update check: {warning}");
                    }
                    for package in &mut packages {
                        package.reboot = is_reboot_package(&package.name);
                    }
                    let counts = update_counts(&packages);
                    updates.total = counts.total;
                    updates.official = counts.official;
                    updates.aur = counts.aur;
                    updates.packages = packages;
                    updates.checked_at = Some(SystemTime::now());
                    updates.counted = Some(started);
                    updates.ready = true;
                    updates.error = warning;
                }
                Err(error) => {
                    tracing::warn!("update check failed: {error}");
                    updates.error = (!quiet).then_some(error);
                }
            }
            updates.answered = Some(started);
            updates.checking = again || quiet;
        });
        failed
    }

    async fn run(self, interval: Duration, retry: Duration, mut rx: mpsc::UnboundedReceiver<()>) {
        let mut timer = tokio::time::interval(interval);
        timer.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut check = Read::default();
        let mut pending_retry: Option<Pin<Box<tokio::time::Sleep>>> = None;
        let mut early = EARLY_RETRY.min(retry);
        let quiet_until = tokio::time::Instant::now() + EARLY_QUIET;
        loop {
            tokio::select! {
                _ = timer.tick() => {
                    pending_retry = None;
                    self.refresh(&mut check);
                }
                () = async { pending_retry.as_mut().expect("guarded").await },
                    if pending_retry.is_some() =>
                {
                    pending_retry = None;
                    self.refresh(&mut check);
                }
                msg = rx.recv() => match msg {
                    None => break,
                    Some(()) => {
                        pending_retry = None;
                        self.refresh(&mut check);
                    }
                },
                output = check.finished() => {
                    let again = check.take_again();
                    let quiet = tokio::time::Instant::now() < quiet_until;
                    let failed = self.apply(output, again, quiet);
                    if again {
                        self.refresh(&mut check);
                    } else if failed {
                        let ready = self.state.borrow().updates.ready;
                        let wait = if ready { retry } else { early };
                        early = (early * 2).min(retry);
                        pending_retry = Some(Box::pin(tokio::time::sleep(wait)));
                    }
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DisplayAction {
    ToggleNightLight,
    ResumeNightLight,
    ToggleVrr,
    ToggleHdr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DisplayMsg {
    /// The first read, without the brightness, which has its own delay.
    Start,
    Refresh,
    Action(DisplayAction),
}

struct DisplayLink {
    backend: Arc<dyn DisplayBackend>,
    state_dir: Arc<Path>,
}

impl DisplayLink {
    fn night_light(&self) -> Task<NightLight> {
        let backend = Arc::clone(&self.backend);
        Box::pin(async move { backend.night_light().await })
    }

    fn vrr(&self) -> Task<Result<i32, String>> {
        let backend = Arc::clone(&self.backend);
        Box::pin(async move { backend.vrr().await })
    }

    fn action(&self, action: DisplayAction) -> Task<Option<Effect>> {
        let backend = Arc::clone(&self.backend);
        let state_dir = Arc::clone(&self.state_dir);
        Box::pin(async move {
            match action {
                DisplayAction::ToggleNightLight => {
                    backend.toggle_night_light().await;
                    None
                }
                DisplayAction::ResumeNightLight => {
                    backend.resume_night_light().await;
                    None
                }
                DisplayAction::ToggleVrr => Some(display::toggle_vrr(&*backend, &state_dir).await),
                DisplayAction::ToggleHdr => Some(display::toggle_hdr(&*backend, &state_dir).await),
            }
        })
    }
}

struct DisplayPart {
    control: Option<DisplayLink>,
    state: watch::Sender<State>,
    effects: mpsc::UnboundedSender<Effect>,
    brightness: Option<mpsc::UnboundedSender<brightness::Msg>>,
}

impl DisplayPart {
    fn read(&self, night_light: &mut Read<NightLight>, vrr: &mut Read<Result<i32, String>>) {
        let _ = self
            .effects
            .send(Effect::RefreshMonitors);
        if let Some(control) = &self.control {
            night_light.trigger(|| control.night_light());
            vrr.trigger(|| control.vrr());
        }
    }

    fn refresh(&self, night_light: &mut Read<NightLight>, vrr: &mut Read<Result<i32, String>>) {
        self.read(night_light, vrr);
        if let Some(brightness) = &self.brightness {
            let _ = brightness.send(brightness::Msg::RefreshIfUnknown);
        }
    }

    fn flip(&self, action: DisplayAction) {
        self.state.send_if_modified(|state| {
            let display = &mut state.display;
            match action {
                DisplayAction::ToggleNightLight => {
                    display.night_light.enabled.toggle();
                    true
                }
                DisplayAction::ToggleVrr => {
                    let vrr = if display.vrr == 0 { 2 } else { 0 };
                    let changed = display.vrr != vrr;
                    display.vrr = vrr;
                    changed
                }
                DisplayAction::ResumeNightLight | DisplayAction::ToggleHdr => false,
            }
        });
    }

    async fn run(self, mut rx: mpsc::UnboundedReceiver<DisplayMsg>) {
        let mut night_light = Read::default();
        let mut vrr = Read::default();
        let mut actions = Actions::default();
        loop {
            tokio::select! {
                msg = rx.recv() => match msg {
                    None => break,
                    Some(DisplayMsg::Start) => self.read(&mut night_light, &mut vrr),
                    Some(DisplayMsg::Refresh) => self.refresh(&mut night_light, &mut vrr),
                    Some(DisplayMsg::Action(action)) => match &self.control {
                        Some(control) => {
                            self.flip(action);
                            actions.push(action, |action| control.action(action));
                        }
                        None => tracing::debug!("no display backend, {action:?} is ignored"),
                    },
                },
                status = night_light.finished() => {
                    self.state.send_if_modified(|state| {
                        let changed = state.display.night_light != status;
                        state.display.night_light = status;
                        changed
                    });
                    if night_light.take_again()
                        && let Some(control) = &self.control
                    {
                        night_light.trigger(|| control.night_light());
                    }
                }
                mode = vrr.finished() => {
                    let mode = mode.unwrap_or_else(|reason| {
                        tracing::warn!("cannot read misc:vrr: {reason}");
                        -1
                    });
                    self.state.send_if_modified(|state| {
                        let changed = state.display.vrr != mode;
                        state.display.vrr = mode;
                        changed
                    });
                    if vrr.take_again()
                        && let Some(control) = &self.control
                    {
                        vrr.trigger(|| control.vrr());
                    }
                }
                toast = actions.done() => {
                    if let Some(toast) = toast {
                        let _ = self.effects.send(toast);
                    }
                    self.refresh(&mut night_light, &mut vrr);
                    if let Some(control) = &self.control {
                        actions.start_next(|action| control.action(action));
                    }
                }
            }
        }
    }
}

/// Scans on its timer and when the Hub opens.
struct PeripheralCheck {
    source: Arc<dyn PeripheralSource>,
    state: watch::Sender<State>,
    effects: mpsc::UnboundedSender<Effect>,
}

impl PeripheralCheck {
    fn scan(&self, read: &mut Read<Vec<Peripheral>>) {
        read.trigger(|| {
            let source = Arc::clone(&self.source);
            Box::pin(async move {
                // The shell's runtime has 2 blocking threads, and a silent receiver would
                // hold one for seconds, so each scan gets its own thread.
                let (tx, rx) = tokio::sync::oneshot::channel();
                let spawned = std::thread::Builder::new()
                    .name("peripherals".into())
                    .spawn(move || {
                        let _ = tx.send(source.scan());
                    });
                if let Err(err) = spawned {
                    tracing::warn!(%err, "cannot start a device battery scan");
                    return Vec::new();
                }
                rx.await.unwrap_or_default()
            })
        });
    }

    fn apply(&self, found: Vec<Peripheral>, readings: &mut Readings, low: &mut LowBattery) {
        self.state.send_if_modified(|state| {
            let merged = readings.merge(found);
            let changed = merged != state.peripherals;
            if changed {
                state.peripherals = merged;
            }
            changed
        });
        low.check(
            &self.state.borrow().peripherals,
            |peripheral, charge| {
                let (summary, body) = peripherals::low_battery_text(peripheral, charge);
                let _ = self
                    .effects
                    .send(Effect::Notify { summary, body, critical: false });
            },
        );
    }

    async fn run(self, interval: Duration, mut rx: mpsc::UnboundedReceiver<()>) {
        let mut timer = tokio::time::interval(interval);
        timer.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut read = Read::default();
        let mut readings = Readings::default();
        let mut low = LowBattery::default();
        loop {
            tokio::select! {
                _ = timer.tick() => self.scan(&mut read),
                msg = rx.recv() => match msg {
                    None => break,
                    Some(()) => self.scan(&mut read),
                },
                found = read.finished() => {
                    self.apply(found, &mut readings, &mut low);
                    if read.take_again() {
                        self.scan(&mut read);
                    }
                }
            }
        }
    }
}

struct Router {
    stats: mpsc::UnboundedSender<StatsMsg>,
    power: mpsc::UnboundedSender<PowerMsg>,
    isolation: Option<mpsc::UnboundedSender<isolation::Msg>>,
    updates: mpsc::UnboundedSender<()>,
    display: mpsc::UnboundedSender<DisplayMsg>,
    brightness: Option<mpsc::UnboundedSender<brightness::Msg>>,
    peripherals: Option<mpsc::UnboundedSender<()>>,
    ups: Option<mpsc::UnboundedSender<()>>,
}

async fn tick(poll: &mut Option<Interval>) {
    match poll {
        Some(interval) => {
            interval.tick().await;
        }
        None => std::future::pending().await,
    }
}

impl Router {
    fn refresh_system(&self) {
        let _ = self.stats.send(StatsMsg::Refresh);
        let _ = self.power.send(PowerMsg::Refresh);
    }

    fn send_display(&self, msg: DisplayMsg) {
        let _ = self.display.send(msg);
    }

    fn send_brightness(&self, msg: brightness::Msg) {
        if let Some(brightness) = &self.brightness {
            let _ = brightness.send(msg);
        }
    }

    fn send_isolation(&self, msg: isolation::Msg) {
        match &self.isolation {
            Some(isolation) => {
                let _ = isolation.send(msg);
            }
            None => tracing::debug!("no isolation, {msg:?} is ignored"),
        }
    }

    async fn run(self, poll_interval: Duration, mut rx: mpsc::UnboundedReceiver<Command>) {
        let mut poll: Option<Interval> = None;
        loop {
            tokio::select! {
                command = rx.recv() => {
                    let Some(command) = command else { break };
                    self.handle(command, &mut poll, poll_interval);
                }
                () = tick(&mut poll) => self.refresh_system(),
            }
        }
    }

    fn handle(&self, command: Command, poll: &mut Option<Interval>, poll_interval: Duration) {
        match command {
            Command::Poll(true) => {
                if poll.is_none() {
                    let _ = self.stats.send(StatsMsg::Start);
                    if let Some(peripherals) = &self.peripherals {
                        let _ = peripherals.send(());
                    }
                    if let Some(ups) = &self.ups {
                        let _ = ups.send(());
                    }
                    let mut interval = tokio::time::interval(poll_interval);
                    interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
                    *poll = Some(interval);
                }
            }
            Command::Poll(false) => {
                if poll.take().is_some() {
                    let _ = self.stats.send(StatsMsg::Stop);
                }
            }
            Command::RefreshSystem => self.refresh_system(),
            Command::SetCpuMode(mode) => {
                let _ = self
                    .power
                    .send(PowerMsg::Action(PowerAction::Set(mode)));
            }
            Command::CycleCpuMode => {
                let _ = self
                    .power
                    .send(PowerMsg::Action(PowerAction::Cycle));
            }
            Command::ShowCpuDetails => {
                let _ = self.power.send(PowerMsg::Details);
            }
            Command::ToggleIsolation => self.send_isolation(isolation::Msg::Toggle),
            Command::SetIsolation(on) => self.send_isolation(isolation::Msg::Set(on)),
            Command::RefreshUpdates => {
                let _ = self.updates.send(());
            }
            Command::RefreshDisplay => self.send_display(DisplayMsg::Refresh),
            Command::ToggleNightLight => {
                self.send_display(DisplayMsg::Action(
                    DisplayAction::ToggleNightLight,
                ));
            }
            Command::ResumeNightLightSchedule => {
                self.send_display(DisplayMsg::Action(
                    DisplayAction::ResumeNightLight,
                ));
            }
            Command::ToggleVrr => self.send_display(DisplayMsg::Action(DisplayAction::ToggleVrr)),
            Command::ToggleHdr => self.send_display(DisplayMsg::Action(DisplayAction::ToggleHdr)),
            Command::SetBrightness(value) => self.send_brightness(brightness::Msg::Set(value)),
            Command::ReadBrightness => self.send_brightness(brightness::Msg::Read),
        }
    }
}
