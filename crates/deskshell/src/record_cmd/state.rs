//! The running window recording, in a file that the bar follows.

use std::fs;
use std::io;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rustix::event::Timespec;
use rustix::fs::inotify::{self, CreateFlags, WatchFlags};
use rustix::process::{Pid, PidfdFlags, pidfd_open};
use rustix::time::{ClockId, clock_gettime};
use tokio::io::Interest;
use tokio::io::unix::AsyncFd;
use tokio::sync::watch;

use super::handoff::Proc;
use super::{COMM, procfs, write_private};

const STATE: &str = "state";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Running {
    pub recorder: Proc,
    pub began: Instant,
}

/// Dropping it removes the file.
#[derive(Debug)]
pub struct Published(PathBuf);

pub fn publish(dir: &Path, recorder: Proc) -> io::Result<Published> {
    let path = dir.join(STATE);
    write_private(
        &path,
        &format!(
            "{} {}\n{}\n",
            recorder.pid,
            recorder.start,
            monotonic().as_millis()
        ),
    )?;
    Ok(Published(path))
}

impl Drop for Published {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// Follows the file and the recorder it names, so a recorder that outlives `record` still counts
/// and one that is gone never does. Needs a tokio runtime.
pub fn follow(dir: PathBuf) -> io::Result<watch::Receiver<Option<Running>>> {
    let inotify = inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK)?;
    inotify::add_watch(
        &inotify,
        &dir,
        WatchFlags::CLOSE_WRITE | WatchFlags::DELETE | WatchFlags::ONLYDIR,
    )?;
    let changes = readable(inotify)?;
    let (sender, receiver) = watch::channel(None);
    tokio::spawn(async move {
        loop {
            let found = read(&dir);
            let running = found
                .as_ref()
                .map(|(running, _)| *running);
            sender.send_if_modified(|current: &mut Option<Running>| {
                let differs =
                    current.map(|current| current.recorder) != running.map(|next| next.recorder);
                if differs {
                    *current = running;
                }
                differs
            });
            tokio::select! {
                result = changed(&changes) => if result.is_err() {
                    return;
                },
                () = exited(found.as_ref().map(|(_, pidfd)| pidfd)) => {}
                () = sender.closed() => return,
            }
        }
    });
    Ok(receiver)
}

fn readable(fd: OwnedFd) -> io::Result<AsyncFd<OwnedFd>> {
    // SAFETY: `OwnedFd` keeps its descriptor open until it drops, and returns the same one from
    // every `as_raw_fd` call.
    Ok(unsafe { AsyncFd::register_with_interest(fd, Interest::READABLE) }?)
}

// The pidfd is opened before the check, so it cannot belong to a later process.
fn read(dir: &Path) -> Option<(Running, AsyncFd<OwnedFd>)> {
    let text = fs::read_to_string(dir.join(STATE)).ok()?;
    let (recorder, began) = text.split_once('\n')?;
    let recorder = Proc::parse(recorder)?;
    let began = Duration::from_millis(began.trim().parse().ok()?);
    let pid = Pid::from_raw(i32::try_from(recorder.pid).ok()?)?;
    let pidfd = readable(pidfd_open(pid, PidfdFlags::NONBLOCK).ok()?).ok()?;
    let genuine = procfs::read(recorder.pid, Path::new("/proc"))
        .is_some_and(|info| info.alive && info.start == recorder.start && info.comm == COMM);
    let began = Instant::now().checked_sub(monotonic().saturating_sub(began))?;
    genuine.then_some((Running { recorder, began }, pidfd))
}

async fn changed(changes: &AsyncFd<OwnedFd>) -> io::Result<()> {
    let mut buffer = [0; 4096];
    loop {
        let mut guard = changes.readable().await?;
        let read = guard.try_io(|fd| rustix::io::read(fd, &mut buffer).map_err(io::Error::from));
        if let Ok(read) = read {
            return read.map(drop);
        }
    }
}

async fn exited(pidfd: Option<&AsyncFd<OwnedFd>>) {
    match pidfd {
        Some(pidfd) => {
            let _ = pidfd.readable().await;
        }
        None => std::future::pending().await,
    }
}

fn monotonic() -> Duration {
    let Timespec { tv_sec, tv_nsec } = clock_gettime(ClockId::Monotonic);
    Duration::new(
        tv_sec.unsigned_abs(),
        tv_nsec.unsigned_abs() as u32,
    )
}
