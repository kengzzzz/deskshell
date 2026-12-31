//! The UPS part against a fake port and a fake power off, on the real clock.

mod common;

use std::collections::VecDeque;
use std::io;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::{EmptyUpdates, PrivateBus, TempDir, until};
use deskshell_system::ups::{
    PowerOff, PowerOffTask, Query, UpsBackend, UpsOpener, UpsPort, power_off_on,
};
use deskshell_system::{Backends, Command, Config, Effect, NoGpu, Service, State, Ups, UpsStatus};
use tokio::sync::{mpsc, watch};

const MAINS: &[u8] = b"(243.2 243.4 229.8 000 49.8 2.26 27.0 00000000";
const BATTERY: &[u8] = b"(000.0 243.4 229.8 000 49.8 1.95 27.0 10000000";
const LOW: &[u8] = b"(000.0 243.4 229.8 000 49.8 1.75 27.0 11000000";

/// Answers each status request with the next scripted reply and repeats the last one. `None`
/// is a timeout.
struct Script {
    replies: Mutex<VecDeque<Option<&'static [u8]>>>,
    sent: Mutex<Vec<Query>>,
    opens: AtomicUsize,
    denied: bool,
    /// Blocks the status request with this number, counted from 1, until released.
    hold: Mutex<Option<(usize, std::sync::mpsc::Receiver<()>)>>,
}

impl Script {
    fn new(replies: &[Option<&'static [u8]>]) -> Arc<Self> {
        Arc::new(Self {
            replies: Mutex::new(replies.iter().copied().collect()),
            sent: Mutex::default(),
            opens: AtomicUsize::new(0),
            denied: false,
            hold: Mutex::default(),
        })
    }

    fn hold_at(&self, request: usize) -> std::sync::mpsc::Sender<()> {
        let (release, wait) = std::sync::mpsc::channel();
        *self.hold.lock().unwrap() = Some((request, wait));
        release
    }

    fn statuses(&self) -> usize {
        self.sent
            .lock()
            .unwrap()
            .iter()
            .filter(|&&query| query == Query::Status)
            .count()
    }
}

struct Opener(Arc<Script>);

impl UpsOpener for Opener {
    fn open(&self) -> io::Result<Box<dyn UpsPort>> {
        self.0
            .opens
            .fetch_add(1, Ordering::SeqCst);
        if self.0.denied {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(Box::new(Port(Arc::clone(&self.0))))
    }
}

struct Port(Arc<Script>);

impl UpsPort for Port {
    fn exchange(&mut self, query: Query) -> io::Result<Vec<u8>> {
        self.0.sent.lock().unwrap().push(query);
        if query == Query::Rating {
            return Ok(b"#220.0 013 72.00 50.0".to_vec());
        }
        let count = self.0.statuses();
        let held = self
            .0
            .hold
            .lock()
            .unwrap()
            .take_if(|(at, _)| *at == count);
        if let Some((_, wait)) = held {
            let _ = wait.recv();
        }
        let mut replies = self.0.replies.lock().unwrap();
        let reply = if replies.len() > 1 { replies.pop_front().unwrap() } else { replies[0] };
        reply
            .map(<[u8]>::to_vec)
            .ok_or_else(|| io::ErrorKind::TimedOut.into())
    }
}

#[derive(Default)]
struct FakePowerOff {
    calls: AtomicUsize,
    /// Calls that got past the gate, the point where logind would act.
    dispatched: Arc<AtomicUsize>,
    refuse: bool,
    /// Each call waits for a permit. With none it never ends.
    gate: Option<Arc<tokio::sync::Semaphore>>,
}

impl PowerOff for FakePowerOff {
    fn power_off(&self) -> PowerOffTask {
        self.calls
            .fetch_add(1, Ordering::SeqCst);
        let refuse = self.refuse;
        let gate = self.gate.clone();
        let dispatched = Arc::clone(&self.dispatched);
        Box::pin(async move {
            if let Some(gate) = gate {
                gate.acquire().await.unwrap().forget();
            }
            dispatched.fetch_add(1, Ordering::SeqCst);
            if refuse { Err(String::from("Access denied")) } else { Ok(()) }
        })
    }
}

fn start(
    script: &Arc<Script>,
    power_off: Option<Arc<FakePowerOff>>,
) -> (
    TempDir,
    Service,
    watch::Receiver<State>,
    mpsc::UnboundedReceiver<Effect>,
) {
    start_with(
        script,
        power_off,
        Duration::from_millis(60),
        Duration::from_secs(5),
    )
}

fn start_with(
    script: &Arc<Script>,
    power_off: Option<Arc<FakePowerOff>>,
    mains: Duration,
    power_off_timeout: Duration,
) -> (
    TempDir,
    Service,
    watch::Receiver<State>,
    mpsc::UnboundedReceiver<Effect>,
) {
    let root = TempDir::new("ups");
    let mut config = Config::new();
    config.proc_root = root.path().join("proc");
    config.sys_root = root.path().join("sys");
    config.ups_interval = mains;
    config.ups_battery_interval = Duration::from_millis(20);
    config.ups_power_off_timeout = power_off_timeout;
    let backends = Backends {
        gpu: Box::new(NoGpu),
        i2c: None,
        updates: Arc::new(EmptyUpdates),
        display: None,
        cpu_freq: None,
        peripherals: None,
        ups: Some(Ok(UpsBackend {
            opener: Arc::new(Opener(Arc::clone(script))),
            power_off: power_off.map(|power_off| power_off as Arc<dyn PowerOff>),
        })),
    };
    let (service, state, effects) = Service::start(config, backends);
    (root, service, state, effects)
}

/// The summary of each toast, with whether it has a sound for an alarm.
async fn notices(effects: &mut mpsc::UnboundedReceiver<Effect>) -> Vec<(String, Option<bool>)> {
    let mut notices = Vec::new();
    while let Ok(Some(effect)) =
        tokio::time::timeout(Duration::from_millis(300), effects.recv()).await
    {
        match effect {
            Effect::Alarm { summary, sound, .. } => notices.push((summary, Some(sound))),
            Effect::Notify { summary, .. } => notices.push((summary, None)),
            _ => {}
        }
    }
    notices
}

async fn wait_for(what: &str, done: impl Fn() -> bool) {
    tokio::time::timeout(Duration::from_secs(3), async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
}

#[tokio::test]
async fn shows_the_status_and_toasts_an_outage() {
    let script =
        Script::new(&[Some(MAINS), Some(MAINS), Some(BATTERY), Some(BATTERY), Some(MAINS)]);
    let (_root, service, mut state, mut effects) = start(&script, None);
    let mains = until(&mut state, |state| {
        matches!(state.ups, Some(Ups::Ready(_)))
    })
    .await;
    assert_eq!(
        mains.ups,
        Some(Ups::Ready(UpsStatus {
            on_battery: false,
            battery_low: false,
            bypass: false,
            failed: false,
            charge: None,
            input_volts: Some(243),
            temperature: Some(27),
        }))
    );
    until(&mut state, |state| {
        matches!(
            state.ups,
            Some(Ups::Ready(UpsStatus {
                on_battery: true,
                charge: Some(64),
                ..
            }))
        )
    })
    .await;
    until(&mut state, |state| {
        matches!(
            state.ups,
            Some(Ups::Ready(UpsStatus { on_battery: false, .. }))
        )
    })
    .await;
    assert_eq!(
        notices(&mut effects).await,
        vec![
            (String::from("UPS on battery"), Some(true)),
            (String::from("UPS back on mains"), None),
        ]
    );
    assert_eq!(
        script.opens.load(Ordering::SeqCst),
        1,
        "the port stays open"
    );
    assert_eq!(
        script.sent.lock().unwrap()[0],
        Query::Rating,
        "the rating is asked once after the open"
    );
    service.shutdown().await;
}

#[tokio::test]
async fn powers_off_after_three_low_reads() {
    let script =
        Script::new(&[Some(BATTERY), Some(LOW), Some(LOW), None, Some(LOW), Some(LOW), Some(LOW)]);
    let power_off = Arc::new(FakePowerOff::default());
    let (_root, service, _state, mut effects) = start(&script, Some(Arc::clone(&power_off)));
    wait_for("power off", || {
        power_off.calls.load(Ordering::SeqCst) == 1
    })
    .await;
    assert!(
        script.statuses() >= 7,
        "the failed read started the count again, {} reads",
        script.statuses()
    );
    assert_eq!(
        notices(&mut effects).await,
        vec![
            (String::from("UPS on battery"), Some(true)),
            (String::from("UPS battery is low"), Some(true)),
        ]
    );
    assert_eq!(
        power_off.calls.load(Ordering::SeqCst),
        1,
        "one request while it runs"
    );
    service.shutdown().await;
}

#[tokio::test]
async fn a_refused_power_off_toasts_once_and_tries_again() {
    let script = Script::new(&[Some(LOW)]);
    let power_off = Arc::new(FakePowerOff { refuse: true, ..FakePowerOff::default() });
    let (_root, service, _state, mut effects) = start(&script, Some(Arc::clone(&power_off)));
    wait_for("the retries", || {
        power_off.calls.load(Ordering::SeqCst) >= 3
    })
    .await;
    assert_eq!(
        notices(&mut effects).await,
        vec![
            (String::from("UPS on battery"), Some(false)),
            (String::from("UPS battery is low"), Some(true)),
            (String::from("Cannot power off"), Some(true)),
        ]
    );
    service.shutdown().await;
}

#[tokio::test]
async fn mains_cancels_a_power_off_logind_has_not_got() {
    let mut replies = vec![Some(LOW); 8];
    replies.push(Some(MAINS));
    let script = Script::new(&replies);
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    let power_off =
        Arc::new(FakePowerOff { gate: Some(Arc::clone(&gate)), ..FakePowerOff::default() });
    let (_root, service, mut state, mut effects) = start(&script, Some(Arc::clone(&power_off)));
    until(&mut state, |state| {
        matches!(
            state.ups,
            Some(Ups::Ready(UpsStatus { on_battery: false, .. }))
        )
    })
    .await;
    assert_eq!(
        power_off.calls.load(Ordering::SeqCst),
        1,
        "no second call while one is pending"
    );
    gate.add_permits(1);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        power_off
            .dispatched
            .load(Ordering::SeqCst),
        0
    );
    assert_eq!(
        notices(&mut effects).await,
        vec![
            (String::from("UPS on battery"), Some(false)),
            (String::from("UPS battery is low"), Some(true)),
            (String::from("UPS back on mains"), None),
        ]
    );
    service.shutdown().await;
}

#[tokio::test]
async fn a_ready_mains_read_wins_over_a_ready_call() {
    let mut replies = vec![Some(LOW); 3];
    replies.push(Some(MAINS));
    let script = Script::new(&replies);
    let release = script.hold_at(4);
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    let power_off =
        Arc::new(FakePowerOff { gate: Some(Arc::clone(&gate)), ..FakePowerOff::default() });
    let (_root, service, mut state, _effects) = start(&script, Some(Arc::clone(&power_off)));
    wait_for("the call and the held mains poll", || {
        power_off.calls.load(Ordering::SeqCst) == 1 && script.statuses() >= 4
    })
    .await;
    release.send(()).unwrap();
    // Blocks the test runtime's only thread, so the part wakes with both the mains reply and
    // the permit ready.
    std::thread::sleep(Duration::from_millis(100));
    gate.add_permits(1);
    until(&mut state, |state| {
        matches!(
            state.ups,
            Some(Ups::Ready(UpsStatus { on_battery: false, .. }))
        )
    })
    .await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        power_off
            .dispatched
            .load(Ordering::SeqCst),
        0
    );
    service.shutdown().await;
}

#[tokio::test]
async fn a_power_off_that_hangs_times_out_and_tries_again() {
    let script = Script::new(&[Some(LOW)]);
    let power_off = Arc::new(FakePowerOff {
        gate: Some(Arc::new(tokio::sync::Semaphore::new(0))),
        ..FakePowerOff::default()
    });
    let (_root, service, _state, mut effects) = start_with(
        &script,
        Some(Arc::clone(&power_off)),
        Duration::from_millis(60),
        Duration::from_millis(100),
    );
    wait_for("a retry after the timeout", || {
        power_off.calls.load(Ordering::SeqCst) >= 2
    })
    .await;
    assert_eq!(
        notices(&mut effects).await,
        vec![
            (String::from("UPS on battery"), Some(false)),
            (String::from("UPS battery is low"), Some(true)),
            (String::from("Cannot power off"), Some(true)),
        ]
    );
    service.shutdown().await;
}

#[tokio::test]
async fn a_poll_after_a_failure_resyncs_with_the_rating() {
    let script = Script::new(&[Some(MAINS), None, Some(MAINS)]);
    let (_root, service, _state, _effects) = start(&script, None);
    wait_for("the poll after the failure", || {
        script.statuses() >= 3
    })
    .await;
    let sent = script.sent.lock().unwrap().clone();
    assert_eq!(
        sent[..5],
        [Query::Rating, Query::Status, Query::Status, Query::Rating, Query::Status]
    );
    assert_eq!(
        script.opens.load(Ordering::SeqCst),
        1,
        "a timeout keeps the port open"
    );
    service.shutdown().await;
}

#[tokio::test]
async fn no_power_off_without_the_setting() {
    let script = Script::new(&[Some(LOW)]);
    let (_root, service, _state, mut effects) = start(&script, None);
    wait_for("several reads", || script.statuses() >= 6).await;
    assert_eq!(
        notices(&mut effects).await,
        vec![
            (String::from("UPS on battery"), Some(false)),
            (String::from("UPS battery is low"), Some(true)),
        ]
    );
    service.shutdown().await;
}

#[tokio::test]
async fn keeps_the_last_status_through_two_failed_polls() {
    let script = Script::new(&[Some(MAINS), None, None, None, Some(MAINS)]);
    let release = script.hold_at(4);
    let (_root, service, mut state, _effects) = start(&script, None);
    until(&mut state, |state| {
        matches!(state.ups, Some(Ups::Ready(_)))
    })
    .await;
    wait_for("the fourth poll", || script.statuses() >= 4).await;
    assert!(
        matches!(state.borrow().ups, Some(Ups::Ready(_))),
        "two failed polls keep the last status"
    );
    release.send(()).unwrap();
    until(&mut state, |state| {
        state.ups == Some(Ups::NoReply)
    })
    .await;
    until(&mut state, |state| {
        matches!(state.ups, Some(Ups::Ready(_)))
    })
    .await;
    service.shutdown().await;
}

#[tokio::test]
async fn a_ups_that_goes_silent_in_an_outage_is_an_alarm() {
    let script = Script::new(&[Some(MAINS), Some(BATTERY), None]);
    let (_root, service, _state, mut effects) = start(&script, None);
    assert_eq!(
        notices(&mut effects).await,
        [
            (String::from("UPS on battery"), Some(true)),
            (String::from("UPS stopped answering"), Some(true)),
        ]
    );
    service.shutdown().await;
}

#[tokio::test]
async fn a_config_that_cannot_be_used_shows_and_tells_why() {
    let root = TempDir::new("bad-ups");
    let mut config = Config::new();
    config.proc_root = root.path().join("proc");
    config.sys_root = root.path().join("sys");
    let backends = Backends {
        gpu: Box::new(NoGpu),
        ups: Some(Err(String::from("unknown field `poweroff`"))),
        ..Backends::new(Arc::new(EmptyUpdates))
    };
    let (service, state, mut effects) = Service::start(config, backends);
    assert_eq!(state.borrow().ups, Some(Ups::BadConfig));
    let told = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Some(Effect::Notify { summary, body, critical }) = effects.recv().await {
                return (summary, body, critical);
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(told.0, "Cannot use ups.toml");
    assert!(
        told.1
            .starts_with("Unknown field `poweroff`. Nothing"),
        "{}",
        told.1
    );
    assert!(told.2);
    service.shutdown().await;
}

#[tokio::test]
async fn a_refused_open_shows_no_access_and_the_hub_polls() {
    let script =
        Arc::new(Script { denied: true, ..Arc::into_inner(Script::new(&[Some(MAINS)])).unwrap() });
    let (_root, service, mut state, _effects) = start_with(
        &script,
        None,
        Duration::from_secs(60),
        Duration::from_secs(5),
    );
    until(&mut state, |state| {
        state.ups == Some(Ups::NoAccess)
    })
    .await;
    let opens = script.opens.load(Ordering::SeqCst);
    service.send(Command::Poll(true));
    wait_for("the Hub's poll", || {
        script.opens.load(Ordering::SeqCst) > opens
    })
    .await;
    service.shutdown().await;
}

#[tokio::test]
async fn no_ups_leaves_the_state_alone() {
    let root = TempDir::new("no-ups");
    let mut config = Config::new();
    config.proc_root = root.path().join("proc");
    config.sys_root = root.path().join("sys");
    let backends = Backends { gpu: Box::new(NoGpu), ..Backends::new(Arc::new(EmptyUpdates)) };
    let (service, state, _effects) = Service::start(config, backends);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(state.borrow().ups, None);
    service.shutdown().await;
}

/// logind's manager, which records each `PowerOff` and can refuse it.
struct Login1 {
    calls: Arc<Mutex<Vec<bool>>>,
    refuse: bool,
}

#[zbus::interface(name = "org.freedesktop.login1.Manager")]
impl Login1 {
    fn power_off(&self, interactive: bool) -> zbus::fdo::Result<()> {
        self.calls
            .lock()
            .unwrap()
            .push(interactive);
        if self.refuse {
            Err(zbus::fdo::Error::AccessDenied(String::from(
                "Operation inhibited",
            )))
        } else {
            Ok(())
        }
    }
}

async fn login1(bus: &PrivateBus, refuse: bool) -> (zbus::Connection, Arc<Mutex<Vec<bool>>>) {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let server = bus.connect().await;
    server
        .object_server()
        .at(
            "/org/freedesktop/login1",
            Login1 { calls: Arc::clone(&calls), refuse },
        )
        .await
        .unwrap();
    server
        .request_name("org.freedesktop.login1")
        .await
        .unwrap();
    (server, calls)
}

#[tokio::test]
async fn logind_gets_one_power_off_that_never_asks() {
    let bus = PrivateBus::start();
    let (_server, calls) = login1(&bus, false).await;
    let client = bus.connect().await;
    assert_eq!(power_off_on(&client).await, Ok(()));
    assert_eq!(*calls.lock().unwrap(), [false]);
}

#[tokio::test]
async fn a_logind_refusal_comes_back_as_text() {
    let bus = PrivateBus::start();
    let (_server, calls) = login1(&bus, true).await;
    let client = bus.connect().await;
    let error = power_off_on(&client).await.unwrap_err();
    assert!(error.contains("Operation inhibited"), "{error}");
    assert_eq!(calls.lock().unwrap().len(), 1);
}
