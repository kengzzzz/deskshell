//! The keepalive helper process: the GPU loop, paused, resumed and stopped by its parent.

use std::ffi::c_int;
use std::io;
use std::os::fd::AsFd;
use std::process::ExitCode;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use rustix::fs::FileType;
use rustix::process::{Resource, Rlimit};
use tokio::io::AsyncReadExt;
use tokio::net::unix::pipe;
use tokio::signal::unix::{Signal, SignalKind, signal};
use tokio::time::MissedTickBehavior;
use tracing::{info, warn};

use super::gpu::{Control, Error, Gpu, SLOTS, Tally, millis};
use super::{PAUSE, RESUME};

// Above the shell's own exit codes, 1 and 2.
/// The device failed after it started, or the loop stalled.
pub const EXIT_FAILED: u8 = 10;
/// The parent waits for the next game.
pub const EXIT_NO_GPU: u8 = 11;
/// The device cannot start, or its setup hangs.
pub const EXIT_INIT: u8 = 12;

/// The NVIDIA driver opens a file per fence. 64 more cover the device and stdio.
const OPEN_FILES: u64 = SLOTS as u64 + 64;

pub const WATCH_EVERY: Duration = Duration::from_secs(1);
/// Checks without a loop iteration before the helper gives up, about 5 s.
const STALL_CHECKS: u32 = 5;
/// Checks before the first loop iteration, 10 s since the first check comes at once.
const START_CHECKS: u32 = 11;

unsafe extern "C" {
    /// Skips the exit handlers, which could wait on the driver call the loop is stuck in.
    safe fn _exit(status: c_int) -> !;
}

pub fn run(paused: bool) -> ExitCode {
    let _ = rustix::thread::set_name(c"gpu-keepalive");
    let control = Arc::new(Control::new(paused));
    if let Err(err) = raise_open_files().and_then(|()| listen(Arc::clone(&control))) {
        warn!(%err, "the GPU keepalive cannot start");
        return ExitCode::from(EXIT_INIT);
    }
    let mut gpu = match Gpu::new() {
        Ok(gpu) => gpu,
        Err(Error::NoGpu) => {
            info!("no NVIDIA GPU, the GPU keepalive stays off for this game");
            return ExitCode::from(EXIT_NO_GPU);
        }
        Err(err) => {
            warn!(%err, "the GPU keepalive cannot start");
            return ExitCode::from(EXIT_INIT);
        }
    };
    info!(
        gpu = gpu.name(),
        paused, "the GPU keepalive runs, a 4-byte fill every 5 ms"
    );
    let started = Instant::now();
    let mut tally = Tally::default();
    let result = gpu.run(&control, &mut tally);
    if let Err(err) = &result {
        warn!(%err, "the GPU keepalive failed");
    }
    info!(
        run = %millis(started.elapsed()),
        paused = %millis(tally.paused),
        jobs = tally.jobs,
        late = tally.late,
        holds = tally.holds,
        longest = %millis(tally.longest),
        away = %millis(tally.away),
        in_flight = gpu.in_flight(),
        "the GPU keepalive stopped"
    );
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::from(EXIT_FAILED),
    }
}

fn raise_open_files() -> io::Result<()> {
    let limit = rustix::process::getrlimit(Resource::Nofile);
    if limit
        .current
        .is_none_or(|current| current >= OPEN_FILES)
    {
        return Ok(());
    }
    if limit
        .maximum
        .is_some_and(|maximum| maximum < OPEN_FILES)
    {
        return Err(io::Error::other(format!(
            "it needs {OPEN_FILES} open files, past the hard limit"
        )));
    }
    rustix::process::setrlimit(
        Resource::Nofile,
        Rlimit { current: limit.maximum, maximum: limit.maximum },
    )?;
    Ok(())
}

/// Signals and stdin go to `control` from a thread of their own.
fn listen(control: Arc<Control>) -> io::Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()?;
    let (term, int, input) = {
        let _context = runtime.enter();
        let stdin = io::stdin();
        // Only the parent's pipe controls the helper. A terminal or `/dev/null` sends nothing.
        let input = if FileType::from_raw_mode(rustix::fs::fstat(&stdin)?.st_mode) == FileType::Fifo
        {
            Some(pipe::Receiver::from_owned_fd(
                stdin.as_fd().try_clone_to_owned()?,
            )?)
        } else {
            None
        };
        (
            signal(SignalKind::terminate())?,
            signal(SignalKind::interrupt())?,
            input,
        )
    };
    thread::Builder::new()
        .name(String::from("keepalive-ctl"))
        .spawn(move || {
            let signals = signalled(term, int);
            match runtime.block_on(commands(&control, signals, input)) {
                Ended::Stopped => {}
                Ended::NotStarted => {
                    warn!("the GPU keepalive did not start within 10 s, it exits");
                    _exit(c_int::from(EXIT_INIT));
                }
                Ended::Stalled => {
                    warn!("the GPU keepalive's loop made no progress for 5 s, it exits");
                    _exit(c_int::from(EXIT_FAILED));
                }
            }
        })?;
    Ok(())
}

async fn signalled(mut term: Signal, mut int: Signal) {
    tokio::select! {
        _ = term.recv() => {}
        _ = int.recv() => {}
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Ended {
    Stopped,
    /// The GPU loop did not begin within 10 s, paused or not.
    NotStarted,
    /// The GPU loop made no progress for about 5 s while not paused.
    Stalled,
}

/// Applies the parent's bytes until EOF or `stop`, then stops `control`.
pub async fn commands(
    control: &Control,
    stop: impl Future<Output = ()>,
    mut input: Option<pipe::Receiver>,
) -> Ended {
    let mut bytes = [0; 64];
    let mut watchdog = Watchdog::default();
    let mut checks = tokio::time::interval(WATCH_EVERY);
    // After a freeze, missed checks must not fire at once before the loop runs again.
    checks.set_missed_tick_behavior(MissedTickBehavior::Delay);
    tokio::pin!(stop);
    let ended = loop {
        let read = async {
            match &mut input {
                Some(input) => input.read(&mut bytes).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            () = &mut stop => break Ended::Stopped,
            _ = checks.tick() => {
                if watchdog.stalled(control) {
                    break if watchdog.beats == 0 { Ended::NotStarted } else { Ended::Stalled };
                }
            }
            read = read => match read {
                Ok(0) | Err(_) => break Ended::Stopped,
                Ok(n) => {
                    for &byte in &bytes[..n] {
                        apply(control, byte);
                    }
                }
            },
        }
    };
    control.stop();
    ended
}

/// Counts the checks that saw no loop iteration, except while a loop that began is paused.
#[derive(Debug, Default)]
pub struct Watchdog {
    beats: u64,
    quiet: u32,
}

impl Watchdog {
    /// The loop beats once before it parks, so the start limit holds for a paused helper too.
    pub fn stalled(&mut self, control: &Control) -> bool {
        let beats = control.beats();
        if beats != self.beats || (beats > 0 && control.paused()) {
            self.beats = beats;
            self.quiet = 0;
            return false;
        }
        self.quiet += 1;
        let limit = if beats == 0 { START_CHECKS } else { STALL_CHECKS };
        self.quiet >= limit
    }
}

pub fn apply(control: &Control, byte: u8) {
    match byte {
        PAUSE => control.pause(true),
        RESUME => control.pause(false),
        _ => {}
    }
}
