//! What a build run leaves on the disk for the AUR install run, and the checks before `pacman -U`.

use std::fs::{self, File, Permissions};
use std::io::{self, Read as _};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use deskshell_pacman::review::{self, Digest, Ready, Store};
use sha2::{Digest as _, Sha256};
use tracing::warn;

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

    pub fn remove_folder(&self, base: &str) {
        if let Err(err) = remove_tree(&self.folder(base)) {
            warn!(%err, base, "cannot remove a build folder");
        }
    }
}

/// Go makes the folders of its module cache read only, and a folder must be writable to be
/// emptied. No link is followed.
pub fn remove_tree(root: &Path) -> io::Result<()> {
    match fs::remove_dir_all(root) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
            let mut folders = vec![root.to_path_buf()];
            while let Some(folder) = folders.pop() {
                fs::set_permissions(&folder, Permissions::from_mode(0o700))?;
                for entry in fs::read_dir(&folder)? {
                    let entry = entry?;
                    if entry.file_type()?.is_dir() {
                        folders.push(entry.path());
                    }
                }
            }
            fs::remove_dir_all(root)
        }
        other => other,
    }
}

pub fn is_real_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file())
}

pub fn is_real_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir())
}

fn sha256(path: &Path) -> io::Result<Digest> {
    let mut file = File::open(path)?;
    let mut hash = Sha256::new();
    let mut buf = vec![0; 128 * 1024];
    loop {
        match file.read(&mut buf) {
            Ok(0) => break,
            Ok(read) => hash.update(&buf[..read]),
            Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
            Err(err) => return Err(err),
        }
    }
    let mut hex = String::with_capacity(64);
    for byte in hash.finalize() {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    hex.parse()
        .map_err(|_| io::Error::other("not a digest"))
}

/// The files for `pacman -U`, when they still are what the sheet showed. An old result is
/// removed, other than one that was built after the sheet opened.
pub fn check_ready(places: &Places, id: &Digest) -> Result<Ready, String> {
    let ready = places
        .store()
        .ready()
        .ok_or("No built packages are there")?;
    if ready.id() != *id {
        return Err(String::from(
            "Other packages were built since the question",
        ));
    }
    match check_result(places, &ready) {
        Ok(()) => Ok(ready),
        Err(why) => {
            places.drop_ready(&ready);
            Err(why)
        }
    }
}

fn check_result(places: &Places, ready: &Ready) -> Result<(), String> {
    let stamp = review::stamp(&places.db)
        .map_err(|err| format!("The package database cannot be read: {err}"))?;
    if stamp != ready.stamp {
        return Err(String::from(
            "The system changed since the build. Build the packages again",
        ));
    }
    let store = places.store();
    for base in &ready.bases {
        if store
            .approval(&base.base)
            .is_none_or(|approval| approval.digest != base.digest)
        {
            return Err(format!(
                "The approval of {} changed since the build",
                base.base
            ));
        }
        for package in &base.packages {
            // pacman downloads a target that has `://` in it.
            let ours = package
                .file
                .starts_with(places.folder(&base.base))
                && !package
                    .file
                    .to_string_lossy()
                    .contains("://")
                && is_real_file(&package.file);
            if !ours || sha256(&package.file).ok().as_ref() != Some(&package.sha256) {
                return Err(format!(
                    "The built package {} changed",
                    package.name
                ));
            }
        }
    }
    Ok(())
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
