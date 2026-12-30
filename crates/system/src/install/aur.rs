//! What a build run leaves on the disk for the AUR install run, and the checks before `pacman -U`.

use std::ffi::CString;
use std::fs;
use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use deskshell_pacman::review::{
    self, Approval, Digest, Files, Ready, ReadyBase, ReadyPackage, Store,
};
use rustix::fs::{AtFlags, CWD, Dir, FileType, Mode, OFlags, chmodat, openat, statat, unlinkat};
use rustix::path::Arg;
use tracing::warn;

/// Where a build folder has its packages.
pub const OUT: &str = "out";

#[derive(Debug, Clone)]
pub struct Places {
    /// The approvals, `$XDG_STATE_HOME/deskshell/aur`.
    pub state: PathBuf,
    /// One folder per package, `$XDG_CACHE_HOME/deskshell/aur-build`.
    pub builds: PathBuf,
    /// pacman's own folder, `/var/lib/pacman`.
    pub db: PathBuf,
    pub pacman: PathBuf,
    pub gpg: PathBuf,
}

impl Places {
    pub fn store(&self) -> Store {
        Store::new(self.state.clone())
    }

    pub fn folder(&self, base: &str) -> PathBuf {
        self.builds.join(base)
    }

    /// Removes `ready.json` and the packages that it names, so they count as not built.
    pub fn drop_ready(&self, ready: &Ready) {
        if let Err(err) = self.store().drop_ready() {
            warn!(%err, "cannot remove ready.json");
        }
        for base in &ready.bases {
            self.remove_folder(&base.base);
        }
    }

    /// Removes the build folders of all packages but these.
    pub fn remove_others(&self, keep: &[ReadyBase]) {
        let entries = match fs::read_dir(&self.builds) {
            Ok(entries) => entries,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return,
            Err(err) => {
                warn!(%err, "cannot list the build folders");
                return;
            }
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            if entry
                .file_type()
                .is_ok_and(|kind| kind.is_dir())
                && keep
                    .iter()
                    .all(|ready| name != *ready.base)
                && let Err(err) = remove_tree(&entry.path())
            {
                warn!(%err, ?name, "cannot remove an old build folder");
            }
        }
    }

    pub fn remove_folder(&self, base: &str) {
        if let Err(err) = remove_tree(&self.folder(base)) {
            warn!(%err, base, "cannot remove a build folder");
        }
    }
}

/// Goes down and up by one folder at a time, because a build can leave a tree that is deeper than
/// a path may be long and than files may be open. Go makes the folders of its module cache read
/// only, and a folder must be writable to be emptied. No link is followed.
pub fn remove_tree(root: &Path) -> io::Result<()> {
    match fs::symlink_metadata(root) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Ok(meta) if !meta.is_dir() => return fs::remove_file(root),
        other => other?,
    };
    let mut here = enter(CWD, root)?;
    let mut inside = Vec::new();
    loop {
        if let Some(name) = first_folder(&here)? {
            here = enter(&here, &*name)?;
            inside.push(name);
        } else if let Some(name) = inside.pop() {
            here = enter(&here, c"..")?;
            unlinkat(&here, &*name, AtFlags::REMOVEDIR)?;
        } else {
            return fs::remove_dir(root);
        }
    }
}

fn enter(from: impl AsFd, folder: impl Arg + Copy) -> io::Result<OwnedFd> {
    chmodat(&from, folder, Mode::RWXU, AtFlags::empty())?;
    let flags = OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    Ok(openat(from, folder, flags, Mode::empty())?)
}

/// Removes what it finds before the first folder.
fn first_folder(here: &OwnedFd) -> io::Result<Option<CString>> {
    for entry in Dir::read_from(here)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == c"." || name == c".." {
            continue;
        }
        let kind = match entry.file_type() {
            FileType::Unknown => {
                let stat = statat(here, name, AtFlags::SYMLINK_NOFOLLOW)?;
                FileType::from_raw_mode(stat.st_mode)
            }
            kind => kind,
        };
        if kind.is_dir() {
            return Ok(Some(name.to_owned()));
        }
        unlinkat(here, name, AtFlags::empty())?;
    }
    Ok(None)
}

/// The packages that a build left, when they are what the approval says.
pub fn packages(
    places: &Places,
    files: &Files,
    approval: &Approval,
) -> Result<Vec<ReadyPackage>, String> {
    let out = places.folder(&approval.base).join(OUT);
    // The build can put a link here. The packages are read through it, and files are deleted.
    if !fs::symlink_metadata(&out).is_ok_and(|meta| meta.is_dir()) {
        return Err(String::from(
            "The build replaced its output folder",
        ));
    }
    review::check_built(
        &out,
        files,
        approval,
        &|name| installed_version(places, name),
        &|depends| missing(places, depends),
    )
}

/// What `ready.json` says, when nothing that it is about has changed. This is quick, so it also
/// comes before the PIN. An old result is removed, other than one that the sheet did not show.
pub fn still_ready(places: &Places, id: &Digest) -> Result<Ready, String> {
    let store = places.store();
    let ready = store
        .ready()
        .ok_or("No built packages are there")?;
    if ready.id() != *id {
        return Err(String::from(
            "The built packages changed since the question",
        ));
    }
    let now = review::stamp(&places.db);
    if now.as_ref().ok() != Some(&ready.stamp) {
        places.drop_ready(&ready);
        return Err(match now {
            Ok(_) => String::from("The system changed since the build. Build the packages again"),
            Err(err) => format!("The package database cannot be read: {err}"),
        });
    }
    let Ready { stamp, bases } = ready;
    let (bases, changed): (Vec<_>, Vec<_>) = bases.into_iter().partition(|ready| {
        store
            .approval(&ready.base)
            .is_some_and(|approval| approval.digest == ready.digest)
    });
    let ready = Ready { stamp, bases };
    let Some(first) = changed.first() else {
        return Ok(ready);
    };
    let written =
        if ready.bases.is_empty() { store.drop_ready() } else { store.write_ready(&ready) };
    if let Err(err) = written {
        warn!(%err, "cannot write ready.json");
    }
    for base in &changed {
        places.remove_folder(&base.base);
    }
    Err(format!(
        "The approval of {} changed since the build",
        first.base
    ))
}

/// The files for `pacman -U`. Each package is checked as after its build, because the sheet
/// showed only what `ready.json` says about it.
pub fn check_ready(places: &Places, id: &Digest) -> Result<Ready, String> {
    let ready = still_ready(places, id)?;
    for base in &ready.bases {
        if let Err(why) = unchanged(places, base) {
            warn!(base = base.base, why, "a built package changed");
            places.drop_ready(&ready);
            return Err(format!("The built package {} changed", base.base));
        }
    }
    Ok(ready)
}

fn unchanged(places: &Places, ready: &ReadyBase) -> Result<(), String> {
    let store = places.store();
    let approval = store
        .approval(&ready.base)
        .filter(|approval| approval.digest == ready.digest)
        .ok_or("it is not approved")?;
    let files = store
        .files(&ready.base, &ready.digest)
        .map_err(|err| err.to_string())?;
    let packages = packages(places, &files, &approval)?;
    // pacman downloads a target that has `://` in it.
    let local = packages.iter().all(|package| {
        !package
            .file
            .to_string_lossy()
            .contains("://")
    });
    if packages == ready.packages && local {
        Ok(())
    } else {
        Err(String::from("ready.json says something else"))
    }
}

/// `pacman -U` ended well.
pub fn installed(places: &Places, ready: &Ready) {
    let store = places.store();
    for base in &ready.bases {
        if let Err(err) = store.set_installed(&base.base, &base.digest) {
            warn!(%err, base = base.base, "cannot write installed.json");
        }
    }
    places.drop_ready(ready);
}

fn pacman(places: &Places) -> Command {
    let mut command = Command::new(&places.pacman);
    command
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    command
}

pub fn installed_version(places: &Places, name: &str) -> Option<String> {
    let output = pacman(places)
        .args(["-Q", "--", name])
        .output()
        .ok()?;
    let line = std::str::from_utf8(&output.stdout).ok()?;
    let (found, version) = line.trim_end().split_once(' ')?;
    // pacman also answers with a package that provides the name.
    (output.status.success() && found == name).then(|| version.to_owned())
}

/// The dependencies that no installed package satisfies, as `pacman -T` names them.
pub fn missing(places: &Places, depends: &[String]) -> io::Result<Vec<String>> {
    const UNSATISFIED: i32 = 127;
    if depends.is_empty() {
        return Ok(Vec::new());
    }
    let output = pacman(places)
        .args(["-T", "--"])
        .args(depends)
        .output()?;
    match output.status.code() {
        Some(0) => Ok(Vec::new()),
        Some(UNSATISFIED) => Ok(String::from_utf8_lossy(&output.stdout)
            .lines()
            .map(str::to_owned)
            .collect()),
        _ => Err(io::Error::other("pacman -T failed")),
    }
}
