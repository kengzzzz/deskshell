//! Core isolation: keeps apps and Docker off the CPUs that share the largest L3 cache.

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::time::Duration;

use tokio::sync::{mpsc, watch};
use tracing::{info, warn};
use zbus::fdo;

use crate::model::{Effect, Isolation, State};
use crate::systemd::Systemd;

/// Terminals, agents, browsers and `systemd-run --user` builds.
pub const APPS: &str = "app.slice";
/// The machine setup puts dockerd, its containers and its image builds here.
pub const DOCKER: &str = "system-docker.slice";
const DOCKER_SERVICE: &str = "docker.service";

const ICON: &str = "memory";
const FAILED: &str = "Isolation failed";
const NO_CACHE: &str = "This CPU has no single largest L3 cache.";

const CHANGE_TIMEOUT: Duration = Duration::from_secs(5);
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

    pub fn pick(&mut self, msg: Msg) {
        self.on = match msg {
            Msg::Toggle => !self.on,
            Msg::Set(on) => on,
        };
    }

    /// Keeps the switch at what the kernel does, so the next toggle tries the failed change again.
    fn failed(&mut self) {
        self.on = !self.on;
    }
}

#[derive(Debug)]
struct Change {
    on: bool,
    apps: Result<(), String>,
    docker: Result<(), String>,
}

type Task = Pin<Box<dyn Future<Output = Change> + Send>>;

#[derive(Debug, Clone)]
struct Limits {
    user: Systemd,
    system: Option<Systemd>,
    split: Split,
    cgroup_root: PathBuf,
}

impl Limits {
    fn change(&self, on: bool) -> Task {
        let limits = self.clone();
        Box::pin(async move {
            let change = async { if on { limits.set().await } else { limits.clear().await } };
            if let Ok(change) = tokio::time::timeout(CHANGE_TIMEOUT, change).await {
                return change;
            }
            if on {
                let _ = tokio::time::timeout(CHANGE_TIMEOUT, limits.clear()).await;
            }
            Change {
                on,
                apps: Err(String::from("systemd did not answer in time.")),
                docker: Ok(()),
            }
        })
    }

    async fn set(&self) -> Change {
        let apps = match self.ready().await {
            Ok(()) => self.limit(&self.user, APPS).await,
            Err(error) => Err(error),
        };
        if apps.is_err() {
            // A limit the kernel does not apply would start to work later, with the switch off.
            self.clear().await;
            return Change { on: true, apps, docker: Ok(()) };
        }
        let docker = match &self.system {
            Some(system) => self.limit_docker(system).await,
            None => Err(String::from("no connection to the system bus.")),
        };
        Change { on: true, apps, docker }
    }

    /// Both at once, so a stuck system bus does not keep the apps limited.
    async fn clear(&self) -> Change {
        let docker = async {
            match &self.system {
                Some(system) => self.free(system, DOCKER).await,
                None => Ok(()),
            }
        };
        let (apps, docker) = tokio::join!(self.free(&self.user, APPS), docker);
        Change { on: false, apps, docker }
    }

    /// The user manager can only use the controllers that the system manager hands to it.
    async fn ready(&self) -> Result<(), String> {
        let group = self
            .user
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

    async fn limit_docker(&self, system: &Systemd) -> Result<(), String> {
        match system
            .service_slice(DOCKER_SERVICE)
            .await
        {
            Ok(None) => Ok(()),
            Ok(Some(slice)) if slice == DOCKER => self.limit(system, DOCKER).await,
            Ok(Some(slice)) => Err(format!(
                "{DOCKER_SERVICE} runs in {slice}, not in {DOCKER}."
            )),
            Err(err) => Err(describe(&err)),
        }
    }

    async fn limit(&self, manager: &Systemd, slice: &str) -> Result<(), String> {
        let Split { all, apps } = &self.split;
        let cpus = read(manager, slice).await?;
        if cpus.allowed != *apps {
            if !cpus.allowed.is_empty() && cpus.allowed != *all {
                return Err(format!(
                    "{slice} already has another limit, CPUs {}.",
                    cpus.allowed
                ));
            }
            write(manager, slice, apps).await?;
        }
        let now = settled(manager, slice, |cpus| {
            !cpus.running || cpus.effective == *apps
        })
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

    /// Clears only a limit this module set. It writes the full list, since systemd drops the
    /// cpuset controller for an empty one, and the kernel refuses that while a group inside, such
    /// as a Docker build's, still uses it.
    async fn free(&self, manager: &Systemd, slice: &str) -> Result<(), String> {
        let Split { all, apps } = &self.split;
        let cpus = read(manager, slice).await?;
        // systemd keeps the full list as set even when the kernel refused it.
        let refused = cpus.allowed == *all && cpus.effective == *apps;
        if cpus.allowed != *apps && !refused {
            return Ok(());
        }
        write(manager, slice, all).await?;
        match settled(manager, slice, |cpus| cpus.effective != *apps).await? {
            None => Ok(()),
            Some(_) => Err(format!("{slice} still runs on CPUs {apps}.")),
        }
    }
}

struct SliceState {
    allowed: Cpus,
    effective: Cpus,
    running: bool,
}

async fn read(manager: &Systemd, slice: &str) -> Result<SliceState, String> {
    let cpus = manager
        .slice_cpus(slice)
        .await
        .map_err(|err| describe(&err))?;
    Ok(SliceState {
        allowed: Cpus::from_mask(cpus.allowed),
        effective: Cpus::from_mask(cpus.effective),
        running: cpus.running,
    })
}

async fn write(manager: &Systemd, slice: &str, cpus: &Cpus) -> Result<(), String> {
    manager
        .set_allowed_cpus(slice, cpus.mask())
        .await
        .map_err(|err| match &err {
            zbus::Error::FDO(refusal)
                if matches!(
                    **refusal,
                    fdo::Error::AccessDenied(_) | fdo::Error::InteractiveAuthorizationRequired(_)
                ) =>
            {
                format!("no permission to limit {slice}. Its polkit rule is missing.")
            }
            err => describe(err),
        })
}

/// `None` once `done` holds, else the last state read.
async fn settled(
    manager: &Systemd,
    slice: &str,
    done: impl Fn(&SliceState) -> bool,
) -> Result<Option<SliceState>, String> {
    let mut left = READS;
    loop {
        let cpus = read(manager, slice).await?;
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

fn describe(err: &zbus::Error) -> String {
    let err = err.to_string();
    format!("systemd: {}.", err.trim_end_matches('.'))
}

/// Runs until `rx` closes, then clears the limits. `games` holds `None` until the first scan.
pub(crate) async fn run(
    config: Config,
    sys_root: PathBuf,
    state: watch::Sender<State>,
    effects: mpsc::UnboundedSender<Effect>,
    mut games: watch::Receiver<Option<bool>>,
    mut rx: mpsc::UnboundedReceiver<Msg>,
) {
    let Some(split) = Split::read(&sys_root) else {
        info!("isolation stays off: {NO_CACHE}");
        while rx.recv().await.is_some() {
            post(&effects, FAILED, NO_CACHE.to_owned(), true);
        }
        return;
    };
    let limits = Limits {
        user: config.user,
        system: config.system,
        split,
        cgroup_root: sys_root.join("fs/cgroup"),
    };
    let part = Part { limits, state, effects };
    // The first scan decides, so a restart during a game does not turn isolation off for a moment.
    let mut switch = if config.games {
        let Ok(first) = games
            .wait_for(Option::is_some)
            .await
            .map(|game| *game == Some(true))
        else {
            return;
        };
        Switch::start(first)
    } else {
        Switch::start(false)
    };
    let mut follow = config.games;
    let mut running = Some(part.first(switch.on()));
    let mut stale = false;
    let mut asked = false;
    loop {
        tokio::select! {
            msg = rx.recv() => match msg {
                None => break,
                Some(msg) => {
                    switch.pick(msg);
                    asked = true;
                    stale = true;
                }
            },
            changed = games.changed(), if follow => {
                follow = changed.is_ok();
                let game = *games.borrow_and_update() == Some(true);
                let on = switch.on();
                switch.game(game);
                stale |= switch.on() != on;
            }
            change = wait(&mut running) => {
                running = None;
                if !stale {
                    part.finish(change, &mut switch, std::mem::take(&mut asked));
                }
            }
        }
        if stale && running.is_none() {
            stale = false;
            running = Some(part.limits.change(switch.on()));
        }
    }
    if let Some(running) = running {
        running.await;
    }
    let change = part.limits.change(false).await;
    for error in [change.apps, change.docker]
        .into_iter()
        .filter_map(Result::err)
    {
        warn!("isolation may stay on: {error}");
    }
}

async fn wait(running: &mut Option<Task>) -> Change {
    match running {
        Some(running) => running.await,
        None => std::future::pending().await,
    }
}

struct Part {
    limits: Limits,
    state: watch::Sender<State>,
    effects: mpsc::UnboundedSender<Effect>,
}

impl Part {
    /// With isolation off it clears what a crash left behind, and finds a missing setup, so the
    /// button shows it before the first click.
    fn first(&self, on: bool) -> Task {
        if on {
            return self.limits.change(true);
        }
        let clear = self.limits.change(false);
        let limits = self.limits.clone();
        Box::pin(async move {
            let change = clear.await;
            match limits.ready().await {
                Err(error) if change.apps.is_ok() => {
                    Change { on: true, apps: Err(error), docker: Ok(()) }
                }
                _ => change,
            }
        })
    }

    fn finish(&self, change: Change, switch: &mut Switch, asked: bool) {
        let Change { on, apps, docker } = change;
        let isolation = match (&apps, on) {
            (Ok(()), true) | (Err(_), false) => Isolation::On,
            (Ok(()), false) => Isolation::Off,
            (Err(_), true) => Isolation::Failed,
        };
        if apps.is_err() && switch.on() == on {
            switch.failed();
        }
        self.state
            .send_if_modified(|state| state.isolation.replace(isolation) != Some(isolation));
        match &apps {
            Ok(()) => info!(on, "isolation"),
            Err(error) => warn!(on, "isolation failed: {error}"),
        }
        if let Err(error) = &docker {
            warn!(on, "isolation leaves Docker out: {error}");
        }
        if !asked {
            return;
        }
        match apps {
            Err(error) => post(&self.effects, FAILED, error, true),
            Ok(()) => {
                let summary = if on { "Isolation on" } else { "Isolation off" };
                let body = self.body(on, docker.err(), switch.before);
                post(&self.effects, summary, body, false);
            }
        }
    }

    fn body(&self, on: bool, docker: Option<String>, before: Option<bool>) -> String {
        let apps = &self.limits.split.apps;
        match (on, docker) {
            (true, None) => format!("Apps and builds stay on CPUs {apps}."),
            (true, Some(error)) => {
                format!("Apps stay on CPUs {apps}. Docker is not limited: {error}")
            }
            (false, Some(error)) => {
                format!("Apps use all CPUs. Docker stays on CPUs {apps}: {error}")
            }
            (false, None) => String::from(match before {
                None => "Apps and builds use all CPUs.",
                Some(true) => "Apps and builds use all CPUs until the game exits.",
                Some(false) => "Apps and builds use all CPUs until the next game.",
            }),
        }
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
