//! deskshell-idle: locks, turns the display off and suspends when the session is idle.

use std::env;
use std::io::{self, IsTerminal};
use std::panic;
use std::process::{self, ExitCode};
use std::time::Duration;

use deskshell_hypr::{Client, Paths};
use deskshell_idle::config::{self, Config};
use deskshell_idle::daemon::{self, Exit, Io, Limits, Notify};
use deskshell_idle::logind::Logind;
use deskshell_idle::sd_notify::{NotifySocket, watchdog_interval};
use deskshell_idle::wayland::{self, Timeouts};
use tokio::sync::mpsc;
use tracing::{error, info, warn};
use tracing_subscriber::EnvFilter;

fn main() -> ExitCode {
    install_panic_hook();
    init_logging();
    let path = config::path(
        env::var_os("XDG_CONFIG_HOME").as_deref(),
        env::var_os("HOME").as_deref(),
    );
    let (config, warnings) = config::load(path.as_deref());
    for warning in &warnings {
        warn!("{warning}");
    }
    info!(
        lock = config.lock,
        display_off = config.display_off,
        suspend = config.suspend,
        lock_before_sleep = config.lock_before_sleep,
        "timeouts in seconds"
    );
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(err) => {
            error!(%err, "cannot start the async runtime");
            return ExitCode::FAILURE;
        }
    };
    let exit = runtime.block_on(run(config));
    error!("{exit}");
    ExitCode::FAILURE
}

async fn run(config: Config) -> Exit {
    let system = match zbus::Connection::system().await {
        Ok(conn) => conn,
        Err(err) => return Exit::Setup(format!("the system bus: {err}")),
    };
    let session = match zbus::Connection::session().await {
        Ok(conn) => conn,
        Err(err) => return Exit::Setup(format!("the session bus: {err}")),
    };
    let logind = match Logind::connect(&system, process::id()).await {
        Ok(logind) => logind,
        Err(err) => return Exit::Setup(format!("no logind session: {err}")),
    };
    let hypr = match Paths::from_env() {
        Ok(paths) => Some(Client::new(paths)),
        Err(err) => {
            warn!(%err, "no Hyprland instance, so the display step is off");
            None
        }
    };
    let timeouts = Timeouts {
        lock: config.lock,
        display_off: if hypr.is_some() { config.display_off } else { 0 },
        suspend: config.suspend,
    };
    let (events, wayland_events) = mpsc::unbounded_channel();
    let worker = match wayland::spawn(timeouts, events) {
        Ok(worker) => worker,
        Err(err) => return Exit::Setup(format!("the Wayland thread: {err}")),
    };
    let io = Io {
        session,
        logind,
        wayland: worker.commands,
        wayland_events,
        alive: Some(worker.alive),
        hypr,
        limits: Limits::default(),
    };
    daemon::run(
        config.lock_before_sleep,
        io,
        &mut Systemd::from_env(),
    )
    .await
}

struct Systemd {
    socket: Option<NotifySocket>,
    interval: Option<Duration>,
    failing: bool,
}

impl Systemd {
    fn from_env() -> Self {
        let socket = env::var_os("NOTIFY_SOCKET")
            .filter(|address| !address.is_empty())
            .and_then(|address| match NotifySocket::open(&address) {
                Ok(socket) => Some(socket),
                Err(err) => {
                    warn!(%err, "cannot open NOTIFY_SOCKET");
                    None
                }
            });
        let interval = socket.as_ref().and_then(|_| {
            watchdog_interval(
                env::var_os("WATCHDOG_USEC").as_deref(),
                env::var_os("WATCHDOG_PID").as_deref(),
                process::id(),
            )
        });
        Self { socket, interval, failing: false }
    }

    fn send(&mut self, state: &[u8]) {
        let Some(socket) = &self.socket else {
            return;
        };
        match socket.send(state) {
            Ok(()) => self.failing = false,
            Err(err) if !self.failing => {
                self.failing = true;
                warn!(%err, "cannot notify systemd");
            }
            Err(_) => {}
        }
    }
}

impl Notify for Systemd {
    fn ready(&mut self) {
        info!("ready");
        self.send(b"READY=1");
    }

    fn watchdog(&mut self) {
        self.send(b"WATCHDOG=1");
    }

    fn watchdog_interval(&self) -> Option<Duration> {
        self.interval
    }
}

/// A panic in any thread ends the process, and systemd starts it again with fresh state.
fn install_panic_hook() {
    let print = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        print(info);
        process::abort();
    }));
}

fn init_logging() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let subscriber = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .without_time()
        .with_ansi(io::stderr().is_terminal())
        .with_writer(io::stderr)
        .finish();
    let _ = tracing::subscriber::set_global_default(subscriber);
}
