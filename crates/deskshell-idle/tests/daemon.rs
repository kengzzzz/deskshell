//! The event loop end to end against fake logind, systemd, Hyprland and Wayland.

mod common;

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use common::fakes::{Hypr, Logind as FakeLogind, Lookup, Systemd as FakeSystemd};
use common::{PrivateBus, TestDir, until, within};
use deskshell_hypr::{Client, Paths};
use deskshell_idle::daemon::{self, Exit, Io, Limits, Notify};
use deskshell_idle::logind::Logind;
use deskshell_idle::machine::Step;
use deskshell_idle::wayland::{Alive, Command, Commands, Event};
use tokio::sync::mpsc;
use tokio::task::{JoinHandle, LocalSet};

#[derive(Default)]
struct Calls {
    ready: usize,
    watchdog: usize,
}

struct TestNotify {
    calls: Rc<RefCell<Calls>>,
    interval: Option<Duration>,
}

impl Notify for TestNotify {
    fn ready(&mut self) {
        self.calls.borrow_mut().ready += 1;
    }

    fn watchdog(&mut self) {
        self.calls.borrow_mut().watchdog += 1;
    }

    fn watchdog_interval(&self) -> Option<Duration> {
        self.interval
    }
}

struct Options {
    lock_before_sleep: bool,
    gate_suspend: bool,
    watchdog: Option<Duration>,
    alive: Option<Alive>,
    refuse_inhibit: bool,
    block_inhibited: &'static str,
    block_fail: bool,
    block_hang: bool,
    limits: Limits,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            lock_before_sleep: true,
            gate_suspend: false,
            watchdog: None,
            alive: None,
            refuse_inhibit: false,
            block_inhibited: "",
            block_fail: false,
            block_hang: false,
            limits: Limits::default(),
        }
    }
}

struct Harness {
    session: PrivateBus,
    system: PrivateBus,
    _dir: TestDir,
    logind: FakeLogind,
    systemd: FakeSystemd,
    hypr: Hypr,
    wayland: mpsc::UnboundedSender<Event>,
    commands: mpsc::UnboundedReceiver<Command>,
    calls: Rc<RefCell<Calls>>,
    task: JoinHandle<Exit>,
}

impl Harness {
    async fn start(options: Options) -> Self {
        let _ = tracing_subscriber::fmt()
            .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
            .with_test_writer()
            .try_init();
        let session = PrivateBus::start();
        let system = PrivateBus::start();
        let dir = TestDir::new();
        let logind = FakeLogind::start(
            system.connect().await,
            Lookup::ByDisplay,
            options.gate_suspend,
        )
        .await;
        {
            let mut state = logind.state.lock().unwrap();
            state.refuse_inhibit = options.refuse_inhibit;
            state.block_inhibited = options.block_inhibited.to_owned();
            state.block_fail = options.block_fail;
            state.block_hang = options.block_hang;
        }
        let systemd = FakeSystemd::start(session.connect().await).await;
        let hypr = Hypr::start(dir.path());
        let client_logind = Logind::connect(&system.connect().await, 4242)
            .await
            .unwrap();
        let (wayland_commands, commands) = Commands::channel();
        let (wayland, wayland_events) = mpsc::unbounded_channel();
        let io = Io {
            session: session.connect().await,
            logind: client_logind,
            wayland: wayland_commands,
            wayland_events,
            alive: options.alive,
            hypr: Some(Client::new(Paths::in_dir(dir.path()))),
            limits: options.limits,
        };
        let calls = Rc::new(RefCell::new(Calls::default()));
        let mut notify = TestNotify { calls: Rc::clone(&calls), interval: options.watchdog };
        let lock_before_sleep = options.lock_before_sleep;
        let task = tokio::task::spawn_local(async move {
            daemon::run(lock_before_sleep, io, &mut notify).await
        });
        Self { session, system, _dir: dir, logind, systemd, hypr, wayland, commands, calls, task }
    }

    fn send(&self, event: Event) {
        self.wayland.send(event).unwrap();
    }

    async fn command(&mut self) -> Command {
        within(self.commands.recv())
            .await
            .unwrap()
    }

    async fn ready(&mut self, locked: bool) {
        self.send(Event::Ready { lock_notify: true, input_idle: true, locked });
        assert_eq!(
            self.command().await,
            Command::Arm { generation: 1 }
        );
        assert_eq!(self.requests(1).await, [ON]);
        let calls = Rc::clone(&self.calls);
        until("READY=1", || calls.borrow().ready == 1).await;
    }

    async fn answer_sync(&mut self) {
        loop {
            if let Command::Sync { id } = self.command().await {
                self.send(Event::Synced { id });
                return;
            }
        }
    }

    async fn starts(&self, count: usize) {
        until(&format!("{count} lock starts"), || {
            self.systemd.starts() >= count
        })
        .await;
    }

    async fn inhibits(&self, count: usize) {
        until(&format!("{count} sleep delays"), || {
            self.logind.inhibit_count() >= count
        })
        .await;
    }

    async fn closed(&self, index: usize) {
        until(&format!("sleep delay {index} closed"), || {
            self.logind.closed(index)
        })
        .await;
    }

    async fn requests(&self, count: usize) -> Vec<String> {
        until(&format!("{count} Hyprland requests"), || {
            self.hypr.requests().len() >= count
        })
        .await;
        self.hypr.requests()
    }
}

async fn settle() {
    tokio::time::sleep(Duration::from_millis(200)).await;
}

fn local<F: Future>(future: F) -> F::Output {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(LocalSet::new().run_until(future))
}

const OFF: &str = r#"/dispatch hl.dsp.dpms({ action = "off" })"#;
const ON: &str = r#"/dispatch hl.dsp.dpms({ action = "on" })"#;

#[test]
fn the_sleep_delay_closes_only_on_proof_of_the_lock() {
    local(async {
        let mut h = Harness::start(Options::default()).await;
        h.ready(false).await;
        h.inhibits(1).await;

        h.systemd.fail_next(2);
        h.send(Event::Idled { generation: 1, step: Step::Lock });
        h.starts(2).await;
        h.send(Event::Locked);
        h.send(Event::Unlocked);
        assert_eq!(h.command().await, Command::Arm { generation: 2 });
        settle().await;
        assert!(!h.logind.closed(0));
        assert_eq!(h.logind.inhibit_count(), 1);

        h.systemd.fail_next(1);
        h.logind.prepare_for_sleep(true).await;
        h.starts(3).await;
        settle().await;
        assert!(!h.logind.closed(0));
        h.starts(4).await;
        settle().await;
        assert!(!h.logind.closed(0));
        h.answer_sync().await;
        h.closed(0).await;

        h.logind.prepare_for_sleep(false).await;
        h.inhibits(2).await;
        settle().await;
        assert!(!h.logind.closed(1));
        assert!(!h.task.is_finished());
    });
}

#[test]
fn a_suspend_that_sends_prepare_for_sleep_before_its_reply_does_not_stall_the_loop() {
    local(async {
        let mut h = Harness::start(Options { gate_suspend: true, ..Options::default() }).await;
        h.ready(false).await;
        h.inhibits(1).await;
        h.send(Event::Idled { generation: 1, step: Step::Suspend });
        h.starts(1).await;
        until("Suspend", || h.logind.suspends() == 1).await;
        h.starts(2).await;
        h.answer_sync().await;
        h.closed(0).await;
        h.logind.suspend_gate.notify_one();
        settle().await;
        assert!(!h.task.is_finished());
    });
}

#[test]
fn the_display_turns_off_and_the_watcher_turns_it_on() {
    local(async {
        let mut h = Harness::start(Options::default()).await;
        h.ready(false).await;
        h.send(Event::Idled { generation: 1, step: Step::DisplayOff });
        let Command::WatchWake { id } = h.command().await else {
            panic!("expected the watcher first");
        };
        settle().await;
        assert_eq!(h.hypr.requests(), [ON]);
        h.send(Event::WakeIdled { id });
        assert_eq!(h.requests(2).await, [ON, OFF]);
        h.send(Event::WakeResumed { id });
        assert_eq!(h.command().await, Command::EndWake { id });
        assert_eq!(h.requests(3).await, [ON, OFF, ON]);
    });
}

#[test]
fn every_resume_from_sleep_turns_the_display_on_and_locks() {
    local(async {
        let mut h = Harness::start(Options::default()).await;
        h.ready(false).await;
        h.logind.prepare_for_sleep(false).await;
        assert_eq!(h.requests(2).await, [ON, ON]);
        assert_eq!(h.command().await, Command::Arm { generation: 2 });
        h.starts(1).await;
    });
}

#[test]
fn logind_lock_starts_the_lock_and_unlock_does_nothing() {
    local(async {
        let mut h = Harness::start(Options::default()).await;
        h.ready(false).await;
        h.logind.unlock().await;
        h.logind.lock().await;
        h.starts(1).await;
        settle().await;
        assert_eq!(h.systemd.starts(), 1);
    });
}

#[zbus::proxy(
    interface = "org.freedesktop.ScreenSaver",
    default_service = "org.freedesktop.ScreenSaver",
    default_path = "/org/freedesktop/ScreenSaver"
)]
trait ScreenSaver {
    fn inhibit(&self, application_name: &str, reason_for_inhibit: &str) -> zbus::Result<u32>;
    #[zbus(name = "UnInhibit")]
    fn un_inhibit(&self, cookie: u32) -> zbus::Result<()>;
    fn get_active(&self) -> zbus::Result<bool>;
}

#[test]
fn a_cookie_skips_the_lock_and_its_end_rearms() {
    local(async {
        let mut h = Harness::start(Options::default()).await;
        h.ready(false).await;
        let client = h.session.connect().await;
        common::owner_is(&client, "org.freedesktop.ScreenSaver", true).await;
        let saver = ScreenSaverProxy::new(&client)
            .await
            .unwrap();
        let cookie = saver
            .inhibit("Video Player", "Playing")
            .await
            .unwrap();
        h.send(Event::Idled { generation: 1, step: Step::Lock });
        settle().await;
        assert_eq!(h.systemd.starts(), 0);
        saver.un_inhibit(cookie).await.unwrap();
        assert_eq!(h.command().await, Command::Arm { generation: 2 });
        h.send(Event::Idled { generation: 2, step: Step::Lock });
        h.starts(1).await;
    });
}

#[test]
fn logind_idle_at_start_blocks_until_it_ends() {
    local(async {
        let mut h =
            Harness::start(Options { block_inhibited: "sleep:idle", ..Options::default() }).await;
        h.ready(false).await;
        h.send(Event::Idled { generation: 1, step: Step::Lock });
        settle().await;
        assert_eq!(h.systemd.starts(), 0);
        h.logind.set_block_inhibited("").await;
        assert_eq!(h.command().await, Command::Arm { generation: 2 });
    });
}

#[test]
fn get_active_follows_the_lock_notify() {
    local(async {
        let mut h = Harness::start(Options::default()).await;
        h.ready(true).await;
        let client = h.session.connect().await;
        common::owner_is(&client, "org.freedesktop.ScreenSaver", true).await;
        let saver = ScreenSaverProxy::new(&client)
            .await
            .unwrap();
        assert!(saver.get_active().await.unwrap());
        h.send(Event::Unlocked);
        assert_eq!(h.command().await, Command::Arm { generation: 2 });
        assert!(!saver.get_active().await.unwrap());
        h.send(Event::Locked);
        within(async {
            while !saver.get_active().await.unwrap() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
    });
}

#[test]
fn ready_comes_when_the_first_sleep_delay_is_refused() {
    local(async {
        let mut h = Harness::start(Options { refuse_inhibit: true, ..Options::default() }).await;
        h.ready(false).await;
        assert_eq!(h.logind.inhibit_count(), 0);
    });
}

#[test]
fn a_lock_start_that_never_answers_counts_as_failed() {
    local(async {
        let mut h = Harness::start(Options {
            limits: Limits { lock: Duration::from_millis(300), ..Limits::default() },
            ..Options::default()
        })
        .await;
        h.ready(false).await;
        h.systemd.hang_next(1);
        h.logind.lock().await;
        h.starts(1).await;
        h.starts(2).await;
        // No third start is certain, because the sleep joins the second one if that still runs.
        h.logind.prepare_for_sleep(true).await;
        h.answer_sync().await;
        h.closed(0).await;
    });
}

#[test]
fn logind_lock_while_locked_waits_for_a_sync() {
    local(async {
        let mut h = Harness::start(Options::default()).await;
        h.ready(true).await;
        h.logind.lock().await;
        let Command::Sync { id } = h.command().await else {
            panic!("expected a sync");
        };
        h.send(Event::Unlocked);
        assert_eq!(h.command().await, Command::Arm { generation: 2 });
        h.send(Event::Synced { id });
        h.starts(1).await;
    });
}

#[test]
fn a_failed_or_hung_first_block_inhibited_read_never_holds_back_ready_or_the_lock() {
    local(async {
        for options in [
            Options { block_fail: true, ..Options::default() },
            Options { block_hang: true, ..Options::default() },
        ] {
            let mut h = Harness::start(options).await;
            h.ready(false).await;
            h.send(Event::Idled { generation: 1, step: Step::Lock });
            h.starts(1).await;
            assert!(!h.task.is_finished());
        }
    });
}

#[test]
fn an_invalidated_block_inhibited_is_read_again() {
    local(async {
        let mut h = Harness::start(Options::default()).await;
        h.ready(false).await;
        h.logind
            .state
            .lock()
            .unwrap()
            .block_inhibited = String::from("idle");
        h.logind
            .invalidate_block_inhibited()
            .await;
        settle().await;
        h.send(Event::Idled { generation: 1, step: Step::Lock });
        settle().await;
        assert_eq!(h.systemd.starts(), 0);
        h.logind
            .state
            .lock()
            .unwrap()
            .block_inhibited = String::new();
        h.logind
            .invalidate_block_inhibited()
            .await;
        assert_eq!(h.command().await, Command::Arm { generation: 2 });
    });
}

#[test]
fn a_failed_block_inhibited_read_counts_as_no_idle_and_is_tried_again() {
    local(async {
        let mut h = Harness::start(Options {
            limits: Limits { idle_retry: Duration::from_millis(100), ..Limits::default() },
            ..Options::default()
        })
        .await;
        h.ready(false).await;
        h.logind
            .set_block_inhibited("idle")
            .await;
        settle().await;
        h.send(Event::Idled { generation: 1, step: Step::Lock });
        settle().await;
        assert_eq!(h.systemd.starts(), 0);

        h.logind
            .state
            .lock()
            .unwrap()
            .block_fail = true;
        let reads = h.logind.block_reads();
        h.logind
            .invalidate_block_inhibited()
            .await;
        assert_eq!(h.command().await, Command::Arm { generation: 2 });
        h.send(Event::Idled { generation: 2, step: Step::Lock });
        h.starts(1).await;
        until("five more reads", || {
            h.logind.block_reads() >= reads + 5
        })
        .await;
        assert!(!h.task.is_finished());
    });
}

#[test]
fn one_block_inhibited_read_at_a_time() {
    local(async {
        let mut h = Harness::start(Options {
            limits: Limits {
                idle_read: Duration::from_millis(300),
                idle_retry: Duration::from_secs(30),
                ..Limits::default()
            },
            ..Options::default()
        })
        .await;
        h.ready(false).await;
        until("the first read", || h.logind.block_reads() == 1).await;
        settle().await;
        h.logind
            .state
            .lock()
            .unwrap()
            .block_hang = true;
        for _ in 0..3 {
            h.logind
                .invalidate_block_inhibited()
                .await;
        }
        settle().await;
        assert_eq!(h.logind.block_reads(), 2);
        until("the read after it", || {
            h.logind.block_reads() == 3
        })
        .await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(h.logind.block_reads(), 3);
    });
}

#[test]
fn a_read_that_an_invalidation_overtakes_is_discarded() {
    local(async {
        let mut h = Harness::start(Options { block_inhibited: "idle", ..Options::default() }).await;
        h.ready(false).await;
        until("the first read", || h.logind.block_reads() == 1).await;
        settle().await;
        h.send(Event::Idled { generation: 1, step: Step::Lock });
        settle().await;
        {
            let mut state = h.logind.state.lock().unwrap();
            state.block_inhibited = String::new();
            state.block_slow = Duration::from_millis(400);
        }
        h.logind
            .invalidate_block_inhibited()
            .await;
        until("the slow read", || h.logind.block_reads() == 2).await;
        {
            let mut state = h.logind.state.lock().unwrap();
            state.block_inhibited = String::from("idle");
            state.block_slow = Duration::ZERO;
        }
        h.logind
            .invalidate_block_inhibited()
            .await;
        until("the read after it", || {
            h.logind.block_reads() == 3
        })
        .await;
        settle().await;
        assert!(h.commands.try_recv().is_err());
        assert_eq!(h.systemd.starts(), 0);
    });
}

#[test]
fn an_invalidation_during_the_retry_wait_reads_at_once() {
    local(async {
        let mut h = Harness::start(Options {
            block_fail: true,
            limits: Limits { idle_retry: Duration::from_secs(60), ..Limits::default() },
            ..Options::default()
        })
        .await;
        h.ready(false).await;
        until("the first read", || h.logind.block_reads() == 1).await;
        settle().await;
        {
            let mut state = h.logind.state.lock().unwrap();
            state.block_fail = false;
            state.block_inhibited = String::from("idle");
        }
        h.logind
            .invalidate_block_inhibited()
            .await;
        until("the read now", || h.logind.block_reads() == 2).await;
        settle().await;
        h.send(Event::Idled { generation: 1, step: Step::Lock });
        settle().await;
        assert_eq!(h.systemd.starts(), 0);
    });
}

#[test]
fn a_lost_wayland_connection_ends_the_loop() {
    local(async {
        let mut h = Harness::start(Options::default()).await;
        h.ready(false).await;
        h.send(Event::Lost(String::from("broken pipe")));
        let exit = within(&mut h.task).await.unwrap();
        assert!(matches!(exit, Exit::Wayland(_)), "{exit}");
    });
}

#[test]
fn a_lost_system_bus_ends_the_loop() {
    local(async {
        let mut h = Harness::start(Options::default()).await;
        h.ready(false).await;
        drop(std::mem::replace(
            &mut h.system,
            PrivateBus::start(),
        ));
        let exit = within(&mut h.task).await.unwrap();
        assert!(matches!(exit, Exit::SystemBus), "{exit}");
    });
}

#[test]
fn the_watchdog_pings_only_while_the_wayland_thread_beats() {
    local(async {
        let h = Harness::start(Options {
            watchdog: Some(Duration::from_millis(50)),
            ..Options::default()
        })
        .await;
        let calls = Rc::clone(&h.calls);
        until("watchdog pings", || calls.borrow().watchdog >= 3).await;

        let h = Harness::start(Options {
            watchdog: Some(Duration::from_millis(50)),
            alive: Some(Alive::default()),
            ..Options::default()
        })
        .await;
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert_eq!(h.calls.borrow().watchdog, 0);
    });
}
