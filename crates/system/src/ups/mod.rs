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
        // The rating is asked only after an open or a failed poll, when the count of low reads is 0.
        let stray = match query {
            Query::Status => serial::Stray::Refuse,
            Query::Rating => serial::Stray::Drop,
        };
        serial::exchange(
            &self.fd,
            query.bytes(),
            query.reply_start(),
            stray,
            serial::REPLY_TIMEOUT,
        )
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

/// For a config that cannot be used, so the user knows that nothing guards the computer.
pub(crate) fn reject(
    reason: &str,
    state: &watch::Sender<State>,
    effects: &mpsc::UnboundedSender<Effect>,
) {
    state.send_modify(|state| state.ups = Some(Ups::BadConfig));
    let mut reason = reason.to_owned();
    if let Some(first) = reason.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    let _ = effects.send(Effect::Notify {
        summary: String::from("Cannot use ups.toml"),
        body: format!(
            "{reason}. Nothing watches the UPS until the file is fixed and the shell restarts."
        ),
        critical: true,
    });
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
    /// After a failed poll a late reply may still come. The UPS answers in order, so an `F`
    /// reply proves that every older `Q1` reply has passed.
    synced: bool,
    rating: Option<Rating>,
    logged: Option<String>,
}

impl Poller {
    fn new(opener: Arc<dyn UpsOpener>) -> Self {
        Self { opener, port: None, synced: false, rating: None, logged: None }
    }

    fn poll(&mut self) -> Reply {
        if self.port.is_none() {
            let port = self.opener.open().map_err(|err| {
                self.log(format!("cannot open the UPS port: {err}"));
                if err.kind() == io::ErrorKind::PermissionDenied {
                    Fault::Denied
                } else {
                    Fault::Missing
                }
            })?;
            self.port = Some(port);
            self.synced = false;
        }
        if !self.synced {
            let reply = self.exchange(Query::Rating)?;
            match megatec::parse_rating(&reply) {
                Some(rating) => {
                    self.rating = Some(rating);
                    self.synced = true;
                }
                None => return Err(self.garbled(&reply)),
            }
        }
        let reply = self.exchange(Query::Status)?;
        match megatec::parse_status(&reply) {
            Some(status) => {
                if self.logged.take().is_some() {
                    info!("the UPS answers");
                }
                Ok(summarize(&status, self.rating.as_ref()))
            }
            None => Err(self.garbled(&reply)),
        }
    }

    /// A timeout or a bad frame keeps the port open and asks for a resync. Any other error
    /// closes it.
    fn exchange(&mut self, query: Query) -> Result<Vec<u8>, Fault> {
        let port = self
            .port
            .as_mut()
            .ok_or(Fault::Silent)?;
        port.exchange(query).map_err(|err| {
            self.synced = false;
            if !matches!(
                err.kind(),
                io::ErrorKind::TimedOut | io::ErrorKind::InvalidData
            ) {
                self.port = None;
            }
            self.log(format!("the UPS did not answer: {err}"));
            Fault::Silent
        })
    }

    fn garbled(&mut self, reply: &[u8]) -> Fault {
        self.synced = false;
        self.log(format!(
            "the UPS sent an unknown reply: {:?}",
            String::from_utf8_lossy(reply)
        ));
        Fault::Silent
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
/// ends with the sender and reports once the port is closed.
fn spawn_worker(
    opener: Arc<dyn UpsOpener>,
) -> io::Result<(
    std::sync::mpsc::Sender<oneshot::Sender<Reply>>,
    oneshot::Receiver<()>,
)> {
    let (tx, rx) = std::sync::mpsc::channel::<oneshot::Sender<Reply>>();
    let (closed, ended) = oneshot::channel();
    std::thread::Builder::new()
        .name(String::from("ups"))
        .spawn(move || {
            let mut poller = Poller::new(opener);
            for reply in rx {
                if !reply.is_closed() {
                    let _ = reply.send(poller.poll());
                }
            }
            drop(poller);
            let _ = closed.send(());
        })?;
    Ok((tx, ended))
}

/// The failed poll that shows the fault, and in an outage tells the user. The ones before it
/// keep the last status.
const KEEP_FAILED: u8 = 3;

#[derive(Debug, Clone, Copy)]
pub(crate) struct Timing {
    pub mains: Duration,
    pub battery: Duration,
    /// A call that hangs counts as refused, so the next low read tries again.
    pub power_off: Duration,
}

pub(crate) async fn run(
    backend: UpsBackend,
    timing: Timing,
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
    let (worker, ended) = match spawn_worker(Arc::clone(&backend.opener)) {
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
        // A reply that is ready runs first, so a mains read drops a pending power off before
        // the call can go out.
        tokio::select! {
            biased;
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
                // A call not yet sent is cancelled. One that logind already has goes on.
                if matches!(reply, Ok(UpsStatus { on_battery: false, .. }))
                    && powering.take().is_some()
                {
                    warn!("mains is back, the power off is cancelled");
                }
                policy.observe(reply.as_ref().ok(), &mut actions);
                let loud = actions
                    .iter()
                    .rposition(|action| matches!(action, Action::Toast(toast) if toast.alarm()));
                for (index, action) in actions.drain(..).enumerate() {
                    match action {
                        Action::Toast(toast) => {
                            let _ = effects.send(toast.effect(loud == Some(index)));
                        }
                        Action::PowerOff => {
                            if let Some(power_off) = &backend.power_off
                                && powering.is_none()
                            {
                                warn!("the UPS battery is low, powering off");
                                let call = power_off.power_off();
                                let limit = timing.power_off;
                                powering = Some(Box::pin(async move {
                                    tokio::time::timeout(limit, call)
                                        .await
                                        .unwrap_or_else(|_| {
                                            Err(format!("logind did not answer in {limit:?}"))
                                        })
                                }));
                            }
                        }
                    }
                }
                let on_battery = matches!(
                    state.borrow().ups,
                    Some(Ups::Ready(UpsStatus { on_battery: true, .. }))
                );
                next = Instant::now() + if on_battery { timing.battery } else { timing.mains };
            }
            done = async { powering.as_mut().expect("guarded").await }, if powering.is_some() => {
                powering = None;
                if let Err(error) = done {
                    warn!(%error, "the power off failed");
                    if let Some(toast) = policy.power_off_failed(error) {
                        let _ = effects.send(toast.effect(true));
                    }
                }
            }
            () = tokio::time::sleep_until(next), if polling.is_none() => {
                let (tx, reply) = oneshot::channel();
                if worker.send(tx).is_err() {
                    warn!("the UPS poll thread ended");
                    break;
                }
                polling = Some(reply);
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
    drop(polling);
    drop(worker);
    let _ = ended.await;
}

#[cfg(test)]
mod tests {
    use super::policy::Toast;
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
                charge: Some(64),
                input_volts: Some(0),
                temperature: Some(28),
            }
        );
    }

    #[test]
    fn a_real_outage_toasts_twice_and_never_powers_off() {
        let rating = megatec::parse_rating(b"#220.0 013 72.00 50.0");
        let replies: [&[u8]; 8] = [
            b"(242.0 243.4 229.8 000 50.0 2.26 33.0 00000000",
            b"(136.2 242.1 229.8 000 00.0 2.21 33.0 10000000",
            b"(007.9 242.1 229.8 000 00.0 2.20 33.0 10000000",
            b"(008.3 242.1 229.7 000 00.0 2.16 33.0 10000000",
            b"(009.3 242.1 229.8 000 00.0 2.12 33.0 10000000",
            b"(009.1 242.1 229.9 000 00.0 2.08 33.0 10000000",
            b"(008.6 242.1 229.9 000 00.0 2.07 33.0 10000000",
            b"(216.1 242.1 230.0 000 49.8 2.07 33.0 00000000",
        ];
        let mut policy = Policy::new(true);
        let mut actions = Vec::new();
        for reply in replies {
            let status = megatec::parse_status(reply).unwrap();
            policy.observe(
                Some(&summarize(&status, rating.as_ref())),
                &mut actions,
            );
        }
        assert_eq!(
            actions,
            [Action::Toast(Toast::OnBattery(Some(100))), Action::Toast(Toast::MainsBack),]
        );
    }
}
