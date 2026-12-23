//! The game boost: performance while a Steam game runs, and the earlier mode after it.

use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rustix::fs::{Mode, OFlags, RawDir};

use crate::model::PowerMode;

pub const INTERVAL: Duration = Duration::from_secs(2);

/// A process with a huge `cmdline` or `environ` cannot make a scan allocate without bound.
pub const READ_LIMIT: usize = 128 * 1024;

/// `comm` holds at most 16 bytes.
const COMM_LIMIT: usize = 64;

const STAT_LIMIT: usize = 4096;

/// A deeper chain of parents is no game's.
const ANCESTORS: usize = 64;

#[derive(Debug)]
pub struct Scanner {
    proc_root: PathBuf,
    uid: u32,
    path: PathBuf,
    dents: Vec<u8>,
    buf: Vec<u8>,
}

impl Scanner {
    pub fn new(proc_root: &Path) -> Self {
        Self {
            proc_root: proc_root.to_owned(),
            uid: rustix::process::getuid().as_raw(),
            path: PathBuf::new(),
            dents: Vec::with_capacity(16 * 1024),
            buf: Vec::with_capacity(4096),
        }
    }

    /// The desktop user, whose games do not count as another user's.
    pub fn desktop_user(self, uid: u32) -> Self {
        Self { uid, ..self }
    }

    pub fn game_running(&mut self) -> bool {
        self.scan()
            .is_ok_and(|games| games.boost)
    }

    /// Fails only when the process list itself cannot be read. A process that cannot be read is
    /// no game.
    pub fn scan(&mut self) -> io::Result<Games> {
        let Self { proc_root, uid, path, dents, buf } = self;
        let mut games = Games::default();
        let dir = rustix::fs::open(
            proc_root.as_path(),
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        let mut entries = RawDir::new(&dir, dents.spare_capacity_mut());
        while let Some(entry) = entries.next() {
            let entry = entry?;
            let pid = entry.file_name().to_bytes();
            if pid.is_empty() || !pid.iter().all(u8::is_ascii_digit) {
                continue;
            }
            let Some(boost) = game(proc_root, OsStr::from_bytes(pid), path, buf) else {
                continue;
            };
            games.any = true;
            games.boost |= boost;
            path.pop();
            games.other_user |= fs::metadata(&path).is_ok_and(|meta| meta.uid() != *uid);
            if games.boost && games.other_user {
                break;
            }
        }
        Ok(games)
    }

    /// Whether `pid` or one of its ancestors is a game's `reaper`. `None` when a read fails.
    pub fn in_game(&mut self, pid: u32) -> Option<bool> {
        let Self { proc_root, path, buf, .. } = self;
        let mut pid = pid;
        for _ in 0..ANCESTORS {
            if pid <= 1 {
                return Some(false);
            }
            process_path(path, proc_root, pid);
            path.push("stat");
            read_into(path, buf, STAT_LIMIT)?;
            let (reaper, parent) = stat(buf)?;
            if reaper {
                path.set_file_name("cmdline");
                read_into(path, buf, READ_LIMIT)?;
                if steam_launch(buf) {
                    return Some(true);
                }
            }
            pid = parent;
        }
        None
    }

    pub fn owner(&mut self, pid: u32) -> Option<u32> {
        process_path(&mut self.path, &self.proc_root, pid);
        fs::metadata(&self.path)
            .ok()
            .map(|meta| meta.uid())
    }

    /// The process's name, which the kernel cuts to 15 bytes.
    pub fn comm(&mut self, pid: u32) -> Option<&[u8]> {
        process_path(&mut self.path, &self.proc_root, pid);
        self.path.push("comm");
        read_into(&self.path, &mut self.buf, COMM_LIMIT)?;
        Some(self.buf.trim_suffix(b"\n"))
    }
}

fn process_path(path: &mut PathBuf, proc_root: &Path, pid: u32) {
    let mut digits = [0; 10];
    let mut rest = &mut digits[..];
    let _ = write!(rest, "{pid}");
    let len = 10 - rest.len();
    path.as_mut_os_string().clear();
    path.push(proc_root);
    path.push(OsStr::from_bytes(&digits[..len]));
}

/// What one scan found.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Games {
    /// A Steam game runs, opted out of the boost or not.
    pub any: bool,
    /// One of them takes the boost.
    pub boost: bool,
    /// One of them belongs to another user than the desktop's.
    pub other_user: bool,
}

/// `None` for no game, else whether the game takes the boost.
fn game(proc_root: &Path, pid: &OsStr, path: &mut PathBuf, buf: &mut Vec<u8>) -> Option<bool> {
    path.as_mut_os_string().clear();
    path.push(proc_root);
    path.push(pid);
    path.push("comm");
    if read_into(path, buf, COMM_LIMIT).is_none() || buf.trim_suffix(b"\n") != b"reaper" {
        return None;
    }
    // A cut `cmdline` without the match is no game.
    path.set_file_name("cmdline");
    if read_into(path, buf, READ_LIMIT).is_none() || !steam_launch(buf) {
        return None;
    }
    // Another user's `environ` is closed to us, so the game takes the boost. A cut `environ`
    // without the opt-out may hold it past the cut, so that game gets none.
    path.set_file_name("environ");
    Some(match try_read_into(path, buf, READ_LIMIT) {
        Ok(Contents::Whole) => !opted_out(buf),
        Ok(Contents::Cut) => false,
        Err(e) => e.kind() == io::ErrorKind::PermissionDenied,
    })
}

/// Whether the process is a `reaper`, and its parent, from `/proc/<pid>/stat`.
fn stat(line: &[u8]) -> Option<(bool, u32)> {
    let open = line
        .iter()
        .position(|&byte| byte == b'(')?;
    let close = line
        .iter()
        .rposition(|&byte| byte == b')')?;
    let comm = line.get(open + 1..close)?;
    let mut fields = line[close + 1..]
        .split(u8::is_ascii_whitespace)
        .filter(|field| !field.is_empty());
    let parent = std::str::from_utf8(fields.nth(1)?)
        .ok()?
        .parse()
        .ok()?;
    Some((comm == b"reaper", parent))
}

enum Contents {
    Whole,
    Cut,
}

fn read_into(path: &Path, buf: &mut Vec<u8>, limit: usize) -> Option<Contents> {
    try_read_into(path, buf, limit).ok()
}

fn try_read_into(path: &Path, buf: &mut Vec<u8>, limit: usize) -> io::Result<Contents> {
    buf.clear();
    let mut file = File::open(path)?.take(limit as u64 + 1);
    file.read_to_end(buf)?;
    if buf.len() > limit {
        buf.truncate(limit);
        Ok(Contents::Cut)
    } else {
        Ok(Contents::Whole)
    }
}

fn steam_launch(cmdline: &[u8]) -> bool {
    let mut after_launch = false;
    for arg in cmdline.split(|&byte| byte == 0) {
        if after_launch && arg.starts_with(b"AppId=") {
            return true;
        }
        after_launch = arg == b"SteamLaunch";
    }
    false
}

fn opted_out(environ: &[u8]) -> bool {
    environ
        .split(|&byte| byte == 0)
        .any(|entry| entry == b"GAME_CPU_BOOST=0")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Idle,
    Boosted { before: Option<PowerMode> },
    Ended,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Boost {
    phase: Phase,
}

impl Boost {
    pub fn start(
        game: bool,
        live: Option<PowerMode>,
        saved: Option<PowerMode>,
    ) -> (Self, Option<PowerMode>) {
        let phase = match (game, live) {
            (true, Some(PowerMode::Performance)) => Phase::Boosted { before: saved },
            (true, _) => Phase::Ended,
            (false, _) => {
                let restore = saved.filter(|&saved| live != Some(saved));
                return (Self { phase: Phase::Idle }, restore);
            }
        };
        (Self { phase }, None)
    }

    pub fn scan(
        &mut self,
        game: bool,
        live: impl FnOnce() -> Option<PowerMode>,
    ) -> Option<PowerMode> {
        match (self.phase, game) {
            (Phase::Idle, true) => {
                let live = live();
                self.phase = Phase::Boosted { before: live };
                performance_unless(live)
            }
            (Phase::Boosted { before }, false) => {
                self.phase = Phase::Idle;
                let before = before
                    .filter(|before| matches!(before, PowerMode::Eco | PowerMode::Balanced))?;
                (live() == Some(PowerMode::Performance)).then_some(before)
            }
            (Phase::Ended, false) => {
                self.phase = Phase::Idle;
                None
            }
            _ => None,
        }
    }

    pub fn pick(&mut self) {
        if self.phase != Phase::Idle {
            self.phase = Phase::Ended;
        }
    }

    /// `None` when the pick's scan failed. A game may run then, so no boost until a scan finds
    /// none.
    pub fn picked_during(&mut self, game: Option<bool>) {
        if game != Some(false) && self.phase == Phase::Idle {
            self.phase = Phase::Ended;
        }
    }

    pub fn boosted(&self) -> bool {
        matches!(self.phase, Phase::Boosted { .. })
    }

    pub fn game(&self) -> bool {
        self.phase != Phase::Idle
    }
}

fn performance_unless(live: Option<PowerMode>) -> Option<PowerMode> {
    (live != Some(PowerMode::Performance)).then_some(PowerMode::Performance)
}
