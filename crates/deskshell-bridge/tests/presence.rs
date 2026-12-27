//! `presence` against a fake proc dir, a fake Discord IPC socket and a fake game list.

mod common;

use std::io::Write;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use deskshell_bridge::presence::{self, Config, Fetch, Game, Presence};
use serde_json::{Value, json};

use common::*;

const BOOT: u64 = 1_700_000_000;
const GAME: u32 = 4242;
const OTHER: u32 = 777;
const CLIENT: &str = "100000000000000001";
const OTHER_CLIENT: &str = "100000000000000002";
const LIST: &str = r#"[
    {"id": "100000000000000001", "name": "Game A", "third_party_skus": [{"distributor": "steam", "id": "4242"}]},
    {"id": "100000000000000002", "name": "Game B", "third_party_skus": [{"distributor": "steam", "id": "777"}]}
]"#;

struct Proc(PathBuf);

impl Proc {
    fn new(dir: &TestDir) -> Self {
        let root = dir.join("proc");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("stat"),
            format!("cpu  1 2 3\nbtime {BOOT}\nprocesses 9\n"),
        )
        .unwrap();
        let this = Self(root);
        this.process(
            41,
            "steam",
            &["/x/steam", "SteamLaunch", "AppId=9", "--"],
            50,
        );
        this.process(
            42,
            "reaper",
            &["/x/reaper", "Other", "AppId=9", "--"],
            50,
        );
        this
    }

    fn process(&self, pid: u32, comm: &str, argv: &[&str], start_ticks: u64) {
        let dir = self.0.join(pid.to_string());
        std::fs::create_dir_all(&dir).unwrap();
        let mut fields: Vec<String> = vec!["S".into()];
        fields.extend((4..22).map(|n| n.to_string()));
        fields.push(start_ticks.to_string());
        fields.extend((23..53).map(|n| n.to_string()));
        std::fs::write(
            dir.join("stat"),
            format!("{pid} ({comm}) {}\n", fields.join(" ")),
        )
        .unwrap();
        let mut cmdline = argv.join("\0");
        cmdline.push('\0');
        std::fs::write(dir.join("cmdline"), cmdline).unwrap();
    }

    fn game(&self, pid: u32, app_id: u32, start_ticks: u64) {
        let app = format!("AppId={app_id}");
        self.process(
            pid,
            "reaper",
            &["/x/reaper", "SteamLaunch", &app, "--", "/x/game"],
            start_ticks,
        );
    }

    fn exit(&self, pid: u32) {
        std::fs::remove_dir_all(self.0.join(pid.to_string())).unwrap();
    }
}

fn start_ms(ticks: u64) -> u64 {
    BOOT * 1000 + ticks * 1000 / rustix::param::clock_ticks_per_second()
}

#[derive(Debug, PartialEq)]
enum Event {
    Frame(usize, u32, Value),
    Closed(usize),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Ready,
    Refuse,
    PingFirst,
    Silent,
    RefuseGameA,
}

struct FakeDiscord {
    path: PathBuf,
    events: Receiver<Event>,
    streams: Arc<Mutex<Vec<UnixStream>>>,
}

impl FakeDiscord {
    fn start(dir: &Path, n: u32, mode: Mode) -> Self {
        let path = dir.join(format!("discord-ipc-{n}"));
        let listener = UnixListener::bind(&path).unwrap();
        let (tx, events) = mpsc::channel();
        let streams = Arc::new(Mutex::new(Vec::new()));
        let held = Arc::clone(&streams);
        std::thread::spawn(move || {
            for (conn, stream) in listener.incoming().enumerate() {
                let stream = stream.unwrap();
                held.lock()
                    .unwrap()
                    .push(stream.try_clone().unwrap());
                let tx = tx.clone();
                std::thread::spawn(move || serve(conn, stream, &tx, mode));
            }
        });
        Self { path, events, streams }
    }

    fn next(&self) -> Event {
        self.events
            .recv_timeout(TIMEOUT)
            .expect("no event from the fake Discord")
    }

    fn quiet(&self) {
        match self
            .events
            .recv_timeout(Duration::from_millis(200))
        {
            Err(RecvTimeoutError::Timeout) => {}
            other => panic!("unexpected {other:?}"),
        }
    }

    fn session(&self, conn: usize) -> (Value, Value) {
        let Event::Frame(c, 0, hello) = self.next() else { panic!("no handshake") };
        let Event::Frame(d, 1, activity) = self.next() else { panic!("no SET_ACTIVITY") };
        assert_eq!((c, d), (conn, conn));
        (hello, activity)
    }

    fn to_all(&self, bytes: &[u8]) {
        for s in self.streams.lock().unwrap().iter_mut() {
            let _ = s.write_all(bytes);
        }
    }

    fn kick(&self) {
        for s in self.streams.lock().unwrap().drain(..) {
            let _ = s.shutdown(std::net::Shutdown::Both);
        }
    }
}

impl Drop for FakeDiscord {
    fn drop(&mut self) {
        self.kick();
        let _ = std::fs::remove_file(&self.path);
    }
}

fn serve(conn: usize, mut stream: UnixStream, tx: &Sender<Event>, mode: Mode) {
    while let Ok((op, body)) = presence::read_frame(&mut stream) {
        let value: Value = serde_json::from_slice(&body).unwrap();
        let _ = tx.send(Event::Frame(conn, op, value.clone()));
        match (op, mode) {
            (0, Mode::Silent) => {}
            (0, Mode::PingFirst) => {
                presence::write_frame(&mut stream, 3, br#"{"x":1}"#).unwrap();
                let ready = json!({"cmd": "DISPATCH", "evt": "READY", "data": {"v": 1}});
                presence::write_frame(&mut stream, 1, ready.to_string().as_bytes()).unwrap();
            }
            (0, Mode::Ready) => {
                let ready = json!({"cmd": "DISPATCH", "evt": "READY", "data": {"v": 1}});
                presence::write_frame(&mut stream, 1, ready.to_string().as_bytes()).unwrap();
            }
            (0, Mode::RefuseGameA) if value["client_id"] != CLIENT => {
                let ready = json!({"cmd": "DISPATCH", "evt": "READY", "data": {"v": 1}});
                presence::write_frame(&mut stream, 1, ready.to_string().as_bytes()).unwrap();
            }
            (0, Mode::Refuse | Mode::RefuseGameA) => {
                let close = json!({"code": 4000, "message": "Invalid Client ID"});
                let _ = presence::write_frame(&mut stream, 2, close.to_string().as_bytes());
                break;
            }
            (1, _) => {
                let answer = json!({
                    "cmd": "SET_ACTIVITY",
                    "nonce": value["nonce"],
                    "evt": null,
                    "data": {"name": "Game A", "type": 0},
                });
                presence::write_frame(&mut stream, 1, answer.to_string().as_bytes()).unwrap();
            }
            _ => {}
        }
    }
    let _ = tx.send(Event::Closed(conn));
}

struct Lists {
    calls: Arc<AtomicUsize>,
}

fn fetch(body: &'static str) -> (Fetch, Lists) {
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&calls);
    let fetch: Fetch = Arc::new(move || {
        counted.fetch_add(1, Ordering::SeqCst);
        if body.is_empty() { Err("offline".into()) } else { Ok(body.as_bytes().to_vec()) }
    });
    (fetch, Lists { calls })
}

fn config(dir: &TestDir, proc: &Proc, fetch: Fetch) -> Config {
    Config {
        uid: my_uid(),
        proc: proc.0.clone(),
        ipc_dir: dir.path().to_owned(),
        cache: dir.join("cache/list"),
        fetch,
        retry: Duration::from_secs(60),
        refetch: Duration::from_secs(3600),
    }
}

fn wait_fetch(presence: &Presence) {
    let start = Instant::now();
    while presence.fetching() {
        assert!(start.elapsed() < TIMEOUT, "the fetch never ended");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn settle(presence: &mut Presence) {
    presence.step();
    wait_fetch(presence);
    presence.step();
}

fn calls(lists: &Lists) -> usize {
    lists.calls.load(Ordering::SeqCst)
}

#[test]
fn only_reapers_of_the_uid_count() {
    let dir = TestDir::new();
    let proc = Proc::new(&dir);
    assert!(presence::running_games(&proc.0, my_uid()).is_empty());
    proc.game(50, GAME, 300);
    proc.game(51, OTHER, 200);
    assert_eq!(
        presence::running_games(&proc.0, my_uid()),
        [
            Game { pid: 51, start_ticks: 200, app_id: OTHER, start_ms: start_ms(200) },
            Game { pid: 50, start_ticks: 300, app_id: GAME, start_ms: start_ms(300) },
        ]
    );
    assert!(presence::running_games(&proc.0, my_uid().wrapping_add(1)).is_empty());
    assert!(presence::running_games(&dir.join("missing"), my_uid()).is_empty());
}

#[test]
fn a_game_shows_until_its_reaper_exits() {
    let dir = TestDir::new();
    let proc = Proc::new(&dir);
    let discord = FakeDiscord::start(dir.path(), 0, Mode::Ready);
    let (fetch, lists) = fetch(LIST);
    let mut presence = Presence::new(config(&dir, &proc, fetch));

    presence.step();
    assert_eq!(calls(&lists), 0, "no game, no fetch");
    discord.quiet();

    proc.game(50, GAME, 12345);
    settle(&mut presence);
    let (hello, activity) = discord.session(0);
    assert_eq!(hello, json!({"v": 1, "client_id": CLIENT}));
    assert_eq!(activity["cmd"], "SET_ACTIVITY");
    assert_eq!(activity["args"]["pid"], std::process::id());
    assert_eq!(
        activity["args"]["activity"],
        json!({"timestamps": {"start": start_ms(12345)}})
    );
    assert_eq!(presence.showing(), Some(GAME));
    assert!(dir.join("cache/list").exists());

    for _ in 0..3 {
        presence.step();
    }
    discord.quiet();

    proc.exit(50);
    presence.step();
    assert_eq!(discord.next(), Event::Closed(0));
    assert_eq!(presence.showing(), None);
    assert_eq!(calls(&lists), 1);
}

#[test]
fn pings_get_a_pong() {
    let dir = TestDir::new();
    let proc = Proc::new(&dir);
    let discord = FakeDiscord::start(dir.path(), 0, Mode::Ready);
    let (fetch, _lists) = fetch(LIST);
    let mut presence = Presence::new(config(&dir, &proc, fetch));
    proc.game(50, GAME, 1);
    settle(&mut presence);
    discord.session(0);

    discord.to_all(&frame(3, br#"{"n":1}"#));
    std::thread::sleep(Duration::from_millis(50));
    presence.step();
    assert_eq!(
        discord.next(),
        Event::Frame(0, 4, json!({"n": 1}))
    );
    assert_eq!(presence.showing(), Some(GAME));
}

fn frame(op: u32, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    presence::write_frame(&mut out, op, body).unwrap();
    out
}

#[test]
fn a_burst_and_a_split_frame_get_their_pongs() {
    let dir = TestDir::new();
    let proc = Proc::new(&dir);
    let discord = FakeDiscord::start(dir.path(), 0, Mode::Ready);
    let (fetch, _lists) = fetch(LIST);
    let mut presence = Presence::new(config(&dir, &proc, fetch));
    proc.game(50, GAME, 1);
    settle(&mut presence);
    discord.session(0);

    let big = format!(r#"{{"pad":"{}"}}"#, "x".repeat(60_000));
    let mut burst = frame(3, big.as_bytes());
    burst.extend(frame(3, big.as_bytes()));
    burst.extend(frame(1, br#"{"evt":"OTHER"}"#));
    let last = frame(3, br#"{"n":3}"#);
    burst.extend_from_slice(&last[..5]);
    discord.to_all(&burst);
    std::thread::sleep(Duration::from_millis(100));
    presence.step();
    for _ in 0..2 {
        let Event::Frame(0, 4, body) = discord.next() else { panic!("no pong") };
        assert_eq!(body["pad"].as_str().map(str::len), Some(60_000));
    }
    discord.quiet();

    discord.to_all(&last[5..]);
    std::thread::sleep(Duration::from_millis(50));
    presence.step();
    assert_eq!(
        discord.next(),
        Event::Frame(0, 4, json!({"n": 3}))
    );
    assert_eq!(presence.showing(), Some(GAME));
}

#[test]
fn a_ping_before_ready_gets_a_pong() {
    let dir = TestDir::new();
    let proc = Proc::new(&dir);
    let discord = FakeDiscord::start(dir.path(), 0, Mode::PingFirst);
    let (fetch, _lists) = fetch(LIST);
    let mut presence = Presence::new(config(&dir, &proc, fetch));
    proc.game(50, GAME, 1);
    settle(&mut presence);
    assert!(matches!(discord.next(), Event::Frame(0, 0, _)));
    assert_eq!(
        discord.next(),
        Event::Frame(0, 4, json!({"x": 1}))
    );
    assert!(matches!(discord.next(), Event::Frame(0, 1, _)));
    assert_eq!(presence.showing(), Some(GAME));
}

#[test]
fn a_silent_discord_is_given_up_within_the_deadline() {
    let dir = TestDir::new();
    let proc = Proc::new(&dir);
    let discord = FakeDiscord::start(dir.path(), 0, Mode::Silent);
    let (fetch, _lists) = fetch(LIST);
    let mut presence = Presence::new(config(&dir, &proc, fetch));
    proc.game(50, GAME, 1);
    presence.step();
    wait_fetch(&presence);
    let start = Instant::now();
    presence.step();
    let took = start.elapsed();
    assert!(
        took >= Duration::from_secs(4) && took < Duration::from_secs(7),
        "{took:?}"
    );
    assert!(matches!(discord.next(), Event::Frame(0, 0, _)));
    assert_eq!(discord.next(), Event::Closed(0));
    assert_eq!(presence.showing(), None);
    presence.step();
    discord.quiet();
}

#[test]
fn a_session_dropped_at_once_twice_waits_for_the_retry() {
    let dir = TestDir::new();
    let proc = Proc::new(&dir);
    let discord = FakeDiscord::start(dir.path(), 0, Mode::Ready);
    let (fetch, _lists) = fetch(LIST);
    let mut presence = Presence::new(config(&dir, &proc, fetch));
    proc.game(50, GAME, 1);
    settle(&mut presence);
    discord.session(0);

    discord.kick();
    assert_eq!(discord.next(), Event::Closed(0));
    presence.step();
    discord.session(1);

    discord.kick();
    assert_eq!(discord.next(), Event::Closed(1));
    for _ in 0..3 {
        presence.step();
    }
    discord.quiet();
    assert_eq!(presence.showing(), None);
}

#[test]
fn a_refused_game_does_not_hold_back_another() {
    let dir = TestDir::new();
    let proc = Proc::new(&dir);
    let discord = FakeDiscord::start(dir.path(), 0, Mode::RefuseGameA);
    let (fetch, _lists) = fetch(LIST);
    let mut presence = Presence::new(config(&dir, &proc, fetch));
    proc.game(50, GAME, 100);
    settle(&mut presence);
    assert!(matches!(discord.next(), Event::Frame(0, 0, _)));
    assert_eq!(discord.next(), Event::Closed(0));
    presence.step();
    discord.quiet();

    proc.game(51, OTHER, 50);
    presence.step();
    let (hello, _) = discord.session(1);
    assert_eq!(hello["client_id"], OTHER_CLIENT);
    assert_eq!(presence.showing(), Some(OTHER));

    proc.exit(51);
    presence.step();
    assert_eq!(discord.next(), Event::Closed(1));
    discord.quiet();
    assert_eq!(
        presence.showing(),
        None,
        "the first game still waits"
    );
}

#[test]
fn a_refused_older_game_does_not_hold_back_a_newer_one() {
    let dir = TestDir::new();
    let proc = Proc::new(&dir);
    let discord = FakeDiscord::start(dir.path(), 0, Mode::RefuseGameA);
    let (fetch, _lists) = fetch(LIST);
    let retry = Duration::from_secs(2);
    let mut presence = Presence::new(Config { retry, ..config(&dir, &proc, fetch) });
    proc.game(50, GAME, 100);
    proc.game(51, OTHER, 200);
    settle(&mut presence);
    assert!(matches!(discord.next(), Event::Frame(0, 0, _)));
    assert_eq!(discord.next(), Event::Closed(0));

    presence.step();
    let (hello, _) = discord.session(1);
    assert_eq!(hello["client_id"], OTHER_CLIENT);
    assert_eq!(presence.showing(), Some(OTHER));

    std::thread::sleep(retry);
    presence.step();
    discord.quiet();
    assert_eq!(
        presence.showing(),
        Some(OTHER),
        "a working session is not closed to try the refused game again"
    );

    proc.exit(51);
    presence.step();
    assert!(
        (0..3).any(
            |_| matches!(discord.next(), Event::Frame(2, 0, hello) if hello["client_id"] == CLIENT)
        ),
        "the refused game is tried again once the other one ends"
    );
}

#[test]
fn a_relaunched_game_starts_a_fresh_drop_count() {
    let dir = TestDir::new();
    let proc = Proc::new(&dir);
    let discord = FakeDiscord::start(dir.path(), 0, Mode::Ready);
    let (fetch, _lists) = fetch(LIST);
    let mut presence = Presence::new(config(&dir, &proc, fetch));
    proc.game(49, 5, 10);
    proc.game(50, GAME, 100);
    settle(&mut presence);
    discord.session(0);
    discord.kick();
    assert_eq!(discord.next(), Event::Closed(0));
    presence.step();
    discord.session(1);

    proc.exit(50);
    presence.step();
    assert_eq!(discord.next(), Event::Closed(1));
    proc.game(60, GAME, 200);
    presence.step();
    discord.session(2);
    discord.kick();
    assert_eq!(discord.next(), Event::Closed(2));
    presence.step();
    discord.session(3);
    assert_eq!(presence.showing(), Some(GAME));
}

#[test]
fn the_scan_keeps_at_most_64_games() {
    let dir = TestDir::new();
    let proc = Proc::new(&dir);
    for pid in 100..200 {
        proc.game(pid, GAME, u64::from(pid));
    }
    assert_eq!(
        presence::running_games(&proc.0, my_uid()).len(),
        64
    );
}

#[test]
fn a_new_game_takes_a_new_session() {
    let dir = TestDir::new();
    let proc = Proc::new(&dir);
    let discord = FakeDiscord::start(dir.path(), 0, Mode::Ready);
    let (fetch, _lists) = fetch(LIST);
    let mut presence = Presence::new(config(&dir, &proc, fetch));
    proc.game(50, GAME, 100);
    settle(&mut presence);
    discord.session(0);

    proc.game(51, OTHER, 200);
    presence.step();
    discord.quiet();

    proc.exit(50);
    presence.step();
    let mut events: Vec<Event> = (0..3).map(|_| discord.next()).collect();
    let closed = events
        .iter()
        .position(|e| *e == Event::Closed(0))
        .expect("the first session closed");
    events.remove(closed);
    let [Event::Frame(1, 0, hello), Event::Frame(1, 1, activity)] = &events[..] else {
        panic!("no second session: {events:?}")
    };
    assert_eq!(hello["client_id"], OTHER_CLIENT);
    assert_eq!(
        activity["args"]["activity"]["timestamps"]["start"],
        start_ms(200)
    );
    assert_eq!(presence.showing(), Some(OTHER));
}

#[test]
fn a_restarted_game_takes_a_new_session() {
    let dir = TestDir::new();
    let proc = Proc::new(&dir);
    let discord = FakeDiscord::start(dir.path(), 0, Mode::Ready);
    let (fetch, _lists) = fetch(LIST);
    let mut presence = Presence::new(config(&dir, &proc, fetch));
    proc.game(50, GAME, 100);
    settle(&mut presence);
    discord.session(0);

    proc.exit(50);
    proc.game(50, GAME, 900);
    presence.step();
    let mut events: Vec<Event> = (0..3).map(|_| discord.next()).collect();
    events.retain(|e| *e != Event::Closed(0));
    let [Event::Frame(1, 0, _), Event::Frame(1, 1, activity)] = &events[..] else {
        panic!("no second session: {events:?}")
    };
    assert_eq!(
        activity["args"]["activity"]["timestamps"]["start"],
        start_ms(900)
    );
}

#[test]
fn the_oldest_known_game_wins() {
    let dir = TestDir::new();
    let proc = Proc::new(&dir);
    let discord = FakeDiscord::start(dir.path(), 0, Mode::Ready);
    let (fetch, _lists) = fetch(LIST);
    let mut presence = Presence::new(config(&dir, &proc, fetch));
    proc.game(49, 5, 10);
    proc.game(50, OTHER, 300);
    proc.game(51, GAME, 200);
    settle(&mut presence);
    let (hello, _) = discord.session(0);
    assert_eq!(hello["client_id"], CLIENT);
}

#[test]
fn discord_is_found_late_and_again_after_a_restart() {
    let dir = TestDir::new();
    let proc = Proc::new(&dir);
    let (fetch, _lists) = fetch(LIST);
    let mut presence = Presence::new(config(&dir, &proc, fetch));
    proc.game(50, GAME, 1);
    settle(&mut presence);
    assert_eq!(presence.showing(), None);

    let discord = FakeDiscord::start(dir.path(), 3, Mode::Ready);
    presence.step();
    discord.session(0);
    assert_eq!(presence.showing(), Some(GAME));

    discord.kick();
    assert_eq!(discord.next(), Event::Closed(0));
    presence.step();
    let (hello, _) = discord.session(1);
    assert_eq!(hello["client_id"], CLIENT);
    assert_eq!(presence.showing(), Some(GAME));
}

#[test]
fn a_refused_session_waits_for_the_retry() {
    let dir = TestDir::new();
    let proc = Proc::new(&dir);
    let discord = FakeDiscord::start(dir.path(), 0, Mode::Refuse);
    let (fetch, _lists) = fetch(LIST);
    let mut presence = Presence::new(config(&dir, &proc, fetch));
    proc.game(50, GAME, 1);
    settle(&mut presence);
    assert!(matches!(discord.next(), Event::Frame(0, 0, _)));
    assert_eq!(discord.next(), Event::Closed(0));
    for _ in 0..3 {
        presence.step();
    }
    discord.quiet();
    assert_eq!(presence.showing(), None);
}

#[test]
fn an_unknown_game_fetches_once_per_refetch_age() {
    let dir = TestDir::new();
    let proc = Proc::new(&dir);
    let discord = FakeDiscord::start(dir.path(), 0, Mode::Ready);
    let (fetch, lists) = fetch(LIST);
    let mut presence = Presence::new(config(&dir, &proc, fetch));
    proc.game(50, 5, 1);
    for _ in 0..5 {
        settle(&mut presence);
    }
    assert_eq!(calls(&lists), 1);
    discord.quiet();

    let (fetch, lists) = self::fetch(LIST);
    let mut stale = Presence::new(Config { refetch: Duration::ZERO, ..config(&dir, &proc, fetch) });
    stale.step();
    wait_fetch(&stale);
    assert_eq!(
        calls(&lists),
        1,
        "a list older than the refetch age is fetched again"
    );
    discord.quiet();
}

#[test]
fn a_failed_fetch_waits_and_the_cache_carries_on() {
    let dir = TestDir::new();
    let proc = Proc::new(&dir);
    let discord = FakeDiscord::start(dir.path(), 0, Mode::Ready);
    proc.game(50, GAME, 1);

    let (offline, lists) = fetch("");
    let mut presence = Presence::new(config(&dir, &proc, Arc::clone(&offline)));
    for _ in 0..3 {
        settle(&mut presence);
    }
    assert_eq!(calls(&lists), 1);
    assert_eq!(presence.showing(), None);
    discord.quiet();

    let (online, _) = fetch(LIST);
    settle(&mut Presence::new(config(&dir, &proc, online)));
    discord.session(0);
    assert_eq!(discord.next(), Event::Closed(0));

    let mut cached = Presence::new(config(&dir, &proc, offline));
    cached.step();
    discord.session(1);
    assert_eq!(cached.showing(), Some(GAME));
    assert_eq!(calls(&lists), 1);
}
