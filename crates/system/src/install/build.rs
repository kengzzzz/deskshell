//! The AUR build run: each approved package in turn, then `ready.json`.

use std::fs::{self, DirBuilder};
use std::io;
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use deskshell_pacman::review::{
    self, Approval, Digest, Files, Ready, ReadyBase, ReadyPackage, SrcInfo,
};
use tokio::sync::mpsc;
use tracing::{info, warn};

use super::aur::{self, Places};
use super::closed::{self, Failure, Log, Stop};
use super::parse::clean_line;
use super::runner::make_dir;
use crate::systemd::{BUILD_FOLDERS, Systemd};

const GPG_LIMIT: Duration = Duration::from_secs(30);

pub struct Order {
    pub systemd: Systemd,
    pub places: Places,
    /// The folder of the logs.
    pub logs: PathBuf,
    pub bases: Vec<(String, Digest)>,
}

#[derive(Debug)]
pub enum Step {
    Building {
        index: u32,
        base: String,
        log: PathBuf,
    },
    /// How many of this run are built.
    Built(u32),
    Failed {
        base: String,
        error: String,
    },
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Built {
    /// How many packages `ready.json` names now, when this run added one.
    pub ready: u32,
    pub failed: Vec<String>,
    /// About the first failed package, or about the whole run.
    pub error: String,
    pub log: Option<PathBuf>,
    pub cancelled: bool,
}

impl Built {
    fn fail(&mut self, base: &str, error: String, log: Option<PathBuf>) {
        if self.failed.is_empty() {
            self.error = error;
            self.log = log;
        }
        self.failed.push(base.to_owned());
    }
}

pub fn log_name(base: &str) -> String {
    format!("aur-build-{base}.log")
}

/// Runs to its end, so that no thread still writes when the folders are removed.
pub(super) async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    tokio::task::spawn_blocking(work)
        .await
        .ok()
}

const CRASHED: &str = "A step of the build crashed";

/// Stops at the end of the step it is in once `stop` is set, and then leaves nothing behind.
pub async fn run(order: Order, steps: mpsc::Sender<Step>, mut stop: Stop) -> Built {
    let Order { systemd, places, logs, bases } = order;
    let places = Arc::new(places);
    let bases = Arc::new(bases);
    let begun = {
        let (places, bases) = (Arc::clone(&places), Arc::clone(&bases));
        blocking(move || begin(&places, &bases)).await
    };
    let (stamp, earlier) = match begun {
        Some(Ok(begun)) => begun,
        Some(Err(err)) => {
            let error = format!("The build could not begin: {err}");
            return Built { error, ..Built::default() };
        }
        None => return Built { error: CRASHED.to_owned(), ..Built::default() },
    };
    let mut result = Built::default();
    let mut built = Vec::new();
    for (index, (base, digest)) in (1..).zip(&*bases) {
        let path = logs.join(log_name(base));
        let log = Log::open(&path);
        if log.is_ok() && !stop.is_set() {
            let (places, base) = (Arc::clone(&places), base.clone());
            blocking(move || forget_failure(&places, &base)).await;
        }
        let _ = steps
            .send(Step::Building { index, base: base.clone(), log: path.clone() })
            .await;
        let mut log = match log {
            Ok(log) => log,
            Err(err) => {
                warn!(%err, log = %path.display(), "cannot open the log");
                let error = format!("The log cannot be written: {err}");
                result.fail(base, error.clone(), None);
                let _ = steps
                    .send(Step::Failed { base: base.clone(), error })
                    .await;
                continue;
            }
        };
        info!(base, %digest, "a build starts");
        match one(
            &systemd, &places, base, digest, &mut log, &mut stop,
        )
        .await
        {
            Ok(packages) => {
                built.push(ReadyBase { base: base.clone(), digest: *digest, packages });
                let _ = steps
                    .send(Step::Built(built.len() as u32))
                    .await;
            }
            Err(Failure::Cancelled) => {
                result.cancelled = true;
                break;
            }
            Err(Failure::Failed(error)) if closed::ending(&systemd, &stop).await => {
                info!(base, error, "the build ended with its run");
                result.cancelled = true;
                break;
            }
            Err(Failure::Failed(error)) => {
                let error = clean_line(&error).into_owned();
                warn!(base, error, "the build failed");
                log.note(&format!("==> deskshell: {error}"));
                let work = {
                    let (places, base) = (Arc::clone(&places), base.clone());
                    let failure = review::Failure { digest: *digest, error: error.clone() };
                    move || give_up(&places, &base, &failure)
                };
                blocking(work).await;
                result.fail(base, error.clone(), Some(path));
                let _ = steps
                    .send(Step::Failed { base: base.clone(), error })
                    .await;
            }
            Err(Failure::Stuck) => {
                let error = String::from("systemd did not end the build");
                result.fail(base, error, Some(path));
                built.clear();
                break;
            }
        }
    }
    if result.cancelled || stop.is_set() {
        result.cancelled = true;
        let places = Arc::clone(&places);
        blocking(move || {
            for (base, _) in &*bases {
                places.remove_folder(base);
            }
        })
        .await;
        return result;
    }
    let settled = blocking(move || settle(&places, &stamp, earlier, built)).await;
    match settled {
        Some(Ok((ready, changed))) => {
            result.ready = ready;
            for base in changed {
                let error = format!("{base} was approved again or taken back during its build");
                let log = logs.join(log_name(&base));
                result.fail(&base, error, Some(log));
            }
        }
        Some(Err(error)) => result.error = error,
        None => result.error = CRASHED.to_owned(),
    }
    result
}

fn begin(places: &Places, bases: &[(String, Digest)]) -> io::Result<(String, Vec<ReadyBase>)> {
    let (stamp, earlier) = keep_ready(places, bases)?;
    places.remove_others(&earlier);
    Ok((stamp, earlier))
}

/// The packages of an earlier run stay ready, when this run does not build them again.
fn keep_ready(places: &Places, bases: &[(String, Digest)]) -> io::Result<(String, Vec<ReadyBase>)> {
    let stamp = review::stamp(&places.db)?;
    let store = places.store();
    let Some(ready) = store.ready() else {
        return Ok((stamp, Vec::new()));
    };
    if ready.stamp != stamp {
        places.drop_ready(&ready);
        return Ok((stamp, Vec::new()));
    }
    let count = ready.bases.len();
    let earlier: Vec<ReadyBase> = ready
        .bases
        .into_iter()
        .filter(|ready| {
            bases
                .iter()
                .all(|(base, _)| *base != ready.base)
        })
        .collect();
    if earlier.is_empty() {
        store.drop_ready()?;
    } else if earlier.len() < count {
        store.write_ready(&Ready { stamp: stamp.clone(), bases: earlier.clone() })?;
    }
    Ok((stamp, earlier))
}

async fn one(
    systemd: &Systemd,
    places: &Arc<Places>,
    base: &str,
    digest: &Digest,
    log: &mut Log,
    stop: &mut Stop,
) -> Result<Vec<ReadyPackage>, Failure> {
    let crashed = || Failure::Failed(CRASHED.to_owned());
    if stop.is_set() {
        return Err(Failure::Cancelled);
    }
    let folder = places.folder(base);
    let work = {
        let (places, base, digest) = (Arc::clone(places), base.to_owned(), *digest);
        move || prepare(&places, &base, &digest)
    };
    let (approval, files, keys) = blocking(work)
        .await
        .ok_or_else(crashed)?
        .map_err(Failure::Failed)?;
    tokio::select! {
        biased;
        () = stop.wait() => return Err(Failure::Cancelled),
        () = export_keys(&places.gpg, &keys, &folder, log) => {}
    }
    let path = folder
        .to_str()
        .ok_or_else(|| Failure::Failed(String::from("The build folder is not UTF-8")))?;
    closed::build(systemd, base, path, log, stop).await?;
    let work = {
        let places = Arc::clone(places);
        move || check(&places, &files, &approval)
    };
    let packages = blocking(work)
        .await
        .ok_or_else(crashed)?
        .map_err(Failure::Failed)?;
    if stop.is_set() {
        return Err(Failure::Cancelled);
    }
    Ok(packages)
}

/// Copies the approved files, and takes the digest of the copy that will be built.
fn prepare(
    places: &Places,
    base: &str,
    digest: &Digest,
) -> Result<(Approval, Files, Vec<String>), String> {
    let store = places.store();
    let approval = store
        .approval(base)
        .filter(|approval| approval.digest == *digest)
        .ok_or("These files are not approved any more")?;
    let files = store
        .files(base, digest)
        .map_err(|err| format!("The approved files cannot be read: {err}"))?;
    let files = copy(places, base, &files)
        .map_err(|err| format!("The build folder cannot be made: {err}"))?;
    if files.digest() != *digest {
        return Err(String::from(
            "The approved files changed on the disk",
        ));
    }
    let srcinfo = SrcInfo::of(&files, std::env::consts::ARCH)?;
    Ok((approval, files, srcinfo.keys))
}

fn copy(places: &Places, base: &str, files: &Files) -> io::Result<Files> {
    let folder = places.folder(base);
    make_dir(&places.builds)?;
    aur::remove_tree(&folder)?;
    let mut private = DirBuilder::new();
    private.mode(0o700);
    private.create(&folder)?;
    for name in BUILD_FOLDERS {
        let path = folder.join(name);
        if name == "pkg" {
            files.write_dir(&path)?;
        } else {
            private.create(&path)?;
        }
    }
    Files::read_dir(&folder.join("pkg"))
}

/// Only the public keys that the package names and the maintainer has. Without them makepkg
/// itself refuses the signature.
async fn export_keys(gpg: &Path, keys: &[String], folder: &Path, log: &mut Log) {
    let keys: Vec<&str> = keys
        .iter()
        .map(String::as_str)
        .filter(|key| {
            key.len() == 40
                && key
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit())
        })
        .collect();
    if keys.is_empty() {
        return;
    }
    let export = tokio::process::Command::new(gpg)
        .args(["--batch", "--export", "--"])
        .args(&keys)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .output();
    let exported = match tokio::time::timeout(GPG_LIMIT, export).await {
        Ok(output) => output.map(|output| output.stdout),
        Err(_) => Err(io::Error::from(io::ErrorKind::TimedOut)),
    };
    let written = exported.and_then(|bytes| {
        if bytes.is_empty() {
            return Ok(());
        }
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(folder.join("gnupg/pubring.gpg"))?;
        io::Write::write_all(&mut file, &bytes)
    });
    if let Err(err) = written {
        log.note(&format!(
            "==> deskshell: the signing keys could not be copied: {err}"
        ));
    }
}

fn check(places: &Places, files: &Files, approval: &Approval) -> Result<Vec<ReadyPackage>, String> {
    let packages = aur::packages(places, files, approval)?;
    keep_only(&places.folder(&approval.base), &packages)
        .map_err(|err| format!("The build folder cannot be emptied: {err}"))?;
    Ok(packages)
}

fn keep_only(folder: &Path, packages: &[ReadyPackage]) -> io::Result<()> {
    let out = folder.join(aur::OUT);
    for entry in fs::read_dir(folder)?.chain(fs::read_dir(&out)?) {
        let entry = entry?;
        let path = entry.path();
        if path == out
            || packages
                .iter()
                .any(|package| package.file == path)
        {
            continue;
        }
        if entry.file_type()?.is_dir() {
            aur::remove_tree(&path)?;
        } else {
            fs::remove_file(&path)?;
        }
    }
    Ok(())
}

/// Before the shell hears of the build, because it reads the packages again then.
fn forget_failure(places: &Places, base: &str) {
    if let Err(err) = places.store().clear_failed(base) {
        warn!(%err, base, "cannot remove failed.json");
    }
}

/// Files that are not approved any more did not fail, so nothing is noted for them.
fn give_up(places: &Places, base: &str, failure: &review::Failure) {
    let store = places.store();
    if store
        .approval(base)
        .is_some_and(|approval| approval.digest == failure.digest)
        && let Err(err) = store.set_failed(base, failure)
    {
        warn!(%err, base, "cannot write failed.json");
    }
    places.remove_folder(base);
}

/// Writes `ready.json`, and drops what the system or an approval has overtaken. Returns how many
/// packages are ready when one of `built` is, and the names of `built` that were dropped.
fn settle(
    places: &Places,
    stamp: &str,
    earlier: Vec<ReadyBase>,
    built: Vec<ReadyBase>,
) -> Result<(u32, Vec<String>), String> {
    if built.is_empty() {
        return Ok((0, Vec::new()));
    }
    let store = places.store();
    let now = review::stamp(&places.db);
    if now.as_ref().ok().map(String::as_str) != Some(stamp) {
        let bases = earlier
            .into_iter()
            .chain(built)
            .collect();
        places.drop_ready(&Ready { stamp: stamp.to_owned(), bases });
        return Err(match now {
            Ok(_) => String::from("The system changed during the build. Build the packages again"),
            Err(err) => format!("The package database cannot be read: {err}"),
        });
    }
    let approved = |ready: &ReadyBase| {
        let approved = store
            .approval(&ready.base)
            .is_some_and(|approval| approval.digest == ready.digest);
        if !approved {
            places.remove_folder(&ready.base);
        }
        approved
    };
    let (built, dropped): (Vec<_>, Vec<_>) = built.into_iter().partition(approved);
    let none_built = built.is_empty();
    let mut bases: Vec<ReadyBase> = earlier
        .into_iter()
        .filter(approved)
        .collect();
    bases.extend(built);
    let ready = Ready { stamp: stamp.to_owned(), bases };
    let written =
        if ready.bases.is_empty() { store.drop_ready() } else { store.write_ready(&ready) };
    if let Err(err) = written {
        places.drop_ready(&ready);
        return Err(format!("The result cannot be written: {err}"));
    }
    let dropped = dropped
        .into_iter()
        .map(|ready| ready.base)
        .collect();
    let packages: usize = ready
        .bases
        .iter()
        .map(|base| base.packages.len())
        .sum();
    Ok((
        if none_built { 0 } else { packages as u32 },
        dropped,
    ))
}
