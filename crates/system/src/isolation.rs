//! Core isolation: keeps apps and Docker off the CPUs that share the largest L3 cache.

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tokio::sync::{mpsc, watch};
use tracing::{info, warn};
use zbus::fdo;

use crate::boost::Scanner;
use crate::model::{Effect, Isolation, State};
use crate::service::on_thread;
use crate::systemd::Systemd;

/// Terminals, agents, browsers and `systemd-run --user` builds.
pub const APPS: &str = "app.slice";
/// The machine setup puts dockerd, its containers and its image builds here.
pub const DOCKER: &str = "system-docker.slice";
const DOCKER_SERVICE: &str = "docker.service";

const ICON: &str = "memory";
const FAILED: &str = "Isolation failed";
const NO_CACHE: &str = "This CPU has no single largest L3 cache.";

const NO_ANSWER: &str = "systemd did not answer in time.";
const NO_SYSTEM: &str = "no connection to the system bus.";

const CHANGE_TIMEOUT: Duration = Duration::from_secs(5);
/// The pause before a failed clear runs again. It doubles up to the second value.
const RETRY: (Duration, Duration) = (Duration::from_secs(1), Duration::from_mins(1));
const SCAN_TIMEOUT: Duration = Duration::from_millis(500);
/// systemd applies a limit after its reply, so the first read may still show the old CPUs.
const READS: u32 = 10;
const READ_PAUSE: Duration = Duration::from_millis(20);

#[derive(Debug, Clone)]
pub struct Config {
    pub user: Systemd,
    /// The system manager, for Docker. Without it only apps are limited.
    pub system: Option<Systemd>,
    /// A game turns isolation on.
    pub games: bool,
    /// The desktop user. Their own games run in the limited slice, so those never turn it on.
    pub uid: u32,
}

/// A CPU set as a systemd bitmask, with no zero bytes at the end.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Cpus(Vec<u8>);

impl Cpus {
    /// Reads a sysfs list such as `0-7,16-23`.
    pub fn parse(list: &str) -> Option<Self> {
        let mut cpus = Self::default();
        for part in list.trim().split(',') {
            let (first, last) = part
                .split_once('-')
                .unwrap_or((part, part));
            let (first, last): (u16, u16) = (first.parse().ok()?, last.parse().ok()?);
            if first > last {
                return None;
            }
            for cpu in first..=last {
                cpus.insert(cpu);
            }
        }
        Some(cpus)
    }

    pub fn from_mask(mut mask: Vec<u8>) -> Self {
        let len = mask
            .iter()
            .rposition(|&byte| byte != 0)
            .map_or(0, |last| last + 1);
        mask.truncate(len);
        Self(mask)
    }

    pub fn mask(&self) -> &[u8] {
        &self.0
    }

    fn insert(&mut self, cpu: u16) {
        let byte = usize::from(cpu / 8);
        if self.0.len() <= byte {
            self.0.resize(byte + 1, 0);
        }
        self.0[byte] |= 1 << (cpu % 8);
    }

    fn contains(&self, cpu: u16) -> bool {
        self.0
            .get(usize::from(cpu / 8))
            .is_some_and(|byte| byte & (1 << (cpu % 8)) != 0)
    }

    fn iter(&self) -> impl Iterator<Item = u16> {
        (0..self.0.len() * 8)
            .filter_map(|cpu| u16::try_from(cpu).ok())
            .filter(|&cpu| self.contains(cpu))
    }

    fn without(&self, other: &Self) -> Self {
        let mut rest = Self::default();
        for cpu in self
            .iter()
            .filter(|&cpu| !other.contains(cpu))
        {
            rest.insert(cpu);
        }
        rest
    }

    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Display for Cpus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut cpus = self.iter().peekable();
        let mut comma = "";
        while let Some(first) = cpus.next() {
            let mut last = first;
            while let Some(next) = cpus.next_if_eq(&last.saturating_add(1)) {
                last = next;
            }
            write!(f, "{comma}{first}")?;
            if last > first {
                write!(f, "-{last}")?;
            }
            comma = ",";
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Split {
    pub all: Cpus,
    /// Every CPU outside the largest L3 cache.
    pub apps: Cpus,
}

impl Split {
    /// `None` without one largest L3 cache, or with no CPU outside it.
    pub fn read(sys_root: &Path) -> Option<Self> {
        let root = sys_root.join("devices/system/cpu");
        let all = Cpus::parse(&fs::read_to_string(root.join("online")).ok()?)?;
        let mut seen = Cpus::default();
        let mut largest: Option<(u64, Cpus)> = None;
        let mut tied = false;
        for cpu in all.iter() {
            if seen.contains(cpu) {
                continue;
            }
            let (size, shared) = l3(&root.join(format!("cpu{cpu}/cache")))?;
            for cpu in shared.iter() {
                seen.insert(cpu);
            }
            match &largest {
                Some((most, _)) if size < *most => {}
                Some((most, _)) if size == *most => tied = true,
                _ => {
                    largest = Some((size, shared));
                    tied = false;
                }
            }
        }
        let (_, cache) = largest.filter(|_| !tied)?;
        let apps = all.without(&cache);
        (!apps.is_empty()).then_some(Self { all, apps })
    }
}

/// The size in KiB and the CPUs of one CPU's L3 cache.
fn l3(cache: &Path) -> Option<(u64, Cpus)> {
    for index in 0..8 {
        let dir = cache.join(format!("index{index}"));
        let level = fs::read_to_string(dir.join("level")).ok()?;
        if level.trim() != "3" {
            continue;
        }
        let size = fs::read_to_string(dir.join("size")).ok()?;
        let size = size
            .trim()
            .strip_suffix('K')?
            .parse()
            .ok()?;
        let shared = fs::read_to_string(dir.join("shared_cpu_list")).ok()?;
        return Some((size, Cpus::parse(&shared)?));
    }
    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Msg {
    Toggle,
    Set(bool),
}

/// What isolation should be. A game changes it for as long as it runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Switch {
    on: bool,
    /// While a game runs, what isolation goes back to after it.
    before: Option<bool>,
}

impl Switch {
    pub fn start(game: bool) -> Self {
        Self { on: game, before: game.then_some(false) }
    }

    pub fn on(&self) -> bool {
        self.on
    }

    pub fn game(&mut self, game: bool) {
        match (self.before, game) {
            (None, true) => {
                self.before = Some(self.on);
                self.on = true;
            }
            (Some(before), false) => {
                self.before = None;
                self.on = before;
            }
            _ => {}
        }
    }

    pub fn set(&mut self, on: bool) {
        self.on = on;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Job {
    Limit,
    Clear,
    /// Clears what a crash left behind, then looks for a missing setup, so the button shows it
    /// before the first click.
    Probe,
}

#[derive(Debug)]
enum Outcome {
    On,
    /// `Some` holds a limit that somebody else set. It stays.
    Off(Option<Cpus>),
    /// A limit did not work, or cannot.
    Failed(String),
    /// A clear did not work, so the limit may still be there.
    Stuck(String),
}

type Task = Pin<Box<dyn Future<Output = Outcome> + Send>>;

struct Limit {
    manager: Systemd,
    slice: &'static str,
    split: Arc<Split>,
    cgroup_root: PathBuf,
    /// A write that was given up has no reply yet, so a read may not show it. systemd answers in
    /// order, so the reply to a later write settles it.
    unanswered: AtomicBool,
}

impl Limit {
    async fn work(&self, job: Job) -> Outcome {
        let work = async {
            if job == Job::Limit {
                return match self.limit().await {
                    Ok(()) => Outcome::On,
                    Err(error) => Outcome::Failed(error),
                };
            }
            let kept = match self.clear().await {
                Ok(kept) => kept,
                Err(error) => return Outcome::Stuck(error),
            };
            if job == Job::Probe
                && let Err(error) = self.delegated().await
            {
                return Outcome::Failed(error);
            }
            Outcome::Off(kept)
        };
        match tokio::time::timeout(CHANGE_TIMEOUT, work).await {
            Ok(outcome) => outcome,
            Err(_) if job == Job::Limit => Outcome::Failed(NO_ANSWER.to_owned()),
            Err(_) => Outcome::Stuck(NO_ANSWER.to_owned()),
        }
    }

    /// The user manager can only use the controllers that the system manager hands to it.
    async fn delegated(&self) -> Result<(), String> {
        let group = self
            .manager
            .control_group()
            .await
            .map_err(|err| describe(&err))?;
        let file = self
            .cgroup_root
            .join(group.trim_start_matches('/'))
            .join("cgroup.controllers");
        let controllers = fs::read_to_string(&file)
            .map_err(|err| format!("cannot read {}: {err}.", file.display()))?;
        if controllers
            .split_whitespace()
            .any(|controller| controller == "cpuset")
        {
            Ok(())
        } else {
            Err(String::from(
                "The user manager cannot limit CPUs. It needs Delegate=cpuset and a reboot.",
            ))
        }
    }

    /// Whether Docker is there to limit. Fails when it runs outside its slice.
    async fn docker(&self) -> Result<bool, String> {
        match self
            .manager
            .service_slice(DOCKER_SERVICE)
            .await
        {
            Ok(None) => Ok(false),
            Ok(Some(slice)) if slice == DOCKER => Ok(true),
            Ok(Some(slice)) => Err(format!(
                "{DOCKER_SERVICE} runs in {slice}, not in {DOCKER}."
            )),
            Err(err) => Err(describe(&err)),
        }
    }

    async fn limit(&self) -> Result<(), String> {
        if self.slice == DOCKER {
            if !self.docker().await? {
                return Ok(());
            }
        } else {
            self.delegated().await?;
        }
        let (slice, apps) = (self.slice, &self.split.apps);
        let cpus = self.read().await?;
        if self.foreign(&cpus) {
            return Err(format!(
                "{slice} already has another limit, CPUs {}.",
                cpus.allowed
            ));
        }
        if self.unanswered() || cpus.allowed != *apps {
            self.write(apps).await?;
        }
        let now = self
            .settled(|cpus| !cpus.running || cpus.effective == *apps)
            .await?;
        match now {
            None => Ok(()),
            Some(now) if now.effective.is_empty() => {
                Err(format!("the kernel does not limit {slice}."))
            }
            Some(now) => Err(format!(
                "{slice} still runs on CPUs {}.",
                now.effective
            )),
        }
    }

    /// Clears only a limit this module set, and returns any other. It writes the full list, since
    /// systemd drops the cpuset controller for an empty one, and the kernel refuses that while a
    /// group inside, such as a Docker build's, still uses it.
    async fn clear(&self) -> Result<Option<Cpus>, String> {
        let Split { all, apps } = &*self.split;
        if !self.unanswered() {
            let cpus = self.read().await?;
            if self.foreign(&cpus) {
                return Ok(Some(cpus.allowed));
            }
            // systemd keeps the full list as set even when the kernel refused it.
            let refused = cpus.allowed == *all && cpus.effective == *apps;
            if cpus.allowed != *apps && !refused {
                return Ok(None);
            }
        }
        self.write(all).await?;
        match self
            .settled(|cpus| cpus.effective != *apps)
            .await?
        {
            None => Ok(None),
            Some(_) => Err(format!(
                "{} still runs on CPUs {apps}.",
                self.slice
            )),
        }
    }

    fn foreign(&self, cpus: &SliceState) -> bool {
        let Split { all, apps } = &*self.split;
        !cpus.allowed.is_empty() && cpus.allowed != *all && cpus.allowed != *apps
    }

    fn unanswered(&self) -> bool {
        self.unanswered.load(Ordering::Relaxed)
    }

    async fn read(&self) -> Result<SliceState, String> {
        let cpus = self
            .manager
            .slice_cpus(self.slice)
            .await
            .map_err(|err| describe(&err))?;
        Ok(SliceState {
            allowed: Cpus::from_mask(cpus.allowed),
            effective: Cpus::from_mask(cpus.effective),
            running: cpus.running,
        })
    }

    async fn write(&self, cpus: &Cpus) -> Result<(), String> {
        self.unanswered
            .store(true, Ordering::Relaxed);
        let reply = self
            .manager
            .set_allowed_cpus(self.slice, cpus.mask())
            .await;
        self.unanswered
            .store(false, Ordering::Relaxed);
        reply.map_err(|err| match &err {
            zbus::Error::FDO(refusal)
                if matches!(
                    **refusal,
                    fdo::Error::AccessDenied(_) | fdo::Error::InteractiveAuthorizationRequired(_)
                ) =>
            {
                format!(
                    "no permission to limit {}. Its polkit rule is missing.",
                    self.slice
                )
            }
            err => describe(err),
        })
    }

    /// `None` once `done` holds, else the last state read.
    async fn settled(
        &self,
        done: impl Fn(&SliceState) -> bool,
    ) -> Result<Option<SliceState>, String> {
        let mut left = READS;
        loop {
            let cpus = self.read().await?;
            left -= 1;
            if done(&cpus) {
                return Ok(None);
            }
            if left == 0 {
                return Ok(Some(cpus));
            }
            tokio::time::sleep(READ_PAUSE).await;
        }
    }
}

struct SliceState {
    allowed: Cpus,
    effective: Cpus,
    running: bool,
}

fn describe(err: &zbus::Error) -> String {
    let err = err.to_string();
    format!("systemd: {}.", err.trim_end_matches('.'))
}

/// One slice. A new job replaces the one that runs, and a failed clear repeats until it works.
struct Side {
    limit: Arc<Limit>,
    running: Option<Task>,
    job: Job,
    retry: Duration,
    /// A job has no outcome yet. A repeated clear does not count.
    busy: bool,
}

impl Side {
    fn new(limit: Limit) -> Self {
        Self { limit: Arc::new(limit), running: None, job: Job::Clear, retry: RETRY.0, busy: false }
    }

    fn start(&mut self, job: Job) {
        self.job = job;
        self.retry = RETRY.0;
        self.busy = true;
        self.run(Duration::ZERO);
    }

    fn run(&mut self, pause: Duration) {
        let (limit, job) = (Arc::clone(&self.limit), self.job);
        self.running = Some(Box::pin(async move {
            tokio::time::sleep(pause).await;
            limit.work(job).await
        }));
    }

    async fn outcome(&mut self) -> Outcome {
        let Some(running) = &mut self.running else {
            return std::future::pending().await;
        };
        let outcome = running.await;
        self.running = None;
        if let Outcome::Stuck(error) = &outcome {
            if self.busy {
                warn!(
                    "isolation cannot clear {}: {error}",
                    self.limit.slice
                );
            }
            self.run(self.retry);
            self.retry = (self.retry * 2).min(RETRY.1);
        }
        self.busy = false;
        outcome
    }
}

/// Runs until `rx` closes, then clears the limits. `games` holds `None` until the first scan.
pub(crate) async fn run(
    config: Config,
    proc_root: PathBuf,
    sys_root: PathBuf,
    state: watch::Sender<State>,
    effects: mpsc::UnboundedSender<Effect>,
    mut games: watch::Receiver<Option<bool>>,
    mut rx: mpsc::UnboundedReceiver<Msg>,
) {
    let Some(split) = Split::read(&sys_root).map(Arc::new) else {
        info!("isolation stays off: {NO_CACHE}");
        while rx.recv().await.is_some() {
            post(&effects, FAILED, NO_CACHE.to_owned(), true);
        }
        return;
    };
    let side = |manager, slice| {
        Side::new(Limit {
            manager,
            slice,
            split: Arc::clone(&split),
            cgroup_root: sys_root.join("fs/cgroup"),
            unanswered: AtomicBool::new(false),
        })
    };
    let mut follow = config.games;
    // The first scan decides, so a restart during a game does not turn isolation off for a moment.
    let game = follow
        && games
            .wait_for(Option::is_some)
            .await
            .is_ok_and(|game| *game == Some(true));
    let mut part = Part {
        apps: side(config.user, APPS),
        docker: config
            .system
            .map(|manager| side(manager, DOCKER)),
        split: Arc::clone(&split),
        switch: Switch::start(game),
        failed: false,
        docker_error: None,
        asked: false,
        state,
        effects,
    };
    if game {
        part.apply();
    } else {
        part.clear(Job::Probe);
    }
    loop {
        tokio::select! {
            msg = rx.recv() => {
                let Some(msg) = msg else { break };
                let on = part.wanted(msg);
                if follow && let Some(game) = scan(&proc_root, config.uid).await {
                    part.switch.game(game);
                }
                part.switch.set(on);
                part.asked = true;
                part.apply();
            }
            changed = games.changed(), if follow => {
                follow = changed.is_ok();
                let game = *games.borrow_and_update() == Some(true);
                let on = part.switch.on();
                part.switch.game(game);
                if part.switch.on() != on {
                    part.apply();
                }
            }
            outcome = part.apps.outcome() => part.apps_done(outcome),
            outcome = docker_outcome(&mut part.docker) => part.docker_done(outcome),
        }
        part.answer();
    }
    part.stop().await;
}

/// The periodic scan can be 2 s old, so a press right after a game's start or exit would count for
/// the wrong side of it. `None` keeps what that scan said.
async fn scan(proc_root: &Path, uid: u32) -> Option<bool> {
    let mut scanner = Scanner::new(proc_root).desktop_user(uid);
    let games = on_thread("isolation-scan", move || scanner.scan());
    tokio::time::timeout(SCAN_TIMEOUT, games)
        .await
        .ok()??
        .ok()
        .map(|games| games.other_user)
}

async fn docker_outcome(docker: &mut Option<Side>) -> Outcome {
    match docker {
        Some(docker) => docker.outcome().await,
        None => std::future::pending().await,
    }
}

struct Part {
    apps: Side,
    docker: Option<Side>,
    split: Arc<Split>,
    switch: Switch,
    /// The last try to limit the apps failed, and what it left is being cleared.
    failed: bool,
    /// Why Docker is not where the switch wants it.
    docker_error: Option<String>,
    /// A command waits for its popup and toast.
    asked: bool,
    state: watch::Sender<State>,
    effects: mpsc::UnboundedSender<Effect>,
}

impl Part {
    /// A limit that could not be cleared still shows as on, so a press tries to clear it again.
    fn wanted(&self, msg: Msg) -> bool {
        match msg {
            Msg::Set(on) => on,
            Msg::Toggle => {
                let stuck = !self.apps.busy && self.shows() == Some(Isolation::On);
                !self.switch.on() && !stuck
            }
        }
    }

    fn apply(&mut self) {
        self.failed = false;
        if self.switch.on() {
            // Docker follows once the apps are limited. It is never limited alone.
            self.apps.start(Job::Limit);
        } else {
            self.clear(Job::Clear);
        }
    }

    /// Both at once, so a stuck system bus does not keep the apps limited.
    fn clear(&mut self, job: Job) {
        self.apps.start(job);
        self.start_docker(Job::Clear);
    }

    fn start_docker(&mut self, job: Job) {
        match &mut self.docker {
            Some(docker) => docker.start(job),
            None => self.docker_error = Some(NO_SYSTEM.to_owned()),
        }
    }

    fn apps_done(&mut self, outcome: Outcome) {
        match outcome {
            Outcome::On => {
                info!("isolation is on");
                self.show(Isolation::On);
                self.start_docker(Job::Limit);
            }
            Outcome::Off(_) if self.failed => {}
            Outcome::Off(kept) => {
                info!("isolation is off");
                self.show(Isolation::Off);
                if let Some(cpus) = kept
                    && std::mem::take(&mut self.asked)
                {
                    let body = format!("{APPS} keeps another limit, CPUs {cpus}.");
                    post(&self.effects, "Isolation off", body, false);
                }
            }
            Outcome::Failed(error) => {
                warn!("isolation failed: {error}");
                self.show(Isolation::Failed);
                self.fail(error);
                // A limit the kernel does not apply would start to work later, with the switch off.
                self.failed = true;
                self.switch.set(false);
                self.clear(Job::Clear);
            }
            Outcome::Stuck(error) => {
                if self.shows() != Some(Isolation::On) {
                    self.show(Isolation::Failed);
                }
                self.fail(error);
            }
        }
    }

    fn docker_done(&mut self, outcome: Outcome) {
        self.docker_error = match outcome {
            Outcome::On | Outcome::Off(None) => None,
            Outcome::Off(Some(cpus)) => Some(format!(
                "{DOCKER} has another limit, CPUs {cpus}."
            )),
            Outcome::Failed(error) => {
                warn!("isolation leaves Docker out: {error}");
                Some(error)
            }
            Outcome::Stuck(error) => Some(error),
        };
    }

    fn shows(&self) -> Option<Isolation> {
        self.state.borrow().isolation
    }

    fn show(&self, isolation: Isolation) {
        self.state
            .send_if_modified(|state| state.isolation.replace(isolation) != Some(isolation));
    }

    fn fail(&mut self, error: String) {
        if std::mem::take(&mut self.asked) {
            post(&self.effects, FAILED, error, true);
        }
    }

    /// Answers a command once both slices are done with it.
    fn answer(&mut self) {
        let busy = self.apps.busy
            || self
                .docker
                .as_ref()
                .is_some_and(|docker| docker.busy);
        if busy || !std::mem::take(&mut self.asked) {
            return;
        }
        let summary = if self.switch.on() { "Isolation on" } else { "Isolation off" };
        post(&self.effects, summary, self.body(), false);
    }

    fn body(&self) -> String {
        let apps = &self.split.apps;
        match (self.switch.on(), &self.docker_error) {
            (true, None) => format!("Apps and builds stay on CPUs {apps}."),
            (true, Some(error)) => {
                format!("Apps stay on CPUs {apps}. Docker is not limited: {error}")
            }
            (false, Some(error)) => {
                format!("Apps use all CPUs. Docker may still be limited: {error}")
            }
            (false, None) => String::from(match self.switch.before {
                None => "Apps and builds use all CPUs.",
                Some(true) => "Apps and builds use all CPUs until the game exits.",
                Some(false) => "Apps and builds use all CPUs until the next game.",
            }),
        }
    }

    /// Replaces what still runs, so a call without an answer does not hold up the clear.
    async fn stop(mut self) {
        self.clear(Job::Clear);
        let (apps, docker) = (self.apps.outcome(), async {
            match &mut self.docker {
                Some(docker) => Some(docker.outcome().await),
                None => None,
            }
        });
        tokio::join!(apps, docker);
    }
}

fn post(
    effects: &mpsc::UnboundedSender<Effect>,
    summary: &'static str,
    body: String,
    critical: bool,
) {
    let _ = effects.send(Effect::Popup { icon: ICON, text: summary });
    let _ = effects.send(Effect::Notify { summary: summary.to_owned(), body, critical });
}
