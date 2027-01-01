//! What the maintainer approved, what was built from it and what is installed, on the disk.

use std::fs::{self, DirBuilder, OpenOptions, Permissions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tracing::warn;

use super::digest::Digest;
use super::files::Files;

const APPROVAL: &str = "approval.json";
const INSTALLED: &str = "installed.json";
const FAILED: &str = "failed.json";
const READY: &str = "ready.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Approval {
    pub base: String,
    pub digest: Digest,
    /// From `.SRCINFO`.
    pub version: String,
    /// The packages that may be installed.
    pub packages: Vec<String>,
    pub maintainer: Option<String>,
    pub last_modified: i64,
    pub time: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failure {
    pub digest: Digest,
    pub error: String,
}

#[derive(Serialize, Deserialize)]
struct Installed {
    digest: Digest,
    /// Missing when the approval changed while pacman ran.
    approval: Option<Approval>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ready {
    /// [`stamp`] from before the first build.
    pub stamp: String,
    pub bases: Vec<ReadyBase>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadyBase {
    pub base: String,
    pub digest: Digest,
    pub packages: Vec<ReadyPackage>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadyPackage {
    pub name: String,
    pub old: String,
    pub version: String,
    pub file: PathBuf,
    pub sha256: Digest,
}

impl Ready {
    /// SHA-256 of the bytes that [`Store::write_ready`] writes.
    pub fn id(&self) -> Digest {
        Digest::of(&serde_json::to_vec(self).unwrap_or_default())
    }
}

/// Changes whenever pacman installs, upgrades or removes something. `db_path` is pacman's
/// `DBPath`.
pub fn stamp(db_path: &Path) -> io::Result<String> {
    let meta = fs::metadata(db_path.join("local"))?;
    Ok(format!(
        "{}.{:09}",
        meta.ctime(),
        meta.ctime_nsec()
    ))
}

/// makepkg's rule for `pkgbase` and `pkgname`. Such a name is safe as a folder.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with(['-', '.'])
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"+_.@-".contains(&b))
}

/// `$XDG_STATE_HOME/deskshell/aur`, with one folder per package base.
#[derive(Debug, Clone)]
pub struct Store {
    root: PathBuf,
}

impl Store {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    fn dir(&self, base: &str) -> io::Result<PathBuf> {
        if valid_name(base) {
            Ok(self.root.join(base))
        } else {
            Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{base:?} is not a package name"),
            ))
        }
    }

    /// Held while something is read and written back, because threads of the shell and the
    /// update runner do that at the same time. A second one in the same thread waits forever.
    fn lock(&self) -> io::Result<fs::File> {
        create_private(&self.root)?;
        let root = fs::File::open(&self.root)?;
        root.lock()?;
        Ok(root)
    }

    fn read<T: DeserializeOwned>(&self, base: &str, name: &str) -> Option<T> {
        read_json(&self.dir(base).ok()?.join(name))
    }

    fn write(&self, base: &str, name: &str, value: &impl Serialize) -> io::Result<()> {
        let dir = self.dir(base)?;
        create_private(&dir)?;
        write_atomic(&dir, name, &serde_json::to_vec(value)?)
    }

    pub fn approval(&self, base: &str) -> Option<Approval> {
        self.read(base, APPROVAL)
            .filter(|approval: &Approval| approval.base == base)
    }

    /// Sorted by base.
    pub fn approvals(&self) -> Vec<Approval> {
        let Ok(entries) = fs::read_dir(&self.root) else {
            return Vec::new();
        };
        let mut approvals: Vec<Approval> = entries
            .flatten()
            .filter(|entry| {
                entry
                    .file_type()
                    .is_ok_and(|kind| kind.is_dir())
            })
            .filter_map(|entry| self.approval(entry.file_name().to_str()?))
            .collect();
        approvals.sort_unstable_by(|a, b| a.base.cmp(&b.base));
        approvals
    }

    /// The approved files. Files that no longer have the digest are an error.
    pub fn files(&self, base: &str, digest: &Digest) -> io::Result<Files> {
        let files = Files::read_dir(&self.dir(base)?.join(digest.to_string()))?;
        if files.digest() != *digest {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("the approved files of {base} have changed"),
            ));
        }
        Ok(files)
    }

    /// Writes the files, then the approval in one step. The files of the installed approval stay.
    pub fn approve(&self, approval: &Approval, files: &Files) -> io::Result<()> {
        let invalid = |reason: &str| io::Error::new(io::ErrorKind::InvalidInput, reason);
        if files.digest() != approval.digest {
            return Err(invalid("the approval does not name these files"));
        }
        if files
            .iter()
            .any(|(_, file)| file.text().is_none())
        {
            return Err(invalid(
                "a file that cannot be shown cannot be approved",
            ));
        }
        let base = &approval.base;
        let dir = self.dir(base)?;
        let _lock = self.lock()?;
        create_private(&dir)?;
        let name = approval.digest.to_string();
        if self
            .files(base, &approval.digest)
            .is_err()
        {
            let target = dir.join(&name);
            let temp = dir.join(format!(".{name}.{}", process::id()));
            remove_dir(&temp)?;
            files.write_private(&temp)?;
            remove_dir(&target)?;
            fs::rename(&temp, &target)?;
            fs::File::open(&dir)?.sync_all()?;
        }
        self.write(base, APPROVAL, approval)?;
        if self
            .failed(base)
            .is_some_and(|failure| failure.digest != approval.digest)
        {
            self.clear_failed(base)?;
        }
        self.leave_out(base, Some(&approval.digest))?;
        self.clean(base)
    }

    /// Puts the installed approval back, because the next diff starts from it. That one cannot
    /// be taken back, unless `gone` says that its packages are no longer the installed ones.
    /// `gone` runs under the lock and after the read of the record, which the install writes
    /// after pacman. So a record of an install that ends now is never the one that is removed.
    pub fn take_back(
        &self,
        base: &str,
        gone: impl FnOnce(&Approval) -> io::Result<bool>,
    ) -> io::Result<()> {
        let dir = self.dir(base)?;
        let _lock = self.lock()?;
        let mut installed: Option<Installed> = self.read(base, INSTALLED);
        if let (Some(approval), Some(record)) = (self.approval(base), &installed)
            && approval.digest == record.digest
        {
            if !gone(&approval)? {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("{base} is installed already"),
                ));
            }
            remove_file(&dir.join(INSTALLED))?;
            installed = None;
        }
        match installed
            .and_then(|installed| installed.approval)
            .filter(|approval| {
                self.files(base, &approval.digest)
                    .is_ok()
            }) {
            Some(approval) => self.write(base, APPROVAL, &approval)?,
            None => remove_file(&dir.join(APPROVAL))?,
        }
        self.leave_out(base, None)?;
        self.clean(base)
    }

    /// Takes a base out of `ready.json`, unless `digest` is what it was built from. The bytes
    /// of the file are the ID of the result, so it is written only when it changes.
    fn leave_out(&self, base: &str, digest: Option<&Digest>) -> io::Result<()> {
        let Some(mut ready) = self.ready() else {
            return Ok(());
        };
        let count = ready.bases.len();
        ready
            .bases
            .retain(|ready| ready.base != base || Some(&ready.digest) == digest);
        if ready.bases.len() == count {
            Ok(())
        } else if ready.bases.is_empty() {
            remove_file(&self.root.join(READY))
        } else {
            self.save_ready(&ready)
        }
    }

    /// Removes the files that no approval names, also what a crash left.
    fn clean(&self, base: &str) -> io::Result<()> {
        let approved = self.approval(base);
        let installed = self
            .read(base, INSTALLED)
            .and_then(|installed: Installed| installed.approval);
        let named = [approved, installed].map(|approval| {
            approval.map_or_else(String::new, |approval| {
                approval.digest.to_string()
            })
        });
        remove_folders(&self.dir(base)?, &named)
    }

    /// The AUR has the approved files under a later date. An earlier date changes nothing.
    pub fn seen(&self, base: &str, last_modified: i64) -> io::Result<()> {
        let _lock = self.lock()?;
        match self.approval(base) {
            Some(approval) if approval.last_modified < last_modified => self.write(
                base,
                APPROVAL,
                &Approval { last_modified, ..approval },
            ),
            _ => Ok(()),
        }
    }

    /// The files on the AUR are other ones than the approved, although their date is the
    /// same. The server had sent an old archive under the new date. Two seconds less, because
    /// one second less is an early approval.
    pub(super) fn unseen(&self, base: &str, last_modified: i64) -> io::Result<()> {
        let _lock = self.lock()?;
        match self.approval(base) {
            Some(approval) if approval.last_modified >= last_modified - 1 => self.write(
                base,
                APPROVAL,
                &Approval { last_modified: last_modified - 2, ..approval },
            ),
            _ => Ok(()),
        }
    }

    /// The digest that the installed packages of this base were built from.
    pub fn installed(&self, base: &str) -> Option<Digest> {
        self.read(base, INSTALLED)
            .map(|installed: Installed| installed.digest)
    }

    /// Keeps the approval too, for [`Store::take_back`] of a later one.
    pub fn set_installed(&self, base: &str, digest: &Digest) -> io::Result<()> {
        self.dir(base)?;
        let _lock = self.lock()?;
        let approval = self
            .approval(base)
            .filter(|approval| approval.digest == *digest);
        self.write(
            base,
            INSTALLED,
            &Installed { digest: *digest, approval },
        )?;
        self.clean(base)
    }

    pub fn failed(&self, base: &str) -> Option<Failure> {
        self.read(base, FAILED)
    }

    pub fn set_failed(&self, base: &str, failure: &Failure) -> io::Result<()> {
        self.write(base, FAILED, failure)
    }

    pub fn clear_failed(&self, base: &str) -> io::Result<()> {
        remove_file(&self.dir(base)?.join(FAILED))
    }

    pub fn ready(&self) -> Option<Ready> {
        read_json(&self.root.join(READY))
    }

    pub fn write_ready(&self, ready: &Ready) -> io::Result<()> {
        let _lock = self.lock()?;
        self.save_ready(ready)
    }

    fn save_ready(&self, ready: &Ready) -> io::Result<()> {
        write_atomic(&self.root, READY, &serde_json::to_vec(ready)?)
    }

    pub fn drop_ready(&self) -> io::Result<()> {
        let _lock = self.lock()?;
        remove_file(&self.root.join(READY))
    }
}

fn read_json<T: DeserializeOwned>(path: &Path) -> Option<T> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) => {
            if err.kind() != io::ErrorKind::NotFound {
                warn!(path = %path.display(), %err, "cannot read the AUR state");
            }
            return None;
        }
    };
    serde_json::from_slice(&bytes)
        .inspect_err(|err| warn!(path = %path.display(), %err, "the AUR state is damaged"))
        .ok()
}

/// Makes a folder that only the user can open, also of one that is there.
fn create_private(dir: &Path) -> io::Result<()> {
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    if fs::metadata(dir)?.mode() & 0o777 != 0o700 {
        fs::set_permissions(dir, Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn write_atomic(dir: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    let temp = dir.join(format!(".{name}.{}", process::id()));
    let written = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&temp, dir.join(name))?;
        fs::File::open(dir)?.sync_all()
    })();
    if written.is_err() {
        let _ = fs::remove_file(&temp);
    }
    written
}

fn remove_file(path: &Path) -> io::Result<()> {
    gone(fs::remove_file(path))
}

fn remove_dir(path: &Path) -> io::Result<()> {
    gone(fs::remove_dir_all(path))
}

fn gone(result: io::Result<()>) -> io::Result<()> {
    match result {
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

fn remove_folders(dir: &Path, keep: &[String]) -> io::Result<()> {
    let entries = match fs::read_dir(dir) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        entries => entries?,
    };
    for entry in entries {
        let entry = entry?;
        if entry.file_type()?.is_dir()
            && !keep
                .iter()
                .any(|keep| entry.file_name() == **keep)
        {
            remove_dir(&entry.path())?;
        }
    }
    Ok(())
}
