//! Core isolation against a fake sysfs, a fake `/proc` and two fake systemd managers.

mod common;

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::{EmptyUpdates, PrivateBus, TempDir, cpufreq_tree, until, write};
use deskshell_system::isolation::{APPS, Config as Isolate, Cpus, DOCKER, Split, Switch};
use deskshell_system::systemd::{Systemd, unit_path};
use deskshell_system::{
    Backends, Command, Config, Effect, Isolation, NoGpu, PowerMode, Service, State,
};
use tokio::sync::{mpsc, watch};
use zbus::{Connection, OwnedVariant, fdo, interface};

const ALL: &str = "0-31";
const CACHE: &str = "0-7,16-23";
const REST: &str = "8-15,24-31";
const USER_GROUP: &str = "/user.slice/user-1000.slice/user@1000.service";
const TICK: Duration = Duration::from_millis(20);

fn cpus(list: &str) -> Cpus {
    Cpus::parse(list).unwrap()
}

#[derive(Debug, Default)]
struct Slice {
    allowed: Vec<u8>,
    effective: Vec<u8>,
    running: bool,
    /// The kernel keeps the old CPUs.
    stuck: bool,
    /// polkit refuses the change.
    denied: bool,
}

impl Slice {
    fn running() -> Self {
        Self { running: true, ..Self::default() }
    }

    fn limited(list: &str) -> Self {
        let mask = padded(cpus(list).mask());
        Self { allowed: mask.clone(), effective: mask, ..Self::running() }
    }
}

/// systemd rounds a bitmask up to 8 bytes.
fn padded(mask: &[u8]) -> Vec<u8> {
    let mut mask = mask.to_vec();
    mask.resize(mask.len().next_multiple_of(8), 0);
    mask
}

#[derive(Debug, Default)]
struct Systemctl {
    slices: HashMap<String, Slice>,
    /// `(slice, CPUs)` of each change, in order.
    changes: Vec<(String, String)>,
    docker_slice: Option<&'static str>,
    delay: Duration,
}

type Shared = Arc<Mutex<Systemctl>>;

/// systemd handles the calls of one client in order, also while polkit thinks about one.
struct Manager(Shared, tokio::sync::Mutex<()>);

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.freedesktop.DBus.Error")]
enum Refused {
    #[zbus(error)]
    ZBus(zbus::Error),
    InteractiveAuthorizationRequired(String),
}

#[interface(name = "org.freedesktop.systemd1.Manager")]
impl Manager {
    #[zbus(property)]
    fn control_group(&self) -> String {
        USER_GROUP.to_owned()
    }

    async fn set_unit_properties(
        &self,
        name: String,
        runtime: bool,
        properties: Vec<(String, OwnedVariant)>,
    ) -> Result<(), Refused> {
        let _turn = self.1.lock().await;
        let delay = self.0.lock().unwrap().delay;
        tokio::time::sleep(delay).await;
        assert!(runtime, "a limit never outlives the boot");
        let [(property, value)] = <[_; 1]>::try_from(properties).unwrap();
        assert_eq!(property, "AllowedCPUs");
        let mask: Vec<u8> = value.try_into().unwrap();
        assert!(
            mask.iter().any(|&byte| byte != 0),
            "an empty limit drops the cpuset controller"
        );
        let mut systemd = self.0.lock().unwrap();
        let list = Cpus::from_mask(mask.clone()).to_string();
        let slice = systemd.slices.get_mut(&name).unwrap();
        if slice.denied {
            return Err(Refused::InteractiveAuthorizationRequired(
                String::from("Interactive authentication required."),
            ));
        }
        slice.allowed = padded(&mask);
        if slice.running && !slice.stuck {
            slice.effective = slice.allowed.clone();
        }
        systemd.changes.push((name, list));
        Ok(())
    }
}

struct SliceUnit(Shared, &'static str);

#[interface(name = "org.freedesktop.systemd1.Slice")]
impl SliceUnit {
    #[zbus(property, name = "AllowedCPUs")]
    fn allowed_cpus(&self) -> Vec<u8> {
        self.0.lock().unwrap().slices[self.1]
            .allowed
            .clone()
    }

    #[zbus(property, name = "EffectiveCPUs")]
    fn effective_cpus(&self) -> Vec<u8> {
        self.0.lock().unwrap().slices[self.1]
            .effective
            .clone()
    }

    #[zbus(property)]
    fn control_group(&self) -> String {
        if self.0.lock().unwrap().slices[self.1].running {
            format!("/{}", self.1)
        } else {
            String::new()
        }
    }
}

struct Unit(Shared);

#[interface(name = "org.freedesktop.systemd1.Unit")]
impl Unit {
    #[zbus(property)]
    fn load_state(&self) -> &'static str {
        match self.0.lock().unwrap().docker_slice {
            Some(_) => "loaded",
            None => "not-found",
        }
    }
}

struct DockerService(Shared);

#[interface(name = "org.freedesktop.systemd1.Service")]
impl DockerService {
    #[zbus(property)]
    fn slice(&self) -> fdo::Result<&'static str> {
        self.0
            .lock()
            .unwrap()
            .docker_slice
            .ok_or_else(|| fdo::Error::UnknownProperty(String::from("Slice")))
    }
}

struct Bus {
    systemd: Shared,
    client: Systemd,
    _server: Connection,
    _bus: PrivateBus,
}

impl Bus {
    async fn start(slice: &'static str, state: Slice) -> Self {
        let systemd = Shared::default();
        {
            let mut systemd = systemd.lock().unwrap();
            systemd
                .slices
                .insert(slice.to_owned(), state);
            systemd.docker_slice = Some(DOCKER);
        }
        let bus = PrivateBus::start();
        let docker = unit_path("docker.service");
        let server = zbus::connection::Builder::address(bus.address.as_str())
            .name("org.freedesktop.systemd1")
            .serve_at(
                "/org/freedesktop/systemd1",
                Manager(
                    Arc::clone(&systemd),
                    tokio::sync::Mutex::default(),
                ),
            )
            .serve_at(
                unit_path(slice),
                SliceUnit(Arc::clone(&systemd), slice),
            )
            .serve_at(docker.as_str(), Unit(Arc::clone(&systemd)))
            .serve_at(
                docker.as_str(),
                DockerService(Arc::clone(&systemd)),
            )
            .build()
            .await
            .unwrap();
        let client = Systemd::new(&bus.connect().await)
            .await
            .unwrap();
        Self { systemd, client, _server: server, _bus: bus }
    }

    fn delay(&self, delay: Duration) {
        self.systemd.lock().unwrap().delay = delay;
    }

    fn slice(&self, slice: &str, change: impl FnOnce(&mut Slice)) {
        change(
            self.systemd
                .lock()
                .unwrap()
                .slices
                .get_mut(slice)
                .unwrap(),
        );
    }

    async fn turns(&self, slice: &str, list: &str) {
        tokio::time::timeout(Duration::from_secs(10), async {
            while self.effective(slice) != list {
                tokio::time::sleep(TICK).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{slice} is on {}", self.effective(slice)));
    }

    fn changes(&self) -> Vec<String> {
        self.systemd
            .lock()
            .unwrap()
            .changes
            .iter()
            .map(|(_, list)| list.clone())
            .collect()
    }

    fn effective(&self, slice: &str) -> String {
        let mask = self.systemd.lock().unwrap().slices[slice]
            .effective
            .clone();
        Cpus::from_mask(mask).to_string()
    }
}

fn l3(sys: &Path, cpu: u32, size: &str, shared: &str) {
    let cache = sys.join(format!("devices/system/cpu/cpu{cpu}/cache"));
    for (index, level) in [(0, 1), (1, 1), (2, 2)] {
        write(
            &cache.join(format!("index{index}/level")),
            format!("{level}\n"),
        );
    }
    write(&cache.join("index3/level"), "3\n");
    write(&cache.join("index3/size"), format!("{size}\n"));
    write(
        &cache.join("index3/shared_cpu_list"),
        format!("{shared}\n"),
    );
}

/// 32 CPUs in two L3 caches, of these sizes.
fn topology(sys: &Path, first: &str, second: &str) {
    write(
        &sys.join("devices/system/cpu/online"),
        format!("{ALL}\n"),
    );
    for cpu in 0..32 {
        if cpu % 16 < 8 {
            l3(sys, cpu, first, CACHE);
        } else {
            l3(sys, cpu, second, REST);
        }
    }
}

fn controllers(root: &Path, list: &str) {
    write(
        &root
            .join("sys/fs/cgroup")
            .join(USER_GROUP.trim_start_matches('/'))
            .join("cgroup.controllers"),
        format!("{list}\n"),
    );
}

fn game(root: &Path, pid: u32) {
    let dir = root.join("proc").join(pid.to_string());
    write(&dir.join("comm"), "reaper\n");
    write(
        &dir.join("cmdline"),
        b"reaper\0SteamLaunch\0AppId=620\0--\0game\0",
    );
    write(&dir.join("environ"), b"HOME=/home/user\0");
}

fn end(root: &Path, pid: u32) {
    fs::remove_dir_all(root.join("proc").join(pid.to_string())).unwrap();
}

struct Setup {
    root: TempDir,
    apps: Slice,
    docker: Slice,
    /// A game turns isolation on.
    games: bool,
    /// The fake games belong to the desktop user.
    own_games: bool,
    system_bus: bool,
    /// Between two game scans.
    interval: Duration,
}

impl Setup {
    fn new(tag: &str) -> Self {
        let root = TempDir::new(tag);
        let sys = root.path().join("sys");
        cpufreq_tree(&sys, "powersave", "power", "amd-pstate-epp");
        topology(&sys, "98304K", "32768K");
        controllers(root.path(), "cpuset cpu memory pids");
        fs::create_dir_all(root.path().join("proc")).unwrap();
        Self {
            root,
            apps: Slice::running(),
            docker: Slice::running(),
            games: true,
            own_games: false,
            system_bus: true,
            interval: TICK,
        }
    }

    fn path(&self) -> &Path {
        self.root.path()
    }

    async fn start(self) -> Fixture {
        let user = Bus::start(APPS, self.apps).await;
        let system = Bus::start(DOCKER, self.docker).await;
        let uid = rustix::process::getuid().as_raw();
        let mut config = Config::new();
        config.proc_root = self.root.path().join("proc");
        config.sys_root = self.root.path().join("sys");
        config.boost_interval = self.interval;
        config.isolation = Some(Isolate {
            user: user.client.clone(),
            system: self
                .system_bus
                .then(|| system.client.clone()),
            games: self.games,
            uid: if self.own_games { uid } else { uid + 1 },
        });
        let backends = Backends { gpu: Box::new(NoGpu), ..Backends::new(Arc::new(EmptyUpdates)) };
        let (service, state, effects) = Service::start(config, backends);
        Fixture { root: self.root, user, system, service, state, effects }
    }
}

struct Fixture {
    root: TempDir,
    user: Bus,
    system: Bus,
    service: Service,
    state: watch::Receiver<State>,
    effects: mpsc::UnboundedReceiver<Effect>,
}

impl Fixture {
    fn path(&self) -> &Path {
        self.root.path()
    }

    async fn becomes(&mut self, isolation: Isolation) {
        until(&mut self.state, |state| {
            state.isolation == Some(isolation)
        })
        .await;
    }

    async fn scans(&self) {
        tokio::time::sleep(TICK * 10).await;
    }

    async fn stays(&self, isolation: Isolation) {
        self.scans().await;
        assert_eq!(self.state.borrow().isolation, Some(isolation));
    }

    /// Sends a switch command and returns the popup and the toast it ends in.
    async fn switch(&mut self, command: Command) -> (&'static str, String, bool) {
        assert_eq!(
            self.answers(),
            [],
            "a game's own change is silent"
        );
        self.service.send(command);
        let text = loop {
            match self.effect().await {
                Effect::Popup { icon, text } => {
                    assert_eq!(icon, "memory");
                    break text;
                }
                Effect::RefreshMonitors => {}
                effect @ Effect::Notify { .. } => panic!("a toast before its popup: {effect:?}"),
            }
        };
        let Effect::Notify { summary, body, critical } = self.effect().await else {
            panic!("a popup without a toast");
        };
        assert_eq!(summary, text);
        (text, body, critical)
    }

    async fn effect(&mut self) -> Effect {
        tokio::time::timeout(Duration::from_secs(10), self.effects.recv())
            .await
            .expect("no answer in time")
            .unwrap()
    }

    fn answers(&mut self) -> Vec<Effect> {
        std::iter::from_fn(|| self.effects.try_recv().ok())
            .filter(|effect| *effect != Effect::RefreshMonitors)
            .collect()
    }

    /// Docker follows the apps, so the state can be ahead of it.
    async fn limited(&self) {
        self.user.turns(APPS, REST).await;
        self.system.turns(DOCKER, REST).await;
    }

    async fn free(&self) {
        self.user.turns(APPS, ALL).await;
        self.system.turns(DOCKER, ALL).await;
    }
}

const ON: &str = "Apps and builds stay on CPUs 8-15,24-31.";

fn answer(text: &'static str, body: &str) -> (&'static str, String, bool) {
    (text, body.to_owned(), false)
}

#[test]
fn cpu_lists() {
    for list in ["0", "0-31", "8-15,24-31", "0,2,4-5,63", "7-8"] {
        assert_eq!(cpus(list).to_string(), list);
    }
    assert_eq!(cpus("8-15,24-31\n").mask(), [0, 0xFF, 0, 0xFF]);
    assert_eq!(cpus("0-1,2,3").to_string(), "0-3");
    assert_eq!(
        Cpus::from_mask(vec![0xFF, 0, 0, 0, 0, 0, 0, 0]),
        cpus("0-7")
    );
    assert_eq!(Cpus::from_mask(vec![0; 8]), Cpus::default());
    assert_eq!(Cpus::default().to_string(), "");
    for bad in ["", "a", "3-1", "1-", "1,,2", "-1"] {
        assert_eq!(Cpus::parse(bad), None, "{bad:?}");
    }
}

#[test]
fn apps_get_every_cpu_outside_the_largest_cache() {
    let split = |first: &str, second: &str| {
        let dir = TempDir::new("isolation-split");
        topology(dir.path(), first, second);
        Split::read(dir.path())
    };
    assert_eq!(
        split("98304K", "32768K"),
        Some(Split { all: cpus(ALL), apps: cpus(REST) })
    );
    assert_eq!(
        split("32768K", "98304K").map(|split| split.apps),
        Some(cpus(CACHE)),
        "the order does not matter"
    );
    assert_eq!(split("32768K", "32768K"), None, "no largest one");

    let dir = TempDir::new("isolation-one-cache");
    write(
        &dir.path()
            .join("devices/system/cpu/online"),
        "0-1\n",
    );
    l3(dir.path(), 0, "98304K", "0-1");
    l3(dir.path(), 1, "98304K", "0-1");
    assert_eq!(Split::read(dir.path()), None, "nothing is left");
    let empty = TempDir::new("isolation-no-sysfs");
    assert_eq!(Split::read(empty.path()), None);
}

#[test]
fn three_caches_with_a_tie_below_the_largest() {
    let dir = TempDir::new("isolation-three-caches");
    write(
        &dir.path()
            .join("devices/system/cpu/online"),
        "0-5\n",
    );
    for (cpu, size, shared) in [
        (0, "32768K", "0-1"),
        (1, "32768K", "0-1"),
        (2, "32768K", "2-3"),
        (3, "32768K", "2-3"),
        (4, "98304K", "4-5"),
        (5, "98304K", "4-5"),
    ] {
        l3(dir.path(), cpu, size, shared);
    }
    assert_eq!(
        Split::read(dir.path()).map(|split| split.apps),
        Some(cpus("0-3"))
    );
}

#[test]
fn the_switch_goes_back_to_how_it_was_before_the_game() {
    for before in [false, true] {
        let mut switch = Switch::start(false);
        switch.set(before);
        switch.game(true);
        assert!(switch.on(), "a game turns it on");
        switch.set(false);
        switch.game(true);
        assert!(!switch.on(), "off holds during the game");
        switch.game(false);
        assert_eq!(switch.on(), before);
        switch.game(true);
        assert!(switch.on(), "the next game turns it on again");
        switch.game(false);
        assert_eq!(switch.on(), before);
    }
    let mut switch = Switch::start(true);
    assert!(switch.on());
    switch.game(false);
    assert!(
        !switch.on(),
        "a game found at start leaves it off"
    );
}

#[tokio::test]
async fn a_game_turns_it_on_for_as_long_as_it_runs() {
    let mut fixture = Setup::new("isolation-game")
        .start()
        .await;
    fixture.becomes(Isolation::Off).await;
    assert_eq!(
        fixture.user.changes(),
        [""; 0],
        "nothing to do without a game"
    );
    game(fixture.path(), 4242);
    fixture.becomes(Isolation::On).await;
    fixture.limited().await;
    game(fixture.path(), 4243);
    end(fixture.path(), 4242);
    fixture.stays(Isolation::On).await;
    end(fixture.path(), 4243);
    fixture.becomes(Isolation::Off).await;
    fixture.free().await;
    assert_eq!(fixture.user.changes(), [REST, ALL]);
    assert_eq!(fixture.system.changes(), [REST, ALL]);
    assert_eq!(fixture.answers(), [], "a game posts nothing");
    fixture.service.shutdown().await;
}

#[tokio::test]
async fn off_lasts_until_the_last_game_exits() {
    let mut fixture = Setup::new("isolation-off")
        .start()
        .await;
    game(fixture.path(), 4242);
    fixture.becomes(Isolation::On).await;
    fixture.limited().await;
    assert_eq!(
        fixture
            .switch(Command::ToggleIsolation)
            .await,
        answer(
            "Isolation off",
            "Apps and builds use all CPUs until the next game."
        )
    );
    fixture.free().await;
    game(fixture.path(), 4243);
    end(fixture.path(), 4242);
    fixture.stays(Isolation::Off).await;
    end(fixture.path(), 4243);
    fixture.stays(Isolation::Off).await;
    game(fixture.path(), 4244);
    fixture.becomes(Isolation::On).await;
    fixture.limited().await;
    fixture.service.shutdown().await;
}

#[tokio::test]
async fn it_goes_back_to_on_after_a_game() {
    let mut fixture = Setup::new("isolation-before")
        .start()
        .await;
    fixture.becomes(Isolation::Off).await;
    assert_eq!(
        fixture
            .switch(Command::ToggleIsolation)
            .await,
        answer("Isolation on", ON)
    );
    fixture.stays(Isolation::On).await;
    game(fixture.path(), 4242);
    fixture.stays(Isolation::On).await;
    assert_eq!(
        fixture
            .switch(Command::SetIsolation(false))
            .await,
        answer(
            "Isolation off",
            "Apps and builds use all CPUs until the game exits."
        )
    );
    assert_eq!(
        fixture
            .switch(Command::SetIsolation(true))
            .await,
        answer("Isolation on", ON)
    );
    fixture
        .switch(Command::ToggleIsolation)
        .await;
    end(fixture.path(), 4242);
    fixture.becomes(Isolation::On).await;
    fixture.limited().await;
    assert_eq!(
        fixture
            .switch(Command::ToggleIsolation)
            .await,
        answer("Isolation off", "Apps and builds use all CPUs.")
    );
    fixture.stays(Isolation::Off).await;
    fixture.service.shutdown().await;
}

#[tokio::test]
async fn presses_during_a_change_end_in_one_answer() {
    let mut fixture = Setup::new("isolation-presses")
        .start()
        .await;
    fixture.becomes(Isolation::Off).await;
    fixture
        .user
        .delay(Duration::from_millis(100));
    for _ in 0..2 {
        fixture
            .service
            .send(Command::ToggleIsolation);
    }
    assert_eq!(
        fixture
            .switch(Command::ToggleIsolation)
            .await,
        answer("Isolation on", ON)
    );
    fixture.stays(Isolation::On).await;
    assert_eq!(fixture.answers(), []);
    fixture.limited().await;
    fixture.service.shutdown().await;
}

#[tokio::test]
async fn a_stop_during_a_game_clears_the_limits() {
    let setup = Setup::new("isolation-stop");
    game(setup.path(), 4242);
    let mut fixture = setup.start().await;
    fixture.becomes(Isolation::On).await;
    assert_eq!(
        fixture.user.changes(),
        [REST],
        "a game found at start turns it on at once"
    );
    fixture.limited().await;
    let Fixture { user, system, service, .. } = fixture;
    service.shutdown().await;
    assert_eq!(user.effective(APPS), ALL);
    assert_eq!(system.effective(DOCKER), ALL);
}

#[tokio::test]
async fn a_start_clears_what_a_crash_left() {
    let mut setup = Setup::new("isolation-leftover");
    setup.apps = Slice::limited(REST);
    setup.docker = Slice::limited(REST);
    let mut fixture = setup.start().await;
    fixture.becomes(Isolation::Off).await;
    fixture.free().await;
    fixture.service.shutdown().await;
}

#[tokio::test]
async fn a_limit_set_by_hand_stays() {
    let mut setup = Setup::new("isolation-by-hand");
    setup.apps = Slice::limited("0-3");
    let mut fixture = setup.start().await;
    fixture.becomes(Isolation::Off).await;
    assert_eq!(
        fixture
            .switch(Command::ToggleIsolation)
            .await,
        (
            "Isolation failed",
            String::from("app.slice already has another limit, CPUs 0-3."),
            true
        )
    );
    fixture.becomes(Isolation::Failed).await;
    fixture.service.shutdown().await;
    assert_eq!(fixture.user.effective(APPS), "0-3");
    assert_eq!(fixture.user.changes(), [""; 0]);
    assert_eq!(
        fixture.system.changes(),
        [""; 0],
        "Docker is not limited alone"
    );
}

#[tokio::test]
async fn a_game_of_the_desktop_user_does_not_turn_it_on() {
    let mut setup = Setup::new("isolation-own-game");
    setup.own_games = true;
    let mut fixture = setup.start().await;
    fixture.becomes(Isolation::Off).await;
    game(fixture.path(), 4242);
    fixture.stays(Isolation::Off).await;
    assert_eq!(fixture.user.changes(), [""; 0]);
    fixture.service.shutdown().await;
}

#[tokio::test]
async fn games_leave_it_alone_when_told_to() {
    let mut setup = Setup::new("isolation-no-games");
    setup.games = false;
    let mut fixture = setup.start().await;
    fixture.becomes(Isolation::Off).await;
    game(fixture.path(), 4242);
    fixture.stays(Isolation::Off).await;
    fixture
        .switch(Command::ToggleIsolation)
        .await;
    end(fixture.path(), 4242);
    fixture.stays(Isolation::On).await;
    assert_eq!(
        fixture
            .switch(Command::ToggleIsolation)
            .await,
        answer("Isolation off", "Apps and builds use all CPUs.")
    );
    fixture.service.shutdown().await;
}

#[tokio::test]
async fn a_cpu_mode_pick_during_a_game_keeps_it() {
    let mut fixture = Setup::new("isolation-cpu-mode")
        .start()
        .await;
    fixture.becomes(Isolation::Off).await;
    game(fixture.path(), 4242);
    fixture.becomes(Isolation::On).await;
    fixture
        .service
        .send(Command::SetCpuMode(PowerMode::Balanced));
    until(&mut fixture.state, |state| {
        state.cpu_power.mode == Some(PowerMode::Balanced)
    })
    .await;
    fixture.stays(Isolation::On).await;
    fixture.limited().await;
    fixture.service.shutdown().await;
}

#[tokio::test]
async fn without_its_polkit_rule_only_docker_stays_free() {
    let mut setup = Setup::new("isolation-no-polkit");
    setup.docker.denied = true;
    let mut fixture = setup.start().await;
    fixture.becomes(Isolation::Off).await;
    assert_eq!(
        fixture
            .switch(Command::ToggleIsolation)
            .await,
        answer(
            "Isolation on",
            "Apps stay on CPUs 8-15,24-31. Docker is not limited: no permission to limit \
             system-docker.slice. Its polkit rule is missing."
        )
    );
    fixture.becomes(Isolation::On).await;
    assert_eq!(fixture.user.effective(APPS), REST);
    fixture.service.shutdown().await;
}

#[tokio::test]
async fn docker_in_another_slice_or_not_installed() {
    let mut fixture = Setup::new("isolation-docker")
        .start()
        .await;
    fixture.becomes(Isolation::Off).await;
    fixture
        .system
        .systemd
        .lock()
        .unwrap()
        .docker_slice = Some("system.slice");
    assert_eq!(
        fixture
            .switch(Command::ToggleIsolation)
            .await,
        answer(
            "Isolation on",
            "Apps stay on CPUs 8-15,24-31. Docker is not limited: docker.service runs in \
             system.slice, not in system-docker.slice."
        )
    );
    fixture
        .switch(Command::ToggleIsolation)
        .await;
    fixture
        .system
        .systemd
        .lock()
        .unwrap()
        .docker_slice = None;
    assert_eq!(
        fixture
            .switch(Command::ToggleIsolation)
            .await,
        answer("Isolation on", ON)
    );
    assert_eq!(fixture.system.changes(), [""; 0]);
    fixture.service.shutdown().await;
}

#[tokio::test]
async fn a_stopped_docker_is_limited_for_its_next_start() {
    let mut setup = Setup::new("isolation-docker-stopped");
    setup.docker = Slice::default();
    let mut fixture = setup.start().await;
    fixture.becomes(Isolation::Off).await;
    assert_eq!(
        fixture
            .switch(Command::ToggleIsolation)
            .await,
        answer("Isolation on", ON)
    );
    assert_eq!(fixture.system.changes(), [REST]);
    fixture
        .switch(Command::ToggleIsolation)
        .await;
    assert_eq!(fixture.system.changes(), [REST, ALL]);
    fixture.service.shutdown().await;
}

#[tokio::test]
async fn without_the_machine_setup_the_switch_says_what_is_missing() {
    let setup = Setup::new("isolation-no-setup");
    controllers(setup.path(), "cpu memory pids");
    let mut fixture = setup.start().await;
    fixture.becomes(Isolation::Failed).await;
    assert_eq!(fixture.answers(), [], "only the button shows it");
    game(fixture.path(), 4242);
    fixture.stays(Isolation::Failed).await;
    for _ in 0..2 {
        assert_eq!(
            fixture
                .switch(Command::ToggleIsolation)
                .await,
            (
                "Isolation failed",
                String::from(
                    "The user manager cannot limit CPUs. It needs Delegate=cpuset and a reboot."
                ),
                true
            )
        );
    }
    assert_eq!(fixture.user.changes(), [""; 0]);
    assert_eq!(fixture.system.changes(), [""; 0]);
    fixture.service.shutdown().await;
}

#[tokio::test]
async fn a_limit_the_kernel_keeps_shows_as_on() {
    let mut fixture = Setup::new("isolation-stuck")
        .start()
        .await;
    fixture.becomes(Isolation::Off).await;
    fixture
        .switch(Command::ToggleIsolation)
        .await;
    fixture
        .user
        .slice(APPS, |apps| apps.stuck = true);
    assert_eq!(
        fixture
            .switch(Command::ToggleIsolation)
            .await,
        (
            "Isolation failed",
            String::from("app.slice still runs on CPUs 8-15,24-31."),
            true
        )
    );
    fixture.stays(Isolation::On).await;
    fixture
        .user
        .slice(APPS, |apps| apps.stuck = false);
    assert_eq!(
        fixture
            .switch(Command::ToggleIsolation)
            .await,
        answer("Isolation off", "Apps and builds use all CPUs.")
    );
    fixture.free().await;
    fixture.service.shutdown().await;
}

#[tokio::test]
async fn a_clear_that_failed_at_the_games_exit_repeats_until_it_works() {
    let mut fixture = Setup::new("isolation-retry")
        .start()
        .await;
    fixture.becomes(Isolation::Off).await;
    game(fixture.path(), 4242);
    fixture.limited().await;
    let deny = |fixture: &Fixture, denied| {
        fixture
            .user
            .slice(APPS, |apps| apps.denied = denied);
        fixture
            .system
            .slice(DOCKER, |docker| docker.denied = denied);
    };
    deny(&fixture, true);
    end(fixture.path(), 4242);
    fixture.stays(Isolation::On).await;
    fixture.limited().await;
    deny(&fixture, false);
    fixture.becomes(Isolation::Off).await;
    fixture.free().await;
    assert_eq!(fixture.answers(), [], "a game posts nothing");
    fixture.service.shutdown().await;
}

#[tokio::test]
async fn a_game_after_a_failed_clear_goes_back_to_off() {
    let mut fixture = Setup::new("isolation-retry-game")
        .start()
        .await;
    game(fixture.path(), 4242);
    fixture.becomes(Isolation::On).await;
    fixture
        .user
        .slice(APPS, |apps| apps.denied = true);
    end(fixture.path(), 4242);
    fixture.stays(Isolation::On).await;
    game(fixture.path(), 4243);
    fixture.scans().await;
    fixture
        .user
        .slice(APPS, |apps| apps.denied = false);
    end(fixture.path(), 4243);
    fixture.becomes(Isolation::Off).await;
    fixture.user.turns(APPS, ALL).await;
    fixture.service.shutdown().await;
}

#[tokio::test]
async fn a_docker_without_an_answer_changes_nothing_for_the_apps() {
    let mut fixture = Setup::new("isolation-stuck-docker")
        .start()
        .await;
    fixture.becomes(Isolation::Off).await;
    fixture
        .system
        .delay(Duration::from_mins(1));
    assert_eq!(
        fixture
            .switch(Command::ToggleIsolation)
            .await,
        answer(
            "Isolation on",
            "Apps stay on CPUs 8-15,24-31. Docker is not limited: systemd did not answer in time."
        )
    );
    fixture.stays(Isolation::On).await;
    assert_eq!(fixture.user.changes(), [REST]);
}

#[tokio::test]
async fn off_frees_the_apps_while_docker_does_not_answer() {
    let mut fixture = Setup::new("isolation-stuck-docker-off")
        .start()
        .await;
    fixture.becomes(Isolation::Off).await;
    fixture
        .switch(Command::ToggleIsolation)
        .await;
    fixture
        .system
        .delay(Duration::from_mins(1));
    fixture
        .service
        .send(Command::ToggleIsolation);
    tokio::time::timeout(
        Duration::from_secs(2),
        fixture.becomes(Isolation::Off),
    )
    .await
    .expect("the apps do not wait for Docker");
    assert_eq!(fixture.user.effective(APPS), ALL);
    let toast = loop {
        if let Effect::Notify { summary, body, .. } = fixture.effect().await {
            break (summary, body);
        }
    };
    assert_eq!(
        toast,
        (
            String::from("Isolation off"),
            String::from(
                "Apps use all CPUs. Docker may still be limited: systemd did not answer in time."
            )
        )
    );
    fixture.stays(Isolation::Off).await;
}

#[tokio::test]
async fn a_limit_that_lands_after_its_timeout_is_cleared() {
    let mut fixture = Setup::new("isolation-late-write")
        .start()
        .await;
    fixture.becomes(Isolation::Off).await;
    fixture
        .user
        .delay(Duration::from_secs(6));
    assert_eq!(
        fixture
            .switch(Command::ToggleIsolation)
            .await,
        (
            "Isolation failed",
            String::from("systemd did not answer in time."),
            true
        )
    );
    assert_eq!(fixture.user.changes(), [""; 0]);
    fixture.user.delay(Duration::ZERO);
    fixture.user.turns(APPS, ALL).await;
    fixture.stays(Isolation::Failed).await;
    assert_eq!(fixture.user.changes(), [REST, ALL]);
    assert_eq!(fixture.user.effective(APPS), ALL);
    fixture.service.shutdown().await;
}

#[tokio::test]
async fn a_stop_clears_the_apps_while_docker_does_not_answer() {
    let mut fixture = Setup::new("isolation-stuck-stop")
        .start()
        .await;
    fixture.becomes(Isolation::Off).await;
    fixture
        .system
        .delay(Duration::from_mins(1));
    fixture
        .service
        .send(Command::ToggleIsolation);
    fixture.becomes(Isolation::On).await;
    let Fixture { user, service, .. } = fixture;
    // The shell waits this long.
    let _ = tokio::time::timeout(Duration::from_secs(2), service.shutdown()).await;
    assert_eq!(user.effective(APPS), ALL);
}

#[tokio::test]
async fn without_a_system_bus_docker_is_never_called_free() {
    let mut setup = Setup::new("isolation-no-system-bus");
    setup.system_bus = false;
    setup.docker = Slice::limited(REST);
    let mut fixture = setup.start().await;
    fixture.becomes(Isolation::Off).await;
    assert_eq!(
        fixture
            .switch(Command::SetIsolation(false))
            .await,
        answer(
            "Isolation off",
            "Apps use all CPUs. Docker may still be limited: no connection to the system bus."
        )
    );
    assert_eq!(
        fixture
            .switch(Command::SetIsolation(true))
            .await,
        answer(
            "Isolation on",
            "Apps stay on CPUs 8-15,24-31. Docker is not limited: no connection to the system bus."
        )
    );
    fixture.service.shutdown().await;
}

#[tokio::test]
async fn off_names_a_limit_set_by_hand_meanwhile() {
    let mut fixture = Setup::new("isolation-by-hand-later")
        .start()
        .await;
    fixture.becomes(Isolation::Off).await;
    fixture
        .switch(Command::ToggleIsolation)
        .await;
    fixture.user.slice(APPS, |apps| {
        *apps = Slice::limited("0-3");
    });
    assert_eq!(
        fixture
            .switch(Command::ToggleIsolation)
            .await,
        answer(
            "Isolation off",
            "app.slice keeps another limit, CPUs 0-3."
        )
    );
    fixture.stays(Isolation::Off).await;
    assert_eq!(fixture.answers(), []);
    fixture.service.shutdown().await;
    assert_eq!(fixture.user.effective(APPS), "0-3");
}

#[tokio::test]
async fn a_press_between_two_scans_sees_the_games_start_and_exit() {
    let mut setup = Setup::new("isolation-press-scan");
    setup.interval = Duration::from_mins(5);
    let mut fixture = setup.start().await;
    fixture.becomes(Isolation::Off).await;
    game(fixture.path(), 4242);
    assert_eq!(
        fixture
            .switch(Command::ToggleIsolation)
            .await,
        answer("Isolation on", ON),
        "the press goes by what the button showed"
    );
    assert_eq!(
        fixture
            .switch(Command::ToggleIsolation)
            .await,
        answer(
            "Isolation off",
            "Apps and builds use all CPUs until the next game."
        )
    );
    fixture
        .switch(Command::ToggleIsolation)
        .await;
    end(fixture.path(), 4242);
    assert_eq!(
        fixture
            .switch(Command::ToggleIsolation)
            .await,
        answer("Isolation off", "Apps and builds use all CPUs.")
    );
    fixture.service.shutdown().await;
}

#[tokio::test]
async fn a_cpu_with_equal_caches_has_no_switch() {
    let setup = Setup::new("isolation-no-split");
    topology(&setup.path().join("sys"), "32768K", "32768K");
    game(setup.path(), 4242);
    let mut fixture = setup.start().await;
    fixture.scans().await;
    assert_eq!(fixture.state.borrow().isolation, None);
    assert_eq!(
        fixture
            .switch(Command::ToggleIsolation)
            .await,
        (
            "Isolation failed",
            String::from("This CPU has no single largest L3 cache."),
            true
        )
    );
    assert_eq!(fixture.user.changes(), [""; 0]);
    fixture.service.shutdown().await;
}

/// The unit file is part of the feature: gpg waits behind no build.
#[test]
fn the_gpg_unit_stays_out_of_the_limited_slice() {
    let unit = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../packaging/systemd/deskshell-gpg.service");
    let unit = fs::read_to_string(unit).unwrap();
    assert!(
        unit.lines()
            .any(|line| line == "Slice=session.slice"),
        "{unit}"
    );
}
