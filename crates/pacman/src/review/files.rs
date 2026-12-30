//! The files of one AUR package, out of the archive or a folder.

use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::fs::{self, DirBuilder, OpenOptions, Permissions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::time::{Duration, Instant};

use flate2::read::MultiGzDecoder;
use sha2::{Digest as _, Sha256};
use tar::EntryType;

use super::digest::Digest;
use super::text::shown;
use crate::db::Bounded;

pub const MAX_ARCHIVE: u64 = 1 << 20;
const MAX_BYTES: u64 = 4 << 20;
const MAX_FILES: usize = 200;
/// The headers of the archive come on top of the files.
const MAX_STREAM: u64 = MAX_BYTES + (1 << 20);
const DEADLINE: Duration = Duration::from_secs(30);

/// Why files cannot be reviewed. Display is the reason for the panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused(pub(super) String);

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refused {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct File {
    pub exec: bool,
    pub bytes: Vec<u8>,
}

impl File {
    /// The text, or `None` for a file that the panel cannot show.
    pub fn text(&self) -> Option<&str> {
        str::from_utf8(&self.bytes)
            .ok()
            .filter(|text| !text.contains('\0'))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Files(BTreeMap<String, File>);

impl Files {
    /// Reads the `.tar.gz` that the AUR makes with `git archive`.
    pub fn unpack(base: &str, archive: &[u8]) -> Result<Self, Refused> {
        let refuse = |reason: String| Err(Refused(reason));
        let damaged = |err: io::Error| Refused(format!("The archive cannot be read: {err}"));
        if archive.len() as u64 > MAX_ARCHIVE {
            return refuse(format!(
                "The archive is larger than {} MiB",
                MAX_ARCHIVE >> 20
            ));
        }
        let mut files = Self::default();
        let mut folders = HashSet::new();
        let mut left = MAX_BYTES;
        let mut archive = tar::Archive::new(Bounded::new(
            MultiGzDecoder::new(archive),
            MAX_STREAM,
            Instant::now() + DEADLINE,
        ));
        for entry in archive.entries().map_err(damaged)? {
            let mut entry = entry.map_err(damaged)?;
            let kind = entry.header().entry_type();
            // `git archive` puts the commit into this entry. Nothing of it is a file.
            if kind == EntryType::XGlobalHeader {
                continue;
            }
            let Ok(full) = String::from_utf8(entry.path_bytes().into_owned()) else {
                return refuse(String::from("A file name in it is not UTF-8"));
            };
            let name = match full.strip_prefix(base) {
                Some("") if kind == EntryType::Directory => "",
                Some(rest) if rest.starts_with('/') => &rest[1..],
                _ => {
                    return refuse(format!(
                        "{} is outside of the folder {}",
                        shown(&full),
                        shown(base)
                    ));
                }
            };
            match kind {
                EntryType::Directory => {
                    let name = name.strip_suffix('/').unwrap_or(name);
                    if !name.is_empty() {
                        usable(name)?;
                    }
                    if !folders.insert(name.to_owned()) {
                        return refuse(repeated(name));
                    }
                }
                EntryType::Regular => {
                    if files.0.len() == MAX_FILES {
                        return refuse(format!("It has more than {MAX_FILES} files"));
                    }
                    left = match left.checked_sub(entry.size()) {
                        Some(left) => left,
                        None => {
                            return refuse(format!(
                                "The files are larger than {} MiB",
                                MAX_BYTES >> 20
                            ));
                        }
                    };
                    let exec = entry.header().mode().map_err(damaged)? & 0o111 != 0;
                    let size = entry.size();
                    let mut bytes = Vec::with_capacity(size as usize);
                    entry
                        .read_to_end(&mut bytes)
                        .map_err(damaged)?;
                    if bytes.len() as u64 != size {
                        return Err(damaged(io::ErrorKind::UnexpectedEof.into()));
                    }
                    files.add(name, File { exec, bytes })?;
                }
                _ => {
                    return refuse(format!(
                        "{} is a link or a special file",
                        shown(name)
                    ));
                }
            }
        }
        // The end of the stream holds the checksum.
        io::copy(&mut archive.into_inner(), &mut io::sink()).map_err(damaged)?;
        if let Some(name) = folders
            .iter()
            .find(|name| files.0.contains_key(*name))
        {
            return refuse(repeated(name));
        }
        if files.0.is_empty() {
            return refuse(String::from("The archive has no files"));
        }
        Ok(files)
    }

    /// The one way to put a file in, so no name leads out of the folder.
    pub fn add(&mut self, name: &str, file: File) -> Result<(), Refused> {
        usable(name)?;
        let folder = format!("{name}/");
        if folder
            .match_indices('/')
            .any(|(at, _)| self.0.contains_key(&folder[..at]))
            || self
                .0
                .range(folder.clone()..)
                .next()
                .is_some_and(|(other, _)| other.starts_with(&folder))
        {
            return Err(Refused(repeated(name)));
        }
        self.0.insert(name.to_owned(), file);
        Ok(())
    }

    pub fn digest(&self) -> Digest {
        let mut hash = Sha256::new();
        for (name, file) in self.iter() {
            hash.update(name);
            hash.update([0, u8::from(file.exec)]);
            hash.update((file.bytes.len() as u64).to_le_bytes());
            hash.update(&file.bytes);
        }
        Digest::end(hash)
    }

    pub fn get(&self, name: &str) -> Option<&File> {
        self.0.get(name)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &File)> {
        self.0
            .iter()
            .map(|(name, file)| (name.as_str(), file))
    }

    pub fn read_dir(dir: &Path) -> io::Result<Self> {
        let invalid = |reason: String| io::Error::new(io::ErrorKind::InvalidData, reason);
        let mut files = Self::default();
        let mut folders = vec![String::new()];
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(dir.join(&folder))? {
                let entry = entry?;
                let Ok(mut name) = entry.file_name().into_string() else {
                    return Err(invalid(String::from("a file name is not UTF-8")));
                };
                if !folder.is_empty() {
                    name.insert(0, '/');
                    name.insert_str(0, &folder);
                }
                let kind = entry.file_type()?;
                if kind.is_dir() {
                    folders.push(name);
                } else if kind.is_file() {
                    let mut source = fs::File::open(entry.path())?;
                    let exec = source.metadata()?.permissions().mode() & 0o111 != 0;
                    let mut bytes = Vec::new();
                    source.read_to_end(&mut bytes)?;
                    files
                        .add(&name, File { exec, bytes })
                        .map_err(|refused| invalid(refused.0))?;
                } else {
                    return Err(invalid(format!(
                        "{} is a link or a special file",
                        shown(&name)
                    )));
                }
            }
        }
        Ok(files)
    }

    /// Writes the files into `dir`, which must not exist. They get the modes of a normal
    /// checkout, because a PKGBUILD can copy them into the package as they are.
    pub fn write_dir(&self, dir: &Path) -> io::Result<()> {
        self.write(dir, 0o755)
    }

    /// The same for nobody else to read, and on the disk when it returns.
    pub(super) fn write_private(&self, dir: &Path) -> io::Result<()> {
        self.write(dir, 0o700)?;
        for (name, _) in self.iter() {
            fs::File::open(dir.join(name))?.sync_all()?;
        }
        fs::File::open(dir)?.sync_all()
    }

    fn write(&self, dir: &Path, folder_mode: u32) -> io::Result<()> {
        // The mode is set again after the creation, because the umask cuts the first one.
        let create = |folder: &Path| {
            DirBuilder::new()
                .mode(folder_mode)
                .create(folder)?;
            fs::set_permissions(folder, Permissions::from_mode(folder_mode))
        };
        create(dir)?;
        for (name, file) in self.iter() {
            for (at, _) in name.match_indices('/') {
                match create(&dir.join(&name[..at])) {
                    Err(err) if err.kind() != io::ErrorKind::AlreadyExists => return Err(err),
                    _ => {}
                }
            }
            let mode = if file.exec { folder_mode } else { folder_mode & 0o666 };
            let mut target = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(mode)
                .open(dir.join(name))?;
            target.write_all(&file.bytes)?;
            target.set_permissions(Permissions::from_mode(mode))?;
        }
        Ok(())
    }
}

fn repeated(name: &str) -> String {
    format!("{} is in it twice", shown(name))
}

fn usable(name: &str) -> Result<(), Refused> {
    if name.contains('\0')
        || name
            .split('/')
            .any(|part| matches!(part, "" | "." | ".."))
    {
        return Err(Refused(format!(
            "{} is not a usable file name",
            shown(name)
        )));
    }
    Ok(())
}
