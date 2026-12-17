//! The second user's running Steam game as the desktop user's Discord activity.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use serde::Deserialize;
use serde::de::IgnoredAny;
use serde_json::{Value, json};
use tracing::{debug, info, warn};

use crate::Result;

pub const POLL: Duration = Duration::from_secs(2);
pub const PROC: &str = "/proc";
pub const DETECTABLE: &str = "https://discord.com/api/v9/applications/detectable";
pub const RETRY: Duration = Duration::from_mins(1);
pub const REFETCH: Duration = Duration::from_hours(24);

const IO_TIMEOUT: Duration = Duration::from_secs(5);
const FETCH_TIMEOUT: Duration = Duration::from_secs(60);
const SOCKETS: u32 = 10;
const CMDLINE_CAP: u64 = 4096;
const STAT_CAP: u64 = 4096;
const FRAME_CAP: u32 = 64 * 1024;
const LIST_CAP: u64 = 64 << 20;
const CACHE_CAP: u64 = 16 << 20;
const REPLY_FRAMES: usize = 8;

const HANDSHAKE: u32 = 0;
const FRAME: u32 = 1;
const CLOSE: u32 = 2;
const PING: u32 = 3;
const PONG: u32 = 4;

pub type Map = HashMap<u32, u64>;
pub type Fetch = Arc<dyn Fn() -> Result<Vec<u8>> + Send + Sync>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Game {
    pub pid: u32,
    pub app_id: u32,
    pub start_ms: u64,
}

/// Only the AppId and the start time are read from the second user.
pub fn running_games(proc: &Path, uid: u32) -> Vec<Game> {
    let Ok(entries) = fs::read_dir(proc) else { return Vec::new() };
    let mut found: Vec<(u64, u32, u32)> = entries
        .flatten()
        .filter_map(|e| {
            let pid: u32 = e.file_name().to_str()?.parse().ok()?;
            if !e
                .metadata()
                .is_ok_and(|m| m.uid() == uid)
            {
                return None;
            }
            let stat = read_capped(&e.path().join("stat"), STAT_CAP).ok()?;
            let ticks = reaper_start(&stat)?;
            let cmdline = read_capped(&e.path().join("cmdline"), CMDLINE_CAP).ok()?;
            Some((ticks, pid, steam_app_id(&cmdline)?))
        })
        .collect();
    if found.is_empty() {
        return Vec::new();
    }
    found.sort_unstable();
    let Some(boot) = boot_time(proc) else { return Vec::new() };
    let hz = rustix::param::clock_ticks_per_second().max(1);
    found
        .into_iter()
        .map(|(ticks, pid, app_id)| Game {
            pid,
            app_id,
            start_ms: boot
                .saturating_mul(1000)
                .saturating_add(ticks.saturating_mul(1000) / hz),
        })
        .collect()
}

fn read_capped(path: &Path, cap: u64) -> io::Result<Vec<u8>> {
    let mut buf = Vec::new();
    File::open(path)?
        .take(cap)
        .read_to_end(&mut buf)?;
    Ok(buf)
}

/// The start time in clock ticks, when the process is named `reaper`. The name sits between
/// the first `(` and the last `)`, and the second user chooses it.
pub fn reaper_start(stat: &[u8]) -> Option<u64> {
    let stat = std::str::from_utf8(stat).ok()?;
    let open = stat.find('(')?;
    let close = stat.rfind(')')?;
    if stat.get(open + 1..close)? != "reaper" {
        return None;
    }
    stat[close + 1..]
        .split_ascii_whitespace()
        .nth(19)?
        .parse()
        .ok()
}

pub fn steam_app_id(cmdline: &[u8]) -> Option<u32> {
    let mut args = cmdline.split(|&b| b == 0).skip(1);
    if args.next()? != b"SteamLaunch" {
        return None;
    }
    let digits = args
        .take_while(|&a| a != b"--")
        .find_map(|a| a.strip_prefix(b"AppId="))?;
    if digits.is_empty() || digits.len() > 10 || !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(digits)
        .ok()?
        .parse()
        .ok()
}

fn boot_time(proc: &Path) -> Option<u64> {
    let stat = fs::read_to_string(proc.join("stat")).ok()?;
    stat.lines()
        .find_map(|l| l.strip_prefix("btime "))?
        .trim()
        .parse()
        .ok()
}

pub fn parse_detectable(json: &[u8]) -> Result<Map> {
    #[derive(Deserialize)]
    struct App {
        id: Option<String>,
        third_party_skus: Option<Vec<Sku>>,
    }
    #[derive(Deserialize)]
    struct Sku {
        distributor: Option<String>,
        id: Option<String>,
    }
    /// An entry of another shape is skipped, not the whole list.
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Entry {
        App(App),
        Other(IgnoredAny),
    }

    let entries: Vec<Entry> = serde_json::from_slice(json)?;
    let mut map = Map::new();
    for entry in entries {
        let Entry::App(app) = entry else { continue };
        let Some(client) = app
            .id
            .and_then(|id| id.trim().parse::<u64>().ok())
        else {
            continue;
        };
        for sku in app
            .third_party_skus
            .into_iter()
            .flatten()
        {
            if sku.distributor.as_deref() == Some("steam")
                && let Some(app_id) = sku
                    .id
                    .as_deref()
                    .map(str::trim)
                    .filter(|id| id.bytes().all(|b| b.is_ascii_digit()))
                    .and_then(|id| id.parse::<u32>().ok())
            {
                map.entry(app_id).or_insert(client);
            }
        }
    }
    if map.is_empty() {
        return Err("Discord's list has no Steam games".into());
    }
    Ok(map)
}

pub fn fetch_detectable() -> Result<Vec<u8>> {
    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(FETCH_TIMEOUT))
        .build()
        .new_agent();
    let body = agent
        .get(DETECTABLE)
        .call()?
        .into_body()
        .into_with_config()
        .limit(LIST_CAP)
        .read_to_vec()?;
    Ok(body)
}

pub fn load_cache(path: &Path) -> Result<(Map, SystemTime)> {
    let file = File::open(path)?;
    let modified = file.metadata()?.modified()?;
    let mut text = String::new();
    file.take(CACHE_CAP)
        .read_to_string(&mut text)?;
    let map: Map = text
        .lines()
        .filter_map(|l| {
            let (app, client) = l.split_once(' ')?;
            Some((app.parse().ok()?, client.parse().ok()?))
        })
        .collect();
    if map.is_empty() {
        return Err(format!("{} holds no games", path.display()).into());
    }
    Ok((map, modified))
}

pub fn store_cache(path: &Path, map: &Map) -> Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut text = String::with_capacity(map.len() * 32);
    for (app, client) in map {
        let _ = writeln!(text, "{app} {client}");
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    fs::write(&tmp, text)?;
    fs::rename(&tmp, path)?;
    Ok(())
}

pub fn write_frame(w: &mut impl Write, op: u32, body: &[u8]) -> io::Result<()> {
    let len = u32::try_from(body.len()).map_err(|_| io::Error::other("frame too long"))?;
    let mut frame = Vec::with_capacity(8 + body.len());
    frame.extend_from_slice(&op.to_le_bytes());
    frame.extend_from_slice(&len.to_le_bytes());
    frame.extend_from_slice(body);
    w.write_all(&frame)
}

pub fn read_frame(r: &mut impl Read) -> io::Result<(u32, Vec<u8>)> {
    let mut head = [0; 8];
    r.read_exact(&mut head)?;
    let (op, len) = frame_head(&head)?;
    let mut body = vec![0; len as usize];
    r.read_exact(&mut body)?;
    Ok((op, body))
}

fn frame_head(head: &[u8]) -> io::Result<(u32, u32)> {
    let op = u32::from_le_bytes(head[..4].try_into().expect("4 bytes"));
    let len = u32::from_le_bytes(head[4..8].try_into().expect("4 bytes"));
    if len > FRAME_CAP {
        return Err(io::Error::other(format!(
            "a {len} byte frame from Discord"
        )));
    }
    Ok((op, len))
}

#[derive(Debug)]
enum OpenError {
    Absent(io::Error),
    Refused(String),
}

struct Session {
    stream: UnixStream,
    game: Game,
    buf: Vec<u8>,
}

impl Session {
    fn alive(&mut self) -> bool {
        let mut chunk = [0; 4096];
        loop {
            match self.stream.read(&mut chunk) {
                Ok(0) => return false,
                Ok(n) => self.buf.extend_from_slice(&chunk[..n]),
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(_) => return false,
            }
            if self.buf.len() > 8 + FRAME_CAP as usize {
                return false;
            }
        }
        while self.buf.len() >= 8 {
            let Ok((op, len)) = frame_head(&self.buf) else { return false };
            let end = 8 + len as usize;
            if self.buf.len() < end {
                break;
            }
            let body: Vec<u8> = self.buf.drain(..end).skip(8).collect();
            match op {
                CLOSE => return false,
                PING if write_frame(&mut self.stream, PONG, &body).is_err() => return false,
                _ => {}
            }
        }
        true
    }
}

fn connect(dir: &Path) -> io::Result<UnixStream> {
    let mut last = io::Error::from(ErrorKind::NotFound);
    for n in 0..SOCKETS {
        match UnixStream::connect(dir.join(format!("discord-ipc-{n}"))) {
            Ok(s) => return Ok(s),
            Err(e) => last = e,
        }
    }
    Err(last)
}

fn reply(stream: &mut UnixStream) -> std::result::Result<Value, String> {
    let (op, body) = read_frame(stream).map_err(|e| format!("no reply from Discord: {e}"))?;
    let value: Value =
        serde_json::from_slice(&body).map_err(|e| format!("a reply that is not JSON: {e}"))?;
    if op == CLOSE {
        return Err(format!(
            "Discord closed the session: {}",
            value["message"]
        ));
    }
    Ok(value)
}

fn open(
    dir: &Path,
    client: u64,
    game: Game,
    nonce: &str,
) -> std::result::Result<(UnixStream, String), OpenError> {
    let refused = OpenError::Refused;
    let mut stream = connect(dir).map_err(OpenError::Absent)?;
    stream
        .set_read_timeout(Some(IO_TIMEOUT))
        .and_then(|()| stream.set_write_timeout(Some(IO_TIMEOUT)))
        .map_err(|e| refused(e.to_string()))?;
    let hello = json!({ "v": 1, "client_id": client.to_string() });
    write_frame(
        &mut stream,
        HANDSHAKE,
        hello.to_string().as_bytes(),
    )
    .map_err(|e| refused(format!("handshake: {e}")))?;
    let ready = reply(&mut stream).map_err(refused)?;
    if ready["evt"] != "READY" {
        return Err(refused(format!("no READY but {}", ready["evt"])));
    }
    let activity = json!({
        "cmd": "SET_ACTIVITY",
        "nonce": nonce,
        "args": {
            "pid": std::process::id(),
            "activity": { "timestamps": { "start": game.start_ms } },
        },
    });
    write_frame(
        &mut stream,
        FRAME,
        activity.to_string().as_bytes(),
    )
    .map_err(|e| refused(format!("SET_ACTIVITY: {e}")))?;
    for _ in 0..REPLY_FRAMES {
        let answer = reply(&mut stream).map_err(refused)?;
        if answer["nonce"] != nonce {
            continue;
        }
        if answer["evt"] == "ERROR" {
            return Err(refused(format!(
                "SET_ACTIVITY: {}",
                answer["data"]["message"]
            )));
        }
        let name = answer["data"]["name"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        stream
            .set_nonblocking(true)
            .map_err(|e| refused(e.to_string()))?;
        return Ok((stream, name));
    }
    Err(refused("no answer to SET_ACTIVITY".into()))
}

pub struct Config {
    pub uid: u32,
    pub proc: PathBuf,
    pub ipc_dir: PathBuf,
    pub cache: PathBuf,
    pub fetch: Fetch,
    pub retry: Duration,
    pub refetch: Duration,
}

/// Desktop side. From the second user it reads only the AppId and the start time of `reaper`.
pub struct Presence {
    config: Config,
    map: Option<(Map, SystemTime)>,
    fetching: Option<JoinHandle<Result<Map>>>,
    fetch_failed: Option<Instant>,
    session: Option<Session>,
    retry_at: Option<Instant>,
    nonce: u64,
    warned: Option<String>,
}

impl Presence {
    pub fn new(config: Config) -> Self {
        Self {
            config,
            map: None,
            fetching: None,
            fetch_failed: None,
            session: None,
            retry_at: None,
            nonce: 0,
            warned: None,
        }
    }

    pub fn showing(&self) -> Option<u32> {
        self.session
            .as_ref()
            .map(|s| s.game.app_id)
    }

    pub fn fetching(&self) -> bool {
        self.fetching
            .as_ref()
            .is_some_and(|f| !f.is_finished())
    }

    pub fn step(&mut self) {
        self.collect_fetch();
        let games = running_games(&self.config.proc, self.config.uid);
        if games.is_empty() {
            self.close("the game exited");
            return;
        }
        if self.map.is_none() && self.fetching.is_none() {
            match load_cache(&self.config.cache) {
                Ok(loaded) => self.map = Some(loaded),
                Err(e) => debug!("no cached game list: {e}"),
            }
        }
        let wanted = self.map.as_ref().and_then(|(map, _)| {
            games
                .iter()
                .find_map(|g| map.get(&g.app_id).map(|&c| (*g, c)))
        });
        if wanted.is_none() && self.may_fetch() {
            self.start_fetch(&games);
        }
        let Some((game, client)) = wanted else {
            self.close("no game Discord knows is running");
            return;
        };
        if let Some(session) = self.session.as_mut()
            && (session.game.pid, session.game.app_id) == (game.pid, game.app_id)
        {
            if session.alive() {
                return;
            }
            self.close("Discord dropped the session");
        }
        self.close("the game changed");
        if self
            .retry_at
            .is_some_and(|at| Instant::now() < at)
        {
            return;
        }
        self.nonce += 1;
        match open(
            &self.config.ipc_dir,
            client,
            game,
            &self.nonce.to_string(),
        ) {
            Ok((stream, name)) => {
                info!(
                    "Discord shows {name:?} for Steam app {}",
                    game.app_id
                );
                self.session = Some(Session { stream, game, buf: Vec::new() });
                self.retry_at = None;
                self.warned = None;
            }
            Err(OpenError::Absent(e)) => self.warn_once(format!("Discord is not running: {e}")),
            Err(OpenError::Refused(e)) => {
                self.retry_at = Some(Instant::now() + self.config.retry);
                self.warn_once(e);
            }
        }
    }

    fn close(&mut self, why: &str) {
        if let Some(session) = self.session.take() {
            info!(
                "cleared the Discord activity for Steam app {}: {why}",
                session.game.app_id
            );
        }
    }

    fn warn_once(&mut self, msg: String) {
        if self.warned.as_ref() != Some(&msg) {
            warn!("{msg}");
            self.warned = Some(msg);
        }
    }

    fn may_fetch(&self) -> bool {
        if self.fetching.is_some()
            || self
                .fetch_failed
                .is_some_and(|at| at.elapsed() < self.config.retry)
        {
            return false;
        }
        self.map
            .as_ref()
            .is_none_or(|(_, at)| at.elapsed().unwrap_or_default() >= self.config.refetch)
    }

    fn start_fetch(&mut self, games: &[Game]) {
        info!(
            "fetching Discord's game list for Steam app {}",
            games[0].app_id
        );
        let fetch = Arc::clone(&self.config.fetch);
        let cache = self.config.cache.clone();
        self.fetching = Some(thread::spawn(move || {
            let map = parse_detectable(&fetch()?)?;
            if let Err(e) = store_cache(&cache, &map) {
                warn!("caching the game list failed: {e}");
            }
            Ok(map)
        }));
    }

    fn collect_fetch(&mut self) {
        if !self
            .fetching
            .as_ref()
            .is_some_and(JoinHandle::is_finished)
        {
            return;
        }
        let result = self
            .fetching
            .take()
            .expect("checked above")
            .join()
            .unwrap_or_else(|_| Err("the fetch panicked".into()));
        match result {
            Ok(map) => {
                info!(
                    "Discord's game list has {} Steam games",
                    map.len()
                );
                self.map = Some((map, SystemTime::now()));
                self.fetch_failed = None;
            }
            Err(e) => {
                warn!("fetching Discord's game list failed: {e}");
                self.fetch_failed = Some(Instant::now());
            }
        }
    }
}

pub fn serve(config: Config, poll: Duration) -> ! {
    let mut presence = Presence::new(config);
    loop {
        presence.step();
        thread::sleep(poll);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_dir::TempDir;

    fn stat(comm: &str, start: u64) -> Vec<u8> {
        let mut fields = vec!["S".to_owned()];
        fields.extend((4..22).map(|n| n.to_string()));
        fields.push(start.to_string());
        fields.extend((23..53).map(|n| n.to_string()));
        format!("4242 ({comm}) {}\n", fields.join(" ")).into_bytes()
    }

    #[test]
    fn the_start_comes_from_a_reaper_only() {
        assert_eq!(reaper_start(&stat("reaper", 98765)), Some(98765));
        assert_eq!(reaper_start(&stat("steam", 98765)), None);
        assert_eq!(reaper_start(&stat("reaper) (x", 98765)), None);
        assert_eq!(reaper_start(&stat("a) S 1 (reaper", 98765)), None);
        assert_eq!(reaper_start(b"4242 (reaper) S 1 2"), None);
        assert_eq!(reaper_start(b"4242 reaper"), None);
    }

    #[test]
    fn only_the_app_id_digits_are_taken() {
        let id = |s: &str| steam_app_id(s.replace(' ', "\0").as_bytes());
        assert_eq!(
            id("/x/reaper SteamLaunch AppId=4242 -- /x/game"),
            Some(4242)
        );
        assert_eq!(
            id("reaper SteamLaunch Other=1 AppId=7 -- g"),
            Some(7)
        );
        assert_eq!(id("reaper SteamLaunch -- AppId=4242"), None);
        assert_eq!(id("reaper Other AppId=4242 -- g"), None);
        assert_eq!(id("reaper SteamLaunch AppId= -- g"), None);
        assert_eq!(id("reaper SteamLaunch AppId=42x -- g"), None);
        assert_eq!(id("reaper SteamLaunch AppId=-42 -- g"), None);
        assert_eq!(
            id("reaper SteamLaunch AppId=99999999999 -- g"),
            None
        );
        assert_eq!(id("reaper"), None);
        assert_eq!(id(""), None);
    }

    #[test]
    fn the_list_keeps_steam_ids_and_skips_odd_entries() {
        let json = br#"[
            {"id": "100000000000000001", "name": "Game A", "third_party_skus": [
                {"distributor": "epic", "id": "ABC"},
                {"distributor": "steam", "id": "4242\t"}]},
            {"id": "100000000000000002", "third_party_skus": null},
            {"id": "100000000000000003", "third_party_skus": [{"distributor": "steam", "id": "$6.99"}]},
            {"id": 5, "third_party_skus": [{"distributor": "steam", "id": "5"}]},
            {"id": "100000000000000004", "third_party_skus": [{"distributor": "steam", "id": 6}]},
            "not an app",
            {"id": "100000000000000005", "third_party_skus": [{"distributor": "steam", "id": " 7 "}]},
            {"id": "100000000000000006", "third_party_skus": [{"distributor": "steam", "id": "7"}]}
        ]"#;
        let map = parse_detectable(json).unwrap();
        assert_eq!(
            map,
            Map::from([(4242, 100000000000000001), (7, 100000000000000005)])
        );
        assert!(parse_detectable(b"[]").is_err());
        assert!(parse_detectable(b"{}").is_err());
    }

    #[test]
    fn the_cache_round_trips() {
        let dir = TempDir::new("presence-cache");
        let path = dir.path().join("sub/list");
        let map = Map::from([(4242, 100000000000000001), (7, 9)]);
        store_cache(&path, &map).unwrap();
        assert_eq!(load_cache(&path).unwrap().0, map);
        fs::write(&path, "garbage\n").unwrap();
        assert!(load_cache(&path).is_err());
        assert!(load_cache(&dir.path().join("missing")).is_err());
    }

    #[test]
    fn frames_carry_a_little_endian_header() {
        let mut out = Vec::new();
        write_frame(&mut out, FRAME, b"{}").unwrap();
        assert_eq!(out, b"\x01\0\0\0\x02\0\0\0{}");
        assert_eq!(
            read_frame(&mut out.as_slice()).unwrap(),
            (FRAME, b"{}".to_vec())
        );
        let huge = [1, 0, 0, 0, 0, 0, 1, 0];
        assert!(read_frame(&mut huge.as_slice()).is_err());
    }
}
