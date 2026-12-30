//! What the maintainer approved, what was built from it and what is installed, on the disk.

use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process;
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tracing::warn;

use super::digest::Digest;
use super::files::Files;

const APPROVAL: &str = "approval.json";
const INSTALLED: &str = "installed.json";
const FAILED: &str = "failed.json";
const READY: &str = "ready.json";

/// [`Store::seen`] runs beside [`Store::approve`] in the shell, and must not write the old
/// approval back over the new one.
static APPROVALS: Mutex<()> = Mutex::new(());

fn lock_approvals() -> MutexGuard<'static, ()> {
    APPROVALS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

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

    /// Writes the files, then the approval in one step, then removes the older files.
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
        let _lock = lock_approvals();
        let base = &approval.base;
        let dir = self.dir(base)?;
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
        remove_folders(&dir, Some(&name))
    }

    /// An installed approval stays, because the next diff starts from it.
    pub fn take_back(&self, base: &str) -> io::Result<()> {
        let _lock = lock_approvals();
        let dir = self.dir(base)?;
        let approval = self.approval(base);
        if approval.is_some_and(|approval| self.installed(base) == Some(approval.digest)) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{base} is installed already"),
            ));
        }
        remove_file(&dir.join(APPROVAL))?;
        remove_folders(&dir, None)
    }

    /// The AUR has the approved files under a later date. An earlier date changes nothing.
    pub fn seen(&self, base: &str, last_modified: i64) -> io::Result<()> {
        let _lock = lock_approvals();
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
    /// same. The server had sent an old archive under the new date.
    pub(super) fn unseen(&self, base: &str, last_modified: i64) -> io::Result<()> {
        let _lock = lock_approvals();
        match self.approval(base) {
            Some(approval) if approval.last_modified == last_modified => self.write(
                base,
                APPROVAL,
                &Approval { last_modified: last_modified - 1, ..approval },
            ),
            _ => Ok(()),
        }
    }

    /// The digest that the installed packages of this base were built from.
    pub fn installed(&self, base: &str) -> Option<Digest> {
        self.read(base, INSTALLED)
            .map(|installed: Installed| installed.digest)
    }

    pub fn set_installed(&self, base: &str, digest: &Digest) -> io::Result<()> {
        self.write(base, INSTALLED, &Installed { digest: *digest })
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
        create_private(&self.root)?;
        write_atomic(&self.root, READY, &serde_json::to_vec(ready)?)
    }

    pub fn drop_ready(&self) -> io::Result<()> {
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

fn create_private(dir: &Path) -> io::Result<()> {
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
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

/// Removes the approved files of a base, also what a crash left, apart from `keep`.
fn remove_folders(dir: &Path, keep: Option<&str>) -> io::Result<()> {
    let entries = match fs::read_dir(dir) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        entries => entries?,
    };
    for entry in entries {
        let entry = entry?;
        if entry.file_type()?.is_dir() && keep.is_none_or(|keep| entry.file_name() != keep) {
            remove_dir(&entry.path())?;
        }
    }
    Ok(())
}
