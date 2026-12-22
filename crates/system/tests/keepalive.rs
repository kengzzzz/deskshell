//! The GPU keepalive without a GPU: holds, the ring, the focus and the helper's lifecycle.

mod common;

use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use common::{EmptyUpdates, FakeCpuFreq, TempDir, write};
use deskshell_hypr::{Address, State, Window};
use deskshell_system::boost::Scanner;
use deskshell_system::keepalive::{
    self, Config, Control, EXIT_FAILED, EXIT_INIT, EXIT_NO_GPU, Ended, Focused, Hold, Holds,
    INTERVAL, LATE, Ring, Tally, WARN_EVERY, WATCH_EVERY, Warns, Watchdog, next_tick,
};
use deskshell_system::{Backends, Config as ServiceConfig, NoGpu, PowerMode, Service};
use rustix::fs::{CWD, FileType, Mode, OFlags};
use tokio::io::AsyncWriteExt;
use tokio::net::unix::pipe;
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::watch;
use tokio::task::JoinHandle;

const GAME: &[&str] = &["reaper", "SteamLaunch", "AppId=620", "--", "/games/game.sh"];

fn ms(millis: u64) -> Duration {
    Duration::from_millis(millis)
}

#[test]
fn late_jobs_in_a_row_make_one_hold() {
    let mut tally = Tally::default();
    assert_eq!(tally.finish(ms(1)), None);
    assert_eq!(
        tally.finish(LATE),
        None,
        "the limit itself is on time"
    );
    assert_eq!(tally.finish(ms(5400)), None);
    assert_eq!(tally.finish(ms(5395)), None);
    assert_eq!(
        tally.finish(ms(2)),
        Some(Hold { jobs: 2, in_flight: 0, longest: ms(5400) }),
        "an on-time job ends the hold"
    );
    assert_eq!(tally.finish(ms(1)), None);
    assert_eq!(tally.finish(ms(30)), None);
    assert_eq!(
        tally.close(),
        Some(Hold { jobs: 1, in_flight: 0, longest: ms(30) }),
        "the stop ends an open hold"
    );
    assert_eq!(tally.close(), None);
    assert_eq!(
        (tally.late, tally.holds, tally.longest),
        (3, 2, ms(5400))
    );
}

#[test]
fn jobs_still_held_at_a_pause_or_a_stop_make_a_hold() {
    let mut tally = Tally::default();
    assert_eq!(
        tally.cut(1, Some(ms(2))),
        None,
        "a job in flight on time"
    );
    assert_eq!(tally.cut(0, None), None);
    assert_eq!(
        tally.cut(3, Some(ms(4000))),
        Some(Hold { jobs: 0, in_flight: 3, longest: ms(4000) })
    );
    assert_eq!(tally.finish(ms(1)), None);
    assert_eq!(tally.finish(ms(900)), None);
    assert_eq!(
        tally.cut(2, Some(ms(5000))),
        Some(Hold { jobs: 1, in_flight: 2, longest: ms(5000) }),
        "the held jobs join the open hold"
    );
    assert_eq!(tally.finish(ms(30)), None);
    assert_eq!(
        tally.cut(1, Some(ms(3))),
        Some(Hold { jobs: 1, in_flight: 0, longest: ms(30) }),
        "the cut still ends an open hold"
    );
    assert_eq!(
        (tally.late, tally.holds, tally.longest),
        (2, 3, ms(5000))
    );
}

#[test]
fn a_job_is_held_only_as_long_as_a_pass_saw_it_pending() {
    let start = Instant::now();
    let mut tally = Tally::default();
    tally.resume(start);
    let job = start + ms(1);
    tally.passed(start + ms(5));
    assert_eq!(tally.held(job), ms(4));
    let away = start + ms(305);
    assert_eq!(
        tally.held(job),
        ms(4),
        "the loop was away for 300 ms, which says nothing about the job"
    );
    tally.passed(away);
    assert_eq!(
        tally.held(job),
        ms(304),
        "a pass saw it pending after the gap"
    );
    assert_eq!(
        tally.held(away + ms(1)),
        Duration::ZERO,
        "a job no pass saw pending"
    );
    assert_eq!(tally.away, ms(300));

    tally.resume(start + ms(9000));
    tally.passed(start + ms(9005));
    assert_eq!(tally.away, ms(300), "a pause is no time away");
}

#[test]
fn hold_warns_come_at_most_once_a_second() {
    let start = Instant::now();
    let hold = |jobs, longest| Hold { jobs, in_flight: 0, longest: ms(longest) };
    let mut warns = Warns::default();
    assert_eq!(warns.due(start), None, "nothing to warn about");
    warns.add(hold(2, 300));
    assert_eq!(
        warns.due(start),
        Some(Holds { holds: 1, jobs: 2, in_flight: 0, longest: ms(300) })
    );
    warns.add(hold(1, 50));
    warns.add(Hold { jobs: 0, in_flight: 4, longest: ms(900) });
    assert_eq!(
        warns.due(start + ms(500)),
        None,
        "within a second of the last warn"
    );
    assert_eq!(
        warns.due(start + WARN_EVERY),
        Some(Holds { holds: 2, jobs: 1, in_flight: 4, longest: ms(900) }),
        "summed"
    );
    warns.add(hold(1, 40));
    assert_eq!(warns.due(start + WARN_EVERY + ms(1)), None);
    assert_eq!(
        warns.flush(),
        Some(Holds { holds: 1, jobs: 1, in_flight: 0, longest: ms(40) }),
        "the stop takes the rest"
    );
    assert_eq!(warns.flush(), None);
}

#[test]
fn the_schedule_keeps_its_beat_and_restarts_when_behind() {
    let start = Instant::now();
    assert_eq!(next_tick(start, start + ms(1)), start + INTERVAL);
    assert_eq!(
        next_tick(start + INTERVAL, start + INTERVAL + ms(4)),
        start + INTERVAL * 2
    );
    let behind = start + Duration::from_secs(6);
    assert_eq!(next_tick(start, behind), behind);
}

#[test]
fn the_ring_fills_wraps_and_reuses_only_retired_slots() {
    let mut ring = Ring::new(3);
    assert_eq!((ring.oldest(), ring.newest()), (None, None));
    assert!(!ring.retire(), "nothing to retire");
    for slot in 0..3 {
        assert_eq!(ring.free(), Some(slot));
        ring.submitted();
    }
    assert_eq!(ring.free(), None, "every slot in flight");
    assert_eq!((ring.oldest(), ring.newest()), (Some(0), Some(2)));

    assert!(ring.retire());
    assert_eq!(
        ring.free(),
        Some(0),
        "the retired slot comes back"
    );
    ring.submitted();
    assert_eq!(ring.free(), None);
    assert_eq!((ring.oldest(), ring.newest()), (Some(1), Some(0)));

    ring.forget();
    assert_eq!((ring.counted(), ring.oldest_counted()), (0, None));
    assert!(
        !ring.retire(),
        "a job from before a pause never counts"
    );
    assert!(!ring.retire());
    assert_eq!(ring.free(), Some(1));
    ring.submitted();
    assert_eq!(
        (
            ring.in_flight(),
            ring.counted(),
            ring.oldest_counted()
        ),
        (2, 1, Some(1))
    );
    assert!(!ring.retire());
    assert!(ring.retire(), "a job after the pause counts");
    assert_eq!((ring.oldest(), ring.free()), (None, Some(2)));
}

#[test]
fn the_watchdog_needs_five_quiet_checks_of_a_running_loop() {
    let control = Control::new(false);
    let mut watchdog = Watchdog::default();
    for _ in 0..10 {
        assert!(
            !watchdog.stalled(&control),
            "a loop that has yet to begin gets longer"
        );
    }
    control.beat();
    for _ in 0..5 {
        assert!(!watchdog.stalled(&control));
        control.beat();
    }
    for _ in 0..4 {
        assert!(!watchdog.stalled(&control));
    }
    control.pause(true);
    assert!(!watchdog.stalled(&control), "a paused loop parks");
    control.pause(false);
    for _ in 0..4 {
        assert!(!watchdog.stalled(&control));
    }
    assert!(watchdog.stalled(&control));
}

#[test]
fn a_paused_loop_that_began_never_stalls() {
    let control = Control::new(true);
    let mut watchdog = Watchdog::default();
    assert!(!watchdog.stalled(&control));
    control.beat();
    for _ in 0..20 {
        assert!(!watchdog.stalled(&control));
    }
}

#[tokio::test]
async fn the_parent_pipe_pauses_resumes_and_its_end_stops() {
    let control = Arc::new(Control::new(false));
    let (mut tx, rx) = pipe::pipe().unwrap();
    let task = tokio::spawn({
        let control = Arc::clone(&control);
        async move { keepalive::commands(&control, std::future::pending(), Some(rx)).await }
    });
    tx.write_all(b"rp").await.unwrap();
    until("the pause", || control.paused()).await;
    tx.write_all(b"xpr").await.unwrap();
    until("the resume", || !control.paused()).await;
    assert!(!control.stopped());
    drop(tx);
    assert_eq!(task.await.unwrap(), Ended::Stopped);
    assert!(control.stopped());
}

#[tokio::test]
async fn sigterm_stops_the_helper() {
    let control = Arc::new(Control::new(false));
    let mut term = signal(SignalKind::terminate()).unwrap();
    let (_tx, rx) = pipe::pipe().unwrap();
    let task = tokio::spawn({
        let control = Arc::clone(&control);
        async move {
            let stop = async move {
                term.recv().await;
            };
            keepalive::commands(&control, stop, Some(rx)).await
        }
    });
    tokio::time::sleep(ms(20)).await;
    assert!(!control.stopped());
    rustix::process::kill_process(
        rustix::process::getpid(),
        rustix::process::Signal::TERM,
    )
    .unwrap();
    assert_eq!(task.await.unwrap(), Ended::Stopped);
    assert!(control.stopped());
}

#[tokio::test(start_paused = true)]
async fn a_loop_without_progress_ends_the_helper() {
    let control = Control::new(false);
    control.beat();
    let started = tokio::time::Instant::now();
    let ended = keepalive::commands(&control, std::future::pending(), None).await;
    assert_eq!(ended, Ended::Stalled);
    assert!(control.stopped());
    assert_eq!(started.elapsed(), WATCH_EVERY * 5);
}

#[tokio::test(start_paused = true)]
async fn a_loop_that_never_begins_ends_the_helper_also_when_paused() {
    for paused in [false, true] {
        let control = Control::new(paused);
        let started = tokio::time::Instant::now();
        let ended = tokio::time::timeout(
            WATCH_EVERY * 60,
            keepalive::commands(&control, std::future::pending(), None),
        )
        .await;
        assert_eq!(ended, Ok(Ended::NotStarted));
        assert!(control.stopped());
        assert_eq!(started.elapsed(), WATCH_EVERY * 10);
    }
}

#[tokio::test(start_paused = true)]
async fn the_checks_missed_in_a_freeze_do_not_end_the_helper() {
    let control = Arc::new(Control::new(false));
    control.beat();
    let task = tokio::spawn({
        let control = Arc::clone(&control);
        async move { keepalive::commands(&control, std::future::pending(), None).await }
    });
    tokio::time::sleep(ms(500)).await;
    tokio::time::advance(Duration::from_secs(60)).await;
    tokio::time::sleep(ms(500)).await;
    assert!(
        !task.is_finished(),
        "one check after the thaw, not sixty"
    );
    control.beat();
    tokio::time::sleep(WATCH_EVERY * 4).await;
    assert!(!task.is_finished());
}

#[test]
fn bytes_from_the_parent_pause_and_resume() {
    let control = Control::new(true);
    assert!(control.paused());
    keepalive::apply(&control, keepalive::RESUME);
    assert!(!control.paused());
    keepalive::apply(&control, b'\n');
    assert!(!control.paused(), "other bytes change nothing");
    keepalive::apply(&control, keepalive::PAUSE);
    assert!(control.paused());
    assert!(!control.stopped());
    control.stop();
    assert!(control.stopped());
}

fn process(proc: &Path, pid: u32, parent: u32, comm: &str, cmdline: &[&str]) {
    let dir = proc.join(pid.to_string());
    write(
        &dir.join("stat"),
        format!("{pid} ({comm}) S {parent} {pid} {pid} 0 -1 4194560 120 0 0 0 1 2 0 0 20 0\n"),
    );
    write(&dir.join("comm"), format!("{comm}\n"));
    let mut bytes = Vec::new();
    for arg in cmdline {
        bytes.extend_from_slice(arg.as_bytes());
        bytes.push(0);
    }
    write(&dir.join("cmdline"), bytes);
}

/// A game under a reaper, windows of this user and two display proxies.
fn desktop(proc: &Path) {
    process(proc, 1, 0, "systemd", &["/sbin/init"]);
    process(proc, 4000, 1, "reaper", GAME);
    process(
        proc,
        4010,
        4000,
        "game.sh",
        &["/bin/sh", "/games/game.sh"],
    );
    process(proc, 4020, 4010, "game) S 1 (x", &["/games/game"]);
    process(
        proc,
        5000,
        1,
        "reaper",
        &["reaper", "--", "/opt/tool"],
    );
    process(proc, 5010, 5000, "tool", &["/opt/tool"]);
    process(proc, 900, 1, "terminal", &["terminal"]);
    process(proc, 950, 1, "editor", &["/usr/bin/editor"]);
    process(
        proc,
        951,
        1,
        "Xwayland",
        &["/usr/bin/Xwayland", ":1"],
    );
    process(
        proc,
        952,
        1,
        "xwayland-satell",
        &["/usr/bin/xwayland-satellite"],
    );
    process(proc, 960, 955, "orphan", &["orphan"]);
}

#[test]
fn a_process_under_a_game_reaper_is_the_game() {
    let dir = TempDir::new("keepalive-tree");
    let proc = dir.path();
    desktop(proc);
    let mut scanner = Scanner::new(proc);
    assert_eq!(
        scanner.in_game(4020),
        Some(true),
        "a comm with parentheses"
    );
    assert_eq!(scanner.in_game(4000), Some(true));
    assert_eq!(
        scanner.in_game(5010),
        Some(false),
        "a reaper without SteamLaunch"
    );
    assert_eq!(scanner.in_game(900), Some(false));
    assert_eq!(scanner.in_game(1), Some(false));
    assert_eq!(
        scanner.in_game(77),
        None,
        "a process that is gone"
    );
    assert_eq!(
        scanner.in_game(960),
        None,
        "a parent that cannot be read"
    );
}

fn window(address: u64, pid: i64, class: &str) -> Window {
    Window {
        address: Address(address),
        pid,
        class: class.to_owned(),
        initial_class: class.to_owned(),
        ..Window::default()
    }
}

fn windows() -> Vec<Window> {
    vec![
        window(1, 77, "steam_app_620"),
        window(2, 900, "terminal"),
        window(3, -1, "odd"),
        window(4, 900, "steam_app_"),
        window(5, 900, "steam_app_12x"),
        window(6, 4020, "game"),
        window(7, 950, "editor"),
        window(8, 960, "game"),
        window(10, 951, "game"),
        window(11, 952, "game"),
    ]
}

fn focus(active: Option<u64>) -> State {
    State {
        connected: true,
        active_window: active.map(Address),
        windows: windows(),
        ..State::default()
    }
}

#[test]
fn only_an_own_window_outside_every_game_pauses() {
    let dir = TempDir::new("keepalive-focus");
    let proc = dir.path();
    desktop(proc);
    let uid = fs::metadata(proc).unwrap().uid();
    let mut scanner = Scanner::new(proc);
    let mut paused = |state: &State, uid| Focused::of(state).paused(uid, &mut scanner);

    assert!(paused(&focus(Some(2)), uid), "a terminal");
    assert!(
        paused(&focus(Some(4)), uid),
        "a class without an id"
    );
    assert!(paused(&focus(Some(5)), uid));
    assert!(paused(&focus(Some(7)), uid), "an editor");

    assert!(!paused(&focus(Some(1)), uid), "Steam's class");
    assert!(
        !paused(&focus(Some(6)), uid),
        "a process under the game's reaper"
    );
    assert!(
        !paused(&focus(Some(10)), uid),
        "a window Xwayland shows"
    );
    assert!(
        !paused(&focus(Some(11)), uid),
        "a window xwayland-satellite shows"
    );
    assert!(
        !paused(&focus(Some(2)), uid + 1),
        "another user's window"
    );
    assert!(
        !paused(&focus(Some(8)), uid),
        "a parent that cannot be read"
    );
    assert!(
        !paused(&focus(Some(3)), uid),
        "a window without a pid"
    );
    assert!(
        !paused(&focus(None), uid),
        "nothing has the focus"
    );
    assert!(
        !paused(&focus(Some(9)), uid),
        "a window not listed yet"
    );
    assert!(!paused(&State::default(), uid), "no Hyprland");
}

/// The fake helper logs its pid and arguments to `$0`, then whatever the script does next.
fn fake(log: &Path, rest: &str) -> Config {
    Config {
        program: PathBuf::from("/bin/sh"),
        args: vec![
            "-c".into(),
            format!(r#"echo "start $$ $*" >> "$0"; {rest}"#).into(),
            log.as_os_str().to_owned(),
        ],
        grace: ms(300),
        backoff: ms(20),
        healthy: Duration::from_secs(60),
        focus: None,
    }
}

/// Copies the bytes from the parent into the log until EOF or SIGTERM.
const COPY: &str = r#"exec cat >> "$0""#;

struct Run {
    log: PathBuf,
    proc: PathBuf,
    game: watch::Sender<bool>,
    task: JoinHandle<()>,
    _dir: TempDir,
}

impl Run {
    fn start(tag: &str, config: impl FnOnce(&Path) -> Config) -> Self {
        let dir = TempDir::new(tag);
        let log = dir.path().join("log");
        let proc = dir.path().join("proc");
        desktop(&proc);
        let (game, rx) = watch::channel(false);
        let task = tokio::spawn(keepalive::supervise(
            config(&log),
            rx,
            proc.clone(),
        ));
        Self { log, proc, game, task, _dir: dir }
    }

    fn script(tag: &str, rest: &str) -> Self {
        Self::start(tag, |log| fake(log, rest))
    }

    fn log(&self) -> String {
        fs::read_to_string(&self.log).unwrap_or_default()
    }

    /// The control bytes the last helper got so far.
    fn bytes(&self) -> String {
        let log = self.log();
        log.rsplit_once('\n')
            .map_or_else(String::new, |(_, bytes)| bytes.to_owned())
    }

    /// The pid and arguments of each helper started so far.
    fn starts(&self) -> Vec<(u32, String)> {
        starts(&self.log())
    }
}

fn starts(log: &str) -> Vec<(u32, String)> {
    log.split("start ")
        .skip(1)
        .map(|start| {
            let line = start.lines().next().unwrap_or_default();
            let (pid, args) = line
                .split_once(' ')
                .unwrap_or((line, ""));
            (pid.parse().unwrap(), args.to_owned())
        })
        .collect()
}

fn alive(pid: u32) -> bool {
    fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
        stat.rsplit_once(')')
            .is_some_and(|(_, rest)| !rest.trim_start().starts_with('Z'))
    })
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        tokio::time::sleep(ms(10)).await;
    }
}

#[tokio::test]
async fn a_game_runs_one_helper_and_its_focus_pauses_it() {
    let (hypr, focus_rx) = watch::channel(focus(Some(2)));
    let run = Run::start("keepalive-session", |log| Config {
        focus: Some(focus_rx),
        ..fake(log, COPY)
    });
    tokio::time::sleep(ms(100)).await;
    assert!(run.starts().is_empty(), "no game, no helper");

    run.game.send_replace(true);
    until("the helper", || run.starts().len() == 1).await;
    let (pid, args) = run.starts()[0].clone();
    assert_eq!(
        args,
        keepalive::PAUSED,
        "a terminal has the focus"
    );

    hypr.send_modify(|state| state.active_window = Some(Address(1)));
    until("the resume", || run.log().ends_with("\nr")).await;
    for change in [
        |state: &mut State| state.active_window = Some(Address(9)),
        |state: &mut State| state.active_window = None,
        |state: &mut State| state.connected = false,
    ] {
        hypr.send_modify(change);
        tokio::time::sleep(ms(50)).await;
    }
    assert!(
        run.log().ends_with("\nr"),
        "missing focus info keeps it running"
    );
    hypr.send_modify(|state| {
        state.connected = true;
        state.active_window = Some(Address(2));
    });
    until("the pause", || run.log().ends_with("\nrp")).await;

    run.game.send_replace(false);
    until("the stop", || !alive(pid)).await;
    tokio::time::sleep(ms(100)).await;
    assert_eq!(run.starts().len(), 1);

    hypr.send_modify(|state| state.active_window = Some(Address(1)));
    run.game.send_replace(true);
    until("the next game's helper", || {
        run.starts().len() == 2
    })
    .await;
    let (next, args) = run.starts()[1].clone();
    assert_eq!(args, "", "the game has the focus");
    assert!(!alive(pid));

    drop(run.game);
    until("the end", || run.task.is_finished()).await;
    until("the kill", || !alive(next)).await;
}

/// A `/proc` file whose read blocks, as one of a process stuck in the driver, until `release`.
struct Blocking(PathBuf);

impl Blocking {
    fn new(file: PathBuf) -> Self {
        rustix::fs::mknodat(
            CWD,
            &file,
            FileType::Fifo,
            Mode::RUSR | Mode::WUSR,
            0,
        )
        .unwrap();
        Self(file)
    }

    fn release(&self, contents: &str) {
        let flags = OFlags::WRONLY | OFlags::NONBLOCK | OFlags::CLOEXEC;
        if let Ok(fd) = rustix::fs::open(&self.0, flags, Mode::empty()) {
            let _ = rustix::io::write(&fd, contents.as_bytes());
        }
    }
}

impl Drop for Blocking {
    fn drop(&mut self) {
        self.release("");
    }
}

fn stat(pid: u32, parent: u32) -> String {
    format!("{pid} (viewer) S {parent} {pid} {pid} 0 -1 4194560 120 0 0 0 1 2 0 0 20 0\n")
}

#[tokio::test]
async fn a_focus_read_that_blocks_never_holds_the_helper_paused() {
    let mut state = focus(Some(2));
    state
        .windows
        .push(window(12, 970, "viewer"));
    state
        .windows
        .push(window(13, 971, "viewer"));
    let (hypr, focus_rx) = watch::channel(state);
    let run = Run::start("keepalive-blocked", |log| Config {
        focus: Some(focus_rx),
        ..fake(log, COPY)
    });
    let [own, in_game] = [970, 971].map(|pid| {
        let dir = run.proc.join(pid.to_string());
        write(&dir.join("comm"), "viewer\n");
        write(&dir.join("cmdline"), b"viewer\0");
        Blocking::new(dir.join("stat"))
    });

    run.game.send_replace(true);
    until("the helper", || run.starts().len() == 1).await;
    let (pid, args) = run.starts()[0].clone();
    assert_eq!(
        args,
        keepalive::PAUSED,
        "a terminal has the focus"
    );

    hypr.send_modify(|state| state.active_window = Some(Address(12)));
    until("the resume", || run.bytes() == "r").await;
    hypr.send_modify(|state| state.active_window = Some(Address(6)));
    tokio::time::sleep(ms(200)).await;
    own.release(&stat(970, 1));
    tokio::time::sleep(ms(200)).await;
    assert_eq!(
        run.bytes(),
        "r",
        "the viewer's late answer to pause is dropped, the game's window runs"
    );

    hypr.send_modify(|state| state.active_window = Some(Address(13)));
    tokio::time::sleep(ms(200)).await;
    hypr.send_modify(|state| state.active_window = Some(Address(2)));
    tokio::time::sleep(ms(200)).await;
    assert_eq!(
        run.bytes(),
        "r",
        "the terminal's read waits for the blocked one"
    );
    in_game.release(&stat(971, 4000));
    until("the pause", || run.bytes() == "rp").await;
    tokio::time::sleep(ms(200)).await;
    assert_eq!(
        run.bytes(),
        "rp",
        "only the terminal's answer applies"
    );

    run.game.send_replace(false);
    until("the stop", || !alive(pid)).await;
    drop(run.game);
    until("the end", || run.task.is_finished()).await;
}

#[tokio::test]
async fn a_helper_that_stops_reading_its_pipe_comes_back() {
    let (hypr, focus_rx) = watch::channel(focus(Some(1)));
    let run = Run::start("keepalive-deaf", |log| Config {
        focus: Some(focus_rx),
        ..fake(log, "exec 0<&-; exec sleep 30")
    });
    run.game.send_replace(true);
    until("the helper", || run.starts().len() == 1).await;
    let (pid, _) = run.starts()[0].clone();
    tokio::time::sleep(ms(50)).await;

    hypr.send_modify(|state| state.active_window = Some(Address(2)));
    until("the next helper", || run.starts().len() == 2).await;
    assert!(!alive(pid), "two helpers never run at once");
    let (next, args) = run.starts()[1].clone();
    assert_eq!(args, keepalive::PAUSED);

    run.game.send_replace(false);
    until("the stop", || !alive(next)).await;
    drop(run.game);
    until("the end", || run.task.is_finished()).await;
}

#[tokio::test]
async fn a_failed_helper_comes_back_three_times_a_game() {
    let run = Run::script(
        "keepalive-respawn",
        &format!("exit {EXIT_FAILED}"),
    );
    run.game.send_replace(true);
    until("the respawns", || run.starts().len() == 4).await;
    tokio::time::sleep(ms(300)).await;
    assert_eq!(run.starts().len(), 4);

    run.game.send_replace(false);
    tokio::time::sleep(ms(50)).await;
    run.game.send_replace(true);
    until("the next game", || run.starts().len() == 5).await;
}

#[tokio::test]
async fn a_helper_that_dies_or_exits_early_comes_back() {
    for (tag, rest) in [
        ("keepalive-signal", "kill -KILL $$"),
        ("keepalive-panic", "exit 101"),
        ("keepalive-exit", "exit 0"),
    ] {
        let run = Run::script(tag, rest);
        run.game.send_replace(true);
        until(tag, || run.starts().len() == 4).await;
        tokio::time::sleep(ms(300)).await;
        assert_eq!(run.starts().len(), 4, "{tag}");
    }
}

#[tokio::test]
async fn a_helper_that_ran_long_enough_gets_its_budget_back() {
    let run = Run::start("keepalive-healthy", |log| Config {
        healthy: ms(100),
        ..fake(log, &format!("sleep 0.15; exit {EXIT_FAILED}"))
    });
    run.game.send_replace(true);
    until("more than the budget", || run.starts().len() >= 6).await;
}

#[tokio::test]
async fn a_helper_that_cannot_start_comes_back_three_times_a_game() {
    let run = Run::script("keepalive-init", &format!("exit {EXIT_INIT}"));
    run.game.send_replace(true);
    until("the respawns", || run.starts().len() == 4).await;
    tokio::time::sleep(ms(300)).await;
    assert_eq!(run.starts().len(), 4);
}

#[tokio::test]
async fn a_failed_spawn_is_retried() {
    let dir = TempDir::new("keepalive-spawn");
    let log = dir.path().join("log");
    let script = dir.path().join("helper");
    let proc = dir.path().join("proc");
    desktop(&proc);
    let config =
        Config { program: script.clone(), args: Vec::new(), backoff: ms(100), ..fake(&log, COPY) };
    let (game, rx) = watch::channel(true);
    let task = tokio::spawn(keepalive::supervise(config, rx, proc));
    tokio::time::sleep(ms(50)).await;
    let staged = dir.path().join("helper.new");
    write(
        &staged,
        format!(
            "#!/bin/sh\necho \"start $$ $*\" >> '{log}'\nexec cat >> '{log}'\n",
            log = log.display()
        ),
    );
    fs::set_permissions(&staged, fs::Permissions::from_mode(0o700)).unwrap();
    fs::rename(&staged, &script).unwrap();
    until("the retry", || {
        fs::read_to_string(&log).is_ok_and(|log| starts(&log).len() == 1)
    })
    .await;
    let (pid, _) = starts(&fs::read_to_string(&log).unwrap())[0].clone();
    drop(game);
    until("the end", || task.is_finished()).await;
    until("the kill", || !alive(pid)).await;
}

#[tokio::test]
async fn no_nvidia_gpu_waits_for_the_next_game() {
    let run = Run::script("keepalive-no-gpu", &format!("exit {EXIT_NO_GPU}"));
    run.game.send_replace(true);
    until("the helper", || run.starts().len() == 1).await;
    tokio::time::sleep(ms(300)).await;
    assert_eq!(run.starts().len(), 1);
    assert!(!run.task.is_finished());

    run.game.send_replace(false);
    tokio::time::sleep(ms(50)).await;
    run.game.send_replace(true);
    until("the next game", || run.starts().len() == 2).await;
}

#[tokio::test]
async fn a_stuck_helper_is_killed_before_the_next_starts() {
    let run = Run::script(
        "keepalive-stuck",
        r#"trap "" TERM; exec sleep 30"#,
    );
    run.game.send_replace(true);
    until("the helper", || run.starts().len() == 1).await;
    let (pid, _) = run.starts()[0].clone();

    let stopped = Instant::now();
    run.game.send_replace(false);
    tokio::time::sleep(ms(50)).await;
    run.game.send_replace(true);
    until("the next helper", || run.starts().len() == 2).await;
    assert!(!alive(pid), "two helpers never run at once");
    assert!(
        stopped.elapsed() >= ms(300),
        "SIGKILL waits for the grace time"
    );

    let (next, _) = run.starts()[1].clone();
    run.game.send_replace(false);
    drop(run.game);
    until("the end", || run.task.is_finished()).await;
    until("the kill", || !alive(next)).await;
}

/// Opens the read gate also when the test fails, so the blocked read never holds the runtime.
struct OpenRead(Arc<FakeCpuFreq>);

impl Drop for OpenRead {
    fn drop(&mut self) {
        self.0.open_read();
    }
}

/// The service on a fake `/proc` in `dir`, with a helper that logs to `log` there.
fn service(dir: &Path, freq: Arc<FakeCpuFreq>) -> Service {
    let mut config = ServiceConfig::new();
    config.proc_root = dir.join("proc");
    config.sys_root = dir.join("sys");
    config.boost_interval = ms(20);
    config.keepalive = Some(fake(&dir.join("log"), COPY));
    fs::create_dir_all(&config.proc_root).unwrap();
    let backends = Backends {
        gpu: Box::new(NoGpu),
        i2c: None,
        updates: Arc::new(EmptyUpdates),
        display: None,
        cpu_freq: Some(freq),
        peripherals: None,
        ups: None,
    };
    Service::start(config, backends).0
}

/// Starts a game in `dir` and returns the pid of the helper it gets.
async fn play(dir: &Path) -> u32 {
    let game = dir.join("proc/4242");
    write(&game.join("environ"), b"HOME=/home/user\0");
    write(
        &game.join("cmdline"),
        b"reaper\0SteamLaunch\0AppId=620\0--\0game\0",
    );
    write(&game.join("comm"), "reaper\n");
    let log = || fs::read_to_string(dir.join("log")).unwrap_or_default();
    until("the helper", || starts(&log()).len() == 1).await;
    starts(&log())[0].0
}

#[tokio::test]
async fn a_blocked_cpu_read_holds_up_neither_the_helper_nor_the_shutdown() {
    let dir = TempDir::new("keepalive-cpu-read");
    let (freq, _applies) = FakeCpuFreq::new(Some(PowerMode::Balanced));
    let service = service(dir.path(), Arc::clone(&freq));
    tokio::time::sleep(ms(100)).await;

    let taken = freq.gate_read();
    let _open = OpenRead(Arc::clone(&freq));
    let pid = play(dir.path()).await;
    taken.await.unwrap();

    tokio::time::timeout(Duration::from_secs(5), service.shutdown())
        .await
        .expect("the service ends while the read is blocked");
    until("the kill", || !alive(pid)).await;
}

#[test]
fn a_scan_finds_a_game_while_every_blocking_thread_is_busy() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .max_blocking_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let dir = TempDir::new("keepalive-busy-pool");
    let (freq, _applies) = FakeCpuFreq::new(Some(PowerMode::Balanced));
    // Dropped before the runtime, whose drop waits for the busy threads.
    let busy = Arc::new(RwLock::new(()));
    let hold = busy.write().unwrap();
    runtime.block_on(async {
        for _ in 0..2 {
            let busy = Arc::clone(&busy);
            tokio::task::spawn_blocking(move || drop(busy.read()));
        }
        let service = service(dir.path(), freq);
        tokio::time::sleep(ms(100)).await;
        let pid = play(dir.path()).await;
        drop(hold);
        service.shutdown().await;
        until("the kill", || !alive(pid)).await;
    });
}

#[tokio::test]
async fn the_service_runs_the_helper_for_any_game_until_it_ends() {
    let dir = TempDir::new("keepalive-service");
    let proc = dir.path().join("proc");
    let log = dir.path().join("log");
    fs::create_dir_all(&proc).unwrap();
    let mut config = ServiceConfig::new();
    config.proc_root = proc.clone();
    config.sys_root = dir.path().join("sys");
    config.boost_interval = ms(20);
    config.keepalive = Some(fake(&log, COPY));
    let (freq, mut applies) = FakeCpuFreq::new(Some(PowerMode::Balanced));
    let backends = Backends {
        gpu: Box::new(NoGpu),
        i2c: None,
        updates: Arc::new(EmptyUpdates),
        display: None,
        cpu_freq: Some(freq),
        peripherals: None,
        ups: None,
    };
    let (service, _state, _effects) = Service::start(config, backends);
    tokio::time::sleep(ms(100)).await;
    assert!(
        fs::read_to_string(&log).is_err(),
        "no game, no helper"
    );

    let game = proc.join("4242");
    write(&game.join("comm"), "reaper\n");
    write(
        &game.join("cmdline"),
        b"reaper\0SteamLaunch\0AppId=620\0--\0game\0",
    );
    write(
        &game.join("environ"),
        b"HOME=/home/user\0GAME_CPU_BOOST=0\0",
    );
    until("the helper", || {
        fs::read_to_string(&log).is_ok_and(|log| starts(&log).len() == 1)
    })
    .await;
    let (pid, _) = starts(&fs::read_to_string(&log).unwrap())[0].clone();
    assert!(
        applies.try_recv().is_err(),
        "the game opted out of the boost"
    );

    let gone = dir.path().join("proc.gone");
    fs::rename(&proc, &gone).unwrap();
    tokio::time::sleep(ms(200)).await;
    assert!(
        alive(pid),
        "a scan that cannot list the processes ends no game"
    );
    fs::rename(&gone, &proc).unwrap();
    tokio::time::sleep(ms(100)).await;
    assert!(alive(pid));
    assert_eq!(
        starts(&fs::read_to_string(&log).unwrap()).len(),
        1
    );

    fs::remove_dir_all(&game).unwrap();
    until("the stop", || !alive(pid)).await;
    service.shutdown().await;
}
