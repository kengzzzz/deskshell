//! The `local` database dir and the sync database tars.

use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read};
use std::path::Path;
use std::time::Instant;

use ruzstd::decoding::errors::{FrameDecoderError, ReadFrameHeaderError};
use ruzstd::decoding::{BlockDecodingStrategy, FrameDecoder};

use crate::Limits;
use crate::conf::PacmanConf;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Local {
    pub name: String,
    pub version: String,
    pub ignored: bool,
    /// One on each line.
    pub provides: String,
    /// Unix time, 0 when unknown.
    pub build_date: i64,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Desc<'a> {
    pub name: &'a str,
    pub version: &'a str,
    pub groups: &'a str,
    /// One on each line.
    pub provides: &'a str,
    pub build_date: &'a str,
}

fn desc(text: &str) -> Desc<'_> {
    let mut out = Desc::default();
    let mut rest = text;
    while let Some(start) = rest.find('%') {
        rest = &rest[start..];
        let Some((header, body)) = rest.split_once('\n') else {
            break;
        };
        let end = body.find("\n\n").unwrap_or(body.len());
        let value = body[..end].trim_end_matches('\n');
        match header.trim_end() {
            "%NAME%" => out.name = value,
            "%VERSION%" => out.version = value,
            "%GROUPS%" => out.groups = value,
            "%PROVIDES%" => out.provides = value,
            "%BUILDDATE%" => out.build_date = value,
            _ => {}
        }
        rest = &body[end..];
    }
    out
}

fn dir_matches(dir: &[u8], desc: &Desc<'_>) -> bool {
    let (name, version) = (desc.name.as_bytes(), desc.version.as_bytes());
    dir.len() == name.len() + 1 + version.len()
        && dir.starts_with(name)
        && dir[name.len()] == b'-'
        && dir.ends_with(version)
}

fn invalid(dir: &[u8], desc: &Desc<'_>) -> Option<String> {
    let dir = String::from_utf8_lossy(dir);
    if desc.name.is_empty() || desc.version.is_empty() {
        Some(format!(
            "{dir}/desc has no %NAME% or no %VERSION%"
        ))
    } else if !dir_matches(dir.as_bytes(), desc) {
        Some(format!(
            "{dir}/desc names {}-{}",
            desc.name, desc.version
        ))
    } else {
        None
    }
}

/// A package dir without a `desc` is being written by pacman and is skipped. A broken `desc`
/// is an error, because skipping it would hide the package's update.
pub fn read_local(dir: &Path, conf: &PacmanConf) -> io::Result<Vec<Local>> {
    let mut packages = Vec::new();
    let mut text = String::new();
    let mut path = dir.to_path_buf();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let name = entry.file_name();
        path.push(&name);
        path.push("desc");
        text.clear();
        let read = File::open(&path).and_then(|mut file| file.read_to_string(&mut text));
        path.pop();
        path.pop();
        match read {
            Ok(_) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => return Err(err),
        }
        let desc = desc(&text);
        if let Some(error) = invalid(name.as_encoded_bytes(), &desc) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, error));
        }
        packages.push(Local {
            name: desc.name.to_owned(),
            version: desc.version.to_owned(),
            ignored: conf.ignored(desc.name, desc.groups),
            provides: desc.provides.to_owned(),
            build_date: desc.build_date.parse().unwrap_or(0),
        });
    }
    Ok(packages)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadError {
    TimedOut,
    Bad(String),
}

impl ReadError {
    fn at(deadline: Instant, err: &dyn std::fmt::Display) -> Self {
        if Instant::now() >= deadline { Self::TimedOut } else { Self::Bad(err.to_string()) }
    }
}

/// The unpacked bytes of a compressed or plain tar, told apart by its first bytes.
pub fn unpacked<'a>(
    source: impl BufRead + 'a,
    limit: u64,
    deadline: Instant,
) -> Result<Bounded<Box<dyn Read + 'a>>, ReadError> {
    let bad = |err: &dyn std::fmt::Display| ReadError::at(deadline, err);
    let mut reader = Clocked { inner: source, deadline };
    let head = reader
        .fill_buf()
        .map_err(|err| bad(&err))?;
    if head.is_empty() {
        return Err(ReadError::Bad(String::from("the file is empty")));
    }
    let stream: Box<dyn Read + 'a> = match Format::of(head) {
        Format::Gzip => Box::new(flate2::bufread::MultiGzDecoder::new(reader)),
        Format::Zstd => {
            Box::new(Zstd::new(reader, deadline).map_err(|err| bad(&format!("zstd: {err}")))?)
        }
        Format::Tar => Box::new(reader),
        Format::Other(name) => {
            return Err(ReadError::Bad(format!(
                "{name} compression is not supported"
            )));
        }
    };
    Ok(Bounded::new(stream, limit, deadline))
}

/// Calls `each` for every package in a sync database. The stream is read past the tar's end,
/// so the gzip and zstd checksums are checked. `limits` bound the unpacked bytes and each `desc`.
pub fn read_sync(
    path: &Path,
    limits: &Limits,
    deadline: Instant,
    mut each: impl FnMut(&Desc<'_>),
) -> Result<(), ReadError> {
    let bad = |err: &dyn std::fmt::Display| ReadError::at(deadline, err);
    let file = File::open(path).map_err(|err| bad(&err))?;
    let mut text = String::new();
    let mut dir = Vec::new();
    let mut archive = tar::Archive::new(unpacked(
        BufReader::with_capacity(64 * 1024, file),
        limits.unpacked,
        deadline,
    )?);
    for entry in archive
        .entries()
        .map_err(|err| bad(&err))?
    {
        let mut entry = entry.map_err(|err| bad(&err))?;
        dir.clear();
        match entry
            .path_bytes()
            .strip_suffix(b"/desc")
        {
            Some(name) if !name.contains(&b'/') => dir.extend_from_slice(name),
            _ => continue,
        }
        if entry.size() > limits.desc {
            return Err(ReadError::Bad(format!(
                "{}/desc is larger than {} KiB",
                String::from_utf8_lossy(&dir),
                limits.desc >> 10
            )));
        }
        text.clear();
        entry
            .by_ref()
            .take(limits.desc)
            .read_to_string(&mut text)
            .map_err(|err| bad(&err))?;
        let desc = desc(&text);
        if let Some(error) = invalid(&dir, &desc) {
            return Err(ReadError::Bad(error));
        }
        each(&desc);
    }
    let mut rest = archive.into_inner();
    io::copy(&mut rest, &mut io::sink()).map_err(|err| bad(&err))?;
    if Instant::now() >= deadline {
        return Err(ReadError::TimedOut);
    }
    Ok(())
}

fn expired(deadline: Instant) -> io::Result<()> {
    if Instant::now() >= deadline {
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "timed out",
        ))
    } else {
        Ok(())
    }
}

/// Empty gzip members or zstd frames unpack to nothing but still take reads, so the deadline
/// is checked here, where [`Bounded`] sees no bytes.
struct Clocked<R> {
    inner: R,
    deadline: Instant,
}

impl<R: Read> Read for Clocked<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        expired(self.deadline)?;
        self.inner.read(buf)
    }
}

impl<R: BufRead> BufRead for Clocked<R> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        expired(self.deadline)?;
        self.inner.fill_buf()
    }

    fn consume(&mut self, amount: usize) {
        self.inner.consume(amount);
    }
}

const CHECK_EVERY: u64 = 256 * 1024;

pub struct Bounded<R> {
    inner: R,
    read: u64,
    limit: u64,
    deadline: Instant,
    next_check: u64,
}

impl<R> Bounded<R> {
    pub fn new(inner: R, limit: u64, deadline: Instant) -> Self {
        Self { inner, read: 0, limit, deadline, next_check: 0 }
    }
}

impl<R: Read> Read for Bounded<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.read >= self.next_check {
            if Instant::now() >= self.deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "timed out",
                ));
            }
            self.next_check = self.read + CHECK_EVERY;
        }
        let count = self.inner.read(buf)?;
        self.read += count as u64;
        if self.read > self.limit {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("more than {} KiB unpacked", self.limit >> 10),
            ));
        }
        Ok(count)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Format {
    Gzip,
    Zstd,
    Tar,
    Other(&'static str),
}

impl Format {
    /// How the name of a package ends. `None` for a format that is not read.
    pub fn ending(&self) -> Option<&'static [u8]> {
        match self {
            Self::Gzip => Some(b".pkg.tar.gz"),
            Self::Zstd => Some(b".pkg.tar.zst"),
            Self::Tar => Some(b".pkg.tar"),
            Self::Other(_) => None,
        }
    }

    /// A tar can start with the magic of a compression too, and libarchive goes by that one.
    pub fn of(head: &[u8]) -> Self {
        const MAGIC: &[(&[u8], &str)] = &[
            (b"\xfd7zXZ\0", "xz"),
            (b"BZh", "bzip2"),
            (b"\x04\x22\x4d\x18", "lz4"),
            (b"LZIP", "lzip"),
            (b"\x1f\x9d", "compress"),
            (b"\x89LZO", "lzop"),
        ];
        if head.starts_with(b"\x1f\x8b") {
            Self::Gzip
        } else if head.starts_with(b"\x28\xb5\x2f\xfd") {
            Self::Zstd
        } else if let Some((_, name)) = MAGIC
            .iter()
            .find(|(magic, _)| head.starts_with(magic))
        {
            Self::Other(name)
        } else if head.get(257..262) == Some(b"ustar") {
            Self::Tar
        } else {
            Self::Other("an unknown")
        }
    }
}

/// ruzstd's `StreamingDecoder` reads one frame only.
struct Zstd<R> {
    source: R,
    frame: FrameDecoder,
    done: bool,
    deadline: Instant,
}

impl<R: BufRead> Zstd<R> {
    fn new(mut source: R, deadline: Instant) -> io::Result<Self> {
        let mut frame = FrameDecoder::new();
        let started = start_frame(&mut frame, &mut source, deadline)?;
        Ok(Self { source, frame, done: !started, deadline })
    }
}

fn start_frame(
    frame: &mut FrameDecoder,
    source: &mut impl BufRead,
    deadline: Instant,
) -> io::Result<bool> {
    loop {
        expired(deadline)?;
        if source.fill_buf()?.is_empty() {
            return Ok(false);
        }
        match frame.reset(&mut *source) {
            Ok(()) => return Ok(true),
            Err(FrameDecoderError::ReadFrameHeaderError(ReadFrameHeaderError::SkipFrame {
                length,
                ..
            })) => {
                let skipped = io::copy(
                    &mut source.by_ref().take(u64::from(length)),
                    &mut io::sink(),
                )?;
                if skipped != u64::from(length) {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
            }
            Err(err) => return Err(io::Error::other(err)),
        }
    }
}

impl<R: BufRead> Read for Zstd<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            if self.done || buf.is_empty() {
                return Ok(0);
            }
            expired(self.deadline)?;
            if self.frame.can_collect() > 0 {
                return self.frame.read(buf);
            }
            if self.frame.is_finished() {
                if let Some(expected) = self.frame.get_checksum_from_data()
                    && self.frame.get_calculated_checksum() != Some(expected)
                {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "zstd checksum mismatch",
                    ));
                }
                self.done = !start_frame(&mut self.frame, &mut self.source, self.deadline)?;
                continue;
            }
            self.frame
                .decode_blocks(
                    &mut self.source,
                    BlockDecodingStrategy::UptoBlocks(1),
                )
                .map_err(io::Error::other)?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_deadline_stops_reading() {
        let path = std::env::temp_dir().join(format!("deskshell-db-{}.db", std::process::id()));
        let mut tar = vec![0u8; 512 * 4];
        tar[257..262].copy_from_slice(b"ustar");
        fs::write(&path, &tar).unwrap();
        let limits = Limits::default();
        let read = read_sync(&path, &limits, Instant::now(), |_| {});
        assert_eq!(read, Err(ReadError::TimedOut));

        let deadline = Instant::now() + std::time::Duration::from_millis(50);
        let mut slow = Bounded::new(io::repeat(0), u64::MAX, deadline);
        let error = io::copy(&mut slow, &mut io::sink()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn descs() {
        let text = "%FILENAME%\nfoo-1.0-1-x86_64.pkg.tar.zst\n\n%NAME%\nfoo\n\n%BASE%\nfoo\n\n\
                    %VERSION%\n1:1.0-1\n\n%GROUPS%\nbase-devel\nxorg\n\n%DEPENDS%\nbar\n\n\
                    %BUILDDATE%\n1700000000\n\n%PROVIDES%\nbar=2\nlibfoo.so=1-64\n\n";
        assert_eq!(
            desc(text),
            Desc {
                name: "foo",
                version: "1:1.0-1",
                groups: "base-devel\nxorg",
                provides: "bar=2\nlibfoo.so=1-64",
                build_date: "1700000000",
            }
        );
        assert_eq!(desc(""), Desc::default());
        assert_eq!(
            desc("%NAME%\nfoo"),
            Desc { name: "foo", ..Desc::default() }
        );
    }

    #[test]
    fn formats() {
        assert_eq!(Format::of(b"\x1f\x8b\x08"), Format::Gzip);
        assert_eq!(Format::of(b"\x28\xb5\x2f\xfd\x00"), Format::Zstd);
        assert_eq!(Format::of(b"\xfd7zXZ\0rest"), Format::Other("xz"));
        assert_eq!(Format::of(b"BZh91AY"), Format::Other("bzip2"));
        assert_eq!(Format::of(b"<html>"), Format::Other("an unknown"));
        let mut tar = vec![0u8; 512];
        tar[257..262].copy_from_slice(b"ustar");
        assert_eq!(Format::of(&tar), Format::Tar);
    }
}
