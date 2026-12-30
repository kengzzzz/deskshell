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

/// For `.PKGINFO`, `.INSTALL` and the body of a pax or long name header each.
const MAX_META: u64 = 4 << 20;
const MAX_UNPACKED: u64 = 64 << 30;
const DEADLINE: Duration = Duration::from_mins(10);
/// What makepkg puts at the start of a package. No other format and no compression that
/// libarchive knows starts like this.
const FIRST: [&[u8]; 5] = [b".BUILDINFO", b".CHANGELOG", b".INSTALL", b".MTREE", b".PKGINFO"];
/// The pax keys beside `path` and `size` that bsdtar can write for makepkg. None of them
/// changes the contents of a file or where the next entry starts.
const PAX: [&[u8]; 9] =
    [b"linkpath", b"mtime", b"atime", b"ctime", b"uid", b"gid", b"uname", b"gname", b"hdrcharset"];
const PAX_GROUPS: [&[u8]; 3] = [b"LIBARCHIVE.xattr.", b"SCHILY.xattr.", b"SCHILY.acl."];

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
        let mut ahead = Ahead::default();
        let entries = archive.entries().map_err(text)?;
        for (at, entry) in entries.raw(true).enumerate() {
            let mut entry = entry.map_err(text)?;
            if at == 0 && !FIRST.contains(&&*entry.path_bytes()) {
                return Err(String::from(
                    "it does not start with a file of makepkg",
                ));
            }
            let Some(path) = ahead.read(&mut entry)? else {
                continue;
            };
            let slot = match &*path {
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
                    String::from_utf8_lossy(&path)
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

/// What the headers in front of an entry say about it.
#[derive(Default)]
struct Ahead {
    path: Option<Vec<u8>>,
    size: Option<Vec<u8>>,
}

impl Ahead {
    /// The path of a raw entry, or `None` for a header that is about the next one. An entry that
    /// pacman's libarchive can read in another way is an error. makepkg writes none of these.
    fn read(&mut self, entry: &mut Entry<'_, impl Read>) -> Result<Option<Vec<u8>>, String> {
        let odd = || String::from("it has an odd entry");
        let header = entry.header();
        let old = header.as_old();
        let known = header.as_ustar().is_some() || header.as_gnu().is_some();
        let numbers: [&[u8]; 6] =
            [&old.mode, &old.uid, &old.gid, &old.size, &old.mtime, &old.cksum];
        if !known || !numbers.into_iter().all(octal) {
            return Err(odd());
        }
        let kind = header.entry_type();
        let size = entry.size();
        match kind {
            EntryType::Regular => {}
            // libarchive takes the bytes behind these for the next entry.
            EntryType::Directory | EntryType::Symlink | EntryType::Link if size == 0 => {}
            EntryType::XHeader | EntryType::GNULongName | EntryType::GNULongLink
                if size <= MAX_META =>
            {
                let mut body = Vec::with_capacity(size as usize);
                entry
                    .read_to_end(&mut body)
                    .map_err(|err| err.to_string())?;
                let read = match kind {
                    EntryType::XHeader => self.pax(&body),
                    EntryType::GNULongName => once(
                        &mut self.path,
                        body.strip_suffix(b"\0")
                            .unwrap_or(&body),
                    ),
                    _ => Some(()),
                };
                return read.map(|()| None).ok_or_else(odd);
            }
            _ => return Err(odd()),
        }
        let ahead = std::mem::take(self);
        let path = ahead
            .path
            .unwrap_or_else(|| entry.path_bytes().into_owned());
        let sized = ahead
            .size
            .is_none_or(|own| own == size.to_string().as_bytes());
        // libarchive takes the name in the header for an empty one, and a file whose name ends
        // in `/` for a folder.
        if !sized
            || path.is_empty()
            || path.contains(&0)
            || (kind == EntryType::Regular && path.ends_with(b"/"))
        {
            return Err(odd());
        }
        Ok(Some(path))
    }

    /// Reads records of the form `LENGTH KEY=VALUE` with a line end. The tar crate's own reader
    /// takes a `+` and ends a value at its first line end.
    fn pax(&mut self, mut body: &[u8]) -> Option<()> {
        while !body.is_empty() {
            let digits = body.iter().position(|b| *b == b' ')?;
            let (length, _) = body.split_at(digits);
            if !length.iter().all(u8::is_ascii_digit) {
                return None;
            }
            let length: usize = str::from_utf8(length)
                .ok()?
                .parse()
                .ok()?;
            let record = body
                .get(digits + 1..length)?
                .strip_suffix(b"\n")?;
            let equals = record.iter().position(|b| *b == b'=')?;
            let (key, value) = (&record[..equals], &record[equals + 1..]);
            match key {
                b"path" => once(&mut self.path, value)?,
                b"size" => once(&mut self.size, value)?,
                _ if !PAX.contains(&key)
                    && !PAX_GROUPS
                        .iter()
                        .any(|group| key.starts_with(group)) =>
                {
                    return None;
                }
                _ => {}
            }
            body = &body[length..];
        }
        Some(())
    }
}

/// libarchive takes the last value and other readers the first, so there is only one.
fn once(slot: &mut Option<Vec<u8>>, value: &[u8]) -> Option<()> {
    slot.replace(value.to_vec())
        .is_none()
        .then_some(())
}

/// Digits with only spaces or NUL behind them. The tar crate takes a `+` too, which is a 0 for
/// libarchive. The base 256 form starts at 64 GiB, which is over the limit.
fn octal(field: &[u8]) -> bool {
    let digits = field
        .iter()
        .take_while(|b| matches!(b, b'0'..=b'7'))
        .count();
    digits > 0
        && field[digits..]
            .iter()
            .all(|b| matches!(b, b' ' | 0))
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
