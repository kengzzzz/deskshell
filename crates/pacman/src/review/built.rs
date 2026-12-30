//! The check of the packages that a build made, before anybody is asked to install them.

use std::cmp::Ordering;
use std::fs;
use std::io::{self, BufRead as _, BufReader, Read};
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use sha2::{Digest as _, Sha256};
use tar::{Entry, EntryType};

use super::dep::Dep;
use super::digest::Digest;
use super::files::Files;
use super::from_vcs;
use super::srcinfo::SrcInfo;
use super::store::{Approval, ReadyPackage, valid_name};
use crate::PacmanConf;
use crate::db::{Format, ReadError, read_local, unpacked};
use crate::vercmp::vercmp;

/// For `.PKGINFO` and `.INSTALL` each.
const MAX_META: u64 = 4 << 20;
const MAX_UNPACKED: u64 = 64 << 30;
const DEADLINE: Duration = Duration::from_mins(10);

/// Checks the package files in `out` against the approval and its files. `installed` gives
/// the installed version of a package, and `db` is pacman's own folder.
pub fn check_built(
    out: &Path,
    files: &Files,
    approval: &Approval,
    installed: &dyn Fn(&str) -> Option<String>,
    db: &Path,
) -> Result<Vec<ReadyPackage>, String> {
    let srcinfo = SrcInfo::of(files, std::env::consts::ARCH)?;
    let built = read_out(out, &approval.packages)?;
    let vcs = from_vcs(
        &approval.base,
        approval
            .packages
            .iter()
            .map(String::as_str),
    );
    let mut ready = Vec::with_capacity(approval.packages.len());
    for name in &approval.packages {
        let mut own = built
            .iter()
            .filter(|package| package.name == *name);
        let package = own
            .next()
            .ok_or_else(|| format!("{name} was not built"))?;
        if own.next().is_some() {
            return Err(format!("{name} was built twice"));
        }
        let old = installed(name).ok_or_else(|| format!("{name} is no longer installed"))?;
        let version = &package.version;
        if vcs && vercmp(version, &old) == Ordering::Less {
            return Err(format!(
                "{name} {version} is older than the installed {old}"
            ));
        }
        if !vcs && *version != approval.version {
            return Err(format!(
                "{name} has the version {version} in place of {}",
                approval.version
            ));
        }
        let script = srcinfo
            .package(name)
            .ok_or_else(|| format!("{name} is not in .SRCINFO"))?
            .install
            .as_deref()
            .map(|script| {
                files
                    .get(script)
                    .map(|file| file.bytes.as_slice())
                    .ok_or_else(|| format!("{script} is not among the approved files"))
            })
            .transpose()?;
        if package.script.as_deref() != script {
            return Err(format!(
                "The install script of {name} is not the approved one"
            ));
        }
        ready.push(ReadyPackage {
            name: name.clone(),
            old,
            version: version.clone(),
            file: package.file.clone(),
            sha256: package.sha256,
        });
    }
    let missing =
        missing(&built, db).map_err(|err| format!("The dependencies were not checked: {err}"))?;
    if !missing.is_empty() {
        return Err(format!(
            "It needs {}, which is not installed",
            missing.join(", ")
        ));
    }
    Ok(ready)
}

/// The dependencies that neither `built` nor another installed package satisfies. An installed
/// version that `built` replaces does not count, because `pacman -U` removes it.
fn missing<'a>(built: &'a [Built], db: &Path) -> io::Result<Vec<&'a str>> {
    let mut missing: Vec<&str> = built
        .iter()
        .flat_map(|package| &package.depends)
        .map(String::as_str)
        .filter(|text| {
            let dep = Dep::parse(text);
            !built.iter().any(|package| {
                dep.met_by(
                    &package.name,
                    &package.version,
                    package
                        .provides
                        .iter()
                        .map(String::as_str),
                )
            })
        })
        .collect();
    if missing.is_empty() {
        return Ok(missing);
    }
    let local = read_local(&db.join("local"), &PacmanConf::default())?;
    missing.retain(|text| {
        let dep = Dep::parse(text);
        !local
            .iter()
            .filter(|package| {
                !built
                    .iter()
                    .any(|built| built.name == package.name)
            })
            .any(|package| {
                dep.met_by(
                    &package.name,
                    &package.version,
                    package.provides.lines(),
                )
            })
    });
    Ok(missing)
}

struct Built {
    file: PathBuf,
    name: String,
    version: String,
    depends: Vec<String>,
    provides: Vec<String>,
    script: Option<Vec<u8>>,
    sha256: Digest,
}

fn read_out(out: &Path, covered: &[String]) -> Result<Vec<Built>, String> {
    let unreadable = |err: io::Error| format!("The built packages cannot be read: {err}");
    let mut built = Vec::new();
    for entry in fs::read_dir(out).map_err(unreadable)? {
        let entry = entry.map_err(unreadable)?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.contains(".pkg.tar")
            || name.ends_with(".sig")
            || !entry
                .file_type()
                .map_err(unreadable)?
                .is_file()
        {
            continue;
        }
        let package = read_package(&entry.path(), covered)
            .map_err(|error| format!("{name} cannot be read: {error}"))?;
        built.extend(package);
    }
    Ok(built)
}

struct Hashing {
    file: fs::File,
    hash: Sha256,
}

impl Read for Hashing {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let count = self.file.read(buf)?;
        self.hash.update(&buf[..count]);
        Ok(count)
    }
}

/// `None` for a package that is not in `covered`. The digest comes from the same read as the
/// contents, and the whole file is read, because a second install script can stand at its end.
fn read_package(path: &Path, covered: &[String]) -> Result<Option<Built>, String> {
    let text = |err: io::Error| err.to_string();
    let file = fs::File::open(path).map_err(text)?;
    let mut source = BufReader::with_capacity(256 * 1024, Hashing { file, hash: Sha256::new() });
    if let Some(ending) = Format::of(source.fill_buf().map_err(text)?).ending()
        && !path
            .as_os_str()
            .as_bytes()
            .ends_with(ending)
    {
        return Err(String::from("its name says another format"));
    }
    let mut info = None;
    let mut script = None;
    {
        let mut stream = unpacked(
            &mut source,
            MAX_UNPACKED,
            Instant::now() + DEADLINE,
        )
        .map_err(|error| match error {
            ReadError::TimedOut => String::from("it took too long"),
            ReadError::Bad(error) => error,
        })?;
        let mut head = Vec::with_capacity(512);
        stream
            .by_ref()
            .take(512)
            .read_to_end(&mut head)
            .map_err(text)?;
        if Format::of(&head) != Format::Tar {
            return Err(String::from("it holds no tar archive"));
        }
        let mut archive = tar::Archive::new(head.as_slice().chain(stream));
        for entry in archive.entries().map_err(text)? {
            let mut entry = entry.map_err(text)?;
            if odd(&mut entry).map_err(text)? {
                return Err(String::from("it has an odd entry"));
            }
            let slot = match &*entry.path_bytes() {
                b".PKGINFO" => &mut info,
                b".INSTALL" => &mut script,
                _ => continue,
            };
            if slot.is_some()
                || entry.header().entry_type() != EntryType::Regular
                || entry.size() > MAX_META
            {
                return Err(format!(
                    "a wrong {}",
                    String::from_utf8_lossy(&entry.path_bytes())
                ));
            }
            let mut bytes = Vec::with_capacity(entry.size() as usize);
            entry
                .read_to_end(&mut bytes)
                .map_err(text)?;
            *slot = Some(bytes);
            if let Some(info) = &info
                && !covered.contains(&Info::parse(info)?.name)
            {
                return Ok(None);
            }
        }
        io::copy(&mut archive.into_inner(), &mut io::sink()).map_err(text)?;
    }
    let Info { name, version, depends, provides } =
        Info::parse(&info.ok_or("it has no .PKGINFO")?)?;
    Ok(Some(Built {
        file: path.to_owned(),
        name,
        version,
        depends,
        provides,
        script,
        sha256: Digest::end(source.into_inner().hash),
    }))
}

/// Whether pacman's libarchive can read an entry in another way than the tar crate. makepkg
/// writes none of these.
fn odd(entry: &mut Entry<'_, impl Read>) -> io::Result<bool> {
    let header = entry.header();
    let known = header.as_ustar().is_some() || header.as_gnu().is_some();
    let empty = entry.size() == 0 && header.entry_size()? == 0;
    let path = entry.path_bytes().into_owned();
    let expected = match header.entry_type() {
        EntryType::Regular => true,
        // libarchive takes the bytes behind these for the next entry.
        EntryType::Directory | EntryType::Symlink | EntryType::Link => empty,
        _ => false,
    };
    if !known || !expected || path.contains(&0) {
        return Ok(true);
    }
    let size = entry.size();
    let Some(mut pax) = entry.pax_extensions()? else {
        return Ok(false);
    };
    // The first value of a key counts here, and the last one for libarchive.
    Ok(!pax.all(|one| {
        one.is_ok_and(|one| match one.key_bytes() {
            b"path" => one.value_bytes() == path,
            b"size" => one.value_bytes() == size.to_string().as_bytes(),
            key => !key.starts_with(b"GNU.sparse.") && !key.starts_with(b"SUN."),
        })
    }))
}

struct Info {
    name: String,
    version: String,
    depends: Vec<String>,
    provides: Vec<String>,
}

impl Info {
    /// libalpm wants `key = value` and trims nothing. A line of another form is an error here.
    fn parse(bytes: &[u8]) -> Result<Self, String> {
        let text = str::from_utf8(bytes).map_err(|_| "its .PKGINFO is not UTF-8")?;
        if text.contains(['\r', '\0']) {
            return Err(String::from("its .PKGINFO has an odd character"));
        }
        let (mut name, mut version) = (None, None);
        let (mut depends, mut provides) = (Vec::new(), Vec::new());
        for line in text.split('\n') {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (key, value) = line
                .split_once(" = ")
                .ok_or("its .PKGINFO has an odd line")?;
            let (slot, good) = match key {
                "pkgname" => (&mut name, valid_name(value)),
                "pkgver" => (
                    &mut version,
                    !value.is_empty()
                        && value
                            .bytes()
                            .all(|b| b.is_ascii_graphic()),
                ),
                "depend" | "provides" => {
                    if value.trim() != value {
                        return Err(format!("its .PKGINFO has an odd {key}"));
                    }
                    let list = if key == "depend" { &mut depends } else { &mut provides };
                    list.push(value.to_owned());
                    continue;
                }
                _ => continue,
            };
            if !good {
                return Err(format!("its .PKGINFO has an odd {key}"));
            }
            if slot.replace(value.to_owned()).is_some() {
                return Err(String::from("its .PKGINFO repeats a value"));
            }
        }
        match (name, version) {
            (Some(name), Some(version)) => Ok(Self { name, version, depends, provides }),
            _ => Err(String::from("its .PKGINFO names no package")),
        }
    }
}
