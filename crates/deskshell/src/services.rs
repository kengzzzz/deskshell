//! Starts the services the bar reads, on the right bus or socket, and stops them at exit.

use std::env;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use deskshell_media::audio::Command as AudioCommand;
use deskshell_media::mpris::Command as MprisCommand;
use deskshell_media::{
    Audio, AudioConfig, AudioService, Frame, Mic, MicConfig, MicService, MprisService, OsdEvent,
    Players, SpectrumConfig, SpectrumService,
};
use deskshell_pacman::review::Waiting;
use deskshell_system::ddc::LinuxI2c;
use deskshell_system::display::{DisplayControl, HyprDisplay};
use deskshell_system::isolation::Config as IsolationConfig;
use deskshell_system::keepalive::Config as KeepaliveConfig;
use deskshell_system::systemd::Systemd;
use deskshell_system::ups::{Logind, PowerOff, SerialUps, UpsBackend};
use deskshell_system::{
    Backends, Camera, CameraConfig, CameraService, Checked, Command as SystemCommand,
    Config as SystemConfig, Effect as SystemEffect, Package, State as SystemState, SysPeripherals,
    UpdateRun, UpdateSource,
};
use deskshell_tray::{Command as TrayCommand, State as TrayState};
use serde::Deserialize;
use tokio::sync::{mpsc, watch};
use tracing::{info, warn};

use crate::record_cmd::handoff;
use crate::record_cmd::state::{self, Running};

const START_TIMEOUT: Duration = Duration::from_secs(5);
const STOP_TIMEOUT: Duration = Duration::from_secs(2);

pub fn pulse_socket(pulse_server: Option<&str>, runtime_dir: Option<&OsStr>) -> Option<PathBuf> {
    if let Some(path) = pulse_server
        .and_then(|server| server.strip_prefix("unix:"))
        .filter(|path| path.starts_with('/'))
    {
        return Some(PathBuf::from(path));
    }
    runtime_dir
        .filter(|dir| !dir.is_empty())
        .map(|dir| PathBuf::from(dir).join("pulse/native"))
}

fn state_home(state: Option<&OsStr>, home: Option<&OsStr>) -> Option<PathBuf> {
    state
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            home.filter(|home| !home.is_empty())
                .map(|home| PathBuf::from(home).join(".local/state"))
        })
}

pub fn hypr_state_dir(state: Option<&OsStr>, home: Option<&OsStr>) -> Option<PathBuf> {
    state_home(state, home).map(|state| state.join("hypr"))
}

pub fn cpu_power_state(state: Option<&OsStr>, home: Option<&OsStr>) -> Option<PathBuf> {
    state_home(state, home).map(|state| state.join(deskshell_system::cpufreq::STATE_FILE))
}

pub fn ddc_bus_state(state: Option<&OsStr>, home: Option<&OsStr>) -> Option<PathBuf> {
    state_home(state, home).map(|state| state.join("deskshell/ddc-bus"))
}

/// `0` turns the GPU keepalive off.
pub const KEEPALIVE_ENV: &str = "DESKSHELL_GPU_KEEPALIVE";

/// `0` stops games from turning isolation on. The switch still works.
pub const GAME_ISOLATION_ENV: &str = "DESKSHELL_GAME_ISOLATION";

/// `0` turns the event sounds off.
pub const SOUNDS_ENV: &str = "DESKSHELL_SOUNDS";

/// For the switches that are on unless set to `0`.
pub fn enabled(value: Option<&OsStr>) -> bool {
    value.is_none_or(|value| value != "0")
}

pub fn ups_config(config: Option<&OsStr>, home: Option<&OsStr>) -> Option<PathBuf> {
    config
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            home.filter(|home| !home.is_empty())
                .map(|home| PathBuf::from(home).join(".config"))
        })
        .map(|config| config.join("deskshell/ups.toml"))
}

#[derive(Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpsFile {
    pub port: PathBuf,
    #[serde(default)]
    pub power_off: bool,
}

pub fn parse_ups(text: &str) -> Result<UpsFile, String> {
    let file: UpsFile = toml::from_str(text).map_err(|err| err.message().to_owned())?;
    if !file.port.is_absolute() {
        return Err(String::from("port must be an absolute path"));
    }
    Ok(file)
}

/// Without the file nothing opens a serial port. Bytes sent to an unknown device are unsafe,
/// so no port is ever guessed.
fn ups_backend(path: &Path) -> Option<Result<UpsBackend, String>> {
    let file = match std::fs::read_to_string(path) {
        Ok(text) => parse_ups(&text),
        // A link whose target is gone is a mistake, not a missing file.
        Err(err)
            if err.kind() == std::io::ErrorKind::NotFound && path.symlink_metadata().is_err() =>
        {
            return None;
        }
        Err(err) => Err(err.to_string()),
    };
    let file = match file {
        Ok(file) => file,
        Err(reason) => {
            warn!(path = %path.display(), reason, "cannot use the UPS config, the UPS stays off");
            return Some(Err(reason));
        }
    };
    info!(
        port = %file.port.display(),
        power_off = file.power_off,
        "UPS configured"
    );
    Some(Ok(UpsBackend {
        opener: Arc::new(SerialUps::new(file.port)),
        power_off: file
            .power_off
            .then(|| Arc::new(Logind) as Arc<dyn PowerOff>),
    }))
}

fn display_control() -> Option<DisplayControl> {
    let paths = match deskshell_hypr::Paths::from_env() {
        Ok(paths) => paths,
        Err(err) => {
            warn!(%err, "no Hyprland instance, night light, VRR and HDR stay off");
            return None;
        }
    };
    let Some(state_dir) = hypr_state_dir(
        env::var_os("XDG_STATE_HOME").as_deref(),
        env::var_os("HOME").as_deref(),
    ) else {
        warn!("neither XDG_STATE_HOME nor HOME is set, night light, VRR and HDR stay off");
        return None;
    };
    Some(DisplayControl { backend: Arc::new(HyprDisplay::new(paths)), state_dir })
}

#[derive(Default)]
pub struct Links {
    pub tray: Option<(
        mpsc::UnboundedSender<TrayCommand>,
        watch::Receiver<TrayState>,
    )>,
    pub mpris: Option<(
        mpsc::UnboundedSender<MprisCommand>,
        watch::Receiver<Players>,
    )>,
    pub audio: Option<(
        mpsc::UnboundedSender<AudioCommand>,
        watch::Receiver<Audio>,
    )>,
    pub osd: Option<mpsc::Receiver<OsdEvent>>,
    pub spectrum: Option<(SpectrumService, watch::Receiver<Frame>)>,
    pub net: Option<watch::Receiver<deskshell_net::State>>,
    pub mic: Option<watch::Receiver<Mic>>,
    pub camera: Option<watch::Receiver<Camera>>,
    pub system: Option<(
        mpsc::UnboundedSender<SystemCommand>,
        watch::Receiver<SystemState>,
    )>,
    pub system_effects: Option<mpsc::UnboundedReceiver<SystemEffect>>,
    pub net_commands: Option<mpsc::UnboundedSender<deskshell_net::Command>>,
    pub systemd: Option<Systemd>,
    pub recording: Option<watch::Receiver<Option<Running>>>,
    /// The pulse socket for the event sounds. `None` keeps them off.
    pub sounds: Option<PathBuf>,
    pub pacman: Option<Arc<deskshell_pacman::Config>>,
    /// What waits for a review or an install. `None` until an update check has an answer.
    pub aur: Option<watch::Receiver<AurWaits>>,
}

#[derive(Default)]
pub struct Handles {
    tray: Option<deskshell_tray::Service>,
    mpris: Option<MprisService>,
    audio: Option<AudioService>,
    mic: Option<MicService>,
    camera: Option<CameraService>,
    net: Option<deskshell_net::Service>,
    system: Option<deskshell_system::Service>,
}

impl Handles {
    pub async fn shutdown(self) {
        if let Some(tray) = self.tray
            && tokio::time::timeout(STOP_TIMEOUT, tray.shutdown())
                .await
                .is_err()
        {
            warn!("the tray did not stop in time");
        }
        if let Some(net) = self.net
            && tokio::time::timeout(STOP_TIMEOUT, net.shutdown())
                .await
                .is_err()
        {
            warn!("the network service did not stop in time");
        }
        if let Some(system) = self.system
            && tokio::time::timeout(STOP_TIMEOUT, system.shutdown())
                .await
                .is_err()
        {
            warn!("the system service did not stop in time");
        }
        if let Some(camera) = self.camera
            && tokio::time::timeout(
                STOP_TIMEOUT,
                tokio::task::spawn_blocking(move || camera.shutdown()),
            )
            .await
            .is_err()
        {
            warn!("the camera watcher did not stop in time");
        }
        drop(self.mpris);
        drop(self.audio);
        drop(self.mic);
    }
}

/// Each start runs with a timeout, so a stuck bus delays the shell by a few seconds at most.
pub fn start(
    runtime: &tokio::runtime::Runtime,
    hypr: Option<watch::Receiver<deskshell_hypr::State>>,
) -> (Links, Handles) {
    let mut links = Links::default();
    let mut handles = Handles::default();
    let _context = runtime.enter();
    let session = runtime.block_on(connect("session", zbus::Connection::session()));
    if let Some(conn) = &session {
        match runtime.block_on(timed(Systemd::new(conn))) {
            Some(Ok(systemd)) => links.systemd = Some(systemd),
            Some(Err(err)) => warn!(%err, "no systemd user manager, `lock lock` fails"),
            None => warn!("the systemd user manager did not answer in time"),
        }
    }
    if let Some(conn) = &session {
        let config = deskshell_tray::Config { watcher: true, ..deskshell_tray::Config::default() };
        match runtime.block_on(timed(deskshell_tray::Service::start(
            conn, config,
        ))) {
            Some(Ok((service, state))) => {
                info!("tray started");
                links.tray = Some((service.commands(), state));
                handles.tray = Some(service);
            }
            Some(Err(err)) => warn!(%err, "the tray did not start, the bar shows no tray"),
            None => warn!("the tray did not start in time, the bar shows no tray"),
        }
    }
    if let Some(conn) = &session {
        match runtime.block_on(timed(MprisService::start(conn))) {
            Some(Ok((service, state))) => {
                info!("MPRIS started");
                links.mpris = Some((service.commands(), state));
                handles.mpris = Some(service);
            }
            Some(Err(err)) => warn!(%err, "MPRIS did not start, the bar shows no player"),
            None => warn!("MPRIS did not start in time, the bar shows no player"),
        }
    }
    match CameraService::start(CameraConfig::new()) {
        Ok((camera, users)) => {
            links.camera = Some(users);
            handles.camera = Some(camera);
        }
        Err(err) => warn!(%err, "no camera watcher, the bar shows no camera dot"),
    }
    if let Some(dir) = env::var_os("XDG_RUNTIME_DIR").filter(|dir| !dir.is_empty()) {
        let uid = rustix::process::geteuid().as_raw();
        match handoff::ensure_dir(Path::new(&dir), uid).and_then(state::follow) {
            Ok(running) => links.recording = Some(running),
            Err(err) => warn!(%err, "cannot follow recordings, the bar does not show them"),
        }
    }
    {
        let socket = pulse_socket(
            env::var("PULSE_SERVER").ok().as_deref(),
            env::var_os("XDG_RUNTIME_DIR").as_deref(),
        );
        match socket {
            Some(socket) => {
                let (service, state, osd) = AudioService::start(AudioConfig::new(&socket));
                let (spectrum, frames) = SpectrumService::start(SpectrumConfig::new(&socket));
                let (mic, users) = MicService::start(MicConfig::new(&socket));
                info!(socket = %socket.display(), "audio, spectrum and mic started");
                links.mic = Some(users);
                handles.mic = Some(mic);
                links.audio = Some((service.commands(), state));
                links.osd = Some(osd);
                links.spectrum = Some((spectrum, frames));
                handles.audio = Some(service);
                if enabled(env::var_os(SOUNDS_ENV).as_deref()) {
                    links.sounds = Some(socket);
                } else {
                    info!("{SOUNDS_ENV}=0, no event sounds");
                }
            }
            None => warn!("XDG_RUNTIME_DIR is not set, the bar shows no audio"),
        }
    }
    let system_bus = runtime.block_on(connect("system", zbus::Connection::system()));
    {
        if let Some(conn) = &system_bus {
            match runtime.block_on(timed(deskshell_net::Service::start(
                conn,
                deskshell_net::Config {
                    rfkill: Some(deskshell_net::Rfkill::system()),
                    ..deskshell_net::Config::default()
                },
            ))) {
                Some(Ok((service, state))) => {
                    info!("network and Bluetooth started");
                    links.net = Some(state);
                    links.net_commands = Some(service.commands());
                    handles.net = Some(service);
                }
                Some(Err(err)) => warn!(%err, "the network service did not start"),
                None => warn!("the network service did not start in time"),
            }
        }
    }
    {
        let mut config = SystemConfig::new();
        config.cpu_power_state = cpu_power_state(
            env::var_os("XDG_STATE_HOME").as_deref(),
            env::var_os("HOME").as_deref(),
        );
        config.ddc_bus_state = ddc_bus_state(
            env::var_os("XDG_STATE_HOME").as_deref(),
            env::var_os("HOME").as_deref(),
        );
        if config.cpu_power_state.is_none() {
            warn!("neither XDG_STATE_HOME nor HOME is set, the CPU power mode is not saved");
        }
        if enabled(env::var_os(KEEPALIVE_ENV).as_deref()) {
            config.keepalive = Some(KeepaliveConfig::subcommand(hypr));
        } else {
            info!("{KEEPALIVE_ENV}=0, the GPU keepalive stays off");
        }
        if let Some(user) = &links.systemd {
            let games = enabled(env::var_os(GAME_ISOLATION_ENV).as_deref());
            if !games {
                info!("{GAME_ISOLATION_ENV}=0, games do not turn isolation on");
            }
            config.isolation = Some(IsolationConfig {
                user: user.clone(),
                system: system_bus
                    .as_ref()
                    .and_then(|conn| system_manager(runtime, conn)),
                games,
                uid: rustix::process::getuid().as_raw(),
            });
        }
        let pacman = Arc::new(pacman_config());
        let (waiting, aur) = watch::channel(None);
        links.pacman = Some(Arc::clone(&pacman));
        links.aur = Some(aur);
        let backends = Backends {
            i2c: Some(Arc::new(LinuxI2c::new(PathBuf::from("/dev")))),
            display: display_control(),
            peripherals: Some(Arc::new(SysPeripherals::new(
                config.sys_root.clone(),
                PathBuf::from("/dev"),
            ))),
            ups: ups_config(
                env::var_os("XDG_CONFIG_HOME").as_deref(),
                env::var_os("HOME").as_deref(),
            )
            .and_then(|path| ups_backend(&path)),
            ..Backends::new(Arc::new(PacmanUpdates::new(pacman, waiting)))
        };
        let (service, state, effects) = deskshell_system::Service::start(config, backends);
        info!("system service started");
        links.system = Some((service.commands(), state));
        links.system_effects = Some(effects);
        handles.system = Some(service);
    }
    (links, handles)
}

fn system_manager(runtime: &tokio::runtime::Runtime, conn: &zbus::Connection) -> Option<Systemd> {
    match runtime.block_on(timed(Systemd::new(conn))) {
        Some(Ok(systemd)) => Some(systemd),
        Some(Err(err)) => {
            warn!(%err, "no systemd system manager, isolation leaves Docker out");
            None
        }
        None => {
            warn!("the systemd system manager did not answer in time, isolation leaves Docker out");
            None
        }
    }
}

async fn connect(
    bus: &'static str,
    connect: impl Future<Output = zbus::Result<zbus::Connection>>,
) -> Option<zbus::Connection> {
    match timed(connect).await {
        Some(Ok(conn)) => Some(conn),
        Some(Err(err)) => {
            warn!(bus, %err, "cannot connect to the bus, its services stay off");
            None
        }
        None => {
            warn!(
                bus,
                "the bus did not answer in time, its services stay off"
            );
            None
        }
    }
}

async fn timed<T>(future: impl Future<Output = T>) -> Option<T> {
    tokio::time::timeout(START_TIMEOUT, future)
        .await
        .ok()
}

pub fn pacman_config() -> deskshell_pacman::Config {
    pacman_config_from(
        env::var_os("DESKSHELL_PACMAN_CONF").as_deref(),
        env::var_os("XDG_CACHE_HOME").as_deref(),
        env::var_os("XDG_STATE_HOME").as_deref(),
        env::var_os("HOME").as_deref(),
    )
}

pub fn pacman_config_from(
    conf: Option<&OsStr>,
    cache: Option<&OsStr>,
    state: Option<&OsStr>,
    home: Option<&OsStr>,
) -> deskshell_pacman::Config {
    let cache = cache
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(home.unwrap_or_default()).join(".cache"));
    let state = state_home(state, home).unwrap_or_else(|| PathBuf::from(".local/state"));
    let mut config = deskshell_pacman::Config::system(&cache, &state);
    if let Some(conf) = conf.filter(|conf| !conf.is_empty()) {
        config.conf = PathBuf::from(conf);
    }
    config
}

pub type AurWaits = Option<Arc<[Waiting]>>;

pub struct PacmanUpdates {
    config: Arc<deskshell_pacman::Config>,
    last_aur: Arc<Mutex<Vec<Package>>>,
    waiting: watch::Sender<AurWaits>,
}

impl PacmanUpdates {
    pub fn new(config: Arc<deskshell_pacman::Config>, waiting: watch::Sender<AurWaits>) -> Self {
        Self { config, last_aur: Arc::default(), waiting }
    }
}

impl UpdateSource for PacmanUpdates {
    fn check(&self) -> UpdateRun {
        let config = Arc::clone(&self.config);
        let last_aur = Arc::clone(&self.last_aur);
        let waiting = self.waiting.clone();
        Box::pin(async move {
            let check = move || deskshell_pacman::check(&config);
            let mut report = deskshell_system::on_thread("update-check", check)
                .await
                .ok_or("the update check stopped")?
                .map_err(|err| err.to_string())?;
            let aur = std::mem::take(&mut report.aur);
            let answered = report.aur_error.is_none();
            waiting.send_modify(|waiting| {
                let last = waiting.as_deref().unwrap_or_default();
                *waiting = Some(still_waiting(aur, answered, last));
            });
            let mut last_aur = last_aur
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let (packages, warning) = update_packages(report, &mut last_aur);
            Ok(Checked { packages, warning })
        })
    }
}

/// Without an answer from the AUR `now` has only what is approved, and the packages of the last
/// answer stay. The installed ones among them go when the desk is read.
fn still_waiting(now: Vec<Waiting>, answered: bool, last: &[Waiting]) -> Arc<[Waiting]> {
    if answered {
        return now.into();
    }
    let new = now.into_iter().filter(|waiting| {
        !last
            .iter()
            .any(|known| known.base == waiting.base)
    });
    last.iter()
        .cloned()
        .chain(new)
        .collect()
}

pub fn update_packages(
    report: deskshell_pacman::Report,
    last_aur: &mut Vec<Package>,
) -> (Vec<Package>, Option<String>) {
    let mut packages: Vec<Package> = report
        .updates
        .into_iter()
        .map(|update| Package {
            name: update.name,
            old: update.old,
            new: update.new,
            aur: update.aur,
            reboot: false,
        })
        .collect();
    match report.aur_error {
        None => {
            last_aur.clear();
            last_aur.extend(
                packages
                    .iter()
                    .filter(|package| package.aur)
                    .cloned(),
            );
            (packages, None)
        }
        Some(error) => {
            // An install or a removal since the last answer makes its entry wrong.
            last_aur.retain(|package| {
                report
                    .foreign
                    .iter()
                    .any(|(name, version)| *name == package.name && *version == package.old)
            });
            packages.extend(last_aur.iter().cloned());
            (
                packages,
                Some(format!("the AUR part is stale: {error}")),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pulse_sockets() {
        assert_eq!(
            pulse_socket(None, Some(OsStr::new("/run/user/1000"))),
            Some(PathBuf::from("/run/user/1000/pulse/native"))
        );
        assert_eq!(
            pulse_socket(
                Some("unix:/tmp/pulse.sock"),
                Some(OsStr::new("/run/user/1000"))
            ),
            Some(PathBuf::from("/tmp/pulse.sock"))
        );
        assert_eq!(
            pulse_socket(
                Some("tcp:host"),
                Some(OsStr::new("/run/user/1000"))
            ),
            Some(PathBuf::from("/run/user/1000/pulse/native")),
            "only unix paths count"
        );
        assert_eq!(pulse_socket(None, None), None);
        assert_eq!(pulse_socket(None, Some(OsStr::new(""))), None);
    }

    #[test]
    fn without_an_answer_from_the_aur_the_last_packages_stay() {
        use crate::aur::tests::waiting;
        let names = |now: &[&str], answered| {
            let last = ["example-lib", "example-tool"].map(waiting);
            let now = now
                .iter()
                .map(|base| waiting(base))
                .collect();
            still_waiting(now, answered, &last)
                .iter()
                .map(|waiting| waiting.base.clone())
                .collect::<Vec<_>>()
        };
        assert!(names(&[], true).is_empty(), "the AUR named none");
        assert_eq!(names(&["example-font"], true), ["example-font"]);
        assert_eq!(
            names(&["example-tool", "example-font"], false),
            ["example-lib", "example-tool", "example-font"],
            "an approval is in both"
        );
    }

    #[test]
    fn pacman_configs() {
        let config = pacman_config_from(None, None, None, Some(OsStr::new("/home/u")));
        assert_eq!(config.conf, PathBuf::from("/etc/pacman.conf"));
        assert_eq!(
            config.sync_dir,
            PathBuf::from("/home/u/.cache/deskshell/pacman/sync")
        );
        assert_eq!(
            config.state,
            PathBuf::from("/home/u/.local/state/deskshell/aur")
        );
        assert_eq!(config.aur, deskshell_pacman::AUR_INFO);
        let config = pacman_config_from(
            Some(OsStr::new("/t/pacman.conf")),
            Some(OsStr::new("/t/cache")),
            Some(OsStr::new("/t/state")),
            Some(OsStr::new("/home/u")),
        );
        assert_eq!(config.conf, PathBuf::from("/t/pacman.conf"));
        assert_eq!(
            config.sync_dir,
            PathBuf::from("/t/cache/deskshell/pacman/sync")
        );
        assert_eq!(
            config.state,
            PathBuf::from("/t/state/deskshell/aur")
        );
        let config = pacman_config_from(
            Some(OsStr::new("")),
            Some(OsStr::new("")),
            Some(OsStr::new("")),
            Some(OsStr::new("/h")),
        );
        assert_eq!(config.conf, PathBuf::from("/etc/pacman.conf"));
        assert_eq!(
            config.sync_dir,
            PathBuf::from("/h/.cache/deskshell/pacman/sync")
        );
        assert_eq!(
            config.state,
            PathBuf::from("/h/.local/state/deskshell/aur")
        );
    }

    fn update(name: &str, aur: bool) -> deskshell_pacman::Update {
        deskshell_pacman::Update {
            name: name.to_owned(),
            old: String::from("1-1"),
            new: String::from("2-1"),
            aur,
        }
    }

    fn names(packages: &[Package]) -> Vec<(&str, bool)> {
        packages
            .iter()
            .map(|package| (package.name.as_str(), package.aur))
            .collect()
    }

    #[test]
    fn an_aur_failure_keeps_the_last_aur_half() {
        let mut last_aur = Vec::new();
        let report = deskshell_pacman::Report {
            updates: vec![
                update("glibc", false),
                update("gone", true),
                update("new", true),
                update("tool", true),
            ],
            ..Default::default()
        };
        let (packages, warning) = update_packages(report, &mut last_aur);
        assert_eq!(
            names(&packages),
            [("glibc", false), ("gone", true), ("new", true), ("tool", true)]
        );
        assert_eq!(warning, None);
        assert_eq!(
            names(&last_aur),
            [("gone", true), ("new", true), ("tool", true)]
        );

        let report = deskshell_pacman::Report {
            updates: vec![update("bash", false)],
            aur_error: Some(String::from("HTTP 502")),
            foreign: vec![
                (String::from("new"), update("new", true).new),
                (String::from("tool"), update("tool", true).old),
            ],
            ..Default::default()
        };
        let (packages, warning) = update_packages(report, &mut last_aur);
        assert_eq!(
            names(&packages),
            [("bash", false), ("tool", true)],
            "a package that was updated or removed since is not offered again"
        );
        assert_eq!(
            warning.as_deref(),
            Some("the AUR part is stale: HTTP 502")
        );

        let report = deskshell_pacman::Report::default();
        assert_eq!(
            update_packages(report, &mut last_aur),
            (Vec::new(), None)
        );
        assert!(
            last_aur.is_empty(),
            "a good AUR answer replaces the kept half"
        );
    }

    // A conf with no repos and an empty `local`, so the check sends no request.
    #[tokio::test]
    async fn the_source_runs_the_native_check() {
        let dir = env::temp_dir().join(format!("deskshell-source-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("db/local")).unwrap();
        let conf = dir.join("pacman.conf");
        std::fs::write(
            &conf,
            format!("[options]\nDBPath = {}/db/\n", dir.display()),
        )
        .unwrap();
        let config = pacman_config_from(
            Some(conf.as_os_str()),
            Some(dir.join("cache").as_os_str()),
            Some(dir.join("state").as_os_str()),
            None,
        );
        let source = PacmanUpdates::new(Arc::new(config), watch::Sender::new(None));
        assert_eq!(source.check().await, Ok(Checked::default()));
        std::fs::remove_file(&conf).unwrap();
        let error = source.check().await.unwrap_err();
        assert!(
            error.starts_with("pacman.conf: cannot read "),
            "{error}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_check_needs_no_blocking_thread() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .max_blocking_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let (free, held) = std::sync::mpsc::channel::<()>();
        runtime.spawn_blocking(move || held.recv());
        let config = pacman_config_from(
            Some(OsStr::new("/nonexistent/pacman.conf")),
            None,
            None,
            None,
        );
        let source = PacmanUpdates::new(Arc::new(config), watch::Sender::new(None));
        let check = source.check();
        let answer =
            runtime.block_on(async { tokio::time::timeout(Duration::from_secs(10), check).await });
        drop(free);
        assert!(answer.unwrap().is_err());
    }

    #[test]
    fn hypr_state_dirs() {
        assert_eq!(
            hypr_state_dir(
                Some(OsStr::new("/state")),
                Some(OsStr::new("/home/user"))
            ),
            Some(PathBuf::from("/state/hypr"))
        );
        assert_eq!(
            hypr_state_dir(
                Some(OsStr::new("")),
                Some(OsStr::new("/home/user"))
            ),
            Some(PathBuf::from("/home/user/.local/state/hypr"))
        );
        assert_eq!(hypr_state_dir(None, Some(OsStr::new(""))), None);
        assert_eq!(hypr_state_dir(None, None), None);
    }

    #[test]
    fn a_switch_is_on_unless_set_to_zero() {
        assert!(enabled(None));
        assert!(enabled(Some(OsStr::new("1"))));
        assert!(!enabled(Some(OsStr::new("0"))));
    }

    #[test]
    fn cpu_power_states() {
        assert_eq!(
            cpu_power_state(
                Some(OsStr::new("/state")),
                Some(OsStr::new("/home/user"))
            ),
            Some(PathBuf::from("/state/cpu-power-mode"))
        );
        assert_eq!(
            cpu_power_state(None, Some(OsStr::new("/home/user"))),
            Some(PathBuf::from(
                "/home/user/.local/state/cpu-power-mode"
            ))
        );
        assert_eq!(cpu_power_state(Some(OsStr::new("")), None), None);
    }

    #[test]
    fn ddc_bus_states() {
        assert_eq!(
            ddc_bus_state(Some(OsStr::new("/state")), None),
            Some(PathBuf::from("/state/deskshell/ddc-bus"))
        );
        assert_eq!(ddc_bus_state(None, None), None);
    }

    #[test]
    fn ups_config_paths() {
        assert_eq!(
            ups_config(
                Some(OsStr::new("/config")),
                Some(OsStr::new("/home/user"))
            ),
            Some(PathBuf::from("/config/deskshell/ups.toml"))
        );
        assert_eq!(
            ups_config(
                Some(OsStr::new("")),
                Some(OsStr::new("/home/user"))
            ),
            Some(PathBuf::from(
                "/home/user/.config/deskshell/ups.toml"
            ))
        );
        assert_eq!(ups_config(None, None), None);
    }

    #[test]
    fn ups_files() {
        assert_eq!(
            parse_ups("port = \"/dev/ttyUSB9\"\n"),
            Ok(UpsFile { port: PathBuf::from("/dev/ttyUSB9"), power_off: false })
        );
        assert_eq!(
            parse_ups("port = \"/dev/ttyUSB9\"\npower_off = true\n"),
            Ok(UpsFile { port: PathBuf::from("/dev/ttyUSB9"), power_off: true })
        );
        assert!(parse_ups("").is_err(), "the port is required");
        assert!(parse_ups("port = \"ttyUSB9\"\n").is_err());
        assert!(parse_ups("port = \"/dev/ttyUSB9\"\npower_off = \"yes\"\n").is_err());
        assert!(
            parse_ups("port = \"/dev/ttyUSB9\"\npoweroff = true\n").is_err(),
            "a misspelt key is not ignored"
        );
    }

    #[test]
    fn only_a_missing_ups_file_is_silent() {
        let dir = PathBuf::from(format!("/tmp/dsh-ups-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ups.toml");
        assert!(ups_backend(&path).is_none());
        std::fs::write(
            &path,
            "port = \"/dev/ttyUSB9\"\npoweroff = true\n",
        )
        .unwrap();
        let reason = ups_backend(&path)
            .unwrap()
            .err()
            .unwrap();
        assert!(reason.contains("`poweroff`"), "{reason}");
        assert!(!reason.contains('\n'), "{reason}");
        std::fs::write(
            &path,
            "port = \"/dev/ttyUSB9\"\npower_off = true\n",
        )
        .unwrap();
        assert!(
            ups_backend(&path)
                .unwrap()
                .is_ok_and(|backend| backend.power_off.is_some())
        );
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(
            ups_backend(&path).unwrap().is_err(),
            "a file that cannot be read"
        );
        std::fs::remove_dir(&path).unwrap();
        std::os::unix::fs::symlink(dir.join("gone.toml"), &path).unwrap();
        assert!(
            ups_backend(&path).unwrap().is_err(),
            "a link whose target is gone"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
