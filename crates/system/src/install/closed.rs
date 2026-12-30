//! One AUR build in its closed unit: the start, the output and the end.

use std::fs::File;
use std::io::{self, BufWriter, Write as _};
use std::os::fd::{AsFd as _, OwnedFd};
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::time::Duration;

use tokio::io::AsyncReadExt as _;
use tokio::net::unix::pipe;
use tokio::sync::watch;
use tokio::time::timeout;
use tracing::{info, warn};

use super::parse::{ERROR_BYTES, Splitter, Stripper, clip};
use super::runner::{self, open_log};
use crate::systemd::{ActiveState, ClosedBuild, ServiceEnd, Systemd};

pub const UNIT: &str = "deskshell-aur-build.service";
const CALL: Duration = Duration::from_secs(5);
const START: Duration = Duration::from_secs(30);
/// Longer than the unit's own stop limit, after which systemd kills it.
const GONE: Duration = Duration::from_secs(15);
const DRAIN: Duration = Duration::from_secs(1);

#[derive(Debug, PartialEq, Eq)]
pub enum Failure {
    Cancelled,
    Failed(String),
    /// systemd still has the unit. Nothing may build or ask for a PIN beside it.
    Stuck,
}

/// Turns true once, when the run is cancelled.
#[derive(Debug, Clone)]
pub struct Stop(pub watch::Receiver<bool>);

impl Stop {
    pub async fn wait(&mut self) {
        let _ = self.0.wait_for(|stop| *stop).await;
    }

    pub fn is_set(&self) -> bool {
        *self.0.borrow()
    }
}

/// Ends a build that is still there, also one of a runner that died. False when systemd did not
/// drop it, or could not be asked.
pub async fn clear(systemd: &Systemd) -> bool {
    // Refused when this runner holds no reference, as for a unit from before it.
    let _ = timeout(CALL, systemd.unref_unit(UNIT)).await;
    match timeout(GONE + CALL, systemd.stop_until_gone(UNIT, GONE)).await {
        Ok(Ok(gone)) => gone,
        Ok(Err(err)) => {
            warn!(%err, "cannot tell whether {UNIT} is gone");
            false
        }
        Err(_) => {
            warn!("the user manager did not answer for {UNIT}");
            false
        }
    }
}

/// The run is cancelled, or systemd ends it. A stop from outside ends the build first, and the
/// runner gets its SIGTERM only after that.
pub async fn ending(systemd: &Systemd, stop: &Stop) -> bool {
    if stop.is_set() {
        return true;
    }
    match timeout(CALL, systemd.stopping(runner::UNIT)).await {
        Ok(Ok(stopping)) => stopping,
        Ok(Err(err)) => {
            warn!(%err, "cannot tell whether {} stops", runner::UNIT);
            false
        }
        Err(_) => {
            warn!(
                "the user manager did not answer for {}",
                runner::UNIT
            );
            false
        }
    }
}

/// Runs `makepkg` on `folder`. The unit is gone when this returns, other than after
/// [`Failure::Stuck`].
pub async fn build(
    systemd: &Systemd,
    base: &str,
    folder: &str,
    log: &mut Log,
    stop: &mut Stop,
) -> Result<(), Failure> {
    let no_pipe = |err: io::Error| Failure::Failed(format!("No pipe for the build: {err}"));
    let (read, write) = io::pipe().map_err(no_pipe)?;
    let mut output = pipe::Receiver::from_owned_fd(OwnedFd::from(read)).map_err(no_pipe)?;
    let description = format!("AUR build of {base}");
    let unit = ClosedBuild {
        name: UNIT,
        description: &description,
        folder,
        output: write.as_fd(),
        owner: runner::UNIT,
    };
    let started = tokio::select! {
        biased;
        () = stop.wait() => Err(Failure::Cancelled),
        started = timeout(START + CALL, systemd.start_closed_wait(&unit, START)) => match started {
            Ok(Ok(())) => Ok(()),
            Ok(Err(err)) => Err(Failure::Failed(format!("The closed build did not start: {err}"))),
            Err(_) => Err(Failure::Failed(String::from(
                "systemd did not answer the start of the build",
            ))),
        },
    };
    // The pipe ends once the unit's processes are gone.
    drop(write);
    let ended = match started {
        Ok(()) => follow(systemd, &mut output, log, stop).await,
        Err(failure) => Err(failure),
    };
    if !clear(systemd).await {
        return Err(Failure::Stuck);
    }
    let _ = timeout(DRAIN, copy(&mut output, log)).await;
    log.finish();
    judge(&ended?, log)
}

async fn copy(output: &mut pipe::Receiver, log: &mut Log) {
    let mut buf = [0; 8192];
    while let Ok(read) = output.read(&mut buf).await
        && read > 0
    {
        log.feed(&buf[..read]);
    }
}

async fn follow(
    systemd: &Systemd,
    output: &mut pipe::Receiver,
    log: &mut Log,
    stop: &mut Stop,
) -> Result<ServiceEnd, Failure> {
    let lost = |what: &dyn std::fmt::Display| {
        Failure::Failed(format!("The end of the build was lost: {what}"))
    };
    let ended = systemd.wait_for_state(
        UNIT,
        |state| matches!(state, ActiveState::Inactive | ActiveState::Failed),
        None,
        CALL,
        || (),
    );
    {
        let mut ended = pin!(ended);
        let mut reading = pin!(copy(output, log));
        let mut open = true;
        loop {
            tokio::select! {
                biased;
                () = stop.wait() => return Err(Failure::Cancelled),
                state = &mut ended => {
                    state.map_err(|err| lost(&err))?;
                    break;
                }
                () = &mut reading, if open => open = false,
            }
        }
    }
    match timeout(CALL, systemd.service_end(UNIT)).await {
        Ok(Ok(end)) => Ok(end),
        Ok(Err(err)) => Err(lost(&err)),
        Err(_) => Err(lost(&"systemd did not answer")),
    }
}

/// `CLD_EXITED`.
const EXITED: i32 = 1;

fn judge(end: &ServiceEnd, log: &Log) -> Result<(), Failure> {
    info!(
        result = end.result,
        code = end.code,
        status = end.status,
        "the build unit ended"
    );
    let exited = end.code == EXITED;
    // `timeout` with a good exit is a process that the build left behind and systemd killed.
    if exited && end.status == 0 && matches!(end.result.as_str(), "success" | "timeout") {
        return Ok(());
    }
    let why = match end.result.as_str() {
        "timeout" => String::from("The build took longer than 3 hours"),
        "oom-kill" => String::from("The build ran out of memory"),
        _ if let Some(error) = log.error() => error,
        _ if exited => format!("makepkg exited with status {}", end.status),
        result => format!("The build ended with {result}"),
    };
    Err(Failure::Failed(why))
}

/// The log of one package, and what of it tells why the build failed.
pub struct Log {
    file: BufWriter<File>,
    pub path: PathBuf,
    stripper: Stripper,
    splitter: Splitter,
    text: Vec<u8>,
    errors: Errors,
}

#[derive(Debug, Default)]
struct Errors {
    last: Option<String>,
    missing: Vec<String>,
    listing: bool,
}

impl Errors {
    fn line(&mut self, text: &str) {
        if self.listing
            && let Some(name) = text.strip_prefix("  -> ")
        {
            self.missing
                .push(clip(name, 128).to_owned());
            return;
        }
        self.listing = text == "==> Missing dependencies:";
        if let Some(error) = text.strip_prefix("==> ERROR: ") {
            self.last = Some(clip(error, ERROR_BYTES).to_owned());
        }
    }
}

impl Log {
    pub fn open(path: &Path) -> io::Result<Self> {
        Ok(Self {
            file: BufWriter::new(open_log(path)?),
            path: path.to_path_buf(),
            stripper: Stripper::new(),
            splitter: Splitter::new(),
            text: Vec::with_capacity(8192),
            errors: Errors::default(),
        })
    }

    fn feed(&mut self, bytes: &[u8]) {
        self.text.clear();
        self.stripper
            .feed(bytes, &mut self.text);
        let (file, errors) = (&mut self.file, &mut self.errors);
        self.splitter
            .feed(&self.text, |line, is_final| {
                write_line(file, errors, line, is_final);
            });
        let _ = self.file.flush();
    }

    fn finish(&mut self) {
        let (file, errors) = (&mut self.file, &mut self.errors);
        self.splitter
            .finish(|line, is_final| write_line(file, errors, line, is_final));
        let _ = self.file.flush();
    }

    /// Adds a line of the runner's own.
    pub fn note(&mut self, text: &str) {
        let _ = writeln!(self.file, "{text}");
        let _ = self.file.flush();
    }

    fn error(&self) -> Option<String> {
        if self.errors.missing.is_empty() {
            return self.errors.last.clone();
        }
        Some(format!(
            "Missing dependencies: {}",
            self.errors.missing.join(", ")
        ))
    }
}

fn write_line(file: &mut BufWriter<File>, errors: &mut Errors, line: &[u8], is_final: bool) {
    if !is_final {
        return;
    }
    let line = line.trim_ascii_end();
    let _ = file.write_all(line);
    let _ = file.write_all(b"\n");
    errors.line(&String::from_utf8_lossy(line));
}
