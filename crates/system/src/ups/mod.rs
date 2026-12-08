//! A Megatec UPS on a serial port: the poll thread, the toasts and power off on a low battery.

pub mod megatec;
mod policy;
mod serial;

use std::future::Future;
use std::io;
use std::os::fd::OwnedFd;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::Instant;
use tracing::{info, warn};

pub use megatec::{Query, Rating, Status};

use crate::model::{Effect, State, Ups, UpsStatus};
use policy::{Action, Policy};

pub trait UpsPort: Send {
    /// Blocks for at most a second.
    fn exchange(&mut self, query: Query) -> io::Result<Vec<u8>>;
}

pub trait UpsOpener: Send + Sync {
    fn open(&self) -> io::Result<Box<dyn UpsPort>>;
}

/// Opens a real serial port. Tests use a fake.
#[derive(Debug, Clone)]
pub struct SerialUps {
    path: PathBuf,
}

impl SerialUps {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }
}

impl UpsOpener for SerialUps {
    fn open(&self) -> io::Result<Box<dyn UpsPort>> {
        let fd = serial::open(&self.path)?;
        Ok(Box::new(SerialPort { fd }))
    }
}

struct SerialPort {
    fd: OwnedFd,
}

impl UpsPort for SerialPort {
    fn exchange(&mut self, query: Query) -> io::Result<Vec<u8>> {
        serial::exchange(&self.fd, query.bytes(), serial::REPLY_TIMEOUT)
    }
}

pub type PowerOffTask = Pin<Box<dyn Future<Output = Result<(), String>> + Send>>;

pub trait PowerOff: Send + Sync {
    fn power_off(&self) -> PowerOffTask;
}

/// logind's `PowerOff` on the system bus, never interactive, since nobody may be there to
/// answer a password prompt.
#[derive(Debug, Clone, Copy, Default)]
pub struct Logind;

#[zbus::proxy(
    interface = "org.freedesktop.login1.Manager",
    default_service = "org.freedesktop.login1",
    default_path = "/org/freedesktop/login1"
)]
trait Login1 {
    fn power_off(&self, interactive: bool) -> zbus::Result<()>;
}

impl PowerOff for Logind {
    fn power_off(&self) -> PowerOffTask {
        Box::pin(async {
            let conn = zbus::Connection::system()
                .await
                .map_err(|err| err.to_string())?;
            power_off_on(&conn).await
        })
    }
}

/// `PowerOff(false)` to the logind on `conn`. Tests pass a private bus.
pub async fn power_off_on(conn: &zbus::Connection) -> Result<(), String> {
    let manager = Login1Proxy::new(conn)
        .await
        .map_err(|err| err.to_string())?;
    manager
        .power_off(false)
        .await
        .map_err(|err| err.to_string())
}

pub struct UpsBackend {
    pub opener: Arc<dyn UpsOpener>,
    /// `None` keeps the power on whatever the battery does.
    pub power_off: Option<Arc<dyn PowerOff>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fault {
    Missing,
    Denied,
    Silent,
}

impl Fault {
    fn ups(self) -> Ups {
        match self {
            Self::Missing => Ups::NoPort,
            Self::Denied => Ups::NoAccess,
            Self::Silent => Ups::NoReply,
        }
    }
}

type Reply = Result<UpsStatus, Fault>;

/// Keeps the port open between polls, because every close drops DTR.
struct Poller {
    opener: Arc<dyn UpsOpener>,
    port: Option<Box<dyn UpsPort>>,
    rating: Option<Rating>,
    logged: Option<String>,
}

impl Poller {
    fn poll(&mut self) -> Reply {
        let port = match &mut self.port {
            Some(port) => port,
            None => {
                let mut port = self.opener.open().map_err(|err| {
                    self.log(format!("cannot open the UPS port: {err}"));
                    if err.kind() == io::ErrorKind::PermissionDenied {
                        Fault::Denied
                    } else {
                        Fault::Missing
                    }
                })?;
                self.rating = port
                    .exchange(Query::Rating)
                    .ok()
                    .as_deref()
                    .and_then(megatec::parse_rating);
                self.port.insert(port)
            }
        };
        let reply = match port.exchange(Query::Status) {
            Ok(reply) => reply,
            Err(err) => {
                if err.kind() != io::ErrorKind::TimedOut {
                    self.port = None;
                }
                self.log(format!("the UPS did not answer: {err}"));
                return Err(Fault::Silent);
            }
        };
        match megatec::parse_status(&reply) {
            Some(status) => {
                if self.logged.take().is_some() {
                    info!("the UPS answers");
                }
                Ok(summarize(&status, self.rating.as_ref()))
            }
            None => {
                self.log(format!(
                    "the UPS sent an unknown reply: {:?}",
                    String::from_utf8_lossy(&reply)
                ));
                Err(Fault::Silent)
            }
        }
    }

    fn log(&mut self, message: String) {
        if self.logged.as_ref() != Some(&message) {
            warn!("{message}");
            self.logged = Some(message);
        }
    }
}

fn summarize(status: &Status, rating: Option<&Rating>) -> UpsStatus {
    let on_battery = status.has(Status::ON_BATTERY);
    UpsStatus {
        on_battery,
        battery_low: status.has(Status::BATTERY_LOW),
        bypass: status.has(Status::BYPASS),
        failed: status.has(Status::FAILED),
        charge: status
            .battery_volts
            .filter(|_| on_battery)
            .and_then(|volts| megatec::charge(volts, rating)),
        input_volts: status
            .input_volts
            .map(|volts| volts.round() as u16),
        temperature: status
            .temperature
            .map(|celsius| celsius.round() as i16),
    }
}

/// Owns the port and answers one poll at a time, off the runtime's 2 blocking threads. It
/// ends with the sender.
fn spawn_worker(
    opener: Arc<dyn UpsOpener>,
) -> io::Result<std::sync::mpsc::Sender<oneshot::Sender<Reply>>> {
    let (tx, rx) = std::sync::mpsc::channel::<oneshot::Sender<Reply>>();
    std::thread::Builder::new()
        .name(String::from("ups"))
        .spawn(move || {
            let mut poller = Poller { opener, port: None, rating: None, logged: None };
            for reply in rx {
                let _ = reply.send(poller.poll());
            }
        })?;
    Ok(tx)
}

/// The failed poll that shows the fault. The ones before it keep the last status.
const KEEP_FAILED: u8 = 3;

#[derive(Debug, Clone, Copy)]
pub(crate) struct Rates {
    pub mains: Duration,
    pub battery: Duration,
}

pub(crate) async fn run(
    backend: UpsBackend,
    rates: Rates,
    state: watch::Sender<State>,
    effects: mpsc::UnboundedSender<Effect>,
    mut rx: mpsc::UnboundedReceiver<()>,
) {
    let publish = |ups: Ups| {
        state.send_if_modified(|state| {
            let changed = state.ups != Some(ups);
            state.ups = Some(ups);
            changed
        });
    };
    publish(Ups::Starting);
    let worker = match spawn_worker(Arc::clone(&backend.opener)) {
        Ok(worker) => worker,
        Err(err) => {
            warn!(%err, "cannot start the UPS poll thread");
            publish(Ups::NoReply);
            return;
        }
    };
    let mut policy = Policy::new(backend.power_off.is_some());
    let mut actions = Vec::new();
    let mut last: Option<UpsStatus> = None;
    let mut failures: u8 = 0;
    let mut polling: Option<oneshot::Receiver<Reply>> = None;
    let mut powering: Option<PowerOffTask> = None;
    let mut next = Instant::now();
    loop {
        tokio::select! {
            () = tokio::time::sleep_until(next), if polling.is_none() => {
                let (tx, reply) = oneshot::channel();
                if worker.send(tx).is_err() {
                    warn!("the UPS poll thread ended");
                    break;
                }
                polling = Some(reply);
            }
            reply = async { polling.as_mut().expect("guarded").await }, if polling.is_some() => {
                polling = None;
                let reply = reply.unwrap_or(Err(Fault::Silent));
                match reply {
                    Ok(status) => {
                        failures = 0;
                        last = Some(status);
                        publish(Ups::Ready(status));
                    }
                    Err(fault) => {
                        failures = failures.saturating_add(1);
                        match last {
                            Some(status) if failures < KEEP_FAILED => publish(Ups::Ready(status)),
                            _ => publish(fault.ups()),
                        }
                    }
                }
                policy.observe(reply.as_ref().ok(), &mut actions);
                for action in actions.drain(..) {
                    match action {
                        Action::Toast(toast) => {
                            let _ = effects.send(toast.effect());
                        }
                        Action::PowerOff => {
                            if let Some(power_off) = &backend.power_off {
                                warn!("the UPS battery is low, powering off");
                                powering = Some(power_off.power_off());
                            }
                        }
                    }
                }
                let on_battery = matches!(
                    state.borrow().ups,
                    Some(Ups::Ready(UpsStatus { on_battery: true, .. }))
                );
                next = Instant::now() + if on_battery { rates.battery } else { rates.mains };
            }
            done = async { powering.as_mut().expect("guarded").await }, if powering.is_some() => {
                powering = None;
                if let Err(error) = done {
                    warn!(%error, "logind refused to power off");
                    if let Some(toast) = policy.power_off_failed(error) {
                        let _ = effects.send(toast.effect());
                    }
                }
            }
            msg = rx.recv() => match msg {
                None => break,
                Some(()) => {
                    if polling.is_none() {
                        next = Instant::now();
                    }
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_charge_shows_only_on_battery() {
        let mains =
            megatec::parse_status(b"(243.2 243.4 229.8 000 49.8 2.26 27.0 00000000").unwrap();
        assert_eq!(
            summarize(&mains, None),
            UpsStatus {
                on_battery: false,
                battery_low: false,
                bypass: false,
                failed: false,
                charge: None,
                input_volts: Some(243),
                temperature: Some(27),
            }
        );
        let battery =
            megatec::parse_status(b"(000.0 243.4 229.8 000 49.8 1.95 27.6 11000000").unwrap();
        assert_eq!(
            summarize(&battery, None),
            UpsStatus {
                on_battery: true,
                battery_low: true,
                bypass: false,
                failed: false,
                charge: Some(50),
                input_volts: Some(0),
                temperature: Some(28),
            }
        );
    }
}
